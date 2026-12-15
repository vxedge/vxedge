//! Integration test: CAN buses (`kind: can`, `ARCHITECTURE.md` §6.0.1) between container nodes
//! that run no image, so a node is a bare network namespace and the test needs no Podman socket.
//! It proves the bus: that both ends arrive whichever node comes first, that frames cross
//! unchanged, that a lost pair is rebuilt around the node that kept running, and that nothing is
//! left.
//!
//! It needs no root. Everything happens in a user, mount and network namespace of its own, so it
//! never touches the host's network. The `vxcan` and `can_raw` modules must be loaded already: a
//! user namespace cannot load one.
//!
//! Run with:
//!   BIN=$(cargo test -p vxedge-core --test can_netns --no-run --message-format=json \
//!     | jq -r 'select(.target.name=="can_netns" and .executable) | .executable')
//!   podman unshare unshare -nm sh -ec \
//!     'mount -t tmpfs tmpfs /run; mkdir /run/netns; exec "$0" --ignored --nocapture' "$BIN"

#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::Command;

use vxedge_core::gateway::{GatewayPlan, Shell};
use vxedge_core::instance::Instance;
use vxedge_core::zones::backend::NodeState;
use vxedge_core::zones::{
    NodePlan, foreign_objects, node_down, node_status, node_up, plan_nodes_from_model,
};

const WORKSPACE: &str = r#"
kind: experiment
id: exp-can
vehicles: [veh]
network:
  slices: [{ id: adas, mode: vlan, vlan: 101 }]
---
kind: vehicle
id: veh
zones: { front-left: {} }
devices:
  left:  { role: ecu, zone: front-left, backend: container }
  right: { role: ecu, zone: front-left, backend: container }
links:
  - id: can-fl
    kind: can
    endpoints: [left:can0, right:can7]
    dbc: assets/zone-fl.dbc
"#;

/// Receives on one end while sending on the other, and prints what arrived: the raw frame, whose
/// first word is the id with its flags, then length, flags and payload.
const CROSS: &str = r#"
import os, socket, struct, sys
src, sif, dst, dif = sys.argv[1:5]
def sock(ns, dev):
    os.setns(os.open("/run/netns/" + ns, os.O_RDONLY), 0x40000000)
    s = socket.socket(socket.AF_CAN, socket.SOCK_RAW, socket.CAN_RAW)
    s.setsockopt(socket.SOL_CAN_RAW, socket.CAN_RAW_FD_FRAMES, 1)
    s.bind((dev,))
    s.settimeout(2)
    return s
tx, rx = sock(src, sif), sock(dst, dif)
EXT = 0x80000000
frames = [
    struct.pack("=IB3x8s", 0x123, 3, b"\x01\x02\x03"),
    struct.pack("=IB3x8s", 0x123 | EXT, 8, bytes(range(8))),
    struct.pack("=IBB2x64s", 0x100, 64, 1 | 4, bytes(range(64))),
    struct.pack("=IBB2x64s", 0x1ABCDEF0 | EXT, 12, 4, bytes(range(12))),
]
for f in frames:
    tx.send(f)
    got = rx.recv(128)
    if got != f:
        sys.exit(f"sent {f.hex()}\n got {got.hex()}")
print(len(frames))
"#;

