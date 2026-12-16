//! Build the domain model from a loaded §6.0 workspace.
//!
//! §6.0 declares `zones`, `devices` and `functions` natively, so this reads them rather than
//! deriving one from another — an earlier version had to synthesize a function per device
//! because the schema could not say what a function was, and closing that gap is what made
//! `channels` and per-function part targeting expressible.
//!
//! What this file still *does* decide is everything the YAML leaves implicit: which part a
//! function boots and whether the device can run it ([`part_kind`]), how a slice's QoS defaults,
//! and how narrowing from YAML's `u64` is range-checked. Those are model concerns rather than
//! schema ones, which is why the model is a separate type from the parsed document — each can
//! change for its own reasons.

use super::*;
use crate::workspace::{LinkKindDoc, PartEntry, VehicleDoc, Workspace};
use serde_yaml_ng::Value;

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error(
        "experiment `{experiment}`: vehicle `{vehicle}` declares a second `signal_plane`, and one \
         gateway carries one"
    )]
    TwoSignalPlanes { experiment: String, vehicle: String },
    #[error(
        "vehicle `{vehicle}`: service `{service}` has no `on:`. A vehicle's service is placed on \
         one of its devices."
    )]
    UnplacedVehicleService { vehicle: String, service: String },
    #[error(
        "experiment `{experiment}`: service `{service}` sets `on: {device}`. Only a vehicle \
         places services; declare it there."
    )]
    PlacedExperimentService {
        experiment: String,
        service: String,
        device: String,
    },
    #[error(
        "service `{service}` of type `{service_type}` is declared twice: `{key}` already exists \
         in this workspace, and one service type has one owner"
    )]
    ServiceDeclaredTwice {
        service: String,
        service_type: &'static str,
        key: String,
    },
    #[error("workspace has no `kind: experiment` document")]
    NoExperiment,
    #[error("experiment `{experiment}` names no vehicle")]
    NoEntity { experiment: String },
    #[error(
        "experiment `{experiment}` references vehicle `{entity}`, which is not in this workspace"
    )]
    UnknownEntity { experiment: String, entity: String },
    #[error("experiment `{experiment}` isolates `{device}`, which is not a device of its vehicles")]
    UnknownIsolate { experiment: String, device: String },
    #[error(
        "experiment `{experiment}` names baseline `{baseline}`, which is not a `kind: baseline` \
         document in this workspace"
    )]
    UnknownBaseline {
        experiment: String,
        baseline: String,
    },
    #[error(
        "component `{component}` has {count} parts. A device runs one loadable; publish them as \
         a single `stack`-layer composite and reference that."
    )]
    LayeredStack { component: String, count: usize },
    #[error("component `{component}` has no part — nothing to run on it")]
    NoPart { component: String },
    #[error(
        "baseline `{baseline}`: part `{part}` sets `run`, but {why}. `run` is valid only on a \
         part a `container` device runs as its payload: a published or `localhost/` container \
         image."
    )]
    RunNotOnPayload {
        baseline: String,
        part: String,
        why: String,
    },
    #[error(
        "`{component}`: part `{part}` is a {kind}, but the device it deploys onto runs the \
         `{backend}` backend. A container backend boots a container image; libvirt, \
         qemu-microvm and cloud-hypervisor boot a guest bundle; wasm-capsule runs a `kind: wasm` \
         module. Point this target at the right part, or correct the \
         device's `backend`."
    )]
    PartKindMismatch {
        component: String,
        part: String,
        kind: &'static str,
        backend: &'static str,
    },
    #[error(
        "`{component}`: part `{part}` declares `kind: {kind}` — expected container, bundle or wasm"
    )]
    UnknownPartKind {
        component: String,
        part: String,
        kind: String,
    },
    #[error(
        "device `{device}` declares backend `{backend}`, which is not container, qemu-microvm, libvirt, cloud-hypervisor or wasm-capsule"
    )]
    UnknownBackend { device: String, backend: String },
    #[error(
        "device `{device}` declares role `{role}` — expected zone-controller, hpc, gateway, ecu, \
         sensor, actuator or switch"
    )]
    UnknownRole { device: String, role: String },
    #[error("the experiment's `{block}:` block is malformed: {detail}")]
    MalformedBlock { block: &'static str, detail: String },
    #[error("`{field}` is {value}, which does not fit a {ty} (max {max})")]
    OutOfRange {
        field: String,
        value: u64,
        ty: &'static str,
        max: u64,
    },
    #[error(
        "link `{link}`: `impairments.loss_pct` is {loss} — expected a percentage between 0 and 100"
    )]
    LossOutOfRange { link: String, loss: f64 },
    #[error("`network.data_plane` is `{data_plane}` — expected `kernel-bridge` or `ovs`")]
    UnknownDataPlane { data_plane: String },
    #[error("`network.shaping` declares `kind: {kind}` — expected `gate-schedule`")]
    UnknownShapingKind { kind: String },
    #[error("`network.time_sync` declares `kind: {kind}` — expected `gptp`")]
    UnknownTimeSyncKind { kind: String },
    #[error(
        "`network.shaping`: window `{window}` has `duration_us: {duration_us}` — expected a whole \
         number of microseconds from 1 to {max}"
    )]
    WindowDurationOutOfRange {
        window: String,
        duration_us: u64,
        max: u64,
    },
    #[error("tunnel `{tunnel}` declares `kind: {kind}` — expected `wireguard` or `vxlan`")]
    UnknownTunnelKind { tunnel: String, kind: String },
    #[error(
        "tunnel `{tunnel}` is missing `{field}` — a `wireguard` tunnel needs its own \
         listen_port, address and the peer's public_key to be provisionable; the local private \
         key is never declared here (`vxedge status` reports it once minted)"
    )]
    MissingTunnelField { tunnel: String, field: &'static str },
    #[error(
        "vxlan tunnel `{tunnel}` is missing `{field}` — a vxlan tunnel needs its own vni, the \
         remote gateway's address, and at least one slice to extend"
    )]
    MissingVxlanTunnelField { tunnel: String, field: &'static str },
    #[error(
        "vxlan tunnel `{tunnel}` declares `vni: {vni}`, which does not fit VXLAN's 24-bit \
         network identifier (max 16777215)"
    )]
    VniOutOfRange { tunnel: String, vni: u64 },
    #[error(
        "device `{device}` declares `realtime.pinned_cpus` containing `{value}`, which is not \
         a non-negative integer that fits a CPU index — every entry must be, not just some"
    )]
    MalformedPinnedCpu { device: String, value: String },
    #[error("device `{device}` declares `qemu:`, which only a `qemu-microvm` device takes")]
    QemuOptionsOnOtherBackend { device: String },
    #[error("device `{device}` declares `qemu.{key}: {value}`; expected {expected}")]
    MalformedQemuOption {
        device: String,
        key: String,
        value: String,
        expected: &'static str,
    },
    #[error(
        "device `{device}` declares `qemu.machine: q35` without `transport: pci`; q35 has no \
         virtio-mmio slots, so its NIC is on the PCI bus"
    )]
    Q35WithoutPci { device: String },
    #[error("slice `{slice}` declares `mode: {mode}` — expected `vlan` or `s-nssai`")]
    UnknownSliceMode { slice: String, mode: String },
    #[error("vxlan tunnel `{tunnel}` declares `remote: {remote}`, which is not a valid IP address")]
    MalformedTunnelRemote { tunnel: String, remote: String },
    #[error("`network.nos_check.kind` is `{kind}` — expected `sonic-vs`")]
    UnknownNosCheckKind { kind: String },
    #[error("`network.nos_check` is missing `trunk_port`")]
    MissingNosCheckTrunkPort,
    #[error(
        "`network.nos_check.trunk_port` is `{port}`, which is not one of the pinned image's own \
         port names — expected one of: {valid}. This isn't a name vxedge invents; it comes from \
         the image itself (confirmed by actually booting it, `vxparts/parts/gw/nos/os/sonic-vs`), \
         so a typo here is caught now rather than as a boot-time failure later."
    )]
    UnknownNosCheckTrunkPort { port: String, valid: String },
    #[error(
        "`network.nos_check` declares `{present}` without `{missing}` — both `part_ref` and \
         `digest` are required together (a ref with no digest isn't reproducible, §13; a digest \
         with no ref names nothing) or both omitted, to use the default pinned build"
    )]
    NosCheckRefWithoutDigest {
        present: &'static str,
        missing: &'static str,
    },
    #[error(
        "`network.nos_check.digest` is `{digest}` — expected `sha256:` followed by 64 hex \
         characters"
    )]
    MalformedNosCheckDigest { digest: String },
    #[error("traffic profile `{profile}` is missing `{field}`")]
    MissingTrafficField {
        profile: String,
        field: &'static str,
    },
    #[error(
        "function `{function}` declares `asil: {asil}` — expected QM, A, B, C or D \
         (case-insensitive). A typo here would otherwise silently read as \"no ASIL declared\", \
         which is the wrong failure mode for a safety classification."
    )]
    UnknownAsil { function: String, asil: String },
    #[error(
        "channel `{channel}` declares `protocol: {protocol}` — expected dds, zenoh, someip, \
         udp, tcp or can"
    )]
    UnknownChannelProtocol { channel: String, protocol: String },
    #[error(
        "channel `{channel}` declares `qos.reliability: {reliability}` — expected `reliable` \
         or `best-effort`"
    )]
    UnknownChannelReliability {
        channel: String,
        reliability: String,
    },
}

/// Range-checked narrowing from YAML's `u64`.
///
/// §6.1 got this for free: serde types the field `u16`/`u8` and rejects anything larger. The
/// model reads `as_u64()` and used to cast, which silently wraps — `vlan: 70000` became VLAN
/// 4464 and provisioned the wrong slice with nothing reported. Narrowing has to be checked, so
/// it is checked in one place.
fn narrow<T>(spec: &Value, key: &str, field: &str) -> Result<Option<T>, ModelError>
where
    T: TryFrom<u64> + Copy,
{
    let Some(v) = spec.get(key).and_then(|v| v.as_u64()) else {
        return Ok(None);
    };
    T::try_from(v)
        .map(Some)
        .map_err(|_| ModelError::OutOfRange {
            field: field.to_string(),
            value: v,
            ty: std::any::type_name::<T>(),
            max: match std::mem::size_of::<T>() {
                1 => u64::from(u8::MAX),
                2 => u64::from(u16::MAX),
                4 => u64::from(u32::MAX),
                _ => u64::MAX,
            },
        })
}

fn str_of<'a>(spec: &'a Value, key: &str) -> Option<&'a str> {
    spec.get(key).and_then(|v| v.as_str())
}

fn backend_of(device: &str, spec: &Value) -> Result<Option<Backend>, ModelError> {
    match str_of(spec, "backend") {
        None => Ok(None),
        Some(name) => name
            .parse()
            .map(Some)
            .map_err(|()| ModelError::UnknownBackend {
                device: device.to_string(),
                backend: name.to_string(),
            }),
    }
}

fn data_plane_of(raw: &Value) -> Result<DataPlaneKind, ModelError> {
    match raw
        .get("network")
        .and_then(|n| n.get("data_plane"))
        .and_then(|v| v.as_str())
    {
        None => Ok(DataPlaneKind::KernelBridge),
        Some("kernel-bridge") => Ok(DataPlaneKind::KernelBridge),
        Some("ovs") => Ok(DataPlaneKind::Ovs),
        Some(other) => Err(ModelError::UnknownDataPlane {
            data_plane: other.to_string(),
        }),
    }
}

/// `network.shaping` as written. Typed here, unlike the rest of `network`, so a misspelt key in a
/// window (`duration_ms`) is refused instead of read as an absent one.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ShapingDoc {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    windows: Vec<ShapingWindowDoc>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ShapingWindowDoc {
    id: String,
    #[serde(default)]
    open: Vec<String>,
    duration_us: u64,
}

