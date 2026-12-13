# AGENTS.md

## Project

DevBridge is a single Rust binary (`devbridge`) desktop app built with Rune, with a local SQLite cache. Azure DevOps is read through REST only; authentication is either a short-lived OAuth token from the Azure CLI or a personal access token stored in the OS credential store.

## Commands

```sh
export PATH="$HOME/.cargo/bin:$PATH"   # non-login shells often miss cargo/rune

cargo fmt --check
cargo test
cargo test <name> -- --nocapture        # focused unit/UI test
cargo clippy --all-targets
rune check --pins-only                  # Rune URL/rev and [patch.crates-io] pins
cargo build --release --locked
```

Headless UI snapshots/scenes:

```sh
cargo run -- --scene dashboard --snap preview.png
cargo run -- --scene pull-requests --tree prs.json
cargo run -- --scene pr-detail --snap detail.png --size 1040x680
```

`DEBRIDGE_DB=:memory:` forces an in-memory database. Live tests are ignored by default; see the README for `DEBRIDGE_LIVE_*` and `DEBRIDGE_LIVE_TEST`.

## Architecture wiring

- `src/main.rs` is the entrypoint, app/scene registration and the main UI-test harness.
- `src/state.rs` is the central application state and action layer. UI code only reads `State`; handlers mutate through `State` methods.
- Background network/CLI work must go through `Shared`/`Msg` and Rune's `poll` hook. Never do blocking I/O, sleeps, or network calls in a render path.
- UI lives in `src/ui/`: `mod.rs` owns the shell/navigation/key dispatch, and screens/overlays are separate modules. `fixtures.rs` owns deterministic scenes.
- Data flow: `backend.rs` → `az_rest.rs`; persistence and inline migrations are in `db.rs`; domain types/helpers in `model.rs`.
- In-app update checks, checksum verification and platform install helpers live in `src/updater.rs`. They follow the same `Shared`/`Msg`/`poll` rule as every other network path.
- Fixture scenes are registered twice in `src/main.rs` (the app scene list and the test scene list). Update both when adding a scene, plus the README scene list if public.
- `.github/workflows/ci.yml` runs formatting, clippy, tests and a release build on Apple-silicon macOS and Windows x64, matching the release runners. `.github/workflows/release.yml` publishes the portable macOS arm64 and Windows x64 zips plus the Windows installer for a `v*` tag or a manual `workflow_dispatch`. `docs/releasing.md` is the release runbook.

## Non-negotiable constraints

- Azure DevOps data access is REST-only. The Azure CLI may only be used for `az --version`, `az account show`, and `az account get-access-token`; never add `az repos`, `az pipelines`, or `az devops` data commands or require the `azure-devops` extension.
- Never store Azure DevOps or Jira credentials/tokens in SQLite, logs, or fixtures. The Jira token and a user-saved Azure DevOps personal access token live in the OS credential store; OAuth access tokens stay in memory. A PAT is sent only as Basic auth to the REST API and is read from the credential store only by the explicit sign-in/recheck/probe path, never during render, snapshot refresh or automated tests.
- ReleaseTracker is GET-only. Jira reads are GET-only; the only Jira write is explicit, user-initiated issue creation (`POST /rest/api/2/issue`) from the New Jira issue modal. Project components and versions are read with GET and cached in memory briefly. Never create or write to Jira during refresh, render or automated tests. Do not add release creation/deployment actions or ReleaseTracker writes.
- Explicit PR writes are limited to the existing user actions: creation (`POST _apis/git/repositories/{repo}/pullRequests`) from the repository's New pull request form, comments/votes, completion with an explicit merge strategy (including delete-source-branch), force completion with an explicit policy bypass (and optional bypass reason), abandon, auto-complete set/cancel, draft/publish, title/description edits, reviewer add/remove, Jira link/unlink/create title updates, and failed policy evaluation requeue (`PATCH _apis/policy/evaluations/{id}`). Pipeline trigger/cancel remains explicit. Never write during refresh or render.
- Jira reads stay GET-only. PR Jira links are app-local metadata; linking, unlinking or creating an issue updates only the generated Azure DevOps PR title after an explicit user action. Never fetch Jira during render. Tests must never create real Jira issues; use request-body unit tests and injected `Msg` results.
- In-app updates only read the public GitHub Releases API. Never store a GitHub token or updater credential in SQLite, logs or fixtures. Downloads must verify `SHA256SUMS.txt`, automatic checks are throttled and disabled in tests/headless runs, and installation only starts from an explicit user action. The prompt's one-click **Update & restart** is that explicit action: it authorizes download, verification and the poll-driven install/relaunch, while tests and headless runs never install.
- The app must respect repository sync selection (`repo_allowed`); do not show repositories excluded from sync.

