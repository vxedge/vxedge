//! NodePlan: desired state for one node interface, joined 1:1 with the
//! gateway plan's endpoints **by interface name** — which is derived from the
//! device id (`gateway::ifnames`), so the join is on identity rather than on
//! two traversals happening to agree.

use std::path::{Path, PathBuf};

use crate::can::CanAttachment;
use crate::gateway::plan::{EndpointKind, GatewayPlan};
use crate::model::{Backend, DeviceRole, QemuOptions};

#[derive(Debug, thiserror::Error)]
pub enum ZonePlanError {
    #[error(
        "gateway/zone plan mismatch: {gateway} gateway endpoints vs {zones} zone node ifaces — \
         plans must come from the same manifest"
    )]
    EndpointMismatch { gateway: usize, zones: usize },
    #[error(
        "device `{device}` attaches to slice `{slice}` as `{iface}`, which the gateway plan does \
         not contain — the two plans came from different models"
    )]
    NoSuchEndpoint {
        device: String,
        slice: String,
        iface: String,
    },
    #[error("node `{0}`: backend `{1:?}` requires an image bundle path (kind vm/rtimage)")]
    MissingBundle(String, Backend),
    #[error(
        "device `{device}` hosts {count} functions carrying a bootable bundle, and a VM boots \
         one. Deploy the others on their own devices, or publish them as a single `stack`-layer \
         part."
    )]
    AmbiguousBundle { device: String, count: usize },
    #[error(
        "device `{device}` hosts {count} container images, and a container node runs one payload. \
         Deploy the others on their own devices, or publish them as a single image."
    )]
    AmbiguousImage { device: String, count: usize },
    #[error(
        "device `{device}` runs `backend: wasm-capsule` but no `kind: wasm` part is deployed on \
         it. Target one of its functions with the module."
    )]
    MissingModule { device: String },
    #[error(
        "device `{device}` hosts {count} wasm modules, and a capsule runs one. Deploy the others \
         on their own devices."
    )]
    AmbiguousModule { device: String, count: usize },
    #[error(
        "device `{device}` attaches to the gateway twice (slices `{first}` and `{second}`), and \
         a node has one port today. Give each slice its own device."
    )]
    MultiHomed {
        device: String,
        first: String,
        second: String,
    },
    #[error(
        "device `{0}` declares no `backend`, so there is no way to know whether it attaches by \
         veth or by tap. Add `backend: container|qemu-microvm|libvirt|cloud-hypervisor|wasm-capsule|attach|qemu-mcu`."
    )]
    DeviceWithoutBackend(String),
    #[error(transparent)]
    CanName(#[from] crate::can::NameCollision),
}

/// A node's attachment to the gateway: one bridge access port and what it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EthernetPort {
    /// Bridge access port (tap for VMs; veth host side for containers).
    pub endpoint: String,
    /// Veth peer that moves into the container netns (== endpoint for taps).
    pub peer: String,
    pub kind: EndpointKind,
    pub vlan: u16,
    pub slice: Option<String>,
    /// Node address (CIDR) from the manifest, if declared.
    pub ip_cidr: Option<String>,
    /// Further addresses on the same port, after `ip_cidr` (a container node carries them all).
    pub extra_cidrs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodePlan {
    pub zone_id: String,
    pub node_id: String,
    /// The slot of the run this node belongs to. Its runtime name and its ports carry it.
    pub instance: crate::instance::Instance,
    /// The device's declared role. `ZoneService` and `ComputeService` share this one plan and
    /// this one lifecycle (`zones::node_up`/`node_down`/`node_status`) — the two RPC surfaces
    /// differ only in which role they address, matching the OEM vocabulary split between zone
    /// controllers/ECUs and central compute, not a difference in how either is actually
    /// provisioned.
    pub role: DeviceRole,
    pub backend: Backend,
    /// The node's port on the gateway. Only a `container` node may have none: an ECU whose one
    /// connection is a CAN bus (`ARCHITECTURE.md` §6.0.1).
    pub ethernet: Option<EthernetPort>,
    /// The node's ends of CAN buses. Empty on every backend but `container`.
    pub can: Vec<CanAttachment>,
    /// For vm/rtimage kinds: guest bundle dir (vmlinuz + initrd.img or `rootfs.img`; `firmware.elf`
    /// for qemu-mcu),
    /// resolved against the manifest's directory when relative.
    ///
    /// Mutually exclusive with `remote_bundle`: planning records *intent* only, never fetches —
    /// a local part resolves straight to `bundle`, a published one resolves to `remote_bundle`
    /// for `zones::node_up` to fetch immediately before boot (see that function's doc comment).
    pub bundle: Option<PathBuf>,
    /// For `wasm-capsule`: the module file a `vxcapsule` runner loads. A published module is
    /// left to `zones::node_up` to fetch, through `remote_bundle`.
    pub module: Option<PathBuf>,
    /// `(reference, digest)` for a published, not-yet-fetched bundle part. Set instead of
    /// `bundle` when the part is not local — `zones::node_up` resolves this into a real
    /// `bundle` path via `registry::fetch` before dispatching to a backend, so backends never
    /// see anything but an already-resolved local path.
    pub remote_bundle: Option<(String, String)>,
    /// For the `container` backend: the OCI image the node runs as its payload, digest-pinned
    /// (`<reference>@<digest>`) when published, or a `localhost/` image from this host's Podman
    /// store. `None` keeps the node a bare network namespace whose payload the experiment runner execs in by name — what every
    /// `local/…:host-process` part means, so no existing workspace changes behaviour.
    pub image: Option<String>,
    /// How `image` starts: the baseline entry's `run` (`ARCHITECTURE.md` §6.0.2). Empty for a
    /// node with no image, and for a payload started on its image's own defaults.
    pub run: crate::model::PartRun,
    pub pinned_cpus: Vec<u32>,
    /// `qemu-microvm` only: the machine, NIC transport and vhost the device's `qemu:` block names.
    pub qemu: QemuOptions,
}

