use super::*;
use crate::gateway::GatewayPlan;
use crate::model::{InvariantError, LoadError, load_yaml};
use crate::zones::plan_nodes_from_model;

const VEHICLE: &str = r#"
kind: experiment
id: can-01
vehicles: [vx-can-01]
baseline: base
network:
  slices: [{ id: adas, mode: vlan, vlan: 101 }]
---
kind: vehicle
id: vx-can-01
zones: { front-left: {} }
devices:
  zonefl:  { role: zone-controller, zone: front-left, backend: container }
  doorfl: { role: ecu, zone: front-left, backend: container }
functions:
  zone-fn:  { deployed_on: zonefl }
  door-fn: { deployed_on: doorfl }
links:
  - id: eth-fl
    endpoints: [{ node: zonefl, port: eth0, ip: 10.101.0.11/24 }]
    slice: adas
  - id: can-fl
    kind: can
    endpoints: [zonefl:can0, doorfl:can0]
    harness: { medium: CAN-FD, length_m: 3.1 }
    dbc: assets/zone-fl.dbc
gateways:
  gw-fl:
    type: can
    on: zonefl
    via: eth-fl
    peer: internet
    image: { url: localhost/vxedge/vxcangw:dev, kind: container }
    routes:
      - { bus: can-fl, to_bus: [WindowCommand], from_bus: [WindowStatus] }
---
kind: baseline
id: base
parts:
  - { ref: localhost/zone:dev, target_ids: zone-fn }
  - { ref: localhost/door:dev, target_ids: door-fn }
"#;

const DBC: &str = "VERSION \"\"\n\nNS_ :\n\nBS_:\n\nBU_: ZONE ECU\n\n\
    BO_ 256 WindowCommand: 64 ZONE\n\nBO_ 257 WindowStatus: 64 ECU\n\nBO_ 258 Other: 8 ECU\n";

/// The fixture with one piece of text changed, so each test shows the line its rule is about.
fn with(from: &str, to: &str) -> String {
    assert_eq!(VEHICLE.matches(from).count(), 1, "fixture has one `{from}`");
    VEHICLE.replace(from, to)
}

fn model(text: &str) -> Experiment {
    load_yaml(text).unwrap_or_else(|e| panic!("{e}"))
}

fn invariants(text: &str) -> Vec<InvariantError> {
    let Err(LoadError::Invariants(errors)) = load_yaml(text) else {
        panic!("expected the model to be refused:\n{text}");
    };
    errors
}

/// The bus rules a manifest breaks, and nothing else it breaks.
fn refused(text: &str) -> Vec<LinkProblem> {
    let errors = invariants(text).into_iter();
    errors
        .filter_map(|e| match e {
            InvariantError::CanLink { problem, .. } => Some(problem),
            _ => None,
        })
        .collect()
}

/// The same for its gateways.
fn gateway_refused(text: &str) -> Vec<GatewayProblem> {
    let errors = invariants(text).into_iter();
    errors
        .filter_map(|e| match e {
            InvariantError::CanGateway { problem, .. } => Some(problem),
            _ => None,
        })
        .collect()
}

fn gateway(m: &Experiment) -> GatewayPlan {
    GatewayPlan::from_model(m, Instance::FIRST).unwrap()
}

fn dbcs(text: &str) -> Dbcs {
    Dbcs::from([(
        "assets/zone-fl.dbc".to_string(),
        Dbc::parse(text.as_bytes()).unwrap(),
    )])
}

fn plan(text: &str, dbc: &str) -> Result<CanPlan, CanPlanError> {
    let m = model(text);
    CanPlan::from_model(&m, &gateway(&m), &dbcs(dbc))
}

