//! vxAPI service implementations. GatewayService, ZoneService and ComputeService are live
//! end-to-end: gateway Up provisions bridge/VLAN/HTB, zone/compute Up run nodes under their
//! packaging backend (container / qemu-microvm / libvirt) — the same lifecycle for both,
//! addressed by role rather than by a difference in provisioning (see `ComputeSvc`'s own doc).

use sha2::Digest;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use tokio_stream::Stream;
use tonic::{Request, Response, Status};

use vxedge_api::v1::compute_service_server::ComputeService;
use vxedge_api::v1::event_service_server::EventService;
use vxedge_api::v1::gateway_service_server::GatewayService;
use vxedge_api::v1::job_service_server::JobService;
use vxedge_api::v1::manifest_ref::Source;
use vxedge_api::v1::nos_check_service_server::NosCheckService;
use vxedge_api::v1::svc_service_server::SvcService;
use vxedge_api::v1::traffic_service_server::TrafficService;
use vxedge_api::v1::zone_service_server::ZoneService;
use vxedge_api::v1::{
    ComputeApplyRequest, ComputeDownRequest, ComputeListRequest, ComputeListResponse,
    ComputeRemoveRequest, ComputeUpRequest, Event, GatewayApplyRequest, GatewayDownRequest,
    GatewayStatus, GatewayStatusRequest, GatewayUpRequest, GetJobRequest, ImagePushRequest,
    ImagePushResponse, ImpairmentStatus, IngressFilterStatus, Job, JobCancelRequest,
    JobListRequest, JobListResponse, ManifestRef, NodeStatus, NosCheckDownRequest, NosCheckStatus,
    NosCheckStatusRequest, NosCheckUpRequest, NosCheckVerifyRequest, ResourceKind, ResourceState,
    ResourceStatus, RunRef, SliceStatus, SubscribeRequest, SvcDownRequest, SvcStatusRequest,
    SvcUpRequest, TrafficDownRequest, TrafficStatus, TrafficStatusRequest, TrafficUpRequest,
    TunnelStatus, WatchJobRequest, ZoneApplyRequest, ZoneDownRequest, ZoneListRequest,
    ZoneListResponse, ZoneRemoveRequest, ZoneUpRequest,
};
use vxedge_core::Workspace;
use vxedge_core::containers::LazyClient;
use vxedge_core::fiveg::{self, FiveGLifecycleConfig, FiveGPlan};
use vxedge_core::gateway::{self, GatewayPlan, Shell};
use vxedge_core::package::RunningKernel;
use vxedge_core::pkg::RunPackage;
use vxedge_core::traffic::{self, TrafficPlan};
use vxedge_core::zones::{self, NodePlan};

use crate::audit::Audit;
use crate::events::EventBus;
use crate::jobs::{JobEngine, is_terminal, now_ms};

/// The experiment a successful `gateway up` registered: the built model, where it came from,
/// and the plans derived from it. Consumed by zone verbs, cleared by `gateway down`.
///
/// The **model** is held, not the YAML it was built from. It used to be the document, so every
/// zone verb re-parsed it — the same workspace built, validated and invariant-checked once per
/// RPC, with a `Status::internal("stored manifest no longer models")` arm for a failure that
/// could only mean the daemon had corrupted its own state. Holding the value makes the active
/// experiment a thing the daemon *knows* rather than a string it re-derives, and it is the
/// what let the experiment's `services`, `telemetry` and `results` blocks become typed fields.
pub struct ActiveExperiment {
    pub model: vxedge_core::model::Experiment,
    /// The workspace this was built from. Bundles and relative part refs resolve against it, so
    /// it travels with the model rather than being recomputed per verb.
    pub dir: PathBuf,
    /// Checksum of the source documents, for audit records and results provenance.
    pub sha256: String,
}

/// One run's view of its experiment: set by a successful `gateway up`, consumed by zone verbs,
/// cleared by `gateway down`.
#[derive(Default)]
pub struct RunState {
    pub gateway: Option<GatewayPlan>,
    pub active: Option<ActiveExperiment>,
    /// Set alongside `gateway` whenever the experiment's `network.slices`
    /// include any `mode: s-nssai` — the fiveg CN/RAN pods' desired state,
    /// for `down`/`status` to act on without re-planning.
    pub fiveg: Option<FiveGPlan>,
}

static NO_RUN: RunState = RunState {
    gateway: None,
    active: None,
    fiveg: None,
};

/// Daemon-wide view: every run on the host, by its instance slot (`ARCHITECTURE.md` §6.0.5).
#[derive(Default)]
pub struct EdgeState {
    pub runs: std::collections::BTreeMap<vxedge_core::instance::Instance, RunState>,
}

impl EdgeState {
    /// The run in slot `instance`, empty when there is none.
    pub fn run(&self, instance: vxedge_core::instance::Instance) -> &RunState {
        self.runs.get(&instance).unwrap_or(&NO_RUN)
    }

    pub fn run_mut(&mut self, instance: vxedge_core::instance::Instance) -> &mut RunState {
        self.runs.entry(instance).or_default()
    }
}

pub type SharedState = Arc<tokio::sync::Mutex<EdgeState>>;

/// Resolve a ManifestRef to (yaml, sha256, source dir), enforcing the
/// checksum guard when the caller supplied one.
/// Just the YAML, for callers that resolve once and pass the document on (`ExperimentSvc`).
pub(crate) async fn resolve_manifest_yaml(mref: &ManifestRef) -> Result<String, Status> {
    resolve_manifest(Some(mref)).await.map(|(yaml, _, _)| yaml)
}

/// The workspace directory a `ManifestRef` names, if it names one. An inline manifest has no
/// directory and therefore no `vxp.yaml`.
pub(crate) async fn resolve_manifest_dir(mref: &ManifestRef) -> Option<PathBuf> {
    resolve_manifest(Some(mref))
        .await
        .ok()
        .and_then(|(_, _, d)| d)
}

/// Refuse a package whose `requires.vxedge` range excludes this daemon. Pure: the version is
/// this binary's own.
pub(crate) fn preflight_vxedge_version(dir: Option<&std::path::Path>) -> Result<(), Status> {
    let Some(found) = dir.and_then(|d| vxedge_core::discover(d).ok()) else {
        return Ok(());
    };
    let Some(range) = found.package.vxedge_range() else {
        return Ok(());
    };
    let ours = semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("crate version is SemVer");
    if range.matches(&ours) {
        return Ok(());
    }
    Err(crate::errors::precondition(
        crate::errors::R::VxedgeVersionUnsupported,
        format!(
            "package `{}` requires vxedge `{range}`, and this daemon is {ours}. Nothing was \
             provisioned. Run it on a vxedge inside that range, or use a package version built \
             for this one.",
            found.package.id.as_str()
        ),
    ))
}

/// The algorithm behind the identity [`resolve_manifest`] computes: the workspace rule when there
/// is a directory, the plain SHA-256 of the document for a manifest passed inline without one.
pub(crate) fn identity_algorithm(dir: Option<&Path>) -> &'static str {
    match dir {
        Some(_) => vxedge_core::IdentityAlgorithm::CURRENT.as_str(),
        None => "sha256",
    }
}

/// [`identity_algorithm`] for the active experiment, whose `dir` is `.` when it came inline.
fn active_identity_algorithm(a: &ActiveExperiment) -> &'static str {
    identity_algorithm((a.dir != Path::new(".")).then_some(a.dir.as_path()))
}

pub(crate) async fn resolve_manifest(
    mref: Option<&ManifestRef>,
) -> Result<(String, String, Option<PathBuf>), Status> {
    let mref = mref.ok_or_else(|| {
        crate::errors::invalid(
            crate::errors::R::InvalidRequest,
            "a manifest is required (pass --manifest <path> on the CLI)",
        )
    })?;
    let (yaml, dir) = match &mref.source {
        Some(Source::Path(path)) if PathBuf::from(path).is_dir() => {
            (read_workspace(path).await?, Some(PathBuf::from(path)))
        }
        Some(Source::Path(path)) => {
            let yaml = tokio::fs::read_to_string(path).await.map_err(|e| {
                crate::errors::invalid(
                    crate::errors::R::WorkspaceInvalid,
                    format!("cannot read manifest `{path}` on the daemon host: {e}"),
                )
            })?;
            (yaml, PathBuf::from(path).parent().map(PathBuf::from))
        }
        Some(Source::Package(digest)) => {
            let dir = crate::package::cached_dir(digest)?;
            (read_workspace(&dir.to_string_lossy()).await?, Some(dir))
        }
        Some(Source::InlineYaml(yaml)) => {
            // See ManifestRef.resolved_dir's own doc comment (common.proto): set only by
            // ExperimentService's own stage orchestration, carrying the workspace directory
            // the inline document was actually read from. Without it, a local `kind: bundle`
            // ref or baseline part resolves against the daemon process's own cwd instead —
            // found live 2026-08-04, `zone up` after `experiment up --stage gateway`.
            let dir = (!mref.resolved_dir.is_empty()).then(|| PathBuf::from(&mref.resolved_dir));
            (yaml.clone(), dir)
        }
        None => {
            return Err(crate::errors::invalid(
                crate::errors::R::InvalidRequest,
                "manifest has no source (path or inline_yaml)",
            ));
        }
    };
    // The workspace identity rule (`ARCHITECTURE.md` §13), not a hash of the concatenated
    // documents: a sandbox's local parts, assets and scripts are part of what ran, and an
    // identity that ignored them would call two different experiments the same. An inline
    // manifest has no directory, so it falls back to hashing what it was actually given.
    let sha256 = match &dir {
        Some(root) => Workspace::identity(root).map(|i| i.value).map_err(|e| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("workspace `{}`: {e}", root.display()),
            )
        })?,
        None => hex::encode(sha2::Sha256::digest(yaml.as_bytes())),
    };
    if !mref.sha256.is_empty() && mref.sha256 != sha256 {
        return Err(crate::errors::precondition(
            crate::errors::R::ChecksumMismatch,
            format!(
                "manifest checksum mismatch: expected {}, got {sha256}",
                mref.sha256
            ),
        ));
    }
    Ok((yaml, sha256, dir))
}

/// A `ManifestRef.path` pointing at a **directory** is a §6.0 workspace: read its documents
/// into one `---`-separated string.
///
/// The daemon used to *lower* a workspace into a §6.1 manifest here, because the provisioning
/// layer consumed §6.1. It consumes the domain model now, and a workspace is several documents
/// that `Workspace::from_yaml` reads directly, so the transformation — and the whole second
/// schema it targeted — is gone. Concatenating rather than passing the directory keeps the one
/// property lowering was carrying: `ExperimentSvc` resolves once and hands the *same document*
/// to every sub-RPC, so `up` cannot fan out to a topology that changed underneath it.
///
/// The reproducibility checksum therefore covers exactly the documents that were read.
pub(crate) async fn read_workspace(dir: &str) -> Result<String, Status> {
    let root = PathBuf::from(dir);
    tokio::task::spawn_blocking(move || {
        let bad = |e: String| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("workspace `{}`: {e}", root.display()),
            )
        };
        // The same document set `Workspace::load` reads, so the `vxp.yaml` descriptor is never
        // joined as a document.
        let text = Workspace::read_text(&root).map_err(|e| bad(e.to_string()))?;
        if text.is_empty() {
            return Err(bad("no `*.yaml` documents here".to_string()));
        }
        Ok(text)
    })
    .await
    .map_err(|e| Status::internal(format!("workspace task panicked: {e}")))?
}

pub(crate) mod hex {
    pub fn encode(bytes: impl AsRef<[u8]>) -> String {
        bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Workspace documents → checked domain model. The daemon's single entry point for manifest
/// text, whether it arrived as a directory (concatenated by [`read_workspace`]) or inline.
fn parse_to_model(yaml: &str) -> Result<vxedge_core::model::Experiment, String> {
    vxedge_core::model::load_yaml(yaml).map_err(|e| e.to_string())
}

/// Re-parses `yaml` to compile its `mode: s-nssai` slices, if any. Only
/// called when `GatewayPlan.snssai_slice_ids` is non-empty, so a real error
/// here (bad `s_nssai` block, duplicate SST/SD, ...) is a genuine manifest
/// problem, not the "no s-nssai slices" case (already ruled out by the
/// caller) — surfaced as a hard `Up` failure rather than silently skipped.
fn parse_and_fiveg_plan(yaml: &str) -> Result<FiveGPlan, String> {
    FiveGPlan::from_model(&parse_to_model(yaml)?).map_err(|e| e.to_string())
}

/// Run a blocking gateway operation off the async runtime.
async fn blocking<T, E, F>(work: F) -> Result<T, E>
where
    T: Send + 'static,
    E: From<String> + Send + 'static,
    F: FnOnce() -> Result<T, E> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| E::from(format!("gateway task panicked: {e}")))?
}

/// What a node's up or down event says about where it runs.
fn node_event(np: &vxedge_core::zones::NodePlan) -> String {
    match &np.ethernet {
        Some(p) => format!("{:?} on {} (vlan {})", np.backend, p.endpoint, p.vlan),
        None => format!("{:?} with no gateway port", np.backend),
    }
}

/// A zone backend error as a job failure, keeping the reason an agent can act on.
fn zone_failure(e: zones::backend::ZoneBackendError) -> crate::jobs::JobFailure {
    let reason = match &e {
        zones::backend::ZoneBackendError::PortGone { .. } => crate::errors::R::NodePortGone,
        zones::backend::ZoneBackendError::NetOps(n) => host_requirement(n),
        _ => crate::errors::R::Unspecified,
    };
    crate::jobs::JobFailure::new(reason, e.to_string())
}

/// A gateway stage's error as a job failure. What the host lacks (a sudo rule, or the
/// capability to enter the run's uplink-side namespace) is `HOST_REQUIREMENT_UNMET`.
fn gateway_failure(e: gateway::netops::NetOpsError) -> crate::jobs::JobFailure {
    crate::jobs::JobFailure::new(host_requirement(&e), e.to_string())
}

fn host_requirement(e: &gateway::netops::NetOpsError) -> crate::errors::R {
    use gateway::netops::NetOpsError as E;
    match e {
        E::NoSudo { .. } | E::CannotEnterNetns { .. } => crate::errors::R::HostRequirementUnmet,
        _ => crate::errors::R::Unspecified,
    }
}

#[derive(Clone, Copy)]
enum Verb {
    Apply,
    /// `unlocked` skips the `vxp.lock` check (`up --unlocked`).
    Up {
        unlocked: bool,
    },
    Down,
}

pub struct GatewaySvc {
    pub engine: JobEngine,
    pub audit: Arc<Audit>,
    pub shell: Shell,
    /// Active experiment (plan + manifest). Set on up, cleared on down; lost
    /// on daemon restart, in which case Status degrades honestly.
    pub state: SharedState,
    /// Where fiveg renders its config set (`<runtime_dir>/fiveg-config`).
    /// Requires `vxedged` deployed as an **unprivileged** process (never
    /// `sudo vxedged`, never setcap — see [`Shell::escalate`]'s doc comment)
    /// with a cached or NOPASSWD `sudo` for `ip`/`bridge`/`tc`/`nsenter`:
    /// running the whole daemon as root switches `podman` to root's own
    /// separate rootless-podman identity, the exact bug found live
    /// 2026-07-17 running `sudo cargo test` (see `fiveg::lifecycle`'s module
    /// doc comment). `TESTBED-SETUP.md` documents the sudoers requirement.
    pub runtime_dir: PathBuf,
    /// The daemon's one Podman API client, connected on first fiveg use.
    pub containers: LazyClient,
}

/// What `gateway up` leaves on disk: which workspace owns the host's gateway. A daemon restart
/// empties `EdgeState` and leaves the gateway running, so this is how the next daemon knows.
fn active_record(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("active.json")
}

/// The manifest `up` provisioned a run from, beside its `active.json`: the exact document the
/// gateway was handed, so a vehicle's holds its synthesized experiment too.
pub(crate) fn snapshot_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("manifest.yaml")
}

/// A run as its `up` left it: the record and the manifest snapshot. `down`, status, the fleet view
/// and a restarted daemon read the run from here rather than from its workspace, which may have
/// been edited, moved or deleted since, or never existed for an inline manifest. Only a slot with
/// an `active.json` has one: a snapshot without a record is not a run.
#[derive(Debug, Clone)]
pub(crate) struct RunManifest {
    pub record: ActiveRecord,
    pub yaml: String,
}

impl RunManifest {
    pub(crate) fn read(runtime_dir: &Path) -> Option<Self> {
        let record = read_active_record(runtime_dir)?;
        let yaml = std::fs::read_to_string(snapshot_path(runtime_dir)).ok()?;
        Some(Self { record, yaml })
    }

    /// The workspace the run came from, while it is still there: a local bundle or part ref
    /// resolves against it. A run whose workspace moved or went has none, so its stages are
    /// handed the recorded manifest alone, which is what tearing it down needs.
    pub(crate) fn dir(&self) -> Option<PathBuf> {
        (self.record.dir != Path::new(".") && self.record.dir.is_dir())
            .then(|| self.record.dir.clone())
    }