/// The runtime name of node `node_id` in the run in slot `instance`: `vx<s>-` and the id, each
/// character that is not ASCII alphanumeric replaced by `-`, cut to 48. The netns, container
/// group, VM domain, pidfile and VMM socket of a node all take this name.
pub fn runtime_name_of(instance: crate::instance::Instance, node_id: &str) -> String {
    let mut s: String = node_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    s.truncate(48);
    format!("vx{instance}-{s}")
}

impl NodePlan {
    /// The gateway port of a node that always has one: every backend but `container`.
    pub fn port(&self) -> &EthernetPort {
        self.ethernet
            .as_ref()
            .expect("plan invariant: only a container node has no gateway port")
    }

    /// Node address (CIDR) from the manifest, if the node has a port and declares one.
    pub fn ip_cidr(&self) -> Option<&str> {
        self.ethernet.as_ref()?.ip_cidr.as_deref()
    }

    /// The slice the node's port is on, if it has one.
    pub fn slice(&self) -> Option<&str> {
        self.ethernet.as_ref()?.slice.as_deref()
    }

    /// Stable, IFNAMSIZ-safe-ish runtime name (netns / domain / pidfile).
    pub fn runtime_name(&self) -> String {
        runtime_name_of(self.instance, &self.node_id)
    }

    /// A stable, locally administered unicast MAC for this node's guest NIC. Left unset, QEMU
    /// gives every guest `52:54:00:12:34:56`, so two guests on one bridge answered ARP as the same
    /// station and unicast reached only one; Cloud Hypervisor draws a random one per boot, and a
    /// run should not differ from the last in anything the manifest fixed.
    pub fn guest_mac(&self) -> String {
        // FNV-1a: a stable function of the id, unlike the standard library's hasher.
        let hash = self
            .node_id
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
            });
        let b = hash.to_be_bytes();
        format!(
            "02:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            b[0], b[1], b[2], b[3], b[4]
        )
    }
}

