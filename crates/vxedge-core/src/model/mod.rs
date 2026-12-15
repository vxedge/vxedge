//! The vxedge domain model — the in-code single source of truth the planners consume.
//!
//! It replaced the §6.1 experiment manifest as the planners' input, and §6.1 was rejected
//! rather than demoted (deleted 2026-07-31): it had no interaction layer, so a workspace's
//! messaging topology could be modelled and validated but never executed, and no amount of
//! lowering fixes a concept the target schema does not have.
//!
//! # The ontology, and what it fixes
//!
//! Both retired schemas grouped devices by what they *are* and called one group "zones" —
//! §6.1 through a `ZoneRole` enum, §6.0's first draft through a `composition:` block — but
//! **a zone is a place, not a device**. The same conflation, one level apart. Here the two are
//! separate, and the schema follows:
//!
//! - [`Zone`] — a *region* of the entity. Front-left, cabin, nacelle-2, an ATA zone. A named
//!   region rather than an enum, which is what lets a non-road entity have zones at all.
//! - [`Device`] — a physical or virtual unit *located in* a zone, carrying a [`DeviceRole`].
//! - [`Function`] — the unit of behaviour, deployed *onto* a device. AUTOSAR calls this a
//!   software component; the separation of function from the ECU it runs on is the whole point
//!   of the Virtual Function Bus, and it is what makes a [`Channel`] expressible.
//! - [`Part`] — the loadable that implements a function (vxparts, addressed by VXPN).
//!
//! # Link versus channel
//!
//! The distinction is load-bearing and has two strong precedents.
//!
//! - A [`Link`] is **structural connectivity**: a path bytes can physically take. A wire, a VLAN
//!   trunk, a CAN bus, a 5G bearer. `ARCHITECTURE.md` §7 states it directly — the manifest's
//!   links section *is* the wiring harness. That matters beyond bookkeeping: zonal E/E is
//!   justified by harness reduction, so a model that cannot express harness cannot express the
//!   main claimed benefit of the architecture under study.
//! - A [`Channel`] is a **logical information flow** between functions: a DDS topic, a SOME/IP
//!   service, a CAN frame id. It rides one or more links via `carried_by`.
//!
//! AUTOSAR's VFB is deliberately deployment-independent, with a separate step mapping it onto
//! communication clusters — channel : link :: VFB : comm-cluster. ARINC 664's virtual links are
//! the same idea in avionics, and are the reason this generalises off-road.
//!
//! Binding the two is what makes latency **attributable per topic per slice** rather than only
//! per link, which is the measurement H1 and H2 actually need.
//!
//! # Deliberately not serde types
//!
//! Nothing here derives `Deserialize`. §6.0's YAML is shaped for a human editing a file;
//! the model is shaped for the planners. Keeping them separate means each can change for its own
//! reasons — the mistake §6.1 made was being both at once.

use std::collections::BTreeMap;

pub mod build;

pub use build::{
    LoadError, ModelError, build, load_dir, load_vehicle_yaml, load_workspace_yaml, load_yaml,
    synthesize_vehicle_workspace,
};