    /// The workspace identity `up` recorded, or the snapshot's hash for a record without one.
    pub(crate) fn sha256(&self) -> String {
        self.record
            .sha256
            .clone()
            .unwrap_or_else(|| hex::encode(sha2::Sha256::digest(self.yaml.as_bytes())))
    }

    /// The vehicle's id, when the run is a bare vehicle's.
    pub(crate) fn vehicle(&self) -> Option<String> {
        self.record.vehicle.clone()
    }
}

/// The run a `down` or status acts on in `scope`: `None` when the slot has nothing up, so the
/// request's own manifest is what it reads. A run up there is read from what its `up` recorded,
/// never from the request. When no run was named, the request's manifest is what picked the
/// slot, so it must still resolve and, inline, declare the run's workspace: a mistyped path or
/// another workspace's document never takes down the one run that happens to be up.
pub(crate) async fn run_of_request(
    scope: &crate::scope::RunScope,
    mref: Option<&ManifestRef>,
    run_named: bool,
) -> Result<Option<RunManifest>, Status> {
    let Some(record) = read_active_record(&scope.dir) else {
        return Ok(None);
    };
    let Some(run) = RunManifest::read(&scope.dir) else {
        return Err(crate::errors::precondition(
            crate::errors::R::WorkspaceInvalid,
            format!(
                "run `{}` is up but its manifest was not recorded",
                record.run_id()
            ),
        ));
    };
    if let (false, Some(mref)) = (run_named, mref) {
        let (yaml, _, dir) = resolve_manifest(Some(mref)).await.map_err(|e| {
            Status::with_details(
                e.code(),
                format!(
                    "{}; a run whose workspace moved is named by its run id, or taken down \
                     with `vxedge runs down`",
                    e.message()
                ),
                e.details().to_vec().into(),
            )
        })?;
        if dir.is_none() {
            let id = vxedge_core::model::load_workspace_yaml(&yaml)
                .map(|m| m.id)
                .map_err(|e| {
                    crate::errors::invalid(crate::errors::R::WorkspaceInvalid, e.to_string())
                })?;
            if id != run.record.id {
                return Err(crate::errors::precondition(
                    crate::errors::R::WrongWorkspace,
                    format!(
                        "run `{}` is `{}`'s, not `{id}`'s: name the run, or pass its workspace",
                        run.record.run_id(),
                        run.record.id
                    ),
                ));
            }
        }
    }
    Ok(Some(run))
}

/// What `active.json` says. A record from before 0.4.1 has no `sha256`, one from before 0.5.0
/// has no `run_id` or `started_unix_ms`, and one from before `vxws/2` has no
/// `identity_algorithm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveRecord {
    pub id: String,
    pub dir: PathBuf,
    pub bridge: String,
    pub sha256: Option<String>,
    /// The rule that computed `sha256`. See [`ActiveRecord::identity_algorithm`].
    pub identity_algorithm: Option<String>,
    pub run_id: Option<String>,
    pub started_unix_ms: Option<i64>,
    /// The `vxp/1` package the run came from. `None` for an inline manifest, a directory without
    /// a `vxp.yaml`, or a record written before packages were recorded.
    pub package: Option<RunPackage>,
    /// The kernel the run came up on. `None` in a record written before kernels were recorded.
    pub kernel: Option<RunningKernel>,
    /// How the uplink shapes the slices, [`shaping_kind`]. `None` in a record written before
    /// shaping was recorded.
    pub shaping: Option<String>,
    /// The gateway's time sync, [`time_sync_kind`]. `None` for a run without one, or a record
    /// written before time sync was recorded.
    pub time_sync: Option<String>,
    /// The bare vehicle the run is, as its author wrote its id. `None` for an experiment's run.
    pub vehicle: Option<String>,
}

/// What a run records as its time sync (`ARCHITECTURE.md` §6.0.3): `network.time_sync`'s kind,
/// `gptp`, which this release runs on software timestamps with free-running followers; `None`
/// without the block. `Compare` and a verdict read it to say which mode each run was in.
pub(crate) fn time_sync_kind(model: &vxedge_core::model::Experiment) -> Option<&'static str> {
    model.time_sync.as_ref().map(|t| t.kind.as_str())
}

/// What a run records as its uplink shaping (`ARCHITECTURE.md` §6.0.3): `network.shaping`'s kind,
/// or `htb` for the HTB tree every experiment without one runs on. `Compare` and a verdict read
/// it to say which mode each run was in.
pub(crate) fn shaping_kind(model: &vxedge_core::model::Experiment) -> &'static str {
    model
        .shaping
        .as_ref()
        .map_or(vxedge_core::model::HTB_SHAPING, |s| s.kind.as_str())
}

/// What a run records beside its workspace identity (`ARCHITECTURE.md` §13), as the fields of
/// its run record and of the audit records about it: the package, when there is one, and the
/// kernel, always.
pub(crate) fn provenance(
    package: Option<&RunPackage>,
    kernel: &RunningKernel,
) -> serde_json::Map<String, serde_json::Value> {
    let mut fields = serde_json::Map::new();
    if let Some(p) = package {
        fields.insert("package_id".into(), p.id.clone().into());
        fields.insert("package_version".into(), p.version.clone().into());
        fields.insert("package_digest".into(), p.digest.clone().into());
        fields.insert("package_locked".into(), p.locked.into());
    }
    fields.insert("kernel_release".into(), kernel.release.clone().into());
    fields.insert("kernel_preempt_rt".into(), kernel.preempt_rt.into());
    fields
}

/// [`provenance`] read back from a run record. Each half is `None` when its fields are absent.
fn provenance_of(v: &serde_json::Value) -> (Option<RunPackage>, Option<RunningKernel>) {
    let package = (|| {
        Some(RunPackage {
            id: v["package_id"].as_str()?.to_string(),
            version: v["package_version"].as_str()?.to_string(),
            digest: v["package_digest"].as_str()?.to_string(),
            locked: v["package_locked"].as_bool()?,
        })
    })();
    let kernel = (|| {
        Some(RunningKernel {
            release: v["kernel_release"].as_str()?.to_string(),
            preempt_rt: v["kernel_preempt_rt"].as_bool()?,
        })
    })();
    (package, kernel)
}

impl ActiveRecord {
    /// The rule that computed `sha256`. A record that names none was written before `vxws/2`
    /// existed, so its identity is `vxws/1`. Empty when there is no `sha256` at all.
    pub fn identity_algorithm(&self) -> &str {
        match (&self.sha256, &self.identity_algorithm) {
            (None, _) => "",
            (Some(_), Some(a)) => a,
            (Some(_), None) => vxedge_core::IdentityAlgorithm::Vxws1.as_str(),
        }
    }

    /// The run this record describes. A record older than run ids still names one run.
    pub fn run_id(&self) -> &str {
        self.run_id.as_deref().unwrap_or("run-legacy")
    }
}

/// The record of the run on this host: it only counts while its bridge exists.
pub(crate) fn active_run(runtime_dir: &Path) -> Option<ActiveRecord> {
    let record = read_active_record(runtime_dir)?;
    Path::new("/sys/class/net")
        .join(&record.bridge)
        .exists()
        .then_some(record)
}

/// A run's id, unique across repeated runs of the same workspace.
fn new_run_id(workspace_sha256: &str) -> String {
    let seed = format!("{workspace_sha256}-{}", now_ms());
    let hash = hex::encode(sha2::Sha256::digest(seed.as_bytes()));
    format!("run-{}", &hash[..12])
}

/// Observe these nodes, each in its own blocking task: a probe is a few Podman, process and
/// netlink reads, and probing one node after another made `vehicle status` on six nodes take
/// seconds. The order of the result is the order of `plans`.
pub(crate) async fn observed_nodes(
    shell: Shell,
    runtime_dir: PathBuf,
    plans: Vec<NodePlan>,
) -> Result<Vec<NodeStatus>, Status> {
    let probes: Vec<_> = plans
        .into_iter()
        .map(|np| {
            let (shell, runtime_dir) = (shell.clone(), runtime_dir.clone());
            tokio::task::spawn_blocking(move || {
                let state = zones::node_status(&shell, &np, &runtime_dir);
                let platform = zones::guest_platform(&np, &runtime_dir);
                crate::status::observed_node(&np, &state, platform)
            })
        })
        .collect();
    let mut nodes = Vec::with_capacity(probes.len());
    for probe in probes {
        nodes.push(
            probe
                .await
                .map_err(|e| Status::internal(format!("status task panicked: {e}")))?,
        );
    }
    Ok(nodes)
}