/// `network.shaping` (`ARCHITECTURE.md` §6.0.3) — absent means the HTB tree. What its windows
/// refer to is checked with the rest of the model ([`Experiment::check`]); this reads the block.
fn shaping_of(raw: &Value) -> Result<Option<Shaping>, ModelError> {
    let Some(block) = raw.get("network").and_then(|n| n.get("shaping")) else {
        return Ok(None);
    };
    let doc: ShapingDoc =
        serde_yaml_ng::from_value(block.clone()).map_err(|e| ModelError::MalformedBlock {
            block: "network.shaping",
            detail: e.to_string(),
        })?;
    let kind = match doc.kind.as_deref() {
        None | Some("gate-schedule") => ShapingKind::GateSchedule,
        Some(other) => {
            return Err(ModelError::UnknownShapingKind {
                kind: other.to_string(),
            });
        }
    };
    let windows = doc
        .windows
        .into_iter()
        .map(|w| {
            if w.duration_us == 0 || w.duration_us > MAX_WINDOW_US {
                return Err(ModelError::WindowDurationOutOfRange {
                    window: w.id,
                    duration_us: w.duration_us,
                    max: MAX_WINDOW_US,
                });
            }
            Ok(ShapingWindow {
                id: w.id,
                open: w.open,
                duration_us: w.duration_us as u32,
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(Some(Shaping { kind, windows }))
}

/// `network.time_sync` as written. Typed, as `network.shaping` is, so a misspelt key
/// (`follower`) is refused instead of read as an absent one.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TimeSyncDoc {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    followers: Vec<String>,
}

/// `network.time_sync` (`ARCHITECTURE.md` §6.0.3) — absent means none. What its followers refer
/// to is checked with the rest of the model ([`Experiment::check`]); this reads the block.
fn time_sync_of(raw: &Value) -> Result<Option<TimeSync>, ModelError> {
    let Some(block) = raw.get("network").and_then(|n| n.get("time_sync")) else {
        return Ok(None);
    };
    let doc: TimeSyncDoc =
        serde_yaml_ng::from_value(block.clone()).map_err(|e| ModelError::MalformedBlock {
            block: "network.time_sync",
            detail: e.to_string(),
        })?;
    let kind = match doc.kind.as_deref() {
        None | Some("gptp") => TimeSyncKind::Gptp,
        Some(other) => {
            return Err(ModelError::UnknownTimeSyncKind {
                kind: other.to_string(),
            });
        }
    };
    Ok(Some(TimeSync {
        kind,
        followers: doc.followers,
    }))
}

fn resources_of(device: &str, spec: &Value) -> Result<Option<Resources>, ModelError> {
    let Some(r) = spec.get("resources") else {
        return Ok(None);
    };
    let memory_key = if r.get("memory").is_some() {
        "memory"
    } else {
        "memory_gb"
    };
    Ok(Some(Resources {
        cpu: narrow(r, "cpu", &format!("{device}.resources.cpu"))?,
        memory_gb: narrow(r, memory_key, &format!("{device}.resources.{memory_key}"))?,
        gpu: r.get("gpu").and_then(|v| v.as_str()).map(str::to_owned),
    }))
}

/// The one part targeting `component`. A `stack`-layer part wins over its own members: a stack
/// exists precisely to be the single pullable unit, so carrying both is not ambiguous.
///
/// Only the parts of `baseline`, the one the experiment names, are candidates: a workspace may
/// hold several baselines over one vehicle, and an A/B arm is two of them (`ARCHITECTURE.md`
/// §6.0). With no baseline named, every baseline document is read, which the workspace validator
/// allows only when there is one.
///
/// Returns the entry it chose beside the part, so [`check_run`] can tell a `run` on the entry a
/// device actually runs from one on an entry that lost to a stack.
fn sole_part<'w>(
    ws: &'w Workspace,
    baseline: Option<&str>,
    component: &str,
    backend: Option<Backend>,
) -> Result<(&'w PartEntry, Part), ModelError> {
    let candidates: Vec<&PartEntry> = ws
        .baselines
        .iter()
        .filter(|b| baseline.is_none_or(|id| b.id == id))
        .flat_map(|b| b.parts.iter())
        .filter(|p| {
            p.target_ids
                .as_ref()
                .is_some_and(|t| t.as_slice().contains(&component))
        })
        .collect();

    let chosen = match candidates.len() {
        0 => {
            return Err(ModelError::NoPart {
                component: component.to_string(),
            });
        }
        1 => candidates[0],
        n => {
            let stacks: Vec<&&PartEntry> = candidates
                .iter()
                .filter(|p| p.reference.contains("/stack/"))
                .collect();
            if stacks.len() == 1 {
                stacks[0]
            } else {
                return Err(ModelError::LayeredStack {
                    component: component.to_string(),
                    count: n,
                });
            }
        }
    };
    let kind = part_kind(component, chosen, backend)?;
    let run = chosen.run.clone().unwrap_or_default();
    Ok((
        chosen,
        Part {
            reference: chosen.reference.clone(),
            kind,
            digest: chosen.digest.clone(),
            local: chosen.is_local(),
            run: PartRun {
                args: run.args,
                env: run.env,
                cap_add: run.cap_add,
            },
        },
    ))
}

/// `run` is valid only on a part a `container` device runs as its payload (`ARCHITECTURE.md`
/// §6.0.2). Checks every entry of `baseline` (every baseline when none is named, as
/// [`sole_part`] reads them) that sets `run` and targets `component`, which runs on `device`
/// under `backend` from `chosen`, and refuses the first that does not hold, naming it.
fn check_run(
    ws: &Workspace,
    baseline: Option<&str>,
    component: &str,
    device: &str,
    backend: Option<Backend>,
    chosen: Option<(&PartEntry, &Part)>,
) -> Result<(), ModelError> {
    let selected = ws
        .baselines
        .iter()
        .filter(|b| baseline.is_none_or(|id| b.id == id));
    for b in selected {
        for entry in b.parts.iter().filter(|p| p.run.is_some()) {
            if !entry
                .target_ids
                .as_ref()
                .is_some_and(|t| t.as_slice().contains(&component))
            {
                continue;
            }
            let refuse = |why: String| ModelError::RunNotOnPayload {
                baseline: b.id.clone(),
                part: entry.reference.clone(),
                why,
            };
            match chosen {
                Some((c, _)) if !std::ptr::eq(c, entry) => {
                    return Err(refuse(format!(
                        "`{component}` runs `{}` instead, the stack part that wins over its \
                         members",
                        c.reference
                    )));
                }
                None => {
                    return Err(refuse(format!("`{component}` runs no part")));
                }
                Some(_) => {}
            }
            if backend != Some(Backend::Container) {
                return Err(refuse(format!(
                    "`{component}` is deployed on `{device}`, whose backend is `{}`",
                    backend.map_or("none", Backend::as_str)
                )));
            }
            if let Some((_, part)) = chosen
                && !part.is_oci_payload()
            {
                return Err(refuse(format!(
                    "on `{device}` it is not a published or `localhost/` container image (a \
                     `local/` part is a host process, and a bare path names no image Podman runs)"
                )));
            }
        }
    }
    Ok(())
}

/// What a part *is*, and whether the device can run it.
///
/// Three sources, in order: the baseline's explicit `kind:`, then the reference itself, then
/// the device's backend. The last is a fallback rather than the rule — deriving the kind from
/// the backend is what made a mismatch *unrepresentable*: a baseline pointing a `libvirt` arm at
/// a container image simply became a bundle, and the run failed at boot with nothing naming the
/// cause. Wherever the part says what it is, it is checked against the backend instead.
fn part_kind(
    component: &str,
    entry: &PartEntry,
    backend: Option<Backend>,
) -> Result<PartKind, ModelError> {
    let declared = match entry.kind.as_deref() {
        None => None,
        Some("container") => Some(PartKind::Container),
        Some("bundle") => Some(PartKind::Bundle),
        Some("wasm") => Some(PartKind::Wasm),
        Some("attach") => Some(PartKind::Attach),
        Some(other) => {
            return Err(ModelError::UnknownPartKind {
                component: component.to_string(),
                part: entry.reference.clone(),
                kind: other.to_string(),
            });
        }
    };
    let known = declared.or_else(|| kind_from_reference(&entry.reference));
    let Some(kind) = known else {
        // A bare path says nothing about itself, so the backend decides — the one case where
        // guessing is the only option, and the one the `kind:` field exists to remove.
        return Ok(match backend {
            Some(Backend::Container) | None => PartKind::Container,
            Some(Backend::WasmCapsule) => PartKind::Wasm,
            Some(Backend::Attach) => PartKind::Attach,
            Some(_) => PartKind::Bundle,
        });
    };
    let runnable = matches!(
        (kind, backend),
        (_, None)
            | (PartKind::Container, Some(Backend::Container))
            | (PartKind::Wasm, Some(Backend::WasmCapsule))
            | (PartKind::Attach, Some(Backend::Attach))
            | (
                PartKind::Bundle,
                Some(
                    Backend::Libvirt
                        | Backend::QemuMicrovm
                        | Backend::CloudHypervisor
                        | Backend::QemuMcu
                )
            )
    );
    if !runnable {
        return Err(ModelError::PartKindMismatch {
            component: component.to_string(),
            part: entry.reference.clone(),
            kind: match kind {
                PartKind::Container => "container",
                PartKind::Bundle => "bundle",
                PartKind::Wasm => "wasm",
                PartKind::Attach => "attach",
            },
            backend: backend.map_or("none", Backend::as_str),
        });
    }
    Ok(kind)
}

/// What a reference says about itself — deliberately little.
///
/// Only the `local/…` and `localhost/…` namespaces are conclusive: they name a host process or
/// a locally-built container image, never a guest bundle directory, and pointing a VM backend
/// at one is exactly the mistake the exp-001 migration hit (it planned as a VM with no bundle to
/// boot).
///
/// A published vxparts ref is **not** used, though it looks like it should be: its class says
/// what kind of *node* the part loads onto (`zone` = virtual ECU), not how the part is
/// packaged, and a zone guest is legitimately a container under the netns backend. Reading
/// packaging out of the class would reject correct workspaces, which is worse than the gap.
/// That is what `kind:` on the baseline entry is for.
fn kind_from_reference(reference: &str) -> Option<PartKind> {
    (reference.starts_with("local/") || reference.starts_with("localhost/"))
        .then_some(PartKind::Container)
}

fn link_endpoint(doc: &crate::workspace::EndpointDoc) -> Endpoint {
    Endpoint {
        node: doc.node().to_string(),
        port: doc.port().map(str::to_owned),
        ip_cidr: doc.ips().first().cloned(),
        extra_cidrs: doc.ips().iter().skip(1).cloned().collect(),
        host_interface: doc.host_interface().map(str::to_owned),
    }
}

/// A channel endpoint names a *function*, and carries no address — see [`Endpoint::ip_cidr`].
fn channel_endpoint(raw: &str) -> Endpoint {
    match raw.split_once(':') {
        Some((n, p)) => Endpoint {
            node: n.to_string(),
            port: Some(p.to_string()),
            ..Default::default()
        },
        None => Endpoint {
            node: raw.to_string(),
            port: None,
            ..Default::default()
        },
    }
}

fn link_kind(kind: Option<LinkKindDoc>, slice: Option<&String>) -> LinkKind {
    // Without an explicit `kind`, a slice-bound link crosses the gateway trunk and anything else
    // is a direct attachment.
    match (kind, slice) {
        (Some(LinkKindDoc::Can), _) => LinkKind::Can,
        (None, Some(_)) => LinkKind::VlanTrunk,
        (None, None) => LinkKind::Direct,
    }
}

/// The author's `impairments:` block as the planner needs it.
///
/// The only real conversion is loss: authors write a percentage because that is how a datasheet
/// states it, and the model carries parts per million because a desired-state type is compared
/// against itself on every re-apply and a float makes that comparison a question about rounding.
/// The rounding therefore happens exactly here, once — 0.0001% (one packet in a million) is the
/// finest distinction the scale keeps, which is already finer than any campaign in this program
/// has the sample size to measure.
fn impairment_of(
    link: &str,
    doc: &crate::workspace::ImpairmentDoc,
) -> Result<Impairment, ModelError> {
    let loss_ppm = match doc.loss_pct {
        None => None,
        // Written to reject NaN rather than to let it fall through an accepting comparison.
        Some(p) if (0.0..=100.0).contains(&p) => Some((p * PPM_PER_PERCENT).round() as u32),
        Some(p) => {
            return Err(ModelError::LossOutOfRange {
                link: link.to_string(),
                loss: p,
            });
        }
    };
    Ok(Impairment {
        rate_mbps: doc.rate_mbps,
        delay_us: doc.delay_us,
        jitter_us: doc.jitter_us,
        loss_ppm,
    })
}

/// The author's `harness:` block, unchanged. A straight field copy rather than a fallible
/// conversion: unlike [`impairment_of`]'s loss percentage, nothing here changes representation
/// between the document and the model, so there is no rounding decision that has to happen
/// exactly once and nothing for this layer to reject that `check_harness` has not already.
fn harness_of(doc: &crate::workspace::HarnessDoc) -> Harness {
    Harness {
        medium: doc.medium.clone(),
        length_m: doc.length_m,
        weight_g: doc.weight_g,
    }
}

fn role_of(device: &str, raw: &str) -> Result<DeviceRole, ModelError> {
    Ok(match raw {
        "zone-controller" => DeviceRole::ZoneController,
        "hpc" => DeviceRole::Hpc,
        "gateway" => DeviceRole::Gateway,
        "ecu" => DeviceRole::Ecu,
        "sensor" => DeviceRole::Sensor,
        "actuator" => DeviceRole::Actuator,
        "switch" => DeviceRole::Switch,
        other => {
            return Err(ModelError::UnknownRole {
                device: device.to_string(),
                role: other.to_string(),
            });
        }
    })
}

fn asil_of(function: &str, raw: &str) -> Result<Asil, ModelError> {
    Ok(match raw.to_ascii_uppercase().as_str() {
        "QM" => Asil::Qm,
        "A" => Asil::A,
        "B" => Asil::B,
        "C" => Asil::C,
        "D" => Asil::D,
        _ => {
            return Err(ModelError::UnknownAsil {
                function: function.to_string(),
                asil: raw.to_string(),
            });
        }
    })
}

fn protocol_of(channel: &str, raw: Option<&str>) -> Result<Protocol, ModelError> {
    Ok(match raw {
        // Every channel declared before this field existed omits it; `udp` keeps them planning
        // exactly as before.
        None => Protocol::Udp,
        Some("dds") => Protocol::Dds,
        Some("zenoh") => Protocol::Zenoh,
        Some("someip") => Protocol::SomeIp,
        Some("udp") => Protocol::Udp,
        Some("tcp") => Protocol::Tcp,
        Some("can") => Protocol::Can,
        Some(other) => {
            return Err(ModelError::UnknownChannelProtocol {
                channel: channel.to_string(),
                protocol: other.to_string(),
            });
        }
    })
}

fn channel_qos_of(
    channel: &str,
    doc: &crate::workspace::ChannelQosDoc,
) -> Result<ChannelQos, ModelError> {
    let reliability = doc
        .reliability
        .as_deref()
        .map(|r| match r {
            "reliable" => Ok(Reliability::Reliable),
            "best-effort" => Ok(Reliability::BestEffort),
            other => Err(ModelError::UnknownChannelReliability {
                channel: channel.to_string(),
                reliability: other.to_string(),
            }),
        })
        .transpose()?;
    Ok(ChannelQos {
        deadline_ms: doc.deadline_ms,
        reliability,
        rate_hz: doc.rate_hz,
    })
}

/// A device's `realtime.pinned_cpus` — §30's audit found this silently dropping any entry that
/// wasn't a non-negative integer fitting a CPU index (`filter_map` twice over), so a typo'd
/// `pinned_cpus: [0, one, 2]` used to quietly pin two cores instead of three, no error anywhere.
fn pinned_cpus_of(device: &str, realtime: Option<&Value>) -> Result<Vec<u32>, ModelError> {
    let Some(seq) = realtime
        .and_then(|r| r.get("pinned_cpus"))
        .and_then(|v| v.as_sequence())
    else {
        return Ok(Vec::new());
    };
    seq.iter()
        .map(|v| {
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| ModelError::MalformedPinnedCpu {
                    device: device.to_string(),
                    value: format!("{v:?}"),
                })
        })
        .collect()
}

/// A `qemu-microvm` device's `qemu:` block. Every check that the manifest alone settles is made
/// here; what depends on the guest bundle (its instruction set, whether its kernel drives a PCI
/// NIC) or on the host (`/dev/vhost-net`) is refused when the node boots.
fn qemu_options_of(
    device: &str,
    backend: Option<Backend>,
    raw: Option<&Value>,
) -> Result<QemuOptions, ModelError> {
    let Some(raw) = raw else {
        return Ok(QemuOptions::default());
    };
    if backend != Some(Backend::QemuMicrovm) {
        return Err(ModelError::QemuOptionsOnOtherBackend {
            device: device.to_string(),
        });
    }
    let malformed =
        |key: &str, value: &Value, expected: &'static str| ModelError::MalformedQemuOption {
            device: device.to_string(),
            key: key.to_string(),
            value: serde_yaml_ng::to_string(value)
                .unwrap_or_default()
                .trim()
                .to_string(),
            expected,
        };
    let Some(map) = raw.as_mapping() else {
        return Err(malformed(
            "",
            raw,
            "a mapping of machine, transport and vhost",
        ));
    };
    let mut options = QemuOptions::default();
    for (key, value) in map {
        let key = key.as_str().unwrap_or_default();
        match key {
            "machine" => {
                options.machine = match value.as_str() {
                    Some("microvm") => QemuMachine::Microvm,
                    Some("q35") => QemuMachine::Q35,
                    _ => return Err(malformed(key, value, "`microvm` or `q35`")),
                }
            }
            "transport" => {
                options.transport = match value.as_str() {
                    Some("mmio") => VirtioTransport::Mmio,
                    Some("pci") => VirtioTransport::Pci,
                    _ => return Err(malformed(key, value, "`mmio` or `pci`")),
                }
            }
            "vhost" => {
                options.vhost = value
                    .as_bool()
                    .ok_or_else(|| malformed(key, value, "true or false"))?
            }
            _ => {
                return Err(malformed(
                    key,
                    value,
                    "only `machine`, `transport` and `vhost` keys",
                ));
            }
        }
    }
    if options.machine == QemuMachine::Q35 && options.transport != VirtioTransport::Pci {
        return Err(ModelError::Q35WithoutPci {
            device: device.to_string(),
        });
    }
    Ok(options)
}

/// §6.0 → entity. Nothing is synthesized: the schema declares zones, devices and functions as
/// separate things, so this reads them. The earlier builder had to invent a function per device
/// because §6.0 could not say what a function was — that was the gap this schema closed.
fn build_entity(
    ws: &Workspace,
    doc: &VehicleDoc,
    baseline: Option<&str>,
) -> Result<Entity, ModelError> {
    let zones = doc
        .zones
        .iter()
        .map(|(id, z)| {
            (
                id.clone(),
                Zone {
                    id: id.clone(),
                    name: z.name.clone(),
                    reference: z.reference.clone(),
                },
            )
        })
        .collect();

    let mut devices: BTreeMap<String, Device> = BTreeMap::new();
    for (id, d) in &doc.devices {
        let spec = serde_yaml_ng::to_value(d).unwrap_or(Value::Null);
        devices.insert(
            id.clone(),
            Device {
                id: id.clone(),
                role: role_of(id, &d.role)?,
                zone: d.zone.clone(),
                resources: if d.resources.is_some() {
                    resources_of(id, &spec)?
                } else {
                    None
                },
                backend: backend_of(id, &spec)?,
                signals: match (&d.vss, &d.dbc) {
                    (None, None) => Vec::new(),
                    (vss, dbc) => vec![SignalBinding {
                        id: id.clone(),
                        vss: vss.clone(),
                        dbc: dbc.clone(),
                    }],
                },
                pinned_cpus: pinned_cpus_of(id, d.realtime.as_ref())?,
                qemu: qemu_options_of(id, backend_of(id, &spec)?, d.qemu.as_ref())?,
            },
        );
    }

    let mut functions: BTreeMap<String, Function> = BTreeMap::new();
    for (id, f) in &doc.functions {
        let backend = devices.get(&f.deployed_on).and_then(|d| d.backend);
        functions.insert(
            id.clone(),
            Function {
                id: id.clone(),
                deployed_on: f.deployed_on.clone(),
                // "No part at all" is tolerated here and reported by the workspace validator
                // against the file the author wrote (`ComponentWithoutPart`). Any *other*
                // failure is a real defect in the part they did declare, and swallowing it
                // turned a kind mismatch into a function that silently ran nothing.
                part: {
                    let chosen = match sole_part(ws, baseline, id, backend) {
                        Ok(chosen) => Some(chosen),
                        Err(ModelError::NoPart { .. }) => None,
                        Err(e) => return Err(e),
                    };
                    let chosen_ref = chosen.as_ref().map(|(entry, part)| (*entry, part));
                    check_run(ws, baseline, id, &f.deployed_on, backend, chosen_ref)?;
                    chosen.map(|(_, part)| part)
                },
                asil: f.asil.as_deref().map(|a| asil_of(id, a)).transpose()?,
            },
        );
    }

    Ok(Entity {
        id: doc.id.clone(),
        class: match doc.class.as_deref() {
            Some("air") => EntityClass::Air,
            Some("marine") => EntityClass::Marine,
            Some("rail") => EntityClass::Rail,
            Some("road") | None => EntityClass::Road,
            Some(other) => EntityClass::Other(other.to_string()),
        },
        subtype: doc.subtype.clone(),
        zones,
        devices,
        functions,
        links: doc
            .links
            .iter()
            .map(|l| {
                Ok(Link {
                    id: l.id.clone(),
                    endpoints: l.endpoints.iter().map(link_endpoint).collect(),
                    kind: link_kind(l.kind, l.slice.as_ref()),
                    slice: l.slice.clone(),
                    harness: l.harness.as_ref().map(harness_of),
                    impairments: l
                        .impairments
                        .as_ref()
                        .map(|i| impairment_of(&l.id, i))
                        .transpose()?,
                    dbc: l.dbc.clone(),
                })
            })
            .collect::<Result<_, ModelError>>()?,
        gateways: doc.gateways.clone(),
        channels: doc
            .channels
            .iter()
            .map(|c| {
                Ok(Channel {
                    id: c.id.clone(),
                    from: channel_endpoint(&c.from),
                    to: c.to.iter().map(|e| channel_endpoint(e)).collect(),
                    protocol: protocol_of(&c.id, c.protocol.as_deref())?,
                    qos: c
                        .qos
                        .as_ref()
                        .map(|q| channel_qos_of(&c.id, q))
                        .transpose()?,
                    carried_by: c.carried_by.clone(),
                })
            })
            .collect::<Result<_, ModelError>>()?,
    })
}

fn slices_of(raw: &Value) -> Result<Vec<Slice>, ModelError> {
    let Some(list) = raw
        .get("network")
        .and_then(|n| n.get("slices"))
        .and_then(|s| s.as_sequence())
    else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for s in list {
        let Some(id) = s.get("id").and_then(|v| v.as_str()).map(str::to_owned) else {
            continue;
        };
        let mode = match s.get("mode").and_then(|m| m.as_str()) {
            None | Some("vlan") => SliceMode::Vlan,
            Some("s-nssai") => SliceMode::SNssai,
            Some(other) => {
                return Err(ModelError::UnknownSliceMode {
                    slice: id,
                    mode: other.to_string(),
                });
            }
        };
        let qos = match s.get("qos") {
            Some(q) => Some(SliceQos {
                min_rate_mbps: narrow(
                    q,
                    "min_rate_mbps",
                    &format!("slice {id}.qos.min_rate_mbps"),
                )?,
                max_rate_mbps: narrow(
                    q,
                    "max_rate_mbps",
                    &format!("slice {id}.qos.max_rate_mbps"),
                )?,
                priority: narrow(q, "priority", &format!("slice {id}.qos.priority"))?,
            }),
            None => None,
        };
        let s_nssai = match s.get("s_nssai") {
            Some(n) => {
                narrow::<u8>(n, "sst", &format!("slice {id}.s_nssai.sst"))?.map(|sst| SNssai {
                    sst,
                    sd: n.get("sd").and_then(|v| v.as_str()).map(str::to_owned),
                })
            }
            None => None,
        };
        out.push(Slice {
            vlan: narrow(s, "vlan", &format!("slice {id}.vlan"))?,
            id,
            mode,
            s_nssai,
            qos,
        });
    }
    Ok(out)
}

