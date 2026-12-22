# AGENTS.md — vxedge/vxedge (core)

The core repo: Rust workspace hosting the control plane, API, CLI, and gateway provisioning.
Master spec: `../docs/ARCHITECTURE.md` (§5 control plane/vxAPI, §6 manifests, §7 vxgateway,
§9 virtualization). Read it before changing anything structural.

## Layout

```
proto/vxedge/v1/     # vxAPI Protobuf IDL — AUTHORITATIVE for all SDKs (buf-managed)
crates/
  vxedge-api/        # generated Rust bindings (tonic-build via build.rs) — never hand-edit
  vxedge-core/       # domain lib: manifest structs/validation, reconciler, backends
  vxedged/           # daemon: tonic gRPC server (+ tonic-web), job engine, event bus, audit
  vxedge-cli/        # thin client binary `vxedge`; may auto-spawn local vxedged
```

## Hard rules

- **Branch names use the `vx/` prefix**, for example `vx/fix-probe-drift`. Never name a branch after a
  tool or vendor. Delete a branch once its PR is merged.
- **No AI attribution in commits or PRs.** Commits carry no `Co-Authored-By` or `Claude-Session`
  trailer, and PR descriptions no generated-by footer or session link. `.claude/settings.json`
  turns Claude Code's attribution off.
- **Merge only after formal checks.** Before a PR is merged: its CI is green on the PR head; the Build/test commands below and
  `cargo deny check`
  ran clean locally; and the diff was re-read for claims beyond `docs/FACTS.md`, host details and
  personal or private material. A failing check blocks the merge; never skip, weaken or disable one.
- **Describe vxedge with `project.summary` from `docs/FACTS.md`** (the README's first lines quote it).
  Do not write another description of vxedge; 5G slicing is one family of its measured cases.
- **No orchestration logic in any frontend.** The CLI is a 1:1 wrapper over vxAPI RPCs.
- **Manifests are the sole source of truth.** Mutating RPCs carry manifest documents/refs;
  daemon state lives only in ephemeral runtime dirs + logs. No database.
- **Idempotency via reconciler**: `up|down` compares desired (manifest) vs observed
  (libvirt/OVS/netlink state) and converges; running `up` twice is a no-op.
- **proto/ is the contract**: wire changes are additive and stay in `vxedge.v1`
  (`ARCHITECTURE.md` §5.2). SDKs are generated in CI, never hand-written.
- Every mutating RPC returns a `Job`; progress is server-streamed (`JobService.Watch`).
- Transport: Unix socket only, guarded by filesystem permissions. Peer-credential checks,
  mTLS and OIDC are not supported today (`ARCHITECTURE.md` §5.3).

## Key dependencies

tonic/prost, serde/serde_yaml_ng, rtnetlink plus iproute2/`ovs-vsctl`/`nft` shell-outs,
`virsh` (libvirt), bollard (Podman), clap (CLI), tokio, tracing.

## Build/test

Requires Rust 1.99+ (pinned in `rust-toolchain.toml`) + `protoc` (any recent; Rust proto
codegen runs in `crates/vxedge-api/build.rs` via tonic-prost-build, so `cargo build` is
self-sufficient given protoc). Stack: tonic 0.14 (+ tonic-prost), prost 0.14, edition 2024,
serde_yaml_ng (serde_yaml is deprecated upstream — do not reintroduce it).

- `cargo build --workspace` / `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --check`
- `buf lint` for proto changes (CI runs it)
- CI: `.github/workflows/ci.yml` (build/test/clippy/fmt + buf lint)
- Gateway integration tests run in network namespaces (root or userns); keep them
  behind a feature/ignored marker so plain `cargo test` works unprivileged.
- Smoke test: `vxedged --listen unix:///tmp/vxedge.sock` then
  `vxedge --endpoint unix:///tmp/vxedge.sock status`.

## Project skills

AI/contributor skills in `.claude/skills/`: **rust-patterns** (house Rust rules, per the
Microsoft Rust Patterns book), **testbed-quality** (the testbed quality bar), and
**gateway-verification** (netns/UDS/doctor verification loop + idempotency rule for
gateway/zone backend changes). Apply all three to every change. Two more govern *structure*
rather than code: **service-boundaries** (when a variation point earns a trait, who owns errors
across a seam — read before adding a backend or a service type) and **event-driven** (the
event/job/audit split and the daemon's event vocabulary). Plus four narrower
skills, load them when the file you're touching matches their scope: **open5gs-ueransim-
patterns** (fiveg/ config rendering + UE-netns networking gotchas), **vxapi-protobuf-
design** (proto/ RPC/message design and versioning), **network-provisioning-patterns**
(writing gateway/ netops/plan/provision code, as opposed to verifying it), and
**zone-backend-contract** (every zone backend's attachment + the guest-bundle
contract, shared with `vxparts` — zone-class guest images).

## Work items

Work items are tracked on the maintainers' internal board. The public record of changes is
`CHANGELOG.md`.

Keep CampaignService.ExperimentReadiness read-only and bound to the expected
package digest. A snapshot cannot replace admission at campaign start.
