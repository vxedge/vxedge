//! `WorkspaceService` and `HostService`: what `up` would do, and what this host can run.
//!
//! [`preflight`] is the one list of checks `up` runs before touching the host. `vehicle up` and
//! `experiment up` refuse on its first problem, and `Plan` reports all of them, so the two cannot
//! disagree about whether a workspace would come up.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tonic::{Request, Response, Status};

use vxedge_api::v1::host_service_server::HostService;
use vxedge_api::v1::workspace_service_server::WorkspaceService;
use vxedge_api::v1::{
    BackendCapability, HostCapabilities, HostCapabilitiesRequest, HostCheck, HostGpu, PlanProblem,
    PlannedService, WorkspacePlan, WorkspacePlanRequest,
};
use vxedge_core::containers::LazyClient;
use vxedge_core::gateway::GatewayPlan;
use vxedge_core::model::{Backend, Experiment};
use vxedge_core::package::BackendProbe;
use vxedge_core::pkg::{RunPackage, RunRefusal};
use vxedge_core::zones::NodePlan;

use crate::errors::{self, R};
use crate::services::GatewaySvc;

/// What `up` found before touching the host.
#[derive(Default)]
pub(crate) struct Preflight {
    pub problems: Vec<PlanProblem>,
    pub checks: Vec<HostCheck>,
    /// The backends probed for `requires.backends`, kept so `Plan` asks Podman once.
    pub backends: Option<Vec<BackendProbe>>,
    /// What the run will record about its `vxp/1` package, when the package checks passed.
    pub package: Option<RunPackage>,
}

impl Preflight {
    fn check(&mut self, name: &str, failure: Option<(R, String, String)>) {
        let passed = failure.is_none();
        let detail = match failure {
            Some((reason, subject, detail)) => {
                self.problems.push(PlanProblem {
                    reason: reason as i32,
                    subject,
                    detail: detail.clone(),
                });
                detail
            }
            None => String::new(),
        };
        self.checks.push(HostCheck {
            name: name.to_string(),
            passed,
            detail,
        });
    }

    /// The refusal `up` gives: its first problem.
    pub fn refusal(&self) -> Option<Status> {
        let p = self.problems.first()?;
        let reason = R::try_from(p.reason).unwrap_or(R::Unspecified);
        Some(match reason {
            R::BackendUnavailable => errors::unavailable(reason, p.detail.clone()),
            _ => errors::precondition(reason, p.detail.clone()),
        })
    }
}

