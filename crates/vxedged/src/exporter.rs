//! **The daemon's own exporter** (`ARCHITECTURE.md` §12): what the host spends on each node and
//! what each slice's queue holds, served as Prometheus text on a loopback port and scraped by the
//! workspace's telemetry service like any other target.
//!
//! The daemon serves these because it already knows which process or cgroup runs each node and
//! which HTB class carries each slice, and it maps both to entity paths once, the same way it
//! writes `entities.json`. Every series carries `entity="<path>"`, so one target serves many
//! entities. Nothing is cached: each scrape reads the kernel's counters as they are then.
//!
//! - `vxedge_node_cpu_seconds_total`, `vxedge_node_memory_bytes`: a node's container cgroup, its
//!   VMM or runner process, or, for a container node that runs no image, the processes in its
//!   network namespace, such as a measurement's reflector (`source` says which: `cgroup`,
//!   `process` or `netns`). A node nothing on this host runs (an empty namespace, an attached
//!   platform, a node that is down) has no series.
//! - `vxedge_slice_*`: the counters of the slice's class on the gateway uplink: its HTB class, or
//!   its `taprio` class under `network.shaping`, which has no rate and so serves no
//!   `vxedge_slice_overlimits_total`. The class is the gateway's, so every vehicle whose links use
//!   the slice reports the same queue.
//! - `vxedge_process_*{process="vxedged"}` on `host`: the observer's own cost.
//!
//! A node's own exporter is served apart, one page per scrape target the experiment binds to a
//! container node: `/runs/<s>/targets/<host:port>/metrics` reads the target inside the node's
//! network namespace, as `entities.json`'s `scrape_via` tells the telemetry service, because the
//! host has no address on the node's slice. A target that does not answer is a 502, so its scrape
//! fails and a required target leaves its gap. Only the active run's declared targets are served.
//! - `vxedge_gptp_offset_seconds`, `vxedge_gptp_path_delay_seconds`: each `network.time_sync`
//!   follower's offset from the grandmaster and peer delay, with the follower as entity, read
//!   from its `ptp4l` over its management socket (`vxedge_core::gptp`). A follower that does not
//!   answer, or follows no grandmaster, has no sample.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::{debug, warn};

use vxedge_core::containers::LazyClient;
use vxedge_core::containers::spec::INFRA_MEMBER;
use vxedge_core::entities::{self, HOST};
use vxedge_core::gateway::{GatewayPlan, Shell, netlink};
use vxedge_core::model::{Backend, Experiment};
use vxedge_core::zones::usage::{self, Source};

use crate::services::SharedState;

/// The address the exporter is bound to, once it is.
static BOUND: OnceLock<String> = OnceLock::new();

/// The scrape targets this daemon adds to `host`: its exporter, when one is listening.
pub fn targets() -> Vec<String> {
    BOUND.get().cloned().into_iter().collect()
}

/// The scrape targets of the run in slot `instance`: its own page of the exporter,
/// `<addr>/runs/<s>`, which a scraper reads at `<addr>/runs/<s>/metrics`. Several runs share the
/// exporter, and one page per run keeps one run's series out of another's archive.
pub fn targets_for(instance: vxedge_core::instance::Instance) -> Vec<String> {
    targets()
        .into_iter()
        .map(|addr| format!("{addr}/runs/{instance}"))
        .collect()
}

/// The slot a request path names: `/runs/<s>/metrics`. `/metrics` is the only run's page.
fn page_of(path: &str) -> Option<Option<vxedge_core::instance::Instance>> {
    if path == "/metrics" {
        return Some(None);
    }
    let slot = path.strip_prefix("/runs/")?.strip_suffix("/metrics")?;
    vxedge_core::instance::Instance::parse(slot).ok().map(Some)
}

/// The page of the run in slot `instance` that reads node-bound scrape target `target`
/// (`host:port`) inside its node's namespace, or `None` when no exporter is listening. A scraper
/// reads it at `<page>/metrics`.
pub fn target_page(instance: vxedge_core::instance::Instance, target: &str) -> Option<String> {
    targets_for(instance)
        .into_iter()
        .next()
        .map(|run| format!("{run}/targets/{target}"))
}