/// Join model devices with the gateway plan's endpoints.
///
/// The join is **by interface name**, which both sides derive from the device id
/// ([`crate::gateway::ifnames`]). It used to be by index, on the assumption that two traversals
/// of the same model visit attachments in the same order — true, but an assumption that had to
/// be re-established by hand every time either loop changed, and one whose failure mode was a
/// device provisioned onto another device's interface.
///
/// `zone_id` becomes the **region** the device sits in, not a per-device wrapper. That is the
/// model's whole point, and it gives `vxedge zone up --vxid front-left` a real meaning: bring up
/// everything in that region. A device belonging to no region (a gateway, a central computer)
/// falls back to its own id so the field is never empty.
pub fn plan_nodes_from_model(
    exp: &crate::model::Experiment,
    gateway: &GatewayPlan,
    workspace_dir: &Path,
) -> Result<Vec<NodePlan>, ZonePlanError> {
    let mut plans: Vec<NodePlan> = Vec::new();
    for entity in &exp.entities {
        for device in entity.devices.values() {
            for (link, endpoint) in entity.links_for(&device.id) {
                // Join only what `GatewayPlan::from_model` produced an endpoint for: a slice
                // with a vlan. An `s-nssai` attachment is slice-bound but has no vlan and no
                // bridge port — its lifecycle belongs to `fiveg`, not here — so counting it
                // would desynchronise the 1:1 index join with the gateway plan.
                let is_vlan_attached = link
                    .slice
                    .as_deref()
                    .and_then(|s| exp.slices.iter().find(|sl| sl.id == s))
                    .and_then(|sl| sl.vlan)
                    .is_some();
                if !is_vlan_attached {
                    continue;
                }
                // An attach device's port is the host interface the gateway adopted, under the
                // platform's own name; every other port is named from the device id.
                let iface = match (device.backend, &endpoint.host_interface) {
                    (Some(crate::model::Backend::Attach), Some(adopted)) => adopted.clone(),
                    _ => crate::gateway::ifnames::access_port(
                        gateway.instance,
                        &device.id,
                        endpoint.port.as_deref(),
                    ),
                };
                let Some(ep) = gateway.endpoints.iter().find(|e| e.name == iface) else {
                    return Err(ZonePlanError::NoSuchEndpoint {
                        device: device.id.clone(),
                        slice: link.slice.clone().unwrap_or_default(),
                        iface,
                    });
                };

                // A VM-ish backend boots a bundle directory; a container has no image to
                // resolve. The backend is the authority here — deriving it from the part
                // reference is the guess that produced an unbootable manifest during the
                // exp-001 migration.
                let backend = match device.backend {
                    Some(crate::model::Backend::Container) => Backend::Container,
                    Some(crate::model::Backend::Libvirt) => Backend::Libvirt,
                    Some(crate::model::Backend::QemuMicrovm) => Backend::QemuMicrovm,
                    Some(crate::model::Backend::CloudHypervisor) => Backend::CloudHypervisor,
                    Some(crate::model::Backend::WasmCapsule) => Backend::WasmCapsule,
                    Some(crate::model::Backend::Attach) => Backend::Attach,
                    Some(crate::model::Backend::QemuMcu) => Backend::QemuMcu,
                    // GatewayPlan::from_model refuses this too, so reaching it means the two
                    // plans came from different models. Reported as what it is: an
                    // "endpoint mismatch" here would point at plan joining and send someone
                    // looking in entirely the wrong place.
                    None => {
                        return Err(ZonePlanError::DeviceWithoutBackend(device.id.clone()));
                    }
                };
                // A VM backend boots a bundle. A part that is a container image is not one, and
                // saying so is the check §6.1 made through `image.kind` — losing it let a
                // libvirt node pointed at a container image plan cleanly and fail at boot.
                //
                // A bundle part is either local (resolves to `bundle`, straight to a path, same
                // as always) or published (resolves to `remote_bundle`, a `(reference, digest)`
                // pair left for `zones::node_up` to fetch — planning performs no I/O and stays
                // synchronous/testable, per the `ZoneBackend` trait's own "a backend takes a
                // `NodePlan`; it does not compute one" contract).
                let (bundle, remote_bundle) = match backend {
                    Backend::Libvirt
                    | Backend::QemuMicrovm
                    | Backend::CloudHypervisor
                    | Backend::QemuMcu => {
                        let bundles: Vec<&crate::model::Part> = entity
                            .functions_on(&device.id)
                            .filter_map(|f| f.part.as_ref())
                            .filter(|part| part.kind == crate::model::PartKind::Bundle)
                            .collect();
                        if bundles.len() > 1 {
                            return Err(ZonePlanError::AmbiguousBundle {
                                device: device.id.clone(),
                                count: bundles.len(),
                            });
                        }
                        match bundles.first() {
                            Some(part) if part.local => {
                                let p = Path::new(&part.reference);
                                let resolved = if p.is_absolute() {
                                    p.to_path_buf()
                                } else {
                                    workspace_dir.join(p)
                                };
                                (Some(resolved), None)
                            }
                            Some(part) => {
                                // Workspace validation (`WorkspaceValidationError::
                                // PublishedRefWithoutDigest`) already refuses a published part
                                // with no digest before an `Experiment` can exist — trusted
                                // here, not re-checked, per this project's system-boundary
                                // validation rule.
                                let digest = part.digest.clone().expect(
                                    "workspace validation guarantees a digest for every \
                                     published (non-local) part",
                                );
                                (None, Some((part.reference.clone(), digest)))
                            }
                            None => (None, None),
                        }
                    }
                    // An attach node's part is its adapter directory, local only: it carries the
                    // platform's start, status and stop, not a payload to fetch.
                    Backend::Attach => {
                        let adapter = entity
                            .functions_on(&device.id)
                            .filter_map(|f| f.part.as_ref())
                            .find(|part| part.kind == crate::model::PartKind::Attach && part.local);
                        (
                            adapter.map(|part| local_path(&part.reference, workspace_dir)),
                            None,
                        )
                    }
                    Backend::Container | Backend::WasmCapsule => (None, None),
                };
                // A container node runs an OCI payload only when a published or `localhost/`
                // image is deployed on it. A `local/…` part names a host process, which the
                // runner starts itself inside the named netns — the contract every shipped
                // workspace relies on, so it stays the default.
                let (image, run) = match backend {
                    Backend::Container => container_payload(entity, device)?,
                    Backend::Libvirt
                    | Backend::QemuMicrovm
                    | Backend::CloudHypervisor
                    | Backend::WasmCapsule
                    | Backend::Attach
                    | Backend::QemuMcu => (None, crate::model::PartRun::default()),
                };
                // A capsule's module is a local file, or a published part `zones::node_up`
                // fetches, the same split a VM bundle has.
                let (module, remote_bundle) = match backend {
                    Backend::WasmCapsule => match capsule_module(entity, device)? {
                        part if part.local => {
                            (Some(local_path(&part.reference, workspace_dir)), None)
                        }
                        part => {
                            let digest = part.digest.clone().expect(
                                "workspace validation guarantees a digest for every published \
                                 (non-local) part",
                            );
                            (None, Some((part.reference.clone(), digest)))
                        }
                    },
                    _ => (None, remote_bundle),
                };
                if bundle.is_none()
                    && remote_bundle.is_none()
                    && matches!(
                        backend,
                        Backend::Libvirt
                            | Backend::QemuMicrovm
                            | Backend::CloudHypervisor
                            | Backend::Attach
                            | Backend::QemuMcu
                    )
                {
                    return Err(ZonePlanError::MissingBundle(device.id.clone(), backend));
                }

                // Two plans for one node would share a netns and a `runtime_name`: the second
                // port fails on `eth0` in a container and is silently absent from a microVM.
                if let Some(first) = plans.iter().find(|p| p.node_id == device.id) {
                    return Err(ZonePlanError::MultiHomed {
                        device: device.id.clone(),
                        first: first.slice().unwrap_or_default().to_string(),
                        second: ep.slice.clone().unwrap_or_default(),
                    });
                }

                plans.push(NodePlan {
                    zone_id: device.zone.clone().unwrap_or_else(|| device.id.clone()),
                    node_id: device.id.clone(),
                    instance: gateway.instance,
                    role: device.role,
                    backend,
                    ethernet: Some(EthernetPort {
                        endpoint: ep.name.clone(),
                        peer: ep.peer.clone(),
                        kind: ep.kind,
                        vlan: ep.vlan,
                        slice: ep.slice.clone(),
                        ip_cidr: endpoint.ip_cidr.clone(),
                        extra_cidrs: endpoint.extra_cidrs.clone(),
                    }),
                    bundle,
                    remote_bundle,
                    module,
                    image,
                    run,
                    can: crate::can::attachments(entity, device, gateway.instance),
                    pinned_cpus: device.pinned_cpus.clone(),
                    qemu: device.qemu,
                });
            }
            plans.extend(can_only_node(entity, device, gateway.instance, &plans)?);
        }
    }
    // Every gateway endpoint must have found a node: an endpoint with nothing to attach would
    // leave a bridge port dangling, shaped and counted but connected to nothing.
    let ports = plans.iter().filter(|p| p.ethernet.is_some()).count();
    if ports != gateway.endpoints.len() {
        return Err(ZonePlanError::EndpointMismatch {
            gateway: gateway.endpoints.len(),
            zones: ports,
        });
    }
    if let Some(collision) = crate::can::name_collision(exp, gateway.instance) {
        return Err(collision.into());
    }
    Ok(plans)
}