#[test]
fn the_documented_example_plans() {
    let plan = plan(VEHICLE, DBC).unwrap();
    let [gw] = plan.gateways.as_slice() else {
        panic!("one gateway: {plan:?}");
    };
    assert_eq!((gw.id.as_str(), gw.bus.as_str()), ("gw-fl", "can-fl"),);
    assert_eq!(
        (gw.device.as_str(), gw.interface.as_str()),
        ("zonefl", "can0")
    );
    assert_eq!(gw.slice, "adas");
    assert_eq!(gw.local, Ipv4Addr::new(10, 101, 0, 11));
    assert_eq!(gw.peer, Ipv4Addr::new(10, 101, 0, 1));
    assert_eq!(gw.port, 17220);
    assert_eq!(gw.to_bus[0].id, 0x100);
    assert_eq!(gw.to_bus[0].format, FrameFormat::Fd);
    assert_eq!(gw.from_bus[0].name, "WindowStatus");
    // The probe on the other side derives the same ids.
    assert_eq!(gw.to_bus_stream, stream_id("vx-can-01", "can-fl", "to_bus"));
    assert_ne!(gw.to_bus_stream, gw.from_bus_stream);
    let spec = gw.spec();
    assert_eq!(spec.name, "cangw");
    assert_eq!(
        spec.cmd.join(" "),
        "run --interface can0 --local 10.101.0.11:17220 --peer 10.101.0.1:17220 \
         --to-bus-stream 0xdaecd771bcc37063 --from-bus-stream 0x129b4aa77515db8c \
         --metrics 127.0.0.1:17221 \
         --to-bus WindowCommand=0x100:std:fd:64 --from-bus WindowStatus=0x101:std:fd:64"
    );
    assert!(spec.cap_add.is_empty(), "CAN sockets need no capability");
}

/// `down` and `status` name the same member without a DBC to read.
#[test]
fn a_declared_gateway_is_the_planned_one_by_name() {
    let m = model(VEHICLE);
    let [declared] = declared_gateways(&m).try_into().unwrap();
    let planned = plan(VEHICLE, DBC).unwrap().gateways.remove(0);
    assert_eq!(
        (&declared.id, &declared.bus, &declared.device),
        (&planned.id, &planned.bus, &planned.device)
    );
    assert_eq!(declared.spec.name, planned.spec().name);
    assert_eq!(declared.spec.image, planned.spec().image);
}

/// The ECU has no slice link, and still starts; the gateway counts one port, as it has one.
#[test]
fn an_ecu_with_only_a_can_bus_gets_a_node() {
    let m = model(VEHICLE);
    let gw = gateway(&m);
    assert_eq!(gw.endpoints.len(), 1);
    let nodes = plan_nodes_from_model(&m, &gw, Path::new(".")).unwrap();
    let [door, zone] = nodes.as_slice() else {
        panic!("{nodes:?}");
    };
    assert_eq!(door.node_id, "doorfl");
    assert!(door.ethernet.is_none());
    assert_eq!(door.image.as_deref(), Some("localhost/door:dev"));
    assert_eq!(zone.port().endpoint, "vz0-zonefl");
    // The two ends name each other, so either node can make the pair. Names are pinned: a changed
    // one would leave a running bus unrecognised.
    assert_eq!(door.can[0].host_end, "vc0-doorfl-can0");
    assert_eq!(zone.can[0].host_end, "vc0-zonefl-can0");
    assert_eq!(door.can[0].host_end, zone.can[0].peer_end);
    assert_eq!(door.can[0].peer_end, zone.can[0].host_end);
    assert_eq!(zone.can[0].interface, "can0");
    for end in [&door.can[0].host_end, &door.can[0].peer_end] {
        assert!(end.starts_with("vc0-") && end.len() <= 15, "{end}");
    }
}

#[test]
fn a_bus_without_a_gateway_is_allowed() {
    let start = VEHICLE.find("gateways:\n").unwrap();
    let end = VEHICLE.find("---\nkind: baseline").unwrap();
    let text = format!("{}{}", &VEHICLE[..start], &VEHICLE[end..]);
    assert!(plan(&text, DBC).unwrap().gateways.is_empty());
}

#[test]
fn a_vehicle_without_a_bus_plans_no_can() {
    let start = VEHICLE.find("  - id: can-fl\n").unwrap();
    let end = VEHICLE.find("---\nkind: baseline").unwrap();
    let text = format!("{}{}", &VEHICLE[..start], &VEHICLE[end..]);
    let m = model(&text);
    assert!(!is_declared(&m));
    let nodes = plan_nodes_from_model(&m, &gateway(&m), Path::new(".")).unwrap();
    assert_eq!(nodes.len(), 1, "a device with no link starts nothing");
    assert!(nodes[0].can.is_empty());
    // No folder is needed either, as before.
    assert!(load_dbcs(None, &m).unwrap().is_empty());
}