/// `network.tunnels` (`docs/ROADMAP.md` #16's WireGuard link setup, and the `vxlan` sibling
/// delivered 2026-08-04) — absent, like `slices`, means "no tunnels," not an error: most
/// experiments (everything single-host today) have none.
fn tunnels_of(raw: &Value) -> Result<Vec<Tunnel>, ModelError> {
    let Some(list) = raw
        .get("network")
        .and_then(|n| n.get("tunnels"))
        .and_then(|t| t.as_sequence())
    else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for t in list {
        let Some(id) = t.get("id").and_then(|v| v.as_str()).map(str::to_owned) else {
            continue;
        };
        let kind = match t.get("kind").and_then(|v| v.as_str()) {
            Some("wireguard") | None => TunnelKind::Wireguard,
            Some("vxlan") => TunnelKind::Vxlan,
            Some(other) => {
                return Err(ModelError::UnknownTunnelKind {
                    tunnel: id,
                    kind: other.to_string(),
                });
            }
        };
        match kind {
            TunnelKind::Wireguard => {
                let missing = |field| ModelError::MissingTunnelField {
                    tunnel: id.clone(),
                    field,
                };
                let listen_port = narrow(t, "listen_port", &format!("tunnel {id}.listen_port"))?
                    .ok_or_else(|| missing("listen_port"))?;
                let address = t
                    .get("address")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .ok_or_else(|| missing("address"))?;
                let peer = t.get("peer").ok_or_else(|| missing("peer"))?;
                let peer_public_key = peer
                    .get("public_key")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .ok_or_else(|| missing("peer.public_key"))?;
                out.push(Tunnel {
                    id,
                    kind,
                    listen_port: Some(listen_port),
                    address: Some(address),
                    peer_public_key: Some(peer_public_key),
                    peer_endpoint: peer
                        .get("endpoint")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    peer_allowed_ips: string_list(peer, "allowed_ips"),
                    vni: None,
                    remote: None,
                    dstport: None,
                    vxlan_slices: Vec::new(),
                });
            }
            TunnelKind::Vxlan => {
                let missing = |field| ModelError::MissingVxlanTunnelField {
                    tunnel: id.clone(),
                    field,
                };
                let vni_raw = t
                    .get("vni")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| missing("vni"))?;
                let vni: u32 = vni_raw.try_into().map_err(|_| ModelError::VniOutOfRange {
                    tunnel: id.clone(),
                    vni: vni_raw,
                })?;
                if vni > 0xFF_FFFF {
                    return Err(ModelError::VniOutOfRange {
                        tunnel: id.clone(),
                        vni: vni_raw,
                    });
                }
                let remote_raw = t
                    .get("remote")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| missing("remote"))?;
                let remote = remote_raw.parse::<std::net::IpAddr>().map_err(|_| {
                    ModelError::MalformedTunnelRemote {
                        tunnel: id.clone(),
                        remote: remote_raw.to_string(),
                    }
                })?;
                let vxlan_slices = string_list(t, "slices");
                if vxlan_slices.is_empty() {
                    return Err(missing("slices"));
                }
                let dstport = narrow(t, "dstport", &format!("tunnel {id}.dstport"))?;
                out.push(Tunnel {
                    id,
                    kind,
                    listen_port: None,
                    address: None,
                    peer_public_key: None,
                    peer_endpoint: None,
                    peer_allowed_ips: Vec::new(),
                    vni: Some(vni),
                    remote: Some(remote),
                    dstport,
                    vxlan_slices,
                });
            }
        }
    }
    Ok(out)
}

/// `network.nos_check` (`docs/ROADMAP.md` #16/#31) — absent, like `tunnels`, means "no check,"
/// not an error: most experiments don't declare it.
fn nos_check_of(raw: &Value) -> Result<Option<NosCheck>, ModelError> {
    let Some(n) = raw.get("network").and_then(|n| n.get("nos_check")) else {
        return Ok(None);
    };
    let kind = match n.get("kind").and_then(|v| v.as_str()) {
        Some("sonic-vs") | None => NosCheckKind::SonicVs,
        Some(other) => {
            return Err(ModelError::UnknownNosCheckKind {
                kind: other.to_string(),
            });
        }
    };
    let trunk_port = n
        .get("trunk_port")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .ok_or(ModelError::MissingNosCheckTrunkPort)?;
    if !kind.valid_trunk_ports().contains(&trunk_port.as_str()) {
        return Err(ModelError::UnknownNosCheckTrunkPort {
            port: trunk_port,
            valid: kind.valid_trunk_ports().join(", "),
        });
    }
    let part_ref = n
        .get("part_ref")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let digest = n.get("digest").and_then(|v| v.as_str()).map(str::to_owned);
    match (&part_ref, &digest) {
        (Some(_), None) => {
            return Err(ModelError::NosCheckRefWithoutDigest {
                present: "part_ref",
                missing: "digest",
            });
        }
        (None, Some(_)) => {
            return Err(ModelError::NosCheckRefWithoutDigest {
                present: "digest",
                missing: "part_ref",
            });
        }
        _ => {}
    }
    if let Some(d) = &digest
        && !crate::workspace::is_sha256(d)
    {
        return Err(ModelError::MalformedNosCheckDigest { digest: d.clone() });
    }
    Ok(Some(NosCheck {
        kind,
        trunk_port,
        part_ref,
        digest,
    }))
}

fn traffic_endpoint(raw: &str, devices: &std::collections::BTreeSet<&str>) -> TrafficEndpoint {
    if devices.contains(raw) {
        TrafficEndpoint::Device(raw.to_string())
    } else if raw == "internet" {
        TrafficEndpoint::Internet
    } else {
        TrafficEndpoint::Simulator(raw.to_string())
    }
}

/// Everything that can go wrong between "some YAML" and "a checked model".
///
/// One type because callers act the same way on all three — report and stop — and because the
/// daemon, the CLI and every test want the same one-call entry point rather than a three-step
/// dance each reimplements slightly differently.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error(transparent)]
    Workspace(#[from] crate::workspace::WorkspaceError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(
        "model invariants violated:\n{}",
        .0.iter().map(|e| format!("  - {e}")).collect::<Vec<_>>().join("\n")
    )]
    Invariants(Vec<InvariantError>),
    #[error(
        "this workspace already has a `kind: experiment` document (`{0}`) — use `experiment \
         up`, not `vehicle up`, for a workspace that defines its own network/traffic/telemetry"
    )]
    HasExperiment(String),
    #[error("a bare vehicle workspace needs exactly one `kind: vehicle` document, found none")]
    NoVehicle,
    #[error("a bare vehicle workspace needs exactly one `kind: vehicle` document, found {0}: {1}")]
    MultipleVehicles(usize, String),
    #[error("a bare vehicle workspace needs exactly one `kind: baseline` document, found none")]
    NoBaseline,
    #[error("{0}")]
    Can(String),
    #[error("a bare vehicle workspace needs exactly one `kind: baseline` document, found {0}: {1}")]
    MultipleBaselines(usize, String),
}

/// Workspace directory → checked model. The single entry point for provisioning.
pub fn load_dir(root: &std::path::Path) -> Result<Experiment, LoadError> {
    let exp = checked(build(&Workspace::load_validated(root)?)?)?;
    check_can(root, &exp)?;
    Ok(exp)
}

/// Resolve the CAN routes against the folder's own DBC files, so a validator reports a misspelled
/// message. Nothing of it is kept: planning resolves them again where it needs them.
fn check_can(root: &std::path::Path, exp: &Experiment) -> Result<(), LoadError> {
    if !crate::can::is_declared(exp) {
        return Ok(());
    }
    let instance = crate::instance::Instance::FIRST;
    let gateway = crate::gateway::GatewayPlan::from_model(exp, instance)
        .map_err(|e| LoadError::Can(e.to_string()))?;
    crate::can::CanPlan::load(Some(root), exp, &gateway)
        .map(|_| ())
        .map_err(|e| LoadError::Can(e.to_string()))
}

/// Workspace YAML text → checked model, for callers with no directory to point at: an inline
/// manifest over vxAPI, and every test fixture in this crate.
pub fn load_yaml(text: &str) -> Result<Experiment, LoadError> {
    let ws = Workspace::from_yaml(text)?;
    let errors = ws.validate();
    if !errors.is_empty() {
        return Err(LoadError::Workspace(
            crate::workspace::WorkspaceError::Invalid(errors),
        ));
    }
    checked(build(&ws)?)
}