/// A software-defined mobility entity. A car today; the class axis is what keeps an eVTOL,
/// vessel or aircraft expressible without re-deriving the model.
#[derive(Debug, Clone)]
pub struct Entity {
    pub id: String,
    pub class: EntityClass,
    /// Free-form within a class (`car`, `truck`, `quadrotor`, …). Not an enum: the taxonomy
    /// lives in `vxparts/schema/taxonomy.yaml`, and duplicating it here would create a second
    /// place to edit that can silently disagree.
    pub subtype: Option<String>,
    pub zones: BTreeMap<String, Zone>,
    /// Devices, keyed by id. Map order is the only order there is, and nothing is derived from
    /// it: interface names come from the device id ([`crate::gateway::ifnames`]), and the
    /// gateway and zone plans join on that name rather than on position.
    ///
    /// That was not always true. Endpoints used to be numbered positionally (`vz0`, `vz1`, …),
    /// which made declaration order load-bearing and the two schemas irreconcilable: exp-002
    /// declares its arms `cont, microvm, libvirt` and sorts to `cont, libvirt, microvm`, so the
    /// H3 arms swapped interfaces between the two paths and the campaign would have measured
    /// libvirt while reporting microvm. An explicit `device_order` carried through the model to
    /// contain that; deriving names from ids removed the need for it entirely.
    pub devices: BTreeMap<String, Device>,
    pub functions: BTreeMap<String, Function>,
    pub links: Vec<Link>,
    /// What joins its buses to Ethernet, by id.
    pub gateways: BTreeMap<String, crate::can::CanGateway>,
    pub channels: Vec<Channel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityClass {
    Road,
    Air,
    Marine,
    Rail,
    /// Anything the taxonomy grows later. Kept open so a new class is a data change rather than
    /// a code change — the same reason `subtype` is a string.
    Other(String),
}

/// A region of the entity. Deliberately *not* an enum of `front-left`/`rear-right`: those are
/// road-vehicle conventions, and hard-coding them is exactly what would block the mobility
/// entities this model is meant to reach.
#[derive(Debug, Clone)]
pub struct Zone {
    pub id: String,
    pub name: Option<String>,
    /// Optional pointer into an external zoning standard (an ATA zone number, a compartment
    /// designation). Carried, never interpreted.
    pub reference: Option<String>,
}

/// A physical or virtual unit located in a zone.
#[derive(Debug, Clone)]
pub struct Device {
    pub id: String,
    pub role: DeviceRole,
    /// Which [`Zone`] it sits in. Optional because a gateway or central computer is often
    /// modelled as belonging to the entity rather than to any one region.
    pub zone: Option<String>,
    pub resources: Option<Resources>,
    /// How the device is realised in the testbed — container, microvm, full VM. This is H3's
    /// experimental variable, and it belongs on the device rather than on the part precisely so
    /// an arm can vary it while holding the software identical.
    pub backend: Option<Backend>,
    /// Signal bindings for sensors and actuators (`ARCHITECTURE.md` §6.0.1): a VSS path, and a
    /// DBC for CAN-attached devices.
    pub signals: Vec<SignalBinding>,
    /// CPUs this device's runtime is pinned to. A determinism control, not an allocation —
    /// which is why it sits here rather than in [`Resources`].
    pub pinned_cpus: Vec<u32>,
    /// The `qemu:` block of a `qemu-microvm` device: the machine, the NIC's virtio transport and
    /// vhost. Absent, it is the default microVM.
    pub qemu: QemuOptions,
}

/// How a `qemu-microvm` device's QEMU is built, for an arm that decomposes the VM's cost one
/// factor at a time. The default is the microVM: `microvm` without ACPI, a virtio-mmio NIC, no
/// vhost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QemuOptions {
    pub machine: QemuMachine,
    pub transport: VirtioTransport,
    /// The NIC's data path runs in the host kernel (`vhost-net`) rather than in QEMU.
    pub vhost: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QemuMachine {
    /// QEMU's `microvm`: no PCI bus unless the transport asks for one.
    #[default]
    Microvm,
    /// QEMU's `q35`: a PC with ACPI and a PCIe bus.
    Q35,
}

impl QemuMachine {
    pub fn as_str(self) -> &'static str {
        match self {
            QemuMachine::Microvm => "microvm",
            QemuMachine::Q35 => "q35",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VirtioTransport {
    /// `virtio-net-device` on a virtio-mmio slot.
    #[default]
    Mmio,
    /// `virtio-net-pci` on the machine's PCI bus.
    Pci,
}

impl VirtioTransport {
    pub fn as_str(self) -> &'static str {
        match self {
            VirtioTransport::Mmio => "mmio",
            VirtioTransport::Pci => "pci",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceRole {
    /// Aggregates a zone's sensors/actuators onto the backbone — the role that makes the
    /// architecture zonal rather than domain-oriented.
    ZoneController,
    /// Central high-performance compute (the AD/cockpit/motion computer).
    Hpc,
    /// Uplink into vxgateway; the vehicle's edge.
    Gateway,
    /// A conventional single-function ECU.
    Ecu,
    Sensor,
    Actuator,
    /// A pure forwarding element (backbone switch).
    Switch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Container,
    QemuMicrovm,
    Libvirt,
    CloudHypervisor,
    WasmCapsule,
    /// A guest that brings its own host stack: vxedge runs the part's adapter and adopts the
    /// network interface the platform creates (ARCHITECTURE.md §9).
    Attach,
    /// Microcontroller firmware on an emulated board: QEMU's `mps2-an385` (Cortex-M3) under TCG,
    /// with the command line passed through semihosting (ARCHITECTURE.md §9).
    QemuMcu,
}

impl Backend {
    pub const ALL: [Backend; 7] = [
        Self::Container,
        Self::QemuMicrovm,
        Self::Libvirt,
        Self::CloudHypervisor,
        Self::WasmCapsule,
        Self::Attach,
        Self::QemuMcu,
    ];

    /// The name a manifest uses: the one table every reader of a backend name goes through.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::QemuMicrovm => "qemu-microvm",
            Self::Libvirt => "libvirt",
            Self::CloudHypervisor => "cloud-hypervisor",
            Self::WasmCapsule => "wasm-capsule",
            Self::Attach => "attach",
            Self::QemuMcu => "qemu-mcu",
        }
    }
}

impl std::str::FromStr for Backend {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        Self::ALL.into_iter().find(|b| b.as_str() == s).ok_or(())
    }
}

/// What a device is *allocated*. Distinct from a part's `requires`, which is what the software
/// *needs* — validating one against the other is what catches an under-provisioned host before
/// a run rather than during one.
#[derive(Debug, Clone, Default)]
pub struct Resources {
    pub cpu: Option<u32>,
    pub memory_gb: Option<u32>,
    pub gpu: Option<String>,
}

/// A sensor's or actuator's signal identity.
#[derive(Debug, Clone)]
pub struct SignalBinding {
    pub id: String,
    /// COVESA VSS path, the signal plane's vocabulary (`Vehicle.Camera.FL`).
    pub vss: Option<String>,
    /// CAN frame definitions for restbus simulation.
    pub dbc: Option<String>,
}

/// The unit of behaviour, deployed onto a device.
///
/// Separating this from [`Device`] is what makes [`Channel`] endpoints meaningful: a topic flows
/// between *functions*, and which devices those happen to sit on is a deployment decision that a
/// study should be able to vary without rewriting the interaction topology.
#[derive(Debug, Clone)]
pub struct Function {
    pub id: String,
    pub deployed_on: String,
    pub part: Option<Part>,
    /// Automotive safety integrity level, when declared. Carried so freedom-from-interference
    /// experiments (exp-004) have somewhere to state the property under test.
    pub asil: Option<Asil>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asil {
    Qm,
    A,
    B,
    C,
    D,
}

/// A loadable, addressed either locally or by a digest-pinned registry reference.
#[derive(Debug, Clone)]
pub struct Part {
    pub reference: String,
    /// Whether the reference names a bootable bundle or a container image.
    ///
    /// §6.1 carried this as `image.kind`, and dropping it lost a real check: a VM backend
    /// pointed at a container image has no bundle to boot, which `plan_nodes` refused and the
    /// first model port silently accepted.
    pub kind: PartKind,
    pub digest: Option<String>,
    /// `local/…`, `localhost/…`, a relative path, or an absolute path — none of which name a
    /// registry artifact, so none of which can be digest-pinned.
    pub local: bool,
    /// How the part starts when a `container` device runs it as its payload. Empty when the
    /// baseline entry has no `run`, which starts the image on its own defaults.
    pub run: PartRun,
}

/// `run` on a baseline part (`ARCHITECTURE.md` §6.0.2), validated: `cap_add` holds only what
/// [`crate::workspace::RUN_CAPABILITIES`] allows, and the part is a container device's payload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartRun {
    /// Replaces the image's `CMD`; the image's `ENTRYPOINT` is kept. Empty keeps the `CMD` too.
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cap_add: Vec<String>,
}

impl PartRun {
    pub fn is_empty(&self) -> bool {
        self.args.is_empty() && self.env.is_empty() && self.cap_add.is_empty()
    }
}

/// One thing running in a device's container group beside its payload.
#[derive(Debug, Clone, Copy)]
pub struct Placement<'a> {
    pub id: &'a str,
    pub image: &'a crate::services::Image,
    pub on: &'a str,
}

impl Part {
    /// Whether a `container` device runs this part as its OCI payload: a published image, or a
    /// `localhost/` one from this host's Podman store. A `local/…` part names a host process
    /// the experiment runner starts itself, and a bare path names nothing Podman can run.
    pub fn is_oci_payload(&self) -> bool {
        self.kind == PartKind::Container
            && (!self.local || self.reference.starts_with("localhost/"))
    }