/// A container device's OCI payload and how it starts, or neither when it runs host processes.
fn container_payload(
    entity: &crate::model::Entity,
    device: &crate::model::Device,
) -> Result<(Option<String>, crate::model::PartRun), ZonePlanError> {
    let images: Vec<&crate::model::Part> = entity
        .functions_on(&device.id)
        .filter_map(|f| f.part.as_ref())
        .filter(|part| part.is_oci_payload())
        .collect();
    match images.as_slice() {
        [] => Ok((None, crate::model::PartRun::default())),
        [part] => Ok((Some(part.image_ref()), part.run.clone())),
        many => Err(ZonePlanError::AmbiguousImage {
            device: device.id.clone(),
            count: many.len(),
        }),
    }
}

/// The node of a device that has a CAN bus and no gateway port: an ECU behind a zone controller.
/// `None` for a device with no bus, or one already planned from its slice link. The model refuses
/// a bus on any backend but `container`, so no other is planned here.
fn can_only_node(
    entity: &crate::model::Entity,
    device: &crate::model::Device,
    instance: crate::instance::Instance,
    planned: &[NodePlan],
) -> Result<Option<NodePlan>, ZonePlanError> {
    let can = crate::can::attachments(entity, device, instance);
    if can.is_empty() || planned.iter().any(|p| p.node_id == device.id) {
        return Ok(None);
    }
    let (image, run) = container_payload(entity, device)?;
    Ok(Some(NodePlan {
        zone_id: device.zone.clone().unwrap_or_else(|| device.id.clone()),
        node_id: device.id.clone(),
        instance,
        role: device.role,
        backend: Backend::Container,
        ethernet: None,
        can,
        bundle: None,
        module: None,
        remote_bundle: None,
        image,
        run,
        pinned_cpus: device.pinned_cpus.clone(),
        qemu: device.qemu,
    }))
}