/// The record, if it is there and reads.
pub(crate) fn read_active_record(runtime_dir: &Path) -> Option<ActiveRecord> {
    let text = std::fs::read_to_string(active_record(runtime_dir)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let (package, kernel) = provenance_of(&v);
    Some(ActiveRecord {
        id: v["id"].as_str()?.to_string(),
        dir: PathBuf::from(v["dir"].as_str()?),
        bridge: v["bridge"].as_str()?.to_string(),
        sha256: v["sha256"].as_str().map(str::to_string),
        identity_algorithm: v["identity_algorithm"].as_str().map(str::to_string),
        run_id: v["run_id"].as_str().map(str::to_string),
        started_unix_ms: v["started_unix_ms"].as_i64(),
        package,
        kernel,
        shaping: v["shaping"].as_str().map(str::to_string),
        time_sync: v["time_sync"].as_str().map(str::to_string),
        vehicle: v["vehicle"].as_str().map(str::to_string),
    })
}

/// Rebuild `EdgeState` from the record after a daemon restart, so verbs that act on what is active
/// keep working on a vehicle that outlived its daemon. A record only counts while its bridge
/// exists. The run is rebuilt from the manifest `up` persisted, not from its workspace, so one
/// edited, moved or deleted since, or an inline manifest, still restores as what is running.
pub(crate) async fn restore_active(
    state: &SharedState,
    scope: &crate::scope::RunScope,
    shell: &Shell,
) -> Result<(), Status> {
    if state.lock().await.run(scope.instance).active.is_some() {
        return Ok(());
    }
    let Some(record) = read_active_record(&scope.dir) else {
        return Ok(());
    };
    // Host run discovery already checks sysfs without sudo. Use the same
    // observation on restart. A named network namespace needs its own view.
    let present = if shell.netns.is_none() {
        crate::scope::link_up(&record.bridge)
    } else {
        let sh = shell.clone();
        let bridge = record.bridge.clone();
        tokio::task::spawn_blocking(move || sh.link_exists(&bridge))
            .await
            .unwrap_or(false)
    };
    if !present {
        return Ok(());
    }
    let (model, sha256) = match RunManifest::read(&scope.dir) {
        Some(m) => {
            let model = vxedge_core::model::load_yaml(&m.yaml).map_err(|e| {
                crate::errors::precondition(
                    crate::errors::R::WorkspaceInvalid,
                    format!("`{}`'s recorded manifest cannot be read: {e}", record.id),
                )
            })?;
            let sha256 = m.sha256();
            (model, sha256)
        }
        None => {
            return Err(crate::errors::precondition(
                crate::errors::R::WorkspaceInvalid,
                format!(
                    "`{}` is active, but its manifest was not recorded",
                    record.id
                ),
            ));
        }
    };
    if model.id != record.id {
        return Err(crate::errors::precondition(
            crate::errors::R::WorkspaceInvalid,
            format!(
                "`{}` is active, but its manifest now declares `{}`",
                record.id, model.id
            ),
        ));
    }
    let plan = GatewayPlan::from_model(&model, scope.instance).map_err(|e| {
        crate::errors::precondition(crate::errors::R::WorkspaceInvalid, e.to_string())
    })?;
    let fiveg = if plan.snssai_slice_ids.is_empty() {
        None
    } else {
        Some(FiveGPlan::from_model(&model).map_err(|e| {
            crate::errors::precondition(crate::errors::R::WorkspaceInvalid, e.to_string())
        })?)
    };
    let mut st = state.lock().await;
    let run = st.run_mut(scope.instance);
    if run.active.is_none() {
        run.gateway = Some(plan);
        run.fiveg = fiveg;
        run.active = Some(ActiveExperiment {
            model,
            dir: record.dir,
            sha256,
        });
    }
    Ok(())
}

/// Rebuild every run on the host from its record, after a daemon restart. A run that cannot be
/// restored is logged and left for a verb that names it to report.
pub(crate) async fn restore_all(state: &SharedState, root: &Path, shell: &Shell) {
    for (instance, _) in crate::scope::recorded(root) {
        let scope = crate::scope::RunScope::new(root, instance);
        if let Err(e) = restore_active(state, &scope, shell).await {
            tracing::warn!(slot = %instance, error = %e.message(), "run not restored");
        }
    }
}

impl GatewaySvc {
    /// The workspace that owns the gateway on this host: `(id, workspace dir)`. Memory first, then
    /// the record, which only counts while its bridge exists. A record that outlived its bridge
    /// (a host reboot under a kept runtime dir) must not refuse every later `up`.
    pub(crate) async fn active_on_host(
        &self,
        scope: &crate::scope::RunScope,
    ) -> Option<(String, PathBuf)> {
        if let Some(a) = &self.state.lock().await.run(scope.instance).active {
            return Some((a.model.id.clone(), a.dir.clone()));
        }
        let record = read_active_record(&scope.dir)?;
        let shell = self.shell.clone();
        let bridge = record.bridge;
        let present = tokio::task::spawn_blocking(move || shell.link_exists(&bridge))
            .await
            .unwrap_or(false);
        present.then_some((record.id, record.dir))
    }

    /// Register a workspace as active when nothing is. `EdgeState` does not survive a daemon
    /// restart and the host does, so `vehicle down` rebuilds it from the workspace; without
    /// this the zone stages saw nothing active and the gateway went down under running nodes.
    pub(crate) async fn adopt(
        &self,
        model: vxedge_core::model::Experiment,
        plan: GatewayPlan,
        dir: Option<PathBuf>,
        sha256: String,
    ) {
        let mut st = self.state.lock().await;
        let run = st.run_mut(plan.instance);
        if run.active.is_none() {
            run.gateway = Some(plan);
            run.active = Some(ActiveExperiment {
                model,
                dir: dir.unwrap_or_else(|| PathBuf::from(".")),
                sha256,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn lifecycle_job(
        &self,
        opts: crate::jobs::JobOpts,
        rpc: &'static str,
        kind: &'static str,
        mref: Option<&ManifestRef>,
        verb: Verb,
        target: crate::scope::Target,
        caller: crate::scope::Caller,
        vehicle: Option<String>,
    ) -> Result<Response<Job>, Status> {
        let (yaml, sha256, manifest_dir) = resolve_manifest(mref).await?;
        let model_id = parse_to_model(&yaml).ok().map(|m| m.id);
        let scope = target.scope(
            &self.runtime_dir,
            manifest_dir.as_deref(),
            model_id.as_deref(),
        )?;
        if !matches!(verb, Verb::Apply) {
            caller.check(&self.runtime_dir, &scope)?;
        }
        let opts = opts.in_run(&scope.dir);
        // `up` checks the package itself, not only through `experiment up`'s preflight: a
        // `GatewayService.Up` call is an `up` too. What passes is what the run records.
        let (package, kernel) = match verb {
            Verb::Up { unlocked } => {
                let dir = manifest_dir.clone();
                let package = tokio::task::spawn_blocking(move || {
                    crate::plan::package_run(dir.as_deref(), unlocked)
                })
                .await
                .map_err(|e| Status::internal(format!("package check panicked: {e}")))?
                .map_err(|(reason, detail)| {
                    crate::errors::precondition(
                        reason,
                        format!("{detail} Nothing was provisioned."),
                    )
                })?;
                // The taprio and time-sync checks `Plan` and `experiment up` make, so a gate
                // schedule or a grandmaster this host cannot run is refused here rather than
                // failing halfway. A workspace that does not parse is left to the job, which
                // reports it as before.
                if let Ok(model) = parse_to_model(&yaml) {
                    let sh = self.shell.clone();
                    let refusal = tokio::task::spawn_blocking(move || {
                        crate::plan::gateway_up_refusal(
                            &model,
                            vxedge_core::package::kernel_has_taprio,
                            || vxedge_core::gptp::can_run_grandmaster(&sh),
                        )
                    })
                    .await
                    .map_err(|e| Status::internal(format!("host check panicked: {e}")))?;
                    if let Some(refusal) = refusal {
                        return Err(refusal);
                    }
                }
                (package, Some(RunningKernel::probe()))
            }
            _ => (None, None),
        };
        let mut fields = serde_json::Map::new();
        fields.insert("manifest_sha256".into(), sha256.clone().into());
        if let Some(kernel) = &kernel {
            fields.extend(provenance(package.as_ref(), kernel));
        }
        self.audit.record(rpc, serde_json::Value::Object(fields));
        let shell = self.shell.clone();
        let state = self.state.clone();
        // This run's own directory: its record, manifest, 5G and gPTP files.
        let runtime_dir = scope.dir.clone();
        let root = self.runtime_dir.clone();
        let instance = scope.instance;
        let containers = self.containers.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit_with::<_, _, crate::jobs::JobFailure>(opts, kind, move |p| async move {
                p.update(10, "parsing workspace");
                // Built once, here, and kept: every verb downstream reads the model rather
                // than re-deriving it from the document.
                let model = parse_to_model(&yaml)?;
                let plan = GatewayPlan::from_model(&model, instance).map_err(|e| e.to_string())?;
                if matches!(verb, Verb::Up { .. }) {
                    tokio::fs::create_dir_all(&runtime_dir)
                        .await
                        .map_err(|e| format!("cannot create the run's directory: {e}"))?;
                }
                p.update(30, &format!("plan: {}", plan.summary()));
                match verb {
                    Verb::Apply => Ok(format!(
                        "validated and planned — {} (nothing started; apply is plan-only)",
                        plan.summary()
                    )),
                    Verb::Up { .. } => {
                        // Converging reconciler (`docs/ROADMAP.md` #16):
                        // `apply_links`/`apply_slices`/`apply_endpoints` are each individually
                        // idempotent (the netns integration test proves double-apply is a
                        // no-op), but until now a single observed gap after one pass — a
                        // transient kernel-level hiccup, not a real misconfiguration — failed
                        // the whole `up` outright and left the operator to notice and re-run
                        // it themselves, even though a second, identical apply pass would very
                        // likely have converged. Retrying the same idempotent sequence in
                        // place is that same re-run, just automatic and bounded rather than
                        // manual and open-ended. `MAX_ATTEMPTS` bounds it: a persistent
                        // failure (a real bug, not a transient one) still fails `up`, with the
                        // observed delta after every attempt, not silently retried forever.
                        const MAX_ATTEMPTS: u32 = 3;
                        let mut last_obs = None;
                        for attempt in 1..=MAX_ATTEMPTS {
                            let note = if attempt == 1 {
                                String::new()
                            } else {
                                format!(" (reconcile attempt {attempt}/{MAX_ATTEMPTS})")
                            };
                            p.update(50, &format!("provisioning bridge + uplink{note}"));
                            let sh = shell.clone();
                            let pl = plan.clone();
                            blocking(move || {
                                gateway::data_plane(pl.data_plane)
                                    .apply_links(&sh, &pl)
                                    .map_err(gateway_failure)
                            })
                            .await?;
                            p.update(65, &format!("applying slice VLANs + HTB queue tree{note}"));
                            let sh = shell.clone();
                            let pl = plan.clone();
                            blocking(move || {
                                gateway::data_plane(pl.data_plane)
                                    .apply_slices(&sh, &pl)
                                    .map_err(gateway_failure)
                            })
                            .await?;
                            p.update(80, &format!("attaching zone endpoints{note}"));
                            let sh = shell.clone();
                            let pl = plan.clone();
                            blocking(move || {
                                gateway::data_plane(pl.data_plane)
                                    .apply_endpoints(&sh, &pl)
                                    .map_err(gateway_failure)
                            })
                            .await?;
                            // Found live 2026-08-04, testing VXLAN provisioning end to end
                            // through this exact RPC: this reconciler loop calls the first three
                            // `DataPlane` stages individually (for the per-stage progress
                            // updates above) but never called `apply_tunnels` — so no declared
                            // tunnel, WireGuard or vxlan, was ever actually provisioned through
                            // `vxedge up`, only through the lower-level `apply()` helper the
                            // netns test suite calls directly. `observe()` below already checked
                            // tunnel status via `fully_up()`, so a manifest declaring one would
                            // retry three times and fail with a confusing "did not converge"
                            // rather than the real cause (the stage that would have provisioned
                            // it was simply never called).
                            p.update(85, &format!("applying tunnels{note}"));
                            let sh = shell.clone();
                            let pl = plan.clone();
                            blocking(move || {
                                gateway::data_plane(pl.data_plane)
                                    .apply_tunnels(&sh, &pl)
                                    .map_err(gateway_failure)
                            })
                            .await?;
                            p.update(90, "verifying observed state");
                            let sh = shell.clone();
                            let pl = plan.clone();
                            let obs = blocking(move || {
                                gateway::data_plane(pl.data_plane)
                                    .observe(&sh, &pl)
                                    .map_err(|e| e.to_string())
                            })
                            .await?;
                            let converged = obs.fully_up();
                            last_obs = Some(obs);
                            if converged {
                                break;
                            }
                            if attempt < MAX_ATTEMPTS {
                                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                            }
                        }
                        let obs = last_obs.expect("loop runs at least once");
                        if !obs.fully_up() {
                            return Err(crate::jobs::JobFailure::from(format!(
                                "provisioning incomplete after {MAX_ATTEMPTS} attempts (idempotent \
                                 re-apply did not converge): bridge={} uplink={} endpoints={}/{}",
                                obs.bridge_present,
                                obs.uplink_present,
                                obs.endpoints_present,
                                obs.endpoints_expected
                            )));
                        }

                        let five_g_plan = if plan.snssai_slice_ids.is_empty() {
                            None
                        } else {
                            p.update(93, "provisioning 5G core (fiveg)");
                            let fp = parse_and_fiveg_plan(&yaml)?;
                            let client = containers.get().await.map_err(|e| e.to_string())?;
                            let cfg = FiveGLifecycleConfig::for_instance(instance);
                            fiveg::fiveg_up(client, &fp, &runtime_dir, &cfg)
                                .await
                                .map_err(|e| e.to_string())?;

                            let bridge = plan.bridge.clone();
                            p.update(97, &format!("attaching 5G core to {bridge}"));
                            let sh = shell.clone();
                            let ue_subnets: Vec<String> =
                                fp.sessions.iter().map(|s| s.ue_subnet.clone()).collect();
                            let slice_qos: Vec<gateway::provision::FiveGSliceQos> = fp
                                .sessions
                                .iter()
                                .filter_map(|s| {
                                    s.qos.map(|q| gateway::provision::FiveGSliceQos {
                                        ue_subnet: s.ue_subnet.clone(),
                                        min_rate_mbps: q.min_rate_mbps,
                                        max_rate_mbps: q.max_rate_mbps,
                                        priority: q.priority,
                                        class_minor: q.class_minor,
                                    })
                                })
                                .collect();
                            let root_rate_mbps = plan.root_rate_mbps;
                            let cn_pid = fiveg::pod_pid(client, &cfg.pod_name)
                                .await
                                .map_err(|e| e.to_string())?;
                            fiveg::bridge_up(&cfg, &bridge, cn_pid)
                                .await
                                .map_err(|e| e.to_string())?;
                            let host_veth = fiveg::bridge_host_veth(&cfg.pod_name);
                            blocking(move || {
                                let host_iface =
                                    gateway::provision::apply_fiveg_uplink(&sh, &host_veth)
                                        .map_err(|e| e.to_string())?;
                                gateway::provision::apply_fiveg_ue_routes(
                                    &sh,
                                    &host_iface,
                                    &ue_subnets,
                                )
                                .map_err(|e| e.to_string())?;
                                gateway::provision::apply_fiveg_slice_qos(
                                    &sh,
                                    &host_iface,
                                    root_rate_mbps,
                                    &slice_qos,
                                )
                                .map_err(|e| e.to_string())
                            })
                            .await?;

                            p.update(99, "bringing up each slice's UE pod");
                            let ran_pid = fiveg::pod_pid(client, &cfg.ran_pod_name)
                                .await
                                .map_err(|e| e.to_string())?;
                            let cfg_dir = runtime_dir.join("fiveg-config");
                            for (i, session) in fp.sessions.iter().enumerate() {
                                fiveg::ue_up(client, &cfg, &cfg_dir, ran_pid, i, session)
                                    .await
                                    .map_err(|e| e.to_string())?;
                            }
                            Some(fp)
                        };

                        // The grandmaster's master ports are the access ports, which exist now.
                        if plan.time_sync.is_some() {
                            p.update(99, "starting the gPTP grandmaster");
                            let client = containers.get().await.map_err(|e| e.to_string())?;
                            vxedge_core::gptp::grandmaster_up(
                                client,
                                &shell,
                                &plan,
                                &runtime_dir,
                                vxedge_core::gptp::LINUXPTP_IMAGE,
                            )
                            .await
                            .map_err(|e| e.to_string())?;
                        }

                        // Persist exactly what was provisioned. When the request named a §6.0
                        // workspace this is the *lowered* manifest, which exists nowhere on
                        // disk otherwise — so without this there is no artifact recording what
                        // actually ran. Campaign tooling that still consumes §6.1 files
                        // (vxtelemetry) reads it from here, and it makes a run inspectable
                        // after the fact rather than only reconstructable.
                        // `down` and a restarted daemon read the run from it, so a run is never
                        // recorded without it: written before `active.json`.
                        tokio::fs::write(snapshot_path(&runtime_dir), &yaml)
                            .await
                            .map_err(|e| format!("cannot record the run's manifest: {e}"))?;

                        let dir = manifest_dir.clone().unwrap_or_else(|| PathBuf::from("."));
                        // A repeated `up` of the same workspace is the same run.
                        let previous =
                            read_active_record(&runtime_dir).filter(|r| r.id == model.id);
                        let fresh = previous.is_none();
                        let run_id = previous
                            .as_ref()
                            .and_then(|r| r.run_id.clone())
                            .unwrap_or_else(|| new_run_id(&sha256));
                        let started = previous
                            .and_then(|r| r.started_unix_ms)
                            .unwrap_or_else(now_ms);
                        let mut record = serde_json::json!({
                            "id": model.id,
                            "dir": dir,
                            "bridge": plan.bridge,
                            "sha256": sha256,
                            "identity_algorithm": identity_algorithm(manifest_dir.as_deref()),
                            "run_id": run_id,
                            "started_unix_ms": started,
                            "shaping": shaping_kind(&model),
                            "time_sync": time_sync_kind(&model),
                        });
                        if let Some(vehicle) = &vehicle {
                            record["vehicle"] = vehicle.clone().into();
                        }
                        if let (Some(fields), Some(kernel)) = (record.as_object_mut(), &kernel) {
                            fields.extend(provenance(package.as_ref(), kernel));
                        }
                        tokio::fs::write(active_record(&runtime_dir), record.to_string())
                            .await
                            .map_err(|e| format!("cannot record the active workspace: {e}"))?;
                        crate::scope::remember_workspace(&root, instance, &dir);
                        if fresh && let Some(record) = read_active_record(&runtime_dir) {
                            let (kind, target) = crate::runs::target(&record);
                            events.emit_run(
                                crate::events::EventKind::RunUp,
                                kind,
                                record.run_id(),
                                &format!("run of `{target}` started"),
                            );
                        }

                        let summary = plan.summary();
                        let mut st = state.lock().await;
                        let run = st.run_mut(instance);
                        run.gateway = Some(plan.clone());
                        run.active = Some(ActiveExperiment {
                            model: model.clone(),
                            dir: manifest_dir.clone().unwrap_or_else(|| PathBuf::from(".")),
                            sha256: sha256.clone(),
                        });
                        run.fiveg = five_g_plan;
                        drop(st);

                        // Emitted after the state is durable, never before: a subscriber told of
                        // a transition that then fails has been told something untrue.
                        for slice in &plan.slices {
                            events.emit(
                                crate::events::EventKind::SliceApplied,
                                &slice.id,
                                &format!(
                                    "vlan {}, {}..{} mbit, prio {}",
                                    slice.vlan,
                                    slice.min_rate_mbps,
                                    slice.max_rate_mbps,
                                    slice.priority
                                ),
                            );
                        }
                        events.emit(crate::events::EventKind::GatewayUp, "vxgateway", &summary);
                        Ok(format!("vxgateway up — {summary}"))
                    }
                    Verb::Down => {
                        if !plan.snssai_slice_ids.is_empty() {
                            p.update(45, "removing UE pods");
                            let fp = parse_and_fiveg_plan(&yaml)?;
                            let client = containers.get().await.map_err(|e| e.to_string())?;
                            let cfg = FiveGLifecycleConfig::for_instance(instance);
                            for session in &fp.sessions {
                                // Best-effort: an already-absent UE pod
                                // isn't a teardown failure (ue_down
                                // itself is idempotent), so don't let
                                // one missing pod abort the rest.
                                let _ = fiveg::ue_down(client, &cfg, session).await;
                            }

                            p.update(50, "removing 5G core + uplink attachment");
                            fiveg::bridge_down(&cfg).await.map_err(|e| e.to_string())?;
                            let sh = shell.clone();
                            let bridge = plan.bridge.clone();
                            blocking(move || {
                                gateway::provision::teardown_fiveg_uplink(&sh, &bridge)
                                    .map_err(|e| e.to_string())
                            })
                            .await?;
                            fiveg::fiveg_down(client, &cfg)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        // Before its ports go: removing its container ends the grandmaster.
                        if plan.time_sync.is_some() {
                            p.update(55, "stopping the gPTP grandmaster");
                            let client = containers.get().await.map_err(|e| e.to_string())?;
                            vxedge_core::gptp::grandmaster_down(client, &plan.bridge, &runtime_dir)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        p.update(60, "removing endpoints, uplink, bridge");
                        let sh = shell.clone();
                        let pl = plan.clone();
                        blocking(move || {
                            gateway::data_plane(pl.data_plane)
                                .teardown(&sh, &pl)
                                .map_err(gateway_failure)
                        })
                        .await?;
                        state.lock().await.runs.remove(&instance);
                        let ended = read_active_record(&runtime_dir);
                        match tokio::fs::remove_file(active_record(&runtime_dir)).await {
                            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                                return Err(crate::jobs::JobFailure::from(format!(
                                    "cannot clear the active workspace: {e}"
                                )));
                            }
                            _ => {}
                        }
                        // After the record, never before: a `down` cut short keeps a run that
                        // can still be read back. Only this file goes: a campaign's
                        // `reserved.json` beside it holds the slot between trials.
                        match tokio::fs::remove_file(snapshot_path(&runtime_dir)).await {
                            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                                tracing::warn!(error = %e, "could not remove the run's manifest");
                            }
                            _ => {}
                        }
                        events.emit(
                            crate::events::EventKind::GatewayDown,
                            "vxgateway",
                            "bridge, uplink and endpoints removed",
                        );
                        if let Some(record) = ended {
                            let (kind, target) = crate::runs::target(&record);
                            events.emit_run(
                                crate::events::EventKind::RunDown,
                                kind,
                                record.run_id(),
                                &format!("run of `{target}` ended"),
                            );
                        }
                        Ok("vxgateway down — all gateway objects removed".to_string())
                    }
                }
            })
            .await?;
        Ok(Response::new(job))
    }
}

#[tonic::async_trait]
impl GatewayService for GatewaySvc {
    async fn apply(&self, req: Request<GatewayApplyRequest>) -> Result<Response<Job>, Status> {
        self.lifecycle_job(
            crate::jobs::JobOpts::lifecycle(&req, "vxgateway"),
            "GatewayService.Apply",
            "gateway.apply",
            req.get_ref().manifest.as_ref(),
            Verb::Apply,
            crate::scope::start_of(&req, "")?,
            crate::scope::Caller::of(&req),
            None,
        )
        .await
    }

    async fn up(&self, req: Request<GatewayUpRequest>) -> Result<Response<Job>, Status> {
        self.lifecycle_job(
            crate::jobs::JobOpts::lifecycle(&req, "vxgateway"),
            "GatewayService.Up",
            "gateway.up",
            req.get_ref().manifest.as_ref(),
            Verb::Up {
                unlocked: req.get_ref().unlocked,
            },
            crate::scope::start_of(&req, &req.get_ref().instance)?,
            crate::scope::Caller::of(&req),
            req.extensions()
                .get::<crate::scope::VehicleRun>()
                .map(|v| v.0.clone()),
        )
        .await
    }

    async fn down(&self, req: Request<GatewayDownRequest>) -> Result<Response<Job>, Status> {
        self.lifecycle_job(
            crate::jobs::JobOpts::lifecycle(&req, "vxgateway"),
            "GatewayService.Down",
            "gateway.down",
            req.get_ref().manifest.as_ref(),
            Verb::Down,
            match req.extensions().get::<crate::scope::Slot>() {
                Some(crate::scope::Slot(i)) => crate::scope::Target::At(*i),
                None => crate::scope::Target::Existing(req.get_ref().run.clone()),
            },
            crate::scope::Caller::of(&req),
            None,
        )
        .await
    }

    async fn status(
        &self,
        req: Request<GatewayStatusRequest>,
    ) -> Result<Response<GatewayStatus>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        // Best effort: a workspace that cannot be restored still has a gateway to report.
        if let Err(e) = restore_active(&self.state, &scope, &self.shell).await {
            tracing::warn!(error = %e.message(), "active workspace not restored");
        }
        let (plan, fiveg_plan) = {
            let st = self.state.lock().await;
            let run = st.run(scope.instance);
            (run.gateway.clone(), run.fiveg.clone())
        };
        self.observe(scope.instance, plan, fiveg_plan)
            .await
            .map(Response::new)
    }
}

impl GatewaySvc {
    /// The gateway as the host shows it for `plan`. `None` means no plan is known, which still
    /// has to notice a bridge left by a daemon that restarted.
    pub(crate) async fn observe(
        &self,
        instance: vxedge_core::instance::Instance,
        plan: Option<GatewayPlan>,
        fiveg_plan: Option<FiveGPlan>,
    ) -> Result<GatewayStatus, Status> {
        let (state, detail, slices, impairments, ingress_filters, tunnels) = match plan {
            Some(plan) => {
                let snssai_count = plan.snssai_slice_ids.len();
                let shell = self.shell.clone();
                let obs = tokio::task::spawn_blocking(move || {
                    gateway::data_plane(plan.data_plane).observe(&shell, &plan)
                })
                .await
                .map_err(|e| Status::internal(format!("observe task panicked: {e}")))?
                .map_err(|e| Status::internal(e.to_string()))?;
                let slices: Vec<SliceStatus> = obs
                    .slices
                    .iter()
                    .map(|s| SliceStatus {
                        slice_id: s.id.clone(),
                        state: if s.healthy() {
                            ResourceState::Up as i32
                        } else {
                            ResourceState::Degraded as i32
                        },
                        detail: format!(
                            "vlan {}: class={} trunk_vlan={}",
                            s.vlan, s.class_present, s.trunk_vlan_present
                        ),
                    })
                    .collect();
                // Impairments change what every latency number in the run means, so `status`
                // names them rather than leaving the operator to infer a healthy gateway is an
                // unimpaired one. A half-installed impairment already makes `fully_up` false;
                // without this, the degraded line would not say which one. Addressable per-link
                // (`docs/ROADMAP.md` #29) rather than folded only into the free-text `detail`
                // string below — a `--json` client can now tell which link, not just how many.
                let impairments: Vec<ImpairmentStatus> = obs
                    .impairments
                    .iter()
                    .map(|i| {
                        let state = if i.healthy() {
                            ResourceState::Up
                        } else if i.egress_present || i.ingress_present {
                            ResourceState::Degraded
                        } else {
                            ResourceState::Down
                        };
                        ImpairmentStatus {
                            link: i.link.clone(),
                            access_port: i.access_port.clone(),
                            state: state as i32,
                            detail: format!(
                                "egress={} ingress={}",
                                i.egress_present, i.ingress_present
                            ),
                        }
                    })
                    .collect();
                let harness = if obs.impairments.is_empty() {
                    String::new()
                } else {
                    let broken: Vec<&str> = obs
                        .impairments
                        .iter()
                        .filter(|i| !i.healthy())
                        .map(|i| i.link.as_str())
                        .collect();
                    if broken.is_empty() {
                        format!(", {} impaired link(s)", obs.impairments.len())
                    } else {
                        format!(
                            ", impairment not installed on link(s): [{}]",
                            broken.join(", ")
                        )
                    }
                };
                // Same reasoning as impairments above, for a security control instead of a
                // measurement one: a declared anti-spoof filter that silently failed to
                // install is worse than invisible, and `GatewayObservation::fully_up` already
                // refuses to converge on it — `status` should say which endpoint, not just
                // that the gateway overall is degraded.
                let ingress_filters: Vec<IngressFilterStatus> = obs
                    .ingress_filters
                    .iter()
                    .map(|f| IngressFilterStatus {
                        node: f.node.clone(),
                        access_port: f.access_port.clone(),
                        state: if f.present {
                            ResourceState::Up as i32
                        } else {
                            ResourceState::Down as i32
                        },
                        detail: format!("present={}", f.present),
                    })
                    .collect();
                // A tunnel's own public key belongs in `status` for the same reason a filter's
                // presence does — it's the value an operator hands to the peer, and the
                // manifest never carries it (`model::Tunnel`'s own doc comment).
                let tunnels: Vec<TunnelStatus> = obs
                    .tunnels
                    .iter()
                    .map(|t| TunnelStatus {
                        id: t.id.clone(),
                        state: if t.present {
                            ResourceState::Up as i32
                        } else {
                            ResourceState::Down as i32
                        },
                        public_key: t.public_key.clone(),
                        handshake_established: t.handshake_established,
                        detail: format!("present={}", t.present),
                        kind: crate::status::wire_tunnel_kind(t.kind) as i32,
                    })
                    .collect();
                if !obs.bridge_present {
                    (
                        ResourceState::Down,
                        "no gateway provisioned".to_string(),
                        vec![],
                        vec![],
                        vec![],
                        vec![],
                    )
                } else if obs.fully_up() {
                    (
                        ResourceState::Up,
                        format!(
                            "up: {} vlan slice(s), {snssai_count} s-nssai slice(s), {}/{} endpoint(s){harness}",
                            slices.len(),
                            obs.endpoints_present,
                            obs.endpoints_expected
                        ),
                        slices,
                        impairments,
                        ingress_filters,
                        tunnels,
                    )
                } else {
                    (
                        ResourceState::Degraded,
                        format!(
                            "degraded: bridge={} uplink={} endpoints={}/{} ({snssai_count} s-nssai slice(s) declared){harness}",
                            obs.bridge_present,
                            obs.uplink_present,
                            obs.endpoints_present,
                            obs.endpoints_expected
                        ),
                        slices,
                        impairments,
                        ingress_filters,
                        tunnels,
                    )
                }
            }
            None => {
                // No plan in memory. If a bridge exists anyway, say so
                // honestly (daemon restarted after an up?).
                let shell = self.shell.clone();
                let bridge = vxedge_core::gateway::plan::bridge_name(instance);
                let orphan = tokio::task::spawn_blocking(move || shell.link_exists(&bridge))
                    .await
                    .unwrap_or(false);
                if orphan {
                    (
                        ResourceState::Degraded,
                        format!(
                            "bridge {} exists but no plan in memory (daemon restarted?) — \
                             run `vxedge up --manifest ...` to reconcile or `vxedge down` to remove",
                            vxedge_core::gateway::plan::bridge_name(instance)
                        ),
                        vec![],
                        vec![],
                        vec![],
                        vec![],
                    )
                } else {
                    (
                        ResourceState::Down,
                        "no gateway provisioned".to_string(),
                        vec![],
                        vec![],
                        vec![],
                        vec![],
                    )
                }
            }
        };

        let mut slices = slices;
        let (mut state, mut detail) = (state, detail);
        if let Some(fp) = fiveg_plan {
            let client = self.containers.get().await.map_err(|e| {
                crate::errors::unavailable(crate::errors::R::BackendUnavailable, e.to_string())
            })?;
            let fstatus =
                fiveg::fiveg_status(client, &FiveGLifecycleConfig::for_instance(instance))
                    .await
                    .map_err(|e| Status::internal(e.to_string()))?;
            let fiveg_state = if fstatus.all_running() {
                ResourceState::Up
            } else {
                ResourceState::Degraded
            };
            let fiveg_detail = format!(
                "fiveg: CN {}/{} RAN {}/{} container(s) running",
                fstatus
                    .containers
                    .iter()
                    .filter(|c| c.state == "running")
                    .count(),
                fstatus.containers.len(),
                fstatus
                    .ran_containers
                    .iter()
                    .filter(|c| c.state == "running")
                    .count(),
                fstatus.ran_containers.len(),
            );
            for session in &fp.sessions {
                slices.push(SliceStatus {
                    slice_id: session.slice_id.clone(),
                    state: fiveg_state as i32,
                    detail: fiveg_detail.clone(),
                });
            }
            detail = format!("{detail}; {fiveg_detail}");
            if fiveg_state != ResourceState::Up {
                state = ResourceState::Degraded;
            }
        }

        Ok(GatewayStatus {
            status: Some(ResourceStatus {
                vxid: "vxgateway".into(),
                kind: ResourceKind::Gateway as i32,
                state: state as i32,
                detail,
                observed_unix_ms: now_ms(),
                ..Default::default()
            }),
            slices,
            impairments,
            ingress_filters,
            tunnels,
        })
    }
}

pub struct JobSvc {
    pub engine: JobEngine,
}

#[tonic::async_trait]
impl JobService for JobSvc {
    type WatchStream = Pin<Box<dyn Stream<Item = Result<Job, Status>> + Send>>;

    async fn list(
        &self,
        req: Request<JobListRequest>,
    ) -> Result<Response<JobListResponse>, Status> {
        let req = req.into_inner();
        let offset = if req.page_token.is_empty() {
            0
        } else {
            req.page_token.parse::<usize>().map_err(|_| {
                crate::errors::invalid(
                    crate::errors::R::InvalidRequest,
                    format!(
                        "page_token `{}` is not one this daemon issued",
                        req.page_token
                    ),
                )
            })?
        };
        let limit = match req.page_size {
            0 => 50,
            n => (n as usize).min(500),
        };
        let filter = crate::jobs::JobFilter {
            states: req.states,
            kind: req.kind,
            run_id: req.run.map(|r| r.run_id).unwrap_or_default(),
            parent: req.parent_job_id,
        };
        let (jobs, more) = self.engine.list(&filter, offset, limit).await;
        let next_page_token = if more {
            (offset + limit).to_string()
        } else {
            String::new()
        };
        Ok(Response::new(JobListResponse {
            jobs,
            next_page_token,
        }))
    }

    async fn cancel(&self, req: Request<JobCancelRequest>) -> Result<Response<Job>, Status> {
        self.engine
            .cancel(&req.get_ref().id)
            .await
            .map(Response::new)
    }

    async fn get(&self, req: Request<GetJobRequest>) -> Result<Response<Job>, Status> {
        let id = &req.get_ref().id;
        self.engine
            .get(id)
            .await
            .map(Response::new)
            .ok_or_else(|| crate::jobs::unknown_job(id))
    }

    async fn watch(
        &self,
        req: Request<WatchJobRequest>,
    ) -> Result<Response<Self::WatchStream>, Status> {
        let id = req.get_ref().id.clone();
        let mut rx = self
            .engine
            .watch(&id)
            .await
            .ok_or_else(|| crate::jobs::unknown_job(&id))?;

        let (tx, out) = tokio::sync::mpsc::channel::<Result<Job, Status>>(16);
        tokio::spawn(async move {
            loop {
                let snapshot = rx.borrow_and_update().clone();
                let terminal = is_terminal(snapshot.state);
                if tx.send(Ok(snapshot)).await.is_err() {
                    return; // client went away
                }
                if terminal {
                    return;
                }
                if rx.changed().await.is_err() {
                    return; // engine dropped the job channel
                }
            }
        });
        Ok(Response::new(Box::pin(
            tokio_stream::wrappers::ReceiverStream::new(out),
        )))
    }
}

pub struct EventSvc {
    pub bus: EventBus,
}

#[tonic::async_trait]
impl EventService for EventSvc {
    type SubscribeStream = Pin<Box<dyn Stream<Item = Result<Event, Status>> + Send>>;

    async fn subscribe(
        &self,
        req: Request<SubscribeRequest>,
    ) -> Result<Response<Self::SubscribeStream>, Status> {
        let req = req.into_inner();
        let kinds = req.kinds;
        // Subscribe before reading the history, so nothing falls between the two. An event in
        // both is skipped live by its sequence number.
        let mut live = self.bus.subscribe();
        let (floor, replay) = if req.after_id.is_empty() {
            (None, Vec::new())
        } else {
            let (floor, replay) = self.bus.after(&req.after_id).ok_or_else(|| {
                crate::errors::refuse(
                    tonic::Code::OutOfRange,
                    crate::errors::R::EventsLost,
                    format!(
                        "event `{}` is not in this daemon's history: it aged out, or predates a \
                         restart. Re-read status, then subscribe again",
                        req.after_id
                    ),
                )
            })?;
            (Some(floor), replay)
        };
        let (tx, out) = tokio::sync::mpsc::channel::<Result<Event, Status>>(64);
        tokio::spawn(async move {
            for event in replay {
                if crate::events::wanted(&kinds, &event.kind) && tx.send(Ok(event)).await.is_err() {
                    return;
                }
            }
            loop {
                match live.recv().await {
                    Ok((seq, event)) => {
                        if floor.is_some_and(|f| seq <= f)
                            || !crate::events::wanted(&kinds, &event.kind)
                        {
                            continue;
                        }
                        if tx.send(Ok(event)).await.is_err() {
                            return;
                        }
                    }
                    // Too slow to keep up: say so and stop, rather than leave a silent gap. The
                    // subscriber resumes from the last id it saw.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        let _ = tx
                            .send(Err(crate::errors::refuse(
                                tonic::Code::DataLoss,
                                crate::errors::R::EventsLost,
                                format!(
                                    "this subscriber fell {n} events behind. Resume with \
                                     `after_id` set to the last event it received"
                                ),
                            )))
                            .await;
                        return;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        Ok(Response::new(Box::pin(
            tokio_stream::wrappers::ReceiverStream::new(out),
        )))
    }
}

// ---------------------------------------------------------------------------
// ZoneService
// ---------------------------------------------------------------------------

pub struct ZoneSvc {
    pub engine: JobEngine,
    pub audit: Arc<Audit>,
    pub shell: Shell,
    pub state: SharedState,
    pub runtime_dir: PathBuf,
    /// Digest-addressed cache dir for published parts, passed to `zones::node_up` — same
    /// directory `NosCheckSvc` fetches into, so a part pulled via one path is cached for the
    /// other too.
    pub cache_dir: PathBuf,
}

impl ZoneSvc {
    /// Node plans for the active experiment, optionally filtered to one zone.
    async fn plans_for(
        &self,
        scope: &crate::scope::RunScope,
        zone_vxid: Option<&str>,
    ) -> Result<Vec<NodePlan>, Status> {
        restore_active(&self.state, scope, &self.shell).await?;
        let st = self.state.lock().await;
        let run = st.run(scope.instance);
        let (model, dir, gateway) = match (&run.active, &run.gateway) {
            (Some(a), Some(g)) => (a.model.clone(), a.dir.clone(), g.clone()),
            _ => {
                return Err(crate::errors::precondition(
                    crate::errors::R::NoActiveRun,
                    "nothing active: zone verbs act on the topology the gateway registered, so \
                     bring one up first (`vxedge experiment up` or `vxedge vehicle up`)",
                ));
            }
        };
        drop(st);
        let plans = zones::plan_nodes_from_model(&model, &gateway, &dir)
            .map_err(|e| Status::internal(e.to_string()))?
            .into_iter()
            .filter(|p| p.role != vxedge_core::model::DeviceRole::Hpc);
        // A zone is a *region*, so `--vxid front-left` brings up everything in it. A single
        // device is addressable by its own id as well, and that is not a convenience: exp-002's
        // isolation contract is exactly one arm up at a time, and its three arms are three
        // packaging backends of one region — under region-only selection they could only be
        // started together, which is the concurrent-guest CPU contention that invalidated
        // exp-002b's first campaign. The model forbids a zone and a device sharing an id
        // (`InvariantError::ZoneDeviceCollision`), so accepting either is unambiguous.
        let filtered: Vec<NodePlan> = match zone_vxid {
            Some(z) => plans.filter(|p| p.zone_id == z || p.node_id == z).collect(),
            None => plans.collect(),
        };
        if let Some(z) = zone_vxid
            && filtered.is_empty()
        {
            return Err(crate::errors::not_found(
                crate::errors::R::NotFound,
                format!(
                    "no zone or device `{z}` in the active workspace (hpc devices answer to `vxedge \
                 compute`)"
                ),
            ));
        }
        Ok(filtered)
    }

    async fn lifecycle(
        &self,
        opts: crate::jobs::JobOpts,
        rpc: &'static str,
        kind: &'static str,
        vxid: String,
        up: bool,
        scope: crate::scope::RunScope,
    ) -> Result<Response<Job>, Status> {
        let opts = opts.in_run(&scope.dir);
        let plans = self.plans_for(&scope, Some(&vxid)).await?;
        // The workspace checksum rides along: an audit line saying a zone came up is only
        // provenance if it says which topology it came up in.
        let workspace = self
            .state
            .lock()
            .await
            .run(scope.instance)
            .active
            .as_ref()
            .map(|a| (a.sha256.clone(), active_identity_algorithm(a)))
            .unwrap_or_default();
        self.audit.record(
            rpc,
            serde_json::json!({
                "zone": vxid, "nodes": plans.len(),
                "workspace_sha256": workspace.0, "workspace_identity_algorithm": workspace.1,
            }),
        );
        let shell = self.shell.clone();
        let runtime_dir = scope.dir.clone();
        let cache_dir = self.cache_dir.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit_with(opts, kind, move |p| async move {
                let total = plans.len();
                for (i, np) in plans.iter().enumerate() {
                    p.checkpoint()?;
                    let pct = 10 + (i as u32 * 80) / total as u32;
                    p.update(
                        pct,
                        &format!(
                            "{} node {}/{}: {} ({:?})",
                            if up { "starting" } else { "stopping" },
                            i + 1,
                            total,
                            np.node_id,
                            np.backend
                        ),
                    );
                    let sh = shell.clone();
                    let rd = runtime_dir.clone();
                    let cd = cache_dir.clone();
                    let node = np.clone();
                    blocking(move || {
                        if up {
                            zones::node_up(&sh, &node, &rd, &cd).map_err(zone_failure)
                        } else {
                            zones::node_down(&sh, &node, &rd).map_err(zone_failure)
                        }
                    })
                    .await?;
                    // Per device, not per job: a subscriber watching one arm of exp-002 wants
                    // to know when *that* device came up, and a job-level event cannot say it.
                    events.emit(
                        if up {
                            crate::events::EventKind::ZoneUp
                        } else {
                            crate::events::EventKind::ZoneDown
                        },
                        &np.node_id,
                        &node_event(np),
                    );
                }
                // Verify observed state matches the verb before claiming success.
                let sh = shell.clone();
                let rd = runtime_dir.clone();
                let verify = plans.clone();
                let wrong: Vec<String> = blocking::<_, String, _>(move || {
                    Ok(verify
                        .iter()
                        .filter(|np| {
                            let s = zones::node_status(&sh, np, &rd);
                            up != (s == vxedge_core::zones::backend::NodeState::Up)
                        })
                        .map(|np| np.node_id.clone())
                        .collect())
                })
                .await?;
                if !wrong.is_empty() {
                    return Err(crate::jobs::JobFailure::from(format!(
                        "verification failed — nodes not {}: {}",
                        if up { "up" } else { "down" },
                        wrong.join(", ")
                    )));
                }
                Ok::<_, crate::jobs::JobFailure>(format!(
                    "zone `{vxid}` {}: {total} node(s)",
                    if up { "up" } else { "down" }
                ))
            })
            .await?;
        Ok(Response::new(job))
    }
}

#[tonic::async_trait]
impl ZoneService for ZoneSvc {
    async fn apply(&self, _: Request<ZoneApplyRequest>) -> Result<Response<Job>, Status> {
        Err(Status::unimplemented(
            "ZoneService.Apply: zone manifests register via the experiment manifest for now",
        ))
    }

    async fn up(&self, req: Request<ZoneUpRequest>) -> Result<Response<Job>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        let vxid = req
            .get_ref()
            .r#ref
            .as_ref()
            .map(|r| r.vxid.clone())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                crate::errors::invalid(
                    crate::errors::R::InvalidRequest,
                    "--vxid <zone id> is required",
                )
            })?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let opts = crate::jobs::JobOpts::lifecycle(&req, format!("zone {vxid}"));
        self.lifecycle(opts, "ZoneService.Up", "zone.up", vxid, true, scope)
            .await
    }

    async fn down(&self, req: Request<ZoneDownRequest>) -> Result<Response<Job>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        let vxid = req
            .get_ref()
            .r#ref
            .as_ref()
            .map(|r| r.vxid.clone())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                crate::errors::invalid(
                    crate::errors::R::InvalidRequest,
                    "--vxid <zone id> is required",
                )
            })?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let opts = crate::jobs::JobOpts::lifecycle(&req, format!("zone {vxid}"));
        self.lifecycle(opts, "ZoneService.Down", "zone.down", vxid, false, scope)
            .await
    }

    async fn list(
        &self,
        req: Request<ZoneListRequest>,
    ) -> Result<Response<ZoneListResponse>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        let plans = self.plans_for(&scope, None).await?;
        let nodes = observed_nodes(self.shell.clone(), scope.dir.clone(), plans).await?;
        let zones = nodes.iter().filter_map(|n| n.status.clone()).collect();
        Ok(Response::new(ZoneListResponse { zones, nodes }))
    }

    async fn remove(&self, _: Request<ZoneRemoveRequest>) -> Result<Response<Job>, Status> {
        Err(Status::unimplemented(
            "ZoneService.Remove: zones are defined by the experiment manifest for now",
        ))
    }

    async fn push_image(
        &self,
        _: Request<tonic::Streaming<ImagePushRequest>>,
    ) -> Result<Response<ImagePushResponse>, Status> {
        Err(Status::unimplemented(
            "ZoneService.PushImage: image store lands with the registry work",
        ))
    }
}

// ---------------------------------------------------------------------------
// ComputeService — central HPC nodes
// ---------------------------------------------------------------------------

/// `ComputeService` and `ZoneService` share one lifecycle (`zones::node_up`/`node_down`/
/// `node_status` over one `NodePlan`) — a compute node is provisioned exactly like a
/// zone-controller/ECU, because the container/qemu-microvm/libvirt backends never distinguished
/// them (`plan_nodes_from_model` didn't carry `role` before this service needed to filter on
/// it). What differs is the RPC surface and vocabulary: `vxedge compute up --vxid hpc1` speaks
/// to the role an OEM engineer thinks in ("central compute"), the same way `vxedge zone` speaks
/// to zone-controllers/ECUs, even though both ultimately call the same provisioning code.
///
/// Deliberately **not** wired into `ExperimentService`'s `zones` stage: that stage already
/// brings up every device regardless of role (nothing in it has ever filtered on `role`), so an
/// hpc-role device in today's five frozen experiments is already provisioned by `zone up`. Adding
/// a compute stage that also claims hpc-role devices would double-provision them, or require
/// carving them out of the zones stage first — a real, separate design decision (`VehicleService`
/// is where `docs/ROADMAP.md` already plans a real gateway→zones→compute→signal-plane→services
/// order) deliberately left for when that orchestration exists, not guessed at here. This
/// service is additive and standalone: it gives compute nodes their own addressable verb without
/// changing what `experiment up`/`zone up` already do to a single frozen experiment.
pub struct ComputeSvc {
    pub engine: JobEngine,
    pub audit: Arc<Audit>,
    pub shell: Shell,
    pub state: SharedState,
    pub runtime_dir: PathBuf,
    /// Digest-addressed cache dir for published parts, passed to `zones::node_up` — see
    /// `ZoneSvc::cache_dir`'s own doc comment; `ComputeSvc` shares the exact same lifecycle.
    pub cache_dir: PathBuf,
}

impl ComputeSvc {
    /// Node plans for the active experiment's compute (hpc-role) devices, optionally filtered
    /// to one. Mirrors `ZoneSvc::plans_for` exactly except for the role filter — kept as its own
    /// copy rather than shared with `ZoneSvc`, since `ZoneSvc` is load-bearing for H1/H3/H4 and a
    /// shared helper would put a second caller's requirements on code those frozen results
    /// depend on.
    async fn plans_for(
        &self,
        scope: &crate::scope::RunScope,
        vxid: Option<&str>,
    ) -> Result<Vec<NodePlan>, Status> {
        restore_active(&self.state, scope, &self.shell).await?;
        let st = self.state.lock().await;
        let run = st.run(scope.instance);
        let (model, dir, gateway) = match (&run.active, &run.gateway) {
            (Some(a), Some(g)) => (a.model.clone(), a.dir.clone(), g.clone()),
            _ => {
                return Err(crate::errors::precondition(
                    crate::errors::R::NoActiveRun,
                    "nothing active: compute verbs act on the topology the gateway registered, \
                     so bring one up first (`vxedge experiment up` or `vxedge vehicle up`)",
                ));
            }
        };
        drop(st);
        let plans = zones::plan_nodes_from_model(&model, &gateway, &dir)
            .map_err(|e| Status::internal(e.to_string()))?;
        let compute: Vec<NodePlan> = plans
            .into_iter()
            .filter(|p| p.role == vxedge_core::model::DeviceRole::Hpc)
            .filter(|p| vxid.is_none_or(|v| p.node_id == v))
            .collect();
        if let Some(v) = vxid
            && compute.is_empty()
        {
            return Err(crate::errors::not_found(
                crate::errors::R::NotFound,
                format!("no compute (hpc-role) device `{v}` in the active workspace"),
            ));
        }
        Ok(compute)
    }

    async fn lifecycle(
        &self,
        opts: crate::jobs::JobOpts,
        rpc: &'static str,
        kind: &'static str,
        vxid: String,
        up: bool,
        scope: crate::scope::RunScope,
    ) -> Result<Response<Job>, Status> {
        let opts = opts.in_run(&scope.dir);
        let plans = self.plans_for(&scope, Some(&vxid)).await?;
        let workspace = self
            .state
            .lock()
            .await
            .run(scope.instance)
            .active
            .as_ref()
            .map(|a| (a.sha256.clone(), active_identity_algorithm(a)))
            .unwrap_or_default();
        self.audit.record(
            rpc,
            serde_json::json!({
                "compute": vxid, "nodes": plans.len(),
                "workspace_sha256": workspace.0, "workspace_identity_algorithm": workspace.1,
            }),
        );
        let shell = self.shell.clone();
        let runtime_dir = scope.dir.clone();
        let cache_dir = self.cache_dir.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit_with(opts, kind, move |p| async move {
                let total = plans.len();
                for (i, np) in plans.iter().enumerate() {
                    p.checkpoint()?;
                    let pct = 10 + (i as u32 * 80) / total as u32;
                    p.update(
                        pct,
                        &format!(
                            "{} node {}/{}: {} ({:?})",
                            if up { "starting" } else { "stopping" },
                            i + 1,
                            total,
                            np.node_id,
                            np.backend
                        ),
                    );
                    let sh = shell.clone();
                    let rd = runtime_dir.clone();
                    let cd = cache_dir.clone();
                    let node = np.clone();
                    blocking(move || {
                        if up {
                            zones::node_up(&sh, &node, &rd, &cd).map_err(zone_failure)
                        } else {
                            zones::node_down(&sh, &node, &rd).map_err(zone_failure)
                        }
                    })
                    .await?;
                    events.emit(
                        if up {
                            crate::events::EventKind::ComputeUp
                        } else {
                            crate::events::EventKind::ComputeDown
                        },
                        &np.node_id,
                        &node_event(np),
                    );
                }
                let sh = shell.clone();
                let rd = runtime_dir.clone();
                let verify = plans.clone();
                let wrong: Vec<String> = blocking::<_, String, _>(move || {
                    Ok(verify
                        .iter()
                        .filter(|np| {
                            let s = zones::node_status(&sh, np, &rd);
                            up != (s == vxedge_core::zones::backend::NodeState::Up)
                        })
                        .map(|np| np.node_id.clone())
                        .collect())
                })
                .await?;
                if !wrong.is_empty() {
                    return Err(crate::jobs::JobFailure::from(format!(
                        "verification failed — nodes not {}: {}",
                        if up { "up" } else { "down" },
                        wrong.join(", ")
                    )));
                }
                Ok::<_, crate::jobs::JobFailure>(format!(
                    "compute `{vxid}` {}: {total} node(s)",
                    if up { "up" } else { "down" }
                ))
            })
            .await?;
        Ok(Response::new(job))
    }
}

#[tonic::async_trait]
impl ComputeService for ComputeSvc {
    async fn apply(&self, _: Request<ComputeApplyRequest>) -> Result<Response<Job>, Status> {
        Err(Status::unimplemented(
            "ComputeService.Apply: compute nodes register via the experiment manifest for now",
        ))
    }

    async fn up(&self, req: Request<ComputeUpRequest>) -> Result<Response<Job>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        let vxid = req
            .get_ref()
            .r#ref
            .as_ref()
            .map(|r| r.vxid.clone())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                crate::errors::invalid(
                    crate::errors::R::InvalidRequest,
                    "--vxid <compute node id> is required",
                )
            })?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let opts = crate::jobs::JobOpts::lifecycle(&req, format!("compute {vxid}"));
        self.lifecycle(opts, "ComputeService.Up", "compute.up", vxid, true, scope)
            .await
    }

    async fn down(&self, req: Request<ComputeDownRequest>) -> Result<Response<Job>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        let vxid = req
            .get_ref()
            .r#ref
            .as_ref()
            .map(|r| r.vxid.clone())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                crate::errors::invalid(
                    crate::errors::R::InvalidRequest,
                    "--vxid <compute node id> is required",
                )
            })?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let opts = crate::jobs::JobOpts::lifecycle(&req, format!("compute {vxid}"));
        self.lifecycle(
            opts,
            "ComputeService.Down",
            "compute.down",
            vxid,
            false,
            scope,
        )
        .await
    }

    async fn list(
        &self,
        req: Request<ComputeListRequest>,
    ) -> Result<Response<ComputeListResponse>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        let plans = self.plans_for(&scope, None).await?;
        let node_status = observed_nodes(self.shell.clone(), scope.dir.clone(), plans).await?;
        let nodes = node_status
            .iter()
            .filter_map(|n| n.status.clone())
            .collect();
        Ok(Response::new(ComputeListResponse { nodes, node_status }))
    }

    async fn remove(&self, _: Request<ComputeRemoveRequest>) -> Result<Response<Job>, Status> {
        Err(Status::unimplemented(
            "ComputeService.Remove: compute nodes are defined by the experiment manifest for now",
        ))
    }

    async fn push_image(
        &self,
        _: Request<tonic::Streaming<ImagePushRequest>>,
    ) -> Result<Response<ImagePushResponse>, Status> {
        Err(Status::unimplemented(
            "ComputeService.PushImage: image store lands with the registry work — likely the \
             same store `ZoneService.PushImage` needs, and possibly redundant with vxparts' own \
             ORAS registry; a design decision for whichever lands first, not assumed here",
        ))
    }
}

