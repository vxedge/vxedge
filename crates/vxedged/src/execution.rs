//! Operator policy for campaign admission. Never move a task or change host policy.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};
use vxedge_core::containers::LazyClient;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    #[default]
    Development,
    Controlled,
    Scientific,
}

impl Profile {
    pub fn configured() -> Result<Self, String> {
        match std::env::var("VXEDGE_EXECUTION_PROFILE") {
            Err(std::env::VarError::NotPresent) => Ok(Self::Development),
            Ok(s) => Self::parse(&s),
            Err(e) => Err(e.to_string()),
        }
    }

    fn parse(s: &str) -> Result<Self, String> {
        match s {
            "development" => Ok(Self::Development),
            "controlled" => Ok(Self::Controlled),
            "scientific" => Ok(Self::Scientific),
            _ => {
                Err("VXEDGE_EXECUTION_PROFILE must be development, controlled or scientific".into())
            }
        }
    }

    pub fn guarded(self) -> bool {
        self != Self::Development
    }

    pub fn validate(self, unlocked: bool, digest: &str) -> Result<(), String> {
        if self == Self::Scientific && (unlocked || digest.is_empty()) {
            return Err("scientific campaigns require a locked package".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Sample {
    pub unix_ms: i64,
    pub cpus: String,
    pub partition: String,
    pub cpu_pressure: String,
    pub inventory_ms: Option<u64>,
}

impl Sample {
    pub fn same_placement(&self, other: &Self) -> bool {
        self.cpus == other.cpus && self.partition == other.partition
    }
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path)
        .map(|s| s.trim().to_owned())
        .map_err(|e| format!("cannot verify {}: {e}", path.display()))
}

fn cpus(text: &str) -> Result<BTreeSet<u32>, String> {
    let mut set = BTreeSet::new();
    for range in text.split(',') {
        let (lo, hi) = range.split_once('-').unwrap_or((range, range));
        let parse = |s: &str| s.parse::<u32>().map_err(|_| "invalid CPU list".to_string());
        let (lo, hi) = (parse(lo)?, parse(hi)?);
        if hi < lo || hi > 1_048_575 {
            return Err("invalid CPU range".into());
        }
        set.extend(lo..=hi);
    }
    Ok(set)
}

fn cgroup(proc_dir: &Path) -> Result<PathBuf, String> {
    let raw = read(&proc_dir.join("cgroup"))?;
    let rel = raw
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .ok_or("cgroup v2 required")?;
    if Path::new(rel)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("cannot resolve host CPU partition".into());
    }
    Ok(Path::new("/sys/fs/cgroup").join(rel))
}

fn partition(
    group: &Path,
    root: &Path,
    topology: &Path,
    profile: Profile,
) -> Result<(PathBuf, Sample), String> {
    for dir in group.ancestors().take_while(|d| *d != root) {
        let kind = read(&dir.join("cpuset.cpus.partition"))?;
        if kind == "member" {
            continue;
        }
        if kind != "isolated" && (kind != "root" || profile == Profile::Scientific) {
            return Err(format!("ineligible CPU partition: {kind}"));
        }
        let mask = read(&dir.join("cpuset.cpus.effective"))?;
        let selected = cpus(&mask)?;
        if selected != cpus(&read(&dir.join("cpuset.cpus.exclusive.effective"))?)? {
            return Err("partition CPUs are not exclusive".into());
        }
        if profile == Profile::Scientific {
            for cpu in &selected {
                let siblings = topology.join(format!("cpu{cpu}/topology/thread_siblings_list"));
                if !cpus(&read(&siblings)?)?.is_subset(&selected) {
                    return Err(format!("CPU {cpu} has a sibling outside the partition"));
                }
            }
        }
        let pressure = read(&dir.join("cpu.pressure"))?;
        if !pressure
            .lines()
            .any(|l| l.starts_with("some ") && l.contains("total="))
        {
            return Err("missing CPU pressure counters".into());
        }
        return Ok((
            dir.to_owned(),
            Sample {
                unix_ms: crate::jobs::now_ms(),
                cpus: mask,
                partition: kind,
                cpu_pressure: pressure,
                inventory_ms: None,
            },
        ));
    }
    Err("campaign requires a dedicated non-root CPU partition".into())
}

pub fn observe(profile: Profile) -> Result<(PathBuf, Sample), String> {
    partition(
        &cgroup(Path::new("/proc/self"))?,
        Path::new("/sys/fs/cgroup"),
        Path::new("/sys/devices/system/cpu"),
        profile,
    )
}

pub async fn inventory(client: &LazyClient) -> Result<u64, String> {
    let start = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(5), async {
        client.get().await?.check_inventory().await
    })
    .await
    .map_err(|_| "Podman inventory timed out after 5 seconds".to_string())?
    .map_err(|e| format!("Podman inventory failed: {e}"))?;
    Ok(start.elapsed().as_millis() as u64)
}

pub async fn check_groups(
    client: &LazyClient,
    groups: &[String],
    expected: &Path,
) -> Result<(), String> {
    if groups.is_empty() {
        return Ok(());
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        let client = client.get().await.map_err(|e| e.to_string())?;
        for name in groups {
            let group = client.group_status(name).await.map_err(|e| e.to_string())?;
            if group.infra.is_none() || group.members.is_empty() {
                return Err(format!("incomplete container group {name}"));
            }
            for container in group.infra.iter().chain(&group.members) {
                let pid = client
                    .running_pid(&container.id)
                    .await
                    .ok_or_else(|| format!("cannot inspect {}", container.name))?;
                let path = cgroup(&Path::new("/proc").join(pid.to_string()))?;
                if !path.starts_with(expected) {
                    return Err(format!("{} outside campaign CPU partition", container.name));
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| "container placement check timed out".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn inventory_rejects_a_stalled_list_after_negotiation() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("test.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).contains("/version "));
            let body = r#"{"ApiVersion":"1.41","Version":"5.7.0"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            drop(stream);
            let (mut stream, _) = listener.accept().await.unwrap();
            let n = stream.read(&mut buf).await.unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).contains("/containers/json"));
            stream
        });
        let client = LazyClient::at(socket);
        let err = inventory(&client).await.unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        let _held_open = tokio::time::timeout(Duration::from_secs(1), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn explicit_policy_and_lock() {
        assert!(!Profile::default().guarded());
        assert!(Profile::parse("controlled").unwrap().guarded());
        assert!(Profile::parse("scienfitic").is_err());
        assert!(Profile::Scientific.validate(true, "sha256:a").is_err());
        assert!(Profile::Scientific.validate(false, "").is_err());
        assert!(Profile::Scientific.validate(false, "sha256:a").is_ok());
        assert!(cpus("1-0").is_err());
        assert!(cpus("").is_err());
    }

    #[test]
    fn require_valid_exclusive_partition_and_whole_cores() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("test");
        fs::create_dir(&dir).unwrap();
        let check = |profile| partition(&dir, root, root, profile);
        assert!(partition(root, root, root, Profile::Controlled).is_err());
        let put = |name: &str, value: &str| fs::write(dir.join(name), value).unwrap();
        put("cpuset.cpus.partition", "root");
        put("cpuset.cpus.effective", "2,6");
        put("cpuset.cpus.exclusive.effective", "2");
        put("cpu.pressure", "some avg10=0.00 total=4");
        assert!(check(Profile::Controlled).is_err());
        put("cpuset.cpus.exclusive.effective", "2,6");
        assert!(check(Profile::Controlled).is_ok());
        assert!(check(Profile::Scientific).is_err());
        put("cpuset.cpus.partition", "isolated");
        for n in [2, 6] {
            let topo = root.join(format!("cpu{n}/topology"));
            fs::create_dir_all(&topo).unwrap();
            fs::write(topo.join("thread_siblings_list"), "2,6").unwrap();
        }
        assert!(check(Profile::Scientific).is_ok());
        put("cpuset.cpus.effective", "2");
        put("cpuset.cpus.exclusive.effective", "2");
        assert!(check(Profile::Scientific).is_err());
        put("cpuset.cpus.partition", "root invalid (no cpu)");
        assert!(check(Profile::Controlled).is_err());
    }
}