/// A `kind: vehicle` + `kind: baseline` pair, no `kind: experiment` of its own — `vehicle up`'s
/// whole reason to exist, since `build()` above hard-requires an experiment document and a
/// vehicle standing on its own (no network slicing, no traffic, no measurement) legitimately
/// has none.
///
/// Synthesizes a minimal `kind: experiment` document wrapping the vehicle and **appends it to
/// `text` as YAML**, rather than injecting a struct into an already-parsed [`Workspace`]: every
/// consumer downstream — `VehicleService`'s own early validation below, and its staging calls
/// into `GatewayService`/`ZoneService`/`SvcService`, each of which re-parses the manifest text
/// itself (`vxedged/src/services.rs`'s `resolve_manifest`) — sees an ordinary §6.0 workspace
/// document and needs no separate vehicle-aware code path. One `mode: vlan` slice per distinct
/// `link.slice` id the vehicle's own links reference, numbered deterministically (sorted slice
/// id order, starting at 100) so `vehicle up` run twice reconciles to the same plan rather than
/// a fresh set of VLANs each time.
pub fn synthesize_vehicle_workspace(text: &str) -> Result<String, LoadError> {
    let ws = Workspace::from_yaml(text)?;
    if let Some(e) = ws.experiments.first() {
        return Err(LoadError::HasExperiment(e.id.clone()));
    }
    let vehicle = match ws.vehicles.as_slice() {
        [v] => v,
        [] => return Err(LoadError::NoVehicle),
        many => {
            return Err(LoadError::MultipleVehicles(
                many.len(),
                many.iter()
                    .map(|v| v.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
    };
    let baseline = match ws.baselines.as_slice() {
        [b] => b,
        [] => return Err(LoadError::NoBaseline),
        many => {
            return Err(LoadError::MultipleBaselines(
                many.len(),
                many.iter()
                    .map(|b| b.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
        }
    };

    #[derive(serde::Serialize)]
    struct SynthSlice {
        id: String,
        mode: &'static str,
        vlan: u16,
    }
    #[derive(serde::Serialize)]
    struct SynthNetwork {
        slices: Vec<SynthSlice>,
    }
    #[derive(serde::Serialize)]
    struct SynthExperiment {
        kind: &'static str,
        id: String,
        vehicles: Vec<String>,
        baseline: String,
        network: SynthNetwork,
    }

    let slice_ids: std::collections::BTreeSet<&str> = vehicle
        .links
        .iter()
        .filter_map(|l| l.slice.as_deref())
        .collect();
    let synth = SynthExperiment {
        kind: "experiment",
        id: format!("vehicle-{}", vehicle.id),
        vehicles: vec![vehicle.id.clone()],
        baseline: baseline.id.clone(),
        network: SynthNetwork {
            slices: slice_ids
                .iter()
                .enumerate()
                .map(|(i, id)| SynthSlice {
                    id: id.to_string(),
                    mode: "vlan",
                    vlan: 100 + i as u16,
                })
                .collect(),
        },
    };
    let doc = serde_yaml_ng::to_string(&synth).map_err(|source| {
        LoadError::Workspace(crate::workspace::WorkspaceError::Parse {
            path: std::path::PathBuf::from("<synthesized experiment>"),
            source,
        })
    })?;

    let mut out = text.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("---\n");
    out.push_str(&doc);
    Ok(out)
}

/// Bare-vehicle workspace YAML text → checked model. Round-trips through
/// [`synthesize_vehicle_workspace`] and the *exact* same `Workspace::from_yaml → validate →
/// build` pipeline [`load_yaml`] uses on the synthesized text, so this function's own notion of
/// "valid" can never diverge from what `GatewayService`/`ZoneService` compute when
/// `VehicleService` hands them that same text later.
pub fn load_vehicle_yaml(text: &str) -> Result<Experiment, LoadError> {
    load_yaml(&synthesize_vehicle_workspace(text)?)
}

/// Load a workspace as its author wrote it: an experiment workspace as it stands, and a bare vehicle
/// through its synthesized experiment. For a caller that may be handed either.
pub fn load_workspace_yaml(text: &str) -> Result<Experiment, LoadError> {
    if Workspace::from_yaml(text)?.experiments.is_empty() {
        load_vehicle_yaml(text)
    } else {
        load_yaml(text)
    }
}

fn checked(exp: Experiment) -> Result<Experiment, LoadError> {
    let violations = exp.check();
    if violations.is_empty() {
        Ok(exp)
    } else {
        Err(LoadError::Invariants(violations))
    }
}

/// Build the model from a **validated** workspace.
///
/// Validation stays in [`crate::Workspace::validate`] rather than moving here: a cross-file
/// reference error should be reported against the file the author wrote, not against a derived
/// structure they have never seen.
pub fn build(ws: &Workspace) -> Result<Experiment, ModelError> {
    let exp = ws.experiments.first().ok_or(ModelError::NoExperiment)?;
    let raw = ws.experiments_raw.first().cloned().unwrap_or(Value::Null);
    if let Some(b) = &exp.baseline
        && !ws.baselines.iter().any(|d| &d.id == b)
    {
        return Err(ModelError::UnknownBaseline {
            experiment: exp.id.clone(),
            baseline: b.clone(),
        });
    }

    // `check_run` sees an entry through the components it targets; one that targets none is
    // run by no device.
    for b in &ws.baselines {
        let untargeted = b.parts.iter().find(|p| {
            p.run.is_some()
                && p.target_ids
                    .as_ref()
                    .is_none_or(|t| t.as_slice().is_empty())
        });
        if let Some(p) = untargeted {
            return Err(ModelError::RunNotOnPayload {
                baseline: b.id.clone(),
                part: p.reference.clone(),
                why: "it targets no component".to_string(),
            });
        }
    }

    let mut entities = Vec::new();
    for id in &exp.vehicles {
        let doc =
            ws.vehicles
                .iter()
                .find(|v| &v.id == id)
                .ok_or_else(|| ModelError::UnknownEntity {
                    experiment: exp.id.clone(),
                    entity: id.clone(),
                })?;
        entities.push(build_entity(ws, doc, exp.baseline.as_deref())?);
    }
    if entities.is_empty() {
        return Err(ModelError::NoEntity {
            experiment: exp.id.clone(),
        });
    }

    // Merged across every entity, not just `entities[0]`: an experiment naming several
    // `vehicles:` shares one gateway (`ARCHITECTURE.md` §6.0), and a traffic profile targeting
    // the second vehicle's device must resolve to `TrafficEndpoint::Device`, not silently
    // fall through to `Simulator` because only the first vehicle's ids were checked.
    let device_ids: std::collections::BTreeSet<&str> = entities
        .iter()
        .flat_map(|e| e.devices.keys().map(String::as_str))
        .collect();

    let mut traffic = Vec::new();
    if let Some(m) = raw.get("traffic_profiles").and_then(|t| t.as_mapping()) {
        for (k, v) in m {
            // Every failure below used to be swallowed by a `filter_map` + `?`-on-`Option`
            // chain: a missing `source`/`target` or an out-of-range `pps`/`bandwidth_mbps`/
            // `payload_bytes` silently dropped the *entire* profile from the model — an
            // experiment would declare traffic, validate clean, run, and simply never generate
            // it, with nothing in the model or the logs saying why. Named errors here instead.
            let id = k
                .as_str()
                .ok_or_else(|| ModelError::MalformedBlock {
                    block: "traffic_profiles",
                    detail: "every key must be a string id".to_string(),
                })?
                .to_string();
            let source = v.get("source").and_then(|s| s.as_str()).ok_or_else(|| {
                ModelError::MissingTrafficField {
                    profile: id.clone(),
                    field: "source",
                }
            })?;
            let target = v.get("target").and_then(|s| s.as_str()).ok_or_else(|| {
                ModelError::MissingTrafficField {
                    profile: id.clone(),
                    field: "target",
                }
            })?;
            traffic.push(TrafficProfile {
                source: traffic_endpoint(source, &device_ids),
                target: traffic_endpoint(target, &device_ids),
                pps: narrow(v, "pps", &format!("traffic_profiles.{id}.pps"))?,
                bandwidth_mbps: narrow(
                    v,
                    "bandwidth_mbps",
                    &format!("traffic_profiles.{id}.bandwidth_mbps"),
                )?,
                payload_bytes: narrow(
                    v,
                    "payload_bytes",
                    &format!("traffic_profiles.{id}.payload_bytes"),
                )?,
                id,
            });
        }
    }

    if let Some(device) = &exp.isolate
        && !device_ids.contains(device.as_str())
    {
        return Err(ModelError::UnknownIsolate {
            experiment: exp.id.clone(),
            device: device.clone(),
        });
    }

    let method = raw
        .get("method")
        .map(|m| Method {
            duration_s: m
                .get("duration_s")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32),
            repetitions: m
                .get("repetitions")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32),
            warmup_s: m.get("warmup_s").and_then(|v| v.as_u64()).map(|v| v as u32),
        })
        .unwrap_or_default();

    // Typed at build time, so a malformed block is one error against the document the author
    // wrote rather than a surprise at `svc up`. These were the last untyped blocks in the model.
    let mut services: BTreeMap<String, crate::services::ServiceDef> = match raw.get("services") {
        Some(v) => {
            serde_yaml_ng::from_value(v.clone()).map_err(|e| ModelError::MalformedBlock {
                block: "services",
                detail: e.to_string(),
            })?
        }
        None => BTreeMap::new(),
    };
    if let Some(def) = services.values().find(|d| d.on.is_some()) {
        return Err(ModelError::PlacedExperimentService {
            experiment: exp.id.clone(),
            service: def.id.clone(),
            device: def.on.clone().unwrap_or_default(),
        });
    }
    // One map, so `SvcService` and `declared_types` read a vehicle's services the way they read
    // an experiment's. `on` is what tells them apart.
    for doc in ws.vehicles.iter().filter(|v| exp.vehicles.contains(&v.id)) {
        for (key, def) in &doc.services {
            if def.on.is_none() {
                return Err(ModelError::UnplacedVehicleService {
                    vehicle: doc.id.clone(),
                    service: def.id.clone(),
                });
            }
            let taken = services
                .iter()
                .find(|(k, d)| *k == key || d.service_type == def.service_type);
            if let Some((k, _)) = taken {
                return Err(ModelError::ServiceDeclaredTwice {
                    service: def.id.clone(),
                    service_type: def.service_type.as_str(),
                    key: k.clone(),
                });
            }
            services.insert(key.clone(), def.clone());
        }
    }
    let mut planes = ws
        .vehicles
        .iter()
        .filter(|v| exp.vehicles.contains(&v.id))
        .filter(|v| v.signal_plane.is_some());
    let signal_plane = planes.next().and_then(|v| v.signal_plane.clone());
    if let Some(second) = planes.next() {
        return Err(ModelError::TwoSignalPlanes {
            experiment: exp.id.clone(),
            vehicle: second.id.clone(),
        });
    }
    let telemetry = match raw.get("telemetry").and_then(|t| t.get("prometheus")) {
        Some(p) => Telemetry {
            scrape_targets: string_list(p, "scrape_targets"),
            optional_scrape_targets: string_list(p, "optional_scrape_targets"),
        },
        None => Telemetry::default(),
    };
    let results = match raw.get("results") {
        Some(r) => Results {
            artifact_dir: r
                .get("artifact_dir")
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            upload: r.get("upload").and_then(|v| v.as_bool()).unwrap_or(false),
        },
        None => Results::default(),
    };

    Ok(Experiment {
        id: exp.id.clone(),
        uplink_bandwidth_bps: raw
            .get("network")
            .and_then(|n| n.get("defaults"))
            .and_then(|d| d.get("bandwidth"))
            .and_then(|v| v.as_u64()),
        data_plane: data_plane_of(&raw)?,
        shaping: shaping_of(&raw)?,
        time_sync: time_sync_of(&raw)?,
        slices: slices_of(&raw)?,
        tunnels: tunnels_of(&raw)?,
        nos_check: nos_check_of(&raw)?,
        entities,
        traffic,
        measurements: crate::measurements::parse(raw.get("measurements")).map_err(|detail| {
            ModelError::MalformedBlock {
                block: "measurements",
                detail,
            }
        })?,
        checks: crate::checks::parse(raw.get("checks")).map_err(|detail| {
            ModelError::MalformedBlock {
                block: "checks",
                detail,
            }
        })?,
        isolate: exp.isolate.clone(),
        method,
        services,
        signal_plane,
        telemetry,
        results,
    })
}

fn string_list(spec: &Value, key: &str) -> Vec<String> {
    spec.get(key)
        .and_then(|v| v.as_sequence())
        .map(|seq| {
            seq.iter()
                .filter_map(|v| v.as_str())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scaffold::{Template, WorkspacePlan};

    fn scaffolded(name: &str) -> (std::path::PathBuf, Workspace) {
        let tmp = std::env::temp_dir().join(format!("vxmodel-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let root = WorkspacePlan::plan("demo", Template::Slicing)
            .unwrap()
            .write(&tmp)
            .unwrap();
        let ws = Workspace::load(&root).unwrap();
        (tmp, ws)
    }

    /// The conflation the model exists to undo: `position` is a *zone the device is in*, not the
    /// device's identity, and the three §6.0 groups are all devices differing only by role.
    #[test]
    fn components_become_devices_located_in_zones() {
        let (tmp, ws) = scaffolded("zones");
        let m = build(&ws).unwrap();
        let e = &m.entities[0];

        assert_eq!(e.device("zonefl").unwrap().role, DeviceRole::ZoneController);
        assert_eq!(e.device("hpc1").unwrap().role, DeviceRole::Hpc);
        assert_eq!(e.device("gw1").unwrap().role, DeviceRole::Gateway);

        assert_eq!(
            e.device("zonefl").unwrap().zone.as_deref(),
            Some("front-left")
        );
        assert!(e.zones.contains_key("front-left"), "{:?}", e.zones.keys());
        // The gateway belongs to the entity, not to a region.
        assert_eq!(e.device("gw1").unwrap().zone, None);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Software attaches to a function, and the function is deployed onto a device. Even while
    /// the §6.0 schema still writes them as one thing, the model keeps them distinct — which is
    /// what a channel endpoint will resolve through.
    #[test]
    fn software_reaches_a_device_through_a_function() {
        let (tmp, ws) = scaffolded("fn");
        let m = build(&ws).unwrap();
        let e = &m.entities[0];
        let f = e.functions.get("adas").expect("declared function");
        assert_eq!(f.deployed_on, "zonefl");
        let part = f.part.as_ref().expect("the baseline targets this function");
        assert!(part.reference.contains("probe"), "{}", part.reference);
        // The template states the kind, and it agrees with the device's container backend —
        // a bundle-named part on a container device is the pairing the scaffold used to teach.
        assert_eq!(part.kind, PartKind::Container);
        assert_eq!(e.host_of("adas").unwrap().id, "zonefl");
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn slices_links_and_traffic_survive() {
        let (tmp, ws) = scaffolded("net");
        let m = build(&ws).unwrap();
        assert!(
            m.slices
                .iter()
                .any(|s| s.id == "adas" && s.vlan == Some(101))
        );
        let e = &m.entities[0];
        assert!(e.links.iter().any(|l| l.slice.as_deref() == Some("adas")));
        assert!(
            m.traffic
                .iter()
                .any(|t| t.source == TrafficEndpoint::Device("zonefl".into())
                    && t.target == TrafficEndpoint::Internet)
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 5b's acceptance criterion: the model path and the §6.1 path must produce the **same**
    /// `GatewayPlan`. Endpoint names are the sharp edge — campaign scripts address `vzp0`/`vzp1`
    /// directly — so "both plan successfully" is not enough; they have to plan identically.
    ///
    /// Fixture mirrors exp-001: two container-backed devices on separate vlan slices.
    /// exp-001 in both forms: two container-backed devices on separate vlan slices, over a
    /// 500 mbit shared bottleneck. Returns (dir, §6.1 manifest, §6.0 workspace).
    fn h1_fixture(name: &str) -> (std::path::PathBuf, Workspace) {
        let tmp = std::env::temp_dir().join(format!("vxmodelplan-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("vxp.yaml"),
            "schema: vxp/1\nid: local/exp-x\nversion: 0.1.0\nentry: main.yaml\n",
        )
        .unwrap();
        std::fs::write(
            tmp.join("main.yaml"),
            r#"
kind: experiment
id: exp-x
vehicles: [veh]
baseline: bl
network:
  defaults: { bandwidth: 500000000 }
  slices:
    - { id: adas, mode: vlan, vlan: 101, qos: { min_rate_mbps: 100, max_rate_mbps: 200, priority: 1 } }
    - { id: infot, mode: vlan, vlan: 103, qos: { min_rate_mbps: 0, max_rate_mbps: 400, priority: 5 } }
traffic_profiles:
  load:
    source: node-b
    target: internet
    bandwidth_mbps: 400
    payload_bytes: 1200
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.join("veh.yaml"),
            r#"
kind: vehicle
id: veh
zones:
  front-left: {}
  rear-left: {}
devices:
  node-a: { role: zone-controller, zone: front-left, backend: container }
  node-b: { role: zone-controller, zone: rear-left, backend: container }
functions:
  fn-node-a: { deployed_on: node-a }
  fn-node-b: { deployed_on: node-b }
links:
  - { id: la, endpoints: [node-a:eth0], slice: adas }
  - { id: lb, endpoints: [node-b:eth0], slice: infot }
"#,
        )
        .unwrap();
        std::fs::write(
            tmp.join("parts.yaml"),
            r#"
kind: baseline
id: bl
parts:
  - { ref: "local/vxprobe:host-process", target_ids: fn-node-a }
  - { ref: "local/vxtraffic:host-process", target_ids: fn-node-b }
"#,
        )
        .unwrap();

        let ws = Workspace::load_validated(&tmp).unwrap();
        (tmp, ws)
    }

    /// A second baseline over the same vehicle, as an A/B arm would carry: `fn-node-b` runs a
    /// `localhost/` image under it instead of the host-process load.
    const ALT_BASELINE: &str = r#"
kind: baseline
id: alt
parts:
  - { ref: "local/vxprobe:host-process", target_ids: fn-node-a }
  - { ref: "localhost/vxedge/load:1", target_ids: fn-node-b }
"#;

    /// The experiment's `baseline:` selects its document: an A/B arm is two baselines over one
    /// vehicle (`ARCHITECTURE.md` §6.0), so a part from another baseline must not leak in.
    #[test]
    fn the_named_baseline_selects_the_parts() {
        let (tmp, _) = h1_fixture("select");
        std::fs::write(tmp.join("alt.yaml"), ALT_BASELINE).unwrap();
        let ws = Workspace::load_validated(&tmp).unwrap();
        let part = |m: &Experiment| {
            m.entities[0].functions["fn-node-b"]
                .part
                .as_ref()
                .unwrap()
                .reference
                .clone()
        };
        assert_eq!(part(&build(&ws).unwrap()), "local/vxtraffic:host-process");

        let mut alt = ws.clone();
        alt.experiments[0].baseline = Some("alt".into());
        assert_eq!(part(&build(&alt).unwrap()), "localhost/vxedge/load:1");

        let mut unknown = ws.clone();
        unknown.experiments[0].baseline = Some("nope".into());
        assert!(matches!(
            build(&unknown),
            Err(ModelError::UnknownBaseline { baseline, .. }) if baseline == "nope"
        ));
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Every baseline must give every function a part, since any of them may run; and with two
    /// baselines the experiment has to say which.
    #[test]
    fn each_baseline_is_complete_and_two_need_a_name() {
        use crate::workspace::WorkspaceValidationError as E;
        let (tmp, _) = h1_fixture("complete");
        std::fs::write(
            tmp.join("alt.yaml"),
            ALT_BASELINE.replace(
                "  - { ref: \"localhost/vxedge/load:1\", target_ids: fn-node-b }\n",
                "",
            ),
        )
        .unwrap();
        let ws = Workspace::load(&tmp).unwrap();
        let errors = ws.validate();
        assert!(
            errors.iter().any(|e| matches!(e,
                E::ComponentWithoutPart { component, baseline, .. }
                    if component == "fn-node-b" && baseline == "alt")),
            "{errors:?}"
        );

        let mut unnamed = ws.clone();
        unnamed.experiments[0].baseline = None;
        assert!(
            unnamed
                .validate()
                .iter()
                .any(|e| matches!(e, E::UnnamedBaseline { count: 2, .. })),
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Golden assertion on the plans an H1-shaped workspace produces.
    ///
    /// This replaced a comparison against the §6.1 planner, which no longer exists — there is
    /// one planning path now. The values below were taken from that comparison while both paths
    /// were live and verified identical across all five frozen manifests, so they pin the
    /// behaviour rather than merely restating the implementation.
    #[test]
    fn an_h1_workspace_plans_the_expected_topology() {
        use crate::gateway::GatewayPlan;
        use crate::traffic::TrafficPlan;
        use crate::zones::plan::plan_nodes_from_model;

        let (tmp, ws) = h1_fixture("golden");
        let model = build(&ws).unwrap();
        assert!(model.check().is_empty(), "{:?}", model.check());

        let gw = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        assert_eq!(gw.root_rate_mbps, 500, "shared uplink bottleneck");
        let eps: Vec<(&str, &str, u16)> = gw
            .endpoints
            .iter()
            .map(|e| (e.name.as_str(), e.peer.as_str(), e.vlan))
            .collect();
        assert_eq!(
            eps,
            vec![
                ("vz0-node-a", "vp0-node-a", 101),
                ("vz0-node-b", "vp0-node-b", 103)
            ]
        );

        let nodes = plan_nodes_from_model(&model, &gw, &tmp).unwrap();
        assert_eq!(
            nodes.iter().map(|n| n.node_id.as_str()).collect::<Vec<_>>(),
            vec!["node-a", "node-b"]
        );
        assert_eq!(nodes[0].runtime_name(), "vx0-node-a");

        let traffic = TrafficPlan::from_model(&model, &gw).unwrap();
        assert_eq!(traffic.profiles.len(), 1);
        assert_eq!(traffic.profiles[0].id, "load");
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// The whole point of the object endpoint form: a pinned address has to survive from the
    /// vehicle all the way to the zone backend that configures it. exp-002's three arms share one
    /// VLAN and are told apart by address alone, so an address dropped anywhere on this path is
    /// three arms answering at nothing.
    #[test]
    fn a_pinned_address_reaches_the_node_plan() {
        use crate::gateway::GatewayPlan;
        use crate::zones::plan::plan_nodes_from_model;

        let (tmp, _) = h1_fixture("addressed");
        let veh = std::fs::read_to_string(tmp.join("veh.yaml")).unwrap().replace(
            "  - { id: la, endpoints: [node-a:eth0], slice: adas }",
            "  - { id: la, endpoints: [{ node: node-a, port: eth0, ip: 10.101.0.11/24 }], slice: adas }",
        );
        std::fs::write(tmp.join("veh.yaml"), veh).unwrap();

        let ws = Workspace::load_validated(&tmp).expect("still validates");
        let model = build(&ws).unwrap();
        let gw = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        let nodes = plan_nodes_from_model(&model, &gw, &tmp).unwrap();
        let node_a = nodes.iter().find(|n| n.node_id == "node-a").unwrap();
        assert_eq!(node_a.ip_cidr(), Some("10.101.0.11/24"));
        // …and an unaddressed attachment stays unaddressed, so a vehicle that pins nothing keeps
        // working across experiments with different subnets.
        let node_b = nodes.iter().find(|n| n.node_id == "node-b").unwrap();
        assert_eq!(node_b.ip_cidr(), None);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// H3 runs one function on three backends from three parts, so a baseline pointing a VM arm
    /// at a container image is the mistake most worth catching — and it used to be
    /// unrepresentable rather than rejected, because the kind was *derived* from the backend.
    #[test]
    fn a_part_the_backend_cannot_run_is_refused_with_both_halves_named() {
        // `local/…` names a host process, never a bootable bundle, so libvirt cannot run it.
        let ws = "
kind: experiment
id: e
vehicles: [veh]
baseline: bl
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
---
kind: vehicle
id: veh
devices: { vm1: { role: ecu, backend: libvirt } }
functions: { fn-vm: { deployed_on: vm1 } }
links: [{ id: l, endpoints: [vm1:eth0], slice: adas }]
---
kind: baseline
id: bl
parts: [{ ref: 'local/vxprobe:host-process', target_ids: fn-vm }]
";
        match load_yaml(ws) {
            Err(crate::model::LoadError::Model(ModelError::PartKindMismatch {
                kind,
                backend,
                ..
            })) => {
                assert_eq!(kind, "container");
                assert_eq!(backend, "libvirt");
            }
            other => panic!("expected PartKindMismatch, got {other:?}"),
        }

        // An explicit `kind:` is authoritative where the reference is silent — and is checked
        // the same way, so a path ref can be wrong out loud too.
        let bad_explicit = ws.replace(
            "parts: [{ ref: 'local/vxprobe:host-process', target_ids: fn-vm }]",
            "parts: [{ ref: ./image, kind: container, target_ids: fn-vm }]",
        );
        assert!(matches!(
            load_yaml(&bad_explicit),
            Err(crate::model::LoadError::Model(
                ModelError::PartKindMismatch { .. }
            ))
        ));

        // …and the same path ref declared a bundle is accepted, which is what makes the field
        // worth having rather than merely restrictive.
        let good_explicit = ws.replace(
            "parts: [{ ref: 'local/vxprobe:host-process', target_ids: fn-vm }]",
            "parts: [{ ref: ./bundle, kind: bundle, target_ids: fn-vm }]",
        );
        let m = load_yaml(&good_explicit).expect("a bundle on a VM backend is fine");
        assert_eq!(
            m.entities[0].functions["fn-vm"].part.as_ref().unwrap().kind,
            PartKind::Bundle
        );
    }

    /// The three blocks that used to be untyped `passthrough`. Typing them moved the error
    /// from "at `svc up`, once per service" to "at build, once per workspace" — which is the
    /// whole reason to type them.
    #[test]
    fn services_telemetry_and_results_are_typed_at_build_time() {
        let ws = r#"
kind: experiment
id: e
vehicles: [veh]
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
services:
  ota:
    id: ota-01
    type: ota
    image: { url: 'local/vxota:host-process', kind: container }
    config: { artifacts: /tmp/store, listen: 127.0.0.1:9900 }
telemetry:
  prometheus:
    scrape_targets: ["127.0.0.1:9801"]
    optional_scrape_targets: ["127.0.0.1:9902"]
results:
  artifact_dir: results/e
  upload: false
---
kind: vehicle
id: veh
devices: {}
"#;
        let m = load_yaml(ws).expect("valid workspace");
        assert_eq!(m.services.len(), 1);
        assert_eq!(m.services["ota"].id, "ota-01");
        assert_eq!(m.telemetry.scrape_targets, vec!["127.0.0.1:9801"]);
        assert_eq!(m.telemetry.optional_scrape_targets, vec!["127.0.0.1:9902"]);
        assert_eq!(m.results.artifact_dir.as_deref(), Some("results/e"));
        assert!(!m.results.upload);

        // A malformed service is now a build error naming the block, not a surprise later.
        let bad = ws.replace("    type: ota", "    type: nonsense");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::MalformedBlock { block, .. })) => {
                assert_eq!(block, "services")
            }
            other => panic!("expected MalformedBlock, got {other:?}"),
        }
    }

    /// §30's audit: `traffic_profiles` used to build each entry through a `filter_map` chain
    /// that turned every failure — a missing `source`/`target`, an out-of-range `pps` — into a
    /// silently dropped profile rather than an error. An experiment that declared traffic would
    /// validate clean, run, and simply never generate it. These pin the fixed behaviour: every
    /// misdeclaration is now a named, reported error.
    const TRAFFIC_BASE: &str = r#"
kind: experiment
id: e
vehicles: [veh]
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
traffic_profiles:
  load: { source: zonefl, target: internet, pps: 1000 }
---
kind: vehicle
id: veh
devices: { zonefl: { role: zone-controller, backend: container } }
"#;

    #[test]
    fn a_valid_traffic_profile_still_builds() {
        let m = load_yaml(TRAFFIC_BASE).expect("valid workspace");
        assert_eq!(m.traffic.len(), 1);
        assert_eq!(m.traffic[0].id, "load");
        assert_eq!(m.traffic[0].pps, Some(1000));
    }

    #[test]
    fn traffic_profile_missing_source_is_a_named_error_not_a_silent_drop() {
        let bad = TRAFFIC_BASE.replace("source: zonefl, ", "");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::MissingTrafficField {
                profile,
                field,
            })) => {
                assert_eq!(profile, "load");
                assert_eq!(field, "source");
            }
            other => panic!("expected MissingTrafficField, got {other:?}"),
        }
    }

    #[test]
    fn traffic_profile_out_of_range_field_is_reported_not_silently_dropped() {
        // u32::MAX + 1: out of range for `pps`. The old code turned this `narrow()` error into
        // `None` via `.ok()`, then dropped the whole profile via `?` on that `None` — the
        // experiment would validate clean and simply never generate this traffic.
        let bad = TRAFFIC_BASE.replace("pps: 1000", "pps: 4294967296");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::OutOfRange { field, .. })) => {
                assert_eq!(field, "traffic_profiles.load.pps");
            }
            other => panic!("expected OutOfRange, got {other:?}"),
        }
    }

    /// A traffic profile targeting the *second* declared vehicle's device used to resolve
    /// against only `entities[0].devices`, so it silently misclassified as
    /// `TrafficEndpoint::Simulator` instead of `TrafficEndpoint::Device` — the wrong endpoint
    /// kind, with no error, for the exact multi-vehicle scenario `ARCHITECTURE.md` §6.0.1
    /// documents as sharing one gateway.
    #[test]
    fn traffic_profile_targeting_the_second_vehicles_device_resolves_as_a_device() {
        let ws = r#"
kind: experiment
id: e
vehicles: [car1, car2]
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
traffic_profiles:
  cross: { source: car1dev, target: car2dev }
---
kind: vehicle
id: car1
devices: { car1dev: { role: zone-controller, backend: container } }
---
kind: vehicle
id: car2
devices: { car2dev: { role: zone-controller, backend: container } }
"#;
        let m = load_yaml(ws).expect("valid multi-vehicle workspace");
        assert_eq!(
            m.traffic[0].target,
            TrafficEndpoint::Device("car2dev".into())
        );
    }

    /// A safety classification silently read as "none declared" on a typo is the wrong failure
    /// mode — §30's audit found `asil_of` doing exactly that.
    #[test]
    fn unknown_asil_is_refused_not_silently_dropped() {
        let ws = r#"
kind: experiment
id: e
vehicles: [veh]
network: { slices: [] }
---
kind: vehicle
id: veh
devices: { zonefl: { role: zone-controller, backend: container } }
functions:
  adas: { deployed_on: zonefl, asil: E }
"#;
        match load_yaml(ws) {
            Err(crate::model::LoadError::Model(ModelError::UnknownAsil { function, asil })) => {
                assert_eq!(function, "adas");
                assert_eq!(asil, "E");
            }
            other => panic!("expected UnknownAsil, got {other:?}"),
        }
        let good = ws.replace("asil: E", "asil: b");
        let m = load_yaml(&good).expect("lowercase asil is accepted");
        assert_eq!(m.entities[0].functions["adas"].asil, Some(Asil::B));
    }

    /// `channels[].protocol`/`qos` are part of the documented §6.0.1 schema but used to be
    /// silently dropped: `ChannelDoc` had neither field (so serde ignored them with no
    /// `deny_unknown_fields` to catch it) and the builder hardcoded `Protocol::Udp`/`qos: None`
    /// regardless of what was declared.
    const CHANNEL_BASE: &str = r#"
kind: experiment
id: e
vehicles: [veh]
network: { slices: [] }
---
kind: vehicle
id: veh
devices:
  zonefl: { role: zone-controller, backend: container }
  hpc1: { role: hpc, backend: container }
functions:
  adas: { deployed_on: zonefl }
  percept: { deployed_on: hpc1 }
links:
  - { id: trunk, endpoints: [zonefl:eth0, hpc1:eth0] }
channels:
  - id: adas.object-list
    from: percept
    to: [adas]
    protocol: dds
    qos: { reliability: reliable, deadline_ms: 50 }
    carried_by: [trunk]
"#;

    #[test]
    fn channel_protocol_and_qos_are_read_not_hardcoded() {
        let m = load_yaml(CHANNEL_BASE).expect("valid workspace");
        let c = &m.entities[0].channels[0];
        assert_eq!(c.protocol, Protocol::Dds);
        let qos = c.qos.as_ref().expect("declared qos");
        assert_eq!(qos.reliability, Some(Reliability::Reliable));
        assert_eq!(qos.deadline_ms, Some(50));
    }

    #[test]
    fn a_channel_omitting_protocol_still_defaults_to_udp() {
        let ws = CHANNEL_BASE.replace(
            "    protocol: dds\n    qos: { reliability: reliable, deadline_ms: 50 }\n",
            "",
        );
        let m = load_yaml(&ws).expect("valid workspace");
        assert_eq!(m.entities[0].channels[0].protocol, Protocol::Udp);
        assert_eq!(m.entities[0].channels[0].qos, None);
    }

    #[test]
    fn unknown_channel_protocol_is_refused() {
        let bad = CHANNEL_BASE.replace("protocol: dds", "protocol: appletalk");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::UnknownChannelProtocol {
                channel,
                protocol,
            })) => {
                assert_eq!(channel, "adas.object-list");
                assert_eq!(protocol, "appletalk");
            }
            other => panic!("expected UnknownChannelProtocol, got {other:?}"),
        }
    }

    #[test]
    fn unknown_channel_reliability_is_refused() {
        let bad = CHANNEL_BASE.replace("reliability: reliable", "reliability: eventually");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::UnknownChannelReliability {
                channel,
                reliability,
            })) => {
                assert_eq!(channel, "adas.object-list");
                assert_eq!(reliability, "eventually");
            }
            other => panic!("expected UnknownChannelReliability, got {other:?}"),
        }
    }

    /// `LinkDoc`/`ChannelDoc`/`PartEntry` used to accept and silently discard any unrecognized
    /// field — a typo'd `slise:` on a link, say — because they were the only workspace-document
    /// structs without `#[serde(deny_unknown_fields)]` (every device/zone/function/harness/
    /// impairment doc already had it). §30's audit found the inconsistency; these pin that a
    /// typo is now a parse error instead of a silent no-op.
    #[test]
    fn a_typo_d_field_on_a_link_is_refused_not_silently_ignored() {
        let bad = CHANNEL_BASE.replace(
            "  - { id: trunk, endpoints: [zonefl:eth0, hpc1:eth0] }",
            "  - { id: trunk, endpoints: [zonefl:eth0, hpc1:eth0], slise: adas }",
        );
        assert!(
            matches!(load_yaml(&bad), Err(crate::model::LoadError::Workspace(_))),
            "a typo'd link field should fail to parse"
        );
    }

    #[test]
    fn a_typo_d_field_on_a_channel_is_refused_not_silently_ignored() {
        let bad = CHANNEL_BASE.replace("protocol: dds", "protokol: dds");
        assert!(
            matches!(load_yaml(&bad), Err(crate::model::LoadError::Workspace(_))),
            "a typo'd channel field should fail to parse"
        );
    }

    /// §30's audit, closing its last remaining gap: `SliceDoc` used to type only `id`, so a
    /// typo'd slice field was silently ignored — the same class of bug the link/channel/part
    /// structs were already fixed for.
    #[test]
    fn a_typo_d_field_on_a_slice_is_refused_not_silently_ignored() {
        let bad = r#"
kind: experiment
id: e
vehicles: [veh]
network:
  slices: [{ id: adas, mode: vlan, vlan: 101, sli: oops }]
---
kind: vehicle
id: veh
devices: {}
"#;
        assert!(
            matches!(load_yaml(bad), Err(crate::model::LoadError::Workspace(_))),
            "a typo'd slice field should fail to parse"
        );
    }

    #[test]
    fn an_unknown_slice_mode_is_refused_not_silently_treated_as_vlan() {
        let bad = r#"
kind: experiment
id: e
vehicles: [veh]
network:
  slices: [{ id: adas, mode: vlann, vlan: 101 }]
---
kind: vehicle
id: veh
devices: {}
"#;
        match load_yaml(bad) {
            Err(crate::model::LoadError::Model(ModelError::UnknownSliceMode { slice, mode })) => {
                assert_eq!(slice, "adas");
                assert_eq!(mode, "vlann");
            }
            other => panic!("expected UnknownSliceMode, got {other:?}"),
        }
    }

    /// Every scaffolded template must satisfy every model invariant. If the generator can emit
    /// something the model rejects, one of the two is wrong.
    #[test]
    fn scaffolded_workspaces_satisfy_every_model_invariant() {
        for template in [Template::Minimal, Template::Slicing] {
            let tmp = std::env::temp_dir().join(format!(
                "vxinv-{}-{}",
                std::process::id(),
                template.as_str()
            ));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp).unwrap();
            let root = WorkspacePlan::plan("demo", template)
                .unwrap()
                .write(&tmp)
                .unwrap();
            let ws = Workspace::load(&root).unwrap();
            let errors = build(&ws).unwrap().check();
            assert!(errors.is_empty(), "{}: {errors:?}", template.as_str());
            std::fs::remove_dir_all(&tmp).ok();
        }
    }

    /// The collision the new id spaces make possible: §6.0 derives a zone id from `position` and
    /// a device id from the component key, so a component named after its own region produces
    /// two different things answering to one name.
    #[test]
    fn a_device_named_after_its_zone_is_a_collision() {
        let (tmp, ws) = scaffolded("collide");
        let mut m = build(&ws).unwrap();
        let e = &mut m.entities[0];
        let mut d = e.devices.get("zonefl").unwrap().clone();
        d.id = "front-left".into();
        e.devices.insert("front-left".into(), d);
        assert!(
            m.check()
                .iter()
                .any(|e| matches!(e, crate::model::InvariantError::ZoneDeviceCollision { .. })),
            "{:?}",
            m.check()
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// A switch slice-attached directly would plan and provision cleanly — `GatewayPlan` only
    /// asks for `backend`, never `role` — and boot as an ordinary access port, silently
    /// misrepresenting a forwarding element as an endpoint. This is the check that exp-014's own
    /// authoring found itself needing by hand (impairments on the endpoints instead of a real
    /// intermediate device); it belongs in the model, not left to every author to rediscover.
    #[test]
    fn a_switch_slice_attached_directly_is_refused() {
        let ws = r#"
kind: experiment
id: e
vehicles: [veh]
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
---
kind: vehicle
id: veh
devices:
  sw1: { role: switch, backend: container }
links:
  - { id: l1, endpoints: [sw1:eth0], slice: adas }
"#;
        match load_yaml(ws) {
            Err(LoadError::Invariants(errors)) => assert!(
                errors.iter().any(
                    |e| matches!(e, crate::model::InvariantError::SwitchIsNotAnEndpoint {
                        device, link, slice, ..
                    } if device == "sw1" && link == "l1" && slice == "adas")
                ),
                "{errors:?}"
            ),
            other => panic!("expected Invariants(SwitchIsNotAnEndpoint), got {other:?}"),
        }
    }

    /// `role: sensor`/`actuator` must stay silent here even when slice-attached: §9 gives them
    /// two legitimate transports under one role (perception sensors and the ADAS actuation loop
    /// ride real slice traffic; body sensors/actuators ride `type: can` instead), so which one
    /// applies is a property of the link an author chose, not something the model should guess
    /// at and refuse. Regression guard for the mistake narrowing `SwitchIsNotAnEndpoint` fixed:
    /// an earlier draft of this check refused every sensor/actuator on a slice, which broke the
    /// exact live-verified fixtures the impairments feature already shipped.
    #[test]
    fn slice_attached_sensors_and_actuators_are_not_refused() {
        let ws = r#"
kind: experiment
id: e
vehicles: [veh]
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
---
kind: vehicle
id: veh
devices:
  cam1: { role: sensor, backend: container }
  brk1: { role: actuator, backend: container }
links:
  - { id: l1, endpoints: [cam1:eth0], slice: adas }
  - { id: l2, endpoints: [brk1:eth0], slice: adas }
"#;
        load_yaml(ws).expect("sensor/actuator roles are valid slice-attached endpoints");
    }

    /// Channels connect functions, not devices. That is the distinction the model exists to
    /// make, so pointing one at a device has to be an error rather than a silent near-miss.
    #[test]
    fn a_channel_pointed_at_a_non_function_is_caught() {
        let (tmp, ws) = scaffolded("chan");
        let mut m = build(&ws).unwrap();
        m.entities[0].channels.push(crate::model::Channel {
            id: "bogus".into(),
            from: crate::model::Endpoint {
                node: "not-a-function".into(),
                ..Default::default()
            },
            to: vec![],
            protocol: crate::model::Protocol::Udp,
            qos: None,
            carried_by: vec!["also-not-a-link".into()],
        });
        let errors = m.check();
        assert!(errors.iter().any(|e| matches!(
            e,
            crate::model::InvariantError::UnknownChannelEndpoint { .. }
        )));
        assert!(
            errors
                .iter()
                .any(|e| matches!(e, crate::model::InvariantError::UnknownCarriedByLink { .. }))
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// §6.1 gets range checking free: serde types the field `u16` and rejects anything larger.
    /// The model reads `as_u64()`, so narrowing had to be checked — it was not, and `vlan: 70000`
    /// silently became VLAN 4464, provisioning a different slice with nothing reported.
    #[test]
    fn an_out_of_range_vlan_is_rejected_rather_than_wrapped() {
        let (tmp, mut ws) = scaffolded("range");
        let net = ws.experiments_raw[0]
            .as_mapping_mut()
            .unwrap()
            .get_mut("network")
            .unwrap()
            .as_mapping_mut()
            .unwrap();
        net.get_mut("slices").unwrap().as_sequence_mut().unwrap()[0]
            .as_mapping_mut()
            .unwrap()
            .insert(
                serde_yaml_ng::Value::String("vlan".into()),
                serde_yaml_ng::Value::Number(70000.into()),
            );
        match build(&ws) {
            Err(ModelError::OutOfRange { value, .. }) => assert_eq!(value, 70000),
            other => panic!("expected OutOfRange, got {other:?}"),
        }
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// A device the planner cannot realise is refused with the fix in the message rather than
    /// defaulted — the guess is exactly what produced a workspace that validated and then could
    /// not boot during the exp-001 migration.
    #[test]
    fn a_slice_attached_device_without_a_backend_is_refused() {
        use crate::gateway::GatewayPlan;
        // The scaffold declares a backend on every device now, so strip one to test the refusal.
        let (tmp, mut ws) = scaffolded("nobackend");
        ws.vehicles[0].devices.get_mut("zonefl").unwrap().backend = None;
        let m = build(&ws).unwrap();
        match GatewayPlan::from_model(&m, crate::instance::Instance::FIRST) {
            Err(crate::gateway::plan::PlanError::DeviceWithoutBackend(d)) => {
                assert!(!d.is_empty())
            }
            other => panic!("expected DeviceWithoutBackend, got {other:?}"),
        }
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn a_backend_the_testbed_cannot_run_is_refused() {
        let (tmp, mut ws) = scaffolded("badbackend");
        ws.vehicles[0].devices.get_mut("zonefl").unwrap().backend = Some("xen".into());
        match build(&ws) {
            Err(ModelError::UnknownBackend { backend, .. }) => assert_eq!(backend, "xen"),
            other => panic!("expected UnknownBackend, got {other:?}"),
        }
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Absent `network.data_plane` means the kernel bridge — every frozen experiment predates
    /// this field, and this is what keeps them planning identically to before it existed.
    #[test]
    fn absent_data_plane_defaults_to_kernel_bridge() {
        let (tmp, ws) = scaffolded("dpdefault");
        let m = build(&ws).unwrap();
        assert_eq!(m.data_plane, DataPlaneKind::KernelBridge);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn network_data_plane_ovs_selects_the_ovs_backend() {
        let ws = r#"
kind: experiment
id: e
vehicles: [veh]
network:
  data_plane: ovs
  slices: [{ id: adas, mode: vlan, vlan: 101 }]
---
kind: vehicle
id: veh
devices: {}
"#;
        let m = load_yaml(ws).expect("valid workspace");
        assert_eq!(m.data_plane, DataPlaneKind::Ovs);
    }

    #[test]
    fn an_unknown_data_plane_is_refused() {
        let ws = r#"
kind: experiment
id: e
vehicles: [veh]
network:
  data_plane: vpp
  slices: [{ id: adas, mode: vlan, vlan: 101 }]
---
kind: vehicle
id: veh
devices: {}
"#;
        match load_yaml(ws) {
            Err(LoadError::Model(ModelError::UnknownDataPlane { data_plane })) => {
                assert_eq!(data_plane, "vpp")
            }
            other => panic!("expected UnknownDataPlane, got {other:?}"),
        }
    }

    /// The declarative harness block reaches the model unchanged — the property
    /// [`crate::gateway::plan`]'s tests take for granted about `harness: None` on every other
    /// fixture, checked here for the one link that sets it.
    #[test]
    fn a_harness_block_reaches_the_model() {
        let ws = r#"
kind: experiment
id: e
vehicles: [veh]
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
---
kind: vehicle
id: veh
devices:
  node-sensor-01: { role: sensor, backend: container }
links:
  - id: seg-t1
    endpoints: [node-sensor-01:eth0]
    slice: adas
    harness: { medium: 100BASE-T1, length_m: 2.4, weight_g: 85.0 }
"#;
        let m = load_yaml(ws).expect("valid workspace");
        let link = &m.entities[0].links[0];
        let h = link.harness.as_ref().expect("harness present");
        assert_eq!(h.medium.as_deref(), Some("100BASE-T1"));
        assert_eq!(h.length_m, Some(2.4));
        assert_eq!(h.weight_g, Some(85.0));
    }

    const PINNED_CPUS_BASE: &str = r#"
kind: experiment
id: e
vehicles: [veh]
network: { slices: [] }
---
kind: vehicle
id: veh
devices:
  zonefl: { role: zone-controller, backend: container, realtime: { pinned_cpus: [0, 2, 3] } }
"#;

    #[test]
    fn valid_pinned_cpus_reach_the_model() {
        let m = load_yaml(PINNED_CPUS_BASE).expect("valid workspace");
        assert_eq!(m.entities[0].devices["zonefl"].pinned_cpus, vec![0, 2, 3]);
    }

    #[test]
    fn a_malformed_pinned_cpu_entry_is_refused_not_silently_dropped() {
        let bad = PINNED_CPUS_BASE.replace("[0, 2, 3]", "[0, one, 3]");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::MalformedPinnedCpu {
                device, ..
            })) => {
                assert_eq!(device, "zonefl");
            }
            other => panic!("expected MalformedPinnedCpu, got {other:?}"),
        }
    }

    fn qemu_workspace(device: &str) -> String {
        format!(
            r#"
kind: experiment
id: e
vehicles: [veh]
network: {{ slices: [] }}
---
kind: vehicle
id: veh
devices:
  ecu: {device}
"#
        )
    }

    fn qemu_of_device(device: &str) -> Result<QemuOptions, crate::model::LoadError> {
        load_yaml(&qemu_workspace(device)).map(|m| m.entities[0].devices["ecu"].qemu)
    }

    #[test]
    fn a_qemu_block_reaches_the_model_and_its_absence_is_the_microvm() {
        assert_eq!(
            qemu_of_device("{ role: ecu, backend: qemu-microvm }").unwrap(),
            QemuOptions::default()
        );
        assert_eq!(
            qemu_of_device(
                "{ role: ecu, backend: qemu-microvm, qemu: { machine: q35, transport: pci, vhost: true } }"
            )
            .unwrap(),
            QemuOptions {
                machine: QemuMachine::Q35,
                transport: VirtioTransport::Pci,
                vhost: true,
            }
        );
        assert_eq!(
            qemu_of_device("{ role: ecu, backend: qemu-microvm, qemu: { transport: pci } }")
                .unwrap(),
            QemuOptions {
                transport: VirtioTransport::Pci,
                ..QemuOptions::default()
            }
        );
    }

    #[test]
    fn a_qemu_block_the_manifest_can_judge_is_refused_at_plan_time() {
        use crate::model::LoadError::Model;
        match qemu_of_device("{ role: ecu, backend: cloud-hypervisor, qemu: { vhost: true } }") {
            Err(Model(ModelError::QemuOptionsOnOtherBackend { device })) => {
                assert_eq!(device, "ecu")
            }
            other => panic!("expected QemuOptionsOnOtherBackend, got {other:?}"),
        }
        for (block, key) in [
            ("{ machine: pc }", "machine"),
            ("{ transport: ccw }", "transport"),
            ("{ vhost: yes-please }", "vhost"),
            ("{ acpi: on }", "acpi"),
        ] {
            let device = format!("{{ role: ecu, backend: qemu-microvm, qemu: {block} }}");
            match qemu_of_device(&device) {
                Err(Model(ModelError::MalformedQemuOption { key: k, .. })) => assert_eq!(k, key),
                other => panic!("{block}: expected MalformedQemuOption, got {other:?}"),
            }
        }
        for block in ["{ machine: q35 }", "{ machine: q35, transport: mmio }"] {
            let device = format!("{{ role: ecu, backend: qemu-microvm, qemu: {block} }}");
            assert!(
                matches!(
                    qemu_of_device(&device),
                    Err(Model(ModelError::Q35WithoutPci { .. }))
                ),
                "{block}"
            );
        }
    }

    /// Base fixture for every `network.tunnels` `kind: vxlan` test below — one declared slice
    /// the tunnel extends, matching §7's own worked scenario (two hosts sharing one slice).
    const VXLAN_TUNNEL_BASE: &str = r#"
kind: experiment
id: e
vehicles: [veh]
network:
  slices: [{ id: adas, mode: vlan, vlan: 101 }]
  tunnels:
    - id: site-b
      kind: vxlan
      vni: 100
      remote: 198.51.100.7
      slices: [adas]
---
kind: vehicle
id: veh
devices: {}
"#;

    #[test]
    fn a_valid_vxlan_tunnel_parses() {
        let m = load_yaml(VXLAN_TUNNEL_BASE).expect("valid workspace");
        let t = &m.tunnels[0];
        assert_eq!(t.kind, TunnelKind::Vxlan);
        assert_eq!(t.vni, Some(100));
        assert_eq!(t.remote, Some("198.51.100.7".parse().unwrap()));
        assert_eq!(t.dstport, None);
        assert_eq!(t.vxlan_slices, vec!["adas".to_string()]);
        // The fields that only mean something for `wireguard` stay absent — a vxlan tunnel
        // never silently inherits WireGuard vocabulary it didn't declare.
        assert_eq!(t.listen_port, None);
        assert_eq!(t.address, None);
        assert_eq!(t.peer_public_key, None);
    }

    #[test]
    fn a_vxlan_tunnel_may_declare_a_custom_dstport() {
        let ws = VXLAN_TUNNEL_BASE.replace(
            "remote: 198.51.100.7",
            "remote: 198.51.100.7\n      dstport: 8472",
        );
        let m = load_yaml(&ws).expect("valid workspace");
        assert_eq!(m.tunnels[0].dstport, Some(8472));
    }

    #[test]
    fn vxlan_tunnel_missing_vni_is_refused() {
        let bad = VXLAN_TUNNEL_BASE.replace("vni: 100\n      ", "");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::MissingVxlanTunnelField {
                tunnel,
                field,
            })) => {
                assert_eq!(tunnel, "site-b");
                assert_eq!(field, "vni");
            }
            other => panic!("expected MissingVxlanTunnelField, got {other:?}"),
        }
    }

    #[test]
    fn vxlan_tunnel_vni_out_of_24_bits_is_refused() {
        let bad = VXLAN_TUNNEL_BASE.replace("vni: 100", "vni: 16777216");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::VniOutOfRange { tunnel, vni })) => {
                assert_eq!(tunnel, "site-b");
                assert_eq!(vni, 16_777_216);
            }
            other => panic!("expected VniOutOfRange, got {other:?}"),
        }
    }

    #[test]
    fn vxlan_tunnel_malformed_remote_is_refused() {
        let bad = VXLAN_TUNNEL_BASE.replace("remote: 198.51.100.7", "remote: not-an-ip");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::MalformedTunnelRemote {
                tunnel,
                remote,
            })) => {
                assert_eq!(tunnel, "site-b");
                assert_eq!(remote, "not-an-ip");
            }
            other => panic!("expected MalformedTunnelRemote, got {other:?}"),
        }
    }

    #[test]
    fn vxlan_tunnel_with_no_slices_is_refused() {
        let bad = VXLAN_TUNNEL_BASE.replace("slices: [adas]", "slices: []");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Model(ModelError::MissingVxlanTunnelField {
                tunnel,
                field,
            })) => {
                assert_eq!(tunnel, "site-b");
                assert_eq!(field, "slices");
            }
            other => panic!("expected MissingVxlanTunnelField, got {other:?}"),
        }
    }

    #[test]
    fn vxlan_tunnel_extending_an_undefined_slice_is_refused() {
        let bad = VXLAN_TUNNEL_BASE.replace("slices: [adas]", "slices: [nonexistent]");
        match load_yaml(&bad) {
            Err(crate::model::LoadError::Invariants(errs)) => {
                assert!(
                    errs.iter().any(|e| matches!(
                        e,
                        InvariantError::UndefinedVxlanSlice { tunnel, slice }
                            if tunnel == "site-b" && slice == "nonexistent"
                    )),
                    "{errs:?}"
                );
            }
            other => panic!("expected an Invariants error, got {other:?}"),
        }
    }

    #[test]
    fn a_vxlan_tunnel_on_ovs_is_refused() {
        let on = |data_plane: &str| {
            VXLAN_TUNNEL_BASE.replace(
                "network:\n",
                &format!("network:\n  data_plane: {data_plane}\n"),
            )
        };
        match load_yaml(&on("ovs")) {
            Err(crate::model::LoadError::Invariants(errs)) => assert_eq!(
                errs,
                vec![InvariantError::VxlanOnOvs {
                    tunnel: "site-b".into()
                }]
            ),
            other => panic!("expected an Invariants error, got {other:?}"),
        }
        // `kernel-bridge`, named or not, carries a VXLAN tunnel.
        assert!(load_yaml(&on("kernel-bridge")).is_ok());
    }

    /// A `kind: vxlan` tunnel's model builds *and* plans successfully end to end — provisioning
    /// landed 2026-08-04 (`docs/ROADMAP.md` #16). `plan.rs`'s own
    /// `a_vxlan_tunnel_plans_successfully_extending_its_declared_slice` covers the plan's exact
    /// shape in detail; this test exercises the full `load_yaml` → `GatewayPlan::from_model`
    /// pipeline through `model/build.rs`'s own fixture, so a regression in either layer's own
    /// glue to the other is caught here even if each layer's own unit tests stay green.
    #[test]
    fn a_vxlan_tunnel_builds_and_plans_successfully() {
        let m = load_yaml(VXLAN_TUNNEL_BASE).expect("model itself is valid");
        let plan = crate::gateway::GatewayPlan::from_model(&m, crate::instance::Instance::FIRST)
            .expect("plans successfully");
        assert_eq!(plan.tunnels.len(), 1);
        assert_eq!(plan.tunnels[0].id, "site-b");
        assert_eq!(plan.tunnels[0].kind, TunnelKind::Vxlan);
    }

    /// Base fixture for every `network.nos_check` test below — one valid slice (required
    /// regardless, `PlanError::NoSlices` is a separate concern) and no devices, since
    /// `nos_check` doesn't attach to anything in the vehicle.
    const NOS_CHECK_BASE: &str = r#"