## Screen scoping

- Dashboard, Pull requests and Pipelines are intentionally **global**: they span every selected project and ignore `scope_org`/`scope_project`. Do not reintroduce sidebar-scope filtering there.
- Repository workspaces remain repository-scoped; Releases and Settings are global.
- Repository detail uses one horizontally centred topbar mode switch (**Files / Pull requests**). There is no in-content repository tab row and no separate Overview screen. `+ New PR` is the topbar primary action; favourite, Azure DevOps and refresh live in the `⋯` overflow. At 1040x680 the switch is icon-only. The wide PR detail and diff share one queue pane: its header **×** closes it, and a slim left-edge rail reopens it; compact stays master-detail and uses the same rail to return to the queue list. The topbar carries no PR queue navigation or visibility controls.
- Repository Files opens on **Browse** with the rendered README at the default branch, followed by the quiet **Browse / History / Refs** sub-switch inside the card. Selecting a file or folder replaces the README; the selected preview's README action clears the selection to return. Load the README via repository/mode actions or `poll`; keep it bounded and cached. Never read files, DB or network during render.
- History and Refs are read-only browse sub-views of Files. History pages 50 rows at a time up to 500, scopes to the selected branch/tag and an optional file-history path, and loads commit detail + changes on explicit selection. Refs lists branches/tags from cached endpoints and fetches ahead/behind stats lazily in bounded batches (the stats API is one branch per request); tags reuse the tag cache. File history is the REST-supported substitute for blame — Azure DevOps has no public blame endpoint, so do not add one. Branch/tag rows browse files at that ref when pressed; copy/open remain per-row actions.
- Browse and History share one source bar: ref trigger + divider + one search field. Browse's search carries a **Names / Code** scope inside the field. Code search is repository/ref-scoped over the Azure DevOps Search API (`POST https://almsearch.dev.azure.com/{org}/{project}/_apis/search/codesearchresults`), 50 results per page with a 200 cap, debounced through `poll`, and never runs from render. A missing Search service is an unavailable capability with an explicit retry, not an error loop. Opening a result loads the bounded file preview and seeds the existing in-find query; do not add snippet rendering or unbounded paging. Keep the search row to the ref and search: the result count and the active sub-view's refresh action live on the **Browse / History / Refs** row, not in the source bar.
- Raster images (png/jpg/jpeg/gif/webp/bmp; not svg) preview in Files and as before/after panes in the PR diff. Reads are one bounded `$format=octet-stream` request per side (8 MB cap), decoded by Rune's `ImageCache`. Fit is capped at 4× the intrinsic size so a small logo is not stretched across the pane; 100% is intrinsic pixels and manual zoom/pan may exceed 4×. PR images use Rune's `MediaViewer` in two-up (per-pane 4× cap) or split-wipe (shared-stage 4× cap) modes. Image selection/ref changes clear the preview; never prefetch image bytes with the text-file prefetch.
- Group global data by project with explicit project headers/filters. Pipelines group project-first, then preserve separate folder trees per project.
- Sidebar project scope may still be used by repository/refresh-oriented code. Check which snapshot method you need: `all_snapshots`/`selected_projects` for global views versus scoped helpers elsewhere.
- A repository row's open-PR count is a button: row press opens the repository's Files workspace, count press opens that repository's Pull requests directly. Keep the row's primary Files action and the count's `sidebar-repo-prs-*` key.
- Favourites only apply when the Favourites filter is active.
- The global Pull requests inbox is keyboard-first and read-only during render. Rows lead with `#number · title`; the secondary line carries repo/author (wide) or one compact meta line with repo, time, review progress and readiness. Review progress is readable text (`1/2 approved`) plus marked avatars; READINESS consolidates cached PR/policy/check state (`Mergeable · 2/3 checks`, `Policies pending`, `Conflicts`, `Draft`) and must never fetch. Hover/focus reveals a compact Approve plus `⋯` containing only applicable actions, with the same draft/conflict/vote rules as PR detail. Sort (Updated/Created/PR number/Title), Group by (Project/Repository/None), active-filter chips and Clear all live in the existing filter/header area; the whole row, sort/group controls and list footer disappear while a PR owns detail. Keep table and group headers sticky. `J`/`K` and Alt+↑/↓ move a list cursor without opening detail; `Enter` opens, `A` approves an eligible focused row and `M` opens row actions, never from a text field or modal. At 1040x680 use a state dot, up to two title lines, one meta line, and hide branch refs/actions until hover or focus. The five views are a full-width page tab strip with counts and a bottom active indicator, not a filled segmented capsule; wide sizes use the full labels and 1040x680 uses short labels while the stable keys stay the full view names. Merged history is lazy: Recently merged loads one bounded 100-row completed-PR page per selected project per trigger (up to five pages per project) when the list footer becomes visible after a scroll. Dedupe against cached open/merged keys and already loaded pages, filter by `repo_allowed` and selected projects, keep rows in memory and reset the scope when the project/repository selection changes, and show loading, end (exhausted or capped) and error/retry footer states. The page filter is local-only over loaded rows and matches title, author, repository, project, source branch and target branch; a digits-only query (`123` or `#123`) is an exact pull-request-number lookup. A compact **Views** control in the filter area saves/applies/deletes named presets (view, project, repository, author, sort, group) without fetching, and a **Following** chip restricts rows to app-local followed PRs (SQLite metadata, never an Azure DevOps write). Hover/focus `⋯` also offers Copy as Markdown and Follow, and cached failed policy checks can be rerun from the row menu. Never start a page from render, a filter edit, or every keystroke; the footer's visible callback may load only after the inbox has been scrolled, and editing the filter disarms it.