#[test]
fn kind_and_dbc_need_each_other() {
    assert_eq!(
        refused(&with("    kind: can\n", "")),
        [LinkProblem::DbcWithoutKind]
    );
    assert_eq!(
        refused(&with("    dbc: assets/zone-fl.dbc\n", "")),
        [LinkProblem::KindWithoutDbc]
    );
}

#[test]
fn an_unknown_kind_is_refused_by_name() {
    let err = load_yaml(&with("kind: can\n", "kind: lin\n")).unwrap_err();
    assert!(err.to_string().contains("lin"), "{err}");
}

#[test]
fn endpoints_are_two_different_devices_with_a_port() {
    let ends = "endpoints: [zonefl:can0, doorfl:can0]";
    let only = |to: &str| refused(&with(ends, to));
    assert!(only("endpoints: [zonefl:can0]").contains(&LinkProblem::EndpointCount(1)));
    assert!(
        only("endpoints: [zonefl:can0, zonefl:can1]")
            .contains(&LinkProblem::SameDevice("zonefl".into()))
    );
    assert_eq!(
        only("endpoints: [zonefl:can0, doorfl]"),
        [LinkProblem::NoPort("doorfl".into())]
    );
    for bad in ["eth0", "lo", "can/0", "a-name-over-15-bytes"] {
        assert_eq!(
            only(&format!("endpoints: [zonefl:can0, \"doorfl:{bad}\"]")),
            [LinkProblem::BadPort {
                device: "doorfl".into(),
                port: bad.into()
            }]
        );
    }
}

#[test]
fn a_port_is_used_once_per_device() {
    let second = "  - { id: can-2, kind: can, endpoints: [zonefl:can0, doorfl:can1], dbc: assets/b.dbc }\n\
                  gateways:\n";
    let taken = LinkProblem::PortTaken {
        device: "zonefl".into(),
        port: "can0".into(),
    };
    assert_eq!(
        refused(&with("gateways:\n", second)),
        [taken.clone(), taken],
        "reported on both links"
    );
}

#[test]
fn what_an_ethernet_link_has_is_refused_on_a_bus() {
    let harness = "    harness: { medium: CAN-FD, length_m: 3.1 }\n";
    assert_eq!(
        refused(&with(harness, "    slice: adas\n")),
        [LinkProblem::Slice]
    );
    let ends = "endpoints: [zonefl:can0, doorfl:can0]";
    assert_eq!(
        refused(&with(
            ends,
            "endpoints: [zonefl:can0, { node: doorfl, port: can0, ip: 10.101.0.12/24 }]"
        )),
        [LinkProblem::Address("doorfl".into())]
    );
}

#[test]
fn impairments_are_refused_on_a_bus() {
    let harness = "    harness: { medium: CAN-FD, length_m: 3.1 }\n";
    assert_eq!(
        refused(&with(harness, "    impairments: { delay_us: 5 }\n")),
        [LinkProblem::Impairments]
    );
}

#[test]
fn only_container_devices_can_be_on_a_bus() {
    let text = with(
        "doorfl: { role: ecu, zone: front-left, backend: container }",
        "doorfl: { role: ecu, zone: front-left }",
    );
    assert_eq!(
        refused(&text),
        [LinkProblem::Backend {
            device: "doorfl".into(),
            backend: "none".into()
        }]
    );
}

#[test]
fn the_dbc_stays_inside_the_package() {
    for bad in ["/etc/x.dbc", "../x.dbc", "a/../../x.dbc"] {
        assert_eq!(
            refused(&with("assets/zone-fl.dbc", bad)),
            [LinkProblem::DbcPath(bad.into())]
        );
    }
}

#[test]
fn the_gateway_runs_on_a_bus_device_with_a_payload() {
    assert_eq!(
        gateway_refused(&with("    on: zonefl\n", "    on: hpc\n")),
        [GatewayProblem::OffBus {
            on: "hpc".into(),
            bus: "can-fl".into()
        }]
    );
    assert_eq!(
        gateway_refused(&with("localhost/zone:dev", "local/zone:host-process")),
        [GatewayProblem::WithoutPayload("zonefl".into())]
    );
}