kind: experiment
id: e
vehicles: [veh]
network:
  slices: [{ id: adas, mode: vlan, vlan: 101 }]
  nos_check:
    kind: sonic-vs
    trunk_port: Ethernet0
---
kind: vehicle
id: veh
devices: {}
"#;

    #[test]
    fn absent_nos_check_is_none_not_an_error() {
        let ws = r#"
kind: experiment
id: e
vehicles: [veh]
network:
  slices: [{ id: adas, mode: vlan, vlan: 101 }]
---
kind: vehicle
id: veh
devices: {}
"#;
        let m = load_yaml(ws).expect("valid workspace");
        assert!(m.nos_check.is_none());
    }

    #[test]
    fn a_valid_nos_check_declaration_parses() {
        let m = load_yaml(NOS_CHECK_BASE).expect("valid workspace");
        let n = m.nos_check.expect("nos_check present");
        assert_eq!(n.kind, NosCheckKind::SonicVs);
        assert_eq!(n.trunk_port, "Ethernet0");
        assert!(n.part_ref.is_none());
        assert!(n.digest.is_none());
    }

    #[test]
    fn an_unknown_nos_check_kind_is_refused() {
        let ws = NOS_CHECK_BASE.replacen("kind: sonic-vs", "kind: dent", 1);
        match load_yaml(&ws) {
            Err(LoadError::Model(ModelError::UnknownNosCheckKind { kind })) => {
                assert_eq!(kind, "dent");
            }
            other => panic!("expected UnknownNosCheckKind, got {other:?}"),
        }
    }

    #[test]
    fn nos_check_without_a_trunk_port_is_refused() {
        let ws = NOS_CHECK_BASE.replacen("    trunk_port: Ethernet0\n", "", 1);
        match load_yaml(&ws) {
            Err(LoadError::Model(ModelError::MissingNosCheckTrunkPort)) => {}
            other => panic!("expected MissingNosCheckTrunkPort, got {other:?}"),
        }
    }

    /// The whole point of validating against an enumerated, live-confirmed list rather than a
    /// pattern: `Ethernet1` matches a naive `Ethernet\d+` regex but is not a real port on this
    /// image (real ports are multiples of 4), and a free-form string would let this through to
    /// fail as a confusing boot-time error instead of a clear declaration error now.
    #[test]
    fn a_trunk_port_not_on_the_pinned_images_own_list_is_refused() {
        let ws = NOS_CHECK_BASE.replacen("Ethernet0", "Ethernet1", 1);
        match load_yaml(&ws) {
            Err(LoadError::Model(ModelError::UnknownNosCheckTrunkPort { port, valid })) => {
                assert_eq!(port, "Ethernet1");
                assert!(valid.contains("Ethernet0"));
                assert!(valid.contains("Ethernet124"));
            }
            other => panic!("expected UnknownNosCheckTrunkPort, got {other:?}"),
        }
    }

    #[test]
    fn a_part_ref_without_a_digest_is_refused() {
        let ws = NOS_CHECK_BASE.replacen(
            "    trunk_port: Ethernet0\n",
            "    trunk_port: Ethernet0\n    part_ref: ghcr.io/vxedge/parts/gw/nos/os/sonic-vs:202505.1182664\n",
            1,
        );
        match load_yaml(&ws) {
            Err(LoadError::Model(ModelError::NosCheckRefWithoutDigest { present, missing })) => {
                assert_eq!(present, "part_ref");
                assert_eq!(missing, "digest");
            }
            other => panic!("expected NosCheckRefWithoutDigest, got {other:?}"),
        }
    }

    #[test]
    fn a_digest_without_a_part_ref_is_refused() {
        let ws = NOS_CHECK_BASE.replacen(
            "    trunk_port: Ethernet0\n",
            "    trunk_port: Ethernet0\n    digest: sha256:0a95ffa745e8e9871653d8605f372a2761edcef2ec53844a37651e343be7dda5\n",
            1,
        );
        match load_yaml(&ws) {
            Err(LoadError::Model(ModelError::NosCheckRefWithoutDigest { present, missing })) => {
                assert_eq!(present, "digest");
                assert_eq!(missing, "part_ref");
            }
            other => panic!("expected NosCheckRefWithoutDigest, got {other:?}"),
        }
    }

    #[test]
    fn a_malformed_nos_check_digest_is_refused() {
        let ws = NOS_CHECK_BASE.replacen(
            "    trunk_port: Ethernet0\n",
            "    trunk_port: Ethernet0\n    part_ref: ghcr.io/vxedge/parts/gw/nos/os/sonic-vs:202505.1182664\n    digest: not-a-real-digest\n",
            1,
        );
        match load_yaml(&ws) {
            Err(LoadError::Model(ModelError::MalformedNosCheckDigest { digest })) => {
                assert_eq!(digest, "not-a-real-digest");
            }
            other => panic!("expected MalformedNosCheckDigest, got {other:?}"),
        }
    }

    #[test]
    fn a_valid_part_ref_and_digest_override_parse_together() {
        let ws = NOS_CHECK_BASE.replacen(
            "    trunk_port: Ethernet0\n",
            "    trunk_port: Ethernet0\n    part_ref: ghcr.io/vxedge/parts/gw/nos/os/sonic-vs:202505.1182664\n    digest: sha256:0a95ffa745e8e9871653d8605f372a2761edcef2ec53844a37651e343be7dda5\n",
            1,
        );
        let m = load_yaml(&ws).expect("valid workspace");
        let n = m.nos_check.expect("nos_check present");
        assert_eq!(
            n.part_ref.as_deref(),
            Some("ghcr.io/vxedge/parts/gw/nos/os/sonic-vs:202505.1182664")
        );
        assert_eq!(
            n.digest.as_deref(),
            Some("sha256:0a95ffa745e8e9871653d8605f372a2761edcef2ec53844a37651e343be7dda5")
        );
    }

    /// One device on one slice-bound link, one function, one local part — the minimum shape
    /// `load_vehicle_yaml` accepts, no `kind: experiment` document anywhere in the text.
    const BARE_VEHICLE: &str = "\
kind: vehicle
id: veh-a
zones:
  front-left: {}