## Diff viewer

- The diff viewer is always on. Keep it lazy: do not preload every file, and keep prefetch bounded to active/merged PRs.
- Caps are intentional: 1.5 MB, 8,000 lines, binary detection and bounded file lists. Preserve them.
- Prefetch only the latest iteration, file list and a small bounded set of readable files when PR detail opens. Do not add network work to render.
- Per-view controls (Diff/Whole file, Unified/Split, Whitespace and update scope) stay in the diff toolbar; Settings → General only edits the remembered defaults used by newly opened diffs.
- `FileDiff` is `Arc`-shared between cache/view; avoid reintroducing large per-selection clones.
- Inline line threads are placed by line range setup in `comments.rs`/`ui/diff.rs` and render inline in the diff; the Overview also groups them under the compact **File comments** section. PR-level threads render below the description on Overview. Automatic Azure DevOps activity threads are hidden by default behind an explicit show-system toggle. Preserve these distinctions.
- Diff view controls: Changes/Source belong in the file/source browser header row; Diff/Whole file, Unified/Split and Whitespace belong in the right-aligned file-header row. Both use the shared segmented/chip primitives; do not add another permanent control row. The conditional update-scope selectbox is the one exception: it appears only when iterations are loaded and chooses All changes or one push, comparing the selected iteration's source commit with the previous iteration's source commit. Never fake a partial diff from the full PR file list. The change map and line comments render in both Diff and Whole file modes; the file-header comment toggle hides inline threads and comment gutters without discarding them, and each inline thread card can collapse independently.
- Preserve explicit-action behavior for comments, votes and PR management; never write from selection, render or refresh paths. Reviewer lookup is a bounded read, and reviewer add/remove must preserve other reviewers' votes.

## UI and tests