// ---------------------------------------------------------------------------
// SvcService (ota, telemetry — §8)
// ---------------------------------------------------------------------------

/// `service_type` off the wire, parsed once at the RPC boundary against
/// [`ServiceType::ALL`](vxedge_core::services::ServiceType::ALL). An unknown value is rejected
/// rather than passed through: liveness is keyed on a pidfile named after the type, so an
/// unparsed `bogus` would read as a stopped service instead of a nonexistent one.
fn parse_service_type(raw: &str) -> Result<vxedge_core::services::ServiceType, Status> {
    if raw.is_empty() {
        return Err(crate::errors::invalid(
            crate::errors::R::UnknownServiceType,
            format!(
                "service_type is required ({})",
                vxedge_core::services::ServiceType::expected()
            ),
        ));
    }
    raw.parse()
        .map_err(|e| crate::errors::invalid(crate::errors::R::UnknownServiceType, e))
}

pub struct SvcSvc {
    pub engine: JobEngine,
    pub audit: Arc<Audit>,
    /// Reaches a node's namespace to tell whether a placed service's device is up.
    pub shell: Shell,
    /// Names the workspace of a call that names none.
    pub state: SharedState,
    pub runtime_dir: PathBuf,
    /// Binaries the process backend spawns (v1 co-locates every service with vxedged — see
    /// ARCHITECTURE.md §8). A struct rather than one path per service, so a new service type
    /// adds a field instead of a parameter to every caller.
    pub bins: vxedge_core::services::ServiceBinaries,
    /// Where a published artifact store is fetched to: the part cache zones and compute use.
    pub cache_dir: PathBuf,
}

