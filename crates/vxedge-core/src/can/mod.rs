//! CAN FD zone buses (`kind: can`, `ARCHITECTURE.md` §6.0.1): what a manifest may say about one,
//! and what it plans to.
//!
//! A bus is a `vxcan` pair between two container devices. Which interface each device gets is
//! known from the manifest alone ([`attachments`]), so `up`, `down` and `status` of a node never
//! read the DBC. Only the routes of a `gateways` entry need it, and [`CanPlan::from_model`] takes the parsed
//! files as an argument, so planning itself does no I/O: [`load_dbcs`] is the one reader.

pub mod dbc;

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use dbc::{CanMessage, Dbc, DbcError, FrameFormat};

use crate::containers::ContainerSpec;
use crate::gateway::GatewayPlan;
use crate::instance::Instance;
use crate::model::{Backend, Device, Entity, Experiment, Link, LinkKind, Part, SliceMode};

/// The gateway's member name in its device's container group.
pub const GATEWAY_MEMBER: &str = "cangw";

/// IANA's port for IEEE 1722 over UDP, used on both sides.
pub const ACF_UDP_PORT: u16 = 17220;

/// `CANFD_MTU`: the size of the kernel's `struct canfd_frame`. Set on both ends always, since the
/// kernel's own default changed in Linux 6.18.
pub const CANFD_MTU: u32 = 72;

/// One entry of a vehicle's `gateways` block: what joins a bus to Ethernet, and which messages may
/// cross.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanGateway {
    #[serde(rename = "type")]
    pub kind: GatewayKind,
    /// The bus's device that runs the gateway.
    pub on: String,
    /// That device's Ethernet link.
    pub via: String,
    pub peer: CanPeer,
    pub image: crate::services::Image,
    /// One entry per bus it serves. Today that is one.
    #[serde(default)]
    pub routes: Vec<BusRoutes>,
}

/// The values a gateway's `type` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GatewayKind {
    Can,
}

/// What a gateway carries for one bus.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BusRoutes {
    /// The bus's link id.
    pub bus: String,
    /// DBC message names, Ethernet to CAN.
    #[serde(default)]
    pub to_bus: Vec<String>,
    /// DBC message names, CAN to Ethernet.
    #[serde(default)]
    pub from_bus: Vec<String>,
}

impl CanGateway {
    /// The bus it serves. A checked gateway has exactly one.
    fn bus(&self) -> Option<&BusRoutes> {
        self.routes.first()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanPeer {
    /// The uplink side: the first host address of `via`'s subnet.
    Internet,
}

/// A rule of §6.0.1 that a CAN link breaks.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkProblem {
    #[error("`dbc` needs `kind: can` on the same link")]
    DbcWithoutKind,
    #[error("`kind: can` needs `dbc`, the bus's message file")]
    KindWithoutDbc,
    #[error("a CAN bus joins exactly two devices, and this link has {0} endpoint(s)")]
    EndpointCount(usize),
    #[error("both endpoints are on `{0}`. A CAN bus joins two different devices")]
    SameDevice(String),
    #[error("the endpoint on `{0}` names no port. Write `{0}:can0`")]
    NoPort(String),
    #[error(
        "`{device}:{port}` is not a usable interface name: 1 to 15 letters, digits, `_` or `-`, \
         and not `lo` or `eth0`"
    )]
    BadPort { device: String, port: String },
    #[error("`{device}:{port}` is used by another link too")]
    PortTaken { device: String, port: String },
    #[error("`slice` is refused: a CAN bus is not on a slice. Its gateway's `via` link is")]
    Slice,
    #[error("`impairments` are refused: netem on a CAN interface has not been tested")]
    Impairments,
    #[error(
        "the endpoint on `{0}` pins an `ip` or `host_interface`, which a CAN port does not have"
    )]
    Address(String),
    #[error(
        "`{device}` has `backend: {backend}`. Only `container` devices can be on a CAN bus today"
    )]
    Backend { device: String, backend: String },
    #[error("`{0}` is on a `mode: s-nssai` slice, whose 5G side runs the device. Use a vlan slice")]
    SnssaiDevice(String),
    #[error("`dbc: {0}` is not a relative path inside the package")]
    DbcPath(String),
}