/// Local bundle directories the plan will boot that are not on disk (or lack `vmlinuz`, or both
/// `initrd.img` and a root disk), resolved the same way [`plan_nodes_from_model`] resolves them. Lets a caller
/// refuse *before* provisioning anything: a bundle built from a local recipe embeds the host
/// kernel, so it is per-host and a fresh clone never has one.
/// The one module a `wasm-capsule` device runs.
fn capsule_module<'a>(
    entity: &'a crate::model::Entity,
    device: &'a crate::model::Device,
) -> Result<&'a crate::model::Part, ZonePlanError> {
    let modules: Vec<&crate::model::Part> = entity
        .functions_on(&device.id)
        .filter_map(|f| f.part.as_ref())
        .filter(|part| part.kind == crate::model::PartKind::Wasm)
        .collect();
    match modules.as_slice() {
        [] => Err(ZonePlanError::MissingModule {
            device: device.id.clone(),
        }),
        [part] => Ok(part),
        many => Err(ZonePlanError::AmbiguousModule {
            device: device.id.clone(),
            count: many.len(),
        }),
    }
}

fn local_path(reference: &str, workspace_dir: &Path) -> PathBuf {
    let p = Path::new(reference);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_dir.join(p)
    }
}

/// Every local capsule module the workspace names that is not on this host.
pub fn missing_local_modules(exp: &crate::model::Experiment, workspace_dir: &Path) -> Vec<PathBuf> {
    let mut missing: Vec<PathBuf> = Vec::new();
    for entity in &exp.entities {
        for device in entity.devices.values() {
            for part in entity
                .functions_on(&device.id)
                .filter_map(|f| f.part.as_ref())
                .filter(|p| p.kind == crate::model::PartKind::Wasm && p.local)
            {
                let path = local_path(&part.reference, workspace_dir);
                if !path.is_file() && !missing.contains(&path) {
                    missing.push(path);
                }
            }
        }
    }
    missing
}