#[test]
fn a_gateway_serves_one_bus_of_its_vehicle() {
    // An Ethernet link is no bus, and neither is a name nothing has.
    for wrong in ["eth-fl", "can-9"] {
        assert_eq!(
            gateway_refused(&with("bus: can-fl", &format!("bus: {wrong}"))),
            [GatewayProblem::UnknownBus(wrong.into())]
        );
    }
    let routes =
        "    routes:\n      - { bus: can-fl, to_bus: [WindowCommand], from_bus: [WindowStatus] }\n";
    assert_eq!(gateway_refused(&with(routes, "")), [GatewayProblem::NoBus]);
    let two = format!("{routes}      - {{ bus: can-fl, to_bus: [Other] }}\n");
    assert_eq!(
        gateway_refused(&with(routes, &two)),
        [GatewayProblem::ManyBuses(2)]
    );
}

#[test]
fn an_unknown_gateway_type_is_refused_by_name() {
    let err = load_yaml(&with("type: can\n", "type: lin\n")).unwrap_err();
    assert!(err.to_string().contains("lin"), "{err}");
}

#[test]
fn via_is_a_vlan_link_with_a_pinned_address() {
    let via = GatewayProblem::Via {
        via: "eth-fl".into(),
        on: "zonefl".into(),
    };
    assert_eq!(gateway_refused(&with(", ip: 10.101.0.11/24", "")), [via]);
    assert!(matches!(
        gateway_refused(&with("via: eth-fl", "via: can-fl")).as_slice(),
        [GatewayProblem::Via { .. }]
    ));
    // On the other device's link, `on` has no address there.
    assert!(matches!(
        gateway_refused(&with("    on: zonefl\n", "    on: doorfl\n")).as_slice(),
        [GatewayProblem::Via { .. }]
    ));
}

#[test]
fn the_gateway_image_is_pinned_or_local() {
    for bad in ["ghcr.io/vxedge/parts/x:1", "local/vxcangw"] {
        assert_eq!(
            gateway_refused(&with("localhost/vxedge/vxcangw:dev", bad)),
            [GatewayProblem::Image(bad.into())]
        );
    }
}

#[test]
fn routes_name_each_message_once() {
    assert_eq!(
        gateway_refused(&with(
            "from_bus: [WindowStatus]",
            "from_bus: [WindowCommand]"
        )),
        [GatewayProblem::RouteRepeated("WindowCommand".into())]
    );
    assert_eq!(
        gateway_refused(&with(
            ", to_bus: [WindowCommand], from_bus: [WindowStatus]",
            ""
        )),
        [GatewayProblem::NoRoutes("can-fl".into())]
    );
}

#[test]
fn a_second_gateway_on_one_device_and_a_taken_name_are_refused() {
    let second = "  gw-two:\n    type: can\n    on: zonefl\n    via: eth-fl\n    peer: internet\n    \
                  image: { url: localhost/g:1, kind: container }\n    \
                  routes: [{ bus: can-fl, to_bus: [Other] }]\n---\nkind: baseline";
    assert_eq!(
        gateway_refused(&with("---\nkind: baseline", second)),
        [GatewayProblem::SecondOnDevice("zonefl".into())]
    );
    let named = "services:\n  telemetry:\n    id: cangw\n    type: telemetry\n    image: { url: localhost/t:1, \
                 kind: container }\n    on: zonefl\n---\nkind: baseline";
    assert_eq!(
        gateway_refused(&with("---\nkind: baseline", named)),
        [GatewayProblem::NameTaken("zonefl".into())]
    );
}

const PROBE: &str = "measurements:\n  door-path: { kind: can-rtt-probe, from: internet, to: doorfl, \
                     request: WindowCommand, reply: WindowStatus, rate_pps: 200 }\n";

fn measured(probe: &str) -> Experiment {
    model(&with("network:\n", &format!("{probe}network:\n")))
}

/// The fields of a measurement `Plan` would refuse, with why.
fn probe_problems(probe: &str) -> Vec<(String, String)> {
    crate::measurements::problems(&measured(probe))
        .into_iter()
        .map(|p| (p.field, p.detail))
        .collect()
}

#[test]
fn a_can_probe_finds_its_slice_and_gateway_from_its_messages() {
    let m = measured(PROBE);
    assert!(crate::measurements::problems(&m).is_empty());
    let [probe] = m.measurements.as_slice() else {
        panic!("{:?}", m.measurements);
    };
    assert_eq!(probe.kind().as_str(), "can-rtt-probe");
    assert_eq!(probe.slice_in(&m).as_deref(), Some("adas"));
    CanPlan::from_model(&m, &gateway(&m), &dbcs(DBC)).unwrap();
}