    /// The reference to hand Podman: digest-pinned whenever the part has a digest.
    pub fn image_ref(&self) -> String {
        match &self.digest {
            Some(digest) => format!("{}@{digest}", self.reference),
            None => self.reference.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    /// A container image; nothing to resolve on disk.
    Container,
    /// A guest bundle directory (kernel + initramfs) a VM backend boots.
    Bundle,
    /// A WebAssembly component file the `wasm-capsule` backend runs.
    Wasm,
    /// An adapter directory (`attach.yaml`) the `attach` backend runs.
    Attach,
}

/// Structural connectivity: the harness.
#[derive(Debug, Clone)]
pub struct Link {
    pub id: String,
    pub endpoints: Vec<Endpoint>,
    pub kind: LinkKind,
    /// The network slice this link's traffic belongs to, when it crosses vxgateway.
    pub slice: Option<String>,
    pub harness: Option<Harness>,
    /// PHY characteristics to emulate on this segment. `None` is an unimpaired virtual wire.
    pub impairments: Option<Impairment>,
    /// The bus's message file, on a [`LinkKind::Can`] link.
    pub dbc: Option<String>,
}

/// What crossing a harness segment costs a packet — the emulated half of [`Harness`], which
/// describes the same wire declaratively.
///
/// Rendered as tc netem on the segment's access port (`gateway::provision`). Every value is
/// **per traversal, per direction**: `delay_us` is one-way, so a round trip pays it twice.
///
/// Loss is carried in parts per million rather than as the author's percentage so the whole plan
/// stays exactly comparable — a desired-state type is diffed against itself on every re-apply,
/// and a float in it would make "same plan?" a question about rounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Impairment {
    pub rate_mbps: Option<u32>,
    pub delay_us: Option<u32>,
    /// Delay variation. Meaningless without `delay_us`, and rejected there rather than here.
    pub jitter_us: Option<u32>,
    /// Loss in parts per million: 10 000 ppm is 1%.
    pub loss_ppm: Option<u32>,
}

/// Parts per million in one percent — the scale [`Impairment::loss_ppm`] is expressed on.
pub const PPM_PER_PERCENT: f64 = 10_000.0;

impl Impairment {
    /// True when nothing is actually impaired, so a caller can skip the netem entirely.
    pub fn is_empty(&self) -> bool {
        self.rate_mbps.is_none()
            && self.delay_us.is_none()
            && self.jitter_us.is_none()
            && self.loss_ppm.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkKind {
    Ethernet,
    VlanTrunk,
    Can,
    Vxlan,
    Wireguard,
    Direct,
}

/// Physical characteristics of a harness segment.
///
/// Not decoration: zonal architectures are justified by harness reduction, and §7 already makes
/// harness topology manifest data so it can be an experimental variable. Without these fields
/// the model cannot express the dependent variable of the zonal-versus-domain comparison.
#[derive(Debug, Clone, Default)]
pub struct Harness {
    /// `100BASE-T1`, `1000BASE-T1`, `CAN-FD`, …
    pub medium: Option<String>,
    pub length_m: Option<f64>,
    pub weight_g: Option<f64>,
}

/// One end of a link or channel: a device (or function) and an optional port.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Endpoint {
    pub node: String,
    pub port: Option<String>,
    /// Address (CIDR) the zone backend configures on this attachment. Only meaningful on a
    /// link; a channel endpoint leaves it unset.
    ///
    /// It belongs to the *attachment* rather than to the device, which is why it sits here: a
    /// device on two slices has two addresses, and §6.1 put `ip` on the iface for the same
    /// reason. §6.0 spells it in the object endpoint form
    /// (`{ node: n, port: eth0, ip: 10.101.0.11/24 }`); the bare `n:eth0` string stays right
    /// whenever no fixed address is needed, which is most of the time — a pinned address is
    /// deployment policy, and a vehicle that pins none stays reusable across experiments.
    pub ip_cidr: Option<String>,
    /// Further addresses on the same attachment, after `ip_cidr`: a container device carries
    /// them all, as a multi-homed ECU does; a VM guest is given `ip_cidr` only.
    pub extra_cidrs: Vec<String>,
    /// For an `attach` device: the existing host interface the gateway adopts as this port,
    /// instead of creating one (a platform's tap, or a physical NIC).
    pub host_interface: Option<String>,
}

/// A logical information flow between functions.
#[derive(Debug, Clone)]
pub struct Channel {
    pub id: String,
    pub from: Endpoint,
    pub to: Vec<Endpoint>,
    pub protocol: Protocol,
    /// Per-channel QoS, distinct from the *slice's* QoS. A DDS topic has its own deadline and
    /// reliability, and without this there is no way to separate "this topic missed its
    /// deadline" from "the slice was congested" — which is half of what H1 and H2 measure.
    pub qos: Option<ChannelQos>,
    /// The links this channel rides. Validating that the endpoints are actually reachable over
    /// them is what stops per-topic-per-slice attribution resting on an unchecked assertion.
    pub carried_by: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Dds,
    SomeIp,
    Zenoh,
    Can,
    Udp,
    Tcp,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChannelQos {
    pub deadline_ms: Option<u32>,
    pub reliability: Option<Reliability>,
    pub rate_hz: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reliability {
    BestEffort,
    Reliable,
}

/// A network partition under test.
#[derive(Debug, Clone)]
pub struct Slice {
    pub id: String,
    pub mode: SliceMode,
    pub vlan: Option<u16>,
    pub s_nssai: Option<SNssai>,
    pub qos: Option<SliceQos>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceMode {
    Vlan,
    SNssai,
}

/// A point-to-point tunnel the gateway itself terminates, reaching a *remote* peer (another
/// site's gateway) — distinct from `Slice`/VLANs, which partition the *local* bridge fabric zone
/// nodes attach to. Two kinds under one block (`network.tunnels`), each with only the fields it
/// needs: `wireguard` (`docs/ROADMAP.md` #16, "WireGuard link setup" — §7's "WireGuard (in-kernel)
/// for secure telemetry and OTA transport") is a routed L3 endpoint, never enslaved to the
/// bridge/OVS switch; `vxlan` (§7's "VXLAN for inter-host communication," delivered
/// 2026-08-04) is the opposite shape — it *joins* the bridge as a trunk-like port, extending one
/// or more local slice VLANs' L2 domain across hosts, so two experiments on separate physical
/// hosts can share one slice. The fields that don't apply to a given `kind` are simply absent
/// (`None`/empty), never populated — `build.rs`'s `tunnels_of` is the one place that enforces
/// which fields a given `kind` requires, the same two-layer discipline every other `kind`-
/// discriminated block in this model follows.
///
/// No local key material here, deliberately: a manifest is a versioned document, and a private
/// key does not belong in one. The gateway mints its own WireGuard identity on first `up` (never
/// written to disk, see `provision::apply_tunnel`) and `GatewayStatus` reports the resulting
/// public key back — the peer's public key is the only secret-adjacent value this struct ever
/// carries, and it is public by definition. VXLAN has no key material at all (unencrypted L2
/// extension, same trust model as a physical inter-switch link).
#[derive(Debug, Clone)]
pub struct Tunnel {
    pub id: String,
    pub kind: TunnelKind,
    // WireGuard fields — `Some`/non-empty only when `kind == Wireguard`.
    pub listen_port: Option<u16>,
    /// This side's address on the tunnel interface, CIDR form.
    pub address: Option<String>,
    pub peer_public_key: Option<String>,
    /// Omit when this side only listens and learns the peer's endpoint from its first
    /// authenticated packet — WireGuard's own roaming behavior, the right shape for a
    /// controller reaching a NAT'd site rather than the other way round.
    pub peer_endpoint: Option<String>,
    pub peer_allowed_ips: Vec<String>,
    // VXLAN fields — `Some`/non-empty only when `kind == Vxlan`.
    /// 24-bit VXLAN network identifier (0..=16_777_215).
    pub vni: Option<u32>,
    /// The remote gateway's reachable address — a bare IP, not CIDR: this is the UDP
    /// encapsulation destination (`ip link add type vxlan ... remote <addr>`), not an interface
    /// address.
    pub remote: Option<std::net::IpAddr>,
    /// UDP destination port. Absent means the IANA-assigned VXLAN port, 4789.
    pub dstport: Option<u16>,
    /// Which of this experiment's own `network.slices` this tunnel extends across hosts —
    /// validated the same way a link's `slice:` is (`InvariantError::UndefinedSlice`'s VXLAN
    /// counterpart).
    pub vxlan_slices: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelKind {
    Wireguard,
    Vxlan,
}

/// Opts an experiment into checking its `network.slices` VLAN intent against a real production
/// network OS, alongside — never instead of — the actual measured path (`network.data_plane`).
/// (`docs/ROADMAP.md` #16/#31, schema settled 2026-08-04.)
///
/// Deliberately not named "twin": the whole testbed already is one, so reusing that word for
/// one internal field would describe nothing. What this is: a **check** — boot a real instance
/// of the named NOS, hand it the same VLAN declaration `network.slices` already expresses, and
/// confirm it accepts and reports back exactly that. It never carries measured traffic (§7:
/// SONiC-VS is functional but not timing-representative) and is not part of `experiment up`'s
/// provisioning sequence — a missing or misconfigured block never blocks or changes what an
/// experiment actually measures.
#[derive(Debug, Clone)]
pub struct NosCheck {
    pub kind: NosCheckKind,
    /// One of the pinned image's own, fixed port names — not a name vxedge invents. Validated
    /// in `model::build` against the enumerated, live-confirmed list for the pinned image
    /// (SONiC-VS's default reference platform: 32 names, `Ethernet0`/`Ethernet4`/.../
    /// `Ethernet124`), not a free-form string or a loose pattern — a wrong port name is a
    /// declaration error, caught at `vxedge experiment validate` time, not an uncaught runtime
    /// surprise three stages later.
    pub trunk_port: String,
    /// Override the pinned build this NOS's part resolves to. Required together, never one
    /// without the other (a ref with no digest isn't reproducible — §13 — and a digest with no
    /// ref names nothing); both absent means the default pinned build.
    pub part_ref: Option<String>,
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NosCheckKind {
    SonicVs,
}

impl NosCheckKind {
    /// The image's fixed, live-confirmed port names — see [`NosCheck::trunk_port`]'s own doc
    /// comment for why this is an enumerated list rather than a pattern. `SonicVs`'s default
    /// reference platform (`Force10-S6000` HwSKU) exposes exactly these 32, confirmed by
    /// actually booting it (`vxparts/parts/gw/nos/os/sonic-vs`) — a different pinned image or a
    /// second `NosCheckKind` would need its own confirmed list, not a formula assumed to hold.
    pub fn valid_trunk_ports(self) -> &'static [&'static str] {
        match self {
            NosCheckKind::SonicVs => &[
                "Ethernet0",
                "Ethernet4",
                "Ethernet8",
                "Ethernet12",
                "Ethernet16",
                "Ethernet20",
                "Ethernet24",
                "Ethernet28",
                "Ethernet32",
                "Ethernet36",
                "Ethernet40",
                "Ethernet44",
                "Ethernet48",
                "Ethernet52",
                "Ethernet56",
                "Ethernet60",
                "Ethernet64",
                "Ethernet68",
                "Ethernet72",
                "Ethernet76",
                "Ethernet80",
                "Ethernet84",
                "Ethernet88",
                "Ethernet92",
                "Ethernet96",
                "Ethernet100",
                "Ethernet104",
                "Ethernet108",
                "Ethernet112",
                "Ethernet116",
                "Ethernet120",
                "Ethernet124",
            ],
        }
    }
}

/// Which mechanism renders a [`crate::gateway::GatewayPlan`] onto the host: `gateway::provision`'s
/// `KernelBridge` (the default, and the one every frozen H1/H3/H4 number was measured on) or the
/// OVS variant behind the same plan. A manifest field rather than a daemon flag, matching every
/// other experimental variable in this model — `network.data_plane`, sitting beside
/// `network.slices[].mode`, which is exactly the other place a manifest picks which mechanism
/// implements an otherwise-identical intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataPlaneKind {
    #[default]
    KernelBridge,
    Ovs,
}

/// `network.shaping` (`ARCHITECTURE.md` §6.0.3): an IEEE 802.1Qbv gate schedule on the gateway
/// uplink in place of the HTB tree. Absent means the HTB tree, so every experiment that predates
/// the block plans exactly as before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shaping {
    pub kind: ShapingKind,
    /// One cycle, in order. The cycle is their sum.
    pub windows: Vec<ShapingWindow>,
}

/// The schedule's kind. It names the schedule, not the qdisc that renders it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapingKind {
    GateSchedule,
}

impl ShapingKind {
    /// As a manifest and a run record write it.
    pub fn as_str(self) -> &'static str {
        match self {
            ShapingKind::GateSchedule => "gate-schedule",
        }
    }
}

/// What a run records as its shaping when the experiment declares none: the HTB tree.
pub const HTB_SHAPING: &str = "htb";

/// The traffic class for frames that match no slice, as `open` names it.
pub const DEFAULT_CLASS: &str = "default";

/// An 802.1Q port has 8 traffic classes, and `default` takes one.
pub const MAX_SHAPED_SLICES: usize = 7;

/// The longest window the kernel can time: `taprio` holds an interval in 32-bit nanoseconds.
pub const MAX_WINDOW_US: u64 = u32::MAX as u64 / 1000;

/// One window of the cycle: the classes it opens, for how long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapingWindow {
    pub id: String,
    /// Slice ids, and [`DEFAULT_CLASS`].
    pub open: Vec<String>,
    /// Positive, and at most [`MAX_WINDOW_US`].
    pub duration_us: u32,
}

/// `network.time_sync` (`ARCHITECTURE.md` §6.0.3): the gateway is the grandmaster of an IEEE
/// 802.1AS domain over the followers' access ports. Absent means no time sync, so every
/// experiment that predates the block plans exactly as before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeSync {
    pub kind: TimeSyncKind,
    /// Devices that follow the gateway's clock, in manifest order.
    pub followers: Vec<String>,
}

/// The protocol. It names the standard, not the program that runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeSyncKind {
    /// IEEE 802.1AS, run by linuxptp with software timestamps and free-running followers.
    Gptp,
}