devices:
  node-a: { role: ecu, zone: front-left, backend: container }
functions:
  fn-a: { deployed_on: node-a }
links:
  - id: link-a
    endpoints: [{ node: node-a, port: eth0, ip: 10.101.0.11/24 }]
    slice: adas
---
kind: baseline
id: bl-a
parts:
  - ref: local/vxprobe:host-process
    target_ids: fn-a
";

    #[test]
    fn a_bare_vehicle_and_baseline_load_without_an_experiment_document() {
        let m = load_vehicle_yaml(BARE_VEHICLE).expect("bare vehicle should load");
        assert_eq!(m.entities.len(), 1);
        assert_eq!(m.entities[0].id, "veh-a");
        assert_eq!(m.slices.len(), 1);
        assert_eq!(m.slices[0].id, "adas");
        assert_eq!(m.slices[0].vlan, Some(100));
    }

    #[test]
    fn loading_it_twice_synthesizes_the_same_vlan_both_times() {
        let a = load_vehicle_yaml(BARE_VEHICLE).unwrap();
        let b = load_vehicle_yaml(BARE_VEHICLE).unwrap();
        assert_eq!(a.slices[0].vlan, b.slices[0].vlan);
    }

    #[test]
    fn two_distinct_slice_ids_get_two_distinct_deterministic_vlans() {
        let two_slices = BARE_VEHICLE
            .replace(
                "devices:\n  node-a: { role: ecu, zone: front-left, backend: container }",
                "devices:\n  node-a: { role: ecu, zone: front-left, backend: container }\n  node-b: { role: ecu, zone: front-left, backend: container }",
            )
            .replace(
                "functions:\n  fn-a: { deployed_on: node-a }",
                "functions:\n  fn-a: { deployed_on: node-a }\n  fn-b: { deployed_on: node-b }",
            )
            .replace(
                "    slice: adas\n",
                "    slice: adas\n  - id: link-b\n    endpoints: [{ node: node-b, port: eth0, ip: 10.101.0.12/24 }]\n    slice: cockpit\n",
            )
            .replace(
                "  - ref: local/vxprobe:host-process\n    target_ids: fn-a\n",
                "  - ref: local/vxprobe:host-process\n    target_ids: [fn-a, fn-b]\n",
            );
        let m = load_vehicle_yaml(&two_slices).expect("two-slice vehicle should load");
        let mut vlans: Vec<u16> = m.slices.iter().filter_map(|s| s.vlan).collect();
        vlans.sort_unstable();
        // Sorted slice-id order ("adas" < "cockpit"), not declaration order.
        assert_eq!(vlans, vec![100, 101]);
    }

    #[test]
    fn a_workspace_that_already_has_an_experiment_document_is_refused() {
        let with_experiment = format!(
            "{BARE_VEHICLE}---\nkind: experiment\nid: exp-a\nvehicles: [veh-a]\nbaseline: bl-a\n"
        );
        match load_vehicle_yaml(&with_experiment) {
            Err(LoadError::HasExperiment(id)) => assert_eq!(id, "exp-a"),
            other => panic!("expected HasExperiment, got {other:?}"),
        }
    }

    #[test]
    fn a_workspace_with_no_vehicle_document_is_refused() {
        match load_vehicle_yaml("kind: baseline\nid: bl-a\nparts: []\n") {
            Err(LoadError::NoVehicle) => {}
            other => panic!("expected NoVehicle, got {other:?}"),
        }
    }

    #[test]
    fn a_workspace_with_no_baseline_document_is_refused() {
        let vehicle_only = BARE_VEHICLE.split("---\n").next().unwrap();
        match load_vehicle_yaml(vehicle_only) {
            Err(LoadError::NoBaseline) => {}
            other => panic!("expected NoBaseline, got {other:?}"),
        }
    }

    const PLACED: &str = r#"