impl SvcSvc {
    /// The run a service verb acts on: the run it names, or its workspace's run, or the only one.
    async fn scope_of(
        &self,
        slot: Option<&crate::scope::Slot>,
        run: Option<&RunRef>,
        experiment: Option<&ManifestRef>,
    ) -> Result<crate::scope::RunScope, Status> {
        let dir = match experiment {
            Some(m) => resolve_manifest_dir(m).await,
            None => None,
        };
        match slot {
            Some(crate::scope::Slot(i)) => Ok(crate::scope::RunScope::new(&self.runtime_dir, *i)),
            None => crate::scope::resolve(&self.runtime_dir, run, dir.as_deref()),
        }
    }

    async fn service_def(
        &self,
        service_type: &str,
        experiment: Option<&ManifestRef>,
        scope: &crate::scope::RunScope,
    ) -> Result<DeclaredService, Status> {
        // Before the manifest: a typo'd type is the caller's mistake whatever the experiment
        // declares, and saying so beats "no `bogus` service declared" or "a manifest is required".
        let service_type = parse_service_type(service_type)?.as_str();
        let (yaml, sha256, dir) = resolve_manifest(experiment).await?;
        let model = vxedge_core::model::load_workspace_yaml(&yaml).map_err(|e| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("workspace invalid: {e}"),
            )
        })?;
        let def = vxedge_core::services::ServiceDef::find(&model, service_type)
            .cloned()
            .ok_or_else(|| {
                crate::errors::not_found(
                    crate::errors::R::NotFound,
                    format!(
                        "no `{service_type}` service declared under `services` in this workspace"
                    ),
                )
            })?;
        // The workspace dir travels with the def: a telemetry service reads its scrape targets
        // from the workspace rather than from its own config, so the backend needs to know
        // which one is active. An inline manifest has no directory; the runtime dir stands in,
        // and telemetry will fail honestly there rather than scrape a workspace that is not on
        // this host.
        let workspace_dir = dir.unwrap_or_else(|| scope.dir.clone());
        let node = match &def.on {
            None => None,
            Some(on) => {
                let refuse =
                    |e: String| crate::errors::precondition(crate::errors::R::WorkspaceInvalid, e);
                let gateway = GatewayPlan::from_model(&model, scope.instance)
                    .map_err(|e| refuse(e.to_string()))?;
                let plans = zones::plan_nodes_from_model(&model, &gateway, &workspace_dir)
                    .map_err(|e| refuse(e.to_string()))?;
                let node = plans.into_iter().find(|p| &p.node_id == on);
                Some(node.ok_or_else(|| {
                    refuse(format!("service placed on `{on}`, which has no node plan"))
                })?)
            }
        };
        // A host telemetry service reads `entities.json` from its ingest folder when it starts,
        // for the entity each target belongs to and the daemon's own exporter target (§12).
        let entities = match (&node, def.service_type) {
            (None, vxedge_core::services::ServiceType::Telemetry) => {
                vxedge_core::services::telemetry_ingest_dir(&def, &scope.dir)
                    .ok()
                    .map(|dir| {
                        (
                            dir,
                            crate::telemetry::entities_json(&model, &scope.dir, scope.instance),
                        )
                    })
            }
            _ => None,
        };
        Ok(DeclaredService {
            def,
            sha256,
            workspace_dir,
            node,
            entities,
        })
    }

    /// The active workspace, for a call that names none. `None` when nothing is active, or when
    /// it has no directory to read.
    async fn active_workspace(&self, scope: &crate::scope::RunScope) -> Option<ManifestRef> {
        restore_active(&self.state, scope, &self.shell).await.ok()?;
        let st = self.state.lock().await;
        let dir = &st.run(scope.instance).active.as_ref()?.dir;
        (dir != Path::new(".")).then(|| ManifestRef {
            source: Some(Source::Path(dir.display().to_string())),
            ..Default::default()
        })
    }

    /// The node and container of a service placed with `on:`, or `None` for a host process. Only
    /// finds the container (status, `down`): its artifact store is not resolved, so a workspace
    /// moved since `up` still finds what runs.
    async fn placed(
        &self,
        service_type: &str,
        experiment: Option<&ManifestRef>,
        scope: &crate::scope::RunScope,
    ) -> Option<(NodePlan, vxedge_core::containers::ContainerSpec)> {
        let active;
        let experiment = match experiment {
            Some(named) => named,
            None => {
                active = self.active_workspace(scope).await?;
                &active
            }
        };
        let declared = self
            .service_def(service_type, Some(experiment), scope)
            .await
            .ok()?;
        let spec = vxedge_core::services::placed_member(&declared.def).ok()?;
        Some((declared.node?, spec))
    }
}