impl TimeSyncKind {
    /// As a manifest and a run record write it.
    pub fn as_str(self) -> &'static str {
        match self {
            TimeSyncKind::Gptp => "gptp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SNssai {
    pub sst: u8,
    pub sd: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SliceQos {
    pub min_rate_mbps: Option<u32>,
    pub max_rate_mbps: Option<u32>,
    pub priority: Option<u8>,
}

/// The whole experiment: what is under test, on which entity, with which software.
#[derive(Debug, Clone)]
pub struct Experiment {
    pub id: String,
    pub entities: Vec<Entity>,
    pub slices: Vec<Slice>,
    pub tunnels: Vec<Tunnel>,
    pub nos_check: Option<NosCheck>,
    /// Aggregate rate of the shared uplink bottleneck, in bits per second.
    ///
    /// This is where slice contention is actually measured, so dropping it silently would change
    /// every number an experiment produces while everything still validated and ran — exp-001
    /// declares 500 mbit and would have planned at the 1000 mbit default.
    pub uplink_bandwidth_bps: Option<u64>,
    /// Which mechanism renders the gateway plan. Absent in the manifest means
    /// `DataPlaneKind::KernelBridge`, so every existing experiment (none of which declares this
    /// field) keeps planning and provisioning byte-for-byte as before.
    pub data_plane: DataPlaneKind,
    /// The uplink's gate schedule (`network.shaping`). `None` keeps the HTB tree.
    pub shaping: Option<Shaping>,
    /// The gPTP domain the gateway runs (`network.time_sync`). `None` runs none.
    pub time_sync: Option<TimeSync>,
    pub traffic: Vec<TrafficProfile>,
    /// What the experiment measures, by node id (`crate::measurements`).
    pub measurements: Vec<crate::measurements::Measurement>,
    /// The functional checks a trial runs (`crate::checks`).
    pub checks: Option<crate::checks::Checks>,
    /// The one device `up` brings up, when the experiment isolates one: the zone and compute
    /// stages start it alone and leave every other device down.
    pub isolate: Option<String>,
    pub method: Method,
    /// Services the experiment runs alongside the vehicle (OTA, telemetry). Typed and validated
    /// at build time rather than re-parsed per use: `ServiceDef::find` used to deserialize the
    /// raw block on every call, so a malformed `services:` surfaced at `svc up` rather than at
    /// validate, once per service instead of once per workspace.
    pub services: BTreeMap<String, crate::services::ServiceDef>,
    /// The vehicle's signal plane, if it declares one. Apart from `services` because it has a
    /// stage of its own; [`Experiment::placements`] is what the two share.
    pub signal_plane: Option<crate::services::SignalPlane>,
    pub telemetry: Telemetry,
    pub results: Results,
}

/// What to collect while the experiment runs.
///
/// Scrape targets live here and nowhere else. `vxtelemetry` reads them from the workspace for
/// the same reason: a second copy in `services.telemetry.config` would be a second place to
/// edit that can silently disagree with the first.
#[derive(Debug, Clone, Default)]
pub struct Telemetry {
    pub scrape_targets: Vec<String>,
    /// Targets that are legitimately absent under some arms — a burst driver's exporter that
    /// only exists while that arm is active. A failed scrape here never counts against
    /// completeness (`ARCHITECTURE.md` §6); exp-003's baseline arm is why the distinction
    /// exists.
    pub optional_scrape_targets: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Results {
    pub artifact_dir: Option<String>,
    pub upload: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Method {
    pub duration_s: Option<u32>,
    pub repetitions: Option<u32>,
    pub warmup_s: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct TrafficProfile {
    pub id: String,
    /// A device id, or a symbolic endpoint (`internet`, `carla`) that names no device.
    pub source: TrafficEndpoint,
    pub target: TrafficEndpoint,
    pub pps: Option<u32>,
    pub bandwidth_mbps: Option<u32>,
    pub payload_bytes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrafficEndpoint {
    Device(String),
    /// The host-side reflector beyond the gateway.
    Internet,
    Simulator(String),
}

impl Entity {
    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.get(id)
    }

    /// Every link touching `device`, with the port it attaches on.
    pub fn links_for<'a>(
        &'a self,
        device: &'a str,
    ) -> impl Iterator<Item = (&'a Link, &'a Endpoint)> {
        self.links.iter().flat_map(move |l| {
            l.endpoints
                .iter()
                .filter(move |e| e.node == device)
                .map(move |e| (l, e))
        })
    }

    /// The functions deployed on `device`, in id order.
    ///
    /// The inverse of [`Entity::host_of`], and not the same as "the function whose id is the
    /// device id": §6.1 named them alike, §6.0 does not, and looking one up by the other's id
    /// silently found nothing — a libvirt arm whose guest bundle hangs off its function then
    /// planned as a VM with no bundle to boot.
    pub fn functions_on<'a>(&'a self, device: &'a str) -> impl Iterator<Item = &'a Function> {
        self.functions
            .values()
            .filter(move |f| f.deployed_on == device)
    }

    /// Which device a function runs on.
    pub fn host_of(&self, function: &str) -> Option<&Device> {
        self.functions
            .get(function)
            .and_then(|f| self.devices.get(&f.deployed_on))
    }
}

/// A violated model invariant.
///
/// The model introduces id spaces §6.0 did not have — zones, devices and functions are now
/// distinct kinds, where §6.0 had one flat "component" namespace. New namespaces mean new ways
/// to collide, and every reference between them is a new way to dangle. Checking that here
/// rather than trusting the builder means a hand-constructed model (a future adapter, a test
/// fixture, an alternative frontend) cannot skip it.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InvariantError {
    #[error(
        "`{name}` is placed twice: a device's container group gives each member one name, so \
         rename the service"
    )]
    PlacedNameTaken { name: String },
    #[error("the signal plane cannot start as declared: {detail}")]
    BadSignalPlane { detail: String },
    #[error(
        "service `{service}` runs `{image}`. A placed service needs `kind: container` and a \
         `localhost/` image or a digest-pinned `<ref>@sha256:…` one."
    )]
    ServiceImageNotRunnable { service: String, image: String },
    #[error("service `{service}` is placed on device `{device}`, which no vehicle declares")]
    ServiceOnUnknownDevice { service: String, device: String },
    #[error(
        "service `{service}` is placed on device `{device}`, which is not `backend: container`. \
         A placed service joins the device's container group, so a VM cannot host one yet."
    )]
    ServiceOnNonContainerDevice { service: String, device: String },
    #[error(
        "service `{service}` is placed on device `{device}`, which runs no container image. \
         Deploy a published or `localhost/` container part on it, so it has a group to join."
    )]
    ServiceOnDeviceWithoutPayload { service: String, device: String },
    #[error(
        "service `{service}` is placed on device `{device}`, which is not attached to any slice, \
         so nothing could reach it"
    )]
    ServiceOnUnattachedDevice { service: String, device: String },
    #[error(
        "entity `{entity}`: `{id}` is both a zone and a device — a reference to it would be ambiguous"
    )]
    ZoneDeviceCollision { entity: String, id: String },
    #[error(
        "device id `{id}` is used by more than one entity; device ids are unique across the experiment because parts and traffic profiles address them flatly"
    )]
    DuplicateDevice { id: String },
    #[error(
        "entity `{entity}`: device `{device}` is located in zone `{zone}`, which the entity does not declare"
    )]
    UnknownZone {
        entity: String,
        device: String,
        zone: String,
    },
    #[error(
        "entity `{entity}`: function `{function}` is deployed on `{device}`, which is not a device of this entity"
    )]
    UnknownDeployment {
        entity: String,
        function: String,
        device: String,
    },
    #[error("entity `{entity}`: link `{link}` has endpoint `{endpoint}`, which is not a device")]
    UnknownLinkEndpoint {
        entity: String,
        link: String,
        endpoint: String,
    },
    #[error(
        "entity `{entity}`: channel `{channel}` has endpoint `{endpoint}`, which is not a function — channels connect functions, not devices"
    )]
    UnknownChannelEndpoint {
        entity: String,
        channel: String,
        endpoint: String,
    },
    #[error(
        "entity `{entity}`: channel `{channel}` says it is carried by link `{link}`, which does not exist"
    )]
    UnknownCarriedByLink {
        entity: String,
        channel: String,
        link: String,
    },
    #[error("entity `{entity}`: link id `{id}` is declared more than once")]
    DuplicateLink { entity: String, id: String },
    #[error("entity `{entity}`: channel id `{id}` is declared more than once")]
    DuplicateChannel { entity: String, id: String },
    #[error("slice id `{id}` is declared more than once")]
    DuplicateSlice { id: String },
    #[error("traffic profile `{profile}` names device `{device}`, which does not exist")]
    UnknownTrafficDevice { profile: String, device: String },
    #[error("link `{link}` binds slice `{slice}`, which the experiment does not define")]
    UndefinedSlice { link: String, slice: String },
    #[error(
        "vxlan tunnel `{tunnel}` extends slice `{slice}`, which this experiment's \
         `network.slices` does not define"
    )]
    UndefinedVxlanSlice { tunnel: String, slice: String },
    #[error(
        "vxlan tunnel `{tunnel}` with `network.data_plane: ovs` is not supported: it joins the \
         bridge as a Linux bridge port, which an OVS bridge does not accept. Use the default \
         `kernel-bridge` data plane."
    )]
    VxlanOnOvs { tunnel: String },
    #[error(
        "link `{link}` carries impairments but binds no slice — it has no access port to render \
         netem onto, so the impairment would be dropped without a word"
    )]
    ImpairmentWithoutSlice { link: String },
    #[error(
        "entity `{entity}`: device `{device}` (role: switch) attaches to slice `{slice}` via \
         link `{link}`, but a switch is a forwarding element between devices, not an endpoint — \
         this reconciler only provisions one flat bridge, with no backend that forwards through \
         an intermediate device. Model the segment's cost on the endpoints' own `impairments` \
         instead (as exp-014's daisy-chain arm does), or drop the switch device until a real \
         multi-hop backend exists."
    )]
    SwitchIsNotAnEndpoint {
        entity: String,
        device: String,
        link: String,
        slice: String,
    },
    #[error(
        "`network.shaping`: no window opens class `{class}`, so its frames could never be sent. \
         Add it to a window's `open`."
    )]
    ShapingClassNeverOpen { class: String },
    #[error(
        "`network.shaping`: window `{window}` opens `{slice}`, which is neither a slice of this \
         experiment nor `default`"
    )]
    ShapingUnknownClass { window: String, slice: String },
    #[error(
        "`network.shaping`: window `{window}` opens `{slice}`, a `mode: s-nssai` slice. An \
         s-nssai slice carries no VLAN, so no uplink frame can be classed into it. Open vlan \
         slices and `default` only."
    )]
    ShapingSnssaiSlice { window: String, slice: String },
    #[error(
        "slice `{slice}` shares its id with the `default` class of `network.shaping`, so a \
         window's `open: [default]` could name either. Rename the slice."
    )]
    SliceNamedDefault { slice: String },
    #[error("`network.shaping`: window id `{id}` is declared more than once")]
    DuplicateShapingWindow { id: String },
    #[error(
        "`network.shaping` takes at most {max} vlan slices, and this experiment declares {count}: \
         an 802.1Q port has 8 traffic classes, and `default` takes one"
    )]
    TooManyShapedSlices { count: usize, max: usize },
    #[error(
        "slice `{slice}` declares `qos` beside `network.shaping`. `qos` sets the HTB tree's \
         rates, which a gate schedule replaces, so it is refused rather than ignored. Drop it."
    )]
    QosBesideShaping { slice: String },
    #[error(
        "`network.defaults.bandwidth` is set beside `network.shaping`. It is the HTB tree's root \
         rate, which a gate schedule replaces, so it is refused rather than ignored. Drop it."
    )]
    BandwidthBesideShaping,
    #[error(
        "`network.shaping` with `network.data_plane: ovs` has not been tested. Use the default \
         `kernel-bridge` data plane."
    )]
    ShapingOnOvs,
    #[error(
        "`network.time_sync` with `network.data_plane: ovs` is refused: the OVS data path takes \
         every frame on its ports and has not been tested for gPTP. Use the default \
         `kernel-bridge` data plane."
    )]
    TimeSyncOnOvs,
    #[error("`network.time_sync` lists no `followers`, so the grandmaster would have no port")]
    TimeSyncWithoutFollowers,
    #[error("`network.time_sync`: follower `{device}` is listed more than once")]
    DuplicateFollower { device: String },
    #[error("`network.time_sync`: follower `{device}` is not a device of any vehicle")]
    FollowerUnknownDevice { device: String },
    #[error(
        "`network.time_sync`: follower `{device}` is not `backend: container`. A VM's guest runs \
         its own follower, and vxedge has no way into it, so only a container device can follow."
    )]
    FollowerNotContainer { device: String },
    #[error(
        "`network.time_sync`: follower `{device}` runs no container image. Its `ptp4l` joins the \
         device's container group, as a placed service does, so deploy a published or \
         `localhost/` container part on it."
    )]
    FollowerWithoutPayload { device: String },
    #[error(
        "`network.time_sync`: follower `{device}` has no access port on the gateway bridge (it is \
         not attached to a `mode: vlan` slice), so the grandmaster has no port to reach it on"
    )]
    FollowerWithoutAccessPort { device: String },
    #[error(
        "`{name}` is placed on device `{device}`, a `network.time_sync` follower, whose `ptp4l` \
         takes that name in the device's container group. Rename the service."
    )]
    FollowerNameTaken { name: String, device: String },
    #[error("CAN link `{link}`: {problem}")]
    CanLink {
        link: String,
        problem: crate::can::LinkProblem,
    },
    #[error("gateway `{gateway}`: {problem}")]
    CanGateway {
        gateway: String,
        problem: crate::can::GatewayProblem,
    },
}

