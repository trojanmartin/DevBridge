# DevBridge

## Build and verification

- CI (`.github/workflows/ci.yml`) runs `cargo fmt --check` on macOS, then `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`, and `cargo build --release --locked` on Apple-silicon macOS and Windows x64.
- A focused test is `cargo test --locked <name> -- --nocapture`. Smoke-test all deterministic UI scenes with `cargo test --locked tests::every_scene_renders -- --exact`.
- When updating Rune, keep `rune`, `rune-kit`, and `rune-notify` on the same Git URL and revision; Rune requires no `[patch.crates-io]` entries. Verify with `rune check --pins-only`. `rune dev` hot-patches `src/ui/**/*.rs` with Dioxus CLI `0.7.10`; without it, the dev loop restarts on changes.

## UI verification

```sh
cargo run --locked -- --list-scenes
mkdir -p shots
cargo run --locked -- --scene pr-detail --size 1040x680 --snap shots/pr-detail.png --tree shots/pr-detail.json
```

- Check layout at `1360x860` and the `1040x680` minimum (points; snapshots default to 2×). Use fixture renders for the matching `docs/` screenshots when their UI changes.
- Keep fixtures in `src/fixtures.rs` and register new scenes in both `AppSpec::scenes` and `every_scene_renders` in `src/main.rs`. UI tests use Rune `Runtime` and stable `.key(...)` values to drive controls and find layout nodes.
- Tests and headless renders use in-memory SQLite. For an isolated **interactive** run, set `DEBRIDGE_DB=:memory:` and a unique `DEBRIDGE_INSTANCE_ID`; a normal launch can otherwise forward to the installed app. Set `DEBRIDGE_DISABLE_UPDATE_CHECK=1` to suppress automatic update checks.
- Use fixtures or injected `Msg` replies for verification. The `live*` scenes in `src/fixtures.rs` (`DEBRIDGE_LIVE`) and ignored live tests in `src/az_rest.rs` and `src/state.rs` (`DEBRIDGE_LIVE_TEST`) opt into real, read-only Azure DevOps calls with a signed-in Azure CLI.

## App boundaries

- `src/main.rs` wires the single Rune desktop binary. `src/ui/mod.rs` owns the shell, modal key routing and shortcuts; screen modules share `Kit` and primitives in `src/ui/components.rs`.
- Render reads `State`. Run blocking REST/CLI work on workers, post through `Shared`/`Msg`, and apply replies on Rune's `poll` in `src/state.rs`. Opening a PR paints cache/placeholders first; `poll_open_pr_background` starts the deduplicated reads. Guard selection-scoped replies against stale keys/request IDs.
- `src/backend.rs` delegates Azure DevOps data access to `src/az_rest.rs`. Azure CLI is for environment/sign-in checks and OAuth tokens only. SQLite schema and migrations live in `src/db.rs`; keep saved PATs and Jira tokens in the OS credential store and OAuth tokens in memory.
- Dashboard, Pull requests and Pipelines span all selected projects regardless of sidebar scope. Repository workspaces stay repository-scoped. Both respect sync selection via `repo_allowed`.
- Remote writes require explicit user actions. Keep ReleaseTracker read-only, and dispatch any selected Jira completion follow-up only after the matching Azure DevOps action succeeds.
- Use `PrIteration::base_commit()` for cumulative PR diffs and file reads: it prefers `commonRefCommit` over the target tip. Per-update comparisons use the previous iteration's source commit. Preserve bounded, lazy file loading.

## Packaging

- Follow [`docs/releasing.md`](docs/releasing.md) for local packaging and publishing. The workflow checks that the `Cargo.toml` and `Cargo.lock` versions match the release version; tags, asset names and `SHA256SUMS.txt` are contracts with `src/updater.rs`.
