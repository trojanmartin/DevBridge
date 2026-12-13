//! DevBridge — a local-first Azure DevOps viewer for repositories, pull requests and pipelines.

#![forbid(unsafe_code)]
// The Windows release is a GUI app: do not open a console window for double-click launches.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod ado_link;
mod az;
mod az_rest;
mod backend;
mod comments;
mod db;
mod deep_links;
mod diff;
mod explorer;
mod find;
mod fixtures;
mod icons;
mod jira;
mod model;
mod pat;
mod pr_markdown;
mod pr_title;
mod prose;
mod release_tracker;
mod state;
mod ui;
mod updater;

use std::sync::OnceLock;

use rune::{AppSpec, Tx};

use state::State;

/// The running app, so a link the system opens with DevBridge can bring its window forward.
static APP_HANDLE: OnceLock<rune::AppHandle<State>> = OnceLock::new();

fn main() {
    let app = rune::App::new(AppSpec::<State> {
        scenes: &[
            ("dashboard", fixtures::dashboard),
            ("setup-welcome", fixtures::setup_welcome),
            (
                "setup-welcome-configured",
                fixtures::setup_welcome_configured,
            ),
            ("setup-tips", fixtures::setup_tips),
            ("sidebar-collapsed", fixtures::sidebar_collapsed),
            ("repositories", fixtures::repositories),
            ("sidebar-reordered", fixtures::sidebar_reordered),
            ("repos-detail", fixtures::repositories),
            ("repository-files", fixtures::repository_files),
            ("repository-image", fixtures::repository_image),
            ("repository-code-search", fixtures::repository_code_search),
            ("repository-commits", fixtures::repository_commits),
            ("repository-branches", fixtures::repository_branches),
            ("repository-prs", fixtures::repository_prs),
            ("pr-create", fixtures::pr_create),
            ("repository-prs-detail", fixtures::repository_prs_detail),
            ("repository-prs-history", fixtures::repository_prs_history),
            ("repository-diff", fixtures::repository_diff),
            ("pull-requests", fixtures::pull_requests),
            ("pull-requests-inbox", fixtures::pull_requests_inbox),
            ("pull-requests-history", fixtures::pull_requests_history),
            ("pull-requests-review", fixtures::pull_requests_review),
            ("pr-activity", fixtures::pr_activity),
            ("pipelines", fixtures::pipelines),
            ("pipelines-live", fixtures::pipelines_live),
            ("pipelines-overview", fixtures::pipelines_overview),
            ("pipelines-detail", fixtures::pipelines_detail),
            ("pipelines-folders", fixtures::pipelines_folders),
            ("releases", fixtures::releases),
            ("releases-detail", fixtures::releases_detail),
            ("releases-detail-jira", fixtures::releases_detail_jira),
            ("releases-empty", fixtures::releases_empty),
            ("releases-error", fixtures::releases_error),
            ("releases-light", fixtures::releases_light),
            ("releases-list-light", fixtures::releases_list_light),
            (
                "settings-release-tracker",
                fixtures::settings_release_tracker,
            ),
            ("trigger", fixtures::trigger),
            ("onboarding", fixtures::onboarding),
            ("onboarding-checking", fixtures::onboarding_checking),
            ("onboarding-organization", fixtures::onboarding_organization),
            ("onboarding-cli-missing", fixtures::onboarding_cli_missing),
            ("onboarding-pat", fixtures::onboarding_pat),
            ("onboarding-projects", fixtures::onboarding_projects),
            ("onboarding-repositories", fixtures::onboarding_repositories),
            ("org-form", fixtures::org_form),
            ("remove-org", fixtures::remove_org),
            ("settings", fixtures::settings),
            ("settings-connections", fixtures::settings_connections),
            (
                "settings-connections-pat",
                fixtures::settings_connections_pat,
            ),
            ("settings-releases", fixtures::settings_releases),
            ("settings-storage", fixtures::settings_storage),
            ("settings-about", fixtures::settings_about),
            ("update-prompt", fixtures::update_prompt),
            ("update-ready", fixtures::update_ready),
            ("settings-search", fixtures::settings_search),
            ("settings-search-empty", fixtures::settings_search_empty),
            ("settings-links", fixtures::settings_links),
            ("settings-links-confirm", fixtures::settings_links_confirm),
            ("settings-links-enabled", fixtures::settings_links_enabled),
            ("diff-viewer", fixtures::diff_viewer),
            ("diff-viewer-image", fixtures::diff_viewer_image),
            ("diff-viewer-light", fixtures::diff_viewer_light),
            ("diff-viewer-files", fixtures::diff_viewer_files),
            ("diff-viewer-file", fixtures::diff_viewer_file),
            ("diff-viewer-split", fixtures::diff_viewer_split),
            ("diff-viewer-all-viewed", fixtures::diff_viewer_all_viewed),
            ("diff-viewer-hide-viewed", fixtures::diff_viewer_hide_viewed),
            ("diff-viewer-comments", fixtures::diff_viewer_comments),
            (
                "diff-viewer-comments-light",
                fixtures::diff_viewer_comments_light,
            ),
            ("jira-prs", fixtures::jira_prs),
            ("jira-linked", fixtures::jira_linked),
            ("jira-link", fixtures::jira_link),
            ("jira-create", fixtures::jira_create),
            ("pr-detail", fixtures::pr_detail),
            ("pr-actions-menu", fixtures::pr_actions_menu),
            ("pr-detail-light", fixtures::pr_detail_light),
            (
                "pr-detail-queue-collapsed",
                fixtures::pr_detail_queue_collapsed,
            ),
            ("pr-merge", fixtures::pr_merge),
            ("pr-commits-tab", fixtures::pr_commits_tab),
            ("pr-updates-tab", fixtures::pr_updates_tab),
            ("empty", fixtures::empty),
            ("error", fixtures::error),
            ("light", fixtures::light),
            ("shortcuts", fixtures::shortcuts),
            ("palette", fixtures::palette),
            ("palette-light", fixtures::palette_light),
            ("palette-empty", fixtures::palette_empty),
            ("ado-link", fixtures::ado_link),
            ("ado-link-error", fixtures::ado_link_error),
            ("ado-link-loading", fixtures::ado_link_loading),
            ("ado-link-light", fixtures::ado_link_light),
            ("loading", fixtures::loading),
            ("live", fixtures::live),
            ("live-dashboard", fixtures::live_dashboard),
            ("live-repositories", fixtures::live_repositories),
            ("live-pipelines", fixtures::live_pipelines),
            ("live-run", fixtures::live_run),
        ],
        min_size: Some((1040.0, 680.0)),
        setup: Some(State::setup),
        poll: Some(poll),
        on_key: Some(ui::on_key),
        ..AppSpec::new("DevBridge", (1360.0, 860.0), State::init, ui::view)
    });
    // Content under the transparent titlebar stays clickable; only `.window_drag()` bands move
    // the window.
    let _ = APP_HANDLE.set(app.handle());
    let app = app
        .chrome(rune::Chrome {
            drag_regions: true,
            ..rune::Chrome::DEFAULT
        })
        .on_open_url(handle_open_url)
        // A render, poll or handler panic latches a calm per-window fallback instead of taking
        // the process down. Reload resets transient UI and re-reads the SQLite cache.
        .recover_panics_with(ui::panic_fallback)
        .capture_panic_location(true)
        .on_panic(record_panic);
    // Replace the native Windows titlebar with the app's own topbar; Rune draws the caption
    // buttons over it and `Cx::chrome_insets().trailing` keeps the content clear of them.
    #[cfg(windows)]
    let app = app.titlebar(rune::Titlebar::new(ui::TITLEBAR_HEIGHT));
    app.run();
}

/// Handle a `devbridge://open?url=...` link the system opened with DevBridge. The link comes
/// from outside the app, so `State::open_deep_link` validates it before navigating.
fn handle_open_url(s: &mut State, url: &str, tx: &mut Tx) {
    s.open_deep_link(url);
    s.flush_pending_external_url(tx);
    if let Some(handle) = APP_HANDLE.get() {
        handle.open();
        handle.focus();
    }
    crate::deep_links::activate_app();
}

/// Record the caught panic for diagnostics after recovery. The fallback renders the report
/// directly; this hook only keeps the last one in memory.
fn record_panic(s: &mut State, report: &rune::PanicReport, _tx: &mut Tx) {
    s.last_panic = Some(report.details());
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.poll(now, tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use state::Screen;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// One-shot view panic for the panic-recovery test. The real app view is used as soon as
    /// the flag is clear, so Reload exercises the normal rebuild path.
    static PANIC_ONCE: AtomicBool = AtomicBool::new(false);

    fn panic_once_view(s: &State, cx: &mut rune::Cx<State>) -> rune::El {
        if PANIC_ONCE.swap(false, Ordering::SeqCst) {
            panic!("intentional render panic for the recovery test");
        }
        ui::view(s, cx)
    }

    fn render(scene: fn(&mut State)) -> Runtime<State> {
        render_sized(scene, (1360.0, 860.0))
    }

    fn render_sized(scene: fn(&mut State), size: (f32, f32)) -> Runtime<State> {
        let mut state = State::init();
        scene(&mut state);
        let mut runtime = Runtime::new(state, ui::view, size, Env::new(true, 1.0));
        runtime.on_key = Some(ui::on_key);
        runtime.frame(0.0);
        runtime
    }

    fn render_state(state: State, size: (f32, f32)) -> Runtime<State> {
        let mut runtime = Runtime::new(state, ui::view, size, Env::new(true, 1.0));
        runtime.on_key = Some(ui::on_key);
        runtime.frame(0.0);
        runtime
    }

    /// Render a deterministic scene with an explicit OS text scale, increased contrast and
    /// appearance. The scale and contrast flags go through the same runtime setters a native
    /// host uses, so the view reads them exactly as it does live.
    fn render_a11y(
        scene: fn(&mut State),
        size: (f32, f32),
        system_text_scale: f32,
        increased_contrast: bool,
        theme: state::ThemeChoice,
    ) -> Runtime<State> {
        let mut state = State::init();
        scene(&mut state);
        state.theme = theme;
        let mut runtime = Runtime::new(state, ui::view, size, Env::new(true, 1.0));
        runtime.set_system_text_scale(system_text_scale);
        runtime.set_system_increased_contrast(increased_contrast);
        runtime.on_key = Some(ui::on_key);
        runtime.frame(0.0);
        runtime
    }

    /// Text that draws outside its own box. Deliberate truncation and line clamps are skipped;
    /// everything else must fit so a text scale can never clip a label.
    fn text_fit_problems(runtime: &Runtime<State>) -> Vec<String> {
        let mut problems = Vec::new();
        for element in runtime.elements() {
            if element.exiting || element.truncate {
                continue;
            }
            let Some([width, height]) = element.text_size else {
                continue;
            };
            let inner_width = element.rect[2] - element.inset[0] - element.inset[2];
            let inner_height = element.rect[3] - element.inset[1] - element.inset[3];
            let overflows_height = height > inner_height + 1.0;
            let overflows_width = !element.wrap && width > inner_width + 1.0;
            if overflows_height || overflows_width {
                problems.push(format!(
                    "{:?} role={} text={:?} size=({width:.1},{height:.1}) \
                     inner=({inner_width:.1},{inner_height:.1}) wrap={} cut={}",
                    element.key,
                    element.role,
                    element.text.as_deref().unwrap_or(""),
                    element.wrap,
                    element.text_cut,
                ));
            }
        }
        problems
    }

    /// The key surfaces, each rendered at both supported window sizes by the text-scale and
    /// increased-contrast layout tests.
    type Scene = fn(&mut State);
    const A11Y_SCENES: [(&str, Scene); 10] = [
        ("dashboard", fixtures::dashboard),
        ("pull-requests-inbox", fixtures::pull_requests_inbox),
        ("pull-requests", fixtures::pull_requests),
        ("diff-viewer", fixtures::diff_viewer),
        ("repository-files", fixtures::repository_files),
        ("pipelines", fixtures::pipelines),
        ("releases", fixtures::releases),
        ("settings", fixtures::settings),
        ("shortcuts-modal", fixtures::shortcuts),
        ("update-modal", fixtures::update_prompt),
    ];

    fn render_sized_theme(
        scene: fn(&mut State),
        size: (f32, f32),
        theme: state::ThemeChoice,
    ) -> Runtime<State> {
        let mut state = State::init();
        state.theme = theme;
        scene(&mut state);
        render_state(state, size)
    }

    /// Press a keyed control at its visible centre, with a frame between each pointer phase so
    /// Rune's hit testing and focus ring settle as they do for a real click.
    fn click_key(runtime: &mut Runtime<State>, key: &str) {
        let rect = keyed_rect(runtime, key);
        let (x, y) = (rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
        runtime.pointer_move(x, y);
        runtime.frame(0.0);
        runtime.pointer_down(x, y);
        runtime.frame(0.0);
        runtime.pointer_up(x, y);
        runtime.frame(0.0);
    }

    fn press_text(runtime: &mut Runtime<State>, text: &str) {
        runtime.key(rune::KeyEvent {
            key: rune::Key::Text(text.into()),
            mods: rune::Mods::default(),
        });
        runtime.frame(0.0);
    }

    fn update_release(tag: &str) -> updater::Release {
        let version = tag.trim_start_matches(['v', 'V']);
        updater::Release {
            tag_name: tag.into(),
            body: Some(format!(
                "## DevBridge {version}\n\n- Faster updates\n- Verified downloads"
            )),
            html_url: format!("https://github.com/trojanmartin/DevBridge/releases/tag/{tag}"),
            published_at: Some("2026-12-01T10:00:00Z".into()),
            assets: vec![updater::ReleaseAsset {
                name: format!("DevBridge-{version}-macos-arm64.zip"),
                browser_download_url: format!(
                    "https://github.com/trojanmartin/DevBridge/releases/download/{tag}/DevBridge-{version}-macos-arm64.zip"
                ),
                size: 1024,
            }],
        }
    }

    fn available_update_state(tag: &str) -> State {
        let mut state = State::init();
        state.update.phase = state::UpdatePhase::Available;
        state.update.release = Some(update_release(tag));
        state.update.modal_open = true;
        state
    }

    /// Click a keyed element and return the links its handler asked the system to open.
    fn click_and_take_urls(runtime: &mut Runtime<State>, key: &str) -> Vec<String> {
        let (x, y) = runtime
            .find(key)
            .unwrap_or_else(|| panic!("missing keyed element {key}"));
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        runtime.take_url_requests()
    }

    fn project_key(state: &State, project: &str) -> String {
        state
            .projects
            .iter()
            .find(|candidate| candidate.name == project)
            .map(|candidate| candidate.key())
            .unwrap_or_else(|| panic!("fixture project {project}"))
    }

    fn folder_collapse_key(state: &State, project: &str, folder: &str) -> String {
        let normalized = crate::model::normalize_pipeline_folder(folder);
        let path = if normalized.is_empty() {
            "root".to_string()
        } else {
            normalized
        };
        format!("{}|{path}", project_key(state, project))
    }

    fn folder_toggle_key(state: &State, project: &str, folder: &str) -> String {
        format!(
            "pipeline-tree-folder-toggle-{}",
            folder_collapse_key(state, project, folder)
        )
    }

    fn pr_row_key(state: &State, project: &str, id: i64) -> String {
        state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
            .find(|pr| pr.project == project && pr.id == id)
            .map(|pr| format!("pr-{}-{}-{}", pr.org_url, pr.project, pr.id))
            .unwrap_or_else(|| panic!("fixture pull request {project}/{id}"))
    }

    /// Mutate one cached pull-request row in place. Tests use this for applicability states
    /// without adding another fixture scene.
    fn edit_pr(state: &mut State, id: i64, edit: impl FnOnce(&mut crate::model::PullRequest)) {
        for snapshot in state.snapshots.values_mut() {
            for pr in snapshot
                .prs_open
                .iter_mut()
                .chain(snapshot.prs_merged.iter_mut())
            {
                if pr.id == id {
                    edit(pr);
                    return;
                }
            }
        }
        panic!("fixture pull request {id}");
    }

    /// A completed pull request that is deliberately absent from the bounded merged snapshot.
    fn historical_pr(state: &State) -> crate::model::PullRequest {
        let mut pr = state
            .all_merged_prs()
            .into_iter()
            .find(|pr| pr.repo == "Catalog")
            .expect("fixture merged PR")
            .clone();
        pr.id = 24_817;
        pr.title = "feat: PROJ-39510 archived catalog search".into();
        pr.source = "feat/PROJ-39510-archived-search".into();
        pr.created = "2024-01-01T00:00:00Z".into();
        pr.updated = "2024-01-02T00:00:00Z".into();
        pr.closed = Some("2024-01-02T01:00:00Z".into());
        pr
    }

    fn run_in_list_key(state: &State, project: &str, run_id: i64) -> String {
        let run = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.runs.iter())
            .find(|run| run.project == project && run.id == run_id)
            .unwrap_or_else(|| panic!("fixture run {project}/{run_id}"));
        format!("pipeline-run-{}", run.key())
    }

    fn run_in_definition_key(state: &State, project: &str, run_id: i64) -> String {
        let run = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.runs.iter())
            .find(|run| run.project == project && run.id == run_id)
            .unwrap_or_else(|| panic!("fixture run {project}/{run_id}"));
        format!("pipeline-definition-run-{}", run.key())
    }

    fn definition_key(state: &State, project: &str, pipeline_id: i64) -> String {
        let pipeline = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.pipelines.iter())
            .find(|pipeline| pipeline.project == project && pipeline.id == pipeline_id)
            .unwrap_or_else(|| panic!("fixture pipeline {project}/{pipeline_id}"));
        pipeline.key()
    }

    fn a11y_find<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"]
            .as_array()?
            .iter()
            .find_map(|child| a11y_find(child, key))
    }

    fn a11y_states(v: &serde_json::Value, key: &str) -> Vec<String> {
        a11y_find(v, key)
            .and_then(|node| node["states"].as_array())
            .map_or_else(Vec::new, |states| {
                states
                    .iter()
                    .filter_map(|state| state.as_str().map(str::to_owned))
                    .collect()
            })
    }

    /// The presented row keys in visual tree order, without relying on layout rects (which can
    /// retain positions for keyed nodes across a grouping change).
    fn a11y_keys_with_prefix(v: &serde_json::Value, prefix: &str, out: &mut Vec<String>) {
        if let Some(key) = v["key"].as_str()
            && key.starts_with(prefix)
        {
            out.push(key.to_string());
        }
        if let Some(children) = v["children"].as_array() {
            for child in children {
                a11y_keys_with_prefix(child, prefix, out);
            }
        }
    }

    fn keys_with_prefix(runtime: &Runtime<State>, prefix: &str) -> Vec<String> {
        let mut keys = Vec::new();
        a11y_keys_with_prefix(&runtime.accessibility_json(), prefix, &mut keys);
        keys
    }

    fn has_text(runtime: &Runtime<State>, text: &str) -> bool {
        runtime
            .elements()
            .iter()
            .any(|element| element.text.as_deref() == Some(text))
    }

    fn expand_service_filters(runtime: &mut Runtime<State>) {
        if runtime.find("release-service-filter-all").is_none() {
            click(runtime, "release-service-filters-toggle");
            for _ in 0..30 {
                runtime.frame(1.0 / 60.0);
            }
        }
    }

    fn expand_jira_filters(runtime: &mut Runtime<State>) {
        if runtime.find("release-jira-fix-all").is_none() {
            click(runtime, "release-jira-filters-toggle");
            for _ in 0..30 {
                runtime.frame(1.0 / 60.0);
            }
        }
    }

    fn assert_page_scrolls_at(
        scene: fn(&mut State),
        key: &str,
        name: &str,
        point: (f32, f32),
        min_scroll: f32,
    ) {
        let mut runtime = render_sized(scene, (1360.0, 500.0));
        let before = runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{name} root"))
            .0[1];
        runtime.pointer_move(point.0, point.1);
        runtime.wheel(point.0, point.1, -220.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let after = runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{name} root"))
            .0[1];
        assert!(
            after < before - min_scroll,
            "{name} page should scroll: {before} -> {after}"
        );
    }

    fn assert_page_scrolls(scene: fn(&mut State), key: &str, name: &str) {
        assert_page_scrolls_at(scene, key, name, (760.0, 430.0), 40.0);
    }

    #[test]
    fn every_page_scrolls() {
        // The focused dashboard is deliberately short; it still scrolls once its three cards
        // exceed the viewport, but by less than the longer inbox and detail pages.
        assert_page_scrolls_at(
            fixtures::dashboard,
            "screen-dashboard",
            "dashboard",
            (760.0, 430.0),
            20.0,
        );
        assert_page_scrolls(fixtures::pull_requests, "screen-prs", "pull requests");
        assert_page_scrolls(
            fixtures::pipelines_overview,
            "screen-pipelines",
            "pipelines",
        );
        assert_page_scrolls(fixtures::pipelines, "screen-run", "run detail");

        let mut setup = render_sized(fixtures::onboarding_projects, (1360.0, 500.0));
        let before = setup.presented("setup-content").expect("setup root").0[1];
        setup.pointer_move(1200.0, 260.0);
        setup.wheel(1200.0, 260.0, -220.0);
        for _ in 0..30 {
            setup.frame(1.0 / 60.0);
        }
        let after = setup.presented("setup-content").expect("setup root").0[1];
        assert!(
            after < before - 40.0,
            "setup page should scroll: {before} -> {after}"
        );
    }

    #[test]
    fn repository_file_explorer_scrolls_tree_and_preview() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        runtime.update(|state, _| {
            let explorer = state.repo_explorer.get_mut(&repo.key()).expect("explorer");
            let entries: Vec<crate::explorer::RepoTreeEntry> = (0..100)
                .map(|i| crate::explorer::RepoTreeEntry {
                    path: format!("/file-{i:03}.rs"),
                    name: format!("file-{i:03}.rs"),
                    is_folder: false,
                    object_id: None,
                    size: Some(100),
                })
                .collect();
            explorer.apply_tree_page(
                "/",
                crate::explorer::RepoTreePage {
                    entries,
                    truncated: false,
                },
            );
            let text = (0..300).map(|i| format!("line {i}\n")).collect::<String>();
            explorer.files.insert(
                "/src/Catalog.Api/Startup.cs".into(),
                std::sync::Arc::new(crate::diff::FileContent::text(text)),
            );
        });
        runtime.frame(0.0);

        let tree = runtime
            .presented("repo-explorer-tree-scroll")
            .expect("tree scroll viewport");
        let tree_point = (tree.0[0] + tree.0[2] * 0.5, tree.0[1] + tree.0[3] * 0.5);
        let before = runtime
            .presented("repo-explorer-file-/file-099.rs")
            .expect("last file row")
            .0[1];
        runtime.pointer_move(tree_point.0, tree_point.1);
        runtime.wheel(tree_point.0, tree_point.1, -220.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let after = runtime
            .presented("repo-explorer-file-/file-099.rs")
            .expect("last file row")
            .0[1];
        assert!(
            after < before - 40.0,
            "the file tree should scroll: {before} -> {after}"
        );

        let preview = runtime
            .presented("repo-explorer-preview-scroll")
            .expect("preview scroll viewport");
        let preview_point = (
            preview.0[0] + preview.0[2] * 0.5,
            preview.0[1] + preview.0[3] * 0.5,
        );
        let before = runtime
            .presented("repo-explorer-preview-text")
            .expect("preview text")
            .0[1];
        runtime.pointer_move(preview_point.0, preview_point.1);
        runtime.wheel(preview_point.0, preview_point.1, -220.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let after = runtime
            .presented("repo-explorer-preview-text")
            .expect("preview text")
            .0[1];
        assert!(
            after < before - 40.0,
            "the file preview should scroll: {before} -> {after}"
        );
    }

    #[test]
    fn repository_file_explorer_renders_at_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::repository_files, size);
            let explorer = runtime
                .state
                .repo_explorer(runtime.state.selected_repo_ref().expect("selected repo"))
                .expect("fixture explorer");
            assert_eq!(
                explorer.reference,
                Some(crate::explorer::RepoRef::new(
                    crate::explorer::RepoRefKind::Branch,
                    "main"
                ))
            );
            assert_eq!(
                explorer.selected.as_deref(),
                Some("/src/Catalog.Api/Startup.cs")
            );
            assert!(runtime.find("repo-explorer").is_some(), "{size:?}");
            assert!(runtime.find("repo-explorer-tree").is_some(), "{size:?}");
            assert!(runtime.find("repo-explorer-preview").is_some(), "{size:?}");
            assert!(
                runtime
                    .find("repo-explorer-file-/src/Catalog.Api/Startup.cs")
                    .is_some(),
                "selected file row at {size:?}"
            );
            assert!(
                runtime.find("repo-explorer-preview-text").is_some(),
                "syntax-highlighted preview at {size:?}"
            );
        }
    }

    #[test]
    fn repository_image_preview_renders_at_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_image, size);
            let repo = runtime.state.selected_repo_ref().expect("repo").clone();
            let image = runtime
                .state
                .repo_explorer(&repo)
                .and_then(|explorer| explorer.image("/assets/catalog-logo.png"))
                .map(|image| image.image.clone())
                .expect("fixture image");
            assert_eq!(image.wait(), Ok([64, 40]), "image decodes at {size:?}");

            // The first frame may show the calm decoding state. A frame after the decode must
            // paint the image; rendering never waits on the worker.
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("repo-explorer-image-preview").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("repo-explorer-image-frame").is_some(),
                "{size:?}"
            );
            assert!(runtime.find("repo-explorer-image").is_some(), "{size:?}");
            assert_eq!(
                element_role(&runtime, "repo-explorer-image"),
                Some("img"),
                "{size:?}"
            );
            assert_eq!(
                element_label(&runtime, "repo-explorer-image").as_deref(),
                Some("catalog-logo.png"),
                "{size:?}"
            );
            assert!(
                runtime.find("repo-explorer-preview-text").is_none(),
                "the text preview is replaced at {size:?}"
            );
            assert!(
                runtime.find("repo-explorer-image-error").is_none(),
                "{size:?}"
            );

            // The bounded frame and the letterboxed image stay inside the window.
            for key in ["repo-explorer-image-frame", "repo-explorer-image"] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[2] > 0.0 && rect[3] > 0.0,
                    "{key} at {size:?}: {rect:?}"
                );
                assert!(
                    rect[0] >= -0.5
                        && rect[1] >= -0.5
                        && rect[0] + rect[2] <= size.0 + 0.5
                        && rect[1] + rect[3] <= size.1 + 0.5,
                    "{key} overflows {size:?}: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn repository_image_zoom_fit_pan_and_escape_never_leave_files() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_image, size);
            // `Stage::build_auto` measures its flex pane on the second frame.
            runtime.frame(1.0 / 60.0);
            let fitted = keyed_rect(&runtime, "repo-explorer-image");
            assert!(fitted[2] > 0.0 && fitted[3] > 0.0, "{size:?}: {fitted:?}");
            assert!(
                runtime.find("artifact-stage").is_some(),
                "the preview is Rune's Stage at {size:?}"
            );
            assert!(runtime.find("preview-controls").is_some(), "{size:?}");
            assert_eq!(
                element_text(&runtime, "repo-explorer-image-zoom").as_deref(),
                Some("Fit"),
                "{size:?}"
            );

            // Zoom in through the same engine the preview's bar drives; the picture grows and the
            // percentage follows.
            runtime.update(|s, tx| s.repo_image_viewer.zoom.zoom_in(tx));
            runtime.frame(1.0 / 60.0);
            assert!(runtime.state.repo_image_viewer.zoom.zoomed(), "{size:?}");
            let zoomed = keyed_rect(&runtime, "repo-explorer-image");
            assert!(
                zoomed[2] > fitted[2] + 0.5 && zoomed[3] > fitted[3] + 0.5,
                "zoom grows the picture at {size:?}: {fitted:?} -> {zoomed:?}"
            );
            let level = runtime.state.repo_image_viewer.zoom.level();
            let expected = format!("{level}%");
            assert_eq!(
                element_text(&runtime, "repo-explorer-image-zoom").as_deref(),
                Some(expected.as_str()),
                "{size:?}"
            );

            // A drag on a zoomed picture pans it without changing the zoom.
            let stage = keyed_rect(&runtime, "artifact-stage");
            let (cx, cy) = (stage[0] + stage[2] / 2.0, stage[1] + stage[3] / 2.0);
            runtime.pointer_move(cx, cy);
            runtime.pointer_down(cx, cy);
            runtime.frame(0.0);
            runtime.pointer_move(cx + 24.0, cy + 12.0);
            runtime.frame(0.0);
            runtime.pointer_up(cx + 24.0, cy + 12.0);
            runtime.frame(0.0);
            assert_ne!(
                runtime.state.repo_image_viewer.zoom.offset(),
                [0.0, 0.0],
                "a drag pans the zoomed picture at {size:?}"
            );

            // A trackpad pinch zooms about the pointer through the stage's magnify handler.
            let before_pinch = runtime.state.repo_image_viewer.zoom.scale();
            runtime.magnify_event(rune::MagnifyEvent::new(0.3).at(cx, cy));
            runtime.frame(0.0);
            assert!(
                runtime.state.repo_image_viewer.zoom.scale() > before_pinch,
                "pinch zooms in at {size:?}"
            );

            // Escape fits before it can leave Files, and stays consumed only while away from fit.
            runtime.key(rune::KeyEvent {
                key: rune::Key::Escape,
                mods: rune::Mods::default(),
            });
            runtime.frame(0.0);
            assert!(
                (runtime.state.repo_image_viewer.zoom.scale() - 1.0).abs() < 0.001,
                "Escape returns to fit at {size:?}"
            );
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files, "{size:?}");
            assert_eq!(
                runtime.state.repo_files_view,
                state::RepoFilesView::Browse,
                "{size:?}"
            );
            let refit = keyed_rect(&runtime, "repo-explorer-image");
            assert!(
                (refit[2] - fitted[2]).abs() < 0.5 && (refit[3] - fitted[3]).abs() < 0.5,
                "fit restores the fitted footprint at {size:?}: {fitted:?} vs {refit:?}"
            );

            // A click on the picture zooms to 100% and another fits it, the stage's own
            // double-click toggle.
            runtime.pointer_down(cx, cy);
            runtime.frame(0.0);
            runtime.pointer_up(cx, cy);
            runtime.frame(0.0);
            assert!(
                (runtime.state.repo_image_viewer.zoom.scale() - 1.0).abs() > 0.001,
                "a click leaves fit for 100% at {size:?}"
            );
            runtime.pointer_down(cx, cy);
            runtime.frame(0.0);
            runtime.pointer_up(cx, cy);
            runtime.frame(0.0);
            assert!(
                (runtime.state.repo_image_viewer.zoom.scale() - 1.0).abs() < 0.001,
                "a second click fits at {size:?}"
            );
        }
    }

    #[test]
    fn repository_image_selection_never_fetches_during_render() {
        let mut state = State::init();
        fixtures::repository_image(&mut state);
        let repo = state.selected_repo_ref().expect("repo").clone();
        {
            let explorer = state.repo_explorer.get_mut(&repo.key()).expect("explorer");
            explorer.image = None;
            explorer.image_loading = false;
            explorer.image_error = None;
        }
        let runtime = render_state(state, (1360.0, 860.0));
        let explorer = runtime
            .state
            .repo_explorer(&repo)
            .expect("fixture explorer");
        assert!(explorer.image.is_none(), "render must not decode an image");
        assert!(
            !explorer.image_loading,
            "render must not start an image read"
        );
        assert!(runtime.find("repo-explorer-image-empty").is_some());
    }

    #[test]
    fn repository_image_stale_reply_is_ignored() {
        let mut state = State::init();
        fixtures::repository_image(&mut state);
        let repo = state.selected_repo_ref().expect("repo").clone();
        let (generation, request) = {
            let explorer = state.repo_explorer.get_mut(&repo.key()).expect("explorer");
            explorer.image = None;
            explorer.image_loading = true;
            explorer.image_request += 1;
            explorer.image_requested_path = Some("/assets/catalog-logo.png".into());
            (explorer.generation, explorer.image_request)
        };
        let bytes = crate::fixtures::fixture_image_bytes(crate::fixtures::FIXTURE_IMAGE_TINY_B64);
        assert!(!state.apply(crate::state::Msg::RepoExplorerImage {
            repo_key: repo.key(),
            generation,
            request: request.wrapping_sub(1),
            path: "/assets/catalog-logo.png".into(),
            result: Ok(crate::diff::ImageFetch::Bytes(crate::diff::ImageBytes {
                bytes,
                content_type: Some("image/png".into()),
            })),
        }));
        let explorer = state.repo_explorer(&repo).expect("explorer");
        assert!(explorer.image.is_none(), "a stale reply never paints");
        assert!(explorer.image_loading, "the current read is still pending");
    }

    #[test]
    fn image_selection_leaves_text_and_binary_previews_unchanged() {
        let files = render(fixtures::repository_files);
        assert!(files.find("repo-explorer-preview-text").is_some());
        assert!(files.find("repo-explorer-image-preview").is_none());

        let diff = render(fixtures::diff_viewer);
        assert!(diff.find("diff-content-diff").is_some());
        assert!(diff.find("diff-image-body").is_none());
        assert!(diff.find("diff-image-badge").is_none());
    }

    #[test]
    fn repository_file_explorer_filters_by_file_search() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        assert!(runtime.find("repo-explorer-file-/README.md").is_some());

        runtime.update(|state, _| {
            state
                .repo_explorer
                .get_mut(&repo.key())
                .expect("explorer")
                .search = rune::TextEdit::new("startup");
        });
        runtime.frame(0.0);
        assert!(
            runtime
                .find("repo-explorer-file-/src/Catalog.Api/Startup.cs")
                .is_some(),
            "the matching file stays visible"
        );
        assert!(
            runtime.find("repo-explorer-file-/README.md").is_none(),
            "non-matching files are filtered out"
        );

        runtime.update(|state, _| {
            state
                .repo_explorer
                .get_mut(&repo.key())
                .expect("explorer")
                .search = rune::TextEdit::new("no such file");
        });
        runtime.frame(0.0);
        assert!(runtime.find("repo-explorer-search-empty").is_some());
    }

    #[test]
    fn repository_file_explorer_switches_branch_and_tag() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        let (x, y) = runtime
            .find("repo-explorer-ref-toggle")
            .expect("ref trigger");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .picker_open
        );

        // Escape works even while the picker's filter owns focus.
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(
            !runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .picker_open
        );

        let (x, y) = runtime
            .find("repo-explorer-ref-toggle")
            .expect("ref trigger");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let (x, y) = runtime.find("repo-explorer-tag-v1.10.2").expect("tag row");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert_eq!(
            explorer.reference,
            Some(crate::explorer::RepoRef::new(
                crate::explorer::RepoRefKind::Tag,
                "v1.10.2"
            ))
        );
        assert!(explorer.selected.is_none());
        assert!(explorer.files.is_empty());
        assert!(explorer.expanded.is_empty());
        assert!(runtime.find("repo-explorer-error").is_some());

        let (x, y) = runtime
            .find("repo-explorer-ref-toggle")
            .expect("ref trigger");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let (x, y) = runtime
            .find("repo-explorer-branch-main")
            .expect("branch row");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert_eq!(
            explorer.reference,
            Some(crate::explorer::RepoRef::new(
                crate::explorer::RepoRefKind::Branch,
                "main"
            ))
        );
        assert!(explorer.selected.is_none());
    }

    #[test]
    fn repository_file_explorer_expands_folders_and_previews_files() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();

        let (x, y) = runtime
            .find("repo-explorer-folder-/docs")
            .expect("docs row");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert!(explorer.is_expanded("/docs"));
        assert_eq!(explorer.selected.as_deref(), Some("/docs"));

        let (x, y) = runtime
            .find("repo-explorer-file-/README.md")
            .expect("README row");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert_eq!(explorer.selected.as_deref(), Some("/README.md"));
        assert!(explorer.content("/README.md").is_some_and(|content| {
            content
                .text
                .as_deref()
                .is_some_and(|text| text.contains("catalog service"))
        }));
        assert!(runtime.find("repo-explorer-preview-text").is_some());
    }

    #[test]
    fn repository_file_explorer_shows_loading_empty_and_error_states() {
        let mut runtime = render(fixtures::repository_files);
        let key = runtime.state.selected_repo.clone().expect("selected repo");

        runtime.update({
            let key = key.clone();
            move |state, _| {
                let explorer = state.repo_explorer.get_mut(&key).expect("explorer");
                explorer.dirs.clear();
                explorer.dirs.insert(
                    "/".into(),
                    crate::explorer::RepoTreeDir {
                        loading: true,
                        ..crate::explorer::RepoTreeDir::default()
                    },
                );
            }
        });
        runtime.frame(0.0);
        assert!(runtime.find("repo-explorer-loading").is_some());

        runtime.update({
            let key = key.clone();
            move |state, _| {
                state
                    .repo_explorer
                    .get_mut(&key)
                    .expect("explorer")
                    .apply_tree_error("/", "Azure DevOps is unavailable.".into());
            }
        });
        runtime.frame(0.0);
        assert!(runtime.find("repo-explorer-error").is_some());

        runtime.update(move |state, _| {
            state
                .repo_explorer
                .get_mut(&key)
                .expect("explorer")
                .apply_tree_page("/", crate::explorer::RepoTreePage::default());
        });
        runtime.frame(0.0);
        assert!(runtime.find("repo-explorer-empty").is_some());
    }

    #[test]
    fn repository_file_explorer_keyboard_walks_and_expands() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        runtime.update(|state, _| {
            let explorer = state.repo_explorer.get_mut(&repo.key()).expect("explorer");
            explorer.selected = None;
            explorer.expanded.clear();
        });
        runtime.frame(0.0);

        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref(),
            Some("/.github")
        );
        press(&mut runtime, plain_key(rune::Key::Enter));
        assert!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .is_expanded("/.github")
        );
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref(),
            Some("/.github/workflows")
        );
        press(&mut runtime, plain_key(rune::Key::Enter));
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref(),
            Some("/.github/workflows/ci.yml")
        );
        press(&mut runtime, plain_key(rune::Key::Left));
        assert!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref()
                == Some("/.github/workflows/ci.yml"),
            "left on a file leaves the tree unchanged"
        );
    }

    #[test]
    fn repository_file_explorer_search_typing_filters_and_escape_clears() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        runtime.state.shared.drain();

        click(&mut runtime, "repo-explorer-search");
        type_text(&mut runtime, "readme");
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .search
                .text,
            "readme"
        );
        assert!(
            runtime.find("repo-explorer-file-/README.md").is_some(),
            "the matching file stays visible"
        );
        assert!(
            runtime.find("filter-hit-repo-explorer").is_some(),
            "the tree search paints the matching file name"
        );
        assert!(
            runtime.find("repo-explorer-folder-/src").is_none(),
            "folders without a match are hidden"
        );
        assert!(runtime.find("repo-explorer-search-empty").is_none());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "fixtures have no backend; the bounded walk records failures without worker messages"
        );
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert!(
            explorer.search_requests() > 0,
            "typing starts the background walk over unopened folders"
        );
        assert!(explorer.is_expanded("/src"));
        assert!(explorer.is_expanded("/src/Catalog.Api"));
        assert_eq!(
            explorer.selected.as_deref(),
            Some("/src/Catalog.Api/Startup.cs")
        );

        press(&mut runtime, plain_key(rune::Key::Escape));
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert!(explorer.search.text.is_empty(), "Escape clears the search");
        assert!(
            explorer.is_expanded("/src") && explorer.is_expanded("/src/Catalog.Api"),
            "clearing the search restores the expanded tree"
        );
        assert!(runtime.find("repo-explorer-folder-/src").is_some());
        assert!(runtime.find("repo-explorer-file-/README.md").is_some());
        assert!(runtime.find("repo-explorer-preview-text").is_some());
    }

    #[test]
    fn repository_file_explorer_search_reports_no_matches() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();

        click(&mut runtime, "repo-explorer-search");
        type_text(&mut runtime, "no such file");
        assert!(runtime.find("repo-explorer-search-empty").is_some());
        assert!(runtime.find("repo-explorer-file-/README.md").is_none());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "fixtures have no backend; a no-match search records failures without workers"
        );
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert!(
            explorer.search_requests() > 0,
            "the no-match search still walks the unopened folders"
        );
        assert!(!explorer.search_is_searching());

        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.find("repo-explorer-search-empty").is_none());
        assert!(runtime.find("repo-explorer-file-/README.md").is_some());
        assert!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .search
                .text
                .is_empty()
        );
    }

    #[test]
    fn repository_file_explorer_search_reaches_unloaded_folders() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();

        click(&mut runtime, "repo-explorer-search");
        type_text(&mut runtime, "widget");
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert_eq!(explorer.search_plan.query, "widget");
        assert!(
            explorer.search_requests() > 0,
            "typing starts the bounded walk over unopened folders"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "fixtures have no backend, so the walk records failures instead of spawning workers"
        );
        let generation = explorer.generation;

        // The search reply for a folder the fixture never opened arrives through the poll path.
        runtime.update(|state, _| {
            assert!(state.apply(crate::state::Msg::RepoExplorerTree {
                repo_key: repo.key(),
                generation,
                dir: "/src/Catalog.Core".into(),
                result: Ok(crate::explorer::RepoTreePage {
                    entries: vec![crate::explorer::RepoTreeEntry {
                        path: "/src/Catalog.Core/Widget.cs".into(),
                        name: "Widget.cs".into(),
                        is_folder: false,
                        object_id: None,
                        size: Some(512),
                    }],
                    truncated: false,
                }),
            }));
        });
        runtime.frame(0.0);

        assert!(
            runtime
                .find("repo-explorer-file-/src/Catalog.Core/Widget.cs")
                .is_some(),
            "the match appears under its unopened folder path"
        );
        assert!(
            runtime
                .find("repo-explorer-folder-/src/Catalog.Core")
                .is_some(),
            "the result tree keeps the folder path"
        );
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert!(
            !explorer.is_expanded("/src/Catalog.Core"),
            "search must not expand the normal tree"
        );
        assert!(
            runtime.find("repo-explorer-search-empty").is_none(),
            "a match rules out the empty state"
        );
    }

    #[test]
    fn repository_file_explorer_search_renders_progress_and_budget_notice() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut state = State::init();
            fixtures::repository_files(&mut state);
            let repo = state.selected_repo_ref().expect("repo").clone();
            let mut runtime = Runtime::new(state, ui::view, size, Env::new(true, 1.0));
            runtime.on_key = Some(ui::on_key);
            runtime.frame(0.0);

            runtime.update(|state, _| {
                let explorer = state.repo_explorer.get_mut(&repo.key()).expect("explorer");
                explorer.search = rune::TextEdit::new("widget");
                explorer.begin_search(
                    "widget",
                    crate::explorer::RepoSearchTarget {
                        repo_key: repo.key(),
                        org_url: repo.org_url.clone(),
                        project: repo.project.clone(),
                        repository: repo.name.clone(),
                    },
                );
                let pending = explorer.take_search_requests(crate::explorer::MAX_SEARCH_IN_FLIGHT);
                assert!(!pending.is_empty(), "the fixture has unopened folders");
            });
            runtime.frame(0.0);
            assert!(
                runtime.find("repo-explorer-search-progress").is_some(),
                "progress at {size:?}"
            );
            assert!(
                runtime.find("repo-explorer-search-empty").is_none(),
                "the empty state waits for the walk at {size:?}"
            );

            runtime.update(|state, _| {
                state
                    .repo_explorer
                    .get_mut(&repo.key())
                    .expect("explorer")
                    .stop_search(true);
            });
            runtime.frame(0.0);
            assert!(
                runtime.find("repo-explorer-search-progress").is_none(),
                "no progress after a capped stop at {size:?}"
            );
            assert!(
                runtime.find("repo-explorer-search-limit").is_some(),
                "budget notice at {size:?}"
            );
            assert!(
                runtime.find("repo-explorer-search-empty").is_some(),
                "empty state at {size:?}"
            );
        }
    }

    #[test]
    fn repository_file_explorer_search_rows_never_start_work_in_render() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        runtime.update(|state, _| {
            state
                .repo_explorer
                .get_mut(&repo.key())
                .expect("explorer")
                .search = rune::TextEdit::new("widget");
        });
        for _ in 0..3 {
            runtime.frame(0.0);
        }
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert_eq!(
            explorer.search_requests(),
            0,
            "building a filtered tree must not request folders"
        );
        assert!(!explorer.search_is_current());
        assert!(explorer.search_plan.queue.is_empty());
        assert!(explorer.search_plan.pending.is_empty());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn repository_file_explorer_preview_selects_and_copies_source_lines() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        let expected = {
            let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
            let content = explorer
                .content("/src/Catalog.Api/Startup.cs")
                .expect("preview content");
            content
                .text
                .as_deref()
                .expect("text preview")
                .lines()
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(expected.contains("\n"));
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);

        runtime.key(command_key('a'));
        runtime.frame(1.0 / 60.0);
        let selection = runtime.selection().expect("Cmd+A selects the preview");
        assert_eq!(
            selection.texts().len(),
            expected.lines().count(),
            "every source line joins the one selection group; the gutter does not"
        );
        assert!(
            selection.texts().iter().all(|text| text.is_whole()),
            "Cmd+A takes every line whole"
        );

        runtime.key(command_key('c'));
        runtime.frame(1.0 / 60.0);
        let copied = clipboard.text();
        assert_eq!(
            copied.as_deref().map(String::as_str),
            Some(expected.as_str()),
            "copy keeps source line breaks and excludes the gutter"
        );
        assert!(
            copied.as_ref().is_none_or(|text| !text.starts_with("1\n")),
            "line numbers are not part of the selection"
        );
    }

    #[test]
    fn repository_file_explorer_preview_drag_selects_across_lines() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        let expected = {
            let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
            let content = explorer
                .content("/src/Catalog.Api/Startup.cs")
                .expect("preview content");
            content
                .text
                .as_deref()
                .expect("text preview")
                .lines()
                .collect::<Vec<_>>()
                .join("\n")
        };
        let rect = runtime
            .presented("repo-explorer-preview-text")
            .expect("preview text")
            .0;
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        let start = (rect[0] + 60.0, rect[1] + 10.0);
        let end = (rect[0] + 220.0, rect[1] + 120.0);
        runtime.pointer_move(start.0, start.1);
        runtime.pointer_down(start.0, start.1);
        runtime.frame(1.0 / 60.0);
        runtime.pointer_move(end.0, end.1);
        runtime.frame(1.0 / 60.0);
        runtime.pointer_up(end.0, end.1);
        runtime.frame(1.0 / 60.0);

        let selected = runtime.selected_text().expect("drag selects source");
        assert!(
            selected.contains('\n'),
            "the drag selects across more than one line: {selected:?}"
        );
        runtime.key(command_key('c'));
        runtime.frame(1.0 / 60.0);
        let copied = clipboard.text().expect("drag selection copies");
        assert!(
            expected.contains(copied.as_str()),
            "the copied text is source, not gutter numbers: {copied:?}"
        );
    }

    #[test]
    fn repository_file_explorer_selection_follows_keyboard_focus() {
        let mut runtime = render(fixtures::repository_files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();

        // Focusing the search field must not make the tree's own keyboard path act on it.
        click(&mut runtime, "repo-explorer-search");
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref(),
            Some("/src/Catalog.Api/Startup.cs")
        );

        // Once a tree row owns focus, Up/Down move both focus and the selection, so the
        // highlight and the preview stay together.
        click(&mut runtime, "repo-explorer-file-/README.md");
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref(),
            Some("/README.md")
        );
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(
            runtime.presented_focus_key(),
            Some("repo-explorer-file-/azure-pipelines.yml")
        );
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref(),
            Some("/azure-pipelines.yml")
        );
        press(&mut runtime, plain_key(rune::Key::Up));
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .selected
                .as_deref(),
            Some("/README.md")
        );

        // Left/Right still expand and collapse a focused folder; the focused tree row must not
        // shadow the explorer's key handling in the window fallback.
        click(&mut runtime, "repo-explorer-folder-/docs");
        assert!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .is_expanded("/docs")
        );
        press(&mut runtime, plain_key(rune::Key::Left));
        assert!(
            !runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .is_expanded("/docs")
        );
        press(&mut runtime, plain_key(rune::Key::Right));
        assert!(
            runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .is_expanded("/docs")
        );
    }

    #[test]
    fn repository_file_browser_fits_every_minimum_and_short_window() {
        for size in [(1360.0, 860.0), (1040.0, 680.0), (1360.0, 680.0)] {
            let runtime = render_sized(fixtures::repository_files, size);
            let shell = runtime.presented("shell").expect("shell").0;
            let card = runtime.presented("repo-explorer").expect("explorer card").0;
            let tree = runtime.presented("repo-explorer-tree").expect("tree").0;
            let preview = runtime
                .presented("repo-explorer-preview")
                .expect("preview")
                .0;
            assert!(
                card[1] + card[3] <= shell[3] - 24.0,
                "the browser card fits {size:?}: card bottom {} vs shell bottom {}",
                card[1] + card[3],
                shell[3]
            );
            assert_eq!(
                tree[3], preview[3],
                "tree and preview stay aligned {size:?}"
            );
            assert!(tree[3] >= 300.0, "the tree stays usable at {size:?}");
        }
    }

    #[test]
    fn repository_readme_landing_render_starts_no_network_work() {
        let runtime = render(fixtures::repositories);
        assert!(runtime.find("repo-readme").is_some());
        assert!(runtime.find("repo-readme-body").is_some());
        let repo = runtime.state.selected_repo_ref().expect("selected repo");
        let explorer = runtime.state.repo_explorer(repo).expect("fixture explorer");
        assert!(
            explorer.selected.is_none(),
            "Browse lands on the README preview, not a file"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "render never starts a README, commit or refresh worker"
        );
    }

    #[test]
    fn repository_new_pull_request_form_validates_and_handles_busy_states() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_files, size);
            assert!(runtime.state.shared.drain().is_empty());
            assert!(runtime.find("repo-new-pr").is_some(), "{size:?}");

            click(&mut runtime, "repo-mode-prs");
            settle(&mut runtime);
            assert!(
                runtime.find("repo-new-pr").is_some(),
                "the action stays visible on the pull-request queue at {size:?}"
            );
            click(&mut runtime, "repo-new-pr");
            settle(&mut runtime);
            assert!(runtime.find("pr-create-modal").is_some(), "{size:?}");
            assert!(runtime.find("pr-create-source").is_some(), "{size:?}");
            assert!(
                runtime.find("pr-create-source-value-trigger").is_some(),
                "the source is a searchable select, not a free-text field at {size:?}"
            );
            assert!(
                runtime.find("pr-create-target-value-trigger").is_some(),
                "the target is a searchable select at {size:?}"
            );
            assert!(runtime.find("pr-create-swap").is_some(), "{size:?}");
            assert!(runtime.find("pr-create-title").is_some(), "{size:?}");
            assert!(runtime.find("pr-create-description").is_some(), "{size:?}");
            assert!(runtime.find("pr-create-draft").is_some(), "{size:?}");
            assert_eq!(
                runtime
                    .state
                    .pr_create
                    .as_ref()
                    .map(|form| form.target.text.as_str()),
                Some("main"),
                "the target defaults to the repository default branch at {size:?}"
            );

            click(&mut runtime, "pr-create-source-value-trigger");
            assert!(
                runtime
                    .state
                    .pr_create
                    .as_ref()
                    .is_some_and(|form| form.source_picker.is_open()),
                "the source picker opens at {size:?}"
            );
            type_text(&mut runtime, "catalog");
            assert!(
                runtime
                    .find("pr-create-source-option-feature/proj-41851-catalog")
                    .is_some(),
                "typing filters the cached branch options at {size:?}"
            );
            press(&mut runtime, plain_key(rune::Key::Down));
            press(&mut runtime, plain_key(rune::Key::Enter));
            assert_eq!(
                runtime
                    .state
                    .pr_create
                    .as_ref()
                    .map(|form| form.source.text.as_str()),
                Some("feature/proj-41851-catalog")
            );

            click(&mut runtime, "pr-create-swap");
            assert_eq!(
                runtime
                    .state
                    .pr_create
                    .as_ref()
                    .map(|form| (form.source.text.as_str(), form.target.text.as_str())),
                Some(("main", "feature/proj-41851-catalog")),
                "the swap exchanges source and target at {size:?}"
            );
            click(&mut runtime, "pr-create-swap");
            assert_eq!(
                runtime
                    .state
                    .pr_create
                    .as_ref()
                    .map(|form| (form.source.text.as_str(), form.target.text.as_str())),
                Some(("feature/proj-41851-catalog", "main")),
                "swapping twice restores the branches at {size:?}"
            );
            runtime.update(|s, _| {
                if let Some(form) = s.pr_create.as_mut() {
                    form.title = rune::TextEdit::new("Warm the catalog page cache");
                }
            });
            settle(&mut runtime);
            click(&mut runtime, "pr-create-submit");
            settle(&mut runtime);
            assert!(runtime.find("pr-create-error").is_some(), "{size:?}");
            assert!(
                runtime
                    .state
                    .pr_create
                    .as_ref()
                    .is_some_and(|form| !form.busy && form.error.is_some())
            );
            assert!(runtime.state.shared.drain().is_empty());

            runtime.update(|s, _| {
                if let Some(form) = s.pr_create.as_mut() {
                    form.source = rune::TextEdit::new("main");
                }
            });
            settle(&mut runtime);
            click(&mut runtime, "pr-create-submit");
            settle(&mut runtime);
            assert_eq!(
                runtime
                    .state
                    .pr_create
                    .as_ref()
                    .and_then(|form| form.error.as_deref()),
                Some("The source and target branches must be different.")
            );

            runtime.update(|s, _| {
                if let Some(form) = s.pr_create.as_mut() {
                    form.source = rune::TextEdit::new("feature/proj-41851-catalog");
                    form.title = rune::TextEdit::new("   ");
                }
            });
            settle(&mut runtime);
            click(&mut runtime, "pr-create-submit");
            settle(&mut runtime);
            assert_eq!(
                runtime
                    .state
                    .pr_create
                    .as_ref()
                    .and_then(|form| form.error.as_deref()),
                Some("Add a pull-request title.")
            );

            runtime.update(|s, _| {
                if let Some(form) = s.pr_create.as_mut() {
                    form.title = rune::TextEdit::new("Warm the catalog page cache");
                    form.busy = true;
                }
            });
            settle(&mut runtime);
            assert!(disabled(&runtime, "pr-create-submit"), "{size:?}");
            assert!(disabled(&runtime, "pr-create-cancel"), "{size:?}");
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(runtime.state.pr_create.is_some(), "busy forms stay open");
            runtime.update(|s, _| {
                if let Some(form) = s.pr_create.as_mut() {
                    form.busy = false;
                }
            });
            settle(&mut runtime);
            click(&mut runtime, "pr-create-cancel");
            settle(&mut runtime);
            assert!(runtime.state.pr_create.is_none(), "{size:?}");
            assert!(runtime.find("pr-create-modal").is_none(), "{size:?}");
            assert!(runtime.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn every_scene_renders() {
        for (name, scene) in [
            ("dashboard", fixtures::dashboard as fn(&mut State)),
            ("setup-welcome", fixtures::setup_welcome),
            (
                "setup-welcome-configured",
                fixtures::setup_welcome_configured,
            ),
            ("setup-tips", fixtures::setup_tips),
            ("sidebar-collapsed", fixtures::sidebar_collapsed),
            ("repositories", fixtures::repositories),
            ("sidebar-reordered", fixtures::sidebar_reordered),
            ("repository-files", fixtures::repository_files),
            ("repository-image", fixtures::repository_image),
            ("repository-code-search", fixtures::repository_code_search),
            ("repository-commits", fixtures::repository_commits),
            ("repository-branches", fixtures::repository_branches),
            ("repository-prs", fixtures::repository_prs),
            ("pr-create", fixtures::pr_create),
            ("repository-prs-detail", fixtures::repository_prs_detail),
            ("repository-prs-history", fixtures::repository_prs_history),
            ("repository-diff", fixtures::repository_diff),
            ("pull-requests", fixtures::pull_requests),
            ("pull-requests-inbox", fixtures::pull_requests_inbox),
            ("pull-requests-history", fixtures::pull_requests_history),
            ("pull-requests-review", fixtures::pull_requests_review),
            ("pr-activity", fixtures::pr_activity),
            ("pipelines", fixtures::pipelines),
            ("pipelines-live", fixtures::pipelines_live),
            ("pipelines-overview", fixtures::pipelines_overview),
            ("pipelines-detail", fixtures::pipelines_detail),
            ("pipelines-folders", fixtures::pipelines_folders),
            ("releases", fixtures::releases),
            ("releases-detail", fixtures::releases_detail),
            ("releases-detail-jira", fixtures::releases_detail_jira),
            ("releases-empty", fixtures::releases_empty),
            ("releases-error", fixtures::releases_error),
            ("releases-light", fixtures::releases_light),
            ("releases-list-light", fixtures::releases_list_light),
            (
                "settings-release-tracker",
                fixtures::settings_release_tracker,
            ),
            ("trigger", fixtures::trigger),
            ("onboarding", fixtures::onboarding),
            ("onboarding-checking", fixtures::onboarding_checking),
            ("onboarding-organization", fixtures::onboarding_organization),
            ("onboarding-cli-missing", fixtures::onboarding_cli_missing),
            ("onboarding-pat", fixtures::onboarding_pat),
            ("onboarding-projects", fixtures::onboarding_projects),
            ("onboarding-repositories", fixtures::onboarding_repositories),
            ("org-form", fixtures::org_form),
            ("remove-org", fixtures::remove_org),
            ("settings", fixtures::settings),
            ("settings-connections", fixtures::settings_connections),
            (
                "settings-connections-pat",
                fixtures::settings_connections_pat,
            ),
            ("settings-releases", fixtures::settings_releases),
            ("settings-storage", fixtures::settings_storage),
            ("settings-about", fixtures::settings_about),
            ("update-prompt", fixtures::update_prompt),
            ("update-ready", fixtures::update_ready),
            ("settings-search", fixtures::settings_search),
            ("settings-search-empty", fixtures::settings_search_empty),
            ("settings-links", fixtures::settings_links),
            ("settings-links-confirm", fixtures::settings_links_confirm),
            ("settings-links-enabled", fixtures::settings_links_enabled),
            ("diff-viewer", fixtures::diff_viewer),
            ("diff-viewer-image", fixtures::diff_viewer_image),
            ("diff-viewer-light", fixtures::diff_viewer_light),
            ("diff-viewer-files", fixtures::diff_viewer_files),
            ("diff-viewer-file", fixtures::diff_viewer_file),
            ("diff-viewer-split", fixtures::diff_viewer_split),
            ("diff-viewer-all-viewed", fixtures::diff_viewer_all_viewed),
            ("diff-viewer-hide-viewed", fixtures::diff_viewer_hide_viewed),
            ("diff-viewer-comments", fixtures::diff_viewer_comments),
            (
                "diff-viewer-comments-light",
                fixtures::diff_viewer_comments_light,
            ),
            ("jira-prs", fixtures::jira_prs),
            ("jira-linked", fixtures::jira_linked),
            ("jira-link", fixtures::jira_link),
            ("jira-create", fixtures::jira_create),
            ("pr-detail", fixtures::pr_detail),
            ("pr-actions-menu", fixtures::pr_actions_menu),
            ("pr-detail-light", fixtures::pr_detail_light),
            (
                "pr-detail-queue-collapsed",
                fixtures::pr_detail_queue_collapsed,
            ),
            ("pr-merge", fixtures::pr_merge),
            ("pr-commits-tab", fixtures::pr_commits_tab),
            ("pr-updates-tab", fixtures::pr_updates_tab),
            ("empty", fixtures::empty),
            ("error", fixtures::error),
            ("light", fixtures::light),
            ("shortcuts", fixtures::shortcuts),
            ("palette", fixtures::palette),
            ("palette-light", fixtures::palette_light),
            ("palette-empty", fixtures::palette_empty),
            ("ado-link", fixtures::ado_link),
            ("ado-link-error", fixtures::ado_link_error),
            ("ado-link-loading", fixtures::ado_link_loading),
            ("ado-link-light", fixtures::ado_link_light),
            ("loading", fixtures::loading),
        ] {
            let runtime = render(scene);
            assert!(
                runtime.find("search").is_some()
                    || runtime.find("diff-file-search").is_some()
                    || runtime.find("repo-readme").is_some()
                    || runtime.find("repo-explorer").is_some()
                    || runtime.find("repo-commits").is_some()
                    || runtime.find("repo-branches").is_some()
                    || runtime.find("pr-shell-header").is_some()
                    || runtime.find("screen-run").is_some()
                    || runtime.find("settings-search").is_some()
                    || runtime.find("org-input").is_some()
                    || runtime.find("setup").is_some(),
                "scene {name} should render its shell"
            );
        }
    }

    #[test]
    fn nav_and_pr_selection_work() {
        let mut runtime = render(fixtures::dashboard);
        let (x, y) = runtime.find("nav-Pull requests").expect("nav item");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::PullRequests);

        let key = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .next()
            .map(|pr| format!("pr-{}-{}-{}", pr.org_url, pr.project, pr.id))
            .expect("fixture PR");
        let (x, y) = runtime.find(&key).expect("PR row");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.selected_pr.is_some());
    }

    #[test]
    fn dashboard_renders_only_the_three_sections_at_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::dashboard, size);
            for key in [
                "screen-dashboard",
                "dashboard-active-releases",
                "dashboard-favourites",
                "dashboard-my-prs",
                "dashboard-release-2.10.0",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} should render at {size:?}"
                );
            }
            let favourite = runtime.state.dashboard_favourites()[0];
            let favourite_key = format!("dashboard-favourite-{}", favourite.key());
            assert!(
                runtime.find(&favourite_key).is_some(),
                "a favourite row should render at {size:?}"
            );
            let my_pr = runtime.state.dashboard_my_pull_requests()[0];
            let my_pr_key = format!("dashboard-my-pr-{}", my_pr.key());
            assert!(
                runtime.find(&my_pr_key).is_some(),
                "my pull request row should render at {size:?}"
            );

            for old in [
                "dashboard-repo-filter",
                "dashboard-changes",
                "dashboard-projects",
                "dashboard-attention",
                "dashboard-attention-project",
                "dashboard-running",
                "dashboard-running-project",
                "dashboard-recent",
                "dashboard-rc-releases",
                "dashboard-rc-2.10.0",
                "dashboard-side",
            ] {
                assert!(
                    runtime.find(old).is_none(),
                    "{old} belonged to the old dashboard and must be gone at {size:?}"
                );
            }
        }
    }

    #[test]
    fn dashboard_active_releases_render_every_state_and_navigate() {
        let mut runtime = render(fixtures::dashboard);
        assert!(runtime.find("dashboard-active-releases").is_some());
        assert!(
            runtime.find("dashboard-release-2.10.0").is_some(),
            "a candidate newer than the latest stable release is active"
        );
        assert!(
            runtime.find("dashboard-release-2.9.0").is_none(),
            "a stable release is not an active release row"
        );

        click(&mut runtime, "dashboard-release-2.10.0");
        assert_eq!(runtime.state.screen, Screen::Releases);
        assert_eq!(runtime.state.selected_release.as_deref(), Some("2.10.0"));
        assert!(runtime.find("screen-release-detail").is_some());

        let mut loading = render(fixtures::dashboard);
        loading.update(|state, _| {
            state.releases.releases.clear();
            state.releases.jira_references.clear();
            state.releases.loading = true;
            state.releases.error = None;
        });
        loading.frame(1.0 / 60.0);
        assert!(loading.find("dashboard-releases-loading").is_some());
        assert!(loading.find("dashboard-releases-empty").is_none());

        let mut empty = render(fixtures::dashboard);
        empty.update(|state, _| {
            state.releases.releases.clear();
            state.releases.jira_references.clear();
            state.releases.loading = false;
            state.releases.error = None;
        });
        empty.frame(1.0 / 60.0);
        assert!(empty.find("dashboard-releases-empty").is_some());
        assert!(empty.find("dashboard-releases-open").is_some());
        assert!(empty.find("dashboard-releases-error").is_none());

        let mut error = render(fixtures::dashboard);
        error.update(|state, _| {
            state.releases.releases.clear();
            state.releases.loading = false;
            state.releases.error = Some("ReleaseTracker is offline".into());
        });
        error.frame(1.0 / 60.0);
        assert!(error.find("dashboard-releases-error").is_some());
        assert!(error.find("dashboard-releases-retry").is_some());
        assert!(error.find("dashboard-releases-empty").is_none());
    }

    #[test]
    fn dashboard_favourites_show_repos_and_pipelines_and_respect_selection() {
        let mut runtime = render(fixtures::dashboard);
        let favourites: Vec<_> = runtime
            .state
            .dashboard_favourites()
            .into_iter()
            .cloned()
            .collect();
        assert_eq!(favourites.len(), 4, "fixture favourites");
        for favourite in &favourites {
            assert!(
                runtime
                    .find(&format!("dashboard-favourite-{}", favourite.key()))
                    .is_some(),
                "favourite {} should render",
                favourite.name
            );
        }

        let repo = favourites
            .iter()
            .find(|favourite| favourite.kind == "repo")
            .expect("repo favourite");
        click(&mut runtime, &format!("dashboard-favourite-{}", repo.key()));
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(
            runtime.state.selected_repo.as_deref(),
            Some(format!("{}|{}|{}", repo.org_url, repo.project, repo.item_id).as_str())
        );

        runtime.update(|state, _| state.set_screen(Screen::Dashboard));
        runtime.frame(1.0 / 60.0);
        let pipeline = favourites
            .iter()
            .find(|favourite| favourite.kind == "pipeline")
            .expect("pipeline favourite");
        click(
            &mut runtime,
            &format!("dashboard-favourite-{}", pipeline.key()),
        );
        assert_eq!(runtime.state.screen, Screen::Pipelines);
        assert_eq!(
            runtime.state.selected_pipeline.as_deref(),
            Some(
                format!(
                    "{}|{}|{}",
                    pipeline.org_url, pipeline.project, pipeline.item_id
                )
                .as_str()
            )
        );

        runtime.update(|state, _| state.set_screen(Screen::Dashboard));
        let mobile = project_key(&runtime.state, "Mobile");
        runtime.update(|state, _| {
            state.selected.remove(&mobile);
        });
        runtime.frame(1.0 / 60.0);
        assert!(
            favourites
                .iter()
                .filter(|favourite| favourite.project == "Mobile")
                .all(|favourite| runtime
                    .find(&format!("dashboard-favourite-{}", favourite.key()))
                    .is_none()),
            "favourites from deselected projects are hidden"
        );

        let catalog = runtime
            .state
            .favorites
            .iter()
            .find(|favourite| favourite.kind == "repo" && favourite.name == "Catalog")
            .cloned()
            .expect("Catalog favourite");
        runtime.update(|state, _| {
            state.set_repo_synced(
                &catalog.org_url,
                &catalog.project,
                &catalog.name,
                false,
                &["Catalog".into()],
            );
        });
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime
                .find(&format!("dashboard-favourite-{}", catalog.key()))
                .is_none(),
            "repositories excluded from sync never render as favourites"
        );
        assert!(
            runtime
                .find(&format!("dashboard-favourite-{}", pipeline.key()))
                .is_some(),
            "a pipeline favourite remains available while its repository is unsynced"
        );

        let mut empty = render(fixtures::dashboard);
        empty.update(|state, _| state.favorites.clear());
        empty.frame(1.0 / 60.0);
        assert!(empty.find("dashboard-favourites-empty").is_some());
        assert!(empty.find("dashboard-favourites-loading").is_none());

        let mut loading = render(fixtures::dashboard);
        loading.update(|state, _| {
            state.snapshots.clear();
            state.sync.in_flight = 1;
        });
        loading.frame(1.0 / 60.0);
        assert!(loading.find("dashboard-favourites-loading").is_some());
        assert!(loading.find("dashboard-favourites-empty").is_none());
    }

    #[test]
    fn sidebar_pipeline_favourite_opens_its_definition_with_focus() {
        let mut runtime = render_sized(fixtures::dashboard, (1360.0, 1_400.0));
        click(&mut runtime, "sidebar-filter-pinned");
        let favourite = runtime
            .state
            .favorites
            .iter()
            .find(|favourite| favourite.kind == "pipeline")
            .cloned()
            .expect("pipeline favourite");
        let favourite_key = format!("sidebar-favourite-{}", favourite.key());
        assert!(
            runtime.find(&favourite_key).is_some(),
            "the pinned pipeline should render under the Pinned facet"
        );

        click(&mut runtime, &favourite_key);
        for _ in 0..4 {
            runtime.frame(1.0 / 60.0);
        }

        let pipeline_key = format!(
            "{}|{}|{}",
            favourite.org_url, favourite.project, favourite.item_id
        );
        assert_eq!(runtime.state.screen, Screen::Pipelines);
        assert_eq!(
            runtime.state.selected_pipeline.as_deref(),
            Some(pipeline_key.as_str())
        );
        assert!(runtime.state.pipeline_detail_open);
        assert!(runtime.find("pipeline-detail").is_some());
        assert_eq!(
            runtime.presented_focus_key(),
            Some("pipeline-run"),
            "focus moves to the definition's Run action, not a run detail"
        );
    }

    #[test]
    fn dashboard_my_pull_requests_only_show_mine_sorted_and_filtered() {
        let mut runtime = render(fixtures::dashboard);
        let mine: Vec<_> = runtime
            .state
            .dashboard_my_pull_requests()
            .into_iter()
            .cloned()
            .collect();
        assert_eq!(mine.len(), 1, "only Alex's GatewayApi PR is open");
        let mine_key = format!("dashboard-my-pr-{}", mine[0].key());
        assert!(runtime.find(&mine_key).is_some());

        let me = runtime.state.env.user.as_ref();
        let other = runtime
            .state
            .all_open_prs()
            .into_iter()
            .find(|pr| !pr.is_mine(me))
            .cloned()
            .expect("fixture non-mine PR");
        assert!(
            runtime
                .find(&format!("dashboard-my-pr-{}", other.key()))
                .is_none(),
            "pull requests authored by other users are not on the dashboard"
        );

        let first = mine[0].clone();
        runtime.update(|state, _| {
            let mut newer = first.clone();
            newer.id = 99_991;
            newer.title = "test: a newer update".into();
            newer.updated = crate::model::now_iso();
            state
                .snapshots
                .get_mut(&crate::model::Snapshot::key(&newer.org_url, &newer.project))
                .expect("snapshot")
                .prs_open
                .push(newer);
        });
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let ordered: Vec<_> = runtime
            .state
            .dashboard_my_pull_requests()
            .into_iter()
            .map(|pr| format!("dashboard-my-pr-{}", pr.key()))
            .collect();
        assert_eq!(ordered.len(), 2);
        assert!(
            ordered[0].contains("99_991") || ordered[0].contains("99991"),
            "the newest update sorts first: {ordered:?}"
        );
        let newest = runtime.find(&ordered[0]).expect("newest row").1;
        let older = runtime.find(&ordered[1]).expect("older row").1;
        assert!(newest < older, "rows follow the newest-updated order");

        let mut empty = render(fixtures::dashboard);
        empty.update(|state, _| {
            for snapshot in state.snapshots.values_mut() {
                snapshot.prs_open.clear();
            }
        });
        empty.frame(1.0 / 60.0);
        assert!(empty.find("dashboard-my-prs-empty").is_some());
        assert!(empty.find("dashboard-my-prs-no-user").is_none());

        let mut no_user = render(fixtures::dashboard);
        no_user.update(|state, _| state.env.user = None);
        no_user.frame(1.0 / 60.0);
        assert!(no_user.find("dashboard-my-prs-no-user").is_some());
        assert!(no_user.find("dashboard-my-prs-loading").is_none());

        let mut loading = render(fixtures::dashboard);
        loading.update(|state, _| {
            state.snapshots.clear();
            state.sync.in_flight = 1;
        });
        loading.frame(1.0 / 60.0);
        assert!(loading.find("dashboard-my-prs-loading").is_some());

        let mut unsynced = render(fixtures::dashboard);
        unsynced.update(|state, _| {
            state.set_repo_synced(
                &first.org_url,
                &first.project,
                &first.repo,
                false,
                std::slice::from_ref(&first.repo),
            );
        });
        unsynced.frame(1.0 / 60.0);
        assert!(
            unsynced.find(&mine_key).is_none(),
            "pull requests from repositories excluded from sync are hidden"
        );
    }

    #[test]
    fn dashboard_my_pr_opens_repository_pr_detail_at_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::dashboard, size);
            let pr = runtime.state.dashboard_my_pull_requests()[0].clone();
            let repo = runtime
                .state
                .repo_for_pr(&pr)
                .cloned()
                .expect("cached repository for my PR");
            let repo_key = repo.key();
            let pr_key = pr.key();
            let row = format!("dashboard-my-pr-{pr_key}");

            // An open PR must remain visible even when the repository queue was left on Merged.
            runtime.update(|state, _| state.repo_pr_filter = state::RepoPrFilter::Merged);
            runtime.frame(1.0 / 60.0);

            click(&mut runtime, &row);
            assert_eq!(
                runtime.state.screen,
                Screen::Repositories,
                "a dashboard PR opens the repository workspace at {size:?}"
            );
            assert_eq!(
                runtime.state.scope_org.as_deref(),
                Some(pr.org_url.as_str()),
                "the repository's organization is selected at {size:?}"
            );
            assert_eq!(
                runtime.state.scope_project.as_deref(),
                Some(pr.project.as_str()),
                "the repository's project is selected at {size:?}"
            );
            assert_eq!(
                runtime.state.selected_repo.as_deref(),
                Some(repo_key.as_str()),
                "the repository is selected at {size:?}"
            );
            assert_eq!(
                runtime.state.repo_mode,
                state::RepoMode::PullRequests,
                "the repository pull-request mode is active at {size:?}"
            );
            assert_eq!(
                runtime.state.selected_pr.as_deref(),
                Some(pr_key.as_str()),
                "the pull request is selected at {size:?}"
            );
            assert_eq!(
                runtime.state.repo_pr_filter,
                state::RepoPrFilter::All,
                "the queue is widened so the open row stays visible at {size:?}"
            );
            for key in ["pr-detail", "pr-tabs"] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} should be visible in the repository PR detail at {size:?}"
                );
            }
            assert!(
                runtime.find("repo-detail-tabs").is_none(),
                "the removed repository tab row never returns while a PR is open at {size:?}"
            );
            assert!(
                runtime.find("repo-mode-switch").is_none(),
                "the PR shell replaces the repository mode switch at {size:?}"
            );
            assert!(
                runtime.find("repo-pr-back-to-list").is_none()
                    && runtime.find("repo-pr-queue-toggle").is_none(),
                "the topbar no longer carries PR queue controls at {size:?}"
            );
            if size.0 <= 1040.0 {
                assert!(
                    runtime.find("repo-pr-queue-rail").is_some(),
                    "the compact PR detail keeps a left-edge queue rail at {size:?}"
                );
                assert!(runtime.find("repo-pr-list").is_none(), "{size:?}");
            } else {
                assert!(
                    runtime.find("repo-pr-list").is_some(),
                    "the wide PR detail starts with the queue visible at {size:?}"
                );
                assert!(
                    runtime.find("repo-pr-queue-rail").is_none(),
                    "the rail only appears when the queue is closed at {size:?}"
                );
            }

            runtime.key(command_key('['));
            for _ in 0..3 {
                runtime.frame(1.0 / 60.0);
            }
            assert_eq!(
                runtime.state.screen,
                Screen::Dashboard,
                "Back returns to the dashboard at {size:?}"
            );
            assert!(
                runtime.find("screen-dashboard").is_some(),
                "the dashboard is visible after Back at {size:?}"
            );
        }
    }

    #[test]
    fn dashboard_my_pr_without_a_cached_repository_does_not_navigate() {
        let mut runtime = render(fixtures::dashboard);
        let pr = runtime.state.dashboard_my_pull_requests()[0].clone();
        let repo = runtime
            .state
            .repo_for_pr(&pr)
            .cloned()
            .expect("cached repository for my PR");
        let row = format!("dashboard-my-pr-{}", pr.key());

        runtime.update(|state, _| {
            state
                .snapshots
                .get_mut(&crate::model::Snapshot::key(&pr.org_url, &pr.project))
                .expect("fixture snapshot")
                .repos
                .retain(|candidate| candidate.key() != repo.key());
        });
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.find(&row).is_some(),
            "the stale row stays visible without a cached repository"
        );

        click(&mut runtime, &row);
        assert_eq!(
            runtime.state.screen,
            Screen::Dashboard,
            "an unresolved dashboard PR must not fall back to the global inbox"
        );
        assert!(runtime.state.selected_repo.is_none());
        assert!(runtime.state.selected_pr.is_none());
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert!(runtime.find("screen-dashboard").is_some());
    }

    #[test]
    fn dashboard_swaps_columns_and_stacks_pull_requests_first() {
        let wide = render_sized(fixtures::dashboard, (1360.0, 860.0));
        let wide_my = wide.presented("dashboard-my-prs").expect("my PRs").0;
        let wide_favourites = wide
            .presented("dashboard-favourites")
            .expect("favourites")
            .0;
        assert!(
            wide_my[0] < wide_favourites[0],
            "My pull requests is the left column at 1360x860"
        );
        assert!(
            (wide_my[1] - wide_favourites[1]).abs() < 1.0,
            "the wide columns start on the same row"
        );
        assert!(
            wide_my[2] > wide_favourites[2],
            "My pull requests keeps the wider left column"
        );

        let compact = render_sized(fixtures::dashboard, (1040.0, 680.0));
        let compact_my = compact.presented("dashboard-my-prs").expect("my PRs").0;
        let compact_favourites = compact
            .presented("dashboard-favourites")
            .expect("favourites")
            .0;
        assert!(
            compact_my[1] < compact_favourites[1],
            "My pull requests stacks above Favourites at 1040x680"
        );
        assert!(
            (compact_my[0] - compact_favourites[0]).abs() < 1.0,
            "compact cards share the content column"
        );
    }

    #[test]
    fn dashboard_shows_ten_my_pull_requests_and_a_view_all_link() {
        let mut runtime = render(fixtures::dashboard);
        let base = runtime.state.dashboard_my_pull_requests()[0].clone();
        let mut added = Vec::new();
        for index in 0..12_i64 {
            let mut pr = base.clone();
            pr.id = 200_000 + index;
            pr.title = format!("test: dashboard PR {index:02}");
            added.push(pr);
        }
        let snapshot_key = crate::model::Snapshot::key(&base.org_url, &base.project);
        runtime.update(|state, _| {
            state
                .snapshots
                .get_mut(&snapshot_key)
                .expect("snapshot")
                .prs_open
                .extend(added.iter().cloned());
        });
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }

        let mine: Vec<_> = runtime
            .state
            .dashboard_my_pull_requests()
            .into_iter()
            .cloned()
            .collect();
        assert!(mine.len() >= 11, "fixture needs more than one page");
        for pr in mine.iter().take(state::DASHBOARD_PR_LIMIT) {
            assert!(
                runtime
                    .find(&format!("dashboard-my-pr-{}", pr.key()))
                    .is_some(),
                "the first page renders {}",
                pr.id
            );
        }
        assert!(
            runtime
                .find(&format!(
                    "dashboard-my-pr-{}",
                    mine[state::DASHBOARD_PR_LIMIT].key()
                ))
                .is_none(),
            "rows past the first page stay behind View all"
        );
        assert!(runtime.find("dashboard-my-prs-view-all").is_some());

        // The checks map follows the same first page, even though the fixture has more PRs.
        runtime.update(|state, tx| {
            state.dashboard_checks.clear();
            state.refresh_tx = None;
            state.env_probe_started = true;
            state.next_auto_refresh = Some(1_000_000.0);
            state.next_release_refresh = Some(1_000_000.0);
            state.poll(10.0, tx);
        });
        assert_eq!(
            runtime.state.dashboard_checks.len(),
            state::DASHBOARD_PR_LIMIT,
            "hydration is bounded to the visible first page"
        );
        for pr in mine.iter().take(state::DASHBOARD_PR_LIMIT) {
            assert!(
                runtime.state.dashboard_checks.contains_key(&pr.key()),
                "top-row check hydrated for {}",
                pr.id
            );
        }
        assert!(
            !runtime
                .state
                .dashboard_checks
                .contains_key(&mine[state::DASHBOARD_PR_LIMIT].key()),
            "off-page PRs are not hydrated"
        );
    }

    #[test]
    fn dashboard_my_pr_merge_status_badges() {
        let mut runtime = render(fixtures::dashboard);
        let base = runtime.state.dashboard_my_pull_requests()[0].clone();
        let cases = [
            ("succeeded", "Mergeable"),
            ("conflicts", "Conflicts"),
            ("rejectedByPolicy", "Blocked by policy"),
            ("notSet", "Merge status pending"),
        ];
        let mut rows = Vec::new();
        for (index, (status, label)) in cases.iter().enumerate() {
            let mut pr = base.clone();
            pr.id = 210_000 + index as i64;
            pr.title = format!("test: merge {label}");
            pr.merge_status = (*status).into();
            pr.draft = false;
            rows.push((pr, *label));
        }
        let snapshot_key = crate::model::Snapshot::key(&base.org_url, &base.project);
        runtime.update(|state, _| {
            state
                .snapshots
                .get_mut(&snapshot_key)
                .expect("snapshot")
                .prs_open
                .extend(rows.iter().map(|(pr, _)| pr.clone()));
        });
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }

        for (pr, label) in &rows {
            let key = format!("dashboard-my-pr-merge-{}", pr.key());
            assert!(
                text_in_keyed_row(&runtime, label, &key),
                "{label} should render in the merge badge for {}",
                pr.id
            );
        }
    }

    #[test]
    fn dashboard_my_pr_build_check_states() {
        let mut runtime = render(fixtures::dashboard);
        let pr = runtime.state.dashboard_my_pull_requests()[0].clone();
        let key = format!("dashboard-my-pr-checks-{}", pr.key());
        let policy = |status: &str| crate::model::Policy {
            name: "Gateway API build".into(),
            kind: "Build".into(),
            status: status.into(),
            blocking: true,
            detail: String::new(),
            ..crate::model::Policy::default()
        };
        let set = |runtime: &mut Runtime<State>, checks: state::DashboardChecks| {
            runtime.update(|state, _| {
                state.dashboard_checks.insert(pr.key(), checks.clone());
            });
            runtime.frame(1.0 / 60.0);
        };

        set(
            &mut runtime,
            state::DashboardChecks {
                loading: true,
                ..Default::default()
            },
        );
        assert!(
            text_in_keyed_row(&runtime, "Checks loading", &key),
            "loading checks keep the row and show a loading badge"
        );
        set(
            &mut runtime,
            state::DashboardChecks {
                policies: vec![policy("approved")],
                ..Default::default()
            },
        );
        assert!(
            text_in_keyed_row(&runtime, "Build passed", &key),
            "approved build policies read as passed"
        );
        set(
            &mut runtime,
            state::DashboardChecks {
                policies: vec![policy("running")],
                ..Default::default()
            },
        );
        assert!(text_in_keyed_row(&runtime, "Build running", &key));
        set(
            &mut runtime,
            state::DashboardChecks {
                policies: vec![policy("rejected")],
                ..Default::default()
            },
        );
        assert!(text_in_keyed_row(&runtime, "Build failed", &key));
        set(
            &mut runtime,
            state::DashboardChecks {
                policies: vec![crate::model::Policy {
                    name: "Required reviewer".into(),
                    kind: "Required".into(),
                    status: "approved".into(),
                    blocking: true,
                    detail: String::new(),
                    ..crate::model::Policy::default()
                }],
                ..Default::default()
            },
        );
        assert!(
            text_in_keyed_row(&runtime, "No build checks", &key),
            "non-build policies do not pretend to be a build"
        );
        set(
            &mut runtime,
            state::DashboardChecks {
                error: Some("Azure DevOps is offline".into()),
                ..Default::default()
            },
        );
        assert!(
            text_in_keyed_row(&runtime, "Checks unavailable", &key),
            "an unavailable check is explicit and does not break the row"
        );
    }

    #[test]
    fn dashboard_render_does_not_hydrate_checks() {
        let mut runtime = render(fixtures::dashboard);
        let pr = runtime.state.dashboard_my_pull_requests()[0].clone();
        let key = format!("dashboard-my-pr-checks-{}", pr.key());
        runtime.update(|state, _| state.dashboard_checks.clear());
        runtime.frame(1.0 / 60.0);

        assert!(runtime.state.dashboard_checks.is_empty());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "rendering must not start build-check work"
        );
        assert!(
            text_in_keyed_row(&runtime, "Checks loading", &key),
            "the row still renders with a safe loading state"
        );
    }

    #[test]
    fn dashboard_poll_hydrates_checks_from_fresh_cache() {
        let mut runtime = render(fixtures::dashboard);
        let pr = runtime.state.dashboard_my_pull_requests()[0].clone();
        let checks_key = format!("dashboard-my-pr-checks-{}", pr.key());
        let cache_key = format!("policies|{}|{}|{}", pr.org_url, pr.project, pr.id);
        let payload = serde_json::json!({
            "fetched_at": crate::model::now_iso(),
            "policies": [{
                "name": "Gateway API build",
                "kind": "Build",
                "status": "approved",
                "blocking": true,
                "detail": ""
            }]
        })
        .to_string();

        runtime.update(|state, _| {
            state.dashboard_checks.clear();
            state
                .db
                .cache_put(&cache_key, &payload)
                .expect("policy cache");
            state.refresh_tx = None;
            state.env_probe_started = true;
            state.next_auto_refresh = Some(1_000_000.0);
            state.next_release_refresh = Some(1_000_000.0);
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.dashboard_checks.is_empty());
        assert!(text_in_keyed_row(&runtime, "Checks loading", &checks_key));

        runtime.update(|state, tx| {
            state.poll(10.0, tx);
        });
        runtime.frame(1.0 / 60.0);

        let checks = runtime
            .state
            .dashboard_checks
            .get(&pr.key())
            .expect("checks hydrated during poll");
        assert!(!checks.loading);
        assert!(checks.error.is_none());
        assert_eq!(checks.policies.len(), 1);
        assert!(
            checks.refresh_at.is_some_and(|at| at > 10.0),
            "the cache TTL arms the next refresh instead of polling every frame"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a fresh policy cache must not start a network request"
        );
        assert!(text_in_keyed_row(&runtime, "Build passed", &checks_key));
    }

    #[test]
    fn dashboard_poll_marks_checks_unavailable_without_a_backend() {
        let mut runtime = render(fixtures::dashboard);
        let pr = runtime.state.dashboard_my_pull_requests()[0].clone();
        let checks_key = format!("dashboard-my-pr-checks-{}", pr.key());
        runtime.update(|state, _| {
            state.dashboard_checks.clear();
            state.backend = None;
            state.refresh_tx = None;
            state.env_probe_started = true;
            state.next_auto_refresh = Some(1_000_000.0);
            state.next_release_refresh = Some(1_000_000.0);
        });
        runtime.update(|state, tx| {
            state.poll(10.0, tx);
        });
        runtime.frame(1.0 / 60.0);

        let checks = runtime
            .state
            .dashboard_checks
            .get(&pr.key())
            .expect("checks entry");
        assert!(!checks.loading);
        assert!(
            checks.error.is_some(),
            "a missing provider is surfaced as unavailable checks"
        );
        assert!(
            checks.refresh_at.is_some_and(|at| at > 10.0),
            "unavailable checks retry later instead of every frame"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "without a provider no request is attempted"
        );
        assert!(text_in_keyed_row(
            &runtime,
            "Checks unavailable",
            &checks_key
        ));
    }

    #[test]
    fn dashboard_search_filters_the_three_sections() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, _| {
            state.search = rune::TextEdit::new("gateway");
        });
        runtime.frame(1.0 / 60.0);

        assert!(
            runtime.find("dashboard-release-2.10.0").is_none(),
            "the release section applies the page filter independently"
        );
        assert!(runtime.find("dashboard-releases-no-match").is_some());
        assert!(runtime.find("dashboard-favourites-no-match").is_some());
        let mine = runtime.state.dashboard_my_pull_requests()[0];
        assert!(
            runtime
                .find(&format!("dashboard-my-pr-{}", mine.key()))
                .is_some(),
            "the pull request section keeps matching rows"
        );

        runtime.update(|state, _| {
            state.search = rune::TextEdit::new("catalog");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("dashboard-release-2.10.0").is_some());
        assert!(
            runtime
                .state
                .dashboard_favourites()
                .iter()
                .any(|favourite| runtime
                    .find(&format!("dashboard-favourite-{}", favourite.key()))
                    .is_some()),
            "the favourites section keeps matching rows"
        );
        assert!(runtime.find("dashboard-my-prs-no-match").is_some());

        runtime.update(|state, _| {
            state.search = rune::TextEdit::new("no such dashboard item");
        });
        runtime.frame(1.0 / 60.0);
        for key in [
            "dashboard-releases-no-match",
            "dashboard-favourites-no-match",
            "dashboard-my-prs-no-match",
        ] {
            assert!(runtime.find(key).is_some(), "{key} should render");
        }
    }

    #[test]
    fn dashboard_render_only_reads_cached_release_data() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, _| {
            state.releases.releases.clear();
            state.releases.loading = false;
            state.releases.error = None;
            state.next_release_refresh = None;
        });
        runtime.frame(1.0 / 60.0);

        assert!(runtime.state.releases.releases.is_empty());
        assert!(!runtime.state.releases.loading);
        assert!(
            runtime.state.next_release_refresh.is_none(),
            "rendering must not arm ReleaseTracker work"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "rendering must not post background work"
        );
        assert_eq!(runtime.state.sync.in_flight, 0);
        assert!(runtime.find("dashboard-releases-empty").is_some());
    }

    #[test]
    fn sidebar_pull_requests_has_no_count_badge() {
        let runtime = render(fixtures::pr_activity);
        assert_eq!(runtime.state.screen, Screen::PullRequests);
        assert_eq!(runtime.state.unread_pr_count(), 5);
        assert!(
            runtime.find("nav-pr-unread-count").is_none(),
            "the Pull requests nav item does not show a count"
        );
        assert!(
            runtime.find("pr-activity-menu").is_none(),
            "individual PR rows must not be nested in the sidebar"
        );
        assert!(runtime.find("pr-activity-view-all").is_none());
        assert!(runtime.find("pr-activity-empty").is_none());
    }

    #[test]
    fn pull_request_rows_show_new_and_updated_badges() {
        let runtime = render(fixtures::pr_activity);
        assert_eq!(runtime.state.screen, Screen::PullRequests);
        let activity = runtime.state.pr_activity();
        let new = activity
            .iter()
            .find(|row| row.kind == state::PrActivityKind::New)
            .expect("fixture New PR");
        let updated = activity
            .iter()
            .find(|row| row.kind == state::PrActivityKind::Updated)
            .expect("fixture Updated PR");
        assert!(
            runtime.find(&new.kind.badge_key(&new.pr)).is_some(),
            "New marker should render on its PR row"
        );
        assert!(
            runtime.find(&updated.kind.badge_key(&updated.pr)).is_some(),
            "Updated marker should render on its PR row"
        );
        assert!(
            runtime.find("pr-unread-summary").is_some(),
            "the list header should summarise unread activity"
        );
        assert_eq!(runtime.state.new_pr_count(), 3);
        assert_eq!(runtime.state.updated_pr_count(), 2);
    }

    #[test]
    fn hide_unread_markers_setting_changes_display_without_marking_read() {
        let mut runtime = render(fixtures::pr_activity);
        let activity = runtime.state.pr_activity();
        let new = activity
            .iter()
            .find(|row| row.kind == state::PrActivityKind::New)
            .expect("fixture New PR");
        assert!(runtime.find(&new.kind.badge_key(&new.pr)).is_some());
        assert!(runtime.find("pr-unread-summary").is_some());

        runtime.update(|state, _| state.set_show_unread_markers(false));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&new.kind.badge_key(&new.pr)).is_none());
        assert!(runtime.find("pr-unread-summary").is_none());
        assert_eq!(
            runtime.state.unread_pr_count(),
            5,
            "hiding markers does not mark anything read"
        );

        runtime.update(|state, _| state.set_show_unread_markers(true));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&new.kind.badge_key(&new.pr)).is_some());
    }

    #[test]
    fn mark_all_read_and_unread_actions_round_trip() {
        let mut runtime = render(fixtures::pull_requests);
        assert_eq!(runtime.state.unread_pr_count(), 9);
        let (x, y) = runtime.find("pr-mark-all-read").expect("mark all read");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.unread_pr_count(), 0);
        assert!(runtime.find("pr-mark-all-unread").is_some());

        let (x, y) = runtime.find("pr-mark-all-unread").expect("mark all unread");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.unread_pr_count(), 9);
        assert!(runtime.find("pr-mark-all-read").is_some());
    }

    #[test]
    fn opening_a_pull_request_clears_its_unread_badge() {
        let mut runtime = render(fixtures::pr_activity);
        let activity = runtime.state.pr_activity();
        let new = activity
            .iter()
            .find(|row| row.kind == state::PrActivityKind::New)
            .expect("fixture New PR");
        let badge_key = new.kind.badge_key(&new.pr);
        assert!(runtime.find(&badge_key).is_some());

        let row_key = format!("pr-{}-{}-{}", new.pr.org_url, new.pr.project, new.pr.id);
        let (x, y) = runtime.find(&row_key).expect("PR row");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);

        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some(new.pr.key().as_str())
        );
        assert_eq!(runtime.state.pr_activity_kind(&new.pr), None);
        assert!(runtime.find(&badge_key).is_none());
        assert_eq!(runtime.state.unread_pr_count(), 4);
    }

    fn alt_arrow(key: rune::Key) -> rune::KeyEvent {
        rune::KeyEvent {
            key,
            mods: rune::Mods {
                alt: true,
                ..rune::Mods::default()
            },
        }
    }

    fn press(runtime: &mut Runtime<State>, ev: rune::KeyEvent) {
        runtime.key(ev);
        runtime.frame(1.0 / 60.0);
    }

    fn type_text(runtime: &mut Runtime<State>, text: &str) {
        for ch in text.chars() {
            press(runtime, plain_key(rune::Key::Text(ch.to_string())));
        }
    }

    fn click(runtime: &mut Runtime<State>, key: &str) {
        let (x, y) = runtime.find(key).unwrap_or_else(|| panic!("{key}"));
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
    }

    /// Move the pointer over a keyed element and let Rune's hover reveal settle.
    fn hover(runtime: &mut Runtime<State>, key: &str) {
        let (x, y) = runtime.find(key).unwrap_or_else(|| panic!("{key}"));
        runtime.pointer_move(x, y);
        settle(runtime);
    }

    /// The queue rail can be taller than the viewport when Overview comments expand. Click its
    /// visible top rather than the geometric centre.
    fn click_rail(runtime: &mut Runtime<State>, key: &str) {
        let rect = keyed_rect(runtime, key);
        let x = rect[0] + rect[2] / 2.0;
        let y = rect[1] + 10.0;
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
    }

    /// Advance enough frames for Rune's fill/hover transitions to settle before inspecting colors.
    fn settle(runtime: &mut Runtime<State>) {
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }

    fn visible_keys(state: &State) -> Vec<String> {
        ui::prs::visible_prs(state)
            .iter()
            .map(|pr| pr.key())
            .collect()
    }

    fn disabled(runtime: &Runtime<State>, key: &str) -> bool {
        a11y_states(&runtime.accessibility_json(), key)
            .iter()
            .any(|state| state == "disabled")
    }

    fn element_text(runtime: &Runtime<State>, key: &str) -> Option<String> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.text)
    }

    fn element_label(runtime: &Runtime<State>, key: &str) -> Option<String> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .and_then(|element| element.label)
    }

    fn element_role(runtime: &Runtime<State>, key: &str) -> Option<&'static str> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .map(|element| element.role)
    }

    fn element_opacity(runtime: &Runtime<State>, key: &str) -> Option<f32> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .map(|element| element.opacity)
    }

    fn keyed_rect(runtime: &Runtime<State>, key: &str) -> [f32; 4] {
        runtime
            .elements()
            .into_iter()
            .rev()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .map(|element| element.rect)
            .unwrap_or_else(|| panic!("missing keyed element {key}"))
    }

    fn element_info(runtime: &Runtime<State>, key: &str) -> rune::ElementInfo {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
            .unwrap_or_else(|| panic!("missing keyed element {key}"))
    }

    fn keyed_prefix_elements(runtime: &Runtime<State>, prefix: &str) -> Vec<rune::ElementInfo> {
        runtime
            .elements()
            .into_iter()
            .filter(|element| {
                !element.exiting
                    && element
                        .key
                        .as_deref()
                        .is_some_and(|key| key.starts_with(prefix))
            })
            .collect()
    }

    /// Whether any text equal to `text` sits inside the keyed row. This catches a context label
    /// leaking back into a content bar even when the row itself has no text of its own.
    fn text_in_keyed_row(runtime: &Runtime<State>, text: &str, row_key: &str) -> bool {
        let elements = runtime.elements();
        let Some(row) = elements
            .iter()
            .find(|element| element.key.as_deref() == Some(row_key))
        else {
            return false;
        };
        let [x, y, w, h] = row.rect;
        elements.iter().any(|element| {
            if element.text.as_deref() != Some(text) {
                return false;
            }
            let cx = element.rect[0] + element.rect[2] / 2.0;
            let cy = element.rect[1] + element.rect[3] / 2.0;
            cx >= x && cx <= x + w && cy >= y && cy <= y + h
        })
    }

    /// Whether any text equal to `text` sits outside the keyed row. Page-level context must live
    /// only in the topbar; this catches a subtitle left behind in a removed content heading.
    fn text_outside_keyed_row(runtime: &Runtime<State>, text: &str, row_key: &str) -> bool {
        let elements = runtime.elements();
        let Some(row) = elements
            .iter()
            .find(|element| element.key.as_deref() == Some(row_key))
        else {
            return true;
        };
        let [x, y, w, h] = row.rect;
        elements.iter().any(|element| {
            if element.text.as_deref() != Some(text) {
                return false;
            }
            let cx = element.rect[0] + element.rect[2] / 2.0;
            let cy = element.rect[1] + element.rect[3] / 2.0;
            !(cx >= x && cx <= x + w && cy >= y && cy <= y + h)
        })
    }

    /// Assert the topbar identity and that its full context is not repeated in page content.
    fn assert_topbar(runtime: &Runtime<State>, title: &str, context_parts: &[&str]) -> String {
        assert!(
            runtime.find("topbar").is_some(),
            "the shell renders its single topbar"
        );
        assert_eq!(
            element_text(runtime, "topbar-title").as_deref(),
            Some(title),
            "unexpected topbar title"
        );
        let context = element_text(runtime, "topbar-context").expect("topbar context");
        for part in context_parts {
            assert!(
                context.contains(part),
                "topbar context should contain {part:?}: {context}"
            );
        }
        assert!(
            !text_outside_keyed_row(runtime, &context, "topbar"),
            "the page context should not be repeated in content: {context}"
        );
        context
    }

    fn assert_repository_identity_in_topbar(runtime: &Runtime<State>) {
        let repo = runtime
            .state
            .selected_repo_ref()
            .expect("an open repository");
        assert_eq!(
            element_text(runtime, "topbar-title").as_deref(),
            Some(repo.name.as_str()),
            "the topbar title is the repository name"
        );
        let context = element_text(runtime, "topbar-context").expect("topbar context");
        assert!(
            context.contains(&repo.org_name) && context.contains(&repo.project),
            "the breadcrumb keeps organization and project context: {context}"
        );
        assert!(
            runtime.find("repo-detail-tabs").is_none(),
            "the old repository tab row is gone in every mode"
        );
        if runtime.state.selected_pr.is_some() {
            assert!(
                runtime.find("repo-mode-switch").is_none(),
                "the PR shell replaces the repository mode switch"
            );
            assert!(
                runtime.find("repo-pr-back-to-list").is_none()
                    && runtime.find("repo-pr-queue-toggle").is_none(),
                "the topbar no longer carries PR queue navigation or layout controls"
            );
            assert!(
                runtime.find("repo-pr-list").is_some()
                    || runtime.find("repo-pr-queue-rail").is_some(),
                "the queue is either open or has a left-edge rail to reopen it"
            );
        } else {
            assert!(
                runtime.find("repo-mode-switch").is_some(),
                "the topbar carries the Files/Pull requests switch"
            );
        }
    }

    #[test]
    fn repository_mode_shortcuts_work_and_are_navigable() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repositories, size);
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            let ev = command_shift_key('f');
            assert!(
                rune::Chord::parse("mod+shift+f")
                    .expect("chord")
                    .matches(&ev),
                "chord matches the synthetic event"
            );
            press(&mut runtime, ev);
            assert_eq!(
                runtime.state.repo_mode,
                state::RepoMode::Files,
                "⌘⇧F opens Files at {size:?}"
            );
            press(&mut runtime, command_shift_key('p'));
            assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
            // The retired Overview chord is no longer bound and leaves the mode alone.
            press(&mut runtime, command_shift_key('o'));
            assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);

            press(&mut runtime, command_key('['));
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            press(&mut runtime, command_key(']'));
            assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
            press(&mut runtime, command_shift_key('f'));
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        }

        // Typing in the Files search must not swallow Back; the window-level chord wins before
        // the focused field.
        let mut runtime = render_sized(fixtures::repository_files, (1040.0, 680.0));
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        press(&mut runtime, command_shift_key('p'));
        press(&mut runtime, command_shift_key('f'));
        click(&mut runtime, "repo-explorer-search");
        type_text(&mut runtime, "main");
        press(&mut runtime, command_key('['));
        assert_eq!(
            runtime.state.repo_mode,
            state::RepoMode::PullRequests,
            "Back works while the file search field owns focus"
        );

        for mode in state::RepoMode::ALL {
            assert!(
                ui::SHORTCUTS
                    .iter()
                    .any(|(chord, _)| *chord == mode.shortcut()),
                "the shortcut sheet advertises {mode:?}"
            );
        }
        assert!(
            !ui::SHORTCUTS
                .iter()
                .any(|(chord, _)| *chord == "mod+shift+o"),
            "the removed Overview chord is not advertised"
        );
        for view in state::RepoFilesView::ALL {
            assert!(
                ui::SHORTCUTS
                    .iter()
                    .any(|(chord, _)| *chord == view.shortcut()),
                "the shortcut sheet advertises the Files {view:?} sub-view"
            );
        }
    }

    #[test]
    fn alt_arrows_walk_the_global_pull_request_inbox() {
        let mut runtime = render(fixtures::pull_requests);
        runtime.update(|state, _| state.close_pr());
        runtime.frame(0.0);

        let order = visible_keys(&runtime.state);
        assert!(order.len() > 3, "fixture needs a list with ends");
        assert_eq!(runtime.state.selected_pr, None);
        assert_eq!(
            runtime.state.pr_cursor.as_deref(),
            Some(order[0].as_str()),
            "the first row takes the cursor when the list gets focus"
        );

        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[1].as_str()));
        assert_eq!(
            runtime.state.selected_pr, None,
            "moving the cursor does not open the detail"
        );
        let second_pr = ui::prs::visible_prs(&runtime.state)[1].clone();
        let second = pr_row_key(&runtime.state, &second_pr.project, second_pr.id);
        assert_eq!(runtime.presented_focus_key(), Some(second.as_str()));
        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[2].as_str()));
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[1].as_str()));
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[0].as_str()));
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(
            runtime.state.pr_cursor.as_deref(),
            Some(order[0].as_str()),
            "previous clamps at the top"
        );

        // Nothing in the cursor: Up starts at the bottom, and Down clamps there.
        runtime.update(|state, _| state.pr_cursor = None);
        runtime.frame(0.0);
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(
            runtime.state.pr_cursor.as_deref(),
            order.last().map(String::as_str)
        );
        for _ in 0..order.len() + 2 {
            press(&mut runtime, alt_arrow(rune::Key::Down));
        }
        assert_eq!(
            runtime.state.pr_cursor.as_deref(),
            order.last().map(String::as_str),
            "next clamps at the bottom"
        );
    }

    #[test]
    fn global_pr_rows_have_quick_approve_and_policy_aware_completion() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests, size);
            runtime.state.backend = None;
            let pr = runtime
                .state
                .all_open_prs()
                .into_iter()
                .next()
                .cloned()
                .expect("fixture open PR");
            runtime.update(|s, _| s.close_pr());
            runtime.frame(1.0 / 60.0);
            let row_key = pr_row_key(&runtime.state, &pr.project, pr.id);
            let approve_key = format!("pr-row-approve-{}", pr.id);
            let more_key = format!("pr-row-more-{}", pr.id);
            let complete_key = format!("pr-row-complete-{}", pr.id);
            let auto_key = format!("pr-row-auto-complete-{}", pr.id);
            assert!(runtime.find(&row_key).is_some(), "{size:?}");
            assert!(runtime.find(&approve_key).is_some(), "{size:?}");
            assert!(runtime.find(&more_key).is_some(), "{size:?}");
            assert!(
                runtime.find(&auto_key).is_none(),
                "{size:?} row menu items stay closed until the overflow opens"
            );
            assert!(runtime.find(&complete_key).is_none(), "{size:?}");
            assert!(runtime.state.selected_pr.is_none());
            let focus_before = runtime.presented_focus_key().map(str::to_owned);

            hover(&mut runtime, &row_key);
            click(&mut runtime, &approve_key);
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");
            assert_eq!(
                runtime.presented_focus_key().map(str::to_owned),
                focus_before,
                "{size:?}"
            );
            assert!(runtime.state.toast.as_ref().is_some_and(
                |toast| toast.error && toast.text.contains("No Azure DevOps provider")
            ));

            runtime.update(|s, _| s.pr_vote_busy = Some(pr.key()));
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find(&approve_key).is_some(),
                "{size:?} busy spinner"
            );
            hover(&mut runtime, &row_key);
            click(&mut runtime, &approve_key);
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");
            assert_eq!(
                runtime.presented_focus_key().map(str::to_owned),
                focus_before,
                "{size:?} busy approve must not move focus"
            );
            runtime.update(|s, _| s.pr_vote_busy = None);

            runtime.update(|s, _| {
                s.pr_detail = Some(state::PrDetail {
                    key: pr.key(),
                    policies: vec![crate::model::Policy {
                        name: "Required reviewers".into(),
                        kind: "Required reviewers".into(),
                        status: "approved".into(),
                        blocking: true,
                        detail: String::new(),
                        ..crate::model::Policy::default()
                    }],
                    loading: false,
                    error: None,
                });
            });
            runtime.frame(1.0 / 60.0);
            hover(&mut runtime, &row_key);
            click(&mut runtime, &more_key);
            assert!(runtime.find("pr-row-menu-card").is_some(), "{size:?}");
            assert!(runtime.find(&complete_key).is_some(), "{size:?}");
            assert!(runtime.find(&auto_key).is_none(), "{size:?}");
            click(&mut runtime, &complete_key);
            assert!(runtime.state.merge_form.is_some(), "{size:?}");
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");
            assert!(runtime.state.pr_row_menu.is_none(), "{size:?}");
            runtime.update(|s, _| s.cancel_merge());
            runtime.update(|s, _| s.pr_detail = None);
            runtime.frame(1.0 / 60.0);
            hover(&mut runtime, &row_key);
            click(&mut runtime, &more_key);
            click(&mut runtime, &auto_key);
            assert!(runtime.state.pr_action.is_some(), "{size:?}");
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");
            runtime.update(|s, _| s.cancel_pr_action());

            runtime.update(|s, _| {
                if let Some(me) = s.env.user.clone() {
                    for snapshot in s.snapshots.values_mut() {
                        for row in snapshot.prs_open.iter_mut().filter(|row| row.id == pr.id) {
                            for reviewer in &mut row.reviewers {
                                if reviewer.unique_name.eq_ignore_ascii_case(&me.unique_name) {
                                    reviewer.vote = 10;
                                }
                            }
                        }
                    }
                }
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find(&approve_key).is_none(), "{size:?}");
            assert!(runtime.find(&row_key).is_some(), "{size:?}");

            let merged = runtime
                .state
                .all_merged_prs()
                .into_iter()
                .next()
                .cloned()
                .expect("fixture merged PR");
            runtime.update(|s, _| {
                s.pr_view = state::PrView::Merged;
            });
            runtime.frame(1.0 / 60.0);
            let merged_key = pr_row_key(&runtime.state, &merged.project, merged.id);
            assert!(runtime.find(&merged_key).is_some(), "{size:?}");
            for key in [
                format!("pr-row-approve-{}", merged.id),
                format!("pr-row-more-{}", merged.id),
                format!("pr-row-complete-{}", merged.id),
                format!("pr-row-auto-complete-{}", merged.id),
            ] {
                assert!(runtime.find(&key).is_none(), "{size:?} merged {key}");
            }
        }
    }

    #[test]
    fn pr_row_actions_hide_inapplicable_states() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            let id = 31931;
            let row_key = pr_row_key(&runtime.state, "Platform", id);
            let approve_key = format!("pr-row-approve-{id}");
            let more_key = format!("pr-row-more-{id}");
            let complete_key = format!("pr-row-complete-{id}");
            let auto_key = format!("pr-row-auto-complete-{id}");
            assert!(runtime.find(&approve_key).is_some(), "{size:?}");
            assert!(runtime.find(&more_key).is_some(), "{size:?}");
            assert!(runtime.find(&complete_key).is_none(), "{size:?}");
            assert!(runtime.find(&auto_key).is_none(), "{size:?}");

            hover(&mut runtime, &row_key);
            click(&mut runtime, &more_key);
            assert!(
                runtime.find(&auto_key).is_some(),
                "{size:?} auto-complete is offered in the row overflow"
            );
            assert!(runtime.find(&complete_key).is_none(), "{size:?}");
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(runtime.state.pr_row_menu.is_none(), "{size:?}");

            // Drafts only offer Publish; votes and completion are hidden.
            runtime.update(|s, _| edit_pr(s, id, |pr| pr.draft = true));
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find(&approve_key).is_none(),
                "{size:?} draft approve"
            );
            assert!(runtime.find(&more_key).is_some(), "{size:?} draft publish");
            press(&mut runtime, plain_key(rune::Key::Text("m".into())));
            assert!(runtime.state.pr_row_menu.is_some(), "{size:?}");
            assert!(
                runtime.find(&format!("pr-row-publish-{id}")).is_some(),
                "{size:?}"
            );
            assert!(runtime.find(&complete_key).is_none(), "{size:?}");
            assert!(runtime.find(&auto_key).is_none(), "{size:?}");
            press(&mut runtime, plain_key(rune::Key::Escape));

            // Conflicts still allow votes but never completion or auto-complete.
            runtime.update(|s, _| {
                edit_pr(s, id, |pr| {
                    pr.draft = false;
                    pr.merge_status = "conflicts".into();
                })
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find(&approve_key).is_some(), "{size:?}");
            press(&mut runtime, plain_key(rune::Key::Text("m".into())));
            assert!(
                runtime.find(&format!("pr-row-reject-{id}")).is_some(),
                "{size:?}"
            );
            assert!(runtime.find(&complete_key).is_none(), "{size:?}");
            assert!(runtime.find(&auto_key).is_none(), "{size:?}");
            press(&mut runtime, plain_key(rune::Key::Escape));

            // Abandoned rows keep only the Reactivate action; merged rows carry none.
            runtime.update(|s, _| edit_pr(s, id, |pr| pr.status = "abandoned".into()));
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find(&approve_key).is_none(), "{size:?}");
            assert!(
                runtime.find(&more_key).is_some(),
                "{size:?} abandoned rows still offer Reactivate"
            );
            assert!(runtime.find(&row_key).is_some(), "{size:?}");
        }
    }

    #[test]
    fn pr_row_review_progress_uses_readable_text_and_state_markers() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::pull_requests_inbox, size);
            assert_eq!(
                element_text(&runtime, "pr-row-review-31915").as_deref(),
                Some("1/2 approved"),
                "{size:?}"
            );
            let review_help = element_label(&runtime, "pr-row-review-31915").expect("review label");
            assert!(
                review_help.contains("waiting on required Alex Morgan"),
                "{size:?}: {review_help}"
            );
            assert_eq!(
                element_label(&runtime, "pr-reviewer-state-31915-0").as_deref(),
                Some("required, pending"),
                "{size:?}"
            );
            assert_eq!(
                element_label(&runtime, "pr-reviewer-state-31915-1").as_deref(),
                Some("approved"),
                "{size:?}"
            );
            assert!(
                element_label(&runtime, "pr-reviewer-31915-0")
                    .is_some_and(|label| label.contains("Required reviewer")),
                "{size:?}"
            );
        }

        // A rejected reviewer turns the progress red and labels the marker rejected.
        let mut runtime = render(fixtures::pull_requests_inbox);
        runtime.update(|state, _| {
            edit_pr(state, 31915, |pr| {
                if let Some(reviewer) = pr
                    .reviewers
                    .iter_mut()
                    .find(|reviewer| reviewer.unique_name == "alex@contoso.com")
                {
                    reviewer.vote = -10;
                }
            });
        });
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            element_text(&runtime, "pr-row-review-31915").as_deref(),
            Some("1/2 approved")
        );
        assert_eq!(
            element_label(&runtime, "pr-reviewer-state-31915-0").as_deref(),
            Some("rejected")
        );
        assert!(
            element_label(&runtime, "pr-row-review-31915")
                .is_some_and(|label| label.contains("rejected by Alex Morgan"))
        );
    }

    #[test]
    fn pr_row_readiness_consolidates_merge_and_cached_checks() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            let id = 31931;
            let policy = |name: &str, status: &str, blocking: bool| crate::model::Policy {
                name: name.into(),
                kind: "Build".into(),
                status: status.into(),
                blocking,
                ..crate::model::Policy::default()
            };

            runtime.update(|s, _| {
                s.pr_checks.insert(
                    s.all_open_prs()
                        .into_iter()
                        .find(|pr| pr.id == id)
                        .expect("fixture PR")
                        .key(),
                    vec![
                        policy("Build · Catalog CI", "approved", true),
                        policy("Required reviewers", "approved", true),
                        policy("Comment requirements", "queued", true),
                    ],
                );
            });
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                element_text(&runtime, &format!("pr-row-readiness-{id}")).as_deref(),
                Some("Policies pending"),
                "{size:?}"
            );
            assert!(
                element_label(&runtime, &format!("pr-row-readiness-{id}"))
                    .is_some_and(|label| label.contains("Waiting on 1 policy")),
                "{size:?} readiness tooltip"
            );

            runtime.update(|s, _| {
                let key = s
                    .all_open_prs()
                    .into_iter()
                    .find(|pr| pr.id == id)
                    .expect("fixture PR")
                    .key();
                s.pr_checks.insert(
                    key,
                    vec![
                        policy("Build · Catalog CI", "approved", true),
                        policy("Required reviewers", "approved", true),
                        policy("Comment requirements", "approved", true),
                    ],
                );
            });
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                element_text(&runtime, &format!("pr-row-readiness-{id}")).as_deref(),
                Some("Mergeable · 3/3 checks"),
                "{size:?}"
            );

            runtime.update(|s, _| edit_pr(s, id, |pr| pr.merge_status = "conflicts".into()));
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                element_text(&runtime, &format!("pr-row-readiness-{id}")).as_deref(),
                Some("Conflicts"),
                "{size:?}"
            );

            runtime.update(|s, _| {
                edit_pr(s, id, |pr| {
                    pr.merge_status = "succeeded".into();
                    pr.draft = true;
                })
            });
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                element_text(&runtime, &format!("pr-row-readiness-{id}")).as_deref(),
                Some("Draft"),
                "{size:?}"
            );
        }
    }

    #[test]
    fn pr_row_title_leads_with_the_number_and_clamps_to_two_lines_at_compact() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            let id = 31931;
            let long_title = "fix: PROJ-41053 retry gateway timeouts with jitter and expose a much longer title that must clamp before it takes over the row";
            runtime.update(|s, _| edit_pr(s, id, |pr| pr.title = long_title.into()));
            runtime.frame(1.0 / 60.0);

            assert_eq!(
                element_text(&runtime, &format!("pr-row-number-{id}")).as_deref(),
                Some("#31931"),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, &format!("pr-row-title-{id}")).as_deref(),
                Some(long_title),
                "{size:?}"
            );
            let number = keyed_rect(&runtime, &format!("pr-row-number-{id}"));
            let title = keyed_rect(&runtime, &format!("pr-row-title-{id}"));
            assert!(
                (number[1] - title[1]).abs() < 12.0,
                "{size:?} the number and title share the primary line"
            );
            if size.0 < 1100.0 {
                assert!(
                    runtime.find(&format!("pr-row-branches-{id}")).is_none(),
                    "{size:?} compact rows hide the branch refs"
                );
                assert!(
                    runtime.find(&format!("pr-row-meta-{id}")).is_some(),
                    "{size:?} compact rows keep one meta line"
                );
            } else {
                assert!(
                    runtime.find(&format!("pr-row-branches-{id}")).is_some(),
                    "{size:?} wide rows keep the branch refs"
                );
            }
        }

        let mut compact = render_sized(fixtures::pull_requests_inbox, (1040.0, 680.0));
        compact.update(|s, _| {
            edit_pr(s, 31931, |pr| {
                pr.title = "fix: PROJ-41053 retry gateway timeouts with jitter and expose a much longer title that must clamp before it takes over the row".into();
            })
        });
        compact.frame(1.0 / 60.0);
        let mut wide = render_sized(fixtures::pull_requests_inbox, (1360.0, 860.0));
        wide.update(|s, _| {
            edit_pr(s, 31931, |pr| {
                pr.title = "fix: PROJ-41053 retry gateway timeouts with jitter and expose a much longer title that must clamp before it takes over the row".into();
            })
        });
        wide.frame(1.0 / 60.0);
        let compact_title = keyed_rect(&compact, "pr-row-title-31931");
        let wide_title = keyed_rect(&wide, "pr-row-title-31931");
        assert!(
            compact_title[3] > wide_title[3],
            "the compact title wraps before truncating"
        );
        assert!(
            compact_title[3] <= wide_title[3] * 2.2,
            "the compact title stops at two lines: {} vs {}",
            compact_title[3],
            wide_title[3]
        );
    }

    #[test]
    fn pr_filter_summary_chips_clear_one_or_all_filters() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            let platform = project_key(&runtime.state, "Platform");
            runtime.update(|s, _| {
                s.pr_project = Some(platform);
                s.pr_repo = Some("Catalog".into());
                s.pr_author = Some("alex@contoso.com".into());
            });
            runtime.frame(1.0 / 60.0);

            assert_eq!(
                element_label(&runtime, "pr-filter-chip-project").as_deref(),
                Some("Project · Platform"),
                "{size:?}"
            );
            assert_eq!(
                element_label(&runtime, "pr-filter-chip-repo").as_deref(),
                Some("Repository · Catalog"),
                "{size:?}"
            );
            assert!(
                element_label(&runtime, "pr-filter-chip-author")
                    .is_some_and(|label| label.starts_with("Author · ")),
                "{size:?}"
            );
            assert!(runtime.find("pr-filter-clear-all").is_some(), "{size:?}");

            click(&mut runtime, "pr-filter-chip-repo");
            assert!(runtime.state.pr_repo.is_none(), "{size:?}");
            assert!(runtime.find("pr-filter-chip-repo").is_none(), "{size:?}");
            assert!(runtime.find("pr-filter-chip-project").is_some(), "{size:?}");

            click(&mut runtime, "pr-filter-clear-all");
            assert!(runtime.state.pr_project.is_none(), "{size:?}");
            assert!(runtime.state.pr_repo.is_none(), "{size:?}");
            assert!(runtime.state.pr_author.is_none(), "{size:?}");
            assert!(runtime.find("pr-filter-chip-project").is_none(), "{size:?}");
            assert!(runtime.find("pr-filter-clear-all").is_none(), "{size:?}");
            assert!(runtime.find("pr-filters").is_some(), "{size:?}");
        }
    }

    #[test]
    fn pr_sort_and_group_controls_change_order_and_headers() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);

            click(&mut runtime, "pr-group-select-value-trigger");
            click(&mut runtime, "pr-group-select-option-none");
            assert_eq!(runtime.state.pr_group, state::PrGroup::None, "{size:?}");
            let platform = project_key(&runtime.state, "Platform");
            assert!(
                runtime.find(&format!("pr-project-{platform}")).is_none(),
                "{size:?} no project headers when grouping is off"
            );

            click(&mut runtime, "pr-sort-select-value-trigger");
            click(&mut runtime, "pr-sort-select-option-title");
            assert_eq!(runtime.state.pr_sort, state::PrSort::Title, "{size:?}");
            let titles: Vec<String> = ui::prs::visible_prs(&runtime.state)
                .iter()
                .map(|pr| pr.title.to_lowercase())
                .collect();
            assert!(
                titles.windows(2).all(|pair| pair[0] <= pair[1]),
                "{size:?} title sort is A to Z"
            );

            click(&mut runtime, "pr-sort-select-value-trigger");
            click(&mut runtime, "pr-sort-select-option-number");
            let ids: Vec<i64> = ui::prs::visible_prs(&runtime.state)
                .iter()
                .map(|pr| pr.id)
                .collect();
            assert!(
                ids.windows(2).all(|pair| pair[0] >= pair[1]),
                "{size:?} PR number sort puts the highest first"
            );

            click(&mut runtime, "pr-sort-select-value-trigger");
            click(&mut runtime, "pr-sort-select-option-updated");
            let updated: Vec<String> = ui::prs::visible_prs(&runtime.state)
                .iter()
                .map(|pr| pr.activity_time().to_string())
                .collect();
            assert!(
                updated.windows(2).all(|pair| pair[0] >= pair[1]),
                "{size:?} updated sort keeps the newest first"
            );

            click(&mut runtime, "pr-group-select-value-trigger");
            click(&mut runtime, "pr-group-select-option-repository");
            assert_eq!(
                runtime.state.pr_group,
                state::PrGroup::Repository,
                "{size:?}"
            );
            let repo_groups = keyed_prefix_elements(&runtime, "pr-repo-group-");
            assert!(!repo_groups.is_empty(), "{size:?} repository group headers");
            let platform = project_key(&runtime.state, "Platform");
            assert!(
                runtime.find(&format!("pr-project-{platform}")).is_none(),
                "{size:?} project headers give way to repository headers"
            );
        }
    }

    #[test]
    fn pr_keyboard_shortcuts_open_approve_and_show_row_actions_on_focus() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            runtime.state.backend = None;
            runtime.frame(1.0 / 60.0);
            let order = visible_keys(&runtime.state);
            assert_eq!(
                runtime.state.pr_cursor.as_deref(),
                Some(order[0].as_str()),
                "{size:?}"
            );
            let first_actions = format!(
                "pr-row-actions-{}",
                ui::prs::visible_prs(&runtime.state)[0].id
            );
            settle(&mut runtime);
            assert!(
                element_opacity(&runtime, &first_actions).is_some_and(|opacity| opacity > 0.9),
                "{size:?} the focused row reveals its action group"
            );

            press(&mut runtime, plain_key(rune::Key::Text("j".into())));
            assert_eq!(
                runtime.state.pr_cursor.as_deref(),
                Some(order[1].as_str()),
                "{size:?}"
            );
            let second = ui::prs::visible_prs(&runtime.state)[1].clone();
            assert_eq!(
                runtime.presented_focus_key(),
                Some(pr_row_key(&runtime.state, &second.project, second.id).as_str()),
                "{size:?}"
            );
            settle(&mut runtime);
            let second_actions = format!("pr-row-actions-{}", second.id);
            assert!(
                element_opacity(&runtime, &second_actions).is_some_and(|opacity| opacity > 0.9),
                "{size:?} the next focused row reveals its action group"
            );

            press(&mut runtime, plain_key(rune::Key::Enter));
            assert_eq!(
                runtime.state.selected_pr.as_deref(),
                Some(second.key().as_str()),
                "{size:?} Enter opens the focused row"
            );
            assert!(runtime.find("pr-filters").is_none(), "{size:?}");

            runtime.update(|s, _| s.close_pr());
            runtime.frame(1.0 / 60.0);
            let target = ui::prs::visible_prs(&runtime.state)[0].clone();
            runtime.update(|s, _| {
                s.set_pr_cursor(target.key());
                s.request_key_focus(ui::prs::pr_row_key(&target));
            });
            runtime.frame(1.0 / 60.0);
            press(&mut runtime, plain_key(rune::Key::Text("a".into())));
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");
            assert!(
                runtime.state.toast.as_ref().is_some_and(
                    |toast| toast.error && toast.text.contains("No Azure DevOps provider")
                ),
                "{size:?} A approves the focused row through the explicit vote path"
            );

            runtime.update(|s, _| s.toast = None);
            press(&mut runtime, plain_key(rune::Key::Text("m".into())));
            assert!(
                runtime.state.pr_row_menu.is_some(),
                "{size:?} M opens row actions"
            );
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(runtime.state.pr_row_menu.is_none(), "{size:?}");
        }
    }

    #[test]
    fn pr_keyboard_shortcuts_do_not_approve_from_a_text_field_or_drafts() {
        let mut runtime = render(fixtures::pull_requests_inbox);
        runtime.state.backend = None;
        let draft = ui::prs::visible_prs(&runtime.state)
            .into_iter()
            .find(|pr| pr.id == 812)
            .cloned()
            .expect("draft fixture");
        runtime.update(|s, _| {
            s.set_pr_cursor(draft.key());
            s.request_key_focus(ui::prs::pr_row_key(&draft));
        });
        runtime.frame(1.0 / 60.0);
        press(&mut runtime, plain_key(rune::Key::Text("a".into())));
        assert!(
            runtime.state.toast.is_none(),
            "a draft has no Approve action"
        );
        assert!(runtime.state.selected_pr.is_none());

        let (x, y) = runtime.find("search").expect("page filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        press(&mut runtime, plain_key(rune::Key::Text("a".into())));
        assert_eq!(runtime.state.search.text, "a", "typing stays in the field");
        assert!(runtime.state.toast.is_none());
        assert!(runtime.state.selected_pr.is_none());
    }

    #[test]
    fn compact_pr_rows_hide_branches_and_actions_until_hover_or_focus() {
        let mut runtime = render_sized(fixtures::pull_requests_inbox, (1040.0, 680.0));
        let pr = ui::prs::visible_prs(&runtime.state)[0].clone();
        let row_key = pr_row_key(&runtime.state, &pr.project, pr.id);
        let actions_key = format!("pr-row-actions-{}", pr.id);
        assert!(
            runtime
                .find(&format!("pr-row-branches-{}", pr.id))
                .is_none()
        );
        let meta = element_text(&runtime, &format!("pr-row-meta-{}", pr.id))
            .or_else(|| element_text(&runtime, &format!("pr-row-meta-text-{}", pr.id)));
        assert!(
            meta.as_ref()
                .is_none_or(|text| text.starts_with(&format!("{} · ", pr.repo))),
            "compact rows start the meta line with the repository: {meta:?}"
        );

        // Move focus to the page filter, then hover the row to reveal its actions.
        click(&mut runtime, "search");
        settle(&mut runtime);
        assert!(
            element_opacity(&runtime, &actions_key).is_some_and(|opacity| opacity < 0.05),
            "row actions rest hidden"
        );
        hover(&mut runtime, &row_key);
        assert!(
            element_opacity(&runtime, &actions_key).is_some_and(|opacity| opacity > 0.9),
            "hovering reveals the row actions"
        );
        assert!(
            runtime.find(&format!("pr-row-approve-{}", pr.id)).is_some()
                || runtime.find(&format!("pr-row-more-{}", pr.id)).is_some()
        );
    }

    #[test]
    fn pull_request_inbox_render_starts_no_worker_or_network_work() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            runtime.state.shared.drain();
            let in_flight = runtime.state.sync.in_flight;
            let release_refresh = runtime.state.next_release_refresh;
            let pr = ui::prs::visible_prs(&runtime.state)[0].clone();
            let row_key = pr_row_key(&runtime.state, &pr.project, pr.id);

            hover(&mut runtime, &row_key);
            settle(&mut runtime);
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
            assert_eq!(runtime.state.sync.in_flight, in_flight, "{size:?}");
            assert_eq!(
                runtime.state.next_release_refresh, release_refresh,
                "{size:?}"
            );
            assert!(runtime.state.pr_row_menu.is_none(), "{size:?}");
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");
        }
    }

    #[test]
    fn pull_request_table_header_and_project_group_stay_sticky() {
        let mut runtime = render(fixtures::pull_requests_inbox);
        let header_before = keyed_rect(&runtime, "pr-table-header");
        let platform = project_key(&runtime.state, "Platform");
        let group_key = format!("pr-group-{platform}");
        let group_before = keyed_rect(&runtime, &group_key);
        assert!(group_before[1] > header_before[1]);

        runtime.wheel(900.0, 620.0, -900.0);
        for _ in 0..4 {
            runtime.frame(1.0 / 60.0);
        }
        let header_after = keyed_rect(&runtime, "pr-table-header");
        let group_after = keyed_rect(&runtime, &group_key);
        assert!(
            (header_after[1] - header_before[1]).abs() < 2.0,
            "the table header stays fixed while rows scroll: {} -> {}",
            header_before[1],
            header_after[1]
        );
        assert!(
            group_after[1] >= header_after[1] + header_after[3] - 1.0,
            "the group header parks below the table header: {} vs {}",
            group_after[1],
            header_after[1] + header_after[3]
        );
    }

    #[test]
    fn pull_request_view_tabs_fit_the_page_and_select_every_view() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            runtime.state.shared.drain();
            let in_flight = runtime.state.sync.in_flight;
            let content = keyed_rect(&runtime, "screen-prs");
            let mut rects = Vec::new();
            for view in state::PrView::ALL {
                let key = format!("tab-{}", view.label());
                assert!(runtime.find(&key).is_some(), "{size:?} missing {key}");
                let rect = keyed_rect(&runtime, &key);
                assert!(
                    rect[0] >= content[0] - 0.5,
                    "{size:?} {key} starts before the content grid: {rect:?} in {content:?}"
                );
                assert!(
                    rect[0] + rect[2] <= content[0] + content[2] + 0.5,
                    "{size:?} {key} leaves the content grid: {rect:?} in {content:?}"
                );
                assert!(
                    rect[3] <= 31.5,
                    "{size:?} {key} stays one compact row: {rect:?}"
                );
                rects.push((key, rect));
            }
            for pair in rects.windows(2) {
                let (left_key, left) = &pair[0];
                let (right_key, right) = &pair[1];
                assert!(
                    (left[1] - right[1]).abs() < 0.5,
                    "{size:?} tabs share one row: {left_key} {left:?} vs {right_key} {right:?}"
                );
                assert!(
                    left[0] + left[2] <= right[0] + 0.5,
                    "{size:?} tabs overlap: {left_key} {left:?} vs {right_key} {right:?}"
                );
            }

            for view in state::PrView::ALL {
                let key = format!("tab-{}", view.label());
                click(&mut runtime, &key);
                assert_eq!(runtime.state.pr_view, view, "{size:?} {key}");
                let expected = ui::prs::visible_prs(&runtime.state).len();
                assert_eq!(
                    element_text(&runtime, &format!("{key}-count")),
                    Some(expected.to_string()),
                    "{size:?} {key} count"
                );
                assert_eq!(
                    element_label(&runtime, &key),
                    Some(format!("{}, {expected}", view.label())),
                    "{size:?} {key} accessible label"
                );
            }
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} selecting a view starts no worker work"
            );
            assert_eq!(
                runtime.state.sync.in_flight, in_flight,
                "{size:?} selecting a view starts no sync"
            );
            assert!(
                !runtime.state.pr_inbox_history.loading,
                "{size:?} selecting a view does not load older PRs"
            );
        }
    }

    #[test]
    fn pull_request_view_tabs_handle_keyboard_focus() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            for (view, key) in [
                (state::PrView::Merged, rune::Key::Text(" ".into())),
                (state::PrView::Review, rune::Key::Enter),
            ] {
                let tab = format!("tab-{}", view.label());
                runtime.update(|_, tx| tx.focus(&tab, false));
                runtime.frame(1.0 / 60.0);
                assert_eq!(
                    runtime.presented_focus_key(),
                    Some(tab.as_str()),
                    "{size:?} {tab} takes focus"
                );
                press(&mut runtime, plain_key(key));
                assert_eq!(runtime.state.pr_view, view, "{size:?} {tab} activates");
            }
            let before = runtime.state.pr_view;
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert_eq!(
                runtime.state.pr_view, before,
                "{size:?} Escape does not change the view"
            );
        }
    }

    #[test]
    fn pr_inbox_filter_is_local_and_covers_row_fields() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            runtime.update(|s, _| s.pr_view = state::PrView::Merged);
            runtime.frame(1.0 / 60.0);
            runtime.state.shared.drain();
            let in_flight = runtime.state.sync.in_flight;

            click(&mut runtime, "search");
            type_text(&mut runtime, "catalog");
            let visible = ui::prs::visible_prs(&runtime.state);
            assert!(
                !visible.is_empty(),
                "{size:?} local filter matches loaded rows"
            );
            assert!(
                visible.iter().all(|pr| pr.matches_search("catalog")),
                "{size:?} every visible row matches the local filter"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} typing starts no worker work"
            );
            assert_eq!(
                runtime.state.sync.in_flight, in_flight,
                "{size:?} typing starts no sync"
            );
            assert!(
                !runtime.state.pr_inbox_history.loading,
                "{size:?} typing does not load history"
            );

            press(&mut runtime, plain_key(rune::Key::Enter));
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} Enter starts no worker work"
            );
            assert_eq!(runtime.state.sync.in_flight, in_flight, "{size:?}");
            assert_eq!(runtime.state.pr_view, state::PrView::Merged, "{size:?}");
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");

            let target = runtime
                .state
                .all_merged_prs()
                .first()
                .map(|pr| (*pr).clone())
                .expect("fixture merged PR");
            runtime.update(|s, _| {
                edit_pr(s, target.id, |pr| {
                    pr.source = "feature/local-source-scan".into();
                    pr.target = "release/local-target-scan".into();
                })
            });
            for (query, expect_target) in [
                (target.author.clone(), true),
                (target.repo.clone(), true),
                (target.project.clone(), true),
                ("local-source-scan".into(), true),
                ("local-target-scan".into(), true),
            ] {
                runtime.update(|s, _| s.search = rune::TextEdit::new(query.clone()));
                runtime.frame(1.0 / 60.0);
                let visible = ui::prs::visible_prs(&runtime.state);
                assert!(
                    visible.iter().all(|pr| pr.matches_search(&query)),
                    "{size:?} {query:?} filters the loaded rows"
                );
                if expect_target {
                    assert!(
                        visible.iter().any(|pr| pr.key() == target.key()),
                        "{size:?} {query:?} matches the edited row"
                    );
                }
                assert!(
                    runtime.state.shared.drain().is_empty(),
                    "{size:?} local filtering starts no worker work"
                );
                assert_eq!(runtime.state.sync.in_flight, in_flight, "{size:?}");
            }
        }
    }

    #[test]
    fn lazy_inbox_history_appends_deduped_pages_and_respects_scope() {
        let mut runtime = render(fixtures::pull_requests_inbox);
        runtime.update(|s, _| s.pr_view = state::PrView::Merged);
        runtime.frame(1.0 / 60.0);
        runtime.state.shared.drain();
        let older = historical_pr(&runtime.state);
        let cached = runtime
            .state
            .all_merged_prs()
            .into_iter()
            .find(|pr| pr.repo == "Catalog")
            .cloned()
            .expect("cached merged Catalog PR");

        runtime.update(|s, _| {
            s.pr_inbox_history = state::PrInboxHistory {
                scope: "test".into(),
                loading: true,
                page: 0,
                ..state::PrInboxHistory::default()
            };
            assert!(s.apply(state::Msg::PrInboxHistoryPage {
                scope: "test".into(),
                page: 0,
                result: Ok(state::PrInboxHistoryPage {
                    rows: vec![older.clone(), cached.clone()],
                    has_more: true,
                    capped: false,
                }),
            }));
        });
        runtime.frame(1.0 / 60.0);

        assert_eq!(runtime.state.pr_inbox_history.rows.len(), 1);
        assert_eq!(runtime.state.pr_inbox_history.page, 1);
        assert!(!runtime.state.pr_inbox_history.exhausted);
        let older_key = format!("pr-{}-{}-{}", older.org_url, older.project, older.id);
        assert!(runtime.find(&older_key).is_some());
        assert!(
            runtime
                .find(&format!("pr-history-badge-{}", older.id))
                .is_some(),
            "rows loaded beyond the cache carry the Older badge"
        );
        let cached_key = format!("pr-{}-{}-{}", cached.org_url, cached.project, cached.id);
        assert!(
            runtime
                .find(&format!("pr-history-badge-{}", cached.id))
                .is_none(),
            "cached rows are not relabelled"
        );
        assert_eq!(
            runtime
                .elements()
                .into_iter()
                .filter(|element| element.key.as_deref() == Some(cached_key.as_str()))
                .count(),
            1,
            "a cached row stays deduped"
        );

        let mut second = older.clone();
        second.id = 24_002;
        second.title = "feat: PROJ-39001 older catalog page".into();
        second.source = "feat/PROJ-39001-older-page".into();
        runtime.update(|s, _| {
            s.pr_inbox_history.loading = true;
            assert!(s.apply(state::Msg::PrInboxHistoryPage {
                scope: "test".into(),
                page: 1,
                result: Ok(state::PrInboxHistoryPage {
                    rows: vec![older.clone(), second.clone()],
                    has_more: false,
                    capped: false,
                }),
            }));
        });
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.pr_inbox_history.rows.len(), 2);
        assert_eq!(runtime.state.pr_inbox_history.page, 2);
        assert!(runtime.state.pr_inbox_history.exhausted);
        assert!(!runtime.state.pr_inbox_history.capped);
        assert_eq!(
            element_text(&runtime, "pr-inbox-history-end").as_deref(),
            Some("End of merged history")
        );
        assert_eq!(
            ui::prs::visible_prs(&runtime.state)
                .iter()
                .filter(|pr| pr.id == older.id)
                .count(),
            1,
            "a repeated page row appears once"
        );

        let all_repos: Vec<String> = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .filter(|repo| repo.project == older.project)
            .map(|repo| repo.name.clone())
            .collect();
        runtime.update(|s, _| {
            s.set_repo_synced(&older.org_url, &older.project, "Catalog", false, &all_repos)
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&older_key).is_none());
        assert!(
            ui::prs::visible_prs(&runtime.state)
                .iter()
                .all(|pr| pr.repo != "Catalog"),
            "history follows the repository sync selection"
        );
    }

    #[test]
    fn lazy_inbox_history_states_and_retry_render() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            runtime.update(|s, _| {
                s.pr_view = state::PrView::Merged;
                s.pr_inbox_history = state::PrInboxHistory {
                    scope: "test".into(),
                    loading: true,
                    page: 0,
                    ..state::PrInboxHistory::default()
                };
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("pr-inbox-history-footer").is_some(),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, "pr-inbox-history-loading").as_deref(),
                Some("Loading older pull requests…")
            );

            runtime.update(|s, _| {
                assert!(s.apply(state::Msg::PrInboxHistoryPage {
                    scope: "test".into(),
                    page: 0,
                    result: Err("older page failed".into()),
                }));
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("pr-inbox-history-error").is_some(), "{size:?}");
            assert!(runtime.find("pr-inbox-history-retry").is_some(), "{size:?}");

            runtime.state.backend = None;
            runtime.state.shared.drain();
            runtime.update(|s, _| s.retry_inbox_history());
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("pr-inbox-history-error").is_some(), "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} retry with no provider starts no worker"
            );

            runtime.update(|s, _| {
                s.pr_inbox_history = state::PrInboxHistory {
                    scope: "test".into(),
                    exhausted: true,
                    page: 5,
                    ..state::PrInboxHistory::default()
                };
            });
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                element_text(&runtime, "pr-inbox-history-end").as_deref(),
                Some("End of merged history")
            );

            runtime.update(|s, _| {
                s.pr_inbox_history.capped = true;
            });
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                element_text(&runtime, "pr-inbox-history-end").as_deref(),
                Some("End of loaded history")
            );
        }
    }

    #[test]
    fn lazy_inbox_history_waits_for_scroll_and_typing_disarms_it() {
        let mut runtime = render(fixtures::pull_requests_inbox);
        runtime.update(|s, _| {
            s.pr_view = state::PrView::Merged;
            s.backend = None;
            s.pr_inbox_history = state::PrInboxHistory::default();
            s.pr_inbox_scrolled = false;
        });
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.state.pr_inbox_history.error.is_none(),
            "rendering does not load older pages"
        );

        runtime.update(|s, _| s.maybe_load_older_inbox_prs());
        assert!(
            runtime.state.pr_inbox_history.error.is_none(),
            "an unscrolled inbox does not load"
        );
        runtime.update(|s, _| s.pr_inbox_scrolled = true);
        runtime.update(|s, _| s.maybe_load_older_inbox_prs());
        assert!(
            runtime.state.pr_inbox_history.error.is_some(),
            "scrolling arms the next page"
        );

        runtime.update(|s, _| {
            s.pr_inbox_history = state::PrInboxHistory::default();
            s.pr_inbox_scrolled = false;
        });
        click(&mut runtime, "search");
        runtime.update(|s, _| s.pr_inbox_scrolled = true);
        type_text(&mut runtime, "catalog");
        assert!(
            !runtime.state.pr_inbox_scrolled,
            "typing disarms automatic loading"
        );
        runtime.update(|s, _| s.maybe_load_older_inbox_prs());
        assert!(
            runtime.state.pr_inbox_history.error.is_none(),
            "a filtered list cannot trigger a page load"
        );

        let mut tall = render(fixtures::pull_requests_inbox);
        let base = historical_pr(&tall.state);
        let rows: Vec<crate::model::PullRequest> = (0..18)
            .map(|index| {
                let mut pr = base.clone();
                pr.id = 30_000 + index;
                pr.title = format!("feat: older merged page row {index}");
                pr.source = format!("feat/older-page-{index}");
                pr
            })
            .collect();
        tall.update(|s, _| {
            s.pr_view = state::PrView::Merged;
            s.backend = None;
            s.pr_inbox_scrolled = false;
            s.pr_inbox_history = state::PrInboxHistory {
                scope: "test".into(),
                rows,
                page: 2,
                ..state::PrInboxHistory::default()
            };
        });
        tall.frame(1.0 / 60.0);
        assert!(
            tall.state.pr_inbox_history.error.is_none(),
            "the tall list starts without a page load"
        );
        for _ in 0..3 {
            tall.wheel(900.0, 620.0, -900.0);
            for _ in 0..4 {
                tall.frame(1.0 / 60.0);
            }
        }
        assert!(
            tall.state.pr_inbox_history.error.is_some(),
            "scrolling the footer into view loads the next page"
        );
    }

    #[test]
    fn repository_pr_history_scene_shows_abandoned_rows_and_end_footer() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_prs_history, size);
            runtime.update(|s, _| s.close_pr());
            runtime.frame(1.0 / 60.0);
            assert_eq!(runtime.state.repo_pr_filter, state::RepoPrFilter::All);
            for key in [
                "repo-pr-filter-open",
                "repo-pr-filter-merged",
                "repo-pr-filter-abandoned",
                "repo-pr-filter-all",
                "repo-open-pr-31915",
                "repo-merged-pr-31893",
                "repo-merged-pr-31812",
                "repo-abandoned-pr-31842",
                "repo-pr-history-end",
            ] {
                assert!(runtime.find(key).is_some(), "missing {key} at {size:?}");
            }
            assert!(
                runtime.find("repo-pr-approve-31842").is_none(),
                "abandoned rows are read-only in the queue at {size:?}"
            );
            for key in [
                "repo-pr-filter-abandoned",
                "repo-abandoned-pr-31842",
                "repo-pr-history-footer",
            ] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[0] >= -0.5
                        && rect[1] >= -0.5
                        && rect[0] + rect[2] <= size.0 + 0.5
                        && rect[1] + rect[3] <= size.1 + 0.5,
                    "{key} overflows {size:?}: {rect:?}"
                );
            }

            let (x, y) = runtime
                .find("repo-abandoned-pr-31842")
                .expect("abandoned row");
            runtime.pointer_down(x, y);
            runtime.pointer_up(x, y);
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                runtime.state.selected_pr.as_deref(),
                Some("https://dev.azure.com/contoso|Platform|31842")
            );
            assert!(
                runtime
                    .state
                    .selected_pr_ref()
                    .is_some_and(|pr| pr.is_abandoned()),
                "the detail keeps the abandoned row at {size:?}"
            );
            assert!(runtime.find("pr-detail").is_some(), "{size:?}");
            let (x, y) = runtime.find("pr-action-menu").expect("action menu");
            runtime.pointer_down(x, y);
            runtime.pointer_up(x, y);
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("pr-menu-reactivate").is_some(),
                "Reactivate stays available in detail at {size:?}"
            );
        }
    }

    #[test]
    fn selecting_a_repository_history_filter_shows_loading_not_an_empty_cache() {
        let mut runtime = render(fixtures::repository_prs);
        runtime.update(|s, _| {
            s.backend = crate::backend::Backend::detect();
            s.close_pr();
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-pr-history-footer").is_none());

        let (x, y) = runtime
            .find("repo-pr-filter-abandoned")
            .expect("abandoned filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.repo_pr_filter, state::RepoPrFilter::Abandoned);
        assert!(
            runtime.state.repo_pr_history.abandoned.loading,
            "the explicit filter starts the bounded first page"
        );
        assert!(
            runtime.find("repo-pr-history-loading").is_some(),
            "the queue shows a loading state, not an empty-cache message"
        );
        assert!(runtime.find("repo-pr-clear-filters").is_none());
    }

    #[test]
    fn abandoned_history_respects_the_queue_search() {
        let mut runtime = render(fixtures::repository_prs_history);
        runtime.update(|s, _| s.close_pr());
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-abandoned-pr-31842").is_some());
        runtime.update(|s, _| s.repo_pr_search = rune::TextEdit::new("no such pull request"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-abandoned-pr-31842").is_none());
        assert!(runtime.find("repo-pr-clear-filters").is_some());
    }

    #[test]
    fn repository_history_keyboard_walks_open_merged_and_abandoned_rows() {
        let mut runtime = render(fixtures::repository_prs_history);
        assert!(runtime.state.selected_pr.is_none());
        for _ in 0..4 {
            press(&mut runtime, alt_arrow(rune::Key::Down));
        }
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|31842"),
            "Alt+Down reaches the abandoned history row"
        );
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_ne!(
            runtime.state.selected_pr.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|31842"),
            "Alt+Up leaves the abandoned row again"
        );
    }

    #[test]
    fn repository_history_error_offers_retry_without_dropping_rows() {
        let mut runtime = render(fixtures::repository_prs_history);
        runtime.update(|s, _| {
            s.backend = crate::backend::Backend::detect();
            s.repo_pr_filter = state::RepoPrFilter::Abandoned;
            s.repo_pr_history.abandoned.exhausted = false;
            s.repo_pr_history.abandoned.error = Some("offline".into());
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-abandoned-pr-31842").is_some());
        assert!(runtime.find("repo-pr-history-error").is_some());
        let (x, y) = runtime.find("repo-pr-history-retry").expect("retry action");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.repo_pr_history.abandoned.error.is_none());
        assert!(runtime.state.repo_pr_history.abandoned.loading);
    }

    #[test]
    fn repository_queue_rows_have_no_quick_approve() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_prs, size);
            let repo = runtime
                .state
                .selected_repo_ref()
                .cloned()
                .expect("fixture repo");
            let open = runtime
                .state
                .repo_pr_rows(&repo, false)
                .into_iter()
                .next()
                .cloned()
                .expect("open fixture PR");
            runtime.update(|s, _| s.close_pr());
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find(&format!("repo-open-pr-{}", open.id)).is_some(),
                "{size:?}"
            );
            assert!(
                runtime
                    .find(&format!("repo-pr-approve-{}", open.id))
                    .is_none(),
                "{size:?} repository rows never carry quick approve"
            );

            runtime.update(|s, _| s.repo_pr_filter = state::RepoPrFilter::All);
            runtime.frame(1.0 / 60.0);
            let merged = runtime
                .state
                .repo_pr_rows(&repo, true)
                .into_iter()
                .next()
                .cloned()
                .expect("merged fixture PR");
            assert!(
                runtime
                    .find(&format!("repo-merged-pr-{}", merged.id))
                    .is_some(),
                "{size:?}"
            );
            assert!(
                runtime
                    .find(&format!("repo-pr-approve-{}", merged.id))
                    .is_none(),
                "{size:?}"
            );
        }
    }

    #[test]
    fn alt_arrows_walk_open_then_merged_in_the_repository_workspace() {
        let mut runtime = render(fixtures::repository_prs);
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        runtime.update(|state, _| state.repo_pr_filter = state::RepoPrFilter::All);
        runtime.frame(0.0);

        let order = visible_keys(&runtime.state);
        assert!(order.len() >= 2, "fixture repo needs open and merged PRs");
        let prs = ui::prs::visible_prs(&runtime.state);
        assert!(!prs[0].is_merged(), "open PRs come first");
        assert!(prs[1].is_merged(), "merged PRs follow open ones");
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some(order[0].as_str())
        );
        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some(order[1].as_str())
        );
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);

        for _ in 0..order.len() + 2 {
            press(&mut runtime, alt_arrow(rune::Key::Down));
        }
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            order.last().map(String::as_str),
            "next clamps at the merged end"
        );
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            order.get(order.len() - 2).map(String::as_str)
        );
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);

        // Nothing selected: Up starts at the last visible (merged) PR.
        runtime.update(|state, _| state.close_pr());
        runtime.frame(0.0);
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            order.last().map(String::as_str)
        );
        assert_eq!(runtime.state.screen, Screen::Repositories);
    }

    #[test]
    fn pr_navigation_starts_cleanly_when_the_selection_is_filtered_out_or_empty() {
        let mut runtime = render(fixtures::pull_requests);
        let stale = runtime.state.selected_pr.clone().expect("fixture PR");
        runtime.update(|state, _| state.pr_author = Some("bot@contoso.com".into()));
        runtime.frame(0.0);

        let order = visible_keys(&runtime.state);
        assert!(order.iter().all(|key| key != &stale));
        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some(order[0].as_str())
        );

        runtime.update(|state, _| state.selected_pr = Some(stale.clone()));
        runtime.frame(0.0);
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            order.last().map(String::as_str)
        );

        runtime.update(|state, _| state.pr_author = Some("nobody@contoso.com".into()));
        runtime.frame(0.0);
        assert!(visible_keys(&runtime.state).is_empty());
        press(&mut runtime, alt_arrow(rune::Key::Down));
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            order.last().map(String::as_str),
            "an empty list leaves the selection untouched"
        );
        assert_eq!(runtime.state.screen, Screen::PullRequests);
    }

    #[test]
    fn pipelines_releases_and_dashboard_focus_their_first_items() {
        let mut runtime = render(fixtures::releases);
        runtime.update(|state, _| state.set_screen(Screen::Pipelines));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let first = runtime
            .presented_focus_key()
            .expect("pipelines should focus a run")
            .to_owned();
        assert!(first.starts_with("pipeline-run-"), "{first}");
        press(&mut runtime, plain_key(rune::Key::Down));
        let second = runtime
            .presented_focus_key()
            .expect("Down should move to another run")
            .to_owned();
        assert_ne!(first, second);
        assert!(second.starts_with("pipeline-run-"), "{second}");
        press(&mut runtime, plain_key(rune::Key::Enter));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(runtime.state.selected_pipeline.is_some());
        assert!(
            runtime
                .presented_focus_key()
                .is_some_and(|key| key.starts_with("pipeline-run-")),
            "selecting a run should open its definition while keeping run focus"
        );

        runtime.update(|state, _| state.set_screen(Screen::Releases));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(
            runtime.presented_focus_key(),
            Some("release-2.10.0"),
            "the releases screen should focus its first version"
        );
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(runtime.presented_focus_key(), Some("release-2.9.0"));
        press(&mut runtime, plain_key(rune::Key::Enter));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(runtime.state.selected_release.as_deref(), Some("2.9.0"));
        assert_eq!(
            runtime.presented_focus_key(),
            Some("release-back"),
            "opening a release should focus its first action"
        );

        runtime.update(|state, _| state.set_screen(Screen::Dashboard));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let dashboard = runtime
            .presented_focus_key()
            .expect("dashboard should focus an entry")
            .to_owned();
        assert!(dashboard.starts_with("dashboard-"), "{dashboard}");
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_ne!(
            runtime.presented_focus_key(),
            Some(dashboard.as_str()),
            "Down should move through dashboard entries"
        );
        press(&mut runtime, plain_key(rune::Key::Enter));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert_ne!(
            runtime.state.screen,
            Screen::Dashboard,
            "Return on a dashboard entry should open its destination"
        );
    }

    #[test]
    fn repository_navigation_focuses_files_then_switches_to_pull_requests() {
        let mut runtime = render(fixtures::dashboard);
        let repo = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| repo.name == "Catalog")
            .cloned()
            .expect("fixture repository");
        runtime.update(|state, _| state.open_sidebar_repo(&repo));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }

        assert_eq!(
            runtime.state.repo_mode,
            state::RepoMode::Files,
            "opening a repository starts on Files"
        );
        assert_eq!(
            runtime.state.repo_files_view,
            state::RepoFilesView::Browse,
            "opening a repository starts on Browse"
        );
        assert_eq!(
            runtime.presented_focus_key(),
            Some("input"),
            "opening a repository focuses the Browse search field"
        );
        assert!(runtime.find("repo-mode-switch").is_some());

        click(&mut runtime, "repo-mode-prs");
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(runtime.find("repo-pr-list").is_some());

        let (x, y) = runtime
            .find("repo-open-pr-31915")
            .expect("first repository pull request");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.selected_pr.is_some());
        assert!(runtime.find("pr-detail").is_some());
    }

    #[test]
    fn navigation_keeps_the_new_view_at_its_top() {
        // Baseline: the same repository view with no focus handoff, so nothing can scroll it.
        let mut baseline_state = State::init();
        fixtures::repositories(&mut baseline_state);
        baseline_state.take_pending_focus();
        let mut baseline = Runtime::new(
            baseline_state,
            ui::view,
            (1360.0, 500.0),
            Env::new(true, 1.0),
        );
        baseline.on_key = Some(ui::on_key);
        baseline.frame(0.0);
        let top = baseline
            .presented("screen-repositories")
            .expect("repository screen")
            .0[1];

        let mut runtime = render_sized(fixtures::dashboard, (1360.0, 500.0));
        runtime.update(|state, _| state.set_screen(Screen::Repositories));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let after = runtime
            .presented("screen-repositories")
            .expect("repository screen")
            .0[1];
        assert!(
            (after - top).abs() < 1.0,
            "opening a view should keep its top position: {top} -> {after}"
        );
    }

    #[test]
    fn pull_request_navigation_focuses_the_first_row_and_enter_opens_detail() {
        let mut runtime = render(fixtures::dashboard);
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        runtime.update(|state, _| state.set_screen(Screen::PullRequests));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }

        let order = visible_keys(&runtime.state);
        assert!(order.len() > 2, "fixture needs several pull requests");
        let first_pr = ui::prs::visible_prs(&runtime.state)[0].clone();
        let second_pr = ui::prs::visible_prs(&runtime.state)[1].clone();
        let first = pr_row_key(&runtime.state, &first_pr.project, first_pr.id);
        let second = pr_row_key(&runtime.state, &second_pr.project, second_pr.id);
        assert_eq!(runtime.presented_focus_key(), Some(first.as_str()));

        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(runtime.presented_focus_key(), Some(second.as_str()));

        press(&mut runtime, plain_key(rune::Key::Enter));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some(second_pr.key().as_str())
        );
        assert_eq!(
            runtime.presented_focus_key(),
            Some("pr-copy-branch"),
            "opening the PR detail should focus its first action"
        );
        press(&mut runtime, plain_key(rune::Key::Enter));
        settle(&mut runtime);
        assert!(
            runtime
                .state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.text.contains("copied")),
            "Enter on the focused PR action should run it"
        );
    }

    #[test]
    fn j_and_k_keep_working_while_a_pull_request_row_has_focus() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, _| state.set_screen(Screen::PullRequests));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let order = visible_keys(&runtime.state);
        assert!(order.len() > 2);
        let first_pr = ui::prs::visible_prs(&runtime.state)[0].clone();
        let first = pr_row_key(&runtime.state, &first_pr.project, first_pr.id);
        assert_eq!(runtime.presented_focus_key(), Some(first.as_str()));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[0].as_str()));

        press(&mut runtime, plain_key(rune::Key::Text("j".into())));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[1].as_str()));
        let second_pr = ui::prs::visible_prs(&runtime.state)[1].clone();
        let second = pr_row_key(&runtime.state, &second_pr.project, second_pr.id);
        assert_eq!(runtime.presented_focus_key(), Some(second.as_str()));
        assert_eq!(runtime.state.selected_pr, None);
        press(&mut runtime, plain_key(rune::Key::Text("j".into())));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[2].as_str()));
        press(&mut runtime, plain_key(rune::Key::Text("k".into())));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[1].as_str()));
    }

    #[test]
    fn filter_queries_paint_matches_on_filtered_lists() {
        let mut dashboard = render(fixtures::dashboard);
        dashboard.update(|state, _| state.search = rune::TextEdit::new("catalog"));
        dashboard.frame(1.0 / 60.0);
        assert!(
            dashboard.find("filter-hit-dashboard").is_some(),
            "the dashboard paints the page-filter match it kept visible"
        );

        let mut inbox = render_sized(fixtures::pull_requests_inbox, (1360.0, 860.0));
        inbox.update(|state, _| state.search = rune::TextEdit::new("catalog"));
        inbox.frame(1.0 / 60.0);
        assert!(
            inbox.find("filter-hit-pr-inbox").is_some(),
            "the PR inbox paints a retained row's page-filter match"
        );

        let mut settings = render_sized(fixtures::settings, (1040.0, 680.0));
        settings.update(|state, _| state.settings_search = rune::TextEdit::new("release tracker"));
        settings.frame(1.0 / 60.0);
        assert!(
            settings.find("filter-hit-settings").is_some(),
            "multi-term settings search paints a matching category term"
        );
    }

    #[test]
    fn typing_and_arrows_in_the_page_filter_do_not_move_list_focus() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, _| state.set_screen(Screen::PullRequests));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let before = runtime.state.selected_pr.clone();

        let (x, y) = runtime.find("search").expect("page filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.search.focused);

        press(&mut runtime, plain_key(rune::Key::Down));
        press(&mut runtime, plain_key(rune::Key::Text("j".into())));
        press(&mut runtime, plain_key(rune::Key::Text("k".into())));
        assert_eq!(runtime.state.search.text, "jk");
        assert_eq!(runtime.state.selected_pr, before);
        assert_eq!(
            runtime.presented_focus_key(),
            Some("search"),
            "typing and arrowing inside the filter must keep its focus"
        );
    }

    #[test]
    fn mod_f_focuses_the_page_filter_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::dashboard, size);
            runtime.update(|state, _| state.set_screen(Screen::PullRequests));
            for _ in 0..3 {
                runtime.frame(1.0 / 60.0);
            }
            press(&mut runtime, command_key('f'));
            assert_eq!(runtime.presented_focus_key(), Some("search"), "{size:?}");
            assert!(runtime.state.search.focused, "{size:?}");
            type_text(&mut runtime, "gateway");
            assert_eq!(runtime.state.search.text, "gateway", "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} focusing or filtering the page starts no work"
            );
        }
    }

    #[test]
    fn pr_detail_hides_the_page_filter_and_the_inbox_keeps_it() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            assert!(runtime.state.selected_pr.is_some());
            assert!(
                runtime.find("search").is_none(),
                "an open pull request has no page-wide filter at {size:?}"
            );
            press(&mut runtime, command_key('f'));
            assert!(
                runtime.find("search").is_none(),
                "mod+f does not focus a hidden page filter in PR detail at {size:?}"
            );

            runtime.update(|state, _| state.close_pr());
            for _ in 0..3 {
                runtime.frame(1.0 / 60.0);
            }
            assert!(runtime.state.selected_pr.is_none());
            assert!(
                runtime.find("search").is_some(),
                "closing the pull request restores the repository PR filter at {size:?}"
            );

            let inbox = render_sized(fixtures::pull_requests_inbox, size);
            assert!(
                inbox.find("search").is_some(),
                "the global PR inbox keeps its page filter at {size:?}"
            );
        }
    }

    #[test]
    fn topbar_page_filter_hides_where_the_surface_already_owns_its_filter() {
        let files = render(fixtures::repository_files);
        assert!(files.find("search").is_none());
        assert!(files.find("repo-explorer-search").is_some());

        let run = render(fixtures::pipelines);
        assert!(run.find("screen-run").is_some());
        assert!(run.find("search").is_none());
        assert!(run.find("run-log-search").is_some());

        let settings = render(fixtures::settings);
        assert!(settings.state.settings_open);
        assert!(settings.find("search").is_none());
        assert!(settings.find("settings-search").is_some());

        // The wide pipeline definition still shows the run list next to the detail.
        let definition = render(fixtures::pipelines_detail);
        assert!(definition.find("pipeline-detail").is_some());
        assert!(definition.find("search").is_some());

        // The repository landing state has no list for the page filter to narrow.
        let mut landing = render(fixtures::dashboard);
        landing.update(|state, _| {
            state.selected_repo = None;
            state.screen = Screen::Repositories;
        });
        landing.frame(1.0 / 60.0);
        assert!(landing.find("screen-repositories").is_some());
        assert!(landing.find("search").is_none());
    }

    #[test]
    fn diff_image_viewer_compares_before_and_after_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_image, size);
            let preview = runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.image.as_ref())
                .cloned()
                .expect("fixture image preview");
            assert_eq!(
                preview.base.ready().expect("base image").wait(),
                Ok([64, 40])
            );
            assert_eq!(
                preview.source.ready().expect("source image").wait(),
                Ok([64, 40])
            );
            runtime.frame(1.0 / 60.0);

            assert!(runtime.find("diff-image-body").is_some(), "{size:?}");
            for key in [
                "diff-image-base",
                "diff-image-source",
                "diff-image-base-frame",
                "diff-image-source-frame",
                "diff-image-base-image",
                "diff-image-source-image",
            ] {
                assert!(runtime.find(key).is_some(), "{key} at {size:?}");
            }
            assert_eq!(
                element_role(&runtime, "diff-image-base-image"),
                Some("img"),
                "{size:?}"
            );
            assert_eq!(
                element_role(&runtime, "diff-image-source-image"),
                Some("img"),
                "{size:?}"
            );
            assert_eq!(
                element_label(&runtime, "diff-image-base-image").as_deref(),
                Some("catalog-logo.png"),
                "{size:?}"
            );

            // The image body replaces the text diff controls and never shows a thread filter for
            // a raster change.
            assert!(runtime.find("diff-image-badge").is_some(), "{size:?}");
            assert!(runtime.find("diff-layout-unified").is_none(), "{size:?}");
            assert!(runtime.find("diff-content-diff").is_none(), "{size:?}");
            assert!(
                keyed_prefix_elements(&runtime, "diff-thread-filter-").is_empty(),
                "{size:?}"
            );
            assert!(runtime.find("diff-image-loading").is_none(), "{size:?}");

            // The A/B viewer owns the panes and keeps the existing per-side keys on its content.
            assert!(runtime.find("diff-image-viewer").is_some(), "{size:?}");
            assert!(
                runtime.find("diff-image-viewer:primary-stage").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("diff-image-viewer:secondary-stage").is_some(),
                "{size:?}"
            );
            assert!(runtime.find("diff-image-mode-two-up").is_some(), "{size:?}");
            assert!(runtime.find("diff-image-mode-split").is_some(), "{size:?}");
            assert!(runtime.find("diff-image-zoom-in").is_some(), "{size:?}");
            assert!(runtime.find("diff-image-zoom-out").is_some(), "{size:?}");
            assert!(runtime.find("diff-image-zoom-fit").is_some(), "{size:?}");
            assert_eq!(
                element_text(&runtime, "diff-image-zoom-level").as_deref(),
                Some("100%"),
                "{size:?}"
            );

            let base = keyed_rect(&runtime, "diff-image-base");
            let source = keyed_rect(&runtime, "diff-image-source");
            assert!(
                (base[1] - source[1]).abs() < 2.0,
                "the side labels share a row at every size: {base:?} {source:?}"
            );
            assert!(
                base[0] + base[2] <= source[0] + 0.5,
                "before is left of after: {base:?} {source:?}"
            );
            for key in [
                "diff-image-base",
                "diff-image-source",
                "diff-image-base-frame",
                "diff-image-source-frame",
                "diff-image-viewer",
            ] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[0] >= -0.5
                        && rect[1] >= -0.5
                        && rect[0] + rect[2] <= size.0 + 0.5
                        && rect[1] + rect[3] <= size.1 + 0.5,
                    "{key} overflows {size:?}: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn diff_image_modes_zoom_and_escape_share_one_ab_camera() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_image, size);
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                runtime.state.diff_image_mode(),
                rune_kit::ViewerMode::TwoUp,
                "{size:?}"
            );

            // The split-wipe chip swaps the presentation without replacing the pair or camera.
            click_key(&mut runtime, "diff-image-mode-split");
            assert_eq!(
                runtime.state.diff_image_mode(),
                rune_kit::ViewerMode::SplitWipe,
                "{size:?}"
            );
            assert!(
                runtime.find("diff-image-viewer:wipe-stage").is_some(),
                "the split stage renders at {size:?}"
            );
            assert!(
                runtime.find("diff-image-viewer:primary-stage").is_none(),
                "two-up stages leave at {size:?}"
            );
            assert!(
                runtime.find("diff-image-base-image").is_some(),
                "the base side survives the mode change at {size:?}"
            );
            assert!(
                runtime.find("diff-image-source-image").is_some(),
                "the source side survives the mode change at {size:?}"
            );

            // "2" is the library's two-up shortcut; the app keeps it on two-up rather than the
            // viewer's single mode, which would hide the after side.
            press_text(&mut runtime, "2");
            assert_eq!(
                runtime.state.diff_image_mode(),
                rune_kit::ViewerMode::TwoUp,
                "{size:?}"
            );
            // The library's "1" (single) is remapped through its mode-change callback while the
            // viewer itself owns focus, so a comparison can never lose the after side.
            runtime.update(|_, tx| {
                tx.focus("diff-image-viewer", false);
            });
            press_text(&mut runtime, "1");
            assert_eq!(
                runtime.state.diff_image_mode(),
                rune_kit::ViewerMode::TwoUp,
                "single mode is remapped at {size:?}"
            );
            let fitted_base = keyed_rect(&runtime, "diff-image-base-image");
            let fitted_source = keyed_rect(&runtime, "diff-image-source-image");

            // The explicit zoom control moves the shared camera, so both panes grow together.
            click_key(&mut runtime, "diff-image-zoom-in");
            let camera = runtime.state.diff_image_viewer.viewer.camera();
            assert!(camera.zoom > 1.0, "zoom in moves the camera at {size:?}");
            assert_ne!(
                element_text(&runtime, "diff-image-zoom-level").as_deref(),
                Some("100%"),
                "{size:?}"
            );
            let zoomed_base = keyed_rect(&runtime, "diff-image-base-image");
            let zoomed_source = keyed_rect(&runtime, "diff-image-source-image");
            assert!(
                zoomed_base[2] > fitted_base[2] + 0.5 && zoomed_source[2] > fitted_source[2] + 0.5,
                "both slots zoom together at {size:?}: {fitted_base:?}/{fitted_source:?} -> \
                 {zoomed_base:?}/{zoomed_source:?}"
            );

            // Escape fits a zoomed comparison first and leaves the workspace open.
            runtime.key(rune::KeyEvent {
                key: rune::Key::Escape,
                mods: rune::Mods::default(),
            });
            runtime.frame(0.0);
            assert_eq!(
                runtime.state.diff_image_viewer.viewer.camera().zoom,
                1.0,
                "{size:?}"
            );
            assert!(
                runtime.state.diff_view.is_some(),
                "Escape fits before closing the diff at {size:?}"
            );
            assert_eq!(
                element_text(&runtime, "diff-image-zoom-level").as_deref(),
                Some("100%"),
                "{size:?}"
            );

            // The Fit button is the pointer equivalent.
            click_key(&mut runtime, "diff-image-mode-split");
            click_key(&mut runtime, "diff-image-zoom-in");
            assert!(runtime.state.diff_image_viewer.viewer.camera().zoom > 1.0);
            click_key(&mut runtime, "diff-image-zoom-fit");
            assert_eq!(runtime.state.diff_image_viewer.viewer.camera().zoom, 1.0);
        }
    }

    #[test]
    fn image_viewers_render_in_both_themes_and_sizes() {
        for theme in [state::ThemeChoice::Dark, state::ThemeChoice::Light] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                let mut repo = render_sized_theme(fixtures::repository_image, size, theme);
                repo.frame(1.0 / 60.0);
                assert!(repo.find("artifact-stage").is_some(), "{theme:?} {size:?}");
                assert!(
                    repo.find("repo-explorer-image").is_some(),
                    "{theme:?} {size:?}"
                );
                assert!(
                    repo.find("repo-explorer-image-zoom").is_some(),
                    "{theme:?} {size:?}"
                );
                for key in ["repo-explorer-image-frame", "artifact-stage"] {
                    let rect = keyed_rect(&repo, key);
                    assert!(
                        rect[0] >= -0.5
                            && rect[1] >= -0.5
                            && rect[0] + rect[2] <= size.0 + 0.5
                            && rect[1] + rect[3] <= size.1 + 0.5,
                        "{key} overflows {theme:?} {size:?}: {rect:?}"
                    );
                }

                let mut diff = render_sized_theme(fixtures::diff_viewer_image, size, theme);
                diff.frame(1.0 / 60.0);
                assert!(
                    diff.find("diff-image-viewer").is_some(),
                    "{theme:?} {size:?}"
                );
                assert!(
                    diff.find("diff-image-base-image").is_some(),
                    "{theme:?} {size:?}"
                );
                assert!(
                    diff.find("diff-image-source-image").is_some(),
                    "{theme:?} {size:?}"
                );
                for key in ["diff-image-viewer", "diff-image-body"] {
                    let rect = keyed_rect(&diff, key);
                    assert!(
                        rect[0] >= -0.5
                            && rect[1] >= -0.5
                            && rect[0] + rect[2] <= size.0 + 0.5
                            && rect[1] + rect[3] <= size.1 + 0.5,
                        "{key} overflows {theme:?} {size:?}: {rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn diff_image_added_and_deleted_files_show_one_side() {
        for change_type in ["add", "delete"] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                let mut state = State::init();
                fixtures::diff_viewer_image(&mut state);
                {
                    let view = state.diff_view.as_mut().expect("diff view");
                    let change = view
                        .files
                        .iter_mut()
                        .find(|change| change.path == "/assets/catalog-logo.png")
                        .expect("image change");
                    change.change_type = change_type.into();
                    let preview = view.image.as_mut().expect("image preview");
                    if change_type == "add" {
                        preview.base = crate::state::DiffImageSide::default();
                    } else {
                        preview.source = crate::state::DiffImageSide::default();
                    }
                }
                state.sync_diff_image_viewer();
                let mut runtime = render_state(state, size);
                runtime.frame(1.0 / 60.0);
                if change_type == "add" {
                    assert!(runtime.find("diff-image-base-absent").is_some(), "{size:?}");
                    assert!(
                        runtime.find("diff-image-source-image").is_some(),
                        "{size:?}"
                    );
                } else {
                    assert!(
                        runtime.find("diff-image-source-absent").is_some(),
                        "{size:?}"
                    );
                    assert!(runtime.find("diff-image-base-image").is_some(), "{size:?}");
                }
                // The missing slot keeps its pane, so the present side never grows into it.
                for key in ["diff-image-base-frame", "diff-image-source-frame"] {
                    let rect = keyed_rect(&runtime, key);
                    assert!(
                        rect[2] > 0.0 && rect[0] >= -0.5 && rect[0] + rect[2] <= size.0 + 0.5,
                        "{key} at {size:?}: {rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn diff_image_loading_state_renders_without_fetching() {
        let mut state = State::init();
        fixtures::diff_viewer_image(&mut state);
        {
            let view = state.diff_view.as_mut().expect("diff view");
            view.image = None;
            view.image_loading = false;
            view.image_error = None;
        }
        let runtime = render_state(state, (1360.0, 860.0));
        let view = runtime.state.diff_view.as_ref().expect("diff view");
        assert!(view.image.is_none(), "render must not decode an image");
        assert!(!view.image_loading, "render must not start an image read");
        assert!(runtime.find("diff-image-empty").is_some());
    }

    #[test]
    fn diff_image_stale_reply_is_ignored() {
        let mut state = State::init();
        fixtures::diff_viewer_image(&mut state);
        let (key, request) = {
            let view = state.diff_view.as_mut().expect("diff view");
            view.image = None;
            view.image_loading = true;
            view.image_request += 1;
            (view.key.clone(), view.image_request)
        };
        assert!(!state.apply(crate::state::Msg::DiffImage {
            key,
            request: request.wrapping_sub(1),
            path: "/assets/catalog-logo.png".into(),
            result: Ok(crate::diff::PrImageSides::default()),
        }));
        let view = state.diff_view.as_ref().expect("diff view");
        assert!(view.image.is_none(), "a stale reply never paints");
        assert!(view.image_loading, "the current read is still pending");
    }

    #[test]
    fn mod_f_focuses_the_diff_source_search() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        install_diff_source_browser(&mut runtime);
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-files-toggle");
        click(&mut runtime, "diff-list-source");
        assert!(runtime.find("search").is_some());

        press(&mut runtime, command_key('f'));
        assert_eq!(runtime.presented_focus_key(), Some("search"));
        type_text(&mut runtime, "catalog");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.source.as_ref())
                .map(|source| source.search.text.as_str()),
            Some("catalog")
        );
        assert!(
            runtime.find("filter-hit-diff-source").is_some(),
            "the source tree search paints the matching entry"
        );
    }

    #[test]
    fn mod_f_finds_in_the_selected_diff_and_escape_only_closes_find() {
        let mut runtime = render(fixtures::diff_viewer);
        assert!(runtime.find("diff-view").is_some());

        press(&mut runtime, command_key('f'));
        let view = runtime.state.diff_view.as_ref().expect("diff view");
        assert!(view.find.open);
        assert!(view.find.query.focused);
        assert!(runtime.find("diff-find").is_some());
        assert!(runtime.find("diff-find-input").is_some());
        assert_eq!(
            element_text(&runtime, "diff-find-count").as_deref(),
            Some("")
        );

        type_text(&mut runtime, "builder");
        let count = element_text(&runtime, "diff-find-count").expect("find count");
        assert!(
            count.contains(" / "),
            "expected an active/total count, got {count:?}"
        );
        let before = keyed_prefix_elements(&runtime, "diff-find-hit-")
            .first()
            .and_then(|element| element.key.clone())
            .expect("keyed active match");
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff view")
                .find
                .has_query()
        );

        press(&mut runtime, plain_key(rune::Key::Enter));
        let after = keyed_prefix_elements(&runtime, "diff-find-hit-")
            .first()
            .and_then(|element| element.key.clone())
            .expect("keyed active match after Enter");
        assert_ne!(before, after, "Enter advances to the next active match");

        press(
            &mut runtime,
            rune::KeyEvent {
                key: rune::Key::Enter,
                mods: rune::Mods {
                    shift: true,
                    ..rune::Mods::default()
                },
            },
        );
        assert_eq!(
            keyed_prefix_elements(&runtime, "diff-find-hit-")
                .first()
                .and_then(|element| element.key.clone())
                .as_deref(),
            Some(before.as_str()),
            "Shift+Enter returns to the previous match"
        );

        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(
            !runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff view")
                .find
                .open
        );
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff view")
                .find
                .has_query(),
            "closing keeps the last query for reopening"
        );
        assert!(runtime.find("diff-find-input").is_none());
        assert!(
            keyed_prefix_elements(&runtime, "diff-find-hit-").is_empty(),
            "closing clears the match highlights"
        );
        assert!(
            runtime.find("diff-view").is_some(),
            "the first Escape closes find, not the diff"
        );

        // Reopening restores the retained query and picks an active match again.
        press(&mut runtime, command_key('f'));
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff view")
                .find
                .query
                .text,
            "builder"
        );
        assert!(
            element_text(&runtime, "diff-find-count")
                .as_deref()
                .is_some_and(|count| count.contains(" / "))
        );
        assert!(!keyed_prefix_elements(&runtime, "diff-find-hit-").is_empty());
    }

    #[test]
    fn mod_f_finds_in_the_whole_file_view() {
        let mut runtime = render(fixtures::diff_viewer_file);
        press(&mut runtime, command_key('f'));
        assert!(runtime.find("diff-find-input").is_some());
        type_text(&mut runtime, "Map");
        let count = element_text(&runtime, "diff-find-count").expect("find count");
        assert!(
            count.contains(" / "),
            "whole-file find should count matches"
        );
        assert!(
            !keyed_prefix_elements(&runtime, "diff-find-hit-").is_empty(),
            "whole-file rows carry the active highlight"
        );
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.find("diff-find-input").is_none());
        assert!(runtime.find("diff-whole-file-text").is_some());
    }

    #[test]
    fn mod_f_finds_in_the_split_whole_file_view() {
        let mut runtime = render(fixtures::diff_viewer_file);
        runtime.update(|state, _| state.set_diff_layout(state::DiffLayout::SideBySide));
        runtime.frame(1.0 / 60.0);
        press(&mut runtime, command_key('f'));
        type_text(&mut runtime, "Map");
        assert!(
            element_text(&runtime, "diff-find-count")
                .as_deref()
                .is_some_and(|count| count.contains(" / ")),
            "split whole-file find should count matches"
        );
        assert!(
            !keyed_prefix_elements(&runtime, "diff-find-hit-").is_empty(),
            "the active split whole-file match carries a keyed highlight"
        );
    }

    #[test]
    fn mod_f_finds_in_the_repository_file_preview() {
        let mut runtime = render_sized(fixtures::repository_files, (1040.0, 680.0));
        assert!(runtime.find("repo-explorer-preview-text").is_some());

        press(&mut runtime, command_key('f'));
        let explorer = runtime
            .state
            .selected_repo_ref()
            .and_then(|repo| runtime.state.repo_explorer(repo))
            .expect("repository explorer");
        assert!(explorer.find.open);
        assert!(explorer.find.query.focused);
        assert!(runtime.find("repo-find").is_some());
        assert!(runtime.find("repo-find-input").is_some());
        let preview = keyed_rect(&runtime, "repo-explorer-preview");
        let bar = keyed_rect(&runtime, "repo-find");
        assert!(
            bar[0] >= preview[0] && bar[0] + bar[2] <= preview[0] + preview[2],
            "repo find fits inside the preview at the minimum window: {bar:?} in {preview:?}"
        );

        type_text(&mut runtime, "services");
        let count = element_text(&runtime, "repo-find-count").expect("repo find count");
        assert!(count.contains(" / "), "repo find should count matches");
        assert!(
            !keyed_prefix_elements(&runtime, "repo-find-hit-").is_empty(),
            "repo preview rows carry the active highlight"
        );

        press(&mut runtime, plain_key(rune::Key::Escape));
        let explorer = runtime
            .state
            .selected_repo_ref()
            .and_then(|repo| runtime.state.repo_explorer(repo))
            .expect("repository explorer");
        assert!(!explorer.find.open);
        assert!(runtime.find("repo-find-input").is_none());
        assert!(
            keyed_prefix_elements(&runtime, "repo-find-hit-").is_empty(),
            "closing clears repo find highlights"
        );
        assert!(runtime.find("repo-explorer-preview-text").is_some());

        // Selecting another file resets the whole find state, including the retained query.
        press(&mut runtime, command_key('f'));
        type_text(&mut runtime, "services");
        click(&mut runtime, "repo-explorer-file-/README.md");
        let explorer = runtime
            .state
            .selected_repo_ref()
            .and_then(|repo| runtime.state.repo_explorer(repo))
            .expect("repository explorer");
        assert!(!explorer.find.open);
        assert!(explorer.find.query.text.is_empty());
        assert!(runtime.find("repo-find-input").is_none());
    }

    #[test]
    fn find_scrolls_a_long_repository_preview_to_the_first_active_match() {
        let mut runtime = render_sized(fixtures::repository_files, (1040.0, 680.0));
        runtime.update(|state, _| {
            let repo = state.selected_repo_ref().cloned().expect("fixture repo");
            let explorer = state.ensure_repo_explorer(&repo);
            let selected = explorer.selected.clone().expect("selected file");
            let mut source = String::new();
            for line in 1..=300 {
                if line == 150 {
                    source.push_str("needle in the middle\n");
                } else {
                    source.push_str(&format!("filler line {line}\n"));
                }
            }
            explorer
                .files
                .insert(selected, Arc::new(diff::FileContent::text(source)));
        });
        runtime.frame(1.0 / 60.0);

        press(&mut runtime, command_key('f'));
        type_text(&mut runtime, "needle");
        settle(&mut runtime);
        assert_eq!(
            element_text(&runtime, "repo-find-count").as_deref(),
            Some("1 / 1")
        );
        let viewport = keyed_rect(&runtime, "repo-explorer-preview-scroll");
        let hit = keyed_prefix_elements(&runtime, "repo-find-hit-")
            .first()
            .expect("active highlight")
            .rect;
        let hit_center = hit[1] + hit[3] * 0.5;
        assert!(
            hit_center >= viewport[1] && hit_center <= viewport[1] + viewport[3],
            "find should scroll the active match into the preview viewport: hit {hit:?}, viewport {viewport:?}"
        );
    }

    #[test]
    fn find_survives_content_mode_switches_without_stale_highlights() {
        let mut runtime = render(fixtures::diff_viewer);
        press(&mut runtime, command_key('f'));
        type_text(&mut runtime, "builder");
        assert!(!keyed_prefix_elements(&runtime, "diff-find-hit-").is_empty());

        click(&mut runtime, "diff-content-file");
        assert!(runtime.find("diff-find-input").is_some());
        assert!(
            element_text(&runtime, "diff-find-count")
                .as_deref()
                .is_some_and(|count| count.contains(" / ") || count == "No matches")
        );
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff view")
                .find
                .open
        );

        click(&mut runtime, "diff-content-diff");
        assert!(runtime.find("diff-find-input").is_some());
        assert!(
            !keyed_prefix_elements(&runtime, "diff-find-hit-").is_empty(),
            "returning to the diff recomputes hits and the active match"
        );
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff view")
                .find
                .open
        );
    }

    #[test]
    fn open_find_bar_keeps_diff_view_controls_inside_the_header_at_minimum_size() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        press(&mut runtime, command_key('f'));
        type_text(&mut runtime, "builder");
        assert!(runtime.find("diff-find").is_some());

        let header = keyed_rect(&runtime, "diff-file-header");
        let controls = keyed_rect(&runtime, "diff-view-controls");
        let find = keyed_rect(&runtime, "diff-find");
        assert!(
            controls[0] >= header[0] && controls[0] + controls[2] <= header[0] + header[2],
            "open find must not push the diff controls outside the file header"
        );
        assert!(
            header[0] + header[2] - (controls[0] + controls[2]) < 40.0,
            "diff controls stay right-aligned while find is open"
        );
        assert!(
            header[3] < 110.0,
            "find is its own row under the responsive file header"
        );
        assert!(
            (find[1] - (header[1] + header[3])).abs() < 2.0,
            "find sits directly under the file header"
        );
        assert!(find[0] >= header[0] && find[0] + find[2] <= header[0] + header[2]);
    }

    #[test]
    fn command_palette_keeps_focus_and_blocks_list_navigation() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, _| state.set_screen(Screen::PullRequests));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let before = runtime.state.selected_pr.clone();

        open_palette(&mut runtime);
        assert!(runtime.state.palette.focused);
        assert_eq!(runtime.presented_focus_key(), Some("input"));
        press(&mut runtime, plain_key(rune::Key::Down));
        press(&mut runtime, plain_key(rune::Key::Up));
        press(&mut runtime, plain_key(rune::Key::Text("j".into())));
        assert_eq!(runtime.state.selected_pr, before);
        assert_eq!(runtime.state.palette.text, "j");
        assert!(runtime.state.palette.focused);
    }

    #[test]
    fn history_restores_focus_to_the_first_item_in_each_context() {
        let mut runtime = render(fixtures::dashboard);
        runtime.key(command_key('2'));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let first_pr = ui::prs::visible_prs(&runtime.state)[0].clone();
        let first = pr_row_key(&runtime.state, &first_pr.project, first_pr.id);
        assert_eq!(runtime.presented_focus_key(), Some(first.as_str()));

        runtime.key(command_key('['));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        let dashboard_focus = runtime.presented_focus_key().map(str::to_owned);
        assert!(
            dashboard_focus
                .as_deref()
                .is_some_and(|key| key.starts_with("dashboard-")),
            "Back should focus the dashboard's first entry: {dashboard_focus:?}"
        );

        runtime.key(command_key(']'));
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(runtime.state.screen, Screen::PullRequests);
        assert_eq!(runtime.presented_focus_key(), Some(first.as_str()));
    }

    #[test]
    fn plain_j_and_k_walk_pull_requests_only_without_focus() {
        let mut runtime = render(fixtures::pull_requests);
        runtime.update(|state, _| state.close_pr());
        runtime.frame(0.0);
        assert!(!runtime.state.search.focused);

        let order = visible_keys(&runtime.state);
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[0].as_str()));
        press(&mut runtime, plain_key(rune::Key::Text("j".into())));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[1].as_str()));
        assert_eq!(runtime.state.selected_pr, None);
        press(&mut runtime, plain_key(rune::Key::Text("j".into())));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[2].as_str()));
        press(&mut runtime, plain_key(rune::Key::Text("k".into())));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[1].as_str()));
        for _ in 0..4 {
            press(&mut runtime, plain_key(rune::Key::Text("k".into())));
        }
        assert_eq!(
            runtime.state.pr_cursor.as_deref(),
            Some(order[0].as_str()),
            "previous clamps at the top"
        );
    }

    #[test]
    fn typing_in_the_search_field_never_navigates_but_alt_arrows_do() {
        let mut runtime = render(fixtures::pull_requests);
        runtime.update(|state, _| state.close_pr());
        runtime.frame(0.0);

        let (x, y) = runtime.find("search").expect("page filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.search.focused);

        press(&mut runtime, plain_key(rune::Key::Text("j".into())));
        press(&mut runtime, plain_key(rune::Key::Text("k".into())));
        assert_eq!(runtime.state.search.text, "jk");
        assert_eq!(
            runtime.state.selected_pr, None,
            "plain letters belong to the focused field"
        );
        press(&mut runtime, plain_key(rune::Key::Backspace));
        press(&mut runtime, plain_key(rune::Key::Backspace));
        assert_eq!(runtime.state.search.text, "");

        for ch in "gateway".chars() {
            press(&mut runtime, plain_key(rune::Key::Text(ch.to_string())));
        }
        assert_eq!(runtime.state.search.text, "gateway");
        assert_eq!(runtime.state.selected_pr, None);
        assert!(!visible_keys(&runtime.state).is_empty());

        let order = visible_keys(&runtime.state);
        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[0].as_str()));
        assert_eq!(
            runtime.state.selected_pr, None,
            "preview navigation moves the list cursor, not the detail"
        );
        assert!(
            runtime.state.search.focused,
            "preview navigation must leave filter focus alone"
        );
    }

    #[test]
    fn the_command_palette_swallows_pull_request_navigation_keys() {
        let mut runtime = render(fixtures::pull_requests);
        let before = runtime.state.selected_pr.clone();
        open_palette(&mut runtime);
        assert!(runtime.state.palette_open);

        press(&mut runtime, alt_arrow(rune::Key::Down));
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert!(runtime.state.palette_open);
        assert_eq!(runtime.state.selected_pr, before);

        for ch in "jk".chars() {
            press(&mut runtime, plain_key(rune::Key::Text(ch.to_string())));
        }
        assert_eq!(runtime.state.palette.text, "jk");
        assert_eq!(runtime.state.selected_pr, before);
    }

    #[test]
    fn settings_blocks_pull_request_navigation_keys() {
        let mut runtime = render(fixtures::pull_requests);
        let before = runtime.state.selected_pr.clone();
        runtime.update(|state, _| state.open_settings());
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.settings_open);

        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(runtime.state.selected_pr, before);
        assert!(runtime.state.settings_open);
    }

    #[test]
    fn back_control_restores_the_previous_screen_and_disables_at_the_start() {
        let mut runtime = render(fixtures::dashboard);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(!runtime.state.can_go_back());
        assert!(
            a11y_states(&runtime.accessibility_json(), "nav-back")
                .iter()
                .any(|state| state == "disabled"),
            "Back should start disabled"
        );

        let (x, y) = runtime.find("nav-Pull requests").expect("nav item");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::PullRequests);
        assert!(
            !a11y_states(&runtime.accessibility_json(), "nav-back")
                .iter()
                .any(|state| state == "disabled")
        );

        let (x, y) = runtime.find("nav-back").expect("back control");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(!runtime.state.can_go_back());
        assert!(
            a11y_states(&runtime.accessibility_json(), "nav-back")
                .iter()
                .any(|state| state == "disabled"),
            "Back should be disabled again at the start"
        );
        assert!(runtime.state.can_go_forward());
    }

    #[test]
    fn browser_mouse_buttons_navigate_history() {
        let mut runtime = render(fixtures::dashboard);
        let (x, y) = runtime.find("nav-Pull requests").expect("nav item");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::PullRequests);

        runtime.button_down(700.0, 400.0, rune::PointerButton::Back);
        runtime.button_up(700.0, 400.0, rune::PointerButton::Back);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::Dashboard);

        runtime.button_down(700.0, 400.0, rune::PointerButton::Forward);
        runtime.button_up(700.0, 400.0, rune::PointerButton::Forward);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::PullRequests);
    }

    #[test]
    fn repository_rows_open_the_detail_pane() {
        let mut runtime = render(fixtures::repositories);
        runtime.state.selected_repo = None;
        runtime.state.screen = Screen::Dashboard;
        runtime.frame(1.0 / 60.0);
        let expected = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| repo.name == "Catalog")
            .map(|repo| repo.key())
            .expect("fixture repo");
        let (x, y) = runtime.find("repo-nav-repo-catalog").expect("sidebar repo");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(
            runtime.state.selected_repo.as_deref(),
            Some(expected.as_str())
        );
    }

    #[test]
    fn pull_request_views_and_author_filters_work() {
        let mut runtime = render(fixtures::pull_requests);
        runtime.update(|state, _| state.close_pr());
        runtime.frame(1.0 / 60.0);
        let (x, y) = runtime.find("tab-Awaiting my review").expect("review tab");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.pr_view, state::PrView::Review);

        let (x, y) = runtime
            .find("pr-author-filter-value-trigger")
            .expect("author filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.pr_author_filter.is_open());
        let (x, y) = runtime
            .find("pr-author-filter-option-alex@contoso.com")
            .expect("author option");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.pr_author.as_deref(), Some("alex@contoso.com"));
    }

    #[test]
    fn pull_requests_are_cross_project_grouped_and_filterable() {
        let mut runtime = render(fixtures::pull_requests);
        // The opened PR owns the page; close it to inspect the cross-project inbox itself.
        runtime.update(|state, _| state.close_pr());
        runtime.frame(0.0);
        let platform_project = project_key(&runtime.state, "Platform");
        let mobile_project = project_key(&runtime.state, "Mobile");
        let web_project = project_key(&runtime.state, "Web");
        let platform = pr_row_key(&runtime.state, "Platform", 31915);
        let mobile = pr_row_key(&runtime.state, "Mobile", 1207);
        let web = pr_row_key(&runtime.state, "Web", 812);

        runtime.update(|state, _| {
            state.scope_org = Some("https://dev.azure.com/contoso".into());
            state.scope_project = Some("Platform".into());
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&platform).is_some());
        assert!(
            runtime.find(&mobile).is_some(),
            "pull requests ignore the sidebar project scope"
        );
        assert!(runtime.find(&web).is_some());
        for key in [
            format!("pr-project-{platform_project}"),
            format!("pr-project-{mobile_project}"),
            format!("pr-project-{web_project}"),
        ] {
            assert!(
                runtime.find(&key).is_some(),
                "the list groups rows under project headers: {key}"
            );
        }

        let (x, y) = runtime
            .find("pr-project-filter-value-trigger")
            .expect("project filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let (x, y) = runtime
            .find(&format!("pr-project-filter-option-{mobile_project}"))
            .expect("Mobile project filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.pr_project.as_deref(),
            Some(mobile_project.as_str())
        );
        assert!(runtime.find(&mobile).is_some());
        assert!(runtime.find(&platform).is_none());
        assert!(runtime.find(&web).is_none());
        assert!(
            ui::prs::visible_prs(&runtime.state)
                .iter()
                .all(|pr| pr.project == "Mobile"),
            "navigation sees the same project filter as the list"
        );

        let (x, y) = runtime
            .find("pr-project-filter-value-trigger")
            .expect("project filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let (x, y) = runtime
            .find("pr-project-filter-option-__all__")
            .expect("all projects");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.pr_project.is_none());
        let keys = visible_keys(&runtime.state);
        assert!(keys.len() > 3);
    }

    #[test]
    fn global_pull_request_filters_hide_while_a_pr_is_open() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests, size);
            assert!(runtime.state.selected_pr.is_some(), "{size:?}");
            assert!(runtime.find("pr-filters").is_none(), "{size:?}");
            assert!(
                runtime.find("pr-project-filter-value-trigger").is_none()
                    && runtime.find("pr-repo-filter-value-trigger").is_none()
                    && runtime.find("pr-author-filter-value-trigger").is_none()
                    && runtime.find("pr-sort-select-value-trigger").is_none()
                    && runtime.find("pr-group-select-value-trigger").is_none()
                    && runtime.find("pr-filter-summary").is_none()
                    && runtime.find("pr-keyboard-hint").is_none(),
                "{size:?} no filter or list chrome survives behind the PR detail"
            );

            runtime.update(|state, _| state.close_pr());
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("pr-filters").is_some(), "{size:?}");
            for key in [
                "pr-project-filter-value-trigger",
                "pr-repo-filter-value-trigger",
                "pr-author-filter-value-trigger",
                "pr-sort-select-value-trigger",
                "pr-group-select-value-trigger",
            ] {
                assert!(runtime.find(key).is_some(), "{size:?} {key}");
            }
        }
    }

    #[test]
    fn global_pull_request_filters_are_searchable_selects_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests, size);
            runtime.update(|state, _| state.close_pr());
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} starts no worker work"
            );
            let in_flight = runtime.state.sync.in_flight;

            // The three filters share one row inside the page at both supported sizes.
            let shell = keyed_rect(&runtime, "shell");
            let project = keyed_rect(&runtime, "pr-project-filter-value-trigger");
            let repo = keyed_rect(&runtime, "pr-repo-filter-value-trigger");
            let author = keyed_rect(&runtime, "pr-author-filter-value-trigger");
            assert!(
                (project[1] - repo[1]).abs() < 0.5 && (repo[1] - author[1]).abs() < 0.5,
                "filters share a row at {size:?}: {project:?} {repo:?} {author:?}"
            );
            assert!(
                project[0] < repo[0] && repo[0] < author[0],
                "filters keep Project, Repository, Author order at {size:?}"
            );
            assert!(
                author[0] + author[2] <= shell[0] + shell[2] - 20.0,
                "the filter row does not overflow at {size:?}"
            );

            let platform_project = project_key(&runtime.state, "Platform");
            let mobile_project = project_key(&runtime.state, "Mobile");

            click(&mut runtime, "pr-project-filter-value-trigger");
            assert!(runtime.state.pr_project_filter.is_open(), "{size:?}");
            assert!(
                text_in_keyed_row(
                    &runtime,
                    "Platform (5)",
                    &format!("pr-project-filter-option-{platform_project}")
                ),
                "project options carry their counts at {size:?}"
            );
            assert!(
                text_in_keyed_row(
                    &runtime,
                    "9 pull requests",
                    "pr-project-filter-option-__all__"
                ),
                "the all-projects row carries the total at {size:?}"
            );
            type_text(&mut runtime, "mob");
            assert!(
                runtime
                    .find(&format!("pr-project-filter-option-{mobile_project}"))
                    .is_some(),
                "typing narrows the project options at {size:?}"
            );
            assert!(
                runtime
                    .find(&format!("pr-project-filter-option-{platform_project}"))
                    .is_none(),
                "unmatched project options disappear at {size:?}"
            );
            press(&mut runtime, plain_key(rune::Key::Down));
            press(&mut runtime, plain_key(rune::Key::Enter));
            assert_eq!(
                runtime.state.pr_project.as_deref(),
                Some(mobile_project.as_str()),
                "keyboard selection sets the project at {size:?}"
            );
            assert!(!runtime.state.pr_project_filter.is_open(), "{size:?}");
            assert!(
                ui::prs::visible_prs(&runtime.state)
                    .iter()
                    .all(|pr| pr.project == "Mobile"),
                "the project choice filters the list at {size:?}"
            );

            click(&mut runtime, "pr-project-filter-value-trigger");
            click(&mut runtime, "pr-project-filter-option-__all__");
            assert!(runtime.state.pr_project.is_none(), "{size:?}");

            click(&mut runtime, "pr-repo-filter-value-trigger");
            type_text(&mut runtime, "mobile");
            assert!(
                runtime.find("pr-repo-filter-option-MobileApp").is_some(),
                "typing narrows the repository options at {size:?}"
            );
            assert!(
                runtime.find("pr-repo-filter-option-Catalog").is_none(),
                "unmatched repository options disappear at {size:?}"
            );
            click(&mut runtime, "pr-repo-filter-option-MobileApp");
            assert_eq!(
                runtime.state.pr_repo.as_deref(),
                Some("MobileApp"),
                "the repository choice filters the list at {size:?}"
            );
            assert!(
                ui::prs::visible_prs(&runtime.state)
                    .iter()
                    .all(|pr| pr.repo == "MobileApp"),
                "{size:?}"
            );
            click(&mut runtime, "pr-repo-filter-value-trigger");
            settle(&mut runtime);
            assert!(
                runtime.state.pr_repo_filter.is_open(),
                "reopened repository filter at {size:?}, repo={:?}",
                runtime.state.pr_repo
            );
            assert!(
                runtime.find("pr-repo-filter-option-MobileApp").is_some(),
                "current repository option is still listed at {size:?}"
            );
            click(&mut runtime, "pr-repo-filter-option-MobileApp");
            assert!(
                runtime.state.pr_repo.is_none(),
                "re-selecting the current repository clears it at {size:?}, now {:?}",
                runtime.state.pr_repo
            );

            click(&mut runtime, "pr-author-filter-value-trigger");
            type_text(&mut runtime, "alex");
            assert!(
                runtime
                    .find("pr-author-filter-option-alex@contoso.com")
                    .is_some(),
                "the signed-in author is searchable as Me at {size:?}"
            );
            assert!(
                text_in_keyed_row(&runtime, "Me", "pr-author-filter-option-alex@contoso.com"),
                "the signed-in author shows the Me label at {size:?}"
            );
            assert!(
                runtime
                    .find("pr-author-filter-option-marta.kovac@contoso.com")
                    .is_none(),
                "unmatched author options disappear at {size:?}"
            );
            click(&mut runtime, "pr-author-filter-option-alex@contoso.com");
            assert_eq!(
                runtime.state.pr_author.as_deref(),
                Some("alex@contoso.com"),
                "the author choice filters the list at {size:?}"
            );
            assert!(
                ui::prs::visible_prs(&runtime.state)
                    .iter()
                    .all(|pr| pr.author == "Alex Morgan"),
                "{size:?}"
            );

            // Clearing one filter keeps the others exactly as they were.
            click(&mut runtime, "pr-project-filter-value-trigger");
            click(
                &mut runtime,
                &format!("pr-project-filter-option-{platform_project}"),
            );
            assert_eq!(
                runtime.state.pr_project.as_deref(),
                Some(platform_project.as_str()),
                "{size:?}"
            );
            assert_eq!(
                runtime.state.pr_author.as_deref(),
                Some("alex@contoso.com"),
                "the author filter survives another choice at {size:?}"
            );
            click(&mut runtime, "pr-project-filter-value-trigger");
            click(&mut runtime, "pr-project-filter-option-__all__");
            assert!(runtime.state.pr_project.is_none(), "{size:?}");
            assert_eq!(
                runtime.state.pr_author.as_deref(),
                Some("alex@contoso.com"),
                "clearing the project filter keeps the author filter at {size:?}"
            );
            click(&mut runtime, "pr-author-filter-value-trigger");
            click(&mut runtime, "pr-author-filter-option-__all__");
            assert!(runtime.state.pr_author.is_none(), "{size:?}");

            assert!(
                runtime.state.shared.drain().is_empty(),
                "filter choices start no worker work at {size:?}"
            );
            assert_eq!(
                runtime.state.sync.in_flight, in_flight,
                "filter choices start no sync at {size:?}"
            );
        }
    }

    #[test]
    fn global_pull_request_filter_selects_handle_keyboard_focus_and_escape() {
        let mut runtime = render(fixtures::pull_requests);
        runtime.update(|state, _| state.close_pr());
        runtime.frame(1.0 / 60.0);
        let web_project = project_key(&runtime.state, "Web");

        runtime.update(|_, tx| tx.focus("pr-project-filter-value-trigger", false));
        runtime.frame(1.0 / 60.0);
        press(&mut runtime, plain_key(rune::Key::Text(" ".into())));
        assert!(
            runtime.state.pr_project_filter.is_open(),
            "Space opens a focused filter"
        );
        type_text(&mut runtime, "web");
        press(&mut runtime, plain_key(rune::Key::Down));
        press(&mut runtime, plain_key(rune::Key::Enter));
        assert_eq!(
            runtime.state.pr_project.as_deref(),
            Some(web_project.as_str())
        );

        click(&mut runtime, "pr-project-filter-value-trigger");
        assert!(runtime.state.pr_project_filter.is_open());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(
            !runtime.state.pr_project_filter.is_open(),
            "Escape closes the filter"
        );
        assert_eq!(
            runtime.state.pr_project.as_deref(),
            Some(web_project.as_str()),
            "Escape does not clear the chosen filter"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "keyboard filtering starts no worker work"
        );
    }

    #[test]
    fn pr_keyboard_navigation_matches_grouped_and_filtered_order() {
        let mut runtime = render(fixtures::pull_requests);
        let platform_project = project_key(&runtime.state, "Platform");
        runtime.update(|state, _| {
            state.close_pr();
            state.pr_project = Some(platform_project.clone());
        });
        runtime.frame(1.0 / 60.0);

        let order = visible_keys(&runtime.state);
        assert!(!order.is_empty());
        assert!(
            ui::prs::visible_prs(&runtime.state)
                .iter()
                .all(|pr| pr.project == "Platform"),
            "the filtered list only contains the selected project"
        );
        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[1].as_str()));
        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(runtime.state.pr_cursor.as_deref(), Some(order[2].as_str()));

        runtime.update(|state, _| {
            state.close_pr();
            state.pr_project = None;
        });
        runtime.frame(1.0 / 60.0);
        let prs = ui::prs::visible_prs(&runtime.state);
        let rank: std::collections::HashMap<String, usize> = runtime
            .state
            .sidebar_projects()
            .into_iter()
            .enumerate()
            .map(|(index, project)| (project.key(), index))
            .collect();
        let ranks: Vec<usize> = prs
            .iter()
            .map(|pr| {
                rank.get(&format!("{}|{}", pr.org_url, pr.project))
                    .copied()
                    .unwrap_or(usize::MAX)
            })
            .collect();
        assert!(
            ranks.windows(2).all(|pair| pair[0] <= pair[1]),
            "the visible order is grouped by the same project order the list renders"
        );
        for pair in prs.windows(2).take(2) {
            let first = format!("pr-{}-{}-{}", pair[0].org_url, pair[0].project, pair[0].id);
            let second = format!("pr-{}-{}-{}", pair[1].org_url, pair[1].project, pair[1].id);
            let (_, first_y) = runtime.find(&first).expect("first grouped PR row");
            let (_, second_y) = runtime.find(&second).expect("second grouped PR row");
            assert!(
                second_y > first_y,
                "the rendered list follows the keyboard navigation order"
            );
        }
    }

    #[test]
    fn saving_an_org_persists_project_selection() {
        use crate::model::{Org, Project};
        let mut state = State::init();
        state.org_form.org = Some(Org::new("contoso", "https://dev.azure.com/contoso"));
        state.org_form.projects = vec![
            Project {
                org_url: "https://dev.azure.com/contoso".into(),
                org_name: "contoso".into(),
                name: "Platform".into(),
                id: "p1".into(),
                description: String::new(),
                visibility: "private".into(),
                last_update: None,
                selected: false,
            },
            Project {
                org_url: "https://dev.azure.com/contoso".into(),
                org_name: "contoso".into(),
                name: "Web".into(),
                id: "p2".into(),
                description: String::new(),
                visibility: "private".into(),
                last_update: None,
                selected: false,
            },
        ];
        state.org_form.chosen.insert("Platform".into());
        state.save_org();
        assert_eq!(state.screen, Screen::Dashboard);
        assert!(state.selected.iter().any(|key| key.ends_with("|Platform")));
        assert!(!state.selected.iter().any(|key| key.ends_with("|Web")));
        let persisted = state.db.selected_projects().expect("selected projects");
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].1.name, "Platform");
    }

    #[test]
    fn snapshots_are_cached_and_sync_state_settles() {
        let mut state = State::init();
        fixtures::dashboard(&mut state);
        let snapshot = state
            .snapshots
            .values()
            .next()
            .cloned()
            .expect("fixture snapshot");
        let (org_url, project) = (snapshot.org_url.clone(), snapshot.project.clone());
        state.sync.in_flight = 1;
        assert!(state.apply(state::Msg::Snapshot(Box::new(snapshot))));
        assert_eq!(state.sync.in_flight, 0);
        assert!(state.sync.last_synced.is_some());
        assert!(
            state
                .db
                .load_snapshot(&org_url, &project)
                .expect("cache read")
                .is_some()
        );
    }

    #[test]
    fn triggering_defaults_to_the_last_branch() {
        let mut state = State::init();
        fixtures::pipelines_overview(&mut state);
        let pipeline = state
            .snapshots
            .values()
            .find_map(|snapshot| snapshot.pipelines.iter().find(|p| p.id == 101))
            .cloned()
            .expect("Catalog CI");
        state.begin_trigger(&pipeline);
        let form = state.trigger.as_ref().expect("trigger form");
        assert_eq!(form.branch.text, "main");
        assert_eq!(form.pipeline_name, "Catalog CI");
    }

    #[test]
    fn sidebar_groups_repositories_by_project() {
        let mut runtime = render(fixtures::dashboard);
        assert!(runtime.find("nav-Repositories").is_none());
        let (x, y) = runtime
            .find("repo-nav-repo-catalog")
            .expect("project repository");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert!(runtime.state.selected_repo.is_some());
    }

    #[test]
    fn all_synced_repositories_are_visible_in_the_sidebar() {
        let mut runtime = render(fixtures::repositories);
        for id in [
            "repo-gateway",
            "repo-catalog",
            "repo-shared",
            "repo-storefront",
            "repo-design",
            "repo-mobile-app",
            "repo-mobile-kit",
        ] {
            assert!(
                runtime.find(&format!("repo-nav-{id}")).is_some(),
                "{id} should be visible regardless of favourites"
            );
        }

        // Removing a favourite never hides a synced repository.
        runtime.update(|state, _| {
            state.toggle_favorite(
                "repo",
                "https://dev.azure.com/contoso",
                "Platform",
                "repo-catalog",
                "Catalog",
            )
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-nav-repo-catalog").is_some());
        assert!(runtime.find("repo-nav-repo-design").is_some());

        // The sync selection still filters the sidebar.
        let names: Vec<String> = runtime
            .state
            .snapshot("https://dev.azure.com/contoso", "Platform")
            .expect("Platform snapshot")
            .repos
            .iter()
            .map(|repo| repo.name.clone())
            .collect();
        runtime.update(|state, _| {
            state.set_repo_synced(
                "https://dev.azure.com/contoso",
                "Platform",
                "GatewayApi",
                false,
                &names,
            )
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-nav-repo-gateway").is_none());
        assert!(runtime.find("repo-nav-repo-catalog").is_some());
    }

    #[test]
    fn sidebar_filter_narrows_auto_expands_and_restores_collapse() {
        let mut runtime = render(fixtures::dashboard);
        click(&mut runtime, "sidebar-project-toggle-proj-platform");
        assert!(
            runtime.find("repo-nav-repo-catalog").is_none(),
            "collapse first so the filter has to expand the project"
        );

        click(&mut runtime, "sidebar-repo-filter");
        type_text(&mut runtime, "gate");
        assert_eq!(runtime.state.sidebar_filter.text, "gate");
        assert!(
            runtime.find("repo-nav-repo-gateway").is_some(),
            "a matching repository is visible even though the project was collapsed"
        );
        assert!(runtime.find("repo-nav-repo-catalog").is_none());
        assert!(
            runtime.find("sidebar-project-toggle-proj-web").is_none(),
            "projects without a match are hidden"
        );

        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.state.sidebar_filter.text.is_empty());
        assert!(
            runtime.find("repo-nav-repo-catalog").is_none(),
            "the persisted collapse state returns when the filter clears"
        );
    }

    #[test]
    fn sidebar_pinned_facet_lists_pinned_repos_and_pipelines() {
        let mut runtime = render(fixtures::dashboard);
        click(&mut runtime, "sidebar-filter-pinned");
        assert!(runtime.state.sidebar_pinned_only);
        assert!(runtime.find("repo-nav-repo-catalog").is_some());
        assert!(runtime.find("repo-nav-repo-storefront").is_some());
        assert!(runtime.find("repo-nav-repo-gateway").is_none());

        let favourite = runtime
            .state
            .favorites
            .iter()
            .find(|favourite| favourite.kind == "pipeline")
            .cloned()
            .expect("pipeline favourite");
        assert!(
            runtime
                .find(&format!("sidebar-favourite-{}", favourite.key()))
                .is_some(),
            "pinned pipelines stay reachable under the Pinned facet"
        );

        click(&mut runtime, "sidebar-filter-all");
        assert!(!runtime.state.sidebar_pinned_only);
        assert!(runtime.find("repo-nav-repo-gateway").is_some());
    }

    #[test]
    fn sidebar_keyboard_walk_toggles_and_filters() {
        let mut runtime = render(fixtures::dashboard);
        let project_key = "https://dev.azure.com/contoso|Platform";
        hover(&mut runtime, "sidebar-project-toggle-proj-platform");
        click(&mut runtime, "sidebar-project-toggle-proj-platform");
        assert!(runtime.state.is_sidebar_project_collapsed(project_key));

        press(&mut runtime, plain_key(rune::Key::Right));
        assert!(!runtime.state.is_sidebar_project_collapsed(project_key));
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(
            runtime.presented_focus_key(),
            Some("repo-nav-repo-catalog"),
            "Down walks from the project header to its first repository"
        );
        press(&mut runtime, plain_key(rune::Key::Left));
        assert_eq!(
            runtime.presented_focus_key(),
            Some("sidebar-project-toggle-proj-platform"),
            "Left returns a repository to its project header"
        );
        press(&mut runtime, plain_key(rune::Key::Enter));
        assert!(runtime.state.is_sidebar_project_collapsed(project_key));
        press(&mut runtime, plain_key(rune::Key::Right));
        assert!(!runtime.state.is_sidebar_project_collapsed(project_key));
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(
            runtime.presented_focus_key(),
            Some("repo-nav-repo-catalog"),
            "Down walks into the expanded project"
        );

        press(&mut runtime, plain_key(rune::Key::Text("g".into())));
        assert_eq!(runtime.state.sidebar_filter.text, "g");
        assert_eq!(
            runtime.presented_focus_key(),
            Some("sidebar-repo-filter"),
            "typing on a tree row starts the filter without navigating"
        );
    }

    #[test]
    fn sidebar_alt_arrows_reorder_the_focused_repository() {
        let mut runtime = render(fixtures::dashboard);
        hover(&mut runtime, "sidebar-project-toggle-proj-platform");
        click(&mut runtime, "sidebar-project-toggle-proj-platform");
        click(&mut runtime, "sidebar-project-toggle-proj-platform");
        press(&mut runtime, plain_key(rune::Key::Down));
        assert_eq!(runtime.presented_focus_key(), Some("repo-nav-repo-catalog"));

        press(&mut runtime, alt_arrow(rune::Key::Down));
        let repos = runtime
            .state
            .sidebar_repos("https://dev.azure.com/contoso", "Platform");
        let names: Vec<&str> = repos.iter().map(|repo| repo.name.as_str()).collect();
        assert_eq!(names, ["GatewayApi", "Catalog", "Shared"]);

        press(&mut runtime, plain_key(rune::Key::Left));
        assert_eq!(
            runtime.presented_focus_key(),
            Some("sidebar-project-toggle-proj-platform")
        );
        press(&mut runtime, alt_arrow(rune::Key::Down));
        let projects: Vec<String> = runtime
            .state
            .sidebar_projects()
            .iter()
            .map(|project| project.name.clone())
            .collect();
        assert_eq!(projects, ["Web", "Platform", "Mobile"]);
    }

    #[test]
    fn sidebar_star_pins_without_opening_the_repository() {
        let mut runtime = render(fixtures::dashboard);
        hover(&mut runtime, "repo-nav-repo-gateway");
        click(&mut runtime, "sidebar-repo-favourite-repo-gateway");
        assert!(runtime.state.is_favorite(
            "repo",
            "https://dev.azure.com/contoso",
            "Platform",
            "repo-gateway"
        ));
        assert_eq!(
            runtime.state.screen,
            Screen::Dashboard,
            "the nested star action must not bubble to the row's open action"
        );
    }

    #[test]
    fn sidebar_row_menus_open_and_pin() {
        let mut runtime = render_sized(fixtures::dashboard, (1360.0, 860.0));
        hover(&mut runtime, "sidebar-project-toggle-proj-platform");
        click(&mut runtime, "sidebar-project-more-proj-platform");
        assert!(runtime.find("sidebar-menu-card").is_some());
        click(&mut runtime, "sidebar-menu-close");
        assert!(runtime.find("sidebar-menu-card").is_none());

        hover(&mut runtime, "repo-nav-repo-gateway");
        click(&mut runtime, "sidebar-repo-more-repo-gateway");
        assert!(runtime.find("sidebar-menu-card").is_some());
        click(&mut runtime, "sidebar-menu-favourite");
        assert!(runtime.state.is_favorite(
            "repo",
            "https://dev.azure.com/contoso",
            "Platform",
            "repo-gateway"
        ));
    }

    #[test]
    fn rail_repositories_popover_filters_and_opens_a_repository() {
        let mut runtime = render(fixtures::sidebar_collapsed);
        click(&mut runtime, "rail-nav-repositories");
        settle(&mut runtime);
        assert!(runtime.find("rail-repos-card").is_some());
        assert_eq!(
            runtime.presented_focus_key(),
            Some("sidebar-repo-filter"),
            "the rail jump list focuses its filter"
        );

        type_text(&mut runtime, "gate");
        settle(&mut runtime);
        assert_eq!(runtime.state.sidebar_filter.text, "gate");
        assert!(
            runtime.find("rail-repo-nav-repo-gateway").is_some(),
            "the filtered repository row should render"
        );
        assert!(
            runtime.presented("rail-repo-nav-repo-gateway").is_some(),
            "the filtered repository row should be hit-testable, not clipped"
        );
        click(&mut runtime, "rail-repo-nav-repo-gateway");
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(
            runtime.state.selected_repo.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|repo-gateway")
        );
        assert!(runtime.find("rail-repos-card").is_none());
    }

    #[test]
    fn rail_workspace_popover_opens_from_the_footer() {
        let mut runtime = render(fixtures::sidebar_collapsed);
        click(&mut runtime, "sidebar-rail-workspace");
        assert!(runtime.find("workspace-menu-card").is_some());
        assert_eq!(
            runtime.presented_focus_key(),
            Some("workspace-menu-close"),
            "the rail Workspace popover takes focus so Escape and Tab work"
        );
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.find("workspace-menu-card").is_none());
    }

    #[test]
    fn workspace_popover_closes_on_escape() {
        let mut runtime = render(fixtures::dashboard);
        click(&mut runtime, "sidebar-workspace-toggle");
        assert!(runtime.find("workspace-menu-card").is_some());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(
            runtime.find("workspace-menu-card").is_none(),
            "Escape closes the Workspace popover"
        );
    }

    #[test]
    fn rail_repositories_popover_closes_on_escape() {
        let mut runtime = render(fixtures::sidebar_collapsed);
        click(&mut runtime, "rail-nav-repositories");
        assert!(runtime.find("rail-repos-card").is_some());
        assert_eq!(runtime.presented_focus_key(), Some("sidebar-repo-filter"));
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(
            runtime.find("rail-repos-card").is_none(),
            "Escape from the focused filter closes the rail jump list"
        );
    }

    #[test]
    fn sidebar_projects_collapse_and_expand() {
        let mut runtime = render(fixtures::repositories);
        let project_key = "https://dev.azure.com/contoso|Platform";
        assert!(!runtime.state.is_sidebar_project_collapsed(project_key));
        assert!(runtime.find("repo-nav-repo-catalog").is_some());

        let (x, y) = runtime
            .find("sidebar-project-toggle-proj-platform")
            .expect("Platform header");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.is_sidebar_project_collapsed(project_key));
        assert!(runtime.find("repo-nav-repo-catalog").is_none());
        assert!(
            runtime
                .find("sidebar-project-toggle-proj-platform")
                .is_some()
        );
        assert!(
            runtime
                .find("sidebar-project-count-proj-platform")
                .is_some()
        );

        let payload = runtime
            .state
            .db
            .pref("collapsed_sidebar_projects")
            .expect("pref read")
            .expect("collapsed pref");
        let collapsed: Vec<String> = serde_json::from_str(&payload).expect("collapsed JSON");
        assert!(collapsed.iter().any(|key| key == project_key));

        let (x, y) = runtime
            .find("sidebar-project-toggle-proj-platform")
            .expect("Platform header");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.is_sidebar_project_collapsed(project_key));
        assert!(runtime.find("repo-nav-repo-catalog").is_some());
    }

    #[test]
    fn sidebar_resizes_with_drag_clamps_and_persists_width() {
        let mut runtime = render(fixtures::repositories);
        assert_eq!(runtime.state.sidebar_width, state::SIDEBAR_WIDTH_DEFAULT);
        let topbar_before = keyed_rect(&runtime, "topbar")[2];

        let (x, y) = runtime.find("sidebar-splitter").expect("sidebar splitter");
        runtime.pointer_down(x, y);
        runtime.pointer_move(x + 64.0, y);
        runtime.pointer_up(x + 64.0, y);
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.state.sidebar_width > state::SIDEBAR_WIDTH_DEFAULT,
            "dragging right should widen the sidebar"
        );
        assert!(
            keyed_rect(&runtime, "topbar")[2] < topbar_before,
            "the content column should lose the width the sidebar gained"
        );
        assert_eq!(
            runtime
                .state
                .db
                .pref("sidebar_width")
                .expect("pref")
                .and_then(|value| value.parse::<f32>().ok()),
            Some(runtime.state.sidebar_width),
            "the width is written when the drag ends"
        );

        let (x, y) = runtime.find("sidebar-splitter").expect("sidebar splitter");
        runtime.pointer_down(x, y);
        runtime.pointer_move(x - 900.0, y);
        runtime.pointer_up(x - 900.0, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.sidebar_width, state::SIDEBAR_WIDTH_MIN);
        assert_eq!(
            runtime
                .state
                .db
                .pref("sidebar_width")
                .expect("pref")
                .and_then(|value| value.parse::<f32>().ok()),
            Some(state::SIDEBAR_WIDTH_MIN)
        );

        let (x, y) = runtime.find("sidebar-splitter").expect("sidebar splitter");
        runtime.pointer_down(x, y);
        runtime.pointer_move(x + 900.0, y);
        runtime.pointer_up(x + 900.0, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.sidebar_width, state::SIDEBAR_WIDTH_MAX);
        assert_eq!(
            runtime
                .state
                .db
                .pref("sidebar_width")
                .expect("pref")
                .and_then(|value| value.parse::<f32>().ok()),
            Some(state::SIDEBAR_WIDTH_MAX)
        );
    }

    #[test]
    fn sidebar_header_has_its_own_collapse_button_without_the_app_name() {
        let mut runtime = render(fixtures::dashboard);
        assert!(runtime.find("sidebar-header-toggle").is_some());
        assert!(
            !has_text(&runtime, "DevBridge"),
            "the sidebar header no longer repeats the app name"
        );
        click(&mut runtime, "sidebar-header-toggle");
        assert!(runtime.state.sidebar_collapsed);
        assert!(runtime.find("sidebar-rail-expand").is_some());
    }

    #[test]
    fn sidebar_collapse_frees_content_and_persists() {
        let mut runtime = render(fixtures::repositories);
        let expanded_width = keyed_rect(&runtime, "topbar")[2];
        assert!(runtime.find("sidebar-repo-list").is_some());

        let (x, y) = runtime
            .find("sidebar-header-toggle")
            .expect("sidebar collapse");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.sidebar_collapsed);
        assert_eq!(
            runtime.state.db.pref("sidebar_collapsed").expect("pref"),
            Some("1".into())
        );
        let collapsed_width = keyed_rect(&runtime, "topbar")[2];
        assert!(
            collapsed_width > expanded_width + 150.0,
            "collapsing must hand the sidebar width to content: {expanded_width} -> {collapsed_width}"
        );
        assert!(
            runtime.find("sidebar-repo-list").is_none(),
            "the full sidebar is replaced, not left as a blank column"
        );
        assert!(runtime.find("sidebar-rail-expand").is_some());
        assert_eq!(
            runtime.find("topbar-title").map(|_| ()),
            Some(()),
            "the topbar remains available while collapsed"
        );

        let (x, y) = runtime.find("sidebar-rail-expand").expect("rail expand");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.sidebar_collapsed);
        assert_eq!(
            runtime.state.db.pref("sidebar_collapsed").expect("pref"),
            Some("0".into())
        );
        assert!(runtime.find("sidebar-repo-list").is_some());
        assert!(
            (keyed_rect(&runtime, "topbar")[2] - expanded_width).abs() < 1.0,
            "expanding restores the persisted width"
        );
    }

    #[test]
    fn sidebar_rail_keeps_navigation_at_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repositories, size);
            click(&mut runtime, "sidebar-header-toggle");
            assert!(runtime.state.sidebar_collapsed);
            assert_eq!(
                runtime.presented_focus_key(),
                Some("sidebar-rail-expand"),
                "the rail expand control keeps focus after collapsing at {size:?}"
            );

            let rail_keys = [
                "rail-nav-dashboard",
                "rail-nav-pull-requests",
                "rail-nav-pipelines",
                "rail-nav-releases",
            ];
            for key in rail_keys {
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} at {size:?}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= size.0,
                    "{key} overflows the window at {size:?}: {rect:?}"
                );
            }
            assert!(
                runtime.find("sidebar-repo-list").is_none(),
                "the repository tree is gone while collapsed"
            );

            click(&mut runtime, "rail-nav-pull-requests");
            assert_eq!(runtime.state.screen, Screen::PullRequests);
            assert_eq!(
                element_text(&runtime, "topbar-title").as_deref(),
                Some("Pull requests")
            );

            click(&mut runtime, "sidebar-rail-expand");
            assert!(!runtime.state.sidebar_collapsed);
            assert!(runtime.find("sidebar-repo-list").is_some());
            assert_eq!(runtime.state.screen, Screen::PullRequests);

            let topbar = keyed_rect(&runtime, "topbar");
            assert!(
                topbar[0] >= state::SIDEBAR_WIDTH_DEFAULT,
                "the full sidebar is back at {size:?}"
            );
        }
    }

    #[test]
    fn sidebar_shortcut_toggles_without_eating_typed_b() {
        let mut runtime = render(fixtures::dashboard);
        click(&mut runtime, "search");
        type_text(&mut runtime, "b");
        assert_eq!(runtime.state.search.text, "b");
        assert!(
            !runtime.state.sidebar_collapsed,
            "typing a plain b must not toggle the sidebar"
        );

        press(&mut runtime, mod_b_key());
        assert!(runtime.state.sidebar_collapsed);
        assert!(runtime.find("rail-nav-dashboard").is_some());
        assert_eq!(
            runtime.presented_focus_key(),
            Some("sidebar-rail-expand"),
            "the shortcut parks focus on the visible rail expand control"
        );

        // The same chord expands the sidebar again from the keyboard.
        press(&mut runtime, mod_b_key());
        assert!(!runtime.state.sidebar_collapsed);
        assert!(runtime.find("sidebar-repo-list").is_some());

        assert!(
            ui::SHORTCUTS
                .iter()
                .any(|(chord, label)| *chord == "mod+b"
                    && *label == "Collapse or expand the sidebar"),
            "the shortcut sheet advertises the sidebar toggle"
        );
    }

    #[test]
    fn sidebar_widths_fit_the_minimum_window() {
        for width in [
            state::SIDEBAR_WIDTH_MIN,
            state::SIDEBAR_WIDTH_DEFAULT,
            state::SIDEBAR_WIDTH_MAX,
        ] {
            let mut runtime = render_sized(fixtures::repositories, (1040.0, 680.0));
            runtime.update(|state, _| state.set_sidebar_width(width));
            assert_eq!(runtime.state.sidebar_width, width);
            for _ in 0..30 {
                runtime.frame(1.0 / 60.0);
            }
            let topbar = keyed_rect(&runtime, "topbar");
            assert!(
                (topbar[0] - (width + state::SIDEBAR_SPLITTER_WIDTH)).abs() < 1.0,
                "content starts after the sidebar and splitter at width {width}: {:?}",
                topbar
            );
            for key in ["repo-explorer", "sidebar-splitter", "sidebar-repo-list"] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= 1040.0,
                    "{key} overflows the minimum window at width {width}: {rect:?}"
                );
            }

            click(&mut runtime, "sidebar-header-toggle");
            let collapsed = keyed_rect(&runtime, "topbar");
            assert!(
                (collapsed[0] - state::SIDEBAR_RAIL_WIDTH).abs() < 1.0,
                "the rail keeps the content at the minimum window: {collapsed:?}"
            );
            assert!(
                (collapsed[2] - (1040.0 - state::SIDEBAR_RAIL_WIDTH)).abs() < 1.0,
                "the rail hands the rest of the minimum window to content: {collapsed:?}"
            );
            assert!(collapsed[2] > topbar[2] + 100.0);
        }
    }

    #[test]
    fn sidebar_header_and_facet_controls_fit_the_minimum_width() {
        let mut runtime = render_sized(fixtures::dashboard, (1040.0, 680.0));
        runtime.update(|state, _| state.set_sidebar_width(state::SIDEBAR_WIDTH_MIN));
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let filter = keyed_rect(&runtime, "sidebar-repo-filter");
        let toggle = keyed_rect(&runtime, "sidebar-header-toggle");
        assert!(
            filter[2] > 40.0,
            "the filter stays usable at the minimum width: {filter:?}"
        );
        assert!(
            filter[0] + filter[2] <= toggle[0],
            "the filter and collapse control do not overlap: {filter:?} {toggle:?}"
        );
        for key in [
            "sidebar-filter-all",
            "sidebar-filter-pinned",
            "sidebar-workspace-toggle",
        ] {
            let rect = keyed_rect(&runtime, key);
            assert!(
                rect[0] >= 0.0 && rect[0] + rect[2] <= state::SIDEBAR_WIDTH_MIN,
                "{key} overflows the minimum sidebar: {rect:?}"
            );
        }
    }

    #[test]
    fn sidebar_max_width_keeps_each_screen_inside_the_minimum_window() {
        for (name, scene, screen_key) in [
            (
                "dashboard",
                fixtures::dashboard as fn(&mut State),
                "screen-dashboard",
            ),
            ("repositories", fixtures::repositories, "repo-readme"),
            ("pull-requests", fixtures::pull_requests_inbox, "screen-prs"),
            (
                "pipelines",
                fixtures::pipelines_overview,
                "screen-pipelines",
            ),
            ("releases", fixtures::releases, "screen-releases"),
        ] {
            let mut runtime = render_sized(scene, (1040.0, 680.0));
            runtime.update(|state, _| state.set_sidebar_width(state::SIDEBAR_WIDTH_MAX));
            for _ in 0..30 {
                runtime.frame(1.0 / 60.0);
            }
            for key in ["topbar", "search", screen_key] {
                if key == "search" && name == "repositories" {
                    assert!(
                        runtime.find(key).is_none(),
                        "the repository Files browser hides the page filter"
                    );
                    continue;
                }
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{name}: missing {key}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= 1040.0,
                    "{name}: {key} overflows the minimum window at the widest sidebar: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn dragging_reorders_projects_and_repositories() {
        let mut runtime = render(fixtures::repositories);
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }

        // Projects start Platform, Web, Mobile. Move Mobile after Platform by dropping it in
        // Platform's lower half (the whole block is the sortable row, so its midpoint decides
        // before/after).
        let (from_x, from_y) = runtime
            .find("sidebar-project-grip-proj-mobile")
            .expect("Mobile grip");
        let (to_x, to_y) = runtime
            .find("repo-nav-repo-shared")
            .expect("Platform's last repository row");
        runtime.pointer_down(from_x, from_y);
        runtime.pointer_move(to_x, to_y);
        runtime.pointer_up(to_x, to_y);
        runtime.frame(1.0 / 60.0);
        let names: Vec<String> = runtime
            .state
            .sidebar_projects()
            .iter()
            .map(|project| project.name.clone())
            .collect();
        assert_eq!(names, ["Platform", "Mobile", "Web"]);
        assert!(
            !runtime
                .state
                .is_sidebar_project_collapsed("https://dev.azure.com/fabrikam|Mobile"),
            "dragging a grip must not toggle the project"
        );

        // Refresh the captured rectangles for the new positions, then drag Shared after
        // Catalog inside Platform.
        for _ in 0..2 {
            runtime.frame(1.0 / 60.0);
        }
        let selected_before = runtime.state.selected_repo.clone();
        let (from_x, from_y) = runtime
            .find("sidebar-repo-grip-repo-shared")
            .expect("Shared grip");
        let (to_x, to_y) = runtime.find("repo-nav-repo-catalog").expect("Catalog row");
        runtime.pointer_down(from_x, from_y);
        runtime.pointer_move(to_x, to_y);
        runtime.pointer_up(to_x, to_y);
        runtime.frame(1.0 / 60.0);
        let repos: Vec<String> = runtime
            .state
            .sidebar_repos("https://dev.azure.com/contoso", "Platform")
            .iter()
            .map(|repo| repo.name.clone())
            .collect();
        assert_eq!(repos, ["Catalog", "Shared", "GatewayApi"]);
        assert_eq!(
            runtime.state.selected_repo, selected_before,
            "dragging a grip must not navigate"
        );

        // A repository dropped on another project is ignored; order does not change.
        for _ in 0..2 {
            runtime.frame(1.0 / 60.0);
        }
        let (from_x, from_y) = runtime
            .find("sidebar-repo-grip-repo-shared")
            .expect("Shared grip");
        let (to_x, to_y) = runtime
            .find("repo-nav-repo-storefront")
            .expect("Storefront row");
        runtime.pointer_down(from_x, from_y);
        runtime.pointer_move(to_x, to_y);
        runtime.pointer_up(to_x, to_y);
        runtime.frame(1.0 / 60.0);
        let repos: Vec<String> = runtime
            .state
            .sidebar_repos("https://dev.azure.com/contoso", "Platform")
            .iter()
            .map(|repo| repo.name.clone())
            .collect();
        assert_eq!(
            repos,
            ["Catalog", "Shared", "GatewayApi"],
            "cross-project drops are ignored"
        );

        let payload = runtime
            .state
            .db
            .pref("sidebar_repo_order")
            .expect("pref read")
            .expect("repo order pref");
        let order: std::collections::HashMap<String, Vec<String>> =
            serde_json::from_str(&payload).expect("repo order JSON");
        assert_eq!(
            order
                .get("https://dev.azure.com/contoso|Platform")
                .expect("Platform order"),
            &["Catalog", "Shared", "GatewayApi"]
        );
    }

    #[test]
    fn sidebar_drag_with_continuous_motion_commits_and_keeps_every_row_mounted() {
        let mut runtime = render(fixtures::repositories);
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let (from_x, from_y) = runtime
            .find("sidebar-repo-grip-repo-shared")
            .expect("Shared grip");
        let rect = keyed_rect(&runtime, "repo-nav-repo-gateway");
        let (to_x, to_y) = (rect[0] + rect[2] / 2.0, rect[1] + 4.0);
        runtime.pointer_down(from_x, from_y);
        for step in 1..=8 {
            let t = step as f32 / 8.0;
            runtime.pointer_move(from_x + (to_x - from_x) * t, from_y + (to_y - from_y) * t);
            runtime.frame(1.0 / 60.0);
        }
        runtime.pointer_up(to_x, to_y);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let names: Vec<String> = runtime
            .state
            .sidebar_repos("https://dev.azure.com/contoso", "Platform")
            .iter()
            .map(|repo| repo.name.clone())
            .collect();
        assert_eq!(names, ["Catalog", "Shared", "GatewayApi"]);
        for repo in ["repo-catalog", "repo-gateway", "repo-shared"] {
            assert!(
                runtime.find(&format!("repo-nav-{repo}")).is_some(),
                "{repo} stays mounted after the drop"
            );
        }
    }

    #[test]
    fn sidebar_reorder_under_a_filter_persists_without_losing_rows() {
        let mut runtime = render(fixtures::repositories);
        runtime.update(|state, _| {
            // Matches GatewayApi and Shared, never Platform, so Catalog is filtered out.
            state.sidebar_filter = rune::TextEdit::new("e");
        });
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(runtime.find("repo-nav-repo-gateway").is_some());
        assert!(runtime.find("repo-nav-repo-shared").is_some());
        assert!(
            runtime.find("repo-nav-repo-catalog").is_none(),
            "the filter hides Catalog from the tree"
        );
        let persisted_before = runtime
            .state
            .db
            .pref("sidebar_repo_order")
            .expect("pref read");
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(
            runtime
                .state
                .db
                .pref("sidebar_repo_order")
                .expect("pref read"),
            persisted_before,
            "rendering the filtered tree never rewrites the persisted order"
        );

        // Drag Shared above GatewayApi while only those two rows are visible.
        let (from_x, from_y) = runtime
            .find("sidebar-repo-grip-repo-shared")
            .expect("Shared grip");
        // Drop in GatewayApi's upper half so the landing gap is before it.
        let rect = keyed_rect(&runtime, "repo-nav-repo-gateway");
        let (to_x, to_y) = (rect[0] + rect[2] / 2.0, rect[1] + 4.0);
        runtime.pointer_down(from_x, from_y);
        runtime.pointer_move(to_x, to_y);
        runtime.pointer_up(to_x, to_y);
        runtime.frame(1.0 / 60.0);

        // The hidden repository keeps its reversed position behind the visible pair.
        runtime.update(|state, _| state.sidebar_filter = rune::TextEdit::default());
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        let names: Vec<String> = runtime
            .state
            .sidebar_repos("https://dev.azure.com/contoso", "Platform")
            .iter()
            .map(|repo| repo.name.clone())
            .collect();
        assert_eq!(names, ["Catalog", "Shared", "GatewayApi"]);
        let rows = keyed_prefix_elements(&runtime, "repo-nav-");
        let mut keys: Vec<String> = rows.iter().filter_map(|row| row.key.clone()).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(
            keys.len(),
            rows.len(),
            "no row is duplicated by the filtered reorder"
        );
        for repo in &names {
            let key = format!(
                "repo-nav-{}",
                runtime
                    .state
                    .sidebar_repos("https://dev.azure.com/contoso", "Platform")
                    .iter()
                    .find(|candidate| &candidate.name == repo)
                    .expect("repository")
                    .id
            );
            assert_eq!(
                keys.iter().filter(|candidate| *candidate == &key).count(),
                1,
                "{repo} shows exactly once"
            );
        }

        let payload = runtime
            .state
            .db
            .pref("sidebar_repo_order")
            .expect("pref read")
            .expect("repo order pref");
        let order: std::collections::HashMap<String, Vec<String>> =
            serde_json::from_str(&payload).expect("repo order JSON");
        assert_eq!(
            order
                .get("https://dev.azure.com/contoso|Platform")
                .expect("Platform order"),
            &["Catalog", "Shared", "GatewayApi"]
        );
    }

    #[test]
    fn sidebar_project_reorder_survives_the_pinned_facet() {
        let mut runtime = render(fixtures::repositories);
        // Pin one repository in each of two projects so the Pinned facet shows both blocks and
        // hides Web (which has no pinned row).
        // Catalog is pinned by the fixture; pin MobileApp so Platform and Mobile both show.
        runtime.update(|state, _| {
            state.toggle_favorite(
                "repo",
                "https://dev.azure.com/fabrikam",
                "Mobile",
                "repo-mobile-app",
                "MobileApp",
            );
            state.sidebar_pinned_only = true;
        });
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(runtime.find("repo-nav-repo-catalog").is_some());
        assert!(runtime.find("repo-nav-repo-mobile-app").is_some());
        assert_eq!(
            keyed_prefix_elements(&runtime, "sidebar-project-toggle-").len(),
            3,
            "each project with a pinned repository keeps its block"
        );

        // Drag Mobile above Platform by dropping in Platform's upper edge band.
        let (from_x, from_y) = runtime
            .find("sidebar-project-grip-proj-mobile")
            .expect("Mobile grip");
        let rect = keyed_rect(&runtime, "sidebar-project-toggle-proj-platform");
        let (to_x, to_y) = (rect[0] + rect[2] / 2.0, rect[1] + 4.0);
        runtime.pointer_down(from_x, from_y);
        runtime.pointer_move(to_x, to_y);
        runtime.pointer_up(to_x, to_y);
        runtime.frame(1.0 / 60.0);

        let projects: Vec<String> = runtime
            .state
            .sidebar_projects()
            .iter()
            .map(|project| project.name.clone())
            .collect();
        assert_eq!(projects, ["Mobile", "Platform", "Web"]);
        assert_eq!(
            keyed_prefix_elements(&runtime, "sidebar-project-toggle-").len(),
            3,
            "the facet still shows each matching project exactly once"
        );
    }

    #[test]
    fn repository_sync_selection_filters_app_data() {
        let mut state = State::init();
        fixtures::repositories(&mut state);
        let project = state
            .projects
            .iter()
            .find(|project| project.name == "Platform")
            .cloned()
            .expect("Platform project");
        let all_repos: Vec<String> = state
            .snapshot(&project.org_url, &project.name)
            .expect("snapshot")
            .repos
            .iter()
            .map(|repo| repo.name.clone())
            .collect();
        assert!(state.is_repo_synced(&project.org_url, &project.name, "GatewayApi"));
        assert!(
            state
                .all_open_prs()
                .iter()
                .any(|pr| pr.project == "Platform" && pr.repo == "GatewayApi")
        );

        state.set_repo_synced(
            &project.org_url,
            &project.name,
            "GatewayApi",
            false,
            &all_repos,
        );
        assert!(!state.is_repo_synced(&project.org_url, &project.name, "GatewayApi"));
        assert!(
            state
                .all_open_prs()
                .iter()
                .all(|pr| !(pr.project == "Platform" && pr.repo == "GatewayApi"))
        );

        state.set_all_repos_synced(&project.org_url, &project.name, &all_repos, false);
        assert!(state.all_runs().iter().all(|run| run.project != "Platform"));
    }

    #[test]
    fn workspace_can_toggle_repository_sync() {
        let mut runtime = render(fixtures::dashboard);
        // Sync configuration lives in the compact Workspace popover now.
        click(&mut runtime, "sidebar-workspace-toggle");
        assert!(runtime.find("workspace-menu-card").is_some());
        click(&mut runtime, "workspace-project-repos-proj-platform");
        click(&mut runtime, "workspace-repo-repo-gateway");
        assert!(!runtime.state.is_repo_synced(
            "https://dev.azure.com/contoso",
            "Platform",
            "GatewayApi"
        ));
    }

    #[test]
    fn pipeline_run_and_cancel_actions_open_their_dialogs() {
        let mut runtime = render(fixtures::pipelines_overview);
        let catalog_run = run_in_list_key(&runtime.state, "Platform", 8842);
        click(&mut runtime, &catalog_run);
        assert_eq!(
            runtime.state.selected_pipeline.as_deref(),
            Some(definition_key(&runtime.state, "Platform", 101).as_str())
        );
        assert!(runtime.state.selected_pipeline_run.is_some());

        click(&mut runtime, "pipeline-run");
        assert!(runtime.state.trigger.is_some());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.state.trigger.is_none());

        click(&mut runtime, "pipeline-run-cancel-8842");
        assert!(runtime.state.confirm_cancel.is_some());
        assert!(runtime.find("cancel-modal").is_some());
    }

    #[test]
    fn pipeline_folder_headers_collapse_and_persist() {
        let mut runtime = render(fixtures::pipelines_overview);
        let services = folder_collapse_key(&runtime.state, "Platform", "Services");
        let api_header = format!(
            "pipeline-tree-folder-{}",
            folder_collapse_key(&runtime.state, "Platform", "Services/API")
        );
        assert!(runtime.find(&api_header).is_some());
        assert!(
            runtime
                .find(&folder_toggle_key(
                    &runtime.state,
                    "Platform",
                    "Services/API"
                ))
                .is_none(),
            "leaf folders do not show a collapse chevron"
        );

        runtime.update(|state, _| state.toggle_pipeline_folder(&services));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.is_pipeline_folder_collapsed(&services));
        assert!(
            runtime.find(&api_header).is_none(),
            "a collapsed parent hides nested folder rows"
        );
        let payload = runtime
            .state
            .db
            .pref("collapsed_pipeline_folders")
            .expect("pref read")
            .expect("collapsed pref");
        let collapsed: std::collections::HashSet<String> =
            serde_json::from_str(&payload).expect("collapsed JSON");
        assert!(
            collapsed.iter().any(|key| key.contains("|Services")),
            "the persisted key keeps the project boundary: {collapsed:?}"
        );

        runtime.update(|state, _| {
            state.pipeline_filter = rune::TextEdit::new("gateway");
        });
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.find(&api_header).is_some(),
            "a name match expands its collapsed ancestors"
        );
        assert!(runtime.state.is_pipeline_folder_collapsed(&services));
        runtime.update(|state, _| {
            state.pipeline_filter = rune::TextEdit::default();
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&api_header).is_none());

        runtime.update(|state, _| state.toggle_pipeline_folder(&services));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.is_pipeline_folder_collapsed(&services));
        assert!(runtime.find(&api_header).is_some());
    }

    #[test]
    fn pipeline_run_filter_narrows_runs_and_clears() {
        let mut runtime = render(fixtures::pipelines_overview);
        let catalog = run_in_list_key(&runtime.state, "Platform", 8842);
        let gateway = run_in_list_key(&runtime.state, "Platform", 3120);
        let mobile = run_in_list_key(&runtime.state, "Mobile", 1204);

        runtime.update(|state, _| {
            state.pipeline_filter = rune::TextEdit::new("gateway");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&gateway).is_some());
        assert!(runtime.find(&catalog).is_none());
        assert!(
            runtime.find("filter-hit-pipeline-runs").is_some(),
            "the local run filter paints the matching run"
        );
        assert!(
            runtime
                .find(&folder_toggle_key(&runtime.state, "Platform", "Services"))
                .is_some()
        );
        assert!(
            runtime
                .find(&folder_toggle_key(&runtime.state, "Platform", "Libraries"))
                .is_none(),
            "folders without matching runs disappear"
        );

        runtime.update(|state, _| {
            state.pipeline_filter = rune::TextEdit::new("no-such-run");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&mobile).is_none());
        assert!(runtime.find("pipeline-filter-clear").is_some());
        click(&mut runtime, "pipeline-filter-clear");
        assert!(runtime.state.pipeline_filter.text.is_empty());
        assert!(runtime.find(&catalog).is_some());

        runtime.update(|state, _| {
            state.search = rune::TextEdit::new("platform");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&catalog).is_some());
        assert!(
            runtime.find(&mobile).is_none(),
            "the page filter narrows the run list"
        );
        assert!(
            runtime.find("filter-hit-pipeline-tree").is_some(),
            "the page filter paints the matching project tree"
        );
    }

    #[test]
    fn pipeline_overview_is_run_first_and_removes_failure_sort() {
        let runtime = render(fixtures::pipelines_overview);
        assert!(runtime.find("pipeline-runs").is_some());
        assert!(
            runtime.find("pipeline-group-folder").is_none(),
            "the grouping selector is removed"
        );
        for sort in ["recent", "failures", "name", "project"] {
            assert!(
                runtime.find(&format!("pipeline-sort-{sort}")).is_none(),
                "the definition sort selector is removed: {sort}"
            );
        }
        assert!(
            runtime
                .find(&folder_toggle_key(&runtime.state, "Platform", "Services"))
                .is_some(),
            "the folder tree remains the scope control"
        );
    }

    #[test]
    fn run_list_starts_with_the_newest_run_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::pipelines_overview, size);
            let keys = keys_with_prefix(&runtime, "pipeline-run-");
            assert_eq!(
                keys.first(),
                Some(&run_in_list_key(&runtime.state, "Platform", 8842)),
                "the newest run leads the list at {size:?}"
            );
            assert!(
                keys.iter()
                    .any(|key| key == &run_in_list_key(&runtime.state, "Platform", 3120)),
                "a failed run stays in recency order at {size:?}"
            );
        }
    }

    #[test]
    fn run_list_status_badge_is_rightmost_and_aligned_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::pipelines_overview, size);
            let catalog = run_in_list_key(&runtime.state, "Platform", 8842);
            let gateway = run_in_list_key(&runtime.state, "Platform", 3120);
            let catalog_status = catalog.replacen("pipeline-run-", "pipeline-run-status-", 1);
            let gateway_status = gateway.replacen("pipeline-run-", "pipeline-run-status-", 1);
            let catalog_timing = catalog.replacen("pipeline-run-", "pipeline-run-timing-", 1);

            let row = runtime.presented(&catalog).expect("run row").0;
            let cancel = runtime
                .presented("pipeline-run-cancel-8842")
                .expect("cancel action")
                .0;
            let timing = runtime
                .presented(&catalog_timing)
                .expect("age and duration")
                .0;
            let status = runtime.presented(&catalog_status).expect("status badge").0;
            let other_status = runtime
                .presented(&gateway_status)
                .expect("second status badge")
                .0;

            let cancel_right = cancel[0] + cancel[2];
            let timing_right = timing[0] + timing[2];
            let status_right = status[0] + status[2];
            let other_status_right = other_status[0] + other_status[2];
            assert!(
                cancel_right <= timing[0] + 0.5,
                "Cancel stays left of age/duration at {size:?}"
            );
            assert!(
                timing_right <= status[0] + 0.5,
                "status is right of age/duration at {size:?}"
            );
            assert!(
                status_right <= row[0] + row[2] + 0.5,
                "status stays inside the row at {size:?}"
            );
            assert!(
                (status_right - other_status_right).abs() < 0.5,
                "status badges share one right edge at {size:?}"
            );
        }
    }

    #[test]
    fn pipeline_status_facets_and_only_problems_filter_runs() {
        let mut runtime = render(fixtures::pipelines_overview);
        let catalog = run_in_list_key(&runtime.state, "Platform", 8842);
        let gateway = run_in_list_key(&runtime.state, "Platform", 3120);
        let design = run_in_list_key(&runtime.state, "Web", 88);
        let storefront = run_in_list_key(&runtime.state, "Web", 551);

        click(&mut runtime, "pipeline-status-failed");
        assert_eq!(
            runtime.state.pipeline_status,
            crate::state::PipelineStatusFilter::Failed
        );
        assert!(runtime.find(&gateway).is_some());
        assert!(runtime.find(&catalog).is_none());
        assert!(runtime.find(&storefront).is_none());

        click(&mut runtime, "pipeline-status-disabled");
        assert!(runtime.find(&design).is_some());
        assert!(runtime.find(&catalog).is_none());

        click(&mut runtime, "pipeline-only-problems");
        assert!(runtime.state.pipeline_problems_only);
        assert_eq!(
            runtime.state.pipeline_status,
            crate::state::PipelineStatusFilter::All
        );
        assert!(runtime.find(&catalog).is_some());
        assert!(runtime.find(&gateway).is_some());
        assert!(runtime.find(&design).is_none());
        assert!(runtime.find(&storefront).is_none());
        assert_eq!(
            runtime
                .state
                .db
                .pref("pipeline_only_problems")
                .unwrap()
                .as_deref(),
            Some("1")
        );

        click(&mut runtime, "pipeline-filters-clear");
        assert!(!runtime.state.pipeline_problems_only);
        assert!(runtime.find(&design).is_some());
        assert!(runtime.find(&storefront).is_some());
        assert_eq!(
            runtime
                .state
                .db
                .pref("pipeline_only_problems")
                .unwrap()
                .as_deref(),
            Some("0")
        );
    }

    #[test]
    fn selecting_a_project_row_does_not_collapse_its_tree() {
        let mut runtime = render(fixtures::pipelines_overview);
        let platform = project_key(&runtime.state, "Platform");
        let mobile = project_key(&runtime.state, "Mobile");
        let row = format!("pipeline-tree-project-{platform}");
        let toggle = format!("pipeline-project-toggle-{platform}");
        let mobile_row = format!("pipeline-tree-project-{mobile}");

        click(&mut runtime, &row);
        assert_eq!(
            runtime.state.pipeline_project.as_deref(),
            Some(platform.as_str())
        );
        assert!(
            !runtime.state.is_pipeline_project_collapsed(&platform),
            "selecting a project never collapses its tree"
        );
        assert!(
            runtime.find(&mobile_row).is_some(),
            "sibling project trees stay visible"
        );

        click(&mut runtime, &toggle);
        assert!(runtime.state.is_pipeline_project_collapsed(&platform));
        click(&mut runtime, &toggle);
        assert!(!runtime.state.is_pipeline_project_collapsed(&platform));
    }

    #[test]
    fn pipelines_view_has_no_favourites_filter() {
        let runtime = render(fixtures::pipelines_overview);
        assert!(
            runtime.find("tab-All").is_none(),
            "the All/Favourites segmented control is removed"
        );
        assert!(
            runtime.find("tab-Favourites").is_none(),
            "the Favourites filter is removed from the Pipelines view"
        );
    }

    #[test]
    fn pipeline_collapse_and_expand_all_keep_tree_counts() {
        let mut runtime = render(fixtures::pipelines_overview);
        let platform_project = project_key(&runtime.state, "Platform");
        let project_count = format!("pipeline-project-count-{platform_project}");
        let folder_count = format!(
            "pipeline-tree-folder-count-{}",
            folder_collapse_key(&runtime.state, "Platform", "Services")
        );
        let api_header = format!(
            "pipeline-tree-folder-{}",
            folder_collapse_key(&runtime.state, "Platform", "Services/API")
        );
        assert!(runtime.find(&project_count).is_some());
        assert!(runtime.find(&folder_count).is_some());

        click(&mut runtime, "pipeline-collapse-all");
        assert!(
            runtime.find(&api_header).is_none(),
            "collapsed trees hide nested folder rows"
        );
        assert!(
            runtime.find(&project_count).is_some(),
            "collapsed sections keep their count"
        );
        assert!(
            runtime
                .state
                .is_pipeline_folder_collapsed(&format!("{platform_project}|Services"))
        );

        click(&mut runtime, "pipeline-expand-all");
        assert!(runtime.find(&api_header).is_some());
        assert!(
            !runtime
                .state
                .is_pipeline_folder_collapsed(&format!("{platform_project}|Services"))
        );
    }

    #[test]
    fn pipeline_master_detail_flows_from_runs_to_definition_at_the_minimum_size() {
        let mut runtime = render_sized(fixtures::pipelines_overview, (1040.0, 680.0));
        assert!(runtime.find("pipeline-tree").is_some());
        assert!(runtime.find("pipeline-runs").is_some());
        assert!(runtime.find("pipeline-detail").is_none());
        let catalog = run_in_list_key(&runtime.state, "Platform", 8842);
        click(&mut runtime, &catalog);
        assert!(runtime.state.pipeline_detail_open);
        assert!(runtime.find("pipeline-detail").is_some());
        assert!(
            runtime.find("pipeline-runs").is_none(),
            "the narrow layout replaces the folder/run list with the definition"
        );
        assert!(runtime.find("pipeline-detail-back").is_some());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(!runtime.state.pipeline_detail_open);
        assert!(runtime.find("pipeline-runs").is_some());
        assert!(runtime.find("pipeline-detail").is_none());

        click(&mut runtime, &catalog);
        assert!(runtime.find("pipeline-detail").is_some());
        click(&mut runtime, "pipeline-detail-back");
        assert!(!runtime.state.pipeline_detail_open);
        assert!(runtime.find("pipeline-runs").is_some());

        let mut wide = render(fixtures::pipelines_overview);
        let gateway = run_in_list_key(&wide.state, "Platform", 3120);
        click(&mut wide, &gateway);
        assert!(wide.find("pipeline-tree").is_some());
        assert!(wide.find("pipeline-runs").is_some());
        assert!(wide.find("pipeline-detail").is_some());
        assert!(wide.find("pipeline-recent-runs").is_some());
        assert!(
            wide.find(&run_in_definition_key(&wide.state, "Platform", 3120))
                .is_some(),
            "the definition lists the selected pipeline's recent runs"
        );
    }

    #[test]
    fn clicking_a_run_selects_its_definition_and_keeps_run_focus() {
        let mut runtime = render(fixtures::pipelines_overview);
        let catalog = run_in_list_key(&runtime.state, "Platform", 8842);
        click(&mut runtime, &catalog);
        for _ in 0..4 {
            runtime.frame(1.0 / 60.0);
        }

        assert!(runtime.state.pipeline_detail_open);
        assert_eq!(
            runtime.state.selected_pipeline.as_deref(),
            Some(definition_key(&runtime.state, "Platform", 101).as_str())
        );
        assert_eq!(
            runtime.state.selected_pipeline_run.as_deref(),
            Some(
                format!(
                    "{}|{}|{}",
                    "https://dev.azure.com/contoso", "Platform", 8842
                )
                .as_str()
            )
        );
        assert!(runtime.find("pipeline-runs").is_some());
        assert!(runtime.find(&catalog).is_some());
        assert!(
            runtime.find("pipeline-run-selected").is_some(),
            "the selected run keeps its highlighted surface"
        );
        assert_eq!(
            runtime.presented_focus_key(),
            Some(catalog.as_str()),
            "focus stays on the clicked run while the definition opens"
        );
    }

    #[test]
    fn definition_shows_five_recent_runs_and_highlights_the_clicked_run() {
        let mut runtime = render(fixtures::pipelines_overview);
        runtime.update(|state, _| {
            let key = crate::model::Snapshot::key("https://dev.azure.com/contoso", "Platform");
            let snapshot = state.snapshots.get_mut(&key).expect("snapshot");
            let base = snapshot
                .runs
                .iter()
                .find(|run| run.id == 8841)
                .cloned()
                .expect("older Catalog run");
            for (index, id) in [8830, 8831, 8832, 8833].into_iter().enumerate() {
                let mut run = base.clone();
                run.id = id;
                run.build_number = format!("20261120.{}", index + 1);
                run.queue_time = format!("2026-11-20T10:0{index}:00Z");
                snapshot.runs.push(run);
            }
        });
        runtime.frame(1.0 / 60.0);
        let catalog = run_in_list_key(&runtime.state, "Platform", 8842);
        click(&mut runtime, &catalog);

        assert_eq!(
            keys_with_prefix(&runtime, "pipeline-definition-run-").len(),
            5,
            "the definition caps its recent runs at five"
        );
        assert!(
            runtime
                .find(&run_in_definition_key(&runtime.state, "Platform", 8842))
                .is_some(),
            "the clicked run is among the five recent runs"
        );
        assert!(
            runtime.find("pipeline-definition-selected-run").is_some(),
            "the clicked run is highlighted in the definition"
        );
    }

    #[test]
    fn pipeline_definition_can_pin_and_unpin() {
        let mut runtime = render(fixtures::pipelines_detail);
        assert!(runtime.find("pipeline-detail").is_some());
        let pipeline = runtime
            .state
            .selected_pipeline
            .clone()
            .expect("selected pipeline");
        let (org_url, project, id) = {
            let mut parts = pipeline.split('|');
            (
                parts.next().unwrap().to_string(),
                parts.next().unwrap().to_string(),
                parts.next().unwrap().to_string(),
            )
        };
        let initial = runtime
            .state
            .is_favorite("pipeline", &org_url, &project, &id);
        click(&mut runtime, "pipeline-detail-favourite");
        assert_eq!(
            runtime
                .state
                .is_favorite("pipeline", &org_url, &project, &id),
            !initial,
            "clicking the star toggles the pipeline favourite"
        );
        click(&mut runtime, "pipeline-detail-favourite");
        assert_eq!(
            runtime
                .state
                .is_favorite("pipeline", &org_url, &project, &id),
            initial
        );
    }

    #[test]
    fn definition_open_run_action_opens_the_run_detail() {
        let mut runtime = render(fixtures::pipelines_overview);
        let catalog = run_in_list_key(&runtime.state, "Platform", 8842);
        click(&mut runtime, &catalog);
        assert!(
            runtime.state.run_view.is_none(),
            "selecting a run only opens its definition"
        );
        assert!(runtime.find("screen-run").is_none());

        click(&mut runtime, "pipeline-open-run");
        assert!(
            runtime
                .state
                .run_view
                .as_ref()
                .is_some_and(|view| view.key.ends_with("|8842")),
            "the explicit Open run action opens the timeline"
        );
        assert!(runtime.find("screen-run").is_some());
    }

    #[test]
    fn pipeline_favourite_at_compact_focuses_the_visible_detail() {
        let mut runtime = render_sized(fixtures::dashboard, (1040.0, 680.0));
        // Pipeline favourites now live under the sidebar's Pinned facet, not in a permanent
        // second tree. Narrow the list and scroll to the pinned pipelines section.
        click(&mut runtime, "sidebar-filter-pinned");
        runtime.pointer_move(120.0, 480.0);
        runtime.wheel(120.0, 480.0, -1_400.0);
        for _ in 0..10 {
            runtime.frame(1.0 / 60.0);
        }

        let favourite = runtime
            .state
            .favorites
            .iter()
            .find(|favourite| favourite.kind == "pipeline")
            .cloned()
            .expect("pipeline favourite");
        let favourite_key = format!("sidebar-favourite-{}", favourite.key());
        click(&mut runtime, &favourite_key);
        for _ in 0..4 {
            runtime.frame(1.0 / 60.0);
        }

        assert_eq!(runtime.state.screen, Screen::Pipelines);
        assert!(runtime.state.pipeline_detail_open);
        assert!(
            runtime.find("pipeline-runs").is_none(),
            "the compact layout replaces the folder/run list with the definition"
        );
        assert!(runtime.find("pipeline-detail").is_some());
        assert_eq!(
            runtime.presented_focus_key(),
            Some("pipeline-detail-back"),
            "focus lands on a control the compact detail actually shows"
        );
    }

    #[test]
    fn pipeline_keyboard_navigation_moves_between_tree_and_runs() {
        let mut runtime = render(fixtures::pipelines_overview);
        runtime.update(|state, _| {
            state.set_screen(Screen::Dashboard);
            state.set_screen(Screen::Pipelines);
        });
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(
            runtime
                .presented_focus_key()
                .is_some_and(|key| key.starts_with("pipeline-run-")),
            "the overview focuses the first run"
        );

        press(&mut runtime, plain_key(rune::Key::Left));
        assert_eq!(
            runtime.presented_focus_key(),
            Some("pipeline-tree-all"),
            "Left from a run returns to the project tree"
        );
        press(&mut runtime, plain_key(rune::Key::Down));
        assert!(
            runtime
                .presented_focus_key()
                .is_some_and(|key| key.starts_with("pipeline-tree-project-")
                    || key.starts_with("pipeline-project-")),
            "Down walks into a project row"
        );
        press(&mut runtime, plain_key(rune::Key::Right));
        assert!(runtime.state.pipeline_project.is_some());
        assert!(
            runtime
                .presented_focus_key()
                .is_some_and(|key| key.starts_with("pipeline-run-")),
            "Right on a project row filters and focuses its first run"
        );
    }

    #[test]
    fn pipeline_folder_row_filters_and_the_active_chip_clears_it() {
        let mut runtime = render(fixtures::pipelines_overview);
        let services = folder_collapse_key(&runtime.state, "Platform", "Services/API");
        let gateway = run_in_list_key(&runtime.state, "Platform", 3120);
        let catalog = run_in_list_key(&runtime.state, "Platform", 8842);
        let platform = project_key(&runtime.state, "Platform");
        let mobile = project_key(&runtime.state, "Mobile");
        let tree_services = format!(
            "pipeline-tree-folder-toggle-{}",
            folder_collapse_key(&runtime.state, "Platform", "Services")
        );
        let tree_identity = format!(
            "pipeline-tree-folder-{}",
            folder_collapse_key(&runtime.state, "Platform", "Services/Identity")
        );
        let mobile_libraries = format!(
            "pipeline-tree-folder-{}",
            folder_collapse_key(&runtime.state, "Mobile", "Libraries")
        );
        assert!(runtime.find(&tree_services).is_some());
        assert!(
            a11y_find(&runtime.accessibility_json(), &mobile_libraries).is_some(),
            "the mobile project still exposes its folder tree"
        );

        click(&mut runtime, &format!("pipeline-tree-folder-{services}"));
        assert_eq!(
            runtime.state.pipeline_folder.as_deref(),
            Some("Services/API")
        );
        assert_eq!(
            runtime.state.pipeline_project.as_deref(),
            Some(platform.as_str())
        );
        assert!(runtime.find(&gateway).is_some());
        assert!(runtime.find(&catalog).is_none());
        assert!(runtime.find("pipeline-folder-filter-active").is_some());
        assert!(
            runtime.find(&tree_services).is_some(),
            "the selected folder stays in the tree"
        );
        assert!(
            runtime.find(&tree_identity).is_some(),
            "selecting a folder does not collapse its siblings"
        );
        assert!(
            a11y_find(&runtime.accessibility_json(), &mobile_libraries).is_some(),
            "other project folder trees stay visible"
        );
        assert!(
            runtime
                .find(&format!("pipeline-tree-project-{mobile}"))
                .is_some(),
            "other project headers remain as context"
        );

        click(&mut runtime, "pipeline-folder-filter-active");
        assert!(runtime.state.pipeline_folder.is_none());
        assert!(runtime.find(&catalog).is_some());
        assert!(runtime.find(&gateway).is_some());
        assert!(runtime.find(&tree_identity).is_some());
        assert!(
            a11y_find(&runtime.accessibility_json(), &mobile_libraries).is_some(),
            "clearing the folder filter leaves the project tree intact"
        );

        click(&mut runtime, "pipeline-project-filter-active");
        assert!(runtime.state.pipeline_project.is_none());
        assert!(a11y_find(&runtime.accessibility_json(), &mobile_libraries).is_some());
    }

    #[test]
    fn pipelines_are_cross_project_and_grouped_by_project() {
        let mut runtime = render(fixtures::pipelines_overview);
        let platform = run_in_list_key(&runtime.state, "Platform", 8842);
        let mobile = run_in_list_key(&runtime.state, "Mobile", 1204);
        let web = run_in_list_key(&runtime.state, "Web", 551);
        let platform_project = project_key(&runtime.state, "Platform");
        let mobile_project = project_key(&runtime.state, "Mobile");
        let platform_tree_project = format!("pipeline-tree-project-{platform_project}");
        let mobile_tree_project = format!("pipeline-tree-project-{mobile_project}");

        runtime.update(|state, _| {
            state.scope_org = Some("https://dev.azure.com/contoso".into());
            state.scope_project = Some("Platform".into());
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find(&platform).is_some());
        assert!(
            runtime.find(&mobile).is_some(),
            "the pipelines screen ignores the sidebar project scope"
        );
        assert!(
            runtime.find(&web).is_some(),
            "every selected project is visible"
        );
        assert!(runtime.find(&platform_tree_project).is_some());
        assert!(runtime.find(&mobile_tree_project).is_some());
        assert!(
            runtime.find("pipeline-scope-current").is_none()
                && runtime.find("pipeline-scope-all").is_none(),
            "there is no Current scope / All projects toggle"
        );

        let (x, y) = runtime
            .find(&mobile_tree_project)
            .expect("Mobile project row in the tree");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.pipeline_project.as_deref(),
            Some(mobile_project.as_str())
        );
        assert!(runtime.find(&mobile).is_some());
        assert!(runtime.find(&platform).is_none());
        assert!(runtime.find(&web).is_none());
        assert!(runtime.find(&mobile_tree_project).is_some());
        assert!(
            runtime.find(&platform_tree_project).is_some(),
            "the project filter narrows the list but not the tree"
        );

        let (x, y) = runtime.find("pipeline-tree-all").expect("all projects");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.pipeline_project.is_none());
    }

    #[test]
    fn identical_folder_paths_stay_separate_per_project() {
        let mut runtime = render(fixtures::pipelines_overview);
        let platform_libraries = folder_collapse_key(&runtime.state, "Platform", "Libraries");
        let mobile_libraries = folder_collapse_key(&runtime.state, "Mobile", "Libraries");
        let platform_row = format!("pipeline-tree-folder-{platform_libraries}");
        let mobile_row = format!("pipeline-tree-folder-{mobile_libraries}");
        assert_ne!(
            platform_libraries, mobile_libraries,
            "the project key is part of every folder collapse key"
        );
        assert_ne!(platform_row, mobile_row);
        assert!(runtime.find(&platform_row).is_some());
        assert!(runtime.find(&mobile_row).is_some());
        assert!(
            runtime
                .find(&format!("pipeline-tree-folder-toggle-{platform_libraries}"))
                .is_none(),
            "leaf folders do not show a collapse chevron"
        );

        runtime.update(|state, _| {
            state.toggle_pipeline_folder(&platform_libraries);
        });
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime
                .state
                .is_pipeline_folder_collapsed(&platform_libraries)
        );
        assert!(
            !runtime
                .state
                .is_pipeline_folder_collapsed(&mobile_libraries)
        );
        assert!(
            runtime.find(&mobile_row).is_some(),
            "Mobile/Libraries keeps its own collapse state"
        );
    }

    #[test]
    fn pipelines_overview_fits_the_minimum_window_and_keeps_folders_usable() {
        for (width, height) in [(1040.0, 680.0), (1360.0, 860.0)] {
            let runtime = render_sized(fixtures::pipelines_overview, (width, height));
            for key in ["pipeline-filter", "pipeline-runs", "pipeline-status-all"] {
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} at {width}×{height}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= width,
                    "{key} overflows the window at {width}×{height}: {rect:?}"
                );
            }
            if width >= 1180.0 {
                assert!(
                    runtime.find("pipeline-tree").is_some(),
                    "wide layout keeps the project tree"
                );
                assert!(
                    runtime.find("pipeline-detail-empty").is_some(),
                    "wide layout has a detail pane"
                );
            } else {
                assert!(
                    runtime.find("pipeline-tree").is_some(),
                    "narrow layout keeps the folder scope beside the run list"
                );
                assert!(
                    runtime.find("pipeline-detail").is_none(),
                    "narrow layout starts on the folder/run list"
                );
            }
            for key in [
                folder_toggle_key(&runtime.state, "Platform", "Services"),
                format!(
                    "pipeline-tree-folder-{}",
                    folder_collapse_key(&runtime.state, "Platform", "Services/API")
                ),
            ] {
                let rect = runtime
                    .presented(&key)
                    .unwrap_or_else(|| panic!("{key} at {width}×{height}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= width,
                    "{key} overflows the window at {width}×{height}: {rect:?}"
                );
            }
            let gateway = run_in_list_key(&runtime.state, "Platform", 3120);
            let rect = runtime
                .presented(&gateway)
                .unwrap_or_else(|| panic!("gateway run at {width}×{height}"))
                .0;
            assert!(
                rect[0] >= 0.0 && rect[0] + rect[2] <= width,
                "run rows stay inside the middle column: {rect:?}"
            );
        }
    }

    #[test]
    fn branch_suggestions_fill_the_trigger_form() {
        let mut runtime = render(fixtures::trigger);
        let (x, y) = runtime
            .find("trigger-branch-release/7.2")
            .expect("branch suggestion");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);

        let form = runtime.state.trigger.as_ref().expect("trigger form");
        assert_eq!(form.branch.text, "release/7.2");
    }

    #[test]
    fn run_dialog_renders_parsed_parameters_as_fields() {
        let mut runtime = render(fixtures::trigger);
        assert!(runtime.find("trigger-parameter-0").is_some());
        assert!(runtime.find("trigger-parameter-1").is_some());
        let (x, y) = runtime
            .find("trigger-parameter-0-value-1")
            .expect("production choice");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime
                .state
                .trigger
                .as_ref()
                .expect("trigger")
                .parameter_fields[0]
                .value
                .text
                .as_str(),
            "production"
        );

        let (x, y) = runtime
            .find("trigger-parameter-1")
            .expect("boolean checkbox");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime
                .state
                .trigger
                .as_ref()
                .expect("trigger")
                .parameter_fields[1]
                .value
                .text
                .as_str(),
            "true"
        );
    }

    #[test]
    fn run_again_opens_the_trigger_dialog_with_the_run_branch() {
        let mut runtime = render(fixtures::pipelines);
        let run = runtime
            .state
            .run_view
            .as_ref()
            .and_then(|view| view.detail.as_ref())
            .map(|detail| detail.run.clone())
            .expect("fixture run");
        let (x, y) = runtime.find("run-again").expect("run again button");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);

        let form = runtime.state.trigger.as_ref().expect("trigger form");
        assert_eq!(form.branch.text, run.source_branch);
        assert_eq!(form.repo, run.repo);
        assert_eq!(form.pipeline_id, run.pipeline_id);
    }

    #[test]
    fn active_run_detail_shows_the_live_indicator_and_auto_selected_log() {
        let runtime = render(fixtures::pipelines_live);
        assert!(
            runtime
                .state
                .run_view
                .as_ref()
                .is_some_and(|view| view.active()),
            "fixture must be an active run"
        );
        assert!(runtime.find("run-live").is_some());
        let log = runtime
            .state
            .run_view
            .as_ref()
            .and_then(|view| view.log.as_ref())
            .expect("auto-selected failed log");
        assert!(log.auto_selected);
        assert!(!log.lines.is_empty());
    }

    #[test]
    fn run_log_search_filters_case_insensitively_and_clears_without_requests() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pipelines, size);
            let (raw, full) = runtime
                .state
                .run_view
                .as_ref()
                .and_then(|view| view.log.as_ref())
                .map(|log| (log.lines.clone(), log.lines.join("\n")))
                .expect("fixture run log");
            let total = raw.len();
            assert!(runtime.find("run-log-search").is_some(), "{size:?}");
            assert_eq!(
                element_text(&runtime, "run-log-count"),
                Some(format!("{total} lines")),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, "run-log-text"),
                Some(full.clone()),
                "{size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "the fixture starts no worker work at {size:?}"
            );

            runtime.update(|_, tx| tx.scroll_into_view("run-log-search"));
            for _ in 0..10 {
                runtime.frame(1.0 / 60.0);
            }
            click(&mut runtime, "run-log-search");
            type_text(&mut runtime, "bUiLd FaIlEd");
            let log = runtime
                .state
                .run_view
                .as_ref()
                .and_then(|view| view.log.as_ref())
                .expect("run log");
            assert_eq!(log.query.text, "bUiLd FaIlEd", "{size:?}");
            assert_eq!(log.matched_lines(), 1, "{size:?}");
            assert_eq!(log.total_lines(), total, "{size:?}");
            assert_eq!(log.lines, raw, "{size:?} the raw log stays complete");
            assert!(
                runtime.find("filter-hit-run-log").is_some(),
                "{size:?} the filtered log paints the matching line"
            );
            assert_eq!(
                element_text(&runtime, "run-log-count"),
                Some(format!("1 of {total} lines")),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, "run-log-text").as_deref(),
                Some("Build FAILED."),
                "{size:?}"
            );
            assert!(runtime.find("run-log-no-matches").is_none(), "{size:?}");
            assert!(
                runtime.find("run-log-search-clear").is_none(),
                "{size:?} the empty state only offers its explicit clear action when nothing matches"
            );

            click(&mut runtime, "action");
            assert!(
                runtime
                    .state
                    .run_view
                    .as_ref()
                    .and_then(|view| view.log.as_ref())
                    .is_some_and(|log| log.query.text.is_empty()),
                "{size:?} the field's clear action empties the query"
            );
            assert_eq!(
                element_text(&runtime, "run-log-count"),
                Some(format!("{total} lines")),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, "run-log-text"),
                Some(full.clone()),
                "{size:?} clearing restores every line"
            );

            click(&mut runtime, "run-log-search");
            type_text(&mut runtime, "no-such-log-line");
            assert!(
                runtime.find("run-log-no-matches").is_some(),
                "{size:?} no-match empty state"
            );
            assert!(
                runtime.find("run-log-text").is_none(),
                "{size:?} the empty state replaces the log body"
            );
            assert_eq!(
                element_text(&runtime, "run-log-count"),
                Some(format!("0 of {total} lines")),
                "{size:?}"
            );
            runtime.update(|_, tx| tx.scroll_into_view("run-log-search-clear"));
            for _ in 0..10 {
                runtime.frame(1.0 / 60.0);
            }
            click(&mut runtime, "run-log-search-clear");
            assert!(
                runtime
                    .state
                    .run_view
                    .as_ref()
                    .and_then(|view| view.log.as_ref())
                    .is_some_and(|log| log.query.text.is_empty()),
                "{size:?} clear action"
            );
            assert!(runtime.find("run-log-no-matches").is_none(), "{size:?}");
            assert_eq!(
                element_text(&runtime, "run-log-text"),
                Some(full.clone()),
                "{size:?}"
            );

            assert!(
                runtime.state.shared.drain().is_empty(),
                "search starts no worker work at {size:?}"
            );
            assert!(
                runtime.take_url_requests().is_empty(),
                "search opens nothing at {size:?}"
            );
        }
    }

    #[test]
    fn run_log_search_escape_clears_before_closing_the_run() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pipelines, size);
            let (total, full) = runtime
                .state
                .run_view
                .as_ref()
                .and_then(|view| view.log.as_ref())
                .map(|log| (log.lines.len(), log.lines.join("\n")))
                .expect("fixture run log");

            runtime.update(|_, tx| tx.scroll_into_view("run-log-search"));
            for _ in 0..10 {
                runtime.frame(1.0 / 60.0);
            }
            click(&mut runtime, "run-log-search");
            type_text(&mut runtime, "error");
            assert!(runtime.state.run_view.is_some(), "{size:?}");
            assert_eq!(
                runtime
                    .state
                    .run_view
                    .as_ref()
                    .and_then(|view| view.log.as_ref())
                    .map(|log| log.query.text.as_str()),
                Some("error"),
                "{size:?}"
            );

            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(
                runtime.state.run_view.is_some(),
                "{size:?} the first Escape only clears the query"
            );
            assert!(runtime.find("screen-run").is_some(), "{size:?}");
            assert!(
                runtime
                    .state
                    .run_view
                    .as_ref()
                    .and_then(|view| view.log.as_ref())
                    .is_some_and(|log| log.query.text.is_empty()),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, "run-log-count"),
                Some(format!("{total} lines")),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, "run-log-text"),
                Some(full.clone()),
                "{size:?}"
            );

            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(
                runtime.state.run_view.is_none(),
                "{size:?} Escape closes the run once the query is empty"
            );
            assert!(runtime.find("screen-run").is_none(), "{size:?}");
        }
    }

    #[test]
    fn project_search_filters_and_scrolls_the_onboarding_list() {
        let mut runtime = render(fixtures::onboarding_projects);
        assert!(runtime.find("project-Platform").is_some());
        assert!(runtime.find("project-Security").is_some());

        runtime.update(|state, _| state.org_form.filter = rune::TextEdit::new("security"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("project-Security").is_some());
        assert!(
            runtime.find("filter-hit-org-projects").is_some(),
            "the project filter paints the matching project name"
        );
        assert!(runtime.find("project-Platform").is_none());

        runtime.update(|state, _| state.org_form.filter = rune::TextEdit::new("no-such-project"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("project-Security").is_none());
    }

    #[test]
    fn the_project_list_scrolls() {
        let mut runtime = render(fixtures::onboarding_projects);
        let (x, y) = runtime.find("project-Platform").expect("first project");
        let before = runtime
            .presented("project-Platform")
            .expect("project rect")
            .0[1];
        runtime.pointer_move(x, y);
        runtime.wheel(x, y, -420.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let after = runtime
            .presented("project-Platform")
            .expect("project rect")
            .0[1];
        assert!(
            after < before - 40.0,
            "list should scroll: {before} -> {after}"
        );
    }

    #[test]
    fn jira_keys_respect_configured_projects() {
        let mut state = State::init();
        state.jira.enabled = true;
        state.jira.projects = rune::TextEdit::new("PROJ");
        assert_eq!(
            state.jira_keys("feat: PROJ-1234 cart", "feature/PROJ-1234-cart"),
            vec!["PROJ-1234"]
        );
        assert!(
            state
                .jira_keys("chore/tokens-4.8", "dependabot/otel-1.9")
                .is_empty()
        );
        assert!(state.jira_keys("ABC-9 cleanup", "feature/ABC-9").is_empty());
    }

    #[test]
    fn declared_shortcuts_parse() {
        for (chord, label) in ui::SHORTCUTS {
            if *chord == "Escape" {
                continue;
            }
            assert!(
                rune::Chord::parse(chord).is_ok(),
                "shortcut {label} ({chord}) must parse"
            );
        }
    }

    #[test]
    fn settings_modal_scrolls_at_the_minimum_size() {
        let mut runtime = render_sized(fixtures::settings_connections, (1040.0, 680.0));
        let before = runtime.presented("settings-content").expect("settings").0[1];
        runtime.pointer_move(560.0, 380.0);
        runtime.wheel(560.0, 380.0, -240.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let after = runtime.presented("settings-content").expect("settings").0[1];
        assert!(
            after < before - 40.0,
            "settings should scroll: {before} -> {after}"
        );
    }

    #[test]
    fn diff_viewer_is_always_available_and_closes() {
        let mut state = State::init();
        fixtures::pull_requests(&mut state);
        state.backend = None;
        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");

        state.open_diff_view(&pr);
        let view = state.diff_view.as_ref().expect("diff view");
        assert_eq!(view.key, pr.key());
        assert!(view.error.is_some(), "no backend means a clear error");
        assert!(!view.loading_files);

        state.close_diff_view();
        assert!(state.diff_view.is_none());
    }

    #[test]
    fn diff_viewer_renders_a_large_file_list_and_selects_a_file() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        let view = runtime.state.diff_view.as_ref().expect("diff fixture");
        assert!(
            view.files.len() >= 100,
            "fixture should exercise 100+ files"
        );
        assert_eq!(
            view.selected.as_deref(),
            Some("/src/Catalog.Api/Program.cs")
        );
        assert!(runtime.find("diff-workspace").is_some());
        assert!(runtime.find("pr-tabs").is_some());
        assert!(runtime.find("pr-tab-diff").is_some());
        assert!(
            runtime
                .find("diff-file-/src/Catalog.Api/Program.cs")
                .is_none(),
            "compact windows keep the tree out of the code pane until asked"
        );
        assert!(runtime.find("diff-files-toggle").is_some());

        click(&mut runtime, "diff-files-toggle");
        assert!(runtime.find("diff-file-list").is_some());
        assert!(
            runtime
                .find("diff-file-/src/Catalog.Api/Program.cs")
                .is_some()
        );
        assert!(runtime.find("diff-files-close").is_some());

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.filter = rune::TextEdit::new("GastroModule");
            }
        });
        runtime.frame(1.0 / 60.0);
        click(
            &mut runtime,
            "diff-file-/src/Catalog.Modules/Gastro/GastroModule.cs",
        );
        assert!(
            runtime.find("diff-file-list").is_none(),
            "choosing a file returns to the code pane"
        );
        let view = runtime.state.diff_view.as_ref().expect("diff still open");
        assert_eq!(
            view.selected.as_deref(),
            Some("/src/Catalog.Modules/Gastro/GastroModule.cs")
        );
        let diff = view.file.as_ref().expect("cached file diff");
        assert_eq!(diff.additions, 9);
        assert_eq!(diff.deletions, 0);

        click(&mut runtime, "diff-files-toggle");
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.filter = rune::TextEdit::new("Handler001");
            }
        });
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .visible_files()
                .len(),
            1,
            "the file list filter narrows a 100+ file PR"
        );
        assert!(
            runtime
                .find("diff-file-/src/Catalog.Modules/Gastro/Generated/Handler001.cs")
                .is_some()
        );

        click(&mut runtime, "pr-tab-overview");
        assert!(runtime.state.diff_view.is_none());
        assert!(runtime.find("pr-detail").is_some());
    }

    #[test]
    fn diff_view_compact_is_master_detail_for_files() {
        let mut runtime = render_sized(fixtures::diff_viewer_files, (1040.0, 680.0));
        assert!(runtime.find("diff-file-list").is_some());
        assert!(runtime.find("diff-files-close").is_some());
        assert!(runtime.find("diff-folder-/src").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "rendering the compact browser never starts work"
        );

        click(&mut runtime, "diff-file-/src/Catalog.Api/Program.cs");
        assert!(
            runtime.find("diff-file-list").is_none(),
            "selecting a file returns to the code pane"
        );
        assert!(runtime.find("diff-lines").is_some());
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .selected
                .as_deref(),
            Some("/src/Catalog.Api/Program.cs")
        );

        let wide = render_sized(fixtures::diff_viewer_files, (1360.0, 860.0));
        assert!(
            wide.find("diff-file-list").is_some(),
            "wide windows keep the persistent tree"
        );
        assert!(wide.find("diff-files-toggle").is_none());
        assert!(wide.find("diff-folder-/src").is_some());
    }

    #[test]
    fn diff_view_compact_starts_on_the_tree_when_no_file_is_selected() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.selected = None;
                view.file = None;
                view.files_open = false;
            }
        });
        runtime.frame(1.0 / 60.0);

        assert!(runtime.find("diff-file-list").is_some());
        assert!(
            runtime.find("diff-folder-/src").is_some(),
            "the tree is the primary pane until a file is chosen"
        );
        assert!(
            runtime.find("diff-select-file").is_none(),
            "no empty code pane competes with the tree at 1040"
        );
        assert!(
            runtime.find("diff-files-close").is_none(),
            "with nothing selected there is no code pane to return to"
        );

        click(&mut runtime, "diff-file-/src/Catalog.Api/Program.cs");
        assert!(runtime.find("diff-lines").is_some());
        assert!(
            runtime.find("diff-folder-/src").is_none(),
            "the chosen file takes the full width"
        );
    }

    #[test]
    fn diff_view_has_no_bottom_comments_panel_or_compose_actions_at_either_size() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::diff_viewer, size);
            assert!(runtime.find("diff-comments").is_none(), "{size:?}");
            assert!(runtime.find("diff-comment-pr").is_none(), "{size:?}");
            assert!(runtime.find("diff-comment-file").is_none(), "{size:?}");
            assert!(runtime.find("diff-comment-input").is_none(), "{size:?}");
            assert!(runtime.find("diff-inline-9101").is_some(), "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "rendering the diff starts no work at {size:?}"
            );
        }
    }

    #[test]
    fn diff_comments_toggle_hides_threads_and_keeps_the_change_map() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            assert!(runtime.find("diff-inline-9101").is_some(), "{size:?}");
            assert!(runtime.find("diff-line-right-86").is_some(), "{size:?}");
            click(&mut runtime, "diff-comments-toggle");
            assert!(
                runtime.find("diff-inline-9101").is_none(),
                "{size:?} hides inline thread cards"
            );
            assert!(
                runtime.find("diff-line-right-86").is_none(),
                "{size:?} hides comment gutter affordances"
            );
            assert!(
                runtime.find("diff-change-map").is_some(),
                "{size:?} keeps the change map"
            );
            click(&mut runtime, "diff-comments-toggle");
            assert!(
                runtime.find("diff-inline-9101").is_some(),
                "{size:?} restores inline threads"
            );

            let mut whole = render_sized(fixtures::diff_viewer, size);
            whole.update(|s, _| {
                if let Some(view) = &mut s.diff_view {
                    view.content_mode = crate::state::DiffContentMode::File;
                    view.file_side = crate::diff::FileSide::Source;
                    view.file_content_loading = None;
                    view.file_content_error = None;
                    view.file_contents.insert(
                        crate::diff::FileSide::Source,
                        Arc::new(crate::diff::FileContent::text(program_whole_file_text(
                            false,
                        ))),
                    );
                }
            });
            whole.frame(1.0 / 60.0);
            assert!(whole.find("diff-inline-9101").is_some(), "{size:?}");
            assert!(whole.find("diff-change-map").is_some(), "{size:?}");
            click(&mut whole, "diff-comments-toggle");
            assert!(
                whole.find("diff-inline-9101").is_none(),
                "{size:?} hides whole-file line threads"
            );
            assert!(
                whole.find("diff-change-map").is_some(),
                "{size:?} keeps whole-file change markers"
            );
            assert!(
                whole.state.shared.drain().is_empty(),
                "{size:?} toggling comments starts no work"
            );
        }
    }

    #[test]
    fn every_inline_comment_can_collapse_independently() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            assert!(
                runtime.find("diff-comment-body-9101-91011").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("diff-comment-body-9102-91021").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("diff-thread-collapsed-9101").is_none(),
                "{size:?}"
            );

            let scroll_key = "diff-scroll-src/Catalog.Api/Program.cs";
            let scroll = keyed_rect(&runtime, scroll_key);
            let (sx, sy) = (scroll[0] + scroll[2] / 2.0, scroll[1] + scroll[3] / 2.0);
            runtime.pointer_move(sx, sy);
            for _ in 0..12 {
                let collapse = keyed_rect(&runtime, "diff-thread-collapse-9101");
                if collapse[1] >= scroll[1] && collapse[1] + collapse[3] <= size.1 - 2.0 {
                    break;
                }
                runtime.wheel(sx, sy, -120.0);
                runtime.frame(1.0 / 60.0);
            }
            click(&mut runtime, "diff-thread-collapse-9101");
            assert!(
                runtime.find("diff-comment-body-9101-91011").is_none(),
                "{size:?} collapses only this thread body"
            );
            assert!(
                runtime.find("diff-comment-body-9102-91021").is_some(),
                "{size:?} leaves other threads expanded"
            );
            assert!(
                runtime.find("diff-thread-collapsed-9101").is_some(),
                "{size:?} keeps a collapsed summary"
            );
            assert!(
                runtime.find("diff-thread-9101").is_some(),
                "{size:?} keeps the thread header"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} collapsing a comment starts no work"
            );

            click(&mut runtime, "diff-thread-collapse-9101");
            assert!(
                runtime.find("diff-comment-body-9101-91011").is_some(),
                "{size:?} expands the thread again"
            );
            assert!(
                runtime.find("diff-thread-collapsed-9101").is_none(),
                "{size:?}"
            );

            let mut whole = render_sized(fixtures::diff_viewer, size);
            whole.update(|s, _| {
                if let Some(view) = &mut s.diff_view {
                    view.content_mode = crate::state::DiffContentMode::File;
                    view.file_side = crate::diff::FileSide::Source;
                    view.file_content_loading = None;
                    view.file_content_error = None;
                    view.file_contents.insert(
                        crate::diff::FileSide::Source,
                        Arc::new(crate::diff::FileContent::text(program_whole_file_text(
                            false,
                        ))),
                    );
                }
            });
            whole.frame(1.0 / 60.0);
            assert!(
                whole.find("diff-comment-body-9101-91011").is_some(),
                "{size:?}"
            );
            whole.update(|_, tx| tx.scroll_into_view("diff-thread-collapse-9101"));
            for _ in 0..10 {
                whole.frame(1.0 / 60.0);
            }
            click(&mut whole, "diff-thread-collapse-9101");
            assert!(
                whole.find("diff-comment-body-9101-91011").is_none(),
                "{size:?} whole-file comments collapse too"
            );
            assert!(
                whole.find("diff-thread-collapsed-9101").is_some(),
                "{size:?}"
            );
        }
    }

    #[test]
    fn diff_update_scope_selectbox_chooses_a_push_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            runtime.state.backend = None;
            runtime.update(|s, _| {
                let Some(view) = &mut s.diff_view else {
                    return;
                };
                let iteration = |id, source: &str| crate::diff::PrIteration {
                    id,
                    source_commit: source.into(),
                    target_commit: "target".into(),
                    common_commit: "common".into(),
                    created: crate::model::now_iso(),
                };
                let first = iteration(7, "source-7");
                let selected = iteration(8, "source-8");
                let latest = iteration(9, "source-9");
                view.iterations = vec![first, selected, latest.clone()];
                view.all_iteration = Some(latest);
                view.all_files = view.files.clone();
            });
            runtime.frame(1.0 / 60.0);
            let full_count = runtime
                .state
                .diff_view
                .as_ref()
                .map(|view| view.all_files.len())
                .unwrap_or(0);
            assert!(
                runtime.find("diff-update-scope-trigger").is_some(),
                "{size:?}"
            );

            click(&mut runtime, "diff-update-scope-trigger");
            assert!(
                runtime.find("diff-update-scope-content").is_some(),
                "{size:?} selectbox opens"
            );
            click(&mut runtime, "option2");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected_update),
                Some(8),
                "{size:?}"
            );
            assert!(
                runtime.find("diff-scope-error").is_some(),
                "{size:?} reports a missing provider instead of faking a partial diff"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} no worker without a provider"
            );

            click(&mut runtime, "diff-update-scope-trigger");
            click(&mut runtime, "option0");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected_update),
                None,
                "{size:?}"
            );
            assert!(runtime.find("diff-scope-error").is_none(), "{size:?}");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .map(|view| view.files.len()),
                Some(full_count),
                "{size:?} restores the full change list"
            );
        }
    }

    #[test]
    fn diff_change_map_places_added_and_removed_lines_on_the_scroll_bar() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            let viewport = keyed_rect(&runtime, "diff-scroll-src/Catalog.Api/Program.cs");
            let map = keyed_rect(&runtime, "diff-change-map");
            assert!(
                map[0] >= viewport[0] + viewport[2] - 14.0
                    && map[0] + map[2] <= viewport[0] + viewport[2] - 2.0,
                "{size:?} change map sits inside the scroll-bar strip: {map:?} in {viewport:?}"
            );
            assert!(
                map[1] >= viewport[1] + 1.5 && map[1] + map[3] <= viewport[1] + viewport[3] - 1.5,
                "{size:?} change map respects the track inset: {map:?} in {viewport:?}"
            );

            let added = keyed_prefix_elements(&runtime, "diff-change-map-added-");
            let removed = keyed_prefix_elements(&runtime, "diff-change-map-removed-");
            assert!(added.len() >= 2, "{size:?} has added markers");
            assert_eq!(removed.len(), 1, "{size:?} has one removed run");

            for marker in added.iter().chain(&removed) {
                let rect = marker.rect;
                assert!(
                    rect[0] >= map[0] - 0.5
                        && rect[0] + rect[2] <= map[0] + map[2] + 0.5
                        && rect[1] >= map[1] - 0.5
                        && rect[1] + rect[3] <= map[1] + map[3] + 0.5,
                    "{size:?} marker {:?} stays inside the track map",
                    marker.key
                );
                assert!(
                    rect[3] >= 1.5,
                    "{size:?} marker {:?} keeps a visible thickness",
                    marker.key
                );
            }
            assert!(
                added[1].rect[1] > added[0].rect[1] + 1.0,
                "{size:?} added marker positions increase with line number"
            );
            assert!(
                removed[0].rect[1] >= added[0].rect[1],
                "{size:?} removed lines sit beside their replacement"
            );

            let green = added[0].fill;
            let red = removed[0].fill;
            assert!(
                green.g > green.r && green.g > green.b && green.a > 0.5,
                "{size:?} added markers are green: {green:?}"
            );
            assert!(
                red.r > red.g && red.r > red.b && red.a > 0.5,
                "{size:?} removed markers are red: {red:?}"
            );
            assert_ne!(green, red, "{size:?} added and removed stay distinct");

            // The thumb keeps its own lane: markers sit to its left and never cover it.
            let thumb = runtime
                .elements()
                .into_iter()
                .find(|element| {
                    element.key.as_deref() == Some("thumb")
                        && element
                            .path
                            .contains("diff-scroll-src%2FCatalog.Api%2FProgram.cs")
                })
                .expect("diff scroll thumb");
            assert!(
                map[0] + map[2] <= thumb.rect[0] + 0.5,
                "{size:?} change map stays clear of the thumb: {map:?} vs {:?}",
                thumb.rect
            );

            // The rail is not a pointer target, so a wheel over it still scrolls the diff.
            let line = keyed_rect(&runtime, "diff-line-right-84");
            runtime.wheel(map[0] + map[2] / 2.0, map[1] + map[3] - 8.0, -180.0);
            for _ in 0..30 {
                runtime.frame(1.0 / 60.0);
            }
            let scrolled = keyed_rect(&runtime, "diff-line-right-84");
            assert!(
                scrolled[1] < line[1] - 1.0,
                "{size:?} wheel over the change map scrolls the diff"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "rendering the change map starts no work at {size:?}"
            );
        }
    }

    #[test]
    fn diff_change_map_works_in_split_view_whole_file_and_stays_out_of_source_mode() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::diff_viewer_split, size);
            assert!(
                runtime.find("diff-change-map").is_some(),
                "{size:?} split view keeps the change map"
            );
            assert!(
                runtime.find("diff-change-map-added-0").is_some(),
                "{size:?} split view keeps added markers"
            );
            assert!(
                runtime.find("diff-change-map-removed-0").is_some(),
                "{size:?} split view keeps removed markers"
            );
        }

        let whole_file = render_sized(fixtures::diff_viewer_file, (1360.0, 860.0));
        assert!(
            whole_file.find("diff-change-map").is_some(),
            "whole-file mode keeps the diff change map"
        );
        assert!(
            whole_file.find("diff-change-map-added-0").is_some()
                && whole_file.find("diff-change-map-removed-0").is_some(),
            "whole-file mode keeps both marker tones"
        );

        let mut source = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        install_diff_source_browser(&mut source);
        source.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.list_mode = crate::state::DiffListMode::Source;
            }
        });
        source.frame(1.0 / 60.0);
        assert!(
            source.find("diff-source-preview-text").is_some(),
            "source preview is showing"
        );
        assert!(
            source.find("diff-change-map").is_none(),
            "source preview has no diff markers"
        );
        assert!(
            source.state.shared.drain().is_empty(),
            "source preview render starts no work"
        );
    }

    #[test]
    fn diff_intraline_spans_render_on_changed_words_in_unified_and_split() {
        for scene in [fixtures::diff_viewer, fixtures::diff_viewer_split] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                let runtime = render_sized(scene, size);
                let view = runtime.state.diff_view.as_ref().expect("diff view");
                let file = view.file.as_ref().expect("loaded diff");
                let mut painted = 0usize;
                for line in &file.lines {
                    if line.intraline.is_empty() {
                        continue;
                    }
                    painted += 1;
                    let key = match line.kind {
                        crate::diff::DiffLineKind::Added => {
                            format!("diff-code-right-{}", line.new_no.expect("new line"))
                        }
                        crate::diff::DiffLineKind::Removed => {
                            format!("diff-code-left-{}", line.old_no.expect("old line"))
                        }
                        _ => unreachable!("only paired change rows carry word spans"),
                    };
                    assert!(
                        runtime.find(&key).is_some(),
                        "{key} renders at {size:?} with {scene:?}"
                    );
                    assert_eq!(
                        element_text(&runtime, &key).as_deref(),
                        Some(line.text.as_str()),
                        "word highlights never rewrite the copied line"
                    );
                    for span in &line.intraline {
                        assert!(
                            line.text.is_char_boundary(span.start as usize)
                                && line.text.is_char_boundary(span.end as usize),
                            "{key} has UTF-8-safe spans"
                        );
                    }
                }
                assert_eq!(painted, 4, "two removed and two added rows are paired");
            }
        }
    }

    #[test]
    fn diff_find_hits_paint_over_intraline_word_changes() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        press(&mut runtime, command_key('f'));
        type_text(&mut runtime, "Gastro");
        assert!(
            !keyed_prefix_elements(&runtime, "diff-find-hit-").is_empty(),
            "a word inside a paired added line is found"
        );
        let view = runtime.state.diff_view.as_ref().expect("diff view");
        let file = view.file.as_ref().expect("loaded diff");
        let added = file
            .lines
            .iter()
            .find(|line| {
                line.kind == crate::diff::DiffLineKind::Added && !line.intraline.is_empty()
            })
            .expect("paired added line");
        let key = format!("diff-code-right-{}", added.new_no.expect("new line"));
        assert_eq!(
            element_text(&runtime, &key).as_deref(),
            Some(added.text.as_str()),
            "find highlighting keeps the raw text"
        );
    }

    #[test]
    fn diff_file_header_keeps_path_and_refresh_inside_at_narrow_widths() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::repository_diff, size);
            let header = keyed_rect(&runtime, "diff-file-header");
            let path = keyed_rect(&runtime, "diff-file-path");
            let reload = keyed_rect(&runtime, "diff-file-reload");
            assert!(
                path[0] >= header[0]
                    && path[0] + path[2] <= header[0] + header[2]
                    && path[1] >= header[1]
                    && path[1] + path[3] <= header[1] + header[3],
                "the file path stays inside the header at {size:?}: {path:?} in {header:?}"
            );
            assert!(
                path[2] >= 96.0,
                "the file path keeps a readable minimum at {size:?}: {path:?}"
            );
            assert!(
                reload[0] >= header[0]
                    && reload[0] + reload[2] <= header[0] + header[2]
                    && reload[1] >= header[1]
                    && reload[1] + reload[3] <= header[1] + header[3],
                "the refresh control stays inside the header at {size:?}: {reload:?} in {header:?}"
            );
            assert!(
                header[3] > 60.0,
                "the queue-open header uses two rows at {size:?}: {header:?}"
            );

            let elements = runtime.elements();
            let header_index = elements
                .iter()
                .position(|element| {
                    !element.exiting && element.key.as_deref() == Some("diff-file-header")
                })
                .expect("file header");
            for (index, element) in elements.iter().enumerate() {
                if element.exiting || index == header_index {
                    continue;
                }
                let mut cursor = index;
                let mut inside = false;
                while let Some(parent) = elements[cursor].parent {
                    if parent == header_index {
                        inside = true;
                        break;
                    }
                    cursor = parent;
                }
                if !inside {
                    continue;
                }
                assert!(
                    element.rect[0] >= header[0] - 1.0
                        && element.rect[1] >= header[1] - 1.0
                        && element.rect[0] + element.rect[2] <= header[0] + header[2] + 1.0
                        && element.rect[1] + element.rect[3] <= header[1] + header[3] + 1.0,
                    "header child {:?} escapes the header at {size:?}: {:?} in {header:?}",
                    element.key,
                    element.rect
                );
            }
        }

        // A wide full-width diff keeps the single-row header.
        let runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        let header = keyed_rect(&runtime, "diff-file-header");
        let reload = keyed_rect(&runtime, "diff-file-reload");
        let controls = keyed_rect(&runtime, "diff-view-controls");
        assert!(
            header[3] < 60.0,
            "the wide diff keeps one header row: {header:?}"
        );
        assert!(
            (controls[1] + controls[3] / 2.0 - (reload[1] + reload[3] / 2.0)).abs() < 1.5,
            "wide view controls share the path row: {controls:?} vs {reload:?}"
        );
    }

    #[test]
    fn wrap_toggle_lives_in_the_full_width_scope_bar() {
        type SceneSize = (fn(&mut State), (f32, f32));
        let scenes: [SceneSize; 4] = [
            (fixtures::diff_viewer, (1360.0, 860.0)),
            (fixtures::diff_viewer, (1040.0, 680.0)),
            (fixtures::repository_diff, (1360.0, 860.0)),
            (fixtures::repository_diff, (1040.0, 680.0)),
        ];
        for (scene, size) in scenes {
            let runtime = render_sized(scene, size);
            let bar = keyed_rect(&runtime, "diff-scope-bar");
            let toggle = keyed_rect(&runtime, "diff-wrap-toggle");
            let header = keyed_rect(&runtime, "diff-file-header");
            assert!(
                toggle[0] >= bar[0] && toggle[0] + toggle[2] <= bar[0] + bar[2],
                "wrap toggle stays inside the scope bar at {size:?}: {toggle:?} in {bar:?}"
            );
            if runtime.find("diff-next-unreviewed").is_some() {
                let next = keyed_rect(&runtime, "diff-next-unreviewed");
                assert!(
                    next[0] >= bar[0] && next[0] + next[2] <= bar[0] + bar[2],
                    "the review cluster stays inside the scope bar at {size:?}: {next:?} in {bar:?}"
                );
                assert!(
                    toggle[0] < next[0],
                    "wrap sits before the review cluster at {size:?}: {toggle:?} vs {next:?}"
                );
            }
            assert!(
                toggle[1] + toggle[3] <= header[1] + 0.5,
                "wrap toggle sits in the scope bar above the file header at {size:?}: {toggle:?} vs {header:?}"
            );
            if size.0 >= 1360.0 {
                assert!(
                    text_in_keyed_row(&runtime, "Wrap", "diff-wrap-toggle"),
                    "wide windows spell out Wrap at {size:?}"
                );
            } else {
                assert!(
                    !text_in_keyed_row(&runtime, "Wrap", "diff-wrap-toggle"),
                    "the minimum window uses the icon-only control at {size:?}"
                );
                assert!(
                    element_info(&runtime, "diff-wrap-toggle")
                        .help
                        .as_deref()
                        .is_some_and(|help| help.contains("Long lines")),
                    "the icon control keeps an explanatory tooltip at {size:?}"
                );
            }
            assert!(runtime.state.diff_view.as_ref().expect("diff view").wraps());
        }
    }

    #[test]
    fn diff_wrap_off_scrolls_sideways_under_a_fixed_gutter() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let path = "src/Catalog.Api/Program.cs";
            let long = format!("let value = {};", "abcdefghij".repeat(30));
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            runtime.update(|s, _| {
                if let Some(view) = s.diff_view.as_mut() {
                    view.wrap = Some(true);
                    view.file = Some(Arc::new(crate::diff::FileDiff {
                        path: path.into(),
                        lines: vec![crate::diff::DiffLine {
                            kind: crate::diff::DiffLineKind::Context,
                            old_no: Some(1),
                            new_no: Some(1),
                            text: long.clone(),
                            intraline: Vec::new(),
                        }],
                        ..crate::diff::FileDiff::default()
                    }));
                }
            });
            runtime.frame(1.0 / 60.0);
            let scroll_key = format!("diff-scroll-{path}");
            assert_eq!(
                element_info(&runtime, &scroll_key).scroll_axes,
                [false, true],
                "a wrapped diff keeps one vertical viewport at {size:?}"
            );
            assert!(
                element_info(&runtime, "diff-code-right-1").wrap,
                "the long line wraps by default at {size:?}"
            );

            click(&mut runtime, "diff-wrap-toggle");
            settle(&mut runtime);
            assert_eq!(
                element_info(&runtime, &scroll_key).scroll_axes,
                [true, true],
                "wrap off adds a horizontal viewport at {size:?}"
            );
            assert!(
                !element_info(&runtime, "diff-code-right-1").wrap,
                "the long line no longer wraps at {size:?}"
            );
            let view = runtime.state.diff_view.as_ref().expect("diff view");
            assert_eq!(view.wrap, Some(false));
            assert!(runtime.state.diff_defaults.wrap, "the default stays on");

            let code_before = keyed_rect(&runtime, "diff-code-right-1");
            let gutter_before = keyed_rect(&runtime, "diff-line-right-1");
            let scroll = keyed_rect(&runtime, &scroll_key);
            let (x, y) = (scroll[0] + scroll[2] / 2.0, scroll[1] + scroll[3] / 2.0);
            runtime.pointer_move(x, y);
            for dx in [-420.0, 420.0] {
                runtime.wheel_xy(x, y, dx, 0.0);
                for _ in 0..8 {
                    runtime.frame(1.0 / 60.0);
                }
                if (keyed_rect(&runtime, "diff-code-right-1")[0] - code_before[0]).abs() > 20.0 {
                    break;
                }
            }
            let code_after = keyed_rect(&runtime, "diff-code-right-1");
            assert!(
                (code_after[0] - code_before[0]).abs() > 20.0,
                "unwrapped code scrolls sideways at {size:?}: {code_before:?} -> {code_after:?}"
            );
            let gutter_after = keyed_rect(&runtime, "diff-line-right-1");
            let viewport = keyed_rect(&runtime, &scroll_key);
            assert!(
                (gutter_after[0] - gutter_before[0]).abs() < 6.0,
                "the gutter holds its place at {size:?}: {gutter_before:?} -> {gutter_after:?}"
            );
            assert!(
                gutter_after[0] >= viewport[0] - 1.0 && gutter_after[0] <= viewport[0] + 6.0,
                "the gutter sticks to the pane's left edge at {size:?}: {gutter_after:?} in {viewport:?}"
            );
            assert!(
                element_info(&runtime, "diff-line-right-1").stuck > 0.5,
                "the gutter is stuck to the pane's left edge at {size:?}"
            );
        }
    }

    #[test]
    fn whole_file_wrap_toggle_reaches_both_whole_file_layouts() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            for split in [false, true] {
                let long = format!("let value = {};", "abcdefghij".repeat(30));
                let text = format!("{long}\nsecond line\n");
                let path = "src/Catalog.Api/Program.cs";
                let mut runtime = render_sized(fixtures::diff_viewer_file, size);
                runtime.update(|s, _| {
                    if let Some(view) = s.diff_view.as_mut() {
                        view.wrap = Some(true);
                        view.diff_layout = if split {
                            state::DiffLayout::SideBySide
                        } else {
                            state::DiffLayout::Unified
                        };
                        view.file_contents.insert(
                            crate::diff::FileSide::Source,
                            Arc::new(crate::diff::FileContent::text(text.clone())),
                        );
                        view.file_contents.insert(
                            crate::diff::FileSide::Base,
                            Arc::new(crate::diff::FileContent::text(text.clone())),
                        );
                    }
                });
                runtime.frame(1.0 / 60.0);
                let scroll_key = format!("diff-whole-file-scroll-{path}");
                assert_eq!(
                    element_info(&runtime, &scroll_key).scroll_axes,
                    [false, true],
                    "whole-file rows wrap at {size:?} (split {split})"
                );
                let code_key = if split {
                    "diff-whole-file-code-right-1"
                } else {
                    "diff-whole-file-text"
                };
                let wrapped = if split {
                    element_info(&runtime, code_key).wrap
                } else {
                    runtime
                        .elements()
                        .into_iter()
                        .filter(|element| {
                            !element.exiting && element.text.as_deref() == Some(long.as_str())
                        })
                        .all(|element| element.wrap)
                };
                assert!(wrapped, "the long line wraps at {size:?} (split {split})");

                click(&mut runtime, "diff-wrap-toggle");
                settle(&mut runtime);
                if split {
                    for side in ["base", "source"] {
                        assert_eq!(
                            element_info(
                                &runtime,
                                &format!("diff-whole-file-pane-scroll-{path}-{side}")
                            )
                            .scroll_axes,
                            [true, true],
                            "wrap off gives the {side} whole-file pane a two-axis viewport at {size:?}"
                        );
                    }
                    assert!(
                        !element_info(&runtime, "diff-whole-file-code-right-1").wrap,
                        "the split whole-file cell stops wrapping at {size:?}"
                    );
                } else {
                    assert_eq!(
                        element_info(&runtime, &scroll_key).scroll_axes,
                        [true, true],
                        "wrap off adds a horizontal whole-file viewport at {size:?}"
                    );
                    assert!(
                        runtime
                            .elements()
                            .into_iter()
                            .filter(|element| {
                                !element.exiting && element.text.as_deref() == Some(long.as_str())
                            })
                            .all(|element| !element.wrap),
                        "the unified whole-file line stops wrapping at {size:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn whole_file_split_no_wrap_scrolls_each_pane_sideways() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let path = "src/Catalog.Api/Program.cs";
            let long = format!("let value = {};", "abcdefghij".repeat(30));
            let text = (1..=80)
                .map(|number| {
                    if number == 1 {
                        long.clone()
                    } else {
                        format!("line {number} of a long reviewed file")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
                + "\n";
            let mut runtime = render_sized(fixtures::diff_viewer_file, size);
            runtime.update(|s, _| {
                if let Some(view) = s.diff_view.as_mut() {
                    view.wrap = Some(false);
                    view.diff_layout = state::DiffLayout::SideBySide;
                    view.file_contents.insert(
                        crate::diff::FileSide::Base,
                        Arc::new(crate::diff::FileContent::text(text.clone())),
                    );
                    view.file_contents.insert(
                        crate::diff::FileSide::Source,
                        Arc::new(crate::diff::FileContent::text(text.clone())),
                    );
                }
            });
            for _ in 0..4 {
                runtime.frame(1.0 / 60.0);
            }
            let runtime_scroll = |side: &str| format!("diff-whole-file-pane-scroll-{path}-{side}");
            let base_key = runtime_scroll("base");
            let source_key = runtime_scroll("source");
            assert_eq!(
                element_info(&runtime, &base_key).scroll_axes,
                [true, true],
                "base whole-file pane scrolls both ways at {size:?}"
            );
            assert_eq!(
                element_info(&runtime, &source_key).scroll_axes,
                [true, true],
                "source whole-file pane scrolls both ways at {size:?}"
            );
            assert!(
                !element_info(&runtime, "diff-whole-file-code-left-1").wrap
                    && !element_info(&runtime, "diff-whole-file-code-right-1").wrap,
                "unwrapped whole-file lines do not wrap at {size:?}"
            );

            let base_pane = keyed_rect(&runtime, &base_key);
            let source_pane = keyed_rect(&runtime, &source_key);
            assert!(
                base_pane[0] + base_pane[2] <= source_pane[0] + 1.0,
                "whole-file panes sit side by side at {size:?}: {base_pane:?} {source_pane:?}"
            );
            let left_code = keyed_rect(&runtime, "diff-whole-file-code-left-1");
            let right_code = keyed_rect(&runtime, "diff-whole-file-code-right-1");
            let gutter = keyed_rect(&runtime, "diff-whole-file-gutter-base-1");
            let (x, y) = (base_pane[0] + base_pane[2] / 2.0, base_pane[1] + 40.0);
            runtime.pointer_move(x, y);
            for dx in [-320.0, 320.0] {
                runtime.wheel_xy(x, y, dx, 0.0);
                for _ in 0..8 {
                    runtime.frame(1.0 / 60.0);
                }
                if (keyed_rect(&runtime, "diff-whole-file-code-left-1")[0] - left_code[0]).abs()
                    > 20.0
                {
                    break;
                }
            }
            let left_after = keyed_rect(&runtime, "diff-whole-file-code-left-1");
            let right_after = keyed_rect(&runtime, "diff-whole-file-code-right-1");
            assert!(
                (left_after[0] - left_code[0]).abs() > 20.0,
                "the base whole-file pane scrolls sideways at {size:?}"
            );
            assert!(
                (right_after[0] - right_code[0]).abs() < 1.0,
                "the source whole-file pane keeps its own horizontal position at {size:?}"
            );
            let gutter_after = keyed_rect(&runtime, "diff-whole-file-gutter-base-1");
            assert!(
                (gutter_after[0] - gutter[0]).abs() < 6.0,
                "the whole-file gutter holds its place at {size:?}: {gutter:?} -> {gutter_after:?}"
            );
            assert!(
                element_info(&runtime, "diff-whole-file-gutter-base-1").stuck > 0.5,
                "the whole-file gutter sticks to its pane at {size:?}"
            );

            // The panes mirror their vertical offset so paired rows stay level.
            let left_unit = keyed_rect(&runtime, "diff-whole-file-split-unit-4-base");
            let (x, y) = (base_pane[0] + 40.0, base_pane[1] + base_pane[3] / 2.0);
            runtime.pointer_move(x, y);
            runtime.wheel(x, y, -160.0);
            for _ in 0..4 {
                runtime.frame(1.0 / 60.0);
            }
            runtime.update(|s, tx| {
                s.poll(0.1, tx);
            });
            for _ in 0..4 {
                runtime.frame(1.0 / 60.0);
            }
            let left_after = keyed_rect(&runtime, "diff-whole-file-split-unit-4-base");
            let right_after = keyed_rect(&runtime, "diff-whole-file-split-unit-4-source");
            assert!(
                (left_after[1] - left_unit[1]).abs() > 10.0,
                "the base whole-file pane scrolls vertically at {size:?}"
            );
            assert!(
                (left_after[1] - right_after[1]).abs() < 1.5,
                "the source whole-file pane follows the vertical offset at {size:?}: {left_after:?} {right_after:?}"
            );
        }
    }

    #[test]
    fn split_no_wrap_gives_each_pane_its_own_sideways_scroll() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let path = "src/Catalog.Api/Program.cs";
            let long = format!("let value = {};", "abcdefghij".repeat(30));
            let mut runtime = render_sized(fixtures::diff_viewer_split, size);
            runtime.update(|s, _| {
                if let Some(view) = s.diff_view.as_mut() {
                    view.wrap = Some(false);
                    let mut lines = Vec::new();
                    for number in 1..=80u32 {
                        lines.push(crate::diff::DiffLine {
                            kind: crate::diff::DiffLineKind::Context,
                            old_no: Some(number),
                            new_no: Some(number),
                            text: if number == 1 {
                                long.clone()
                            } else {
                                format!("line {number} of a long reviewed file")
                            },
                            intraline: Vec::new(),
                        });
                    }
                    view.file = Some(Arc::new(crate::diff::FileDiff {
                        path: path.into(),
                        lines,
                        ..crate::diff::FileDiff::default()
                    }));
                }
            });
            runtime.frame(1.0 / 60.0);
            runtime.frame(1.0 / 60.0);
            let old_scroll = format!("diff-pane-scroll-{path}-old");
            let new_scroll = format!("diff-pane-scroll-{path}-new");
            assert_eq!(
                element_info(&runtime, &old_scroll).scroll_axes,
                [true, true],
                "old pane scrolls both ways at {size:?}"
            );
            assert_eq!(
                element_info(&runtime, &new_scroll).scroll_axes,
                [true, true],
                "new pane scrolls both ways at {size:?}"
            );
            let old_pane = keyed_rect(&runtime, &old_scroll);
            let new_pane = keyed_rect(&runtime, &new_scroll);
            assert!(
                old_pane[0] + old_pane[2] <= new_pane[0] + 1.0,
                "the two panes sit side by side at {size:?}: {old_pane:?} {new_pane:?}"
            );

            let old_code = keyed_rect(&runtime, "diff-code-left-1");
            let new_code = keyed_rect(&runtime, "diff-code-right-1");
            let old_gutter = keyed_rect(&runtime, "diff-line-left-1");
            let (x, y) = (old_pane[0] + old_pane[2] / 2.0, old_pane[1] + 40.0);
            runtime.pointer_move(x, y);
            for dx in [-320.0, 320.0] {
                runtime.wheel_xy(x, y, dx, 0.0);
                for _ in 0..8 {
                    runtime.frame(1.0 / 60.0);
                }
                if (keyed_rect(&runtime, "diff-code-left-1")[0] - old_code[0]).abs() > 20.0 {
                    break;
                }
            }
            let old_code_after = keyed_rect(&runtime, "diff-code-left-1");
            let new_code_after = keyed_rect(&runtime, "diff-code-right-1");
            assert!(
                (old_code_after[0] - old_code[0]).abs() > 20.0,
                "the old pane scrolls sideways at {size:?}"
            );
            assert!(
                (new_code_after[0] - new_code[0]).abs() < 1.0,
                "the new pane keeps its own horizontal position at {size:?}"
            );
            let old_gutter_after = keyed_rect(&runtime, "diff-line-left-1");
            assert!(
                (old_gutter_after[0] - old_gutter[0]).abs() < 6.0,
                "the old gutter holds its place at {size:?}"
            );
            assert!(
                element_info(&runtime, "diff-line-left-1").stuck > 0.5,
                "the old gutter sticks to its pane at {size:?}"
            );

            // A vertical scroll in one pane is mirrored to the other on the next poll, keeping
            // the paired rows level.
            let old_row = keyed_rect(&runtime, "diff-split-row-4");
            let (x, y) = (old_pane[0] + 40.0, old_pane[1] + old_pane[3] / 2.0);
            runtime.pointer_move(x, y);
            runtime.wheel(x, y, -160.0);
            for _ in 0..4 {
                runtime.frame(1.0 / 60.0);
            }
            runtime.update(|s, tx| {
                s.poll(0.1, tx);
            });
            for _ in 0..4 {
                runtime.frame(1.0 / 60.0);
            }
            let old_after = keyed_rect(&runtime, "diff-split-row-4");
            let new_after = keyed_rect(&runtime, "diff-split-unit-4-new");
            assert!(
                (old_after[1] - old_row[1]).abs() > 10.0,
                "the old pane scrolls vertically at {size:?}"
            );
            assert!(
                (new_after[1] - old_after[1]).abs() < 1.5,
                "the new pane follows the vertical offset at {size:?}: {old_after:?} {new_after:?}"
            );
        }
    }

    #[test]
    fn split_no_wrap_keeps_inline_cards_inside_their_pane_and_rows_level() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_comments, size);
            runtime.update(|s, _| {
                if let Some(view) = s.diff_view.as_mut() {
                    view.wrap = Some(false);
                    view.diff_layout = state::DiffLayout::SideBySide;
                }
            });
            for _ in 0..30 {
                runtime.frame(1.0 / 60.0);
            }
            // The composer reveals itself in the new pane on mount; one poll mirrors that
            // programmatic offset onto the old pane.
            runtime.update(|s, tx| {
                s.poll(0.1, tx);
            });
            for _ in 0..4 {
                runtime.frame(1.0 / 60.0);
            }
            let path = "src/Catalog.Api/Program.cs";
            let old_pane = keyed_rect(&runtime, &format!("diff-pane-scroll-{path}-old"));
            let new_pane = keyed_rect(&runtime, &format!("diff-pane-scroll-{path}-new"));
            let card = keyed_rect(&runtime, "diff-inline-9101");
            assert!(
                card[0] >= new_pane[0] - 0.5
                    && card[0] + card[2] <= new_pane[0] + new_pane[2] + 0.5,
                "the card stays inside the new pane at {size:?}: {card:?} in {new_pane:?}"
            );
            assert!(
                card[2] <= new_pane[2] + 0.5,
                "the card keeps the pane width, not the wide code width at {size:?}: {card:?} in {new_pane:?}"
            );
            let card_bottom = card[1] + card[3];
            let mut checked = 0usize;
            for index in 0..24 {
                let Some((old_rect, _)) = runtime.presented(&format!("diff-split-row-{index}"))
                else {
                    continue;
                };
                let Some((new_rect, _)) =
                    runtime.presented(&format!("diff-split-unit-{index}-new"))
                else {
                    continue;
                };
                if old_rect[1] < card_bottom {
                    continue;
                }
                assert!(
                    (old_rect[1] - new_rect[1]).abs() < 1.5,
                    "row {index} stays level below a card at {size:?}: {old_rect:?} {new_rect:?}"
                );
                checked += 1;
            }
            assert!(checked > 0, "a row below the card was checked at {size:?}");
            assert!(
                old_pane[0] + old_pane[2] <= new_pane[0] + 1.0,
                "the panes stay side by side at {size:?}"
            );
        }
    }

    #[test]
    fn diff_change_map_is_bounded_for_large_files() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                let mut lines = Vec::new();
                for index in 0..300u32 {
                    lines.push(crate::diff::DiffLine {
                        kind: crate::diff::DiffLineKind::Removed,
                        old_no: Some(index * 4 + 1),
                        new_no: None,
                        text: format!("old {index}"),
                        intraline: Vec::new(),
                    });
                    lines.push(crate::diff::DiffLine {
                        kind: crate::diff::DiffLineKind::Added,
                        new_no: Some(index * 4 + 2),
                        old_no: None,
                        text: format!("new {index}"),
                        intraline: Vec::new(),
                    });
                }
                view.file = Some(Arc::new(crate::diff::FileDiff {
                    path: "src/Catalog.Api/Program.cs".into(),
                    change_type: "edit".into(),
                    additions: 300,
                    deletions: 300,
                    old_line_count: 1_200,
                    new_line_count: 1_200,
                    lines,
                    ..crate::diff::FileDiff::default()
                }));
            }
        });
        runtime.frame(1.0 / 60.0);
        let added = keyed_prefix_elements(&runtime, "diff-change-map-added-");
        let removed = keyed_prefix_elements(&runtime, "diff-change-map-removed-");
        assert!(
            !added.is_empty() && !removed.is_empty(),
            "large diffs keep both tones"
        );
        assert!(
            added.len() + removed.len() <= crate::diff::MAX_CHANGE_MAP_MARKERS,
            "{} markers exceed the cap",
            added.len() + removed.len()
        );
        let map = keyed_rect(&runtime, "diff-change-map");
        assert!(
            added
                .iter()
                .chain(&removed)
                .all(|marker| marker.rect[1] >= map[1] - 0.5
                    && marker.rect[1] + marker.rect[3] <= map[1] + map[3] + 0.5),
            "bucketed markers stay on the track"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "large change map render starts no work"
        );
    }

    #[test]
    fn diff_view_marks_the_selected_file_viewed_from_the_keyboard() {
        let mut runtime = render(fixtures::diff_viewer);
        let path = "/src/Catalog.Api/Program.cs";
        assert!(
            !runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .is_viewed(path)
        );
        press(&mut runtime, plain_key(rune::Key::Text("v".into())));
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .is_viewed(path)
        );
        assert_ne!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .selected
                .as_deref(),
            Some(path),
            "marking the open file viewed advances to the next unreviewed file"
        );
        // Re-select the original file and unmark it; auto-advance never runs on unmarking.
        runtime.update(|s, _| s.select_diff_file(path.to_string()));
        press(&mut runtime, plain_key(rune::Key::Text("v".into())));
        assert!(
            !runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .is_viewed(path)
        );
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .selected
                .as_deref(),
            Some(path),
            "unmarking never advances"
        );
        assert!(runtime.state.diff_view_open());
    }

    #[test]
    fn diff_file_search_filters_files_and_escape_clears_it_first() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_files, size);
            assert!(runtime.find("diff-file-search").is_some(), "{size:?}");
            assert!(
                runtime.find("search").is_none(),
                "{size:?} the changed-file filter has one editable field"
            );
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);

            click(&mut runtime, "diff-file-search");
            type_text(&mut runtime, "GastroModule");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .expect("diff open")
                    .filter
                    .text,
                "GastroModule",
                "{size:?}"
            );
            assert!(
                runtime
                    .find("diff-file-/src/Catalog.Modules/Gastro/GastroModule.cs")
                    .is_some(),
                "{size:?}"
            );
            assert!(
                runtime
                    .find("diff-file-/src/Catalog.Api/Program.cs")
                    .is_none(),
                "{size:?}"
            );
            assert!(
                runtime.find("filter-hit-diff-files").is_some(),
                "{size:?} the changed-file tree paints the matching path"
            );
            assert!(
                runtime
                    .find("diff-folder-/src/Catalog.Modules/Gastro")
                    .is_some(),
                "{size:?} folder paths stay in the filtered tree"
            );

            press(&mut runtime, command_key('a'));
            press(&mut runtime, command_key('c'));
            assert_eq!(
                clipboard.text().map(|text| text.to_string()).as_deref(),
                Some("GastroModule"),
                "{size:?} Cmd+A/C edit the focused file search"
            );

            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(
                runtime.state.diff_view_open(),
                "{size:?} the first Escape clears the filter"
            );
            assert!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .expect("diff open")
                    .filter
                    .text
                    .is_empty(),
                "{size:?}"
            );

            click(&mut runtime, "diff-file-search");
            type_text(&mut runtime, "no-such-file");
            assert!(runtime.find("diff-files-no-match").is_some(), "{size:?}");
            assert!(
                runtime
                    .find("diff-file-/src/Catalog.Api/Program.cs")
                    .is_none(),
                "{size:?}"
            );
            click(&mut runtime, "action");
            assert!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .expect("diff open")
                    .filter
                    .text
                    .is_empty(),
                "{size:?} the clear button empties the search"
            );
            assert!(runtime.find("diff-files-no-match").is_none(), "{size:?}");

            click(&mut runtime, "diff-file-search");
            type_text(&mut runtime, "ocelot");
            let expected: Vec<String> = runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .visible_files()
                .into_iter()
                .map(|change| change.path.clone())
                .collect();
            assert!(expected.len() >= 2, "{size:?}");
            press(&mut runtime, alt_arrow(rune::Key::Down));
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected.clone()),
                Some(expected[0].clone()),
                "{size:?} Alt+Down follows the filtered list"
            );
            press(&mut runtime, alt_arrow(rune::Key::Down));
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected.clone()),
                Some(expected[1].clone()),
                "{size:?}"
            );
        }
    }

    #[test]
    fn diff_view_empty_loading_and_error_states_start_no_network() {
        let mut runtime = render(fixtures::diff_viewer);
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.files.clear();
                view.file = None;
                view.selected = None;
                view.loading_files = true;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-loading").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.loading_files = false;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-files-empty").is_some());
        assert!(
            text_in_keyed_row(&runtime, "No changed files", "diff-files-empty"),
            "the empty state is explicit"
        );

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.error = Some("Azure DevOps returned HTTP 500".into());
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-files-empty").is_some());
        assert!(text_in_keyed_row(
            &runtime,
            "Changed files unavailable",
            "diff-files-empty"
        ));
        assert!(
            runtime.state.shared.drain().is_empty(),
            "empty and error states are read-only"
        );
    }

    /// Drag from the start of one keyed text to the end of another and return the selected text.
    fn drag_select_text(runtime: &mut Runtime<State>, start_key: &str, end_key: &str) -> String {
        let start = keyed_rect(runtime, start_key);
        let end = keyed_rect(runtime, end_key);
        drag_between(
            runtime,
            (start[0] + 2.0, start[1] + start[3] / 2.0),
            (end[0] + end[2] - 2.0, end[1] + end[3] / 2.0),
        );
        runtime.selected_text().unwrap_or_default()
    }

    #[test]
    fn pr_detail_header_selects_and_copies_text_at_both_sizes_and_themes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            for (scene, theme) in [
                (fixtures::pr_detail as fn(&mut State), "dark"),
                (fixtures::pr_detail_light, "light"),
            ] {
                let mut runtime = render_sized(scene, size);
                let clipboard = rune::clipboard::memory();
                runtime.use_clipboard(&clipboard);

                let selected = drag_select_text(&mut runtime, "pr-shell-title", "pr-shell-author");
                assert!(
                    !selected.is_empty(),
                    "{theme} {size:?} dragging across the header selects text"
                );
                assert!(
                    selected.contains("PROJ-41851"),
                    "{theme} {size:?} header selection keeps the title prefix: {selected:?}"
                );
                assert!(
                    selected.contains("Marta"),
                    "{theme} {size:?} the drag spans into the author row: {selected:?}"
                );
                assert!(
                    !selected.contains("Copy link") && !selected.contains("Refresh"),
                    "{theme} {size:?} interactive labels stay out of the selection: {selected:?}"
                );

                let copied = copy_selection(&mut runtime, &clipboard);
                assert_eq!(
                    copied, selected,
                    "{theme} {size:?} copy matches the header drag selection"
                );
                assert!(
                    copied.contains("PROJ-41851") && copied.contains("Marta Kovač"),
                    "{theme} {size:?} copied header text is readable: {copied:?}"
                );

                press(&mut runtime, command_key('a'));
                let whole_header = copy_selection(&mut runtime, &clipboard);
                for expected in [
                    "feat: PROJ-41851",
                    "#31915",
                    "Marta Kovač",
                    "Platform · Catalog",
                    "feat/PROJ-41851",
                    "2/118 viewed",
                ] {
                    assert!(
                        whole_header.contains(expected),
                        "{theme} {size:?} header group copies {expected:?}: {whole_header:?}"
                    );
                }
                assert!(
                    !whole_header.contains("Copy link") && !whole_header.contains("Azure DevOps"),
                    "{theme} {size:?} header copy skips control labels: {whole_header:?}"
                );

                let topbar = drag_select_text(&mut runtime, "topbar-context", "topbar-context");
                assert!(
                    topbar.contains("#31915"),
                    "{theme} {size:?} the PR breadcrumb is selectable: {topbar:?}"
                );
                assert_eq!(
                    copy_selection(&mut runtime, &clipboard),
                    topbar,
                    "{theme} {size:?} copying the PR breadcrumb works"
                );

                click(&mut runtime, "pr-action-menu");
                assert!(
                    runtime.state.pr_action_menu.is_some(),
                    "{theme} {size:?} the action menu still opens beside selectable header text"
                );
                assert!(
                    runtime.state.shared.drain().is_empty(),
                    "{theme} {size:?} selecting and copying header text starts no work"
                );
            }
        }
    }

    #[test]
    fn pr_detail_checks_and_reviewer_text_selects_copies_and_keeps_actions_working() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);

            for (key, expected) in [
                ("pr-policy-eval-catalog-ci-name", "Build · Catalog CI"),
                ("pr-reviewer-name-0", "Alex Morgan"),
            ] {
                scroll_key_into_view(&mut runtime, key, size);
                let rect = keyed_rect(&runtime, key);
                let top = rect[1].max(1.0);
                let bottom = (rect[1] + rect[3]).min(size.1 - 1.0);
                assert!(bottom > top, "{size:?} {key} has a visible hit line");
                let y = (top + bottom) / 2.0;
                drag_between(
                    &mut runtime,
                    (rect[0] + 2.0, y),
                    (rect[0] + rect[2] - 2.0, y),
                );
                let selected = runtime
                    .selected_text()
                    .unwrap_or_else(|| panic!("{size:?} {key} selects text"));
                assert!(
                    !selected.is_empty() && selected.contains(expected),
                    "{size:?} {key} selects {expected:?}: {selected:?}"
                );
                let copied = copy_selection(&mut runtime, &clipboard);
                assert!(
                    copied.contains(expected),
                    "{size:?} {key} copies {expected:?}: {copied:?}"
                );
                assert!(
                    runtime.state.shared.drain().is_empty(),
                    "{size:?} selecting {key} starts no work"
                );
            }

            // Selecting policy text must not swallow a press on the neighbouring control.
            scroll_key_into_view(&mut runtime, "pr-policy-eval-catalog-ci-name", size);
            let policy = keyed_rect(&runtime, "pr-policy-eval-catalog-ci-name");
            drag_between(
                &mut runtime,
                (policy[0] + 2.0, policy[1] + policy[3] / 2.0),
                (policy[0] + policy[2] - 2.0, policy[1] + policy[3] / 2.0),
            );
            assert!(
                runtime
                    .selected_text()
                    .is_some_and(|text| text.contains("Build · Catalog CI")),
                "{size:?} policy text stays selected before the action press"
            );
            runtime.state.backend = None;
            click(&mut runtime, "policy-open-run-eval-catalog-ci");
            assert_eq!(
                runtime.state.screen,
                Screen::Pipelines,
                "{size:?} the policy run action still activates beside selectable text"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} opening the cached policy run starts no work without a backend"
            );
        }
    }

    #[test]
    fn pr_detail_selection_highlight_is_visible_in_both_themes() {
        for dark in [true, false] {
            let k = rune_kit::Kit::neutral(dark);
            let selection = k.selection();
            let background = k.c.bg_base;
            assert!(
                selection.a > 0.0,
                "{dark} selection highlight has visible alpha: {selection:?}"
            );
            let blend = |ink: f32, base: f32| ink * selection.a + base * (1.0 - selection.a);
            let delta = ((blend(selection.r, background.r) - background.r).abs()
                + (blend(selection.g, background.g) - background.g).abs()
                + (blend(selection.b, background.b) - background.b).abs())
                / 3.0;
            assert!(
                delta > 0.01,
                "{dark} selection highlight is distinct from the card background: \
                 selection={selection:?} background={background:?} delta={delta}"
            );
        }
    }

    #[test]
    fn accessibility_kits_hold_wcag_text_floors() {
        fn ratio(foreground: rune::Color, background: rune::Color) -> f32 {
            let foreground = background.mix(foreground.alpha(1.0), foreground.a);
            let (a, b) = (foreground.luminance() + 0.05, background.luminance() + 0.05);
            a.max(b) / a.min(b)
        }

        for dark in [false, true] {
            let base = rune_kit::Kit::neutral(dark).legible_text();
            assert!(
                base.text_short_of_floor().is_empty(),
                "default {dark} kit meets 4.5:1 body / 3.0:1 faint text"
            );
            let high = base.increased_contrast().legible_text();
            assert!(high.is_increased_contrast());
            assert!(
                high.text_short_of_floor().is_empty(),
                "increased-contrast {dark} kit meets 7.0:1 body / 4.5:1 faint text"
            );

            let surface = high.c.bg_base;
            for (name, before, after) in [
                ("text_muted", base.c.text_muted, high.c.text_muted),
                ("text_faint", base.c.text_faint, high.c.text_faint),
                ("border_muted", base.c.border_muted, high.c.border_muted),
                ("border_weak", base.c.border_weak, high.c.border_weak),
                ("border_base", base.c.border_base, high.c.border_base),
            ] {
                assert!(
                    ratio(after, surface) > ratio(before, surface),
                    "{dark} {name} gains contrast: {} -> {}",
                    ratio(before, surface),
                    ratio(after, surface)
                );
            }

            // Staying below the base ink preserves the hierarchy instead of flattening it.
            for kit in [&base, &high] {
                assert!(ratio(kit.c.text_faint, surface) <= ratio(kit.c.text_base, surface));
                assert!(ratio(kit.c.text_muted, surface) <= ratio(kit.c.text_base, surface));
                assert!(ratio(kit.c.text_faint, surface) <= ratio(kit.c.text_muted, surface));
            }
        }
    }

    #[test]
    fn app_kit_follows_increased_contrast_and_system_text_scale() {
        let size = (1360.0, 860.0);
        let base = render_a11y(
            fixtures::dashboard,
            size,
            1.0,
            false,
            state::ThemeChoice::Dark,
        );
        let high = render_a11y(
            fixtures::dashboard,
            size,
            1.0,
            true,
            state::ThemeChoice::Dark,
        );
        assert_ne!(
            element_info(&base, "topbar").border_color,
            element_info(&high, "topbar").border_color,
            "Increase Contrast lifts the topbar border"
        );
        assert_ne!(
            element_info(&base, "topbar-context").text_color,
            element_info(&high, "topbar-context").text_color,
            "Increase Contrast lifts faint secondary text"
        );

        // The default Settings choice follows the OS: no state change, only the runtime scale.
        let scaled = render_a11y(
            fixtures::dashboard,
            size,
            1.25,
            false,
            state::ThemeChoice::Dark,
        );
        let base_size = element_info(&base, "topbar-title")
            .text_style
            .expect("topbar title text style")
            .size;
        let scaled_size = element_info(&scaled, "topbar-title")
            .text_style
            .expect("scaled topbar title text style")
            .size;
        assert!(
            (scaled_size / base_size - 1.25).abs() < 0.01,
            "the app kit applies the OS text scale: {base_size} -> {scaled_size}"
        );
    }

    #[test]
    fn every_text_scale_fits_the_key_surfaces_at_both_sizes() {
        for scale in [1.0, 1.1, 1.25] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                for (name, scene) in A11Y_SCENES {
                    let runtime = render_a11y(scene, size, scale, false, state::ThemeChoice::Dark);
                    let problems = text_fit_problems(&runtime);
                    assert!(
                        problems.is_empty(),
                        "{name} clips text at {scale}x {size:?}: {problems:#?}"
                    );
                    assert!(
                        runtime.state.shared.drain().is_empty(),
                        "{name} at {scale}x {size:?} starts no work while rendering"
                    );
                }
            }
        }
    }

    #[test]
    fn increased_contrast_fits_the_key_surfaces_in_both_themes() {
        for theme in [state::ThemeChoice::Dark, state::ThemeChoice::Light] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                for (name, scene) in A11Y_SCENES {
                    let runtime = render_a11y(scene, size, 1.0, true, theme);
                    let problems = text_fit_problems(&runtime);
                    assert!(
                        problems.is_empty(),
                        "{name} clips text with increased contrast ({theme:?}) at {size:?}: \
                         {problems:#?}"
                    );
                    assert!(
                        runtime.state.shared.drain().is_empty(),
                        "{name} with increased contrast ({theme:?}) at {size:?} starts no work"
                    );
                }
            }
        }
    }

    #[test]
    fn diff_controls_stay_inside_the_window_at_every_text_scale() {
        for scale in [1.0, 1.1, 1.25] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                let runtime = render_a11y(
                    fixtures::diff_viewer,
                    size,
                    scale,
                    false,
                    state::ThemeChoice::Dark,
                );
                for key in [
                    "diff-scope-bar",
                    "diff-file-header",
                    "diff-view-controls",
                    "diff-next-unreviewed",
                    "diff-hide-viewed",
                    "diff-auto-advance",
                ] {
                    let [x, _, width, _] = keyed_rect(&runtime, key);
                    assert!(
                        x >= -0.5 && x + width <= size.0 + 0.5,
                        "{key} escapes the window at {scale}x {size:?}: x={x} width={width}"
                    );
                }
            }
        }
    }

    #[test]
    fn settings_text_size_choice_persists_without_starting_work() {
        let mut runtime = render_sized(fixtures::settings, (1360.0, 860.0));
        for choice in state::TextScaleChoice::ALL {
            assert!(
                runtime
                    .find(&format!("settings-text-scale-{}", choice.as_str()))
                    .is_some(),
                "the Settings appearance card exposes {}",
                choice.label()
            );
        }

        click(&mut runtime, "settings-text-scale-125");
        assert_eq!(runtime.state.text_scale, state::TextScaleChoice::Percent125);
        assert_eq!(
            runtime.state.db.pref("text_scale").unwrap().as_deref(),
            Some("125"),
            "the choice survives a restart"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "changing text size runs no network or CLI work"
        );

        // The next frame rebuilds the Kit with the chosen scale.
        runtime.frame(0.0);
        let scaled_size = element_info(&runtime, "topbar-title")
            .text_style
            .expect("topbar title text style")
            .size;
        assert!(
            (scaled_size / 15.0 - 1.25).abs() < 0.01,
            "125% grows the topbar title: {scaled_size}"
        );

        click(&mut runtime, "settings-text-scale-system");
        assert_eq!(runtime.state.text_scale, state::TextScaleChoice::System);
        assert_eq!(
            runtime.state.db.pref("text_scale").unwrap().as_deref(),
            Some("system")
        );
    }

    #[test]
    fn pr_detail_shows_description_merge_actions_and_diff_progress() {
        let mut runtime = render_sized(fixtures::pr_detail, (1360.0, 860.0));
        assert!(runtime.find("pr-detail").is_some());
        assert!(runtime.find("pr-description-toggle").is_some());
        assert!(runtime.find("jira-detail").is_some());
        assert!(runtime.find("jira-fix-version-PROJ-41851").is_some());
        assert!(runtime.find("pr-view-changes").is_none());
        assert!(runtime.find("pr-approve").is_some());
        assert!(runtime.find("pr-action-menu").is_some());
        assert!(runtime.find("pr-reject").is_some());
        assert!(
            runtime.find("pr-complete").is_none(),
            "the fixture has failed and queued blocking policies"
        );
        assert!(runtime.find("pr-auto-complete").is_some());
        assert!(runtime.find("pr-checks-summary").is_some());
        assert!(runtime.find("pr-viewed-summary").is_some());
        assert!(runtime.find("pr-open-ado").is_some());
        assert!(runtime.find("pr-view-checks").is_some());

        let pr = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");
        assert_eq!(
            runtime.state.diff_stats_for(&pr).map(|s| s.files),
            Some(118)
        );

        let (x, y) = runtime
            .find("pr-description-toggle")
            .expect("description toggle");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.pr_description_open);
    }

    #[test]
    fn pr_detail_shows_grouped_comments_and_a_pr_composer() {
        let mut runtime = render_sized(fixtures::pr_detail, (1360.0, 860.0));
        assert!(runtime.find("pr-comments").is_some());
        assert!(
            runtime
                .find("pr-comments-file-src/Catalog.Api/Program.cs")
                .is_some(),
            "file-level threads stay reachable from the Overview"
        );
        assert!(runtime.find("pr-comment-thread-9103").is_some());
        assert!(
            runtime.find("pr-comment-thread-9106").is_some(),
            "PR-level threads render under the description"
        );
        assert!(
            runtime.find("pr-comment-thread-9101").is_some(),
            "line threads also render with their file comments in Overview"
        );
        assert!(
            runtime
                .find("pr-comments-file-src/Catalog.Modules/Gastro/GastroModule.cs")
                .is_some(),
            "line comments stay grouped under their file"
        );
        assert!(
            runtime.find("pr-comment-thread-9107").is_none(),
            "automatic system activity is hidden by default"
        );
        assert!(runtime.find("pr-comments-toggle-system").is_some());
        click(&mut runtime, "pr-comments-toggle-system");
        assert!(
            runtime.find("pr-comment-thread-9107").is_some(),
            "the system toggle reveals automatic activity"
        );
        assert!(runtime.find("pr-comment-system-9107").is_some());
        click(&mut runtime, "pr-comments-toggle-system");
        assert!(
            runtime.find("pr-comment-thread-9107").is_none(),
            "the system toggle hides automatic activity again"
        );
        assert!(
            runtime.find("pr-comment-jump-9103").is_none(),
            "thread actions stay behind the quiet overflow by default"
        );
        assert!(runtime.find("pr-thread-menu-9103").is_some());
        runtime.update(|_, tx| tx.scroll_into_view("pr-thread-menu-9103"));
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-thread-menu-9103");
        assert!(runtime.find("pr-thread-menu-jump-9103").is_some());
        click(&mut runtime, "pr-thread-menu-9103");
        assert!(runtime.find("pr-thread-menu-jump-9103").is_none());
        assert!(runtime.find("pr-comments-new").is_some());
        assert!(runtime.find("pr-comments-empty").is_none());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "comments render from state, not the network"
        );

        click(&mut runtime, "pr-comments-new");
        assert!(runtime.find("pr-comment-input").is_some());
        assert!(runtime.find("pr-comment-submit").is_some());
        assert!(runtime.find("pr-comment-cancel").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "opening the PR composer starts no request"
        );

        runtime.update(|s, _| {
            if let Some(comments) = &mut s.pr_comments
                && let Some(composer) = &mut comments.composer
            {
                composer.text = rune::TextEdit::new("A pull-request comment");
            }
        });
        runtime.frame(1.0 / 60.0);
        runtime.update(|s, _| s.submit_pr_comment());
        runtime.frame(1.0 / 60.0);
        let composer = runtime
            .state
            .pr_comments
            .as_ref()
            .and_then(|comments| comments.composer.as_ref())
            .expect("local failure keeps the PR composer");
        assert_eq!(
            composer.error.as_deref(),
            Some("No Azure DevOps provider is available.")
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a missing backend never starts a PR comment request"
        );
        click(&mut runtime, "pr-comment-cancel");
    }

    #[test]
    fn pr_detail_comment_thread_actions_are_explicit() {
        let mut runtime = render_sized(fixtures::pr_detail, (1360.0, 860.0));
        runtime.state.backend = None;
        runtime.frame(1.0 / 60.0);
        for (thread_menu, items) in [
            (
                "pr-thread-menu-9106",
                &[
                    "pr-thread-menu-reply-9106",
                    "pr-thread-menu-resolve-9106",
                    "pr-thread-menu-close-9106",
                ][..],
            ),
            (
                "pr-thread-menu-9103",
                &[
                    "pr-thread-menu-reply-9103",
                    "pr-thread-menu-reopen-9103",
                    "pr-thread-menu-close-9103",
                    "pr-thread-menu-jump-9103",
                ][..],
            ),
        ] {
            assert!(
                runtime.find(thread_menu).is_some(),
                "thread menu {thread_menu}"
            );
            for item in items.iter().copied() {
                assert!(
                    runtime.find(item).is_none(),
                    "{item} stays hidden until the overflow opens"
                );
            }
            runtime.update(|_, tx| tx.scroll_into_view(thread_menu));
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, thread_menu);
            for item in items.iter().copied() {
                assert!(runtime.find(item).is_some(), "detail action {item}");
            }
            assert!(
                runtime.state.shared.drain().is_empty(),
                "opening a thread action menu starts no request"
            );
            click(&mut runtime, thread_menu);
        }
        runtime.update(|s, _| {
            s.start_pr_reply(9_106);
        });
        runtime.frame(1.0 / 60.0);
        let composer = runtime
            .state
            .pr_comments
            .as_ref()
            .and_then(|comments| comments.composer.as_ref())
            .expect("detail reply composer");
        assert_eq!(composer.scope_label(), "Reply · Pull request thread");
        assert!(
            runtime.state.shared.drain().is_empty(),
            "opening a reply composer never posts"
        );
        runtime.update(|s, _| {
            s.cancel_pr_comment();
            s.set_pr_thread_status(9_106, crate::comments::ThreadStatus::Fixed);
        });
        runtime.frame(1.0 / 60.0);
        let comments = runtime.state.pr_comments.as_ref().expect("comments");
        assert_eq!(comments.thread_busy, None);
        assert_eq!(
            comments.thread_error.as_ref().map(|(id, _)| *id),
            Some(9_106),
            "a local failure stays attached to the thread"
        );
        assert!(runtime.find("pr-comment-thread-error-9106").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a missing backend never starts a status request"
        );
    }

    #[test]
    fn comment_thread_menus_are_closed_by_default_and_open_explicitly() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            assert!(runtime.find("pr-thread-menu-9103").is_some(), "{size:?}");
            assert!(
                runtime.find("pr-thread-menu-jump-9103").is_none(),
                "{size:?} the thread overflow starts closed"
            );
            assert!(
                runtime.find("pr-comment-menu-edit-9103-91031").is_none(),
                "{size:?} the own-comment overflow starts closed"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} rendering the menus starts no worker"
            );
            runtime.update(|_, tx| tx.scroll_into_view("pr-thread-menu-9103"));
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-thread-menu-9103");
            assert!(
                runtime.find("pr-thread-menu-reply-9103").is_some(),
                "{size:?} opening the thread overflow reveals Reply"
            );
            assert!(
                runtime.find("pr-thread-menu-reopen-9103").is_some(),
                "{size:?} a settled thread offers Reopen"
            );
            assert!(
                runtime.find("pr-thread-menu-jump-9103").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} opening a thread menu starts no worker"
            );
            let panel = keyed_rect(&runtime, "pr-thread-menu-panel-9103");
            let last_action = keyed_rect(&runtime, "pr-thread-menu-jump-9103");
            assert!(
                last_action[0] > panel[0] + panel[2] * 0.4,
                "{size:?} thread actions sit on the right half: {last_action:?} in {panel:?}"
            );
            assert!(
                last_action[0] + last_action[2] >= panel[0] + panel[2] - 8.0,
                "{size:?} thread actions end at the right edge: {last_action:?} in {panel:?}"
            );
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(
                runtime.find("pr-thread-menu-jump-9103").is_none(),
                "{size:?} Escape closes the thread overflow"
            );

            let mut runtime = render_sized(fixtures::diff_viewer, size);
            assert!(runtime.find("diff-thread-menu-9101").is_some(), "{size:?}");
            assert!(
                runtime.find("diff-thread-menu-reply-9101").is_none(),
                "{size:?} the inline overflow starts closed"
            );
            assert!(
                runtime.find("diff-comment-menu-9101-91012").is_some(),
                "{size:?} the signed-in author's own reply keeps a quiet overflow"
            );
            assert!(
                runtime.find("diff-comment-menu-edit-9101-91012").is_none(),
                "{size:?} the comment overflow starts closed"
            );
            runtime.update(|_, tx| tx.scroll_into_view("diff-thread-menu-9101"));
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "diff-thread-menu-9101");
            assert!(
                runtime.find("diff-thread-menu-reply-9101").is_some(),
                "{size:?} the inline overflow carries Reply"
            );
            assert!(
                runtime.find("diff-thread-menu-resolve-9101").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} opening the inline overflow starts no worker"
            );
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(
                runtime.find("diff-thread-menu-reply-9101").is_none(),
                "{size:?} Escape closes the inline overflow"
            );
            assert!(
                runtime.state.diff_view_open(),
                "{size:?} Escape only dismisses the menu"
            );
        }
    }

    #[test]
    fn collapsed_overview_threads_build_no_comment_bodies() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            assert!(
                runtime.find("pr-comment-body-9106-91061").is_some(),
                "{size:?} expanded threads render their body"
            );
            runtime.update(|_, tx| tx.scroll_into_view("pr-thread-collapse-9106"));
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-thread-collapse-9106");
            assert!(
                runtime.find("pr-comment-thread-9106").is_some(),
                "{size:?} the header stays"
            );
            assert!(
                runtime.find("pr-thread-collapse-9106").is_some(),
                "{size:?} the collapse affordance stays"
            );
            assert!(
                runtime.find("pr-comment-thread-collapsed-9106").is_some(),
                "{size:?} a one-line summary replaces the body"
            );
            assert!(
                runtime.find("pr-comment-body-9106-91061").is_none(),
                "{size:?} a collapsed thread builds no comment body"
            );
            assert_eq!(
                runtime.presented_focus_key(),
                Some("pr-thread-collapse-9106"),
                "{size:?} collapsing keeps focus on the header toggle"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} collapsing starts no worker"
            );

            click(&mut runtime, "pr-thread-collapse-9106");
            assert!(
                runtime.find("pr-comment-thread-collapsed-9106").is_none(),
                "{size:?} expanding removes the summary"
            );
            assert!(
                runtime.find("pr-comment-body-9106-91061").is_some(),
                "{size:?} expanding mounts the body again"
            );

            // The signed-in author's own comment threads lose their per-comment overflow too.
            runtime.update(|_, tx| tx.scroll_into_view("pr-thread-collapse-9103"));
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-thread-collapse-9103");
            assert!(
                runtime.find("pr-comment-menu-9103-91031").is_none(),
                "{size:?} collapsed cards build no own-comment menus"
            );
            assert!(
                runtime.find("pr-comment-body-9103-91031").is_none(),
                "{size:?}"
            );
            assert!(
                runtime.find("pr-comment-thread-collapsed-9103").is_some(),
                "{size:?}"
            );
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
        }
    }

    #[test]
    fn collapsed_inline_threads_build_no_comment_bodies() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            assert!(runtime.find("diff-comment-body-9101-91011").is_some());
            assert!(runtime.find("diff-comment-body-9101-91012").is_some());
            runtime.update(|_, tx| tx.scroll_into_view("diff-thread-collapse-9101"));
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "diff-thread-collapse-9101");
            assert!(runtime.find("diff-thread-9101").is_some(), "{size:?}");
            assert!(
                runtime.find("diff-thread-collapsed-9101").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("diff-comment-body-9101-91011").is_none(),
                "{size:?} the first comment body is not built"
            );
            assert!(
                runtime.find("diff-comment-body-9101-91012").is_none(),
                "{size:?} reply bodies are not built"
            );
            assert!(
                runtime.find("diff-comment-menu-9101-91012").is_none(),
                "{size:?} own-comment controls are not built"
            );
            assert!(
                runtime.find("diff-thread-menu-9101").is_some(),
                "{size:?} thread actions stay reachable from the header"
            );
            assert_eq!(
                runtime.presented_focus_key(),
                Some("diff-thread-collapse-9101"),
                "{size:?} collapsing keeps focus on the header toggle"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} collapsing starts no worker"
            );

            click(&mut runtime, "diff-thread-collapse-9101");
            assert!(
                runtime.find("diff-thread-collapsed-9101").is_none(),
                "{size:?}"
            );
            assert!(runtime.find("diff-comment-body-9101-91011").is_some());
            assert!(runtime.find("diff-comment-body-9101-91012").is_some());
        }
    }

    #[test]
    fn pr_detail_comments_loading_empty_and_error_states_start_no_network() {
        let mut runtime = render_sized(fixtures::pr_detail, (1360.0, 860.0));
        runtime.update(|s, _| {
            if let Some(comments) = &mut s.pr_comments {
                comments.threads = crate::comments::ThreadIndex::default();
                comments.loading = true;
                comments.error = None;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("pr-comments-loading").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        runtime.update(|s, _| {
            if let Some(comments) = &mut s.pr_comments {
                comments.loading = false;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("pr-comments-empty").is_some());

        runtime.update(|s, _| {
            if let Some(comments) = &mut s.pr_comments {
                comments.error = Some("Azure DevOps returned HTTP 500".into());
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("pr-comments-error").is_some());
        assert!(runtime.find("pr-comments-retry").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "loading, empty and error states are read-only"
        );
    }

    #[test]
    fn pr_detail_comments_render_under_the_description_at_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            assert!(
                runtime.find("pr-tab-comments").is_none(),
                "{size:?} must not offer a Comments tab"
            );
            assert!(
                !text_in_keyed_row(&runtime, "Comments", "pr-tabs"),
                "{size:?} tab bar still labels a Comments tab"
            );
            assert!(runtime.find("pr-tab-overview").is_some(), "{size:?}");
            assert!(runtime.find("pr-comments").is_some(), "{size:?}");
            assert!(
                runtime.find("pr-comments-group-general").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("pr-comment-thread-9106").is_some(),
                "{size:?} PR-level thread"
            );
            assert!(
                runtime.find("pr-comments-group-files").is_some(),
                "{size:?} file-level threads stay reachable"
            );
            assert!(
                runtime.find("pr-comment-thread-9103").is_some(),
                "{size:?} file-level thread"
            );
            assert!(
                runtime.find("pr-comments-line-hint").is_some(),
                "{size:?} line comments point at the diff"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} rendering comments starts no worker"
            );

            let description = keyed_rect(&runtime, "pr-description-toggle");
            let comments = keyed_rect(&runtime, "pr-comments");
            let detail = keyed_rect(&runtime, "pr-detail");
            assert!(
                comments[1] >= description[1] + description[3],
                "{size:?} comments should sit below the description: {comments:?} vs {description:?}"
            );
            assert!(
                comments[1] + comments[3] <= detail[1] + detail[3] + 1.0,
                "{size:?} comments should stay inside the Overview card: {comments:?} vs {detail:?}"
            );

            // The retired tab must restore as Overview instead of leaving no active tab.
            runtime.update(|s, _| {
                s.pr_tab = crate::state::PrTab::Comments;
            });
            settle(&mut runtime);
            assert!(runtime.find("pr-detail").is_some(), "{size:?}");
            assert!(runtime.find("pr-comments").is_some(), "{size:?}");
            assert_eq!(
                runtime.state.pr_tab.normalized(),
                crate::state::PrTab::Overview
            );
        }
    }

    #[test]
    fn pr_detail_page_tabs_fit_one_row_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::pr_detail, size);
            let keys = [
                "pr-tab-overview",
                "pr-tab-diff",
                "pr-tab-commits",
                "pr-tab-updates",
            ];
            let rects: Vec<(&str, [f32; 4])> = keys
                .iter()
                .map(|key| (*key, keyed_rect(&runtime, key)))
                .collect();
            for (key, rect) in &rects {
                assert!(
                    rect[0] >= -0.5 && rect[0] + rect[2] <= size.0 + 0.5,
                    "{size:?} {key} stays inside the window: {rect:?}"
                );
                assert!(
                    rect[3] <= 31.5,
                    "{size:?} {key} keeps the compact page-tab height: {rect:?}"
                );
            }
            for pair in rects.windows(2) {
                let (left_key, left) = &pair[0];
                let (right_key, right) = &pair[1];
                assert!(
                    (left[1] - right[1]).abs() < 0.5,
                    "{size:?} tabs share one row: {left_key} {left:?} vs {right_key} {right:?}"
                );
                assert!(
                    left[0] + left[2] <= right[0] + 0.5,
                    "{size:?} tabs overlap: {left_key} {left:?} vs {right_key} {right:?}"
                );
            }
            assert!(
                element_text(&runtime, "pr-tab-diff-count")
                    .and_then(|count| count.parse::<usize>().ok())
                    .is_some_and(|count| count > 0),
                "{size:?} the diff tab carries its file count"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} rendering the detail tabs starts no work"
            );
        }
    }

    #[test]
    fn pr_shell_tabs_switch_in_both_pr_contexts_and_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            for (fixture, expected_title) in [
                (fixtures::pr_detail as fn(&mut State), "Catalog"),
                (fixtures::pull_requests, "Pull requests"),
            ] {
                let mut runtime = render_sized(fixture, size);
                for key in [
                    "pr-tabs",
                    "pr-tab-overview",
                    "pr-tab-diff",
                    "pr-tab-commits",
                    "pr-tab-updates",
                ] {
                    assert!(runtime.find(key).is_some(), "{key} at {size:?}");
                }
                assert!(
                    runtime.find("pr-tab-comments").is_none(),
                    "{size:?} Comments tab is retired"
                );
                assert!(runtime.find("pr-comments").is_some(), "{size:?}");
                assert!(runtime.find("pr-detail").is_some(), "{size:?}");
                assert_eq!(
                    element_text(&runtime, "topbar-title").as_deref(),
                    Some(expected_title),
                    "the topbar keeps the PR/repository context"
                );

                click(&mut runtime, "pr-tab-diff");
                assert!(runtime.state.diff_view_open(), "{size:?}");
                assert!(runtime.find("diff-workspace").is_some(), "{size:?}");
                assert!(runtime.find("pr-tabs").is_some(), "{size:?}");
                for key in [
                    "pr-shell-header",
                    "pr-shell-updated",
                    "pr-review-actions",
                    "pr-approve",
                    "pr-reject",
                    "pr-checks-summary",
                    "pr-viewed-summary",
                    "pr-open-ado",
                    "pr-refresh",
                ] {
                    assert!(
                        runtime.find(key).is_some(),
                        "shared header keeps {key} on Diff at {size:?}"
                    );
                }
                assert_eq!(
                    element_text(&runtime, "topbar-title").as_deref(),
                    Some(expected_title)
                );

                for (tab, content) in [
                    ("pr-tab-commits", "pr-commits"),
                    ("pr-tab-updates", "pr-updates"),
                ] {
                    click(&mut runtime, tab);
                    assert!(runtime.find(content).is_some(), "{content} at {size:?}");
                    for key in [
                        "pr-shell-header",
                        "pr-shell-updated",
                        "pr-review-actions",
                        "pr-approve",
                        "pr-reject",
                        "pr-checks-summary",
                        "pr-viewed-summary",
                        "pr-open-ado",
                        "pr-refresh",
                    ] {
                        assert!(
                            runtime.find(key).is_some(),
                            "shared header keeps {key} on {tab} at {size:?}"
                        );
                    }
                }
                click(&mut runtime, "pr-tab-overview");
                assert!(runtime.find("pr-detail").is_some(), "{size:?}");
                assert!(runtime.find("pr-comments").is_some(), "{size:?}");
                assert_eq!(runtime.state.pr_tab, crate::state::PrTab::Overview);

                click(&mut runtime, "pr-tab-commits");
                click(&mut runtime, "nav-back");
                assert_eq!(runtime.state.pr_tab, crate::state::PrTab::Overview);
                assert!(runtime.find("pr-detail").is_some());
            }
        }
    }

    #[test]
    fn pr_shell_header_height_is_identical_on_every_tab() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            for (fixture, label) in [
                (fixtures::pr_detail as fn(&mut State), "repository"),
                (fixtures::pull_requests, "global"),
            ] {
                let mut runtime = render_sized(fixture, size);
                let mut heights = Vec::new();
                for tab in [
                    "pr-tab-overview",
                    "pr-tab-diff",
                    "pr-tab-commits",
                    "pr-tab-updates",
                ] {
                    click(&mut runtime, tab);
                    let rect = keyed_rect(&runtime, "pr-shell-header");
                    heights.push(rect[3]);
                }
                let first = heights[0];
                for (index, height) in heights.iter().enumerate() {
                    assert!(
                        (height - first).abs() < 0.5,
                        "{label} {size:?} tab {index} header height {height} differs from {first}"
                    );
                }
            }
        }
    }

    #[test]
    fn pr_shell_updated_time_is_visible_on_every_tab() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            for (fixture, label) in [
                (fixtures::pr_detail as fn(&mut State), "repository"),
                (fixtures::pull_requests, "global"),
            ] {
                let mut runtime = render_sized(fixture, size);
                for tab in [
                    "pr-tab-overview",
                    "pr-tab-diff",
                    "pr-tab-commits",
                    "pr-tab-updates",
                ] {
                    click(&mut runtime, tab);
                    let label_text = element_text(&runtime, "pr-shell-updated")
                        .unwrap_or_else(|| panic!("{label} {size:?} {tab} updated"));
                    assert!(
                        label_text.starts_with("updated "),
                        "{label} {size:?} {tab}: {label_text}"
                    );
                }
            }
        }
    }

    #[test]
    fn pr_header_actions_follow_azure_state_matrix() {
        #[derive(Clone, Copy)]
        enum DetailCase {
            Policies(&'static [(&'static str, bool)]),
            Loading,
            Error,
            Missing,
        }
        struct Case {
            name: &'static str,
            status: &'static str,
            draft: bool,
            merge: &'static str,
            auto: bool,
            vote: i32,
            detail: DetailCase,
            expect: &'static [&'static str],
        }
        fn apply(runtime: &mut Runtime<State>, case: &Case) {
            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot
                        .prs_open
                        .iter_mut()
                        .chain(snapshot.prs_merged.iter_mut())
                    {
                        if pr.id != 31915 {
                            continue;
                        }
                        pr.status = case.status.into();
                        pr.draft = case.draft;
                        pr.merge_status = case.merge.into();
                        pr.auto_complete = case.auto.then(|| crate::model::PrAutoComplete {
                            set_by: "Alex Morgan".into(),
                            merge_strategy: "squash".into(),
                            delete_source_branch: false,
                        });
                        for reviewer in &mut pr.reviewers {
                            if reviewer
                                .unique_name
                                .eq_ignore_ascii_case("alex@contoso.com")
                            {
                                reviewer.vote = case.vote;
                            }
                        }
                    }
                }
                if matches!(case.detail, DetailCase::Missing) {
                    s.pr_detail = None;
                } else if let Some(detail) = s.pr_detail.as_mut() {
                    detail.loading = matches!(case.detail, DetailCase::Loading);
                    detail.error = matches!(case.detail, DetailCase::Error)
                        .then(|| "Azure DevOps returned HTTP 500".into());
                    detail.policies = match case.detail {
                        DetailCase::Policies(rows) => rows
                            .iter()
                            .enumerate()
                            .map(|(index, (status, blocking))| crate::model::Policy {
                                name: "Build · Catalog CI".into(),
                                kind: "Build".into(),
                                status: (*status).into(),
                                blocking: *blocking,
                                detail: String::new(),
                                evaluation_id: format!("eval-catalog-ci-{index}"),
                                build_id: Some(8842),
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                }
            });
            settle(runtime);
        }

        let all_keys = [
            "pr-approve",
            "pr-reject",
            "pr-complete",
            "pr-auto-complete",
            "pr-cancel-auto-complete",
            "pr-publish",
        ];
        let completion_keys = [
            "pr-complete",
            "pr-auto-complete",
            "pr-cancel-auto-complete",
            "pr-publish",
        ];
        let cases = [
            Case {
                name: "complete available",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 0,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &["pr-approve", "pr-reject", "pr-complete"],
            },
            Case {
                name: "blocking policy failed",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 0,
                detail: DetailCase::Policies(&[("rejected", true)]),
                expect: &["pr-approve", "pr-reject", "pr-auto-complete"],
            },
            Case {
                name: "blocking policy pending",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 0,
                detail: DetailCase::Policies(&[("queued", true)]),
                expect: &["pr-approve", "pr-reject", "pr-auto-complete"],
            },
            Case {
                name: "policies loading",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 0,
                detail: DetailCase::Loading,
                expect: &["pr-approve", "pr-reject", "pr-auto-complete"],
            },
            Case {
                name: "policies failed to load",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 0,
                detail: DetailCase::Error,
                expect: &["pr-approve", "pr-reject", "pr-auto-complete"],
            },
            Case {
                name: "policy detail missing",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 0,
                detail: DetailCase::Missing,
                expect: &["pr-approve", "pr-reject", "pr-auto-complete"],
            },
            Case {
                name: "non-blocking failure does not block",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 0,
                detail: DetailCase::Policies(&[("approved", true), ("rejected", false)]),
                expect: &["pr-approve", "pr-reject", "pr-complete"],
            },
            Case {
                name: "merge conflicts",
                status: "active",
                draft: false,
                merge: "conflicts",
                auto: false,
                vote: 0,
                detail: DetailCase::Policies(&[("rejected", true)]),
                expect: &["pr-approve", "pr-reject"],
            },
            Case {
                name: "draft",
                status: "active",
                draft: true,
                merge: "conflicts",
                auto: false,
                vote: 0,
                detail: DetailCase::Policies(&[("rejected", true)]),
                expect: &["pr-publish"],
            },
            Case {
                name: "draft with stale auto-complete",
                status: "active",
                draft: true,
                merge: "succeeded",
                auto: true,
                vote: 0,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &["pr-publish"],
            },
            Case {
                name: "current user approved",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 10,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &["pr-reject", "pr-complete"],
            },
            Case {
                name: "current user approved with suggestions",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 5,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &["pr-reject", "pr-complete"],
            },
            Case {
                name: "current user rejected",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: -10,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &["pr-approve", "pr-complete"],
            },
            Case {
                name: "current user waits for author",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: -5,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &["pr-approve", "pr-reject", "pr-complete"],
            },
            Case {
                name: "auto-complete active while blocked",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: true,
                vote: 0,
                detail: DetailCase::Policies(&[("rejected", true)]),
                expect: &["pr-approve", "pr-reject", "pr-cancel-auto-complete"],
            },
            Case {
                name: "auto-complete active and ready",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: true,
                vote: 10,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &["pr-reject", "pr-cancel-auto-complete"],
            },
            Case {
                name: "merged",
                status: "completed",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 10,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &[],
            },
            Case {
                name: "abandoned",
                status: "abandoned",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 10,
                detail: DetailCase::Policies(&[("approved", true)]),
                expect: &[],
            },
        ];

        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut header_heights = Vec::new();
            for case in &cases {
                let mut runtime = render_sized(fixtures::pr_detail, size);
                apply(&mut runtime, case);
                let label = format!("{} at {size:?}", case.name);

                for key in all_keys {
                    let present = runtime.find(key).is_some();
                    assert_eq!(
                        present,
                        case.expect.contains(&key),
                        "{label}: {key} visibility"
                    );
                }
                assert!(runtime.find("pr-review-actions").is_some(), "{label}");
                assert!(
                    runtime.find("pr-action-menu").is_some(),
                    "{label}: management actions stay available"
                );

                let header = keyed_rect(&runtime, "pr-shell-header");
                let status = keyed_rect(&runtime, "pr-status-actions");
                let actions = keyed_rect(&runtime, "pr-review-actions");
                header_heights.push(header[3]);
                let header_right = header[0] + header[2];
                let actions_right = actions[0] + actions[2];
                assert!(
                    actions_right <= header_right && header_right - actions_right <= 20.0,
                    "{label}: review actions are not right-aligned: {actions:?} in {header:?}"
                );
                assert!(
                    actions[1] >= status[1]
                        && actions[1] + actions[3] <= status[1] + status[3] + 1.0,
                    "{label}: actions leave the status row: {actions:?} in {status:?}"
                );
                assert!(
                    actions[3] <= 30.0,
                    "{label}: actions wrapped to a new row: {actions:?}"
                );

                if let Some(primary) = case.expect.iter().find(|key| completion_keys.contains(key))
                {
                    let primary_rect = keyed_rect(&runtime, primary);
                    for key in case.expect {
                        if key == primary {
                            continue;
                        }
                        let other = keyed_rect(&runtime, key);
                        assert!(
                            primary_rect[0] >= other[0] + other[2] - 0.5,
                            "{label}: {primary} is not the rightmost primary action: {primary_rect:?} vs {key} {other:?}"
                        );
                    }
                }

                assert!(
                    runtime.state.shared.drain().is_empty(),
                    "{label}: rendering starts no network work"
                );
            }
            let first = header_heights[0];
            for height in &header_heights {
                assert!(
                    (height - first).abs() < 0.5,
                    "{size:?}: header height {height} differs from {first} across action states"
                );
            }
        }

        let mut runtime = render_sized(fixtures::pr_detail, (1360.0, 860.0));
        apply(
            &mut runtime,
            &Case {
                name: "vote in flight",
                status: "active",
                draft: false,
                merge: "succeeded",
                auto: false,
                vote: 0,
                detail: DetailCase::Policies(&[("rejected", true)]),
                expect: &["pr-approve", "pr-reject", "pr-auto-complete"],
            },
        );
        runtime.update(|s, _| {
            s.pr_vote_busy = s.selected_pr_ref().map(|pr| pr.key());
        });
        runtime.frame(1.0 / 60.0);
        for key in ["pr-approve", "pr-reject", "pr-auto-complete"] {
            assert!(
                runtime.find(key).is_some(),
                "an in-flight vote must not hide {key}"
            );
            assert!(disabled(&runtime, key), "{key} stays busy, not hidden");
        }
        assert!(
            runtime.state.shared.drain().is_empty(),
            "busy rendering starts no network work"
        );
    }

    #[test]
    fn policy_rerun_and_open_run_actions_are_failed_and_build_scoped() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            let pr = runtime
                .state
                .selected_pr_ref()
                .cloned()
                .expect("fixture PR");
            let failed = runtime
                .state
                .pr_detail
                .as_ref()
                .expect("fixture detail")
                .policies
                .iter()
                .find(|policy| policy.failed())
                .cloned()
                .expect("failed fixture policy");
            assert_eq!(failed.evaluation_id, "eval-catalog-ci");
            assert_eq!(failed.build_id, Some(8842));
            let rerun_key = "policy-rerun-eval-catalog-ci";
            let open_key = "policy-open-run-eval-catalog-ci";
            assert!(runtime.find(rerun_key).is_some(), "{size:?}");
            assert!(runtime.find(open_key).is_some(), "{size:?}");
            assert!(runtime.find("pr-rerun-failed").is_some(), "{size:?}");
            assert!(
                runtime.find("policy-open-run-eval-queued-review").is_none(),
                "{size:?} queued policies get no run action"
            );
            assert!(runtime.state.shared.drain().is_empty());

            let scroll_to = |runtime: &mut Runtime<State>, key: &str| {
                runtime.update(|_, tx| tx.scroll_into_view(key));
                settle(runtime);
            };
            scroll_to(&mut runtime, rerun_key);
            let focus_before = runtime.presented_focus_key().map(str::to_owned);
            click(&mut runtime, rerun_key);
            assert_eq!(
                runtime.state.selected_pr.as_deref(),
                Some(pr.key().as_str())
            );
            assert_eq!(
                runtime.presented_focus_key().map(str::to_owned),
                focus_before,
                "{size:?} requeue must not move focus"
            );
            assert!(
                runtime.find("policy-rerun-error-eval-catalog-ci").is_some(),
                "{size:?}"
            );
            assert!(
                runtime
                    .state
                    .toast
                    .as_ref()
                    .is_some_and(|toast| toast.error && toast.text.contains("provider")),
                "{size:?}"
            );
            assert!(runtime.state.policy_rerun_busy.is_empty(), "{size:?}");
            runtime.update(|s, _| {
                s.policy_rerun_errors.clear();
                s.toast = None;
                s.policy_rerun_busy.insert("eval-catalog-ci".into());
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find(rerun_key).is_some(), "{size:?} busy row");
            click(&mut runtime, rerun_key);
            assert_eq!(
                runtime.state.selected_pr.as_deref(),
                Some(pr.key().as_str())
            );
            assert_eq!(
                runtime.presented_focus_key().map(str::to_owned),
                focus_before,
                "{size:?} busy requeue must not move focus"
            );
            runtime.update(|s, _| {
                s.policy_rerun_busy.clear();
                s.toast = None;
            });
            runtime.frame(1.0 / 60.0);

            scroll_to(&mut runtime, "pr-rerun-failed");
            click(&mut runtime, "pr-rerun-failed");
            assert!(
                runtime.find("policy-rerun-error-eval-catalog-ci").is_some(),
                "{size:?}"
            );
            assert!(
                runtime
                    .state
                    .toast
                    .as_ref()
                    .is_some_and(|toast| toast.error && toast.text.contains("provider")),
                "{size:?}"
            );
            assert_eq!(
                runtime.state.selected_pr.as_deref(),
                Some(pr.key().as_str())
            );
            assert!(runtime.state.policy_rerun_busy.is_empty(), "{size:?}");
            runtime.update(|s, _| {
                s.policy_rerun_errors.clear();
                s.toast = None;
            });
            runtime.frame(1.0 / 60.0);

            scroll_to(&mut runtime, open_key);
            click(&mut runtime, open_key);
            assert_eq!(runtime.state.screen, Screen::Pipelines, "{size:?}");
            let view = runtime.state.run_view.as_ref().expect("in-app run detail");
            assert_eq!(
                view.key,
                format!("{}|{}|{}", pr.org_url, pr.project, 8842),
                "{size:?}"
            );
            assert!(view.error.is_some(), "{size:?} no backend is a local error");
            assert!(
                runtime.find("pr-detail").is_none(),
                "{size:?} the run detail replaces the PR view"
            );
        }
    }

    #[test]
    fn policy_actions_require_a_failed_evaluation_and_a_reported_build() {
        let mut runtime = render_sized(fixtures::pr_detail, (1360.0, 860.0));
        runtime.update(|s, _| {
            if let Some(detail) = &mut s.pr_detail {
                detail.policies = vec![
                    crate::model::Policy {
                        name: "Failed without id".into(),
                        kind: "Build".into(),
                        status: "rejected".into(),
                        blocking: true,
                        build_id: Some(8843),
                        ..crate::model::Policy::default()
                    },
                    crate::model::Policy {
                        name: "Failed review".into(),
                        kind: "Required reviewers".into(),
                        status: "rejected".into(),
                        blocking: true,
                        evaluation_id: "eval-review".into(),
                        ..crate::model::Policy::default()
                    },
                    crate::model::Policy {
                        name: "Approved build".into(),
                        kind: "Build".into(),
                        status: "approved".into(),
                        blocking: true,
                        evaluation_id: "eval-build".into(),
                        build_id: Some(8842),
                        ..crate::model::Policy::default()
                    },
                ];
            }
        });
        runtime.frame(1.0 / 60.0);

        assert!(runtime.find("policy-rerun-eval-review").is_some());
        assert!(runtime.find("policy-rerun-eval-build").is_none());
        assert!(runtime.find("policy-rerun-").is_none());
        assert!(runtime.find("policy-open-run-eval-build").is_some());
        assert!(runtime.find("policy-open-run-eval-review").is_none());
        assert!(runtime.find("policy-open-run-8843").is_some());
        assert!(runtime.find("pr-rerun-failed").is_some());

        runtime.update(|s, _| {
            if let Some(detail) = &mut s.pr_detail {
                for policy in &mut detail.policies {
                    policy.evaluation_id.clear();
                }
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("pr-rerun-failed").is_none());
        assert!(runtime.find("policy-rerun-eval-review").is_none());
        assert!(runtime.find("policy-open-run-eval-build").is_none());
    }

    #[test]
    fn pr_checks_and_reviewers_handle_long_names_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot
                        .prs_open
                        .iter_mut()
                        .chain(snapshot.prs_merged.iter_mut())
                    {
                        if pr.id == 31915 {
                            pr.reviewers = vec![
                                crate::model::Reviewer {
                                    name: "Platform Review Team".into(),
                                    unique_name: "platform-review@contoso.com".into(),
                                    vote: 0,
                                    required: true,
                                    ..crate::model::Reviewer::default()
                                },
                                crate::model::Reviewer {
                                    name: "Alexandra-Maria Kovačević-Sørensen (External Platform Reviewers)".into(),
                                    unique_name: "external-review@contoso.com".into(),
                                    vote: -10,
                                    required: true,
                                    ..crate::model::Reviewer::default()
                                },
                                crate::model::Reviewer {
                                    name: "Marta Kovač".into(),
                                    unique_name: "marta.kovac@contoso.com".into(),
                                    vote: 10,
                                    required: false,
                                    ..crate::model::Reviewer::default()
                                },
                            ];
                        }
                    }
                }
                if let Some(detail) = &mut s.pr_detail {
                    detail.policies = vec![
                        crate::model::Policy {
                            name: "Build · Platform Release Validation With An Extremely Long Policy Name".into(),
                            kind: "Build".into(),
                            status: "rejected".into(),
                            blocking: true,
                            evaluation_id: "eval-long-build".into(),
                            build_id: Some(8842),
                            ..crate::model::Policy::default()
                        },
                        crate::model::Policy {
                            name: "Required reviewers for Platform Review Team and external approvers".into(),
                            kind: "Required reviewers".into(),
                            status: "queued".into(),
                            blocking: true,
                            evaluation_id: "eval-long-review".into(),
                            ..crate::model::Policy::default()
                        },
                        crate::model::Policy {
                            name: "Comment requirements for every linked work item and deployment gate".into(),
                            kind: "Comment requirements".into(),
                            status: "approved".into(),
                            blocking: false,
                            ..crate::model::Policy::default()
                        },
                    ];
                }
            });
            settle(&mut runtime);

            for key in [
                "pr-checks-panel",
                "pr-checks-reviewers",
                "pr-checks-summary-detail",
                "pr-reviewers-waiting",
                "pr-policy-eval-long-build",
                "pr-policy-eval-long-build-name",
                "pr-policy-eval-long-build-actions",
                "pr-policy-eval-long-build-status",
                "pr-reviewer-row-0",
                "pr-reviewer-name-0",
                "pr-reviewer-vote-0",
                "pr-reviewer-row-1",
                "pr-reviewer-vote-1",
                "pr-view-checks",
            ] {
                assert!(runtime.find(key).is_some(), "{size:?} missing {key}");
            }

            let container = if size.0 > 1100.0 {
                keyed_rect(&runtime, "pr-review-rail")
            } else {
                keyed_rect(&runtime, "pr-detail")
            };
            let panel = keyed_rect(&runtime, "pr-checks-panel");
            let container_right = container[0] + container[2];
            let panel_right = panel[0] + panel[2];
            for (label, rect) in [
                ("checks panel", panel),
                (
                    "policy row",
                    keyed_rect(&runtime, "pr-policy-eval-long-build"),
                ),
                (
                    "policy name",
                    keyed_rect(&runtime, "pr-policy-eval-long-build-name"),
                ),
                (
                    "policy actions",
                    keyed_rect(&runtime, "pr-policy-eval-long-build-actions"),
                ),
                (
                    "policy status",
                    keyed_rect(&runtime, "pr-policy-eval-long-build-status"),
                ),
                ("reviewer 0", keyed_rect(&runtime, "pr-reviewer-row-0")),
                (
                    "reviewer name 0",
                    keyed_rect(&runtime, "pr-reviewer-name-0"),
                ),
                (
                    "reviewer vote 0",
                    keyed_rect(&runtime, "pr-reviewer-vote-0"),
                ),
                ("reviewer 1", keyed_rect(&runtime, "pr-reviewer-row-1")),
                (
                    "reviewer vote 1",
                    keyed_rect(&runtime, "pr-reviewer-vote-1"),
                ),
                ("waiting line", keyed_rect(&runtime, "pr-reviewers-waiting")),
                ("view checks", keyed_rect(&runtime, "pr-view-checks")),
            ] {
                assert!(
                    rect[0] >= container[0] - 0.5
                        && rect[1] >= container[1] - 0.5
                        && rect[0] + rect[2] <= container_right + 0.5
                        && rect[1] + rect[3] <= container[1] + container[3] + 0.5,
                    "{size:?} {label} escapes the checks card: {rect:?} vs {container:?}"
                );
                if label != "checks panel" {
                    assert!(
                        rect[0] >= panel[0] - 0.5 && rect[0] + rect[2] <= panel_right + 0.5,
                        "{size:?} {label} escapes the checks panel: {rect:?} vs {panel:?}"
                    );
                }
            }

            let policy_name = keyed_rect(&runtime, "pr-policy-eval-long-build-name");
            let policy_actions = keyed_rect(&runtime, "pr-policy-eval-long-build-actions");
            let policy_status = keyed_rect(&runtime, "pr-policy-eval-long-build-status");
            assert!(
                policy_name[0] + policy_name[2] <= policy_actions[0] + 0.5
                    && policy_actions[0] + policy_actions[2] <= policy_status[0] + 0.5,
                "{size:?} policy name/actions/status overlap: {policy_name:?} {policy_actions:?} {policy_status:?}"
            );
            assert!(
                text_in_keyed_row(&runtime, "Rejected", "pr-policy-eval-long-build-status"),
                "{size:?} the policy status badge keeps its label"
            );
            assert!(
                policy_status[2] > 0.0 && policy_actions[2] > 0.0,
                "{size:?} policy status and actions must keep a visible width"
            );

            let reviewer_name = keyed_rect(&runtime, "pr-reviewer-name-0");
            let reviewer_vote = keyed_rect(&runtime, "pr-reviewer-vote-0");
            assert!(
                reviewer_name[0] + reviewer_name[2] <= reviewer_vote[0] + 0.5,
                "{size:?} reviewer name covers the vote badge: {reviewer_name:?} {reviewer_vote:?}"
            );
            assert!(
                reviewer_vote[2] > 0.0
                    && text_in_keyed_row(&runtime, "No vote", "pr-reviewer-vote-0")
                    && text_in_keyed_row(&runtime, "Rejected", "pr-reviewer-vote-1"),
                "{size:?} reviewer vote badges keep their labels"
            );
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
        }
    }

    #[test]
    fn pr_review_actions_are_right_aligned_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            for (fixture, label) in [
                (fixtures::pr_detail as fn(&mut State), "repository"),
                (fixtures::pull_requests, "global"),
            ] {
                let runtime = render_sized(fixture, size);
                let header = keyed_rect(&runtime, "pr-shell-header");
                let status = keyed_rect(&runtime, "pr-status-actions");
                let actions = keyed_rect(&runtime, "pr-review-actions");
                let header_right = header[0] + header[2];
                let actions_right = actions[0] + actions[2];
                assert!(
                    actions_right <= header_right && header_right - actions_right <= 20.0,
                    "{label} {size:?} review actions are not right-aligned: {actions:?} in {header:?}"
                );
                assert!(
                    actions[1] >= status[1]
                        && actions[1] + actions[3] <= status[1] + status[3] + 1.0,
                    "{label} {size:?} actions stay inside the status row: {actions:?} in {status:?}"
                );
                for key in [
                    "pr-approve",
                    "pr-reject",
                    "pr-action-menu",
                    "pr-checks-summary",
                    "pr-viewed-summary",
                ] {
                    assert!(
                        runtime.find(key).is_some(),
                        "{label} {size:?} keeps {key} in the header"
                    );
                }
            }
        }
    }

    #[test]
    fn pr_review_action_and_utility_clusters_align() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::pr_detail, size);
            let header = keyed_rect(&runtime, "pr-shell-header");
            let identity = keyed_rect(&runtime, "pr-shell-identity");
            let copy = keyed_rect(&runtime, "pr-copy-link");
            let open = keyed_rect(&runtime, "pr-open-ado");
            let refresh = keyed_rect(&runtime, "pr-refresh");
            let menu = keyed_rect(&runtime, "pr-action-menu");
            let approve = keyed_rect(&runtime, "pr-approve");
            let reject = keyed_rect(&runtime, "pr-reject");
            let center_y = |rect: [f32; 4]| rect[1] + rect[3] * 0.5;
            for key in [open, refresh, menu] {
                assert!(
                    (center_y(key) - center_y(copy)).abs() < 1.5,
                    "{size:?} copy/open/refresh/menu share one identity row: {key:?} vs {copy:?}"
                );
                assert!(
                    key[0] + key[2] <= header[0] + header[2]
                        && key[1] + key[3] <= header[1] + header[3],
                    "{size:?} utility control clips outside the header: {key:?}"
                );
            }
            assert!(
                (center_y(reject) - center_y(approve)).abs() < 1.5,
                "{size:?} primary and secondary actions share one row: {reject:?} vs {approve:?}"
            );
            assert!(
                reject[0] + reject[2] <= header[0] + header[2]
                    && reject[1] + reject[3] <= header[1] + header[3],
                "{size:?} review action clips outside the header: {reject:?}"
            );
            assert!(
                identity[0] + identity[2] <= header[0] + header[2],
                "{size:?} identity row stays inside the header"
            );
        }
    }

    #[test]
    fn pr_shell_header_uses_stable_identity_title_meta_and_status_rows() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            for (fixture, label) in [
                (fixtures::pr_detail as fn(&mut State), "repository"),
                (fixtures::pull_requests, "global"),
            ] {
                let runtime = render_sized(fixture, size);
                let header = keyed_rect(&runtime, "pr-shell-header");
                let identity = keyed_rect(&runtime, "pr-shell-identity");
                let title = keyed_rect(&runtime, "pr-shell-title-row");
                let meta = keyed_rect(&runtime, "pr-shell-meta");
                let status = keyed_rect(&runtime, "pr-status-actions");
                for (name, rect) in [
                    ("identity", identity),
                    ("title", title),
                    ("meta", meta),
                    ("status", status),
                ] {
                    assert!(
                        rect[0] >= header[0] && rect[0] + rect[2] <= header[0] + header[2],
                        "{label} {size:?} {name} row stays inside the header"
                    );
                }
                assert!(
                    identity[1] < title[1] && title[1] < meta[1] && meta[1] < status[1],
                    "{label} {size:?} header rows keep their order: {identity:?} {title:?} {meta:?} {status:?}"
                );
                assert!(
                    identity[1] + identity[3] <= title[1] + 2.0
                        && title[1] + title[3] <= meta[1] + 2.0
                        && meta[1] + meta[3] <= status[1] + 2.0,
                    "{label} {size:?} header rows do not overlap"
                );
                assert!(
                    status[1] + status[3] <= header[1] + header[3],
                    "{label} {size:?} status row stays inside the header height"
                );
            }
        }
    }

    #[test]
    fn pr_header_auto_complete_offers_cancel_instead_of_set() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot
                        .prs_open
                        .iter_mut()
                        .chain(snapshot.prs_merged.iter_mut())
                    {
                        if pr.id == 31915 {
                            pr.auto_complete = Some(crate::model::PrAutoComplete {
                                set_by: "Alex Morgan".into(),
                                merge_strategy: "squash".into(),
                                delete_source_branch: true,
                            });
                        }
                    }
                }
            });
            settle(&mut runtime);

            for key in [
                "pr-auto-complete-state",
                "pr-cancel-auto-complete",
                "pr-approve",
                "pr-reject",
                "pr-action-menu",
            ] {
                assert!(runtime.find(key).is_some(), "{key} at {size:?}");
            }
            assert!(runtime.find("pr-auto-complete").is_none(), "{size:?}");
            assert!(has_text(&runtime, "Cancel auto-complete"), "{size:?}");
            let header = keyed_rect(&runtime, "pr-shell-header");
            let cancel = keyed_rect(&runtime, "pr-cancel-auto-complete");
            assert!(
                cancel[0] + cancel[2] <= header[0] + header[2]
                    && cancel[1] + cancel[3] <= header[1] + header[3],
                "{size:?} cancel auto-complete stays inside the header"
            );

            click(&mut runtime, "pr-cancel-auto-complete");
            assert!(
                matches!(
                    runtime.state.pr_action.as_ref().map(|action| &action.kind),
                    Some(crate::state::PrActionKind::CancelAutoComplete)
                ),
                "{size:?}"
            );
            assert!(runtime.find("pr-cancel-auto-warning").is_some(), "{size:?}");
            click(&mut runtime, "pr-action-cancel");
        }
    }

    #[test]
    fn pr_header_cancel_auto_complete_replaces_complete_without_clipping() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot
                        .prs_open
                        .iter_mut()
                        .chain(snapshot.prs_merged.iter_mut())
                    {
                        if pr.id == 31915 {
                            pr.auto_complete = Some(crate::model::PrAutoComplete {
                                set_by: "Alex Morgan".into(),
                                merge_strategy: "squash".into(),
                                delete_source_branch: false,
                            });
                            for reviewer in &mut pr.reviewers {
                                if reviewer
                                    .unique_name
                                    .eq_ignore_ascii_case("alex@contoso.com")
                                {
                                    reviewer.vote = 10;
                                }
                            }
                        }
                    }
                }
                if let Some(detail) = &mut s.pr_detail {
                    for policy in &mut detail.policies {
                        policy.status = "approved".into();
                    }
                }
            });
            settle(&mut runtime);

            for key in [
                "pr-auto-complete-state",
                "pr-cancel-auto-complete",
                "pr-vote-state",
            ] {
                assert!(runtime.find(key).is_some(), "{key} at {size:?}");
            }
            assert!(runtime.find("pr-auto-complete").is_none(), "{size:?}");
            assert!(
                runtime.find("pr-complete").is_none(),
                "{size:?}: Azure shows Cancel auto-complete instead of Complete"
            );
            let header = keyed_rect(&runtime, "pr-shell-header");
            for key in [
                "pr-auto-complete-state",
                "pr-cancel-auto-complete",
                "pr-vote-state",
            ] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[0] + rect[2] <= header[0] + header[2]
                        && rect[1] + rect[3] <= header[1] + header[3],
                    "{key} clips outside the header at {size:?}: {rect:?} in {header:?}"
                );
            }
        }
    }

    #[test]
    fn diff_view_controls_share_segmented_style_and_selection_at_both_sizes() {
        let color_of = |runtime: &Runtime<State>, key: &str| {
            runtime
                .elements()
                .into_iter()
                .rev()
                .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
                .map(|element| element.fill)
                .unwrap_or_else(|| panic!("{key}"))
        };
        let same_height = |runtime: &Runtime<State>, keys: &[&str], size: (f32, f32), label| {
            let heights: Vec<f32> = keys.iter().map(|key| keyed_rect(runtime, key)[3]).collect();
            for height in &heights {
                assert!(
                    (height - heights[0]).abs() < 0.5,
                    "{size:?} {label} controls share one height: {heights:?}"
                );
            }
        };
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let compact = size.0 < 1180.0;
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            if compact {
                click(&mut runtime, "diff-files-toggle");
            }

            // Changes/Source live with the changed-file browser, not in the code header.
            let list = runtime.presented("diff-file-list").expect("file list").0;
            let mode = runtime
                .presented("diff-browser-mode")
                .expect("browser mode")
                .0;
            assert!(
                mode[0] >= list[0] && mode[0] + mode[2] <= list[0] + list[2],
                "{size:?} browser mode stays inside the file-list header"
            );
            same_height(
                &runtime,
                &["diff-list-changes", "diff-list-source"],
                size,
                "browser mode",
            );
            assert_ne!(
                color_of(&runtime, "diff-list-changes"),
                rune::Color::TRANSPARENT
            );
            assert_eq!(
                color_of(&runtime, "diff-list-source"),
                rune::Color::TRANSPARENT
            );
            click(&mut runtime, "diff-list-source");
            settle(&mut runtime);
            assert_ne!(
                color_of(&runtime, "diff-list-source"),
                rune::Color::TRANSPARENT
            );
            assert_eq!(
                color_of(&runtime, "diff-list-changes"),
                rune::Color::TRANSPARENT
            );
            click(&mut runtime, "diff-list-changes");
            settle(&mut runtime);

            if compact {
                click(&mut runtime, "diff-files-close");
                settle(&mut runtime);
            }

            // The code header keeps only content, layout and whitespace controls.
            let header = keyed_rect(&runtime, "diff-file-header");
            let controls = keyed_rect(&runtime, "diff-view-controls");
            assert!(
                controls[0] >= header[0] && controls[0] + controls[2] <= header[0] + header[2],
                "{size:?} right-side controls stay inside the file header: {controls:?} in {header:?}"
            );
            assert!(
                header[0] + header[2] - (controls[0] + controls[2]) < 40.0,
                "{size:?} right-side controls stay right-aligned"
            );
            same_height(
                &runtime,
                &[
                    "diff-content-diff",
                    "diff-content-file",
                    "diff-layout-unified",
                    "diff-layout-split",
                    "diff-ignore-whitespace",
                ],
                size,
                "file view",
            );
            assert!(
                text_in_keyed_row(&runtime, "W", "diff-ignore-whitespace"),
                "{size:?} whitespace toggle uses the compact W label"
            );
            assert_ne!(
                color_of(&runtime, "diff-content-diff"),
                rune::Color::TRANSPARENT
            );
            assert_eq!(
                color_of(&runtime, "diff-content-file"),
                rune::Color::TRANSPARENT
            );
            assert_ne!(
                color_of(&runtime, "diff-layout-unified"),
                rune::Color::TRANSPARENT
            );
            assert_eq!(
                color_of(&runtime, "diff-layout-split"),
                rune::Color::TRANSPARENT
            );
            assert_eq!(
                color_of(&runtime, "diff-ignore-whitespace"),
                rune::Color::TRANSPARENT
            );

            click(&mut runtime, "diff-content-file");
            settle(&mut runtime);
            assert_ne!(
                color_of(&runtime, "diff-content-file"),
                rune::Color::TRANSPARENT
            );
            assert_eq!(
                color_of(&runtime, "diff-content-diff"),
                rune::Color::TRANSPARENT
            );
            click(&mut runtime, "diff-content-diff");
            settle(&mut runtime);

            click(&mut runtime, "diff-layout-split");
            settle(&mut runtime);
            assert_ne!(
                color_of(&runtime, "diff-layout-split"),
                rune::Color::TRANSPARENT
            );
            assert_eq!(
                color_of(&runtime, "diff-layout-unified"),
                rune::Color::TRANSPARENT
            );
            click(&mut runtime, "diff-layout-unified");
            settle(&mut runtime);

            click(&mut runtime, "diff-ignore-whitespace");
            settle(&mut runtime);
            assert_ne!(
                color_of(&runtime, "diff-ignore-whitespace"),
                rune::Color::TRANSPARENT
            );
            assert!(runtime.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn diff_code_selection_copies_source_lines_in_unified_and_split_layouts() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);

            runtime.update(|_, tx| tx.select_all_text("diff-lines"));
            runtime.frame(1.0 / 60.0);
            press(&mut runtime, command_key('c'));
            let copied = clipboard
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default();
            assert!(copied.contains("AddCatalogModules"), "{size:?}: {copied:?}");
            assert!(
                copied.contains("AddCatalogMessaging"),
                "{size:?}: {copied:?}"
            );
            assert!(
                !copied
                    .lines()
                    .any(|line| line.trim_start().starts_with("84 ")),
                "{size:?} copied line numbers: {copied:?}"
            );

            runtime.update(|_, tx| tx.select_text("diff-code-right-84", 0..5));
            runtime.frame(1.0 / 60.0);
            press(&mut runtime, command_key('a'));
            press(&mut runtime, command_key('c'));
            let all = clipboard
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default();
            assert!(
                all.contains("AddGastroLegacy") && all.contains("AddGastroModule"),
                "{size:?} Cmd+A missed source lines: {all:?}"
            );

            click(&mut runtime, "diff-layout-split");
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);
            runtime.update(|_, tx| tx.select_all_text("diff-lines"));
            runtime.frame(1.0 / 60.0);
            press(&mut runtime, command_key('c'));
            let copied = clipboard
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default();
            assert!(
                copied.contains("AddGastroModule"),
                "{size:?} split copy missed right lines: {copied:?}"
            );
            assert!(
                !copied.contains("AddGastroLegacy"),
                "{size:?} split copy included the left pane: {copied:?}"
            );

            runtime.update(|_, tx| tx.select_text("diff-code-left-86", 0..5));
            runtime.frame(1.0 / 60.0);
            press(&mut runtime, command_key('a'));
            press(&mut runtime, command_key('c'));
            let left = clipboard
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default();
            assert!(
                left.contains("AddGastroLegacy") && !left.contains("AddGastroModule"),
                "{size:?} split Cmd+A/C follows the left pane's focus: {left:?}"
            );
        }
    }

    #[test]
    fn diff_folder_viewed_toggles_nested_files_without_collapsing_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_files, size);
            let (
                initial_viewed,
                initial_expanded,
                initial_selected,
                initial_tree_builds,
                src_total,
                src_viewed,
            ) = {
                let view = runtime.state.diff_view.as_ref().expect("diff view");
                let src_files: Vec<&crate::diff::PrChange> = view
                    .files
                    .iter()
                    .filter(|change| crate::diff::folder_contains_path("/src", &change.path))
                    .collect();
                (
                    view.viewed_count(),
                    view.expanded_folders.clone(),
                    view.selected.clone(),
                    view.tree_build_count(),
                    src_files.len(),
                    src_files
                        .iter()
                        .filter(|change| view.is_viewed(&change.path))
                        .count(),
                )
            };
            assert!(src_total > 1, "{size:?}");
            assert!(
                src_viewed < src_total,
                "{size:?} needs an unviewed nested file"
            );
            let checkbox_key = "diff-folder-viewed-/src";
            assert!(runtime.find(checkbox_key).is_some(), "{size:?}");
            let focus_before = runtime.presented_focus_key().map(str::to_owned);

            click(&mut runtime, checkbox_key);
            let view = runtime.state.diff_view.as_ref().expect("diff view");
            assert_eq!(view.expanded_folders, initial_expanded, "{size:?}");
            assert_eq!(view.selected, initial_selected, "{size:?}");
            assert_eq!(
                runtime.presented_focus_key().map(str::to_owned),
                focus_before,
                "{size:?} folder checkbox must preserve focus"
            );
            assert!(
                view.files
                    .iter()
                    .filter(|change| crate::diff::folder_contains_path("/src", &change.path))
                    .all(|change| view.is_viewed(&change.path)),
                "{size:?}"
            );
            assert_eq!(
                view.tree_build_count(),
                initial_tree_builds,
                "{size:?} viewed marks must not invalidate the changed tree"
            );
            let marked_count = initial_viewed + (src_total - src_viewed);
            assert_eq!(view.viewed_count(), marked_count, "{size:?}");
            assert_eq!(
                runtime
                    .state
                    .diff_stats
                    .get(&view.key)
                    .map(|stats| stats.viewed),
                Some(marked_count),
                "{size:?}"
            );

            click(&mut runtime, checkbox_key);
            let view = runtime.state.diff_view.as_ref().expect("diff view");
            assert_eq!(view.expanded_folders, initial_expanded, "{size:?}");
            assert_eq!(view.selected, initial_selected, "{size:?}");
            assert!(
                view.files
                    .iter()
                    .filter(|change| crate::diff::folder_contains_path("/src", &change.path))
                    .all(|change| !view.is_viewed(&change.path)),
                "{size:?}"
            );
            assert_eq!(view.viewed_count(), initial_viewed - src_viewed, "{size:?}");
            assert!(runtime.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn diff_file_header_previous_next_follow_the_filtered_list() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            runtime.update(|s, _| {
                if let Some(view) = &mut s.diff_view {
                    view.filter = rune::TextEdit::new("ocelot");
                }
            });
            runtime.frame(1.0 / 60.0);
            let paths: Vec<String> = runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff view")
                .visible_files()
                .into_iter()
                .map(|change| change.path.clone())
                .collect();
            assert!(paths.len() >= 2, "{size:?}");
            let first = paths[0].clone();
            let second = paths[1].clone();
            runtime.update(|s, _| s.select_diff_file(first.clone()));
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("diff-file-prev").is_some(), "{size:?}");
            assert!(runtime.find("diff-file-next").is_some(), "{size:?}");
            assert!(disabled(&runtime, "diff-file-prev"), "{size:?}");
            assert!(!disabled(&runtime, "diff-file-next"), "{size:?}");

            click(&mut runtime, "diff-file-next");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected.clone()),
                Some(second.clone()),
                "{size:?}"
            );
            assert!(!disabled(&runtime, "diff-file-prev"), "{size:?}");
            assert!(disabled(&runtime, "diff-file-next"), "{size:?}");

            click(&mut runtime, "diff-file-prev");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected.clone()),
                Some(first),
                "{size:?}"
            );
            press(&mut runtime, alt_arrow(rune::Key::Down));
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected.clone()),
                Some(second),
                "{size:?} Alt+Down still follows the filtered list"
            );
            assert!(runtime.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn pr_shell_header_drops_navigation_and_keeps_review_actions() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::pr_detail, size);
            for removed in [
                "pr-prev",
                "pr-next",
                "pr-detail-toggle",
                "pr-viewed-progress",
                "pr-browse-files",
            ] {
                assert!(
                    runtime.find(removed).is_none(),
                    "{removed} must stay out of the shared header at {size:?}"
                );
            }
            for kept in [
                "pr-shell-title",
                "pr-shell-updated",
                "pr-copy-link",
                "pr-open-ado",
                "pr-refresh",
                "pr-review-actions",
                "pr-approve",
                "pr-action-menu",
            ] {
                assert!(
                    runtime.find(kept).is_some(),
                    "shared header keeps {kept} at {size:?}"
                );
            }
        }
    }

    #[test]
    fn commits_and_updates_tabs_render_read_only_data_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let commits = render_sized(fixtures::pr_commits_tab, size);
            assert!(commits.find("pr-commits").is_some(), "{size:?}");
            assert!(
                commits
                    .elements()
                    .iter()
                    .any(|element| element.key.as_deref()
                        == Some("pr-commit-8c41f2a6d0e4b7c9a1f3e5d7c9b1a3f5e7d9c1b3")),
                "{size:?}"
            );
            assert!(commits.state.shared.drain().is_empty());

            let updates = render_sized(fixtures::pr_updates_tab, size);
            assert!(updates.find("pr-updates").is_some(), "{size:?}");
            assert!(updates.find("pr-update-7").is_some(), "{size:?}");
            assert!(updates.find("pr-update-5").is_some(), "{size:?}");
            assert!(updates.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn commits_and_updates_loading_empty_and_error_states_are_read_only() {
        let mut runtime = render_sized(fixtures::pr_detail, (1040.0, 680.0));
        click(&mut runtime, "pr-tab-commits");
        assert!(
            runtime.find("pr-commits-error").is_some(),
            "no backend is a visible, local error"
        );
        runtime.update(|s, _| {
            if let Some(state) = &mut s.pr_commits {
                state.error = None;
                state.loaded = true;
                state.commits.clear();
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("pr-commits-empty").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        click(&mut runtime, "pr-tab-updates");
        assert!(runtime.find("pr-updates-error").is_some());
        runtime.update(|s, _| {
            if let Some(state) = &mut s.pr_updates {
                state.error = None;
                state.loaded = true;
                state.iterations.clear();
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("pr-updates-empty").is_some());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_side_by_side_and_ignore_whitespace_modes_use_loaded_data() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        assert!(runtime.find("diff-view-controls").is_some());
        assert!(
            runtime.find("diff-layout-bar").is_none(),
            "layout controls live in the file header now"
        );
        assert!(
            text_in_keyed_row(&runtime, "Whole file", "diff-content-file"),
            "the content toggle uses the readable Whole file label"
        );
        click(&mut runtime, "diff-layout-split");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .diff_layout,
            crate::state::DiffLayout::SideBySide
        );
        assert!(runtime.find("diff-split-row-1").is_some());
        assert!(runtime.find("diff-split-84-84-old").is_some());
        assert!(runtime.find("diff-split-84-84-new").is_some());
        assert!(runtime.state.shared.drain().is_empty());
        click(&mut runtime, "diff-line-comment-right-84");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.composer.as_ref())
                .map(|composer| composer.target.clone()),
            Some(crate::comments::ThreadTarget::Line {
                path: "src/Catalog.Api/Program.cs".into(),
                side: crate::comments::CommentSide::Right,
                line: 84,
                end_line: 84,
            }),
            "split mode still supports explicit line comments"
        );
        runtime.update(|s, _| {
            s.cancel_diff_comment();
        });
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-line-comment-left-84");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.composer.as_ref())
                .map(|composer| composer.target.clone()),
            Some(crate::comments::ThreadTarget::Line {
                path: "src/Catalog.Api/Program.cs".into(),
                side: crate::comments::CommentSide::Left,
                line: 84,
                end_line: 84,
            }),
            "the old pane comments on the old line side"
        );
        runtime.update(|s, _| {
            s.cancel_diff_comment();
        });
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-layout-unified");
        assert!(runtime.find("diff-line-right-86").is_some());

        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.file = Some(Arc::new(crate::diff::FileDiff {
                    path: "src/Catalog.Api/Program.cs".into(),
                    change_type: "edit".into(),
                    additions: 1,
                    deletions: 1,
                    lines: vec![
                        crate::diff::DiffLine {
                            kind: crate::diff::DiffLineKind::Removed,
                            old_no: Some(1),
                            new_no: None,
                            text: "let answer = 1;".into(),
                            intraline: Vec::new(),
                        },
                        crate::diff::DiffLine {
                            kind: crate::diff::DiffLineKind::Added,
                            old_no: None,
                            new_no: Some(1),
                            text: "  let   answer = 1;".into(),
                            intraline: Vec::new(),
                        },
                    ],
                    ..crate::diff::FileDiff::default()
                }));
            }
        });
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-ignore-whitespace");
        assert!(
            runtime.find("diff-no-whitespace-changes").is_some(),
            "the transformed presentation reports whitespace-only changes"
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_viewer_one_sided_files_force_unified_without_losing_split() {
        let fill_of = |runtime: &Runtime<State>, key: &str| {
            runtime
                .elements()
                .into_iter()
                .rev()
                .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
                .map(|element| element.fill)
                .unwrap_or_else(|| panic!("{key}"))
        };
        let added = "/src/Catalog.Modules/Gastro/GastroModule.cs".to_string();
        let deleted = "/src/Catalog.Modules/Gastro/Legacy/GastroLegacyClient.cs".to_string();
        let modified = "/src/Catalog.Api/Program.cs".to_string();
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            runtime.state.backend = None;

            click(&mut runtime, "diff-layout-split");
            assert!(runtime.find("diff-split-row-1").is_some(), "{size:?}");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .expect("diff open")
                    .diff_layout,
                crate::state::DiffLayout::SideBySide,
                "{size:?}"
            );

            // An added file has no Base side, so Split is unavailable even though the view still
            // remembers it for the two-sided files.
            runtime.update(|s, _| s.select_diff_file(added.clone()));
            runtime.frame(1.0 / 60.0);
            let view = runtime.state.diff_view.as_ref().expect("diff open");
            assert_eq!(
                view.diff_layout,
                crate::state::DiffLayout::SideBySide,
                "{size:?}"
            );
            assert_eq!(
                view.effective_layout(),
                crate::state::DiffLayout::Unified,
                "{size:?}"
            );
            assert_eq!(
                view.whole_file_sides(),
                vec![crate::diff::FileSide::Source],
                "{size:?}"
            );
            assert!(
                runtime.find("diff-layout-split-unavailable").is_some(),
                "{size:?}"
            );
            assert!(runtime.find("diff-layout-split").is_none(), "{size:?}");
            assert_ne!(
                fill_of(&runtime, "diff-layout-unified"),
                rune::Color::TRANSPARENT,
                "{size:?} Unified reads as selected because it is what renders"
            );
            assert!(
                keyed_prefix_elements(&runtime, "diff-split-").is_empty(),
                "{size:?} the added file renders the unified diff body"
            );
            assert!(runtime.find("diff-lines").is_some(), "{size:?}");
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");

            // Whole file follows the same rule and shows the selected side only.
            click(&mut runtime, "diff-content-file");
            runtime.update(|s, _| {
                if let Some(view) = &mut s.diff_view {
                    view.file_contents.insert(
                        crate::diff::FileSide::Source,
                        Arc::new(crate::diff::FileContent::text(
                            "namespace Catalog.Modules.Gastro;\n",
                        )),
                    );
                    view.file_content_loading = None;
                    view.file_content_queued = None;
                    view.file_content_error = None;
                }
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("diff-whole-file-text").is_some(), "{size:?}");
            assert!(
                runtime.find("diff-whole-file-split-header").is_none(),
                "{size:?}"
            );
            assert!(
                keyed_prefix_elements(&runtime, "diff-whole-file-split-").is_empty(),
                "{size:?} the added whole file has no second column"
            );
            assert!(runtime.find("diff-side-source").is_some(), "{size:?}");
            assert!(
                runtime.find("diff-side-base-unavailable").is_some(),
                "{size:?}"
            );
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");

            // The deleted fixture file is one-sided too; its toolbar points at Unified.
            runtime.update(|s, _| {
                if let Some(view) = &mut s.diff_view {
                    view.file_cache.insert(
                        deleted.clone(),
                        Arc::new(crate::diff::FileDiff {
                            path: "src/Catalog.Modules/Gastro/Legacy/GastroLegacyClient.cs".into(),
                            change_type: "delete".into(),
                            deletions: 1,
                            lines: vec![crate::diff::DiffLine {
                                kind: crate::diff::DiffLineKind::Removed,
                                old_no: Some(1),
                                new_no: None,
                                text: "public sealed class GastroLegacyClient { }".into(),
                                intraline: Vec::new(),
                            }],
                            ..crate::diff::FileDiff::default()
                        }),
                    );
                }
            });
            runtime.update(|s, _| s.select_diff_file(deleted.clone()));
            runtime.frame(1.0 / 60.0);
            let view = runtime.state.diff_view.as_ref().expect("diff open");
            assert_eq!(
                view.diff_layout,
                crate::state::DiffLayout::SideBySide,
                "{size:?}"
            );
            assert_eq!(
                view.effective_layout(),
                crate::state::DiffLayout::Unified,
                "{size:?}"
            );
            assert_eq!(
                view.whole_file_sides(),
                vec![crate::diff::FileSide::Base],
                "{size:?}"
            );
            assert!(
                runtime.find("diff-layout-split-unavailable").is_some(),
                "{size:?}"
            );
            assert_ne!(
                fill_of(&runtime, "diff-layout-unified"),
                rune::Color::TRANSPARENT,
                "{size:?}"
            );

            // Returning to a modified file restores the still-remembered Split layout.
            click(&mut runtime, "diff-content-diff");
            runtime.update(|s, _| s.select_diff_file(modified.clone()));
            runtime.frame(1.0 / 60.0);
            let view = runtime.state.diff_view.as_ref().expect("diff open");
            assert_eq!(
                view.diff_layout,
                crate::state::DiffLayout::SideBySide,
                "{size:?}"
            );
            assert_eq!(
                view.effective_layout(),
                crate::state::DiffLayout::SideBySide,
                "{size:?}"
            );
            assert!(runtime.find("diff-layout-split").is_some(), "{size:?}");
            assert!(
                runtime.find("diff-layout-split-unavailable").is_none(),
                "{size:?}"
            );
            assert!(runtime.find("diff-split-row-1").is_some(), "{size:?}");
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
        }
    }

    #[test]
    fn diff_gutter_comment_action_opens_an_explicit_inline_composer() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.state.backend = None;
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-line-comment-right-84");
        let composer = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.composer.as_ref())
            .expect("new line composer");
        assert_eq!(
            composer.target,
            crate::comments::ThreadTarget::Line {
                path: "src/Catalog.Api/Program.cs".into(),
                side: crate::comments::CommentSide::Right,
                line: 84,
                end_line: 84,
            }
        );
        assert!(composer.reply.is_none());
        assert!(runtime.find("diff-comment-input").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "opening the composer never posts"
        );
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view
                && let Some(composer) = &mut view.composer
            {
                composer.text = rune::TextEdit::new("New line comment");
            }
        });
        runtime.frame(1.0 / 60.0);
        runtime.update(|s, _| s.submit_diff_comment());
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.composer.as_ref())
                .and_then(|composer| composer.error.as_deref()),
            Some("No Azure DevOps provider is available.")
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn linked_jira_issues_card_shows_work_item_fields_and_external_link() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::jira_prs, size);
            assert!(runtime.find("jira-detail").is_some(), "{size:?}");
            assert!(runtime.find("jira-issues-list").is_some(), "{size:?}");
            assert!(runtime.find("jira-issue-PROJ-41851").is_some(), "{size:?}");
            assert!(
                text_in_keyed_row(&runtime, "Catalog pagination API", "jira-issue-PROJ-41851"),
                "{size:?} shows the summary"
            );
            assert!(
                text_in_keyed_row(&runtime, "In Progress", "jira-issue-PROJ-41851"),
                "{size:?} shows the status"
            );
            assert_eq!(
                element_text(&runtime, "jira-issue-type-PROJ-41851").as_deref(),
                Some("Story"),
                "{size:?} shows the issue type"
            );
            assert_eq!(
                element_text(&runtime, "jira-issue-assignee-PROJ-41851").as_deref(),
                Some("Alex Morgan"),
                "{size:?} shows the assignee"
            );
            assert!(
                runtime.find("jira-issue-open-PROJ-41851").is_some(),
                "{size:?} shows the external link"
            );
            assert!(runtime.state.shared.drain().is_empty());
        }

        let mut runtime = render_sized(fixtures::jira_prs, (1360.0, 860.0));
        runtime.update(|_, tx| tx.scroll_into_view("jira-issue-open-PROJ-41851"));
        for _ in 0..10 {
            runtime.frame(1.0 / 60.0);
        }
        assert_eq!(
            click_and_take_urls(&mut runtime, "jira-issue-open-PROJ-41851"),
            vec!["https://contoso.atlassian.net/browse/PROJ-41851".to_string()],
            "the work-item row opens the issue in Jira"
        );
    }

    #[test]
    fn inline_jira_link_search_and_unlink_are_explicit_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::jira_prs, size);
            runtime.state.backend = None;
            runtime.frame(1.0 / 60.0);
            let pr = runtime
                .state
                .selected_pr_ref()
                .cloned()
                .expect("fixture PR");
            assert!(runtime.find("jira-detail").is_some(), "{size:?}");
            assert!(
                runtime.find("jira-link-modal").is_none(),
                "{size:?} never opens the old link modal"
            );
            assert!(runtime.find("jira-link-search").is_some(), "{size:?}");
            assert!(
                runtime.find("jira-link-search-button").is_none(),
                "{size:?} has no separate search button"
            );
            assert!(runtime.find("jira-link-hint").is_some(), "{size:?}");
            assert!(runtime.find("jira-create-open").is_some(), "{size:?}");

            runtime.update(|s, _| {
                s.jira_link.query = rune::TextEdit::new("gateway");
                s.jira_link.loading = true;
                s.jira_link.error = None;
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("jira-link-loading").is_some(), "{size:?}");

            runtime.update(|s, _| {
                s.jira_link.loading = false;
                s.jira_link.results = vec![
                    s.jira_issues
                        .get("PROJ-41053")
                        .cloned()
                        .expect("fixture issue"),
                ];
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("jira-link-result-PROJ-41053").is_some(),
                "{size:?}"
            );
            assert!(
                text_in_keyed_row(&runtime, "Link", "jira-link-result-PROJ-41053"),
                "{size:?} shows the full-row link affordance"
            );
            if size.0 >= 1180.0 {
                runtime.update(|_, tx| tx.scroll_into_view("jira-link-result-PROJ-41053"));
                for _ in 0..10 {
                    runtime.frame(1.0 / 60.0);
                }
                click(&mut runtime, "jira-link-result-PROJ-41053");
            } else {
                let issue = runtime
                    .state
                    .jira_issues
                    .get("PROJ-41053")
                    .cloned()
                    .expect("fixture issue");
                runtime.update(move |s, _| s.select_jira_link_result(&issue));
                runtime.frame(1.0 / 60.0);
            }
            assert!(runtime.find("jira-link-search-error").is_some(), "{size:?}");

            runtime.update(|s, _| {
                s.jira_link.error = None;
                s.jira_link.results.clear();
                s.jira_link.query = rune::TextEdit::new("nothing-matches");
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("jira-link-empty").is_some(), "{size:?}");

            assert!(
                runtime.find("jira-issue-more-PROJ-41851").is_some(),
                "{size:?}"
            );
            if size.0 >= 1180.0 {
                runtime.update(|_, tx| tx.scroll_into_view("jira-issue-more-PROJ-41851"));
                for _ in 0..10 {
                    runtime.frame(1.0 / 60.0);
                }
                click(&mut runtime, "jira-issue-more-PROJ-41851");
                runtime.frame(1.0 / 60.0);
                assert!(
                    runtime.find("jira-issue-actions-PROJ-41851").is_some(),
                    "{size:?} expands the issue actions"
                );
                runtime.update(|_, tx| tx.scroll_into_view("jira-issue-menu-unlink-PROJ-41851"));
                for _ in 0..10 {
                    runtime.frame(1.0 / 60.0);
                }
                click(&mut runtime, "jira-issue-menu-unlink-PROJ-41851");
            } else {
                runtime.update(|s, _| s.unlink_jira_issue(&pr, "PROJ-41851"));
                runtime.frame(1.0 / 60.0);
            }
            assert!(runtime.find("jira-link-error").is_some(), "{size:?}");
            assert!(runtime.state.jira_unlink_busy.is_none());
            assert!(runtime.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn inline_jira_search_has_no_button_and_enter_submits_immediately() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::jira_prs, size);
            runtime.state.backend = None;
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("jira-link-search-button").is_none(),
                "{size:?} has no separate search button"
            );
            runtime.update(|_, tx| tx.focus("jira-link-search", false));
            type_text(&mut runtime, "gateway");
            assert_eq!(
                runtime.state.jira_link.query.text, "gateway",
                "{size:?} types into the inline search"
            );
            assert!(
                runtime.state.jira_link_search_pending(),
                "{size:?} typing schedules the debounced search"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} typing does not start a request before the debounce"
            );

            runtime.update(|s, _| {
                s.jira_token = None;
                s.jira_token_checked = true;
            });
            press(&mut runtime, plain_key(rune::Key::Enter));
            assert!(
                runtime
                    .state
                    .jira_link
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("not configured")),
                "{size:?} Enter searches immediately"
            );
            assert!(
                !runtime.state.jira_link_search_pending(),
                "{size:?} Enter clears the pending debounce"
            );
            assert!(
                runtime.find("jira-link-search-error").is_some(),
                "{size:?} shows the search error inline"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} Enter without a token never starts Jira work"
            );
        }
    }

    #[test]
    fn jira_create_modal_validates_and_shows_busy_and_error_states_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::jira_prs, size);
            runtime.state.backend = None;
            runtime.frame(1.0 / 60.0);
            runtime.update(|s, _| {
                s.cache_jira_project_metadata(
                    "PROJ",
                    crate::jira::JiraProjectMetadata {
                        components: vec!["Platform".into(), "Checkout".into()],
                        fix_versions: vec!["1.4.59".into(), "1.5.0".into()],
                        epics: Vec::new(),
                    },
                );
                s.open_jira_create_form();
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("jira-create-modal").is_some(), "{size:?}");
            assert!(runtime.find("jira-create-form").is_some(), "{size:?}");
            assert!(runtime.find("jira-link-modal").is_none(), "{size:?}");
            assert!(runtime.find("jira-create-summary").is_some(), "{size:?}");
            assert!(
                runtime.find("jira-create-description").is_some(),
                "{size:?}"
            );
            assert!(
                runtime
                    .find("jira-create-component-value-trigger")
                    .is_some(),
                "{size:?}"
            );
            assert!(
                runtime
                    .find("jira-create-fix-version-value-trigger")
                    .is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("jira-create-component-clear").is_none(),
                "{size:?}"
            );
            assert!(
                runtime.find("jira-create-fix-version-clear").is_none(),
                "{size:?}"
            );
            assert!(
                runtime.find("jira-create-components-empty").is_none(),
                "{size:?}"
            );
            assert!(runtime.find("jira-create-type-story").is_some(), "{size:?}");
            assert!(runtime.find("jira-create-type-task").is_some(), "{size:?}");
            assert!(runtime.find("jira-create-type-bug").is_some(), "{size:?}");
            assert!(runtime.find("jira-create-project").is_some(), "{size:?}");
            assert!(runtime.find("jira-create-assignee").is_some(), "{size:?}");
            assert!(
                text_in_keyed_row(&runtime, "Assigned to you", "jira-create-assignee"),
                "{size:?} always assigns the issue to the creator"
            );

            runtime.update(|s, _| {
                s.set_jira_create_component("Platform");
                s.set_jira_create_fix_version("1.4.59");
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("jira-create-component-clear").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("jira-create-fix-version-clear").is_some(),
                "{size:?}"
            );
            assert!(
                text_in_keyed_row(&runtime, "Platform", "jira-create-component-value-trigger"),
                "{size:?} shows the selected component"
            );
            assert!(
                text_in_keyed_row(&runtime, "1.4.59", "jira-create-fix-version-value-trigger"),
                "{size:?} shows the selected fix version"
            );
            assert_eq!(
                runtime
                    .state
                    .jira_create
                    .as_ref()
                    .and_then(|form| form.selected_component.clone()),
                Some("Platform".to_string()),
                "{size:?}"
            );
            assert_eq!(
                runtime
                    .state
                    .jira_create
                    .as_ref()
                    .and_then(|form| form.selected_fix_version.clone()),
                Some("1.4.59".to_string()),
                "{size:?}"
            );

            runtime.update(|s, _| {
                let form = s.jira_create.as_mut().expect("create form");
                form.metadata_loading = true;
                form.metadata_error = None;
                form.components.clear();
                form.fix_versions.clear();
                form.selected_component = None;
                form.selected_fix_version = None;
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("jira-create-components-loading").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("jira-create-fix-versions-loading").is_some(),
                "{size:?}"
            );

            runtime.update(|s, _| {
                let form = s.jira_create.as_mut().expect("create form");
                form.metadata_loading = false;
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("jira-create-components-empty").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("jira-create-fix-versions-empty").is_some(),
                "{size:?}"
            );

            runtime.update(|s, _| {
                let form = s.jira_create.as_mut().expect("create form");
                form.metadata_error = Some("Jira returned HTTP 500".into());
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("jira-create-metadata-error").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("jira-create-metadata-retry").is_some(),
                "{size:?}"
            );
            runtime.update(|s, _| {
                let form = s.jira_create.as_mut().expect("create form");
                form.metadata_error = None;
            });
            runtime.frame(1.0 / 60.0);

            runtime.update(|s, _| s.submit_jira_create());
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("jira-create-error").is_some(), "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} validates without network work"
            );

            runtime.update(|s, _| {
                let form = s.jira_create.as_mut().expect("create form");
                form.summary = rune::TextEdit::new("Catalog cache warmup");
                form.issue_type = crate::jira::JiraIssueType::Bug;
                form.busy = true;
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("jira-create-busy").is_some(), "{size:?}");
            assert!(disabled(&runtime, "jira-create-submit"), "{size:?}");
            assert!(disabled(&runtime, "jira-create-cancel"), "{size:?}");
            assert!(runtime.find("jira-create-summary").is_some(), "{size:?}");

            runtime.update(|s, _| {
                let form = s.jira_create.as_mut().expect("create form");
                form.busy = false;
                form.error = Some("Jira rejected the request. fixVersions: unknown version".into());
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("jira-create-error").is_some(), "{size:?}");
            assert!(
                runtime
                    .state
                    .jira_create
                    .as_ref()
                    .is_some_and(|form| form.issue_type == crate::jira::JiraIssueType::Bug)
            );
            assert!(runtime.state.shared.drain().is_empty());

            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(
                runtime.find("jira-create-modal").is_none(),
                "{size:?} Escape closes the create modal"
            );
            assert!(runtime.find("jira-link-search").is_some(), "{size:?}");
            assert!(runtime.find("jira-create-open").is_some(), "{size:?}");
        }
    }

    #[test]
    fn jira_create_prefills_the_summary_and_validates_after_editing() {
        let mut runtime = render_sized(fixtures::jira_prs, (1360.0, 860.0));
        runtime.state.backend = None;
        runtime.update(|s, _| {
            s.jira_token = None;
            s.jira_token_checked = true;
        });
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "jira-create-open");

        assert!(runtime.find("jira-create-summary").is_some());
        let form = runtime.state.jira_create.as_ref().expect("create form");
        assert_eq!(form.summary.text, "CatalogApi: ");
        assert_eq!(form.summary.focus, form.summary.text.len());

        click(&mut runtime, "jira-create-summary");
        for _ in "CatalogApi: ".chars() {
            press(&mut runtime, plain_key(rune::Key::Backspace));
        }
        assert_eq!(
            runtime
                .state
                .jira_create
                .as_ref()
                .map(|form| form.summary.text.clone()),
            Some(String::new()),
            "the prefix can be cleared like any other summary text"
        );
        runtime.update(|s, _| s.submit_jira_create());
        settle(&mut runtime);
        assert!(runtime.find("jira-create-error").is_some());
        assert!(
            runtime
                .state
                .jira_create
                .as_ref()
                .and_then(|form| form.error.as_deref())
                .is_some_and(|error| error.contains("summary")),
            "an empty summary still fails validation"
        );
        assert!(runtime.state.shared.drain().is_empty());

        click(&mut runtime, "jira-create-summary");
        assert!(
            runtime
                .state
                .jira_create
                .as_ref()
                .is_some_and(|form| form.summary.focused),
            "the summary field takes focus after the validation error"
        );
        type_text(&mut runtime, "Checkout timeout");
        assert_eq!(
            runtime
                .state
                .jira_create
                .as_ref()
                .map(|form| form.summary.text.clone()),
            Some("Checkout timeout".into())
        );
        runtime.update(|s, _| s.submit_jira_create());
        runtime.frame(1.0 / 60.0);
        let error = runtime
            .state
            .jira_create
            .as_ref()
            .and_then(|form| form.error.clone())
            .expect("submit error");
        assert!(error.contains("No Azure DevOps provider"), "{error}");
        assert!(
            !error.contains("summary"),
            "a valid replacement summary passes validation: {error}"
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn jira_link_search_displays_at_most_five_results() {
        let mut runtime = render_sized(fixtures::jira_prs, (1360.0, 860.0));
        runtime.state.backend = None;
        runtime.update(|s, _| {
            let base = s
                .jira_issues
                .get("PROJ-41053")
                .cloned()
                .expect("fixture issue");
            s.jira_link.loading = false;
            s.jira_link.error = None;
            s.jira_link.query = rune::TextEdit::new("catalog");
            s.jira_link.results = (1..=7)
                .map(|index| {
                    let mut issue = base.clone();
                    issue.key = format!("PROJ-{index}");
                    issue.summary = format!("Issue {index}");
                    issue
                })
                .collect();
        });
        runtime.frame(1.0 / 60.0);
        for index in 1..=5 {
            assert!(
                runtime
                    .find(&format!("jira-link-result-PROJ-{index}"))
                    .is_some(),
                "result {index} should be visible"
            );
        }
        for index in 6..=7 {
            assert!(
                runtime
                    .find(&format!("jira-link-result-PROJ-{index}"))
                    .is_none(),
                "result {index} should not be rendered"
            );
        }
    }

    #[test]
    fn jira_create_epic_is_a_searchable_selectbox_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::jira_prs, size);
            runtime.state.backend = None;
            runtime.update(|s, _| {
                s.cache_jira_project_metadata(
                    "PROJ",
                    crate::jira::JiraProjectMetadata {
                        components: vec!["Platform".into()],
                        fix_versions: vec!["1.4.59".into()],
                        epics: vec![
                            crate::jira::JiraIssue {
                                key: "PROJ-40000".into(),
                                summary: "Catalog API foundations".into(),
                                status: "In Progress".into(),
                                issue_type: "Epic".into(),
                                web_url: "https://contoso.atlassian.net/browse/PROJ-40000".into(),
                                ..crate::jira::JiraIssue::default()
                            },
                            crate::jira::JiraIssue {
                                key: "PROJ-40001".into(),
                                summary: "Storefront performance".into(),
                                status: "To Do".into(),
                                issue_type: "Epic".into(),
                                web_url: "https://contoso.atlassian.net/browse/PROJ-40001".into(),
                                ..crate::jira::JiraIssue::default()
                            },
                        ],
                    },
                );
                s.open_jira_create_form();
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("jira-create-epic-value-trigger").is_some(),
                "{size:?}"
            );
            click(&mut runtime, "jira-create-epic-value-trigger");
            assert!(
                runtime.find("jira-create-epic-content").is_some(),
                "{size:?}"
            );
            type_text(&mut runtime, "foundations");
            assert!(
                runtime.find("jira-create-epic-option-PROJ-40000").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("jira-create-epic-option-PROJ-40001").is_none(),
                "{size:?} the epic search narrows the list"
            );
            press(&mut runtime, plain_key(rune::Key::Enter));
            assert_eq!(
                runtime
                    .state
                    .jira_create
                    .as_ref()
                    .and_then(|form| form.selected_epic.as_deref()),
                Some("PROJ-40000"),
                "{size:?}"
            );
            assert!(runtime.find("jira-create-epic-clear").is_some(), "{size:?}");
            click(&mut runtime, "jira-create-epic-clear");
            assert_eq!(
                runtime
                    .state
                    .jira_create
                    .as_ref()
                    .and_then(|form| form.selected_epic.as_deref()),
                None,
                "{size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} selecting an epic starts no write"
            );
        }
    }

    #[test]
    fn jira_create_metadata_selects_filter_with_keyboard_and_click() {
        let mut runtime = render_sized(fixtures::jira_prs, (1360.0, 1400.0));
        runtime.state.backend = None;
        runtime.update(|s, _| {
            s.cache_jira_project_metadata(
                "PROJ",
                crate::jira::JiraProjectMetadata {
                    components: vec!["Platform".into(), "Checkout".into(), "Catalog API".into()],
                    fix_versions: vec!["1.4.59".into(), "1.5.0".into()],
                    epics: Vec::new(),
                },
            );
            s.open_jira_create_form();
        });
        runtime.frame(1.0 / 60.0);

        click(&mut runtime, "jira-create-component-value-trigger");
        assert!(
            runtime
                .state
                .jira_create
                .as_ref()
                .is_some_and(|form| form.component_combo.is_open())
        );
        type_text(&mut runtime, "cat");
        assert_eq!(
            runtime.state.jira_create.as_ref().map(|form| form
                .component_combo
                .search()
                .text
                .clone()),
            Some("cat".to_string())
        );
        assert!(
            runtime
                .find("jira-create-component-option-Catalog API")
                .is_some(),
            "the query filters component options"
        );
        press(&mut runtime, plain_key(rune::Key::Down));
        press(&mut runtime, plain_key(rune::Key::Enter));
        assert_eq!(
            runtime
                .state
                .jira_create
                .as_ref()
                .and_then(|form| form.selected_component.clone()),
            Some("Catalog API".to_string())
        );
        assert!(
            runtime
                .state
                .jira_create
                .as_ref()
                .is_some_and(|form| !form.component_combo.is_open()),
            "choosing closes the component picker"
        );
        for _ in 0..20 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(
            runtime.find("jira-create-component-clear").is_some(),
            "the selected component can be cleared"
        );
        assert!(
            text_in_keyed_row(
                &runtime,
                "Catalog API",
                "jira-create-component-value-trigger"
            ),
            "the trigger shows the selected component"
        );

        click(&mut runtime, "jira-create-component-clear");
        assert!(
            runtime
                .state
                .jira_create
                .as_ref()
                .is_some_and(|form| form.selected_component.is_none()),
            "the clear action resets the component"
        );
        assert!(runtime.find("jira-create-component-clear").is_none());

        click(&mut runtime, "jira-create-fix-version-value-trigger");
        type_text(&mut runtime, "1.");
        assert!(
            runtime
                .find("jira-create-fix-version-option-1.5.0")
                .is_some(),
            "the query filters fix-version options"
        );
        press(&mut runtime, plain_key(rune::Key::Up));
        press(&mut runtime, plain_key(rune::Key::Enter));
        assert_eq!(
            runtime
                .state
                .jira_create
                .as_ref()
                .and_then(|form| form.selected_fix_version.clone()),
            Some("1.4.59".to_string()),
            "Up and Enter choose the previous option"
        );
        assert!(
            text_in_keyed_row(&runtime, "1.4.59", "jira-create-fix-version-value-trigger"),
            "the trigger shows the selected fix version"
        );
        for _ in 0..20 {
            runtime.frame(1.0 / 60.0);
        }
        click(&mut runtime, "jira-create-fix-version-clear");
        assert!(
            runtime
                .state
                .jira_create
                .as_ref()
                .is_some_and(|form| form.selected_fix_version.is_none()),
            "the clear action resets the fix version"
        );

        click(&mut runtime, "jira-create-fix-version-value-trigger");
        type_text(&mut runtime, "1.5");
        click(&mut runtime, "jira-create-fix-version-option-1.5.0");
        assert_eq!(
            runtime
                .state
                .jira_create
                .as_ref()
                .and_then(|form| form.selected_fix_version.clone()),
            Some("1.5.0".to_string()),
            "a filtered option can be chosen with the pointer"
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn jira_link_success_updates_the_card_and_shared_header_title() {
        let mut runtime = render_sized(fixtures::jira_prs, (1360.0, 860.0));
        let pr = runtime
            .state
            .selected_pr_ref()
            .cloned()
            .expect("fixture PR");
        let issue = runtime
            .state
            .jira_issues
            .get("PROJ-41053")
            .cloned()
            .expect("fixture issue");
        let keys = vec!["PROJ-41851".to_string(), "PROJ-41053".to_string()];
        let mut updated = pr.clone();
        updated.title =
            "feat: PROJ-41851, PROJ-41053 Expose catalog pagination in the public API".into();
        runtime.update(|s, _| {
            s.jira_link.pr_key = pr.key();
            s.jira_link.busy = true;
            s.jira_link.title_request = 11;
            assert!(s.apply(crate::state::Msg::JiraTitleSaved {
                key: pr.key(),
                request: 11,
                action: Box::new(crate::state::JiraTitleAction::Linked {
                    issue: Box::new(issue),
                    keys: keys.clone(),
                }),
                result: Box::new(Ok(updated.clone())),
            }));
        });
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            element_text(&runtime, "pr-shell-title").as_deref(),
            Some(updated.title.as_str())
        );
        assert_eq!(runtime.state.linked_jira_keys(&updated), keys);
        assert!(runtime.find("jira-link-success").is_some());
        assert!(runtime.find("jira-issue-PROJ-41053").is_some());
        assert!(runtime.find("jira-issue-more-PROJ-41053").is_some());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn jira_link_success_keeps_the_search_and_previews_the_next_title() {
        let mut runtime = render_sized(fixtures::jira_prs, (1360.0, 860.0));
        let pr = runtime
            .state
            .selected_pr_ref()
            .cloned()
            .expect("fixture PR");
        let issue = runtime
            .state
            .jira_issues
            .get("PROJ-41053")
            .cloned()
            .expect("fixture issue");
        let keys = vec!["PROJ-41851".to_string(), "PROJ-41053".to_string()];
        let mut updated = pr.clone();
        updated.title =
            "feat: PROJ-41851, PROJ-41053 expose catalog pagination in the public API".into();
        runtime.update(|s, _| {
            s.jira_link.pr_key = pr.key();
            s.jira_link.query = rune::TextEdit::new("gateway");
            s.jira_link.results = vec![issue.clone()];
            s.jira_link.busy = true;
            s.jira_link.busy_key = Some("PROJ-41053".into());
            s.jira_link.title_request = 31;
            assert!(s.apply(crate::state::Msg::JiraTitleSaved {
                key: pr.key(),
                request: 31,
                action: Box::new(crate::state::JiraTitleAction::Linked {
                    issue: Box::new(issue),
                    keys,
                }),
                result: Box::new(Ok(updated.clone())),
            }));
        });
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.jira_link.query.text, "gateway");
        assert_eq!(runtime.state.jira_link.results.len(), 1);
        assert!(
            runtime.find("jira-link-result-PROJ-41053").is_some(),
            "the result list stays visible for the next link"
        );
        assert!(
            runtime.find("jira-link-linked-PROJ-41053").is_some(),
            "the linked result is marked instead of disappearing"
        );
        assert!(
            runtime.find("jira-link-success").is_some(),
            "the success notice stays visible"
        );
        let notice = runtime
            .state
            .jira_link_notice
            .clone()
            .expect("success notice");
        assert!(notice.contains("PR title:"), "{notice}");
        assert!(notice.contains(updated.title.as_str()), "{notice}");
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn jira_create_success_updates_the_linked_card_and_shared_header_title() {
        let mut runtime = render_sized(fixtures::jira_prs, (1360.0, 860.0));
        runtime.state.backend = None;
        let pr = runtime
            .state
            .selected_pr_ref()
            .cloned()
            .expect("fixture PR");
        let created = crate::jira::JiraIssue {
            key: "PROJ-43100".into(),
            summary: "Catalog cache warmup".into(),
            issue_type: "Story".into(),
            assignee: Some("Alex Morgan".into()),
            updated: crate::model::now_iso(),
            web_url: "https://contoso.atlassian.net/browse/PROJ-43100".into(),
            ..Default::default()
        };
        let keys = vec!["PROJ-41851".to_string(), "PROJ-43100".to_string()];
        let mut updated = pr.clone();
        updated.title =
            "feat: PROJ-41851, PROJ-43100 Expose catalog pagination in the public API".into();
        runtime.update(|s, _| {
            s.cache_jira_project_metadata(
                "PROJ",
                crate::jira::JiraProjectMetadata {
                    components: vec!["Platform".into()],
                    fix_versions: vec!["1.4.59".into()],
                    epics: Vec::new(),
                },
            );
            s.open_jira_create_form();
            s.jira_create.as_mut().expect("create form").request = 21;
            assert!(s.apply(crate::state::Msg::JiraCreated {
                key: pr.key(),
                request: 21,
                issue: Some(Box::new(created)),
                user: Some(Box::new(crate::jira::JiraUser {
                    account_id: "5b10ac8d82e05b22cc7d4ef5".into(),
                    display_name: "Alex Morgan".into(),
                    email: "alex@contoso.com".into(),
                    name: "alex".into(),
                })),
                links: keys.clone(),
                result: Box::new(Ok(updated.clone())),
            }));
        });
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            element_text(&runtime, "pr-shell-title").as_deref(),
            Some(updated.title.as_str())
        );
        assert_eq!(runtime.state.linked_jira_keys(&updated), keys);
        assert!(runtime.find("jira-create-form").is_none());
        assert!(runtime.find("jira-link-success").is_some());
        assert!(runtime.find("jira-issue-PROJ-43100").is_some());
        assert!(runtime.find("jira-issue-more-PROJ-43100").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "the test injects the completed result instead of calling Jira"
        );
    }

    #[test]
    fn linked_jira_issues_loading_empty_and_error_states_are_read_only() {
        let mut runtime = render_sized(fixtures::jira_prs, (1040.0, 680.0));

        runtime.update(|s, _| {
            s.jira.projects = rune::TextEdit::new("OTHER");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("jira-issues-empty").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        runtime.update(|s, _| {
            s.jira.projects = rune::TextEdit::new("PROJ");
            if let Some(pr) = s.selected_pr_ref().cloned()
                && let Some(key) = s.jira_keys(&pr.title, &pr.source).first().cloned()
            {
                s.jira_issues.remove(&key);
                s.jira_loading.insert(key);
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.find("jira-issue-loading-PROJ-41851").is_some(),
            "a known key keeps its loading row"
        );
        assert!(runtime.state.shared.drain().is_empty());

        runtime.update(|s, _| {
            s.jira_loading.clear();
            s.jira_error = Some("Jira returned HTTP 500".into());
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("jira-issues-error").is_some());
        assert!(runtime.find("jira-issues-retry").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "empty, loading and error states never start a request"
        );
    }

    #[test]
    fn narrow_pr_detail_shows_the_linked_jira_card_and_fix_version() {
        let runtime = render_sized(fixtures::jira_prs, (1040.0, 680.0));
        assert!(runtime.find("jira-detail").is_some());
        assert!(runtime.find("jira-fix-version-PROJ-41851").is_some());
    }

    #[test]
    fn pr_overview_shows_jira_identifier_link_and_fix_version() {
        let mut runtime = render(fixtures::jira_prs);
        runtime.update(|state, _| state.close_pr());
        runtime.frame(0.0);
        assert!(
            runtime.find("pr-jira-link-31915-PROJ-41851").is_some(),
            "overview rows link the Jira identifier"
        );
        assert!(
            runtime
                .find("pr-jira-fix-31915-PROJ-41851-1.4.59")
                .is_some(),
            "overview rows show the fix version"
        );
    }

    #[test]
    fn pr_detail_copies_the_azure_devops_link() {
        let mut runtime = render(fixtures::pr_detail);
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        let (x, y) = runtime.find("pr-copy-link").expect("copy PR link");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            clipboard.text().map(|text| text.to_string()).as_deref(),
            Some(
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?devbridge=web"
            )
        );
    }

    #[test]
    fn pr_detail_copies_the_source_branch() {
        let mut runtime = render(fixtures::pr_detail);
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        let (x, y) = runtime.find("pr-copy-branch").expect("copy branch");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            clipboard.text().map(|text| text.to_string()).as_deref(),
            Some("feat/PROJ-41851-catalog-pagination")
        );
    }

    #[test]
    fn pr_complete_opens_the_strategy_confirmation_and_cancel_closes_it() {
        let mut runtime = render(fixtures::pr_detail);
        runtime.update(|s, _| {
            for snapshot in s.snapshots.values_mut() {
                for pr in snapshot.prs_open.iter_mut() {
                    if pr.id == 31915 {
                        for reviewer in &mut pr.reviewers {
                            if reviewer
                                .unique_name
                                .eq_ignore_ascii_case("alex@contoso.com")
                            {
                                reviewer.vote = 10;
                            }
                        }
                    }
                }
            }
            if let Some(detail) = &mut s.pr_detail {
                for policy in &mut detail.policies {
                    policy.status = "approved".into();
                }
            }
        });
        runtime.frame(1.0 / 60.0);
        let (x, y) = runtime.find("pr-complete").expect("complete button");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);

        let form = runtime.state.merge_form.as_ref().expect("merge form");
        assert_eq!(form.pr.id, 31915);
        assert_eq!(form.strategy, crate::model::MergeStrategy::NoFastForward);
        assert!(runtime.find("merge-pr-modal").is_some());
        assert!(runtime.find("merge-strategy-squash").is_some());
        assert!(runtime.find("merge-confirm").is_some());
        assert!(runtime.find("merge-cancel").is_some());

        let (x, y) = runtime
            .find("merge-strategy-squash")
            .expect("squash strategy");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.merge_form.as_ref().map(|form| form.strategy),
            Some(crate::model::MergeStrategy::Squash)
        );

        let (x, y) = runtime
            .find("merge-delete-branch")
            .expect("delete branch checkbox");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime
                .state
                .merge_form
                .as_ref()
                .unwrap()
                .delete_source_branch
        );

        let (x, y) = runtime.find("merge-cancel").expect("cancel");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.merge_form.is_none());
        assert!(runtime.find("merge-pr-modal").is_none());
    }

    #[test]
    fn pr_complete_messages_close_or_keep_the_confirmation() {
        let mut runtime = render(fixtures::pr_detail);
        let pr = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");
        runtime.update(|state, _| {
            state.merge_form = Some(state::MergeForm {
                pr: pr.clone(),
                strategy: crate::model::MergeStrategy::Squash,
                delete_source_branch: true,
                bypass_policy: false,
                bypass_reason: rune::TextEdit::default(),
                busy: true,
                error: None,
            });
        });
        runtime.frame(1.0 / 60.0);

        runtime.update(|state, _| {
            state.apply(state::Msg::PrCompleted {
                key: pr.key(),
                org_url: pr.org_url.clone(),
                project: pr.project.clone(),
                result: Err("policy blocked the completion".into()),
            });
        });
        runtime.frame(1.0 / 60.0);
        let form = runtime.state.merge_form.as_ref().expect("form stays open");
        assert!(!form.busy);
        assert_eq!(form.error.as_deref(), Some("policy blocked the completion"));
        assert!(runtime.find("merge-error").is_some());

        runtime.update(|state, _| {
            state.apply(state::Msg::PrCompleted {
                key: pr.key(),
                org_url: pr.org_url.clone(),
                project: pr.project.clone(),
                result: Ok(()),
            });
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.merge_form.is_none());
        assert!(runtime.state.selected_pr.is_none());
        assert!(runtime.find("merge-pr-modal").is_none());
    }

    #[test]
    fn open_in_azure_devops_forces_the_browser_with_the_web_override() {
        let mut runtime = render(fixtures::pr_detail);
        let (x, y) = runtime.find("pr-open-ado").expect("open in Azure DevOps");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.take_url_requests(),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn pr_checks_link_opens_the_browser_with_the_web_override() {
        let mut runtime = render(fixtures::pr_detail);
        assert_eq!(
            click_and_take_urls(&mut runtime, "pr-view-checks"),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn azure_devops_links_inside_a_pull_request_description_open_in_the_browser() {
        let mut runtime = render(fixtures::pr_detail);
        runtime.update(|state, _| {
            let pr = state
                .snapshots
                .values_mut()
                .flat_map(|snapshot| snapshot.prs_open.iter_mut())
                .find(|pr| pr.id == 31915)
                .expect("fixture PR");
            pr.description =
                "See [the sibling pull request](https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31931)."
                    .into();
        });
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            click_and_take_urls(
                &mut runtime,
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31931"
            ),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31931?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn repository_link_opens_the_browser_with_the_web_override() {
        let mut runtime = render(fixtures::repositories);
        assert!(
            click_and_take_urls(&mut runtime, "repo-actions-menu-toggle").is_empty(),
            "the overflow trigger opens a menu instead of navigating"
        );
        assert_eq!(
            click_and_take_urls(&mut runtime, "repo-menu-ado"),
            vec!["https://dev.azure.com/contoso/Platform/_git/Catalog?devbridge=web".to_string()]
        );
    }

    #[test]
    fn pipeline_run_link_opens_the_browser_with_the_web_override() {
        let mut runtime = render(fixtures::pipelines);
        assert_eq!(
            click_and_take_urls(&mut runtime, "run-open-ado"),
            vec![
                "https://dev.azure.com/contoso/Platform/_build/results?buildId=3120&devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn release_manifest_and_commit_links_open_the_browser_with_the_web_override() {
        let mut runtime = render(fixtures::releases_detail);
        assert_eq!(
            click_and_take_urls(&mut runtime, "release-manifest"),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Release?path=releases/2.9.0.yaml&devbridge=web"
                    .to_string()
            ]
        );
        assert_eq!(
            click_and_take_urls(&mut runtime, "release-commit"),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Release/commit/abc123?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn release_pull_request_evidence_opens_the_browser_with_the_web_override() {
        let mut runtime = render(fixtures::releases_detail);
        assert_eq!(
            click_and_take_urls(
                &mut runtime,
                "release-service-jira-pr-0-PROJ-41851-29840"
            ),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/29840?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn release_service_pull_request_link_opens_the_browser_with_the_web_override() {
        let mut runtime = render(fixtures::releases_detail);
        assert_eq!(
            click_and_take_urls(&mut runtime, "release-service-no-jira-pr-0"),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/29844?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn release_jira_badges_open_the_payload_url_or_the_configured_base() {
        let mut runtime = render(fixtures::releases_detail);
        assert_eq!(
            click_and_take_urls(&mut runtime, "release-service-jira-key-0-PROJ-41851"),
            vec!["https://contoso.atlassian.net/browse/PROJ-41851".to_string()],
            "the payload URL wins when ReleaseTracker supplies one"
        );

        runtime.update(|state, _| {
            state.jira.base_url = rune::TextEdit::new("https://jira.example.test/jira/");
            if let Some(view) = &mut state.release_detail {
                if let Some(detail) = &mut view.detail {
                    detail.jira_url = None;
                    if let Some(jira) = &mut detail.jira {
                        jira.url.clear();
                    }
                    for pr in &mut detail.pull_requests {
                        for issue in pr.jira_issues.iter_mut().flatten() {
                            issue.url.clear();
                        }
                    }
                }
                for issue in &mut view.gap.issues {
                    issue.url.clear();
                }
            }
        });
        runtime.frame(1.0 / 60.0);

        assert_eq!(
            click_and_take_urls(&mut runtime, "release-header-jira"),
            vec!["https://jira.example.test/jira/browse/PROJ-900".to_string()]
        );
        assert_eq!(
            click_and_take_urls(&mut runtime, "release-service-jira-key-0-PROJ-41851"),
            vec!["https://jira.example.test/jira/browse/PROJ-41851".to_string()]
        );

        runtime.update(|state, _| state.release_detail_tab = state::ReleaseDetailTab::Jira);
        runtime.frame(0.0);
        assert_eq!(
            click_and_take_urls(&mut runtime, "release-jira-link-PROJ-41851"),
            vec!["https://jira.example.test/jira/browse/PROJ-41851".to_string()]
        );
    }

    #[test]
    fn release_jira_badges_without_a_payload_url_or_base_stay_non_clickable() {
        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| {
            state.jira.base_url = rune::TextEdit::default();
            if let Some(view) = &mut state.release_detail
                && let Some(detail) = &mut view.detail
            {
                detail.jira_url = None;
                if let Some(jira) = &mut detail.jira {
                    jira.url.clear();
                }
            }
        });
        runtime.frame(1.0 / 60.0);

        let header = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("release-header-jira"))
            .expect("release header Jira badge");
        assert_ne!(
            header.help.as_deref(),
            Some("Open PROJ-900 in Jira"),
            "without a base or payload URL the badge must not advertise a link"
        );
        assert!(
            click_and_take_urls(&mut runtime, "release-header-jira").is_empty(),
            "a Jira badge without a URL must not open anything"
        );
    }

    #[test]
    fn v_opens_the_diff_for_the_selected_pull_request() {
        let mut runtime = render(fixtures::pull_requests);
        assert!(runtime.state.diff_view.is_none());
        let selected = runtime.state.selected_pr.clone().expect("selected PR");
        press(&mut runtime, plain_key(rune::Key::Text("v".into())));
        assert!(runtime.state.diff_view_open());
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .map(|view| view.key.as_str()),
            Some(selected.as_str())
        );
    }

    #[test]
    fn diff_viewer_alt_arrows_move_between_changed_files() {
        let mut runtime = render(fixtures::diff_viewer);
        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .selected
                .as_deref(),
            Some("/src/Catalog.Modules/Gastro/GastroModule.cs")
        );
        press(&mut runtime, alt_arrow(rune::Key::Up));
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .selected
                .as_deref(),
            Some("/src/Catalog.Api/Program.cs")
        );
        assert!(
            runtime.state.diff_view_open(),
            "file navigation never closes the viewer"
        );
    }

    #[test]
    fn diff_viewer_escape_returns_to_pr_detail_and_global_chords_still_work() {
        let mut runtime = render(fixtures::diff_viewer);
        let selected = runtime.state.selected_pr.clone();
        press(&mut runtime, alt_arrow(rune::Key::Down));
        assert_eq!(
            runtime.state.selected_pr, selected,
            "file navigation never changes the PR"
        );
        assert!(runtime.state.diff_view_open());
        press(&mut runtime, command_key('k'));
        assert!(
            runtime.state.palette_open,
            "the diff is a view, not a modal: the palette can open over it"
        );
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(!runtime.state.palette_open);
        assert!(runtime.state.diff_view_open());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.state.diff_view.is_none());
    }

    #[test]
    fn diff_tab_navigates_to_the_diff_view_and_history_returns() {
        let mut runtime = render_sized(fixtures::pull_requests, (1360.0, 860.0));
        assert!(runtime.find("pr-detail").is_some());
        assert!(runtime.find("diff-view").is_none());
        assert!(runtime.find("pr-view-changes").is_none());

        click(&mut runtime, "pr-tab-diff");
        assert!(runtime.find("diff-view").is_some());
        assert!(runtime.find("diff-workspace").is_some());
        assert!(
            runtime.find("pr-back-to-list").is_some(),
            "the diff tab keeps the All pull requests back row"
        );
        assert!(
            runtime.find("diff-viewer-overlay").is_none(),
            "the old modal path must be gone"
        );
        assert!(
            runtime.find("pr-detail").is_none(),
            "the diff replaces the PR detail rather than covering it"
        );
        assert_eq!(
            element_text(&runtime, "topbar-title").as_deref(),
            Some("Pull requests")
        );
        let context = element_text(&runtime, "topbar-context").expect("topbar context");
        assert!(context.contains("#31915"), "{context}");
        assert!(context.contains("contoso / Platform"), "{context}");
        assert_eq!(
            runtime.presented_focus_key(),
            Some("diff-view"),
            "the diff workspace takes focus away from the PR detail"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "entering the diff starts no work on render"
        );

        click(&mut runtime, "pr-tab-overview");
        assert!(runtime.state.diff_view.is_none());
        assert!(runtime.find("pr-detail").is_some());

        // Back returns to the diff tab, and the tab state is part of history.
        click(&mut runtime, "nav-back");
        assert!(runtime.state.diff_view_open());
        assert!(runtime.find("diff-workspace").is_some());

        // Another screen can be opened and Back restores the diff tab.
        press(&mut runtime, command_key('1'));
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(!runtime.state.diff_view_open());
        press(&mut runtime, command_key('['));
        assert!(runtime.state.diff_view_open());
        assert!(runtime.find("diff-workspace").is_some());

        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(!runtime.state.diff_view_open());
        assert!(runtime.find("pr-detail").is_some());
    }

    #[test]
    fn diff_viewer_next_unreviewed_button_and_keyboard_follow_the_order() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_files, size);
            assert!(runtime.find("diff-next-unreviewed").is_some(), "{size:?}");
            assert!(!disabled(&runtime, "diff-next-unreviewed"), "{size:?}");
            assert!(
                element_label(&runtime, "diff-next-unreviewed")
                    .or_else(|| element_text(&runtime, "diff-next-unreviewed"))
                    .unwrap_or_default()
                    .contains("116"),
                "{size:?} shows the remaining review count"
            );
            assert!(runtime.find("diff-hide-viewed").is_some(), "{size:?}");
            assert!(runtime.find("diff-auto-advance").is_some(), "{size:?}");
            click(&mut runtime, "diff-next-unreviewed");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected.as_deref()),
                Some("/src/Catalog.Modules/Gastro/GastroModule.cs"),
                "{size:?}"
            );
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
        }

        // The plain N shortcut does the same and never conflicts with PR J/K/A/M.
        let mut runtime = render(fixtures::diff_viewer);
        press(&mut runtime, plain_key(rune::Key::Text("n".into())));
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.selected.as_deref()),
            Some("/src/Catalog.Modules/Gastro/GastroModule.cs")
        );
        assert!(runtime.state.diff_view_open());

        // A finished review disables the action and leaves the selection alone.
        let mut runtime = render(fixtures::diff_viewer_all_viewed);
        let selected = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.selected.clone());
        assert!(disabled(&runtime, "diff-next-unreviewed"));
        press(&mut runtime, plain_key(rune::Key::Text("n".into())));
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.selected.clone()),
            selected
        );
        assert_eq!(
            runtime
                .state
                .toast
                .as_ref()
                .map(|toast| toast.text.as_str()),
            Some("All files reviewed")
        );
    }

    #[test]
    fn diff_hide_viewed_composes_with_search_and_keeps_the_open_file() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_files, size);
            runtime.update(|s, _| {
                if let Some(view) = &mut s.diff_view {
                    for folder in [
                        "/Catalog.AppHost",
                        "/src/Catalog.Modules",
                        "/src/Catalog.Modules/Gastro",
                    ] {
                        view.expanded_folders.insert(folder.into());
                    }
                    view.tree_revision = view.tree_revision.wrapping_add(1);
                }
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime
                    .find("diff-file-/src/Catalog.Modules/Gastro/GastroEndpoints.cs")
                    .is_some(),
                "{size:?}"
            );
            let expanded = runtime
                .state
                .diff_view
                .as_ref()
                .unwrap()
                .expanded_folders
                .clone();

            click(&mut runtime, "diff-hide-viewed");
            assert!(runtime.state.diff_view.as_ref().unwrap().hide_viewed);
            assert!(
                runtime
                    .find("diff-file-/src/Catalog.Modules/Gastro/GastroEndpoints.cs")
                    .is_none(),
                "{size:?} viewed rows are omitted"
            );
            assert!(
                runtime
                    .find("diff-file-/Catalog.AppHost/AppHost.cs")
                    .is_none(),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, "diff-files-shown").as_deref(),
                Some("116 shown"),
                "{size:?}"
            );
            assert_eq!(
                runtime.state.diff_view.as_ref().unwrap().expanded_folders,
                expanded,
                "{size:?} hiding never changes expansion"
            );
            assert!(
                runtime.state.diff_view.as_ref().unwrap().file.is_some(),
                "{size:?} the detail stays open"
            );
            if size.0 > 1040.0 {
                assert!(runtime.find("diff-file-header").is_some(), "{size:?}");
            }

            // With auto-advance off, marking the open file viewed keeps the detail open and
            // shows the selected-hidden hint with an explicit Show action.
            click(&mut runtime, "diff-auto-advance");
            assert!(!runtime.state.diff_view.as_ref().unwrap().auto_advance);
            click(&mut runtime, "diff-viewed-/src/Catalog.Api/Program.cs");
            assert_eq!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .and_then(|view| view.selected.as_deref()),
                Some("/src/Catalog.Api/Program.cs"),
                "{size:?}"
            );
            assert!(
                runtime.find("diff-selected-hidden-hint").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.state.diff_view.as_ref().unwrap().file.is_some(),
                "{size:?} the detail stays open"
            );
            if size.0 > 1040.0 {
                assert!(runtime.find("diff-file-header").is_some(), "{size:?}");
            }

            click(&mut runtime, "diff-selected-hidden-show");
            assert!(!runtime.state.diff_view.as_ref().unwrap().hide_viewed);
            assert!(
                runtime
                    .find("diff-file-/src/Catalog.Api/Program.cs")
                    .is_some(),
                "{size:?} cleared filter restores rows"
            );
            assert!(runtime.find("diff-selected-hidden-hint").is_none());
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
        }
    }

    #[test]
    fn diff_auto_advance_only_runs_for_the_open_file_toggle() {
        let mut runtime = render_sized(fixtures::diff_viewer_files, (1040.0, 680.0));
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .is_some_and(|view| view.auto_advance)
        );
        click(&mut runtime, "diff-viewed-/src/Catalog.Api/Program.cs");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.selected.as_deref()),
            Some("/src/Catalog.Modules/Gastro/GastroModule.cs"),
            "marking the open file viewed advances to the next unreviewed file"
        );

        // Folder and mark-all actions never move the selection. Selecting the next file closed the
        // compact drawer, so reopen the tree first.
        click(&mut runtime, "diff-files-toggle");
        let selected = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.selected.clone());
        click(&mut runtime, "diff-folder-viewed-/src");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.selected.clone()),
            selected
        );
        click(&mut runtime, "diff-mark-all-viewed");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.selected.clone()),
            selected
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_review_controls_never_start_work_from_render_or_search() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_files, size);
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
            assert!(
                runtime.state.diff_next_file_in_flight.is_empty(),
                "{size:?} render never warms a file"
            );
            click(&mut runtime, "diff-file-search");
            type_text(&mut runtime, "Gastro");
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
            assert!(
                runtime.state.diff_next_file_in_flight.is_empty(),
                "{size:?} search keystrokes never warm a file"
            );
        }
    }

    #[test]
    fn diff_review_cluster_sits_on_the_scope_bar_and_fits_both_sizes() {
        for scene in [
            fixtures::diff_viewer_files,
            fixtures::diff_viewer_all_viewed,
            fixtures::diff_viewer_hide_viewed,
        ] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                let runtime = render_sized(scene, size);
                let bar = keyed_rect(&runtime, "diff-scope-bar");
                for key in [
                    "diff-next-unreviewed",
                    "diff-hide-viewed",
                    "diff-auto-advance",
                ] {
                    let rect = keyed_rect(&runtime, key);
                    assert!(
                        rect[0] >= bar[0] - 0.5
                            && rect[0] + rect[2] <= bar[0] + bar[2] + 0.5
                            && rect[1] >= bar[1] - 0.5
                            && rect[1] + rect[3] <= bar[1] + bar[3] + 0.5,
                        "{key} leaves the scope bar at {size:?}: {rect:?} vs {bar:?}"
                    );
                    assert!(
                        rect[0] >= -0.5
                            && rect[1] >= -0.5
                            && rect[0] + rect[2] <= size.0 + 0.5
                            && rect[1] + rect[3] <= size.1 + 0.5,
                        "{key} overflows {size:?}: {rect:?}"
                    );
                }
                assert!(
                    runtime.find("diff-files-shown").is_some(),
                    "the tree header keeps the shown count at {size:?}"
                );
            }
        }
    }

    #[test]
    fn diff_viewer_comments_and_viewed_toggles_render() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.state.backend = None;
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-comments").is_none());
        assert!(runtime.find("diff-thread-9101").is_some());
        assert!(runtime.find("diff-comment-file").is_none());
        assert!(runtime.find("diff-comment-pr").is_none());
        click(&mut runtime, "diff-files-toggle");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff fixture")
                .viewed_count(),
            2
        );

        let (x, y) = runtime
            .find("diff-viewed-/src/Catalog.Api/Program.cs")
            .expect("viewed toggle");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .is_viewed("/src/Catalog.Api/Program.cs")
        );
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .viewed_count(),
            3
        );

        // Auto-advance keeps the review going and closes the compact drawer, so reopen it.
        click(&mut runtime, "diff-files-toggle");
        let (x, y) = runtime.find("diff-mark-all-viewed").expect("mark all");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.viewed_count(), view.total_files());

        let (x, y) = runtime.find("diff-reset-viewed").expect("reset viewed");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .viewed_count(),
            0
        );
    }

    #[test]
    fn diff_viewer_new_line_comment_and_inline_reply_never_post_without_a_backend() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.state.backend = None;
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-line-right-86");
        assert!(runtime.state.diff_view_open());
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(
            view.selected_line,
            Some(crate::state::DiffLineSelection {
                side: crate::comments::CommentSide::Right,
                line: 86
            })
        );
        let composer = view.composer.as_ref().expect("new line composer");
        assert_eq!(
            composer.target,
            crate::comments::ThreadTarget::Line {
                path: "src/Catalog.Api/Program.cs".into(),
                side: crate::comments::CommentSide::Right,
                line: 86,
                end_line: 86,
            }
        );
        assert!(composer.reply.is_none());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "selecting a line must not post or start a request"
        );
        click(&mut runtime, "diff-comment-cancel");

        click(&mut runtime, "diff-thread-menu-9101");
        assert!(runtime.find("diff-thread-menu-reply-9101").is_some());
        click(&mut runtime, "diff-thread-menu-reply-9101");
        let composer = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.composer.as_ref())
            .expect("inline reply composer");
        assert_eq!(
            composer.target,
            crate::comments::ThreadTarget::Line {
                path: "src/Catalog.Api/Program.cs".into(),
                side: crate::comments::CommentSide::Right,
                line: 86,
                end_line: 86,
            }
        );
        assert_eq!(
            composer.reply.as_ref().map(|reply| reply.thread_id),
            Some(9_101)
        );
        assert!(runtime.find("diff-comment-input").is_some());
        assert!(runtime.find("diff-comment-submit").is_some());

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view
                && let Some(composer) = &mut view.composer
            {
                composer.text = rune::TextEdit::new("A test reply");
            }
        });
        runtime.frame(1.0 / 60.0);
        runtime.update(|s, _| s.submit_diff_comment());
        runtime.frame(1.0 / 60.0);
        let composer = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.composer.as_ref())
            .expect("safe local failure keeps the composer");
        assert_eq!(
            composer.error.as_deref(),
            Some("No Azure DevOps provider is available.")
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a missing backend never starts a network request"
        );

        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.state.diff_view_open());
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .is_some_and(|view| view.composer.is_none())
        );
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.state.diff_view.is_none());
    }

    #[test]
    fn diff_viewer_has_no_secondary_window_action() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::diff_viewer, size);
            assert!(runtime.find("diff-open-window").is_none(), "{size:?}");
            assert!(
                runtime.elements().iter().all(|element| element
                    .key
                    .as_deref()
                    .is_none_or(|key| !key.starts_with("diff-window-"))),
                "the read-only secondary window must not render at {size:?}"
            );
            assert!(
                runtime
                    .elements()
                    .iter()
                    .all(|element| element.help.as_deref()
                        != Some("Open this diff in a separate read-only window")),
                "no control may advertise the removed window at {size:?}"
            );
        }
    }

    #[test]
    fn diff_viewer_thread_reply_and_status_actions_are_explicit() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.state.backend = None;
        runtime.frame(1.0 / 60.0);
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert!(view.threads.thread(9101).is_some());
        assert!(view.threads.thread(9102).is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "rendering thread data must not start a request"
        );

        runtime.update(|s, _| {
            s.start_diff_reply(9_101);
        });
        runtime.frame(1.0 / 60.0);
        let composer = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.composer.as_ref())
            .expect("reply composer");
        assert_eq!(
            composer.target,
            crate::comments::ThreadTarget::Line {
                path: "src/Catalog.Api/Program.cs".into(),
                side: crate::comments::CommentSide::Right,
                line: 86,
                end_line: 86,
            }
        );
        let reply = composer.reply.as_ref().expect("reply context");
        assert_eq!(reply.thread_id, 9101);
        assert_eq!(
            reply.parent_comment_id, 91_012,
            "the reply attaches to the newest visible comment"
        );
        assert_eq!(reply.parent_author.as_deref(), Some("Alex Morgan"));
        assert_eq!(composer.scope_label(), "Reply · Line 86 · Program.cs");
        assert_eq!(composer.placeholder(), "Reply to Alex Morgan");
        assert!(
            runtime.state.shared.drain().is_empty(),
            "opening a reply composer never posts"
        );

        runtime.update(|s, _| {
            s.cancel_diff_comment();
            s.set_diff_thread_status(9_101, crate::comments::ThreadStatus::Fixed);
        });
        runtime.frame(1.0 / 60.0);
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.thread_busy, None);
        assert_eq!(
            view.thread_error.as_ref().map(|(thread_id, _)| *thread_id),
            Some(9101),
            "a local failure stays attached to the thread"
        );
        assert!(
            view.threads.thread(9101).is_some(),
            "the thread and its context are kept after a failure"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a missing backend never starts a status request"
        );
    }

    #[test]
    fn diff_viewer_thread_actions_show_busy_state() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.thread_busy = Some(9_101);
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-thread-busy-9101").is_some());
        assert!(runtime.find("diff-thread-menu-9101").is_none());
        assert!(runtime.find("diff-thread-menu-reply-9101").is_none());
        assert!(runtime.find("diff-thread-menu-resolve-9101").is_none());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a busy thread starts no extra request"
        );
    }

    #[test]
    fn diff_viewer_inline_reply_composer_renders_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::diff_viewer_comments, size);
            assert!(runtime.find("diff-comments").is_none());
            assert!(runtime.find("diff-comment-composer").is_some());
            assert!(runtime.find("diff-comment-input").is_some());
            assert!(runtime.find("diff-comment-submit").is_some());
            assert!(runtime.find("diff-comment-cancel").is_some());
            assert!(runtime.find("diff-inline-9101").is_some());
        }
    }

    #[test]
    fn diff_viewer_renders_line_threads_inline_only() {
        let runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        let count = |key: &str| {
            runtime
                .elements()
                .iter()
                .filter(|element| element.key.as_deref() == Some(key))
                .count()
        };
        for id in [9_101, 9_102, 9_104] {
            assert!(
                runtime.find(&format!("diff-inline-{id}")).is_some(),
                "line thread {id} should render inline"
            );
            assert_eq!(
                count(&format!("diff-thread-{id}")),
                1,
                "line thread {id} has exactly one home"
            );
        }
        assert!(
            runtime.find("diff-comments").is_none(),
            "the diff has no bottom comments panel"
        );
        assert!(
            runtime.find("diff-thread-9103").is_none(),
            "file-level threads are not rendered inside the diff"
        );
        assert!(
            runtime.find("diff-thread-9106").is_none(),
            "general PR threads are not rendered inside the diff"
        );
    }

    #[test]
    fn many_inline_threads_collapse_and_expand() {
        let mut state = State::init();
        fixtures::diff_viewer(&mut state);
        let threads = (0..40)
            .map(|index| crate::comments::PrThread {
                id: 20_000 + index,
                status: Some("active".into()),
                thread_context: Some(crate::comments::PrThreadContext {
                    file_path: Some("/src/Catalog.Api/Program.cs".into()),
                    right_file_start: Some(crate::comments::PrLinePosition {
                        line: Some(86),
                        offset: Some(1),
                    }),
                    right_file_end: Some(crate::comments::PrLinePosition {
                        line: Some(86),
                        offset: Some(1),
                    }),
                    ..crate::comments::PrThreadContext::default()
                }),
                comments: vec![crate::comments::PrThreadComment {
                    id: 30_000 + index,
                    content: Some(format!(
                        "Inline comment {index} with a deliberately long body that must wrap inside the diff instead of widening it."
                    )),
                    author: Some(crate::comments::PrThreadAuthor {
                        display_name: Some("Priya Raman".into()),
                        unique_name: Some("priya@contoso.com".into()),
                    }),
                    published_date: Some("2026-05-01T10:00:00Z".into()),
                    ..crate::comments::PrThreadComment::default()
                }],
                ..crate::comments::PrThread::default()
            })
            .collect();
        if let Some(view) = &mut state.diff_view {
            view.threads = crate::comments::ThreadIndex::from_threads(threads);
        }
        let mut runtime = Runtime::new(state, ui::view, (1040.0, 680.0), Env::new(true, 1.0));
        runtime.on_key = Some(ui::on_key);
        runtime.frame(0.0);

        let inline_cards = |runtime: &Runtime<State>| {
            runtime
                .elements()
                .iter()
                .filter(|element| {
                    !element.exiting
                        && element
                            .key
                            .as_deref()
                            .is_some_and(|key| key.starts_with("diff-inline-20"))
                })
                .count()
        };
        assert_eq!(
            inline_cards(&runtime),
            24,
            "the first render caps the inline wall"
        );
        let scroll_key = "diff-scroll-src/Catalog.Api/Program.cs";
        for _ in 0..80 {
            let viewport = runtime.presented(scroll_key).expect("diff scroll").0;
            let action = runtime
                .presented("diff-inline-show-all")
                .expect("show all action")
                .0;
            if action[1] >= viewport[1] && action[1] + action[3] <= viewport[1] + viewport[3] {
                break;
            }
            runtime.wheel(
                viewport[0] + viewport[2] / 2.0,
                viewport[1] + viewport[3] / 2.0,
                -600.0,
            );
            runtime.frame(1.0 / 60.0);
        }
        click(&mut runtime, "diff-inline-show-all");
        for _ in 0..4 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .show_all_inline_threads
        );
        assert_eq!(inline_cards(&runtime), 40);
        let card = runtime
            .presented("diff-inline-20000")
            .expect("first inline card")
            .0;
        assert!(
            card[0] + card[2] <= 1040.0,
            "long inline cards must not overflow the window: {card:?}"
        );

        let (x, y) = runtime
            .find("diff-inline-collapse")
            .expect("collapse action");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(
            !runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .show_all_inline_threads
        );
        assert_eq!(inline_cards(&runtime), 24);
    }

    #[test]
    fn diff_viewer_scrolls_and_resets_to_the_top_for_a_new_file() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.update(|s, _| {
            let lines = (1..=220)
                .map(|number| crate::diff::DiffLine {
                    kind: crate::diff::DiffLineKind::Context,
                    old_no: Some(number),
                    new_no: Some(number),
                    text: format!("line {number} of a long reviewed file"),
                    intraline: Vec::new(),
                })
                .collect();
            if let Some(view) = &mut s.diff_view {
                view.file = Some(std::sync::Arc::new(crate::diff::FileDiff {
                    path: "src/Catalog.Api/Program.cs".into(),
                    lines,
                    ..crate::diff::FileDiff::default()
                }));
            }
        });
        runtime.frame(1.0 / 60.0);

        let first_line = runtime
            .presented("diff-line-right-1")
            .expect("first rendered line")
            .0[1];
        let viewport = runtime
            .presented("diff-scroll-src/Catalog.Api/Program.cs")
            .expect("diff viewport")
            .0;
        let center = (
            viewport[0] + viewport[2] / 2.0,
            viewport[1] + viewport[3] / 2.0,
        );
        runtime.pointer_move(center.0, center.1);
        runtime.wheel(center.0, center.1, -260.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let scrolled = runtime
            .presented("diff-line-right-1")
            .expect("first rendered line")
            .0[1];
        assert!(
            scrolled < first_line - 40.0,
            "the diff viewport should scroll: {first_line} -> {scrolled}"
        );

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.filter = rune::TextEdit::new("GastroModule");
            }
        });
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-files-toggle");
        let key = "diff-file-/src/Catalog.Modules/Gastro/GastroModule.cs";
        click(&mut runtime, key);
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .selected
                .as_deref(),
            Some("/src/Catalog.Modules/Gastro/GastroModule.cs")
        );
        let viewport = runtime
            .presented("diff-scroll-src/Catalog.Modules/Gastro/GastroModule.cs")
            .expect("new scroll viewport")
            .0;
        let first_new_line = runtime
            .presented("diff-line-right-1")
            .expect("new file first line")
            .0;
        assert!(
            first_new_line[1] >= viewport[1],
            "switching files starts the new diff at the top: {first_new_line:?} vs {viewport:?}"
        );
    }

    fn explorer_entry(path: &str, is_folder: bool) -> crate::explorer::RepoTreeEntry {
        crate::explorer::RepoTreeEntry {
            path: path.into(),
            name: path.rsplit('/').next().unwrap_or(path).into(),
            is_folder,
            ..crate::explorer::RepoTreeEntry::default()
        }
    }

    fn install_diff_source_browser(runtime: &mut Runtime<State>) {
        runtime.update(|s, _| {
            let Some(view) = &mut s.diff_view else {
                return;
            };
            let Some(iteration) = &view.iteration else {
                return;
            };
            let mut source =
                crate::explorer::RepoExplorerState::new(Some(crate::explorer::RepoRef::new(
                    crate::explorer::RepoRefKind::Commit,
                    iteration.source_commit.clone(),
                )));
            source.apply_tree_page(
                "/",
                crate::explorer::RepoTreePage {
                    entries: vec![
                        explorer_entry("/src", true),
                        explorer_entry("/README.md", false),
                    ],
                    truncated: false,
                },
            );
            source.apply_tree_page(
                "/src",
                crate::explorer::RepoTreePage {
                    entries: vec![
                        explorer_entry("/src/Catalog.Api", true),
                        explorer_entry("/src/Unchanged.cs", false),
                    ],
                    truncated: false,
                },
            );
            source.apply_tree_page(
                "/src/Catalog.Api",
                crate::explorer::RepoTreePage {
                    entries: vec![explorer_entry("/src/Catalog.Api/Program.cs", false)],
                    truncated: false,
                },
            );
            source.expanded.insert("/src".into());
            source.expanded.insert("/src/Catalog.Api".into());
            source.selected = Some("/src/Unchanged.cs".into());
            source.apply_file_result(
                "/src/Unchanged.cs",
                Ok(crate::diff::FileContent::text(
                    "// Unchanged by this pull request\npublic static class Unchanged {}\n",
                )),
            );
            view.source = Some(source);
        });
    }

    #[test]
    fn diff_viewer_groups_changed_files_into_collapsible_folders() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        click(&mut runtime, "diff-files-toggle");
        assert!(runtime.find("diff-folder-/src").is_some());
        assert!(runtime.find("diff-folder-/docs").is_some());
        assert!(
            runtime
                .find("diff-file-/src/Catalog.Api/Program.cs")
                .is_some(),
            "the selected file's ancestors start expanded"
        );
        assert!(
            runtime
                .find("diff-file-/docs/gastro-migration.md")
                .is_none(),
            "collapsed folders hide their files"
        );

        click(&mut runtime, "diff-folder-/docs");
        assert!(
            runtime
                .find("diff-file-/docs/gastro-migration.md")
                .is_some(),
            "expanding a folder reveals its changed files"
        );
        click(&mut runtime, "diff-folder-/docs");
        assert!(
            runtime
                .find("diff-file-/docs/gastro-migration.md")
                .is_none(),
            "collapsing the folder hides them again"
        );

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.filter = rune::TextEdit::new("Handler001");
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime
                .find("diff-file-/src/Catalog.Modules/Gastro/Generated/Handler001.cs")
                .is_some(),
            "a matching file auto-expands the folders that contain it"
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    /// A whole-file source/base text whose lines 84–89 and 112–116 line up with the fixture's
    /// `catalog_diff`, so changed-line marks can be checked against real line numbers.
    fn program_whole_file_text(base: bool) -> String {
        let mut lines = (1..=120)
            .map(|line| format!("// line {line}"))
            .collect::<Vec<_>>();
        lines[83] = "builder.Services.AddCatalogModules();".into();
        lines[84] = "builder.Services.AddCatalogMessaging();".into();
        if base {
            lines[85] = "builder.Services.AddGastroLegacy();".into();
            lines[86] = "builder.Services.AddGastroApi();".into();
            lines[87] = "builder.Services.AddOutbox();".into();
            lines[88] = "var app = builder.Build();".into();
            lines[111] = "app.MapCatalogEndpoints();".into();
            lines[112] = "app.Run();".into();
        } else {
            lines[85] = "builder.Services.AddGastroModule();".into();
            lines[86] = "builder.Services.AddGastroConsumers();".into();
            lines[87] = "builder.Services.AddGastroHealthChecks();".into();
            lines[88] = "builder.Services.AddGastroOpenApi();".into();
            lines[89] = "builder.Services.AddOutbox();".into();
            lines[90] = "var app = builder.Build();".into();
            lines[113] = "app.MapCatalogEndpoints();".into();
            lines[114] = "app.MapGastroEndpoints();".into();
            lines[115] = "app.Run();".into();
        }
        lines.join("\n")
    }

    #[test]
    fn diff_viewer_whole_file_switches_source_and_base_without_network() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.state.backend = None;
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-content-file").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        click(&mut runtime, "diff-content-file");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.content_mode, crate::state::DiffContentMode::File);
        assert_eq!(view.file_side, crate::diff::FileSide::Source);
        assert!(
            runtime.find("diff-whole-file-text").is_some(),
            "the fixture's cached source side renders immediately"
        );
        let expected = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.content())
            .and_then(|content| content.text.as_deref())
            .expect("whole-file source text")
            .lines()
            .collect::<Vec<_>>()
            .join("\n");
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        let rect = runtime
            .presented("diff-whole-file-text")
            .expect("whole-file text box")
            .0;
        runtime.pointer_down(rect[0] + 60.0, rect[1] + 10.0);
        runtime.pointer_up(rect[0] + 60.0, rect[1] + 10.0);
        runtime.frame(1.0 / 60.0);
        runtime.key(command_key('a'));
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime
                .selection()
                .is_some_and(|selection| selection.texts().len() > 1),
            "whole-file lines form one selection group"
        );
        assert_eq!(
            copy_selection(&mut runtime, &clipboard),
            expected,
            "whole-file copy keeps source line breaks and excludes the gutter"
        );
        assert!(runtime.find("diff-side-base").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        click(&mut runtime, "diff-side-base");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.file_side, crate::diff::FileSide::Base);
        assert!(runtime.find("diff-whole-file-text").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        click(&mut runtime, "diff-content-diff");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.content_mode, crate::state::DiffContentMode::Diff);
        assert!(runtime.find("diff-lines").is_some());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_viewer_whole_file_split_shows_both_sides_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            runtime.state.backend = None;
            runtime.update(|s, _| {
                if let Some(view) = &mut s.diff_view {
                    view.file_contents.insert(
                        crate::diff::FileSide::Base,
                        Arc::new(crate::diff::FileContent::text(program_whole_file_text(
                            true,
                        ))),
                    );
                    view.file_contents.insert(
                        crate::diff::FileSide::Source,
                        Arc::new(crate::diff::FileContent::text(program_whole_file_text(
                            false,
                        ))),
                    );
                    view.file_content_loading = None;
                    view.file_content_queued = None;
                    view.file_content_error = None;
                }
            });
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "diff-content-file");
            click(&mut runtime, "diff-layout-split");

            let view = runtime.state.diff_view.as_ref().expect("diff open");
            assert!(view.whole_file_split(), "{size:?}");
            assert!(
                runtime.find("diff-whole-file-split-lines").is_some(),
                "{size:?} split whole file renders paired rows"
            );
            assert!(
                runtime.find("diff-whole-file-text").is_none(),
                "{size:?} the single-side whole-file text is replaced"
            );
            assert!(runtime.find("diff-side-base").is_none(), "{size:?}");
            assert!(runtime.find("diff-side-source").is_none(), "{size:?}");
            assert!(
                text_in_keyed_row(&runtime, "Base", "diff-whole-file-split-base-label"),
                "{size:?} Base label"
            );
            assert!(
                text_in_keyed_row(&runtime, "Source", "diff-whole-file-split-source-label"),
                "{size:?} Source label"
            );
            assert!(
                runtime.find("diff-whole-file-code-left-1").is_some(),
                "{size:?} Base whole file starts at line 1"
            );
            assert!(
                runtime.find("diff-whole-file-code-right-1").is_some(),
                "{size:?} Source whole file starts at line 1"
            );
            assert_eq!(
                element_text(&runtime, "diff-whole-file-split-base-summary").as_deref(),
                Some("120 lines · 2 removed"),
                "{size:?}"
            );
            assert_eq!(
                element_text(&runtime, "diff-whole-file-split-source-summary").as_deref(),
                Some("120 lines · 5 added"),
                "{size:?}"
            );

            for line in [86, 87] {
                let key = format!("diff-whole-file-split-base-changed-{line}");
                assert!(
                    runtime.find(&key).is_some(),
                    "{size:?} Base line {line} keeps its changed mark"
                );
                assert!(text_in_keyed_row(&runtime, "−", &key), "{size:?}");
                assert!(
                    text_in_keyed_row(&runtime, &line.to_string(), &key),
                    "{size:?} Base line {line} keeps its number"
                );
            }
            for line in [86, 87, 88, 89, 115] {
                let key = format!("diff-whole-file-split-source-changed-{line}");
                assert!(
                    runtime.find(&key).is_some(),
                    "{size:?} Source line {line} keeps its changed mark"
                );
                assert!(text_in_keyed_row(&runtime, "+", &key), "{size:?}");
                assert!(
                    text_in_keyed_row(&runtime, &line.to_string(), &key),
                    "{size:?} Source line {line} keeps its number"
                );
            }
            assert!(text_in_keyed_row(
                &runtime,
                "builder.Services.AddGastroLegacy();",
                "diff-whole-file-split-base-changed-86"
            ));
            assert!(text_in_keyed_row(
                &runtime,
                "builder.Services.AddGastroModule();",
                "diff-whole-file-split-source-changed-86"
            ));

            // A complete diff aligns real diff rows, not just equal line numbers: Base 88 is the
            // unchanged AddOutbox line opposite Source 90 after the two added Source lines.
            let base_88 = keyed_rect(&runtime, "diff-whole-file-code-left-88");
            let source_90 = keyed_rect(&runtime, "diff-whole-file-code-right-90");
            let source_88 = keyed_rect(&runtime, "diff-whole-file-code-right-88");
            assert!(
                (base_88[1] - source_90[1]).abs() < 1.5,
                "{size:?} rows align by diff: {base_88:?} vs {source_90:?}"
            );
            assert!(
                (base_88[1] - source_88[1]).abs() > 1.5,
                "{size:?} rows are not just equal line numbers"
            );

            let base_label = keyed_rect(&runtime, "diff-whole-file-split-base-label");
            let source_label = keyed_rect(&runtime, "diff-whole-file-split-source-label");
            assert!(
                base_label[0] + base_label[2] <= source_label[0] + 1.0,
                "{size:?} Base and Source are side by side: {base_label:?} vs {source_label:?}"
            );
            assert!(
                base_label[2] > 200.0 && source_label[2] > 200.0,
                "{size:?} both columns stay readable: {base_label:?} vs {source_label:?}"
            );

            assert!(runtime.find("diff-change-map").is_some(), "{size:?}");
            assert!(
                runtime.find("diff-change-map-added-0").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("diff-change-map-removed-0").is_some(),
                "{size:?}"
            );

            let base_comment = keyed_rect(&runtime, "diff-inline-9104");
            let source_comment = keyed_rect(&runtime, "diff-inline-9101");
            let center_x = |rect: [f32; 4]| rect[0] + rect[2] / 2.0;
            assert!(
                center_x(base_comment) >= base_label[0]
                    && center_x(base_comment) <= base_label[0] + base_label[2],
                "{size:?} the left-side thread stays in the Base column: {base_comment:?}"
            );
            assert!(
                base_comment[0] >= base_label[0] - 1.0
                    && base_comment[0] + base_comment[2] <= base_label[0] + base_label[2] + 1.0,
                "{size:?} the Base thread card fits its column: {base_comment:?} in {base_label:?}"
            );
            assert!(
                center_x(source_comment) >= source_label[0]
                    && center_x(source_comment) <= source_label[0] + source_label[2],
                "{size:?} the right-side thread stays in the Source column: {source_comment:?}"
            );
            assert!(
                source_comment[0] >= source_label[0] - 1.0
                    && source_comment[0] + source_comment[2]
                        <= source_label[0] + source_label[2] + 1.0,
                "{size:?} the Source thread card fits its column: {source_comment:?} in {source_label:?}"
            );

            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);
            runtime.update(|_, tx| tx.select_text("diff-whole-file-code-right-86", 0..5));
            runtime.frame(1.0 / 60.0);
            runtime.update(|_, tx| tx.select_all_text("diff-whole-file-split-lines"));
            runtime.frame(1.0 / 60.0);
            press(&mut runtime, command_key('c'));
            let copied = clipboard
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default();
            assert!(
                copied.contains("AddGastroModule"),
                "{size:?} split whole-file copy includes the focused Source: {copied:?}"
            );
            assert!(
                !copied.contains("AddGastroLegacy"),
                "{size:?} split whole-file copy excludes the Base pane: {copied:?}"
            );

            runtime.update(|_, tx| tx.select_text("diff-whole-file-code-left-4", 0..5));
            runtime.frame(1.0 / 60.0);
            press(&mut runtime, command_key('a'));
            press(&mut runtime, command_key('c'));
            let left = clipboard
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default();
            assert!(
                left.contains("AddGastroLegacy"),
                "{size:?} Base copy keeps its removed lines: {left:?}"
            );
            assert!(
                !left.contains("AddGastroModule"),
                "{size:?} Base copy stays out of the Source pane: {left:?}"
            );

            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} selecting and rendering start no work"
            );
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} rendering the split starts no work"
            );

            click(&mut runtime, "diff-layout-unified");
            assert!(
                runtime.find("diff-whole-file-text").is_some(),
                "{size:?} Unified restores the single whole-file view"
            );
            assert!(
                runtime.find("diff-whole-file-split-lines").is_none(),
                "{size:?}"
            );
            assert!(runtime.find("diff-side-base").is_some(), "{size:?}");
            assert!(runtime.find("diff-side-source").is_some(), "{size:?}");
            assert!(runtime.state.shared.drain().is_empty(), "{size:?}");
        }
    }

    #[test]
    fn diff_viewer_whole_file_split_loads_the_missing_side_once() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.state.backend = None;
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.file_contents.remove(&crate::diff::FileSide::Base);
                view.file_content_loading = None;
                view.file_content_queued = None;
                view.file_content_error = None;
            }
        });
        click(&mut runtime, "diff-content-file");
        click(&mut runtime, "diff-layout-split");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert!(
            view.file_content_error
                .as_ref()
                .is_some_and(|(side, _)| *side == crate::diff::FileSide::Base),
            "opening Split asks for the missing Base side through the normal loader"
        );
        assert!(view.file_content_loading.is_none());
        assert!(view.file_content_queued.is_none());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a missing backend is reported locally; render posts nothing"
        );

        // The worker's reply travels through the same message handler as a real bounded read.
        let key = view.key.clone();
        runtime.update(|s, _| {
            assert!(s.apply(crate::state::Msg::DiffFileContent {
                key,
                path: "src/Catalog.Api/Program.cs".into(),
                side: crate::diff::FileSide::Base,
                result: Ok(crate::diff::FileContent::text(program_whole_file_text(
                    true
                ))),
            }));
        });
        runtime.frame(1.0 / 60.0);
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert!(
            view.file_contents
                .contains_key(&crate::diff::FileSide::Base),
            "the poll path caches the replied side"
        );
        assert!(view.file_content_error.is_none());
        assert!(view.file_content_loading.is_none());
        assert!(
            runtime
                .find("diff-whole-file-split-base-changed-86")
                .is_some()
        );
        assert!(runtime.find("diff-whole-file-code-left-1").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        click(&mut runtime, "diff-layout-unified");
        click(&mut runtime, "diff-layout-split");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert!(view.file_content_loading.is_none());
        assert!(view.file_content_queued.is_none());
        assert!(view.file_content_error.is_none());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "reopening Split reuses both cached sides and never duplicates a read"
        );
    }

    #[test]
    fn diff_viewer_whole_file_marks_source_additions_without_moving_line_numbers() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.content_mode = crate::state::DiffContentMode::File;
                view.file_side = crate::diff::FileSide::Source;
                view.file_content_loading = None;
                view.file_content_error = None;
                view.file_contents.insert(
                    crate::diff::FileSide::Source,
                    Arc::new(crate::diff::FileContent::text(program_whole_file_text(
                        false,
                    ))),
                );
            }
        });
        runtime.frame(1.0 / 60.0);

        assert_eq!(
            element_text(&runtime, "diff-whole-file-changes").as_deref(),
            Some("5 changed lines")
        );
        for line in [86, 87, 88, 89, 115] {
            let key = format!("diff-whole-file-changed-{line}");
            assert!(runtime.find(&key).is_some(), "line {line} should be marked");
            assert!(
                text_in_keyed_row(&runtime, "+", &key),
                "line {line} carries the added marker"
            );
        }
        for line in [84, 85, 90, 91, 114, 116] {
            assert!(
                runtime
                    .find(&format!("diff-whole-file-changed-{line}"))
                    .is_none(),
                "unchanged line {line} must not be marked"
            );
        }

        let line_86 = runtime
            .presented("diff-whole-file-changed-86")
            .expect("line 86 row")
            .0;
        let line_87 = runtime
            .presented("diff-whole-file-changed-87")
            .expect("line 87 row")
            .0;
        assert!(line_86[1] < line_87[1], "marks follow file order");
        assert!(text_in_keyed_row(
            &runtime,
            "86",
            "diff-whole-file-changed-86"
        ));
        assert!(text_in_keyed_row(
            &runtime,
            "builder.Services.AddGastroModule();",
            "diff-whole-file-changed-86"
        ));

        assert!(
            runtime.find("diff-inline-9101").is_some(),
            "File mode renders line comments under their whole-file rows"
        );
        assert!(
            runtime.find("diff-whole-file-inline-row-86").is_some(),
            "the comment is anchored to its source line"
        );
        assert!(
            runtime.find("diff-comments").is_none(),
            "the diff has no bottom comments panel in File mode"
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_viewer_whole_file_marks_base_removals() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.content_mode = crate::state::DiffContentMode::File;
                view.file_side = crate::diff::FileSide::Base;
                view.file_content_loading = None;
                view.file_content_error = None;
                view.file_contents.insert(
                    crate::diff::FileSide::Base,
                    Arc::new(crate::diff::FileContent::text(program_whole_file_text(
                        true,
                    ))),
                );
            }
        });
        runtime.frame(1.0 / 60.0);

        assert_eq!(
            element_text(&runtime, "diff-whole-file-changes").as_deref(),
            Some("2 changed lines")
        );
        for line in [86, 87] {
            let key = format!("diff-whole-file-changed-{line}");
            assert!(runtime.find(&key).is_some(), "line {line} should be marked");
            assert!(
                text_in_keyed_row(&runtime, "−", &key),
                "line {line} carries the removed marker"
            );
        }
        assert!(
            runtime.find("diff-whole-file-changed-88").is_none(),
            "context lines are not removals"
        );
        assert!(text_in_keyed_row(
            &runtime,
            "builder.Services.AddGastroLegacy();",
            "diff-whole-file-changed-86"
        ));
        assert!(text_in_keyed_row(
            &runtime,
            "86",
            "diff-whole-file-changed-86"
        ));

        let line_86 = runtime
            .presented("diff-whole-file-changed-86")
            .expect("line 86 row")
            .0;
        let line_87 = runtime
            .presented("diff-whole-file-changed-87")
            .expect("line 87 row")
            .0;
        assert!(line_86[1] < line_87[1], "marks follow file order");
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_viewer_whole_file_never_guesses_marks_without_a_complete_diff() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.content_mode = crate::state::DiffContentMode::File;
                view.file_side = crate::diff::FileSide::Source;
                view.file_content_loading = None;
                view.file_content_error = None;
                view.file_contents.insert(
                    crate::diff::FileSide::Source,
                    Arc::new(crate::diff::FileContent::text(program_whole_file_text(
                        false,
                    ))),
                );
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-whole-file-changed-86").is_some());

        let full_diff = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.file.clone())
            .expect("fixture diff");

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.file = None;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-whole-file-text").is_some());
        assert!(runtime.find("diff-whole-file-changes").is_none());
        assert!(runtime.find("diff-whole-file-changed-86").is_none());

        let mut truncated = (*full_diff).clone();
        truncated.truncated = true;
        runtime.update(move |s, _| {
            if let Some(view) = &mut s.diff_view {
                view.file = Some(Arc::new(truncated));
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-whole-file-text").is_some());
        assert!(runtime.find("diff-whole-file-changes").is_none());
        assert!(runtime.find("diff-whole-file-changed-86").is_none());

        let mut mismatched = (*full_diff).clone();
        mismatched.path = "src/Catalog.Api/Other.cs".into();
        runtime.update(move |s, _| {
            if let Some(view) = &mut s.diff_view {
                view.file = Some(Arc::new(mismatched));
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-whole-file-text").is_some());
        assert!(runtime.find("diff-whole-file-changes").is_none());
        assert!(runtime.find("diff-whole-file-changed-86").is_none());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "marking never fetches anything"
        );
    }

    #[test]
    fn repository_source_browser_does_not_gain_diff_marks() {
        let runtime = render_sized(fixtures::repository_files, (1360.0, 860.0));
        assert!(runtime.find("repo-explorer-preview-text").is_some());
        assert!(runtime.find("diff-whole-file-changes").is_none());
        assert!(
            runtime.elements().iter().all(|element| element
                .key
                .as_deref()
                .is_none_or(|key| !key.starts_with("diff-whole-file-changed-"))),
            "the repository browser shares the source renderer without diff marks"
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_viewer_whole_file_defaults_to_the_base_side_for_deleted_files() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.state.backend = None;
        let deleted = "/src/Catalog.Modules/Gastro/Legacy/GastroLegacyClient.cs".to_string();
        let added = "/src/Catalog.Modules/Gastro/GastroModule.cs".to_string();
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.content_mode = crate::state::DiffContentMode::File;
                view.file_cache.insert(
                    deleted.clone(),
                    Arc::new(crate::diff::FileDiff {
                        path: "src/Catalog.Modules/Gastro/Legacy/GastroLegacyClient.cs".into(),
                        change_type: "delete".into(),
                        ..crate::diff::FileDiff::default()
                    }),
                );
            }
        });

        runtime.update(|s, _| s.select_diff_file(deleted.clone()));
        runtime.frame(1.0 / 60.0);
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.file_side, crate::diff::FileSide::Base);
        assert!(
            runtime.find("diff-side-source-unavailable").is_some(),
            "a deleted file has no source side"
        );
        assert!(runtime.find("diff-side-base").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a deleted selection must not start a network request without a backend"
        );

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.file_contents.insert(
                    crate::diff::FileSide::Base,
                    Arc::new(crate::diff::FileContent::text(
                        "public sealed class GastroLegacyClient { }\n",
                    )),
                );
                view.file_content_error = None;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-whole-file-text").is_some());

        runtime.update(|s, _| s.select_diff_file(added.clone()));
        runtime.frame(1.0 / 60.0);
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.file_side, crate::diff::FileSide::Source);
        assert!(
            runtime.find("diff-side-base-unavailable").is_some(),
            "an added file has no base side"
        );
        assert!(runtime.find("diff-side-source").is_some());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_viewer_whole_file_handles_binary_and_oversize_content() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.content_mode = crate::state::DiffContentMode::File;
                view.file_side = crate::diff::FileSide::Source;
                view.file_contents.insert(
                    crate::diff::FileSide::Source,
                    Arc::new(crate::diff::FileContent::binary()),
                );
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-whole-file-binary").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.file_contents.insert(
                    crate::diff::FileSide::Source,
                    Arc::new(crate::diff::FileContent::too_large(
                        "File has more than 8,000 lines and was not loaded.",
                    )),
                );
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-whole-file-too-large").is_some());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_viewer_whole_file_loading_state_starts_no_network() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.state.backend = None;
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.content_mode = crate::state::DiffContentMode::File;
                view.file_side = crate::diff::FileSide::Source;
                view.file_contents.clear();
                view.file_content_error = None;
                view.file_content_loading = Some(crate::diff::FileSide::Source);
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-whole-file-loading").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "rendering a pending whole-file read never starts another request"
        );
    }

    #[test]
    fn diff_viewer_tree_and_source_modes_fit_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            let compact = size.0 < 1180.0;
            let panel = runtime.presented("diff-workspace").expect("diff panel").0;
            assert!(panel[0] >= 0.0 && panel[1] >= 0.0);
            assert!(panel[0] + panel[2] <= size.0);
            assert!(panel[1] + panel[3] <= size.1);
            if compact {
                click(&mut runtime, "diff-files-toggle");
            }
            let list = runtime.presented("diff-file-list").expect("file list").0;
            let mode = runtime
                .presented("diff-browser-mode")
                .expect("browser mode control")
                .0;
            assert!(
                mode[0] >= list[0] && mode[0] + mode[2] <= list[0] + list[2],
                "{size:?} browser mode control stays inside the file list: {mode:?} in {list:?}"
            );
            let search = runtime
                .presented("diff-file-search")
                .expect("changed-file search")
                .0;
            assert!(
                mode[3] <= search[3],
                "{size:?} browser mode is no taller than the search row: {mode:?} vs {search:?}"
            );
            let viewed = runtime
                .presented("diff-files-viewed")
                .expect("viewed count")
                .0;
            let center_y = |rect: [f32; 4]| rect[1] + rect[3] * 0.5;
            assert!(
                (center_y(mode) - center_y(viewed)).abs() < 1.5,
                "{size:?} browser mode shares the title/count row: {mode:?} vs {viewed:?}"
            );
            for key in ["diff-list-changes", "diff-list-source"] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} lives in the file-list browser header at {size:?}"
                );
            }
            assert!(
                !text_in_keyed_row(&runtime, "Changes", "diff-list-changes")
                    && !text_in_keyed_row(&runtime, "Source", "diff-list-source"),
                "{size:?} Changes/Source stay compact icon-only segments"
            );
            if compact {
                assert!(
                    runtime.find("diff-files-close").is_some(),
                    "{size:?} Back to file stays visible beside the browser mode"
                );
            }
            assert!(runtime.find("diff-folder-/src").is_some(), "{size:?}");
            assert!(
                runtime
                    .find("diff-file-/src/Catalog.Api/Program.cs")
                    .is_some(),
                "{size:?}"
            );
            if compact {
                click(&mut runtime, "diff-files-close");
                assert!(runtime.find("diff-file-list").is_none());
                assert!(
                    runtime.find("diff-list-changes").is_none(),
                    "{size:?} the code pane does not duplicate the browser mode control"
                );
            }

            let header = runtime
                .presented("diff-file-header")
                .expect("file header")
                .0;
            let controls = runtime
                .presented("diff-view-controls")
                .expect("view controls")
                .0;
            for key in [
                "diff-content-diff",
                "diff-content-file",
                "diff-layout-unified",
                "diff-layout-split",
                "diff-ignore-whitespace",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} lives in the file-header view cluster at {size:?}"
                );
            }
            assert!(
                controls[0] >= header[0] && controls[0] + controls[2] <= header[0] + header[2],
                "{size:?} controls stay inside the header: {controls:?} in {header:?}"
            );
            assert!(
                header[0] + header[2] - (controls[0] + controls[2]) < 40.0,
                "{size:?} controls stay right-aligned"
            );
            let reload = runtime
                .presented("diff-file-reload")
                .expect("file reload")
                .0;
            if compact {
                assert!(
                    center_y(controls) > center_y(reload) + 10.0,
                    "{size:?} the action row sits below the path/navigation row: {controls:?} vs {reload:?}"
                );
                assert!(
                    (60.0..110.0).contains(&header[3]),
                    "{size:?} file header uses two rows at the compact size: {header:?}"
                );
            } else {
                assert!(
                    (center_y(controls) - center_y(reload)).abs() < 1.5,
                    "{size:?} file controls share the path/navigation row: {controls:?} vs {reload:?}"
                );
                assert!(
                    header[3] < 60.0,
                    "{size:?} the wide file header stays one row: {header:?}"
                );
            }
            if !compact {
                assert!(
                    mode[0] + mode[2] <= controls[0],
                    "{size:?} browser mode stays in the left pane, not the file-header cluster"
                );
            }

            click(&mut runtime, "diff-content-file");
            assert!(runtime.find("diff-whole-file-text").is_some(), "{size:?}");
            assert!(runtime.find("diff-side-base").is_some(), "{size:?}");
            assert!(
                runtime.find("diff-view-controls").is_some(),
                "{size:?} whole-file mode keeps the view controls"
            );

            install_diff_source_browser(&mut runtime);
            runtime.frame(1.0 / 60.0);
            if compact {
                click(&mut runtime, "diff-files-toggle");
            }
            click(&mut runtime, "diff-list-source");
            assert!(
                runtime.find("search").is_some(),
                "{size:?} Source keeps its topbar search"
            );
            assert!(
                runtime.find("diff-file-search").is_none(),
                "{size:?} the changed-file field is hidden in Source mode"
            );
            assert!(runtime.find("diff-source-refresh").is_some(), "{size:?}");
            assert!(
                runtime
                    .find("diff-source-changed-/src/Catalog.Api/Program.cs")
                    .is_some(),
                "{size:?}"
            );
            if compact {
                click(&mut runtime, "diff-files-close");
            }
            assert!(
                runtime.find("diff-source-preview-text").is_some(),
                "{size:?}"
            );
            assert!(
                runtime.find("diff-view-controls").is_some(),
                "{size:?} source preview keeps the view controls"
            );
            assert!(runtime.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn diff_viewer_source_mode_without_a_backend_reports_a_local_error() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.state.backend = None;
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-files-toggle");
        click(&mut runtime, "diff-list-source");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.list_mode, crate::state::DiffListMode::Source);
        let source = view.source.as_ref().expect("source browser state");
        assert!(source.reference.is_some());
        assert!(
            source
                .root()
                .and_then(|root| root.error.as_deref())
                .is_some(),
            "a missing backend is reported on the source tree"
        );
        assert!(runtime.find("diff-source-error").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "the failure path must not start a hidden network request"
        );
    }

    #[test]
    fn diff_source_auto_expansion_notice_renders_without_work() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        install_diff_source_browser(&mut runtime);
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.list_mode = crate::state::DiffListMode::Source;
                view.source_auto_expanded = 20;
                view.source_auto_stopped = true;
            }
        });
        runtime.frame(1.0 / 60.0);
        let before = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.source.as_ref())
            .map_or(0, |source| source.expanded.len());
        runtime.frame(1.0 / 60.0);
        let after = runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.source.as_ref())
            .map_or(0, |source| source.expanded.len());
        assert_eq!(before, after, "render never changes the tree expansion");
        assert!(runtime.find("diff-source-auto-expand-limit").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "render starts no directory or file read"
        );
    }

    #[test]
    fn diff_viewer_source_browser_highlights_changes_and_previews_read_only() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.state.backend = None;
        install_diff_source_browser(&mut runtime);
        runtime.frame(1.0 / 60.0);

        click(&mut runtime, "diff-files-toggle");
        click(&mut runtime, "diff-list-source");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(view.list_mode, crate::state::DiffListMode::Source);
        assert!(runtime.find("diff-source-refresh").is_some());
        assert!(
            runtime
                .find("diff-source-changed-/src/Catalog.Api/Program.cs")
                .is_some(),
            "changed files carry their A/M/D badge in the source tree"
        );
        assert!(
            runtime.find("diff-source-file-/src/Unchanged.cs").is_some(),
            "unchanged source files are browsable"
        );
        let fill = |key: &str| {
            runtime
                .elements()
                .into_iter()
                .rev()
                .find(|element| element.key.as_deref() == Some(key))
                .map(|element| element.fill)
                .unwrap_or_else(|| panic!("{key}"))
        };
        assert!(
            fill("diff-source-file-/src/Catalog.Api/Program.cs").a > 0.0,
            "changed source rows keep a tone tint"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "opening a loaded source tree must not fetch anything"
        );

        click(&mut runtime, "diff-source-file-/src/Unchanged.cs");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        let source = view.source.as_ref().expect("source browser");
        assert_eq!(source.selected.as_deref(), Some("/src/Unchanged.cs"));
        assert!(
            runtime.find("diff-source-preview-text").is_some(),
            "unchanged files preview their source at the PR commit"
        );
        let expected = view
            .source
            .as_ref()
            .and_then(|source| source.content("/src/Unchanged.cs"))
            .and_then(|content| content.text.as_deref())
            .expect("source preview text")
            .lines()
            .collect::<Vec<_>>()
            .join("\n");
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        press(&mut runtime, command_key('a'));
        assert_eq!(
            copy_selection(&mut runtime, &clipboard),
            expected,
            "the diff source preview copies source without line numbers"
        );
        assert!(runtime.state.shared.drain().is_empty());

        click(&mut runtime, "diff-files-toggle");
        click(&mut runtime, "diff-source-file-/src/Catalog.Api/Program.cs");
        let view = runtime.state.diff_view.as_ref().expect("diff open");
        assert_eq!(
            view.selected.as_deref(),
            Some("/src/Catalog.Api/Program.cs"),
            "a changed source row keeps the diff pane in sync"
        );
        assert!(runtime.find("diff-lines").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        click(&mut runtime, "diff-files-toggle");
        click(&mut runtime, "diff-source-folder-/src/Catalog.Api");
        assert!(
            !runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff open")
                .source
                .as_ref()
                .expect("source browser")
                .is_expanded("/src/Catalog.Api"),
            "folder rows collapse without fetching"
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_viewer_thread_fetch_failure_keeps_the_diff_usable() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1040.0, 680.0));
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                view.threads_loading = false;
                view.threads_error = Some("Azure DevOps returned HTTP 500".into());
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("diff-line-right-86").is_some());
        assert!(runtime.find("diff-inline-9101").is_some());
        assert!(runtime.find("diff-comments").is_none());
        assert!(runtime.find("diff-comment-reload").is_none());
    }

    #[test]
    fn settings_categories_switch_without_persisting_view_state() {
        let mut runtime = render_sized(fixtures::settings, (1040.0, 680.0));
        for category in ["general", "connections", "releases", "storage", "about"]
            .into_iter()
            .chain(cfg!(target_os = "macos").then_some("links"))
        {
            assert!(
                runtime.find(&format!("settings-cat-{category}")).is_some(),
                "missing settings category {category}"
            );
        }
        assert!(runtime.find("settings-cat-experimental").is_none());
        assert!(runtime.find("settings-cat-pull-requests").is_none());

        click(&mut runtime, "settings-cat-connections");
        assert_eq!(
            runtime.state.settings_category,
            state::SettingsCategory::Connections
        );
        assert!(runtime.find("rest-connection").is_some());
        click(&mut runtime, "settings-cat-releases");
        assert_eq!(
            runtime.state.settings_category,
            state::SettingsCategory::Releases
        );
        assert!(runtime.find("release-tracker-settings").is_some());
        click(&mut runtime, "settings-cat-storage");
        assert!(runtime.find("local-cache").is_some());
        click(&mut runtime, "settings-cat-about");
        assert!(runtime.find("about-version").is_some());
    }

    #[test]
    fn settings_theme_startup_and_unread_controls_save_immediately() {
        let mut runtime = render_sized(fixtures::settings, (1040.0, 680.0));
        assert_eq!(
            runtime.state.settings_category,
            state::SettingsCategory::General
        );
        for key in [
            "settings-theme-system",
            "settings-theme-light",
            "settings-theme-dark",
            "settings-startup-restore",
            "settings-startup-dashboard",
            "settings-unread-switch",
        ] {
            assert!(runtime.find(key).is_some(), "missing setting control {key}");
        }

        click(&mut runtime, "settings-theme-dark");
        assert_eq!(runtime.state.theme, state::ThemeChoice::Dark);
        assert_eq!(
            runtime.state.db.pref("theme").unwrap().as_deref(),
            Some("dark")
        );

        runtime.pointer_move(600.0, 420.0);
        runtime.wheel(600.0, 420.0, -420.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        click(&mut runtime, "settings-startup-dashboard");
        assert_eq!(
            runtime.state.startup_screen,
            state::StartupScreen::Dashboard
        );
        assert_eq!(
            runtime.state.db.pref("startup_screen").unwrap().as_deref(),
            Some("dashboard")
        );

        assert!(runtime.state.show_unread_markers);
        runtime.pointer_move(600.0, 420.0);
        runtime.wheel(600.0, 420.0, -360.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        click(&mut runtime, "settings-unread-switch");
        assert!(!runtime.state.show_unread_markers);
        assert_eq!(
            runtime
                .state
                .db
                .pref("show_unread_markers")
                .unwrap()
                .as_deref(),
            Some("0")
        );
    }

    #[test]
    fn settings_diff_defaults_render_and_save_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::settings, size);
            runtime.pointer_move(600.0, 480.0);
            runtime.wheel(600.0, 480.0, -800.0);
            for _ in 0..30 {
                runtime.frame(1.0 / 60.0);
            }
            for key in [
                "settings-diff-defaults",
                "settings-diff-content-diff",
                "settings-diff-content-file",
                "settings-diff-layout-unified",
                "settings-diff-layout-split",
                "settings-diff-ignore-whitespace",
                "settings-diff-auto-advance",
                "settings-diff-wrap",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "missing diff default control {key} at {size:?}"
                );
            }
        }

        let mut runtime = render_sized(fixtures::settings, (1360.0, 860.0));
        runtime.pointer_move(600.0, 480.0);
        runtime.wheel(600.0, 480.0, -800.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        click(&mut runtime, "settings-diff-content-file");
        assert_eq!(
            runtime.state.diff_defaults.content_mode,
            state::DiffContentMode::File
        );
        assert_eq!(
            runtime
                .state
                .db
                .pref("diff_content_mode")
                .unwrap()
                .as_deref(),
            Some("file")
        );

        click(&mut runtime, "settings-diff-layout-split");
        assert_eq!(
            runtime.state.diff_defaults.layout,
            state::DiffLayout::SideBySide
        );
        assert_eq!(
            runtime.state.db.pref("diff_layout").unwrap().as_deref(),
            Some("split")
        );

        click(&mut runtime, "settings-diff-ignore-whitespace");
        assert!(runtime.state.diff_defaults.ignore_whitespace);
        assert_eq!(
            runtime
                .state
                .db
                .pref("diff_ignore_whitespace")
                .unwrap()
                .as_deref(),
            Some("1")
        );

        assert!(runtime.state.diff_defaults.auto_advance);
        click(&mut runtime, "settings-diff-auto-advance");
        assert!(!runtime.state.diff_defaults.auto_advance);
        assert_eq!(
            runtime
                .state
                .db
                .pref("diff_auto_advance")
                .unwrap()
                .as_deref(),
            Some("0")
        );

        click(&mut runtime, "settings-diff-wrap");
        assert!(!runtime.state.diff_defaults.wrap);
        assert_eq!(
            runtime.state.db.pref("diff_wrap").unwrap().as_deref(),
            Some("0")
        );
        assert!(
            runtime.state.toast.is_none(),
            "Settings never shows the per-view hint"
        );
    }

    #[test]
    fn diff_toolbar_first_change_shows_the_settings_hint_once() {
        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        let before = runtime.state.diff_defaults;
        click(&mut runtime, "diff-content-file");
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .expect("diff view")
                .content_mode,
            state::DiffContentMode::File
        );
        assert_eq!(
            runtime.state.diff_defaults, before,
            "the diff toolbar never writes the saved defaults"
        );
        assert!(runtime.find("toast").is_some());
        assert!(has_text(
            &runtime,
            "Diff view changed for this view only. Set the default in Settings → General."
        ));
        assert_eq!(
            runtime
                .state
                .db
                .pref("diff_defaults_hint_seen")
                .unwrap()
                .as_deref(),
            Some("1")
        );

        runtime.update(|s, _| s.toast = None);
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "diff-layout-split");
        assert!(
            runtime.find("toast").is_none(),
            "the hint is shown only once per install"
        );
        assert_eq!(
            runtime.state.diff_defaults, before,
            "later toolbar changes still leave the defaults alone"
        );
    }

    #[test]
    fn settings_search_filters_categories_and_shows_a_clear_no_match() {
        let mut runtime = render_sized(fixtures::settings, (1040.0, 680.0));
        click(&mut runtime, "settings-search");
        type_text(&mut runtime, "release tracker");
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }

        assert!(runtime.find("settings-cat-releases").is_some());
        assert!(runtime.find("settings-cat-storage").is_none());
        assert!(runtime.find("settings-search-miss").is_some());
        assert!(runtime.find("settings-search-hit-releases").is_some());

        click(&mut runtime, "settings-search-hit-releases");
        assert_eq!(
            runtime.state.settings_category,
            state::SettingsCategory::Releases
        );
        assert!(runtime.find("release-tracker-settings").is_some());
        assert!(runtime.find("settings-search-miss").is_none());

        // Keep the selected category while the search filters it out. The category stays
        // selected and reachable, and the content explains the miss instead of switching away.
        runtime.update(|s, _| s.open_settings_category(state::SettingsCategory::General));
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.settings_category,
            state::SettingsCategory::General
        );
        assert!(runtime.find("settings-cat-general").is_some());
        assert!(
            runtime.find("settings-search-miss").is_some(),
            "the selected category stays selected but shows a no-match state"
        );

        click(&mut runtime, "settings-search-clear");
        assert!(runtime.state.settings_search.text.is_empty());
        assert!(runtime.find("settings-theme-dark").is_some());
        assert!(runtime.find("settings-search-miss").is_none());

        runtime.update(|s, _| s.settings_search = rune::TextEdit::new("no such setting"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("settings-search-miss").is_some());
        assert!(runtime.find("settings-search-none-nav").is_some());
        assert!(runtime.find("settings-search-hit-releases").is_none());

        runtime.update(|s, _| s.settings_search = rune::TextEdit::new("keychain"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("settings-cat-connections").is_some());
        assert!(runtime.find("settings-cat-about").is_some());
        assert!(
            runtime.find("settings-cat-releases").is_none(),
            "keyword search filters unrelated categories"
        );

        runtime.update(|s, _| s.settings_search = rune::TextEdit::new("text size"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("settings-cat-general").is_some());
        assert!(
            runtime.find("settings-cat-releases").is_none(),
            "the text-size control is findable under Appearance"
        );
    }

    #[test]
    fn settings_connections_and_releases_place_each_setting_once() {
        let mut runtime = render_sized(fixtures::settings_connections, (1360.0, 860.0));
        assert_eq!(
            runtime.state.settings_category,
            state::SettingsCategory::Connections
        );
        assert!(runtime.find("rest-connection").is_some());
        assert!(runtime.find("settings-recheck-connection").is_some());
        assert!(runtime.find("jira-connection").is_some());
        assert!(runtime.find("jira-save").is_some());
        assert!(has_text(&runtime, "Token: memory only"));
        assert!(
            has_text(
                &runtime,
                "Stored only in the OS keychain (macOS Keychain, Windows Credential Manager or Secret Service), never in SQLite. Leave blank to keep the saved token."
            ),
            "the Jira token field names its OS keychain placement"
        );
        assert!(runtime.find("release-tracker-settings").is_none());
        assert!(runtime.find("jira-platform-components").is_none());

        click(&mut runtime, "settings-cat-releases");
        assert!(runtime.find("release-tracker-settings").is_some());
        assert_eq!(
            runtime
                .elements()
                .iter()
                .filter(|element| element.key.as_deref() == Some("release-tracker-settings"))
                .count(),
            1,
            "ReleaseTracker must appear exactly once"
        );
        assert!(runtime.find("release-tracker-save").is_some());
        assert!(runtime.find("release-tracker-test").is_some());
        assert!(runtime.find("jira-platform-components").is_some());
        assert!(runtime.find("jira-components-save").is_some());
        assert!(
            runtime.find("jira-platform-components").is_some(),
            "Jira Platform components live under Releases"
        );

        for category in ["general", "storage", "about"]
            .into_iter()
            .chain(cfg!(target_os = "macos").then_some("links"))
        {
            click(&mut runtime, &format!("settings-cat-{category}"));
            assert!(
                runtime.find("release-tracker-settings").is_none(),
                "ReleaseTracker must not appear under {category}"
            );
            assert!(
                runtime.find("jira-platform-components").is_none(),
                "Jira Platform components must not appear under {category}"
            );
        }
    }

    #[test]
    fn settings_storage_and_about_hold_information_not_duplicate_controls() {
        let mut runtime = render_sized(fixtures::settings_storage, (1040.0, 680.0));
        assert!(runtime.find("local-cache").is_some());
        assert!(runtime.find("storage-policy").is_some());
        assert!(runtime.find("cache-policy").is_none());
        assert!(runtime.find("release-tracker-settings").is_none());

        click(&mut runtime, "settings-cat-about");
        assert!(runtime.find("about-version").is_some());
        assert!(runtime.find("about-diagnostics").is_some());
        assert!(runtime.find("rest-policy").is_none());
        assert!(!has_text(&runtime, "Read-only by default"));
        assert!(runtime.find("settings-open-shortcuts").is_some());
        assert!(runtime.find("release-tracker-settings").is_none());
        assert!(has_text(&runtime, "Memory only"));
        assert!(has_text(&runtime, "OS keychain · dev.devbridge.jira"));

        runtime.pointer_move(600.0, 380.0);
        runtime.wheel(600.0, 380.0, -420.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        click(&mut runtime, "settings-open-shortcuts");
        assert!(!runtime.state.settings_open);
        assert!(runtime.state.shortcuts_open);
        assert!(runtime.find("shortcuts-modal").is_some());
    }

    #[test]
    fn settings_render_starts_no_network_or_preference_writes() {
        for scene in [
            fixtures::settings,
            fixtures::settings_connections,
            fixtures::settings_releases,
            fixtures::settings_storage,
            fixtures::settings_about,
            fixtures::settings_links,
        ] {
            let mut runtime = render_sized(scene, (1040.0, 680.0));
            assert!(
                runtime.state.shared.drain().is_empty(),
                "rendering Settings must not post background work"
            );
            assert_eq!(runtime.state.sync.in_flight, 0);
            runtime.frame(1.0 / 60.0);
        }

        let runtime = render(fixtures::settings);
        for pref in [
            "theme",
            "startup_screen",
            "show_unread_markers",
            "diff_content_mode",
            "diff_layout",
            "diff_ignore_whitespace",
            "diff_defaults_hint_seen",
        ] {
            assert_eq!(
                runtime.state.db.pref(pref).unwrap(),
                None,
                "rendering Settings must not write {pref}"
            );
        }
    }

    #[test]
    fn update_modal_renders_fits_and_later_or_skip_dismiss_without_network() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_state(available_update_state("v9.0.0"), size);
            for key in [
                "update-modal",
                "update-download",
                "update-later",
                "update-skip",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "missing update control {key} at {size:?}"
                );
            }
            assert!(has_text(
                &runtime,
                "## DevBridge 9.0.0\n\n- Faster updates\n- Verified downloads"
            ));
            assert!(has_text(&runtime, "v9.0.0"));
            assert!(has_text(&runtime, "Update & restart"));
            let [x, y, w, h] = keyed_rect(&runtime, "update-modal");
            assert!(
                x >= 0.0 && y >= 0.0 && x + w <= size.0 + 0.5 && y + h <= size.1 + 0.5,
                "update modal must fit {size:?}: {x},{y} {w}x{h}"
            );
            for key in ["update-download", "update-later", "update-skip"] {
                let [_, cy, _, ch] = keyed_rect(&runtime, key);
                assert!(
                    cy >= y && cy + ch <= y + h,
                    "{key} must stay inside the update modal at {size:?}"
                );
            }

            click(&mut runtime, "update-later");
            assert!(!runtime.state.update.modal_open);
            assert_eq!(runtime.state.update.phase, state::UpdatePhase::Available);
            assert!(runtime.find("update-modal").is_none());
            assert!(
                runtime.state.shared.drain().is_empty(),
                "dismissing never starts background work"
            );
            assert_eq!(
                runtime.state.db.pref("update_skipped_version").unwrap(),
                None
            );

            let mut skip_runtime = render_state(available_update_state("v9.0.0"), size);
            click(&mut skip_runtime, "update-skip");
            assert!(!skip_runtime.state.update.modal_open);
            assert_eq!(
                skip_runtime.state.update.skipped_version.as_deref(),
                Some("9.0.0")
            );
            assert_eq!(
                skip_runtime
                    .state
                    .db
                    .pref("update_skipped_version")
                    .unwrap()
                    .as_deref(),
                Some("9.0.0")
            );
            assert!(skip_runtime.state.shared.drain().is_empty());

            let mut one_click = render_state(available_update_state("v9.0.0"), size);
            click(&mut one_click, "update-download");
            assert_eq!(one_click.state.update.phase, state::UpdatePhase::Error);
            assert!(
                !one_click.state.update.install_when_ready,
                "test downloads cannot leave a pending install behind"
            );
            assert!(one_click.state.update.installer.is_none());
            assert!(one_click.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn update_modal_escape_waits_out_a_download_and_ready_shows_install() {
        let mut downloading = available_update_state("v9.0.0");
        downloading.update.phase = state::UpdatePhase::Downloading;
        let mut runtime = render_state(downloading, (1040.0, 680.0));
        assert!(runtime.find("update-download").is_none());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(
            runtime.state.update.modal_open,
            "Escape must not dismiss a download in flight"
        );
        assert!(runtime.find("update-modal").is_some());

        let mut ready = available_update_state("v9.0.0");
        ready.update.phase = state::UpdatePhase::Ready;
        ready.update.staged = Some(updater::StagedUpdate {
            version: updater::Version::parse("9.0.0").expect("version"),
            target: updater::Target::MacOsArm64,
            staged_path: std::path::PathBuf::from("/tmp/DevBridge.app"),
            temp_dir: std::path::PathBuf::from("/tmp/devbridge-update-test"),
        });
        let mut ready = render_state(ready, (1040.0, 680.0));
        assert!(ready.find("update-install").is_some());
        assert!(ready.find("update-later").is_some());
        press(&mut ready, plain_key(rune::Key::Escape));
        assert!(!ready.state.update.modal_open);
        assert!(
            ready.state.update.staged.is_some(),
            "Later keeps the verified build staged"
        );
    }

    #[test]
    fn update_modal_error_offers_retry_and_close() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut state = available_update_state("v9.0.0");
            state.update.phase = state::UpdatePhase::Error;
            state.update.error = Some("The download checksum did not match.".into());
            let runtime = render_state(state, size);
            for key in [
                "update-modal",
                "update-retry",
                "update-close",
                "update-error",
            ] {
                assert!(runtime.find(key).is_some(), "missing {key} at {size:?}");
            }
            assert!(has_text(&runtime, "The download checksum did not match."));
            let [x, y, w, h] = keyed_rect(&runtime, "update-modal");
            assert!(
                x >= 0.0 && y >= 0.0 && x + w <= size.0 + 0.5 && y + h <= size.1 + 0.5,
                "error modal must fit {size:?}: {x},{y} {w}x{h}"
            );
            let [_, cy, _, ch] = keyed_rect(&runtime, "update-retry");
            assert!(
                cy >= y && cy + ch <= y + h,
                "Retry must stay inside the error modal at {size:?}"
            );
        }
    }

    #[test]
    fn about_updates_card_exposes_manual_check_and_auto_toggle() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::settings_about, size);
            for key in [
                "about-updates",
                "about-update-check",
                "about-update-toggle",
                "about-update-status",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "missing About update control {key} at {size:?}"
                );
            }
            assert!(has_text(&runtime, "Not checked yet."));

            click(&mut runtime, "about-update-toggle");
            assert!(!runtime.state.update.auto_check);
            assert_eq!(
                runtime
                    .state
                    .db
                    .pref("update_auto_check")
                    .unwrap()
                    .as_deref(),
                Some("0")
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "toggling automatic checks never starts a request"
            );
            assert_eq!(runtime.state.update.phase, state::UpdatePhase::Idle);
        }
    }

    #[test]
    fn settings_modal_fits_and_closes_with_escape_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::settings_connections, size);
            let [x, y, w, h] = keyed_rect(&runtime, "settings-modal");
            assert!(
                x >= 0.0 && y >= 0.0 && x + w <= size.0 + 0.5 && y + h <= size.1 + 0.5,
                "settings modal must fit {size:?}: {x},{y} {w}x{h}"
            );
            assert!(
                keyed_rect(&runtime, "settings-content")[2] > 280.0,
                "content must stay usable at {size:?}"
            );
            assert!(
                keyed_rect(&runtime, "settings-search")[2] > 120.0,
                "search must stay usable at {size:?}"
            );

            click(&mut runtime, "settings-cat-connections");
            click(&mut runtime, "settings-search");
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(
                !runtime.state.settings_open,
                "Escape closes Settings at {size:?}"
            );
            assert!(runtime.find("settings-modal").is_none());
        }
    }

    #[test]
    fn diff_viewer_is_available_without_a_settings_toggle() {
        let mut runtime = render_sized(fixtures::pull_requests, (1360.0, 860.0));
        assert!(runtime.find("pr-tab-diff").is_some());
        click(&mut runtime, "pr-tab-diff");
        assert_eq!(runtime.state.pr_tab, state::PrTab::Diff);
        assert!(runtime.state.diff_view.is_some());
        assert!(runtime.find("diff-file-search").is_some());

        let settings = render(fixtures::settings);
        assert!(settings.find("diff-viewer-switch").is_none());
        assert!(settings.find("settings-cat-experimental").is_none());
        assert!(settings.find("settings-cat-pull-requests").is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn links_settings_explain_finicky_before_installing() {
        let mut runtime = render_sized(fixtures::settings, (1040.0, 680.0));
        let (x, y) = runtime.find("settings-cat-links").expect("links category");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.settings_category,
            state::SettingsCategory::Links
        );

        let (x, y) = runtime.find("deep-links-switch").expect("links switch");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.deep_links.confirm);
        assert!(!runtime.state.deep_links.enabled);
        assert!(runtime.find("deep-links-confirm").is_some());
        assert!(runtime.find("deep-links-install").is_some());

        let (x, y) = runtime.find("deep-links-cancel").expect("cancel");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.deep_links.confirm);
        assert!(runtime.find("deep-links-confirm").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn windows_links_settings_offer_browser_tamer_and_scheme_setup() {
        let mut runtime = render_sized(fixtures::settings_links, (1040.0, 680.0));
        assert!(runtime.find("deep-links-status-scheme").is_some());
        assert!(runtime.find("deep-links-status-browser-tamer").is_some());
        assert!(runtime.find("deep-links-copy-command").is_some());
        assert!(runtime.find("deep-links-open-browser-tamer").is_some());
        assert!(runtime.find("deep-links-open-default-apps").is_some());

        runtime.update(|state, _| {
            if let Some(status) = &mut state.deep_links.status {
                status.browser_tamer = None;
                status.scheme_registered = false;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("deep-links-browser-tamer-missing").is_some());
        assert!(runtime.find("deep-links-install-browser-tamer").is_some());

        runtime.update(|state, _| state.begin_deep_link_setup());
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.deep_links.confirm);
        assert!(runtime.find("deep-links-confirm").is_some());
        assert!(runtime.find("deep-links-install").is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn links_settings_show_the_default_browser_warning_until_finicky_is_default() {
        let mut runtime = render(fixtures::settings_links_enabled);
        runtime.update(|state, _| {
            if let Some(status) = &mut state.deep_links.status {
                status.default_browser = Some("com.microsoft.edgemac".into());
                status.default_browser_name = "Microsoft Edge".into();
                status.finicky_default = false;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("deep-links-status-default").is_some());
        assert!(runtime.find("deep-links-default-warning").is_some());
        assert!(runtime.find("deep-links-open-finicky").is_some());

        let runtime = render(fixtures::settings_links_enabled);
        assert!(runtime.find("deep-links-default-warning").is_none());
        assert!(runtime.find("deep-links-disable").is_some());
    }

    #[test]
    fn deep_link_setup_messages_persist_the_user_choice() {
        let mut state = State::init();
        let status = crate::deep_links::DeepLinkStatus {
            supported: true,
            finicky_app: Some("/Applications/Finicky.app".into()),
            finicky_default: true,
            default_browser_name: "Finicky".into(),
            ..crate::deep_links::DeepLinkStatus::default()
        };
        assert!(state.apply(state::Msg::DeepLinkSetup(Ok(
            crate::deep_links::SetupOutcome::Ready {
                status,
                fallback_browser: Some("com.apple.Safari".into()),
            }
        ))));
        assert!(state.deep_links.enabled);
        assert_eq!(
            state.db.pref("deep_links_enabled").unwrap().as_deref(),
            Some("1")
        );
        assert_eq!(
            state
                .db
                .pref("deep_links_fallback_browser")
                .unwrap()
                .as_deref(),
            Some("com.apple.Safari")
        );

        let status = crate::deep_links::DeepLinkStatus {
            supported: true,
            finicky_app: Some("/Applications/Finicky.app".into()),
            config_state: crate::deep_links::ConfigState::UserOther,
            ..crate::deep_links::DeepLinkStatus::default()
        };
        assert!(state.apply(state::Msg::DeepLinkSetup(Ok(
            crate::deep_links::SetupOutcome::ManualConfig {
                status,
                snippet: "export default {}".into(),
                path: "/Users/alex/.finicky.js".into(),
            }
        ))));
        assert!(!state.deep_links.enabled);
        assert!(state.deep_links.snippet.is_some());
        assert_eq!(
            state.db.pref("deep_links_enabled").unwrap().as_deref(),
            Some("0")
        );
        assert!(state.deep_links.notice.as_ref().is_some_and(|(ok, _)| !*ok));
    }

    #[test]
    fn deep_link_disable_message_clears_busy_and_reports_success() {
        let mut state = State::init();
        state.deep_links.busy = true;
        assert!(state.apply(state::Msg::DeepLinkDisabled(Ok(()))));
        assert!(!state.deep_links.busy);
        assert!(state.deep_links.notice.as_ref().is_some_and(|(ok, _)| *ok));
    }

    #[test]
    fn pr_detail_actions_open_diff_and_reject_asks_first() {
        let runtime = render(fixtures::pull_requests);
        assert!(runtime.find("pr-view-changes").is_none());
        assert!(runtime.find("pr-approve").is_some());
        assert!(runtime.find("pr-action-menu").is_some());
        assert!(runtime.find("pr-reject").is_some());

        let mut runtime = render(fixtures::pull_requests);
        assert!(runtime.find("pr-view-changes").is_none());
        let pr = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");

        click(&mut runtime, "pr-tab-diff");
        assert!(runtime.state.diff_view_open());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(!runtime.state.diff_view_open());

        runtime.update(|s, _| s.request_reject(&pr));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("confirm-reject-pr").is_some());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.state.confirm_reject.is_none());
        assert!(
            !runtime
                .state
                .pr_vote_busy
                .as_deref()
                .is_some_and(|key| key == pr.key())
        );
    }

    #[test]
    fn pr_action_menu_lists_all_actions_and_opens_management_forms() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_actions_menu, size);
            runtime.state.backend = None;
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("pr-view-changes").is_none());
            assert!(runtime.find("pr-approve").is_some());
            assert!(runtime.find("pr-reject").is_some());
            for key in [
                "pr-vote-approve-suggestions",
                "pr-vote-wait",
                "pr-vote-reset",
                "pr-menu-force-complete",
                "pr-menu-auto-complete",
                "pr-menu-edit",
                "pr-menu-reviewers",
                "pr-menu-draft",
                "pr-menu-abandon",
            ] {
                assert!(runtime.find(key).is_some(), "{key} at {size:?}");
            }
            for key in [
                "pr-vote-approve",
                "pr-vote-reject",
                "pr-menu-complete",
                "pr-menu-cancel-auto-complete",
            ] {
                assert!(runtime.find(key).is_none(), "{key} stays out of the menu");
            }

            click(&mut runtime, "pr-menu-auto-complete");
            assert!(runtime.find("pr-action-modal").is_some(), "{size:?}");
            assert!(runtime.find("pr-auto-strategy-squash").is_some());
            assert!(runtime.find("pr-auto-delete-branch").is_some());
            click(&mut runtime, "pr-auto-strategy-squash");
            assert!(matches!(
                runtime.state.pr_action.as_ref().map(|action| &action.kind),
                Some(crate::state::PrActionKind::AutoComplete {
                    strategy: crate::model::MergeStrategy::Squash,
                    ..
                })
            ));
            click(&mut runtime, "pr-auto-delete-branch");
            assert!(matches!(
                runtime.state.pr_action.as_ref().map(|action| &action.kind),
                Some(crate::state::PrActionKind::AutoComplete {
                    delete_source_branch: true,
                    ..
                })
            ));
            runtime.update(|s, _| {
                if let Some(action) = s.pr_action.as_mut() {
                    action.busy = true;
                }
            });
            runtime.frame(1.0 / 60.0);
            assert!(disabled(&runtime, "pr-action-confirm"));
            assert!(disabled(&runtime, "pr-action-cancel"));
            runtime.update(|s, _| {
                if let Some(action) = s.pr_action.as_mut() {
                    action.busy = false;
                }
            });
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-action-confirm");
            assert!(runtime.find("pr-action-error").is_some());
            assert!(
                runtime
                    .state
                    .pr_action
                    .as_ref()
                    .is_some_and(|action| !action.busy)
            );
            click(&mut runtime, "pr-action-cancel");
            assert!(runtime.state.pr_action.is_none());

            click(&mut runtime, "pr-action-menu");
            click(&mut runtime, "pr-menu-edit");
            assert!(runtime.find("pr-edit-title").is_some(), "{size:?}");
            assert!(runtime.find("pr-edit-description").is_some(), "{size:?}");
            click(&mut runtime, "pr-action-cancel");

            click(&mut runtime, "pr-action-menu");
            click(&mut runtime, "pr-menu-reviewers");
            assert!(runtime.find("pr-reviewers-modal").is_some(), "{size:?}");
            assert!(runtime.find("pr-reviewer-search").is_some(), "{size:?}");
            assert!(runtime.find("pr-reviewers-current").is_some(), "{size:?}");
            runtime.update(|s, _| {
                if let Some(form) = &mut s.pr_reviewers_form {
                    form.query = rune::TextEdit::new("alex@contoso.com");
                }
            });
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-reviewer-search-button");
            assert!(runtime.find("pr-reviewers-lookup-error").is_some());
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(runtime.state.pr_reviewers_form.is_none());

            click(&mut runtime, "pr-action-menu");
            click(&mut runtime, "pr-menu-draft");
            assert!(runtime.find("pr-draft-warning").is_some(), "{size:?}");
            click(&mut runtime, "pr-action-cancel");

            click(&mut runtime, "pr-action-menu");
            click(&mut runtime, "pr-menu-abandon");
            assert!(runtime.find("pr-abandon-warning").is_some(), "{size:?}");
            click(&mut runtime, "pr-action-cancel");

            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot.prs_open.iter_mut() {
                        if pr.id == 31915 {
                            for reviewer in &mut pr.reviewers {
                                if reviewer
                                    .unique_name
                                    .eq_ignore_ascii_case("alex@contoso.com")
                                {
                                    reviewer.vote = 10;
                                }
                            }
                        }
                    }
                }
                if let Some(detail) = &mut s.pr_detail {
                    for policy in &mut detail.policies {
                        policy.status = "approved".into();
                    }
                }
            });
            settle(&mut runtime);
            click(&mut runtime, "pr-complete");
            assert!(runtime.find("merge-pr-modal").is_some(), "{size:?}");
            click(&mut runtime, "merge-cancel");

            assert!(runtime.state.shared.drain().is_empty());
        }
    }

    #[test]
    fn force_complete_menu_requires_policy_only_blockers() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_actions_menu, size);
            runtime.state.backend = None;
            assert!(runtime.find("pr-menu-force-complete").is_some(), "{size:?}");

            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot.prs_open.iter_mut() {
                        if pr.id == 31915 {
                            pr.draft = true;
                        }
                    }
                }
                if let Some(pr) = s.selected_pr_ref().cloned() {
                    s.pr_action_menu = Some(pr);
                }
            });
            settle(&mut runtime);
            assert!(
                runtime.find("pr-menu-force-complete").is_none(),
                "{size:?} drafts are not force-completable"
            );

            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot.prs_open.iter_mut() {
                        if pr.id == 31915 {
                            pr.draft = false;
                            pr.merge_status = "conflicts".into();
                        }
                    }
                }
                if let Some(pr) = s.selected_pr_ref().cloned() {
                    s.pr_action_menu = Some(pr);
                }
            });
            settle(&mut runtime);
            assert!(
                runtime.find("pr-menu-force-complete").is_none(),
                "{size:?} merge conflicts are not force-completable"
            );

            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot.prs_open.iter_mut() {
                        if pr.id == 31915 {
                            pr.merge_status = "succeeded".into();
                            pr.last_merge_source_commit.clear();
                        }
                    }
                }
                if let Some(pr) = s.selected_pr_ref().cloned() {
                    s.pr_action_menu = Some(pr);
                }
            });
            settle(&mut runtime);
            assert!(
                runtime.find("pr-menu-force-complete").is_none(),
                "{size:?} a missing source commit is not force-completable"
            );

            runtime.update(|s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot.prs_open.iter_mut() {
                        if pr.id == 31915 {
                            pr.last_merge_source_commit =
                                "213612f86b2919e08b3ea598b83ee16e321b6263".into();
                        }
                    }
                }
                if let Some(detail) = &mut s.pr_detail {
                    for policy in &mut detail.policies {
                        policy.status = "approved".into();
                    }
                }
                if let Some(pr) = s.selected_pr_ref().cloned() {
                    s.pr_action_menu = Some(pr);
                }
            });
            settle(&mut runtime);
            assert!(
                runtime.find("pr-menu-force-complete").is_none(),
                "{size:?} passing policies do not need a bypass"
            );
        }
    }

    #[test]
    fn pr_action_menu_hides_inapplicable_vote_and_auto_complete_actions() {
        let set_pr = |runtime: &mut Runtime<State>,
                      status: &'static str,
                      draft: bool,
                      merge: &'static str| {
            runtime.update(move |s, _| {
                for snapshot in s.snapshots.values_mut() {
                    for pr in snapshot
                        .prs_open
                        .iter_mut()
                        .chain(snapshot.prs_merged.iter_mut())
                    {
                        if pr.id == 31915 {
                            pr.status = status.into();
                            pr.draft = draft;
                            pr.merge_status = merge.into();
                        }
                    }
                }
                if let Some(pr) = s.selected_pr_ref().cloned() {
                    s.pr_action_menu = Some(pr);
                }
            });
            settle(runtime);
        };
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_actions_menu, size);
            runtime.state.backend = None;
            for key in [
                "pr-vote-approve-suggestions",
                "pr-vote-wait",
                "pr-vote-reset",
                "pr-menu-auto-complete",
                "pr-menu-edit",
                "pr-menu-reviewers",
                "pr-menu-draft",
                "pr-menu-abandon",
            ] {
                assert!(runtime.find(key).is_some(), "{key} at {size:?}");
            }

            set_pr(&mut runtime, "active", false, "conflicts");
            for key in [
                "pr-vote-approve-suggestions",
                "pr-vote-wait",
                "pr-vote-reset",
                "pr-menu-edit",
                "pr-menu-reviewers",
                "pr-menu-draft",
                "pr-menu-abandon",
            ] {
                assert!(runtime.find(key).is_some(), "{key} at {size:?} conflicts");
            }
            assert!(
                runtime.find("pr-menu-auto-complete").is_none(),
                "{size:?}: conflicts block auto-complete"
            );

            set_pr(&mut runtime, "active", true, "succeeded");
            for key in [
                "pr-vote-approve-suggestions",
                "pr-vote-wait",
                "pr-vote-reset",
            ] {
                assert!(
                    runtime.find(key).is_none(),
                    "{key} at {size:?} draft: drafts cannot be voted on"
                );
            }
            assert!(
                runtime.find("pr-menu-auto-complete").is_none(),
                "{size:?}: drafts cannot be set to auto-complete"
            );
            for key in [
                "pr-menu-edit",
                "pr-menu-reviewers",
                "pr-menu-draft",
                "pr-menu-abandon",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} at {size:?} draft stays manageable"
                );
            }

            set_pr(&mut runtime, "completed", false, "succeeded");
            for key in [
                "pr-vote-approve-suggestions",
                "pr-vote-wait",
                "pr-vote-reset",
                "pr-menu-auto-complete",
                "pr-menu-force-complete",
            ] {
                assert!(
                    runtime.find(key).is_none(),
                    "{key} at {size:?}: completed PRs cannot vote or complete"
                );
            }
            for key in [
                "pr-menu-edit",
                "pr-menu-reviewers",
                "pr-menu-draft",
                "pr-menu-abandon",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} at {size:?}: unrelated management actions stay listed"
                );
            }
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?}: the menu renders from state only"
            );
        }
    }

    #[test]
    fn force_complete_confirmation_sends_explicit_bypass_or_stays_open() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            runtime.state.backend = None;
            click(&mut runtime, "pr-action-menu");
            click(&mut runtime, "pr-menu-force-complete");
            settle(&mut runtime);

            let form = runtime.state.merge_form.as_ref().expect("force form");
            assert!(form.bypass_policy, "{size:?}");
            assert_eq!(form.bypass_reason.text, "", "{size:?}");
            assert!(runtime.find("merge-force-warning").is_some(), "{size:?}");
            assert!(runtime.find("merge-bypass-reason").is_some(), "{size:?}");
            assert!(runtime.find("merge-strategy-squash").is_some(), "{size:?}");
            assert!(runtime.find("merge-delete-branch").is_some(), "{size:?}");
            assert!(runtime.find("merge-confirm").is_some(), "{size:?}");

            click(&mut runtime, "merge-strategy-squash");
            click(&mut runtime, "merge-delete-branch");
            runtime.update(|s, _| {
                if let Some(form) = &mut s.merge_form {
                    form.bypass_reason = rune::TextEdit::new("release owner approved the bypass");
                }
            });
            settle(&mut runtime);
            let form = runtime.state.merge_form.as_ref().expect("force form");
            assert_eq!(form.strategy, crate::model::MergeStrategy::Squash);
            assert!(form.delete_source_branch);

            click(&mut runtime, "merge-confirm");
            settle(&mut runtime);
            let form = runtime.state.merge_form.as_ref().expect("form stays open");
            assert!(!form.busy);
            assert!(form.bypass_policy);
            assert_eq!(
                form.error.as_deref(),
                Some("No Azure DevOps provider is available.")
            );
            assert!(runtime.find("merge-error").is_some(), "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "a missing backend starts no request"
            );

            click(&mut runtime, "merge-cancel");
            assert!(runtime.state.merge_form.is_none(), "{size:?}");
            assert!(runtime.find("merge-pr-modal").is_none(), "{size:?}");
        }
    }

    #[test]
    fn force_complete_busy_and_permission_errors_keep_the_confirmation() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            let pr = runtime
                .state
                .selected_pr_ref()
                .cloned()
                .expect("fixture PR");
            runtime.update(|state, _| {
                state.merge_form = Some(state::MergeForm {
                    pr: pr.clone(),
                    strategy: crate::model::MergeStrategy::Squash,
                    delete_source_branch: true,
                    bypass_policy: true,
                    bypass_reason: rune::TextEdit::new("release owner approved the bypass"),
                    busy: true,
                    error: None,
                });
            });
            settle(&mut runtime);
            assert!(runtime.find("merge-force-warning").is_some(), "{size:?}");
            assert!(disabled(&runtime, "merge-confirm"), "{size:?}");
            assert!(has_text(&runtime, "Completing…"), "{size:?}");

            runtime.update(|state, _| {
                state.apply(state::Msg::PrCompleted {
                    key: pr.key(),
                    org_url: pr.org_url.clone(),
                    project: pr.project.clone(),
                    result: Err("You do not have permission to bypass policies.".into()),
                });
            });
            settle(&mut runtime);
            let form = runtime.state.merge_form.as_ref().expect("form stays open");
            assert!(!form.busy);
            assert!(form.bypass_policy);
            assert_eq!(
                form.error.as_deref(),
                Some("You do not have permission to bypass policies."),
                "{size:?}"
            );
            assert!(runtime.find("merge-error").is_some(), "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "the rejected completion does not retry or fall back at {size:?}"
            );
        }
    }

    #[test]
    fn pr_action_menu_votes_and_cancel_auto_complete_are_explicit() {
        let mut runtime = render_sized(fixtures::pr_actions_menu, (1040.0, 680.0));
        runtime.state.backend = None;
        runtime.update(|s, _| {
            for snapshot in s.snapshots.values_mut() {
                for pr in snapshot
                    .prs_open
                    .iter_mut()
                    .chain(snapshot.prs_merged.iter_mut())
                {
                    if pr.id == 31915 {
                        pr.auto_complete = Some(crate::model::PrAutoComplete {
                            set_by: "Alex Morgan".into(),
                            merge_strategy: "squash".into(),
                            delete_source_branch: true,
                        });
                        for reviewer in &mut pr.reviewers {
                            if reviewer
                                .unique_name
                                .eq_ignore_ascii_case("alex@contoso.com")
                            {
                                reviewer.vote = 5;
                            }
                        }
                    }
                }
            }
            if let Some(pr) = s.selected_pr_ref().cloned() {
                s.pr_action_menu = Some(pr);
            }
        });
        runtime.frame(1.0 / 60.0);

        assert!(runtime.find("pr-cancel-auto-complete").is_some());
        assert!(
            runtime.find("pr-menu-cancel-auto-complete").is_none(),
            "auto-complete cancellation lives in the header, not the overflow menu"
        );
        assert!(!disabled(&runtime, "pr-vote-reset"));
        click(&mut runtime, "pr-vote-reset");
        assert!(runtime.state.pr_action_menu.is_none());
        assert!(
            runtime
                .state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.error && toast.text.contains("No Azure DevOps provider"))
        );
        assert!(runtime.state.pr_vote_busy.is_none());

        click(&mut runtime, "pr-action-menu");
        click(&mut runtime, "pr-vote-wait");
        assert!(runtime.state.pr_action_menu.is_none());
        assert!(
            runtime
                .state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.error)
        );
        settle(&mut runtime);

        click(&mut runtime, "pr-reject");
        assert!(runtime.find("confirm-reject-pr").is_some());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.state.confirm_reject.is_none());

        click(&mut runtime, "pr-cancel-auto-complete");
        assert!(runtime.find("pr-cancel-auto-warning").is_some());
        click(&mut runtime, "pr-action-confirm");
        assert!(runtime.find("pr-action-error").is_some());
        click(&mut runtime, "pr-action-cancel");
        assert!(runtime.state.pr_action.is_none());

        runtime.update(|s, _| {
            for snapshot in s.snapshots.values_mut() {
                for pr in snapshot
                    .prs_open
                    .iter_mut()
                    .chain(snapshot.prs_merged.iter_mut())
                {
                    if pr.id == 31915 {
                        pr.draft = true;
                    }
                }
            }
            if let Some(pr) = s.selected_pr_ref().cloned() {
                s.pr_action_menu = Some(pr);
            }
        });
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-menu-draft");
        assert!(matches!(
            runtime.state.pr_action.as_ref().map(|action| &action.kind),
            Some(crate::state::PrActionKind::SetDraft { draft: false })
        ));
        click(&mut runtime, "pr-action-cancel");
    }

    #[test]
    fn reviewer_modal_add_and_remove_require_explicit_actions() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_actions_menu, size);
            runtime.state.backend = None;
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-menu-reviewers");
            assert!(runtime.find("pr-reviewers-modal").is_some(), "{size:?}");

            runtime.update(|s, _| {
                if let Some(form) = &mut s.pr_reviewers_form {
                    form.results = vec![crate::model::IdentityRef {
                        id: "identity-new".into(),
                        display_name: "New Reviewer".into(),
                        unique_name: "new@contoso.com".into(),
                    }];
                    form.lookup_error = None;
                }
            });
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-reviewer-add-identity-new");
            assert!(runtime.find("pr-reviewers-error").is_some(), "{size:?}");
            assert!(
                runtime
                    .state
                    .pr_reviewers_form
                    .as_ref()
                    .is_some_and(|form| form.action_busy.is_none())
            );

            runtime.update(|s, _| {
                if let Some(form) = &mut s.pr_reviewers_form {
                    form.action_error = None;
                }
            });
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-reviewer-remove-alex@contoso.com");
            assert!(
                runtime.find("pr-reviewer-remove-confirm").is_some(),
                "{size:?}"
            );
            click(&mut runtime, "pr-reviewer-remove-cancel");
            assert!(
                runtime
                    .state
                    .pr_reviewers_form
                    .as_ref()
                    .is_some_and(|form| form.pending_remove.is_none())
            );

            click(&mut runtime, "pr-reviewer-remove-alex@contoso.com");
            click(&mut runtime, "pr-reviewer-remove-yes");
            assert!(runtime.find("pr-reviewers-error").is_some(), "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "failed reviewer actions start no network"
            );
            click(&mut runtime, "pr-reviewers-close");
            assert!(runtime.state.pr_reviewers_form.is_none());
        }
    }

    #[test]
    fn repository_pr_workspace_also_shows_the_pr_actions() {
        let mut runtime = render(fixtures::repository_prs_detail);
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(runtime.find("pr-view-changes").is_none());
        assert!(runtime.find("pr-approve").is_some());
        assert!(runtime.find("pr-action-menu").is_some());
        assert!(runtime.find("pr-reject").is_some());

        click(&mut runtime, "pr-tab-diff");
        assert!(runtime.state.diff_view_open());
        assert_eq!(
            element_text(&runtime, "topbar-title").as_deref(),
            Some("Catalog")
        );
        assert!(
            runtime
                .elements()
                .iter()
                .any(|element| element.text.as_deref() == Some("Code")),
            "a repository diff keeps the Code breadcrumb"
        );
        click(&mut runtime, "pr-tab-overview");
        assert!(!runtime.state.diff_view_open());
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(runtime.find("pr-detail").is_some());
    }

    #[test]
    fn vote_actions_accept_all_ado_values_and_refuse_invalid_or_duplicate_votes() {
        let mut state = State::init();
        fixtures::pull_requests(&mut state);
        state.backend = None;
        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");

        state.toast = None;
        state.vote_pr(&pr, 1);
        assert!(state.pr_vote_busy.is_none());
        let toast = state.toast.as_ref().expect("invalid vote toast");
        assert!(toast.error);
        assert!(
            toast.text.contains("not an Azure DevOps pull-request vote"),
            "unexpected invalid-vote message: {}",
            toast.text
        );

        for vote in [10, 5, -5, -10, 0] {
            let mut candidate = pr.clone();
            for reviewer in &mut candidate.reviewers {
                if reviewer
                    .unique_name
                    .eq_ignore_ascii_case("alex@contoso.com")
                {
                    reviewer.vote = if vote == 0 { 5 } else { 0 };
                }
            }
            state.toast = None;
            state.vote_pr(&candidate, vote);
            assert!(state.pr_vote_busy.is_none());
            let toast = state.toast.as_ref().expect("missing provider toast");
            assert!(toast.error, "vote {vote} should reach the provider check");
            assert!(
                toast.text.contains("No Azure DevOps provider"),
                "vote {vote} was rejected before the provider check: {}",
                toast.text
            );
        }

        for snapshot in state.snapshots.values_mut() {
            for candidate in snapshot
                .prs_open
                .iter_mut()
                .chain(snapshot.prs_merged.iter_mut())
                .filter(|candidate| candidate.id == pr.id)
            {
                for reviewer in &mut candidate.reviewers {
                    if reviewer
                        .unique_name
                        .eq_ignore_ascii_case("alex@contoso.com")
                    {
                        reviewer.vote = 5;
                    }
                }
            }
        }
        let pr = state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.id == 31915)
            .cloned()
            .expect("fixture PR");
        state.toast = None;
        state.vote_pr(&pr, 5);
        assert!(state.pr_vote_busy.is_none());
        let toast = state.toast.as_ref().expect("duplicate vote toast");
        assert!(!toast.error);
        assert!(toast.text.contains("already set"));
    }

    #[test]
    fn azure_cli_auth_is_all_that_is_required() {
        let mut state = State::init();
        state.env.installed = true;
        state.env.logged_in = true;
        assert!(
            state.ready(),
            "REST only needs `az` and a signed-in session"
        );
    }

    #[test]
    fn jira_is_opt_in_and_persisted() {
        let mut state = State::init();
        assert!(!state.jira.enabled);
        state.set_jira_enabled(true);
        assert!(state.jira.enabled);
        assert_eq!(state.db.pref("jira_enabled").unwrap().as_deref(), Some("1"));
        state.set_jira_enabled(false);
        assert_eq!(state.db.pref("jira_enabled").unwrap().as_deref(), Some("0"));
    }

    #[test]
    fn jira_card_collapses() {
        let mut runtime = render(fixtures::jira_prs);
        assert!(runtime.find("jira-issue-PROJ-41851").is_some());
        // The unread summary and description can place the bottom of the detail pane below the
        // fold, so scroll far enough to bring the Jira card toggle into view. Stop short of the
        // topbar so the toggle stays a visible click target.
        runtime.pointer_move(1000.0, 700.0);
        runtime.wheel(1000.0, 700.0, -620.0);
        for _ in 0..20 {
            runtime.frame(1.0 / 60.0);
        }
        let (x, y) = runtime.find("jira-detail-toggle").expect("Jira toggle");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.jira_detail_open);
        assert!(runtime.find("jira-detail").is_some());
        assert!(runtime.find("jira-issue-PROJ-41851").is_none());
    }

    #[test]
    fn jira_link_search_collapses_to_a_header_action() {
        let mut runtime = render_sized(fixtures::jira_prs, (1360.0, 860.0));
        click(&mut runtime, "jira-link-close");
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("jira-link-search").is_none());
        assert!(runtime.find("jira-link-open").is_some());
        assert!(
            runtime.find("jira-issue-PROJ-41851").is_some(),
            "the linked issue stays visible when the search closes"
        );

        click(&mut runtime, "jira-link-open");
        for _ in 0..3 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(runtime.find("jira-link-search").is_some());
        assert!(runtime.find("jira-link-close").is_some());
    }

    #[test]
    fn cached_detail_data_renders_immediately() {
        let mut s = State::init();
        fixtures::pull_requests(&mut s);
        let selected = s.selected_pr.clone().expect("fixture PR");
        let pr = s
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.prs_open.iter())
            .find(|pr| pr.key() == selected)
            .cloned()
            .expect("PR in snapshot");
        let payload = serde_json::json!({
            "fetched_at": crate::model::now_iso(),
            "policies": [{
                "name": "Cached check",
                "kind": "Build",
                "status": "approved",
                "blocking": true,
                "detail": ""
            }]
        });
        s.db.cache_put(
            &format!("policies|{}|{}|{}", pr.org_url, pr.project, pr.id),
            &payload.to_string(),
        )
        .unwrap();
        s.pr_detail = None;
        s.select_pr(&pr);
        let detail = s.pr_detail.as_ref().expect("detail");
        assert!(!detail.loading);
        assert_eq!(detail.policies.len(), 1);
        assert_eq!(detail.policies[0].name, "Cached check");

        fixtures::repositories(&mut s);
        let selected = s.selected_repo.clone().expect("fixture repo");
        let repo = s
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| repo.key() == selected)
            .cloned()
            .expect("repo in snapshot");
        let payload = serde_json::json!({
            "fetched_at": crate::model::now_iso(),
            "tags": [{"name": "v9.9.9", "commit": "abcdefgh"}]
        });
        s.db.cache_put(
            &format!("repo-tags|{}|{}|{}", repo.org_url, repo.project, repo.id),
            &payload.to_string(),
        )
        .unwrap();
        s.repo_tags.clear();
        s.select_repo(&repo);
        let tags = s.repo_tags.get(&repo.key()).expect("tag state");
        assert!(!tags.loading);
        assert_eq!(tags.tags.len(), 1);
        assert_eq!(tags.tags[0].name, "v9.9.9");
    }

    #[test]
    fn repository_pull_requests_open_in_repo_context() {
        let mut runtime = render(fixtures::repository_files);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);

        click(&mut runtime, "repo-mode-prs");
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(runtime.state.selected_pr.is_none());
        assert!(runtime.find("repo-pr-list").is_some());

        let (x, y) = runtime
            .find("repo-open-pr-31915")
            .expect("repo queue open PR");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.selected_pr.is_some());
        assert!(runtime.find("pr-detail").is_some());
        assert!(
            runtime.find("repo-detail-tabs").is_none(),
            "the removed tab row stays gone while a PR is open"
        );
        assert!(
            runtime.find("repo-pr-back-to-list").is_none()
                && runtime.find("repo-pr-queue-toggle").is_none(),
            "the topbar keeps no PR queue controls"
        );
        assert!(
            runtime.find("repo-pr-list").is_some(),
            "the wide PR detail shows the queue beside the PR"
        );
        assert!(
            runtime.find("pr-browse-files").is_none(),
            "the folder shortcut is no longer repeated in the PR header"
        );

        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.state.selected_pr.is_none());
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(runtime.find("repo-pr-list").is_some());

        click(&mut runtime, "repo-mode-files");
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert!(runtime.find("repo-explorer").is_some());
        assert!(
            runtime.find("repo-mode-switch").is_some(),
            "the Files mode keeps the topbar switch"
        );

        click(&mut runtime, "repo-actions-menu-toggle");
        settle(&mut runtime);
        click(&mut runtime, "repo-menu-back");
        settle(&mut runtime);
        assert!(runtime.state.selected_repo.is_none());
    }

    #[test]
    fn repository_topbar_mode_switch_is_compact_and_removes_the_tab_row() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let compact = size.0 <= 1040.0;
            let mut runtime = render_sized(fixtures::repository_files, size);
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            assert!(runtime.find("repo-explorer").is_some());
            assert!(runtime.find("repo-explorer-ref-toggle").is_some());
            assert!(runtime.find("repo-explorer-search").is_some());
            assert!(
                runtime.find("repo-detail-tabs").is_none(),
                "the old repository tab row is gone at {size:?}"
            );

            let topbar = keyed_rect(&runtime, "topbar");
            let switch = keyed_rect(&runtime, "repo-mode-switch");
            let topbar_center = topbar[0] + topbar[2] / 2.0;
            let switch_center = switch[0] + switch[2] / 2.0;
            assert!(
                (switch_center - topbar_center).abs() <= 1.0,
                "the repository mode switch is centred at {size:?}: {switch_center} vs {topbar_center}"
            );
            let files = keyed_rect(&runtime, "repo-mode-files");
            let pull_requests = keyed_rect(&runtime, "repo-mode-prs");
            assert!(
                files[0] < pull_requests[0],
                "the topbar has exactly Files and Pull requests at {size:?}"
            );
            assert!(
                runtime.find("repo-mode-overview").is_none()
                    && runtime.find("repo-mode-commits").is_none()
                    && runtime.find("repo-mode-branches").is_none(),
                "Overview is gone and Commits/Branches are Files sub-views, not topbar modes at {size:?}"
            );
            let title = keyed_rect(&runtime, "topbar-title");
            assert!(
                title[0] + title[2] <= switch[0] + 1.0,
                "title and centred switch keep separate space at {size:?}"
            );
            if compact {
                assert!(
                    switch[2] < 110.0,
                    "the two-mode switch is icon-only/compact at {size:?}: {switch:?}"
                );
                assert!(
                    !text_in_keyed_row(&runtime, "Files", "repo-mode-files"),
                    "compact segments do not spend room on labels at {size:?}"
                );
            } else {
                assert!(
                    switch[2] > 130.0,
                    "the wide mode switch keeps readable labels at {size:?}: {switch:?}"
                );
                assert!(
                    text_in_keyed_row(&runtime, "Files", "repo-mode-files"),
                    "the wide segments label every mode at {size:?}"
                );
            }
            for key in [
                "topbar-title",
                "repo-mode-switch",
                "repo-mode-files",
                "repo-mode-prs",
                "repo-new-pr",
                "repo-actions-menu-toggle",
            ] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= size.0,
                    "{key} overflows the window at {size:?}: {rect:?}"
                );
                assert!(
                    rect[1] >= topbar[1] - 1.0 && rect[1] + rect[3] <= topbar[1] + topbar[3] + 1.0,
                    "{key} leaves the topbar at {size:?}: {rect:?}"
                );
            }

            click(&mut runtime, "repo-mode-files");
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            assert!(runtime.find("repo-explorer").is_some());
            assert!(runtime.find("repo-explorer-ref-toggle").is_some());
            assert!(runtime.find("repo-explorer-search").is_some());
            assert!(
                runtime.find("search").is_none(),
                "Files hides the page filter in favor of its tree and in-file search at {size:?}"
            );
            assert!(runtime.find("repo-detail-tabs").is_none());

            click(&mut runtime, "repo-mode-prs");
            assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
            assert!(runtime.find("repo-pr-list").is_some());
            assert!(runtime.find("repo-detail-tabs").is_none());

            click(&mut runtime, "repo-mode-files");
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            assert!(runtime.find("repo-detail-tabs").is_none());
        }
    }

    #[test]
    fn repository_files_scenes_open_their_sub_view_at_both_sizes() {
        for (name, scene, view, key) in [
            (
                "repository-files",
                fixtures::repository_files as fn(&mut State),
                state::RepoFilesView::Browse,
                "repo-explorer",
            ),
            (
                "repository-code-search",
                fixtures::repository_code_search,
                state::RepoFilesView::Browse,
                "repo-explorer",
            ),
            (
                "repository-image",
                fixtures::repository_image,
                state::RepoFilesView::Browse,
                "repo-explorer",
            ),
            (
                "repository-commits",
                fixtures::repository_commits,
                state::RepoFilesView::History,
                "repo-commits",
            ),
            (
                "repository-branches",
                fixtures::repository_branches,
                state::RepoFilesView::Refs,
                "repo-branches",
            ),
        ] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                let runtime = render_sized(scene, size);
                assert_eq!(runtime.state.screen, Screen::Repositories, "{name}");
                assert_eq!(runtime.state.repo_mode, state::RepoMode::Files, "{name}");
                assert_eq!(
                    runtime.state.repo_files_view, view,
                    "{name} opens Files → {view:?} at {size:?}"
                );
                assert!(
                    runtime.find(key).is_some(),
                    "{name} renders its {key} card at {size:?}"
                );
                assert!(
                    runtime.find("repo-files-views").is_some(),
                    "{name} keeps the Files sub-switch at {size:?}"
                );
                assert!(
                    runtime.find("repo-mode-switch").is_some(),
                    "{name} keeps the three-mode topbar switch at {size:?}"
                );
                let card = keyed_rect(&runtime, key);
                assert!(
                    card[0] >= 0.0 && card[0] + card[2] <= size.0 + 1.0,
                    "{name} never overflows horizontally at {size:?}: {card:?}"
                );
            }
        }
    }

    #[test]
    fn repository_files_sub_switch_routes_browse_history_and_refs() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_files, size);
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Browse);
            for key in [
                "repo-files-views",
                "repo-files-view-browse",
                "repo-files-view-history",
                "repo-files-view-refs",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "the Files sub-switch renders {key} at {size:?}"
                );
            }
            let browse_card = keyed_rect(&runtime, "repo-explorer");
            let switch = keyed_rect(&runtime, "repo-files-views");
            let browse = keyed_rect(&runtime, "repo-files-view-browse");
            let history = keyed_rect(&runtime, "repo-files-view-history");
            let refs = keyed_rect(&runtime, "repo-files-view-refs");
            assert!(
                browse[0] < history[0] && history[0] < refs[0],
                "the sub-switch reads Browse, History, Refs at {size:?}"
            );
            assert!(
                switch[0] >= browse_card[0] - 1.0
                    && switch[0] + switch[2] <= browse_card[0] + browse_card[2] + 1.0
                    && switch[1] >= browse_card[1] - 1.0,
                "the sub-switch sits inside the Files card at {size:?}: {switch:?} vs {browse_card:?}"
            );

            click(&mut runtime, "repo-files-view-history");
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::History);
            assert!(runtime.find("repo-commits").is_some());
            assert!(runtime.find("repo-files-views").is_some());
            assert!(runtime.find("repo-explorer").is_none());
            let history_card = keyed_rect(&runtime, "repo-commits");
            assert!(
                (history_card[1] - browse_card[1]).abs() <= 1.0
                    && (history_card[2] - browse_card[2]).abs() <= 1.0,
                "switching to History keeps the card top and width at {size:?}: {history_card:?} vs {browse_card:?}"
            );
            assert!(
                (history_card[1] + history_card[3] - (browse_card[1] + browse_card[3])).abs()
                    <= 1.0,
                "History shares the Files frame height at {size:?}: {history_card:?} vs {browse_card:?}"
            );
            assert!(
                history_card[1] + history_card[3] <= size.1,
                "the History card stays inside the window at {size:?}: {history_card:?}"
            );

            click(&mut runtime, "repo-files-view-refs");
            assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Refs);
            assert!(runtime.find("repo-branches").is_some());
            assert!(runtime.find("repo-branches-toolbar").is_some());
            assert!(runtime.find("repo-branches-search").is_some());
            assert!(
                runtime.find("repo-explorer-ref-toggle").is_none(),
                "Refs hides the circular ref picker at {size:?}"
            );
            let refs_card = keyed_rect(&runtime, "repo-branches");
            assert!(
                (refs_card[1] + refs_card[3] - (browse_card[1] + browse_card[3])).abs() <= 1.0,
                "Refs keeps the same card height at {size:?}: {refs_card:?} vs {browse_card:?}"
            );
            assert!(
                refs_card[2] <= size.0 - refs_card[0] + 1.0,
                "the Refs table stays inside the window at {size:?}: {refs_card:?}"
            );

            click(&mut runtime, "repo-files-view-browse");
            assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Browse);
            assert!(runtime.find("repo-explorer").is_some());
            assert!(runtime.find("repo-explorer-tree").is_some());
        }
    }

    #[test]
    fn repository_history_card_is_bounded_at_the_minimum_window() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::repository_commits, size);
            let compact = size.0 <= 1040.0;
            let card = keyed_rect(&runtime, "repo-commits");
            assert!(
                card[1] + card[3] <= size.1,
                "the History card bottom is visible at {size:?}: {card:?}"
            );
            let list = keyed_rect(&runtime, "repo-commits-list-scroll");
            let detail = keyed_rect(&runtime, "repo-commit-detail");
            let detail_scroll = keyed_rect(&runtime, "repo-commit-detail-scroll");
            for (name, rect) in [
                ("repo-commits-list-scroll", list),
                ("repo-commit-detail", detail),
                ("repo-commit-detail-scroll", detail_scroll),
            ] {
                assert!(
                    rect[1] >= card[1] - 1.0 && rect[1] + rect[3] <= card[1] + card[3] + 1.0,
                    "{name} stays inside the card at {size:?}: {rect:?} vs {card:?}"
                );
                assert!(
                    rect[0] + rect[2] <= size.0 + 1.0,
                    "{name} never overflows horizontally at {size:?}: {rect:?}"
                );
            }
            assert!(
                detail_scroll[3] > 0.0,
                "the commit detail owns a scroll viewport at {size:?}: {detail_scroll:?}"
            );
            if compact {
                assert!(
                    detail[1] >= list[1] + list[3] - 1.0,
                    "compact History stacks the bounded list above the bounded detail at {size:?}: {list:?} vs {detail:?}"
                );
            } else {
                assert!(
                    detail[0] >= list[0] + list[2] - 1.0,
                    "wide History keeps the list beside the detail at {size:?}: {list:?} vs {detail:?}"
                );
            }
        }
    }

    #[test]
    fn repository_files_sub_switch_escape_returns_to_browse() {
        let mut runtime = render_sized(fixtures::repository_branches, (1360.0, 860.0));
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Refs);
        // The ref filter owns the first Escape; the next one leaves Refs.
        runtime.update(|state, _| {
            if let Some(state) = state.repo_branch_lists.values_mut().next() {
                state.search = rune::TextEdit::new("feature");
            }
        });
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Refs);
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Browse);
        assert!(runtime.find("repo-explorer").is_some());

        let mut runtime = render_sized(fixtures::repository_commits, (1360.0, 860.0));
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::History);
        runtime.update(|state, _| {
            if let Some(state) = state.repo_commits.values_mut().next() {
                state.filter = rune::TextEdit::new("search");
            }
        });
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::History);
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Browse);
        assert!(runtime.find("repo-explorer").is_some());
    }

    #[test]
    fn repository_history_view_renders_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::repository_commits, size);
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            assert_eq!(
                runtime.state.repo_files_view,
                state::RepoFilesView::History,
                "the commits scene opens Files → History at {size:?}"
            );
            assert!(runtime.find("repo-detail-tabs").is_none());
            for key in [
                "repo-commits",
                "repo-commits-toolbar",
                "repo-commits-ref-toggle",
                "repo-commits-search",
                "repo-commits-list",
                "repo-commit-detail",
                "repo-commits-refresh",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} renders in commits mode at {size:?}"
                );
            }
            assert!(
                runtime.find("search").is_none(),
                "commits mode hides the page filter at {size:?}"
            );
            let switch = keyed_rect(&runtime, "repo-files-views");
            let refresh = keyed_rect(&runtime, "repo-commits-refresh");
            let toolbar = keyed_rect(&runtime, "repo-commits-toolbar");
            assert!(
                (refresh[1] - switch[1]).abs() <= 4.0
                    && refresh[1] + refresh[3] <= toolbar[1] + 1.0,
                "History refresh lives on the sub-view row above the search at {size:?}: {refresh:?} vs {switch:?}/{toolbar:?}"
            );
            assert!(
                runtime.find("repo-commits-end").is_some(),
                "the bounded fixture history reports its end at {size:?}"
            );

            let repo = runtime.state.selected_repo_ref().expect("repo").clone();
            let commits = runtime.state.repo_commits(&repo).expect("commits state");
            let ids: Vec<String> = commits
                .commits
                .iter()
                .map(|commit| commit.id.clone())
                .collect();
            let card = keyed_rect(&runtime, "repo-commits");
            for id in ids.iter().take(3) {
                let rect = keyed_rect(&runtime, &format!("repo-commit-{id}"));
                assert!(
                    rect[0] >= card[0] && rect[0] + rect[2] <= card[0] + card[2] + 1.0,
                    "commit row {id} stays inside the card at {size:?}: {rect:?} in {card:?}"
                );
                assert!(
                    rect[0] + rect[2] <= size.0,
                    "commit row {id} never overflows the window at {size:?}"
                );
            }
            assert!(
                !keyed_prefix_elements(&runtime, "repo-commit-file-").is_empty(),
                "the changed-file list renders inside the commit detail at {size:?}"
            );
        }
    }

    #[test]
    fn repository_commit_cursor_moves_with_arrows_and_enter_opens_the_detail() {
        let mut runtime = render_sized(fixtures::repository_commits, (1360.0, 860.0));
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        let ids: Vec<String> = runtime
            .state
            .repo_commits(&repo)
            .expect("commits")
            .commits
            .iter()
            .map(|commit| commit.id.clone())
            .collect();
        assert!(ids.len() >= 3);

        click(&mut runtime, &format!("repo-commit-{}", ids[0]));
        assert_eq!(
            runtime
                .state
                .repo_commits(&repo)
                .and_then(|commits| commits.detail.as_ref())
                .map(|detail| detail.id.clone())
                .as_deref(),
            Some(ids[0].as_str())
        );

        press(&mut runtime, plain_key(rune::Key::Down));
        let commits = runtime.state.repo_commits(&repo).expect("commits");
        assert_eq!(commits.selected.as_deref(), Some(ids[1].as_str()));
        assert_eq!(
            commits.detail.as_ref().map(|detail| detail.id.clone()),
            Some(ids[0].clone()),
            "moving the cursor does not fetch the detail"
        );

        press(&mut runtime, plain_key(rune::Key::Enter));
        assert_eq!(
            runtime
                .state
                .repo_commits(&repo)
                .and_then(|commits| commits.detail.as_ref())
                .map(|detail| detail.id.clone()),
            Some(ids[1].clone())
        );

        press(&mut runtime, plain_key(rune::Key::Up));
        assert_eq!(
            runtime
                .state
                .repo_commits(&repo)
                .expect("commits")
                .selected
                .as_deref(),
            Some(ids[0].as_str())
        );
    }

    #[test]
    fn repository_commit_file_preview_opens_and_closes_inside_the_detail() {
        let mut runtime = render_sized(fixtures::repository_commits, (1360.0, 860.0));
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        let path = "/src/Catalog.Core/Search/ISearchIndex.cs";
        click(&mut runtime, &format!("repo-commit-file-{path}"));
        assert_eq!(
            runtime
                .state
                .repo_commits(&repo)
                .and_then(|commits| commits.detail.as_ref())
                .and_then(|detail| detail.selected_file.clone())
                .as_deref(),
            Some(path)
        );
        assert!(runtime.find("repo-commit-file-header").is_some());
        assert!(
            runtime.find("repo-commit-file-copy").is_some()
                && runtime.find("repo-commit-file-open").is_some(),
            "the preview exposes copy-path and Azure DevOps actions"
        );
        click(&mut runtime, "repo-commit-file-close");
        assert!(
            runtime
                .state
                .repo_commits(&repo)
                .and_then(|commits| commits.detail.as_ref())
                .is_some_and(|detail| detail.selected_file.is_none())
        );
        assert!(runtime.find("repo-commit-file-header").is_none());
    }

    #[test]
    fn repository_file_history_action_hands_off_to_history_view() {
        let mut runtime = render_sized(fixtures::repository_files, (1360.0, 860.0));
        assert!(runtime.find("repo-file-history").is_some());
        click(&mut runtime, "repo-file-history");
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::History);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        let commits = runtime.state.repo_commits(&repo).expect("commits state");
        assert_eq!(
            commits.path_filter.as_deref(),
            Some("/src/Catalog.Api/Startup.cs")
        );
        assert_eq!(
            commits.reference,
            Some(crate::explorer::RepoRef::new(
                crate::explorer::RepoRefKind::Branch,
                repo.default_branch.clone()
            ))
        );
        assert!(
            runtime.find("repo-commits-path-filter").is_some()
                && runtime.find("repo-commits-path-clear").is_some(),
            "the file path shows in the commits header with a clear action"
        );
        assert!(runtime.find("repo-commits").is_some());
        assert!(runtime.find("repo-detail-tabs").is_none());

        click(&mut runtime, "repo-commits-path-clear");
        let commits = runtime.state.repo_commits(&repo).expect("commits state");
        assert!(commits.path_filter.is_none());
    }

    #[test]
    fn repository_refs_view_renders_search_tabs_and_stats_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_branches, size);
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            assert_eq!(
                runtime.state.repo_files_view,
                state::RepoFilesView::Refs,
                "the branches scene opens Files → Refs at {size:?}"
            );
            assert!(runtime.find("repo-detail-tabs").is_none());
            for key in [
                "repo-branches",
                "repo-branches-toolbar",
                "repo-branches-tabs",
                "repo-branches-search",
                "repo-branches-list",
                "repo-branches-refresh",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} renders in branches mode at {size:?}"
                );
            }
            assert!(
                runtime.find("search").is_none(),
                "branches mode hides the page filter at {size:?}"
            );
            let switch = keyed_rect(&runtime, "repo-files-views");
            let refresh = keyed_rect(&runtime, "repo-branches-refresh");
            let toolbar = keyed_rect(&runtime, "repo-branches-toolbar");
            assert!(
                (refresh[1] - switch[1]).abs() <= 4.0
                    && refresh[1] + refresh[3] <= toolbar[1] + 1.0,
                "Refs refresh lives on the sub-view row above the search at {size:?}: {refresh:?} vs {switch:?}/{toolbar:?}"
            );
            assert!(text_in_keyed_row(&runtime, "default", "repo-branch-main"));

            let card = keyed_rect(&runtime, "repo-branches");
            for key in [
                "repo-branch-main",
                "repo-branch-feature/catalog-cache",
                "repo-branch-user/mara/availability-refactor-with-a-very-long-branch-name",
            ] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[0] >= card[0] && rect[0] + rect[2] <= card[0] + card[2] + 1.0,
                    "{key} stays inside the card at {size:?}: {rect:?} in {card:?}"
                );
                assert!(
                    rect[0] + rect[2] <= size.0,
                    "{key} never overflows the window at {size:?}"
                );
            }

            click(&mut runtime, "repo-branches-tab-tags");
            assert!(runtime.find("repo-tags-list").is_some());
            assert!(runtime.find("repo-branch-main").is_none());
            assert!(runtime.find("repo-tag-v2.4.0").is_some());
            let tags_card = keyed_rect(&runtime, "repo-branches");
            let tag = keyed_rect(&runtime, "repo-tag-v2.4.0");
            assert!(
                tag[0] + tag[2] <= tags_card[0] + tags_card[2] + 1.0,
                "tag rows stay inside the card at {size:?}"
            );
        }
    }

    #[test]
    fn repository_branch_row_browses_files_at_the_selected_ref() {
        let mut runtime = render_sized(fixtures::repository_branches, (1360.0, 860.0));
        click(&mut runtime, "repo-branch-browse-feature/catalog-cache");
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert_eq!(
            explorer.reference,
            Some(crate::explorer::RepoRef::new(
                crate::explorer::RepoRefKind::Branch,
                "feature/catalog-cache"
            ))
        );
        assert!(runtime.find("repo-explorer").is_some());
        assert!(runtime.find("repo-explorer-ref-toggle").is_some());
    }

    #[test]
    fn repository_commit_and_branch_shortcuts_open_the_files_sub_views() {
        let mut runtime = render_sized(fixtures::repositories, (1360.0, 860.0));
        press(&mut runtime, command_shift_key('k'));
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::History);
        assert!(runtime.find("repo-commits").is_some());
        press(&mut runtime, command_shift_key('b'));
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Refs);
        assert!(runtime.find("repo-branches").is_some());
        press(&mut runtime, command_shift_key('f'));
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Browse);
        // The retired Overview chord does nothing.
        press(&mut runtime, command_shift_key('o'));
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Browse);
    }

    #[test]
    fn repository_centred_topbar_keeps_actions_at_the_widest_sidebar() {
        let mut runtime = render_sized(fixtures::repositories, (1040.0, 680.0));
        runtime.update(|state, _| state.set_sidebar_width(state::SIDEBAR_WIDTH_MAX));
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        assert!(runtime.find("search").is_none());
        for key in [
            "topbar-title",
            "repo-mode-switch",
            "repo-mode-files",
            "repo-mode-prs",
            "repo-new-pr",
            "repo-actions-menu-toggle",
        ] {
            let rect = keyed_rect(&runtime, key);
            assert!(
                rect[0] >= 0.0 && rect[0] + rect[2] <= 1040.0,
                "{key} overflows at the widest sidebar: {rect:?}"
            );
        }
        let switch = keyed_rect(&runtime, "repo-mode-switch");
        let title = keyed_rect(&runtime, "topbar-title");
        assert!(
            title[0] + title[2] <= switch[0] + 1.0,
            "the centred switch and title stay separate at the widest sidebar"
        );
    }

    #[test]
    fn repository_overflow_holds_favourite_azure_devops_and_refresh() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repositories, size);
            assert!(
                runtime.find("topbar-refresh").is_none(),
                "the standalone topbar refresh moves into the overflow at {size:?}"
            );
            assert!(runtime.find("repo-open-ado").is_none());
            assert!(runtime.find("repo-new-pr").is_some());

            let repo = runtime
                .state
                .selected_repo_ref()
                .cloned()
                .expect("selected repository");
            let favourite =
                runtime
                    .state
                    .is_favorite("repo", &repo.org_url, &repo.project, &repo.id);
            click(&mut runtime, "repo-actions-menu-toggle");
            assert!(runtime.find("repo-actions-menu-card").is_some());
            let menu = keyed_rect(&runtime, "repo-actions-menu-card");
            assert!(
                menu[0] >= 0.0
                    && menu[0] + menu[2] <= size.0
                    && menu[1] >= 0.0
                    && menu[1] + menu[3] <= size.1,
                "the overflow stays inside the window at {size:?}: {menu:?}"
            );
            for key in [
                "repo-menu-back",
                "repo-menu-favorite",
                "repo-menu-ado",
                "repo-menu-refresh",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "the repository overflow exposes {key} at {size:?}"
                );
            }

            click(&mut runtime, "repo-menu-favorite");
            assert_eq!(
                runtime
                    .state
                    .is_favorite("repo", &repo.org_url, &repo.project, &repo.id),
                !favourite,
                "the favourite action updates the repository at {size:?}"
            );
            assert!(
                runtime.find("repo-actions-menu-card").is_none(),
                "choosing an action closes the overflow at {size:?}"
            );

            click(&mut runtime, "repo-actions-menu-toggle");
            assert_eq!(
                click_and_take_urls(&mut runtime, "repo-menu-ado"),
                vec![
                    "https://dev.azure.com/contoso/Platform/_git/Catalog?devbridge=web".to_string()
                ],
                "the overflow keeps the Azure DevOps link action at {size:?}"
            );
        }
    }

    #[test]
    fn repository_readme_landing_renders_content_loading_empty_and_error() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::repositories, size);
            for key in ["repo-explorer-preview", "repo-readme", "repo-readme-body"] {
                assert!(
                    runtime.find(key).is_some(),
                    "the README landing renders {key} at {size:?}"
                );
            }
            let repo = runtime.state.selected_repo_ref().expect("selected repo");
            assert!(
                runtime
                    .state
                    .repo_explorer(repo)
                    .is_some_and(|explorer| explorer.selected.is_none()),
                "the landing state has no selected file or folder at {size:?}"
            );
            assert!(
                runtime.find("search").is_none(),
                "the Files browser has no page-wide filter at {size:?}"
            );
            assert!(
                runtime.find("repo-mode-overview").is_none(),
                "the removed Overview mode has no topbar control at {size:?}"
            );
        }

        let mut loading_state = State::init();
        fixtures::repositories(&mut loading_state);
        loading_state.repo_readme.clear();
        let mut loading = Runtime::new(
            loading_state,
            ui::view,
            (1040.0, 680.0),
            Env::new(true, 1.0),
        );
        loading.on_key = Some(ui::on_key);
        loading.frame(0.0);
        assert!(loading.find("repo-readme-loading").is_some());
        assert!(
            loading.state.shared.drain().is_empty(),
            "render shows the loading state without starting a worker"
        );

        let empty = render_sized(fixtures::repository_readme_empty, (1040.0, 680.0));
        assert!(empty.find("repo-readme-empty").is_some());
        assert!(empty.find("repo-readme-body").is_none());

        let error = render_sized(fixtures::repository_readme_error, (1040.0, 680.0));
        assert!(error.find("repo-readme-error").is_some());
        assert!(error.find("repo-readme-retry").is_some());
    }

    #[test]
    fn repository_readme_landing_yields_to_selection_and_returns() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repositories, size);
            assert!(runtime.find("repo-readme-body").is_some(), "{size:?}");

            click(&mut runtime, "repo-explorer-folder-/docs");
            assert_eq!(
                runtime
                    .state
                    .repo_explorer(runtime.state.selected_repo_ref().expect("repo"))
                    .and_then(|explorer| explorer.selected.as_deref()),
                Some("/docs"),
                "selecting a folder replaces the README landing at {size:?}"
            );
            assert!(
                runtime.find("repo-readme-body").is_none(),
                "the README leaves the preview when a folder is selected at {size:?}"
            );
            assert!(
                runtime.find("repo-readme-open").is_some(),
                "the preview header offers a way back to the README at {size:?}"
            );

            click(&mut runtime, "repo-readme-open");
            assert!(
                runtime.find("repo-readme-body").is_some(),
                "the README action restores the landing preview at {size:?}"
            );
            assert_eq!(
                runtime
                    .state
                    .repo_explorer(runtime.state.selected_repo_ref().expect("repo"))
                    .and_then(|explorer| explorer.selected.as_deref()),
                None,
                "the README action clears the selected row at {size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "returning to the README starts no worker at {size:?}"
            );
        }
    }

    #[test]
    fn repository_readme_fills_the_preview_pane() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::repositories, size);
            let card = keyed_rect(&runtime, "repo-explorer");
            let tree = keyed_rect(&runtime, "repo-explorer-tree");
            let preview = keyed_rect(&runtime, "repo-explorer-preview");
            let readme = keyed_rect(&runtime, "repo-readme");
            let body = keyed_rect(&runtime, "repo-readme-body");

            assert!(
                tree[0] < preview[0],
                "the tree sits left of the README preview at {size:?}: {tree:?} vs {preview:?}"
            );
            assert!(
                (tree[3] - preview[3]).abs() <= 1.0,
                "tree and preview share one row at {size:?}: {tree:?} vs {preview:?}"
            );
            assert!(
                readme[0] >= preview[0] - 1.0
                    && readme[0] + readme[2] <= preview[0] + preview[2] + 1.0
                    && readme[1] >= preview[1] - 1.0
                    && readme[1] + readme[3] <= preview[1] + preview[3] + 1.0,
                "the README header stays inside the preview pane at {size:?}: {readme:?} vs {preview:?}"
            );
            assert!(
                body[0] >= preview[0] - 1.0 && body[0] + body[2] <= preview[0] + preview[2] + 1.0,
                "README prose stays inside the preview width at {size:?}: {body:?} vs {preview:?}"
            );
            assert!(
                (readme[2] - preview[2]).abs() <= 1.0,
                "the README header fills the preview width at {size:?}: {readme:?} vs {preview:?}"
            );
            assert!(
                body[2] > 100.0 && body[3] > 40.0,
                "README prose keeps a readable size at {size:?}: {body:?}"
            );
            assert!(
                body[0] + body[2] <= preview[0] + preview[2],
                "README prose respects the preview padding at {size:?}: {body:?} vs {preview:?}"
            );
            assert!(
                preview[0] >= card[0] && preview[0] + preview[2] <= card[0] + card[2] + 1.0,
                "the preview stays inside the Files card at {size:?}: {preview:?} vs {card:?}"
            );
        }
    }

    #[test]
    fn repository_files_toolbar_owns_the_branch_picker_and_search() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_files, size);
            let card = keyed_rect(&runtime, "repo-explorer");
            let tree = keyed_rect(&runtime, "repo-explorer-tree");
            for key in [
                "repo-explorer-ref-toggle",
                "repo-explorer-search",
                "repo-search-scope",
            ] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[0] >= card[0]
                        && rect[0] + rect[2] <= card[0] + card[2] + 1.0
                        && rect[1] >= card[1] - 1.0
                        && rect[1] < tree[1],
                    "{key} belongs to the Files toolbar above the tree at {size:?}: {rect:?} vs {card:?}/{tree:?}"
                );
            }
            assert!(
                runtime.find("repo-explorer-count").is_none(),
                "the search row no longer duplicates the visible item count at {size:?}"
            );
            let switch = keyed_rect(&runtime, "repo-files-views");
            let refresh = keyed_rect(&runtime, "repo-explorer-refresh");
            assert!(
                refresh[0] >= card[0]
                    && refresh[0] + refresh[2] <= card[0] + card[2] + 1.0
                    && refresh[1] >= card[1] - 1.0
                    && refresh[1] + refresh[3] <= tree[1],
                "Browse refresh stays above the tree at {size:?}: {refresh:?} vs {tree:?}"
            );
            assert!(
                (refresh[1] - switch[1]).abs() <= 4.0,
                "Browse refresh shares the sub-view row at {size:?}: {refresh:?} vs {switch:?}"
            );
            assert!(
                runtime.find("repo-detail-tabs").is_none(),
                "the picker no longer lives in a repository tab row at {size:?}"
            );

            click(&mut runtime, "repo-explorer-ref-toggle");
            assert!(runtime.find("repo-explorer-ref-picker").is_some());
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(runtime.find("repo-explorer-ref-picker").is_none());
        }
    }

    #[test]
    fn repository_source_bar_fits_the_card_with_a_long_branch_and_both_scopes() {
        let long_branch = "feature/proj-41851-catalog-pricing-and-availability-rewrite";
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            // Names scope: the shared source bar keeps the ref and search inside the card with no
            // wrapped row. The item count and refresh are gone from this row.
            let mut runtime = render_sized(fixtures::repository_files, size);
            let repo = runtime.state.selected_repo_ref().expect("repo").clone();
            runtime.update(|state, _| {
                state.select_repo_explorer_ref(
                    &repo,
                    crate::explorer::RepoRefKind::Branch,
                    long_branch,
                )
            });
            runtime.frame(0.0);
            let card = keyed_rect(&runtime, "repo-explorer");
            let tree = keyed_rect(&runtime, "repo-explorer-tree");
            let bar = keyed_rect(&runtime, "repo-files-source-bar");
            let ref_rect = keyed_rect(&runtime, "repo-explorer-ref-toggle");
            let search = keyed_rect(&runtime, "repo-explorer-search");
            assert!(
                ref_rect[0] >= bar[0] - 1.0
                    && ref_rect[0] + ref_rect[2] <= search[0] + 1.0
                    && search[0] + search[2] <= bar[0] + bar[2] + 1.0,
                "ref and search share one source bar at {size:?}: {ref_rect:?}/{search:?} vs {bar:?}"
            );
            assert!(
                (ref_rect[1] - search[1]).abs() <= 2.0,
                "the source bar stays one row with a long branch at {size:?}: {ref_rect:?}/{search:?}"
            );
            assert!(
                search[2] >= 120.0,
                "the search keeps a real minimum width at {size:?}: {search:?}"
            );
            for (key, rect) in [("source bar", bar), ("ref", ref_rect), ("search", search)] {
                assert!(
                    rect[0] >= card[0] - 1.0
                        && rect[0] + rect[2] <= card[0] + card[2] + 1.0
                        && rect[1] >= card[1] - 1.0
                        && rect[1] + rect[3] <= tree[1] + 1.0,
                    "{key} stays inside the toolbar above the tree at {size:?}: {rect:?} vs {card:?}/{tree:?}"
                );
            }
            assert!(
                runtime.find("repo-explorer-count").is_none(),
                "the search row has no item count at {size:?}"
            );
            let refresh = keyed_rect(&runtime, "repo-explorer-refresh");
            assert!(
                refresh[0] >= card[0] - 1.0
                    && refresh[0] + refresh[2] <= card[0] + card[2] + 1.0
                    && refresh[1] >= card[1] - 1.0
                    && refresh[1] + refresh[3] <= bar[1] + 1.0,
                "refresh stays on the control row above the source bar at {size:?}: {refresh:?} vs {bar:?}"
            );

            // Code scope: the same source bar carries the code search without its old count.
            let mut runtime = render_sized(fixtures::repository_code_search, size);
            let repo = runtime.state.selected_repo_ref().expect("repo").clone();
            runtime.update(|state, _| {
                state.select_repo_explorer_ref(
                    &repo,
                    crate::explorer::RepoRefKind::Branch,
                    long_branch,
                )
            });
            runtime.frame(0.0);
            let card = keyed_rect(&runtime, "repo-explorer");
            let results = keyed_rect(&runtime, "repo-code-results");
            let bar = keyed_rect(&runtime, "repo-files-source-bar");
            let search = keyed_rect(&runtime, "repo-code-search-input");
            assert!(
                search[0] >= bar[0] - 1.0 && search[0] + search[2] <= bar[0] + bar[2] + 1.0,
                "the code search sits inside the shared source bar at {size:?}: {search:?} vs {bar:?}"
            );
            for (key, rect) in [("source bar", bar), ("code search", search)] {
                assert!(
                    rect[0] >= card[0] - 1.0
                        && rect[0] + rect[2] <= card[0] + card[2] + 1.0
                        && rect[1] >= card[1] - 1.0
                        && rect[1] + rect[3] <= results[1] + 1.0,
                    "{key} stays inside the toolbar above the results at {size:?}: {rect:?} vs {card:?}/{results:?}"
                );
            }
            assert!(
                runtime.find("repo-code-count").is_none(),
                "the code search row has no result count at {size:?}"
            );
            let refresh = keyed_rect(&runtime, "repo-explorer-refresh");
            assert!(
                refresh[0] >= card[0] - 1.0
                    && refresh[0] + refresh[2] <= card[0] + card[2] + 1.0
                    && refresh[1] >= card[1] - 1.0
                    && refresh[1] + refresh[3] <= bar[1] + 1.0,
                "refresh stays on the control row above the source bar at {size:?}: {refresh:?} vs {bar:?}"
            );
        }
    }

    #[test]
    fn repository_code_search_renders_the_scope_and_results_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::repository_code_search, size);
            let repo = runtime.state.selected_repo_ref().expect("repo").clone();
            let code = runtime
                .state
                .repo_code_search(&repo)
                .expect("code search fixture");
            assert_eq!(
                code.mode,
                crate::explorer::RepoCodeSearchMode::Code,
                "{size:?}"
            );
            assert_eq!(code.query.text, "health");
            assert_eq!(code.results.len(), 3);

            let card = keyed_rect(&runtime, "repo-explorer");
            let results = keyed_rect(&runtime, "repo-code-results");
            for key in ["repo-search-scope", "repo-code-search-input"] {
                let rect = keyed_rect(&runtime, key);
                assert!(
                    rect[0] >= card[0] - 1.0
                        && rect[0] + rect[2] <= card[0] + card[2] + 1.0
                        && rect[1] >= card[1] - 1.0
                        && rect[1] < results[1],
                    "{key} belongs to the Files toolbar above the results at {size:?}: {rect:?} vs {card:?}/{results:?}"
                );
            }
            assert!(
                runtime.find("repo-code-count").is_none(),
                "the search row no longer duplicates the code result count at {size:?}"
            );
            let refresh = keyed_rect(&runtime, "repo-explorer-refresh");
            assert!(
                refresh[0] >= card[0] - 1.0
                    && refresh[0] + refresh[2] <= card[0] + card[2] + 1.0
                    && refresh[1] >= card[1] - 1.0
                    && refresh[1] + refresh[3] <= results[1] + 1.0,
                "refresh stays above the code results at {size:?}: {refresh:?} vs {results:?}"
            );
            assert!(
                results[0] >= card[0] - 1.0 && results[0] + results[2] <= card[0] + card[2] + 1.0,
                "the results pane fits the card at {size:?}: {results:?} vs {card:?}"
            );
            assert!(
                runtime.find("repo-explorer-tree").is_none(),
                "Code mode replaces the tree at {size:?}"
            );
            for path in [
                "/src/Catalog.Api/Startup.cs",
                "/src/Catalog.Core/HealthChecks.cs",
                "/docs/architecture.md",
            ] {
                let key = format!("repo-code-match-{path}");
                let rect = keyed_rect(&runtime, &key);
                assert!(
                    rect[0] + rect[2] <= size.0 && rect[2] <= results[2],
                    "{key} stays inside the result pane at {size:?}: {rect:?} vs {results:?}"
                );
            }
            assert!(runtime.find("repo-code-end").is_some());
            assert!(
                runtime.find("repo-code-results-scroll").is_some(),
                "the list owns its own viewport at {size:?}"
            );
            assert!(runtime.find("repo-code-search-input").is_some());
            // The scope lives inside the field and reads `Code` when the wide field has room.
            if size.0 > 1040.0 {
                assert!(
                    text_in_keyed_row(&runtime, "Code", "repo-search-scope"),
                    "the active scope stays readable at {size:?}"
                );
            }
            assert!(
                runtime.find("repo-files-mode-toggle").is_none(),
                "the standalone Files/Code toggle is gone at {size:?}"
            );
        }
    }

    #[test]
    fn repository_search_scope_menu_swaps_queries_without_starting_work() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_code_search, size);
            click(&mut runtime, "repo-search-scope");
            let menu = keyed_rect(&runtime, "repo-search-scope-menu");
            let trigger = keyed_rect(&runtime, "repo-search-scope");
            assert!(
                menu[0] >= 0.0 && menu[0] + menu[2] <= size.0 && menu[1] + menu[3] <= size.1,
                "the scope menu stays inside the window at {size:?}: {menu:?}"
            );
            assert!(
                menu[1] >= trigger[1] + trigger[3] - 1.0,
                "the scope menu drops below its trigger at {size:?}: {menu:?} vs {trigger:?}"
            );
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(runtime.find("repo-search-scope-menu").is_none());
        }

        let mut runtime = render(fixtures::repository_code_search);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        click(&mut runtime, "repo-search-scope");
        assert!(runtime.find("repo-search-scope-menu").is_some());
        assert!(runtime.find("repo-search-scope-names").is_some());
        assert!(runtime.find("repo-search-scope-code").is_some());
        assert_eq!(
            runtime.state.repo_files_view,
            state::RepoFilesView::Browse,
            "the scope menu belongs to the Browse search"
        );

        click(&mut runtime, "repo-search-scope-names");
        assert!(runtime.find("repo-search-scope-menu").is_none());
        assert_eq!(
            runtime.state.repo_code_search(&repo).expect("code").mode,
            crate::explorer::RepoCodeSearchMode::Files
        );
        assert!(runtime.find("repo-explorer-tree").is_some());
        assert!(runtime.find("repo-code-results").is_none());
        assert!(
            runtime.find("repo-explorer-search").is_some(),
            "the tree-name search is back"
        );
        assert_eq!(
            runtime
                .state
                .repo_code_search(&repo)
                .expect("code")
                .query
                .text,
            "health",
            "the code query survives the scope swap"
        );

        click(&mut runtime, "repo-search-scope");
        click(&mut runtime, "repo-search-scope-code");
        assert!(
            runtime
                .find("repo-code-match-/src/Catalog.Api/Startup.cs")
                .is_some(),
            "the previous matches are still cached"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "a scope change never starts a worker"
        );

        // Escape dismisses the menu without touching the active scope.
        click(&mut runtime, "repo-search-scope");
        assert!(runtime.find("repo-search-scope-menu").is_some());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(runtime.find("repo-search-scope-menu").is_none());
        assert_eq!(
            runtime.state.repo_code_search(&repo).expect("code").mode,
            crate::explorer::RepoCodeSearchMode::Code
        );
    }

    #[test]
    fn repository_code_search_result_click_opens_the_file_and_seeds_find() {
        let mut runtime = render(fixtures::repository_code_search);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        click(&mut runtime, "repo-code-match-/src/Catalog.Api/Startup.cs");
        let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
        assert_eq!(
            explorer.selected.as_deref(),
            Some("/src/Catalog.Api/Startup.cs")
        );
        assert!(explorer.find.open, "the in-file find opens");
        assert_eq!(explorer.find.query.text, "health", "the query is seeded");
        assert!(
            runtime.find("repo-find-input").is_some(),
            "the existing find bar is reused"
        );
        assert!(
            runtime.find("repo-explorer-preview-text").is_some(),
            "the read-only preview still shows the file"
        );
        assert!(
            runtime.elements().iter().any(|el| el
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("repo-find-hit-"))),
            "the seeded matches are painted in the preview"
        );
        assert_eq!(
            runtime.state.repo_code_search(&repo).expect("code").mode,
            crate::explorer::RepoCodeSearchMode::Code,
            "opening a result keeps Code mode"
        );
    }

    #[test]
    fn repository_code_search_escape_clears_then_leaves_code_mode() {
        let mut runtime = render(fixtures::repository_code_search);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        // The fixture already has focusable results; focus the code field so Escape is handled
        // while a text input owns it.
        click(&mut runtime, "repo-code-search-input");
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(
            !runtime
                .state
                .repo_explorer(&repo)
                .expect("explorer")
                .find
                .open,
            "an open find bar owns the first Escape"
        );
        press(&mut runtime, plain_key(rune::Key::Escape));
        {
            let code = runtime.state.repo_code_search(&repo).expect("code");
            assert!(
                code.query.text.is_empty(),
                "the next Escape clears the query"
            );
            assert_eq!(code.mode, crate::explorer::RepoCodeSearchMode::Code);
        }
        assert!(runtime.find("repo-code-hint").is_some());
        assert!(runtime.find("repo-code-results").is_some());
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert_eq!(
            runtime.state.repo_code_search(&repo).expect("code").mode,
            crate::explorer::RepoCodeSearchMode::Files,
            "the following Escape returns to the file tree"
        );
        assert!(runtime.find("repo-explorer-tree").is_some());
        assert!(runtime.find("repo-code-search-input").is_none());
    }

    #[test]
    fn repository_code_search_notes_that_tags_are_not_indexed() {
        let mut state = State::init();
        fixtures::repository_code_search(&mut state);
        let repo = state.selected_repo_ref().expect("repo").clone();
        let code = state.repo_code_search.get_mut(&repo.key()).expect("code");
        code.reference = Some(crate::explorer::RepoRef::new(
            crate::explorer::RepoRefKind::Tag,
            "v1.10.2",
        ));
        let runtime = render_state(state, (1360.0, 860.0));
        assert!(runtime.find("repo-code-ref-note").is_some());
    }

    #[test]
    fn repository_code_search_states_are_actionable_and_never_search_on_render() {
        let mut state = State::init();
        fixtures::repository_code_search(&mut state);
        state.backend = None;
        let repo = state.selected_repo_ref().expect("repo").clone();
        let code = state.repo_code_search.get_mut(&repo.key()).expect("code");
        code.results.clear();
        code.loaded = true;
        code.unavailable = true;
        code.unavailable_message = Some("Code search is unavailable for this organization.".into());

        let mut runtime = render_state(state, (1040.0, 680.0));
        assert!(runtime.find("repo-code-unavailable").is_some());
        assert!(runtime.find("repo-code-retry").is_some());
        assert!(runtime.find("repo-code-back-to-files").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "an unavailable pane never retries by itself"
        );

        runtime.update(|state, _| {
            let code = state.repo_code_search.get_mut(&repo.key()).expect("code");
            code.unavailable = false;
            code.unavailable_message = None;
            code.loaded = true;
            code.results.clear();
        });
        runtime.frame(0.0);
        assert!(runtime.find("repo-code-empty").is_some());
    }

    #[test]
    fn repository_new_pull_request_form_falls_back_to_typed_branches_when_the_cache_is_empty() {
        let mut runtime = render_sized(fixtures::repository_files, (1040.0, 680.0));
        runtime.update(|state, _| {
            state.repo_branches.clear();
            state.backend = None;
        });
        click(&mut runtime, "repo-new-pr");
        assert!(runtime.find("pr-create-source-fallback").is_some());
        assert!(runtime.find("pr-create-target-fallback").is_some());
        assert!(runtime.find("pr-create-source-value-trigger").is_none());

        click(&mut runtime, "pr-create-source-manual");
        type_text(&mut runtime, "feature/not-cached");
        assert_eq!(
            runtime
                .state
                .pr_create
                .as_ref()
                .map(|form| form.source.text.as_str()),
            Some("feature/not-cached"),
            "a typed branch is kept only when no cached branch list is available"
        );
    }

    #[test]
    fn compact_repository_diff_tab_keeps_the_queue_rail() {
        let mut runtime = render_sized(fixtures::repository_prs_detail, (1040.0, 680.0));
        click(&mut runtime, "pr-tab-diff");
        assert!(runtime.find("diff-view").is_some());
        assert!(
            runtime.find("repo-pr-queue-rail").is_some(),
            "the compact diff tab keeps the repository queue rail"
        );
        assert!(
            runtime.find("repo-pr-list").is_none(),
            "compact diff keeps the master-detail queue hidden"
        );
        assert!(
            runtime.find("repo-pr-back-to-list").is_none()
                && runtime.find("repo-pr-queue-toggle").is_none(),
            "compact diff has no topbar queue controls"
        );

        click_rail(&mut runtime, "repo-pr-queue-rail");
        assert!(runtime.state.selected_pr.is_none());
        assert!(runtime.find("repo-pr-list").is_some());
        assert!(runtime.find("pr-detail").is_none());
    }

    #[test]
    fn repository_queue_rail_opens_the_pane_in_detail_and_diff() {
        let mut runtime = render_sized(fixtures::repository_prs_detail, (1360.0, 860.0));
        runtime.update(|s, _| s.repo_pr_list_collapsed = false);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(runtime.find("repo-pr-list").is_some());
        assert!(runtime.find("pr-detail").is_some());
        assert!(
            runtime.find("repo-pr-queue-rail").is_none(),
            "an open queue needs no rail"
        );
        assert!(
            runtime.find("repo-pr-back-to-list").is_none()
                && runtime.find("repo-pr-queue-toggle").is_none(),
            "the topbar carries no queue controls"
        );

        click(&mut runtime, "repo-pr-list-close");
        assert!(runtime.state.repo_pr_list_collapsed);
        assert!(runtime.find("repo-pr-list").is_none());
        assert!(
            runtime.find("repo-pr-queue-rail").is_some(),
            "hiding the queue leaves a left-edge handle"
        );
        assert_eq!(
            runtime
                .state
                .db
                .pref("repo_pr_list_collapsed")
                .expect("pref"),
            Some("1".into())
        );

        click(&mut runtime, "repo-pr-queue-rail");
        assert!(!runtime.state.repo_pr_list_collapsed);
        assert!(runtime.find("repo-pr-list").is_some());
        assert!(runtime.find("repo-pr-queue-rail").is_none());

        click(&mut runtime, "repo-pr-list-close");
        click(&mut runtime, "pr-tab-diff");
        assert!(runtime.find("diff-view").is_some());
        assert!(
            runtime.find("repo-pr-list").is_none(),
            "a disabled queue stays hidden in the wide diff workspace"
        );
        assert!(
            runtime.find("repo-pr-queue-rail").is_some(),
            "the wide diff keeps the rail while the queue is hidden"
        );

        click(&mut runtime, "repo-pr-queue-rail");
        assert!(!runtime.state.repo_pr_list_collapsed);
        assert!(runtime.find("repo-diff-workspace").is_some());
        assert!(
            runtime.find("repo-pr-list").is_some(),
            "the rail shows the queue beside the wide diff"
        );
        assert!(runtime.find("repo-pr-splitter").is_some());

        click(&mut runtime, "repo-pr-list-close");
        assert!(
            runtime.find("repo-pr-list").is_none(),
            "closing from the diff updates the shared queue state immediately"
        );
        assert!(runtime.find("diff-view").is_some());
        assert!(runtime.find("repo-pr-queue-rail").is_some());

        let compact = render_sized(fixtures::repository_prs_detail, (1040.0, 680.0));
        assert_eq!(compact.state.repo_mode, state::RepoMode::PullRequests);
        assert!(
            compact.find("repo-pr-queue-rail").is_some(),
            "compact master-detail always keeps the queue rail"
        );
        assert!(
            compact.find("repo-pr-back-to-list").is_none()
                && compact.find("repo-pr-queue-toggle").is_none(),
            "compact master-detail has no topbar queue controls"
        );
    }

    #[test]
    fn repository_pr_list_header_can_close_the_queue() {
        let mut runtime = render_sized(fixtures::repository_prs_detail, (1360.0, 860.0));
        runtime.update(|s, _| s.repo_pr_list_collapsed = false);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-pr-list").is_some());
        assert!(runtime.find("repo-pr-list-close").is_some());

        click(&mut runtime, "repo-pr-list-close");
        assert!(runtime.state.repo_pr_list_collapsed);
        assert!(runtime.find("repo-pr-list").is_none());
        assert!(
            runtime.find("pr-detail").is_some(),
            "closing the queue keeps the open pull request"
        );

        assert!(runtime.find("repo-pr-queue-rail").is_some());
        click(&mut runtime, "repo-pr-queue-rail");
        assert!(!runtime.state.repo_pr_list_collapsed);
        assert!(runtime.find("repo-pr-list").is_some());
        assert!(runtime.find("repo-pr-list-close").is_some());

        // A list-only workspace has nothing to fall back to, so it has no close action.
        let mut list_only = render_sized(fixtures::repository_prs, (1360.0, 860.0));
        list_only.update(|s, _| s.close_pr());
        list_only.frame(1.0 / 60.0);
        assert!(list_only.find("repo-pr-list").is_some());
        assert!(list_only.find("repo-pr-list-close").is_none());

        let compact = render_sized(fixtures::repository_prs_detail, (1040.0, 680.0));
        assert!(
            compact.find("repo-pr-list-close").is_none(),
            "compact master-detail has no side-by-side queue to close"
        );
    }

    #[test]
    fn compact_repository_pr_workspace_uses_master_detail() {
        let mut runtime = render_sized(fixtures::repository_prs, (1040.0, 680.0));
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(runtime.find("pr-detail").is_some());
        assert!(
            runtime.find("repo-pr-list").is_none(),
            "the picker is hidden while a PR is open at compact sizes"
        );

        assert!(
            runtime.find("repo-pr-queue-rail").is_some(),
            "compact detail keeps a left-edge queue handle"
        );
        assert!(
            runtime.find("repo-pr-back-to-list").is_none()
                && runtime.find("repo-pr-queue-toggle").is_none(),
            "compact detail has no topbar queue controls"
        );
        click_rail(&mut runtime, "repo-pr-queue-rail");
        assert!(runtime.state.selected_pr.is_none());
        assert!(runtime.find("repo-pr-list").is_some());
        assert!(runtime.find("pr-detail").is_none());
    }

    #[test]
    fn repository_pr_queue_collapses_and_resizes() {
        let mut runtime = render(fixtures::repository_prs);
        assert!(runtime.find("repo-pr-list").is_some());
        let start_width = runtime.state.repo_pr_list_width;

        let (x, y) = runtime.find("repo-pr-splitter").expect("splitter");
        runtime.pointer_down(x, y);
        runtime.pointer_move(x + 42.0, y);
        runtime.pointer_up(x + 42.0, y);
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.state.repo_pr_list_width > start_width,
            "dragging the splitter should widen the queue"
        );
        assert_eq!(
            runtime
                .state
                .db
                .pref("repo_pr_list_width")
                .expect("pref")
                .and_then(|value| value.parse::<f32>().ok()),
            Some(runtime.state.repo_pr_list_width)
        );

        click(&mut runtime, "repo-pr-list-close");
        assert!(runtime.state.repo_pr_list_collapsed);
        assert!(runtime.find("repo-pr-list").is_none());
        assert!(runtime.find("pr-detail").is_some());
        assert!(runtime.find("repo-pr-queue-rail").is_some());

        click(&mut runtime, "repo-pr-queue-rail");
        assert!(!runtime.state.repo_pr_list_collapsed);
        assert!(runtime.find("repo-pr-list").is_some());
        assert!(runtime.find("repo-pr-queue-rail").is_none());
    }

    #[test]
    fn repository_pr_detail_hides_the_repository_tab_header() {
        let runtime = render(fixtures::repository_prs);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(
            runtime.find("repo-dashboard").is_none(),
            "the repository header panel is replaced by the PR shell"
        );
        assert!(
            runtime.find("repo-detail-tabs").is_none(),
            "an opened PR uses its own shell tabs, not a repository tab row"
        );
        assert!(runtime.find("repo-tab-prs").is_none());
        assert!(runtime.find("repo-tab-files").is_none());
        assert!(runtime.find("repo-mode-switch").is_none());
        assert!(
            runtime.find("repo-pr-back-to-list").is_none()
                && runtime.find("repo-pr-queue-toggle").is_none(),
            "the topbar no longer carries PR queue controls"
        );
        assert!(runtime.find("pr-tabs").is_some());
        assert!(
            runtime.find("repo-pr-list").is_some(),
            "the workspace renders its own queue"
        );
        assert!(
            runtime.find("repo-pr-search").is_some(),
            "the workspace renders its own filter"
        );
    }

    #[test]
    fn repository_pr_workspace_defaults_to_open_and_filters_merged() {
        let mut runtime = render(fixtures::repository_prs);
        assert!(runtime.find("repo-detail-tabs").is_none());
        assert!(runtime.find("repo-pr-search").is_some());
        assert!(runtime.find("repo-pr-sort").is_some());
        assert_eq!(runtime.state.repo_pr_filter, state::RepoPrFilter::Open);
        assert!(runtime.find("repo-open-pr-31915").is_some());
        assert!(
            runtime.find("repo-merged-pr-31893").is_none(),
            "merged pull requests stay hidden by default"
        );
        assert_eq!(ui::prs::visible_prs(&runtime.state).len(), 1);

        let (x, y) = runtime.find("repo-pr-filter-all").expect("all filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.repo_pr_filter, state::RepoPrFilter::All);
        assert!(runtime.find("repo-open-pr-31915").is_some());
        assert!(runtime.find("repo-merged-pr-31893").is_some());

        let (x, y) = runtime
            .find("repo-pr-filter-merged")
            .expect("merged filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.repo_pr_filter, state::RepoPrFilter::Merged);
        assert!(runtime.find("repo-open-pr-31915").is_none());
        assert!(runtime.find("repo-merged-pr-31893").is_some());
        assert!(
            ui::prs::visible_prs(&runtime.state)
                .iter()
                .all(|pr| pr.is_merged()),
            "keyboard navigation follows the active section filter"
        );

        let (x, y) = runtime.find("repo-pr-filter-open").expect("open filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-open-pr-31915").is_some());
        assert!(runtime.find("repo-merged-pr-31893").is_none());

        runtime.update(|state, _| {
            state.repo_pr_filter = state::RepoPrFilter::All;
            state.repo_pr_search = rune::TextEdit::new("PROJ-41851");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-open-pr-31915").is_some());
        assert!(
            runtime.find("filter-hit-repo-pr-queue").is_some(),
            "the repository queue search paints the matching row"
        );

        runtime.update(|state, _| {
            state.repo_pr_search = rune::TextEdit::new("no such pull request");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("repo-pr-clear-filters").is_some());
        assert!(runtime.find("repo-open-pr-31915").is_none());
        assert!(
            ui::prs::visible_prs(&runtime.state).is_empty(),
            "keyboard navigation cannot select a filtered-out pull request"
        );

        let (x, y) = runtime
            .find("repo-pr-clear-filters")
            .expect("clear filters");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.repo_pr_filter,
            state::RepoPrFilter::Open,
            "clearing filters returns to the open-only default"
        );
        assert!(runtime.state.repo_pr_search.text.is_empty());
        assert!(runtime.find("repo-open-pr-31915").is_some());
        assert!(runtime.find("repo-merged-pr-31893").is_none());
        assert_eq!(ui::prs::visible_prs(&runtime.state).len(), 1);

        let (x, y) = runtime.find("repo-pr-sort").expect("sort toggle");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.repo_pr_sort, state::RepoPrSort::Title);
    }

    #[test]
    fn repository_files_tab_renders_the_source_browser() {
        let runtime = render(fixtures::repository_files);
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert!(runtime.find("repo-detail-tabs").is_none());
        assert!(runtime.find("repo-mode-switch").is_some());
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert!(runtime.find("repo-explorer").is_some());
        assert!(
            runtime.find("repo-open-pr-31915").is_none(),
            "the files tab does not render the pull-request panels"
        );
        assert!(runtime.find("repo-pr-list").is_none());
    }

    #[test]
    fn dashboard_uses_the_topbar_as_its_only_page_heading() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::dashboard, size);
            assert_topbar(
                &runtime,
                "Dashboard",
                &["Active releases", "favourites", "my pull requests"],
            );
            assert!(runtime.find("dashboard-focus").is_some());
            assert!(runtime.find("dashboard-active-releases").is_some());
            assert!(runtime.find("dashboard-favourites").is_some());
            assert!(runtime.find("dashboard-my-prs").is_some());

            let mut empty = render_sized(fixtures::dashboard, size);
            empty.update(|state, _| state.selected.clear());
            empty.frame(0.0);
            assert_topbar(&empty, "Dashboard", &["no projects monitored"]);
        }
    }

    #[test]
    fn pull_request_inbox_and_detail_use_the_topbar_as_their_page_heading() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests, size);
            let total = runtime.state.all_open_prs().len() + runtime.state.all_merged_prs().len();
            let total_label = format!("{total} pull requests");
            assert_topbar(
                &runtime,
                "Pull requests",
                &[&total_label, "awaiting review"],
            );
            assert!(
                runtime.find("pr-back-to-list").is_some(),
                "an opened PR owns the page and keeps a list back path at {size:?}"
            );
            assert!(
                runtime.find("pr-inbox-list").is_none(),
                "the inbox list yields to the opened PR at {size:?}"
            );
            assert!(runtime.find("pr-detail").is_some());

            runtime.update(|state, _| state.close_pr());
            runtime.frame(0.0);
            assert!(runtime.find("pr-detail").is_none());
            assert!(runtime.find("pr-inbox-list").is_some());
            assert_topbar(&runtime, "Pull requests", &[&total_label]);
        }
    }

    #[test]
    fn pipelines_overview_and_selected_pipeline_keep_one_page_heading() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::pipelines_overview, size);
            let total = runtime.state.all_pipelines().len();
            let total_label = format!("{total} pipelines");
            assert_topbar(&runtime, "Pipelines", &[&total_label, "running", "failed"]);
            assert!(runtime.find("pipeline-runs").is_some());

            let runtime = render_sized(fixtures::pipelines_detail, size);
            assert_topbar(&runtime, "Pipelines", &[&total_label, "running", "failed"]);
            assert!(runtime.find("pipeline-detail").is_some());
        }
    }

    #[test]
    fn pipeline_run_detail_moves_its_identity_into_the_topbar() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::pipelines, size);
            let run = runtime
                .state
                .run_view
                .as_ref()
                .and_then(|view| view.detail.as_ref())
                .map(|detail| &detail.run)
                .expect("fixture run");
            let build_label = format!("#{}", run.build_number);
            assert_topbar(
                &runtime,
                &run.pipeline_name,
                &[&run.org_name, &run.project, &build_label],
            );
            assert!(runtime.find("screen-run").is_some());
            assert!(runtime.find("run-again").is_some());
        }
    }

    #[test]
    fn repository_list_moves_its_counts_into_the_topbar() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_files, size);
            runtime.update(|state, _| state.close_repo_detail());
            runtime.frame(0.0);
            assert!(runtime.state.selected_repo.is_none());
            assert!(runtime.find("repo-detail-tabs").is_none());
            assert!(runtime.find("repo-mode-switch").is_none());
            let projects = runtime.state.scoped_projects().len();
            let repos: usize = runtime
                .state
                .scoped_projects()
                .iter()
                .filter_map(|project| runtime.state.snapshot(&project.org_url, &project.name))
                .map(|snapshot| snapshot.repos.len())
                .sum();
            let projects_label = format!("{projects} projects");
            let repos_label = format!("{repos} repositories");
            assert_topbar(&runtime, "Repositories", &[&repos_label, &projects_label]);
            assert!(runtime.find("screen-repositories").is_some());
        }
    }

    #[test]
    fn platform_releases_list_uses_the_topbar_summary() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::releases, size);
            let total = runtime.state.releases.releases.len();
            let total_label = format!("{total} releases");
            assert_topbar(
                &runtime,
                "Platform releases",
                &[&total_label, "stable", "candidate", "warnings"],
            );
            assert!(runtime.find("screen-releases").is_some());
            assert!(runtime.find("release-list").is_some());
        }
    }

    #[test]
    fn platform_release_detail_keeps_the_section_title_and_version_context() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::releases_detail, size);
            let version = runtime
                .state
                .selected_release
                .clone()
                .expect("selected release");
            let version_label = format!("v{version}");
            assert_topbar(
                &runtime,
                "Platform releases",
                &[&version_label, "ReleaseTracker evidence"],
            );
            assert!(runtime.find("screen-release-detail").is_some());
            assert!(runtime.find("release-header").is_some());
        }
    }

    #[test]
    fn repository_files_show_the_repository_in_the_topbar_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::repository_files, size);
            assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
            assert!(runtime.find("repo-explorer").is_some());
            assert_repository_identity_in_topbar(&runtime);
        }
    }

    #[test]
    fn repository_pull_requests_show_the_repository_in_the_topbar_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_prs, size);
            assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
            assert!(runtime.find("pr-detail").is_some());
            assert_repository_identity_in_topbar(&runtime);

            runtime.update(|state, _| {
                state.selected_pr = None;
                state.pr_detail = None;
            });
            runtime.frame(0.0);
            assert!(runtime.find("repo-pr-list").is_some());
            assert!(runtime.find("pr-detail").is_none());
            assert_repository_identity_in_topbar(&runtime);
        }
    }

    #[test]
    fn connection_views_are_rest_only() {
        let setup = render(fixtures::onboarding);
        assert!(setup.find("rest-connection").is_some());
        assert!(setup.find("setup-auth-azure-cli").is_some());
        assert!(setup.find("setup-auth-pat").is_some());
        assert!(setup.find("setup-steps").is_some());
        assert!(setup.find("setup-sign-in").is_some());
        assert!(setup.find("source-cli").is_none());
        assert!(setup.find("source-rest").is_none());

        let settings = render(fixtures::settings_connections);
        assert!(settings.find("rest-connection").is_some());
        assert!(settings.find("settings-auth-azure-cli").is_some());
        assert!(settings.find("settings-auth-pat").is_some());
        assert!(settings.find("source-cli").is_none());
        assert!(settings.find("source-rest").is_none());

        let general = render(fixtures::settings);
        assert!(general.find("settings-appearance").is_some());
        assert!(general.find("rest-connection").is_none());
    }

    #[test]
    fn onboarding_steps_advance_to_repository_selection() {
        let checking = render(fixtures::onboarding_checking);
        assert!(checking.find("setup-checking").is_some());

        let organization = render(fixtures::onboarding_organization);
        assert!(organization.find("org-input").is_some());
        assert_eq!(
            organization.state.org_form.input.text, "https://dev.azure.com/contoso",
            "the default organization URL is prefilled"
        );

        let mut setup = render(fixtures::onboarding);
        assert_eq!(setup.state.setup_step, crate::state::SetupStep::SignIn);
        click(&mut setup, "setup-continue");
        assert_eq!(
            setup.state.setup_step,
            crate::state::SetupStep::Organization
        );
        assert!(setup.find("setup-organization").is_some());
        assert!(setup.find("org-input").is_some());
        assert!(setup.find("setup-step-organization").is_some());

        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let repos = render_sized(fixtures::onboarding_repositories, size);
            assert!(repos.find("setup-repositories").is_some());
            assert!(repos.find("setup-repos-all").is_some());
            assert!(repos.find("setup-repo-Platform-Catalog").is_some());
            assert!(repos.find("setup-continue").is_some());
        }

        let mut repos = render(fixtures::onboarding_repositories);
        click(&mut repos, "setup-repo-Platform-Catalog/leading/checkbox");
        let platform = repos
            .state
            .setup_repos
            .iter()
            .find(|group| group.project == "Platform")
            .expect("Platform repositories");
        assert!(!platform.chosen.contains("Catalog"));
        click(&mut repos, "setup-repos-all");
        assert!(
            repos
                .state
                .setup_repos
                .iter()
                .all(|group| group.chosen.len() == group.repos.len()),
            "Select all checks every repository"
        );
    }

    #[test]
    fn setup_repository_tree_is_tri_state_keyboard_driven_and_fits_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::onboarding_repositories, size);
            assert!(runtime.find("setup-repo-tree").is_some(), "{size:?}");
            assert!(
                runtime.find("setup-repo-Platform-Catalog").is_some(),
                "{size:?}"
            );
            assert!(runtime.find("setup-project-Platform").is_some(), "{size:?}");
            assert!(
                runtime.find("setup-repo-Web-Storefront").is_some(),
                "{size:?}"
            );
            let card = keyed_rect(&runtime, "setup-repositories");
            let tree = keyed_rect(&runtime, "setup-repo-tree");
            assert!(
                tree[0] >= card[0] && tree[0] + tree[2] <= card[0] + card[2],
                "{size:?}: the repository tree stays inside its card: {tree:?} in {card:?}"
            );
            assert!(
                card[0] >= 0.0 && card[0] + card[2] <= size.0,
                "{size:?}: the card does not overflow the window: {card:?}"
            );
            assert_eq!(
                runtime.state.setup_repos_seq, 0,
                "{size:?}: rendering the chooser never starts a repository read"
            );
        }

        let mut runtime = render(fixtures::onboarding_repositories);
        // Collapsing the project branch unmounts its repository leaves.
        click(&mut runtime, "setup-project-Platform");
        assert!(
            !runtime
                .state
                .setup_repo_tree
                .is_expanded("setup-project-Platform"),
            "clicking a branch collapses it"
        );
        assert!(runtime.find("setup-repo-Platform-Catalog").is_none());
        click(&mut runtime, "setup-project-Platform");
        assert!(
            runtime
                .state
                .setup_repo_tree
                .is_expanded("setup-project-Platform")
        );

        // Space on the focused project row toggles the whole group.
        runtime.update(|_, tx| tx.focus("setup-repo-tree", false));
        runtime.frame(1.0 / 60.0);
        press(&mut runtime, plain_key(rune::Key::Home));
        press(&mut runtime, plain_key(rune::Key::Text(" ".into())));
        assert!(
            runtime
                .state
                .setup_repos
                .iter()
                .find(|group| group.project == "Platform")
                .is_some_and(|group| group.chosen.is_empty()),
            "Space clears the whole project while its branch owns the cursor"
        );
        press(&mut runtime, plain_key(rune::Key::Text(" ".into())));
        assert!(
            runtime
                .state
                .setup_repos
                .iter()
                .find(|group| group.project == "Platform")
                .is_some_and(|group| group.chosen.len() == group.repos.len()),
            "Space again checks every repository below it"
        );

        // Arrow keys then Space reach the repository leaves, and a partly chosen project
        // reports an indeterminate checkbox with an updated count.
        press(&mut runtime, plain_key(rune::Key::Down));
        press(&mut runtime, plain_key(rune::Key::Text(" ".into())));
        assert_eq!(
            runtime.state.setup_tree_checked("setup-project-Platform"),
            None,
            "two of three checked reads as mixed"
        );
        assert!(text_in_keyed_row(
            &runtime,
            "2 of 3",
            "setup-project-Platform"
        ));
        press(&mut runtime, plain_key(rune::Key::Down));
        press(&mut runtime, plain_key(rune::Key::Text(" ".into())));
        let chosen: Vec<&str> = runtime
            .state
            .setup_repos
            .iter()
            .find(|group| group.project == "Platform")
            .map(|group| group.chosen.iter().map(String::as_str).collect::<Vec<_>>())
            .expect("Platform repositories");
        assert_eq!(
            chosen,
            ["Shared"],
            "Down reached GatewayApi and Space cleared it"
        );

        // The leading checkbox toggles the same state.
        click(&mut runtime, "setup-repo-Platform-Catalog/leading/checkbox");
        assert_eq!(
            runtime.state.setup_tree_checked("setup-project-Platform"),
            None
        );
        let chosen: Vec<&str> = runtime
            .state
            .setup_repos
            .iter()
            .find(|group| group.project == "Platform")
            .map(|group| group.chosen.iter().map(String::as_str).collect::<Vec<_>>())
            .expect("Platform repositories");
        assert_eq!(chosen.len(), 2, "the checkbox check adds Catalog back");

        // The global actions keep working on the tree's selection.
        click(&mut runtime, "setup-repos-none");
        assert!(
            runtime
                .state
                .setup_repos
                .iter()
                .all(|group| group.chosen.is_empty()),
            "Clear unchecks every repository"
        );
    }

    #[test]
    fn onboarding_organization_prefills_the_cli_default_and_the_pat_base_url() {
        // CLI sign-in carries the discovered default organization into the field on entry.
        let mut cli = render(fixtures::onboarding);
        cli.update(|state, _| {
            state.auth_method = crate::az_rest::AuthMethod::AzureCli;
            state.org_form.input = rune::TextEdit::default();
            state.org_form.prefilled = None;
            state.env.default_org = Some("https://dev.azure.com/contoso".into());
        });
        click(&mut cli, "setup-continue");
        assert_eq!(cli.state.setup_step, crate::state::SetupStep::Organization);
        assert_eq!(
            cli.state.org_form.input.text, "https://dev.azure.com/contoso",
            "the CLI default organization is prefilled automatically"
        );
        assert!(cli.find("org-input").is_some());
        assert!(cli.take_url_requests().is_empty());

        // PAT sign-in has no default organization: prefill the portal root to append to.
        let mut pat = render(fixtures::onboarding_pat);
        pat.update(|state, _| {
            state.env.logged_in = true;
            state.org_form.input = rune::TextEdit::default();
            state.org_form.prefilled = None;
        });
        pat.frame(0.0);
        click(&mut pat, "setup-continue");
        assert_eq!(pat.state.setup_step, crate::state::SetupStep::Organization);
        assert_eq!(pat.state.org_form.input.text, crate::az::DEVOPS_BASE_URL);
        assert!(pat.find("org-input").is_some());
        assert!(pat.take_url_requests().is_empty());
    }

    #[test]
    fn onboarding_organization_keeps_user_input_when_a_probe_lands() {
        let mut runtime = render(fixtures::onboarding_organization);
        assert_eq!(
            runtime.state.org_form.input.text,
            "https://dev.azure.com/contoso"
        );
        runtime.update(|state, _| {
            let env = crate::model::Environment {
                installed: true,
                logged_in: true,
                default_org: Some("https://dev.azure.com/fabrikam".into()),
                ..crate::model::Environment::default()
            };
            let seq = state.env_probe_seq;
            let method = state.auth_method;
            state.apply(state::Msg::Environment { seq, method, env });
        });
        assert_eq!(
            runtime.state.org_form.input.text, "https://dev.azure.com/contoso",
            "an async probe must not overwrite text the user typed"
        );
        assert!(runtime.take_url_requests().is_empty());
    }

    #[test]
    fn onboarding_bare_base_url_shows_an_error_without_fetching() {
        let mut runtime = render(fixtures::onboarding_pat);
        runtime.update(|state, _| {
            state.setup_step = crate::state::SetupStep::Organization;
            state.org_form.input = rune::TextEdit::new(crate::az::DEVOPS_BASE_URL);
            state.org_form.prefilled = Some(crate::az::DEVOPS_BASE_URL.to_string());
        });
        runtime.frame(0.0);
        click(&mut runtime, "setup-continue");
        let error = runtime
            .state
            .org_form
            .error
            .as_deref()
            .expect("the bare base URL is rejected");
        assert!(
            error.contains("organization name"),
            "unexpected error: {error}"
        );
        assert!(!runtime.state.org_form.loading);
        assert!(runtime.state.org_form.org.is_none());
        assert!(runtime.state.org_form.projects.is_empty());
    }

    #[test]
    fn personal_access_token_views_render_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let setup = render_sized(fixtures::onboarding_pat, size);
            assert!(setup.find("setup-auth-pat").is_some());
            assert!(setup.find("setup-pat-input").is_some());
            assert!(setup.find("setup-pat-save").is_some());
            assert!(setup.find("setup-pat-help").is_some());
            assert!(
                setup.find("setup-cli-install-guide").is_none(),
                "the PAT view must not render CLI setup controls"
            );

            let settings = render_sized(fixtures::settings_connections_pat, size);
            assert!(settings.find("settings-auth-pat").is_some());
            assert!(settings.find("settings-pat-input").is_some());
            assert!(settings.find("settings-pat-save").is_some());
            assert!(settings.find("settings-pat-clear").is_some());
            assert!(has_text(&settings, "Token: OS keychain"));
        }
    }

    #[test]
    fn onboarding_links_open_the_guides_not_install_scripts() {
        let mut setup = render(fixtures::onboarding_cli_missing);
        let urls = click_and_take_urls(&mut setup, "setup-cli-install-guide");
        let expected = if cfg!(windows) {
            "https://learn.microsoft.com/cli/azure/install-azure-cli-windows"
        } else if cfg!(target_os = "macos") {
            "https://learn.microsoft.com/cli/azure/install-azure-cli-macos"
        } else {
            "https://learn.microsoft.com/cli/azure/install-azure-cli-linux"
        };
        assert_eq!(urls, vec![expected.to_string()]);
        assert!(!urls.iter().any(|url| url.contains("aka.ms")));

        let mut pat = render(fixtures::onboarding_pat);
        let urls = click_and_take_urls(&mut pat, "setup-pat-help");
        assert_eq!(
            urls,
            vec![
                "https://learn.microsoft.com/en-us/azure/devops/organizations/accounts/use-personal-access-tokens-to-authenticate"
                    .to_string()
            ]
        );

        let mut settings = render(fixtures::settings_connections_pat);
        let urls = click_and_take_urls(&mut settings, "setup-pat-help");
        assert_eq!(
            urls,
            vec!["https://dev.azure.com/contoso/_usersSettings/tokens?devbridge=web".to_string()]
        );
    }

    #[test]
    fn welcome_modal_appears_after_repository_selection() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::onboarding_repositories, size);
            assert!(runtime.find("setup-welcome-modal").is_none());

            // The compact setup page scrolls; invoke the same action the Start monitoring
            // button runs so both sizes exercise the completion path.
            runtime.update(|state, _| state.setup_continue());
            settle(&mut runtime);

            assert_eq!(runtime.state.screen, Screen::Dashboard, "{size:?}");
            assert!(runtime.state.setup_welcome.open, "{size:?}");
            assert!(runtime.state.welcome_seen, "{size:?}");
            assert!(runtime.find("setup-welcome-modal").is_some(), "{size:?}");
            assert!(runtime.find("setup-welcome-summary").is_some(), "{size:?}");
            assert!(runtime.find("setup-welcome-save").is_some(), "{size:?}");
            assert!(runtime.find("setup-welcome-skip").is_some(), "{size:?}");
            assert!(
                runtime.find("dashboard-welcome").is_none(),
                "the old Dashboard welcome card must not return"
            );
            assert!(
                runtime.find("setup-welcome-jira-url").is_none(),
                "optional Jira fields stay off until the user opts in"
            );
        }
    }

    #[test]
    fn welcome_modal_skip_dismisses_without_network_or_saved_connections() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::setup_welcome, size);
            assert!(runtime.find("setup-welcome-modal").is_some());
            assert!(runtime.find("setup-welcome-jira-toggle").is_some());
            assert!(runtime.find("setup-welcome-release-toggle").is_some());

            click(&mut runtime, "setup-welcome-skip");
            settle(&mut runtime);

            assert!(runtime.find("setup-welcome-modal").is_none(), "{size:?}");
            assert!(!runtime.state.setup_welcome.open, "{size:?}");
            assert!(runtime.state.welcome_seen, "{size:?}");
            assert_eq!(
                runtime
                    .state
                    .db
                    .pref("welcome_seen")
                    .expect("welcome pref")
                    .as_deref(),
                Some("1")
            );
            assert!(
                runtime
                    .state
                    .db
                    .pref("jira_url")
                    .expect("jira pref")
                    .is_none(),
                "skip must not write Jira settings"
            );
            assert!(
                runtime
                    .state
                    .db
                    .pref("release_tracker_url")
                    .expect("release pref")
                    .is_none(),
                "skip must not write ReleaseTracker settings"
            );
            assert!(
                runtime.take_url_requests().is_empty(),
                "dismissing the welcome must not open anything"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "dismissing the welcome must not start a worker"
            );
        }
    }

    #[test]
    fn welcome_modal_saves_optional_connections_through_settings_paths() {
        let mut runtime = render_sized(fixtures::setup_welcome_configured, (1360.0, 860.0));
        assert!(runtime.find("setup-welcome-jira-url").is_some());
        assert!(runtime.find("setup-welcome-jira-email").is_some());
        assert!(runtime.find("setup-welcome-jira-token").is_some());
        assert!(runtime.find("setup-welcome-release-url").is_some());
        assert!(runtime.find("setup-welcome-release-components").is_some());

        click(&mut runtime, "setup-welcome-save");
        settle(&mut runtime);

        assert!(!runtime.state.setup_welcome.open);
        assert!(runtime.find("setup-welcome-modal").is_none());
        let db = &runtime.state.db;
        assert_eq!(
            db.pref("jira_url").unwrap().as_deref(),
            Some("https://contoso.atlassian.net")
        );
        assert_eq!(
            db.pref("jira_email").unwrap().as_deref(),
            Some("alex@contoso.com")
        );
        assert_eq!(db.pref("jira_projects").unwrap().as_deref(), Some("PROJ"));
        assert_eq!(
            db.pref("jira_enabled").unwrap().as_deref(),
            Some("1"),
            "saving Jira from the welcome follows the same enabled preference"
        );
        assert_eq!(
            db.pref("release_tracker_url").unwrap().as_deref(),
            Some("https://releases.contoso.com")
        );
        assert_eq!(
            db.pref("jira_platform_components").unwrap().as_deref(),
            Some("Platform, Edge")
        );
        assert!(
            runtime.state.jira.token.text.is_empty(),
            "a draft token is cleared from the form after save/dismiss"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "tests never start a Jira network test"
        );
        assert!(runtime.take_url_requests().is_empty());
    }

    #[test]
    fn welcome_modal_escape_skips_without_network_work() {
        let mut runtime = render_sized(fixtures::setup_welcome, (1040.0, 680.0));
        assert!(runtime.find("setup-welcome-modal").is_some());
        press(&mut runtime, plain_key(rune::Key::Escape));
        settle(&mut runtime);
        assert!(!runtime.state.setup_welcome.open);
        assert!(runtime.find("setup-welcome-modal").is_none());
        assert!(runtime.take_url_requests().is_empty());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn welcome_modal_requires_a_complete_jira_connection_when_enabled() {
        let mut runtime = render_sized(fixtures::setup_welcome, (1040.0, 680.0));
        click(&mut runtime, "setup-welcome-jira-toggle");
        runtime.update(|state, _| {
            state.jira.base_url = rune::TextEdit::new("https://contoso.atlassian.net");
            state.jira.email = rune::TextEdit::default();
        });
        runtime.update(|state, _| state.save_setup_welcome());
        settle(&mut runtime);

        assert!(runtime.find("setup-welcome-error").is_some());
        assert!(runtime.state.setup_welcome.open, "the form stays open");
        assert!(runtime.state.db.pref("jira_url").unwrap().is_none());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn tips_modal_follows_the_welcome_and_dismisses_without_network_work() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::setup_welcome, size);
            click(&mut runtime, "setup-welcome-skip");
            settle(&mut runtime);

            assert!(runtime.state.show_setup_tips, "{size:?}");
            assert!(runtime.find("setup-tips-modal").is_some(), "{size:?}");
            assert!(runtime.find("setup-tips-dismiss").is_some(), "{size:?}");
            assert_eq!(
                runtime
                    .state
                    .db
                    .pref("setup_tips_seen")
                    .expect("tips pref")
                    .as_deref(),
                Some("1")
            );

            click(&mut runtime, "setup-tips-dismiss");
            settle(&mut runtime);
            assert!(!runtime.state.show_setup_tips, "{size:?}");
            assert!(runtime.find("setup-tips-modal").is_none(), "{size:?}");
            assert!(
                runtime.take_url_requests().is_empty(),
                "tips and their dismissal must not open anything"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "tips and their dismissal must not start a worker"
            );
        }
    }

    #[test]
    fn tips_modal_renders_from_the_fixture_scene() {
        let mut runtime = render_sized(fixtures::setup_tips, (1040.0, 680.0));
        assert!(runtime.find("setup-tips-modal").is_some());
        assert!(runtime.find("setup-tips-dismiss").is_some());
        assert!(runtime.state.shared.drain().is_empty());

        press(&mut runtime, plain_key(rune::Key::Escape));
        settle(&mut runtime);
        assert!(!runtime.state.show_setup_tips);
        assert!(runtime.find("setup-tips-modal").is_none());
        assert!(runtime.take_url_requests().is_empty());
    }

    #[test]
    fn tips_modal_can_open_the_full_shortcut_sheet() {
        let mut runtime = render_sized(fixtures::setup_tips, (1360.0, 860.0));
        assert!(runtime.find("setup-tips-all").is_some());
        click(&mut runtime, "setup-tips-all");
        settle(&mut runtime);
        assert!(!runtime.state.show_setup_tips);
        assert!(runtime.state.shortcuts_open);
        assert!(runtime.take_url_requests().is_empty());
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn removing_an_organization_asks_for_confirmation() {
        let mut runtime = render(fixtures::org_form);
        let (x, y) = runtime.find("remove-org").expect("remove organization");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.confirm_remove_org.is_some());
        assert!(runtime.find("remove-org-modal").is_some());

        // Cancelling keeps the organization.
        runtime.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.confirm_remove_org.is_none());
        assert!(runtime.state.orgs.iter().any(|org| org.name == "contoso"));

        let (x, y) = runtime.find("remove-org").expect("remove organization");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        let (x, y) = runtime.find("confirm-remove-org").expect("confirm removal");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.orgs.iter().any(|org| org.name == "contoso"));
        assert!(
            !runtime
                .state
                .projects
                .iter()
                .any(|project| project.org_name == "contoso")
        );
        assert!(
            !runtime
                .state
                .selected
                .iter()
                .any(|key| key.contains("contoso"))
        );
    }

    fn plain_key(key: rune::Key) -> rune::KeyEvent {
        rune::KeyEvent {
            key,
            mods: rune::Mods::default(),
        }
    }

    fn command_key(c: char) -> rune::KeyEvent {
        rune::KeyEvent {
            key: rune::Key::Command(c),
            mods: rune::Mods {
                cmd: true,
                ..rune::Mods::default()
            },
        }
    }

    fn command_shift_key(c: char) -> rune::KeyEvent {
        rune::KeyEvent {
            key: rune::Key::Text(c.to_string()),
            mods: rune::Mods {
                cmd: true,
                shift: true,
                ..rune::Mods::default()
            },
        }
    }

    /// The platform `mod`-modified key for the sidebar chord (`⌘B` on macOS, `Ctrl+B` elsewhere).
    fn mod_b_key() -> rune::KeyEvent {
        if cfg!(target_os = "macos") {
            command_key('b')
        } else {
            rune::KeyEvent {
                key: rune::Key::Text("b".into()),
                mods: rune::Mods {
                    ctrl: true,
                    ..rune::Mods::default()
                },
            }
        }
    }

    fn open_palette(runtime: &mut Runtime<State>) {
        runtime.key(command_key('k'));
        runtime.frame(1.0 / 60.0);
    }

    fn type_in_palette(runtime: &mut Runtime<State>, text: &str) {
        for ch in text.chars() {
            runtime.key(plain_key(rune::Key::Text(ch.to_string())));
            runtime.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn command_palette_opens_with_mod_k_and_focuses_its_search_field() {
        let mut runtime = render(fixtures::dashboard);
        assert!(runtime.find("palette").is_none());
        open_palette(&mut runtime);

        assert!(runtime.state.palette_open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(runtime.find("palette").is_some());
        assert!(runtime.find("palette-panel").is_some());
        assert!(runtime.find("palette-input").is_some());
        assert!(
            runtime.state.palette.focused,
            "the palette search field should take focus when the palette opens"
        );
        assert!(
            !runtime.state.search.focused,
            "⌘K should no longer focus the page filter"
        );
        assert!(runtime.find("palette-command-dashboard").is_some());
    }

    #[test]
    fn typing_in_the_palette_filters_cached_repositories_and_pull_requests() {
        let mut runtime = render(fixtures::dashboard);
        open_palette(&mut runtime);
        type_in_palette(&mut runtime, "catalog");

        assert_eq!(runtime.state.palette.text, "catalog");
        assert!(runtime.find("palette-repo-repo-catalog").is_some());
        assert!(runtime.find("palette-pr-platform-31915-2").is_some());
        assert_eq!(
            runtime.state.palette_index, 0,
            "typing should reset the highlighted row"
        );
        assert!(runtime.find("palette-command-settings").is_none());
    }

    #[test]
    fn command_palette_opens_from_the_focused_page_filter() {
        let mut runtime = render(fixtures::dashboard);
        let (x, y) = runtime.find("search").expect("page filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.search.focused);

        runtime.key(command_key('k'));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.palette_open);
        assert!(runtime.state.palette.focused);
        assert!(!runtime.state.search.focused);
    }

    #[test]
    fn palette_stays_open_with_an_empty_state_and_enter_is_a_no_op() {
        let mut runtime = render(fixtures::dashboard);
        open_palette(&mut runtime);
        type_in_palette(&mut runtime, "zzzz-nothing");
        assert!(runtime.find("palette-results").is_some());
        assert!(runtime.find("palette-command-dashboard").is_none());

        runtime.key(plain_key(rune::Key::Enter));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.palette_open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
    }

    #[test]
    fn selecting_a_repository_result_navigates_there_and_records_history() {
        let mut runtime = render(fixtures::dashboard);
        let repo = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| repo.name == "Catalog")
            .cloned()
            .expect("fixture repository");
        open_palette(&mut runtime);
        type_in_palette(&mut runtime, "catalog");

        let (x, y) = runtime
            .find(&format!("palette-repo-{}", repo.id))
            .expect("palette repository row");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);

        assert!(!runtime.state.palette_open);
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(
            runtime.state.selected_repo.as_deref(),
            Some(repo.key().as_str())
        );
        assert!(runtime.state.can_go_back());
    }

    #[test]
    fn enter_runs_the_highlighted_result() {
        let mut runtime = render(fixtures::repositories);
        open_palette(&mut runtime);
        // With no query the first row is Dashboard.
        runtime.key(plain_key(rune::Key::Enter));
        runtime.frame(1.0 / 60.0);

        assert!(!runtime.state.palette_open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
    }

    #[test]
    fn escape_closes_the_palette_without_changing_the_screen() {
        let mut runtime = render(fixtures::dashboard);
        open_palette(&mut runtime);
        type_in_palette(&mut runtime, "gateway");

        runtime.key(plain_key(rune::Key::Escape));
        runtime.frame(1.0 / 60.0);

        assert!(!runtime.state.palette_open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(runtime.state.palette.text.is_empty());
        assert!(runtime.find("palette").is_none());
    }

    #[test]
    fn selecting_a_command_executes_it_and_closes_the_palette() {
        let mut runtime = render(fixtures::dashboard);
        open_palette(&mut runtime);
        type_in_palette(&mut runtime, "settings");

        let (x, y) = runtime
            .find("palette-command-settings")
            .expect("settings command");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);

        assert!(!runtime.state.palette_open);
        assert!(runtime.state.settings_open);
        assert!(runtime.find("settings-modal").is_some());
    }

    #[test]
    fn arrow_keys_move_the_palette_selection_and_navigation_shortcuts_stay_contained() {
        let mut runtime = render(fixtures::dashboard);
        open_palette(&mut runtime);
        assert_eq!(runtime.state.palette_index, 0);

        runtime.key(plain_key(rune::Key::Down));
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.palette_index, 1);
        runtime.key(plain_key(rune::Key::Up));
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.palette_index, 0);

        // ⌘2 must not navigate while the palette owns the keyboard.
        runtime.key(command_key('2'));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.palette_open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
    }

    #[test]
    fn palette_results_scroll_at_the_minimum_window_size() {
        let mut runtime = render_sized(fixtures::palette_empty, (1040.0, 680.0));
        let before = runtime
            .presented("palette-command-dashboard")
            .expect("first palette row")
            .0[1];
        runtime.pointer_move(520.0, 360.0);
        runtime.wheel(520.0, 360.0, -240.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
        let after = runtime
            .presented("palette-command-dashboard")
            .expect("first palette row")
            .0[1];
        assert!(
            after < before - 20.0,
            "the palette list should scroll: {before} -> {after}"
        );
        // The panel itself stays put while the list scrolls.
        let panel = runtime.presented("palette-panel").expect("panel").0;
        assert!(
            panel[1] >= 0.0 && panel[1] + panel[3] <= 680.0,
            "the palette must fit the minimum window: {panel:?}"
        );
    }

    #[test]
    fn platform_releases_is_primary_navigation_four() {
        let mut runtime = render(fixtures::dashboard);
        let (x, y) = runtime
            .find("nav-Platform releases")
            .expect("platform releases nav item");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::Releases);
        assert!(runtime.find("screen-releases").is_some());

        let mut runtime = render(fixtures::dashboard);
        runtime.key(command_key('4'));
        runtime.frame(1.0 / 60.0);
        assert_eq!(runtime.state.screen, Screen::Releases);
        assert!(runtime.state.can_go_back());
    }

    #[test]
    fn releases_detail_groups_pull_requests_by_service() {
        let list = render(fixtures::releases);
        assert_eq!(list.state.screen, Screen::Releases);
        assert!(
            !list.state.releases.loading,
            "fixture releases should render without a background refresh"
        );
        assert!(list.find("release-2.9.0").is_some());

        let mut runtime = render(fixtures::releases_detail);
        assert_eq!(runtime.state.screen, Screen::Releases);
        assert_eq!(runtime.state.selected_release.as_deref(), Some("2.9.0"));
        assert!(runtime.find("release-header").is_some());
        assert!(runtime.find("release-detail-tabs").is_some());
        assert!(runtime.find("release-service-matrix").is_some());
        assert!(runtime.find("release-service-groups").is_some());
        for index in 0..3 {
            assert!(
                runtime
                    .find(&format!("release-service-body-{index}"))
                    .is_some(),
                "services with PR/Jira evidence start expanded"
            );
        }
        assert!(
            runtime.find("release-service-body-3").is_none(),
            "a service with no PR/Jira evidence starts collapsed"
        );
        assert!(runtime.find("release-service-0").is_some());
        assert!(runtime.find("release-service-1").is_some());
        assert!(runtime.find("release-service-2").is_some());
        assert!(
            runtime.find("release-service-3").is_some(),
            "a service with no PR still gets an evidence group"
        );

        // Each service card has a Jira-issues section and a no-Jira PR section.
        assert!(has_text(&runtime, "CATALOG API"));
        assert!(has_text(&runtime, "Fix 2.9.0 · v1.10.2 → v1.10.2"));
        assert!(runtime.find("release-service-body-0").is_some());
        assert!(runtime.find("release-service-jira-section-0").is_some());
        assert!(runtime.find("release-service-no-jira-section-0").is_some());
        assert!(runtime.find("release-service-jira-0-PROJ-42007").is_some());
        assert!(
            runtime
                .find("release-service-jira-no-pr-0-PROJ-42007")
                .is_some(),
            "a service-level Jira reference without a PR is explicit"
        );
        assert!(runtime.find("release-service-jira-0-PROJ-41851").is_some());
        assert!(runtime.find("release-service-jira-0-PROJ-43010").is_some());
        assert!(
            runtime
                .find("release-service-jira-pr-0-PROJ-41851-29840")
                .is_some(),
            "the Jira issue pairs with its service PR"
        );
        assert!(
            runtime
                .find("release-service-jira-pr-0-PROJ-43010-29850")
                .is_some()
        );
        assert!(has_text(&runtime, "feat: PROJ-41851 catalog pagination"));
        assert!(has_text(
            &runtime,
            "feat: PROJ-43010 checkout pricing preview"
        ));
        assert!(runtime.find("release-service-no-jira-pr-0").is_some());
        assert!(runtime.find("release-pr-29844-0").is_some());

        assert!(runtime.find("release-service-jira-1-PROJ-41053").is_some());
        assert!(runtime.find("release-service-jira-empty-1").is_none());
        assert!(
            runtime.find("release-service-no-jira-section-1").is_none(),
            "an empty no-Jira PR section is omitted"
        );

        assert!(
            runtime.find("release-service-jira-empty-2").is_some(),
            "Storefront has no visible Jira issue by default"
        );
        assert!(runtime.find("release-service-no-jira-pr-2").is_some());

        assert!(
            runtime.find("release-service-body-3").is_none(),
            "a service with no PRs or Jira issues starts collapsed"
        );
        runtime.update(|state, _| {
            state.toggle_release_service("2.9.0", "Shared", true);
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-service-jira-empty-3").is_some());
        assert!(runtime.find("release-service-no-jira-section-3").is_none());

        // Maintenance PRs are hidden by default and do not create Jira evidence.
        assert!(runtime.find("release-service-jira-2-PROJ-43014").is_none());
        assert!(
            keys_with_prefix(&runtime, "release-pr-29843").is_empty(),
            "the maintenance PR must not render in any service group"
        );

        // The Jira tab is separate from the service view.
        assert!(runtime.find("release-jira-list").is_none());
    }

    #[test]
    fn release_service_jira_issue_lists_every_paired_pr() {
        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| {
            if let Some(view) = &mut state.release_detail
                && let Some(detail) = &mut view.detail
            {
                let mut extra = detail
                    .pull_requests
                    .iter()
                    .find(|pr| pr.id == 29840)
                    .expect("Catalog pagination PR")
                    .clone();
                extra.id = 29845;
                extra.title = "feat: PROJ-41851 catalog pagination follow-up".into();
                extra.url =
                    "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/29845".into();
                detail.pull_requests.push(extra);
            }
        });
        runtime.frame(1.0 / 60.0);

        assert!(
            runtime
                .find("release-service-jira-pr-0-PROJ-41851-29840")
                .is_some()
        );
        assert!(
            runtime
                .find("release-service-jira-pr-0-PROJ-41851-29845")
                .is_some(),
            "every paired PR is listed under the same Jira issue"
        );
        assert!(has_text(
            &runtime,
            "feat: PROJ-41851 catalog pagination follow-up"
        ));
        assert!(
            runtime.find("release-service-jira-0-PROJ-41851").is_some(),
            "one row represents the issue"
        );
        assert!(
            keys_with_prefix(&runtime, "release-pr-29845").is_empty(),
            "a PR with Jira is not repeated in the no-Jira section"
        );
    }

    #[test]
    fn release_service_cards_fit_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::releases_detail, size);
            for key in [
                "release-service-0",
                "release-service-toggle-0",
                "release-service-body-0",
                "release-service-jira-section-0",
                "release-service-no-jira-section-0",
                "release-service-jira-pr-0-PROJ-41851-29840",
                "release-service-no-jira-pr-0",
            ] {
                assert!(runtime.find(key).is_some(), "{key} must render at {size:?}");
            }
            assert!(has_text(&runtime, "CATALOG API"));
            assert!(has_text(&runtime, "JIRA ISSUES"));
            assert!(has_text(&runtime, "PULL REQUESTS WITHOUT JIRA ISSUES"));
            assert!(
                has_text(&runtime, "Active"),
                "the open PR keeps its release state label"
            );
            for key in [
                "release-service-0",
                "release-service-toggle-0",
                "release-service-jira-pr-0-PROJ-41851-29840",
                "release-service-no-jira-pr-0",
            ] {
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} at {size:?}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= size.0,
                    "{key} overflows {size:?}: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn release_jira_tab_shows_platform_items_and_paired_pull_requests() {
        let mut runtime = render(fixtures::releases_detail);
        let (x, y) = runtime.find("tab-Jira").expect("Jira tab");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.release_detail_tab,
            state::ReleaseDetailTab::Jira
        );
        assert!(runtime.find("release-jira-view").is_some());
        assert!(runtime.find("release-jira-list").is_some());
        assert!(runtime.find("release-service-matrix").is_none());

        // All release fix-version Platform items appear, paired or not.
        assert!(runtime.find("release-jira-PROJ-41851").is_some());
        assert!(runtime.find("release-jira-PROJ-43010").is_some());
        assert!(runtime.find("release-jira-PROJ-42007").is_some());
        assert!(runtime.find("release-jira-PROJ-40522").is_some());
        assert!(runtime.find("release-jira-PROJ-43013").is_some());
        assert!(runtime.find("release-jira-PROJ-43014").is_some());
        // Paired PRs render in the same row as their Jira item with their title.
        assert!(runtime.find("release-jira-pr-PROJ-41851-29840-0").is_some());
        assert!(runtime.find("release-jira-pr-PROJ-43010-29850-0").is_some());
        assert!(has_text(&runtime, "feat: PROJ-41851 catalog pagination"));
        assert!(
            !has_text(&runtime, "PULL REQUESTS"),
            "Jira rows do not repeat per-issue section labels"
        );
        assert!(
            runtime.find("release-jira-unpaired-PROJ-42007").is_some(),
            "an item without a release PR is explicit"
        );
        assert!(
            runtime.find("release-jira-unpaired-PROJ-43014").is_some(),
            "an item whose only PR is hidden maintenance is explicit"
        );
        assert!(runtime.find("release-jira-pr-PROJ-43014-29843-0").is_none());
        // Wrong fix version, wrong component and duplicate issues are excluded.
        assert!(runtime.find("release-jira-PROJ-43012").is_none());
        assert!(runtime.find("release-jira-PROJ-43011").is_none());
        assert!(runtime.find("release-jira-PROJ-42007-1").is_none());

        // The persisted Platform component names drive the Jira filter.
        runtime.update(|state, _| {
            state.jira.platform_components = rune::TextEdit::new("Payments");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-PROJ-43011").is_some());
        assert!(runtime.find("release-jira-PROJ-41851").is_none());
    }

    #[test]
    fn release_jira_tab_rows_show_issue_and_pr_identity() {
        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| state.release_detail_tab = state::ReleaseDetailTab::Jira);
        runtime.frame(1.0 / 60.0);

        assert!(runtime.find("release-jira-list").is_some());
        assert!(runtime.find("release-jira-PROJ-41851").is_some());
        assert!(runtime.find("release-jira-link-PROJ-41851").is_some());
        assert!(runtime.find("release-jira-pr-PROJ-41851-29840-0").is_some());
        assert!(has_text(&runtime, "feat: PROJ-41851 catalog pagination"));
        assert!(has_text(&runtime, "Fix 2.9.0"));
        assert!(has_text(&runtime, "Story"));
        assert!(runtime.find("release-jira-PROJ-42007").is_some());
        assert!(
            runtime.find("release-jira-unpaired-PROJ-42007").is_some(),
            "a Jira row without PRs shows the explicit No PR state"
        );
        assert!(has_text(&runtime, "No PR"));
        for key in [
            "release-jira-toggle-PROJ-41851",
            "release-jira-body-PROJ-41851",
            "release-jira-pr-section-PROJ-41851",
        ] {
            assert!(
                runtime.find(key).is_none(),
                "{key} belongs to the removed per-issue card"
            );
        }

        assert_eq!(
            click_and_take_urls(&mut runtime, "release-jira-pr-PROJ-41851-29840-0"),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/29840?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn release_jira_rows_fit_both_window_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::releases_detail, size);
            runtime.update(|state, _| state.release_detail_tab = state::ReleaseDetailTab::Jira);
            runtime.frame(0.0);
            for key in [
                "release-jira-list",
                "release-jira-PROJ-41851",
                "release-jira-pr-PROJ-41851-29840-0",
                "release-jira-unpaired-PROJ-42007",
            ] {
                assert!(runtime.find(key).is_some(), "{key} must render at {size:?}");
            }
            assert!(has_text(&runtime, "feat: PROJ-41851 catalog pagination"));
            for key in [
                "release-jira-PROJ-41851",
                "release-jira-pr-PROJ-41851-29840-0",
                "release-jira-unpaired-PROJ-42007",
            ] {
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} at {size:?}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= size.0,
                    "{key} overflows {size:?}: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn release_pull_request_filters_narrow_state_jira_and_search() {
        let mut runtime = render(fixtures::releases_detail);
        assert!(runtime.find("release-service-filters").is_some());
        assert!(runtime.find("release-service-clear-filter").is_none());
        assert!(runtime.find("release-pr-search").is_none());
        expand_service_filters(&mut runtime);
        let (x, y) = runtime.find("release-pr-state-open").expect("Open PR chip");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.release_pr_state_filter,
            state::ReleasePrStateFilter::Open
        );
        assert!(runtime.find("release-service-0").is_some());
        assert!(runtime.find("release-service-jira-0-PROJ-43010").is_some());
        assert!(
            runtime
                .find("release-service-jira-pr-0-PROJ-43010-29850")
                .is_some()
        );
        assert!(runtime.find("release-service-jira-0-PROJ-41851").is_none());
        assert!(runtime.find("release-service-no-jira-section-0").is_none());

        click(&mut runtime, "release-pr-state-all");
        assert_eq!(
            runtime.state.release_pr_state_filter,
            state::ReleasePrStateFilter::All
        );
        click(&mut runtime, "release-pr-jira-without");
        assert_eq!(
            runtime.state.release_pr_jira_filter,
            state::ReleasePrJiraFilter::WithoutJira
        );
        assert!(runtime.find("release-service-no-jira-pr-0").is_some());
        assert!(runtime.find("release-service-no-jira-pr-2").is_some());
        assert!(runtime.find("release-service-no-jira-section-1").is_none());
        assert!(runtime.find("release-service-jira-empty-2").is_some());
        assert!(runtime.find("release-service-jira-0-PROJ-42007").is_some());
        assert!(runtime.find("release-service-jira-0-PROJ-43010").is_none());
        assert!(
            keys_with_prefix(&runtime, "release-pr-29843").is_empty(),
            "maintenance PRs stay hidden under the Jira filters too"
        );
        assert_eq!(
            runtime.state.release_service_filter,
            state::ReleaseServiceFilter::All
        );

        runtime.update(|state, _| {
            state.release_pr_state_filter = state::ReleasePrStateFilter::All;
            state.release_pr_jira_filter = state::ReleasePrJiraFilter::All;
            state.search = rune::TextEdit::new("catalog pagination");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-service-0").is_some());
        assert!(runtime.find("release-service-jira-0-PROJ-41851").is_some());
        assert!(
            runtime
                .find("release-service-jira-pr-0-PROJ-41851-29840")
                .is_some()
        );
        assert!(runtime.find("release-service-jira-0-PROJ-43010").is_none());
        assert!(runtime.find("release-service-no-jira-section-0").is_none());

        let (x, y) = runtime
            .find("release-service-clear-filter")
            .expect("Clear filters");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.search.text.is_empty());
        assert_eq!(
            runtime.state.release_pr_state_filter,
            state::ReleasePrStateFilter::All
        );
        assert_eq!(
            runtime.state.release_pr_jira_filter,
            state::ReleasePrJiraFilter::All
        );

        // The single topbar page filter also narrows the release detail.
        runtime.update(|state, _| state.search = rune::TextEdit::new("gateway timeout"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-service-jira-0-PROJ-41053").is_some());
        assert!(
            runtime
                .find("release-service-jira-pr-0-PROJ-41053-29841")
                .is_some()
        );
        assert!(runtime.find("release-service-no-jira-section-0").is_none());
        assert!(runtime.find("release-service-jira-0-PROJ-41851").is_none());
        let (x, y) = runtime
            .find("release-service-clear-filter")
            .expect("Clear page filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.search.text.is_empty());
    }

    #[test]
    fn release_jira_filters_narrow_fix_version_status_and_search() {
        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| state.release_detail_tab = state::ReleaseDetailTab::Jira);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-filters").is_some());
        assert!(runtime.find("release-jira-search").is_none());
        assert!(runtime.find("release-jira-clear-filters").is_none());
        assert!(runtime.find("release-jira-pair-all").is_none());
        assert!(runtime.find("release-jira-pair-has-pr").is_none());
        assert!(runtime.find("release-jira-pair-no-pr").is_none());

        runtime.update(|state, _| {
            state.release_jira_fix_filter = Some("2.10.0".into());
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-PROJ-43013").is_some());
        assert!(runtime.find("release-jira-PROJ-42007").is_none());

        runtime.update(|state, _| {
            state.release_jira_fix_filter = None;
            state.release_jira_status_filter = Some("Done".into());
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-PROJ-40522").is_some());
        assert!(runtime.find("release-jira-PROJ-42007").is_none());

        runtime.update(|state, _| {
            state.release_jira_status_filter = None;
            state.search = rune::TextEdit::new("catalog pagination");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-PROJ-41851").is_some());
        assert!(runtime.find("release-jira-PROJ-40522").is_none());

        runtime.update(|state, _| state.release_show_maintenance_prs = true);
        runtime.frame(0.0);
        let (x, y) = runtime
            .find("release-jira-clear-filters")
            .expect("Jira clear filters");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.search.text.is_empty());
        assert_eq!(runtime.state.release_jira_fix_filter, None);
        assert_eq!(runtime.state.release_jira_status_filter, None);
        assert!(!runtime.state.release_show_maintenance_prs);
        assert!(runtime.find("release-jira-clear-filters").is_none());
    }

    #[test]
    fn rc_selector_releases_are_candidates_without_rc_warnings() {
        let runtime = render(fixtures::releases);
        assert!(runtime.find("release-2.10.0").is_some());
        assert!(
            runtime.find("release-warning-2.10.0").is_none(),
            "RC selectors should be represented by the Candidate badge, not a warning"
        );
        assert!(
            runtime.find("release-warning-2.8.0").is_some(),
            "non-RC manifest warnings should still be visible"
        );
    }

    #[test]
    fn release_detail_actions_fit_the_minimum_window() {
        let runtime = render_sized(fixtures::releases_detail, (1040.0, 680.0));
        for key in [
            "release-back",
            "release-refresh",
            "release-header",
            "release-detail-tabs",
        ] {
            let rect = runtime
                .presented(key)
                .unwrap_or_else(|| panic!("{key} at 1040×680"))
                .0;
            assert!(
                rect[0] >= 0.0 && rect[0] + rect[2] <= 1040.0,
                "{key} overflows the minimum window: {rect:?}"
            );
        }
    }

    #[test]
    fn release_header_is_compact_and_contains_its_actions() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::releases_detail, size);
            let header = runtime
                .presented("release-header")
                .unwrap_or_else(|| panic!("release header at {size:?}"))
                .0;
            assert!(
                header[3] <= 130.0,
                "release header should stay compact at {size:?}: {header:?}"
            );
            for key in [
                "release-back",
                "release-refresh",
                "release-manifest",
                "release-commit",
            ] {
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} at {size:?}"))
                    .0;
                let center_y = rect[1] + rect[3] / 2.0;
                assert!(
                    center_y >= header[1] && center_y <= header[1] + header[3],
                    "{key} should live inside the compact header at {size:?}: {rect:?} / {header:?}"
                );
            }
            assert!(has_text(&runtime, "Platform v2.9.0"));
            assert!(has_text(&runtime, "Stable"));
            assert!(has_text(&runtime, "Helm 4.1.0"));
            assert!(has_text(&runtime, "2 changed service entries"));
            assert!(has_text(&runtime, "Fix 2.9.0"));
            assert!(runtime.find("release-header-jira").is_some());
        }
    }

    #[test]
    fn release_service_groups_collapse_and_expand_their_pull_requests() {
        let mut runtime = render(fixtures::releases_detail);
        assert!(runtime.find("release-service-body-0").is_some());
        assert!(runtime.find("release-service-jira-0-PROJ-41851").is_some());
        assert!(runtime.find("release-service-no-jira-section-0").is_some());
        let (x, y) = runtime
            .find("release-service-toggle-0")
            .expect("service toggle");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(
            runtime.find("release-service-body-0").is_none(),
            "collapsed service hides both evidence sections"
        );
        assert!(runtime.find("release-service-jira-0-PROJ-41851").is_none());
        assert!(runtime.find("release-service-no-jira-section-0").is_none());
        assert!(runtime.find("release-service-0").is_some());
        let (x, y) = runtime
            .find("release-service-toggle-0")
            .expect("service toggle");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-service-body-0").is_some());
        assert!(runtime.find("release-service-jira-0-PROJ-41851").is_some());
        assert!(runtime.find("release-service-no-jira-section-0").is_some());
    }

    #[test]
    fn maintenance_pull_requests_are_hidden_by_default_and_toggle_shows_them() {
        let mut runtime = render(fixtures::releases_detail);
        assert!(!runtime.state.release_show_maintenance_prs);
        expand_service_filters(&mut runtime);
        assert!(runtime.find("release-pr-maintenance-toggle").is_some());
        assert!(has_text(&runtime, "Show 1"));
        assert!(has_text(&runtime, "All 5"));
        assert!(has_text(&runtime, "With 3"));
        assert!(has_text(&runtime, "Without 2"));
        assert!(has_text(&runtime, "4 of 4 services · 5 pull requests"));
        assert!(
            runtime.find("release-service-jira-2-PROJ-43014").is_none(),
            "the maintenance issue is hidden by default"
        );
        assert!(runtime.find("release-service-jira-empty-2").is_some());
        assert!(runtime.find("release-service-no-jira-pr-2").is_some());

        click(&mut runtime, "release-pr-maintenance-toggle");
        assert!(runtime.state.release_show_maintenance_prs);
        assert!(has_text(&runtime, "Hide 1"));
        assert!(has_text(&runtime, "All 6"));
        assert!(has_text(&runtime, "With 4"));
        assert!(has_text(&runtime, "Without 2"));
        assert!(has_text(&runtime, "4 of 4 services · 6 pull requests"));
        assert!(runtime.find("release-service-jira-2-PROJ-43014").is_some());
        assert!(
            runtime
                .find("release-service-jira-pr-2-PROJ-43014-29843")
                .is_some()
        );
        assert!(runtime.find("release-service-jira-empty-2").is_none());
        assert!(runtime.find("release-service-no-jira-pr-2").is_some());

        click(&mut runtime, "release-pr-maintenance-toggle");
        assert!(!runtime.state.release_show_maintenance_prs);
        assert!(has_text(&runtime, "Show 1"));
        assert!(has_text(&runtime, "All 5"));
        assert!(has_text(&runtime, "With 3"));
        assert!(runtime.find("release-service-jira-2-PROJ-43014").is_none());
    }

    #[test]
    fn maintenance_toggle_controls_jira_pairings() {
        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| state.release_detail_tab = state::ReleaseDetailTab::Jira);
        runtime.frame(0.0);
        assert!(!runtime.state.release_show_maintenance_prs);
        expand_jira_filters(&mut runtime);
        assert!(
            runtime.find("release-pr-maintenance-toggle").is_some(),
            "the Jira tab exposes the same maintenance toggle"
        );
        assert!(has_text(&runtime, "Show 1"));
        assert!(runtime.find("release-jira-PROJ-43014").is_some());
        assert!(
            runtime.find("release-jira-unpaired-PROJ-43014").is_some(),
            "a maintenance-only Jira item keeps its explicit no-PR state"
        );
        assert!(runtime.find("release-jira-pr-PROJ-43014-29843-0").is_none());

        click(&mut runtime, "release-pr-maintenance-toggle");
        assert!(runtime.state.release_show_maintenance_prs);
        assert!(has_text(&runtime, "Hide 1"));
        assert!(runtime.find("release-jira-pr-PROJ-43014-29843-0").is_some());
        assert!(runtime.find("release-jira-unpaired-PROJ-43014").is_none());
    }

    #[test]
    fn release_detail_has_no_readiness_summary_tiles_at_either_size() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::releases_detail, size);
            assert!(
                keys_with_prefix(&runtime, "release-readiness").is_empty(),
                "readiness tiles must not render at {size:?}: {:?}",
                keys_with_prefix(&runtime, "release-readiness")
            );
            assert!(runtime.find("release-service-matrix").is_some(), "{size:?}");
            assert!(
                runtime.find("release-service-filters").is_some(),
                "{size:?}"
            );
            assert!(runtime.find("release-pr-search").is_none(), "{size:?}");
            expand_service_filters(&mut runtime);
            for key in [
                "release-service-filter-all",
                "release-service-filter-changed",
                "release-service-filter-no-jira",
                "release-service-filter-no-pr",
                "release-service-filter-warnings",
                "release-pr-maintenance-toggle",
            ] {
                assert!(
                    runtime.find(key).is_some(),
                    "{key} must stay available at {size:?}"
                );
            }
            for key in ["release-service-filters", "release-pr-maintenance-toggle"] {
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} at {size:?}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= size.0,
                    "{key} overflows {size:?}: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn release_filter_toolbars_disclose_groups_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::releases_detail, size);
            assert!(
                runtime.find("release-service-filters").is_some(),
                "{size:?}"
            );
            assert!(runtime.find("release-pr-search").is_none(), "{size:?}");
            assert!(runtime.find("release-service-filters-toggle").is_some());
            assert!(runtime.find("release-service-filters-empty").is_some());
            assert!(runtime.find("release-service-filter-all").is_none());
            assert!(runtime.find("release-service-clear-filter").is_none());
            for key in [
                "release-service-filter-group-service",
                "release-service-filter-group-pr",
                "release-service-filter-group-jira",
                "release-service-filter-group-maintenance",
            ] {
                assert!(runtime.find(key).is_none(), "{key} is collapsed by default");
            }

            expand_service_filters(&mut runtime);
            assert!(runtime.find("release-service-filters-empty").is_none());
            for key in [
                "release-service-filter-group-service",
                "release-service-filter-group-pr",
                "release-service-filter-group-jira",
                "release-service-filter-group-maintenance",
                "release-service-filter-all",
                "release-pr-state-all",
                "release-pr-jira-any",
                "release-pr-maintenance-toggle",
            ] {
                assert!(runtime.find(key).is_some(), "{key} at {size:?}");
            }
            for key in ["release-service-filters", "release-service-filters-toggle"] {
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} at {size:?}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= size.0,
                    "{key} overflows {size:?}: {rect:?}"
                );
            }

            runtime.update(|state, _| state.release_detail_tab = state::ReleaseDetailTab::Jira);
            runtime.frame(0.0);
            assert!(runtime.find("release-jira-filters").is_some(), "{size:?}");
            assert!(runtime.find("release-jira-search").is_none(), "{size:?}");
            assert!(runtime.find("release-jira-filters-toggle").is_some());
            assert!(runtime.find("release-jira-filters-empty").is_some());
            assert!(runtime.find("release-jira-fix-all").is_none());
            assert!(runtime.find("release-jira-clear-filters").is_none());
            for key in [
                "release-jira-filter-group-fix",
                "release-jira-filter-group-status",
                "release-jira-filter-group-maintenance",
            ] {
                assert!(runtime.find(key).is_none(), "{key} is collapsed by default");
            }
            for key in [
                "release-jira-pair-all",
                "release-jira-pair-has-pr",
                "release-jira-pair-no-pr",
            ] {
                assert!(runtime.find(key).is_none(), "{key} must be removed");
            }

            expand_jira_filters(&mut runtime);
            assert!(runtime.find("release-jira-filters-empty").is_none());
            for key in [
                "release-jira-filter-group-fix",
                "release-jira-filter-group-status",
                "release-jira-filter-group-maintenance",
                "release-jira-fix-all",
                "release-jira-status-all",
                "release-pr-maintenance-toggle",
            ] {
                assert!(runtime.find(key).is_some(), "{key} at {size:?}");
            }
            for key in ["release-jira-filters", "release-jira-filters-toggle"] {
                let rect = runtime
                    .presented(key)
                    .unwrap_or_else(|| panic!("{key} at {size:?}"))
                    .0;
                assert!(
                    rect[0] >= 0.0 && rect[0] + rect[2] <= size.0,
                    "{key} overflows {size:?}: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn release_filter_toolbars_show_active_chips_and_clear() {
        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| {
            state.release_service_filter = state::ReleaseServiceFilter::Changed;
            state.release_pr_state_filter = state::ReleasePrStateFilter::Open;
            state.release_pr_jira_filter = state::ReleasePrJiraFilter::WithJira;
            state.release_show_maintenance_prs = true;
        });
        runtime.frame(1.0 / 60.0);
        for key in [
            "release-active-service-changed",
            "release-active-pr-state-open",
            "release-active-pr-jira-with",
            "release-active-maintenance",
        ] {
            assert!(runtime.find(key).is_some(), "{key}");
        }
        assert!(has_text(&runtime, "Filters 4"));
        assert!(runtime.find("release-service-clear-filter").is_some());
        assert!(runtime.find("release-service-filter-changed").is_none());

        click(&mut runtime, "release-service-clear-filter");
        assert_eq!(
            runtime.state.release_service_filter,
            state::ReleaseServiceFilter::All
        );
        assert_eq!(
            runtime.state.release_pr_state_filter,
            state::ReleasePrStateFilter::All
        );
        assert_eq!(
            runtime.state.release_pr_jira_filter,
            state::ReleasePrJiraFilter::All
        );
        assert!(!runtime.state.release_show_maintenance_prs);
        assert!(runtime.find("release-service-clear-filter").is_none());
        assert!(runtime.find("release-service-filters-empty").is_some());

        runtime.update(|state, _| {
            state.release_detail_tab = state::ReleaseDetailTab::Jira;
            state.release_jira_fix_filter = Some("2.9.0".into());
            state.release_jira_status_filter = Some("In Progress".into());
            state.release_show_maintenance_prs = true;
        });
        runtime.frame(0.0);
        for key in [
            "release-active-jira-fix-2-9-0",
            "release-active-jira-status-in-progress",
            "release-active-maintenance",
        ] {
            assert!(runtime.find(key).is_some(), "{key}");
        }
        assert!(has_text(&runtime, "Filters 3"));
        assert!(runtime.find("release-jira-clear-filters").is_some());
        assert!(runtime.find("release-jira-fix-2-9-0").is_none());

        expand_jira_filters(&mut runtime);
        assert!(runtime.find("release-jira-fix-2-9-0").is_some());
        assert!(runtime.find("release-jira-status-in-progress").is_some());
        assert!(
            has_text(&runtime, "Fix version") && has_text(&runtime, "Status"),
            "expanded groups keep their labels"
        );
        click(&mut runtime, "release-jira-clear-filters");
        assert_eq!(runtime.state.release_jira_fix_filter, None);
        assert_eq!(runtime.state.release_jira_status_filter, None);
        assert!(!runtime.state.release_show_maintenance_prs);
        assert!(runtime.find("release-jira-clear-filters").is_none());
    }

    #[test]
    fn release_filter_clear_restores_defaults_and_clears_search() {
        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| {
            state.search = rune::TextEdit::new("catalog");
            state.release_service_filter = state::ReleaseServiceFilter::Changed;
            state.release_pr_state_filter = state::ReleasePrStateFilter::Open;
            state.release_pr_jira_filter = state::ReleasePrJiraFilter::WithoutJira;
            state.release_show_maintenance_prs = true;
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-service-clear-filter").is_some());

        click(&mut runtime, "release-service-clear-filter");
        assert!(runtime.state.search.text.is_empty());
        assert_eq!(
            runtime.state.release_service_filter,
            state::ReleaseServiceFilter::All
        );
        assert_eq!(
            runtime.state.release_pr_state_filter,
            state::ReleasePrStateFilter::All
        );
        assert_eq!(
            runtime.state.release_pr_jira_filter,
            state::ReleasePrJiraFilter::All
        );
        assert!(!runtime.state.release_show_maintenance_prs);
        assert!(runtime.find("release-service-clear-filter").is_none());
    }

    #[test]
    fn release_service_filters_narrow_the_matrix() {
        let mut runtime = render(fixtures::releases_detail);
        assert!(runtime.find("release-service-matrix").is_some());
        expand_service_filters(&mut runtime);
        assert!(has_text(&runtime, "No Jira 1"));
        assert!(has_text(&runtime, "No PR 1"));
        assert!(
            !has_text(&runtime, "No Jira"),
            "service headers no longer carry a No Jira badge"
        );
        let (x, y) = runtime
            .find("release-service-filter-no-jira")
            .expect("No Jira filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.release_service_filter,
            state::ReleaseServiceFilter::NoJira
        );
        assert!(runtime.find("release-service-0").is_some());
        assert!(
            runtime.find("release-service-1").is_none(),
            "the no-PR service is not part of the No Jira filter"
        );
        assert!(runtime.find("release-service-no-jira-pr-0").is_some());
        assert!(runtime.find("release-service-jira-empty-0").is_some());

        let (x, y) = runtime
            .find("release-service-filter-no-pr")
            .expect("No PR filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.release_service_filter,
            state::ReleaseServiceFilter::NoPr
        );
        assert!(runtime.find("release-service-0").is_some());
        assert!(runtime.find("release-service-1").is_none());
        assert!(runtime.find("release-service-no-jira-pr-0").is_none());
        click(&mut runtime, "release-service-toggle-0");
        assert!(
            runtime.find("release-service-jira-empty-0").is_some(),
            "a no-PR service has no Jira issues to show"
        );
        assert!(
            runtime.find("release-service-no-jira-section-0").is_none(),
            "a no-PR service has no no-Jira PR section"
        );

        let (x, y) = runtime
            .find("release-service-filter-changed")
            .expect("Changed service filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert_eq!(
            runtime.state.release_service_filter,
            state::ReleaseServiceFilter::Changed
        );
    }

    #[test]
    fn releases_list_filters_by_version_and_fix_version() {
        let mut runtime = render(fixtures::releases);
        runtime.update(|state, _| state.search = rune::TextEdit::new("2.10"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-2.10.0").is_some());
        assert!(runtime.find("release-2.9.0").is_none());
        assert!(
            runtime.find("filter-hit-releases").is_some(),
            "the releases list paints the matching version"
        );

        runtime.update(|state, _| state.search = rune::TextEdit::new("PROJ-900"));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-2.9.0").is_some());
        assert!(runtime.find("release-2.10.0").is_none());
        assert!(
            runtime.find("filter-hit-releases").is_some(),
            "the releases list paints a matching Jira key"
        );
    }

    #[test]
    fn release_jira_tab_explains_missing_configuration_and_empty_states() {
        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| {
            state.release_detail_tab = state::ReleaseDetailTab::Jira;
            state.jira.enabled = false;
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-not-configured").is_some());

        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| {
            state.release_detail_tab = state::ReleaseDetailTab::Jira;
            state.jira_token = None;
            state.jira_token_checked = true;
            if let Some(view) = &mut state.release_detail {
                view.gap.loading = false;
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-no-token").is_some());

        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| {
            state.release_detail_tab = state::ReleaseDetailTab::Jira;
            if let Some(view) = &mut state.release_detail {
                view.gap.issues.clear();
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-empty").is_some());

        let mut runtime = render(fixtures::releases_detail);
        runtime.update(|state, _| {
            state.release_detail_tab = state::ReleaseDetailTab::Jira;
            state.search = rune::TextEdit::new("no-such-jira-item");
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("release-jira-no-match").is_some());
    }

    #[test]
    fn release_jira_platform_components_persist_and_detail_filters_reset() {
        let mut state = State::init();
        assert_eq!(
            state.release_platform_components(),
            vec!["Platform".to_string()],
            "Platform is the default Jira component scope"
        );

        state.jira.platform_components = rune::TextEdit::new("platform, Checkout, PLATFORM");
        assert_eq!(
            state.release_platform_components(),
            vec!["platform".to_string(), "Checkout".to_string()]
        );
        state.jira.enabled = false;
        state.save_release_components();
        assert_eq!(
            state
                .db
                .pref("jira_platform_components")
                .unwrap()
                .as_deref(),
            Some("platform, Checkout, PLATFORM")
        );
        assert!(
            state
                .jira_components_status
                .as_ref()
                .is_some_and(|(ok, _)| *ok)
        );

        state.release_detail_tab = state::ReleaseDetailTab::Jira;
        state.search = rune::TextEdit::new("catalog");
        state.release_pr_state_filter = state::ReleasePrStateFilter::Open;
        state.release_pr_jira_filter = state::ReleasePrJiraFilter::WithoutJira;
        state.release_show_maintenance_prs = true;
        state.release_service_filters_expanded = true;
        state.release_jira_filters_expanded = true;
        state.release_jira_fix_filter = Some("2.9.0".into());
        state.release_jira_status_filter = Some("Done".into());
        state.select_release("2.9.0");
        assert_eq!(state.release_detail_tab, state::ReleaseDetailTab::Services);
        assert_eq!(
            state.release_service_filter,
            state::ReleaseServiceFilter::All
        );
        assert!(state.search.text.is_empty());
        assert_eq!(
            state.release_pr_state_filter,
            state::ReleasePrStateFilter::All
        );
        assert_eq!(
            state.release_pr_jira_filter,
            state::ReleasePrJiraFilter::All
        );
        assert!(
            !state.release_show_maintenance_prs,
            "each release opens with maintenance PRs hidden again"
        );
        assert!(!state.release_service_filters_expanded);
        assert!(!state.release_jira_filters_expanded);
        assert_eq!(state.release_jira_fix_filter, None);
        assert_eq!(state.release_jira_status_filter, None);
    }

    #[test]
    fn release_tracker_settings_validate_and_persist_the_url() {
        let mut state = State::init();
        let original = state.release_tracker_base.clone();
        state.release_tracker_url = rune::TextEdit::new("not a url");
        state.save_release_tracker();
        let (ok, _) = state.release_tracker_status.clone().expect("status");
        assert!(!ok);
        assert_eq!(state.release_tracker_base, original);

        state.release_tracker_url =
            rune::TextEdit::new("https://release-tracker.example.test/api/");
        state.save_release_tracker();
        let (ok, _) = state.release_tracker_status.clone().expect("status");
        assert!(ok);
        assert_eq!(
            state.release_tracker_base,
            "https://release-tracker.example.test"
        );
        assert_eq!(
            state.db.pref("release_tracker_url").unwrap().as_deref(),
            Some("https://release-tracker.example.test")
        );
        assert_eq!(
            state.release_tracker_url.text,
            "https://release-tracker.example.test"
        );

        state.test_release_tracker();
        let (ok, message) = state.release_tracker_status.clone().expect("test status");
        assert!(ok);
        assert!(message.contains("Network checks are disabled in tests"));
        assert!(state.release_tracker_verified_at.is_some());
    }

    fn typed(url: &str) -> rune::TextEdit {
        rune::TextEdit::new(url)
    }

    fn open_ado_link(runtime: &mut Runtime<State>, url: &str) {
        runtime.update(|state, tx| {
            state.open_link_form();
            state.link_form.url = typed(url);
            state.submit_link_form();
            state.flush_pending_external_url(tx);
        });
        runtime.frame(1.0 / 60.0);
    }

    fn linked_pr(id: i64, status: &str) -> crate::model::PullRequest {
        crate::model::PullRequest {
            org_url: "https://dev.azure.com/contoso".into(),
            org_name: "contoso".into(),
            project: "Platform".into(),
            project_id: "proj-platform".into(),
            repo: "Catalog".into(),
            id,
            title: format!("Linked pull request {id}"),
            author: "Alex Morgan".into(),
            author_unique: "alex@contoso.com".into(),
            source: "feature/linked".into(),
            target: "main".into(),
            status: status.into(),
            merge_status: "succeeded".into(),
            ..crate::model::PullRequest::default()
        }
    }

    fn pending_link(id: i64) -> crate::ado_link::AdoPrLink {
        crate::ado_link::AdoPrLink {
            org_name: "contoso".into(),
            org_url: "https://dev.azure.com/contoso".into(),
            project: "Platform".into(),
            repository: "Catalog".into(),
            id,
            web_url: format!(
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/{id}"
            ),
        }
    }

    #[test]
    fn cached_ado_links_open_the_right_project_view_and_pull_request() {
        let mut runtime = render(fixtures::dashboard);
        open_ado_link(
            &mut runtime,
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
        );
        assert!(
            !runtime.state.link_form.open,
            "cached links navigate at once"
        );
        assert_eq!(
            runtime.state.screen,
            Screen::Repositories,
            "the link opens the repository workspace"
        );
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert_eq!(
            runtime.state.scope_project.as_deref(),
            Some("Platform"),
            "the link's project becomes the page scope"
        );
        assert_eq!(runtime.state.pr_view, state::PrView::Open);
        assert_eq!(runtime.state.repo_pr_filter, state::RepoPrFilter::Open);
        assert_eq!(
            runtime
                .state
                .selected_repo_ref()
                .map(|repo| repo.name.as_str()),
            Some("Catalog")
        );
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|31915")
        );
        assert!(runtime.find("pr-detail").is_some());
        assert!(
            runtime.take_url_requests().is_empty(),
            "the ADO link form navigates inside DevBridge instead of opening a browser"
        );

        // A merged PR opens its own repo view so the list and detail agree.
        open_ado_link(
            &mut runtime,
            "https://contoso.visualstudio.com/DefaultCollection/Platform/_git/Catalog/pullrequest/31893?view=overview",
        );
        assert_eq!(runtime.state.pr_view, state::PrView::Merged);
        assert_eq!(runtime.state.repo_pr_filter, state::RepoPrFilter::Merged);
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|31893")
        );
        assert_eq!(
            runtime.state.scope_org.as_deref(),
            Some("https://dev.azure.com/contoso"),
            "legacy visualstudio links resolve to the connected organization"
        );
        assert_eq!(
            runtime
                .state
                .selected_repo_ref()
                .map(|repo| repo.name.as_str()),
            Some("Catalog")
        );
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
    }

    #[test]
    fn invalid_ado_links_show_an_error_and_do_not_navigate() {
        let mut runtime = render(fixtures::dashboard);
        open_ado_link(&mut runtime, "https://example.com/not-a-pr");
        assert!(runtime.state.link_form.open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(runtime.state.selected_pr.is_none());
        let error = runtime.state.link_form.error.clone().expect("link error");
        assert!(
            error.contains("Azure DevOps"),
            "the error should explain the expected link: {error}"
        );
        assert!(runtime.find("ado-link-modal").is_some());
        assert!(runtime.find("ado-link-error").is_some());

        open_ado_link(
            &mut runtime,
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/0",
        );
        assert!(runtime.state.link_form.open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(runtime.state.link_form.error.is_some());
    }

    #[test]
    fn deep_link_pipeline_runs_open_the_run_detail() {
        let mut runtime = render(fixtures::settings);
        assert!(runtime.state.settings_open);
        runtime.update(|state, tx| {
            handle_open_url(
                state,
                "devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_build%2Fresults%3FbuildId%3D8842",
                tx,
            );
        });
        runtime.frame(1.0 / 60.0);

        assert!(!runtime.state.settings_open, "the link closes Settings");
        assert_eq!(runtime.state.screen, Screen::Pipelines);
        let view = runtime.state.run_view.as_ref().expect("run view");
        assert_eq!(view.key, "https://dev.azure.com/contoso|Platform|8842");
        assert!(runtime.find("screen-run").is_some());
    }

    #[test]
    fn deep_link_repositories_open_the_repository_workspace() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, tx| {
            handle_open_url(
                state,
                "devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog",
                tx,
            );
        });
        runtime.frame(1.0 / 60.0);

        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(
            runtime
                .state
                .selected_repo_ref()
                .map(|repo| repo.name.as_str()),
            Some("Catalog")
        );
        assert!(runtime.find("repo-detail-tabs").is_none());
        assert!(runtime.find("repo-mode-switch").is_some());
    }

    #[test]
    fn deep_link_unsynced_repositories_open_in_the_browser() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, _| {
            state.set_repo_selection_names(
                "https://dev.azure.com/contoso",
                "Platform",
                vec!["GatewayApi".into()],
            );
        });
        runtime.update(|state, tx| {
            handle_open_url(
                state,
                "devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog",
                tx,
            );
        });
        runtime.frame(1.0 / 60.0);

        assert!(runtime.state.link_form.error.is_none());
        assert!(!runtime.state.link_form.open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert_eq!(
            runtime.take_url_requests(),
            vec!["https://dev.azure.com/contoso/Platform/_git/Catalog?devbridge=web".to_string()]
        );
    }

    #[test]
    fn deep_link_unconnected_pipelines_open_in_the_browser() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, tx| {
            handle_open_url(
                state,
                "devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Finitech%2FPlatform%2F_build%2Fresults%3FbuildId%3D1",
                tx,
            );
        });
        runtime.frame(1.0 / 60.0);

        assert!(runtime.state.link_form.error.is_none());
        assert!(!runtime.state.link_form.open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert_eq!(
            runtime.take_url_requests(),
            vec![
                "https://dev.azure.com/initech/Platform/_build/results?buildId=1&devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn ado_links_open_unsynced_targets_in_the_browser() {
        let mut runtime = render(fixtures::dashboard);
        open_ado_link(
            &mut runtime,
            "https://dev.azure.com/initech/Platform/_git/Catalog/pullrequest/12",
        );
        assert!(runtime.state.link_form.error.is_none());
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert_eq!(
            runtime.take_url_requests(),
            vec![
                "https://dev.azure.com/initech/Platform/_git/Catalog/pullrequest/12?devbridge=web"
                    .to_string()
            ]
        );

        let web = runtime
            .state
            .projects
            .iter()
            .find(|project| project.name == "Web")
            .cloned()
            .expect("Web project");
        runtime.update(|state, _| state.set_project_synced(&web, false));
        open_ado_link(
            &mut runtime,
            "https://dev.azure.com/contoso/Web/_git/Storefront/pullrequest/805",
        );
        assert!(runtime.state.link_form.error.is_none());
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert_eq!(
            runtime.take_url_requests(),
            vec![
                "https://dev.azure.com/contoso/Web/_git/Storefront/pullrequest/805?devbridge=web"
                    .to_string()
            ]
        );

        let all_repos: Vec<String> = runtime
            .state
            .snapshot("https://dev.azure.com/contoso", "Platform")
            .expect("Platform snapshot")
            .repos
            .iter()
            .map(|repo| repo.name.clone())
            .collect();
        runtime.update(|state, _| {
            state.set_repo_synced(
                "https://dev.azure.com/contoso",
                "Platform",
                "Catalog",
                false,
                &all_repos,
            )
        });
        open_ado_link(
            &mut runtime,
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
        );
        assert!(runtime.state.link_form.error.is_none());
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(runtime.state.selected_pr.is_none());
        assert_eq!(
            runtime.take_url_requests(),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn ado_link_form_submit_opens_an_unsynced_repository_in_the_browser() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, _| {
            state.set_repo_selection_names(
                "https://dev.azure.com/contoso",
                "Platform",
                vec!["GatewayApi".into()],
            );
            state.open_link_form();
            state.link_form.url =
                typed("https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915");
        });
        runtime.frame(1.0 / 60.0);

        assert_eq!(
            click_and_take_urls(&mut runtime, "ado-link-submit"),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?devbridge=web"
                    .to_string()
            ]
        );
        assert!(!runtime.state.link_form.open);
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(runtime.state.selected_pr.is_none());
    }

    #[test]
    fn ado_link_shortcut_and_palette_command_open_the_modal() {
        let mut runtime = render(fixtures::dashboard);
        press(&mut runtime, command_key('l'));
        assert!(runtime.state.link_form.open);
        assert!(runtime.state.link_form.url.focused);
        assert!(runtime.find("ado-link-modal").is_some());
        assert!(runtime.find("ado-link-input").is_some());

        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(!runtime.state.link_form.open);

        open_palette(&mut runtime);
        type_in_palette(&mut runtime, "ado");
        assert!(runtime.find("palette-command-open-ado-link").is_some());
        press(&mut runtime, plain_key(rune::Key::Enter));
        assert!(!runtime.state.palette_open);
        assert!(runtime.state.link_form.open);
        assert!(runtime.state.link_form.url.focused);
        assert!(runtime.find("ado-link-modal").is_some());
    }

    #[test]
    fn ado_link_shortcut_works_from_the_focused_page_filter() {
        let mut runtime = render(fixtures::dashboard);
        let (x, y) = runtime.find("search").expect("page filter");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.search.focused);

        press(&mut runtime, command_key('l'));
        assert!(runtime.state.link_form.open);
        assert!(runtime.state.link_form.url.focused);
        assert!(!runtime.state.search.focused);
    }

    #[test]
    fn ado_link_shortcut_is_blocked_by_other_modals() {
        let mut runtime = render(fixtures::dashboard);
        runtime.update(|state, _| state.open_settings());
        runtime.frame(1.0 / 60.0);
        press(&mut runtime, command_key('l'));
        assert!(runtime.state.settings_open);
        assert!(!runtime.state.link_form.open);

        let mut runtime = render(fixtures::dashboard);
        open_palette(&mut runtime);
        press(&mut runtime, command_key('l'));
        assert!(runtime.state.palette_open);
        assert!(!runtime.state.link_form.open);
        assert_eq!(state::PaletteCommand::OpenAdoLink.shortcut(), Some("mod+l"));
    }

    #[test]
    fn ado_link_loading_state_marks_the_open_button_busy() {
        let runtime = render(fixtures::ado_link_loading);
        assert!(runtime.find("ado-link-loading").is_some());
        assert!(disabled(&runtime, "ado-link-submit"));
        assert!(runtime.find("ado-link-error").is_none());
    }

    #[test]
    fn enter_submits_and_escape_closes_the_ado_link_modal() {
        let mut runtime = render(fixtures::dashboard);
        press(&mut runtime, command_key('l'));
        runtime.update(|state, _| {
            state.link_form.url =
                typed("https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915");
        });
        runtime.frame(1.0 / 60.0);
        press(&mut runtime, plain_key(rune::Key::Enter));
        assert!(!runtime.state.link_form.open);
        assert_eq!(runtime.state.screen, Screen::Repositories);
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert_eq!(
            runtime.state.selected_pr.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|31915")
        );

        press(&mut runtime, command_key('l'));
        assert!(runtime.state.link_form.open);
        press(&mut runtime, plain_key(rune::Key::Escape));
        assert!(!runtime.state.link_form.open);
        assert_eq!(runtime.state.screen, Screen::Repositories);
    }

    #[test]
    fn ado_link_without_a_backend_opens_in_the_browser() {
        let mut runtime = render(fixtures::dashboard);
        assert!(
            runtime.state.backend.is_none(),
            "fixtures never use the network"
        );
        open_ado_link(
            &mut runtime,
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31999",
        );
        assert!(!runtime.state.link_form.open);
        assert!(!runtime.state.link_form.busy);
        assert!(runtime.state.link_form.error.is_none());
        assert_eq!(runtime.state.screen, Screen::Dashboard);
        assert!(runtime.state.selected_pr.is_none());
        assert_eq!(
            runtime.take_url_requests(),
            vec![
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31999?devbridge=web"
                    .to_string()
            ]
        );
    }

    #[test]
    fn direct_ado_link_results_fill_the_snapshot_and_stale_replies_are_ignored() {
        let mut state = State::init();
        fixtures::dashboard(&mut state);
        state.open_link_form();
        state.link_form.busy = true;
        state.link_form.request = 7;
        state.link_form.pending = Some(pending_link(31999));

        // A stale reply for an older request must not navigate or alter the snapshot.
        assert!(!state.apply(crate::state::Msg::AdoLink {
            request: 6,
            result: Ok(linked_pr(31999, "active")),
        }));
        assert_eq!(state.screen, Screen::Dashboard);
        assert!(state.selected_pr.is_none());
        assert!(
            state
                .snapshot("https://dev.azure.com/contoso", "Platform")
                .expect("snapshot")
                .prs_open
                .iter()
                .all(|pr| pr.id != 31999)
        );

        // The matching reply adds the PR to the cached open list and selects it.
        assert!(state.apply(crate::state::Msg::AdoLink {
            request: 7,
            result: Ok(linked_pr(31999, "active")),
        }));
        assert!(!state.link_form.open);
        assert_eq!(state.screen, Screen::Repositories);
        assert_eq!(state.repo_mode, state::RepoMode::PullRequests);
        assert_eq!(state.repo_pr_filter, state::RepoPrFilter::Open);
        assert_eq!(
            state.selected_repo_ref().map(|repo| repo.name.as_str()),
            Some("Catalog")
        );
        assert_eq!(state.pr_view, state::PrView::Open);
        assert_eq!(
            state.selected_pr.as_deref(),
            Some("https://dev.azure.com/contoso|Platform|31999")
        );
        assert_eq!(
            state
                .snapshot("https://dev.azure.com/contoso", "Platform")
                .expect("snapshot")
                .prs_open
                .iter()
                .filter(|pr| pr.id == 31999)
                .count(),
            1
        );
        assert!(
            state
                .db
                .load_snapshot("https://dev.azure.com/contoso", "Platform")
                .expect("cache read")
                .is_some_and(|snapshot| snapshot.prs_open.iter().any(|pr| pr.id == 31999))
        );

        // A completed PR lands in the merged list and opens the merged view.
        state.open_link_form();
        state.link_form.busy = true;
        state.link_form.request = 8;
        state.link_form.pending = Some(pending_link(32001));
        assert!(state.apply(crate::state::Msg::AdoLink {
            request: 8,
            result: Ok(linked_pr(32001, "completed")),
        }));
        assert_eq!(state.screen, Screen::Repositories);
        assert_eq!(state.repo_pr_filter, state::RepoPrFilter::Merged);
        assert_eq!(state.pr_view, state::PrView::Merged);
        assert!(
            state
                .snapshot("https://dev.azure.com/contoso", "Platform")
                .expect("snapshot")
                .prs_merged
                .iter()
                .any(|pr| pr.id == 32001)
        );

        // A background failure keeps the form open with an actionable message.
        state.open_link_form();
        state.link_form.busy = true;
        state.link_form.request = 9;
        state.link_form.pending = Some(pending_link(32002));
        assert!(state.apply(crate::state::Msg::AdoLink {
            request: 9,
            result: Err("HTTP 404".into()),
        }));
        assert!(state.link_form.open);
        assert!(!state.link_form.busy);
        let error = state.link_form.error.clone().expect("fetch failure");
        assert!(error.contains("may not exist") && error.contains("HTTP 404"));
    }

    #[test]
    fn ado_link_modal_fits_both_window_sizes() {
        for (width, height) in [(1360.0, 860.0), (1040.0, 680.0)] {
            let runtime = render_sized(fixtures::ado_link_error, (width, height));
            let input = runtime.presented("ado-link-input").expect("link input").0;
            let submit = runtime.presented("ado-link-submit").expect("open button").0;
            for (name, rect) in [("input", input), ("submit", submit)] {
                assert!(
                    rect[0] >= 0.0
                        && rect[1] >= 0.0
                        && rect[0] + rect[2] <= width
                        && rect[1] + rect[3] <= height,
                    "{name} is clipped at {width}×{height}: {rect:?}"
                );
            }
            assert!(runtime.find("ado-link-error").is_some());
        }
    }

    #[test]
    fn the_shortcut_sheet_lists_the_ado_link_command() {
        assert!(
            ui::SHORTCUTS
                .iter()
                .any(|(chord, label)| *chord == "mod+l" && *label == "Open Azure DevOps link")
        );
    }

    fn drag_between(runtime: &mut Runtime<State>, start: (f32, f32), end: (f32, f32)) {
        runtime.pointer_move(start.0, start.1);
        runtime.pointer_down(start.0, start.1);
        runtime.frame(1.0 / 60.0);
        runtime.pointer_move(end.0, end.1);
        runtime.frame(1.0 / 60.0);
        runtime.pointer_up(end.0, end.1);
        runtime.frame(1.0 / 60.0);
    }

    /// Wheel the page until `key` is actually under the pointer, not merely laid out below the
    /// viewport. Tall previews stay partially clipped, so test a point in their visible part.
    fn scroll_key_into_view(runtime: &mut Runtime<State>, key: &str, size: (f32, f32)) {
        let point = (size.0 / 2.0, size.1 / 2.0);
        for _ in 0..40 {
            if let Some((rect, _)) = runtime.presented(key) {
                let x = (rect[0] + rect[2] / 2.0).clamp(1.0, size.0 - 1.0);
                let top = rect[1].max(1.0);
                let bottom = (rect[1] + rect[3]).min(size.1 - 1.0);
                if bottom > top {
                    let y = (top + 6.0).min(bottom - 1.0);
                    if runtime
                        .element_at(x, y)
                        .is_some_and(|picked| picked.key() == Some(key))
                    {
                        return;
                    }
                }
            }
            runtime.pointer_move(point.0, point.1);
            runtime.wheel(point.0, point.1, -160.0);
            runtime.frame(1.0 / 60.0);
        }
        panic!("could not scroll {key} into view");
    }

    fn click_at(runtime: &mut Runtime<State>, point: (f32, f32)) {
        runtime.pointer_move(point.0, point.1);
        runtime.pointer_down(point.0, point.1);
        runtime.pointer_up(point.0, point.1);
        runtime.frame(1.0 / 60.0);
    }

    fn shift_click_at(runtime: &mut Runtime<State>, point: (f32, f32)) {
        runtime.physical_input(rune::PhysicalInput::Modifiers(rune::Mods {
            shift: true,
            ..rune::Mods::default()
        }));
        runtime.pointer_move(point.0, point.1);
        runtime.pointer_down(point.0, point.1);
        runtime.pointer_up(point.0, point.1);
        runtime.frame(1.0 / 60.0);
        runtime.physical_input(rune::PhysicalInput::Modifiers(rune::Mods::default()));
    }

    fn copy_selection(
        runtime: &mut Runtime<State>,
        clipboard: &rune::clipboard::MemoryClipboard,
    ) -> String {
        press(runtime, command_key('c'));
        clipboard
            .text()
            .map(|text| text.to_string())
            .unwrap_or_default()
    }

    /// The drawn selection carries zero-width sentinels for blank source lines; copying removes
    /// them. Compare against the copied form when asserting on source text.
    fn plain_selection_text(text: &str) -> String {
        text.replace('\u{200B}', "")
    }

    #[test]
    fn pipeline_run_log_drag_selects_copies_and_extends_with_shift() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pipelines, size);
            let expected = runtime
                .state
                .run_view
                .as_ref()
                .and_then(|view| view.log.as_ref())
                .map(|log| log.lines.join("\n"))
                .expect("fixture run log");
            assert!(
                expected.contains("\n\n"),
                "{size:?} fixture keeps blank log lines"
            );
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);

            scroll_key_into_view(&mut runtime, "run-log-text", size);
            // The first visible hit can be a sliver at the minimum size. Keep wheeling so the
            // drag and Shift-click have several lines of room inside the 520 point log card.
            for _ in 0..10 {
                let point = (size.0 / 2.0, size.1 / 2.0);
                runtime.pointer_move(point.0, point.1);
                runtime.wheel(point.0, point.1, -160.0);
                runtime.frame(1.0 / 60.0);
            }
            let rect = runtime
                .presented("run-log-text")
                .unwrap_or_else(|| panic!("{size:?} run log text"))
                .0;
            drag_between(
                &mut runtime,
                (rect[0] + 20.0, rect[1] + 8.0),
                (rect[0] + 180.0, rect[1] + 8.0 + 3.0 * 18.0),
            );
            let dragged = runtime.selected_text().expect("drag selects log lines");
            assert!(
                dragged.contains('\n'),
                "{size:?} the drag spans lines: {dragged:?}"
            );
            assert!(
                expected.contains(&dragged),
                "{size:?} dragged text is plain log text: {dragged:?}"
            );
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                dragged,
                "{size:?} copy matches the drag selection"
            );

            let shift_point = (
                rect[0] + 250.0,
                (rect[1] + 8.0 + 4.0 * 18.0).min(size.1 - 20.0),
            );
            shift_click_at(&mut runtime, shift_point);
            let extended = runtime
                .selected_text()
                .expect("shift-click extends the log");
            assert!(
                extended.len() > dragged.len() && extended.starts_with(&dragged),
                "{size:?} shift-click extends the same selection: {extended:?}"
            );
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                extended,
                "{size:?} copy follows the extended selection"
            );

            press(&mut runtime, command_key('a'));
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                expected,
                "{size:?} Cmd+A/C copies the whole log without gutter text"
            );
        }
    }

    fn select_gastro_module(runtime: &mut Runtime<State>) {
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                let selected = "/src/Catalog.Modules/Gastro/GastroModule.cs".to_string();
                view.selected = Some(selected.clone());
                view.file = view.file_cache.get(&selected).cloned();
                view.selected_line = None;
            }
        });
        runtime.frame(1.0 / 60.0);
    }

    /// The split test needs a two-sided change with the fixture's blank line; the added file is
    /// unified-only now.
    fn select_modified_gastro_module(runtime: &mut Runtime<State>) {
        runtime.update(|s, _| {
            if let Some(view) = &mut s.diff_view {
                let selected = "/src/Catalog.Modules/Gastro/GastroModule.cs".to_string();
                if let Some(change) = view.files.iter_mut().find(|change| change.path == selected) {
                    change.change_type = "edit".into();
                }
                view.selected = Some(selected.clone());
                view.file = view.file_cache.get(&selected).cloned();
                view.selected_line = None;
            }
        });
        runtime.frame(1.0 / 60.0);
    }

    fn gastro_expected_text(runtime: &Runtime<State>) -> String {
        runtime
            .state
            .diff_view
            .as_ref()
            .and_then(|view| view.file.as_ref())
            .map(|diff| {
                diff.lines
                    .iter()
                    .filter(|line| line.kind != crate::diff::DiffLineKind::Hunk)
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .expect("fixture diff")
    }

    #[test]
    fn diff_unified_drag_shift_and_copy_keep_blank_lines_without_gutter() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);
            select_gastro_module(&mut runtime);
            let expected = gastro_expected_text(&runtime);
            assert!(
                expected.contains("\n\n"),
                "{size:?} fixture has a blank added line"
            );

            runtime.update(|_, tx| tx.scroll_into_view("diff-code-right-1"));
            for _ in 0..10 {
                runtime.frame(1.0 / 60.0);
            }
            let first = runtime
                .presented("diff-code-right-1")
                .unwrap_or_else(|| panic!("{size:?} first diff line"))
                .0;
            let third = runtime
                .presented("diff-code-right-3")
                .unwrap_or_else(|| panic!("{size:?} third diff line"))
                .0;

            // A plain click on code places a caret instead of opening a comment; Shift-click
            // then extends it across the blank line.
            click_at(&mut runtime, (first[0] + 1.0, first[1] + first[3] / 2.0));
            assert!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .is_none_or(|view| view.composer.is_none() && view.selected_line.is_none()),
                "{size:?} clicking code must not open a line comment"
            );
            shift_click_at(&mut runtime, (third[0] + 20.0, third[1] + third[3] / 2.0));
            let clicked = runtime
                .selected_text()
                .expect("Shift-click extends a click-started caret");
            assert!(
                plain_selection_text(&clicked).contains("\n\n"),
                "{size:?} click then Shift-click spans the blank line: {clicked:?}"
            );
            assert!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .is_none_or(|view| view.composer.is_none() && view.selected_line.is_none()),
                "{size:?} Shift-click on code must not open a line comment"
            );

            drag_between(
                &mut runtime,
                (first[0] + 1.0, first[1] + first[3] / 2.0),
                (third[0] + 20.0, third[1] + third[3] / 2.0),
            );
            let dragged = runtime.selected_text().expect("drag selects diff code");
            let dragged_plain = plain_selection_text(&dragged);
            assert!(
                dragged.contains('\u{200B}') && dragged_plain.contains("\n\n"),
                "{size:?} the blank source line survives: {dragged:?}"
            );
            assert!(
                expected.contains(&dragged_plain),
                "{size:?} the drag is source text only: {dragged_plain:?}"
            );
            assert!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .is_none_or(|view| view.composer.is_none() && view.selected_line.is_none()),
                "{size:?} dragging must not open a line comment"
            );
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                dragged_plain,
                "{size:?} copy matches the diff drag"
            );

            let later = runtime
                .presented("diff-code-right-4")
                .unwrap_or_else(|| panic!("{size:?} later diff line"))
                .0;
            shift_click_at(
                &mut runtime,
                (later[0] + later[2] / 2.0, later[1] + later[3] / 2.0),
            );
            let extended = runtime
                .selected_text()
                .expect("shift-click extends the diff selection");
            let extended_plain = plain_selection_text(&extended);
            assert!(
                extended_plain.len() > dragged_plain.len()
                    && extended_plain.starts_with(&dragged_plain),
                "{size:?} shift-click extends the drag: {extended_plain:?}"
            );
            assert!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .is_none_or(|view| view.composer.is_none() && view.selected_line.is_none()),
                "{size:?} shift-click extends text instead of commenting"
            );
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                extended_plain,
                "{size:?} copy follows the extended diff selection"
            );

            press(&mut runtime, command_key('a'));
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                expected,
                "{size:?} Cmd+A/C copies every code line and excludes numbers/markers"
            );
        }
    }

    #[test]
    fn diff_split_drag_shift_and_copy_stay_in_the_focused_pane() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);
            select_modified_gastro_module(&mut runtime);
            let expected = gastro_expected_text(&runtime);

            click(&mut runtime, "diff-layout-split");
            runtime.update(|_, tx| tx.scroll_into_view("diff-code-right-1"));
            for _ in 0..10 {
                runtime.frame(1.0 / 60.0);
            }
            let first = runtime
                .presented("diff-code-right-1")
                .unwrap_or_else(|| panic!("{size:?} split first line"))
                .0;
            let third = runtime
                .presented("diff-code-right-3")
                .unwrap_or_else(|| panic!("{size:?} split third line"))
                .0;
            click_at(&mut runtime, (first[0] + 1.0, first[1] + first[3] / 2.0));
            assert!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .is_none_or(|view| view.composer.is_none() && view.selected_line.is_none()),
                "{size:?} split code click must not open a line comment"
            );
            shift_click_at(&mut runtime, (third[0] + 20.0, third[1] + third[3] / 2.0));
            let clicked = runtime
                .selected_text()
                .expect("split Shift-click extends a click-started caret");
            assert!(
                plain_selection_text(&clicked).contains("\n\n"),
                "{size:?} split click then Shift-click spans the blank line: {clicked:?}"
            );

            drag_between(
                &mut runtime,
                (first[0] + 1.0, first[1] + first[3] / 2.0),
                (third[0] + 20.0, third[1] + third[3] / 2.0),
            );
            let dragged = runtime.selected_text().expect("drag selects the new pane");
            let dragged_plain = plain_selection_text(&dragged);
            assert!(
                dragged_plain.contains("\n\n"),
                "{size:?} the split pane keeps blank lines: {dragged_plain:?}"
            );
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                dragged_plain,
                "{size:?} split copy matches the drag, both panes excluded"
            );

            let later = runtime
                .presented("diff-code-right-4")
                .unwrap_or_else(|| panic!("{size:?} split later line"))
                .0;
            shift_click_at(
                &mut runtime,
                (later[0] + later[2] / 2.0, later[1] + later[3] / 2.0),
            );
            let extended = runtime
                .selected_text()
                .expect("shift-click extends the split pane");
            let extended_plain = plain_selection_text(&extended);
            assert!(
                extended_plain.len() > dragged_plain.len()
                    && extended_plain.starts_with(&dragged_plain),
                "{size:?} split shift-click extends: {extended_plain:?}"
            );
            assert!(
                runtime
                    .state
                    .diff_view
                    .as_ref()
                    .is_none_or(|view| view.composer.is_none() && view.selected_line.is_none()),
                "{size:?} split shift-click does not comment"
            );
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                extended_plain,
                "{size:?} split copy follows the extended selection"
            );

            press(&mut runtime, command_key('a'));
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                expected,
                "{size:?} split Cmd+A/C copies only the focused pane's code"
            );
        }
    }

    #[test]
    fn repository_file_explorer_preview_shift_click_extends_and_copies_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repository_files, size);
            let repo = runtime.state.selected_repo_ref().expect("repo").clone();
            let expected = {
                let explorer = runtime.state.repo_explorer(&repo).expect("explorer");
                let content = explorer
                    .content("/src/Catalog.Api/Startup.cs")
                    .expect("preview content");
                content
                    .text
                    .as_deref()
                    .expect("text preview")
                    .lines()
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);
            let rect = runtime
                .presented("repo-explorer-preview-text")
                .unwrap_or_else(|| panic!("{size:?} preview text"))
                .0;
            drag_between(
                &mut runtime,
                (rect[0] + 52.0, rect[1] + 8.0),
                (rect[0] + 200.0, rect[1] + 70.0),
            );
            let dragged = runtime.selected_text().expect("drag selects source");
            let dragged_plain = plain_selection_text(&dragged);
            assert!(
                dragged_plain.contains('\n'),
                "{size:?} drag spans source lines: {dragged_plain:?}"
            );
            shift_click_at(
                &mut runtime,
                (rect[0] + 120.0, (rect[1] + 150.0).min(size.1 - 20.0)),
            );
            let extended = runtime
                .selected_text()
                .expect("shift-click extends the source preview");
            let extended_plain = plain_selection_text(&extended);
            assert!(
                extended_plain.len() > dragged_plain.len()
                    && extended_plain.starts_with(&dragged_plain),
                "{size:?} source shift-click extends: {extended_plain:?}"
            );
            assert!(
                expected.contains(&extended_plain),
                "{size:?} extended selection stays source text: {extended_plain:?}"
            );
            assert_eq!(
                copy_selection(&mut runtime, &clipboard),
                extended_plain,
                "{size:?} copy matches the shared source preview selection"
            );
        }
    }

    #[test]
    fn pr_create_form_shows_selected_reviewers_and_a_bounded_picker_at_both_sizes_and_themes() {
        for light in [false, true] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                let mut runtime = render_sized(fixtures::pr_create, size);
                if light {
                    runtime.update(|state, _| state.theme = crate::state::ThemeChoice::Light);
                }
                let reviewers = vec![
                    crate::model::IdentityRef {
                        id: "identity-alex".into(),
                        display_name: "Alex Morgan".into(),
                        unique_name: "alex@contoso.com".into(),
                    },
                    crate::model::IdentityRef {
                        id: "identity-sam".into(),
                        display_name: "Sam Lee".into(),
                        unique_name: "sam@contoso.com".into(),
                    },
                ];
                runtime.update(|state, _| {
                    if let Some(form) = state.pr_create.as_mut() {
                        form.reviewers = reviewers.clone();
                    }
                });
                settle(&mut runtime);

                for key in [
                    "pr-create-modal",
                    "pr-create-reviewers",
                    "pr-create-reviewer-value-trigger",
                    "pr-create-reviewer-chip-identity-alex",
                    "pr-create-reviewer-chip-identity-sam",
                ] {
                    assert!(
                        runtime.find(key).is_some(),
                        "{key} is missing from the create form at {size:?}"
                    );
                }
                assert!(
                    runtime.find("pr-create-template-hint").is_none(),
                    "no template hint appears without an applied template at {size:?}"
                );
                let [x, y, w, h] = keyed_rect(&runtime, "pr-create-modal");
                assert!(
                    x >= 0.0 && y >= 0.0 && x + w <= size.0 + 0.5 && y + h <= size.1 + 0.5,
                    "the create form overlay covers {size:?}: {x},{y} {w}x{h}"
                );
                let picker = keyed_rect(&runtime, "pr-create-reviewer-value-trigger");
                assert!(
                    picker[0] >= x && picker[0] + picker[2] <= x + w + 0.5,
                    "the reviewer picker stays inside the form at {size:?}: {picker:?} vs {x},{w}"
                );
                let fields = keyed_rect(&runtime, "pr-create-fields");
                let submit = keyed_rect(&runtime, "pr-create-submit");
                assert!(
                    fields[1] >= 0.0 && fields[1] + fields[3] <= size.1 + 0.5,
                    "the scrollable field area stays inside the window at {size:?}: {fields:?}"
                );
                assert!(
                    submit[2] > 0.0
                        && submit[1] >= fields[1] + fields[3] - 0.5
                        && submit[1] + submit[3] <= size.1 + 0.5,
                    "the submit action sits below the fields and inside the window at {size:?}: {submit:?} vs {fields:?}"
                );

                // The selected identities are chips, and pressing a chip's remove button removes it
                // without any request.
                click(&mut runtime, "pr-create-reviewer-chip-remove-identity-alex");
                settle(&mut runtime);
                assert!(
                    runtime
                        .state
                        .pr_create
                        .as_ref()
                        .is_some_and(|form| form.reviewers.len() == 1),
                    "pressing a chip removes that reviewer at {size:?}"
                );
                assert!(
                    runtime
                        .find("pr-create-reviewer-chip-identity-alex")
                        .is_none(),
                    "{size:?}"
                );

                // Opening the picker runs the query hook with an empty search and clears
                // stale lookup results; render itself never searches.
                runtime.update(|state, _| {
                    if let Some(form) = state.pr_create.as_mut() {
                        let search = form.reviewer_picker.search_mut();
                        search.text = "stale".into();
                        search.focus = 5;
                        form.reviewer_query = rune::TextEdit::new("stale");
                        form.reviewer_results = vec![crate::model::IdentityRef {
                            id: "stale".into(),
                            display_name: "Stale Result".into(),
                            unique_name: "stale@contoso.com".into(),
                        }];
                    }
                });
                click(&mut runtime, "pr-create-reviewer-value-trigger");
                settle(&mut runtime);
                let form = runtime.state.pr_create.as_ref().expect("form");
                assert!(
                    form.reviewer_results.is_empty() && form.reviewer_query.text.is_empty(),
                    "opening the picker starts a fresh bounded search at {size:?}"
                );
                assert!(
                    runtime.state.shared.drain().is_empty(),
                    "an empty search starts no worker at {size:?}"
                );

                // Eight lookup results become a bounded option list; choosing one adds only
                // that identity and never starts a worker from render.
                runtime.update(|state, _| {
                    if let Some(form) = state.pr_create.as_mut() {
                        form.reviewer_results = (0..8)
                            .map(|index| crate::model::IdentityRef {
                                id: format!("result-{index}"),
                                display_name: format!("Alex Result {index}"),
                                unique_name: format!("alex{index}@contoso.com"),
                            })
                            .collect();
                        let search = form.reviewer_picker.search_mut();
                        search.text = "alex".into();
                        search.focus = 4;
                    }
                });
                settle(&mut runtime);
                assert!(
                    runtime.find("pr-create-reviewer-hint").is_some(),
                    "the picker footer is present at {size:?}"
                );
                let rows = keyed_prefix_elements(&runtime, "pr-create-reviewer-option-");
                assert!(
                    !rows.is_empty() && rows.len() <= 8,
                    "the picker bounds its mounted options at {size:?}: {}",
                    rows.len()
                );
                for row in &rows {
                    assert!(
                        row.rect[0] >= x && row.rect[0] + row.rect[2] <= x + w + 0.5,
                        "reviewer option stays inside the form's width at {size:?}: {:?}",
                        row.rect
                    );
                }
                click(&mut runtime, "pr-create-reviewer-option-result-0");
                settle(&mut runtime);
                assert!(
                    runtime.state.pr_create.as_ref().is_some_and(|form| form
                        .reviewers
                        .iter()
                        .any(|reviewer| reviewer.id == "result-0")),
                    "choosing a result adds that identity at {size:?}"
                );

                // Backspace on an empty search removes the last chip.
                let before = runtime
                    .state
                    .pr_create
                    .as_ref()
                    .map_or(0, |form| form.reviewers.len());
                runtime.update(|state, _| {
                    if let Some(form) = state.pr_create.as_mut() {
                        let search = form.reviewer_picker.search_mut();
                        search.text.clear();
                        search.focus = 0;
                    }
                });
                press(&mut runtime, plain_key(rune::Key::Backspace));
                let after = runtime
                    .state
                    .pr_create
                    .as_ref()
                    .map_or(0, |form| form.reviewers.len());
                assert_eq!(
                    after,
                    before - 1,
                    "Backspace removes the last selected reviewer at {size:?}"
                );
                assert!(
                    runtime.state.shared.drain().is_empty(),
                    "selecting and removing reviewers starts no worker at {size:?}"
                );
            }
        }
    }

    #[test]
    fn pr_thread_filters_render_and_filter_overview_threads_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            for key in [
                "pr-thread-filter-all",
                "pr-thread-filter-unresolved",
                "pr-thread-filter-mine",
            ] {
                assert!(runtime.find(key).is_some(), "{key} exists at {size:?}");
            }
            assert!(runtime.find("pr-comment-thread-9102").is_some());
            assert!(runtime.find("pr-comment-thread-9106").is_some());

            runtime
                .update(|s, _| s.set_pr_thread_filter(crate::comments::PrThreadFilter::Unresolved));
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("pr-comment-thread-9102").is_none(),
                "resolved threads hide under Unresolved at {size:?}"
            );
            assert!(runtime.find("pr-comment-thread-9101").is_some());

            runtime.update(|s, _| s.set_pr_thread_filter(crate::comments::PrThreadFilter::Mine));
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("pr-comment-thread-9106").is_none(),
                "threads without an Alex comment hide under Mine at {size:?}"
            );
            assert!(runtime.find("pr-comment-thread-9103").is_some());

            runtime.update(|s, _| s.toggle_pr_comments_system());
            runtime.update(|s, _| s.set_pr_thread_filter(crate::comments::PrThreadFilter::All));
            runtime.frame(1.0 / 60.0);
            assert!(
                runtime.find("pr-comment-thread-9107").is_some(),
                "the system toggle stays independent of the filter at {size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "filtering renders from state at {size:?}"
            );
        }
    }

    #[test]
    fn markdown_prose_pills_links_and_decorates_cached_tokens_in_both_themes() {
        let content = "See [the runbook](https://example.com/runbook), PROJ-41851, #31915 \
and @Alex Morgan. Unknown PROJ-99999, #99999 and @Nobody stay plain.";
        for (fixture, theme) in [
            (fixtures::pr_detail as fn(&mut State), "dark"),
            (fixtures::pr_detail_light as fn(&mut State), "light"),
        ] {
            for size in [(1360.0, 860.0), (1040.0, 680.0)] {
                let mut runtime = render_sized(fixture, size);
                runtime.update(|state, _| {
                    let key = state
                        .pr_comments
                        .as_ref()
                        .map(|comments| comments.key.clone())
                        .expect("fixture comments");
                    let thread = crate::comments::PrThread {
                        id: 99_001,
                        status: Some("active".into()),
                        comments: vec![crate::comments::PrThreadComment {
                            id: 990_011,
                            author: Some(crate::comments::PrThreadAuthor {
                                display_name: Some("Alex Morgan".into()),
                                unique_name: Some("alex@contoso.com".into()),
                            }),
                            content: Some(content.into()),
                            ..Default::default()
                        }],
                        ..Default::default()
                    };
                    if let Some(comments) = state.pr_comments.as_mut() {
                        comments.key = key;
                        comments.threads = crate::comments::ThreadIndex::from_threads(vec![thread]);
                        comments.loading = false;
                        comments.error = None;
                    }
                });
                settle(&mut runtime);
                let body = "pr-comment-body-99001-990011";
                assert!(runtime.find(body).is_some(), "{theme} {size:?}");

                let jira = keyed_prefix_elements(&runtime, &format!("{body}-jira-PROJ-41851"));
                assert_eq!(jira.len(), 1, "cached Jira key is a chip: {theme} {size:?}");
                let pull = keyed_prefix_elements(&runtime, &format!("{body}-pr-31915"));
                assert_eq!(
                    pull.len(),
                    1,
                    "cached PR number is a chip: {theme} {size:?}"
                );
                let mention =
                    keyed_prefix_elements(&runtime, &format!("{body}-mention-Alex-Morgan"));
                assert_eq!(
                    mention.len(),
                    1,
                    "cached mention is a badge: {theme} {size:?}"
                );
                for unresolved in [
                    format!("{body}-jira-PROJ-99999"),
                    format!("{body}-pr-99999"),
                    format!("{body}-mention-Nobody"),
                ] {
                    assert!(
                        keyed_prefix_elements(&runtime, &unresolved).is_empty(),
                        "unresolved {unresolved} stays plain: {theme} {size:?}"
                    );
                }
                assert!(
                    runtime.state.shared.drain().is_empty(),
                    "inline decorations start no work: {theme} {size:?}"
                );

                // A pill link keeps the existing external routing.
                let (x, y) = runtime
                    .find("https://example.com/runbook")
                    .unwrap_or_else(|| panic!("pill link at {theme} {size:?}"));
                runtime.pointer_down(x, y);
                runtime.pointer_up(x, y);
                runtime.frame(1.0 / 60.0);
                assert_eq!(
                    runtime.take_url_requests(),
                    vec!["https://example.com/runbook".to_string()],
                    "pill link opens externally: {theme} {size:?}"
                );

                // Pressing the Jira chip opens its cached issue URL.
                let key = jira[0].key.clone().expect("Jira chip key");
                runtime.update(|_, tx| tx.scroll_into_view(&key));
                runtime.frame(1.0 / 60.0);
                assert_eq!(
                    click_and_take_urls(&mut runtime, &key),
                    vec!["https://contoso.atlassian.net/browse/PROJ-41851".to_string()],
                    "Jira chip opens its issue: {theme} {size:?}"
                );
            }
        }
    }

    #[test]
    fn pr_description_decorates_resolved_tokens_and_routes_links() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pr_detail, size);
            runtime.update(|state, _| {
                edit_pr(state, 31_915, |pr| {
                    pr.description = "See [the runbook](https://example.com/runbook) and \
PROJ-41851 / #31915 / @Marta Kovač. PROJ-99999 stays plain."
                        .into();
                });
            });
            settle(&mut runtime);
            let prefix = "pr-description-31915";
            assert_eq!(
                keyed_prefix_elements(&runtime, &format!("{prefix}-jira-PROJ-41851")).len(),
                1,
                "{size:?}"
            );
            assert_eq!(
                keyed_prefix_elements(&runtime, &format!("{prefix}-pr-31915")).len(),
                1,
                "{size:?}"
            );
            assert_eq!(
                keyed_prefix_elements(&runtime, &format!("{prefix}-mention-Marta-Kova")).len(),
                1,
                "{size:?}"
            );
            assert!(
                keyed_prefix_elements(&runtime, &format!("{prefix}-jira-PROJ-99999")).is_empty(),
                "{size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "description decorations start no work at {size:?}"
            );
            let (x, y) = runtime
                .find("https://example.com/runbook")
                .unwrap_or_else(|| panic!("description pill link at {size:?}"));
            runtime.pointer_down(x, y);
            runtime.pointer_up(x, y);
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                runtime.take_url_requests(),
                vec!["https://example.com/runbook".to_string()],
                "{size:?}"
            );
        }
    }

    #[test]
    fn repository_readme_renders_pill_links_and_resolved_tokens() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::repositories, size);
            runtime.update(|state, _| {
                state.jira_issues.insert(
                    "PROJ-41851".into(),
                    crate::jira::JiraIssue {
                        key: "PROJ-41851".into(),
                        summary: "Catalog pagination".into(),
                        web_url: "https://contoso.atlassian.net/browse/PROJ-41851".into(),
                        ..Default::default()
                    },
                );
                if let Some(repo) = state.selected_repo_ref().cloned()
                    && let Some(readme_state) = state.repo_readme.get_mut(&repo.key())
                    && let Some(readme) = readme_state.readme.as_mut()
                {
                    readme.content = "# Catalog\n\nDocs: [runbook](https://example.com/readme). \
Fixes PROJ-41851 and #31915. Unknown PROJ-99999 stays plain.\n"
                        .into();
                }
            });
            settle(&mut runtime);
            let body = "repo-readme-body";
            assert!(runtime.find(body).is_some(), "{size:?}");
            assert_eq!(
                keyed_prefix_elements(&runtime, &format!("{body}-jira-PROJ-41851")).len(),
                1,
                "{size:?}"
            );
            assert_eq!(
                keyed_prefix_elements(&runtime, &format!("{body}-pr-31915")).len(),
                1,
                "{size:?}"
            );
            assert!(
                keyed_prefix_elements(&runtime, &format!("{body}-jira-PROJ-99999")).is_empty(),
                "{size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "README decorations start no work at {size:?}"
            );
            let (x, y) = runtime
                .find("https://example.com/readme")
                .unwrap_or_else(|| panic!("README pill link at {size:?}"));
            runtime.pointer_down(x, y);
            runtime.pointer_up(x, y);
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                runtime.take_url_requests(),
                vec!["https://example.com/readme".to_string()],
                "{size:?}"
            );
        }
    }

    #[test]
    fn diff_comment_prose_resolves_tokens_without_network_work() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer_comments, size);
            runtime.update(|state, _| {
                state.jira_issues.insert(
                    "PROJ-41851".into(),
                    crate::jira::JiraIssue {
                        key: "PROJ-41851".into(),
                        summary: "Catalog pagination".into(),
                        web_url: "https://contoso.atlassian.net/browse/PROJ-41851".into(),
                        ..Default::default()
                    },
                );
                let thread = crate::comments::PrThread {
                    id: 991_001,
                    status: Some("active".into()),
                    thread_context: Some(crate::comments::PrThreadContext {
                        file_path: Some("/src/Catalog.Api/Program.cs".into()),
                        right_file_start: Some(crate::comments::PrLinePosition {
                            line: Some(86),
                            offset: Some(1),
                        }),
                        ..Default::default()
                    }),
                    comments: vec![crate::comments::PrThreadComment {
                        id: 991_011,
                        author: Some(crate::comments::PrThreadAuthor {
                            display_name: Some("Alex Morgan".into()),
                            unique_name: Some("alex@contoso.com".into()),
                        }),
                        content: Some(
                            "Cached [runbook](https://example.com/diff) PROJ-41851 #31931 \
@Alex Morgan and plain PROJ-99999."
                                .into(),
                        ),
                        ..Default::default()
                    }],
                    ..Default::default()
                };
                if let Some(view) = state.diff_view.as_mut() {
                    view.threads = crate::comments::ThreadIndex::from_threads(vec![thread]);
                    view.threads_loading = false;
                }
                let pr = state.diff_view.as_ref().map(|view| view.pr.clone());
                if let Some(pr) = pr {
                    let prose = state.prose_links_for_pr(&pr);
                    if let Some(view) = state.diff_view.as_mut() {
                        view.prose = prose;
                    }
                }
            });
            settle(&mut runtime);
            let body = "diff-comment-body-991001-991011";
            assert!(runtime.find(body).is_some(), "{size:?}");
            assert_eq!(
                keyed_prefix_elements(&runtime, &format!("{body}-jira-PROJ-41851")).len(),
                1,
                "{size:?}"
            );
            assert_eq!(
                keyed_prefix_elements(&runtime, &format!("{body}-pr-31931")).len(),
                1,
                "{size:?}"
            );
            assert_eq!(
                keyed_prefix_elements(&runtime, &format!("{body}-mention-Alex-Morgan")).len(),
                1,
                "{size:?}"
            );
            assert!(
                keyed_prefix_elements(&runtime, &format!("{body}-jira-PROJ-99999")).is_empty(),
                "{size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "diff comment decorations start no work at {size:?}"
            );
            let (x, y) = runtime
                .find("https://example.com/diff")
                .unwrap_or_else(|| panic!("diff pill link at {size:?}"));
            runtime.pointer_down(x, y);
            runtime.pointer_up(x, y);
            runtime.frame(1.0 / 60.0);
            assert_eq!(
                runtime.take_url_requests(),
                vec!["https://example.com/diff".to_string()],
                "{size:?}"
            );
        }
    }

    #[test]
    fn pr_inbox_page_filter_matches_a_pull_request_number() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            runtime.state.shared.drain();
            let in_flight = runtime.state.sync.in_flight;
            let target = runtime
                .state
                .all_open_prs()
                .into_iter()
                .find(|pr| pr.id == 31_931)
                .cloned()
                .expect("fixture pull request");

            for query in ["31931".to_string(), "#31931".to_string()] {
                runtime.update(|s, _| s.search = rune::TextEdit::new(query.clone()));
                runtime.frame(1.0 / 60.0);
                let visible = ui::prs::visible_prs(&runtime.state);
                assert_eq!(visible.len(), 1, "{size:?} {query}");
                assert_eq!(visible[0].id, 31_931, "{size:?} {query}");
                assert!(
                    runtime.state.shared.drain().is_empty(),
                    "{size:?} a number filter starts no worker work"
                );
                assert_eq!(runtime.state.sync.in_flight, in_flight, "{size:?}");
                assert!(!runtime.state.pr_inbox_history.loading, "{size:?}");
            }

            // A prefix is an id lookup too, so it must not match 31931 by title or branch.
            runtime.update(|s, _| s.search = rune::TextEdit::new("3193"));
            runtime.frame(1.0 / 60.0);
            assert!(
                ui::prs::visible_prs(&runtime.state).is_empty(),
                "{size:?} 3193 does not match 31931"
            );

            // Text queries keep the existing field matching.
            runtime.update(|s, _| s.search = rune::TextEdit::new("gateway"));
            runtime.frame(1.0 / 60.0);
            let visible = ui::prs::visible_prs(&runtime.state);
            assert!(
                visible.iter().any(|pr| pr.id == 31_931),
                "{size:?} text still matches title/branch fields"
            );

            // The number shorthand never bypasses the repository sync selection.
            runtime.update(|s, _| {
                s.search = rune::TextEdit::new("#31931");
                s.repo_selection.insert(
                    target.org_url.clone(),
                    std::collections::HashMap::from([(
                        target.project.clone(),
                        vec!["Catalog".to_string()],
                    )]),
                );
            });
            runtime.frame(1.0 / 60.0);
            assert!(
                ui::prs::visible_prs(&runtime.state).is_empty(),
                "{size:?} an excluded repository stays hidden"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} repo-allowed filtering stays local"
            );
        }
    }

    #[test]
    fn pr_create_form_applies_a_template_hint_and_never_starts_network_work_on_render() {
        let mut state = State::init();
        fixtures::pr_create(&mut state);
        if let Some(form) = state.pr_create.as_mut() {
            // The fixture fills the description; an empty, untouched field is what receives a
            // template.
            form.description = rune::TextEdit::default();
            form.description_touched = false;
            form.template_request = 3;
        }
        assert!(state.apply(state::Msg::PrCreateTemplate {
            request: 3,
            path: Some(".azuredevops/pull_request_template.md".into()),
            result: Ok(Some("## Checklist\n\n- [ ] Tests added".into())),
        }));
        let mut runtime = render_state(state, (1040.0, 680.0));
        settle(&mut runtime);
        assert!(
            runtime.state.pr_create.as_ref().is_some_and(|form| {
                form.description.text == "## Checklist\n\n- [ ] Tests added"
                    && form.template_hint.as_deref()
                        == Some(".azuredevops/pull_request_template.md")
            }),
            "the template fills the description and records its path"
        );
        assert!(
            runtime.find("pr-create-template-hint").is_some(),
            "the quiet template hint appears under the description"
        );
        assert!(
            runtime.state.shared.drain().is_empty(),
            "render never starts a template, reviewer or create worker"
        );
        let [x, y, w, h] = keyed_rect(&runtime, "pr-create-modal");
        let submit = keyed_rect(&runtime, "pr-create-submit");
        assert!(
            x >= 0.0 && y >= 0.0 && x + w <= 1040.5 && y + h <= 680.5,
            "the create form overlay covers the window: {x},{y} {w}x{h}"
        );
        assert!(
            submit[1] + submit[3] <= 680.5,
            "the create action stays inside the minimum window: {submit:?}"
        );
    }

    #[test]
    fn pr_copy_as_markdown_renders_in_both_menus_and_copies_cached_state() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            let clipboard = rune::clipboard::memory();
            runtime.use_clipboard(&clipboard);
            let id = 31_931;
            let row_key = pr_row_key(&runtime.state, "Platform", id);
            hover(&mut runtime, &row_key);
            click(&mut runtime, &format!("pr-row-more-{id}"));
            let copy_key = format!("pr-row-copy-markdown-{id}");
            assert!(runtime.find(&copy_key).is_some(), "{size:?}");
            click(&mut runtime, &copy_key);
            // The success toast appears only after the clipboard acknowledges the write.
            settle(&mut runtime);
            let copied = clipboard
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default();
            assert!(
                copied.starts_with("#31931 fix: PROJ-41053"),
                "{size:?} {copied}"
            );
            assert!(
                copied.contains("Platform / GatewayApi · Alex Morgan"),
                "{size:?}"
            );
            assert!(
                copied.contains("**Status:** Active · Mergeable"),
                "{size:?}"
            );
            assert!(copied.contains("pullrequest/31931"), "{size:?}");
            assert!(runtime.state.pr_row_menu.is_none(), "{size:?}");
            assert!(
                runtime
                    .state
                    .toast
                    .as_ref()
                    .is_some_and(|toast| toast.text.contains("copied as Markdown")),
                "{size:?}"
            );
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");
        }

        let mut runtime = render(fixtures::pr_detail);
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        click(&mut runtime, "pr-action-menu");
        assert!(runtime.find("pr-copy-markdown").is_some());
        runtime.update(|_, tx| tx.scroll_into_view("pr-copy-markdown"));
        settle(&mut runtime);
        click(&mut runtime, "pr-copy-markdown");
        let copied = clipboard
            .text()
            .map(|text| text.to_string())
            .unwrap_or_default();
        assert!(copied.starts_with("#31915 feat: PROJ-41851"), "{copied}");
        assert!(runtime.state.pr_action_menu.is_none());
    }

    #[test]
    fn inline_copy_controls_confirm_only_after_the_clipboard_acknowledges() {
        let mut runtime = render(fixtures::pr_detail);
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        assert!(!runtime.state.copy_copied("pr-copy-link"));
        assert!(clipboard.text().is_none(), "render never copies");

        click(&mut runtime, "pr-copy-link");
        settle(&mut runtime);
        assert!(
            runtime.state.copy_copied("pr-copy-link"),
            "the check mark starts only after the write completes"
        );
        let content = clipboard.content().expect("clipboard content");
        assert_eq!(
            content.text(),
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?devbridge=web"
        );
        assert_eq!(
            content.url(),
            Some(
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?devbridge=web"
            ),
            "the native URL format is offered beside plain text"
        );
        assert!(
            content
                .url_title()
                .is_some_and(|title| title.contains("#31915"))
        );

        // The confirmation is transient and returns to the resting control. Unit runtimes do
        // not install the app poll hook, so advance the same state machine directly.
        runtime.update(|s, _| assert!(s.poll_copy_feedback(10.0)));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.copy_copied("pr-copy-link"));

        // A rejected write must not show a copied check or the success toast.
        clipboard.fail_writes(Some("denied"));
        click(&mut runtime, "pr-copy-link");
        settle(&mut runtime);
        assert!(!runtime.state.copy_copied("pr-copy-link"));
        assert!(
            runtime
                .state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.error && toast.text.contains("Could not copy")),
            "a failed clipboard write reports an error"
        );
        clipboard.fail_writes(None);

        // Same-handler supersession: the earlier control never confirms, the winner does.
        runtime.update(|s, tx| {
            s.copy_text(Some("copy-a"), "first", None, tx);
            s.copy_text(Some("copy-b"), "winner", None, tx);
        });
        settle(&mut runtime);
        assert!(!runtime.state.copy_copied("copy-a"));
        assert!(runtime.state.copy_copied("copy-b"));
        assert_eq!(
            clipboard.text().map(|text| text.to_string()).as_deref(),
            Some("winner")
        );
    }

    #[test]
    fn copy_as_markdown_sends_markdown_text_and_an_html_rendering() {
        let mut runtime = render_sized(fixtures::pull_requests_inbox, (1360.0, 860.0));
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        let id = 31_931;
        let row_key = pr_row_key(&runtime.state, "Platform", id);
        hover(&mut runtime, &row_key);
        click(&mut runtime, &format!("pr-row-more-{id}"));
        click(&mut runtime, &format!("pr-row-copy-markdown-{id}"));
        settle(&mut runtime);

        let content = clipboard.content().expect("clipboard content");
        assert!(content.text().starts_with("#31931 fix: PROJ-41053"));
        let html = content.html().expect("rich HTML form");
        assert!(html.contains("<strong>#31931"), "{html}");
        assert!(html.contains("<strong>Status:</strong>"), "{html}");
        assert!(html.contains("<a href=\"https://dev.azure.com/"), "{html}");

        // Failure is reported instead of the success toast.
        clipboard.fail_writes(Some("denied"));
        hover(&mut runtime, &row_key);
        click(&mut runtime, &format!("pr-row-more-{id}"));
        click(&mut runtime, &format!("pr-row-copy-markdown-{id}"));
        settle(&mut runtime);
        assert!(
            runtime
                .state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.error && toast.text.contains("Could not copy")),
            "a rejected Markdown copy reports an error"
        );
        clipboard.fail_writes(None);
    }

    #[test]
    fn prose_selection_menu_offers_look_up_and_translate_but_source_code_keeps_its_own() {
        let mut runtime = render(fixtures::pr_detail);
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);
        runtime.update(|_, tx| tx.select_text("pr-shell-branches", 0..8));
        runtime.frame(1.0 / 60.0);
        let [x, y, _w, h] = keyed_rect(&runtime, "pr-shell-branches");
        runtime.secondary_down(x + 8.0, y + h * 0.5);
        runtime.secondary_up(x + 8.0, y + h * 0.5);
        runtime.frame(1.0 / 60.0);
        let menu = runtime.popup_menu().expect("prose selection menu");
        assert!(menu.find("copy").is_some_and(|item| item.is_enabled()));
        assert!(
            menu.find(ui::TRANSLATE_MENU_ID).is_some(),
            "prose offers Translate"
        );
        if cfg!(any(target_os = "macos", target_os = "ios")) {
            assert!(
                menu.find(ui::LOOK_UP_MENU_ID).is_some(),
                "Apple platforms offer system Look Up"
            );
        }
        assert!(runtime.take_url_requests().is_empty());
        assert!(clipboard.text().is_none(), "opening a menu never copies");

        runtime
            .resolve_popup(Some(ui::TRANSLATE_MENU_ID))
            .expect("pick translate");
        runtime.frame(1.0 / 60.0);
        let urls = runtime.take_url_requests();
        assert_eq!(urls.len(), 1);
        assert!(urls[0].contains("translate.google.com"), "{:?}", urls[0]);
        assert!(urls[0].contains("feat%2FPRO"), "{:?}", urls[0]);

        if cfg!(any(target_os = "macos", target_os = "ios")) {
            runtime.update(|_, tx| tx.select_text("pr-shell-branches", 0..8));
            runtime.frame(1.0 / 60.0);
            runtime.secondary_down(x + 8.0, y + h * 0.5);
            runtime.secondary_up(x + 8.0, y + h * 0.5);
            runtime.frame(1.0 / 60.0);
            runtime
                .resolve_popup(Some(ui::LOOK_UP_MENU_ID))
                .expect("pick look up");
            runtime.frame(1.0 / 60.0);
            let requests = runtime.take_look_up_requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].term(), "feat/PRO");
            assert!(requests[0].rect().is_some());
        }

        // Source code keeps Rune's built-in copy menu and its own selection copy behavior.
        let mut diff = render(fixtures::diff_viewer);
        diff.update(|_, tx| tx.select_text("diff-code-right-84", 0..5));
        diff.frame(1.0 / 60.0);
        let [x, y, _w, h] = keyed_rect(&diff, "diff-code-right-84");
        diff.secondary_down(x + 4.0, y + h * 0.5);
        diff.secondary_up(x + 4.0, y + h * 0.5);
        diff.frame(1.0 / 60.0);
        let menu = diff.popup_menu().expect("source selection menu");
        assert!(menu.find("copy").is_some_and(|item| item.is_enabled()));
        assert!(menu.find(ui::TRANSLATE_MENU_ID).is_none());
        assert!(menu.find(ui::LOOK_UP_MENU_ID).is_none());
    }

    #[test]
    fn panic_fallback_keeps_the_window_and_reload_recovers_from_the_cache() {
        PANIC_ONCE.store(true, Ordering::SeqCst);
        let spec = AppSpec::<State> {
            min_size: Some((1040.0, 680.0)),
            ..AppSpec::new(
                "panic-recovery",
                (1360.0, 860.0),
                State::init,
                panic_once_view,
            )
        };
        let mut runtime = rune::App::new(spec)
            .recover_panics_with(ui::panic_fallback)
            .capture_panic_location(true)
            .on_panic(record_panic)
            .headless_runtime((1360.0, 860.0), Env::new(true, 1.0));
        runtime.frame(0.0);

        assert!(
            runtime.find("panic-fallback").is_some(),
            "a caught render panic shows the fallback instead of closing the window"
        );
        assert!(runtime.find("panic-reload").is_some());
        assert!(runtime.find("panic-copy-details").is_some());
        assert!(
            runtime
                .state
                .last_panic
                .as_deref()
                .is_some_and(|details| details.contains("intentional render panic")),
            "on_panic records the report for diagnostics"
        );
        assert!(runtime.panic_report().is_some());

        let (x, y) = runtime.find("panic-reload").expect("reload");
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);
        assert!(runtime.panic_report().is_none(), "reload clears the latch");
        assert!(runtime.find("panic-fallback").is_none());
        assert!(
            runtime.find("shell").is_some(),
            "the normal view renders again from reloaded cache state"
        );
        assert!(runtime.state.last_panic.is_none());
    }

    #[test]
    fn pr_saved_views_panel_saves_applies_deletes_and_fits_at_both_sizes() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            let platform = project_key(&runtime.state, "Platform");
            runtime.update(|s, _| {
                s.pr_view = state::PrView::Merged;
                s.pr_project = Some(platform);
                s.pr_sort = state::PrSort::Title;
                s.pr_group = state::PrGroup::None;
            });
            runtime.frame(1.0 / 60.0);
            runtime.state.shared.drain();

            click(&mut runtime, "pr-preset-trigger");
            assert!(runtime.find("pr-presets-panel").is_some(), "{size:?}");
            assert!(runtime.find("pr-preset-empty").is_some(), "{size:?}");
            assert!(disabled(&runtime, "pr-preset-save"), "{size:?}");
            let rect = keyed_rect(&runtime, "pr-presets-panel");
            assert!(rect[0] >= 0.0, "{size:?} panel starts on screen: {rect:?}");
            assert!(
                rect[0] + rect[2] <= size.0,
                "{size:?} panel fits horizontally: {rect:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} opening the panel starts no work"
            );

            click(&mut runtime, "pr-preset-name");
            type_text(&mut runtime, "Review queue");
            assert!(!disabled(&runtime, "pr-preset-save"), "{size:?}");
            click(&mut runtime, "pr-preset-save");
            assert!(runtime.state.pr_presets.len() == 1, "{size:?}");
            assert!(runtime.find("pr-presets-panel").is_none(), "{size:?}");
            assert!(
                runtime
                    .state
                    .db
                    .pref("pr_filter_presets")
                    .unwrap()
                    .is_some_and(|payload| payload.contains("Review queue")),
                "{size:?} the preset is persisted"
            );

            runtime.update(|s, _| {
                s.pr_view = state::PrView::Open;
                s.pr_project = None;
                s.pr_sort = state::PrSort::Updated;
                s.pr_group = state::PrGroup::Project;
                s.pr_cursor = Some("stale".into());
            });
            runtime.frame(1.0 / 60.0);
            click(&mut runtime, "pr-preset-trigger");
            assert!(runtime.find("pr-preset-0").is_some(), "{size:?}");
            click(&mut runtime, "pr-preset-0");
            assert_eq!(runtime.state.pr_view, state::PrView::Merged, "{size:?}");
            assert_eq!(runtime.state.pr_sort, state::PrSort::Title, "{size:?}");
            assert_eq!(runtime.state.pr_group, state::PrGroup::None, "{size:?}");
            assert!(runtime.state.pr_project.is_some(), "{size:?}");
            assert_ne!(
                runtime.state.pr_cursor.as_deref(),
                Some("stale"),
                "{size:?} applying a view resets the list cursor"
            );
            assert!(!runtime.state.pr_presets_open, "{size:?}");
            assert!(runtime.find("pr-presets-panel").is_none(), "{size:?}");
            assert!(!runtime.state.pr_inbox_history.loading, "{size:?}");

            // A case-insensitive duplicate is refused, not appended.
            click(&mut runtime, "pr-preset-trigger");
            click(&mut runtime, "pr-preset-name");
            type_text(&mut runtime, "REVIEW QUEUE");
            click(&mut runtime, "pr-preset-save");
            assert_eq!(runtime.state.pr_presets.len(), 1, "{size:?}");
            assert!(runtime.find("pr-presets-panel").is_some(), "{size:?}");
            press(&mut runtime, plain_key(rune::Key::Escape));
            assert!(!runtime.state.pr_presets_open, "{size:?} Escape closes");
            assert!(runtime.find("pr-presets-panel").is_none(), "{size:?}");

            click(&mut runtime, "pr-preset-trigger");
            click(&mut runtime, "pr-preset-delete-0");
            assert!(runtime.state.pr_presets.is_empty(), "{size:?}");
            assert!(runtime.find("pr-presets-panel").is_none(), "{size:?}");
            assert_eq!(
                runtime
                    .state
                    .db
                    .pref("pr_filter_presets")
                    .unwrap()
                    .as_deref(),
                Some("[]"),
                "{size:?}"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} saved views start no worker work"
            );
            assert_eq!(runtime.state.selected_pr, None, "{size:?}");
        }
    }

    #[test]
    fn pr_row_rerun_checks_requires_a_cached_failed_evaluation() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            let pr = runtime
                .state
                .all_open_prs()
                .into_iter()
                .find(|row| row.id == 31_931)
                .cloned()
                .expect("fixture pull request");
            let row_key = pr_row_key(&runtime.state, "Platform", pr.id);
            let rerun_key = format!("pr-row-rerun-{}", pr.id);
            assert!(!ui::prs::row_actions(&runtime.state, &pr).rerun_checks);

            hover(&mut runtime, &row_key);
            click(&mut runtime, &format!("pr-row-more-{}", pr.id));
            assert!(runtime.find(&rerun_key).is_none(), "{size:?}");
            press(&mut runtime, plain_key(rune::Key::Escape));

            runtime.update(|s, _| {
                s.pr_checks.insert(
                    pr.key(),
                    vec![
                        crate::model::Policy {
                            name: "Build · Gateway".into(),
                            kind: "Build".into(),
                            status: "approved".into(),
                            blocking: true,
                            evaluation_id: "eval-approved".into(),
                            ..crate::model::Policy::default()
                        },
                        crate::model::Policy {
                            name: "Build · Gateway failures".into(),
                            kind: "Build".into(),
                            status: "rejected".into(),
                            blocking: true,
                            evaluation_id: "eval-gateway".into(),
                            ..crate::model::Policy::default()
                        },
                    ],
                );
            });
            runtime.frame(1.0 / 60.0);
            let actions = ui::prs::row_actions(&runtime.state, &pr);
            assert!(actions.rerun_checks, "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} eligibility is decided from the cache"
            );

            hover(&mut runtime, &row_key);
            click(&mut runtime, &format!("pr-row-more-{}", pr.id));
            assert!(runtime.find(&rerun_key).is_some(), "{size:?}");
            click(&mut runtime, &rerun_key);
            assert!(runtime.state.pr_row_menu.is_none(), "{size:?}");
            assert!(runtime.state.selected_pr.is_none(), "{size:?}");
            assert!(
                runtime
                    .state
                    .policy_rerun_errors
                    .contains_key("eval-gateway"),
                "{size:?} the explicit requeue path ran"
            );
            assert!(
                runtime
                    .state
                    .toast
                    .as_ref()
                    .is_some_and(|toast| toast.error && toast.text.contains("provider")),
                "{size:?}"
            );
            assert!(
                !runtime
                    .state
                    .policy_rerun_errors
                    .contains_key("eval-approved"),
                "{size:?} only failed evaluations are requeued"
            );

            // A passing evaluation never exposes the action.
            runtime.update(|s, _| {
                s.toast = None;
                s.policy_rerun_errors.clear();
                s.pr_checks.insert(
                    pr.key(),
                    vec![crate::model::Policy {
                        status: "approved".into(),
                        evaluation_id: "eval-approved".into(),
                        ..crate::model::Policy::default()
                    }],
                );
            });
            runtime.frame(1.0 / 60.0);
            assert!(!ui::prs::row_actions(&runtime.state, &pr).rerun_checks);
            hover(&mut runtime, &row_key);
            click(&mut runtime, &format!("pr-row-more-{}", pr.id));
            assert!(runtime.find(&rerun_key).is_none(), "{size:?}");
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} rendering requeue eligibility starts no work"
            );
            press(&mut runtime, plain_key(rune::Key::Escape));
        }
    }

    #[test]
    fn pr_following_filter_markers_and_clear_all_are_app_local() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::pull_requests_inbox, size);
            let pr = runtime
                .state
                .all_open_prs()
                .into_iter()
                .find(|row| row.id == 31_931)
                .cloned()
                .expect("fixture pull request");
            let marker = format!("pr-followed-marker-{}", pr.id);
            assert!(
                runtime.find("pr-filter-chip-following").is_some(),
                "{size:?}"
            );
            assert!(runtime.find(&marker).is_none(), "{size:?}");

            runtime.update(|s, _| s.toggle_pr_follow(&pr));
            runtime.frame(1.0 / 60.0);
            assert!(runtime.state.is_pr_followed(&pr), "{size:?}");
            assert!(runtime.find(&marker).is_some(), "{size:?}");
            assert_eq!(
                runtime.state.db.load_followed_prs().unwrap().len(),
                1,
                "{size:?}"
            );

            click(&mut runtime, "pr-filter-chip-following");
            assert!(runtime.state.pr_followed_only, "{size:?}");
            let visible = ui::prs::visible_prs(&runtime.state);
            assert!(!visible.is_empty(), "{size:?}");
            assert!(
                visible.iter().all(|row| runtime.state.is_pr_followed(row)),
                "{size:?} only followed rows remain"
            );
            assert!(
                runtime.state.shared.drain().is_empty(),
                "{size:?} following filters locally"
            );

            runtime.update(|s, _| s.pr_author = Some("nobody@example.com".into()));
            runtime.frame(1.0 / 60.0);
            assert!(ui::prs::visible_prs(&runtime.state).is_empty(), "{size:?}");
            assert!(
                runtime.find("pr-filter-chip-following").is_some(),
                "{size:?} the chip survives an empty result"
            );
            assert!(
                runtime.find("pr-followed-empty-clear").is_some(),
                "{size:?}"
            );
            assert!(runtime.find("pr-filter-clear-all").is_some(), "{size:?}");

            click(&mut runtime, "pr-filter-clear-all");
            assert!(!runtime.state.pr_followed_only, "{size:?}");
            assert!(runtime.state.pr_author.is_none(), "{size:?}");
            assert!(
                runtime.find("pr-filter-chip-following").is_some(),
                "{size:?}"
            );
            assert!(!ui::prs::visible_prs(&runtime.state).is_empty(), "{size:?}");
        }

        let mut runtime = render(fixtures::pr_detail);
        let pr = runtime
            .state
            .selected_pr_ref()
            .cloned()
            .expect("fixture PR");
        runtime.update(|s, _| s.toggle_pr_follow(&pr));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("pr-followed-marker-detail").is_some());
        click(&mut runtime, "pr-action-menu");
        assert!(runtime.find("pr-follow").is_some());
        runtime.update(|_, tx| tx.scroll_into_view("pr-follow"));
        settle(&mut runtime);
        click(&mut runtime, "pr-follow");
        assert!(!runtime.state.is_pr_followed(&pr));
        assert!(runtime.state.pr_action_menu.is_none());
        assert!(runtime.state.db.load_followed_prs().unwrap().is_empty());
    }

    #[test]
    fn repository_branch_rows_browse_on_press_and_copy_stays_in_place() {
        let mut runtime = render_sized(fixtures::repository_branches, (1040.0, 680.0));
        let clipboard = rune::clipboard::memory();
        runtime.use_clipboard(&clipboard);

        click(&mut runtime, "repo-branch-copy-feature/catalog-cache");
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert_eq!(runtime.state.repo_files_view, state::RepoFilesView::Refs);
        assert_eq!(
            clipboard
                .text()
                .map(|text| text.to_string())
                .unwrap_or_default(),
            "feature/catalog-cache"
        );

        click(&mut runtime, "repo-branch-feature/catalog-cache");
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        assert_eq!(
            runtime.state.repo_files_view,
            state::RepoFilesView::Browse,
            "pressing a ref row sets it and returns to Browse"
        );
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .and_then(|explorer| explorer.reference.clone()),
            Some(crate::explorer::RepoRef::new(
                crate::explorer::RepoRefKind::Branch,
                "feature/catalog-cache"
            ))
        );
    }

    #[test]
    fn repository_tag_rows_browse_on_press() {
        let mut runtime = render_sized(fixtures::repository_branches, (1040.0, 680.0));
        click(&mut runtime, "repo-branches-tab-tags");
        click(&mut runtime, "repo-tag-v2.4.0");
        assert_eq!(runtime.state.repo_mode, state::RepoMode::Files);
        let repo = runtime.state.selected_repo_ref().expect("repo").clone();
        assert_eq!(
            runtime
                .state
                .repo_explorer(&repo)
                .and_then(|explorer| explorer.reference.clone()),
            Some(crate::explorer::RepoRef::new(
                crate::explorer::RepoRefKind::Tag,
                "v2.4.0"
            ))
        );
    }

    #[test]
    fn own_comments_offer_inline_edit_and_delete_without_requests() {
        let mut runtime = render_sized(fixtures::pr_detail, (1360.0, 860.0));
        assert!(
            runtime.find("pr-comment-menu-9103-91031").is_some(),
            "own comment offers a quiet overflow"
        );
        assert_eq!(
            runtime
                .elements()
                .iter()
                .filter(|element| element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("pr-comment-edit-9103-91031")))
                .count(),
            0,
            "Edit is not a permanent text action"
        );
        assert!(
            runtime.find("pr-comment-menu-9106-91061").is_none(),
            "another author's comment offers no edit action"
        );

        runtime.update(|_, tx| tx.scroll_into_view("pr-comment-menu-9103-91031"));
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-comment-menu-9103-91031");
        settle(&mut runtime);
        assert!(runtime.find("pr-comment-menu-edit-9103-91031").is_some());
        assert!(runtime.find("pr-comment-menu-delete-9103-91031").is_some());
        runtime.update(|_, tx| tx.scroll_into_view("pr-comment-menu-edit-9103-91031"));
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-comment-menu-edit-9103-91031");
        settle(&mut runtime);
        for key in [
            "pr-comment-edit-input-9103-91031",
            "pr-comment-save-9103-91031",
            "pr-comment-cancel-9103-91031",
        ] {
            assert!(runtime.find(key).is_some(), "{key} renders");
        }
        assert!(
            runtime.state.shared.drain().is_empty(),
            "opening the editor starts no request"
        );
        runtime.update(|_, tx| tx.scroll_into_view("pr-comment-cancel-9103-91031"));
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-comment-cancel-9103-91031");
        settle(&mut runtime);
        assert!(runtime.find("pr-comment-edit-input-9103-91031").is_none());

        runtime.update(|_, tx| tx.scroll_into_view("pr-comment-menu-9103-91031"));
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-comment-menu-9103-91031");
        settle(&mut runtime);
        runtime.update(|_, tx| tx.scroll_into_view("pr-comment-menu-delete-9103-91031"));
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-comment-menu-delete-9103-91031");
        settle(&mut runtime);
        assert!(
            runtime
                .find("pr-comment-delete-confirm-9103-91031")
                .is_some(),
            "delete asks for an inline confirmation"
        );
        assert!(
            runtime
                .find("pr-comment-delete-confirm-submit-9103-91031")
                .is_some()
        );
        assert!(runtime.state.shared.drain().is_empty());
        runtime.update(|_, tx| tx.scroll_into_view("pr-comment-cancel-9103-91031"));
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-comment-cancel-9103-91031");
        assert!(
            runtime
                .find("pr-comment-delete-confirm-9103-91031")
                .is_none()
        );
    }

    #[test]
    fn abandoned_pull_request_detail_menu_offers_reactivate() {
        let mut runtime = render_sized(fixtures::pr_detail, (1360.0, 860.0));
        runtime.update(|s, _| {
            for snapshot in s.snapshots.values_mut() {
                for pr in snapshot.prs_open.iter_mut() {
                    if pr.id == 31_915 {
                        pr.status = "abandoned".into();
                        pr.closed = Some("2026-12-01T10:00:00Z".into());
                    }
                }
            }
        });
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, "pr-action-menu");
        assert!(
            runtime.find("pr-menu-reactivate").is_some(),
            "abandoned PRs expose Reactivate"
        );
        assert!(
            runtime.find("pr-menu-abandon").is_none(),
            "an abandoned PR cannot be abandoned again"
        );
        click(&mut runtime, "pr-menu-reactivate");
        assert!(runtime.find("pr-reactivate-info").is_some());
        assert!(runtime.find("pr-action-confirm").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "opening the confirmation writes nothing"
        );
        click(&mut runtime, "pr-action-cancel");
    }

    #[test]
    fn abandoned_inbox_row_menu_offers_reactivate() {
        let mut runtime = render_sized(fixtures::pull_requests_inbox, (1360.0, 860.0));
        let mut id = 0;
        runtime.update(|s, _| {
            for snapshot in s.snapshots.values_mut() {
                for pr in snapshot.prs_open.iter_mut() {
                    if pr.id == 31_915 {
                        pr.status = "abandoned".into();
                        pr.closed = Some("2026-12-01T10:00:00Z".into());
                        id = pr.id;
                    }
                }
            }
        });
        assert_eq!(id, 31_915);
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, &format!("pr-row-more-{id}"));
        assert!(
            runtime.find(&format!("pr-row-reactivate-{id}")).is_some(),
            "the inbox row menu exposes Reactivate for abandoned PRs"
        );
        assert!(
            runtime.find(&format!("pr-row-complete-{id}")).is_none(),
            "an abandoned row has no completion action"
        );
        assert!(runtime.state.shared.drain().is_empty());
    }

    #[test]
    fn diff_thread_filters_and_mention_results_render_without_requests() {
        for size in [(1360.0, 860.0), (1040.0, 680.0)] {
            let mut runtime = render_sized(fixtures::diff_viewer, size);
            for key in [
                "diff-thread-filter-all",
                "diff-thread-filter-unresolved",
                "diff-thread-filter-mine",
            ] {
                assert!(runtime.find(key).is_some(), "{key} renders at {size:?}");
            }
            runtime.update(|s, _| {
                s.set_diff_thread_filter(crate::comments::PrThreadFilter::Unresolved)
            });
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("diff-thread-9102").is_none());
            assert!(runtime.find("diff-thread-9101").is_some());

            runtime.update(|s, _| s.set_diff_thread_filter(crate::comments::PrThreadFilter::Mine));
            runtime.frame(1.0 / 60.0);
            assert!(runtime.find("diff-thread-9104").is_none());
            assert!(runtime.find("diff-thread-9101").is_some());
            assert!(runtime.state.shared.drain().is_empty());
        }

        let mut runtime = render_sized(fixtures::diff_viewer, (1360.0, 860.0));
        runtime.update(|s, _| {
            s.set_diff_thread_filter(crate::comments::PrThreadFilter::All);
            if let Some(view) = s.diff_view.as_mut() {
                view.composer = None;
            }
            s.start_diff_line_comment(crate::comments::CommentSide::Right, 84);
            if let Some(composer) = s.diff_view.as_mut().and_then(|view| view.composer.as_mut()) {
                composer.text = rune::TextEdit::new("Hi @pri");
                composer.text.set_caret(7);
                composer.mention.open = true;
                composer.mention.start = 3;
                composer.mention.end = 7;
                composer.mention.query = "pri".into();
                composer.mention.results = vec![
                    crate::model::IdentityRef {
                        id: "id-1".into(),
                        display_name: "Priya Raman".into(),
                        unique_name: "priya@contoso.com".into(),
                    },
                    crate::model::IdentityRef {
                        id: "id-2".into(),
                        display_name: "Sam Lee".into(),
                        unique_name: "sam@contoso.com".into(),
                    },
                ];
            }
        });
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("pr-mention-results").is_some());
        assert!(runtime.find("pr-mention-0").is_some());
        assert!(
            runtime.state.shared.drain().is_empty(),
            "the mention list renders from state"
        );
        press(&mut runtime, plain_key(rune::Key::Down));
        press(&mut runtime, plain_key(rune::Key::Enter));
        assert_eq!(
            runtime
                .state
                .diff_view
                .as_ref()
                .and_then(|view| view.composer.as_ref())
                .map(|composer| composer.text.text.clone()),
            Some("Hi @Sam Lee ".into()),
            "Down moves the selection and Enter inserts it"
        );
    }

    #[test]
    fn sidebar_open_pr_count_opens_the_repository_pull_requests() {
        let mut runtime = render(fixtures::repositories);
        let repo = runtime
            .state
            .snapshots
            .values()
            .flat_map(|snapshot| snapshot.repos.iter())
            .find(|repo| {
                runtime
                    .state
                    .snapshot(&repo.org_url, &repo.project)
                    .is_some_and(|snapshot| snapshot.open_prs_for_repo(&repo.name) > 0)
            })
            .cloned()
            .expect("fixture repository with an open pull request");
        let count_key = format!("sidebar-repo-prs-{}", repo.id);
        runtime.update(|_, tx| tx.scroll_into_view(&count_key));
        runtime.frame(1.0 / 60.0);
        click(&mut runtime, &count_key);
        assert_eq!(runtime.state.screen, state::Screen::Repositories);
        assert_eq!(
            runtime.state.selected_repo.as_deref(),
            Some(repo.key().as_str())
        );
        assert_eq!(runtime.state.repo_mode, state::RepoMode::PullRequests);
        assert!(
            runtime.find("repo-pr-queue").is_some(),
            "the repository PR workspace is open"
        );
    }
}