impl Experiment {
    /// Everything placed on a device with `on:`, services and the signal plane alike, so one
    /// set of rules covers both.
    pub fn placements(&self) -> impl Iterator<Item = Placement<'_>> {
        let services = self.services.values().filter_map(|s| {
            Some(Placement {
                id: &s.id,
                image: &s.image,
                on: s.on.as_deref()?,
            })
        });
        let kuksa = self.signal_plane.iter().map(|p| Placement {
            id: crate::services::KUKSA_MEMBER,
            image: &p.kuksa.image,
            on: &p.kuksa.on,
        });
        services.chain(kuksa)
    }

    /// Every image that joins a device's container group because the manifest names it there: the
    /// placed services, the signal plane and each CAN gateway.
    pub fn member_images(&self) -> impl Iterator<Item = &str> {
        self.placements()
            .map(|p| p.image.url.as_str())
            .chain(crate::can::gateway_images(self))
    }

    /// Check every model invariant, reporting all violations rather than the first.
    ///
    /// A fix-one-rerun loop is the wrong shape for a validator an engineer runs while authoring;
    /// the workspace validator already reports everything at once and this matches it.
    pub fn check(&self) -> Vec<InvariantError> {
        use InvariantError as E;
        let mut errors = Vec::new();

        let mut seen_slices: BTreeMap<&str, ()> = BTreeMap::new();
        for s in &self.slices {
            if seen_slices.insert(s.id.as_str(), ()).is_some() {
                errors.push(E::DuplicateSlice { id: s.id.clone() });
            }
        }
        let slice_ids: Vec<&str> = self.slices.iter().map(|s| s.id.as_str()).collect();

        let mut placed_names = std::collections::BTreeSet::new();
        for placement in self.placements() {
            let on = placement.on;
            if !placed_names.insert(placement.id) {
                errors.push(E::PlacedNameTaken {
                    name: placement.id.to_string(),
                });
            }
            let names = || (placement.id.to_string(), on.to_string());
            let Some((entity, device)) = self
                .entities
                .iter()
                .find_map(|e| e.devices.get(on).map(|d| (e, d)))
            else {
                let (service, device) = names();
                errors.push(E::ServiceOnUnknownDevice { service, device });
                continue;
            };
            let (service_id, device_id) = names();
            let url = &placement.image.url;
            let pinned = url.starts_with("localhost/") || url.contains("@sha256:");
            if !pinned || placement.image.kind != crate::services::ImageKind::Container {
                errors.push(E::ServiceImageNotRunnable {
                    service: service_id.clone(),
                    image: url.clone(),
                });
            }
            let service = service_id;
            if device.backend != Some(Backend::Container) {
                errors.push(E::ServiceOnNonContainerDevice {
                    service,
                    device: device_id,
                });
                continue;
            }
            let has_payload = entity
                .functions_on(on)
                .filter_map(|f| f.part.as_ref())
                .any(Part::is_oci_payload);
            if !has_payload {
                errors.push(E::ServiceOnDeviceWithoutPayload {
                    service,
                    device: device_id,
                });
                continue;
            }
            let attached = entity.links_for(on).any(|(link, _)| link.slice.is_some());
            if !attached {
                errors.push(E::ServiceOnUnattachedDevice {
                    service,
                    device: device_id,
                });
            }
        }

        if let Some(plane) = &self.signal_plane
            && let Err(e) = crate::services::kuksa_spec(&plane.kuksa)
        {
            errors.push(E::BadSignalPlane {
                detail: e.to_string(),
            });
        }

        for t in &self.tunnels {
            if t.kind == TunnelKind::Vxlan && self.data_plane == DataPlaneKind::Ovs {
                errors.push(E::VxlanOnOvs {
                    tunnel: t.id.clone(),
                });
            }
            for slice in &t.vxlan_slices {
                if !slice_ids.contains(&slice.as_str()) {
                    errors.push(E::UndefinedVxlanSlice {
                        tunnel: t.id.clone(),
                        slice: slice.clone(),
                    });
                }
            }
        }

        if let Some(shaping) = &self.shaping {
            errors.extend(self.shaping_problems(shaping));
        }
        if let Some(time_sync) = &self.time_sync {
            errors.extend(self.time_sync_problems(time_sync));
        }

        // Device ids stay unique across the *whole experiment*, not merely per entity: parts
        // target them flatly (`target_ids: fn-hpc1`) and traffic profiles name them flatly, so a
        // repeat across two entities would make both references ambiguous. This is the cost of
        // flat ids over structural paths, and it has to be an actual check.
        let mut device_owner: BTreeMap<&str, &str> = BTreeMap::new();

        for entity in &self.entities {
            for (id, device) in &self.devices_of(entity) {
                if device_owner.insert(id, entity.id.as_str()).is_some() {
                    errors.push(E::DuplicateDevice {
                        id: (*id).to_string(),
                    });
                }
                if entity.zones.contains_key(*id) {
                    errors.push(E::ZoneDeviceCollision {
                        entity: entity.id.clone(),
                        id: (*id).to_string(),
                    });
                }
                if let Some(z) = &device.zone
                    && !entity.zones.contains_key(z)
                {
                    errors.push(E::UnknownZone {
                        entity: entity.id.clone(),
                        device: (*id).to_string(),
                        zone: z.clone(),
                    });
                }
            }

            for (id, f) in &entity.functions {
                if !entity.devices.contains_key(&f.deployed_on) {
                    errors.push(E::UnknownDeployment {
                        entity: entity.id.clone(),
                        function: id.clone(),
                        device: f.deployed_on.clone(),
                    });
                }
            }

            let mut link_ids: BTreeMap<&str, ()> = BTreeMap::new();
            for (id, gw) in &entity.gateways {
                let broken = crate::can::gateway_problems(self, entity, id, gw);
                errors.extend(broken.into_iter().map(|problem| E::CanGateway {
                    gateway: id.clone(),
                    problem,
                }));
            }
            for l in &entity.links {
                if link_ids.insert(l.id.as_str(), ()).is_some() {
                    errors.push(E::DuplicateLink {
                        entity: entity.id.clone(),
                        id: l.id.clone(),
                    });
                }
                for ep in &l.endpoints {
                    if !entity.devices.contains_key(&ep.node) {
                        errors.push(E::UnknownLinkEndpoint {
                            entity: entity.id.clone(),
                            link: l.id.clone(),
                            endpoint: ep.node.clone(),
                        });
                    }
                }
                // The cross-file join: an entity names a slice, the experiment must define it.
                if let Some(slice) = &l.slice
                    && !slice_ids.contains(&slice.as_str())
                {
                    errors.push(E::UndefinedSlice {
                        link: l.id.clone(),
                        slice: slice.clone(),
                    });
                }
                // Re-checked here and not only in the workspace validator, for the same reason
                // `UndefinedSlice` is: a model reaching a planner by any other route — a future
                // adapter, an alternative frontend, a test fixture — must not be able to skip
                // the one impairment mistake that fails silently.
                let can = crate::can::link_problems(self, entity, l);
                errors.extend(can.into_iter().map(|problem| E::CanLink {
                    link: l.id.clone(),
                    problem,
                }));
                if l.impairments.is_some_and(|i| !i.is_empty())
                    && l.slice.is_none()
                    && l.kind != LinkKind::Can
                {
                    errors.push(E::ImpairmentWithoutSlice { link: l.id.clone() });
                }
                // `role: sensor`/`actuator` are deliberately silent here: §9 gives them two
                // legitimate transports under one role — perception sensors and the ADAS
                // actuation loop ride real slice traffic (this exact link), body sensors/
                // actuators ride `type: can` instead — so which one applies is a property of
                // the *link*, not the role, and the model must not guess. `switch` has no such
                // ambiguity: nothing in §9's transport model ever slice-attaches one directly,
                // because a switch is an intermediate forwarding element and this reconciler
                // provisions one flat bridge with no backend that forwards through a device.
                if let Some(slice) = &l.slice {
                    for ep in &l.endpoints {
                        let Some(device) = entity.devices.get(&ep.node) else {
                            continue; // already reported as UnknownLinkEndpoint
                        };
                        if device.role == DeviceRole::Switch {
                            errors.push(E::SwitchIsNotAnEndpoint {
                                entity: entity.id.clone(),
                                device: device.id.clone(),
                                link: l.id.clone(),
                                slice: slice.clone(),
                            });
                        }
                    }
                }
            }

            let mut channel_ids: BTreeMap<&str, ()> = BTreeMap::new();
            for c in &entity.channels {
                if channel_ids.insert(c.id.as_str(), ()).is_some() {
                    errors.push(E::DuplicateChannel {
                        entity: entity.id.clone(),
                        id: c.id.clone(),
                    });
                }
                // Channels connect *functions*. That is the distinction the model exists to
                // make, so it has to be enforced rather than merely documented.
                for ep in std::iter::once(&c.from).chain(c.to.iter()) {
                    if !entity.functions.contains_key(&ep.node) {
                        errors.push(E::UnknownChannelEndpoint {
                            entity: entity.id.clone(),
                            channel: c.id.clone(),
                            endpoint: ep.node.clone(),
                        });
                    }
                }
                for link in &c.carried_by {
                    if !link_ids.contains_key(link.as_str()) {
                        errors.push(E::UnknownCarriedByLink {
                            entity: entity.id.clone(),
                            channel: c.id.clone(),
                            link: link.clone(),
                        });
                    }
                }
            }
        }

        for t in &self.traffic {
            for ep in [&t.source, &t.target] {
                if let TrafficEndpoint::Device(d) = ep
                    && !device_owner.contains_key(d.as_str())
                {
                    errors.push(E::UnknownTrafficDevice {
                        profile: t.id.clone(),
                        device: d.clone(),
                    });
                }
            }
        }

        errors
    }

    /// What `network.shaping` refuses (`ARCHITECTURE.md` §6.0.3). The classes are the vlan slices
    /// and `default`; every one must be opened by some window.
    fn shaping_problems(&self, shaping: &Shaping) -> Vec<InvariantError> {
        use InvariantError as E;
        let mut errors = Vec::new();
        if self.data_plane == DataPlaneKind::Ovs {
            errors.push(E::ShapingOnOvs);
        }
        if self.uplink_bandwidth_bps.is_some() {
            errors.push(E::BandwidthBesideShaping);
        }
        for s in self.slices.iter().filter(|s| s.qos.is_some()) {
            errors.push(E::QosBesideShaping {
                slice: s.id.clone(),
            });
        }
        let vlan_slices: Vec<&str> = self
            .slices
            .iter()
            .filter(|s| s.mode == SliceMode::Vlan)
            .map(|s| s.id.as_str())
            .collect();
        if vlan_slices.contains(&DEFAULT_CLASS) {
            errors.push(E::SliceNamedDefault {
                slice: DEFAULT_CLASS.to_string(),
            });
        }
        if vlan_slices.len() > MAX_SHAPED_SLICES {
            errors.push(E::TooManyShapedSlices {
                count: vlan_slices.len(),
                max: MAX_SHAPED_SLICES,
            });
        }
        let mut window_ids = std::collections::BTreeSet::new();
        let mut opened = std::collections::BTreeSet::new();
        for w in &shaping.windows {
            if !window_ids.insert(w.id.as_str()) {
                errors.push(E::DuplicateShapingWindow { id: w.id.clone() });
            }
            for class in &w.open {
                opened.insert(class.as_str());
                if class == DEFAULT_CLASS || vlan_slices.contains(&class.as_str()) {
                    continue;
                }
                let (window, slice) = (w.id.clone(), class.clone());
                if self.slices.iter().any(|s| &s.id == class) {
                    errors.push(E::ShapingSnssaiSlice { window, slice });
                } else {
                    errors.push(E::ShapingUnknownClass { window, slice });
                }
            }
        }
        for class in vlan_slices.iter().copied().chain([DEFAULT_CLASS]) {
            if !opened.contains(class) {
                errors.push(E::ShapingClassNeverOpen {
                    class: class.to_string(),
                });
            }
        }
        errors
    }

    /// What `network.time_sync` refuses (`ARCHITECTURE.md` §6.0.3). A follower's `ptp4l` joins
    /// its device's container group, so a follower is held to a placed service's rules, plus an
    /// access port on the bridge for the grandmaster's master port.
    fn time_sync_problems(&self, time_sync: &TimeSync) -> Vec<InvariantError> {
        use InvariantError as E;
        let mut errors = Vec::new();
        if self.data_plane == DataPlaneKind::Ovs {
            errors.push(E::TimeSyncOnOvs);
        }
        if time_sync.followers.is_empty() {
            errors.push(E::TimeSyncWithoutFollowers);
        }
        let mut seen = std::collections::BTreeSet::new();
        for device_id in &time_sync.followers {
            let device = || device_id.clone();
            if !seen.insert(device_id.as_str()) {
                errors.push(E::DuplicateFollower { device: device() });
                continue;
            }
            let Some((entity, found)) = self
                .entities
                .iter()
                .find_map(|e| e.devices.get(device_id).map(|d| (e, d)))
            else {
                errors.push(E::FollowerUnknownDevice { device: device() });
                continue;
            };
            if found.backend != Some(Backend::Container) {
                errors.push(E::FollowerNotContainer { device: device() });
                continue;
            }
            let has_payload = entity
                .functions_on(device_id)
                .filter_map(|f| f.part.as_ref())
                .any(Part::is_oci_payload);
            if !has_payload {
                errors.push(E::FollowerWithoutPayload { device: device() });
            }
            let on_vlan = entity.links_for(device_id).any(|(link, _)| {
                link.slice
                    .as_deref()
                    .and_then(|s| self.slices.iter().find(|sl| sl.id == s))
                    .is_some_and(|sl| sl.mode == SliceMode::Vlan)
            });
            if !on_vlan {
                errors.push(E::FollowerWithoutAccessPort { device: device() });
            }
            for placement in self.placements() {
                if placement.on == device_id && placement.id == crate::gptp::FOLLOWER_MEMBER {
                    errors.push(E::FollowerNameTaken {
                        name: placement.id.to_string(),
                        device: device(),
                    });
                }
            }
        }
        errors
    }

    fn devices_of<'a>(&self, entity: &'a Entity) -> Vec<(&'a str, &'a Device)> {
        entity
            .devices
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect()
    }
}