/// A rule of §6.0.1 that a `gateways` entry breaks.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GatewayProblem {
    #[error("`routes` is empty. Name the bus and at least one message")]
    NoBus,
    #[error("`routes` names {0} buses, and a gateway serves one today")]
    ManyBuses(usize),
    #[error("`routes` names `bus: {0}`, which is not a `kind: can` link of this vehicle")]
    UnknownBus(String),
    #[error("`on: {on}` is not one of the two devices of bus `{bus}`")]
    OffBus { on: String, bus: String },
    #[error(
        "`on: {0}` runs no container image. The gateway joins the device's container group, as a \
         placed service does, so deploy a published or `localhost/` container part on it"
    )]
    WithoutPayload(String),
    #[error("`{0}` already runs another gateway, and a device runs one")]
    SecondOnDevice(String),
    #[error("a service placed on `{0}` takes the gateway's name, `cangw`. Rename the service")]
    NameTaken(String),
    #[error("`via: {via}` is not a link of `{on}` on a `mode: vlan` slice with a pinned IPv4 `ip`")]
    Via { via: String, on: String },
    #[error("`image: {0}` is not a `localhost/` or digest-pinned container image")]
    Image(String),
    #[error("bus `{0}` routes nothing. Name at least one message in `to_bus` or `from_bus`")]
    NoRoutes(String),
    #[error(
        "message `{0}` is routed more than once. A message crosses in one direction, or it would loop"
    )]
    RouteRepeated(String),
    #[error("another vehicle has a gateway with this id. Ids are unique in a workspace")]
    IdTaken,
}

/// A path that stays inside the package, without `./`, or `None`.
fn inside(path: &str) -> Option<&str> {
    let rel = path.strip_prefix("./").unwrap_or(path);
    let safe = !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && rel
            .split('/')
            .all(|c| !c.is_empty() && c != "." && c != "..");
    safe.then_some(rel)
}

fn usable_port(port: &str) -> bool {
    (1..=crate::gateway::ifnames::IFNAME_MAX).contains(&port.len())
        && port
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && port != "lo"
        && port != "eth0"
}

/// Whether `device` runs an image its container group can be built around.
fn has_payload(entity: &Entity, device: &str) -> bool {
    entity
        .functions_on(device)
        .filter_map(|f| f.part.as_ref())
        .any(Part::is_oci_payload)
}

/// Everything §6.0.1 refuses about one link's CAN side. Empty for a link that has none. An
/// endpoint naming no device at all is left to the general link checks.
pub fn link_problems(exp: &Experiment, entity: &Entity, link: &Link) -> Vec<LinkProblem> {
    use LinkProblem as P;
    let mut out = Vec::new();
    let dbc = match (&link.kind, &link.dbc) {
        (LinkKind::Can, Some(dbc)) => dbc,
        (LinkKind::Can, None) => return vec![P::KindWithoutDbc],
        (_, Some(_)) => return vec![P::DbcWithoutKind],
        (_, None) => return out,
    };
    if link.slice.is_some() {
        out.push(P::Slice);
    }
    if link.impairments.is_some() {
        out.push(P::Impairments);
    }
    match link.endpoints.as_slice() {
        [a, b] if a.node == b.node => out.push(P::SameDevice(a.node.clone())),
        [_, _] => {}
        other => out.push(P::EndpointCount(other.len())),
    }
    for e in &link.endpoints {
        let device = || e.node.clone();
        match &e.port {
            None => out.push(P::NoPort(device())),
            Some(port) if !usable_port(port) => out.push(P::BadPort {
                device: device(),
                port: port.clone(),
            }),
            Some(port) => {
                let uses = entity
                    .links_for(&e.node)
                    .filter(|(l, other)| l.id != link.id && other.port.as_ref() == Some(port));
                if uses.count() > 0 {
                    out.push(P::PortTaken {
                        device: device(),
                        port: port.clone(),
                    });
                }
            }
        }
        if e.ip_cidr.is_some() || e.host_interface.is_some() {
            out.push(P::Address(device()));
        }
        if let Some(d) = entity.devices.get(&e.node)
            && d.backend != Some(Backend::Container)
        {
            out.push(P::Backend {
                device: device(),
                backend: d.backend.map_or("none", Backend::as_str).to_string(),
            });
        }
        let on_snssai = entity.links_for(&e.node).any(|(l, _)| {
            l.slice
                .as_ref()
                .and_then(|s| exp.slices.iter().find(|sl| &sl.id == s))
                .is_some_and(|sl| sl.mode == SliceMode::SNssai)
        });
        if on_snssai {
            out.push(P::SnssaiDevice(device()));
        }
    }
    if inside(dbc).is_none() {
        out.push(P::DbcPath(dbc.clone()));
    }
    out
}