pub fn missing_local_bundles(exp: &crate::model::Experiment, workspace_dir: &Path) -> Vec<PathBuf> {
    let mut missing: Vec<PathBuf> = Vec::new();
    for entity in &exp.entities {
        for device in entity.devices.values() {
            for part in entity
                .functions_on(&device.id)
                .filter_map(|f| f.part.as_ref())
                .filter(|p| {
                    matches!(
                        p.kind,
                        crate::model::PartKind::Bundle | crate::model::PartKind::Attach
                    ) && p.local
                })
            {
                let p = Path::new(&part.reference);
                let dir = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    workspace_dir.join(p)
                };
                // A guest bundle is a kernel and an initramfs or a root disk, an MCU bundle its
                // firmware, and an attach part its adapter.
                let complete = match (part.kind, device.backend) {
                    (crate::model::PartKind::Attach, _) => dir.join("attach.yaml").exists(),
                    (_, Some(Backend::QemuMcu)) => dir.join(super::qemu_mcu::FIRMWARE).exists(),
                    _ => {
                        dir.join("vmlinuz").exists()
                            && (dir.join("initrd.img").exists()
                                || dir.join(super::backend::ROOT_DISK).exists())
                    }
                };
                if !complete && !missing.contains(&dir) {
                    missing.push(dir);
                }
            }
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    const WS: &str = r#"
kind: experiment
id: exp-z
vehicles: [veh]
baseline: bl
network:
  slices:
    - { id: adas, mode: vlan, vlan: 101, qos: { min_rate_mbps: 100, max_rate_mbps: 200, priority: 1 } }
---
kind: vehicle
id: veh
zones: { front-left: {} }
devices:
  node-a: { role: ecu, zone: front-left, backend: qemu-microvm }
  node-b: { role: ecu, zone: front-left, backend: container }
functions:
  fn-a: { deployed_on: node-a }
  fn-b: { deployed_on: node-b }
links:
  - { id: la, endpoints: [{ node: node-a, port: eth0, ip: 10.101.0.2/24 }], slice: adas }
  - { id: lb, endpoints: [{ node: node-b, port: eth0, ip: 10.101.0.3/24 }], slice: adas }
---
kind: baseline
id: bl
parts:
  - { ref: ./images/linux-probe/bundle, kind: bundle, target_ids: fn-a }
  - { ref: 'local/vxprobe:host-process', target_ids: fn-b }
"#;

    fn plans(ws: &str) -> Vec<NodePlan> {
        let model = crate::model::load_yaml(ws).expect("valid test workspace");
        let gw = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        plan_nodes_from_model(&model, &gw, Path::new("/manifests")).unwrap()
    }

    #[test]
    fn guest_macs_are_unique_stable_and_locally_administered() {
        let p = plans(WS);
        let (a, b) = (p[0].guest_mac(), p[1].guest_mac());
        assert_ne!(a, b, "two nodes must not share a MAC");
        assert_eq!(
            a,
            plans(WS)[0].guest_mac(),
            "the MAC is stable across plans"
        );
        for m in [&a, &b] {
            assert_eq!(m.len(), 17);
            let first = u8::from_str_radix(&m[..2], 16).unwrap();
            assert_eq!(first & 0b11, 0b10, "locally administered unicast: {m}");
        }
        assert_ne!(a, "52:54:00:12:34:56");
    }

    #[test]
    fn joins_nodes_with_gateway_endpoints() {
        let plans = plans(WS);
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].node_id, "node-a");
        assert_eq!(plans[0].backend, Backend::QemuMicrovm);
        assert_eq!(plans[0].port().kind, EndpointKind::Tap);
        assert_eq!(plans[0].port().endpoint, "vz0-node-a");
        assert_eq!(
            plans[0].bundle.as_deref(),
            Some(Path::new("/manifests/./images/linux-probe/bundle"))
        );
        assert_eq!(plans[0].ip_cidr(), Some("10.101.0.2/24"));
        assert_eq!(plans[1].backend, Backend::Container);
        assert_eq!(plans[1].port().kind, EndpointKind::Veth);
        assert_eq!(plans[1].port().peer, "vp0-node-b");
        assert_eq!(plans[1].runtime_name(), "vx0-node-b");
        // Both devices in this fixture are `role: ecu` — the role a plan reports is not
        // guessed or defaulted, it comes straight from the device declaration.
        assert_eq!(plans[0].role, crate::model::DeviceRole::Ecu);
        assert_eq!(plans[1].role, crate::model::DeviceRole::Ecu);
    }

    /// `ComputeService` and `ZoneService` share this one plan; role is what tells a compute
    /// node apart from a zone-controller/ECU one when a caller needs to filter by it (both
    /// device kinds join the same gateway plan identically, so nothing else here would).
    #[test]
    fn a_mix_of_roles_is_reported_faithfully() {
        let ws = WS.replace(
            "  node-a: { role: ecu, zone: front-left, backend: qemu-microvm }",
            "  node-a: { role: hpc, zone: front-left, backend: qemu-microvm }",
        );
        let plans = plans(&ws);
        assert_eq!(plans[0].role, crate::model::DeviceRole::Hpc);
        assert_eq!(plans[1].role, crate::model::DeviceRole::Ecu);
    }

    /// A VM with nothing deployed on it has no bundle to boot. Reported as such rather than
    /// booted empty — `MissingBundle` is what a mis-wired H3 arm looks like from here.
    #[test]
    fn a_vm_backend_with_nothing_to_boot_is_rejected() {
        let ws = WS
            .replace("  fn-b: { deployed_on: node-b }\n", "")
            .replace(
                "  - { ref: 'local/vxprobe:host-process', target_ids: fn-b }\n",
                "",
            )
            .replace(
                "  node-b: { role: ecu, zone: front-left, backend: container }",
                "  node-b: { role: ecu, zone: front-left, backend: qemu-microvm }",
            );
        let model = crate::model::load_yaml(&ws).expect("valid test workspace");
        let gw = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        assert!(matches!(
            plan_nodes_from_model(&model, &gw, Path::new("/x")),
            Err(ZonePlanError::MissingBundle(id, _)) if id == "node-b"
        ));
    }

    /// Two bootable parts on one device is not a plan a hypervisor can execute, and choosing
    /// one silently would boot half the arm.
    #[test]
    fn a_device_hosting_two_bundles_is_refused() {
        let ws = WS
            .replace(
                "  fn-b: { deployed_on: node-b }",
                "  fn-b: { deployed_on: node-b }\n  fn-a2: { deployed_on: node-a }",
            )
            .replace(
                "  - { ref: 'local/vxprobe:host-process', target_ids: fn-b }",
                "  - { ref: 'local/vxprobe:host-process', target_ids: fn-b }\n  - { ref: ./other, kind: bundle, target_ids: fn-a2 }",
            );
        let model = crate::model::load_yaml(&ws).expect("valid test workspace");
        let gw = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        assert!(matches!(
            plan_nodes_from_model(&model, &gw, Path::new("/x")),
            Err(ZonePlanError::AmbiguousBundle { device, count: 2 }) if device == "node-a"
        ));
    }

    /// A published ref (not `./`, `/`, or `local/`) with no digest never reaches here at all —
    /// `workspace::tests::published_refs_must_be_pinned_and_local_ones_need_not_be` already
    /// covers that rejection at the actual system boundary (`load_yaml`'s workspace
    /// validation, before an `Experiment`/`Part` can exist). Not re-tested at this layer.
    ///
    /// A published, digest-pinned bundle resolves to `remote_bundle` (intent), not `bundle` —
    /// planning never fetches; `zones::node_up` is where that reference+digest actually turns
    /// into bytes on disk, immediately before boot.
    #[test]
    fn a_published_bundle_with_a_digest_resolves_to_remote_bundle() {
        let ws = WS.replace(
            "  - { ref: ./images/linux-probe/bundle, kind: bundle, target_ids: fn-a }",
            "  - { ref: ghcr.io/vxedge/parts/zone/aaos/os/example, kind: bundle, \
                 digest: 'sha256:1111111111111111111111111111111111111111111111111111111111111111', \
                 target_ids: fn-a }",
        );
        let plans = plans(&ws);
        assert_eq!(plans[0].bundle, None);
        assert_eq!(
            plans[0].remote_bundle,
            Some((
                "ghcr.io/vxedge/parts/zone/aaos/os/example".to_string(),
                "sha256:1111111111111111111111111111111111111111111111111111111111111111"
                    .to_string()
            ))
        );
    }

    /// The default every shipped workspace relies on: a `local/…` container part keeps the node
    /// a bare named netns, so nothing about how the runner reaches it changes.
    #[test]
    fn a_host_process_part_plans_no_image() {
        assert_eq!(plans(WS)[1].image, None);
    }

    #[test]
    fn a_published_container_part_plans_a_digest_pinned_image() {
        let ws = WS.replace(
            "  - { ref: 'local/vxprobe:host-process', target_ids: fn-b }",
            "  - { ref: ghcr.io/vxedge/parts/zone/linux/app/probe, kind: container, \
                 digest: 'sha256:2222222222222222222222222222222222222222222222222222222222222222', \
                 target_ids: fn-b }",
        );
        assert_eq!(
            plans(&ws)[1].image.as_deref(),
            Some(
                "ghcr.io/vxedge/parts/zone/linux/app/probe@sha256:\
                 2222222222222222222222222222222222222222222222222222222222222222"
            )
        );
    }

    #[test]
    fn a_localhost_container_part_plans_its_tag_unpinned() {
        let ws = WS.replace(
            "  - { ref: 'local/vxprobe:host-process', target_ids: fn-b }",
            "  - { ref: localhost/vxedge/probe:1, target_ids: fn-b }",
        );
        assert_eq!(
            plans(&ws)[1].image.as_deref(),
            Some("localhost/vxedge/probe:1")
        );
    }

    #[test]
    fn a_device_on_two_slices_is_refused_by_name() {
        let ws = WS
            .replace(
                "    - { id: adas, mode: vlan, vlan: 101,",
                "    - { id: info, mode: vlan, vlan: 102 }\n    - { id: adas, mode: vlan, vlan: 101,",
            )
            .replace(
                "  - { id: lb, endpoints: [{ node: node-b, port: eth0, ip: 10.101.0.3/24 }], slice: adas }",
                "  - { id: lb, endpoints: [{ node: node-b, port: eth0, ip: 10.101.0.3/24 }], slice: adas }\n  \
                 - { id: lc, endpoints: [{ node: node-b, port: eth1, ip: 10.102.0.3/24 }], slice: info }",
            );
        let model = crate::model::load_yaml(&ws).expect("valid test workspace");
        let gw = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        assert!(matches!(
            plan_nodes_from_model(&model, &gw, Path::new("/x")),
            Err(ZonePlanError::MultiHomed { device, .. }) if device == "node-b"
        ));
    }

    /// One payload per node, like one bundle per VM: picking one of two would run half the arm.
    #[test]
    fn a_container_device_hosting_two_published_images_is_refused() {
        let pinned = |name: &str, d: char| {
            format!(
                "  - {{ ref: ghcr.io/vxedge/parts/zone/linux/app/{name}, kind: container, \
                 digest: 'sha256:{}', target_ids: fn-{name} }}",
                d.to_string().repeat(64)
            )
        };
        let ws = WS
            .replace(
                "  fn-b: { deployed_on: node-b }",
                "  fn-b: { deployed_on: node-b }\n  fn-c: { deployed_on: node-b }",
            )
            .replace(
                "  - { ref: 'local/vxprobe:host-process', target_ids: fn-b }",
                &format!("{}\n{}", pinned("b", '3'), pinned("c", '4')),
            );
        let model = crate::model::load_yaml(&ws).expect("valid test workspace");
        let gw = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        assert!(matches!(
            plan_nodes_from_model(&model, &gw, Path::new("/x")),
            Err(ZonePlanError::AmbiguousImage { device, count: 2 }) if device == "node-b"
        ));
    }

    const CAPSULE_WS: &str = r#"