/// The slot and target a request path names: `/runs/<s>/targets/<host:port>/metrics`.
fn target_of(path: &str) -> Option<(vxedge_core::instance::Instance, String)> {
    let rest = path.strip_prefix("/runs/")?.strip_suffix("/metrics")?;
    let (slot, target) = rest.split_once("/targets/")?;
    let instance = vxedge_core::instance::Instance::parse(slot).ok()?;
    (!target.is_empty() && !target.contains('/')).then(|| (instance, target.to_string()))
}

/// Bind `listen` (`host:port`; port 0 picks one). A failure is logged and the daemon runs
/// without an exporter: its experiments then have no host-side series, and nothing else changes.
pub async fn bind(listen: &str) -> Option<TcpListener> {
    if listen.is_empty() || listen == "off" {
        return None;
    }
    match TcpListener::bind(listen).await {
        Ok(l) => {
            let addr = l.local_addr().ok()?.to_string();
            let _ = BOUND.set(addr);
            Some(l)
        }
        Err(e) => {
            warn!(%listen, error = %e, "metrics exporter not started: cannot bind");
            None
        }
    }
}

/// Serve `/metrics` until the daemon exits.
pub async fn serve(
    listener: TcpListener,
    state: SharedState,
    shell: Shell,
    runtime_dir: PathBuf,
    containers: LazyClient,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let (state, shell, runtime_dir, containers) = (
            state.clone(),
            shell.clone(),
            runtime_dir.clone(),
            containers.clone(),
        );
        tokio::spawn(async move {
            if let Err(e) = answer(stream, state, shell, runtime_dir, containers).await {
                debug!(error = %e, "metrics request");
            }
        });
    }
}