/// Everything §6.0.1 refuses about one `gateways` entry.
pub fn gateway_problems(
    exp: &Experiment,
    entity: &Entity,
    id: &str,
    gw: &CanGateway,
) -> Vec<GatewayProblem> {
    use GatewayProblem as P;
    let mut out = Vec::new();
    let on = || gw.on.clone();
    let declared_by = |e: &&Entity| e.gateways.contains_key(id);
    if exp.entities.iter().filter(declared_by).count() > 1 {
        out.push(P::IdTaken);
    }
    if gw.routes.len() > 1 {
        out.push(P::ManyBuses(gw.routes.len()));
    }
    match gw.bus() {
        None => out.push(P::NoBus),
        Some(routes) => match bus_link(entity, routes) {
            None => out.push(P::UnknownBus(routes.bus.clone())),
            Some(link) if !link.endpoints.iter().any(|e| e.node == gw.on) => out.push(P::OffBus {
                on: on(),
                bus: link.id.clone(),
            }),
            Some(_) => {
                if !has_payload(entity, &gw.on) {
                    out.push(P::WithoutPayload(on()));
                }
                if via_address(exp, entity, gw).is_none() {
                    out.push(P::Via {
                        via: gw.via.clone(),
                        on: on(),
                    });
                }
            }
        },
    }
    let first_here = entity.gateways.iter().find(|(_, g)| g.on == gw.on);
    if first_here.is_some_and(|(first, _)| first != id) {
        out.push(P::SecondOnDevice(on()));
    }
    if exp
        .placements()
        .any(|p| p.on == gw.on && p.id == GATEWAY_MEMBER)
    {
        out.push(P::NameTaken(on()));
    }
    let url = &gw.image.url;
    let pinned = url.starts_with("localhost/") || url.contains("@sha256:");
    if !pinned || gw.image.kind != crate::services::ImageKind::Container {
        out.push(P::Image(url.clone()));
    }
    for routes in &gw.routes {
        if routes.to_bus.is_empty() && routes.from_bus.is_empty() {
            out.push(P::NoRoutes(routes.bus.clone()));
        }
        let mut seen = BTreeSet::new();
        let mut repeated = BTreeSet::new();
        for name in routes.to_bus.iter().chain(&routes.from_bus) {
            if !seen.insert(name) && repeated.insert(name) {
                out.push(P::RouteRepeated(name.clone()));
            }
        }
    }
    out
}

/// The bus `routes` names.
fn bus_link<'a>(entity: &'a Entity, routes: &BusRoutes) -> Option<&'a Link> {
    entity
        .links
        .iter()
        .find(|l| l.id == routes.bus && l.kind == LinkKind::Can)
}

/// Every gateway of `exp` with its vehicle and id, in vehicle and then id order.
fn gateways(exp: &Experiment) -> impl Iterator<Item = (&Entity, &String, &CanGateway)> {
    exp.entities
        .iter()
        .flat_map(|e| e.gateways.iter().map(move |(id, gw)| (e, id, gw)))
}