- PR detail uses the same page-tab strip primitives as the inbox: **Overview / Diff viewer / Commits / Updates** share one page-aligned row with counts when known and stable `pr-tab-*` keys. Do not reintroduce the old chip row or a second tab style.
- Review threads support an explicit **All / Unresolved / Mine** filter (counts, stable `pr-thread-filter-*` and `diff-thread-filter-*` keys) that never bypasses the independent show-system toggle; the diff keeps compact labels because the file header is width-constrained. The signed-in author can edit or delete their own non-deleted comments inline, with no browser dialogs. Line threads can span a range: click a gutter line, Shift-click another line on the same file/side, and the composer anchors at the start (`Lines 42–47`); a different file/side starts a fresh single-line draft. `@` in a comment composer opens a debounced, bounded identity list (Up/Down/Enter/Tab/Escape) and inserts `@Display Name ` as plain text. All of these are explicit actions; filtering and rendering never write.
- Abandoned pull requests can be reactivated; completed pull requests stay immutable. The New pull request form selects reviewers from a bounded identity search and sends them with the create body, and prefills the description from the repository template (`.azuredevops/pull_request_template.md`, `docs/pull_request_template.md`, then `pull_request_template.md`) only while it is still empty and untouched.
- Onboarding is a three-step wizard: **1 Sign in** (Azure CLI or PAT, real install/token guides and an explicit checking state), **2 Connect an organization** (Azure CLI sign-in prefills the discovered default org URL; a PAT prefills `https://dev.azure.com/` without an organization; user-typed input is never overwritten, then projects are chosen), **3 Choose repositories** (grouped per project with All/None selection). Setup reaches the Dashboard only after the repository step is finished. That completion opens a one-time welcome modal (`setup-welcome-*`) summarizing the chosen project and repository counts and offering optional inline Jira (site URL, email, project keys, API token through the OS credential store) and ReleaseTracker (base URL and Jira Platform components) setup before entering the Dashboard. The welcome and its Skip/backdrop/Escape action must never write credentials or start network work; only the explicit Save & open action runs the existing Settings save paths. It is shown only while `welcome_seen` is unset, persists `welcome_seen` when shown, and replaces the old inline Dashboard welcome card. Closing it (save or skip) reveals a one-time tips modal (`setup-tips-modal`, dismissed locally with its button, Escape or Enter, tracked by `setup_tips_seen`) with keyboard and navigation hints; it is read-only and must never fetch or start work.
- Settings separates a setting from its placement: **General** (theme, startup, unread markers, PR diff defaults), **Connections** (Azure DevOps status + inline Recheck, Jira Save & test), **Releases** (ReleaseTracker URL and Jira Platform components), **Links** (macOS Finicky, Windows Browser Tamer), **Storage** (cache) and **About** (version, updates, diagnostics, shortcuts). There is no Experimental or Pull requests category; direct-manipulation layout (sidebar/queue width, collapse) stays on its screen. ReleaseTracker appears once, under Releases. Search filters categories by labels/descriptions/keywords.
- Tests are headless Rune runtime tests plus fixture scene tests. Deterministic fixtures are preferred; no live network in normal tests.
- UI tests locate elements by stable `.key("...")` values. Preserve them or update the tests together.
- Rune modal layering and global keys are centralized in `src/ui/mod.rs` (`pr_nav_blocked`, `on_key`, preview handlers). Add guards and shortcut-sheet entries when adding a modal or key.
- The shell uses the light/dark theme tokens via `Kit`; use existing `components.rs` primitives rather than introducing a parallel styling system.
- New PR source/target branches are searchable comboboxes over cached branches with a swap action. Keep free-text entry only as the explicit fallback for uncached or empty branch lists; validation, draft state and the success flow stay unchanged.
- When changing a screen, render at both `1360x860` and `1040x680`; the app minimum is `1040x680`. Refresh affected committed `docs/` screenshots when UI changes.

## Toolchain / release quirks

- Rust is pinned to `1.100.1` by `rust-toolchain.toml`.
- Rune is pinned to a git revision; all `[patch.crates-io]` revisions must stay identical. Do not run broad dependency updates without re-running `rune check --pins-only`.
- `rune dev` hot patching needs Dioxus CLI `0.7.10`; otherwise it falls back to watch/restart.
- Windows/Linux use `Ctrl`/`Alt`; the shortcuts sheet labels macOS keys.
- Windows link routing uses Browser Tamer (`winget install aloneguid.bt`, `bt.exe`). DevBridge writes only `HKCU\Software\Classes\devbridge`; never write Browser Tamer's own configuration. Rune delivers a `devbridge://` (or raw Azure DevOps) launch argument to `App::on_open_url`.
- Finder-launched macOS builds have a limited `PATH`; Azure CLI lookup intentionally checks Homebrew, `/usr/local`, `/usr/bin`, and per-user locations. `DEBRIDGE_AZ` overrides the executable.
- Local beta: `./scripts/install-dev-beta.sh` builds and atomically installs `~/Applications/DevBridge Beta.app` (`com.trojanmartin.devbridge.beta`), unsigned. Use `--no-launch` to install without opening.
- Public releases publish macOS arm64 and Windows x64: `./scripts/package-macos.sh` produces `DevBridge-{version}-macos-arm64.zip`, `./scripts/package-windows.ps1` produces `DevBridge-{version}-windows-x64.zip`, and `./scripts/package-windows-installer.ps1` produces `DevBridge-{version}-windows-x64-setup.exe`. The workflow attaches `SHA256SUMS.txt` for all three. Cut a release by bumping `Cargo.toml`, refreshing `Cargo.lock` with `cargo check`, tagging `v{version}` and pushing the tag, or by running the Release workflow manually; see `docs/releasing.md`.
- `dist/`, `target/`, `shots/`, `preview.png`, and the generated iconset are ignored. Do not commit them.