kind: vehicle
id: veh
zones: { central: {} }
devices:
  hpc1: { role: hpc, zone: central, backend: container }
  ecu1: { role: ecu, zone: central, backend: qemu-microvm }
  idle: { role: ecu, zone: central, backend: container }
functions:
  f-hpc: { deployed_on: hpc1 }
  f-ecu: { deployed_on: ecu1 }
  f-idle: { deployed_on: idle }
links:
  - { id: l1, endpoints: [{ node: hpc1, port: eth0, ip: 10.1.0.2/24 }], slice: adas }
  - { id: l2, endpoints: [{ node: ecu1, port: eth0, ip: 10.1.0.3/24 }], slice: adas }
services:
  ota:
    id: ota-01
    type: ota
    image: { url: localhost/vxedge/ota:1, kind: container }
    on: hpc1
    config: { artifacts: ./store, listen: "0.0.0.0:9900" }
---
kind: baseline
id: bl
parts:
  - { ref: localhost/vxedge/probe:1, target_ids: f-hpc }
  - { ref: ./bundle, kind: bundle, target_ids: f-ecu }
  - { ref: 'local/vxprobe:host-process', target_ids: f-idle }
"#;

    fn invariants(yaml: &str) -> Vec<String> {
        match crate::model::load_vehicle_yaml(yaml) {
            Err(crate::model::LoadError::Invariants(e)) => {
                e.iter().map(ToString::to_string).collect()
            }
            other => panic!("expected invariant errors, got {other:?}"),
        }
    }

    #[test]
    fn a_vehicle_service_is_lifted_into_the_experiment_with_its_placement() {
        let exp = crate::model::load_vehicle_yaml(PLACED).unwrap();
        assert_eq!(exp.services["ota"].on.as_deref(), Some("hpc1"));
        assert_eq!(
            crate::services::ServiceDef::declared_types(&exp),
            vec!["ota".to_string()]
        );
    }

    #[test]
    fn a_vehicle_service_without_on_is_refused() {
        let yaml = PLACED.replace("    on: hpc1\n", "");
        assert!(matches!(
            crate::model::load_vehicle_yaml(&yaml),
            Err(crate::model::LoadError::Model(ModelError::UnplacedVehicleService { service, .. }))
                if service == "ota-01"
        ));
    }

    #[test]
    fn a_placement_must_name_a_device_that_can_host_it() {
        for (on, expected) in [
            ("nope", "no vehicle declares"),
            ("ecu1", "not `backend: container`"),
            ("idle", "runs no container image"),
        ] {
            let yaml = PLACED.replace("    on: hpc1", &format!("    on: {on}"));
            let errors = invariants(&yaml);
            assert!(
                errors.iter().any(|e| e.contains(expected)),
                "{on}: {errors:?}"
            );
        }
    }

    const PLANE: &str = "signal_plane:
  kuksa:
    image: { url: 'ghcr.io/eclipse-kuksa/kuksa-databroker@sha256:9ace', kind: container }
    on: hpc1