/// Where a request and its reply cross, for a `can-rtt-probe` (`ARCHITECTURE.md` §6.0.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// The gateway's id.
    pub gateway: String,
    /// The device that runs it.
    pub on: String,
    pub slice: String,
    /// Its address on that slice.
    pub address: Ipv4Addr,
}

/// Every gateway that carries `request` to the ECU `to` and `reply` back from it.
pub fn exchanges(exp: &Experiment, to: &str, request: &str, reply: &str) -> Vec<Exchange> {
    gateways(exp)
        .filter_map(|(entity, id, gw)| {
            let routes = gw.bus()?;
            let reaches = gw.on != to
                && routes.to_bus.iter().any(|m| m == request)
                && routes.from_bus.iter().any(|m| m == reply)
                && bus_link(entity, routes)?
                    .endpoints
                    .iter()
                    .any(|e| e.node == to);
            let (slice, address) = via_address(exp, entity, gw)?;
            reaches.then(|| Exchange {
                gateway: id.clone(),
                on: gw.on.clone(),
                slice: slice.to_string(),
                address,
            })
        })
        .collect()
}

/// The slice and address `gw` sends from, when `via` is what §6.0.1 asks for.
fn via_address<'a>(
    exp: &'a Experiment,
    entity: &'a Entity,
    gw: &CanGateway,
) -> Option<(&'a str, Ipv4Addr)> {
    let via = entity.links.iter().find(|l| l.id == gw.via)?;
    let slice = via.slice.as_deref()?;
    let on_vlan = exp
        .slices
        .iter()
        .any(|s| s.id == slice && s.mode == SliceMode::Vlan);
    let endpoint = via.endpoints.iter().find(|e| e.node == gw.on)?;
    let address = endpoint
        .ip_cidr
        .as_deref()?
        .split('/')
        .next()?
        .parse()
        .ok()?;
    on_vlan.then_some((slice, address))
}

/// One device's end of a bus. Both ends carry the same pair of host names, the other way round,
/// so whichever node comes up first can make the pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanAttachment {
    pub link: String,
    /// The interface's name inside the container.
    pub interface: String,
    /// This end's name while it is on the host.
    pub host_end: String,
    /// The other end's.
    pub peer_end: String,
    /// The other node's runtime name (`zones::runtime_name_of`).
    pub peer_node: String,
    /// Whether that node runs an image, so its namespace is a container group's.
    pub peer_has_image: bool,
    /// The interface's name inside the other node.
    pub peer_interface: String,
}

/// Two bus ends whose ids shorten to one host name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "CAN ports `{first}` and `{second}` both shorten to the interface name `{name}`. Rename one"
)]
pub struct NameCollision {
    pub first: String,
    pub second: String,
    pub name: String,
}

/// Every bus end `device` has, in link order.
pub fn attachments(entity: &Entity, device: &Device, instance: Instance) -> Vec<CanAttachment> {
    let host = |e: &crate::model::Endpoint| {
        crate::gateway::ifnames::can_end(instance, &e.node, e.port.as_deref())
    };
    entity
        .links
        .iter()
        .filter(|l| l.kind == LinkKind::Can)
        .filter_map(|l| match l.endpoints.as_slice() {
            [a, b] if a.node == device.id => Some((l, a, b)),
            [a, b] if b.node == device.id => Some((l, b, a)),
            _ => None,
        })
        .map(|(l, own, other)| CanAttachment {
            link: l.id.clone(),
            interface: own.port.clone().unwrap_or_default(),
            host_end: host(own),
            peer_end: host(other),
            peer_node: crate::zones::runtime_name_of(instance, &other.node),
            peer_has_image: has_payload(entity, &other.node),
            peer_interface: other.port.clone().unwrap_or_default(),
        })
        .collect()
}

/// The first two bus ends of `exp` that would take one host name.
pub fn name_collision(exp: &Experiment, instance: Instance) -> Option<NameCollision> {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for e in exp
        .entities
        .iter()
        .flat_map(|e| &e.links)
        .filter(|l| l.kind == LinkKind::Can)
        .flat_map(|l| &l.endpoints)
    {
        let name = crate::gateway::ifnames::can_end(instance, &e.node, e.port.as_deref());
        let id = format!("{}:{}", e.node, e.port.as_deref().unwrap_or_default());
        if let Some(first) = seen.insert(name.clone(), id.clone())
            && first != id
        {
            return Some(NameCollision {
                first,
                second: id,
                name,
            });
        }
    }
    None
}