/// A service as a workspace declares it, with the node it is placed on, if any.
struct DeclaredService {
    def: vxedge_core::services::ServiceDef,
    sha256: String,
    workspace_dir: PathBuf,
    node: Option<NodePlan>,
    /// The ingest folder and the `entities.json` to write there before a host telemetry
    /// service starts.
    entities: Option<(PathBuf, Vec<u8>)>,
}

#[tonic::async_trait]
impl SvcService for SvcSvc {
    async fn up(&self, req: Request<SvcUpRequest>) -> Result<Response<Job>, Status> {
        let scope = self
            .scope_of(
                req.extensions().get(),
                req.get_ref().run.as_ref(),
                req.get_ref().experiment.as_ref(),
            )
            .await?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let opts =
            crate::jobs::JobOpts::lifecycle(&req, format!("svc {}", req.get_ref().service_type));
        let req = req.into_inner();
        let declared = self
            .service_def(&req.service_type, req.experiment.as_ref(), &scope)
            .await?;
        self.audit.record(
            "SvcService.Up",
            serde_json::json!({ "service_type": req.service_type, "manifest_sha256": declared.sha256 }),
        );
        let bins = self.bins.clone();
        let runtime_dir = scope.dir.clone();
        let cache_dir = self.cache_dir.clone();
        let shell = self.shell.clone();
        let service_type = req.service_type.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit_with(opts, "svc.up", move |p| async move {
                p.update(30, &format!("starting {service_type} service"));
                let DeclaredService {
                    def,
                    node,
                    workspace_dir,
                    entities,
                    ..
                } = declared;
                if let Some((dir, json)) = entities {
                    let file = dir.join("entities.json");
                    std::fs::create_dir_all(&dir)
                        .and_then(|()| std::fs::write(&file, json))
                        .map_err(|e| format!("cannot write `{}`: {e}", file.display()))?;
                }
                let probe = match &node {
                    Some(np) => {
                        let (fetch_def, fetch_cache) = (def.clone(), cache_dir.clone());
                        blocking(move || {
                            vxedge_core::services::fetch_artifact_store(&fetch_def, &fetch_cache)
                                .map_err(|e| e.to_string())
                        })
                        .await?;
                        Some((
                            np.clone(),
                            vxedge_core::services::placed_spec(&def, &workspace_dir, &cache_dir)
                                .map_err(|e| e.to_string())?,
                        ))
                    }
                    None => None,
                };
                let (watched, watched_dir, watched_type) =
                    (probe.clone(), runtime_dir.clone(), service_type.clone());
                let msg = blocking(move || match probe {
                    Some((np, spec)) => {
                        zones::member_up(&shell, &np, &runtime_dir, &spec)
                            .map_err(|e| e.to_string())?;
                        Ok(format!(
                            "{} service up on `{}`, in its slice",
                            def.service_type.as_str(),
                            np.node_id
                        ))
                    }
                    None => {
                        vxedge_core::services::svc_up(&def, &bins, &workspace_dir, &runtime_dir)
                            .map_err(|e| e.to_string())
                    }
                })
                .await?;
                // Started is not running: a service that rejects its arguments exits at once.
                let running = || {
                    let (probe, dir, ty) =
                        (watched.clone(), watched_dir.clone(), watched_type.clone());
                    async move {
                        tokio::task::spawn_blocking(move || match probe {
                            Some((np, spec)) => {
                                zones::member_status(&np, &spec)
                                    == vxedge_core::zones::backend::NodeState::Up
                            }
                            None => {
                                vxedge_core::services::svc_status(&dir, &ty)
                                    == vxedge_core::services::SvcState::Up
                            }
                        })
                        .await
                        .unwrap_or(false)
                    }
                };
                crate::jobs::start_then_confirm(
                    async { Ok(()) },
                    running,
                    crate::jobs::START_WINDOW,
                )
                .await
                .map_err(|e| format!("{service_type} service {e}"))?;
                events.emit(
                    crate::events::EventKind::ServiceUp,
                    &format!("svc-{service_type}"),
                    &msg,
                );
                p.update(100, &msg);
                Ok::<_, crate::jobs::JobFailure>(msg)
            })
            .await?;
        Ok(Response::new(job))
    }

    async fn down(&self, req: Request<SvcDownRequest>) -> Result<Response<Job>, Status> {
        let scope = self
            .scope_of(
                req.extensions().get(),
                req.get_ref().run.as_ref(),
                req.get_ref().experiment.as_ref(),
            )
            .await?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let opts =
            crate::jobs::JobOpts::lifecycle(&req, format!("svc {}", req.get_ref().service_type));
        let req = req.into_inner();
        parse_service_type(&req.service_type)?;
        // A workspace that no longer reads, or declares no such service, leaves the host path:
        // `down` has to stay idempotent, and the node's own teardown removes a placed member.
        let placed = self
            .placed(&req.service_type, req.experiment.as_ref(), &scope)
            .await;
        self.audit.record(
            "SvcService.Down",
            serde_json::json!({ "service_type": req.service_type }),
        );
        let runtime_dir = scope.dir.clone();
        let service_type = req.service_type.clone();
        let events = self.engine.events().clone();
        let service_type_for_event = service_type.clone();
        let job = self
            .engine
            .submit_with(opts, "svc.down", move |p| async move {
                p.update(50, &format!("stopping {service_type} service"));
                let msg = blocking(move || match placed {
                    Some((np, spec)) => {
                        zones::member_down(&np, &spec).map_err(|e| e.to_string())?;
                        Ok(format!(
                            "{service_type} service stopped on `{}`",
                            np.node_id
                        ))
                    }
                    None => vxedge_core::services::svc_down(&service_type, &runtime_dir)
                        .map_err(|e| e.to_string()),
                })
                .await?;
                events.emit(
                    crate::events::EventKind::ServiceDown,
                    &format!("svc-{service_type_for_event}"),
                    &msg,
                );
                p.update(100, &msg);
                Ok::<_, crate::jobs::JobFailure>(msg)
            })
            .await?;
        Ok(Response::new(job))
    }

    async fn status(
        &self,
        req: Request<SvcStatusRequest>,
    ) -> Result<Response<ResourceStatus>, Status> {
        let scope = self
            .scope_of(
                req.extensions().get(),
                req.get_ref().run.as_ref(),
                req.get_ref().experiment.as_ref(),
            )
            .await?;
        let req = req.into_inner();
        let service_type = parse_service_type(&req.service_type)?.as_str().to_string();
        if let Some((np, spec)) = self
            .placed(&service_type, req.experiment.as_ref(), &scope)
            .await
        {
            let member = np.clone();
            let state = tokio::task::spawn_blocking(move || zones::member_status(&member, &spec))
                .await
                .map_err(|e| Status::internal(format!("status task panicked: {e}")))?;
            let on = &np.node_id;
            return Ok(Response::new(crate::status::resource_status(
                format!("svc-{service_type}"),
                ResourceKind::Service,
                &state,
                format!("{service_type} service on `{on}`: container {state:?}"),
            )));
        }
        let runtime_dir = scope.dir.clone();
        let st_for_task = service_type.clone();
        let state = tokio::task::spawn_blocking(move || {
            vxedge_core::services::svc_status(&runtime_dir, &st_for_task)
        })
        .await
        .map_err(|e| Status::internal(format!("status task panicked: {e}")))?;
        let (state, detail) = match state {
            vxedge_core::services::SvcState::Up => {
                (ResourceState::Up, format!("{service_type} service running"))
            }
            vxedge_core::services::SvcState::Down => (
                ResourceState::Down,
                format!("{service_type} service not running"),
            ),
        };
        Ok(Response::new(ResourceStatus {
            vxid: format!("svc-{service_type}"),
            kind: ResourceKind::Service as i32,
            state: state as i32,
            detail,
            observed_unix_ms: now_ms(),
            ..Default::default()
        }))
    }
}

/// Port every `vxprobe`/`vxtraffic` endpoint this service provisions binds
/// to — matches `run-exp-001.sh`'s own hardcoded convention (`9800`) rather
/// than inventing a new one; `TrafficProfile` has no `port` field in the
/// manifest schema to read one from.
const TRAFFIC_PORT: u16 = 9800;

pub struct TrafficSvc {
    pub engine: JobEngine,
    pub audit: Arc<Audit>,
    pub shell: Shell,
    pub runtime_dir: PathBuf,
    pub vxprobe_bin: String,
    pub vxtraffic_bin: String,
    /// Shared with `GatewaySvc` (one client per daemon); s-nssai profiles use it.
    pub containers: LazyClient,
}

impl TrafficSvc {
    /// The run a traffic verb acts on: the run it names, or its workspace's run, or the only one.
    async fn scope_of(
        &self,
        slot: Option<&crate::scope::Slot>,
        run: Option<&RunRef>,
        manifest: Option<&ManifestRef>,
    ) -> Result<crate::scope::RunScope, Status> {
        let dir = match manifest {
            Some(m) => resolve_manifest_dir(m).await,
            None => None,
        };
        match slot {
            Some(crate::scope::Slot(i)) => Ok(crate::scope::RunScope::new(&self.runtime_dir, *i)),
            None => crate::scope::resolve(&self.runtime_dir, run, dir.as_deref()),
        }
    }

    /// Resolve a manifest into everything `TrafficPlan::from_manifest`
    /// needs. Builds a fresh `GatewayPlan`/`FiveGPlan` from the manifest
    /// alone rather than reading `GatewaySvc`'s shared `EdgeState` — both
    /// are pure, deterministic functions of the manifest, so this only
    /// requires `vxedge up` to have *already run* against the same
    /// manifest (the interfaces `TrafficPlan` resolves against must exist
    /// on the host/in podman), not that this service reach into another
    /// service's in-memory state.
    async fn resolve_plans(
        &self,
        mref: Option<&ManifestRef>,
        scope: &crate::scope::RunScope,
    ) -> Result<(TrafficPlan, Option<FiveGPlan>, String, u64), Status> {
        let (yaml, sha256, _dir) = resolve_manifest(mref).await?;
        let model = parse_to_model(&yaml).map_err(|e| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("manifest invalid: {e}"),
            )
        })?;
        let gateway_plan = GatewayPlan::from_model(&model, scope.instance).map_err(|e| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("gateway plan: {e}"),
            )
        })?;
        let five_g_plan = match FiveGPlan::from_model(&model) {
            Ok(p) => Some(p),
            Err(fiveg::FiveGPlanError::NoSnssaiSlices) => None,
            Err(e) => {
                return Err(crate::errors::invalid(
                    crate::errors::R::WorkspaceInvalid,
                    format!("fiveg plan: {e}"),
                ));
            }
        };
        let traffic_plan = TrafficPlan::from_model(&model, &gateway_plan).map_err(|e| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("traffic plan: {e}"),
            )
        })?;
        // `experiment.duration_s` is the manifest's own probe/load-window
        // knob (already used for `results_prefix`-adjacent metadata
        // elsewhere) — reused here as the run duration handed to
        // `vxprobe send`/`vxtraffic` rather than letting them silently fall
        // back to their own 10s CLI default, which would undershoot a real
        // campaign's measured window. Falls back to 10 (their own default)
        // when the manifest doesn't set it, e.g. the quick smoke manifests.
        let duration_s = u64::from(model.method.duration_s.unwrap_or(10));
        Ok((traffic_plan, five_g_plan, sha256, duration_s))
    }
}

/// Every IPv4 address in the daemon's namespace (`netns`, else its own), as `(interface, cidr)`.
fn host_addresses(netns: Option<&str>) -> Vec<(String, String)> {
    let mut cmd = std::process::Command::new("ip");
    if let Some(ns) = netns {
        cmd.args(["-n", ns]);
    }
    let Ok(out) = cmd.args(["-o", "-4", "addr", "show"]).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let at = f.iter().position(|w| *w == "inet")?;
            Some((f.get(1)?.to_string(), f.get(at + 1)?.to_string()))
        })
        .collect()
}

/// Why `profile`, run in slot `own`, cannot put its device end's address on the host: another
/// run's device end there (a `vp<c>-` veth peer of another slot, its zone down) already has an
/// address in that end's /24. This run's own ends, and addresses vxedge did not place, are not
/// another run's.
fn host_subnet_held(
    profile: &vxedge_core::traffic::ResolvedProfile,
    addrs: &[(String, String)],
    own: vxedge_core::instance::Instance,
) -> Option<String> {
    let other_runs_end = |iface: &str| {
        let b = iface.as_bytes();
        b.len() > 4
            && b.starts_with(b"vp")
            && b[3] == b'-'
            && vxedge_core::instance::Instance::from_char(char::from(b[2]))
                .is_some_and(|slot| slot != own)
    };
    use vxedge_core::traffic::ProfileEndpoint;
    let net24 = |a: &str| {
        a.split('/')
            .next()?
            .rsplit_once('.')
            .map(|(n, _)| n.to_string())
    };
    [&profile.source, &profile.target].into_iter().find_map(|ep| {
        let ProfileEndpoint::VlanNodePeer {
            peer_iface, addr, ..
        } = ep
        else {
            return None;
        };
        let mine = net24(addr)?;
        let (iface, cidr) = addrs.iter().find(|(i, c)| {
            i != peer_iface && other_runs_end(i) && net24(c).as_deref() == Some(mine.as_str())
        })?;
        Some(format!(
            "traffic profile `{}`: its device end `{peer_iface}` would take {addr}/24 on the host, \
             and `{iface}` already has {cidr} there, the end of another run's device whose zone \
             is down. Bring that zone up, or this device's, so the traffic runs inside its node",
            profile.id
        ))
    })
}

/// The profiles whose node-side endpoint is not on the host: a node whose zone is up holds its
/// gateway-side veth in its own namespace, so its generator runs inside the node
/// (`traffic::in_node`) instead of on the host.
fn inside_nodes(
    profiles: &[vxedge_core::traffic::ResolvedProfile],
    sys_class_net: &Path,
) -> Vec<String> {
    use vxedge_core::traffic::ProfileEndpoint;
    profiles
        .iter()
        .filter(|p| {
            [&p.source, &p.target].iter().any(|ep| {
                matches!(ep, ProfileEndpoint::VlanNodePeer { peer_iface, .. }
                    if !sys_class_net.join(peer_iface).exists())
            })
        })
        .map(|p| p.id.clone())
        .collect()
}

fn select_profiles(
    plan: TrafficPlan,
    requested: &[String],
) -> Result<Vec<vxedge_core::traffic::ResolvedProfile>, Status> {
    let selected: Vec<_> = plan
        .profiles
        .into_iter()
        .filter(|p| requested.is_empty() || requested.contains(&p.id))
        .collect();
    if selected.is_empty() {
        return Err(crate::errors::not_found(
            crate::errors::R::NotFound,
            "no matching traffic_profiles in this manifest (check `profiles` filter and \
             `network.slices`/`traffic_profiles` in the manifest itself)",
        ));
    }
    Ok(selected)
}