fn ip(args: &[&str]) -> String {
    let out = Command::new("ip").args(args).output().expect("ip runs");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `(name, ifindex, mtu, up)` of the CAN interfaces in `ns`, or of the host's when `None`.
fn can_links(ns: Option<&str>) -> Vec<(String, u64, u64, bool)> {
    let mut args = match ns {
        Some(ns) => vec!["-n", ns],
        None => Vec::new(),
    };
    args.extend(["-j", "link", "show", "type", "vxcan"]);
    let links: Vec<serde_json::Value> = serde_json::from_str(&ip(&args)).unwrap_or_default();
    links
        .iter()
        .filter(|l| l["ifname"].is_string())
        .map(|l| {
            let up = l["flags"].as_array().unwrap().iter().any(|f| f == "UP");
            (
                l["ifname"].as_str().unwrap().to_string(),
                l["ifindex"].as_u64().unwrap(),
                l["mtu"].as_u64().unwrap(),
                up,
            )
        })
        .collect()
}

struct Bus {
    sh: Shell,
    left: NodePlan,
    right: NodePlan,
    runtime: PathBuf,
}

impl Bus {
    fn up(&self, np: &NodePlan) {
        node_up(&self.sh, np, &self.runtime, &self.runtime).unwrap_or_else(|e| panic!("{e}"));
    }

    fn down(&self, np: &NodePlan) {
        node_down(&self.sh, np, &self.runtime).unwrap_or_else(|e| panic!("{e}"));
    }

    fn state(&self, np: &NodePlan) -> NodeState {
        node_status(&self.sh, np, &self.runtime)
    }

    /// Both ends are in place and frames cross, both ways.
    fn assert_works(&self) {
        for np in [&self.left, &self.right] {
            assert_eq!(self.state(np), NodeState::Up, "{}", np.node_id);
            let links = can_links(Some(&np.runtime_name()));
            let [(name, _, mtu, up)] = links.as_slice() else {
                panic!("{}: {links:?}", np.node_id);
            };
            assert_eq!((name, *mtu, *up), (&np.can[0].interface, 72, true));
        }
        assert_eq!(can_links(None), [], "no end is left on the host");
        for (a, b) in [(&self.left, &self.right), (&self.right, &self.left)] {
            let (src, dst) = (a.runtime_name(), b.runtime_name());
            let out = Command::new("python3")
                .args(["-c", CROSS, &src, &a.can[0].interface])
                .args([&dst, &b.can[0].interface])
                .output()
                .expect("python3 runs");
            assert!(
                out.status.success(),
                "{src} to {dst}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "4");
        }
    }
}

#[test]
#[ignore = "needs its own user, mount and network namespace, the vxcan module, iproute2 and \
            python3 (see module docs)"]
fn a_bus_converges_from_every_state_and_leaves_nothing() {
    let own: Vec<String> = std::fs::read_dir("/sys/class/net")
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n != "lo")
        .collect();
    let links = ip(&["-o", "link"]);
    assert_eq!(
        links.lines().count(),
        1,
        "run this in a network namespace of its own (see module docs); /sys shows {own:?}"
    );

    let model = vxedge_core::model::load_yaml(WORKSPACE).expect("workspace loads");
    let plan = GatewayPlan::from_model(&model, Instance::FIRST).unwrap();
    assert!(plan.endpoints.is_empty(), "no Ethernet port is planned");
    let nodes = plan_nodes_from_model(&model, &plan, Path::new("/")).unwrap();
    let [left, right] = <[NodePlan; 2]>::try_from(nodes.clone()).unwrap();
    let runtime = std::env::temp_dir().join(format!("vxcan-{}", std::process::id()));
    std::fs::create_dir_all(&runtime).unwrap();
    let bus = Bus {
        sh: Shell {
            netns: None,
            escalate: false,
        },
        left,
        right,
        runtime,
    };
    let (l, r) = (&bus.left, &bus.right);

    // One node up: the other's end waits on the host, under a name this run's checks know.
    bus.up(l);
    assert_eq!(bus.state(l), NodeState::Up);
    assert_eq!(bus.state(r), NodeState::Down);
    assert_eq!(can_links(None).len(), 1);
    assert_eq!(can_links(None)[0].0, r.can[0].host_end);

    // Down again before the second ever came: the waiting end goes with it.
    bus.down(l);
    assert_eq!(can_links(None), []);

    bus.up(l);
    bus.up(r);
    bus.assert_works();

    // A second `up` changes nothing: the same interfaces, by index.
    let index = |np: &NodePlan| can_links(Some(&np.runtime_name()));
    let before = (index(l), index(r));
    bus.up(l);
    bus.up(r);
    assert_eq!((index(l), index(r)), before);

    // One node recreated, the other left running, each way round. One `up` of the recreated node
    // is enough, since `up` of the other may already have passed.
    for np in [l, r] {
        bus.down(np);
        assert_eq!(bus.state(np), NodeState::Down);
        bus.up(np);
        bus.assert_works();
    }

    // The namespace removed behind vxedge's back, so nothing waited for the old pair to go.
    for np in [l, r] {
        ip(&["netns", "del", &np.runtime_name()]);
        bus.up(np);
        bus.assert_works();
    }

    // An end set down by hand is not up, and `up` repairs it.
    ip(&["-n", &l.runtime_name(), "link", "set", "can0", "down"]);
    assert_eq!(bus.state(l), NodeState::Down);
    bus.up(l);
    bus.assert_works();

    bus.down(l);
    bus.down(r);
    bus.down(r); // idempotent
    assert_eq!(can_links(None), []);
    assert_eq!(ip(&["-o", "link"]).lines().count(), 1, "only loopback left");
    assert_eq!(ip(&["netns", "list"]).trim(), "");
    assert_eq!(
        foreign_objects(Instance::FIRST, &nodes),
        Vec::<String>::new()
    );
    std::fs::remove_dir_all(&bus.runtime).unwrap();
}