async fn answer(
    mut stream: TcpStream,
    state: SharedState,
    shell: Shell,
    runtime_dir: PathBuf,
    containers: LazyClient,
) -> std::io::Result<()> {
    let mut head = Vec::with_capacity(512);
    let mut buf = [0u8; 512];
    let read = async {
        while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 8192 {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        Ok::<_, std::io::Error>(())
    };
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .map_err(|_| std::io::Error::other("request timed out"))??;
    let line = String::from_utf8_lossy(&head);
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next(), parts.next());
    let page = path.and_then(page_of).filter(|_| method == Some("GET"));
    let node_target = path.and_then(target_of).filter(|_| method == Some("GET"));
    let (status, body) = if let Some((instance, target)) = node_target {
        node_target_page(&state, &containers, instance, &target).await
    } else if let Some(page) = page {
        let snapshot = {
            let s = state.lock().await;
            // `/metrics` is the page of the only run; with several, each has its own.
            let instance = page.or_else(|| match s.runs.len() {
                1 => s.runs.keys().next().copied(),
                _ => None,
            });
            instance.and_then(|i| {
                let run = s.run(i);
                run.active
                    .as_ref()
                    .map(|a| (i, (a.model.clone(), a.dir.clone(), run.gateway.clone())))
            })
        };
        let run_dir = match &snapshot {
            Some((i, _)) => crate::scope::run_dir(&runtime_dir, *i),
            None => runtime_dir.clone(),
        };
        let instance = snapshot
            .as_ref()
            .map_or(vxedge_core::instance::Instance::FIRST, |(i, _)| *i);
        let snapshot = snapshot.map(|(_, s)| s);
        let body =
            tokio::task::spawn_blocking(move || render(snapshot, &shell, &run_dir, instance))
                .await
                .unwrap_or_default();
        ("200 OK", body)
    } else {
        (
            "404 Not Found",
            "only GET /metrics, /runs/<slot>/metrics and /runs/<slot>/targets/<host:port>/metrics \
             are served\n"
                .to_string(),
        )
    };
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; version=0.0.4\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

/// The page of node-bound scrape target `target` in the run in slot `instance`: the target's
/// own `/metrics`, read inside its node's network namespace. Only a target the active run's
/// experiment declares and binds to a container node is served, so the page reads nothing else;
/// a target that does not answer in time is a 502, which the scraper counts as a failed scrape.
async fn node_target_page(
    state: &SharedState,
    containers: &LazyClient,
    instance: vxedge_core::instance::Instance,
    target: &str,
) -> (&'static str, String) {
    let node = {
        let s = state.lock().await;
        let run = s.run(instance);
        run.active.as_ref().and_then(|a| {
            let gateway = run.gateway.as_ref()?;
            node_of_target(&a.model, gateway, &a.dir, target)
        })
    };
    let Some((node_id, runtime_name, image)) = node else {
        return (
            "404 Not Found",
            format!(
                "`{target}` is not a scrape target the run in slot {instance} binds to a container node\n"
            ),
        );
    };
    let netns = if image {
        let pid = match containers.get().await {
            Ok(c) => c.member_pid(&runtime_name, INFRA_MEMBER).await,
            Err(_) => None,
        };
        match pid {
            Some(pid) => format!("/proc/{pid}/ns/net"),
            None => return ("502 Bad Gateway", format!("`{node_id}` is not running\n")),
        }
    } else {
        runtime_name
    };
    let addr = target.to_string();
    let read = tokio::task::spawn_blocking(move || {
        netlink::in_netns(&netns, move || fetch_at(&addr))
            .map_err(|e| format!("cannot enter `{netns}`: {e}"))
    })
    .await;
    match read {
        Ok(Ok(Ok(body))) => ("200 OK", body),
        Ok(Ok(Err(why))) | Ok(Err(why)) => (
            "502 Bad Gateway",
            format!("`{target}` on `{node_id}`: {why}\n"),
        ),
        Err(e) => ("502 Bad Gateway", format!("`{target}`: {e}\n")),
    }
}

/// The node a declared scrape target is bound to, when it is a container node of the run:
/// its id, its runtime name, and whether it runs an image (whose infra container holds the
/// namespace) or is a bare namespace of that name.
fn node_of_target(
    model: &Experiment,
    gateway: &GatewayPlan,
    dir: &Path,
    target: &str,
) -> Option<(String, String, bool)> {
    let t = &model.telemetry;
    if !t
        .scrape_targets
        .iter()
        .chain(&t.optional_scrape_targets)
        .any(|d| d == target)
    {
        return None;
    }
    let path = entities::target_entity(model, target);
    if path == HOST {
        return None;
    }
    vxedge_core::zones::plan_nodes_from_model(model, gateway, dir)
        .unwrap_or_default()
        .into_iter()
        .find(|np| {
            np.backend == Backend::Container
                && entities::node_path(model, &np.node_id).as_deref() == Some(path.as_str())
        })
        .map(|np| (np.node_id.clone(), np.runtime_name(), np.image.is_some()))
}

/// `GET /metrics` from `addr` (`host:port`), in the calling thread's namespace: the body of a
/// 200, or why there is none. The whole read fits well inside a scraper's timeout, so a target
/// that does not answer is a failed scrape rather than a timed-out one.
fn fetch_at(addr: &str) -> Result<String, String> {
    use std::io::{Read as _, Write as _};
    use std::net::ToSocketAddrs as _;
    let sock = addr
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or_else(|| format!("`{addr}` is not an address"))?;
    let mut stream = std::net::TcpStream::connect_timeout(&sock, Duration::from_millis(800))
        .map_err(|e| format!("no answer: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_millis(1200)))
        .map_err(|e| e.to_string())?;
    stream
        .write_all(
            format!("GET /metrics HTTP/1.1\r\nhost: {addr}\r\nconnection: close\r\n\r\n")
                .as_bytes(),
        )
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let raw = String::from_utf8_lossy(&raw);
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .ok_or("a malformed HTTP response")?;
    let status = head.lines().next().unwrap_or_default();
    if status.split_whitespace().nth(1) == Some("200") {
        Ok(body.to_string())
    } else {
        Err(format!("answered `{status}`"))
    }
}

/// Served for an HTB class only: a `taprio` class has no rate to be over.
const OVERLIMITS: &str = "vxedge_slice_overlimits_total";

/// Whether a `vxedge_slice_*` family is served for a slice: all of them for an HTB class, all
/// but the overlimits under a gate schedule, which has no rate to be over (`ARCHITECTURE.md`
/// §6.0.3).
fn slice_family_served(name: &str, gate_schedule: bool) -> bool {
    !(gate_schedule && name == OVERLIMITS)
}

/// One metric family.
struct Family {
    name: &'static str,
    help: &'static str,
    kind: &'static str,
    samples: Vec<(Vec<(&'static str, String)>, f64)>,
}

impl Family {
    fn new(name: &'static str, kind: &'static str, help: &'static str) -> Self {
        Self {
            name,
            help,
            kind,
            samples: Vec::new(),
        }
    }
}

/// The page for one scrape. With nothing active, only the observer's own cost.
fn render(
    active: Option<(Experiment, PathBuf, Option<GatewayPlan>)>,
    sh: &Shell,
    runtime_dir: &std::path::Path,
    instance: vxedge_core::instance::Instance,
) -> String {
    let mut cpu = Family::new(
        "vxedge_node_cpu_seconds_total",
        "counter",
        "CPU time the host spent running the node, user and system.",
    );
    let mut mem = Family::new(
        "vxedge_node_memory_bytes",
        "gauge",
        "Memory the node holds on the host: its cgroup's memory.current, or its process's RSS.",
    );
    let mut slice = [
        (
            Family::new(
                "vxedge_slice_sent_bytes_total",
                "counter",
                "Bytes the slice's class sent on the uplink.",
            ),
            (|c: &vxedge_core::gateway::stats::ClassStats| c.bytes) as fn(&_) -> u64,
        ),
        (
            Family::new(
                "vxedge_slice_sent_packets_total",
                "counter",
                "Packets the slice's class sent on the uplink.",
            ),
            |c| c.packets,
        ),
        (
            Family::new(
                "vxedge_slice_dropped_packets_total",
                "counter",
                "Packets the slice's queue dropped.",
            ),
            |c| c.drops,
        ),
        (
            Family::new(
                OVERLIMITS,
                "counter",
                "Times the slice's class was over its rate and held a packet back.",
            ),
            |c| c.overlimits,
        ),
        (
            Family::new(
                "vxedge_slice_backlog_bytes",
                "gauge",
                "Bytes queued in the slice's class now.",
            ),
            |c| c.backlog,
        ),
        (
            Family::new(
                "vxedge_slice_backlog_packets",
                "gauge",
                "Packets queued in the slice's class now.",
            ),
            |c| c.qlen,
        ),
    ];
    let mut own_cpu = Family::new(
        "vxedge_process_cpu_seconds_total",
        "counter",
        "CPU time of an observer process on the host.",
    );
    let mut own_mem = Family::new(
        "vxedge_process_memory_bytes",
        "gauge",
        "Resident memory of an observer process on the host.",
    );
    if let Some(u) = usage::read(&Source::Process(std::process::id() as i32)) {
        let labels = vec![("entity", HOST.to_string()), ("process", "vxedged".into())];
        own_cpu.samples.push((labels.clone(), u.cpu_seconds));
        own_mem.samples.push((labels, u.memory_bytes as f64));
    }

    if let Some((model, dir, Some(gateway))) = &active {
        let mut seen = std::collections::BTreeSet::new();
        let nodes =
            vxedge_core::zones::plan_nodes_from_model(model, gateway, dir).unwrap_or_default();
        for np in nodes.iter().filter(|n| seen.insert(n.node_id.clone())) {
            let Some(path) = entities::node_path(model, &np.node_id) else {
                continue;
            };
            let read = match vxedge_core::zones::node_usage_source(sh, np, runtime_dir) {
                Some(source) => usage::read(&source).map(|u| (u, source.kind())),
                None if np.backend == Backend::Container && np.image.is_none() => {
                    namespace_usage(&netlink::netns_path(&np.runtime_name())).map(|u| (u, "netns"))
                }
                None => None,
            };
            let Some((u, kind)) = read else {
                continue;
            };
            let labels = vec![("entity", path), ("source", kind.to_string())];
            cpu.samples.push((labels.clone(), u.cpu_seconds));
            mem.samples.push((labels, u.memory_bytes as f64));
        }
        let classes =
            vxedge_core::gateway::stats::class_stats(sh, &gateway.uplink).unwrap_or_default();
        for s in &gateway.slices {
            let handle = gateway.slice_class_handle(s);
            let Some(c) = classes.iter().find(|c| c.handle == handle) else {
                continue;
            };
            for vehicle in &model.entities {
                if !vehicle
                    .links
                    .iter()
                    .any(|l| l.slice.as_deref() == Some(&s.id))
                {
                    continue;
                }
                let labels = vec![("entity", format!("{}/slices/{}", vehicle.id, s.id))];
                for (family, value) in &mut slice {
                    if !slice_family_served(family.name, gateway.shaping.is_some()) {
                        continue;
                    }
                    family.samples.push((labels.clone(), value(c) as f64));
                }
            }
        }
    }

    let mut families = vec![cpu, mem];
    families.extend(slice.into_iter().map(|(f, _)| f));
    families.extend([own_cpu, own_mem]);
    let gptp = match &active {
        Some((model, _, Some(_))) => vxedge_core::gptp::metrics(model, runtime_dir, instance),
        _ => String::new(),
    };
    // Each running measurement's sender, read inside its own namespace (`measurements/<id>`). A
    // sender that cannot be read is a gap in its series, and the log says why.
    let measured = vxedge_core::measurements::run::collect_metrics(runtime_dir, &mut |id, why| {
        tracing::warn!(measurement = %id, reason = %why, "measurement metrics not read");
    });
    text(&families) + &gptp + &measured
}

/// What the processes in the network namespace at `ns` use together, or `None` when it runs
/// none. A container node that runs no image is its namespace: nothing else holds its cost, and
/// what runs there (a measurement's reflector, a traffic generator) is what the node does, as a
/// VM node's guest is its VMM. A process is in it when its `/proc/<pid>/ns/net` is the same
/// namespace file (device and inode, as `ip netns identify` matches). A process this daemon may
/// not inspect is not counted; the ones it starts there are its own.
fn namespace_usage(ns: &Path) -> Option<usage::Usage> {
    use std::os::unix::fs::MetadataExt as _;
    let ns = std::fs::metadata(ns).ok()?;
    let mut total: Option<usage::Usage> = None;
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        let Ok(net) = std::fs::metadata(entry.path().join("ns/net")) else {
            continue;
        };
        if (net.dev(), net.ino()) != (ns.dev(), ns.ino()) {
            continue;
        }
        let Some(u) = usage::read(&Source::Process(pid)) else {
            continue;
        };
        let t = total.get_or_insert(usage::Usage {
            cpu_seconds: 0.0,
            memory_bytes: 0,
        });
        t.cpu_seconds += u.cpu_seconds;
        t.memory_bytes += u.memory_bytes;
    }
    total
}

/// Prometheus text exposition (0.0.4). A family with no samples is left out.
fn text(families: &[Family]) -> String {
    let mut out = String::new();
    for f in families.iter().filter(|f| !f.samples.is_empty()) {
        let _ = writeln!(out, "# HELP {} {}", f.name, f.help);
        let _ = writeln!(out, "# TYPE {} {}", f.name, f.kind);
        for (labels, value) in &f.samples {
            let block: Vec<String> = labels
                .iter()
                .map(|(k, v)| format!("{k}=\"{}\"", escape(v)))
                .collect();
            let _ = writeln!(out, "{}{{{}}} {value}", f.name, block.join(","));
        }
    }
    out
}

fn escape(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_render_as_prometheus_text_with_entity_labels() {
        let mut f = Family::new("vxedge_node_memory_bytes", "gauge", "Memory.");
        f.samples.push((
            vec![
                ("entity", "car/front/ecu1".into()),
                ("source", "cgroup".into()),
            ],
            512000.0,
        ));
        let empty = Family::new("vxedge_slice_backlog_bytes", "gauge", "Unused.");
        assert_eq!(
            text(&[f, empty]),
            "# HELP vxedge_node_memory_bytes Memory.\n# TYPE vxedge_node_memory_bytes gauge\n\
             vxedge_node_memory_bytes{entity=\"car/front/ecu1\",source=\"cgroup\"} 512000\n"
        );
        assert_eq!(escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }

    /// A namespace's cost is its processes' together: this test's own namespace holds at least
    /// this process, so it reads some memory; a path that is no namespace reads nothing.
    #[test]
    fn a_namespace_sums_the_processes_in_it() {
        let own = namespace_usage(Path::new("/proc/self/ns/net")).expect("this process is in it");
        let me = usage::read(&Source::Process(std::process::id() as i32)).unwrap();
        assert!(own.memory_bytes >= me.memory_bytes, "{own:?} {me:?}");
        assert!(own.cpu_seconds >= 0.0);
        assert_eq!(namespace_usage(Path::new("/nonexistent/ns")), None);
    }

    #[test]
    fn a_gate_schedule_serves_no_overlimits() {
        assert!(slice_family_served(OVERLIMITS, false));
        assert!(!slice_family_served(OVERLIMITS, true));
        assert!(slice_family_served("vxedge_slice_sent_bytes_total", true));
        assert!(slice_family_served("vxedge_slice_backlog_packets", true));
    }

    #[test]
    fn with_nothing_active_only_the_observer_is_reported() {
        let sh = Shell {
            netns: None,
            escalate: false,
        };
        let page = render(
            None,
            &sh,
            std::path::Path::new("/nonexistent"),
            vxedge_core::instance::Instance::FIRST,
        );
        assert!(
            page.contains("vxedge_process_cpu_seconds_total{entity=\"host\",process=\"vxedged\"}")
        );
        assert!(!page.contains("vxedge_node_"));
    }
    #[test]
    fn a_target_page_names_its_slot_and_a_plain_target() {
        let first = vxedge_core::instance::Instance::FIRST;
        assert_eq!(
            target_of(&format!("/runs/{first}/targets/10.119.1.11:9470/metrics")),
            Some((first, "10.119.1.11:9470".to_string()))
        );
        assert_eq!(target_of(&format!("/runs/{first}/targets//metrics")), None);
        assert_eq!(
            target_of(&format!("/runs/{first}/targets/a:1/x/metrics")),
            None
        );
        assert_eq!(target_of(&format!("/runs/{first}/metrics")), None);
        assert_eq!(page_of(&format!("/runs/{first}/targets/a:1/metrics")), None);
    }

    /// A target that answers is its body; one that answers another status, or nothing, is why.
    #[test]
    fn a_node_target_is_read_or_says_why_not() {
        use std::io::{Read as _, Write as _};
        let serve = |status: &'static str| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap().to_string();
            std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let body = "vxtest_frames_total 7\n";
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
            addr
        };
        assert_eq!(
            fetch_at(&serve("200 OK")).unwrap(),
            "vxtest_frames_total 7\n"
        );
        assert!(
            fetch_at(&serve("404 Not Found"))
                .unwrap_err()
                .contains("404")
        );
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = dead.local_addr().unwrap().to_string();
        drop(dead);
        assert!(fetch_at(&addr).unwrap_err().starts_with("no answer"));
    }

    /// Only a target the experiment declares, on a container node's address, has a page: an
    /// undeclared port on a node's address, an address no node has and the host have none.
    #[test]
    fn only_a_declared_target_on_a_container_node_is_read() {
        const WORKSPACE: &str = r#"
kind: vehicle
id: car
zones: { front: {} }
devices:
  ecu1: { role: zone-controller, zone: front, backend: container }
  ecu2: { role: zone-controller, zone: front, backend: container }
functions:
  f1: { deployed_on: ecu1 }
links:
  - { id: l1, endpoints: [{ node: ecu1, port: eth0, ip: 10.1.0.2/24 }], slice: adas }
  - { id: l2, endpoints: [{ node: ecu2, port: eth0, ip: 10.1.0.3/24 }], slice: adas }
---
kind: baseline
id: bl
parts:
  - { ref: 'ghcr.io/vxedge/parts/vxprobe', digest: 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', kind: container, target_ids: f1 }
---
kind: experiment
id: e1
vehicles: [car]
baseline: bl
network:
  slices:
    - { id: adas, mode: vlan, vlan: 101 }
telemetry:
  prometheus:
    scrape_targets: ["10.1.0.2:9801", "10.1.0.3:9802", "127.0.0.1:9900"]
    optional_scrape_targets: ["10.1.0.2:9803"]
"#;
        let model = vxedge_core::model::load_workspace_yaml(WORKSPACE).unwrap();
        let gateway =
            GatewayPlan::from_model(&model, vxedge_core::instance::Instance::FIRST).unwrap();
        let node = |t: &str| node_of_target(&model, &gateway, Path::new("/"), t);
        for declared in ["10.1.0.2:9801", "10.1.0.2:9803"] {
            let (id, _, image) = node(declared).unwrap_or_else(|| panic!("{declared}"));
            assert_eq!(id, "ecu1");
            assert!(image, "ecu1 runs a part image");
        }
        let (id, runtime_name, image) = node("10.1.0.3:9802").unwrap();
        assert_eq!(id, "ecu2");
        assert!(!image, "ecu2 is a bare namespace");
        assert!(!runtime_name.is_empty());
        for refused in [
            "10.1.0.2:9999",
            "10.1.0.3:9999",
            "127.0.0.1:9900",
            "10.9.9.9:9801",
        ] {
            assert_eq!(node(refused), None, "{refused}");
        }
    }
}