#[tonic::async_trait]
impl TrafficService for TrafficSvc {
    async fn status(
        &self,
        req: Request<TrafficStatusRequest>,
    ) -> Result<Response<TrafficStatus>, Status> {
        let scope = self
            .scope_of(
                req.extensions().get(),
                req.get_ref().run.as_ref(),
                req.get_ref().manifest.as_ref(),
            )
            .await?;
        let (plan, _, _, _) = self
            .resolve_plans(req.get_ref().manifest.as_ref(), &scope)
            .await?;
        let runtime_dir = scope.dir.clone();
        let profiles = tokio::task::spawn_blocking(move || {
            use vxedge_api::v1::TrafficProfileState as S;
            use vxedge_core::traffic::ProfileState as P;
            plan.profiles
                .iter()
                .map(|p| {
                    let (state, detail) =
                        match vxedge_core::traffic::profile_status(&runtime_dir, &p.id) {
                            P::NotStarted => (S::Unspecified, "not started".to_string()),
                            P::Running => (S::Running, String::new()),
                            P::Finished => (S::Finished, String::new()),
                            P::Failed(why) => (S::Failed, why),
                            P::Unknown => (
                                S::Unspecified,
                                "stopped, and no exit status was recorded: it outlived the \
                                 daemon that started it"
                                    .to_string(),
                            ),
                        };
                    vxedge_api::v1::TrafficProfileStatus {
                        id: p.id.clone(),
                        state: state as i32,
                        detail,
                    }
                })
                .collect()
        })
        .await
        .map_err(|e| Status::internal(format!("status task panicked: {e}")))?;
        Ok(Response::new(TrafficStatus { profiles }))
    }

    async fn up(&self, req: Request<TrafficUpRequest>) -> Result<Response<Job>, Status> {
        let scope = self
            .scope_of(
                req.extensions().get(),
                req.get_ref().run.as_ref(),
                req.get_ref().manifest.as_ref(),
            )
            .await?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let opts = crate::jobs::JobOpts::request(&req, &req.get_ref().request_id);
        let req = req.into_inner();
        let (traffic_plan, five_g_plan, sha256, method_duration_s) =
            self.resolve_plans(req.manifest.as_ref(), &scope).await?;
        let duration_s = match req.duration_s {
            0 => method_duration_s,
            d => u64::from(d),
        };
        self.audit.record(
            "TrafficService.Up",
            serde_json::json!({ "manifest_sha256": sha256, "profiles": req.profiles }),
        );
        let selected = select_profiles(traffic_plan, &req.profiles)?;
        let inside = if crate::scope::recorded(&self.runtime_dir)
            .iter()
            .any(|(i, _)| *i == scope.instance)
        {
            inside_nodes(&selected, Path::new("/sys/class/net"))
        } else {
            Vec::new()
        };
        // A profile whose node is up runs inside it. One that cannot (its source is no node) is
        // refused before any job starts.
        let in_node = if inside.is_empty() {
            Vec::new()
        } else {
            let (yaml, _, dir) = resolve_manifest(req.manifest.as_ref()).await?;
            let refuse =
                |e: String| crate::errors::precondition(crate::errors::R::EndpointNotOnHost, e);
            let model = parse_to_model(&yaml).map_err(refuse)?;
            let gateway = GatewayPlan::from_model(&model, scope.instance)
                .map_err(|e| refuse(e.to_string()))?;
            let workspace = dir.unwrap_or_else(|| PathBuf::from("."));
            let nodes = vxedge_core::zones::plan_nodes_from_model(&model, &gateway, &workspace)
                .map_err(|e| refuse(e.to_string()))?;
            inside
                .iter()
                .map(|id| traffic::in_node::plan(&model, &gateway, &nodes, id).map_err(refuse))
                .collect::<Result<Vec<_>, _>>()?
        };
        let selected: Vec<_> = selected
            .into_iter()
            .filter(|p| !inside.contains(&p.id))
            .collect();
        // What stays on the host: a device end whose zone is down takes its address in the host's
        // routing table, which another run's may already hold (`ARCHITECTURE.md` §6.0.5).
        let addrs = host_addresses(self.shell.netns.as_deref());
        for profile in &selected {
            if let Some(why) = host_subnet_held(profile, &addrs, scope.instance) {
                return Err(crate::errors::precondition(
                    crate::errors::R::HeldByRun,
                    why,
                ));
            }
        }

        let shell = self.shell.clone();
        let runtime_dir = scope.dir.clone();
        let vxprobe_bin = self.vxprobe_bin.clone();
        let vxtraffic_bin = self.vxtraffic_bin.clone();
        let containers = self.containers.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit_with(opts, "traffic.up", move |p| async move {
                let total = (selected.len() + in_node.len()).max(1);
                let mut messages = Vec::with_capacity(selected.len());
                for (i, profile) in selected.into_iter().enumerate() {
                    p.update(
                        ((i * 100) / total) as u32,
                        &format!("starting traffic profile `{}`", profile.id),
                    );
                    // Async: its shell and spawn steps leave the runtime
                    // internally, its s-nssai steps await the Podman API.
                    let msg = traffic::profile_up(
                        &containers,
                        &shell,
                        &FiveGLifecycleConfig::for_instance(scope.instance),
                        five_g_plan.as_ref(),
                        &runtime_dir,
                        &vxprobe_bin,
                        &vxtraffic_bin,
                        &profile,
                        TRAFFIC_PORT,
                        duration_s,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    events.emit(crate::events::EventKind::TrafficStarted, &profile.id, &msg);
                    messages.push(msg);
                }
                for profile in &in_node {
                    p.update(
                        90,
                        &format!("starting traffic profile `{}` inside its node", profile.id),
                    );
                    let msg = traffic::in_node::up(
                        &shell,
                        &containers,
                        &runtime_dir,
                        &vxprobe_bin,
                        &vxtraffic_bin,
                        profile,
                        duration_s,
                    )
                    .await?;
                    events.emit(crate::events::EventKind::TrafficStarted, &profile.id, &msg);
                    messages.push(msg);
                }
                p.update(100, "all traffic profiles up");
                Ok::<_, crate::jobs::JobFailure>(messages.join("; "))
            })
            .await?;
        Ok(Response::new(job))
    }

    async fn down(&self, req: Request<TrafficDownRequest>) -> Result<Response<Job>, Status> {
        let scope = self
            .scope_of(
                req.extensions().get(),
                req.get_ref().run.as_ref(),
                req.get_ref().manifest.as_ref(),
            )
            .await?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let req = req.into_inner();
        let (traffic_plan, _five_g_plan, sha256, _duration_s) =
            self.resolve_plans(req.manifest.as_ref(), &scope).await?;
        self.audit.record(
            "TrafficService.Down",
            serde_json::json!({ "manifest_sha256": sha256, "profiles": req.profiles }),
        );
        let selected = select_profiles(traffic_plan, &req.profiles)?;

        let runtime_dir = scope.dir.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit("traffic.down", move |p| async move {
                let total = selected.len().max(1);
                let mut messages = Vec::with_capacity(selected.len());
                for (i, profile) in selected.into_iter().enumerate() {
                    p.update(
                        ((i * 100) / total) as u32,
                        &format!("stopping traffic profile `{}`", profile.id),
                    );
                    let runtime_dir = runtime_dir.clone();
                    let profile_id = profile.id.clone();
                    let msg = blocking(move || {
                        traffic::in_node::forget(&runtime_dir, &profile.id);
                        Ok::<_, String>(traffic::profile_down(&runtime_dir, &profile.id))
                    })
                    .await?;
                    events.emit(crate::events::EventKind::TrafficStopped, &profile_id, &msg);
                    messages.push(msg);
                }
                p.update(100, "all traffic profiles down");
                Ok::<_, crate::jobs::JobFailure>(messages.join("; "))
            })
            .await;
        Ok(Response::new(job))
    }
}

// ---------------------------------------------------------------------------
// NosCheckService (network.nos_check — production-NOS config-parity check,
// ARCHITECTURE.md §7/§6.0.3). Deliberately its own service, never folded into
// ExperimentService: a missing or failed check must never block or change what an
// experiment's own GatewayService/ZoneService actually provision or measure.
// ---------------------------------------------------------------------------

/// True for a local ref (`./…`, an absolute path, or the `local/` convention `PartEntry`
/// already uses) — the same "local vs. published" distinction `ARCHITECTURE.md` §6.0's
/// "Local-first" section makes for every other ref in the schema.
fn is_local_nos_check_ref(r: &str) -> bool {
    r.starts_with('.') || r.starts_with('/') || r.starts_with("local/")
}

/// Finds the single disk-image file inside a pulled `publish-vm-disk.sh`-shaped part
/// directory (`vxparts/scripts/publish/publish-vm-disk.sh`'s own convention): the part's
/// `meta.json` carries a `files` map of `{filename: digest}` with exactly one entry, since a
/// single-disk-image part ships one disk and no more. Reading it back here rather than
/// hardcoding a filename is what lets `sonic-vs.img`-shaped parts and any future single-disk
/// part share this same resolution path without a naming convention neither side actually
/// enforces.
fn disk_file_in(dir: &std::path::Path) -> Result<PathBuf, String> {
    let meta_path = dir.join("meta.json");
    let text = std::fs::read_to_string(&meta_path)
        .map_err(|e| format!("reading {}: {e}", meta_path.display()))?;
    let meta: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", meta_path.display()))?;
    let files = meta
        .get("files")
        .and_then(|f| f.as_object())
        .ok_or_else(|| format!("{} has no `files` map", meta_path.display()))?;
    match files.len() {
        1 => Ok(dir.join(files.keys().next().unwrap())),
        n => Err(format!(
            "{} declares {n} file(s) in `files` — expected exactly 1 (a single-disk-image part)",
            meta_path.display()
        )),
    }
}

pub struct NosCheckSvc {
    pub engine: JobEngine,
    pub audit: Arc<Audit>,
    pub runtime_dir: PathBuf,
    /// Local disk image used when a `network.nos_check` block omits `part_ref`/`digest` — the
    /// "use the pinned default build" case §6.0.3 documents. Still useful even now that a
    /// published `part_ref` is fetchable (`vxedge_core::registry`): it lets an operator on a
    /// slow or offline link pre-stage the image once rather than have every experiment run
    /// pull it, the same convention `--vxota-bin`/`--vxtelemetry-bin` already use for
    /// "something vxedged needs but does not itself provision."
    pub default_image: Option<PathBuf>,
    /// Where a published `part_ref` gets pulled to (`vxedge_core::registry::fetch`,
    /// `docs/ROADMAP.md` #19). Content-addressed by digest, so this is shared across every
    /// experiment that references the same pinned build — SONiC-VS is 6+ GB, and re-pulling it
    /// per experiment would be its own reproducibility footgun (slow, and a mid-run network
    /// blip becomes a flaky test failure instead of a one-time setup cost).
    pub cache_dir: PathBuf,
}

impl NosCheckSvc {
    /// Resolves the experiment's declared `network.nos_check` to a local disk image this host
    /// can boot: a local `part_ref` resolves directly, a published one is pulled through
    /// `vxedge_core::registry::fetch` (cached by digest, `docs/ROADMAP.md` #19), and no
    /// `part_ref` at all falls back to `default_image`.
    async fn resolve(
        &self,
        mref: Option<&ManifestRef>,
    ) -> Result<(vxedge_core::model::Experiment, PathBuf, String), Status> {
        let (yaml, sha256, dir) = resolve_manifest(mref).await?;
        let model = parse_to_model(&yaml).map_err(|e| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("workspace invalid: {e}"),
            )
        })?;
        let nos_check = model.nos_check.clone().ok_or_else(|| {
            crate::errors::precondition(
                crate::errors::R::WorkspaceInvalid,
                "this experiment declares no `network.nos_check` block — nothing to check",
            )
        })?;
        let image = match &nos_check.part_ref {
            Some(r) if is_local_nos_check_ref(r) => {
                let p = PathBuf::from(r);
                if p.is_absolute() {
                    p
                } else {
                    let Some(dir) = &dir else {
                        return Err(crate::errors::invalid(
                            crate::errors::R::WorkspaceInvalid,
                            "`network.nos_check.part_ref` is a relative path, which needs a \
                             workspace directory to resolve against — an inline manifest has none",
                        ));
                    };
                    dir.join(p)
                }
            }
            Some(r) => {
                // `digest` is required alongside a non-local `part_ref` — enforced together in
                // `model::build` (§13: a published ref with no digest isn't reproducible) — so
                // this is reachable only with a real digest in hand, never `None` here.
                let Some(digest) = nos_check.digest.clone() else {
                    return Err(crate::errors::invalid(
                        crate::errors::R::WorkspaceInvalid,
                        "`network.nos_check.part_ref` is a published ref but declares no \
                         `digest` — published refs must be digest-pinned (§13)",
                    ));
                };
                let reference = r.clone();
                let cache_dir = self.cache_dir.clone();
                let pulled_dir = tokio::task::spawn_blocking(move || {
                    vxedge_core::registry::fetch(&reference, &digest, &cache_dir)
                })
                .await
                .map_err(|e| Status::internal(format!("registry fetch task panicked: {e}")))?
                .map_err(|e| {
                    crate::errors::unavailable(
                        crate::errors::R::BackendUnavailable,
                        format!("fetching `network.nos_check.part_ref` `{r}` failed: {e}"),
                    )
                })?;
                disk_file_in(&pulled_dir).map_err(|e| {
                    Status::internal(format!(
                        "pulled `{r}` but could not identify its disk image: {e}"
                    ))
                })?
            }
            None => self.default_image.clone().ok_or_else(|| {
                crate::errors::precondition(
                    crate::errors::R::WorkspaceInvalid,
                    "this experiment's `network.nos_check` declares no `part_ref` and this \
                     daemon has no default image configured — start vxedged with \
                     `--sonic-vs-image <path>`, or declare a local `part_ref` in the manifest",
                )
            })?,
        };
        if !image.is_file() {
            return Err(crate::errors::precondition(
                crate::errors::R::HostRequirementUnmet,
                format!(
                    "nos_check image `{}` does not exist on this host",
                    image.display()
                ),
            ));
        }
        Ok((model, image, sha256))
    }

    fn instance_dir(&self, scope: &crate::scope::RunScope, experiment_id: &str) -> PathBuf {
        scope.dir.join(format!("nos-check-{experiment_id}"))
    }
}

/// Copies `image` into `instance_dir` if not already there, and boots it under `name`. Shared by
/// `Up` and `Verify`: both need the same never-boot-the-shared-path-directly discipline (QEMU
/// opens a qcow2 read-write, and SONiC's first-boot sequence writes to disk — found live,
/// `docs/ROADMAP.md` #16).
fn boot_disposable_copy(
    name: &str,
    image: &std::path::Path,
    instance_dir: &std::path::Path,
) -> Result<vxedge_core::sonic::lifecycle::NosCheckLifecyclePlan, String> {
    std::fs::create_dir_all(instance_dir).map_err(|e| e.to_string())?;
    let copy = instance_dir.join("nos-check.img");
    if !copy.exists() {
        std::fs::copy(image, &copy).map_err(|e| e.to_string())?;
    }
    let plan = vxedge_core::sonic::lifecycle::NosCheckLifecyclePlan {
        name: name.to_string(),
        image: copy,
        memory_mb: 4096,
        vcpus: 2,
    };
    vxedge_core::sonic::lifecycle::nos_check_up(&plan, instance_dir).map_err(|e| e.to_string())?;
    Ok(plan)
}