---
kind: baseline";

    fn with_plane(plane: &str) -> String {
        PLACED.replace("---\nkind: baseline", plane)
    }

    #[test]
    fn a_signal_plane_is_placed_like_a_service() {
        let exp = crate::model::load_vehicle_yaml(&with_plane(PLANE)).unwrap();
        let plane = exp.signal_plane.as_ref().unwrap();
        assert_eq!(plane.kuksa.on, "hpc1");
        assert_eq!(plane.kuksa.config.listen, "0.0.0.0:55555");
        let placed: Vec<&str> = exp.placements().map(|p| p.id).collect();
        assert_eq!(placed, ["ota-01", "kuksa-databroker"]);
        // Its own stage: `SvcService` must not start it.
        assert_eq!(crate::services::ServiceDef::declared_types(&exp), ["ota"]);
    }

    /// The rules are the placed service's, not a copy of them.
    #[test]
    fn a_signal_plane_follows_the_placement_rules() {
        for (on, expected) in [
            ("nope", "no vehicle declares"),
            ("ecu1", "not `backend: container`"),
            ("idle", "runs no container image"),
        ] {
            let yaml =
                with_plane(PLANE).replace("    on: hpc1\n---", &format!("    on: {on}\n---"));
            let errors = invariants(&yaml);
            assert!(
                errors.iter().any(|e| e.contains(expected)),
                "{on}: {errors:?}"
            );
        }
    }

    #[test]
    fn a_signal_plane_image_cannot_move() {
        let yaml = with_plane(PLANE).replace(
            "ghcr.io/eclipse-kuksa/kuksa-databroker@sha256:9ace",
            "ghcr.io/eclipse-kuksa/kuksa-databroker:latest",
        );
        let errors = invariants(&yaml);
        assert!(
            errors.iter().any(|e| e.contains("digest-pinned")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_signal_plane_that_cannot_start_is_refused_at_build() {
        let yaml = with_plane(PLANE).replace(
            "    on: hpc1\n---",
            "    on: hpc1\n    config: { listen: 'hpc1:55555' }\n---",
        );
        let errors = invariants(&yaml);
        assert!(
            errors.iter().any(|e| e.contains("config.listen")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_service_cannot_take_the_databrokers_name() {
        let yaml = with_plane(PLANE).replace("id: ota-01", "id: kuksa-databroker");
        let errors = invariants(&yaml);
        assert!(
            errors.iter().any(|e| e.contains("placed twice")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_placed_service_needs_an_image_that_cannot_move() {
        let yaml = PLACED.replace("localhost/vxedge/ota:1", "ghcr.io/vxedge/ota:latest");
        let errors = invariants(&yaml);
        assert!(
            errors.iter().any(|e| e.contains("digest-pinned")),
            "{errors:?}"
        );
    }

    #[test]
    fn a_service_on_a_device_with_no_slice_is_refused() {
        let yaml = PLACED.replace(
            "  - { id: l1, endpoints: [{ node: hpc1, port: eth0, ip: 10.1.0.2/24 }], slice: adas }\n",
            "  - { id: l1, endpoints: [{ node: hpc1, port: eth0 }] }\n",
        );
        let errors = invariants(&yaml);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("not attached to any slice")),
            "{errors:?}"
        );
    }

    #[test]
    fn one_service_type_has_one_owner() {
        let exp = r#"
kind: experiment
id: e
vehicles: [veh]
baseline: bl
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
services:
  theirs:
    id: ota-02
    type: ota
    image: { url: 'local/vxota:host-process', kind: container }
---"#;
        let yaml = format!("{exp}{PLACED}");
        let ws = Workspace::from_yaml(&yaml).unwrap();
        assert!(matches!(
            build(&ws),
            Err(ModelError::ServiceDeclaredTwice { service_type: "ota", key, .. }) if key == "theirs"
        ));
    }

    #[test]
    fn an_experiment_cannot_place_a_service() {
        let exp = r#"
kind: experiment
id: e
vehicles: [veh]
baseline: bl
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
services:
  ota:
    id: ota-02
    type: ota
    image: { url: 'local/vxota:host-process', kind: container }
    on: hpc1
---"#;
        let yaml = format!("{exp}{}", PLACED.split("services:\n").next().unwrap());
        let yaml = format!("{yaml}---\nkind: baseline\nid: bl\nparts: []\n");
        let ws = Workspace::from_yaml(&yaml).unwrap();
        assert!(matches!(
            build(&ws),
            Err(ModelError::PlacedExperimentService { device, .. }) if device == "hpc1"
        ));
    }

    #[test]
    fn a_localhost_part_is_a_container_and_needs_no_digest() {
        let exp = crate::model::load_vehicle_yaml(PLACED).unwrap();
        let part = exp.entities[0]
            .functions_on("hpc1")
            .find_map(|f| f.part.as_ref())
            .unwrap();
        assert_eq!(part.kind, PartKind::Container);
        assert!(part.local && part.is_oci_payload());
        assert_eq!(part.image_ref(), "localhost/vxedge/probe:1");
    }

    #[test]
    fn a_localhost_part_cannot_boot_a_vm() {
        let yaml = PLACED.replace(
            "  - { ref: ./bundle, kind: bundle, target_ids: f-ecu }",
            "  - { ref: localhost/vxedge/probe:2, target_ids: f-ecu }",
        );
        assert!(matches!(
            crate::model::load_vehicle_yaml(&yaml),
            Err(crate::model::LoadError::Model(
                ModelError::PartKindMismatch { .. }
            ))
        ));
    }

    /// `ARCHITECTURE.md` §6.0.3's own example: two vlan slices, a 100 ms cycle.
    const SHAPED: &str = r#"
kind: experiment
id: exp-tsn
vehicles: [veh]
network:
  slices:
    - { id: adas, mode: vlan, vlan: 101 }
    - { id: infotainment, mode: vlan, vlan: 103 }
  shaping:
    kind: gate-schedule
    windows:
      - { id: adas, open: [adas], duration_us: 10000 }
      - { id: rest, open: [infotainment, default], duration_us: 90000 }
---
kind: vehicle
id: veh
devices: {}
"#;

    fn shaped(from: &str, to: &str) -> String {
        assert!(SHAPED.contains(from), "{from}");
        SHAPED.replacen(from, to, 1)
    }

    /// Every invariant a shaped workspace violates, or the load error that came first.
    fn shaping_violations(ws: &str) -> Vec<InvariantError> {
        match load_yaml(ws) {
            Ok(_) => Vec::new(),
            Err(LoadError::Invariants(v)) => v,
            Err(other) => panic!("expected invariant violations, got {other}"),
        }
    }

    #[test]
    fn the_spec_gate_schedule_reaches_the_model() {
        let m = load_yaml(SHAPED).expect("valid workspace");
        let s = m.shaping.expect("shaping is read");
        assert_eq!(s.kind, ShapingKind::GateSchedule);
        assert_eq!(
            s.windows,
            vec![
                ShapingWindow {
                    id: "adas".into(),
                    open: vec!["adas".into()],
                    duration_us: 10_000
                },
                ShapingWindow {
                    id: "rest".into(),
                    open: vec!["infotainment".into(), "default".into()],
                    duration_us: 90_000
                },
            ]
        );
        // Absent is the HTB tree, as every experiment before the block plans.
        let plain = load_yaml(&shaped(
            "  shaping:\n    kind: gate-schedule\n    windows:\n      - { id: adas, open: [adas], duration_us: 10000 }\n      - { id: rest, open: [infotainment, default], duration_us: 90000 }\n",
            "",
        ))
        .unwrap();
        assert!(plain.shaping.is_none());
        // `kind` names the only schedule there is, so leaving it out means that one.
        let unkinded = load_yaml(&shaped("    kind: gate-schedule\n", "")).unwrap();
        assert_eq!(unkinded.shaping.unwrap().kind, ShapingKind::GateSchedule);
    }

    #[test]
    fn an_unknown_shaping_kind_is_refused() {
        match load_yaml(&shaped("kind: gate-schedule", "kind: credit-based")) {
            Err(LoadError::Model(ModelError::UnknownShapingKind { kind })) => {
                assert_eq!(kind, "credit-based")
            }
            other => panic!("expected UnknownShapingKind, got {other:?}"),
        }
    }

    /// A misspelt key in a window is refused, not read as an absent one.
    #[test]
    fn a_typo_d_window_field_is_refused() {
        match load_yaml(&shaped("duration_us: 10000", "duration_ms: 10")) {
            Err(LoadError::Model(ModelError::MalformedBlock { block, detail })) => {
                assert_eq!(block, "network.shaping");
                assert!(detail.contains("duration_ms"), "{detail}");
            }
            other => panic!("expected MalformedBlock, got {other:?}"),
        }
    }

    /// A positive whole number of microseconds, small enough for the kernel's 32-bit interval.
    #[test]
    fn a_window_duration_out_of_range_is_refused() {
        for bad in ["0", "4294968"] {
            match load_yaml(&shaped(
                "duration_us: 10000",
                &format!("duration_us: {bad}"),
            )) {
                Err(LoadError::Model(ModelError::WindowDurationOutOfRange {
                    window,
                    duration_us,
                    max,
                })) => {
                    assert_eq!(window, "adas");
                    assert_eq!(duration_us.to_string(), bad);
                    assert_eq!(max, 4_294_967);
                }
                other => panic!("{bad}: expected WindowDurationOutOfRange, got {other:?}"),
            }
        }
        for bad in ["-5", "1.5"] {
            assert!(
                matches!(
                    load_yaml(&shaped(
                        "duration_us: 10000",
                        &format!("duration_us: {bad}")
                    )),
                    Err(LoadError::Model(ModelError::MalformedBlock { .. }))
                ),
                "{bad}"
            );
        }
        // The longest the kernel holds is accepted.
        assert!(load_yaml(&shaped("duration_us: 10000", "duration_us: 4294967")).is_ok());
    }

    #[test]
    fn a_class_no_window_opens_is_refused() {
        // `infotainment` and `default` are only in the second window.
        let v = shaping_violations(&shaped(
            "      - { id: rest, open: [infotainment, default], duration_us: 90000 }\n",
            "",
        ));
        assert_eq!(
            v,
            vec![
                InvariantError::ShapingClassNeverOpen {
                    class: "infotainment".into()
                },
                InvariantError::ShapingClassNeverOpen {
                    class: "default".into()
                },
            ]
        );
        // `default` is a class like any other: it must be opened too.
        let v = shaping_violations(&shaped("[infotainment, default]", "[infotainment]"));
        assert_eq!(
            v,
            vec![InvariantError::ShapingClassNeverOpen {
                class: "default".into()
            }]
        );
        // No windows at all opens nothing.
        let v = shaping_violations(&shaped(
            "    windows:\n      - { id: adas, open: [adas], duration_us: 10000 }\n      - { id: rest, open: [infotainment, default], duration_us: 90000 }\n",
            "    windows: []\n",
        ));
        assert_eq!(v.len(), 3, "{v:?}");
    }

    #[test]
    fn an_unknown_slice_in_open_is_refused() {
        let v = shaping_violations(&shaped("open: [adas]", "open: [adas, telematics]"));
        assert_eq!(
            v,
            vec![InvariantError::ShapingUnknownClass {
                window: "adas".into(),
                slice: "telematics".into()
            }]
        );
    }

    /// An s-nssai slice has no VLAN to class its frames by, so a window cannot open it.
    #[test]
    fn an_snssai_slice_in_open_is_refused() {
        let ws = shaped(
            "    - { id: infotainment, mode: vlan, vlan: 103 }\n",
            "    - { id: infotainment, mode: vlan, vlan: 103 }\n    - { id: adas5g, mode: s-nssai, s_nssai: { sst: 1 } }\n",
        )
        .replace("open: [adas]", "open: [adas, adas5g]");
        assert_eq!(
            shaping_violations(&ws),
            vec![InvariantError::ShapingSnssaiSlice {
                window: "adas".into(),
                slice: "adas5g".into()
            }]
        );
    }

    /// A vlan slice called `default` would make `open: [default]` name two classes.
    #[test]
    fn a_slice_named_default_is_refused_beside_shaping() {
        let ws = shaped(
            "{ id: infotainment, mode: vlan",
            "{ id: default, mode: vlan",
        )
        .replace("[infotainment, default]", "[default]");
        assert_eq!(
            shaping_violations(&ws),
            vec![InvariantError::SliceNamedDefault {
                slice: "default".into()
            }]
        );
        // Without a schedule `default` is an ordinary slice id, as it always was.
        let plain = ws.split("  shaping:\n").next().unwrap().to_string()
            + "---\nkind: vehicle\nid: veh\ndevices: {}\n";
        assert!(load_yaml(&plain).is_ok(), "{plain}");
    }

    #[test]
    fn duplicate_window_ids_are_refused() {
        let v = shaping_violations(&shaped("{ id: rest,", "{ id: adas,"));
        assert_eq!(
            v,
            vec![InvariantError::DuplicateShapingWindow { id: "adas".into() }]
        );
    }

    #[test]
    fn more_than_seven_slices_are_refused() {
        let slices: String = (0..8)
            .map(|i| format!("    - {{ id: s{i}, mode: vlan, vlan: {} }}\n", 110 + i))
            .collect();
        let open: Vec<String> = (0..8).map(|i| format!("s{i}")).collect();
        let ws = format!(
            "kind: experiment\nid: e\nvehicles: [veh]\nnetwork:\n  slices:\n{slices}  shaping:\n    windows:\n      - {{ id: all, open: [{}, default], duration_us: 10000 }}\n---\nkind: vehicle\nid: veh\ndevices: {{}}\n",
            open.join(", ")
        );
        assert_eq!(
            shaping_violations(&ws),
            vec![InvariantError::TooManyShapedSlices { count: 8, max: 7 }]
        );
        // Seven fit, with `default` the eighth class.
        let seven = ws
            .replace("    - { id: s7, mode: vlan, vlan: 117 }\n", "")
            .replace(", s7,", ",");
        assert!(load_yaml(&seven).is_ok(), "{seven}");
    }

    /// HTB's own parameters beside a gate schedule are refused, not ignored.
    #[test]
    fn qos_and_bandwidth_beside_shaping_are_refused() {
        let ws = shaped(
            "    - { id: adas, mode: vlan, vlan: 101 }",
            "    - { id: adas, mode: vlan, vlan: 101, qos: { min_rate_mbps: 100 } }",
        )
        .replace(
            "network:\n",
            "network:\n  defaults: { bandwidth: 500000000 }\n",
        );
        assert_eq!(
            shaping_violations(&ws),
            vec![
                InvariantError::BandwidthBesideShaping,
                InvariantError::QosBesideShaping {
                    slice: "adas".into()
                },
            ]
        );
    }

    #[test]
    fn shaping_on_ovs_is_refused() {
        let ws = shaped("network:\n", "network:\n  data_plane: ovs\n");
        assert_eq!(shaping_violations(&ws), vec![InvariantError::ShapingOnOvs]);
        // `kernel-bridge`, named or not, is the data plane a gate schedule runs on.
        let ws = shaped("network:\n", "network:\n  data_plane: kernel-bridge\n");
        assert!(load_yaml(&ws).is_ok());
    }

    /// `ARCHITECTURE.md` §6.0.3's time sync over two container followers, beside devices each
    /// refusal needs: a VM, a container with no image, and a container on no slice.
    const SYNCED: &str = r#"
kind: experiment
id: exp-gptp
vehicles: [veh]
baseline: bl
network:
  slices:
    - { id: adas, mode: vlan, vlan: 101 }
  time_sync:
    kind: gptp
    followers: [ecu1, hpc1]
---
kind: vehicle
id: veh
zones: { central: {} }
devices:
  ecu1: { role: ecu, zone: central, backend: container }
  hpc1: { role: hpc, zone: central, backend: container }
  vm1: { role: ecu, zone: central, backend: qemu-microvm }
  bare: { role: ecu, zone: central, backend: container }
  loose: { role: ecu, zone: central, backend: container }
functions:
  f-ecu: { deployed_on: ecu1 }
  f-hpc: { deployed_on: hpc1 }
  f-vm: { deployed_on: vm1 }
  f-bare: { deployed_on: bare }
  f-loose: { deployed_on: loose }
links:
  - { id: l1, endpoints: [{ node: ecu1, port: eth0, ip: 10.1.0.2/24 }], slice: adas }
  - { id: l2, endpoints: [{ node: hpc1, port: eth0, ip: 10.1.0.3/24 }], slice: adas }
  - { id: l3, endpoints: [{ node: vm1, port: eth0, ip: 10.1.0.4/24 }], slice: adas }
  - { id: l4, endpoints: [{ node: bare, port: eth0, ip: 10.1.0.5/24 }], slice: adas }
---
kind: baseline
id: bl
parts:
  - { ref: localhost/vxedge/probe:1, target_ids: [f-ecu, f-hpc, f-loose] }
  - { ref: ./bundle, kind: bundle, target_ids: f-vm }
  - { ref: 'local/vxprobe:host-process', target_ids: f-bare }
"#;

    fn synced(from: &str, to: &str) -> String {
        assert!(SYNCED.contains(from), "{from}");
        SYNCED.replacen(from, to, 1)
    }

    fn time_sync_violations(ws: &str) -> Vec<InvariantError> {
        match load_yaml(ws) {
            Ok(_) => Vec::new(),
            Err(LoadError::Invariants(v)) => v,
            Err(other) => panic!("expected invariant violations, got {other}"),
        }
    }

    #[test]
    fn the_spec_time_sync_reaches_the_model() {
        let m = load_yaml(SYNCED).expect("valid workspace");
        assert_eq!(
            m.time_sync,
            Some(TimeSync {
                kind: TimeSyncKind::Gptp,
                followers: vec!["ecu1".into(), "hpc1".into()],
            })
        );
        // Absent is no time sync, as every experiment before the block plans.
        let plain = load_yaml(&synced(
            "  time_sync:\n    kind: gptp\n    followers: [ecu1, hpc1]\n",
            "",
        ))
        .unwrap();
        assert!(plain.time_sync.is_none());
        // `kind` names the only protocol there is, so leaving it out means that one.
        let unkinded = load_yaml(&synced("    kind: gptp\n", "")).unwrap();
        assert_eq!(unkinded.time_sync.unwrap().kind, TimeSyncKind::Gptp);
    }

    #[test]
    fn an_unknown_time_sync_kind_is_refused() {
        match load_yaml(&synced("kind: gptp", "kind: ptp-e2e")) {
            Err(LoadError::Model(ModelError::UnknownTimeSyncKind { kind })) => {
                assert_eq!(kind, "ptp-e2e")
            }
            other => panic!("expected UnknownTimeSyncKind, got {other:?}"),
        }
    }

    /// A misspelt key is refused, not read as an absent one.
    #[test]
    fn a_typo_d_time_sync_field_is_refused() {
        match load_yaml(&synced("followers: [ecu1, hpc1]", "follower: [ecu1]")) {
            Err(LoadError::Model(ModelError::MalformedBlock { block, detail })) => {
                assert_eq!(block, "network.time_sync");
                assert!(detail.contains("follower"), "{detail}");
            }
            other => panic!("expected MalformedBlock, got {other:?}"),
        }
    }

    #[test]
    fn time_sync_on_ovs_is_refused() {
        let ws = synced("network:\n", "network:\n  data_plane: ovs\n");
        assert_eq!(
            time_sync_violations(&ws),
            vec![InvariantError::TimeSyncOnOvs]
        );
        let ws = synced("network:\n", "network:\n  data_plane: kernel-bridge\n");
        assert!(load_yaml(&ws).is_ok());
    }

    #[test]
    fn time_sync_without_followers_is_refused() {
        for empty in ["followers: []", ""] {
            let ws = synced("    followers: [ecu1, hpc1]\n", &format!("    {empty}\n"));
            assert_eq!(
                time_sync_violations(&ws),
                vec![InvariantError::TimeSyncWithoutFollowers],
                "{empty:?}"
            );
        }
    }

    #[test]
    fn a_follower_listed_twice_is_refused() {
        let ws = synced("[ecu1, hpc1]", "[ecu1, hpc1, ecu1]");
        assert_eq!(
            time_sync_violations(&ws),
            vec![InvariantError::DuplicateFollower {
                device: "ecu1".into()
            }]
        );
    }

    #[test]
    fn an_unknown_follower_is_refused() {
        let ws = synced("[ecu1, hpc1]", "[ecu1, zonefl]");
        assert_eq!(
            time_sync_violations(&ws),
            vec![InvariantError::FollowerUnknownDevice {
                device: "zonefl".into()
            }]
        );
    }

    /// A VM's guest runs its own follower, which vxedge cannot reach.
    #[test]
    fn a_vm_follower_is_refused() {
        let ws = synced("[ecu1, hpc1]", "[ecu1, vm1]");
        assert_eq!(
            time_sync_violations(&ws),
            vec![InvariantError::FollowerNotContainer {
                device: "vm1".into()
            }]
        );
        let err = InvariantError::FollowerNotContainer {
            device: "vm1".into(),
        }
        .to_string();
        assert!(err.contains("guest runs its own follower"), "{err}");
    }

    /// A follower's ptp4l joins the device's container group, so the device needs one.
    #[test]
    fn a_follower_without_a_container_payload_is_refused() {
        let ws = synced("[ecu1, hpc1]", "[ecu1, bare]");
        assert_eq!(
            time_sync_violations(&ws),
            vec![InvariantError::FollowerWithoutPayload {
                device: "bare".into()
            }]
        );
    }

    /// The grandmaster's port is the follower's access port, so a follower needs one.
    #[test]
    fn a_follower_without_an_access_port_is_refused() {
        let ws = synced("[ecu1, hpc1]", "[ecu1, loose]");
        assert_eq!(
            time_sync_violations(&ws),
            vec![InvariantError::FollowerWithoutAccessPort {
                device: "loose".into()
            }]
        );
        // An s-nssai attachment has no port on the bridge either.
        let ws = synced(
            "    - { id: adas, mode: vlan, vlan: 101 }\n",
            "    - { id: adas, mode: vlan, vlan: 101 }\n    - { id: adas5g, mode: s-nssai, s_nssai: { sst: 1 } }\n",
        )
        .replace(
            "  - { id: l2, endpoints: [{ node: hpc1, port: eth0, ip: 10.1.0.3/24 }], slice: adas }",
            "  - { id: l2, endpoints: [{ node: hpc1, port: eth0 }], slice: adas5g }",
        );
        assert_eq!(
            time_sync_violations(&ws),
            vec![InvariantError::FollowerWithoutAccessPort {
                device: "hpc1".into()
            }]
        );
    }

    /// The follower's ptp4l takes its name in the device's group.
    #[test]
    fn a_service_named_like_the_follower_is_refused_on_a_follower() {
        let ws = synced(
            "---\nkind: baseline",
            "services:\n  ota:\n    id: gptp\n    type: ota\n    image: { url: localhost/vxedge/ota:1, kind: container }\n    on: ecu1\n    config: { artifacts: ./store, listen: \"0.0.0.0:9900\" }\n---\nkind: baseline",
        );
        assert_eq!(
            time_sync_violations(&ws),
            vec![InvariantError::FollowerNameTaken {
                name: "gptp".into(),
                device: "ecu1".into()
            }]
        );
    }

    /// Two container devices and a VM, each with its own part, for the `run` tests. `{RUN_A}`
    /// is replaced with the `run` line of the entry targeting `fn-a`.
    const RUN_WS: &str = "
kind: experiment
id: e
vehicles: [veh]
baseline: bl
network: { slices: [{ id: adas, mode: vlan, vlan: 101 }] }
---
kind: vehicle
id: veh
devices:
  ct-a: { role: ecu, backend: container }
  ct-b: { role: ecu, backend: container }
  vm1: { role: ecu, backend: libvirt }
functions:
  fn-a: { deployed_on: ct-a }
  fn-b: { deployed_on: ct-b }
  fn-vm: { deployed_on: vm1 }
links:
  - { id: la, endpoints: [ct-a:eth0], slice: adas }
  - { id: lb, endpoints: [ct-b:eth0], slice: adas }
  - { id: lv, endpoints: [vm1:eth0], slice: adas }
---
kind: baseline
id: bl
parts:
  - ref: ghcr.io/vxedge/parts/agent/probe/app/vxprobe:0.2.0
    digest: sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
    target_ids: [fn-a, fn-b]
{RUN_A}
  - { ref: ./bundle, kind: bundle, target_ids: fn-vm }
";

    fn run_ws(run: &str) -> String {
        RUN_WS.replace("{RUN_A}", run)
    }

    fn run_refusal(yaml: &str) -> (String, String, String) {
        match load_yaml(yaml) {
            Err(crate::model::LoadError::Model(ModelError::RunNotOnPayload {
                baseline,
                part,
                why,
            })) => (baseline, part, why),
            other => panic!("expected RunNotOnPayload, got {other:?}"),
        }
    }

    /// `run` reaches every target of its entry: two devices running one part start the same way.
    #[test]
    fn run_starts_every_target_of_its_entry_the_same_way() {
        use crate::gateway::GatewayPlan;
        use crate::zones::plan::plan_nodes_from_model;
        let yaml = run_ws(
            "    run: { args: [--listen, '0.0.0.0:9801'], env: { ROLE: reflector }, \
             cap_add: [NET_ADMIN] }",
        );
        let model = load_yaml(&yaml).unwrap();
        let gw = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        let nodes = plan_nodes_from_model(&model, &gw, std::path::Path::new("/")).unwrap();
        for id in ["ct-a", "ct-b"] {
            let node = nodes.iter().find(|n| n.node_id == id).unwrap();
            assert_eq!(node.run.args, ["--listen", "0.0.0.0:9801"], "{id}");
            assert_eq!(node.run.env["ROLE"], "reflector", "{id}");
            assert_eq!(node.run.cap_add, ["NET_ADMIN"], "{id}");
        }
        let vm = nodes.iter().find(|n| n.node_id == "vm1").unwrap();
        assert!(vm.run.is_empty());

        // No `run`, nothing set: the image starts on its own defaults.
        let model = load_yaml(&run_ws("")).unwrap();
        let nodes = plan_nodes_from_model(&model, &gw, std::path::Path::new("/")).unwrap();
        assert!(nodes.iter().all(|n| n.run.is_empty()));
    }

    #[test]
    fn run_on_a_part_a_vm_boots_is_refused_naming_the_entry() {
        let yaml = run_ws("").replace(
            "  - { ref: ./bundle, kind: bundle, target_ids: fn-vm }",
            "  - { ref: ./bundle, kind: bundle, target_ids: fn-vm, run: { args: [x] } }",
        );
        let (baseline, part, why) = run_refusal(&yaml);
        assert_eq!((baseline.as_str(), part.as_str()), ("bl", "./bundle"));
        assert!(why.contains("vm1") && why.contains("libvirt"), "{why}");
    }

    /// A `local/` part is a host process the runner starts, not an image, so there is nothing for
    /// `run` to start, even on a container device.
    #[test]
    fn run_on_a_host_process_part_is_refused() {
        let yaml = RUN_WS
            .replace(
                "  - ref: ghcr.io/vxedge/parts/agent/probe/app/vxprobe:0.2.0\n    digest: \
                 sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
                "  - ref: local/vxprobe:host-process\n",
            )
            .replace("{RUN_A}", "    run: { args: [x] }");
        let (_, part, why) = run_refusal(&yaml);
        assert_eq!(part, "local/vxprobe:host-process");
        assert!(why.contains("localhost/"), "{why}");
    }

    /// A bare path is a container image only by `kind:`, and still not one Podman can run.
    #[test]
    fn run_on_a_bare_path_container_part_is_refused() {
        let yaml = RUN_WS
            .replace(
                "  - ref: ghcr.io/vxedge/parts/agent/probe/app/vxprobe:0.2.0\n    digest: \
                 sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
                "  - ref: ./images/probe\n    kind: container\n",
            )
            .replace("{RUN_A}", "    run: { args: [x] }");
        let (_, part, _) = run_refusal(&yaml);
        assert_eq!(part, "./images/probe");
    }

    /// A member that loses to its stack is not what the device runs, so its `run` would start
    /// nothing.
    #[test]
    fn run_on_a_part_a_stack_overrides_is_refused() {
        let yaml = run_ws("").replace(
            "  - { ref: ./bundle, kind: bundle, target_ids: fn-vm }",
            "  - { ref: ./bundle, kind: bundle, target_ids: fn-vm }\n  \
             - ref: ghcr.io/vxedge/parts/zone/linux/stack/probe-bundle:0.1.0\n    \
             digest: sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n    \
             kind: container\n    target_ids: fn-a\n",
        );
        let yaml = yaml.replace(
            "    target_ids: [fn-a, fn-b]\n",
            "    target_ids: [fn-a, fn-b]\n    run: { args: [x] }\n",
        );
        let (_, part, why) = run_refusal(&yaml);
        assert_eq!(part, "ghcr.io/vxedge/parts/agent/probe/app/vxprobe:0.2.0");
        assert!(why.contains("stack/probe-bundle"), "{why}");
    }

    /// `run` is checked in the baseline the experiment selects, as its parts are: a bad `run` in
    /// another arm's baseline does not stop this arm, and is refused when that arm runs.
    #[test]
    fn run_is_checked_in_the_selected_baseline() {
        let alt = "---
kind: baseline
id: alt
parts:
  - ref: localhost/vxedge/probe:1
    target_ids: [fn-a, fn-b]
  - { ref: ./bundle, kind: bundle, target_ids: fn-vm, run: { args: [x] } }
";
        let yaml = format!("{}{alt}", run_ws("    run: { args: [x] }"));
        let model = load_yaml(&yaml).unwrap();
        assert_eq!(
            model.entities[0].functions["fn-a"]
                .part
                .as_ref()
                .unwrap()
                .run
                .args,
            ["x"]
        );
        let (baseline, part, _) =
            run_refusal(&yaml.replacen("baseline: bl\n", "baseline: alt\n", 1));
        assert_eq!((baseline.as_str(), part.as_str()), ("alt", "./bundle"));
    }

    #[test]
    fn run_on_an_entry_with_no_target_is_refused() {
        let yaml = run_ws("").replace(
            "  - { ref: ./bundle, kind: bundle, target_ids: fn-vm }",
            "  - { ref: ./bundle, kind: bundle, target_ids: fn-vm }\n  \
             - { ref: localhost/vxedge/spare:1, run: { args: [x] } }",
        );
        let (_, part, why) = run_refusal(&yaml);
        assert_eq!(part, "localhost/vxedge/spare:1");
        assert!(why.contains("no component"), "{why}");
    }
}