kind: experiment
id: exp
vehicles: [veh]
baseline: bl
network:
  slices:
    - { id: adas, mode: vlan, vlan: 101 }
---
kind: vehicle
id: veh
devices:
  sensor-01: { role: sensor, backend: wasm-capsule }
functions:
  f: { deployed_on: sensor-01 }
links:
  - { id: l1, endpoints: [sensor-01:eth0], slice: adas }
---
kind: baseline
id: bl
parts:
  - PART
"#;

    fn capsule_plan(part: &str) -> Result<NodePlan, ZonePlanError> {
        let model = crate::model::load_yaml(&CAPSULE_WS.replace("PART", part)).unwrap();
        let gateway = GatewayPlan::from_model(&model, crate::instance::Instance::FIRST).unwrap();
        plan_nodes_from_model(&model, &gateway, Path::new("/ws")).map(|mut p| p.remove(0))
    }

    #[test]
    fn a_local_module_resolves_against_the_workspace() {
        let node = capsule_plan("{ ref: ./parts/s.wasm, kind: wasm, target_ids: f }").unwrap();
        assert_eq!(node.module, Some(PathBuf::from("/ws/./parts/s.wasm")));
        assert_eq!(node.remote_bundle, None);
    }

    #[test]
    fn a_published_module_is_left_for_node_up_to_fetch() {
        let digest = format!("sha256:{}", "a".repeat(64));
        let node = capsule_plan(&format!(
            "{{ ref: ghcr.io/vxedge/parts/zone/wasm/app/c, digest: '{digest}', kind: wasm, \
             target_ids: f }}"
        ))
        .unwrap();
        assert_eq!(node.module, None);
        assert_eq!(
            node.remote_bundle,
            Some(("ghcr.io/vxedge/parts/zone/wasm/app/c".to_string(), digest))
        );
    }

    #[test]
    fn missing_local_bundles_reports_an_unbuilt_bundle_and_skips_a_complete_one() {
        let model = crate::model::load_yaml(WS).expect("valid test workspace");
        let dir =
            std::env::temp_dir().join(format!("vxedge-missing-bundle-{}", std::process::id()));
        let bundle = dir.join("images/linux-probe/bundle");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            missing_local_bundles(&model, &dir),
            vec![dir.join("./images/linux-probe/bundle")]
        );
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("vmlinuz"), b"k").unwrap();
        assert_eq!(
            missing_local_bundles(&model, &dir).len(),
            1,
            "initrd.img still absent"
        );
        std::fs::write(bundle.join("initrd.img"), b"i").unwrap();
        assert!(missing_local_bundles(&model, &dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