#[tonic::async_trait]
impl NosCheckService for NosCheckSvc {
    async fn up(&self, req: Request<NosCheckUpRequest>) -> Result<Response<Job>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let req = req.into_inner();
        let (model, image, sha256) = self.resolve(req.experiment.as_ref()).await?;
        self.audit.record(
            "NosCheckService.Up",
            serde_json::json!({ "manifest_sha256": sha256, "experiment": model.id }),
        );
        let name = format!("nos-check-{}", model.id);
        let instance_dir = self.instance_dir(&scope, &model.id);
        let experiment_id = model.id.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit("nos-check.up", move |p| async move {
                p.update(20, "copying disposable boot image and starting QEMU");
                blocking(move || boot_disposable_copy(&name, &image, &instance_dir)).await?;
                let msg = "nos_check instance up".to_string();
                events.emit(crate::events::EventKind::NosCheckUp, &experiment_id, &msg);
                p.update(100, &msg);
                Ok::<_, crate::jobs::JobFailure>(msg)
            })
            .await;
        Ok(Response::new(job))
    }

    async fn down(&self, req: Request<NosCheckDownRequest>) -> Result<Response<Job>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        crate::scope::guard(&req, &self.runtime_dir, &scope)?;
        let req = req.into_inner();
        let (yaml, sha256, _dir) = resolve_manifest(req.experiment.as_ref()).await?;
        let model = parse_to_model(&yaml).map_err(|e| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("workspace invalid: {e}"),
            )
        })?;
        self.audit.record(
            "NosCheckService.Down",
            serde_json::json!({ "manifest_sha256": sha256, "experiment": model.id }),
        );
        let name = format!("nos-check-{}", model.id);
        let instance_dir = self.instance_dir(&scope, &model.id);
        let experiment_id = model.id.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit("nos-check.down", move |p| async move {
                p.update(50, "stopping nos_check instance");
                blocking::<_, String, _>(move || {
                    let plan = vxedge_core::sonic::lifecycle::NosCheckLifecyclePlan {
                        name,
                        // Unused by `nos_check_down` (only `.name` matters for locating the
                        // pidfile/socket), but the type demands them.
                        image: PathBuf::new(),
                        memory_mb: 0,
                        vcpus: 0,
                    };
                    vxedge_core::sonic::lifecycle::nos_check_down(&plan, &instance_dir)
                        .map_err(|e| e.to_string())?;
                    let _ = std::fs::remove_dir_all(&instance_dir);
                    Ok(())
                })
                .await?;
                let msg = "nos_check instance down".to_string();
                events.emit(crate::events::EventKind::NosCheckDown, &experiment_id, &msg);
                p.update(100, &msg);
                Ok::<_, crate::jobs::JobFailure>(msg)
            })
            .await;
        Ok(Response::new(job))
    }

    async fn status(
        &self,
        req: Request<NosCheckStatusRequest>,
    ) -> Result<Response<NosCheckStatus>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        let req = req.into_inner();
        let (yaml, _sha256, _dir) = resolve_manifest(req.experiment.as_ref()).await?;
        let model = parse_to_model(&yaml).map_err(|e| {
            crate::errors::invalid(
                crate::errors::R::WorkspaceInvalid,
                format!("workspace invalid: {e}"),
            )
        })?;
        // Same requirement `Up`/`Down`/`Verify` enforce via `resolve()` — checked directly here
        // rather than through it, since `Status` needs no image resolution. Without this, an
        // experiment declaring no `network.nos_check` at all would report "not running" as if
        // a check existed and simply wasn't up, rather than naming the real reason there's
        // nothing to report on.
        if model.nos_check.is_none() {
            return Err(crate::errors::precondition(
                crate::errors::R::WorkspaceInvalid,
                "this experiment declares no `network.nos_check` block — nothing to check",
            ));
        }
        let name = format!("nos-check-{}", model.id);
        let instance_dir = self.instance_dir(&scope, &model.id);
        let observation = tokio::task::spawn_blocking(move || {
            let plan = vxedge_core::sonic::lifecycle::NosCheckLifecyclePlan {
                name,
                image: PathBuf::new(),
                memory_mb: 0,
                vcpus: 0,
            };
            vxedge_core::sonic::lifecycle::nos_check_status(&plan, &instance_dir)
        })
        .await
        .map_err(|e| Status::internal(format!("status task panicked: {e}")))?;
        let detail = if observation.present {
            "nos_check instance running"
        } else {
            "nos_check instance not running"
        };
        Ok(Response::new(NosCheckStatus {
            status: Some(crate::status::resource_status(
                format!("nos-check-{}", model.id),
                ResourceKind::NosCheck,
                &observation,
                detail,
            )),
        }))
    }

    async fn verify(&self, req: Request<NosCheckVerifyRequest>) -> Result<Response<Job>, Status> {
        let scope = crate::scope::of(&req, &self.runtime_dir, req.get_ref().run.as_ref(), None)?;
        let opts = crate::jobs::JobOpts::request(&req, &req.get_ref().request_id);
        let req = req.into_inner();
        let (model, image, sha256) = self.resolve(req.experiment.as_ref()).await?;
        self.audit.record(
            "NosCheckService.Verify",
            serde_json::json!({ "manifest_sha256": sha256, "experiment": model.id }),
        );
        let gateway_plan = vxedge_core::gateway::GatewayPlan::from_model(&model, scope.instance)
            .map_err(|e| {
                crate::errors::invalid(
                    crate::errors::R::WorkspaceInvalid,
                    format!("gateway plan: {e}"),
                )
            })?;
        let trunk_port = model
            .nos_check
            .as_ref()
            .expect("resolve() already required network.nos_check to be declared")
            .trunk_port
            .clone();
        let sonic_plan =
            vxedge_core::sonic::plan::SonicPlan::from_gateway_plan(&gateway_plan, trunk_port);
        let config = vxedge_core::sonic::render::render(&sonic_plan);

        // A name unique per call, never `Up`'s own `nos-check-<id>`: `Verify` always does its
        // own fresh boot and always tears down when it finishes, so it must never collide with
        // — or reuse — an instance a separate `Up` call left running. Reusing one would hang:
        // a second console connection to an already-logged-in guest never sees `login:` again.
        let name = format!("nos-check-verify-{}-{}", model.id, std::process::id());
        let instance_dir = scope.dir.join(format!("nos-check-verify-{}", model.id));
        let experiment_id = model.id.clone();
        let events = self.engine.events().clone();
        let job = self
            .engine
            .submit_with(opts, "nos-check.verify", move |p| async move {
                p.update(10, "booting a disposable nos_check instance");
                let outcome = blocking(move || {
                    let plan = boot_disposable_copy(&name, &image, &instance_dir)?;
                    let teardown = |plan: &vxedge_core::sonic::lifecycle::NosCheckLifecyclePlan,
                                    dir: &std::path::Path| {
                        let _ = vxedge_core::sonic::lifecycle::nos_check_down(plan, dir);
                        let _ = std::fs::remove_dir_all(dir);
                    };
                    let sock = instance_dir.join(format!("nos-check-{}.console.sock", plan.name));
                    let result = (|| {
                        let mut console = vxedge_core::sonic::lifecycle::Console::connect(
                            &sock,
                            &plan.name,
                            std::time::Duration::from_secs(10),
                        )
                        .map_err(|e| e.to_string())?;
                        vxedge_core::sonic::config_check::login(
                            &mut console,
                            std::time::Duration::from_secs(150),
                        )
                        .map_err(|e| e.to_string())?;
                        vxedge_core::sonic::config_check::verify_config_parity(
                            &mut console,
                            &config,
                        )
                        .map_err(|e| e.to_string())
                    })();
                    teardown(&plan, &instance_dir);
                    result
                })
                .await;
                let report = outcome?;
                if report.ok() {
                    let msg = format!(
                        "nos_check verify: {}/{} fields match",
                        report.checked, report.checked
                    );
                    events.emit(
                        crate::events::EventKind::NosCheckVerified,
                        &experiment_id,
                        &msg,
                    );
                    p.update(100, &msg);
                    Ok(msg)
                } else {
                    let matched = report.checked - report.mismatches.len();
                    let detail = report
                        .mismatches
                        .iter()
                        .map(|m| {
                            format!(
                                "{}.{}: declared `{}`, live `{}`",
                                m.key, m.field, m.declared, m.live
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    let msg = format!(
                        "nos_check verify: {matched}/{} fields match — {detail}",
                        report.checked
                    );
                    events.emit(
                        crate::events::EventKind::NosCheckVerified,
                        &experiment_id,
                        &msg,
                    );
                    Err(msg)
                }
            })
            .await?;
        Ok(Response::new(job))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_profile_whose_node_is_up_runs_inside_it() {
        use vxedge_core::traffic::{ProfileEndpoint, ResolvedProfile};
        let net = std::env::temp_dir().join(format!("vx-endpoints-{}", std::process::id()));
        std::fs::create_dir_all(net.join("vzp-present")).unwrap();
        let profile = |iface: &str| ResolvedProfile {
            id: "load".into(),
            source: ProfileEndpoint::VlanNodePeer {
                peer_iface: iface.into(),
                vlan: 103,
                addr: "10.103.0.2".into(),
            },
            target: ProfileEndpoint::VlanUplinkFarSide {
                uplink_peer: "vxup0p".into(),
                vlan: 103,
                addr: "10.103.0.1".into(),
                netns: "vxh0".into(),
            },
            pps: None,
            bandwidth_mbps: Some(10),
            payload_bytes: 1200,
        };
        assert!(inside_nodes(&[profile("vzp-present")], &net).is_empty());
        assert_eq!(inside_nodes(&[profile("vzp-gone")], &net), ["load"]);
        let _ = std::fs::remove_dir_all(&net);
    }

    #[test]
    fn a_device_end_on_the_host_is_refused_when_another_runs_end_holds_its_subnet() {
        use vxedge_core::traffic::{ProfileEndpoint, ResolvedProfile};
        let profile = ResolvedProfile {
            id: "load".into(),
            source: ProfileEndpoint::VlanNodePeer {
                peer_iface: "vp1-node-a".into(),
                vlan: 103,
                addr: "10.103.0.2".into(),
            },
            target: ProfileEndpoint::VlanUplinkFarSide {
                uplink_peer: "vxup1p".into(),
                vlan: 103,
                addr: "10.103.0.1".into(),
                netns: "vxh1".into(),
            },
            pps: None,
            bandwidth_mbps: Some(10),
            payload_bytes: 64,
        };
        let held = [("vp0-node-a".to_string(), "10.103.0.2/24".to_string())];
        let slot1 = vxedge_core::instance::Instance::parse("1").unwrap();
        let why = host_subnet_held(&profile, &held, slot1).expect("another run's end holds it");
        assert!(why.contains("vp0-node-a"), "{why}");
        // This run's own ends, another subnet, or an address vxedge did not place are no clash.
        for addrs in [
            [("vp1-node-a".to_string(), "10.103.0.2/24".to_string())],
            [("vp1-node-b".to_string(), "10.103.0.2/24".to_string())],
            [("vp0-node-b".to_string(), "10.104.0.2/24".to_string())],
            [("eth0".to_string(), "10.103.0.9/24".to_string())],
        ] {
            assert!(
                host_subnet_held(&profile, &addrs, slot1).is_none(),
                "{addrs:?}"
            );
        }
    }

    use super::*;

    /// A `SvcSvc` whose runtime dir does not exist: every case here must be decided from the
    /// request alone, before anything touches the filesystem (the audit log degrades to
    /// tracing-only on its own).
    fn svc() -> SvcSvc {
        let runtime_dir = PathBuf::from("/nonexistent/vxedged-svc-test");
        SvcSvc {
            engine: JobEngine::new(EventBus::new()),
            audit: Arc::new(Audit::new(&runtime_dir)),
            shell: Shell {
                netns: None,
                escalate: false,
            },
            state: SharedState::default(),
            runtime_dir,
            bins: vxedge_core::services::ServiceBinaries {
                vxota: "vxota".into(),
                vxota_probe: "vxota-probe".into(),
                vxtelemetry: "vxtelemetry".into(),
            },
            cache_dir: PathBuf::from("/nonexistent/vxedged-svc-test-cache"),
        }
    }

    /// An unknown type is a caller mistake, not a stopped service: the error says so and lists
    /// what would have been accepted.
    fn assert_rejects_unknown(status: Status) {
        assert_eq!(status.code(), tonic::Code::InvalidArgument, "{status:?}");
        let msg = status.message();
        for needle in ["bogus", "\"ota\"", "\"telemetry\""] {
            assert!(msg.contains(needle), "`{msg}` should mention {needle}");
        }
    }

    #[tokio::test]
    async fn status_rejects_an_unknown_service_type() {
        let req = Request::new(SvcStatusRequest {
            service_type: "bogus".into(),
            ..Default::default()
        });
        assert_rejects_unknown(svc().status(req).await.unwrap_err());
    }

    #[tokio::test]
    async fn up_rejects_an_unknown_service_type() {
        let req = Request::new(SvcUpRequest {
            service_type: "bogus".into(),
            ..Default::default()
        });
        assert_rejects_unknown(svc().up(req).await.unwrap_err());
    }

    #[tokio::test]
    async fn down_rejects_an_unknown_service_type() {
        let req = Request::new(SvcDownRequest {
            service_type: "bogus".into(),
            ..Default::default()
        });
        assert_rejects_unknown(svc().down(req).await.unwrap_err());
    }

    #[tokio::test]
    async fn an_empty_service_type_is_still_required() {
        let status = svc()
            .status(Request::new(SvcStatusRequest::default()))
            .await
            .unwrap_err();
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert_eq!(
            status.message(),
            "service_type is required (\"ota\" or \"telemetry\")"
        );
    }

    #[tokio::test]
    async fn a_known_service_type_that_is_not_running_reports_down() {
        let req = Request::new(SvcStatusRequest {
            service_type: "ota".into(),
            ..Default::default()
        });
        let status = svc().status(req).await.unwrap().into_inner();
        assert_eq!(status.state, ResourceState::Down as i32);
        assert_eq!(status.vxid, "svc-ota");
    }

    #[test]
    fn a_run_records_its_shaping_kind() {
        let plain = "kind: experiment\nid: e\nvehicles: [veh]\nnetwork:\n  slices:\n    - { id: adas, mode: vlan, vlan: 101 }\n---\nkind: vehicle\nid: veh\ndevices: {}\n";
        let model = vxedge_core::model::load_yaml(plain).unwrap();
        assert_eq!(shaping_kind(&model), "htb");
        let shaped = plain.replace(
            "vlan: 101 }\n",
            "vlan: 101 }\n  shaping:\n    kind: gate-schedule\n    windows:\n      - { id: w, open: [adas, default], duration_us: 10000 }\n",
        );
        let model = vxedge_core::model::load_yaml(&shaped).unwrap();
        assert_eq!(shaping_kind(&model), "gate-schedule");
    }

    #[test]
    fn a_run_records_its_time_sync_kind() {
        let plain = "kind: experiment\nid: e\nvehicles: [veh]\nnetwork:\n  slices:\n    - { id: adas, mode: vlan, vlan: 101 }\n---\nkind: vehicle\nid: veh\ndevices: {}\n";
        let model = vxedge_core::model::load_yaml(plain).unwrap();
        assert_eq!(time_sync_kind(&model), None);
        let synced = vxedge_core::model::build(
            &vxedge_core::Workspace::from_yaml(&plain.replace(
                "vlan: 101 }\n",
                "vlan: 101 }\n  time_sync: { kind: gptp, followers: [ecu1] }\n",
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(time_sync_kind(&synced), Some("gptp"));
    }

    #[test]
    fn the_active_record_reads_back_and_a_damaged_one_does_not() {
        let dir = std::env::temp_dir().join(format!("vxedged-active-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_active_record(&dir).is_none());
        std::fs::write(active_record(&dir), "not json").unwrap();
        assert!(read_active_record(&dir).is_none());
        std::fs::write(
            active_record(&dir),
            r#"{"id":"vehicle-a","dir":"/ws/a","bridge":"vxbr0","vehicle":"a"}"#,
        )
        .unwrap();
        assert_eq!(
            read_active_record(&dir),
            Some(ActiveRecord {
                id: "vehicle-a".into(),
                dir: "/ws/a".into(),
                bridge: "vxbr0".into(),
                sha256: None,
                identity_algorithm: None,
                run_id: None,
                started_unix_ms: None,
                package: None,
                kernel: None,
                shaping: None,
                time_sync: None,
                vehicle: Some("a".into()),
            })
        );
        std::fs::write(
            active_record(&dir),
            r#"{"id":"exp-tsn","dir":"/ws/t","bridge":"vxbr0","shaping":"gate-schedule"}"#,
        )
        .unwrap();
        assert_eq!(
            read_active_record(&dir).unwrap().shaping.as_deref(),
            Some("gate-schedule")
        );
        std::fs::write(
            active_record(&dir),
            r#"{"id":"exp-gptp","dir":"/ws/t","bridge":"vxbr0","time_sync":"gptp"}"#,
        )
        .unwrap();
        assert_eq!(
            read_active_record(&dir).unwrap().time_sync.as_deref(),
            Some("gptp")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A subscriber that falls behind is told, and the stream ends, rather than leaving a gap.
    #[tokio::test]
    async fn a_lagging_subscriber_is_told_events_were_lost() {
        use tokio_stream::StreamExt;
        let svc = EventSvc {
            bus: EventBus::sized(2, 16),
        };
        let mut stream = svc
            .subscribe(Request::new(SubscribeRequest::default()))
            .await
            .unwrap()
            .into_inner();
        for i in 0..10 {
            svc.bus
                .emit(crate::events::EventKind::ZoneUp, &format!("n{i}"), "");
        }
        let mut lost = None;
        while let Some(item) = stream.next().await {
            if let Err(status) = item {
                lost = Some(status);
                break;
            }
        }
        let status = lost.expect("the stream reports the loss");
        assert_eq!(status.code(), tonic::Code::DataLoss);
        assert!(stream.next().await.is_none(), "and then ends");
    }

    /// What `up` writes into the run record reads back as written, and a run without a package
    /// records the kernel and nothing about a package.
    #[test]
    fn provenance_round_trips_through_the_run_record() {
        let package = RunPackage {
            id: "vxedge/x".into(),
            version: "1.0.0".into(),
            digest: "sha256:abc".into(),
            locked: true,
        };
        let kernel = RunningKernel {
            release: "6.12.0".into(),
            preempt_rt: false,
        };
        let record = serde_json::Value::Object(provenance(Some(&package), &kernel));
        assert_eq!(
            provenance_of(&record),
            (Some(package), Some(kernel.clone()))
        );
        let bare = serde_json::Value::Object(provenance(None, &kernel));
        assert!(bare.get("package_digest").is_none());
        assert_eq!(provenance_of(&bare), (None, Some(kernel)));
    }
}