#[test]
fn a_can_probe_that_no_gateway_carries_is_refused() {
    let one = |from: &str, to: &str| {
        assert_eq!(PROBE.matches(from).count(), 1, "{from}");
        let found = probe_problems(&PROBE.replace(from, to));
        let [(field, detail)] = found.as_slice() else {
            panic!("{found:?}");
        };
        (field.clone(), detail.clone())
    };
    let (field, _) = one("from: internet", "from: zonefl");
    assert_eq!(field, "measurements.door-path.from");
    // The wrong way round, a message that is not routed, and the gateway's own device.
    for (from, to) in [
        ("request: WindowCommand", "request: WindowStatus"),
        ("reply: WindowStatus", "reply: Other"),
        ("to: doorfl", "to: zonefl"),
    ] {
        let (field, detail) = one(from, to);
        assert_eq!(field, "measurements.door-path.request");
        assert!(detail.contains("no gateway carries"), "{detail}");
    }
    assert_eq!(
        one("to: doorfl", "to: nobody").0,
        "measurements.door-path.to"
    );
    assert_eq!(
        one("rate_pps: 200", "rate_pps: 0").0,
        "measurements.door-path.rate_pps"
    );
}

#[test]
fn one_can_probe_holds_a_gateway() {
    let second = PROBE
        .lines()
        .nth(1)
        .unwrap()
        .replace("door-path", "door-two");
    let found = probe_problems(&format!("{PROBE}{second}\n"));
    assert!(
        found
            .iter()
            .any(|(_, why)| why.contains("already uses gateway `gw-fl`")),
        "{found:?}"
    );
}

#[test]
fn each_probe_kind_takes_its_own_fields() {
    let parse = |text: &str| {
        let text = with(
            "network:\n",
            &format!("measurements:\n  m: {{ {text} }}\nnetwork:\n"),
        );
        load_yaml(&text).unwrap_err().to_string()
    };
    for (text, why) in [
        (
            "kind: can-rtt-probe, from: internet, to: doorfl, request: A",
            "needs `reply`",
        ),
        (
            "kind: can-rtt-probe, from: internet, to: doorfl, request: A, reply: B, slice: adas",
            "takes no `slice`",
        ),
        (
            "kind: rtt-probe, from: zonefl, to: internet",
            "needs `slice`",
        ),
        (
            "kind: rtt-probe, from: zonefl, to: internet, slice: adas, request: A",
            "takes no `request`",
        ),
    ] {
        assert!(parse(text).contains(why), "{}", parse(text));
    }
}

#[test]
fn a_message_too_short_for_a_sequence_number_stops_the_plan() {
    let m = measured(PROBE);
    let short = DBC.replace("WindowStatus: 64", "WindowStatus: 4");
    let err = CanPlan::from_model(&m, &gateway(&m), &dbcs(&short)).unwrap_err();
    assert!(
        matches!(&err, CanPlanError::ShortMessage { message, length: 4, .. } if message == "WindowStatus"),
        "{err}"
    );
}

#[test]
fn an_unknown_message_and_a_shared_id_stop_the_plan() {
    let err = plan(&with("[WindowCommand]", "[WindowComand]"), DBC).unwrap_err();
    assert!(
        err.to_string().contains("no message `WindowComand`"),
        "{err}"
    );
    let err = plan(VEHICLE, &DBC.replace("BO_ 257 ", "BO_ 256 ")).unwrap_err();
    assert!(matches!(err, CanPlanError::SameId { .. }), "{err}");
}

/// A CAN channel rides the bus, and the reachability check applies to it.
#[test]
fn a_can_channel_is_carried_by_the_bus() {
    let channel = |by: &str| {
        with(
            "---\nkind: baseline",
            &format!(
                "channels:\n  - {{ id: window, from: zone-fn, to: [door-fn], protocol: can, \
                 carried_by: [{by}] }}\n---\nkind: baseline"
            ),
        )
    };
    model(&channel("can-fl"));
    assert!(load_yaml(&channel("eth-fl")).is_err());
}

#[test]
fn ids_that_shorten_to_one_name_are_refused_with_both() {
    let mut m = model(VEHICLE);
    // Differ only in case, which an interface name does not keep.
    m.entities[0].links[1].endpoints[0].node = "ECU".into();
    m.entities[0].links[1].endpoints[1].node = "ecu".into();
    let c = name_collision(&m, Instance::FIRST).unwrap();
    assert_eq!(
        (c.first.as_str(), c.second.as_str()),
        ("ECU:can0", "ecu:can0")
    );
}

