# DevBridge

A local-first Azure DevOps desktop client for repositories, pull requests, pipelines and platform releases. Built with Rust and [Rune](https://github.com/anomalyco/rune).

![DevBridge dashboard](docs/dashboard.png)

DevBridge is a native viewer, not a replacement for Azure DevOps. It reads through the Azure DevOps REST API, caches data in local SQLite, and authenticates with either a short-lived OAuth token from the Azure CLI or a personal access token stored in the OS credential store.

## Features

- **Unified navigation** with one stable topbar: Back/Forward history, a clickable breadcrumb trail, the section or repository title, an Attention bell, a sync/freshness status chip, and one Refresh action for the current view. A visible topbar **Search or jump…** trigger (`⌘K`) opens the sectioned fuzzy command palette across destinations, cached repositories, pull requests (including lazy inbox history), pipelines and runs, branches/tags and actions, with match highlights and keyboard navigation. The Attention bell counts loaded actionable items (failed checks, failed runs, pending approvals and unread pull requests) and opens a grouped popover that navigates to the exact PR or run. The status chip shows the last successful sync, background/manual refresh busy state, and honest offline and cached-data wording instead of stale freshness. Page filters live in the content toolbar they filter, and `⌘F` or `/` focuses that filter when the surface has one. `?` opens the grouped keyboard shortcut reference; modals dim the full shell and keep background controls out of reach.
- **Dashboard** across every selected project: a single action queue for needs attention, your open pull requests and pinned items.
- **Pull requests** inbox with review progress, live check status and counts, always-visible row actions and filters, one-click saved-view chips with rename/update/reorder/delete management, bulk selection for mark read/unread, copy links and explicit browser opening, following, title/author/repository/project/source-branch/target-branch search, exact PR-number lookup, grouping and lazy merged history. The always-visible filter strip shows a plain-text active-filter summary, and the detail view keeps its header sticky with a concise Overview blocker summary for failed checks, conflicts and reviewer gates.
- **Repository workspace** with one flat tab row (Browse, History, Refs, Pull requests) that stays visible while a pull request, diff or conflict workspace is open, a rendered README landing, a lazy read-only file browser, code search, zoomable image previews, in-place editing for existing text files, commit history with before/after diffs for changed files (unified or split, syntax highlighting, word-level highlights, parent first-parent comparison for merges, empty-base root comparisons, rename old-to-new paths and added/deleted sides, with wrap controls and clear binary/image/oversized/missing fallbacks that keep the Azure DevOps link), resizable, collapsible file-tree and history panes with persisted widths, tree filtering plus collapse-all and expand-loaded controls, commit changed-file summary filters and newer/older stepping, branch-tag browsing with ahead/behind and interactive protected-branch policy details that link to Azure DevOps, compact overflow menus for ref actions, right-side sheets for creating and deleting branches/tags, and a repository-scoped PR queue that opens its first visible pull request automatically when you switch to Pull requests. Edit in place keeps the tree and branch toolbar visible, edits the file source with syntax highlighting, aligned line numbers, auto-indent and Tab/Shift+Tab indentation, shows a plain Unsaved changes state with Cancel and one filled Save changes action, and guards file, branch, sub-view, mode, screen and Back switches with a discard confirmation while edits are dirty. Save changes or Cmd/Ctrl+S opens one Commit changes sheet: it defaults to creating a branch (`edit/<file>`) from the current branch and offers direct commit only on unprotected non-default branches, validates branch names and commit messages inline, requires the commit message, preserves UTF-8 content and line endings, and can open a prefilled New pull request form after a successful save without creating the PR automatically. Branch-tip conflicts explain the branch moved and offer a reload path; permission failures explain the missing Azure DevOps Code (write) permission. Editing is limited to existing text files on branches, not new files, rename, delete, binary/image editing or conflict editing.
- **Review-first PR detail** with a sticky header, a concise blocker summary, checks, policies, reviewers, comment filters, inline comment editing, multi-line threads, mentions, commits, updates, a visual merge-conflict resolver, linked Jira issue details (priority, assignee, epic, components, fix versions and a bounded description preview) and explicit voting, completion, abandon/reactivate, draft, auto-complete, target-branch change and edit actions. A read-only **Review details** sheet opens from the PR header and gathers expanded reviewer group member lists (with loading, unavailable and empty states), linked Jira follow-up targets (issue type and status with each issue's default or per-issue target), and a bounded gallery of pasted Azure DevOps screenshot attachments from the description and comments. Ready images open full size in the browser, external images keep their external-open action, and the Overview stays focused on prose and comments without inline image blocks. Votes and reviewer badges mirror Azure DevOps states, including **Reapprove** when a new change requires refreshing an existing approval (`isReapprove`). Cancel auto-complete sends immediately without a confirmation dialog. Change target branch searches cached branches (with default/protected labels) and updates only the PR's target branch. Setting auto-complete or completing a PR offers an optional Jira follow-up for linked issues (every non-empty issue type gets a target, defaulting Bug to Fixed and everything else to Done, configurable per issue; optional worklog and an optional comment with the pull request title and link) that runs only after Azure DevOps accepts the action. Auto-complete prefills squash merge + delete source branch for unprotected branches, while protected source branches stay locked to a merge commit without deleting the branch; branch pickers label the default and protected branches.
- **Visual conflict resolver** in PR details: lists conflicted files with statuses, shows a 2/3-way target/source/base line merge for text conflicts with per-region Use target / Use source / Keep both choices, an editable result preview with reset, and explicit pick-one/binary whole-file choices including delete/edit, add/rename and rename variants; resolves through Azure DevOps REST conflict PATCHes without pushing to the source branch. Directory/file path conflicts link out to Azure DevOps.
- **Diff viewer** with unified/split, whole-file/source modes that land on the first diff when you open Whole file, inline threads, comment filters, multi-line comments (hover a line, select code lines and click the gutter comment action, or Shift-click to extend) in both Diff and Whole file, viewed tracking, previous/next diff chevrons that roll into the adjacent changed file, and per-push scopes.
- **Pipelines** as a live run triage queue: a wide project/folder tree with pinned pipelines and worst-status summaries, a single search/status/Filters toolbar, a run list with failure/running hints, and a 360-point Run briefing inspector with a fixed run identity header, one contextual attention block (failure with Inspect failure to the failed step log, pending approvals with inline Approve / Reject and View evidence, or running progress), a compact primary Open run details action with Run again, Cancel, Azure DevOps and linked pull request actions, compact stage summaries, default-collapsed Run details and expanded Parameters disclosures, and a pinned pipeline footer for pinning, Run pipeline and Pipeline details. Primary activation previews the run in the inspector (or the compact inspector surface), while the explicit Open run button opens detail; definitions open from tree leaves or pinned pipelines. The overview fills the available page height with internally scrolling panes. Run detail keeps the run metadata above one Timeline / Evidence tab strip: Timeline pairs a resizable, collapsible step list on the left with the selected step log on the right, with live follow and Jump to latest, wrap lines, line numbers, copy and save log, severity-styled search with next/previous match navigation, proportional duration bars, step filtering, an actionable failure summary with Jump to error, and no separate Log tab; Evidence gathers pending approvals, tests and artifacts with a plain attention count only for real exceptions. The parameters used for the run stay visible above the tabs (system parameters are hidden by default behind a Show system toggle). Bounded logs, explicit triggering/cancellation and live polling are unchanged.
- **Platform releases** from ReleaseTracker, including service evidence and Jira issue pairings.
- **Reviewer groups** expand to their full Azure DevOps Graph member lists in the Review details sheet, while the PR Reviewers card keeps a concise group summary and the Manage reviewers modal reuses the same cached members; *Awaiting my review* and dashboard/inbox counts include groups once membership resolves.
- **Desktop notifications** for new review requests, comments and mentions on followed or authored pull requests, finished or failed checks, failed pipeline runs and pending approvals. Clicking a notification opens the pull request or pipeline run.
- **Desktop extras**: command palette, keyboard-first navigation, themes, session restore and in-app updates.

Navigation history follows the section, repository workspace tab, pull request tab, pipeline definition, inspector and run tab, and release section tab, so Back/Forward restores the same working context.

## Main pages

| Pull requests | Repositories |
| --- | --- |
| ![Pull request inbox](docs/pull-requests.png) | ![Repository files](docs/repositories.png) |

| Pipelines | Platform releases |
| --- | --- |
| ![Pipeline run detail](docs/pipelines.png) | ![Platform releases](docs/releases.png) |

## Requirements

- Rust **1.100.1** (pinned by `rust-toolchain.toml`) and [Rune](https://github.com/anomalyco/rune).
- One Azure DevOps credential, chosen on the onboarding page or in **Settings → Connections**:
  - **Azure CLI**, signed in:

    ```sh
    az login
    ```

    macOS: `brew install azure-cli`. Windows: `winget install Microsoft.AzureCLI`.
  - **Personal access token**, saved in the app. Use Code (Read & Write), Build (Read & Execute), Project and Team (Read), Identity (Read), Graph (Read) and Policy (Read & Write) scopes, and **All accessible organizations** if you monitor more than one.

The `azure-devops` extension is not required. DevBridge uses the CLI only to check sign-in and mint a token; every Azure DevOps read and write goes through REST.

## Run

```sh
cargo run
```

For Rune's development loop:

```sh
rune dev
```

`rune dev` hot-patches when Dioxus CLI `0.7.10` is installed and otherwise watch-restarts:

```sh
cargo install dioxus-cli --version 0.7.10 --locked
```

macOS beta build: `./scripts/install-dev-beta.sh` (unsigned arm64, installs `~/Applications/DevBridge Beta.app`).

macOS production package and install:

```sh
./scripts/package-macos.sh
./scripts/install-macos.sh
```

`package-macos.sh` writes `dist/DevBridge.app` and unregisters that dist artifact from Launch Services; `install-macos.sh` installs it to `/Applications/DevBridge.app`, unregisters stale Launch Services registrations for `dist/` copies with `com.trojanmartin.devbridge`, and registers the installed bundle. Use `--no-launch` to install without opening.

## First launch

1. Pick **Azure CLI** or **Personal access token**. The page shows the install/sign-in steps for the CLI, or a scope checklist and org-specific token link for a PAT.
2. Connect an organization and choose the projects to monitor. Azure CLI sign-in prefills the organization from the CLI's defaults; a PAT starts from `https://dev.azure.com/` so you append the org name.
3. Choose repositories and click **Start monitoring**. A one-time welcome confirms what is monitored and optionally connects **Jira**, **ReleaseTracker** or **link routing** before the Dashboard. Skipping saves nothing and starts no requests; all three can be configured later in **Settings**. Closing the welcome shows a short, dismissible tips modal.

Sign-in can be changed later in **Settings → Connections**.


## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
rune check --pins-only
```

Headless snapshot or element-tree renders:

```sh
cargo run -- --scene dashboard --snap preview.png
cargo run -- --scene pr-detail --snap detail.png --size 1040x680
cargo run -- --scene pull-requests --tree prs.json
```

Navigation and attention review scenes: `palette`, `palette-light`, `palette-empty`, `shortcuts`, `attention`, `attention-clear`, `status-fresh`, `status-syncing` and `status-offline`.

CI runs formatting, clippy and tests on macOS and Windows for every push and pull request. Releases are tag-driven; see [docs/releasing.md](docs/releasing.md).

Architecture: UI in `src/ui/`, state and actions in `src/state.rs`, REST clients in `src/backend.rs` and `src/az_rest.rs`, PAT credential storage in `src/pat.rs`, persistence in `src/db.rs`, deterministic scenes in `src/fixtures.rs`. Network work runs off the UI thread.

## Links from other apps

**Settings → Links** registers the `devbridge://` scheme. macOS uses [Finicky](https://finicky.dev); Windows uses [Browser Picker](https://github.com/mortenn/BrowserPicker) and writes only the per-user scheme registration plus its own managed portable settings. On Windows, setup downloads Browser Picker's self-contained portable build into `%LOCALAPPDATA%\DevBridge\BrowserPicker`, verifies GitHub's SHA-256 digest, adds the DevBridge browser and the same precise Azure DevOps link rule used by the macOS Finicky config, sets the previous default browser as the fallback, then opens it — no .NET runtime and no administrator prompt. Only pull request, pipeline-run and repository links — including Microsoft SafeLinks/Teams wrappers that target Azure DevOps — open in DevBridge; every other link keeps opening in the fallback browser. Normal app startup refreshes the managed Browser Picker rule automatically. Make Browser Picker the default browser once. The onboarding welcome offers the same optional setup. If DevBridge is already running, the link opens in that existing window and no second instance starts. On macOS the app bundle sets `LSMultipleInstancesProhibited` and declares `devbridge`, `https` and `http`; Launch Services routes links to the running app, and a direct `DevBridge.app/Contents/MacOS/devbridge` launch forwards its URL through a per-user socket before creating a window. Installed bundles in `/Applications` or `~/Applications` re-register themselves with `lsregister -f` on startup; `dist/` and `target/` copies never register over the installed app and unregister their own artifact path. `DEBRIDGE_INSTANCE_ID` isolates development instances (the default is the bundle's `CFBundleIdentifier` when bundled, otherwise `com.trojanmartin.devbridge`).

Append `?devbridge=web` to send a link to the browser, or `?devbridge=app` to force DevBridge. In-app Azure DevOps links opened in the browser already add `devbridge=web`. **Copy link** actions copy the plain canonical Azure DevOps URL without `devbridge`; the explicit **Copy web link** action adds `devbridge=web` so the pasted link opens in the browser.

## Data and security

- OAuth access tokens stay in memory. A saved personal access token lives in the OS credential store and is sent only as Basic auth; it is never written to SQLite, logs or fixtures.
- SQLite stores configuration, pins, recents, preferences, sync metadata, cached REST responses and cached Jira summaries.
- Jira tokens live in the OS credential store. Jira reads are GET-only; the only writes are explicit user actions: **Create & link** (issue creation), and the optional **Jira follow-up** in the auto-complete/complete confirmations (move any non-empty issue type to Done or Fixed via Jira's transitions API, following intermediate workflow transitions when needed, optionally log work, and optionally comment the pull request title and link on every linked issue). Follow-up writes run only after Azure DevOps accepts the pull request action, never during refresh or render.
- Azure DevOps writes stay within the explicit pull-request actions: create, comment, vote/reapprove, complete/force complete, abandon/reactivate, set/cancel auto-complete, draft/publish, edit title/description, change target branch (sends only `targetRefName`), add/remove reviewers, requeue failed policy evaluations, and resolve conflicts, plus explicit repository file commits from the **Commit changes** sheet through Azure DevOps Git Pushes (create a branch from the viewed branch or direct commit on an unprotected non-default branch; the base branch tip is checked so a moved branch is reported instead of overwritten). Never during refresh or render.
- ReleaseTracker is read-only.
- Update checks use the public GitHub Releases API; downloads must match `SHA256SUMS.txt`. No GitHub token is stored.
- Database paths: macOS `~/Library/Application Support/DevBridge/devbridge.db`, Windows `%APPDATA%\DevBridge\devbridge.db`, Linux `$XDG_DATA_HOME/DevBridge/devbridge.db`. Override with `DEBRIDGE_DB` (`:memory:` is supported).
- Cached data renders immediately and refreshes in the background. Refresh runs every 120 seconds, with 15-second polling only for running checks and pipeline runs.

## Releases and updates

CI runs on macOS 15 Apple silicon and Windows 2022, builds the release profile on both, and covers the same targets as the release workflow. Releases are built by `.github/workflows/release.yml` from a `v{VERSION}` tag and publish the macOS arm64 zip, the Windows x64 installer, the Windows x64 portable zip and `SHA256SUMS.txt`.

DevBridge checks the latest GitHub release at most once an hour and from **Settings → About**. Downloads are verified and installed only after an explicit action. Release notes are generated in the release workflow by OpenCode's free DeepSeek V4.1 Flash model, shown before downloading and once after restarting into a newly installed version. `DEBRIDGE_DISABLE_UPDATE_CHECK=1` disables automatic checks.

macOS builds are unsigned, so Gatekeeper may warn on first launch. Windows builds are unsigned, so SmartScreen may warn on first launch.

## Configuration

- `DEBRIDGE_DB` — SQLite path (`:memory:` supported).
- `DEBRIDGE_AZ` — custom `az` executable.
- `DEBRIDGE_DISABLE_UPDATE_CHECK=1` — disable automatic update checks.
- **Settings → Connections** — choose Azure CLI or a saved personal access token.
- **Settings** (`⌘,`) — theme, row density (Comfortable or Compact), startup, desktop notifications, remembered pull-request diff presentation defaults, connections, ReleaseTracker/Jira, link routing, storage and updates.

## Desktop notifications

**Settings → General → Desktop notifications** is enabled by default. DevBridge notifies when a pull request appears awaiting your review, a new comment or mention arrives on a followed or authored pull request, checks finish or fail for an open or visible pull request, a pipeline run fails, or a pending approval appears on the open run. Existing state on the first load is remembered silently, so starting DevBridge does not replay old events, and seen keys are bounded. Notifications are skipped while DevBridge is focused. Clicking a notification opens the matching pull request, pipeline run or approval run.

Notifications need the OS notification permission and an installed/bundled app (macOS only posts from a bundled `.app`). Headless renders and tests never post OS notifications, and `RUNE_NOTIFY=memory` records instead of posting.

## Keyboard

`⌘K` command palette · `⌘1`–`⌘4` main screens · `⌘[`/`⌘]` Back/Forward · `⌘F` page filter · `/` page filter or sidebar filter when the page has none · `⌘L` open Azure DevOps link · `⌘,` settings · `⌘B` sidebar · `⌘⇧F`/`⌘⇧K`/`⌘⇧B`/`⌘⇧P` repository Browse/History/Refs/Pull requests · `J`/`K` + `Enter` move/open pull requests · `A` approve/reapprove · `M` row actions · `V` mark the open diff file viewed · `⌥↑`/`⌥↓` previous/next changed file · `⌥⇧↑`/`⌥⇧↓` previous/next diff change (rolls into the adjacent file) · `?` (or `⌘⇧/`) shortcut sheet. On Windows/Linux use `Ctrl`/`Alt`.

## Known limitations

- Reviewer group expansion needs Azure DevOps Graph access; when the API refuses or cannot resolve a group, the Reviewers section says the members could not be loaded while individual reviewers keep working. *Awaiting my review* includes a group only after its members resolve.
- Desktop notifications are skipped while DevBridge is focused and require OS notification permission; on macOS they are delivered only by a bundled `.app`.
- Draft PRs only offer Publish; reviewer votes and completion become available after publishing. Retargeting depends on Azure DevOps' PR retargeting feature and project permissions, and policy bypass depends on the user's Azure DevOps permissions; DevBridge validates inputs client-side and reports the server's rejection inline because those permissions/feature flags are not part of cached PR data.
- PR writes stay within Azure DevOps pull requests: no Azure DevOps work-item transitions, reviewer-group management or separate delete-source-branch action; Jira follow-up transitions, worklogs and pull request link comments are the only linked work-item writes and support every non-empty issue type (Bug defaults to Fixed, other types to Done, with a per-issue override).
- Azure DevOps has no public blame REST API; file history is the supported substitute.
- Code search needs the organization's Azure DevOps Search service; when it is unavailable, Files → Code falls back to a bounded local content search at the selected branch or tag with a Retry action to ask the service again.
- Image previews are bounded to one selected image (or the two PR sides). Repository images and PR comparisons support fit, 100% and manual zoom/pan; the PR comparison is two-up or split-wipe, not a pixel diff.
- Jira detection expects uppercase keys such as `PROJ-1234`; link search returns at most 25 issues in a scrollable list.
- Inline PR image previews fetch authenticated Azure DevOps pull-request attachment URLs on the same organization and pull request (PNG, JPEG, GIF, WebP and BMP, up to the same 8 MiB cap as repository images), capped per description, thread and pull request; other image URLs open externally instead.
- Repository Browse opens with the README at the default branch; selecting a file or folder replaces it and the preview's README action returns to it. Changing branch or tag keeps the open file path or folder and expanded folders, reloads the file in place at the new ref, and shows a retry/README error for the same path when it is missing there. Branch pickers list policy-protected branches first (default branch leading the protected group).
- Updates install on Apple Silicon macOS and 64-bit Windows; both release assets are published.

## Rune pin

Rune is pinned to revision `5455269fd7f2`. Update `rune` and every `[patch.crates-io]` entry together, then run `rune check --pins-only`. Rune vendors AccessKit and tiny-skia-path as renamed path dependencies, so those are not patched here.
