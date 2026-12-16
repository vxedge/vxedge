//! A container node's ends of its CAN buses (`kind: can`, `ARCHITECTURE.md` §6.0.1).
//!
//! # Who makes the pair
//!
//! A veth keeps one end on the host, so the gateway can see a port exists. A `vxcan` pair does
//! not: once both nodes are up, both ends are inside containers, and a host listing shows
//! nothing. So no separate step makes buses. Each node attaches its own end, after its namespace
//! exists and before its payload starts ([`attach`]):
//!
//! 1. the interface is in its namespace: nothing to do;
//! 2. its end waits on the host, left there by the other node: move it in;
//! 3. neither: make the pair, take one end, and give the other node its end if that node is up,
//!    or leave it on the host if not.
//!
//! The third rule's second half is what makes a recreated container converge in one `up` in
//! either order. A pair dies with either namespace, so the node that was not recreated has lost
//! its end as well, and `up` may already have passed it.

use std::time::Duration;

use super::backend::{ZoneBackendError, nl, node_netns, wait_until};
use super::plan::NodePlan;
use crate::can::{CANFD_MTU, CanAttachment};
use crate::gateway::netlink;
use crate::gateway::netops::Shell;

/// How long to wait for the kernel to finish removing a pair whose namespace is gone.
const PAIR_GONE_TIMEOUT: Duration = Duration::from_secs(5);

/// Put every bus end of `np` into its namespace `ns`, up. Idempotent.
pub(super) fn attach(sh: &Shell, np: &NodePlan, ns: &str) -> Result<(), ZoneBackendError> {
    let host = sh.netns.as_deref();
    for bus in &np.can {
        if netlink::link_exists(Some(ns), &bus.interface) {
            netlink::link_up(Some(ns), &bus.interface).map_err(|e| nl(np, e))?;
            continue;
        }
        if netlink::link_exists(host, &bus.host_end) {
            place(sh, np, &bus.host_end, &bus.interface, ns)?;
            continue;
        }
        let peer_ns = node_netns(&bus.peer_node, bus.peer_has_image);
        wait_gone(sh, np, bus, peer_ns.as_deref())?;
        netlink::add_vxcan_pair(host, &bus.host_end, &bus.peer_end, CANFD_MTU)
            .map_err(|e| creation_failed(np, bus, e))?;
        place(sh, np, &bus.host_end, &bus.interface, ns)?;
        if let Some(peer_ns) = peer_ns {
            place(sh, np, &bus.peer_end, &bus.peer_interface, &peer_ns)?;
        }
    }
    Ok(())
}

/// A kernel without the module answers only `Operation not supported`, so name the module.
fn creation_failed(
    np: &NodePlan,
    bus: &CanAttachment,
    e: netlink::NetlinkError,
) -> ZoneBackendError {
    let missing = crate::package::kernel_lacks_can();
    if missing.is_empty() {
        return nl(np, e);
    }
    ZoneBackendError::Runtime {
        node: np.node_id.clone(),
        detail: format!(
            "cannot make CAN bus `{}`: this kernel has no {} module ({e})",
            bus.link,
            missing.join(" or ")
        ),
    }
}

/// Move one end into `ns` under its port's name and bring it up.
fn place(
    sh: &Shell,
    np: &NodePlan,
    host_end: &str,
    interface: &str,
    ns: &str,
) -> Result<(), ZoneBackendError> {
    netlink::move_to_netns(sh.netns.as_deref(), host_end, ns).map_err(|e| nl(np, e))?;
    netlink::rename_link(Some(ns), host_end, interface).map_err(|e| nl(np, e))?;
    netlink::link_up(Some(ns), interface).map_err(|e| nl(np, e))
}

/// Wait until nothing of `bus`'s old pair is left on the host or in the other node. The kernel
/// removes a namespace's links some time after the namespace itself, and until then the other
/// node still shows an interface that is about to go.
fn wait_gone(
    sh: &Shell,
    np: &NodePlan,
    bus: &CanAttachment,
    peer_ns: Option<&str>,
) -> Result<(), ZoneBackendError> {
    let gone = wait_until(PAIR_GONE_TIMEOUT, || {
        !netlink::link_exists(sh.netns.as_deref(), &bus.peer_end)
            && peer_ns.is_none_or(|ns| !netlink::link_exists(Some(ns), &bus.peer_interface))
    });
    if gone {
        return Ok(());
    }
    Err(ZoneBackendError::Runtime {
        node: np.node_id.clone(),
        detail: format!(
            "the other end of CAN bus `{}` is still there {} s after this node's end went. \
             Something may hold the old namespace open: stop it, or run `zone down` on both nodes, \
             then `up` again",
            bus.link,
            PAIR_GONE_TIMEOUT.as_secs()
        ),
    })
}

/// Finish what removing `np`'s namespace started: delete an end that never left the host, which
/// takes its pair with it, and wait for the rest to go, so an `up` straight after finds none of it.
pub(super) fn detach(sh: &Shell, np: &NodePlan) -> Result<(), ZoneBackendError> {
    for bus in &np.can {
        netlink::delete_link(sh.netns.as_deref(), &bus.host_end).map_err(|e| nl(np, e))?;
        wait_gone(
            sh,
            np,
            bus,
            node_netns(&bus.peer_node, bus.peer_has_image).as_deref(),
        )?;
    }
    Ok(())
}

/// Whether every bus end of `np` is in `ns`, up and at the CAN FD frame size.
pub(super) fn is_attached(np: &NodePlan, ns: &str) -> bool {
    np.can.iter().all(|bus| {
        netlink::link_mtu_up(Some(ns), &bus.interface)
            .is_ok_and(|state| state == Some((CANFD_MTU, true)))
    })
}