/// The gateway images of `exp`: what its lock, its preflight and its archive must know of.
pub fn gateway_images(exp: &Experiment) -> impl Iterator<Item = &str> {
    gateways(exp).map(|(_, _, gw)| gw.image.url.as_str())
}

/// Whether `exp` has a CAN bus at all. Every CAN check is asked only of one that does.
pub fn is_declared(exp: &Experiment) -> bool {
    exp.entities
        .iter()
        .flat_map(|e| &e.links)
        .any(|l| l.kind == LinkKind::Can)
}

#[derive(Debug, thiserror::Error)]
pub enum CanPlanError {
    #[error(
        "link `{link}` names `dbc: {path}`, and this manifest came without its folder. Run it from \
         its package directory"
    )]
    NoFolder { link: String, path: String },
    #[error("link `{link}`: cannot read `dbc: {path}`: {detail}")]
    Unreadable {
        link: String,
        path: String,
        detail: String,
    },
    #[error(
        "link `{link}`: `dbc: {path}` is left out of the package by its ignore rules, so the \
         package digest would not cover it. Remove the pattern from `.vxpignore`, or move the file"
    )]
    Ignored { link: String, path: String },
    #[error("link `{link}`: `dbc: {path}`: {source}")]
    Dbc {
        link: String,
        path: String,
        #[source]
        source: DbcError,
    },
    #[error(
        "gateway `{gateway}`: messages `{first}` and `{second}` have the same id, so one route is \
         both"
    )]
    SameId {
        gateway: String,
        first: String,
        second: String,
    },
    #[error("gateway `{gateway}`: {detail}")]
    Address { gateway: String, detail: String },
    #[error(
        "measurement `{measurement}`: message `{message}` is {length} bytes long, and a probe's \
         sequence number needs 8"
    )]
    ShortMessage {
        measurement: String,
        message: String,
        length: u8,
    },
}

/// The parsed DBC files of an experiment, by the path its links name.
pub type Dbcs = BTreeMap<String, Dbc>;

/// Read every DBC `exp` names from its package folder. `None` is a manifest with no folder,
/// refused when it has a bus.
pub fn load_dbcs(dir: Option<&Path>, exp: &Experiment) -> Result<Dbcs, CanPlanError> {
    let mut out = Dbcs::new();
    let mut covered: Option<BTreeSet<String>> = None;
    let links = exp.entities.iter().flat_map(|e| &e.links);
    for (link, path) in links.filter_map(|l| Some((l, l.dbc.as_ref()?))) {
        if out.contains_key(path) {
            continue;
        }
        let (link, path) = (link.id.clone(), path.clone());
        let Some(root) = dir else {
            return Err(CanPlanError::NoFolder { link, path });
        };
        let unreadable = |detail: String| CanPlanError::Unreadable {
            link: link.clone(),
            path: path.clone(),
            detail,
        };
        let rel = inside(&path).ok_or_else(|| unreadable("it leaves the package".into()))?;
        // `inside` judges the text. A symbolic link can still point out of the package.
        let file = root
            .join(rel)
            .canonicalize()
            .map_err(|e| unreadable(e.to_string()))?;
        let root_real = root.canonicalize().map_err(|e| unreadable(e.to_string()))?;
        if !file.starts_with(&root_real) {
            return Err(unreadable("it leaves the package".into()));
        }
        let bytes = std::fs::read(&file).map_err(|e| unreadable(e.to_string()))?;
        if covered.is_none() {
            let inputs = crate::identity::inputs(root).map_err(|e| unreadable(e.to_string()))?;
            covered = Some(inputs.into_iter().map(|(rel, _)| rel).collect());
        }
        if !covered.as_ref().is_some_and(|c| c.contains(rel)) {
            return Err(CanPlanError::Ignored { link, path });
        }
        let parsed = Dbc::parse(&bytes).map_err(|source| CanPlanError::Dbc {
            link,
            path: path.clone(),
            source,
        })?;
        out.insert(path, parsed);
    }
    Ok(out)
}

