# Changelog

All notable changes to this repo are documented here. Format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versioning follows
[Semantic Versioning](https://semver.org/) — see `docs/VERSIONING.md` in the `docs` repo.

## [Unreleased]

### Fixed

- A scrape target on a container node is read: vxedged's exporter serves
  `/runs/<slot>/targets/<host:port>/metrics`, which fetches the target inside the node's network namespace, and
  `entities.json` names that page as the target's `scrape_via`. The host has no address on a VLAN slice, so a
  telemetry service that dialed the node's address timed out and every node-exporter series was a gap. Only a target
  the run declares, on a container node, is served: any other is a 404, and a target that does not answer is a 502,
  so it stays a failed scrape. vxtelemetry 0.13.0 reads `scrape_via`.

## [0.37.0] - 2026-12-24

Campaign execution profiles and a readiness check: the daemon can refuse to run a campaign outside a dedicated CPU
partition, and `campaign readiness` reports what would stop a pinned package without starting a job. The default
profile, `development`, keeps the existing scheduling and continue-on-failure behaviour. vxAPI is additive: one new
RPC. A campaign start retried with the same `request_id` is now matched more strictly. Wasmtime 50.0.5 for security
advisories.

The partition checks are tested against fixtures. No campaign has run on a dedicated partition yet.

### Added

- `CampaignService.ExperimentReadiness`, and `vxedge campaign readiness --digest <digest> [--profile <profile>]`,
  check a package against its expected digest and report the host checks, plan problems and trial count. It reserves
  nothing and starts no job, and a campaign start checks the host again (#242).
- Campaign execution profiles, set for the daemon with `VXEDGE_EXECUTION_PROFILE`: `development` (the default),
  `controlled` and `scientific`. The last two (#241):
  - need a dedicated CPU partition (cgroup v2), and record its CPUs and CPU pressure before and after each trial;
  - need the container inventory to answer within 5 seconds, when the experiment uses containers;
  - stop at the first failed trial, and withhold the verdict of an incomplete campaign.

  `scientific` also needs a locked package and an isolated partition of whole cores.

### Changed

- A campaign start that repeats a `request_id` is refused unless the execution profile, the lock setting and the
  package digest match the first start, as well as the campaign profile (#241).
- When a trial fails and its teardown fails too, the trial's error reports both (#241).

### Fixed

- A restarted daemon restores the host's recorded runs without needing sudo to check that their bridge exists.
  Named network namespaces keep their own link lookup (#241).

### Security

- `vxcapsule` pins Wasmtime and `wasmtime-wasi` 50.0.5 (from 50.0.4), for RUSTSEC-2026-0691, RUSTSEC-2026-0692 and
  RUSTSEC-2026-0693 (#241).

## [0.36.0] - 2026-12-16

CAN FD zone buses (in build): a `kind: can` link between two container devices, a vehicle's `gateways` that route
DBC messages between a bus and a VLAN slice through `vxcangw` (vxagents 0.3.0), and the `can-rtt-probe`
measurement. Additive: new manifest fields, a new stage, event, resource kind and host capability; existing
manifests plan as before. Wasmtime 50.0.4 and `serde_json` 1.0.157 for security advisories.

### Added

- CAN FD zone buses (`kind: can`, ARCHITECTURE.md §6.0.1, in build): a link joins two container devices with a `vxcan`
  pair, and an entry of the vehicle's new `gateways` block routes the DBC messages it lists to a VLAN slice, as IEEE
  1722 ACF-CAN in UDP. A device with a bus and no slice link now starts, with no Ethernet port. The DBC must be
  inside the package, and `pkg vendor` copies it (#238).
- The `can-rtt-probe` measurement (§6.0.3) sends a CAN request from the uplink side through a gateway and times the
  ECU's reply. It is a message-path test: the ECU must run a program that copies the payload back. It runs the
  host's `vxcangw`, found on `PATH` or named with `--vxcangw-bin`, which a run's `tools.json` now lists (#238).
- `up` and `down` have a `can-gateway` stage (`EXPERIMENT_STAGE_CAN_GATEWAY`), with `can-gateway.up` and
  `can-gateway.down` events and a `RESOURCE_KIND_CAN_GATEWAY` status component. `HostCapabilities.can` says whether
  the kernel has `vxcan` and `can_raw`; `Plan` and `up` refuse a bus without them
  (`ERROR_REASON_HOST_REQUIREMENT_UNMET`) (#238).

### Changed

- `NodePlan` keeps a node's Ethernet port in one optional field, `ethernet`. No plan changes for an existing
  manifest (#238).
- The Cloud Hypervisor backend was tested with v55.0 using the existing client, including root and
  unprivileged guest networking tests. v55.0 requires Linux kernel 6.8 or newer (#231).

### Security

- `vxcapsule` pins Wasmtime 50.0.4 (from 50.0.3), which fixes RUSTSEC-2026-0633 to -0644 and -0646 to -0648.
  RUSTSEC-2026-0645 affects only Wasmtime 51.
- `serde_json` 1.0.157, for RUSTSEC-2026-0649, -0650 and -0659.
- `serde` 1.0.230 and `pin-project-lite` 0.2.19 replace releases that were yanked from crates.io (#236).

## [0.35.1] - 2026-12-01

`url` 2.5.9 for RUSTSEC-2026-0592. A manifest with a `kind: vxlan` tunnel and `network.data_plane: ovs` now fails
validation, because an OVS bridge does not accept the tunnel's port: use `kernel-bridge`, the default. No RPC or
message changes.

### Changed

- `README.md` names the gate schedule, gPTP time sync and the `vxcapsule` crate; `AGENTS.md` says every zone
  backend (#225).
- A `kind: vxlan` tunnel with `network.data_plane: ovs` is refused, at validation and, for a hand-built plan,
  before the gateway creates anything. The gateway attaches the tunnel as a Linux bridge port, which an OVS bridge
  does not accept: the kernel answers `Operation not supported`. WireGuard tunnels are unaffected
  (#227, #228).

### Security

- `url` 2.5.9, for RUSTSEC-2026-0592: `Url::origin()` on nested `blob:` URLs overflowed the stack. vxedge reaches
  it through bollard, cloud-hypervisor-client and wasmtime-wasi (#226).

## [0.35.0] - 2026-11-21

A VM bundle can carry its guest's whole system as a root disk: `backend: qemu-microvm` boots it from a snapshot
and addresses the guest with the kernel's `ip=`, so a full distribution runs as a zone guest. `vxcapsule` pins
Wasmtime 50.0.3 for RUSTSEC-2026-0587. No RPC or message changes.

### Added

- A VM bundle may carry its guest's whole system as a root disk, `rootfs.img`, beside `vmlinuz` (ARCHITECTURE.md §9).
  `backend: qemu-microvm` boots it as `/dev/vda` from a snapshot, so the image is never written, and sets the
  guest's address with the kernel's own `ip=` on `eth0`, since a distribution's init reads no `vx.ip=`. A bundle
  with a root disk needs no `initrd.img`. libvirt and cloud-hypervisor refuse such a bundle. The `zones_qemu_microvm`
  integration test can prove a guest by ICMP echo (`VXEDGE_TEST_PROOF=icmp`) and wait for a console line
  (`VXEDGE_TEST_SERIAL_READY`), and expects `virt` for an aarch64 bundle (#221).

### Security

- `vxcapsule` pins Wasmtime 50.0.3 (from 50.0.2), the release that fixes RUSTSEC-2026-0587, a WASI filesystem
  sandbox escape through a drive-prefixed path component. The flaw is in Wasmtime's Windows path handling; vxedge
  runs on Linux, and the bump clears the advisory check (#222).

## [0.34.2] - 2026-11-19

Fix. An attach adapter learns the slot of the run it serves, so a vehicle with an attach node no longer blocks a
second vehicle from coming up beside it. No RPC or message changes.

### Fixed

- An attach adapter's commands get `VX_SLOT`, the slot of the run they serve, so a platform whose guest carries the
  `vx.node=` marker can carry `vx.slot=` beside it. Without it, the host scan read such a guest as no run's and
  refused every other vehicle's `up` on the host while that one was up (#212).

## [0.34.1] - 2026-11-19

Fixes. An ingress impairment on the OVS data plane stays installed instead of being removed by ovs-vswitchd during
`up`. A service placed on a device reads as running, and comes down, after its workspace moved. wasmtime moves to
50.0.2 for the advisories published 2026-11-19. No RPC or message changes.

### Security

- wasmtime and wasmtime-wasi move to 50.0.2 for RUSTSEC-2026-0566 to RUSTSEC-2026-0573 (#209). Only wasmtime and
  cranelift crates change, by patch releases.

### Fixed

- **An ingress impairment on the OVS data plane stays installed (#199).** ovs-vswitchd deletes
  the `ingress` qdisc of a port it manages after a link event on that port, so the redirect
  that carries a link's device→bridge impairment was removed during `up` or as soon as the
  zone's end came up. Inbound traffic then crossed the link unimpaired while status reported
  the impairment installed. The redirect now hangs off a `clsact` qdisc, which OVS leaves
  alone, on both data planes. Status now also requires the access port's redirect, not only
  the IFB's netem, so a lost redirect reads as an impairment not installed.
- A service placed on a device (`on:`) whose workspace moved since `up` read as not running in status, and its
  `down` left the container to the device's own teardown. Status and `down` resolved the service's local artifact
  store to find its container, and that store moved with the workspace. They now find the container by name alone.

## [0.34.0] - 2026-11-19

A run comes down as it was brought up. `up` records the manifest it provisioned, and `down`, status, the fleet
view and a restarted daemon read the run from that record rather than from its workspace. A workspace edited,
moved or deleted since `up` no longer leaves its run stuck, and `ERROR_REASON_WORKSPACE_CHANGED` is no longer
returned. A `down` whose manifest is not the run's is refused instead of taking down the one run up. No RPC or
message changes.

### Changed

- **A run comes down as its `up` brought it up (X0.8).** `up` already wrote the manifest it
  provisioned to the run's directory, `runs/<s>/manifest.yaml`; it now fails rather than run
  without it, and records a bare vehicle's id in `active.json`. Experiment and vehicle `down` and
  status, `RunService.Status` and `.Down`, and a restarted daemon now read the run from that
  manifest instead of re-reading its workspace. A workspace edited since `up` comes down as what
  is running rather than as the new file; a moved or deleted one, and an inline manifest, come
  down by run id or through `vxedge runs down`, where they answered `ERROR_REASON_WORKSPACE_INVALID`
  before. Their stages are handed the recorded manifest without the workspace once it is gone.
  `vxedge experiment down --run <id>` and `status --run <id>` no longer need to run inside a
  workspace. A restarted daemon restores such runs too, so `ERROR_REASON_WORKSPACE_CHANGED` is no
  longer returned. With no `run` named, the `manifest` on a `down` or status picks the run and
  must still resolve, and an inline one must declare that run's workspace: a mistyped path or
  another workspace's document is refused rather than taking down the one run up. A run whose
  manifest was not recorded refuses its `down` with `ERROR_REASON_WORKSPACE_INVALID`. The experiment verbs refuse a bare vehicle's run, and
  the vehicle verbs an experiment's, with `ERROR_REASON_WRONG_WORKSPACE`. `down` removes the
  manifest after `active.json`, and leaves a campaign's `reserved.json` alone. A run brought up
  by an earlier daemon has no vehicle id recorded, so it reads as an experiment's until its next
  `up`; `vxedge runs down` takes it down.

## [0.33.0] - 2026-11-18

The fleet view: `RunService.Status` reads every run on the host in one call, or the named ones, and
`RunService.Down` takes several runs down as one `run.down` job, with each run's teardown as a child job. A run
that is not up comes back as an entry with `error_reason` rather than failing the call, and a slot a campaign holds
refuses the whole teardown before anything is touched. The CLI adds `vxedge runs status` and `vxedge runs down`.
Only the run a lifecycle job acts on now reads `STAGING`, and a gateway `apply` no longer fails when the access
port's ingress qdisc is already gone. vxAPI gains the two RPCs and their messages; no existing RPC or message changes.

### Added

- **The fleet view (Track F, `ARCHITECTURE.md` §5).** `RunService` gains two RPCs:
  - `Status` returns every run's status in one call, or the named runs'. Each `RunStatus` holds the run, its
    rollup, components, gateway and typed nodes. A named run that is not up, or a run whose status cannot be read,
    is an entry with `error_reason` and `error_message`, not a refusal.
  - `Down` takes the named runs, or every run with `all`, down as one `run.down` job, one after another and best
    effort. Each run's own `experiment.down` or `vehicle.down` is a child job carrying its `run_id`, so
    `JobService.List` with the parent's id gives each run's outcome. A slot a running campaign holds refuses the
    whole call with `ERROR_REASON_HELD_BY_RUN`, naming every such slot, before anything is touched.
  - The CLI adds `vxedge runs status [RUN…]` and `vxedge runs down (--all | RUN…)`.

### Changed

- Only the run a lifecycle job acts on reads `STAGING` in `RunService.Get` and `List`. Until now, any lifecycle
  job made every run read `STAGING`. A job that names no single run, such as `run.down`, still does.

### Fixed

- A gateway `apply` that finds the access port's ingress qdisc already gone no longer fails: `tc` reports that
  case as `Invalid handle`, which now reads as already absent for that one command.

## [0.32.0] - 2026-11-18

Each run's uplink side gets a network namespace of its own, `vxh<s>`, so two runs can use the same far-side
subnets and two copies of one measuring experiment run at once. The uplink stays on the bridge, so slice
shaping is unchanged. Traffic to a container whose zone is down now crosses the bridge and the uplink instead
of loopback, `down` stops a run's measurements and traffic before its nodes, and a traffic profile on a VM's
tap is refused. A `from: host` measurement now sends from `vxh<s>` and reads about 1.7 µs lower at p50 than on
0.31.0 (details under Changed), so allow for that offset when comparing reruns. Scripts that reach a far side
from the host now enter it with `ip netns exec vxh<s>`, and `up` needs `CAP_SYS_ADMIN` or a sudo rule for
`ip netns add`. vxAPI is unchanged.

### Changed

- vxedge is described as a virtual vehicle with environmental parity, for packaged, measured SDV experiments;
  5G slicing is one family of its measured cases. `README.md`, the `CITATION.cff` title, abstract and keywords,
  and the `vxedge --help` description use the wording registered in `docs/FACTS.md` (`project.summary`,
  `project.description`). No identifier, API or result changes.
- Each run's uplink side lives in a network namespace of its own, `vxh<s>` (`ARCHITECTURE.md` §6.0.5). It holds
  the uplink peer `vxup<s>p`, its VLAN subinterfaces, every far side on them (a `to: internet` reflector, a
  `from: host` sender, a traffic profile's far side) and the processes on those far sides. The uplink `vxup<s>`
  stays on the bridge, so a slice's queue still shapes everything that crosses it.
  - Two runs may use the same far-side subnets, so two copies of one measuring experiment run at once. Far sides
    leave the host-wide resources, and two runs' probe senders no longer share a metrics port on the host's
    loopback.
  - The host no longer reaches a far side directly: scripts enter it with `ip netns exec vxh<s>`, and leak checks
    should list `vxh` names.
  - Every `up` enters the namespace. A daemon without `CAP_SYS_ADMIN` is refused before anything is created, and
    a missing sudo rule for `ip netns add` fails the same way. Both carry `ERROR_REASON_HOST_REQUIREMENT_UNMET`
    and name what is missing.
  - A measurement whose metrics cannot be read is logged with the reason instead of being left out silently.
  - A `from: host` measurement now sends from `vxh<s>`. On a same-day comparison (exp-002's container arm,
    4 trials per build at 1000 pps for 60 s), its p50 is 36.6 µs (IQR 0.9) against 38.3 µs (IQR 0.4) on 0.31.0,
    so compare reruns against numbers taken with 0.31.0 or earlier with that offset in mind.
- A traffic profile whose end is a VM's tap is refused with `ERROR_REASON_WORKSPACE_INVALID`. A tap is the
  bridge port itself, so an address on it sent into the guest, and vxedge runs no generator inside a guest.
- A traffic profile whose container device's zone is down still puts that end's address on the host. Its traffic
  now crosses the bridge, the access port and the uplink to the far side. Until now both ends were host addresses,
  so that traffic went over loopback. `TrafficService.Up` refuses the profile with `ERROR_REASON_HELD_BY_RUN`
  when another run's end holds an address in that /24.

### Fixed

- `experiment down` and `vehicle down` stop the run's measurements and traffic profiles before its nodes and
  gateway. A sender still running inside a node held its namespace open, so the node's teardown failed; one on
  the host kept sending after the run was gone, and a host-side reflector was never stopped.
- `vxedge --json` prints a failed job's `error_reason`, and the human output adds a `reason:` line. Both were
  dropped, so a job that failed after it started showed only its sentence.

## [0.31.0] - 2026-11-16

Several runs on one host. Each run holds an instance slot, `0`–`9` then `a`–`z`, that every host object it
creates carries, and keeps its files in `<runtime-dir>/runs/<s>/`. Another workspace's `up` takes the next
free slot instead of being refused, a verb that names no run acts on its workspace's run, and a campaign
holds its slot from start to end while its trials wait their turn for the lifecycle claim. vxAPI stays
`vxedge.v1`, with `instance` and `RunRef run` fields and two new error reasons, `ERROR_REASON_RUN_AMBIGUOUS`
and `ERROR_REASON_HELD_BY_RUN`. Host object names change, so scripts that address them directly need the
new names (listed under Changed). `pkg lock` now pins published check tool images. Pairs with vxtelemetry
0.11.0, which scrapes each run's own exporter page and records the slot in `metadata.json`.

### Added

- Several runs on one host (`ARCHITECTURE.md` §5.2, §6.0.5). Each run holds an instance slot, `0`–`9` then
  `a`–`z`, and keeps its files in its own directory, `<runtime-dir>/runs/<s>/`: its record, manifest, 5G and
  gPTP config, check output, measurement and traffic pidfiles, telemetry ingest, `collect.log` and `tools.json`.
  - `up` keeps the workspace's own run's slot, or takes the one `instance` names
    (`VehicleUpRequest`, `GatewayUpRequest`, `ExperimentUpRequest`, `CampaignStartRequest`; `--instance` on
    the CLI), or the lowest free one. `Run.instance` reports it, and `RunService.List` returns every run.
  - A verb that names no run acts on its workspace's run, or on the only run. When more than one matches it is
    refused with the new `ERROR_REASON_RUN_AMBIGUOUS`, which lists the runs. `VehicleDownRequest`,
    `VehicleStatusRequest`, `GatewayDownRequest`, `GatewayStatusRequest`, `ExperimentDownRequest` and
    `ExperimentStatusRequest` gain a `RunRef run`, and the CLI takes a global `--run <run id>`.
    `vxedge runs` lists the host's runs.
  - Another workspace's `up` takes another slot instead of being refused as `ERROR_REASON_WRONG_WORKSPACE`. A
    verb whose workspace has no run while others do is refused as `ERROR_REASON_NO_ACTIVE_RUN`, never acted
    on another run.
  - What one host has once is held by one run: `s-nssai` slices, overlapping host-side addresses (traffic and
    measurement far sides, host-side peers), a WireGuard listen port, a VXLAN VNI and port, an adopted host
    interface. A second run that declares one, or asks for a slot another run holds, is refused with the new
    `ERROR_REASON_HELD_BY_RUN`, naming the holder.
  - A campaign holds its slot from start to end, so its trials keep their names, and another `up` between two
    trials skips it. The hold survives a daemon restart, so a retry resumes in the same slot, and is released
    at the end, on failure and on cancel. `campaign.json` records `instance`.
  - A campaign no longer holds the host's lifecycle claim for its whole run: each trial's `up` and `down`
    waits its turn for it, so another run's `up` between trials delays a trial instead of failing it.
    Lifecycle operations still run one at a time across the host, and an interactive one is still refused as
    `ERROR_REASON_BUSY` while another runs. Concurrent runs are for functional work: a timed campaign still
    takes the host on its own.
  - The daemon restores every run whose bridge is still up when it starts.
  - The metrics exporter serves each run its own page, `/runs/<s>/metrics`, and a run's host entity scrapes
    it, so one run's series never reach another's archive. `/metrics` serves the only run. Needs the matching
    vxtelemetry, which reads a path in a scrape target.
  - `TelemetryService.Collect` takes `instance`, the slot whose ingest it archives (a campaign collects after
    its trial's run is down), and passes it to vxtelemetry as `VXTELEMETRY_INSTANCE`, which records it in the
    archive's `metadata.json`.

### Changed

- Every host object a run creates carries its instance slot, as `ARCHITECTURE.md` §6.0.5 specifies.
  Scripts that address interface or container names directly need the new names:
  - bridge, uplink and uplink peer: `vxbr0`, `vxup0`, `vxup0p` (unchanged in slot `0`);
  - a device's access port, veth peer and ingress IFB: `vz0-<stem>`, `vp0-<stem>`, `vi0-<stem>` (were `vz-`,
    `vzp-`, `vxi-`). Stems keep their 11 characters, so `vz-node-a-c06a` is now `vz0-node-a-c06a`;
  - WireGuard and VXLAN tunnels: `vxwg0-<stem>`, `vxln0-<stem>`. A tunnel stem is now at most 9 characters;
  - a node's netns, container group, VM domain, pidfile, serial log and Cloud Hypervisor socket: `vx0-<node>`
    (was `vx-<node>`);
  - the 5G pods: `vx5g0`, `vx5g0-ran` and their containers (were `vx5g`, `vx5g-ran`);
  - a check step's container: `vx0-check-<id>`;
  - a gPTP follower's directory: `<runtime-dir>/gptp/vx0-<node>`.
- A VM guest's command line carries `vx.slot=<s>` beside `vx.node=<id>`, and the `vxcapsule` runner takes
  `--slot <s> --node <id> <module>`. The check for unknown objects on the host reads the slot: another slot's
  ports and guests belong to another run, and an object with no slot is foreign to every run.
- Archives record entity log paths under the new names, such as `vx0-<node>.serial.log`. Entity ids are
  device ids and do not change, so verdicts and comparisons read old and new archives alike.

### Fixed

- `pkg lock` pins the image of every check tool (`checks.tools.<id>.image`) that is published, and
  `TelemetryService.Collect` records the digests of all of them. A check tool is no placement, so
  neither listed it: a package whose checks run a published client locked nothing for it, and an
  offline copy could not run its checks.

## [0.30.0] - 2026-11-14

`network.time_sync` with `kind: gptp`: the gateway becomes the grandmaster of an IEEE 802.1AS domain
over the followers' access ports, each follower runs a free-running `ptp4l` on software timestamps,
and the exporter serves each follower's offset and peer path delay. It runs the vxparts `linuxptp`
image pinned by digest and needs passwordless `sudo nsenter`, as the 5G pods do. vxAPI stays
`vxedge.v1`, with `Run.time_sync`, `HostCapabilities.gptp`, a `time-sync` stage and resource kind
added. vxtelemetry 0.10.0 records the time sync in each archive. A package that uses `time_sync`
requires vxedge 0.30.0.

### Added

- `network.time_sync` with `kind: gptp` (`ARCHITECTURE.md` §6.0.3): the gateway is the grandmaster of
  an IEEE 802.1AS domain, one `ptp4l` with a master port on each follower's access port, and each
  follower device runs a `ptp4l` that follows it. Every `ptp4l` runs the vxparts `linuxptp` part with
  linuxptp's 802.1AS profile on software timestamps, with `neighborPropDelayThresh` at 100000 ns.
  - A follower's `ptp4l` joins its device's container group, as a placed service does, and runs free
    (`free_running 1`): containers share the host's clock, so it measures the time-sync path and does
    not steer the clock.
  - The grandmaster's ports are the bridge's, where a rootless container cannot open a raw socket.
    The image runs rootless as a `hold` container, and `GatewayService.Up` starts `gptp gateway` from
    its file system with `sudo -n nsenter --mount --pid` into it, in the bridge's network namespace:
    the `sudo nsenter` the 5G pods already need. Removing the container ends the grandmaster, so
    vxedged never signals a root process. `GatewayService.Down` does that before the ports go.
  - The exporter serves `vxedge_gptp_offset_seconds` (`offsetFromMaster`) and
    `vxedge_gptp_path_delay_seconds` (`peerMeanPathDelay`) for each follower, with the follower as
    entity, read from its `ptp4l` over its management socket. A follower that does not answer, or
    follows no grandmaster, leaves a gap.
  - Every socket, log and pidfile is under the run's runtime directory, and the grandmaster's
    container is named after the bridge, so nothing uses linuxptp's default `/var/run/ptp4l`.
  - A new stage, `time-sync` (`EXPERIMENT_STAGE_TIME_SYNC`), starts the followers after compute and
    before the signal plane; `experiment status` and `vehicle status` list each follower
    (`RESOURCE_KIND_TIME_SYNC`), and the event bus carries `time-sync.up` and `time-sync.down`.
  - The package lock pins the linuxptp image by digest, and `TelemetryService.Collect` passes it on for
    the archive's `image_digests`. The run record carries `time_sync` (`Run.time_sync`, `gptp`).
  - Validation refuses, with `ERROR_REASON_WORKSPACE_INVALID`: `time_sync` with
    `network.data_plane: ovs`, no `followers`, a follower listed twice, a follower that is no device,
    a VM follower (its guest runs its own follower, and vxedge has no way into it), a container
    follower with no container payload or no access port on a vlan slice, a service named `gptp` on a
    follower, an unknown `kind` and an unknown key.
  - `Plan`, `up` and `GatewayService.Up` refuse with `ERROR_REASON_HOST_REQUIREMENT_UNMET` when the
    host cannot start the grandmaster: sudo refuses `nsenter` without a password and vxedged is not
    root. `HostService.Capabilities` reports `gptp`.
  - The image is `ghcr.io/vxedge/parts/agent/time/app/linuxptp:0.1.0`, pinned by digest
    (`sha256:cc81350e76480ee37237abcc78f42871d97c71ed1cd35e431a02924a521cc94b`).
  - A package that uses `time_sync` requires the first vxedge release that reads it.

## [0.29.1] - 2026-11-14

Two fixes: archives record a digest-pulled payload image's digest, and a tool rebuilt in place is not
recorded as failed. No vxAPI change. Released from the `release/0.29` branch, cut from v0.29.0;
`network.time_sync`, above, is not in it.

### Fixed

- `TelemetryService.Collect` names a published container payload by its pinned reference
  (`<ref>@<digest>`) when it asks vxtelemetry to record image digests. With the bare reference, an
  image pulled by digest has no tag in the Podman store, so the archive's `image_digests` read
  "unresolved" for it. Found in exp-018's first live run.
- A tool rebuilt in place is no longer recorded as failed when its `--version` run meets ETXTBSY
  ("text file busy"), which another process forked while the file was open for writing can cause
  for a moment. The daemon retries briefly. This also made a `vxedged` unit test flaky in CI.

## [0.29.0] - 2026-11-13

A container payload can be started with its own arguments, environment and `NET_ADMIN`: a
baseline `parts` entry's `run` (`args`, `env`, `cap_add`), so a load generator or client part runs
in its role without a rebuilt image. The experiment's `baseline:` now selects the one baseline that
runs, and a parameter may bind it, so an arm that changes software is a second baseline over the
same vehicle; `pkg lock` pins every baseline's references. vxAPI stays `vxedge.v1`, with
`NodePayload.run` added. vxtelemetry 0.9.0 remains the matching release.

### Added

- `run` on a baseline `parts` entry (`ARCHITECTURE.md` §6.0.2) says how a container payload starts:
  `args` replaces the image's command (`CMD`) and keeps its entrypoint, `env` adds environment
  variables, and `cap_add` adds Linux capabilities to the payload container. Every target of the entry
  starts the same way, so two roles of one part are two entries. Infra containers are unchanged.
- `run` is in the payload's spec hash, so a changed `run` recreates the payload container on the next
  `up` and keeps the node's namespace. A payload with no `run` hashes as before, so upgrading recreates
  no running payload. `run` is part of the baseline document, so the workspace identity and the package
  digest already cover it.
- vxAPI: `NodePayload.run` (`PayloadRun`: `args`, `env`, `cap_add`) reports a container payload's `run`
  in `WorkspaceService.Plan` and in every `NodeStatus`. Unset when the part has none. Additive; vxAPI
  stays `vxedge.v1`.
- Validation refuses, with `ERROR_REASON_WORKSPACE_INVALID`, a `cap_add` other than `NET_ADMIN` and
  `run` on any part a `container` device does not run as its payload, naming the entry: a part a VM,
  `wasm-capsule` or `attach` device runs, a `local/` host process, a bare-path image, a member a stack
  part wins over, or an entry with no `target_ids`. An `env` value or `args` item that is not a string,
  and an unknown key under `run`, fail to parse, with the same reason.

### Changed

- The experiment's `baseline:` selects its baseline. A workspace may hold several `kind: baseline`
  documents over one vehicle, and only the named one's parts run; before, every baseline document
  was read whatever the experiment named, so a second one either merged in or made a component
  ambiguous. A string parameter that binds `baseline` runs another per arm, so an A/B arm that
  changes software is two baselines over one unchanged vehicle (`ARCHITECTURE.md` §6.0.3).
  Validation requires every baseline to give every function a part, refuses an experiment that
  names no baseline when there are several, and `Plan` builds each arm's bound documents, so an
  unknown baseline is refused before a trial starts. `pkg lock` pins the references of every
  baseline, so a pulled or offline package can run any arm.

## [0.28.0] - 2026-11-13

`network.shaping` with `kind: gate-schedule`: an IEEE 802.1Qbv gate schedule on the gateway uplink,
in software-mode `taprio`, in place of the HTB tree. Each vlan slice is one traffic class, a schedule
lists timed windows that open classes, and validation refuses what the kernel or the schedule cannot
carry. The run record says which mechanism shaped the uplink (`Run.shaping`), and
`HostService.Capabilities` reports `taprio`. `vxedge doctor --tier 2` now checks what the 5G pods need
rather than host Open5GS and UERANSIM binaries. vxAPI stays `vxedge.v1`; both new fields are additive.
vxtelemetry 0.9.0 records the shaping kind in each archive. With vxtelemetry 0.8.0, archives omit it.
A package that uses `shaping` requires vxedge 0.28.0.

### Added

- `network.shaping` (`kind: gate-schedule`): an IEEE 802.1Qbv gate schedule on the gateway uplink in
  place of the HTB tree (`ARCHITECTURE.md` §6.0.3). Each vlan slice is one traffic class and `default`
  one more, so a schedule takes at most 7 slices. Its `windows` run in order, each opening the classes it
  lists for `duration_us`, and the cycle is their sum. The planner creates the uplink with one transmit
  queue per class; a `clsact` egress filter per slice sets a frame's priority from its VLAN tag, and a
  software-mode `taprio`, timed by the TAI clock from the TAI epoch, maps each priority to its class.
  `clsact` is created before `taprio`. A `matchall` egress filter after the slice filters sets priority 0
  on every other frame, so `default` takes every frame that matches no slice, whatever priority it
  arrived with. A parameter reaches a window by id path, `binds:
  network.shaping.windows[<id>].duration_us`. An experiment without the block keeps its HTB tree.
- `mode: s-nssai` slices carry no VLAN, so they are not traffic classes: the classes are the vlan slices
  and `default`, an `s-nssai` slice does not count toward the 7, and a window may not open one.
- Validation refuses, with `ERROR_REASON_WORKSPACE_INVALID`, a class no window opens, an unknown slice or
  an `s-nssai` slice in `open`, two windows with one `id`, more than 7 vlan slices, a vlan slice named
  `default`, a slice `qos` or `network.defaults.bandwidth` beside `shaping`, `shaping` with
  `network.data_plane: ovs`, and a `duration_us` that is not a whole number from 1 to 4294967 (the
  kernel's 32-bit nanosecond interval). A window shorter than the 10 ms tested is accepted, and the plan
  summary says its result carries software gates' timer jitter.
- `Plan`, `vehicle up`, `experiment up` and `GatewayService.Up` refuse a workspace with
  `network.shaping` with `ERROR_REASON_HOST_REQUIREMENT_UNMET` when the kernel has no `taprio`, and
  `HostService.Capabilities` reports it in the new `taprio` field. `vxedge doctor --tier 2` has an
  optional "taprio (TSN gate schedule)" check, which warns and hints `sudo modprobe sch_taprio`.
- A running gateway is not switched between the HTB tree and a gate schedule: `up` with the other
  mechanism is refused with "take the gateway down first", in either direction, and leaves the running
  uplink as it was.
- Under `network.shaping` the `vxedge_slice_*` series are read from the slice's `taprio` class, and
  `vxedge_slice_overlimits_total` is not served, since a gate schedule has no rate.
- The run record carries the uplink's shaping, `gate-schedule` or `htb`, served as the new
  `Run.shaping`.
- `network.time_sync` is not read yet and stays refused as an unknown key.

### Changed

- `vxedge doctor --tier 2` checks what the 5G pods need instead of host Open5GS and UERANSIM binaries, which
  the published images replaced: the user's Podman API socket, `passt`, the `sctp` kernel module, and that
  `sudo -n` runs `ip` and `nsenter`. All four are optional, as only `mode: s-nssai` slices need them.

## [0.27.0] - 2026-11-13

The 5G core and RAN run published images pinned by digest. vxedged pulls the vxparts parts
`gw/5gc/os/open5gs:0.1.0` and `gw/ran/os/ueransim:0.1.0` and a digest-pinned `mongo:7` on first
5G use, so no local image build is needed and every host runs the same bytes. A package with an
`s-nssai` slice locks these images, and its archives record their digests. Packages locked by an
earlier version that use `s-nssai` slices must be locked again. vxAPI stays `vxedge.v1`, and
vxtelemetry 0.8.0 is still the matching release.

### Changed

- The 5G core and RAN run published images pinned by digest instead of the locally built
  `vx5g-core` and `vx5g-ran`: `ghcr.io/vxedge/parts/gw/5gc/os/open5gs:0.1.0` (Open5GS 2.8.0) and
  `ghcr.io/vxedge/parts/gw/ran/os/ueransim:0.1.0` (UERANSIM v3.2.7 with the vxprobe 0.2.3
  release). The subscriber database is pinned too, to the `mongo:7` index digest (MongoDB
  7.0.45). Each image is pulled on first use, so a 5G experiment no longer needs a local image
  build, and two hosts run the same bytes. The constants are `fiveg::FIVEG_CORE_IMAGE`,
  `FIVEG_RAN_IMAGE` and `FIVEG_MONGO_IMAGE`. Pods left by an earlier version are recreated on the
  next `up`, because their image changed.
- A package with an `s-nssai` slice locks those three images in `vxp.lock` `images`, and
  `TelemetryService.Collect` records their digests in the archive's `image_digests`, as for a
  zone's image. The 5G core and RAN are not placements, so neither listed them before. A package
  locked by an earlier version that has an `s-nssai` slice reports its lock as stale until it is
  locked again.

### Removed

- `containers/fiveg/` (the `vx5g-core` and `vx5g-ran` Containerfiles, `build-vx5g-ran.sh` and
  `pod-up.sh`). The vxparts parts `gw/5gc/os/open5gs` and `gw/ran/os/ueransim` build those images,
  and `fiveg::lifecycle` replaced the `pod-up.sh` sequence.

## [0.26.0] - 2026-11-13

One archive format and one package descriptor (decision X-30). vxedge reads only `vxarchive/2`
archives and `vxp.yaml` packages: a `vxarchive/1` archive or a legacy `<name>.vxp` descriptor is
refused with the current format named, and the frozen result sets are republished in
`vxarchive/2` (Zenodo 2026-11-v2). `TelemetryService.Collect` no longer passes `--archive-version`,
so this release needs vxtelemetry 0.8.0, which writes `vxarchive/2` only; with an older vxtelemetry
a campaign's archives cannot be judged. `campaign start` warns when the workspace is under the home
directory. vxAPI stays `vxedge.v1`; no field is removed, and `CollectRequest.archive_version` is
ignored.

### Added

- `vxedge campaign start` warns when the workspace, where the campaign writes its archives, is
  under the home directory. File indexers and sync clients there can load the host while trials
  run, and a timed criterion then reads that load as the arm's effect (exp-003's H4 flipped this
  way). The campaign still starts.

### Changed

- **`TelemetryService.Collect` no longer passes `--archive-version` to vxtelemetry.** vxtelemetry
  writes `vxarchive/2` only and drops the option (vxedge/vxtelemetry#46), so this vxedge needs that
  vxtelemetry: an older one still defaults to `vxarchive/1`, which this vxedge cannot judge.
  `CollectRequest.archive_version` stays on the wire and is ignored; no value is refused. vxAPI
  stays `vxedge.v1`.

### Removed

- **BREAKING: `vxarchive/1` archives are no longer read (decision X-30).** The frozen sets are
  republished as `vxarchive/2` (Zenodo 2026-11-v2, doi:10.5281/zenodo.24192950), so the v1 reader
  is gone: `ingest/samples.jsonl`, its Prometheus-text labels, its matching by scrape target and
  its `scrapes_failed` note. `ResultService.Verdict` and `Compare`, `vxedge results verdict`, and
  the verdict a campaign records refuse an archive whose `metadata.json` names no format or
  `vxarchive/1`: "`<path>` is a vxarchive/1 archive, which is no longer read; use the vxarchive/2
  sets (Zenodo 2026-11-v2, doi:10.5281/zenodo.24192950), or collect the run again".
  `ResultService.List` still lists and `Fetch` still serves such an archive, with
  `ResultInfo.archive` empty instead of a guessed `vxarchive/1`.
- **BREAKING: legacy `<name>.vxp` descriptors are no longer read (decision X-30).** A workspace is
  a `vxp/1` package: `vxp.yaml` with `schema: vxp/1`, beside its `vxp.lock`. A directory that holds
  a YAML `<name>.vxp` and no `vxp.yaml` is refused by every verb that reads it (`experiment` and
  `pkg` verbs, `Plan`, `up`, `PackageService.Inspect`) with `ERROR_REASON_WORKSPACE_INVALID` and
  the steps to migrate: rename it to `vxp.yaml`, add `schema: vxp/1`, make `id` `namespace/name`,
  give it a `version` and an `entry`, and run `vxedge pkg lock`. `PackageInfo.schema` is always
  `vxp/1`, never `legacy`. Rust callers: `PackageDoc` is now the `vxp/1` descriptor struct (the
  `Legacy` variant, `LegacyDescriptor`, `DiscoverError::SchemaInLegacyFile` and `Ambiguous`,
  `PkgError::Legacy` and `WorkspaceValidationError::PackageIdMismatch` are gone), and
  `verdict::parse_v1_labels`, `Sample::target` and `Records::archive` are gone.

## [0.25.0] - 2026-11-13

Check samples, metric reductions and QEMU options. A check step's output can carry the numbers a
tool measures, read as series that metrics and criteria aggregate, which lets exp-016 run kuksa-perf
as a package. A series metric reduces its samples over the measure window (`last`, `delta`, `rate`,
`mean`, `min`, `max`), and a container node that runs no image reports its namespace's CPU and
memory. A `qemu-microvm` device can set its machine, NIC transport and vhost. vxAPI stays
`vxedge.v1`; `NodeSpec.qemu` and `PackageMetric`'s `reduce` and `window` are additive.

### Added

- **Samples from a check step's output (X9.15).** A tool step can declare that its lines carry
  numbers a metric reads, such as kuksa-perf's latency percentiles, so exp-016 runs as a package:
  ```yaml
  samples:
    - { series: kuksa_perf_latency_us, where: { op: latency }, value: us, unit: us, labels: [quantile] }
  ```
  - Each line `where` selects that holds a number at `value` is one sample of `series` on the
    step's entity `checks/<step>`, at the time the line was recorded, labelled with the values
    of its `labels` fields. A metric reads it as it reads a probe's series, reduced over the
    measure phase (`reduce`, `last` by default), and criteria aggregate it across trials.
  - The samples are read from the step's archived output when a trial is judged, so
    `results verdict` gives the same values offline as the daemon does.
  - `Plan` refuses `samples` on a step that is not a tool step, a bad series or label name, a
    series declared twice on one step, an empty `value` path or `unit`, and a metric on
    `checks/<step>` whose step is not a tool step, does not declare its series, declares it in
    another unit, or lacks a label the metric picks (`ERROR_REASON_CHECK_INVALID`).


- **A metric reduces its samples over the measure window (X9.16).** A series metric takes
  `reduce`, which says how its samples inside the trial's measure phase (or its `window`) become
  the trial's one value: `last` (the default, and what every metric did before), `delta` (the last
  sample less the first), `rate` (that delta per second between them), `mean`, `min` or `max`. A
  node's share of a CPU over the window is `rate` of `vxedge_node_cpu_seconds_total`, and its mean
  resident memory is `mean` of `vxedge_node_memory_bytes`, the two figures exp-002b reports per
  arm.
  - A counter that goes down restarted, and is counted on from 0, as Prometheus's `increase` reads
    it; the value notes how many times. A gauge's `delta` is its last sample less its first.
  - `delta` and `rate` need two samples in the window. A reduction other than `last` refuses two
    lines of the series that the metric's `labels` do not tell apart.
  - The plan refuses an unknown reduction, `reduce` on a ratio, `rate` on a gauge, and `mean`,
    `min` or `max` on a counter or a histogram.
  - `PackageMetric` carries `reduce`, and `window`, which it lacked.
- **CPU and memory for a container node that runs no image.** Such a node is a bare network
  namespace, and had no `vxedge_node_*` series, so exp-002b's container arm had no cost to set
  against its VM arms. The daemon's exporter now sums the CPU time and resident memory of the
  processes in the node's namespace, such as the reflector a measurement starts there, under the
  same series names and units as a VM node's VMM, with `source="netns"`. An empty namespace has no
  series.
- **QEMU options per `qemu-microvm` device (X-32).** A device's `qemu:` block sets the machine
  (`microvm` or `q35`), the NIC's virtio transport (`mmio` or `pci`) and `vhost`, so an arm can
  decompose a VM's cost one factor at a time, as exp-002b does. Without the block the command line
  is unchanged.
  - Refused when the manifest loads: `qemu:` on another backend, an unknown key or value, and
    `q35` without `transport: pci`.
  - Refused at boot, before QEMU starts: an aarch64 guest, `pci` for a bundle that does not
    declare `org.vxedge.virtio-pci: true` (its guest would boot with no NIC), and `vhost` when
    `/dev/vhost-net` cannot be opened.
  - `microvm` with `pci` runs `microvm,pcie=on,acpi=on`; `q35` runs QEMU's `q35`.
  - `NodeSpec.qemu` reports the machine, transport and vhost of every `qemu-microvm` node. vxAPI
    stays `vxedge.v1`; the field is additive.
  - `zones_qemu_microvm.rs` takes the arm from `VXEDGE_TEST_QEMU`. All five arms (default,
    `microvm,pci`, `q35,pci`, `q35,pci,vhost`, `microvm,mmio,vhost`) boot the linux probe guest
    under KVM, and its reflector answers at the pinned address.

## [0.24.0] - 2026-11-12

Tool provenance in results. A result now names the build of every tool the daemon runs, so an
archive says whether its probe was a debug or a release build. The signal-plane lifecycle checks
exp-015's script made are a privileged vxedged test. vxAPI stays `vxedge.v1`, with no wire change.

### Added

- **The tool binaries behind a result (X9.14).** `TelemetryService.Collect` writes `tools.json` to
  the ingest folder, which vxtelemetry (from its next release) records as `tools` in the archive's
  `metadata.json`: vxedged itself, then every tool flag (`--vxprobe-bin`, `--vxtraffic-bin`,
  `--vxota-bin`, `--vxota-probe-bin`, `--vxtelemetry-bin`), whether or not the run used it. Each
  entry has `name`, the `path` that runs (found on `PATH` the way the daemon spawns it, symlinks
  resolved), the `version` its `--version` reports, the `sha256` of the file and `profile`.
  - `profile` is `debug` or `release` when the tool says so: vxedged knows its own build, and
    another tool's `--version` line may end in `(debug)` or `(release)`. Otherwise it is
    `unknown`, and never guessed from the path.
  - Each file is hashed and asked for its version once, and again only when it changes on disk,
    so a tool rebuilt while the daemon runs is recorded as rebuilt.
  - A tool that is not found, cannot be read or fails `--version` is still listed, with what is
    known and an `error`.

### Changed

- **The signal plane's lifecycle checks are a vxedged test (X9.11a).** `vehicle_lifecycle_live`
  brings a vehicle with a databroker up through a real `vxedged` on the host's gateway, and checks
  what exp-015's script did before it became a package: a second `up` changes nothing; `status`,
  `up` and `down` of another vehicle are refused as `ERROR_REASON_WRONG_WORKSPACE` and change
  nothing, before and after a daemon restart; the restarted daemon reports the signal plane up and
  brings the vehicle down, twice; `down` after a failed `up` leaves nothing behind; and a
  databroker that exits as it starts fails the job, naming `kuksa-databroker`. It needs file
  capabilities on vxedged, so it is ignored by default and does not run in CI.

## [0.23.0] - 2026-11-12

OTA arm setup. A host-process `ota` service can sign its own store at every start and run clients
that download from it back to back, which lets exp-003's baseline and burst arms run as a package
with nothing built on the host first. A campaign trial's archive also lists the entities of the
trial's bound document. vxAPI stays `vxedge.v1`, with no wire change.

### Added

- **An OTA store made per run, and an update in progress (X9.12).** A host-process `ota` service
  can now set up exp-003's arms itself, with no store built on the host first:
  - `config.publish: { <name>: { size_bytes } }` replaces `artifacts`. When the service starts,
    vxedged makes a fresh root key and store in the runtime folder (the key outside the store),
    and signs that many random bytes into it under each name. No key is ever in a package.
  - `config.fetch: { target, clients, interval_s, metrics }` runs `clients` OTA clients
    (`vxota-probe fetch`) beside the service, each downloading and verifying `target` back to
    back, pinned to the store's root key, from the moment the service answers until it stops.
    Their exporters (`metrics`, default `127.0.0.1:9902`, one port per client) are scrape targets
    of the service's entity, and their output is its `fetch-<n>` log streams.
  - A parameter that binds `services.<key>.config.fetch.clients` turns the burst on per arm.
  - `vxedged --vxota-probe-bin` (`VXEDGE_VXOTA_PROBE_BIN`) names the client binary.
  - `Plan`, and `CampaignService.Plan` for every point, refuse a store given twice or not at all,
    a bad name, size or address, a `fetch.target` that `publish` does not make, more than 16
    clients, and `publish` or `fetch` on a placed service (`ERROR_REASON_WORKSPACE_INVALID`).

### Fixed

- A campaign trial's archive lists the entities of the trial's own bound document. `entities.json`
  was rebuilt from the package's defaults when the trial was collected, so whatever a parameter
  bound, such as a measurement's `to` per arm or an arm's OTA clients, was missing or wrong there,
  while the samples themselves were right.

## [0.22.0] - 2026-11-12

Functional checks. An experiment can be a suite, not a measurement: tools run in the nodes'
namespaces, each step's output is archived with the trial, and typed cases judge it, which lets
exp-015 and exp-017 run as packages. A run's `entities.json` also stops naming traffic logs that
never exist. vxAPI stays `vxedge.v1`, and every change is additive.

### Added

- **Functional checks (X9.11).** A `kind: experiment` can declare a suite, not a measurement, in
  `checks`: the `tools` it runs (OCI images pinned by digest, or `localhost/`), the `steps` a
  trial runs in order, and the `cases` that judge each step's output, as exp-015 and exp-017 judge
  a Kuksa databroker with a `kuksa.val.v2` client.
  - A step runs a tool in a container node's namespace (`on`), in one of its own (`on: alone`), or
    in a background step's (`with`); repeats it `until` a line matches; starts it in the
    `background` and later `wait`s for or `stop`s it; or `observe`s a node's group member or bridge
    port from the host. `files` mounts package files read-only.
  - Each step's output is a log stream of the entity `checks/<step>`, so it is archived with the
    trial. The daemon adds a `vx.step` line after each step: its exit code, whether it timed out,
    its attempts.
  - A campaign trial runs its steps in its measure phase, within the measure duration.
  - A case expects one thing of the lines its `where` selects: a field `equals`, `one_of`,
    `contains` or is `present`; a `count`; a `sequence`, `ends_with` or `includes`; or a `compare`
    of two steps. A criterion `{ id, cases: [...] }` passes when every case passes in every trial,
    and a case whose step did not run is `inconclusive`. An `observe` case is recorded and never
    judged.
  - vxAPI: `ERROR_REASON_CHECK_INVALID`; `CriterionVerdict.cases`, `VerdictTrial.cases` and
    `ResultVerdict.observations`; `CriterionCases` in `PackageCriterion`. `vxedge results verdict`
    prints each case. Additive.

### Fixed

- A run's `entities.json` lists only the traffic log streams a profile actually starts: `send` and
  `reflect` for a round-trip probe (`pps`), `load` for a load (`bandwidth_mbps`). It listed all
  three for every profile, so an archive named log files that never existed.

## [0.21.0] - 2026-11-12

A probe into a guest. A VM can be a measurement's `to` when its part declares the reflector its guest
runs, a measurement can send from the host, every measurement waits for its reflector before it
probes, and an experiment can bring one device up alone, which lets exp-002's packaging arms run
one at a time as a campaign. vxAPI stays `vxedge.v1`, and every change is additive.

### Added

- **A guest as a measurement's `to` (X9.9).** A VM (`qemu-microvm`, `libvirt`,
  `cloud-hypervisor`, `qemu-mcu`) can be the `to` end of an `rtt-probe` when its part declares
  the reflector its guest runs: `org.vxedge.reflector: udp/<port>` in the bundle's `meta.json`, as
  the vxparts probe parts do from 0.1.1. Nothing is started in the guest: the probe is aimed at
  that port. `Plan` reads the declaration from a local bundle or one already in the part cache, and
  types its absence as `ERROR_REASON_MEASUREMENT_INVALID`. A published bundle not yet fetched is
  read when the measurement starts, after `up` has fetched it. A VM still cannot send a probe, and
  an attached platform is no end at all.
- **`from: host`.** A measurement sends from the host's own namespace, over the slice's VLAN, from
  the first address of the `to` node's subnet: the far side a `to: internet` probe answers on,
  used the other way round. It is how a probe reaches a guest, and how exp-002 measured each
  packaging of one ECU.
- **A reflector wait.** Every measurement waits for its reflector to echo a datagram from where
  its sender will run, for up to 90 s, before the first probe goes out, so a guest still booting is
  waited for. One that never answers fails the measurement and names the address and port, rather
  than recording a window of pure loss.
- **`isolate`.** An experiment's `isolate: <device>` brings that device up alone at `up`, the others
  staying down, so a campaign whose arms are packagings of one ECU runs one arm at a time. A
  string parameter can bind it per arm, beside one that binds the measurement's `to`. An unknown
  device is a workspace error, and a measurement whose device end is another device is
  `ERROR_REASON_MEASUREMENT_INVALID`.

## [0.20.0] - 2026-11-12

A measurement from a 5G UE. On an `s-nssai` slice, an `rtt-probe` runs between the slice's UE and
the data network, its address learned when it starts, which lets exp-010's H2 run as a campaign.
A campaign can also name where its reference campaigns are recorded, a profile can shorten measure
windows, and the offline `results` commands read references. vxAPI stays `vxedge.v1`, and every
change is additive.

### Added

- **A measurement from a 5G UE (X9.10).** On a `mode: s-nssai` slice, an `rtt-probe` from a
  device to `internet` no longer needs an `ip` pinned on the device's link: its end is the slice's
  UE, whose PDU-session address the core assigns at `up`. `MeasurementService.Start` learns that
  address, runs the reflector in the UE bound to it, and sends from the host through the core's
  uplink, as `TrafficService` probes a UE. A `to` other than `internet` on such a slice is
  `ERROR_REASON_MEASUREMENT_INVALID` at `Plan`. The UE's reflector stays until the core comes down.
- **`CampaignStartRequest.reference_workspace`.** It names the workspace that records the
  experiment's reference campaigns (X9.8's `references`), such as a frozen one, and is recorded
  with the campaign. The verdict judged when the campaign finishes reads the references there, as
  do a later `ResultService.Verdict` and `Compare`'s criteria that name none.
  `vxedge campaign start --reference-workspace <path>`.
- **Profile window lengths.** A profile's `windows` gives the measure windows it names another
  length (`quick: { repetitions: 1, windows: { steady: 12 } }`). `PackageInfo`'s
  `CampaignProfile.windows` carries it. An unknown window id, or a length of 0 or less, is
  `ERROR_REASON_PARAMETER_INVALID`.
- **Offline references.** `vxedge results verdict` and `results compare` take
  `--reference-workspace`, and read the experiment's references from its `results/`, hash-checked,
  as the daemon does. Without it, a criterion on a reference is `inconclusive` and says why.

## [0.19.0] - 2026-11-12

Cross-campaign criteria. An experiment can declare the reference campaigns its criteria read, such
as exp-010's H2 against exp-001's frozen campaign, and `ResultService.Verdict` finds them in a
workspace's `results/` or on the host. vxAPI stays `vxedge.v1`, and the change is additive:
`ResultVerdictRequest.reference_workspace` and `VerdictRead.reference`.

## [0.18.0] - 2026-11-12

Measure windows. A campaign can split each trial's measure phase into named windows that run one
after another, each with measurement values of its own, and a metric reads the window it names:
the protocol exp-005 needs for a cold burst and a steady window in one trial. vxAPI stays
`vxedge.v1`, and the change is additive: `CampaignTrial.windows` and `PhaseRecord.window`.

### Added

- **Cross-campaign criteria (X9.8).** An experiment can declare `references`, the other campaigns
  its criteria read (`<name>: { campaign: <id> }`), and a metric operand can read a reference's
  trials with `reference: <name>`, for exp-010's H2: its p99 growth within 1.10x of exp-001's.
  - **Reading:** a reference's trials are read with this experiment's metrics, as `Compare`
    reads a reference, and its arms are its own campaign's.
  - **Finding:** `ResultService.Verdict` takes `reference_workspace`, whose
    `results/<campaign>/campaign.json` records each reference, with its archives hash-checked.
    Without it, a reference is a campaign this host ran, or a record in the judged campaign's own
    workspace. `Compare` reads references the same way, on both sides.
  - **Missing:** a criterion that reads a reference that cannot be found is `inconclusive`, and
    its reason names the reference. The verdict recorded when a campaign finishes has no
    `reference_workspace`.
  - **Refused at plan time** (`ERROR_REASON_CRITERION_INVALID`): an operand naming an undeclared
    reference, and a reference whose `campaign` is not one folder name.
  - **CLI:** `vxedge campaign verdict <id> --reference-workspace <path>`.
  - **vxAPI:** additive. `ResultVerdictRequest.reference_workspace` and `VerdictRead.reference`.

### Added

- **Measure windows (X9.7).** `campaign.windows` splits each trial's measure phase into named
  windows that run one after another, for a protocol that measures twice in one trial, such as
  exp-005's cold burst the moment the zone is up followed by a steady window.
  - **Per window:** an `id`, a `duration_s`, and an optional `set` of parameter values for that
    window only. A window may set only a parameter that binds a measurement's field, since the
    rest of the trial is already up.
  - **Running:** each window starts the measurements with its own values, runs them, and stops
    them, so the next window starts from nothing. Each window has its own `measure` phase record,
    which names it (`window` in `phases.jsonl` and on vxAPI's `PhaseRecord`).
  - **Metrics:** with windows, every series metric names the `window` it reads and its value is
    the last sample inside that window. A `ratio` may divide values from two windows of one
    trial.
  - **Plan:** `CampaignTrial.windows` lists each trial's windows with their values. `Plan` checks
    each window's document, and its problems name the window. The CLI's `campaign plan` prints
    the windows.
  - **Refused at plan time** (`ERROR_REASON_PARAMETER_INVALID`, `ERROR_REASON_CRITERION_INVALID`):
    a campaign `duration_s` or a profile `duration_s` beside windows, a duplicate or empty window
    id, a duration of 0, a `set` of a parameter that binds no measurement field or of a value out
    of bounds, a series metric without a window or naming an unknown one, a metric `window`
    without campaign windows, and a `window` on a ratio.
  - **vxAPI:** additive. `CampaignTrial.windows` (`CampaignWindow`) and `PhaseRecord.window`.

## [0.17.0] - 2026-11-11

Compare against a frozen reference. `ResultService.Compare` takes a reference this host did not
run, recorded in a workspace's `results/` with its archives, and checks each archive against the
record. vxAPI stays `vxedge.v1`, and the change is additive: one field on `ResultCompareRequest`.

### Added

- **`ResultService.Compare` against a reference this host did not run.** The new
  `reference_workspace` names a workspace whose `results/<reference_campaign_id>/campaign.json`
  is the reference, such as a frozen campaign published with its archives. Such a record needs
  only the campaign id and its trials. Each archive is read from the record's folder and must hash
  to the record's `sha256`, else `ERROR_REASON_CHECKSUM_MISMATCH`; a path outside the folder is
  refused. The change to vxAPI is additive: one field on `ResultCompareRequest`.
  - **CLI:** `vxedge campaign compare <id> <reference> --reference-workspace <path>`.

## [0.16.0] - 2026-11-10

Microcontroller firmware as a zone node. A new backend, `qemu-mcu`, boots a firmware image on an
emulated Cortex-M board and joins it to the zone network like any other guest. vxAPI stays
`vxedge.v1`, and the change is additive: one new `NodeBackend` value.

### Added

- **`backend: qemu-mcu`, microcontroller firmware as a zone node.** The node's bundle is
  `firmware.elf` and a `meta.json` naming its board; QEMU's `mps2-an385` (Cortex-M3) is the board
  this release boots, with its LAN9118 NIC on the node's gateway tap and the node's MAC.
  - **Command line:** an MCU has no kernel command line, so the same `vx.ip=<cidr> vx.node=<id>`
    words reach the firmware as its semihosting command line (`SYS_GET_CMDLINE`).
  - **Console:** the board's first UART is the node's `serial` stream, as for `qemu-microvm`.
  - **Always emulated:** a `qemu-mcu` guest runs under TCG. `NodeStatus` reports `arch: armv7m`,
    `acceleration: tcg`: functional evidence, never timed.
  - **Pinning:** `realtime.pinned_cpus` runs QEMU under `taskset`, as for `qemu-microvm`.
  - **vxAPI:** `NODE_BACKEND_QEMU_MCU = 7`. `HostService.Capabilities` probes `qemu-system-arm`,
    and `vxedge doctor` checks it as an optional tier-2 tool.
  - **Refusals:** a bundle without `firmware.elf`, with no `meta.json`, or naming a board or arch
    `qemu-mcu` does not boot is refused at `up`, naming what is supported. `qemu-microvm` points
    an `armv7m` bundle at `qemu-mcu`.

## [0.15.1] - 2026-11-10

A campaign retried with its `request_id` behaves as the spec says. Found by the done-means gate,
which drives a campaign through `vxmcp`. No manifest or wire change.

### Fixed

- **`CampaignService.Start` retried while its campaign runs** returned `ERROR_REASON_BUSY`. A
  retry with the same `request_id` now returns the running campaign's job.
- **A retry with the same `request_id` and another profile** resumed the earlier campaign under
  the new profile. It is now refused as `ERROR_REASON_PARAMETER_INVALID`, never merged.

## [0.15.0] - 2026-11-10

Scenarios in the package. vxAPI stays `vxedge.v1`, and the changes are additive.
- **Carried unchanged:** a package carries ASAM OpenDRIVE roads and OpenSCENARIO storyboards as
  they are. `kind: road` and `kind: scenario` say what a reproducible trial needs: the simulator,
  its clock and seed, which storyboard entity is the vehicle under test, and the storyboard
  parameters a campaign may turn.
- **Checked and typed:** vxedge checks every file and reference before anything runs, and
  `PackageService.Inspect` returns the scenario typed.
- **Running them is not here:** that is the simulator work that follows.

**Upgrading from 0.14.x.**
- **No manifest change:** a package without a scenario is read as before.
- **Legacy `world:`:** an experiment's `world:` now names a `kind: scenario`, so one that names
  anything else is a scenario problem. No published experiment sets it.
- **`requires.simulator`:** a package that declares it needs vxedge 0.15.0, so it sets
  `requires.vxedge` to `>=0.15.0`.
- **Rust clients:** a client that builds `PackageInfo` or `HostCapabilities` as a struct literal
  needs `..Default::default()` for their new fields.

### Added

- **Scenarios and roads** (decision X-8). A package carries ASAM OpenDRIVE and OpenSCENARIO files
  unchanged in `assets/`.
  - **The kinds:** `kind: road` names an `.xodr` network. `kind: scenario` names a road, a
    storyboard `.xosc`, the simulator (`esmini` or `carla`), its clock and seed, the storyboard
    entity that is the vehicle under test (`actors`), and the storyboard parameters a campaign may
    turn, with units and bounds.
  - **The experiment** names its scenario with `scenario:`. The legacy `world:` reads as it.
  - **Checks:** `Plan`, `experiment validate` and `up` check every file and reference, each as
    the new `ERROR_REASON_SCENARIO_INVALID` (34). vxedge reads only the storyboard's entity names
    and parameter declarations.
  - **Inspect:** `PackageService.Inspect` returns the scenario typed (`PackageInfo.scenario`).
- **`requires.simulator`** in the `vxp/1` descriptor names the simulators a package's scenario
  runs on (`esmini`, `carla`).
  - **On the host:** a simulator is available when one of its executables is on vxedged's
    `PATH`, and `HostService.Capabilities` lists them (`simulators`).
  - **Refusal:** `Plan` and `up` refuse a package whose simulator the host lacks with the new
    `ERROR_REASON_SIMULATOR_UNAVAILABLE` (35).
  - **Scenario check:** a scenario's `simulator` must be in the list, or it is a scenario
    problem.
- **A campaign parameter can turn a storyboard parameter:** `binds:
  scenario.parameters.<name>`.
  - **Checks:** the scenario must declare the name, and the parameter's bounds must lie inside
    the scenario's, in the same unit. Each problem is a scenario problem.
  - **Where the value goes:** it travels with the trial's parameters. The experiment document is
    not changed.
- **`pkg vendor` carries a scenario's files:** vendoring a folder copies the OpenDRIVE and
  OpenSCENARIO files its road and scenario documents name, when its git checkout tracks them,
  and the lock records them.

## [0.14.1] - 2026-11-10

Air-gapped hosts. A package packed with `pkg pack --offline` now brings up its container nodes on
a host with no network, which X7's air-gapped proof showed it could not. No other change.

### Fixed

- **`pkg pack --offline` carries the infra image every container node runs.** vxedge runs each
  container node and 5G group with `registry.k8s.io/pause`, pinned in the code. No lock lists it,
  so an air-gapped `up` of a package with a container node failed trying to pull it. It now
  travels in every offline layout, with its Linux platforms only: the index's Windows images are
  several hundred megabytes and no vxedge host runs them. The index travels unchanged, so Podman
  still resolves its pinned digest.
  - **Checked:** the six-zone reference sedan, vendored, packed, signed and loaded into a host
    with no network, comes up whole: the gateway, six microvm zones, the container compute node,
    Kuksa and OTA. Its layout grows from 87 to 88 MB.

## [0.14.0] - 2026-11-10

Verdicts through vxAPI. vxAPI stays `vxedge.v1`, and the changes are additive.
- **Criteria:** they read one value per trial and combine operands, which is enough to state the
  published notebooks' acceptance rules as typed intent.
- **Verdicts:** `ResultService.Verdict` judges a campaign from its archives, and a campaign records
  its verdict when it finishes.
- **Comparing:** `ResultService.Compare` sets a campaign against a reference.
- **Offline:** `vxedge results verdict` and `compare` do both over archives on disk. Over the 13
  full published campaigns whose archives hold samples, they give the notebooks' verdicts.
- **Zones:** `down` stops a container node in about 2 s.

**Upgrading from 0.13.x.**
- **Metrics:** a metric now names a `series` (with `labels`) or the `ratio` of two metrics.
  One that names neither is a criterion problem in `Plan` and `up`.
- **Aggregates:** `last` and `total` are gone, and every aggregate now runs across trials.
- **Rust clients:** a client that builds `CampaignStatus`, `PackageMetric`, `CriterionComparison`,
  `PackageCriterion` or `CriterionOperand.MetricOperand` as a struct literal needs
  `..Default::default()` for their new fields.

### Added

- **`ResultService.Verdict`** judges the experiment's criteria over a campaign's archived trials,
  reading them from the archives on every call.
  - **Per criterion:** the outcome, the operand values, every metric read with its trials and
    values, and why it is inconclusive when it is.
  - **CLI:** `vxedge campaign verdict <id>` prints it.
- **A campaign records its verdict when it finishes:** in `campaign.json`, as
  `CampaignStatus.verdict` (shown by `vxedge campaign status`), and in full as `verdict.json`
  beside the archives.
- **`ResultService.Compare`** sets a campaign against a reference campaign from their archives.
  - **Per metric at each point:** both medians and IQRs, and whether the difference is within
    the reference's IQR. This is the reproducibility check exp-001's reruns use.
  - **Per criterion:** the outcome on both sides.
  - **CLI:** `vxedge campaign compare <id> <reference id>` prints it.
  - **Checked:** over the published exp-001 reruns, the same comparison gives the notebook's
    counts: 9 and 8 of 15 against the frozen campaign, 13 of 15 between the October reruns.
- **`vxedge results verdict` and `compare`** judge and compare archives on this machine,
  offline, with no daemon or campaign record.
  - `--name 'rep{repetition}-load{load_mbps}'` names the trials of archives written before
    campaigns did.
  - Over every full published dataset whose archives hold samples (exp-001, 002, 002b, 003 and
    014; 13 campaigns), they give the notebooks' verdicts.

### Changed

- **Criteria read results one value per trial** (decisions X-24, X-25).
  - **Metrics:** a metric names its `series` and `labels`, or the `ratio` of two metrics, such
    as a loss percentage. Its value in a trial is the series' last sample inside the trial's
    measure phase.
  - **Aggregates** run across the trials a criterion selects, and add `median`, `iqr`, `sum`
    and `stddev`.
  - **Operands** combine as `ratio`, `diff`, `max` and `min`, and take an `offset`.
  - **Comparisons:** a tolerance can be an operand, and `outside` joins the ops.
  - **Guards** make a criterion inconclusive unless they pass.
  - `PackageService.Inspect` reports all of it.
- **The verdict engine** (`vxedge_core::verdict`) judges an experiment's criteria over its
  trials' archives, `vxarchive/1` and `vxarchive/2`. A v1 archive counts failed scrapes without
  placing them in time, so the count is noted on each value rather than making it incomplete.

### Fixed

- **A container node stops in about 2 s instead of 10** on `vehicle down` and `zone down`.
  - **Why it was slow:** a payload that is PID 1 and installs no SIGTERM handler, such as the
    probe reflector, ignored SIGTERM, so Podman waited its full default before killing it.
  - **The fix:** the payload container is created with a 2 s stop timeout.
  - **No restart:** the timeout is not part of the container's spec hash, so a running
    container is not recreated for it.

## [0.13.0] - 2026-11-10

Campaigns run through vxAPI. vxAPI stays `vxedge.v1`, and the changes are additive.
- **Packages:** `PackageService` inspects, lists, pulls and imports them, and every verb can
  address a cached package by digest.
- **Campaigns:** `CampaignService` expands a campaign into trials (every sweep point and every
  arm) and runs them one by one: each is provisioned, warmed up, measured, cooled down,
  archived and torn down, with phase markers in its records.
- **Results:** `ResultService` lists and fetches the archives by digest. `vxedge campaign`
  drives it all from the workspace's folder.
- **Zones:** `libvirt` guests get their NIC and pin every thread, and a container's pinned CPUs
  are applied or refused.

**Upgrading from 0.12.x.**
- **No manifest change:** a campaign only needs the experiment's own telemetry service (a
  `services` entry of `type: telemetry`).
- **vxtelemetry:** campaign archives record the trial and its phases with vxtelemetry 0.6.0 or
  later. An older one archives the trial without them.
- **Rust clients:** a client that builds `TrafficUpRequest` or `CollectRequest` as a struct
  literal needs `..Default::default()` for their new fields.
- **Behaviour changes:** a `container` device with `realtime.pinned_cpus` is now pinned, or
  refused where the host cannot pin it, and `pinned_cpus` on an `attach` device is refused.
  Both used to be dropped silently.

### Added

- `ResultService` (new service, additive): `List`, `Get` and `Fetch`.
  - **Where results come from:** a campaign's trial archives, and every archive under a
    workspace's `results/`.
  - **What describes them:** each archive's own `metadata.json` and nothing else. That covers
    the digest of its bytes, the archive format, experiment, package and lock state, and the
    trial (campaign, arm, repetition, parameter values), plus the collection time, the
    vxtelemetry version and the kernel.
  - **Fetching:** `Fetch` streams an archive's bytes by digest, so a client on another
    filesystem can rerun from it.
  - **Errors:** an unknown digest is the new `ERROR_REASON_RESULT_UNKNOWN` (33).

- `CampaignService.Start`, `Get`, `List` and `Watch`: run a campaign's trials serially as one
  `campaign.run` job.
  - **Each trial, in order:**
    1. *provision:* `experiment up` with the trial's values bound, in memory;
    2. *warmup:* traffic up for the trial's windows, then wait;
    3. *measure:* the measurements, for the trial's duration;
    4. *cooldown:* measurements and traffic stop;
    5. *teardown:* the telemetry service stops, the trial is archived as `vxarchive/2` with its
       identity in `metadata.json`, and `experiment down` runs.
  - **Stages and records:** every step is a stage of the campaign job, so it shows as a child
    job, and every phase starts with a marker in the trial's records.
  - **Failures:** a failed trial is recorded and the next one runs. `down` runs after every
    trial that started provisioning.
  - **State:** the campaign's state is kept in `campaign.json` beside its archives and under the
    runtime folder, so `Get`, `List` and `Watch` read it after a restart.
  - **Resuming:** a retried `request_id` resumes the same campaign and skips trials whose
    archives exist.
  - **Cancelling:** `JobService.Cancel` stops between trials.
  - **One at a time:** another campaign is refused as `ERROR_REASON_BUSY`, with
    `active_campaign` and `retry_after_ms` in `ErrorInfo.metadata`. An unknown id is the new
    `ERROR_REASON_CAMPAIGN_UNKNOWN` (32).
  - **Requirements:** a campaign needs the experiment's own telemetry service, and `Plan` and
    `Start` refuse one without it.
- `vxedge campaign plan|start|status`, in the workspace's folder: `plan` lists the trials and any
  problem, `start` runs them and follows the job (`--profile`, `--request-id`, `--unlocked`), and
  `status` shows one campaign or all of them, with each trial's state, phase and archive.
- `TrafficUpRequest.duration_s` sets how long the generators run, and
  `CollectRequest.archive_version` picks the archive format. Both are additive, and 0 keeps
  today's behaviour.

- `CampaignService.Plan` (new service, additive): the trials an experiment's campaign asks for,
  checked before any runs (decisions X-22, X-23).
  - Every sweep point is a trial, and a sweep over several parameters is their product. Every
    arm is a trial too.
  - A sweep point whose values equal an arm's carries the arm's name instead of running twice,
    so exp-001's campaign is five points, with `0` labelled `idle` and `600` `saturated`.
  - Points run in order within each repetition. A profile overrides the repetitions, warmup
    and duration.
  - Each trial has an id (`r<repetition>-<point>`), its arm, every parameter's value and its
    windows. The plan also gives the estimated wall time.
  - Every distinct point's document is built with its values bound, so a value the parameter
    allows but the document cannot run (a probe rate of 0) is a typed problem naming the point.
  - An experiment without a campaign is one point at its defaults, with its `method`'s
    repetitions and windows.
  - The package is never written: values are bound in memory.

- `PackageService` (new service, additive): `Inspect`, `List`, `Pull` and `Import`.
  - `Inspect` reads a workspace folder, a packed `.vxp` file or a cached package. It returns the
    descriptor, the package digest, the lock state, the host requirements, the typed intent
    (hypothesis, parameters with bounds, metrics, structured criteria with a one-line
    rendering, campaign), the measurements, the entities and every problem `Plan` would report.
    It touches nothing.
  - `List` reports the packages in this host's cache.
  - `Pull` (`package.pull`) and `Import` (`package.import`, client-streamed bytes) put a
    package in the cache. Its bytes must hash to its digest and be a canonical packed package.
    Under a trust policy that requires signatures, `Pull` refuses an unverified digest before it
    fetches anything, as `up` does.
- `ManifestRef.package`: any verb can address a cached package by its digest (`sha256:<hex>`),
  which the daemon unpacks once into its cache. An unknown digest is the new
  `ERROR_REASON_PACKAGE_UNKNOWN` (31).

### Fixed

- A `libvirt` guest gets ACPI (`<features><acpi/><apic/></features>`). Without it QEMU ran the q35
  machine with `acpi=off`, the virtio-net behind its PCIe root port stayed in D3cold, and the guest
  booted with no `eth0`, so it never answered (found on a vehicle running every backend).
- A pinned `libvirt` node keeps its emulator, I/O and vhost threads on its pinned CPUs
  (`<emulatorpin>`), not only its vCPU (`<vcpupin>`), as `qemu-microvm` and `cloud-hypervisor` keep
  the whole VMM process there. Measured before: the vCPU on its CPU, every other QEMU thread on all.
- A `container` device's `realtime.pinned_cpus` is applied: its payload and infra containers get it
  as their cpuset. The pins used to be dropped without a word. `Plan` and `up` refuse, under
  `ERROR_REASON_HOST_REQUIREMENT_UNMET`, a pinned container device that runs a host process (which
  vxedge does not pin) or whose Podman has no `cpuset` cgroup controller (rootless Podman gets it
  only when the user's systemd service delegates it). A container without pins keeps its spec hash.
- `Plan` and `up` refuse, under `ERROR_REASON_HOST_REQUIREMENT_UNMET`, an `attach` device that declares
  `realtime.pinned_cpus`: its platform starts its processes, and the pins used to be dropped without a word.
- Two `vxedge-core` tests shared a temporary folder, `vxpkg-<pid>-legacy`, and could fail when
  run in parallel. `package.rs`'s tests now use their own prefix.

## [0.12.0] - 2026-11-09

Three additions.
- **Measured from inside the vehicle.** An experiment declares what it measures, and the daemon
  runs it. A `measurements` block names a probe by node ids, and `MeasurementService` (with
  `vxedge measure`) runs it inside the node's network namespace. `traffic up` now runs a
  profile's load inside its node too, once the node is up.
- **Every run is observable by entity.** Records are named by vehicle, zone, node, slice and
  service. The daemon exports per-node CPU and memory and per-slice queue counters. The live
  record, metric and log streams are what the archive holds.
- **Packages for air-gapped labs.** Packages can be signed and verified, a host trust policy can
  require that, and `pack --offline` carries a package's parts and images to a host with no
  network.

vxAPI stays `vxedge.v1`, and the changes are additive.

**Upgrading from 0.11.x.**
- No manifest change: `measurements` is optional.
- The exporter listens on `127.0.0.1:9469` by default; `--metrics-listen` moves it, and port 0
  picks a free one.
- A traffic profile whose node is up used to be refused with `ERROR_REASON_ENDPOINT_NOT_ON_HOST`.
  It now runs inside the node. A profile whose source is not a node still needs
  `--stage gateway`.
- Measurements and in-node traffic need `vxedged` with `cap_net_admin` and `cap_sys_admin`, as
  container nodes already did.
- With `vxtelemetry` 0.5.0, a run archives each entity's log files and can collect archive v2.

### Added

- `TrafficService.Up` runs a profile inside its node once the node's zone is up, instead of
  refusing it: the load (`vxtraffic`) or the probe (`vxprobe send`) runs in the source node's
  network namespace from its pinned address on its slice, to a target node (entered the same way)
  or to the far side of the uplink at the first host of the source's subnet, on port 19700.
  `Status` and `Down` treat it as any other profile. A profile whose source is not a node still
  needs `experiment up --stage gateway` and is refused with `ERROR_REASON_ENDPOINT_NOT_ON_HOST`.
- A measurement to `internet` whose far side would take the same address on another slice as a
  traffic profile's far side is a problem in `Plan`, as two such measurements already were.
- A `measurements` block in `kind: experiment` documents: what the experiment measures, by node
  id. The first kind is `rtt-probe` (`from` a device, `to` a device or `internet`, the `slice` its
  packets use, `rate_pps`, `payload_bytes`). `Plan`, `up` and `experiment validate`
  check each one against the model and report a problem under the new
  `ERROR_REASON_MEASUREMENT_INVALID` (30), naming its field: an end that is no device, an end that
  is a VM or an attached platform (a probe runs inside its node's network namespace), a slice
  that is not declared or that an end has no link or pinned `ip` on, two `to: internet`
  measurements whose far sides would share one address on two slices, or a value out of bounds. A parameter can
  bind a measurement's field (`measurements[ctl-rtt].rate_pps`), and `Plan` lists each
  measurement as the entity `measurements/<id>`.
- `MeasurementService` (new service, additive): `Start`, `Stop` and `Status` for an experiment's
  measurements, and `vxedge measure start|stop|status` in the workspace's folder. The daemon runs
  the host's `vxprobe` inside each end's network namespace: the sender in the `from` node, the
  reflector in the `to` node or, for `to: internet`, on a VLAN subinterface of the uplink's peer
  addressed at the first host of the sender's subnet. Each sender serves its metrics on
  `127.0.0.1` inside its own namespace, and the daemon's exporter reads them there and serves
  them as `entity="measurements/<id>"`, so a scrape never crosses the slice it measures.
  `experiment down` stops running measurements before the nodes. New `RESOURCE_KIND_MEASUREMENT`
  and the `measurement.started` event.
- `LogService.Follow` (new service, additive): the log lines a workspace's telemetry service reads
  from each entity's log files, as `LogRecord` (`seq`, `ts_ns`, `entity`, `stream`, `line`), in the
  order read from its `logs.jsonl` (`ARCHITECTURE.md` §11, decision X-18). `after` resumes from a
  cursor, `entity_prefix` and `streams` narrow it, and `follow` keeps it open.
- `WorkspacePlan.entities[].logs` (`EntityLog`: `stream`, `path`) and `entities.json` name the log
  files the daemon writes for each entity: `serial` for a qemu-microvm, cloud-hypervisor or
  libvirt node, `vmm` for cloud-hypervisor's own log, `stdout` for a wasm capsule's runner and a
  host service, `attach` for an attached platform's scripts, and `traffic-<profile>-<role>` for a
  traffic generator, bound to the node it runs from (a reflector to the node it answers on, or
  `host`). A container's output stays with Podman and is not listed.
  `vxedge_core::entities::add_logs` fills them; `vxedge_core::zones::runtime_name_of` gives a
  node's runtime name from its id.
- `TelemetryService.StreamRecords` (new, additive): every `sample`, `gap` and `phase` record a
  workspace's telemetry service appends to `records.jsonl`, in the order written, so a live stream
  carries what the archive will (`ARCHITECTURE.md` §11). Each `Record` carries its line number as
  `seq`; `after` resumes from a cursor, `entity_prefix` narrows to an entity subtree, and `follow`
  keeps the stream open as the ingest writes more. The workspace is the request's, else the live
  run's.
- `TelemetryService.StreamMetrics` is built: the same stream's samples, from the first and
  following, as `Metric` values, which gain `entity` and `ts_ns`, filtered by `selector` (a label,
  or `entity`). It no longer answers `UNIMPLEMENTED`.
- `vxedged` serves its own exporter (`--metrics-listen`, default `127.0.0.1:9469`; port 0 picks a
  free one, `off` serves nothing; an address in use is logged and the daemon starts anyway):
  Prometheus text at `/metrics`, every series labelled with its entity path (`ARCHITECTURE.md`
  §12). `vxedge_node_cpu_seconds_total` and `vxedge_node_memory_bytes` read a container node's
  cgroup, or a VM's or capsule's own VMM or runner process (`source="cgroup|process"`).
  `vxedge_slice_*` reads each slice's HTB class on the gateway uplink: bytes and packets sent,
  drops, overlimits, and the backlog in bytes and packets.
  `vxedge_process_*{process="vxedged"}` on `host` is the observer's own cost. The exporter is a
  `host` scrape target in `WorkspacePlan.entities` and in `entities.json`. `SvcService.Up` now
  writes `entities.json` into the ingest folder before a host telemetry service starts, so its
  ingest scrapes the exporter from the first round.
- Entity paths (`ARCHITECTURE.md` §12): `vxedge-core::entities` derives the path every telemetry
  record names from the model's ids (`<vehicle>/<zone>/<node>`, `<vehicle>/links/<link>`,
  `<vehicle>/slices/<slice>`, `<vehicle>/services/<service>`, `host`, …) and binds each scrape
  target to the node whose link endpoint has its address, or to `host`. `WorkspacePlan.entities`
  (`PlannedEntity`: path, kind, role, backend, payloads, scrape targets) lists them, and
  `TelemetryService.Collect` writes the same list as `entities.json` into the ingest folder, so
  the archive carries it.
- `vxedge pkg vendor` also copies the local part folders the copied documents reference (`./…` in
  a part `ref` or an artifact store) when the source's git checkout tracks their files, such as a
  vehicle's committed attach adapter (`./aaos`), and records each copied file in `vendored`, so
  `pkg vendor --check` flags drift in them too. Untracked files, such as build outputs, stay behind
  and are listed as build outputs; outside a git checkout no folder is copied.
- `vxedge pkg pack --offline` also writes an OCI layout beside the packed file,
  `<name>-<version>.parts/`, with every published part and image the lock lists, copied with
  `oras` under the tag `sha256-<hex>` of each digest, and a `vxedge-parts.json` naming each ref,
  digest and kind (`ARCHITECTURE.md` §6.0.8). The packed file and its digest are unchanged. A
  reference pinned by tag only is refused before anything is written. A multi-platform image is
  carried whole.
- `vxedge pkg pull --layout <dir>` loads such a layout on a host with no network: parts into the
  part cache (`--cache-dir`), images into the Podman store with `skopeo copy --preserve-digests`
  under the ref and digest the documents use (inside `podman unshare` when rootless), so Podman
  resolves them, multi-platform index digests included. What is already there is skipped.
- `vxedge pkg sign <file> --key <cosign.key>` signs a packed package for an air-gapped lab: a
  key-pair signature in Sigstore bundle format, written beside it as `<file>.sigstore.json`, with
  no transparency log (`ARCHITECTURE.md` §6.0.8).
- `vxedge pkg verify <file> --key <cosign.pub>` checks that signature offline, and
  `pkg verify <file> --repo <owner>/<repo> [--signer-workflow <workflow>]` checks a GitHub artifact
  attestation. A successful check is recorded in the part cache beside the package, keyed by its
  package digest, with the method and the signer (a GitHub repository and workflow, or a public
  key's fingerprint), where the host trust policy finds it. A file that is not a canonical packed
  package is refused before any tool runs.
- Both shell out: `cosign` (3.x; checked with 3.1.4) and `gh attestation`, as packages already use
  `oras`. Neither is needed by anything else.
- A host trust policy (`vxedged --trust-policy <file>`, or `/etc/vxedge/trust.yaml` when it exists):
  `require_signed` and the allowed signers, a GitHub repository (optionally one workflow) or a
  public key by fingerprint or file. With `require_signed`, `Plan`, `experiment up`, `vehicle up`
  and `gateway up` refuse a package whose digest has no verification record from an allowed
  signer in the daemon's part cache, and a legacy descriptor or inline manifest, under the new
  `ERROR_REASON_SIGNATURE_INVALID`, before anything is provisioned. A package changed after it was
  verified has another digest and no record. Without a policy, nothing changes. A policy that
  requires signatures and allows no signer is refused at start. `pkg verify` and `pkg pull` take
  `--cache-dir` (or `VXEDGE_CACHE_DIR`) to write where the daemon reads.

### Fixed

- The daemon's exporter answered a scrape in about 3.6 s with three container nodes up, past
  `vxtelemetry`'s 3 s scrape timeout, so a live run recorded no per-node or per-slice samples.
  Every connection to Podman asked for its API version, and Podman takes about a second to answer
  `/version`. The version is now asked for once per socket, and later connections only ping.
  `experiment status` and other container operations are faster for the same reason.

## [0.11.0] - 2026-11-08

Three additions. An experiment can state its intent as typed data, a hypothesis, parameters, metrics and pass
criteria, which `Plan`, `validate` and `up` check before any trial. A packed experiment package can be pushed to
an OCI registry and pulled back by its package digest. A `qemu-microvm` bundle sizes its guest (`cpus`,
`memory_mb`), and an aarch64 one can ask for the CPU's virtualization extensions, so a zone's guest can itself be
a hypervisor. vxAPI stays `vxedge.v1`, additive only.

**Upgrading from 0.10.x.** No manifest change. Every new field is optional: an experiment without intent reads as
before, and a bundle that names no size boots with the 0.10 defaults (1 vCPU; 128 MiB on x86_64, 256 MiB on
aarch64). `pkg push` and `pkg pull` use `oras`, as part fetch already does.

### Added

- A `qemu-microvm` bundle sizes its guest in `meta.json`: `cpus` (default 1, at most 16, and no more than a pinned
  node has pinned CPUs) and `memory_mb` (default 128 MiB on x86_64, 256 MiB on aarch64). An out-of-range or
  malformed value is refused by name.
- `"virtualization": true` in an aarch64 bundle's `meta.json` gives a guest that is itself a hypervisor the CPU's
  virtualization extensions: QEMU's `virt` machine at EL2, with GICv3. aarch64 only; refused on x86.
- Typed intent on `kind: experiment` (`ARCHITECTURE.md` §6.0.3): `hypothesis`, `parameters`,
  `metrics`, `criteria` and `campaign`, all optional, so an experiment without them reads as before.
  `Plan`, `experiment validate` and `up` check them before any trial and name each field: a
  parameter whose type, unit, bounds or `binds` path does not hold, two parameters binding one
  field, or an arm, sweep or profile setting an undeclared parameter or a value out of bounds is
  `ERROR_REASON_PARAMETER_INVALID`; a criterion with an unknown metric, operands whose units
  disagree, a selection of an arm or parameter value that does not exist, or an aggregate its metric
  kind does not have is `ERROR_REASON_CRITERION_INVALID`. `binds` names a field by id path
  (`traffic_profiles[bg].bandwidth_mbps`), never by text templating. An experiment declares
  `campaign` or `method`, not both.
- `vxedge-core::intent`: the typed blocks, their checks, and `evaluate`, which judges a criterion
  over samples as `pass`, `fail` or `inconclusive` (too few samples, incomplete telemetry) and never
  reports `inconclusive` as a pass.
- `vxedge pkg push <repository>` publishes a packed package as one OCI artifact through `oras`
  (`ARCHITECTURE.md` §6.0.8): artifact type `application/vnd.vxedge.vxp.v1`, one layer that is the
  packed file unchanged (`application/vnd.vxedge.vxp.v1.tar`, so the layer digest is the package
  digest), and a config blob with the package's id, version and the parts and images its lock
  lists. It is tagged with the version. Without `--file`, it packs the package here, which needs a
  matching lock.
- `vxedge pkg pull <repository>@sha256:<hex>` fetches a package by its package digest into the part
  cache (`packages/<hex>.vxp`), keeping it only when the bytes hash to the digest and are a
  canonical packed package; `--into <dir>` also restores the source folder. A tag alone is refused.

## [0.10.0] - 2026-11-08

A zone can now run the instruction set production zone ECUs run. `qemu-microvm` boots aarch64 guest bundles on
QEMU's `virt` machine, beside x86_64 ones in the same vehicle. On an x86_64 host QEMU emulates the guest's CPU
(TCG); KVM is used only on a host of the guest's own instruction set. Each running guest reports which it got, so
a result can say whether it ran under `kvm` or `tcg`, and a `tcg` result is functional only. The aarch64 Linux
probe guest is the vxparts part `zone/linux/stack/probe-bundle-aarch64`. vxAPI stays `vxedge.v1`, additive only.

**Upgrading from 0.9.x.** No manifest change. Existing bundles boot as before: one that names no `arch` is
x86_64, and the virtio-mmio default stays modern. Rust callers that build `vxedge_api::v1::NodeStatus` with a
struct literal add `..Default::default()` for the new `arch` and `acceleration` fields.

### Added

- `qemu-microvm` boots aarch64 guests. A bundle names its instruction set in `meta.json` (`"arch": "aarch64"`, or
  the `org.vxedge.arch` a published vxparts bundle carries; a bundle that names none is x86_64, as before), and
  an aarch64 node runs `qemu-system-aarch64` on the `virt` machine: virtio-mmio, as on `microvm`, and the PL011
  console (`console=ttyAMA0`). KVM is used only on a host of the guest's own instruction set; anywhere else QEMU
  emulates the guest's CPU (TCG), so its results are functional only. `up` names the missing emulator if it is
  not installed. An empty `initrd.img`, the stub a bundle carries when its kernel image holds the whole system,
  is left off the command line: QEMU's arm loader refuses an empty file.
- A `qemu-microvm` bundle chooses its virtio-mmio transport: `"virtio_mmio": "legacy"` in `meta.json` for a
  guest whose virtio-net driver speaks only the version 1 transport. The default
  stays `modern`, which Zephyr's driver requires.
- vxAPI: `NodeStatus.arch` and `NodeStatus.acceleration` (`kvm` or `tcg`) say what a running `qemu-microvm`
  guest actually runs on, read from its emulator's command line. Additive string fields: older clients ignore
  them.

## [0.9.1] - 2026-11-08

Two fixes found by the first gate on a vehicle with an AAOS zone: `down` now stops an attach zone last, and
a run that is still starting refuses another workspace with one stable reason. No manifest or vxAPI change.

### Fixed

- `vehicle down` and `experiment down` stop an attach zone after the other zone nodes, as `up` starts it,
  instead of first. Stopping the platform kills its guest without closing the guest's connections, so a
  node that served one (the AAOS guest's Vehicle HAL connection to its gateway ECU) kept its namespace, and
  its gateway port, until the kernel gave up on the dead peer, and `down` failed with "gateway port … still
  exists 5 s after its namespace was removed". Stopped first, the node closes its connections while the
  guest can still answer.
- Another workspace's `up` or `Plan` while a run is starting is refused with `ERROR_REASON_WRONG_WORKSPACE`,
  as it is once that run is up. Until the run's gateway was recorded, the host only showed objects the
  workspace did not declare, so the refusal was `ERROR_REASON_FOREIGN_WORKLOAD`, or a later check's reason,
  depending on how far that gateway had got. The check now also reads the lifecycle job in flight.

## [0.9.0] - 2026-11-08

A zone can now be a guest that brings its own host stack. `backend: attach` runs the platform through a
small adapter (`attach.yaml`: the interface it creates, and its start, status and stop commands), and the
gateway adopts that interface as the slice port instead of creating one, so the guest's traffic is slice
traffic like any other zone's. This is how an Android Automotive guest joins a vehicle on the platform it
ships on, Cuttlefish today and a vendor hypervisor later (`ARCHITECTURE.md` §9, the AAOS image ladder):
`vx-reference-sedan-03` boots AAOS 26Q2 as its cockpit zone and serves its Vehicle HAL from the vehicle's
signals. A link endpoint can also carry several addresses. vxAPI stays `vxedge.v1`, additive only.

**Upgrading from 0.8.x.** No manifest change is required. vxAPI clients that match `NodeBackend` or
`PayloadKind` exhaustively handle `NODE_BACKEND_ATTACH` and `PAYLOAD_KIND_ATTACH_ADAPTER`. A package locked
by 0.8.0 with a published `ota` artifact store is re-locked with `vxedge pkg lock`. Rust callers of
`vxedge-core`: `EndpointDoc::ip()` returns `Option<String>` (`ips()` gives every address), and struct
literals of `model::Endpoint`, `gateway::plan::EndpointPlan` and `zones::plan::NodePlan` add the new
fields (`extra_cidrs`, `host_interface`, `extra_sources`); a `match` on `gateway::plan::EndpointKind` handles `Adopted`.

### Added

- `backend: attach`, for a guest that brings its own host stack, as a production AAOS guest needs its
  hypervisor vendor's board support (`ARCHITECTURE.md` §9). The device's part is a local adapter directory
  (`kind: attach`) whose `attach.yaml` declares the interface the platform creates and its `start`, `status`
  and `stop` commands. The link endpoint names that interface as `host_interface`, and the gateway adopts it as
  the slice port instead of creating one, recording its previous master in the interface's alias and giving it
  back at `down`. Attach zones start after every other zone node and stop before them. vxAPI adds
  `NODE_BACKEND_ATTACH` and `PAYLOAD_KIND_ATTACH_ADAPTER`, and host capabilities list the backend and the
  `attach` part kind.
- A link endpoint's `ip` may be a list. A container node carries every address on its port, and the gateway's
  source filter accepts each; a VM guest is given the first.

### Changed

- `pkg lock` lists a published `ota` artifact store (`config.artifacts: <ref>@sha256:<hex>`, vxedge
  0.8.0) under `parts` with its digest, as it lists guest bundles, so a pull or an offline copy
  knows to fetch it. It was already pinned through the document's digest in `files`. A package
  locked by 0.8.0 with a published store reports a lock mismatch until it is re-locked with
  `vxedge pkg lock`.
- A daemon refusal prints the daemon's sentence and then its typed reason and gRPC code
  (`reason: ERROR_REASON_LOCK_MISMATCH (FailedPrecondition)`), instead of starting with the
  code's generic description (`The system is not in a state required for the operation's
  execution`). The reason is the same one an agent branches on.

## [0.8.0] - 2026-11-07

A package can now carry a reference vehicle as a copy: `vxedge pkg vendor` copies another folder's
vxedge documents into a package, records each copy and its source in the lock, and `--check` reports a
copy edited in the package or a source that moved since. A vehicle no longer needs a host-built OTA
store either: an `ota` service's `config.artifacts` can name a published config part pinned by digest,
fetched into the part cache at `up` like a guest bundle. vxAPI stays `vxedge.v1`, unchanged.

**Upgrading from 0.7.x.** No manifest or vxAPI change. Rust callers of `vxedge-core` pass the part cache
directory to `services::placed_spec`, which takes it as a third argument.

### Added

- `vxedge pkg vendor <dir>` copies another folder's vxedge documents into the package here, such as
  a reference vehicle from `vxperiments/vehicles/` (`ARCHITECTURE.md` §6.0.7, decision X-5), and
  records each copy in `vxp.lock` under `vendored` with its source (`<owner>/<repo>/<path>`, read
  from git, or `--as`) and digest. Scripts and build outputs stay behind and are listed. A document
  the package already has is overwritten only with `--replace`, unless it was vendored from the
  same source. When the copy leaves the package unbuildable (the scaffold's `main.yaml` names the
  vehicle it replaced), the lock still records the copies and the command says what to fix. Local
  references the package lacks (`./` bundles and artifact stores, `localhost/` images) are listed.
  `pkg vendor --check` reports a copy edited in the package and, when the source is in the same
  checkout, a source that changed since.
- An `ota` service's `config.artifacts` can name a published config part pinned by digest
  (`ghcr.io/vxedge/parts/svc/ota/config/<name>@sha256:<hex>`) as well as a workspace directory. `up` fetches
  it into the part cache, as it does a guest bundle, and mounts it read-only; planning does not need it on
  disk. A host-process service (no `on:`) refuses a published store. `pkg vendor` and the package checks
  no longer list such a store as a missing local directory.

## [0.7.0] - 2026-11-06

`up` now runs what a package's lock says. A `vxp/1` package whose files no longer match its
`vxp.lock`, or that has no lock, is refused with `ERROR_REASON_LOCK_MISMATCH`, naming each
difference; `--unlocked` runs it anyway while authoring and the run records that it was unlocked.
Every run now records the package it came from (id, version, package digest, locked or not) and the
kernel it ran on, in the run record, the audit log and `Run`, so a result can be cited by the
package digest and a `kernel.preempt_rt: preferred` result says which kernel it had. The netlink and
WebAssembly runtimes move up a version with no behaviour change. vxAPI stays `vxedge.v1`, additive
only.

**Upgrading from 0.6.x.** A `vxp/1` package that ran on 0.6.1 without a matching lock is refused
now: run `vxedge pkg lock` in it, or pass `--unlocked`. Packages made by `pkg new` or `experiment
new` already carry their lock. Legacy `<name>.vxp` descriptors are not lock-checked. Rust callers
that build `GatewayUpRequest`, `ExperimentUpRequest`, `VehicleUpRequest` or `WorkspacePlanRequest`
with a struct literal add `..Default::default()` for the new `unlocked` field.

### Added

- `up` runs what the lock says. `experiment up`, `vehicle up`, `gateway up` and `Plan` refuse a
  `vxp/1` package that does not match its `vxp.lock` under the new
  `ERROR_REASON_LOCK_MISMATCH`, naming each file added, removed or changed and each reference that
  disagrees; a missing lock is a mismatch. `--unlocked` (`unlocked` on `GatewayUpRequest`,
  `ExperimentUpRequest`, `VehicleUpRequest` and `WorkspacePlanRequest`) skips the check while
  authoring. Locked or not, a `vxp/1` package that `pkg pack` refuses is refused by `up` too.
  Legacy descriptors and inline manifests are not checked.
- A run records its package and its kernel (`ARCHITECTURE.md` §13). The run record and the `Up`
  audit records gain `package_id`, `package_version`, `package_digest` and `package_locked` for a
  `vxp/1` package, and `kernel_release` and `kernel_preempt_rt` for every run, so a
  `kernel.preempt_rt: preferred` result says which kernel it came from. `Run` gains `package`
  (`PackageRef`: id, version, digest), `package_locked` and `kernel`. `TelemetryService.Collect`
  tells vxtelemetry whether the live run was locked, in `VXTELEMETRY_PACKAGE_LOCKED`: the next
  vxtelemetry records it in `metadata.json`, and 0.3.0 ignores it.
- A committed package, `crates/vxedge-cli/tests/fixtures/two-host`, packs to a frozen digest on
  every host CI runs on, and a second packed-bytes test vector covers long paths split at the
  shortest prefix, a 100-byte name, an empty file and a one-block file. vxtelemetry pins both.

### Changed

- `wasmtime` and `wasmtime-wasi` 49.0.5 -> 50.0.1 (still pinned exactly), the runtime behind `vxcapsule`. No source change was needed. The same reflector capsule answers 199 of 200 probes with the same latency on both, and the startup line and error texts are identical.
- `rtnetlink` 0.23 -> 0.24 (with `netlink-packet-route` 0.34 and `netlink-proto` 0.14), the netlink client behind bridge, veth, address and route setup. No source change was needed; the privileged `netns-integration` job covers it.
- Lockfile update: the semver-compatible dependency updates `cargo update` offers (49 crates). No `Cargo.toml` change and no source change; build, test, clippy `-D warnings`, fmt and `cargo deny` pass. `wasmtime` and `wasmtime-wasi`, pinned exactly, moved separately (above).

## [0.6.1] - 2026-11-05

The toolchain moves to Rust 1.99.1, and `vxedge doctor` now compares versions against the pin instead
of matching the text `1.96`, so it keeps working as the pin moves. A `vxp/1` package can now be
created, locked, packed, unpacked and inspected offline with `vxedge pkg`, and the preflight enforces
what a package `requires`: KVM, a PREEMPT_RT kernel and each listed backend. A `libvirt` zone node now
runs with the host CPU, as a `qemu-microvm` node already did. vxAPI stays `vxedge.v1`, additive only.

### Added

- The preflight that `Plan`, `experiment up` and `vehicle up` run now enforces the rest of a
  `vxp/1` package's `requires`, under `ERROR_REASON_HOST_REQUIREMENT_UNMET` as `gpu` already was:
  `kvm: true` needs `/dev/kvm`, `kernel.preempt_rt: required` needs a PREEMPT_RT kernel, and each
  listed backend must be available here. `Plan` names every unmet requirement, not only the first.
  `kernel.preempt_rt: preferred` runs on any kernel; the run record does not yet note which kernel
  it was.
- `vxedge-core::pkg`, the package lock, packed form and package digest of `ARCHITECTURE.md`
  §6.0.7: a deterministic ustar writer and a reader that accepts only what it writes, `unpack`
  checked by re-packing, and `vxp.lock` built offline from the documents (published parts and
  images as the documents pin them). The packed-bytes test vector is frozen, and Python's
  `tarfile` writes the same bytes.
- `vxedge pkg new | validate | lock | pack | unpack | inspect`, local and offline. `pkg validate`
  adds the package checks to `experiment validate`'s and names each file the lock does not
  match; `pkg lock --check` reports without writing; `pkg pack` refuses a stale lock and a target
  inside the package, writes `<name>-<version>.vxp` beside it and prints the digest; `pkg inspect`
  prints descriptor, lock and digest from either form.

### Changed

- The toolchain moves from Rust 1.96.1 to 1.99.1 (`rust-toolchain.toml`, `rust-version` 1.99).
  `vxedge doctor` now compares versions instead of matching the text `1.96`: it requires a rustc
  at or above the pin in `rust-toolchain.toml` (read at build time, so the check follows the pin)
  and enforces the protoc 3.21 and buf 1.71 floors it already named, so a protoc older than 3.21
  now fails the check. `vxedge-api` allows two clippy lints that 1.99 raises in tonic and pbjson
  generated code.
- `Plan`'s per-backend host checks are named with the manifest's backend names
  (`backend qemu-microvm`, not `backend qemu_microvm`).
- `experiment new` scaffolds a `vxp/1` package: `vxp.yaml` with id `local/<id>` (or
  `--namespace <org>`) and its first `vxp.lock`, instead of a legacy `<id>.vxp`. Legacy
  workspaces still run; the `pkg` verbs tell them how to migrate.

### Fixed

- A `libvirt` zone node now gets the host CPU (`<cpu mode='host-passthrough'/>`), as a
  `qemu-microvm` node already does with `-cpu host`. With no CPU named, libvirt defaulted to
  `qemu64`, and a guest that needs the host's CPU features printed nothing.

## [0.6.0] - 2026-11-05

An experiment can now be described by a `vxp/1` package descriptor, `vxp.yaml`, with a namespaced
id, a SemVer version and the host it requires. A daemon refuses a descriptor schema it does not read
and a package whose `requires.vxedge` range excludes it, each with its own error reason. Legacy
`<name>.vxp` descriptors still load. qemu-microvm guests now each get their own MAC and the
virtio-mmio transport Zephyr needs, so several qemu guests on one slice all answer unicast; earlier
multi-guest qemu measurements may have been affected. vxAPI stays `vxedge.v1`, additive only.

### Added

- `vxp/1` package descriptors (`ARCHITECTURE.md` §6.0.3): `vxp.yaml` with `schema: vxp/1`, a
  `namespace/name` id whose name is the experiment id, a SemVer `version`, a required `entry`, and
  `title`, `license`, `authors`, `requires` and `provenance`. Unknown keys are refused, and `x-`
  keys are carried and ignored. The document glob skips `vxp.yaml`, in the CLI and the daemon alike.
- `ERROR_REASON_PACKAGE_SCHEMA_UNSUPPORTED`: `Plan`, `experiment up` and `vehicle up` refuse a
  descriptor whose `schema` this build does not read, naming the ones it does.
  `HostCapabilities.package_schemas` lists them.
- `ERROR_REASON_VXEDGE_VERSION_UNSUPPORTED`: a package whose `requires.vxedge` range excludes
  the daemon is refused before anything is provisioned.
- Validation refuses a `.vxpignore` that excludes the descriptor, `vxp.lock` or a document, which
  would leave the workspace identity blind to what the experiment is made of.

### Changed

- Legacy `<name>.vxp` descriptors load as before, and are refused beside a `vxp.yaml`. A `*.vxp`
  holding a tar archive is reported as a packed package rather than parsed, and a legacy file that
  declares a `schema` is told to become `vxp.yaml`.
- `requires.kvm`, `requires.kernel.preempt_rt` and `requires.backends` are read and checked for
  shape, but not yet enforced by the preflight; `requires.vxedge` and `requires.gpu` are.
- Backend names come from one table (`Backend::as_str`), which the manifest reader and the
  descriptor both use.

### Fixed

- qemu-microvm guests get a non-legacy virtio-mmio transport. QEMU's default is the legacy
  (version 1) one, which Zephyr's driver refuses, so a Zephyr guest found no network device. Linux
  guests speak both versions and are unchanged.
- qemu-microvm guests get a stable, unique MAC. QEMU gave every guest `52:54:00:12:34:56`, so on a
  vehicle with several qemu guests on one slice the bridge delivered unicast to one of them and the
  others answered nothing, while ARP still worked. The MAC comes from the node id, as it already did
  under Cloud Hypervisor, and both backends now share one function.

## [0.5.3] - 2026-11-04

A workspace's identity no longer changes when it is its own git repository or an editor leaves a
swap file, and every recorded identity names the rule that produced it. Identity values differ from
0.5.2's by design: a run recorded by an older daemon reads as `vxws/1` and is still restored after an
upgrade. The `.vxp` descriptor is now checked against the experiment it names. vxAPI stays
`vxedge.v1`, additive only (`Run.workspace_identity_algorithm`). Release together with vxtelemetry
0.3.0, which computes the same identities and archives every file they cover.

### Changed

- A workspace's `.vxp` descriptor is now checked against its documents. Its `id` must equal the
  experiment's id, and its `entry`, when given, must name the file holding the experiment.
  `experiment validate`, `manifest validate`, `WorkspaceService.Plan` and `up` all run the check,
  and the daemon refuses with `ERROR_REASON_WORKSPACE_INVALID` before provisioning anything.
- `Workspace::load` reads the descriptor, so a malformed `.vxp`, or a second one, fails
  validation instead of failing later at `experiment up`.
- The workspace identity is now computed under `vxws/2` (`ARCHITECTURE.md` §13). It skips `.git`
  at any depth, editor swap and backup files, and whatever a root `.vxpignore` names in
  `.gitignore` syntax, so a workspace that is its own repository, or that an editor has touched,
  keeps its identity. `results/` and `.git` cannot be re-included, and `.vxpignore` is itself
  hashed. Values differ from 0.5.2's by design.
- Every recorded identity names its algorithm: `Run.workspace_identity_algorithm` (new, additive),
  `identity_algorithm` in the run record, `workspace_identity_algorithm` in audit lines. A run
  recorded by an older daemon reads as `vxws/1`, is verified under `vxws/1`, and is still restored
  after an upgrade rather than refused as changed.
- `Workspace::content_sha256` is replaced by `Workspace::identity` and
  `Workspace::identity_with`, which return the value with its algorithm.

## [0.5.2] - 2026-11-04

Closes the vxAPI upgrade plan. `HostService.Capabilities` now answers from the checks `up` itself
makes, so it cannot tell an agent a backend is available when `up` would refuse it, and it reports
the GPU. `traffic up` refuses before starting when an endpoint is not on the host, and status reads are
four times faster. Verified live through `vxmcp`.

### Added

- `HostCapabilities.gpu`: the best NVIDIA GPU the driver reports, the probe a workspace's
  `requires` is checked against.
- `ERROR_REASON_ENDPOINT_NOT_ON_HOST`: `TrafficService.Up` refuses a profile whose node-side endpoint
  is inside a node, because its zone is up, and names `--stage gateway`. It used to start a job that
  failed with a shell error.

### Fixed

- `HostService.Capabilities` and `WorkspaceService.Plan`'s backend checks report the container
  backend only where Podman answers, as the preflight requires, and probe the emulator the
  qemu-microvm backend starts. They checked only that `ip` and a fixed binary name were on `PATH`.
- Status is observed concurrently: each node in its own probe, and `vehicle status` reads the
  gateway, nodes, services and signal plane at once. On `vx-vehicle-03`, `vehicle status` and
  `RunService.List` went from 6.0 s to 1.6 s and `zone list` from 2.4 s to 1.3 s. `RunService` reads
  one workspace status per call, and answers `STAGING` without observing while a lifecycle job runs.

## [0.5.1] - 2026-11-04

A run's state is now observed, not assumed. After a daemon stopped in the middle of `up`,
`RunService` reported the half-built run as `RESOURCE_STATE_UP`, so an agent trusting the typed field
would have taken it as ready. Verified live on `vx-vehicle-03` with the daemon stopped during the
zone, compute and signal-plane stages.

### Fixed

- `Run.state` rolls up the workspace's status: `UP` only when every zone, compute node, service and
  signal plane it declares is up, `DEGRADED` for a half-built run until `up` or `down` converges it,
  and `STAGING` while a lifecycle job holds the host. It was the gateway's state alone.

## [0.5.0] - 2026-11-04

vxAPI for agents. An agent can plan a workspace, bring it up, follow its jobs, read typed status,
run traffic, collect the evidence and recover from a restart, branching only on typed fields: enum
values, `ErrorReason` on every refusal, and run and job ids that never name the wrong thing. The
contract stays `vxedge.v1`, additive only; `buf breaking` passes against `v0.3.0`, and `vxmcp`
0.1.0 still works against this daemon. The release gate ran live through `vxmcp`: ten consecutive
`vx-vehicle-03` runs with a daemon restart each, cancel during `up`, libvirt on `exp-002-ws`, and
traffic and collection on `exp-001-ws`, each leaving the host clean
([evidence](https://github.com/vxedge/vxperiments/tree/main/results/vxapi-0.5.0-gate-2026-11-04)).

### Added

- `vxedge-api` gains a `serde` feature: every message and enum serializes in the canonical
  Protobuf JSON mapping, with enum values by name and fields at their default value emitted, not
  omitted. `vxmcp` returns its tool results this way.
- `TrafficService.Status`: each profile as running, finished or failed, from the exit code its
  process left, so an agent knows when a load run is over.
- `TelemetryService.Collect`: runs `vxtelemetry collect` as a job and returns the archive, with its
  sha256, as `Job.artifact`. It records the digest of every image the workspace runs.
  `vxedge telemetry up`, `down` and `collect` stop being scaffolds. `StreamMetrics` is not built.
- Event resume: `Subscribe { after_id }` replays from a bounded history of 1,024 events, and a
  cursor that history no longer holds is refused as `ERROR_REASON_EVENTS_LOST`. A subscriber that
  falls behind gets the same reason and its stream ends, instead of a silent gap.
- `run.up` and `run.down` events, whose resource is the run, and `run_id` on every event.
- `Subscribe.kinds` accepts a family: `zone` matches `zone.up` and `zone.down`.
- `WorkspaceService.Plan`: what `up` would do and whether it would be refused, with typed problems,
  planned nodes and services, every image, and host checks, without touching the host. It runs the
  same checks as `vehicle up` and `experiment up`, and a test fails if the two disagree.
- `HostService.Capabilities`: which backends this host can run, the part kinds, and how many runs it
  holds at once.
- Structured errors: every refusal carries `google.rpc.ErrorInfo` with an `ErrorReason` and the
  domain `vxedge.v1`, and a failed job carries `Job.error_reason`, including from its stages. A test
  fails if any refusal bypasses the reasons. New reasons: `INVALID_REQUEST`, `NOT_FOUND`,
  `BACKEND_UNAVAILABLE`, and `NODE_PORT_GONE` for `zone up` after `zone down` on a container node.
- `JobService.List`, filtered by state, kind, run and parent, and `JobService.Cancel`, which stops a
  job and its stages at their next step. A `down` cannot be cancelled.
- Composite jobs link their stages through `Job.parent_job_id`, and every job carries its `run_id`.
- `request_id` on `TrafficService.Up` and `NosCheckService.Verify` returns the job a retry started.
- Runs: `RunService` reports the provisioned workspace on this host, and verbs accept a `RunRef`,
  which is refused if it is not the active run. A run's id lasts from the first `up` to the last
  `down`, across repeated `up` and daemon restarts.
- Typed node status (`NodeStatus`) on zone and compute lists, `vehicle status` and `experiment
  status`: backend, zone, role, port, peer, VLAN and payload with digest. `experiment status` also
  carries the gateway.
- `RESOURCE_STATE_UNPROVISIONED`, for a declared device nothing provisions.
- `vehicle up` and `down` honour `stages`, with `--stage` on the CLI. `--stage compute` is new on both
  `vehicle` and `experiment`.
- A `kind: vehicle` document can declare `signal_plane.kuksa`, the Kuksa databroker placed on a container device with `on:`, under the same rules as a placed service. Its placement is checked when the workspace loads. `vehicle up` and `experiment up` start it in the device's container group, after compute and before services, `experiment up --stage signal-plane` starts it alone, and `status` and events report it as `SIGNAL_PLANE`. A databroker that exits right after it starts fails the job. It runs with `--insecure`, so slice isolation is its only protection.

### Changed

- Event ids carry a per-daemon prefix, so an id from before a restart cannot match a new event.
- `experiment up` runs the checks `vehicle up` does before touching the host: local images, guest
  bundles, capsule modules, another vehicle on the host, and placed services. Both also refuse a
  runtime dir too long for a Cloud Hypervisor API socket before any node starts.
- One lifecycle operation runs at a time: a second call for the same thing returns the running job,
  and any other is refused as `ERROR_REASON_BUSY` (`ABORTED`).
- Job ids carry a per-daemon prefix, and job history is bounded, so an old id is reported unknown
  rather than naming another job.
- A service that exits straight after starting fails `svc up`, as the signal plane already did.
- `ZoneService` no longer lists or addresses hpc devices, and `experiment up` brings them up through
  `ComputeService`, in a compute stage, so their audit lines and events say what they are.
  `vxedge zone up` on an hpc device now answers not found, naming `vxedge compute`.
- `experiment up` refuses a workspace that is not the active one, as the `vehicle` verbs do.
- `since_unix_ms` is 0 unless the transition time is known. `observed_unix_ms` says when a status was
  read.
- A stage the daemon does not know is refused rather than ignored.
- `compute list` shows the zone, like `zone list`.
- `experiment status` prints state names, and takes `--json`.

### Deprecated

- `Apply`, `Remove` and `PushImage` on `ZoneService` and `ComputeService`, which were never built.
  `TelemetryService.StreamMetrics` is marked not built in the contract.

### Fixed

- A staged `vehicle` or `experiment` verb is an exact duplicate only with the same stages. `up --stage gateway`
  while a full `up` runs is refused as `BUSY` instead of being handed the full job. Found live.

## [0.4.1] - 2026-11-02

A vehicle now outlives its daemon. Zone and compute verbs keep working after a daemon restart, a placed
service reads correctly however it is asked for, and `experiment status` answers only for what is
active. A live run on `vx-vehicle-02` covered a `kill -9` of the daemon: a new daemon read the real
vehicle, all 8 flow checks passed, and `vehicle down` left nothing behind.

### Added

- `vxedge ota status`, the CLI verb for `SvcService.Status`.
- `vxedge vehicle status --json`.
- `crates/vxedged/tests/rpc_contract.rs`: tests that run a real `vxedged` over a Unix socket through
  the generated clients, unprivileged, as part of plain `cargo test`.

### Changed

- `ExperimentService.Status` refuses a workspace that is not the active one, as the `vehicle` verbs
  do, and reports the declared services. An experiment brought up without its services stage now
  reads as degraded.
- `service.up` and `service.down` events use the id `SvcService.Status` reports (`svc-ota`, not `ota`).

### Fixed

- `SvcService` read a bare vehicle workspace as invalid, so `Up` failed and `Status` said a placed
  service was not running whatever it was doing.
- `SvcService.Status` with no workspace always read a placed service as down. It now uses the active
  workspace.
- Zone and compute verbs failed with "no active experiment" after a daemon restart, while the vehicle
  was still up. The daemon now rebuilds its state from the active record, and refuses a workspace
  edited since `up`.
- `ZoneService.List` reported hpc devices as zones. They now report as compute.

### Known limits

- `zone up` on a container node after `zone down` fails, because the gateway port is destroyed with
  the namespace. The error says so, and `vehicle up` recovers it.
- A workspace with no directory, such as an inline manifest, cannot be restored after a restart.
- The limits in 0.4.0 stand.

## [0.4.0] - 2026-11-02

A fifth zone backend, and every backend proven in one vehicle. `backend: wasm-capsule` runs a
WebAssembly component as a sensor or ECU node, for parts simulable as a sandboxed control loop rather
than a full guest kernel. `vx-vehicle-03` brings up six zones on qemu-microvm, cloud-hypervisor,
wasm-capsule and container from one workspace; the run is in
[`vxperiments/results/all-backends-2026-11-02`](https://github.com/vxedge/vxperiments/tree/main/results/all-backends-2026-11-02).
Its guests are probes, so it shows the backends provisioning and isolating together, and it is not
a measurement. The phase-3 gate on `vx-vehicle-02` was repeated on this code and still holds.

### Added

- `backend: wasm-capsule`: a zone node can run a WASI 0.2 command component, a `kind: wasm` part that
  is a local file or published by digest. Its network is a container node's: a named namespace with
  the gateway port as `eth0`. The new `vxcapsule` binary runs it inside that namespace, unprivileged
  and with no filesystem access, and ships beside `vxedged`. It runs as a separate process, so a stop
  reaches an idle capsule and a capsule outlives a `vxedged` restart.
- `vxedge doctor --tier 2` reports Cloud Hypervisor, as an optional check.

### Fixed

- A Cloud Hypervisor guest is seen from a daemon with another runtime dir, through its VMM's API
  socket. It used to read as down there, so `up` could start a second VMM and `vehicle down` could
  remove the gateway from under it. The host check for a vehicle this workspace does not declare
  names these guests too. Both daemons must run as the same user.
- Under `setcap`, `vxedged` could not create a node's named namespace, because `/run/netns` is root's.
  Creating and removing one now uses the `ip` sudo entry when `vxedged` is unprivileged.
- `vxedge experiment new` named a part that was never published, carrying another part's digest, so a
  generated workspace could not pull it. It now uses the local `vxprobe`, as the shipped experiments
  do.

### Security

- Lockfile update `pulldown-cmark` 0.13.5 -> 0.13.6, which fixes RUSTSEC-2026-0433 (quadratic parsing
  with `ENABLE_WIKILINKS`). It is a build-time dependency via `prost-build`.

### Migration

- A `wasm-capsule` node needs `vxcapsule` beside `vxedged`, on `PATH`, or named by
  `VXEDGE_CAPSULE_BIN`. The release archive carries it. Nothing else changes for existing workspaces.

### Known limits

- `wasm-capsule` is validated on the `reflector-capsule` part only, and that published package is
  private for now, so a public run builds it from `vxparts`.
- Cloud Hypervisor CPU pinning is untested, and why a guest needs a stable MAC is still not
  understood.
- `vxedged`'s runtime dir must be short: a Cloud Hypervisor node's API socket lives there, and a Unix
  socket path has a length limit. `up` fails naming the path, after earlier nodes have started, and
  `down` then cleans up.
- `experiment up` has no wrong-workspace check, and `experiment` verbs do not read the host.
- The limits in 0.3.0 on device attachments, `role: gateway`, `resources` and placed services stand.

## [0.3.0] - 2026-11-02

`vxedge vehicle up` now brings up a full vehicle from one workspace: a gateway, zones on several
backends, central compute and a service placed on a slice. This is the phase-3 gate, and it passed
on `vx-vehicle-02`; the run is in
[`vxperiments/results/phase-3-gate-2026-11-01`](https://github.com/vxedge/vxperiments/tree/main/results/phase-3-gate-2026-11-01).
The guests in that run are probes, so it is a provisioning result, not a measurement.

Also new: containers and 5G pods run over the Podman API, container zones can run an OCI image, zones
can boot under Cloud Hypervisor, and the `vehicle` verbs refuse to act on the wrong vehicle.

### Added

**Vehicles**

- A `kind: vehicle` document can declare `services`, each placed on a container device with `on:`.
  The service runs as a member of that device's container group, so it answers on the device's
  slice only. Placement is checked when the workspace loads, a placed image must be `localhost/` or
  digest-pinned, and one service type cannot be declared on both a vehicle and its experiment.
  `svc up`, `down` and `status` handle placed services.
- `localhost/…` part refs name an image in the host's Podman store: local, no digest needed, and run
  as a container device's payload.
- `vehicle up` and `down` have a compute stage. Hpc devices go through `ComputeService` in the order
  `ARCHITECTURE.md` §5.4 gives, so audit lines and events name them as compute.
- `VehicleStatus.gateway` (additive): per-slice, ingress filter and impairment detail for
  `vehicle status`.
- `JobService.Watch` on a composite job shows each sub-job's steps, not one line per stage.
- `VehicleService` audit lines carry the workspace sha256.

**Zones and containers**

- `backend: cloud-hypervisor`: a zone node can boot a guest bundle under Cloud Hypervisor, over its
  REST API on a per-node Unix socket. It adopts the gateway's tap without touching its addressing,
  and reads liveness from the socket, so a killed VMM reads as down and the next `up` recovers it.
  `qemu-microvm` remains available.
- A zone `container` node can run an OCI image. A node with a digest-pinned or `localhost/` container
  part runs it in a container group named after the node: an infra container owns the network
  namespace, the gateway port moves in as `eth0`, and the image starts as a member. Nodes with
  `local/…` parts stay a named netns the runner execs into, so every existing workspace behaves as
  before.
- `vxedge_core::containers`: container groups over Podman's REST API on the rootless user socket. A
  group replaces a `podman pod` and shares only its network namespace. Membership is by label and `up` converges by a spec hash, so a
  second `up` keeps what matches and recreates only what changed.

### Changed

- `vehicle status` plans from the workspace and observes the host, so it stays right after a daemon
  restart. It reports zones, compute and services by kind, prints state names and the rolled-up
  state, and lists declared devices nothing provisions.
- `vehicle up` plans every node and checks `localhost/` images and artifact stores before touching the
  host, so a workspace that cannot provision no longer leaves a gateway behind.
- A device with two slice attachments is refused at plan time. It used to fail on `eth0` in a
  container and silently lose its second NIC in a microVM.
- The 5G core, RAN and UE pods are driven through the Podman API, not the `podman` CLI. Container
  names (`vx5g-nrf`, `vx5g-ran-gnb`, ...) are unchanged, and each pod's infra container is the
  Kubernetes pause image, pinned by digest.
- `fiveg` and `traffic::profile_up` are `async`.
- A GitHub Release now shows that version's changelog section, and a tag with no section fails before
  anything is attested.
- `deny.toml`: removed the `RUSTSEC-2024-0436` (`paste`) ignore; the crate is no longer in the
  dependency tree.

### Fixed

**The wrong vehicle**

- `vehicle up` of a second vehicle over a running one took its bridge and left its nodes running
  without one, and `vehicle down` of the second vehicle then removed that bridge. `vehicle up`,
  `status` and `down` now refuse anything but the active workspace.
- That check survives a daemon restart, and it reads the host for gateway ports and guests the
  workspace does not declare, so a vehicle started under a daemon with another runtime dir is
  protected too. `experiment down` uses the same record of what is active.
- `vehicle status` reported the active vehicle under whatever id it was asked about.

**Teardown**

- `vehicle down` after a daemon restart skipped every node and removed the gateway from under them. It
  now plans from the workspace.
- A failing node in `down` no longer stops the nodes after it from being torn down.
- `zone down` on a container node returned before the kernel had finished destroying its gateway port,
  so a gateway `up` right after it could keep the dying port and end up with none. `down` now waits
  for the port to go.

**Status and errors**

- A microVM's status and `down` trust its pidfile only when that PID is this node's QEMU. A reused PID
  read as up, and `down` would have killed it. When the pidfile is another daemon's, the guest is
  found through `/proc`.
- `GatewayService.Status` reports a planned gateway with no bridge as down, not degraded.
- `experiment up` reported success with no zones when the zone plan failed. It now fails, naming the
  plan error.
- `virsh` failures were reported as a missing `CAP_NET_ADMIN`, which hid libvirt's real error.
- A `libvirt` `up` whose start failed never converged.
- A second `vxedge experiment up` over a running 5G core failed with `File exists` on the bridge
  attachment veth; it is now a no-op.

### Security

- The `libvirt` zone backend runs `virsh` as `vxedged`'s own user, no longer through `sudo`. `virsh` is
  a client of `libvirtd`, which authorizes callers by `libvirt` group membership, so escalating it
  only widened what `vxedged` ran as root. `vxedge doctor --tier 2` checks that `qemu:///system`
  answers without `sudo`.
- Lockfile update `pulldown-cmark` 0.13.4 -> 0.13.5, which fixes RUSTSEC-2026-0414 (exponential event
  growth with `ENABLE_WIKILINKS`). It is a build-time dependency via `prost-build`.

### Migration

- Under `setcap`, `vxedged` needs `cap_net_admin,cap_sys_admin`: container zones enter a network
  namespace, which is `setns(2)`.
- 5G hosts, OCI container nodes and placed services need the rootless Podman socket
  (`systemctl --user enable --now podman.socket`, plus `loginctl enable-linger` on a host you reach
  over SSH). 5G hosts also need `passt`. See `docs/TESTBED-SETUP.md` Tier 2. `vxedged` starts without
  the socket and connects on first use.
- `vxedged`'s user must be in the `libvirt` group for the `libvirt` backend.
- Pods created by an older `vxedged` carry no `io.vxedge.group` label, so this version cannot manage
  them. `vxedge experiment up` and `down` refuse to run over them and print the command to remove
  them once: `podman pod rm -f vx5g vx5g-ran $(podman pod ps -q --filter name=vx5g-ran-ue-)`.
- A script that parses `vehicle status` needs updating: the output now has state names and kinds.
- A script that brought one vehicle up over another now gets a refusal. Bring the first one down.

### Known limits

- A device takes one slice attachment. `role: gateway` devices run as ordinary nodes, and `resources`
  is recorded but not enforced.
- Only `ota` can be placed on a device. A placed service that dies makes its device read as down.
- `vehicle down` takes about 15 s per container, waiting out the stop timeout of a payload that does
  not handle SIGTERM.
- `localhost/` images are per host, so a run using them reproduces for its author until they are
  published.
- `experiment up` has no wrong-workspace check, and `experiment` verbs do not read the host. A
  container or Cloud Hypervisor guest is seen by the host check through its gateway port only.
- Another daemon cannot see a Cloud Hypervisor guest. Its kernel command line goes over the API, so
  the `/proc` lookup that finds a microVM does not apply. A daemon with a different runtime dir on the
  same workspace reads the guest as down, and `vehicle down` from there can remove the gateway from
  under it. This comes from reading the code, not from a run. Use one runtime dir.
- Cloud Hypervisor is validated on the `linux-probe` bundle and v54.0 only, and live-tested as root
  in a network namespace; an unprivileged VMM booted separately, outside this backend, and traffic
  through one is untested. CPU pinning is untested on this backend, which is not part of the phase-3
  gate: `vx-vehicle-02` uses `container` and `qemu-microvm`.
- A node under Cloud Hypervisor gets a stable MAC derived from its id: unicast to the guest failed
  without one, and why is not yet understood.
- `vehicle down` leaves a Cloud Hypervisor VMM that stopped answering still running, and the next `up`
  then fails loudly. With `VXEDGE_NETNS` set, an unprivileged `vxedged` refuses to start one, and
  `vxedge doctor` does not check for the binary yet.

## [0.2.0] - 2026-10-21

### Added

- Tag-triggered release workflow (`.github/workflows/release.yml`): builds `vxedge` and `vxedged` for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (native Ubuntu 24.04 runners, `--locked`), publishes `vxedge-<version>-<target>.tar.gz` archives with a `SHA256SUMS`, and attaches build provenance (`gh attestation verify`). `workflow_dispatch` is a dry run that creates no release.
- Open-source release preparation: `LICENSE` (Apache-2.0), `NOTICE`, rewritten `README.md`. Crate `license` metadata is now `Apache-2.0` (was `MIT OR Apache-2.0`).

### Changed

- **BREAKING: host interface names derive from the device id, not from position.** `vz0`/`vzp0`
  become `vz-<stem>`/`vzp-<stem>`, where the stem is the sanitised device id, shortened to a
  readable head plus a hash of the whole id when it exceeds the kernel's 15-byte `IFNAMSIZ`
  limit (`node-cont-01` → `vz-node-c-32cc`). Campaign scripts address these names directly, so
  this breaks them once, deliberately — see `ARCHITECTURE.md` §6.0.5 for the contract.

  Positional names made traversal order load-bearing: adding a device renumbered the rest, and
  two views of the same topology could number it differently. exp-002 declares its arms
  `cont, microvm, libvirt` and sorts to `cont, libvirt, microvm`, so its H3 arms swapped
  interfaces between the two schema paths — the campaign would have measured libvirt and
  reported microvm, passing every test on the way. A name now depends on its own device and
  nothing else; two ids that collapse to one name are refused with both named. `Entity::
  device_order` is deleted, and the gateway and zone plans join by interface name rather than
  by index.

- **BREAKING: §6.1 experiment manifests and §6.2 vehicle manifests are deleted.** `vxedge up`,
  `vxedge experiment up`, the daemon and `vxedge manifest validate` all read §6.0 workspaces and
  nothing else. Pointing any of them at a retired manifest reports what the document is and
  where to go instead. `vxmodel render` (vxmodels) moved to workspaces first, so no CI gate was
  ever left red.

- `vxedge manifest validate` takes a §6.0 workspace — a directory, or one file of
  `---`-separated documents — and runs every cross-file check *and* every model invariant, the
  same checks `up` runs.

- `vxedge zone up|down --vxid` accepts a **device id** as well as a zone id. A zone is a region,
  and exp-002's three packaging arms share one; region-only selection could start only all
  three at once, which is the concurrent-guest CPU contention that invalidated exp-002b's first
  campaign.

- `vxedge zone list` reports each device's `port=` and `peer=`, so the device → interface
  mapping is answerable without recomputing a shortened name by hand.

### Added

- **Link endpoints take an object form**: `{ node, port, ip }` alongside the bare `node:port`
  string, pinning a host address on an attachment. exp-002's three arms share one VLAN and are
  told apart only by address, and §6.0 had nowhere to put one. Addresses are CIDR-checked at
  load time. The form is deserialized by hand rather than with `#[serde(untagged)]`, so a
  misspelled key inside the object is reported as a misspelled key.

- **A baseline part can state its `kind`** (`container` | `bundle`), validated against the
  device's backend. A part knows what it is and the device knows how it is run; deriving one
  from the other made a mismatch unrepresentable rather than rejected — the check H3 needs
  most, since it runs one function on three backends from three parts.

- **A workspace can be one file.** `---`-separated documents load exactly as a folder does, and
  `Workspace::from_yaml` gives callers with no directory — an inline manifest over vxAPI — the
  same loader. Every reference is by id, so the file boundary never carried meaning.

- `model::load_dir` / `model::load_yaml`: workspace → validated → checked model in one call, and
  the daemon's single entry point for manifest text.

### Removed

- `vxedge-core::manifest` in full — `ExperimentManifest`, `VehicleManifest` and the §6.1
  composition types they shared (~876 lines) — plus `gateway::plan::resolved_backend`, which
  existed to turn a §6.1 `image.kind` into a backend that §6.0 states outright.
- `vxedge-core::lower` (§6.0 → §6.1 lowering), `model::adapt` (§6.1 → model), and the
  `plan-diff` example. Lowering existed only so the daemon could hand `vxtelemetry` a §6.1 file;
  `vxtelemetry` reads workspaces now. `plan-diff` compared the two planning paths, and there is
  one.

### Fixed

- **A VM's guest bundle was unreachable in a §6.0 workspace.** The zone planner looked a
  device's software up by *function id equals device id* — true in §6.1, false here — so every
  libvirt and qemu-microvm arm planned as a VM with no bundle to boot. It resolves through
  `deployed_on` now, and a device hosting two bootable parts is refused rather than half-booted.

- A part error other than "no part at all" was swallowed while building the model, so a kind
  mismatch silently produced a function that ran nothing.

- `manifest validate` read a file with `serde_yaml_ng::from_str`, which fails outright on a
  `---`-separated document set — so a workspace held in one file fell through the sniffer into
  the §6.1 branch and was rejected. It reads the first document now.


### Added

- **`ExperimentService` is implemented in `vxedged`** — `vxedge experiment up` provisions the
  gateway (including the 5G core when the manifest declares `s-nssai` slices), then every zone,
  then the declared services; `down` reverses it; `status` aggregates. The RPC had been in
  `proto/vxedge/v1/lifecycle.proto` since phase 1 with nothing behind it, and campaign scripts
  did the sequencing themselves. **No proto change was needed.**

  **`up` does not start traffic, by design.** `up` is required to be idempotent and reconciling —
  running it twice is a no-op — and traffic generation is a time-bounded process rather than a
  converged state, so "start a 60-second load run" cannot be made idempotent. It stays
  `vxedge traffic up`. The split is also what a measurement campaign needs: a sweep varies
  offered load over a topology that must be identical across arms. The success message says so
  outright, so nobody waits for numbers that are not coming.

  Composition rather than reimplementation: each stage submits the *existing* service's job and
  awaits it, so nothing is duplicated and sub-jobs stay individually visible through
  `JobService` — a failure is attributable to a stage. `down` is best-effort, because a teardown
  that stops at the first error strands everything after it. The manifest is resolved once and
  handed to every stage as `inline_yaml`, so an edit made mid-run cannot leave the gateway on one
  revision and the zones on another.

- **A `ManifestRef.path` naming a directory is a §6.0 workspace.** The daemon loads, validates
  and lowers it via `vxedge_core::lower::lower_path_to_yaml`. The reproducibility checksum
  therefore covers the *lowered* manifest, which is the correct thing to hash: results are keyed
  to what actually ran, and lowering is pure, so the same workspace always yields the same hash.

### Removed

- **`vxedge experiment lower`.** Lowering is a manifest transformation the daemon owns; a verb
  for it in the CLI would have made every frontend reimplement it, and §6.0 is the only schema an
  OEM engineer authors — no frontend should need to know the older one exists.

### Changed

- **`vxedge experiment up|down|status` are addressed by the working directory**, not by
  `--manifest`. They resolve the single `.vxp` in the directory they were run from, the way
  `terraform apply` resolves the configuration in the current directory; `vxedge experiment new
  <name>` creates `./<name>/`; the global `--chdir <dir>` is the escape hatch for scripts.
  `experiment validate` and `experiment lower` lose their path argument for the same reason.

  Two behaviours are deliberate, both Terraform's. **Discovery does not walk up to parent
  directories** — `git` searches upward, Terraform does not, and running from inside `results/`
  must fail rather than silently resolve the parent experiment and re-provision it. And
  **exactly one `.vxp`** is required: the ambiguous error names the files it found, because
  which one to remove is the engineer's call and they cannot make it from a count.

  New `vxedge-core::package` owns the `.vxp` descriptor and discovery, kept separate from
  `Workspace::load` so a broken experiment document still produces a good "which workspace is
  this" error. `requires` is parsed but not yet enforced.

### Fixed

- **`watch_job` printed every progress step twice.** A watch stream delivers the current snapshot
  on subscribe and again on the first change. Dedup compares what is actually displayed, since
  `updated_unix_ms` differs on every message and would defeat a whole-value comparison.

- **`ZoneService`'s "no active experiment" error still told users to run
  `vxedge up --manifest <exp.yaml>`** — a flow that no longer exists.

- **Every error message the CLI produced was rendered with `Debug`, not `Display`.**
  `fn main() -> Result<_, _>` formats its error with `{:?}`, so a `thiserror` type printed as a
  struct dump — `NotAWorkspace { dir: "/x" }` instead of the sentence explaining what to do
  about it. Every actionable message in `vxedge-cli` and `vxedge-core` was being discarded that
  way. `main` now handles the error itself and walks the `source` chain, which additionally
  surfaces the underlying cause (an io error, a YAML parse position) that `Box<dyn Error>`'s own
  `Display` stops short of.

### Added

- `vxedge experiment lower [path] [-o <file>]` and `vxedge-core::lower` — a pure transformation
  from a §6.0 workspace folder to the §6.1 experiment manifest the daemon already runs. This is
  what closes the gap between "a workspace validates" and "a workspace runs" without putting
  orchestration in a frontend: the CLI stays a 1:1 vxAPI wrapper and the daemon is unchanged.

  Lowering hands its output to `ExperimentManifest::from_yaml`, so a lowering bug surfaces as a
  §6.1 validation error rather than a silently wrong manifest. It resolves what §6.0 keeps
  normalised and §6.1 repeats: a slice's `vlan` onto every node iface bound to that slice, and a
  traffic endpoint's component id into §6.1's `<zone-vxid>:<node-vxid>` form (the zone vxid is
  synthesized during lowering, so a workspace author cannot name it and must not have to). What
  it cannot carry is refused with the fix in the message, never guessed: a component with more
  than one part (§6.1 has one `image` per node — publish a `stack` composite), a component with
  no part, a zone with no `position`, a compute component used as a traffic endpoint.

  `channels` does not survive lowering — §6.1 has no interaction layer. That is a limitation of
  the older schema rather than of the workspace model, and it is why wiring `experiment up` to
  the workspace shape directly is the follow-up rather than this.

  Building it found six defects in the §6.0 scaffold and validator that neither review nor the
  validator caught, because none of them are shape errors — they are completeness ones. A
  gateway with no part; an invented `traffic_profiles[].slice` field that is not in §6.1;
  `memory_gb` where §6.1 says `memory`; a zone/node vxid collision; traffic endpoints and
  Prometheus scrape targets in forms nothing resolves. Four are fixed in the scaffold, two
  became new validation errors (below). Tests assert the lowered manifest survives
  `GatewayPlan::from_manifest` **and** `TrafficPlan::from_manifest`, not merely that it parses:
  §6.1's composition validator never looks at traffic endpoints, so "valid" was not enough to
  know the topology is provisionable.

- `vxedge experiment validate [path]` and `vxedge-core::workspace` — loads a workspace folder
  and runs every cross-file check, reporting all problems at once rather than the first.
  Checks: exactly one experiment; document- and component-id uniqueness across the workspace;
  vehicle/baseline references; `target_ids`, link endpoints and channel endpoints resolving to
  real components; `carried_by` naming real links **and the channel's endpoints actually being
  reachable over them**; the cross-file slice join (the vehicle names a slice, the experiment
  must define it); published refs being digest-pinned while local refs need not be; **every
  component being given software by some baseline** (a gateway that boots nothing validated
  cleanly before); and **traffic endpoints resolving** to a real component or one of the
  symbolic endpoints (§6.1 only rejects a profile when *both* sides fail to resolve, so a single
  typo would otherwise run and measure the wrong thing).

  Additive: it sits alongside the existing manifest path and changes nothing about it, so
  every current experiment keeps parsing. Loading is deliberately non-recursive so a
  `results/` archive cannot be absorbed into the experiment.

- `vxedge experiment new <id> [--template minimal|slicing]` — scaffolds an experiment
  workspace that is ready to edit, with no daemon, no network and no GPU. Generates the
  folder-workspace shape from `docs/ROADMAP.md` Track D: every file declares its `kind`, and
  everything is referenced by unique id rather than by path, so the files can be renamed
  freely. `vxedge-core::scaffold` follows the house layering — `Workspace::plan` is pure data
  and unit-tested, `Workspace::write` is the only part that touches the filesystem, and it
  refuses to write into an existing directory rather than merging into someone's folder.
  Workspace ids are validated against OCI repository-name rules at creation time, because the
  id becomes a repository path component on publish and failing there instead is much worse.

  **The generated workspace uses the proposed ARCHITECTURE.md §6 schema, which is still
  awaiting sign-off, and `experiment up` does not consume it yet.** It exists so §6 can be
  reviewed as something you can open and edit rather than as prose; the generated README says
  so plainly.

## [0.1.0] - 2026-07-13

**Phase-1 gate passed**: H1, H3, and H4 all have reproducible numbers (`vxperiments`).
Repositories were still private at this release.

### Added
- vxAPI proto v1 (`proto/vxedge/v1/*`: common, jobs, events, telemetry, lifecycle) — the
  sole cross-language control-plane contract (2026-07-09).
- 4-crate Cargo workspace: `vxedge-core` (domain lib), `vxedged` (daemon), `vxedge-cli`
  (thin client), `vxedge-api` (generated bindings) (2026-07-09).
- Job engine + event bus (broadcast channel) + JSONL audit log in `vxedged`; CLI `up`/`down`
  stream job progress (2026-07-09).
- vxgateway backend (H1 minimum): Linux bridge + VLAN filtering, tc HTB per slice,
  Apply/Up/Down/Status wired with observe+verify, netns integration test in CI (2026-07-10).
- Zone backends: `container` (netns), `qemu-microvm` (raw QEMU), `libvirt` (virsh) — all
  behind the same `ZoneService`/`vxedge zone up|down|list` interface (2026-07-11).
- `SvcService.Up/Down/Status` live for `ota` (2026-07-12): generic process backend spawns
  `vxota serve` per the manifest's `services.<key>.config` (`artifacts`, `listen`),
  pidfile-tracked like the qemu-microvm zone backend; CLI `ota up|down` wired end-to-end.
  `telemetry` returns a clear unsupported error for now (still CLI-driven directly).
- CI: build/test/clippy/fmt, `buf` lint + PR breaking-change check on the proto, Dependabot,
  `cargo-deny`, privileged netns integration job.
- `vxedge manifest validate --manifest <path>` (2026-07-13): local-only (no daemon
  connection needed — the same read-only check `vxedge up` runs before provisioning,
  exposed standalone), `--json` for CI use.
- `vxedge doctor --tier N` (2026-07-13): host preflight against docs/TESTBED-SETUP.md
  tiers 0-3 (kernel/Rust/protoc/buf/iproute2; CAP_NET_ADMIN/nftables/PREEMPT_RT;
  KVM/QEMU/libvirt/OVS/WireGuard/GPU/container-runtime), actionable fix hints per failed
  check, `--json` for CI.
- `telemetry.prometheus.optional_scrape_targets` (2026-07-13) in the manifest schema —
  marks a scrape target as legitimately absent under some experiment arms; consumed by
  `vxtelemetry` (see its own CHANGELOG), added here for schema consistency (`vxedge-core`
  is the single source of truth for the manifest shape).

### Fixed
- A service spawned by `SvcService.Up` became a zombie after `SvcService.Down`'s `kill` —
  nothing ever called `wait()` on it, so `/proc/<pid>` and `kill -0` kept reporting it as
  alive indefinitely even though it had already exited. Found by an end-to-end smoke test
  (spawn, reach over HTTP, teardown, check for zombies), not by the unit tests. Fixed with
  a dedicated reaper thread per spawn (2026-07-12).

### Known gaps (tracked in `TASKS.md`, not yet in this changelog's scope)
- nftables, WireGuard/VXLAN/FRR, pure-rtnetlink NetOps port, converging reconciler,
  vehicle-manifest structs, `vxcompute` service scheduling (v1 co-locates services with
  vxedged on the host), `telemetry` in the generic service backend.