/// Pinned: a changed id would leave a probe and a running gateway on different streams.
#[test]
fn stream_ids_do_not_change() {
    assert_eq!(
        stream_id("vx-can-01", "can-fl", "to_bus"),
        0xdaec_d771_bcc3_7063
    );
    assert_eq!(
        stream_id("vx-can-01", "can-fl", "from_bus"),
        0x129b_4aa7_7515_db8c
    );
    // The parts are delimited, so moving a character between them is another stream.
    assert_ne!(stream_id("a", "bc", "d"), stream_id("ab", "c", "d"));
}

fn package(name: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::Builder::new().prefix(name).tempdir().unwrap();
    for (path, text) in files {
        let file = root.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    root
}

#[test]
fn the_dbc_is_read_from_the_folder_and_covered_by_its_digest() {
    let dir = package("ok", &[("main.yaml", VEHICLE), ("assets/zone-fl.dbc", DBC)]);
    let m = crate::model::load_dir(dir.path()).unwrap();
    assert_eq!(load_dbcs(Some(dir.path()), &m).unwrap().len(), 1);
    let before = crate::Workspace::identity(dir.path()).unwrap().value;
    std::fs::write(dir.path().join("assets/zone-fl.dbc"), format!("{DBC}\n")).unwrap();
    assert_ne!(
        before,
        crate::Workspace::identity(dir.path()).unwrap().value
    );
}

#[test]
fn a_dbc_that_is_missing_ignored_or_outside_is_refused() {
    let missing = package("missing", &[("main.yaml", VEHICLE)]);
    let err = crate::model::load_dir(missing.path()).unwrap_err();
    assert!(err.to_string().contains("cannot read"), "{err}");

    let ignored = package(
        "ignored",
        &[
            ("main.yaml", VEHICLE),
            ("assets/zone-fl.dbc", DBC),
            (".vxpignore", "*.dbc\n"),
        ],
    );
    let err = crate::model::load_dir(ignored.path()).unwrap_err();
    assert!(err.to_string().contains(".vxpignore"), "{err}");

    let outside = package("outside", &[("zone.dbc", DBC)]);
    let linked = package("linked", &[("main.yaml", VEHICLE), ("assets/x", "")]);
    std::os::unix::fs::symlink(
        outside.path().join("zone.dbc"),
        linked.path().join("assets/zone-fl.dbc"),
    )
    .unwrap();
    let err = crate::model::load_dir(linked.path()).unwrap_err();
    assert!(err.to_string().contains("leaves the package"), "{err}");

    let err = load_dbcs(None, &model(VEHICLE)).unwrap_err();
    assert!(matches!(err, CanPlanError::NoFolder { .. }), "{err}");
}

#[test]
fn the_gateway_image_is_one_of_the_member_images() {
    let m = model(VEHICLE);
    let images: Vec<&str> = m.member_images().collect();
    assert_eq!(images, ["localhost/vxedge/vxcangw:dev"]);
}

/// A vendored vehicle brings its DBC along: without it the copy could not plan (`pkg vendor`).
#[test]
fn vendoring_a_vehicle_copies_its_dbc() {
    let (_, rest) = VEHICLE.split_once("---\n").unwrap();
    let source = package(
        "src",
        &[("vehicle.yaml", rest), ("assets/zone-fl.dbc", DBC)],
    );
    let descriptor = "schema: vxp/1\nid: acme/can-01\nversion: 0.1.0\nentry: main.yaml\n";
    let (experiment, _) = VEHICLE.split_once("---\n").unwrap();
    let dest = package(
        "dst",
        &[("main.yaml", experiment), ("vxp.yaml", descriptor)],
    );
    let tracked = ["vehicle.yaml".to_string(), "assets/zone-fl.dbc".to_string()];
    crate::pkg::vendor(
        dest.path(),
        source.path(),
        "acme/cars/vehicle",
        false,
        "test",
        Some(&tracked),
    )
    .unwrap();
    let copied = std::fs::read_to_string(dest.path().join("assets/zone-fl.dbc")).unwrap();
    assert_eq!(copied, DBC);
}