/// The gateways of every bus, with their routes resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanPlan {
    pub gateways: Vec<CanGatewayPlan>,
}

/// One bus's gateway: everything `vxcangw run` needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanGatewayPlan {
    pub id: String,
    /// The bus's link id.
    pub bus: String,
    /// The device whose container group it joins.
    pub device: String,
    /// The bus's interface in that device.
    pub interface: String,
    pub slice: String,
    pub local: Ipv4Addr,
    pub peer: Ipv4Addr,
    pub port: u16,
    /// IEEE 1722 stream ids, one per direction.
    pub to_bus_stream: u64,
    pub from_bus_stream: u64,
    pub to_bus: Vec<CanMessage>,
    pub from_bus: Vec<CanMessage>,
    pub image: String,
}

impl CanPlan {
    /// Resolve every gateway of a checked model. Pure: the DBC files are already parsed.
    pub fn from_model(
        exp: &Experiment,
        gateway: &GatewayPlan,
        dbcs: &Dbcs,
    ) -> Result<Self, CanPlanError> {
        let mut planned = Vec::new();
        for (entity, id, gw) in gateways(exp) {
            let address = |detail: String| CanPlanError::Address {
                gateway: id.clone(),
                detail,
            };
            let routed = gw.bus().and_then(|r| Some((r, bus_link(entity, r)?)));
            let (routes, link) = routed.ok_or_else(|| address("it serves no bus".into()))?;
            let (slice, local) = via_address(exp, entity, gw)
                .ok_or_else(|| address(format!("`via: {}` has no address", gw.via)))?;
            let far = crate::measurements::run::far_side_of(
                exp,
                gateway,
                &gw.on,
                slice,
                "`peer: internet`",
            )
            .map_err(address)?;
            let peer = far
                .addr
                .parse()
                .map_err(|_| address(format!("`{}` is not an IPv4 address", far.addr)))?;
            let path = link.dbc.clone().unwrap_or_default();
            let file = dbcs.get(&path).ok_or_else(|| CanPlanError::Unreadable {
                link: link.id.clone(),
                path: path.clone(),
                detail: "it was not loaded".into(),
            })?;
            let resolve = |names: &[String]| {
                names
                    .iter()
                    .map(|n| file.message(n))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|source| CanPlanError::Dbc {
                        link: link.id.clone(),
                        path: path.clone(),
                        source,
                    })
            };
            let (to_bus, from_bus) = (resolve(&routes.to_bus)?, resolve(&routes.from_bus)?);
            let mut ids: BTreeMap<(u32, bool), &str> = BTreeMap::new();
            for m in to_bus.iter().chain(&from_bus) {
                if let Some(first) = ids.insert((m.id, m.extended), &m.name) {
                    return Err(CanPlanError::SameId {
                        gateway: id.clone(),
                        first: first.to_string(),
                        second: m.name.clone(),
                    });
                }
            }
            let interface = link
                .endpoints
                .iter()
                .find(|e| e.node == gw.on)
                .and_then(|e| e.port.clone())
                .unwrap_or_default();
            planned.push(CanGatewayPlan {
                id: id.clone(),
                bus: link.id.clone(),
                device: gw.on.clone(),
                interface,
                slice: slice.to_string(),
                local,
                peer,
                port: ACF_UDP_PORT,
                to_bus_stream: stream_id(&entity.id, &link.id, "to_bus"),
                from_bus_stream: stream_id(&entity.id, &link.id, "from_bus"),
                to_bus,
                from_bus,
                image: gw.image.url.clone(),
            });
        }
        let plan = Self { gateways: planned };
        plan.check_probed_messages(exp)?;
        Ok(plan)
    }

    /// A probe's sequence number fills 8 bytes, so a shorter message cannot be measured. Only the
    /// DBC says how long one is.
    fn check_probed_messages(&self, exp: &Experiment) -> Result<(), CanPlanError> {
        for m in &exp.measurements {
            let crate::measurements::Probe::Can { request, reply } = &m.probe else {
                continue;
            };
            for exchange in exchanges(exp, &m.to, request, reply) {
                let routed = self.gateways.iter().filter(|g| g.id == exchange.gateway);
                let short = routed
                    .flat_map(|g| g.to_bus.iter().chain(&g.from_bus))
                    .find(|msg| (&msg.name == request || &msg.name == reply) && msg.length < 8);
                if let Some(msg) = short {
                    return Err(CanPlanError::ShortMessage {
                        measurement: m.id.clone(),
                        message: msg.name.clone(),
                        length: msg.length,
                    });
                }
            }
        }
        Ok(())
    }

    /// [`load_dbcs`] and [`Self::from_model`] in one step, for a caller that has the folder.
    pub fn load(
        dir: Option<&Path>,
        exp: &Experiment,
        gateway: &GatewayPlan,
    ) -> Result<Self, CanPlanError> {
        Self::from_model(exp, gateway, &load_dbcs(dir, exp)?)
    }
}