fn lines(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| format!("  {}", p.display()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The host trust policy and the cache its verification records live in, set once at start.
static HOST_TRUST: std::sync::OnceLock<(vxedge_core::trust::TrustPolicy, PathBuf)> =
    std::sync::OnceLock::new();

pub(crate) fn set_host_trust(policy: vxedge_core::trust::TrustPolicy, cache_dir: PathBuf) {
    let _ = HOST_TRUST.set((policy, cache_dir));
}

/// The `vxp/1` package checks `up` makes, as a refusal: the lock (unless `unlocked`), whether the
/// package packs, and the host trust policy. Shared by the preflight and the gateway's own `up`,
/// which records the result. Inline manifests and directories without a `vxp.yaml` pass the
/// package checks with nothing to record, and are refused only by a policy that requires
/// signatures.
pub(crate) fn package_run(
    dir: Option<&Path>,
    unlocked: bool,
) -> Result<Option<RunPackage>, (R, String)> {
    let package = match dir {
        None => None,
        Some(dir) => vxedge_core::pkg::run_package(dir, unlocked).map_err(|e| {
            let reason = match e {
                RunRefusal::LockMismatch { .. } => R::LockMismatch,
                RunRefusal::Package(_) => R::WorkspaceInvalid,
            };
            (reason, e.to_string())
        })?,
    };
    if let Some((policy, cache_dir)) = HOST_TRUST.get() {
        policy
            .check(cache_dir, package.as_ref().map(|p| p.digest.as_str()))
            .map_err(|detail| (R::SignatureInvalid, detail))?;
    }
    Ok(package)
}

/// The host trust policy's verdict on a package digest (`None` for no package), as `up` applies
/// it. Without a policy that requires signatures, every package passes.
pub(crate) fn trust_check(digest: Option<&str>) -> Result<(), String> {
    match HOST_TRUST.get() {
        Some((policy, cache_dir)) => policy.check(cache_dir, digest),
        None => Ok(()),
    }
}

/// An entity as `Plan` reports it.
pub(crate) fn planned_entity(
    e: vxedge_core::entities::EntityRecord,
) -> vxedge_api::v1::PlannedEntity {
    vxedge_api::v1::PlannedEntity {
        path: e.path,
        kind: e.kind.as_str().to_string(),
        role: e.role.unwrap_or_default(),
        backend: e.backend.unwrap_or_default(),
        payloads: e
            .payloads
            .into_iter()
            .map(|p| vxedge_api::v1::EntityPayload {
                r#ref: p.reference,
                digest: p.digest.unwrap_or_default(),
            })
            .collect(),
        scrape_targets: e.scrape_targets,
        logs: e
            .logs
            .into_iter()
            .map(|l| vxedge_api::v1::EntityLog {
                stream: l.stream,
                path: l.path.to_string_lossy().into_owned(),
            })
            .collect(),
    }
}

/// The vxAPI reason for a typed-intent problem.
fn intent_reason(kind: vxedge_core::intent::ProblemKind) -> R {
    match kind {
        vxedge_core::intent::ProblemKind::Parameter => R::ParameterInvalid,
        vxedge_core::intent::ProblemKind::Criterion => R::CriterionInvalid,
        vxedge_core::intent::ProblemKind::Measurement => R::MeasurementInvalid,
        vxedge_core::intent::ProblemKind::Scenario => R::ScenarioInvalid,
        vxedge_core::intent::ProblemKind::Check => R::CheckInvalid,
    }
}

/// Something one host has once, whatever the slot (`ARCHITECTURE.md` §6.0.5): what it is, for
/// the message, and the value two runs must not share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostWide {
    FiveG,
    ListenPort(u16),
    Vxlan {
        vni: u32,
        port: u16,
    },
    Adopted(String),
    /// A port a host-process service (no `on:`) listens on.
    HostPort(u16),
}

impl HostWide {
    fn clashes(&self, other: &HostWide) -> bool {
        self == other
    }

    fn describe(&self) -> String {
        match self {
            HostWide::FiveG => "`s-nssai` slices (the host has one 5G core)".into(),
            HostWide::ListenPort(p) => format!("WireGuard listen port {p}"),
            HostWide::Vxlan { vni, port } => format!("VXLAN VNI {vni} on port {port}"),
            HostWide::Adopted(i) => format!("host interface `{i}`"),
            HostWide::HostPort(p) => format!("host port {p}, which a service listens on"),
        }
    }
}

/// What `model`, run in slot `instance`, holds that one host has once.
pub(crate) fn host_wide(
    model: &Experiment,
    instance: vxedge_core::instance::Instance,
) -> Vec<HostWide> {
    let mut held = Vec::new();
    if model
        .slices
        .iter()
        .any(|s| s.mode == vxedge_core::model::SliceMode::SNssai)
    {
        held.push(HostWide::FiveG);
    }
    for t in &model.tunnels {
        match t.kind {
            vxedge_core::model::TunnelKind::Wireguard => {
                held.extend(t.listen_port.map(HostWide::ListenPort));
            }
            vxedge_core::model::TunnelKind::Vxlan => {
                held.extend(t.vni.map(|vni| HostWide::Vxlan {
                    vni,
                    port: t.dstport.unwrap_or(4789),
                }));
            }
        }
    }
    // A service that runs as a host process listens in the host's namespace.
    for def in model.services.values().filter(|d| d.on.is_none()) {
        if def.service_type == vxedge_core::services::ServiceType::Ota {
            let listen = def
                .config
                .as_ref()
                .and_then(|c| c.get("listen"))
                .and_then(|l| l.as_str())
                .unwrap_or("0.0.0.0:9900");
            held.extend(
                listen
                    .rsplit_once(':')
                    .and_then(|(_, p)| p.parse().ok())
                    .map(HostWide::HostPort),
            );
        }
    }
    let Ok(gateway) = GatewayPlan::from_model(model, instance) else {
        return held;
    };
    held.extend(
        gateway
            .endpoints
            .iter()
            .filter(|e| e.kind == vxedge_core::gateway::plan::EndpointKind::Adopted)
            .map(|e| HostWide::Adopted(e.name.clone())),
    );
    // Far sides are not here: each run's live in its own uplink-side namespace, `vxh<s>`. A
    // device end a traffic profile puts on the host (its zone down) is checked when that traffic
    // starts, since `up` brings the zone up and the traffic then runs inside the node.
    held
}

/// The first thing `mine` holds that another run's `theirs` already does: what it is, and the
/// run that holds it.
pub(crate) fn held_by_other_run(
    mine: &[HostWide],
    theirs: &[(String, Vec<HostWide>)],
) -> Option<(String, String)> {
    mine.iter().find_map(|m| {
        theirs.iter().find_map(|(run, held)| {
            held.iter()
                .any(|h| h.clashes(m))
                .then(|| (m.describe(), run.clone()))
        })
    })
}

/// Every check `up` makes before it touches the host, in the order it makes them.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn preflight(
    verb: &str,
    who: &str,
    model: &Experiment,
    nodes: &[NodePlan],
    dir: Option<&Path>,
    unlocked: bool,
    scope: &crate::scope::RunScope,
    cache_dir: &Path,
    gateway: &GatewaySvc,
) -> Preflight {
    let runtime_dir = scope.dir.as_path();
    let mut pf = Preflight::default();
    let workspace = dir.unwrap_or_else(|| Path::new("."));

    // The daemon reads a directory as joined documents, which carry no `vxp.yaml`, so the
    // descriptor's agreement with them is checked here, from the directory itself, with the
    // same function `experiment validate` uses. Document errors are not repeated: the model
    // build already reported them.
    let package = dir.and_then(|d| match vxedge_core::Workspace::load(d) {
        Ok(ws) => {
            let problems = ws.package_problems();
            (!problems.is_empty()).then(|| {
                let detail = problems
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ");
                (R::WorkspaceInvalid, detail)
            })
        }
        // A newer schema is its own reason, so an agent can tell "upgrade vxedge" from "fix the
        // descriptor" without reading the sentence.
        Err(vxedge_core::WorkspaceError::Package(
            e @ vxedge_core::DiscoverError::UnsupportedSchema { .. },
        )) => Some((R::PackageSchemaUnsupported, e.to_string())),
        Err(vxedge_core::WorkspaceError::Package(e)) => Some((R::WorkspaceInvalid, e.to_string())),
        Err(_) => None,
    });
    pf.check(
        "package descriptor",
        package.map(|(reason, detail)| (reason, model.id.clone(), detail)),
    );

    // Typed intent and measurements, checked before any host question: a bad criterion fails
    // here, in a second, not after an hour of trials. Every problem is listed, each under its own
    // reason. Measurements are checked against the model, which knows each end's backend.
    let mut measured = vxedge_core::measurements::problems(model);
    if measured.is_empty() {
        // Where each measurement runs, and what each guest it reaches declares, read from the
        // bundles already on this host.
        let (m, n, c) = (model.clone(), nodes.to_vec(), cache_dir.to_path_buf());
        measured = tokio::task::spawn_blocking(move || {
            vxedge_core::measurements::run::placement_problems(&m, &n, &c)
        })
        .await
        .unwrap_or_default();
    }
    let intent = dir.and_then(|d| vxedge_core::Workspace::load(d).ok());
    if intent.is_some() || !measured.is_empty() {
        let mut problems = intent.map(|ws| ws.intent_problems()).unwrap_or_default();
        problems.extend(measured);
        for p in &problems {
            pf.problems.push(PlanProblem {
                reason: intent_reason(p.kind) as i32,
                subject: model.id.clone(),
                detail: p.to_string(),
            });
        }
        pf.checks.push(HostCheck {
            name: "typed intent".to_string(),
            passed: problems.is_empty(),
            detail: problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; "),
        });
    }

    let version = crate::services::preflight_vxedge_version(dir).err();
    pf.check(
        "vxedge version",
        version.map(|s| {
            (
                R::VxedgeVersionUnsupported,
                model.id.clone(),
                s.message().to_string(),
            )
        }),
    );

    let (unmet, probed) = host_requirements(dir).await;
    pf.backends = probed;
    pf.check(
        "host requirements",
        unmet.map(|detail| (R::HostRequirementUnmet, model.id.clone(), detail)),
    );
    // Asked only of a workspace that declares a gate schedule, so every other run's checks are
    // the ones it always had.
    if model.shaping.is_some() {
        let taprio = tokio::task::spawn_blocking(vxedge_core::package::kernel_has_taprio)
            .await
            .unwrap_or(false);
        pf.check("gate schedule", taprio_problem(model, taprio));
    }
    // Likewise only for a workspace that declares time sync.
    if model.time_sync.is_some() {
        let sh = gateway.shell.clone();
        let grandmaster =
            tokio::task::spawn_blocking(move || vxedge_core::gptp::can_run_grandmaster(&sh))
                .await
                .unwrap_or(false);
        pf.check("time sync", gptp_problem(model, grandmaster));
    }
    // And only for a workspace with a CAN bus.
    if vxedge_core::can::is_declared(model) {
        let (m, d, instance) = (model.clone(), dir.map(Path::to_path_buf), scope.instance);
        let (lacks, routes) = tokio::task::spawn_blocking(move || {
            (
                vxedge_core::package::kernel_lacks_can(),
                crate::experiment::can_plan(&m, d.as_deref(), instance).err(),
            )
        })
        .await
        .unwrap_or_else(|e| (Vec::new(), Some(format!("the check panicked: {e}"))));
        pf.check("CAN bus", can_problem(model, &lacks));
        pf.check(
            "CAN routes",
            routes.map(|detail| (R::WorkspaceInvalid, model.id.clone(), detail)),
        );
    }
    let missing = missing_simulators(dir);
    pf.check(
        "simulators",
        (!missing.is_empty()).then(|| {
            (
                R::SimulatorUnavailable,
                model.id.clone(),
                format!(
                    "the package's `requires.simulator` names {}, and this host has none of its \
                     executables on vxedged's PATH (HostService.Capabilities lists the simulators \
                     it has)",
                    missing
                        .iter()
                        .map(|s| format!("`{s}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        }),
    );

    // After the descriptor and host checks, so `up` refuses a package this daemon cannot run for
    // that reason first. Hashes every input once, as `pkg lock --check` does.
    let owned = dir.map(Path::to_path_buf);
    let package = tokio::task::spawn_blocking(move || package_run(owned.as_deref(), unlocked))
        .await
        .unwrap_or_else(|e| Err((R::WorkspaceInvalid, format!("package check panicked: {e}"))));
    let package = match package {
        Ok(found) => {
            pf.package = found;
            None
        }
        Err((reason, detail)) => Some((reason, model.id.clone(), detail)),
    };
    pf.check("package lock", package);

    // The run in this slot, if any, must be this workspace's own. Another workspace's run is in
    // another slot, and one being brought up meanwhile holds the lifecycle claim, which refuses
    // or queues this `up` before it starts.
    let active = gateway.active_on_host(scope).await;
    let target = crate::experiment::check_active_target(
        verb,
        active
            .as_ref()
            .map(|(id, dir)| (id.as_str(), dir.as_path())),
        &model.id,
        dir,
    )
    .err();
    pf.check(
        "active workspace",
        target.map(|s| (R::WrongWorkspace, model.id.clone(), s.message().to_string())),
    );

    let (plans, instance) = (nodes.to_vec(), scope.instance);
    let foreign =
        tokio::task::spawn_blocking(move || vxedge_core::zones::foreign_objects(instance, &plans))
            .await
            .unwrap_or_default();
    pf.check(
        "other vehicles",
        (!foreign.is_empty()).then(|| {
            (
                R::ForeignWorkload,
                model.id.clone(),
                format!(
                    "this host is running what `{}` does not declare: {}. Another vehicle is up, \
                     possibly under a daemon with a different runtime dir, and `{verb}` would act on \
                     its gateway. Run it from that workspace, or bring that vehicle down first",
                    who,
                    foreign.join(", ")
                ),
            )
        }),
    );

    // A traffic profile whose end is a VM's tap has nowhere to run its generator (§6.0.5): refused
    // here, before `up` starts anything, not when its traffic starts.
    let on_tap = GatewayPlan::from_model(model, scope.instance)
        .ok()
        .and_then(|g| vxedge_core::traffic::TrafficPlan::from_model(model, &g).err())
        .filter(|e| matches!(e, vxedge_core::traffic::TrafficPlanError::EndOnTap { .. }));
    pf.check(
        "traffic profiles",
        on_tap.map(|e| (R::WorkspaceInvalid, model.id.clone(), e.to_string())),
    );

    // What one host has once, held by another run, refuses this one (`ARCHITECTURE.md` §6.0.5).
    let others: Vec<(vxedge_core::instance::Instance, String, Experiment)> = {
        let st = gateway.state.lock().await;
        st.runs
            .iter()
            .filter(|(i, _)| **i != scope.instance)
            .filter_map(|(i, r)| {
                let a = r.active.as_ref()?;
                Some((*i, a.model.id.clone(), a.model.clone()))
            })
            .collect()
    };
    let mut theirs: Vec<(String, Vec<HostWide>)> = others
        .iter()
        .map(|(i, id, m)| (format!("`{id}` in slot {i}"), host_wide(m, *i)))
        .collect();
    // A campaign between two trials has no run up, and still holds what its next trial needs.
    let root = gateway.runtime_dir.clone();
    for i in vxedge_core::instance::Instance::all() {
        if i == scope.instance || others.iter().any(|(o, ..)| *o == i) {
            continue;
        }
        let Some(campaign) = crate::scope::reserved_by(&root, i) else {
            continue;
        };
        let Some(record) = crate::campaign_run::read(&root, &campaign) else {
            continue;
        };
        let dir = PathBuf::from(&record.workspace);
        let Ok(text) = vxedge_core::Workspace::read_text(&dir) else {
            continue;
        };
        let Ok(m) = vxedge_core::model::load_yaml(&text) else {
            continue;
        };
        theirs.push((
            format!("campaign `{campaign}` in slot {i}"),
            host_wide(&m, i),
        ));
    }
    let mine = host_wide(model, scope.instance);
    pf.check(
        "host-wide resources",
        held_by_other_run(&mine, &theirs).map(|(what, run)| {
            (
                R::HeldByRun,
                model.id.clone(),
                format!("{what} is held by run {run}; one host has it once"),
            )
        }),
    );

    let config = model
        .services
        .values()
        .find_map(|def| vxedge_core::services::check_config(def).err());
    pf.check(
        "service configs",
        config.map(|e| (R::WorkspaceInvalid, model.id.clone(), e.to_string())),
    );

    let placed = model
        .services
        .values()
        .filter(|s| s.on.is_some())
        .find_map(|def| vxedge_core::services::placed_spec(def, workspace, cache_dir).err());
    pf.check(
        "placed services",
        placed.map(|e| {
            let text = e.to_string();
            let reason = if text.contains("artifact store") {
                R::ArtifactStoreMissing
            } else {
                R::WorkspaceInvalid
            };
            (reason, model.id.clone(), text)
        }),
    );

    let images = local_images(model, nodes);
    let image_problem = if images.is_empty() {
        None
    } else {
        match LazyClient::user().get().await {
            Err(e) => Some((R::BackendUnavailable, "podman".to_string(), e.to_string())),
            Ok(client) => {
                let mut missing = Vec::new();
                let mut failure = None;
                for image in &images {
                    match client.image_present(image).await {
                        Ok(true) => {}
                        Ok(false) => missing.push(format!("  {image}")),
                        Err(e) => {
                            failure = Some((R::BackendUnavailable, image.clone(), e.to_string()));
                            break;
                        }
                    }
                }
                failure.or_else(|| {
                    (!missing.is_empty()).then(|| {
                        (
                            R::LocalImageMissing,
                            model.id.clone(),
                            format!(
                                "`{}` runs local images that are not in this host's Podman store:\n{}\n\
                                 A `localhost/` image is built per host. Build it with the \
                                 workspace's build script, then run `{verb}` again.",
                                who,
                                missing.join("\n")
                            ),
                        )
                    })
                })
            }
        }
    };
    pf.check("local images", image_problem);

    let bundles = dir
        .map(|d| vxedge_core::zones::missing_local_bundles(model, d))
        .unwrap_or_default();
    pf.check(
        "guest bundles",
        (!bundles.is_empty()).then(|| {
            (
                R::LocalBundleMissing,
                model.id.clone(),
                format!(
                    "`{}` boots a local guest bundle that has not been built on this host:\n{}\n\
                     A bundle embeds the host kernel, so it is built per host and never published. \
                     Build it with `<vxparts>/parts/zone/linux/stack/probe-bundle/build.sh <dir \
                     above>` (needs busybox-static and a readable /boot/vmlinuz-$(uname -r); see \
                     that part's README), then run `{verb}` again.",
                    who,
                    lines(&bundles)
                ),
            )
        }),
    );

    let modules = dir
        .map(|d| vxedge_core::zones::missing_local_modules(model, d))
        .unwrap_or_default();
    pf.check(
        "capsule modules",
        (!modules.is_empty()).then(|| {
            (
                R::CapsuleModuleMissing,
                model.id.clone(),
                format!(
                    "`{}` runs a capsule module that is not on this host:\n{}\nBuild the module, \
                     or correct the part's `ref`, then run `{verb}` again.",
                    who,
                    lines(&modules)
                ),
            )
        }),
    );

    let socket = nodes
        .iter()
        .filter(|n| n.backend == Backend::CloudHypervisor)
        .find_map(|n| {
            vxedge_core::zones::ch_socket_too_long(n, runtime_dir).map(|e| (n.node_id.clone(), e))
        });
    pf.check(
        "socket paths",
        socket.map(|(node, e)| (R::RuntimeDirTooLong, node, e)),
    );

    let pinned_containers: Vec<&NodePlan> = nodes
        .iter()
        .filter(|n| n.backend == Backend::Container && !n.pinned_cpus.is_empty())
        .collect();
    pf.check(
        "container pinning",
        container_pinning_problem(
            &pinned_containers,
            vxedge_core::containers::cpuset_available,
        ),
    );
    pf.check("attach pinning", attach_pinning_problem(nodes));
    pf
}

/// [`taprio_problem`] and [`gptp_problem`] as the refusal `GatewayService.Up` gives, which
/// applies the gateway without the shared [`preflight`]: the same checks, so it refuses with
/// HOST_REQUIREMENT_UNMET instead of failing at `tc` or at the grandmaster's start. Each probe is
/// asked only of a workspace that declares its block.
pub(crate) fn gateway_up_refusal(
    model: &Experiment,
    has_taprio: impl FnOnce() -> bool,
    can_run_grandmaster: impl FnOnce() -> bool,
) -> Option<Status> {
    let shaping = model
        .shaping
        .as_ref()
        .and_then(|_| taprio_problem(model, has_taprio()));
    let time_sync = || {
        model
            .time_sync
            .as_ref()
            .and_then(|_| gptp_problem(model, can_run_grandmaster()))
    };
    let (reason, _, detail) = shaping.or_else(time_sync)?;
    Some(errors::precondition(reason, detail))
}

/// `network.time_sync`'s grandmaster runs as root in the bridge's network namespace, started
/// through `sudo -n nsenter` unless vxedged's commands already run as root
/// (`vxedge_core::gptp`). A host where sudo refuses that without a password is refused before
/// anything is provisioned.
fn gptp_problem(model: &Experiment, can_run_grandmaster: bool) -> Option<(R, String, String)> {
    let time_sync = model.time_sync.as_ref()?;
    (!can_run_grandmaster).then(|| {
        (
            R::HostRequirementUnmet,
            model.id.clone(),
            format!(
                "`network.time_sync` (`kind: {}`) runs the gateway's grandmaster `ptp4l` as root \
                 on the bridge's ports, started with `sudo -n nsenter`, and sudo on this host \
                 refuses `nsenter` without a password (or has no `nsenter`). Add nsenter to the \
                 deploying user's NOPASSWD sudoers entry, as the 5G pods need. \
                 HostService.Capabilities reports `gptp`. Nothing was provisioned.",
                time_sync.kind.as_str()
            ),
        )
    })
}

/// `network.shaping` renders through the kernel's `taprio` qdisc, so a host whose kernel has none
/// is refused before anything is provisioned.
fn taprio_problem(model: &Experiment, has_taprio: bool) -> Option<(R, String, String)> {
    let shaping = model.shaping.as_ref()?;
    (!has_taprio).then(|| {
        (
            R::HostRequirementUnmet,
            model.id.clone(),
            format!(
                "`network.shaping` (`kind: {}`) renders as the kernel's `taprio` qdisc, and this \
                 host's kernel has none: no `sch_taprio` module is loaded, built in or installed \
                 for it (`CONFIG_NET_SCH_TAPRIO`). HostService.Capabilities reports `taprio`. \
                 Nothing was provisioned.",
                shaping.kind.as_str()
            ),
        )
    })
}

/// A CAN bus is a `vxcan` pair, and its sockets come from `can_raw`, so a host whose kernel lacks
/// either is refused before anything is provisioned. `lacks` names the missing modules.
fn can_problem(model: &Experiment, lacks: &[&str]) -> Option<(R, String, String)> {
    (!lacks.is_empty()).then(|| {
        (
            R::HostRequirementUnmet,
            model.id.clone(),
            format!(
                "a `kind: can` link needs the kernel's `vxcan` and `can_raw` modules, and this \
                 host's kernel has no {}: not loaded, built in or installed for it. Install the \
                 package that holds this kernel's extra modules, then check with `modprobe {}`. \
                 HostService.Capabilities reports `can`. Nothing was provisioned.",
                lacks
                    .iter()
                    .map(|m| format!("`{m}`"))
                    .collect::<Vec<_>>()
                    .join(" or "),
                lacks[0]
            ),
        )
    })
}

/// An `attach` device runs on its platform's own stack, whose processes vxedge does not start, so
/// it has nothing to apply `realtime.pinned_cpus` to. The pins are refused rather than dropped.
fn attach_pinning_problem(nodes: &[NodePlan]) -> Option<(R, String, String)> {
    let n = nodes
        .iter()
        .find(|n| n.backend == Backend::Attach && !n.pinned_cpus.is_empty())?;
    Some((
        R::HostRequirementUnmet,
        n.node_id.clone(),
        format!(
            "`{}` declares `realtime.pinned_cpus`, but it is an `attach` device: its platform starts \
             its processes, and vxedge does not pin them. Pin them in the adapter's own `start`, or \
             drop the pins.",
            n.node_id
        ),
    ))
}

/// A container device's `realtime.pinned_cpus` is applied as the containers' cpuset, so it is
/// refused before anything starts when it cannot be: on a node with no image (a host process in
/// a namespace, which vxedge does not pin), or when Podman cannot use the `cpuset` controller.
fn container_pinning_problem(
    pinned: &[&NodePlan],
    cpuset_available: impl Fn() -> bool,
) -> Option<(R, String, String)> {
    if let Some(n) = pinned.iter().find(|n| n.image.is_none()) {
        return Some((
            R::HostRequirementUnmet,
            n.node_id.clone(),
            format!(
                "`{}` declares `realtime.pinned_cpus`, but it runs a host process in a network \
                 namespace, which vxedge does not pin. Give it a container image, or drop the pins.",
                n.node_id
            ),
        ));
    }
    let n = pinned.first()?;
    (!cpuset_available()).then(|| {
        (
            R::HostRequirementUnmet,
            n.node_id.clone(),
            format!(
                "`{}` declares `realtime.pinned_cpus`, applied as its containers' cpuset, but this \
                 user's Podman has no `cpuset` cgroup controller. Delegate it to the user service \
                 (systemd `Delegate=cpu cpuset io memory pids` in a `user@.service` drop-in, then \
                 log in again), run vxedged as root, or drop the pins.",
                n.node_id
            ),
        )
    })
}

/// Every `localhost/` image the workspace runs: payloads and everything placed on a device.
pub(crate) fn local_images(model: &Experiment, nodes: &[NodePlan]) -> BTreeSet<String> {
    all_images(model, nodes)
        .into_iter()
        .filter(|i| i.starts_with("localhost/"))
        .collect()
}

fn all_images(model: &Experiment, nodes: &[NodePlan]) -> BTreeSet<String> {
    let payloads = nodes.iter().filter_map(|n| n.image.clone());
    let placed = model.member_images().map(str::to_string);
    let gptp = vxedge_core::gptp::gptp_images(model)
        .into_iter()
        .map(str::to_string);
    payloads.chain(placed).chain(gptp).collect()
}

/// What a package's `requires` asks of this host and does not get, **before** anything is
/// provisioned: every unmet requirement, joined, and the backend probes taken on the way.
///
/// Daemon-side on purpose: the host that matters is the one doing the provisioning, and a
/// CLI-side check asks the wrong machine the moment `--endpoint` points elsewhere. An inline
/// manifest, or a bare directory of documents, has no descriptor, so nothing is checked and
/// nothing is claimed.
async fn host_requirements(dir: Option<&Path>) -> (Option<String>, Option<Vec<BackendProbe>>) {
    let Some(found) = dir.and_then(|d| vxedge_core::discover(d).ok()) else {
        return (None, None);
    };
    let requires = found.package.host_requires();
    // Podman is asked only when the package names backends.
    let probed = if requires.backends.is_empty() {
        None
    } else {
        Some(backend_probes().await)
    };
    let host = vxedge_core::package::HostCapabilities {
        backends: probed.clone().unwrap_or_default(),
        ..tokio::task::spawn_blocking(vxedge_core::package::HostCapabilities::probe)
            .await
            .unwrap_or_default()
    };
    let unmet = requires
        .check(found.package.id.as_str(), &host)
        .err()
        .map(|unmet| {
            unmet
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        });
    (unmet, probed)
}

/// The simulators the package at `dir` requires that this host does not have.
fn missing_simulators(dir: Option<&Path>) -> Vec<String> {
    let Some(found) = dir.and_then(|d| vxedge_core::discover(d).ok()) else {
        return Vec::new();
    };
    let host = vxedge_core::package::HostCapabilities {
        simulators: vxedge_core::scenario::available_simulators(),
        ..Default::default()
    };
    found.package.host_requires().missing_simulators(&host)
}

pub struct PlanSvc {
    pub gateway: Arc<GatewaySvc>,
    pub runtime_dir: PathBuf,
    /// The part cache, where a published artifact store would be fetched to.
    pub cache_dir: PathBuf,
}

fn on_path(binary: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(binary).is_file()))
}

/// What this host can run, from the checks `up` itself makes: Podman for container nodes (the
/// preflight's image check), the emulator the qemu-microvm backend starts, and the GPU probe a
/// workspace's `requires` is checked against.
async fn backends() -> (Vec<BackendCapability>, Option<HostGpu>) {
    let probes = backend_probes().await;
    let gpu = tokio::task::spawn_blocking(|| vxedge_core::package::HostCapabilities::probe().gpu)
        .await
        .unwrap_or_default()
        .map(|g| HostGpu {
            compute_capability: g.compute_cap,
            vram_mib: g.vram_mib,
        });
    (probes.iter().map(capability).collect(), gpu)
}

fn capability(p: &BackendProbe) -> BackendCapability {
    BackendCapability {
        backend: crate::status::node_backend(p.backend) as i32,
        available: p.unavailable.is_none(),
        detail: p.unavailable.clone().unwrap_or_default(),
    }
}

/// Whether each backend can run here, and why not when it cannot.
async fn backend_probes() -> Vec<BackendProbe> {
    let podman = LazyClient::user()
        .get()
        .await
        .map(|_| ())
        .map_err(|e| e.to_string());
    tokio::task::spawn_blocking(move || probe_backends(podman))
        .await
        .unwrap_or_default()
}

fn probe_backends(podman: Result<(), String>) -> Vec<BackendProbe> {
    let kvm = Path::new("/dev/kvm").exists();
    let entry = |backend: Backend, available: bool, detail: String| BackendProbe {
        backend,
        unavailable: (!available).then_some(detail),
    };
    let qemu = vxedge_core::zones::QEMU_MICROVM_BIN;
    let container = match (&podman, on_path("ip")) {
        (Err(e), _) => format!("Podman did not answer: {e}"),
        (Ok(()), _) => "`ip` (iproute2) is not on PATH".to_string(),
    };
    vec![
        entry(
            Backend::Container,
            podman.is_ok() && on_path("ip"),
            container,
        ),
        entry(
            Backend::QemuMicrovm,
            kvm && on_path(qemu),
            format!("needs /dev/kvm and `{qemu}` on PATH"),
        ),
        entry(
            Backend::Libvirt,
            on_path("virsh"),
            "`virsh` is not on PATH".to_string(),
        ),
        entry(
            Backend::CloudHypervisor,
            kvm && vxedge_core::zones::ch_available(),
            "needs /dev/kvm and cloud-hypervisor".to_string(),
        ),
        entry(
            Backend::WasmCapsule,
            vxedge_core::zones::capsule_runner_available(),
            "no `vxcapsule` runner beside vxedged, on PATH or in VXEDGE_CAPSULE_BIN".to_string(),
        ),
        // An adapter's commands run through `sh`; what they need is the platform's business.
        entry(
            Backend::Attach,
            on_path("sh"),
            "`sh` is not on PATH".to_string(),
        ),
        // Emulated, never accelerated: no KVM needed.
        entry(
            Backend::QemuMcu,
            on_path(vxedge_core::zones::QEMU_MCU_BIN),
            format!("needs `{}` on PATH", vxedge_core::zones::QEMU_MCU_BIN),
        ),
    ]
}

#[tonic::async_trait]
impl WorkspaceService for PlanSvc {
    async fn plan(
        &self,
        req: Request<WorkspacePlanRequest>,
    ) -> Result<Response<WorkspacePlan>, Status> {
        let (yaml, _, dir) =
            crate::services::resolve_manifest(req.get_ref().manifest.as_ref()).await?;
        let invalid = |detail: String| WorkspacePlan {
            valid: false,
            problems: vec![PlanProblem {
                reason: R::WorkspaceInvalid as i32,
                subject: "workspace".to_string(),
                detail,
            }],
            ..Default::default()
        };
        let model = match vxedge_core::model::load_workspace_yaml(&yaml) {
            Ok(m) => m,
            Err(e) => return Ok(Response::new(invalid(e.to_string()))),
        };
        // The slot `up` would take, so the plan names what `up` would create.
        let instance = match crate::scope::choose(
            &self.runtime_dir,
            dir.as_deref(),
            None,
            crate::scope::Asker::default(),
        ) {
            Ok(i) => i,
            Err(e) => {
                use tonic_types::StatusExt;
                let reason = e
                    .get_error_details()
                    .error_info()
                    .and_then(|i| R::from_str_name(&i.reason))
                    .unwrap_or(R::HeldByRun);
                return Ok(Response::new(WorkspacePlan {
                    valid: false,
                    problems: vec![PlanProblem {
                        reason: reason as i32,
                        subject: "instance".to_string(),
                        detail: e.message().to_string(),
                    }],
                    ..Default::default()
                }));
            }
        };
        let scope = crate::scope::RunScope::new(&self.runtime_dir, instance);
        let planned = GatewayPlan::from_model(&model, instance)
            .map_err(|e| e.to_string())
            .and_then(|gw| {
                vxedge_core::zones::plan_nodes_from_model(
                    &model,
                    &gw,
                    dir.as_deref().unwrap_or_else(|| Path::new(".")),
                )
                .map_err(|e| e.to_string())
            });
        let nodes = match planned {
            Ok(n) => n,
            Err(e) => return Ok(Response::new(invalid(e))),
        };
        let who = model
            .entities
            .first()
            .map(|e| e.id.clone())
            .unwrap_or_else(|| model.id.clone());
        let pf = preflight(
            "up",
            &who,
            &model,
            &nodes,
            dir.as_deref(),
            req.get_ref().unlocked,
            &scope,
            &self.cache_dir,
            &self.gateway,
        )
        .await;
        let probes = match pf.backends {
            Some(p) => p,
            None => backend_probes().await,
        };
        let mut host_checks = pf.checks;
        for p in probes
            .into_iter()
            .filter(|p| nodes.iter().any(|n| n.backend == p.backend))
        {
            host_checks.push(HostCheck {
                name: format!("backend {}", p.backend.as_str()),
                passed: p.unavailable.is_none(),
                detail: p.unavailable.unwrap_or_default(),
            });
        }
        let mut services: Vec<PlannedService> = model
            .services
            .values()
            .map(|s| PlannedService {
                vxid: s.id.clone(),
                service_type: s.service_type.as_str().to_string(),
                on: s.on.clone().unwrap_or_default(),
                image: s.image.url.clone(),
            })
            .collect();
        if let Some(plane) = &model.signal_plane {
            services.push(PlannedService {
                vxid: vxedge_core::services::KUKSA_MEMBER.to_string(),
                service_type: "signal-plane".to_string(),
                on: plane.kuksa.on.clone(),
                image: plane.kuksa.image.url.clone(),
            });
        }
        Ok(Response::new(WorkspacePlan {
            valid: pf.problems.is_empty(),
            problems: pf.problems,
            nodes: nodes.iter().map(crate::status::node_spec).collect(),
            services,
            images: all_images(&model, &nodes).into_iter().collect(),
            host_checks,
            entities: crate::telemetry::entities(&model, &scope.dir, instance)
                .into_iter()
                .map(planned_entity)
                .collect(),
        }))
    }
}

#[tonic::async_trait]
impl HostService for PlanSvc {
    async fn capabilities(
        &self,
        _: Request<HostCapabilitiesRequest>,
    ) -> Result<Response<HostCapabilities>, Status> {
        let (backends, gpu) = backends().await;
        Ok(Response::new(HostCapabilities {
            backends,
            part_kinds: vec![
                "container".into(),
                "bundle".into(),
                "wasm".into(),
                "attach".into(),
            ],
            max_runs: 1,
            gpu,
            package_schemas: vxedge_core::package::KNOWN_SCHEMAS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            simulators: vxedge_core::scenario::available_simulators(),
            taprio: tokio::task::spawn_blocking(vxedge_core::package::kernel_has_taprio)
                .await
                .unwrap_or(false),
            gptp: {
                let sh = self.gateway.shell.clone();
                tokio::task::spawn_blocking(move || vxedge_core::gptp::can_run_grandmaster(&sh))
                    .await
                    .unwrap_or(false)
            },
            can: tokio::task::spawn_blocking(|| {
                vxedge_core::package::kernel_lacks_can().is_empty()
            })
            .await
            .unwrap_or(false),
        }))
    }
}

#[cfg(test)]
mod can_tests {
    use super::*;

    /// A kernel without a module refuses a CAN bus by the module's name; one with both does not.
    #[test]
    fn a_host_without_a_can_module_is_refused_by_name() {
        let model = vxedge_core::model::load_yaml(
            "kind: experiment\nid: e1\nvehicles: [v1]\n---\nkind: vehicle\nid: v1\n",
        )
        .unwrap();
        let (reason, subject, detail) = can_problem(&model, &["vxcan"]).unwrap();
        assert_eq!(reason, R::HostRequirementUnmet);
        assert_eq!(subject, "e1");
        assert!(detail.contains("has no `vxcan`") && detail.contains("modprobe vxcan"));
        assert!(can_problem(&model, &[]).is_none());
    }
}

#[cfg(test)]
mod pinning_tests {
    use super::*;

    fn node(image: Option<&str>, pinned: Vec<u32>) -> NodePlan {
        NodePlan {
            instance: vxedge_core::instance::Instance::FIRST,
            zone_id: "z".into(),
            node_id: "n1".into(),
            role: vxedge_core::model::DeviceRole::Ecu,
            backend: Backend::Container,
            ethernet: Some(vxedge_core::zones::plan::EthernetPort {
                endpoint: "vz-n1".into(),
                peer: "vzp-n1".into(),
                kind: vxedge_core::gateway::plan::EndpointKind::Veth,
                vlan: 100,
                slice: Some("adas".into()),
                ip_cidr: Some("10.100.0.9/24".into()),
                extra_cidrs: Vec::new(),
            }),
            can: Vec::new(),
            bundle: None,
            remote_bundle: None,
            image: image.map(String::from),
            run: Default::default(),
            module: None,
            pinned_cpus: pinned,
            qemu: Default::default(),
        }
    }

    #[test]
    fn unpinned_containers_need_nothing() {
        assert!(container_pinning_problem(&[], || false).is_none());
    }

    #[test]
    fn a_pinned_image_container_needs_the_cpuset_controller() {
        let n = node(Some("img"), vec![8]);
        assert!(container_pinning_problem(&[&n], || true).is_none());
        let (reason, subject, detail) = container_pinning_problem(&[&n], || false).unwrap();
        assert_eq!(reason, R::HostRequirementUnmet);
        assert_eq!(subject, "n1");
        assert!(detail.contains("cpuset"), "{detail}");
    }

    #[test]
    fn a_pinned_attach_node_is_refused_and_an_unpinned_one_is_not() {
        let mut n = node(None, Vec::new());
        n.backend = Backend::Attach;
        assert!(attach_pinning_problem(std::slice::from_ref(&n)).is_none());
        n.pinned_cpus = vec![3];
        let (reason, subject, detail) = attach_pinning_problem(&[n]).unwrap();
        assert_eq!(reason, R::HostRequirementUnmet);
        assert_eq!(subject, "n1");
        assert!(detail.contains("attach"), "{detail}");
    }

    #[test]
    fn a_pinned_host_process_node_is_refused_whatever_the_host() {
        let n = node(None, vec![8]);
        let (_, _, detail) = container_pinning_problem(&[&n], || true).unwrap();
        assert!(detail.contains("host process"), "{detail}");
    }
}

#[cfg(test)]
mod shaping_tests {
    use super::*;

    const SHAPED: &str = r#"
kind: experiment
id: exp-tsn
vehicles: [veh]
network:
  slices:
    - { id: adas, mode: vlan, vlan: 101 }
  shaping:
    kind: gate-schedule
    windows:
      - { id: adas, open: [adas], duration_us: 10000 }
      - { id: rest, open: [default], duration_us: 90000 }
---
kind: vehicle
id: veh
devices: {}
"#;

    /// A host without `taprio` refuses a gate schedule with HOST_REQUIREMENT_UNMET; one with it,
    /// or a workspace without a schedule, is not asked.
    #[test]
    fn a_gate_schedule_needs_taprio() {
        let shaped = vxedge_core::model::load_yaml(SHAPED).unwrap();
        let (reason, subject, detail) = taprio_problem(&shaped, false).expect("refused");
        assert_eq!(reason, R::HostRequirementUnmet);
        assert_eq!(subject, "exp-tsn");
        assert!(detail.contains("taprio"), "{detail}");
        assert!(taprio_problem(&shaped, true).is_none());

        let plain = vxedge_core::model::load_yaml(
            &SHAPED.replace(
                "  shaping:\n    kind: gate-schedule\n    windows:\n      - { id: adas, open: [adas], duration_us: 10000 }\n      - { id: rest, open: [default], duration_us: 90000 }\n",
                "",
            ),
        )
        .unwrap();
        assert!(plain.shaping.is_none());
        assert!(taprio_problem(&plain, false).is_none());
    }

    /// `GatewayService.Up` refuses the same way `Plan` and `experiment up` do, and asks the host
    /// only about a workspace with a gate schedule.
    #[test]
    fn gateway_up_refuses_a_gate_schedule_without_taprio() {
        use tonic_types::StatusExt;
        let shaped = vxedge_core::model::load_yaml(SHAPED).unwrap();
        let refusal =
            gateway_up_refusal(&shaped, || false, || panic!("not asked")).expect("refused");
        assert_eq!(refusal.code(), tonic::Code::FailedPrecondition);
        assert_eq!(
            refusal.get_error_details().error_info().unwrap().reason,
            "ERROR_REASON_HOST_REQUIREMENT_UNMET"
        );
        assert!(refusal.message().contains("taprio"));
        assert!(gateway_up_refusal(&shaped, || true, || panic!("not asked")).is_none());

        let mut plain = shaped.clone();
        plain.shaping = None;
        assert!(
            gateway_up_refusal(&plain, || panic!("not asked"), || panic!("not asked")).is_none()
        );
    }
}

#[cfg(test)]
mod time_sync_tests {
    use super::*;

    const SYNCED: &str = r#"
kind: experiment
id: exp-gptp
vehicles: [veh]
baseline: bl
network:
  slices:
    - { id: adas, mode: vlan, vlan: 101 }
  time_sync: { kind: gptp, followers: [ecu1] }
---
kind: vehicle
id: veh
zones: { central: {} }
devices:
  ecu1: { role: ecu, zone: central, backend: container }
functions:
  f-ecu: { deployed_on: ecu1 }
links:
  - { id: l1, endpoints: [{ node: ecu1, port: eth0, ip: 10.1.0.2/24 }], slice: adas }
---
kind: baseline
id: bl
parts:
  - { ref: localhost/vxedge/probe:1, target_ids: f-ecu }
"#;

    /// A host that cannot start the grandmaster refuses time sync with HOST_REQUIREMENT_UNMET;
    /// one that can, or a workspace without the block, is not refused.
    #[test]
    fn time_sync_needs_a_host_that_can_start_the_grandmaster() {
        let synced = vxedge_core::model::load_yaml(SYNCED).unwrap();
        let (reason, subject, detail) = gptp_problem(&synced, false).expect("refused");
        assert_eq!(reason, R::HostRequirementUnmet);
        assert_eq!(subject, "exp-gptp");
        assert!(detail.contains("sudo -n nsenter"), "{detail}");
        assert!(gptp_problem(&synced, true).is_none());
        let mut plain = synced.clone();
        plain.time_sync = None;
        assert!(gptp_problem(&plain, false).is_none());
    }

    /// `GatewayService.Up` refuses the same way `Plan` and `experiment up` do, and probes the host
    /// only for a workspace with time sync.
    #[test]
    fn gateway_up_refuses_time_sync_it_cannot_run() {
        use tonic_types::StatusExt;
        let synced = vxedge_core::model::load_yaml(SYNCED).unwrap();
        let refusal =
            gateway_up_refusal(&synced, || panic!("not asked"), || false).expect("refused");
        assert_eq!(refusal.code(), tonic::Code::FailedPrecondition);
        assert_eq!(
            refusal.get_error_details().error_info().unwrap().reason,
            "ERROR_REASON_HOST_REQUIREMENT_UNMET"
        );
        assert!(refusal.message().contains("time_sync"));
        assert!(gateway_up_refusal(&synced, || panic!("not asked"), || true).is_none());
        let mut plain = synced.clone();
        plain.time_sync = None;
        assert!(
            gateway_up_refusal(&plain, || panic!("not asked"), || panic!("not asked")).is_none()
        );
    }

    /// The linuxptp image is one the run starts, so a Plan lists it with the rest.
    #[test]
    fn the_linuxptp_image_is_one_of_the_runs_images() {
        let synced = vxedge_core::model::load_yaml(SYNCED).unwrap();
        assert!(all_images(&synced, &[]).contains(vxedge_core::gptp::LINUXPTP_IMAGE));
        let mut plain = synced.clone();
        plain.time_sync = None;
        assert!(!all_images(&plain, &[]).contains(vxedge_core::gptp::LINUXPTP_IMAGE));
    }
}

#[cfg(test)]
mod host_wide_tests {
    use super::*;

    #[test]
    fn what_one_host_has_once_is_named_with_the_run_that_holds_it() {
        let theirs = vec![(
            "`car` in slot 0".to_string(),
            vec![HostWide::FiveG, HostWide::ListenPort(51820)],
        )];
        let (what, run) = held_by_other_run(&[HostWide::ListenPort(51820)], &theirs).expect("held");
        assert!(
            what.contains("51820") && run.contains("slot 0"),
            "{what} {run}"
        );
        assert!(held_by_other_run(&[HostWide::ListenPort(51821)], &theirs).is_none());
        assert!(held_by_other_run(&[HostWide::FiveG], &theirs).is_some());
        assert!(
            held_by_other_run(
                &[HostWide::Vxlan { vni: 7, port: 4789 }],
                &[("x".into(), vec![HostWide::Vxlan { vni: 7, port: 4790 }])]
            )
            .is_none(),
            "a VNI on another port is another tunnel"
        );
        assert!(
            held_by_other_run(
                &[HostWide::Adopted("cvd-etap-01".into())],
                &[("aaos".into(), vec![HostWide::Adopted("cvd-etap-01".into())])]
            )
            .is_some()
        );
    }
}