/// Where a gateway serves its counters: inside its device only, since the slice is untrusted.
pub const GATEWAY_METRICS: &str = "127.0.0.1:17221";

/// The file in a run's directory that records what its gateways were started with.
pub const RUN_RECORD: &str = "can-gateways.json";

impl CanGatewayPlan {
    /// The gateway as a member of its device's container group. Its routes are its arguments, so
    /// a changed route is a changed spec and the next `up` recreates it. It needs no capability:
    /// CAN sockets are open to any user of the namespace.
    pub fn spec(&self) -> ContainerSpec {
        let mut cmd: Vec<String> = [
            "run",
            "--interface",
            &self.interface,
            "--local",
            &format!("{}:{}", self.local, self.port),
            "--peer",
            &format!("{}:{}", self.peer, self.port),
            "--to-bus-stream",
            &format!("{:#018x}", self.to_bus_stream),
            "--from-bus-stream",
            &format!("{:#018x}", self.from_bus_stream),
            "--metrics",
            GATEWAY_METRICS,
        ]
        .map(str::to_string)
        .to_vec();
        for (flag, messages) in [("--to-bus", &self.to_bus), ("--from-bus", &self.from_bus)] {
            for m in messages {
                cmd.extend([flag.to_string(), m.route()]);
            }
        }
        ContainerSpec {
            cmd,
            ..member_spec(&self.image)
        }
    }
}

/// One declared gateway, from the manifest alone: what `down` and `status` need. Neither reads a
/// DBC, so a file edited or removed after `up` cannot strand a running gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredGateway {
    pub id: String,
    /// The bus's link id.
    pub bus: String,
    pub device: String,
    /// Names the member and its image. It carries no routes, so it must not start one.
    pub spec: ContainerSpec,
}

/// Every gateway `exp` declares, in the order [`CanPlan::from_model`] plans them.
pub fn declared_gateways(exp: &Experiment) -> Vec<DeclaredGateway> {
    gateways(exp)
        .map(|(_, id, gw)| DeclaredGateway {
            id: id.clone(),
            bus: gw.bus().map(|r| r.bus.clone()).unwrap_or_default(),
            device: gw.on.clone(),
            spec: member_spec(&gw.image.url),
        })
        .collect()
}

fn member_spec(image: &str) -> ContainerSpec {
    ContainerSpec {
        name: GATEWAY_MEMBER.to_string(),
        image: image.to_string(),
        ..Default::default()
    }
}

/// A stream's id: a fixed hash (64-bit FNV-1a) of what it is, so a repeated plan and the probe
/// on the other side agree on it. It names a stream and authenticates nothing.
pub fn stream_id(vehicle: &str, link: &str, direction: &str) -> u64 {
    [vehicle, link, direction]
        .iter()
        .flat_map(|part| part.bytes().chain([0]))
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

#[cfg(test)]
mod tests;
