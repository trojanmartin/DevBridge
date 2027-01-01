//! Deterministic sample data for headless scenes and empty/error states.
//! None of this is written to Azure DevOps, and it is never persisted in normal runs.

use chrono::{Duration, Utc};
use std::sync::Arc;
use std::time::Instant;

use crate::az_rest::AuthMethod;
use crate::comments::{
    CommentSide, PrLinePosition, PrThread, PrThreadAuthor, PrThreadComment, PrThreadContext,
    ThreadIndex,
};
use crate::conflicts::{self, ConflictBlob};
use crate::deep_links::{ConfigState, DeepLinkStatus};
use crate::diff::{
    DiffLine, DiffLineKind, FileContent, FileDiff, FileSide, PrChange, PrCommit, PrIteration,
};
use crate::explorer::{
    BranchStats, RepoBranchesState, RepoBranchesTab, RepoCodeMatch, RepoCodeSearchMode,
    RepoCodeSearchState, RepoCommit, RepoCommitChange, RepoCommitsState, RepoExplorerState,
    RepoImage, RepoRef, RepoRefKind, RepoTreeEntry, RepoTreePage,
};
use crate::jira::{JiraIssue, JiraProjectMetadata};
use crate::model::RepoTag;
use crate::model::{
    BranchPolicyScope, Favorite, GroupMember, Me, MergeStrategy, Org, Pipeline, PipelineRun,
    Policy, Project, PullRequest, Recent, Repo, RepoReadme, Reviewer, RunDetail, Snapshot,
    TimelineRecord, order_timeline, sort_tags_newest_first,
};
use crate::release_tracker::{
    ReleaseComponent, ReleaseDetail, ReleaseJiraInformation, ReleaseJiraIssue, ReleaseJiraItem,
    ReleaseJiraReference, ReleaseManifest, ReleasePullRequest,
};
use crate::state::{
    AdoLinkForm, BranchState, CommentComposer, ConflictBlobState, ConflictDraft, DashboardChecks,
    Density, DiffContentMode, DiffImagePreview, DiffImageSide, DiffImageSideState, DiffLayout,
    DiffListMode, DiffStats, DiffView, FocusTarget, MergeForm, OrgForm, PipelineParameter,
    PrComments, PrCommitsState, PrConflictsState, PrDetail, PrFilterPreset, PrGroup,
    PrInboxAbandoned, PrInlineImageState, PrSort, PrTab, PrUpdatesState, PrView,
    ReleaseDetailState, ReleaseJiraGapState, ReleaseListState, RepoFilesView, RepoMode,
    RepoPrFilter, RepoPrHistory, RepoPrHistoryTrack, RepoReadmeState, RepoTagState,
    ReviewerGroupEntry, RunLog, RunPreview, RunView, Screen, SettingsCategory, SetupRepoGroup,
    SetupStep, State, SyncState, ThemeChoice, TriggerForm, TriggerParameter, UpdatePhase,
    WelcomeState, group_members_key,
};
use crate::updater;

const CONTOSO: &str = "https://dev.azure.com/contoso";
const FABRIKAM: &str = "https://dev.azure.com/fabrikam";

fn ago(minutes: i64) -> String {
    (Utc::now() - Duration::minutes(minutes)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn org_contoso() -> Org {
    Org::new("contoso", CONTOSO)
}

fn org_fabrikam() -> Org {
    Org::new("fabrikam", FABRIKAM)
}

fn orgs() -> Vec<Org> {
    vec![org_contoso(), org_fabrikam()]
}

fn projects() -> Vec<Project> {
    let mut rows = vec![
        project(
            "contoso",
            CONTOSO,
            "Platform",
            "proj-platform",
            "Core services and shared libraries",
        ),
        project(
            "contoso",
            CONTOSO,
            "Web",
            "proj-web",
            "Customer-facing web applications",
        ),
        project(
            "fabrikam",
            FABRIKAM,
            "Mobile",
            "proj-mobile",
            "iOS and Android clients",
        ),
    ];
    for row in &mut rows {
        row.selected = true;
    }
    rows
}

fn project(org_name: &str, org_url: &str, name: &str, id: &str, description: &str) -> Project {
    Project {
        org_url: org_url.into(),
        org_name: org_name.into(),
        name: name.into(),
        id: id.into(),
        description: description.into(),
        visibility: "private".into(),
        last_update: Some(ago(12_000)),
        selected: false,
    }
}

fn repos() -> Vec<Repo> {
    vec![
        repo("Platform", "repo-gateway", "GatewayApi", "main"),
        repo("Platform", "repo-catalog", "Catalog", "main"),
        repo("Platform", "repo-shared", "Shared", "main"),
        repo("Web", "repo-storefront", "Storefront", "main"),
        repo("Web", "repo-design", "DesignSystem", "main"),
        repo("Mobile", "repo-mobile-app", "MobileApp", "develop"),
        repo("Mobile", "repo-mobile-kit", "MobileKit", "main"),
    ]
}

fn repo(project: &str, id: &str, name: &str, branch: &str) -> Repo {
    let (org_url, org_name) = if project == "Mobile" {
        (FABRIKAM, "fabrikam")
    } else {
        (CONTOSO, "contoso")
    };
    Repo {
        org_url: org_url.into(),
        org_name: org_name.into(),
        project: project.into(),
        id: id.into(),
        name: name.into(),
        default_branch: branch.into(),
        web_url: format!(
            "{}/{}/_git/{name}",
            org_url,
            crate::model::encode_component(project)
        ),
        size: 8_420_000,
    }
}

#[allow(clippy::too_many_arguments)]
fn pr(
    project: &str,
    project_id: &str,
    repo: &str,
    id: i64,
    title: &str,
    author: &str,
    author_unique: &str,
    source: &str,
    target: &str,
    created_min: i64,
    status: &str,
    merge: &str,
    draft: bool,
    reviewers: Vec<Reviewer>,
    closed_min: Option<i64>,
) -> PullRequest {
    let (org_url, org_name) = if project == "Mobile" {
        (FABRIKAM, "fabrikam")
    } else {
        (CONTOSO, "contoso")
    };
    PullRequest {
        org_url: org_url.into(),
        org_name: org_name.into(),
        project: project.into(),
        project_id: project_id.into(),
        repo: repo.into(),
        id,
        title: title.into(),
        description: String::new(),
        author: author.into(),
        author_unique: author_unique.into(),
        source: source.into(),
        target: target.into(),
        created: ago(created_min),
        updated: ago(created_min / 2),
        closed: closed_min.map(ago),
        status: status.into(),
        merge_status: merge.into(),
        draft,
        reviewers,
        web_url: crate::model::pr_web_url(org_url, project, repo, id),
        last_merge_source_commit: format!("{id:040x}"),
        auto_complete: None,
    }
}

fn reviewer(name: &str, unique: &str, vote: i32, required: bool) -> Reviewer {
    Reviewer {
        id: format!("id-{unique}"),
        name: name.into(),
        unique_name: unique.into(),
        vote,
        required,
        is_reapprove: false,
        ..Reviewer::default()
    }
}

fn open_prs() -> Vec<PullRequest> {
    let mut rows = vec![
        pr(
            "Platform",
            "proj-platform",
            "Catalog",
            31915,
            "feat: PROJ-41851 expose catalog pagination in the public API",
            "Marta Kovač",
            "marta.kovac@contoso.com",
            "feat/PROJ-41851-catalog-pagination",
            "main",
            185,
            "active",
            "succeeded",
            false,
            vec![
                reviewer("Alex Morgan", "alex@contoso.com", 0, true),
                reviewer("Marta Kovač", "marta.kovac@contoso.com", 10, false),
            ],
            None,
        ),
        pr(
            "Platform",
            "proj-platform",
            "GatewayApi",
            31931,
            "fix: PROJ-41053 retry gateway timeouts with jitter",
            "Alex Morgan",
            "alex@contoso.com",
            "fix/PROJ-41053-gateway-retry",
            "main",
            42,
            "active",
            "succeeded",
            false,
            vec![
                reviewer("Elena Rossi", "elena.rossi@contoso.com", 10, true),
                reviewer("Kenji Sato", "kenji.sato@contoso.com", 5, false),
            ],
            None,
        ),
        pr(
            "Web",
            "proj-web",
            "Storefront",
            812,
            "chore: bump design tokens to 4.8",
            "Jonas Berg",
            "jonas.berg@contoso.com",
            "chore/tokens-4.8",
            "main",
            95,
            "active",
            "conflicts",
            true,
            vec![reviewer("Alex Morgan", "alex@contoso.com", 0, true)],
            None,
        ),
        pr(
            "Mobile",
            "proj-mobile",
            "MobileApp",
            1207,
            "feat: PROJ-42007 offline sync queue for field technicians",
            "Priya Nair",
            "priya.nair@fabrikam.com",
            "feat/PROJ-42007-offline-sync",
            "develop",
            330,
            "active",
            "succeeded",
            false,
            vec![
                reviewer("Alex Morgan", "alex@contoso.com", 0, true),
                reviewer("Priya Nair", "priya.nair@fabrikam.com", 10, false),
                reviewer("Sam Okafor", "sam.okafor@fabrikam.com", -5, false),
            ],
            None,
        ),
        pr(
            "Platform",
            "proj-platform",
            "Shared",
            31944,
            "build(deps): bump OpenTelemetry group to 1.9",
            "Dependabot",
            "bot@contoso.com",
            "dependabot/otel-1.9",
            "main",
            720,
            "active",
            "succeeded",
            false,
            vec![reviewer("Alex Morgan", "alex@contoso.com", 0, true)],
            None,
        ),
    ];
    if let Some(catalog) = rows.iter_mut().find(|pr| pr.id == 31915) {
        catalog.description =
            "Expose catalog pagination through the public API. Adds cursor metadata \
            to the catalog response, keeps the existing page-size limit and documents the new \
            `continuationToken` contract.\n\n- Cursor-based paging for `/catalog/items`\n- Stable \
            ordering by catalog item id\n- OpenAPI and migration notes updated"
                .into();
    }
    rows
}

fn merged_prs() -> Vec<PullRequest> {
    vec![
        pr(
            "Platform",
            "proj-platform",
            "Catalog",
            31893,
            "feat: PROJ-40522 add SKU search filters to catalog",
            "Alex Morgan",
            "alex@contoso.com",
            "feat/PROJ-40522-sku-filters",
            "main",
            1_440,
            "completed",
            "succeeded",
            false,
            vec![reviewer("Marta Kovač", "marta.kovac@contoso.com", 10, true)],
            Some(122),
        ),
        pr(
            "Web",
            "proj-web",
            "Storefront",
            805,
            "fix: cart badge count after partial returns",
            "Elena Rossi",
            "elena.rossi@contoso.com",
            "fix/cart-badge",
            "main",
            2_100,
            "completed",
            "succeeded",
            false,
            vec![reviewer("Alex Morgan", "alex@contoso.com", 10, true)],
            Some(1_340),
        ),
        pr(
            "Mobile",
            "proj-mobile",
            "MobileApp",
            1192,
            "perf: lazy home feed and image cache",
            "Priya Nair",
            "priya.nair@fabrikam.com",
            "perf/home-feed",
            "develop",
            5_200,
            "completed",
            "succeeded",
            false,
            vec![reviewer("Alex Morgan", "alex@contoso.com", 10, true)],
            Some(4_300),
        ),
        pr(
            "Platform",
            "proj-platform",
            "GatewayApi",
            31860,
            "refactor: split request routing from auth",
            "Kenji Sato",
            "kenji.sato@contoso.com",
            "refactor/routing",
            "main",
            8_600,
            "completed",
            "succeeded",
            false,
            vec![reviewer("Alex Morgan", "alex@contoso.com", 10, true)],
            Some(7_900),
        ),
    ]
}

/// Abandoned pull requests live outside the bounded snapshot, exactly like Azure DevOps history.
fn abandoned_prs() -> Vec<PullRequest> {
    vec![pr(
        "Platform",
        "proj-platform",
        "Catalog",
        31842,
        "feat: PROJ-41322 experimental checkout preview",
        "Marta Kovač",
        "marta.kovac@contoso.com",
        "feat/PROJ-41322-checkout-preview",
        "main",
        18_400,
        "abandoned",
        "conflicts",
        false,
        vec![reviewer("Alex Morgan", "alex@contoso.com", -5, true)],
        Some(17_900),
    )]
}

fn pipeline_data() -> Vec<Pipeline> {
    let mut rows = vec![
        pipeline("Platform", "Catalog CI", 101, ""),
        pipeline("Platform", "Gateway API", 102, "Services/API"),
        pipeline("Platform", "Shared Build", 103, "Libraries"),
        pipeline("Platform", "Billing worker", 104, "Services"),
        pipeline("Platform", "Identity API", 105, "Services/Identity"),
        pipeline("Web", "Storefront CI", 201, ""),
        pipeline("Web", "Design tokens", 202, "Frontend/Design"),
        pipeline("Mobile", "MobileApp CI", 301, ""),
        pipeline("Mobile", "MobileKit", 302, "Libraries"),
    ];
    // One deterministic disabled definition and one paused definition so both badges and the
    // inclusive Disabled filter render in scenes.
    if let Some(design) = rows.iter_mut().find(|pipeline| pipeline.id == 202) {
        design.disabled = true;
    }
    if let Some(identity) = rows.iter_mut().find(|pipeline| pipeline.id == 105) {
        identity.disabled = true;
        identity.paused = true;
    }
    rows
}

fn pipeline(project: &str, name: &str, id: i64, folder: &str) -> Pipeline {
    let (org_url, org_name) = if project == "Mobile" {
        (FABRIKAM, "fabrikam")
    } else {
        (CONTOSO, "contoso")
    };
    Pipeline {
        org_url: org_url.into(),
        org_name: org_name.into(),
        project: project.into(),
        id,
        name: name.into(),
        folder: folder.into(),
        web_url: crate::model::pipeline_web_url(org_url, project, id),
        disabled: false,
        paused: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    project: &str,
    pipeline_id: i64,
    pipeline_name: &str,
    id: i64,
    build: &str,
    status: &str,
    result: &str,
    queue_min: i64,
    duration_min: Option<i64>,
    branch: &str,
    repo: &str,
    requested: &str,
) -> PipelineRun {
    let (org_url, org_name) = if project == "Mobile" {
        (FABRIKAM, "fabrikam")
    } else {
        (CONTOSO, "contoso")
    };
    let queue_time = ago(queue_min);
    let start = if matches!(status, "completed" | "inProgress" | "cancelling") {
        Some(ago(queue_min - 1))
    } else {
        None
    };
    let finish = duration_min.map(|d| ago(queue_min - 1 - d));
    let parameters = match (pipeline_id, id) {
        (102, 3120) => vec![
            crate::model::RunParameter {
                name: "deployRegion".into(),
                value: "westeurope".into(),
            },
            crate::model::RunParameter {
                name: "env".into(),
                value: "prod".into(),
            },
            crate::model::RunParameter {
                name: "runSmokeTests".into(),
                value: "true".into(),
            },
            crate::model::RunParameter {
                name: "system.debug".into(),
                value: "false".into(),
            },
            crate::model::RunParameter {
                name: "system.pipelineStartTime".into(),
                value: "2026-11-29T10:00:00Z".into(),
            },
        ],
        (101, 8842) => vec![crate::model::RunParameter {
            name: "buildConfiguration".into(),
            value: "Release".into(),
        }],
        _ => Vec::new(),
    };
    PipelineRun {
        org_url: org_url.into(),
        org_name: org_name.into(),
        project: project.into(),
        pipeline_id,
        pipeline_name: pipeline_name.into(),
        id,
        build_number: build.into(),
        status: status.into(),
        result: result.into(),
        queue_time,
        start_time: start,
        finish_time: finish,
        source_branch: branch.into(),
        requested_by: requested.into(),
        repo: repo.into(),
        web_url: crate::model::run_web_url(org_url, project, id),
        parameters,
        pr_id: crate::model::pull_request_id_from_ref(branch),
        build_uri: format!("vstfs:///Build/Build/{id}"),
    }
}

fn runs() -> Vec<PipelineRun> {
    vec![
        run(
            "Platform",
            101,
            "Catalog CI",
            8842,
            "20261129.4",
            "inProgress",
            "none",
            4,
            None,
            "main",
            "Catalog",
            "Marta Kovač",
        ),
        run(
            "Platform",
            102,
            "Gateway API",
            3120,
            "20261129.11",
            "completed",
            "failed",
            22,
            Some(3),
            "refs/pull/31931/merge",
            "GatewayApi",
            "Kenji Sato",
        ),
        run(
            "Platform",
            103,
            "Shared Build",
            771,
            "20261129.2",
            "completed",
            "succeeded",
            61,
            Some(6),
            "main",
            "Shared",
            "CI",
        ),
        run(
            "Web",
            201,
            "Storefront CI",
            551,
            "20261129.8",
            "completed",
            "succeeded",
            35,
            Some(4),
            "refs/pull/812/merge",
            "Storefront",
            "Elena Rossi",
        ),
        run(
            "Web",
            202,
            "Design tokens",
            88,
            "20261129.1",
            "completed",
            "succeeded",
            121,
            Some(2),
            "main",
            "DesignSystem",
            "Jonas Berg",
        ),
        run(
            "Mobile",
            301,
            "MobileApp CI",
            1204,
            "20261129.6",
            "inProgress",
            "none",
            12,
            None,
            "develop",
            "MobileApp",
            "Priya Nair",
        ),
        run(
            "Mobile",
            302,
            "MobileKit",
            640,
            "20261129.3",
            "completed",
            "failed",
            188,
            Some(5),
            "main",
            "MobileKit",
            "Sam Okafor",
        ),
        run(
            "Platform",
            101,
            "Catalog CI",
            8841,
            "20261129.3",
            "completed",
            "succeeded",
            240,
            Some(7),
            "refs/pull/31915/merge",
            "Catalog",
            "CI",
        ),
        run(
            "Web",
            201,
            "Storefront CI",
            550,
            "20261128.7",
            "completed",
            "succeeded",
            1_360,
            Some(4),
            "main",
            "Storefront",
            "CI",
        ),
        run(
            "Mobile",
            301,
            "MobileApp CI",
            1203,
            "20261128.5",
            "completed",
            "succeeded",
            1_500,
            Some(9),
            "feat/PROJ-42007-offline-sync",
            "MobileApp",
            "CI",
        ),
        run(
            "Platform",
            102,
            "Gateway API",
            3119,
            "20261128.10",
            "completed",
            "canceled",
            2_900,
            Some(1),
            "main",
            "GatewayApi",
            "Alex Morgan",
        ),
        run(
            "Platform",
            103,
            "Shared Build",
            770,
            "20261128.2",
            "completed",
            "succeeded",
            3_100,
            Some(6),
            "main",
            "Shared",
            "CI",
        ),
        run(
            "Platform",
            101,
            "Catalog CI",
            8840,
            "20261128.2",
            "completed",
            "failed",
            3_400,
            Some(8),
            "main",
            "Catalog",
            "Marta Kovač",
        ),
        run(
            "Platform",
            101,
            "Catalog CI",
            8839,
            "20261127.1",
            "completed",
            "succeeded",
            4_700,
            Some(6),
            "main",
            "Catalog",
            "CI",
        ),
        run(
            "Platform",
            102,
            "Gateway API",
            3118,
            "20261127.9",
            "completed",
            "succeeded",
            5_000,
            Some(4),
            "main",
            "GatewayApi",
            "CI",
        ),
        run(
            "Web",
            201,
            "Storefront CI",
            549,
            "20261128.6",
            "completed",
            "failed",
            2_700,
            Some(3),
            "main",
            "Storefront",
            "Elena Rossi",
        ),
        run(
            "Web",
            202,
            "Design tokens",
            87,
            "20261128.0",
            "completed",
            "succeeded",
            3_800,
            Some(2),
            "main",
            "DesignSystem",
            "CI",
        ),
        run(
            "Mobile",
            301,
            "MobileApp CI",
            1202,
            "20261127.4",
            "completed",
            "failed",
            4_200,
            Some(10),
            "develop",
            "MobileApp",
            "Priya Nair",
        ),
    ]
}

fn snapshots() -> Vec<Snapshot> {
    let mut snapshots = Vec::new();
    for row in projects() {
        let key_project = row.name.clone();
        let repos: Vec<Repo> = repos()
            .into_iter()
            .filter(|r| r.project == key_project)
            .collect();
        let open: Vec<PullRequest> = open_prs()
            .into_iter()
            .filter(|p| p.project == key_project)
            .collect();
        let merged: Vec<PullRequest> = merged_prs()
            .into_iter()
            .filter(|p| p.project == key_project)
            .collect();
        let pipes: Vec<Pipeline> = pipeline_data()
            .into_iter()
            .filter(|p| p.project == key_project)
            .collect();
        let runs: Vec<PipelineRun> = runs()
            .into_iter()
            .filter(|r| r.project == key_project)
            .collect();
        snapshots.push(Snapshot {
            org_url: row.org_url.clone(),
            project: key_project,
            repos,
            prs_open: open,
            prs_merged: merged,
            pipelines: pipes,
            runs,
            fetched_at: ago(2),
            errors: Vec::new(),
            from_cache: false,
            sections: crate::model::SnapshotSections::ALL,
        });
    }
    snapshots
}

fn favorites() -> Vec<Favorite> {
    vec![
        fav("repo", "Platform", "repo-catalog", "Catalog"),
        fav("repo", "Web", "repo-storefront", "Storefront"),
        fav("pipeline", "Platform", "101", "Catalog CI"),
        fav("pipeline", "Mobile", "301", "MobileApp CI"),
    ]
}

fn fav(kind: &str, project: &str, id: &str, name: &str) -> Favorite {
    let (org_url, _) = if project == "Mobile" {
        (FABRIKAM, "fabrikam")
    } else {
        (CONTOSO, "contoso")
    };
    Favorite {
        kind: kind.into(),
        org_url: org_url.into(),
        project: project.into(),
        item_id: id.into(),
        name: name.into(),
    }
}

fn build_policy(name: &str, status: &str) -> Policy {
    Policy {
        name: name.into(),
        kind: "Build".into(),
        status: status.into(),
        blocking: true,
        detail: String::new(),
        evaluation_id: String::new(),
        build_id: None,
    }
}

fn recents() -> Vec<Recent> {
    vec![
        recent("repo", "Platform", "repo-gateway", "GatewayApi"),
        recent("repo", "Mobile", "repo-mobile-app", "MobileApp"),
        recent("pipeline", "Platform", "101", "Catalog CI"),
        recent("repo", "Web", "repo-storefront", "Storefront"),
    ]
}

fn recent(kind: &str, project: &str, id: &str, name: &str) -> Recent {
    let (org_url, _) = if project == "Mobile" {
        (FABRIKAM, "fabrikam")
    } else {
        (CONTOSO, "contoso")
    };
    Recent {
        kind: kind.into(),
        org_url: org_url.into(),
        project: project.into(),
        item_id: id.into(),
        name: name.into(),
    }
}

fn base_env() -> crate::model::Environment {
    crate::model::Environment {
        installed: true,
        version: Some("2.91.0".into()),
        logged_in: true,
        user: Some(Me {
            id: String::new(),
            display_name: "Alex Morgan".into(),
            unique_name: "alex@contoso.com".into(),
        }),
        default_org: Some(CONTOSO.into()),
        default_project: Some("Platform".into()),
        checked_at: ago(1),
        error: None,
    }
}

/// Close the selected pull request directly for deterministic scene setup without touching
/// navigation history.
fn close_pr_fixture(s: &mut State) {
    if let Some(key) = s.selected_pr.take() {
        s.pr_cursor = Some(key);
    }
    s.selected_pr = None;
    s.pr_detail = None;
    s.pr_comments = None;
    s.pr_tab = PrTab::Overview;
    s.pr_commits = None;
    s.pr_updates = None;
    s.pr_conflicts = None;
    s.diff_view = None;
    s.pr_review_sheet = None;
    if s.screen == Screen::Repositories {
        s.request_focus(FocusTarget::RepoPrQueue);
    } else if s.screen == Screen::PullRequests {
        s.request_focus(FocusTarget::PrList);
    }
}

fn install(s: &mut State) {
    s.env = base_env();
    s.env_loading = false;
    s.env_checked = true;
    s.backend = None;
    s.orgs = orgs();
    s.projects = projects();
    s.selected = s.projects.iter().map(Project::key).collect();
    s.snapshots = snapshots()
        .into_iter()
        .map(|snap| (Snapshot::key(&snap.org_url, &snap.project), snap))
        .collect();
    s.favorites = favorites();
    let checks = s
        .dashboard_my_pull_requests()
        .into_iter()
        .map(|pr| {
            (
                pr.key(),
                DashboardChecks {
                    policies: vec![
                        build_policy("Gateway API build", "approved"),
                        build_policy("Unit tests", "approved"),
                    ],
                    loading: false,
                    error: None,
                    refresh_at: None,
                },
            )
        })
        .collect();
    s.dashboard_checks = checks;
    s.recents = recents();
    s.theme = ThemeChoice::Dark;
    s.sync = SyncState {
        last_synced: Some(ago(2)),
        ..SyncState::default()
    };
    s.scope_org = None;
    s.scope_project = None;
    s.search = rune::TextEdit::default();
    s.palette_open = false;
    s.palette = rune::TextEdit::default();
    s.palette_index = 0;
    s.pr_view = PrView::Open;
    s.pr_repos.clear();
    s.pr_authors.clear();
    s.pr_source_branch.clear();
    s.pr_target_branch.clear();
    s.pr_seen.clear();
    s.selected_pr = None;
    s.pr_detail = None;
    s.jira_detail_open = true;
    s.selected_repo = None;
    s.repo_tags.clear();
    for repo in repos() {
        let versions: &[(&str, &str)] = match repo.name.as_str() {
            "Catalog" => &[
                ("v1.10.2", "399d4437"),
                ("v1.10.1", "1b80a51e"),
                ("v1.9.8", "77c2c0aa"),
            ],
            "GatewayApi" => &[
                ("v2.4.0", "a1d2c3e4"),
                ("v2.3.1", "b2e3f4a5"),
                ("v2.2.7", "c3f4a5b6"),
            ],
            "Storefront" => &[("v4.8.0", "d4a5b6c7"), ("v4.7.2", "e5b6c7d8")],
            "MobileApp" => &[("v1.4.59", "f6c7d8e9"), ("v1.4.58", "a7d8e9f0")],
            _ => &[("v1.0.0", "01234567")],
        };
        let mut tags: Vec<RepoTag> = versions
            .iter()
            .map(|(name, commit)| {
                let full = format!("{commit}{}", "0".repeat(32));
                RepoTag {
                    name: (*name).into(),
                    commit: (*commit).into(),
                    object_id: full.clone(),
                    commit_id: full,
                }
            })
            .collect();
        sort_tags_newest_first(&mut tags);
        s.repo_tags.insert(
            repo.key(),
            RepoTagState {
                tags,
                loading: false,
                error: None,
            },
        );
    }
    s.repo_explorer.clear();
    s.repo_branches.clear();
    for repo in repos() {
        let branches = vec![
            repo.default_branch.clone(),
            "release/7.2".into(),
            "feature/proj-41851-catalog".into(),
            "feature/login-redirect".into(),
        ];
        let commits = branches
            .iter()
            .enumerate()
            .map(|(index, branch)| {
                (
                    branch.clone(),
                    format!("{:040x}", 0x1000_u64 + index as u64),
                )
            })
            .collect();
        s.repo_branches.insert(
            crate::state::branch_key(&repo.org_url, &repo.project, &repo.name),
            BranchState {
                branches,
                commits,
                protected: [repo.default_branch.clone(), "release/7.2".to_string()]
                    .into_iter()
                    .collect(),
                policy_scopes: fixture_branch_scopes(&repo.id, &repo.default_branch, &repo.name),
                protection_loaded: true,
                loading: false,
                error: None,
            },
        );
    }
    s.selected_pipeline = None;
    s.selected_pipeline_run = None;
    s.pipeline_filter = rune::TextEdit::default();
    s.pipeline_project = None;
    s.pipeline_folder = None;
    s.pipeline_status = crate::state::PipelineStatusFilter::All;
    s.pipeline_mine_only = false;
    s.pipeline_recent_only = false;
    s.pipeline_problems_only = false;
    s.pipeline_detail_open = false;
    s.collapsed_pipeline_projects.clear();
    s.collapsed_pipeline_folders.clear();
    s.run_view = None;
    s.trigger = None;
    s.confirm_cancel = None;
    s.pipeline_queue_confirm = None;
    s.pipeline_queue_busy = false;
    s.org_form = OrgForm::reset();
    s.confirm_remove_org = None;
    s.shortcuts_open = false;
    s.attention_open = false;
    s.pipeline_preview = None;
    s.toast = None;
    s.next_auto_refresh = None;
    s.scheme_applied = false;
    for org in &s.orgs {
        s.expanded_orgs.insert(org.url.clone());
    }
}

fn policy(name: &str, status: &str, kind: &str) -> Policy {
    Policy {
        name: name.into(),
        kind: kind.into(),
        status: status.into(),
        blocking: true,
        detail: String::new(),
        evaluation_id: String::new(),
        build_id: None,
    }
}

fn evaluated_policy(
    name: &str,
    status: &str,
    kind: &str,
    evaluation_id: &str,
    build_id: Option<i64>,
) -> Policy {
    Policy {
        evaluation_id: evaluation_id.into(),
        build_id,
        ..policy(name, status, kind)
    }
}

fn catalog_pr() -> Option<PullRequest> {
    open_prs().into_iter().find(|p| p.id == 31915)
}

fn running_run_detail() -> RunDetail {
    let run = runs()
        .into_iter()
        .find(|r| r.id == 8842)
        .expect("fixture run");
    let mut records = vec![
        record("1", None, "Stage", "Build", "inProgress", "", 0, 0.0),
        record(
            "2",
            Some("1"),
            "Phase",
            "Build solution",
            "inProgress",
            "",
            1,
            1.0,
        ),
        record(
            "3",
            Some("2"),
            "Job",
            "Agent job 1",
            "inProgress",
            "",
            2,
            2.0,
        ),
        record(
            "4",
            Some("3"),
            "Task",
            "Checkout",
            "completed",
            "succeeded",
            150,
            3.0,
        ),
        record(
            "5",
            Some("3"),
            "Task",
            "Restore packages",
            "completed",
            "succeeded",
            840,
            4.0,
        ),
        record(
            "6",
            Some("3"),
            "Task",
            "Build solution",
            "completed",
            "failed",
            1_640,
            5.0,
        ),
        record(
            "7",
            Some("3"),
            "Task",
            "Run tests",
            "inProgress",
            "",
            2_000,
            6.0,
        ),
    ];
    for record in &mut records {
        if record.state.eq_ignore_ascii_case("inprogress") {
            record.finish_time = None;
        }
    }
    assign_timeline_times(&mut records);
    RunDetail {
        run,
        records: order_timeline(records),
        fetched_at: ago(1),
        error: None,
        ..RunDetail::default()
    }
}

fn failed_run_detail() -> RunDetail {
    let run = runs()
        .into_iter()
        .find(|r| r.id == 3120)
        .expect("fixture run");
    let mut records = vec![
        record("1", None, "Stage", "Build", "completed", "failed", 0, 0.0),
        record(
            "2",
            Some("1"),
            "Phase",
            "Build solution",
            "completed",
            "failed",
            1,
            1.0,
        ),
        record(
            "3",
            Some("2"),
            "Job",
            "Agent job 1",
            "completed",
            "failed",
            2,
            2.0,
        ),
        record(
            "4",
            Some("3"),
            "Task",
            "Checkout",
            "completed",
            "succeeded",
            150,
            3.0,
        ),
        record(
            "5",
            Some("3"),
            "Task",
            "Restore packages",
            "completed",
            "succeeded",
            840,
            4.0,
        ),
        record(
            "6",
            Some("3"),
            "Task",
            "Build solution",
            "completed",
            "failed",
            1_640,
            5.0,
        ),
        record(
            "7",
            Some("3"),
            "Task",
            "Publish artifacts",
            "completed",
            "succeeded",
            300,
            6.0,
        ),
        record("8", None, "Stage", "Test", "completed", "abandoned", 0, 7.0),
        record(
            "9",
            Some("8"),
            "Job",
            "Agent job 2",
            "completed",
            "abandoned",
            0,
            8.0,
        ),
        record(
            "10",
            None,
            "Stage",
            "Deploy",
            "completed",
            "abandoned",
            0,
            9.0,
        ),
    ];
    assign_timeline_times(&mut records);
    RunDetail {
        run,
        records: order_timeline(records),
        fetched_at: ago(22),
        error: None,
        ..RunDetail::default()
    }
}

fn succeeded_run_detail() -> RunDetail {
    let run = runs()
        .into_iter()
        .find(|r| r.id == 551)
        .expect("fixture run");
    let mut records = vec![
        record(
            "1",
            None,
            "Stage",
            "Build",
            "completed",
            "succeeded",
            0,
            0.0,
        ),
        record(
            "2",
            Some("1"),
            "Job",
            "Agent job 1",
            "completed",
            "succeeded",
            25,
            1.0,
        ),
        record("3", None, "Stage", "Test", "completed", "succeeded", 0, 2.0),
        record(
            "4",
            Some("3"),
            "Job",
            "Agent job 2",
            "completed",
            "succeeded",
            26,
            3.0,
        ),
        record(
            "5",
            None,
            "Stage",
            "Deploy",
            "completed",
            "succeeded",
            0,
            4.0,
        ),
        record(
            "6",
            Some("5"),
            "Job",
            "Agent job 3",
            "completed",
            "succeeded",
            27,
            5.0,
        ),
    ];
    assign_timeline_times(&mut records);
    RunDetail {
        run,
        records: order_timeline(records),
        fetched_at: ago(30),
        error: None,
        ..RunDetail::default()
    }
}

const EVIDENCE_APPROVAL_ID: &str = "a5f4b1c2-6d3e-4f70-9a8b-1c2d3e4f5a6b";

fn evidence_run_detail() -> RunDetail {
    let mut detail = failed_run_detail();
    let approval = crate::model::PipelineApproval {
        id: EVIDENCE_APPROVAL_ID.into(),
        status: "pending".into(),
        approval_type: "".into(),
        instructions: "Approve the production deployment after verifying the smoke tests.".into(),
        created_on: ago(18),
        last_modified_on: ago(12),
        execution_order: "anyOrder".into(),
        min_required_approvers: 1,
        steps: vec![
            crate::model::ApprovalStep {
                assigned_approver: crate::model::ApprovalIdentity {
                    id: "id-marta".into(),
                    display_name: "Marta Kovač".into(),
                    unique_name: "marta.kovac@contoso.com".into(),
                },
                status: "pending".into(),
                ..crate::model::ApprovalStep::default()
            },
            crate::model::ApprovalStep {
                assigned_approver: crate::model::ApprovalIdentity {
                    id: "id-alex".into(),
                    display_name: "Alex Morgan".into(),
                    unique_name: "alex@contoso.com".into(),
                },
                status: "pending".into(),
                ..crate::model::ApprovalStep::default()
            },
        ],
        ..crate::model::PipelineApproval::default()
    };
    detail.records.push(record(
        EVIDENCE_APPROVAL_ID,
        Some("10"),
        "Checkpoint.Approval",
        "Approve production deployment",
        "",
        "",
        0,
        9.5,
    ));
    assign_timeline_times(&mut detail.records);
    detail.records = order_timeline(detail.records);
    detail.approvals = vec![approval];
    detail.artifacts = vec![
        crate::model::BuildArtifact {
            id: 1,
            name: "drop".into(),
            artifact_type: "Container".into(),
            source: "Publish artifacts".into(),
            download_url: "https://example.test/artifacts/drop/download".into(),
            open_url: "https://example.test/artifacts/drop".into(),
        },
        crate::model::BuildArtifact {
            id: 2,
            name: "GatewayApi.zip".into(),
            artifact_type: "PipelineArtifact".into(),
            source: "Publish artifacts".into(),
            download_url: "https://example.test/artifacts/gateway/download".into(),
            open_url: String::new(),
        },
        crate::model::BuildArtifact {
            id: 3,
            name: "test-results".into(),
            artifact_type: "Container".into(),
            source: "Run tests".into(),
            download_url: "https://example.test/artifacts/tests/download".into(),
            open_url: "https://example.test/artifacts/tests".into(),
        },
    ];
    detail.tests = Some(crate::model::TestSummary {
        total: 142,
        passed: 139,
        failed: 3,
        skipped: 0,
        other: 0,
    });
    detail
}

/// Failed run detail with a pending approval, artifacts and a failing test summary.
pub fn pipelines_evidence(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    if let Some(pipeline) = pipeline_data().into_iter().find(|p| p.id == 102) {
        s.selected_pipeline = Some(pipeline.key());
    }
    let detail = evidence_run_detail();
    s.selected_pipeline_run = Some(detail.run.key());
    s.run_detail_tab = crate::state::RunDetailTab::Evidence;
    s.run_view = Some(RunView {
        key: detail.run.key(),
        detail: Some(detail),
        loading: false,
        error: None,
        log: Some(RunLog::new("6".into(), log_lines(), false, None, true)),
        stage_overrides: std::collections::HashMap::new(),
        artifacts_expanded: false,
        ..RunView::default()
    });
}

/// Run detail with the approve confirmation open for the pending approval.
pub fn pipelines_approval_confirm(s: &mut State) {
    pipelines_evidence(s);
    let approval = s
        .run_view
        .as_ref()
        .and_then(|view| view.detail.as_ref())
        .and_then(|detail| detail.approvals.first())
        .cloned();
    let run = s
        .run_view
        .as_ref()
        .and_then(|view| view.detail.as_ref())
        .map(|detail| detail.run.clone());
    if let (Some(approval), Some(run)) = (approval, run) {
        s.request_run_approval(&approval, crate::model::ApprovalDecision::Approve, &run);
    }
}

/// Overview inspector previewing the failed run with approvals and test evidence.
pub fn pipelines_inspector_evidence(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    s.pipeline_inspector_open = true;
    let detail = evidence_run_detail();
    let key = detail.run.key();
    s.selected_pipeline = Some("https://dev.azure.com/contoso|Platform|102".into());
    s.selected_pipeline_run = Some(key.clone());
    s.pipeline_preview = Some(crate::state::RunPreview {
        key,
        detail: Some(detail),
        log: Some(RunLog::new("6".into(), log_lines(), false, None, true)),
        loading: false,
        error: None,
        request: 1,
        ..crate::state::RunPreview::default()
    });
}

/// Inspector approval confirmation opened from the pending approval block.
pub fn pipelines_inspector_approval_confirm(s: &mut State) {
    pipelines_inspector_evidence(s);
    let approval = s
        .pipeline_preview
        .as_ref()
        .and_then(|preview| preview.detail.as_ref())
        .and_then(|detail| detail.approvals.first())
        .cloned();
    let run = s
        .pipeline_preview
        .as_ref()
        .and_then(|preview| preview.detail.as_ref())
        .map(|detail| detail.run.clone());
    if let (Some(approval), Some(run)) = (approval, run) {
        s.request_run_approval(&approval, crate::model::ApprovalDecision::Approve, &run);
    }
}

/// Inspector briefing with both disclosures expanded for layout and scroll checks.
pub fn pipelines_inspector_expanded(s: &mut State) {
    pipelines_inspector_evidence(s);
    s.pipeline_inspector_details_open = true;
    s.pipeline_inspector_parameters_open = true;
}

/// Overview inspector previewing a running run with live progress and Cancel.
pub fn pipelines_inspector_running(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    s.pipeline_inspector_open = true;
    let detail = running_run_detail();
    let key = detail.run.key();
    s.selected_pipeline = Some("https://dev.azure.com/contoso|Platform|101".into());
    s.selected_pipeline_run = Some(key.clone());
    s.pipeline_preview = Some(crate::state::RunPreview {
        key,
        detail: Some(detail),
        loading: false,
        error: None,
        request: 1,
        ..crate::state::RunPreview::default()
    });
}

/// Overview inspector previewing a healthy succeeded run with no attention block.
pub fn pipelines_inspector_succeeded(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    s.pipeline_inspector_open = true;
    let detail = succeeded_run_detail();
    let key = detail.run.key();
    s.selected_pipeline = Some("https://dev.azure.com/contoso|Web|201".into());
    s.selected_pipeline_run = Some(key.clone());
    s.pipeline_preview = Some(crate::state::RunPreview {
        key,
        detail: Some(detail),
        loading: false,
        error: None,
        request: 1,
        ..crate::state::RunPreview::default()
    });
}

/// Overview inspector in its single quiet loading skeleton state.
pub fn pipelines_inspector_loading(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    s.pipeline_inspector_open = true;
    let key = format!("{CONTOSO}|Platform|3120");
    s.selected_pipeline = Some(format!("{CONTOSO}|Platform|102"));
    s.selected_pipeline_run = Some(key.clone());
    s.pipeline_preview = Some(crate::state::RunPreview {
        key,
        loading: true,
        request: 1,
        ..crate::state::RunPreview::default()
    });
}

/// Give fixture timeline records realistic staggered start/finish times so duration bars and
/// stage spans show proportional waterfall positions instead of one identical bar per row.
fn assign_timeline_times(records: &mut [TimelineRecord]) {
    use std::collections::{HashMap, HashSet};

    let ids: HashSet<String> = records.iter().map(|record| record.id.clone()).collect();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for record in records.iter() {
        if let Some(parent) = record.parent.as_deref()
            && ids.contains(parent)
        {
            children
                .entry(parent.to_string())
                .or_default()
                .push(record.id.clone());
        }
    }
    let mut leaves: Vec<(f64, String)> = records
        .iter()
        .filter(|record| !children.contains_key(&record.id))
        .map(|record| (record.order, record.id.clone()))
        .collect();
    leaves.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut plan: Vec<(String, i64, bool)> = Vec::new();
    for (_, id) in &leaves {
        let Some(record) = records.iter().find(|record| &record.id == id) else {
            continue;
        };
        let result = record.result.to_ascii_lowercase();
        let skipped = matches!(result.as_str(), "abandoned" | "skipped" | "canceled");
        let running = record.state.eq_ignore_ascii_case("inprogress");
        let secs = if skipped {
            0
        } else if let Some(log_id) = record.log_id {
            8 + log_id.rem_euclid(45)
        } else {
            match record.name.as_str() {
                "Agent job 1" => 42,
                "Agent job 2" => 31,
                "Agent job 3" => 26,
                _ => 12 + (record.order as i64 * 7).rem_euclid(20),
            }
        };
        plan.push((id.clone(), secs, running));
    }
    let total: i64 = plan.iter().map(|(_, secs, _)| *secs).sum();
    let now = Utc::now();
    let mut cursor = now - Duration::seconds(total + 25);
    let mut spans: HashMap<String, (chrono::DateTime<Utc>, Option<chrono::DateTime<Utc>>)> =
        HashMap::new();
    for (id, secs, running) in plan {
        let start = cursor;
        let end = if running {
            None
        } else {
            cursor += Duration::seconds(secs);
            Some(cursor)
        };
        spans.insert(id, (start, end));
    }
    fn resolve(
        id: &str,
        records: &[TimelineRecord],
        children: &HashMap<String, Vec<String>>,
        spans: &mut HashMap<String, (chrono::DateTime<Utc>, Option<chrono::DateTime<Utc>>)>,
        now: chrono::DateTime<Utc>,
    ) -> (chrono::DateTime<Utc>, Option<chrono::DateTime<Utc>>) {
        if let Some(span) = spans.get(id) {
            return *span;
        }
        let Some(record) = records.iter().find(|record| record.id == id) else {
            return (now, Some(now));
        };
        let Some(kids) = children.get(id).filter(|kids| !kids.is_empty()) else {
            return (now, Some(now));
        };
        let mut start: Option<chrono::DateTime<Utc>> = None;
        let mut end: Option<chrono::DateTime<Utc>> = None;
        let mut open = record.state.eq_ignore_ascii_case("inprogress");
        for kid in kids {
            let (kid_start, kid_end) = resolve(kid, records, children, spans, now);
            start = Some(start.map_or(kid_start, |current| current.min(kid_start)));
            match kid_end {
                Some(kid_end) => {
                    end = Some(end.map_or(kid_end, |current| current.max(kid_end)));
                }
                None => open = true,
            }
        }
        let start = start.unwrap_or(now);
        let end = if open {
            None
        } else {
            Some(end.unwrap_or(start))
        };
        spans.insert(id.to_string(), (start, end));
        (start, end)
    }
    for record in records.iter() {
        let _ = resolve(&record.id, records, &children, &mut spans, now);
    }
    let stamp =
        |time: chrono::DateTime<Utc>| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for record in records.iter_mut() {
        if let Some((start, end)) = spans.get(&record.id) {
            record.start_time = Some(stamp(*start));
            record.finish_time = end.map(stamp);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record(
    id: &str,
    parent: Option<&str>,
    kind: &str,
    name: &str,
    state: &str,
    result: &str,
    log_id: i64,
    order: f64,
) -> TimelineRecord {
    TimelineRecord {
        id: id.into(),
        parent: parent.map(str::to_string),
        kind: kind.into(),
        name: name.into(),
        state: state.into(),
        result: result.into(),
        start_time: Some(ago(25)),
        finish_time: Some(ago(22)),
        log_id: (log_id > 0).then_some(log_id),
        order,
        depth: 0,
    }
}

fn log_lines() -> Vec<String> {
    let mut lines = vec![
        "##[section]Starting: Build solution".to_string(),
        "##[command]/usr/bin/dotnet build GatewayApi.sln -c Release".to_string(),
        "MSBuild version 17.12.6 for .NET".to_string(),
        "  Determining projects to restore...".to_string(),
        "  All projects are up-to-date for restore.".to_string(),
        "  GatewayApi -> /agent/_work/1/s/src/GatewayApi/bin/Release/net9.0/GatewayApi.dll".to_string(),
        "  GatewayApi.Tests -> /agent/_work/1/s/tests/GatewayApi.Tests/bin/Release/net9.0/GatewayApi.Tests.dll".to_string(),
        "".to_string(),
        "Build FAILED.".to_string(),
        "".to_string(),
        "/agent/_work/1/s/src/GatewayApi/Retry/RetryPolicy.cs(84,17): error CS0246: The type or namespace name 'Jitter' could not be found (are you missing a using directive or an assembly reference?)".to_string(),
        "".to_string(),
        "0 Warning(s)".to_string(),
        "1 Error(s)".to_string(),
        "".to_string(),
        "Time Elapsed 00:00:27.41".to_string(),
        "##[error]Dotnet command failed with non-zero exit code on the following projects: GatewayApi.csproj".to_string(),
        "##[section]Finishing: Build solution".to_string(),
    ];
    lines.truncate(120);
    lines
}

fn live_log_lines() -> Vec<String> {
    let mut lines = vec![
        "##[section]Starting: Run tests".to_string(),
        "##[command]/usr/bin/dotnet test GatewayApi.Tests.csproj --no-build -c Release".to_string(),
        "Test run for /agent/_work/1/s/tests/GatewayApi.Tests/bin/Release/net9.0/GatewayApi.Tests.dll (.NETCoreApp,Version=v9.0)".to_string(),
        "A total of 1 test files matched the specified pattern.".to_string(),
        "".to_string(),
    ];
    for index in 1..=26 {
        lines.push(format!(
            "  Passed GatewayApi.Tests.RetryPolicyTests.HonorsRetryAfterHeader_{index:02} [{} ms]",
            18 + index * 7
        ));
        if index == 9 {
            lines.push(
                "  Still running long integration case: GatewayApi.Tests.SyncQueueTests.StreamsBatchesAcrossRestarts (waiting on fixture teardown; verbose command output kept on one long line so unwrapped logs stay readable)".to_string(),
            );
        }
    }
    lines.push(
        "  Passed GatewayApi.Tests.SyncQueueTests.StreamsBatchesAcrossRestarts [1842 ms]"
            .to_string(),
    );
    lines.push("Starting test execution, please wait...".to_string());
    lines
}

fn release_component(
    image: &str,
    repository: &str,
    requested: &str,
    resolved: Option<&str>,
    changed: bool,
    rc: bool,
    branch: &str,
) -> ReleaseComponent {
    ReleaseComponent {
        image_name: image.into(),
        repository: repository.into(),
        requested_version: requested.into(),
        resolved_version: resolved.map(str::to_string),
        is_changed: changed,
        is_release_candidate: rc,
        source_branch: branch.into(),
        service_display_name: Some(
            match repository {
                "GatewayApi" => "Gateway API",
                "Catalog" => "Catalog API",
                other => other,
            }
            .to_string(),
        ),
        state: Some(if rc { "CandidateReady" } else { "Stable" }.into()),
        ..ReleaseComponent::default()
    }
}

fn release_manifests() -> Vec<ReleaseManifest> {
    vec![
        ReleaseManifest {
            version: "2.10.0".into(),
            path: "releases/2.10.0.yaml".into(),
            manifest_url:
                "https://dev.azure.com/contoso/Platform/_git/Release?path=releases/2.10.0.yaml"
                    .into(),
            commit_id: "9f1c2ab".into(),
            committed_at: Some(ago(180)),
            platform_helm_version: "4.2.0-rc.1".into(),
            warning: Some("Catalog API is on an RC selector; the candidate is not stable.".into()),
            components: vec![
                release_component(
                    "catalog-api",
                    "Catalog",
                    "v1.11.0-rc",
                    None,
                    true,
                    true,
                    "rc/v1.11.0",
                ),
                release_component(
                    "gateway-api",
                    "GatewayApi",
                    "v2.5.0-rc",
                    None,
                    true,
                    true,
                    "rc/v2.5.0",
                ),
                release_component(
                    "storefront",
                    "Storefront",
                    "v4.9.0",
                    Some("v4.9.0"),
                    false,
                    false,
                    "main",
                ),
            ],
            jira_key: None,
            jira_url: None,
        },
        ReleaseManifest {
            version: "2.9.0".into(),
            path: "releases/2.9.0.yaml".into(),
            manifest_url:
                "https://dev.azure.com/contoso/Platform/_git/Release?path=releases/2.9.0.yaml"
                    .into(),
            commit_id: "abc123".into(),
            committed_at: Some(ago(1_440)),
            platform_helm_version: "4.1.0".into(),
            warning: None,
            components: vec![
                release_component(
                    "catalog-api",
                    "Catalog",
                    "v1.10.2",
                    Some("v1.10.2"),
                    true,
                    false,
                    "main",
                ),
                release_component(
                    "gateway-api",
                    "GatewayApi",
                    "v2.4.0",
                    Some("v2.4.0"),
                    true,
                    false,
                    "main",
                ),
                release_component(
                    "storefront",
                    "Storefront",
                    "v4.8.0",
                    Some("v4.8.0"),
                    false,
                    false,
                    "main",
                ),
            ],
            jira_key: None,
            jira_url: None,
        },
        ReleaseManifest {
            version: "2.8.0".into(),
            path: "releases/2.8.0.yaml".into(),
            manifest_url:
                "https://dev.azure.com/contoso/Platform/_git/Release?path=releases/2.8.0.yaml"
                    .into(),
            commit_id: "771d9c0".into(),
            committed_at: Some(ago(12_960)),
            platform_helm_version: "4.0.1".into(),
            warning: Some("Storefront build tag is missing.".into()),
            components: vec![
                release_component(
                    "catalog-api",
                    "Catalog",
                    "v1.10.1",
                    Some("v1.10.1"),
                    true,
                    false,
                    "main",
                ),
                release_component(
                    "gateway-api",
                    "GatewayApi",
                    "v2.3.1",
                    Some("v2.3.1"),
                    false,
                    false,
                    "main",
                ),
            ],
            jira_key: None,
            jira_url: None,
        },
        ReleaseManifest {
            version: "dev".into(),
            path: "releases/dev.yaml".into(),
            platform_helm_version: "4.2.0-dev".into(),
            ..ReleaseManifest::default()
        },
    ]
}

fn release_reference(version: &str, key: &str, fix: &str) -> ReleaseJiraReference {
    ReleaseJiraReference {
        version: version.into(),
        key: key.into(),
        url: format!("https://contoso.atlassian.net/browse/{key}"),
        fix_versions: vec![fix.into()],
    }
}

#[allow(clippy::too_many_arguments)]
fn release_pull_request(
    service: &str,
    id: i64,
    title: &str,
    repository: &str,
    source: &str,
    jira_keys: &[&str],
    jira_issues: Vec<ReleaseJiraIssue>,
    maintenance: bool,
) -> ReleasePullRequest {
    ReleasePullRequest {
        service_display_name: service.into(),
        id,
        title: title.into(),
        url: format!("https://dev.azure.com/contoso/Platform/_git/{repository}/pullrequest/{id}"),
        source_branch: source.into(),
        target_branch: "main".into(),
        jira_keys: jira_keys.iter().map(|key| (*key).to_string()).collect(),
        created_by: Some("Alex Morgan".into()),
        jira_issues: Some(jira_issues),
        is_maintenance: maintenance,
        state: None,
    }
}

fn release_jira_issue(key: &str, status: &str) -> ReleaseJiraIssue {
    ReleaseJiraIssue {
        key: key.into(),
        status: status.into(),
        assignee: Some("Alex Morgan".into()),
        url: format!("https://contoso.atlassian.net/browse/{key}"),
    }
}

fn release_gap_item(key: &str, summary: &str, status: &str, issue_type: &str) -> ReleaseJiraItem {
    ReleaseJiraItem {
        key: key.into(),
        summary: summary.into(),
        status: status.into(),
        assignee: Some("Alex Morgan".into()),
        issue_type: issue_type.into(),
        url: format!("https://contoso.atlassian.net/browse/{key}"),
        fix_versions: vec!["2.9.0".into()],
        components: vec!["Platform".into()],
    }
}

fn release_detail_fixture() -> ReleaseDetail {
    let mut open_pr = release_pull_request(
        "Catalog API",
        29850,
        "feat: PROJ-43010 checkout pricing preview",
        "Catalog",
        "feature/PROJ-43010-pricing",
        &["PROJ-43010"],
        vec![release_jira_issue("PROJ-43010", "In Progress")],
        false,
    );
    open_pr.state = Some("Active".into());
    ReleaseDetail {
        version: "2.9.0".into(),
        state: "Stable".into(),
        platform_helm_version: "4.1.0".into(),
        git_path: Some("releases/2.9.0.yaml".into()),
        git_commit: Some("abc123".into()),
        git_url: Some(
            "https://dev.azure.com/contoso/Platform/_git/Release?path=releases/2.9.0.yaml".into(),
        ),
        git_commit_url: Some(
            "https://dev.azure.com/contoso/Platform/_git/Release/commit/abc123".into(),
        ),
        jira_key: Some("PROJ-900".into()),
        jira_url: Some("https://contoso.atlassian.net/browse/PROJ-900".into()),
        jira: Some(ReleaseJiraInformation {
            key: "PROJ-900".into(),
            summary: "Platform 2.9.0 release".into(),
            status: "In Progress".into(),
            url: "https://contoso.atlassian.net/browse/PROJ-900".into(),
            fix_versions: vec!["2.9.0".into()],
        }),
        created_by: "azure-devops".into(),
        created_at: Some(ago(1_440)),
        components: vec![
            {
                let mut component = release_component(
                    "catalog-api",
                    "Catalog",
                    "v1.10.2",
                    Some("v1.10.2"),
                    true,
                    false,
                    "main",
                );
                component.jira_key = Some("PROJ-42007".into());
                component.jira_url = Some("https://contoso.atlassian.net/browse/PROJ-42007".into());
                component
            },
            release_component(
                "gateway-api",
                "GatewayApi",
                "v2.4.0",
                Some("v2.4.0"),
                true,
                false,
                "main",
            ),
            release_component(
                "storefront",
                "Storefront",
                "v4.8.0",
                Some("v4.8.0"),
                false,
                false,
                "main",
            ),
            release_component(
                "shared-lib",
                "Shared",
                "v3.2.1",
                Some("v3.2.1"),
                false,
                false,
                "main",
            ),
        ],
        pull_requests: vec![
            release_pull_request(
                "Catalog API",
                29840,
                "feat: PROJ-41851 catalog pagination",
                "Catalog",
                "feature/PROJ-41851-catalog",
                &["PROJ-41851"],
                vec![release_jira_issue("PROJ-41851", "In Progress")],
                false,
            ),
            release_pull_request(
                "Catalog API",
                29844,
                "chore: update Catalog dependencies",
                "Catalog",
                "chore/dependencies",
                &[],
                vec![],
                false,
            ),
            release_pull_request(
                "Gateway API",
                29841,
                "fix: PROJ-41053 gateway timeout retries",
                "GatewayApi",
                "feature/PROJ-41053-retry",
                &["PROJ-41053"],
                vec![release_jira_issue("PROJ-41053", "Ready for QA")],
                false,
            ),
            // A second image owned by the same service contributes the same PR URL. The UI
            // dedupes it instead of showing the evidence twice.
            release_pull_request(
                "Catalog Search",
                29840,
                "feat: PROJ-41851 catalog pagination",
                "Catalog",
                "feature/PROJ-41851-catalog",
                &[],
                vec![release_jira_issue("PROJ-41851", "In Progress")],
                false,
            ),
            open_pr,
            release_pull_request(
                "Storefront",
                29842,
                "chore: bump OpenTelemetry",
                "Storefront",
                "chore/otel-1.9",
                &[],
                vec![],
                false,
            ),
            release_pull_request(
                "Storefront",
                29843,
                "chore: PROJ-43014 release branch maintenance",
                "Storefront",
                "chore/PROJ-43014-maintenance",
                &["PROJ-43014"],
                vec![release_jira_issue("PROJ-43014", "In Progress")],
                true,
            ),
        ],
        ..ReleaseDetail::default()
    }
}

fn release_detail_state(version: &str, detail: ReleaseDetail) -> ReleaseDetailState {
    ReleaseDetailState {
        version: version.into(),
        detail: Some(detail),
        fetched_at: Some(ago(1)),
        loading: false,
        error: None,
        gap: ReleaseJiraGapState {
            issues: vec![
                release_gap_item(
                    "PROJ-41851",
                    "Catalog pagination API",
                    "In Progress",
                    "Story",
                ),
                release_gap_item(
                    "PROJ-41053",
                    "Gateway timeout retries",
                    "Ready for QA",
                    "Bug",
                ),
                release_gap_item(
                    "PROJ-43010",
                    "Checkout pricing preview",
                    "In Progress",
                    "Story",
                ),
                release_gap_item("PROJ-42007", "Offline sync queue", "In Review", "Story"),
                release_gap_item("PROJ-42007", "Offline sync queue", "In Review", "Story"),
                release_gap_item(
                    "PROJ-43014",
                    "Release branch maintenance",
                    "In Progress",
                    "Task",
                ),
                release_gap_item("PROJ-40522", "SKU search filters", "Done", "Story"),
                {
                    let mut issue =
                        release_gap_item("PROJ-43011", "Loyalty ledger import", "To Do", "Task");
                    issue.components = vec!["Payments".into()];
                    issue
                },
                {
                    let mut issue =
                        release_gap_item("PROJ-43012", "Next release planning", "To Do", "Task");
                    issue.fix_versions = vec!["2.10.0".into()];
                    issue
                },
                {
                    let mut issue = release_gap_item(
                        "PROJ-43013",
                        "Storefront edge cache",
                        "Ready for QA",
                        "Story",
                    );
                    issue.fix_versions = vec!["2.9.0".into(), "2.10.0".into()];
                    issue.components = vec!["Platform".into(), "Edge".into()];
                    issue
                },
            ]
            .into_iter()
            .filter(|issue| issue.fix_versions.iter().any(|version| version == "2.9.0"))
            .collect(),
            fix_versions: vec!["2.9.0".into()],
            components: vec!["Platform".into()],
            fetched_at: Some(ago(1)),
            loading: false,
            error: None,
            checked: true,
        },
    }
}

fn install_releases(s: &mut State) {
    install(s);
    s.screen = Screen::Releases;
    s.release_tracker_base = crate::release_tracker::DEFAULT_BASE_URL.into();
    s.release_tracker_url = rune::TextEdit::new(crate::release_tracker::DEFAULT_BASE_URL);
    s.release_tracker_status = Some((true, "ReleaseTracker URL saved.".into()));
    s.releases = ReleaseListState {
        releases: release_manifests()
            .into_iter()
            .filter(|release| crate::release_tracker::is_platform_version(&release.version))
            .collect(),
        fetched_at: Some(ago(1)),
        loading: false,
        error: None,
        jira_references: [
            release_reference("2.10.0", "PROJ-910", "2.10.0"),
            release_reference("2.9.0", "PROJ-900", "2.9.0"),
            release_reference("2.8.0", "PROJ-880", "2.8.0"),
        ]
        .into_iter()
        .map(|reference| (reference.version.clone(), reference))
        .collect(),
        jira_refs_loading: false,
        jira_refs_error: None,
    };
    s.selected_release = None;
    s.release_detail = None;
    s.next_release_refresh = None;
    s.jira.enabled = true;
    s.jira.base_url = rune::TextEdit::new("https://contoso.atlassian.net");
    s.jira.email = rune::TextEdit::new("alex@contoso.com");
    s.jira.projects = rune::TextEdit::new("PROJ");
    s.jira.platform_components =
        rune::TextEdit::new(crate::release_tracker::DEFAULT_PLATFORM_COMPONENTS);
    s.jira_token = Some("fixture-token".into());
    s.jira_token_checked = true;
}

pub fn dashboard(s: &mut State) {
    install_releases(s);
    s.screen = Screen::Dashboard;
}

pub fn setup_welcome(s: &mut State) {
    dashboard(s);
    s.welcome_seen = true;
    s.jira_token = None;
    s.jira_token_checked = false;
    s.setup_welcome = WelcomeState {
        open: true,
        projects: 2,
        repositories: 5,
        ..WelcomeState::default()
    };
}

/// The welcome with both optional sections expanded. Values are placeholders; the Jira token
/// stays empty so no credential or token value exists in fixtures.
pub fn setup_welcome_configured(s: &mut State) {
    setup_welcome(s);
    s.setup_welcome.configure_jira = true;
    s.setup_welcome.configure_release_tracker = true;
    s.jira.base_url = rune::TextEdit::new("https://contoso.atlassian.net");
    s.jira.email = rune::TextEdit::new("alex@contoso.com");
    s.jira.projects = rune::TextEdit::new("PROJ");
    s.jira.platform_components = rune::TextEdit::new("Platform, Edge");
    s.jira.token = rune::TextEdit::default();
    s.release_tracker_url = rune::TextEdit::new("https://releases.contoso.com");
}

/// Dashboard with the one-time post-onboarding tips modal visible.
pub fn setup_tips(s: &mut State) {
    dashboard(s);
    s.welcome_seen = true;
    s.setup_tips_seen = true;
    s.show_setup_tips = true;
}

/// Dashboard with the sidebar in its persisted compact-rail mode, for visual review of the
/// collapsed shell. The width is unchanged; expanding restores it.
pub fn sidebar_collapsed(s: &mut State) {
    dashboard(s);
    s.sidebar_collapsed = true;
}

pub fn repositories(s: &mut State) {
    install(s);
    s.screen = Screen::Repositories;
    s.repo_mode = RepoMode::Files;
    s.repo_files_view = RepoFilesView::Browse;
    if let Some(repo) = repos().into_iter().find(|r| r.name == "Catalog") {
        s.selected_repo = Some(repo.key());
        install_repo_root(s, &repo);
        install_repo_readme(s, &repo);
    }
}

/// A loaded repository root with no selected row. Browse then lands on the README preview.
fn install_repo_root(s: &mut State, repo: &Repo) {
    let mut explorer = RepoExplorerState::new(Some(RepoRef::new(
        RepoRefKind::Branch,
        repo.default_branch.clone(),
    )));
    explorer.apply_tree_page(
        "/",
        RepoTreePage {
            entries: vec![
                tree_entry("/.github", true, None),
                tree_entry("/assets", true, None),
                tree_entry("/docs", true, None),
                tree_entry("/src", true, None),
                tree_entry("/README.md", false, Some(2_148)),
                tree_entry("/azure-pipelines.yml", false, Some(1_284)),
                tree_entry("/Catalog.sln", false, Some(3_902)),
            ],
            truncated: false,
        },
    );
    s.repo_explorer.insert(repo.key(), explorer);
}

/// The README is preloaded in fixtures so rendering never starts a worker.
fn install_repo_readme(s: &mut State, repo: &Repo) {
    s.repo_readme.insert(
        repo.key(),
        RepoReadmeState {
            key: repo.key(),
            request: 1,
            loading: false,
            readme: Some(RepoReadme {
                path: "/README.md".into(),
                content: "# Catalog\n\n\
                    The catalog service owns products, pricing and availability for every storefront.\n\n\
                    ## Local development\n\n\
                    - `dotnet run --project src/Catalog.Api` starts the API on port 5180.\n\
                    - The catalog-db container is started by Aspire.\n\n\
                    ## Deploy\n\n\
                    `azure-pipelines.yml` builds, tests and publishes the API. Deployments wait for the\n\
                    Platform approval gate before rolling out.\n\n\
                    ## Ownership\n\n\
                    Catalog Platform · [#catalog-support](https://contoso.slack.com/channels/catalog-support)\n"
                    .into(),
                truncated: false,
            }),
            readme_error: None,
            loaded_at: Some(Instant::now()),
        },
    );
}

/// Browse landing with no README and no open pull requests: the preview shows the empty state.
#[cfg(test)]
pub fn repository_readme_empty(s: &mut State) {
    repositories(s);
    if let Some(repo) = s.selected_repo_ref().cloned() {
        if let Some(snapshot) = s
            .snapshots
            .get_mut(&Snapshot::key(&repo.org_url, &repo.project))
        {
            snapshot.prs_open.retain(|pr| pr.repo != repo.name);
        }
        s.repo_readme.insert(
            repo.key(),
            RepoReadmeState {
                key: repo.key(),
                request: 1,
                loading: false,
                readme: None,
                readme_error: None,
                loaded_at: Some(Instant::now()),
            },
        );
    }
}

/// Browse landing with a README failure, for the error state and retry action.
#[cfg(test)]
pub fn repository_readme_error(s: &mut State) {
    repositories(s);
    if let Some(repo) = s.selected_repo_ref().cloned() {
        s.repo_readme.insert(
            repo.key(),
            RepoReadmeState {
                key: repo.key(),
                request: 1,
                loading: false,
                readme: None,
                readme_error: Some("README.md could not be read at the default branch.".into()),
                loaded_at: Some(Instant::now()),
            },
        );
    }
}

/// A repository with a loaded read-only file tree, an expanded API folder and a selected C#
/// file. The state is populated directly so rendering never has to call Azure DevOps.
/// Deterministic PNG fixtures. The bytes are generated once and embedded so scenes need no
/// external files or network. `repository-image` and `diff-viewer-image` share them.
pub(crate) const FIXTURE_IMAGE_BASE_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAAAoCAYAAABOzvzpAAAL4ElEQVR42hXQUQYqCAAAwHeSxxIRERERERERERERERERERERERERERGRjYiIiIiIiIjoMLvTx1xg/vwt/fvfPwQIEiJMhCgx4iRIkiJNhiw58hQoUqJMhSo16jRo0qJNhy49+gwYMmLMhCkz5ixYsmLNhi079hw4cuLMhSs37jx48uLNhy9//pYFECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvuVfQEUAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPhW/kFVAUQIEiIMBGixIiTIEmKNBmy5MhToEiJMhWq1KjToEmLNh269OgzYMiIMROmzJizYMmKNRu27Nhz4MiJMxeu3Ljz4MmLNx++1V9ATQABgoQIEyFKjDgJkqRIkyFLjjwFipQoU6FKjToNmrRo06FLjz4DhowYM2HKjDkLlqxYs2HLjj0Hjpw4c+HKjTsPnrx48+Fb+wXUBRAgSIgwEaLEiJMgSYo0GbLkyFOgSIkyFarUqNOgSYs2Hbr06DNgyIgxE6bMmLNgyYo1G7bs2HPgyIkzF67cuPPgyYs3H771X0BDAAGChAgTIUqMOAmSpEiTIUuOPAWKlChToUqNOg2atGjToUuPPgOGjBgzYcqMOQuWrFizYcuOPQeOnDhz4cqNOw+evHjz4dv4BTQFECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvs1fQEsAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPh2/oFtAUQIEiIMBGixIiTIEmKNBmy5MhToEiJMhWq1KjToEmLNh269OgzYMiIMROmzJizYMmKNRu27Nhz4MiJMxeu3Ljz4MmLNx++7V9ARwABgoQIEyFKjDgJkqRIkyFLjjwFipQoU6FKjToNmrRo06FLjz4DhowYM2HKjDkLlqxYs2HLjj0Hjpw4c+HKjTsPnrx48+Hb+QV0BRAgSIgwEaLEiJMgSYo0GbLkyFOgSIkyFarUqNOgSYs2Hbr06DNgyIgxE6bMmLNgyYo1G7bs2HPgyIkzF67cuPPgyYs3H77dX0BPAAGChAgTIUqMOAmSpEiTIUuOPAWKlChToUqNOg2atGjToUuPPgOGjBgzYcqMOQuWrFizYcuOPQeOnDhz4cqNOw+evHjz4dv7BfQFECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvv1fwEAAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPhO/gFDAUQIEiIMBGixIiTIEmKNBmy5MhToEiJMhWq1KjToEmLNh269OgzYMiIMROmzJizYMmKNRu27Nhz4MiJMxeu3Ljz4MmLNx++w1/ASAABgoQIEyFKjDgJkqRIkyFLjjwFipQoU6FKjToNmrRo06FLjz4DhowYM2HKjDkLlqxYs2HLjj0Hjpw4c+HKjTsPnrx48+E7+gWMBRAgSIgwEaLEiJMgSYo0GbLkyFOgSIkyFarUqNOgSYs2Hbr06DNgyIgxE6bMmLNgyYo1G7bs2HPgyIkzF67cuPPgyYs3H77jX8BEAAGChAgTIUqMOAmSpEiTIUuOPAWKlChToUqNOg2atGjToUuPPgOGjBgzYcqMOQuWrFizYcuOPQeOnDhz4cqNOw+evHjz4Tv5BUwFECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvtNfwEwAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPhO/sFzAUQIEiIMBGixIiTIEmKNBmy5MhToEiJMhWq1KjToEmLNh269OgzYMiIMROmzJizYMmKNRu27Nhz4MiJMxeu3Ljz4MmLNx++81/AQgABgoQIEyFKjDgJkqRIkyFLjjwFipQoU6FKjToNmrRo06FLjz4DhowYM2HKjDkLlqxYs2HLjj0Hjpw4c+HKjTsPnrx48+G7+AUsBRAgSIgwEaLEiJMgSYo0GbLkyFOgSIkyFarUqNOgSYs2Hbr06DNgyIgxE6bMmLNgyYo1G7bs2HPgyIkzF67cuPPgyYs3H77LX8BKAAGChAgTIUqMOAmSpEiTIUuOPAWKlChToUqNOg2atGjToUuPPgOGjBgzYcqMOQuWrFizYcuOPQeOnDhz4cqNOw+evHjz4bv6BawFECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvutfwEYAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPhu/kFbAUQIEiIMBGixIiTIEmKNBmy5MhToEiJMhWq1KjToEmLNh269OgzYMiIMROmzJizYMmKNRu27Nhz4MiJMxeu3Ljz4MmLNx++21/ATgABgoQIEyFKjDgJkqRIkyFLjjwFipQoU6FKjToNmrRo06FLjz4DhowYM2HKjDkLlqxYs2HLjj0Hjpw4c+HKjTsPnrx48+G7+wXsBRAgSIgwEaLEiJMgSYo0GbLkyFOgSIkyFarUqNOgSYs2Hbr06DNgyIgxE6bMmLNgyYo1G7bs2HPgyIkzF67cuPPgyYs3H777X8BBAAGChAgTIUqMOAmSpEiTIUuOPAWKlChToUqNOg2atGjToUuPPgOGjBgzYcqMOQuWrFizYcuOPQeOnDhz4cqNOw+evHjz4Xv4BRwFECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvsdfwEkAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPhe/oFnAUQIEiIMBGixIiTIEmKNBmy5MhToEiJMhWq1KjToEmLNh269OgzYMiIMROmzJizYMmKNRu27Nhz4MiJMxeu3Ljz4MmLNx++51/ARQABgoQIEyFKjDgJkqRIkyFLjjwFipQoU6FKjToNmrRo06FLjz4DhowYM2HKjDkLlqxYs2HLjj0Hjpw4c+HKjTsPnrx48+F7+QVcBRAgSIgwEaLEiJMgSYo0GbLkyFOgSIkyFarUqNOgSYs2Hbr06DNgyIgxE6bMmLNgyYo1G7bs2HPgyIkzF67cuPPgyYs3H77XX8BNAAGChAgTIUqMOAmSpEiTIUuOPAWKlChToUqNOg2atGjToUuPPgOGjBgzYcqMOQuWrFizYcuOPQeOnDhz4cqNOw+evHjz4Xv7BdwFECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvvdfwEMAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPh+/gFPAUQIEiIMBGixIiTIEmKNBmy5MhToEiJMhWq1KjToEmLNh269OgzYMiIMROmzJizYMmKNRu27Nhz4MiJMxeu3Ljz4MmLNx++/A90HUWWBxG6nQAAAABJRU5ErkJggg==";
pub(crate) const FIXTURE_IMAGE_SOURCE_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAEAAAAAoCAYAAABOzvzpAAAMC0lEQVR42hXQ4QYCAGMo0D3OuERERERERBMRERERERERERERkTVZkzVZkzVZk6/JmqzJmqzJmqzJ7TnuPf04L3D+6I//9E/+3/8hQJAQYSJEiREnQZIUaTJkyZGnQJESZSpUqVGnQZMWbTp06dFnwJARYyZMmTFnwZIVazZs2bHnwJETZy5cuXHnwZMXbz58+aM//jMBBAgSIkyEKDHiJEiSIk2GLDnyFChSokyFKjXqNGjSok2HLj36DBgyYsyEKTPmLFiyYs2GLTv2HDhy4syFKzfuPHjy4s2H75/9AiYCCBAkRJgIUWLESZAkRZoMWXLkKVCkRJkKVWrUadCkRZsOXXr0GTBkxJgJU2bMWbBkxZoNW3bsOXDkxJkLV27cefDkxZsP38kv4M8FECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvn/+C/gLAQQIEiJMhCgx4iRIkiJNhiw58hQoUqJMhSo16jRo0qJNhy49+gwYMmLMhCkz5ixYsmLNhi079hw4cuLMhSs37jx48uLNh+9f/AJmAggQJESYCFFixEmQJEWaDFly5ClQpESZClVq1GnQpEWbDl169BkwZMSYCVNmzFmwZMWaDVt27Dlw5MSZC1du3Hnw5MWbD9/ZL+AvBRAgSIgwEaLEiJMgSYo0GbLkyFOgSIkyFarUqNOgSYs2Hbr06DNgyIgxE6bMmLNgyYo1G7bs2HPgyIkzF67cuPPgyYs3H75/+Qv4KwEECBIiTIQoMeIkSJIiTYYsOfIUKFKiTIUqNeo0aNKiTYcuPfoMGDJizIQpM+YsWLJizYYtO/YcOHLizIUrN+48ePLizYfvX/0CFgIIECREmAhRYsRJkCRFmgxZcuQpUKREmQpVatRp0KRFmw5devQZMGTEmAlTZsxZsGTFmg1bduw5cOTEmQtXbtx58OTFmw/fxS/grwUQIEiIMBGixIiTIEmKNBmy5MhToEiJMhWq1KjToEmLNh269OgzYMiIMROmzJizYMmKNRu27Nhz4MiJMxeu3Ljz4MmLNx++f/0L+BsBBAgSIkyEKDHiJEiSIk2GLDnyFChSokyFKjXqNGjSok2HLj36DBgyYsyEKTPmLFiyYs2GLTv2HDhy4syFKzfuPHjy4s2H79/8AlYCCBAkRJgIUWLESZAkRZoMWXLkKVCkRJkKVWrUadCkRZsOXXr0GTBkxJgJU2bMWbBkxZoNW3bsOXDkxJkLV27cefDkxZsP39Uv4G8FECBIiDARosSIkyBJijQZsuTIU6BIiTIVqtSo06BJizYduvToM2DIiDETpsyYs2DJijUbtuzYc+DIiTMXrty48+DJizcfvn/7C/g7AQQIEiJMhCgx4iRIkiJNhiw58hQoUqJMhSo16jRo0qJNhy49+gwYMmLMhCkz5ixYsmLNhi079hw4cuLMhSs37jx48uLNh+/f/QI2AggQJESYCFFixEmQJEWaDFly5ClQpESZClVq1GnQpEWbDl169BkwZMSYCVNmzFmwZMWaDVt27Dlw5MSZC1du3Hnw5MWbD9/NL+DvBRAgSIgwEaLEiJMgSYo0GbLkyFOgSIkyFarUqNOgSYs2Hbr06DNgyIgxE6bMmLNgyYo1G7bs2HPgyIkzF67cuPPgyYs3H75//wv4BwEECBIiTIQoMeIkSJIiTYYsOfIUKFKiTIUqNeo0aNKiTYcuPfoMGDJizIQpM+YsWLJizYYtO/YcOHLizIUrN+48ePLizYfvP/wCdgIIECREmAhRYsRJkCRFmgxZcuQpUKREmQpVatRp0KRFmw5devQZMGTEmAlTZsxZsGTFmg1bduw5cOTEmQtXbtx58OTFmw/f3S/gDwIIECREmAhRYsRJkCRFmgxZcuQpUKREmQpVatRp0KRFmw5devQZMGTEmAlTZsxZsGTFmg1bduw5cOTEmQtXbtx58OTFmw/fP/wC/lEAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPh+4+/gIMAAgQJESZClBhxEiRJkSZDlhx5ChQpUaZClRp1GjRp0aZDlx59BgwZMWbClBlzFixZsWbDlh17Dhw5cebClRt3Hjx58ebD9/AL+CcBBAgSIkyEKDHiJEiSIk2GLDnyFChSokyFKjXqNGjSok2HLj36DBgyYsyEKTPmLFiyYs2GLTv2HDhy4syFKzfuPHjy4s2H7z/9Av5ZAAGChAgTIUqMOAmSpEiTIUuOPAWKlChToUqNOg2atGjToUuPPgOGjBgzYcqMOQuWrFizYcuOPQeOnDhz4cqNOw+evHjz4fvPv4CTAAIECREmQpQYcRIkSZEmQ5YceQoUKVGmQpUadRo0adGmQ5cefQYMGTFmwpQZcxYsWbFmw5Ydew4cOXHmwpUbdx48efHmw/f0C/gXAQQIEiJMhCgx4iRIkiJNhiw58hQoUqJMhSo16jRo0qJNhy49+gwYMmLMhCkz5ixYsmLNhi079hw4cuLMhSs37jx48uLNh++//AL+VQABgoQIEyFKjDgJkqRIkyFLjjwFipQoU6FKjToNmrRo06FLjz4DhowYM2HKjDkLlqxYs2HLjj0Hjpw4c+HKjTsPnrx48+H7r7+AiwACBAkRJkKUGHESJEmRJkOWHHkKFClRpkKVGnUaNGnRpkOXHn0GDBkxZsKUGXMWLFmxZsOWHXsOHDlx5sKVG3cePHnx5sP38gv4NwEECBIiTIQoMeIkSJIiTYYsOfIUKFKiTIUqNeo0aNKiTYcuPfoMGDJizIQpM+YsWLJizYYtO/YcOHLizIUrN+48ePLizYfvv/0C/l0AAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPh+++/gJsAAgQJESZClBhxEiRJkSZDlhx5ChQpUaZClRp1GjRp0aZDlx59BgwZMWbClBlzFixZsWbDlh17Dhw5cebClRt3Hjx58ebD9/YL+A8BBAgSIkyEKDHiJEiSIk2GLDnyFChSokyFKjXqNGjSok2HLj36DBgyYsyEKTPmLFiyYs2GLTv2HDhy4syFKzfuPHjy4s2H73/8Av5TAAGChAgTIUqMOAmSpEiTIUuOPAWKlChToUqNOg2atGjToUuPPgOGjBgzYcqMOQuWrFizYcuOPQeOnDhz4cqNOw+evHjz4fufv4CHAAIECREmQpQYcRIkSZEmQ5YceQoUKVGmQpUadRo0adGmQ5cefQYMGTFmwpQZcxYsWbFmw5Ydew4cOXHmwpUbdx48efHmw/fxC/gvAQQIEiJMhCgx4iRIkiJNhiw58hQoUqJMhSo16jRo0qJNhy49+gwYMmLMhCkz5ixYsmLNhi079hw4cuLMhSs37jx48uLNh+9//QL+WwABgoQIEyFKjDgJkqRIkyFLjjwFipQoU6FKjToNmrRo06FLjz4DhowYM2HKjDkLlqxYs2HLjj0Hjpw4c+HKjTsPnrx48+H737+AlwACBAkRJkKUGHESJEmRJkOWHHkKFClRpkKVGnUaNGnRpkOXHn0GDBkxZsKUGXMWLFmxZsOWHXsOHDlx5sKVG3cePHnx5sP39Qv4HwEECBIiTIQoMeIkSJIiTYYsOfIUKFKiTIUqNeo0aNKiTYcuPfoMGDJizIQpM+YsWLJizYYtO/YcOHLizIUrN+48ePLizYfv//wC/lcAAYKECBMhSow4CZKkSJMhS448BYqUKFOhSo06DZq0aNOhS48+A4aMGDNhyow5C5asWLNhy449B46cOHPhyo07D568ePPh+7+/gI8AAgQJESZClBhxEiRJkSZDlhx5ChQpUaZClRp1GjRp0aZDlx59BgwZMWbClBlzFixZsWbDlh17Dhw5cebClRt3Hjx58ebD9/ML+L8CCBAkRJgIUWLESZAkRZoMWXLkKVCkRJkKVWrUadCkRZsOXXr0GTBkxJgJU2bMWbBkxZoNW3bsOXDkxJkLV27cefDkxZsPX/4/7N26eNM1jvwAAAAASUVORK5CYII=";
/// A 2×2 PNG used by unit and UI tests; production fixtures use the larger pair above.
#[cfg(test)]
pub(crate) const FIXTURE_IMAGE_TINY_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAFUlEQVR42mP4z2DznwGE//8HETb/AUjJCOnJEx7YAAAAAElFTkSuQmCC";

/// Decode one embedded PNG fixture. Panics only if the checked-in constant is corrupted.
pub(crate) fn fixture_image_bytes(encoded: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .expect("embedded PNG fixture")
}

pub fn repository_files(s: &mut State) {
    repositories(s);
    s.repo_mode = RepoMode::Files;
    s.repo_files_view = RepoFilesView::Browse;
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let mut explorer = RepoExplorerState::new(Some(RepoRef::new(
        RepoRefKind::Branch,
        repo.default_branch.clone(),
    )));
    explorer.apply_tree_page(
        "/",
        RepoTreePage {
            entries: vec![
                tree_entry("/.github", true, None),
                tree_entry("/assets", true, None),
                tree_entry("/docs", true, None),
                tree_entry("/src", true, None),
                tree_entry("/README.md", false, Some(2_148)),
                tree_entry("/azure-pipelines.yml", false, Some(1_284)),
                tree_entry("/Catalog.sln", false, Some(3_902)),
            ],
            truncated: false,
        },
    );
    explorer.apply_tree_page(
        "/assets",
        RepoTreePage {
            entries: vec![
                tree_entry("/assets/catalog-logo.png", false, Some(3_097)),
                tree_entry("/assets/storefront-hero.webp", false, Some(18_420)),
            ],
            truncated: false,
        },
    );
    explorer.apply_tree_page(
        "/.github",
        RepoTreePage {
            entries: vec![tree_entry("/.github/workflows", true, None)],
            truncated: false,
        },
    );
    explorer.apply_tree_page(
        "/.github/workflows",
        RepoTreePage {
            entries: vec![tree_entry("/.github/workflows/ci.yml", false, Some(920))],
            truncated: false,
        },
    );
    explorer.apply_tree_page(
        "/docs",
        RepoTreePage {
            entries: vec![
                tree_entry("/docs/architecture.md", false, Some(6_420)),
                tree_entry("/docs/getting-started.md", false, Some(4_120)),
            ],
            truncated: false,
        },
    );
    explorer.apply_tree_page(
        "/src",
        RepoTreePage {
            entries: vec![
                tree_entry("/src/Catalog.Api", true, None),
                tree_entry("/src/Catalog.Core", true, None),
                tree_entry("/src/Catalog.sln.DotSettings", false, Some(512)),
            ],
            truncated: false,
        },
    );
    explorer.apply_tree_page(
        "/src/Catalog.Api",
        RepoTreePage {
            entries: vec![
                tree_entry("/src/Catalog.Api/Controllers", true, None),
                tree_entry("/src/Catalog.Api/Startup.cs", false, Some(2_736)),
                tree_entry("/src/Catalog.Api/appsettings.json", false, Some(742)),
            ],
            truncated: false,
        },
    );
    explorer.expanded.insert("/src".into());
    explorer.expanded.insert("/src/Catalog.Api".into());
    explorer.selected = Some("/src/Catalog.Api/Startup.cs".into());
    explorer.files.insert(
        "/src/Catalog.Api/Startup.cs".into(),
        Arc::new(FileContent::text(
            "using Microsoft.AspNetCore.Builder;\n\
             using Microsoft.Extensions.DependencyInjection;\n\
             \n\
             namespace Catalog.Api;\n\
             \n\
             public sealed class Startup\n\
             {\n\
                 public void ConfigureServices(IServiceCollection services)\n\
                 {\n\
                     services.AddControllers();\n\
                     services.AddHealthChecks();\n\
                 }\n\
             \n\
                 public void Configure(IApplicationBuilder app)\n\
                 {\n\
                     app.UseRouting();\n\
                     app.UseEndpoints(endpoints => endpoints.MapControllers());\n\
                 }\n\
             }\n",
        )),
    );
    explorer.files.insert(
        "/README.md".into(),
        Arc::new(FileContent::text(
            "# Catalog\n\nThe catalog service owns products, pricing and availability.\n",
        )),
    );
    s.repo_explorer.insert(repo.key(), explorer);
}

/// Browse with the file tree collapsed to its slim rail, keeping the selected file preview.
pub fn repository_files_tree_collapsed(s: &mut State) {
    repository_files(s);
    s.repo_tree_collapsed = true;
}

/// Browse with a resized, persisted file tree and the selected file preview. Uses the canonical
/// setter so the width is clamped by the same limits as a real drag, and the renderer still
/// clamps it further against the compact preview minimum.
pub fn repository_files_tree_resized(s: &mut State) {
    repository_files(s);
    s.set_repo_tree_width(380.0);
}

/// Browse with the tree name filter narrowing matching files and folders without fetching.
pub fn repository_files_tree_filtered(s: &mut State) {
    repository_files(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    if let Some(explorer) = s.repo_explorer.get_mut(&repo.key()) {
        explorer.search = rune::TextEdit::new("cat");
    }
}

/// The repository Browse view with the shared branch picker open, so policy branches lead
/// and carry their default/protected badges.
pub fn repository_branch_picker(s: &mut State) {
    repository_files(s);
    let Some(repo) = s.selected_repo_ref() else {
        return;
    };
    let Some(explorer) = s.repo_explorer.get_mut(&repo.key()) else {
        return;
    };
    explorer.picker_open = true;
}

/// The in-place editor open on the selected C# file with a real unsaved edit.
pub fn repo_file_edit(s: &mut State) {
    repository_files(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    s.begin_repo_file_edit(&repo);
    if let Some(edit) = s.repo_file_edit.as_mut() {
        edit.text = rune::TextEdit::new(edit.original.replacen(
            "services.AddControllers();",
            "services.AddControllers();\nservices.AddSwaggerGen();",
            1,
        ));
    }
}

/// Editing the rendered README landing as Markdown source.
pub fn repo_file_edit_readme(s: &mut State) {
    repositories(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    s.begin_repo_readme_edit(&repo);
    if let Some(edit) = s.repo_file_edit.as_mut() {
        edit.text = rune::TextEdit::new(edit.original.replace(
            "The catalog service owns products, pricing and availability for every storefront.",
            "The catalog service owns products, pricing and availability for every storefront, including seasonal pricing.",
        ));
    }
}

/// The Commit changes sheet for the protected default branch: create branch only.
pub fn repo_file_commit(s: &mut State) {
    repo_file_edit(s);
    s.open_repo_file_commit_form();
}

/// The Commit changes sheet on an unprotected branch, where direct commit is available.
pub fn repo_file_commit_unprotected(s: &mut State) {
    repo_file_edit(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    if let Some(explorer) = s.repo_explorer.get_mut(&repo.key()) {
        explorer.reference = Some(RepoRef::new(RepoRefKind::Branch, "feature/login-redirect"));
    }
    s.repo_file_edit = None;
    s.begin_repo_file_edit(&repo);
    if let Some(edit) = s.repo_file_edit.as_mut() {
        edit.text = rune::TextEdit::new(edit.original.replacen(
            "services.AddControllers();",
            "services.AddControllers();\nservices.AddSwaggerGen();",
            1,
        ));
    }
    s.open_repo_file_commit_form();
    s.set_repo_file_commit_mode("direct");
}

/// The Commit changes sheet after a stale branch-tip error, with the typed content preserved.
pub fn repo_file_commit_error(s: &mut State) {
    repo_file_edit(s);
    s.open_repo_file_commit_form();
    if let Some(form) = s.repo_file_commit.as_mut() {
        form.error = Some(crate::az_rest::RepoFilePushError::Stale(
            "The branch changed since you opened this file. Reload the file before trying again."
                .into(),
        ));
    }
}

/// The unsaved-changes confirmation raised by leaving the dirty editor.
pub fn repo_file_edit_discard(s: &mut State) {
    repo_file_edit(s);
    s.request_repo_file_edit_cancel();
}

/// Light-theme variants for visual review.
pub fn repo_file_edit_light(s: &mut State) {
    repo_file_edit(s);
    s.theme = ThemeChoice::Light;
}

pub fn repo_file_commit_light(s: &mut State) {
    repo_file_commit(s);
    s.theme = ThemeChoice::Light;
}

/// The Files toolbar in Code mode with a completed, matched code search. The results and the
/// seeded in-file find are populated directly so rendering never calls Azure DevOps.
pub fn repository_code_search(s: &mut State) {
    repository_files(s);
    s.repo_mode = RepoMode::Files;
    s.repo_files_view = RepoFilesView::Browse;
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let reference = RepoRef::new(RepoRefKind::Branch, repo.default_branch.clone());
    let mut code = RepoCodeSearchState::new(Some(reference.clone()));
    code.set_mode(RepoCodeSearchMode::Code);
    code.query = rune::TextEdit::new("health");
    code.active_query = "health".into();
    code.loaded = true;
    code.total = 3;
    code.exhausted = true;
    code.results = vec![
        RepoCodeMatch {
            path: "/src/Catalog.Api/Startup.cs".into(),
            name: "Startup.cs".into(),
            project: repo.project.clone(),
            repository: repo.name.clone(),
            branch: reference.name.clone(),
            matches: 2,
        },
        RepoCodeMatch {
            path: "/src/Catalog.Core/HealthChecks.cs".into(),
            name: "HealthChecks.cs".into(),
            project: repo.project.clone(),
            repository: repo.name.clone(),
            branch: reference.name.clone(),
            matches: 1,
        },
        RepoCodeMatch {
            path: "/docs/architecture.md".into(),
            name: "architecture.md".into(),
            project: repo.project.clone(),
            repository: repo.name.clone(),
            branch: reference.name.clone(),
            matches: 1,
        },
    ];
    s.repo_code_search.insert(repo.key(), code);
    if let Some(explorer) = s.repo_explorer.get_mut(&repo.key()) {
        explorer.find.open = true;
        explorer.find.query = rune::TextEdit::new("health");
        explorer.sync_find();
    }
}

/// The Catalog repository's commit history with a selected commit and its changed files. The
/// state is populated directly so rendering never has to call Azure DevOps.
/// Repository Files mode with a decoded raster image selected. The image is placed directly so a
/// headless render never starts a worker; tests wait on the shared handle to settle the decode.
pub fn repository_image(s: &mut State) {
    repository_files(s);
    s.repo_mode = RepoMode::Files;
    s.repo_files_view = RepoFilesView::Browse;
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let path = "/assets/catalog-logo.png".to_string();
    let bytes = fixture_image_bytes(FIXTURE_IMAGE_BASE_B64);
    let image = s.load_image_bytes(bytes.clone());
    let Some(explorer) = s.repo_explorer.get_mut(&repo.key()) else {
        return;
    };
    explorer.expanded.insert("/assets".into());
    explorer.selected = Some(path.clone());
    explorer.image_loading = false;
    explorer.image_error = None;
    explorer.image_request = explorer.image_request.wrapping_add(1);
    explorer.image_requested_path = None;
    explorer.image = image.map(|image| RepoImage {
        path,
        image,
        bytes: bytes.len(),
    });
    s.sync_repo_image_viewer(&repo, "/assets/catalog-logo.png");
}

pub fn repository_commits(s: &mut State) {
    repositories(s);
    s.repo_mode = RepoMode::Files;
    s.repo_files_view = RepoFilesView::History;
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let commits = vec![
        commit(
            "9f2c4e1a7b8d3c5f6a0e2d4b8c1f3a5e7d9b0c2a",
            "Bound the catalog search page size\n\nLarge result sets are now sliced client-side before they reach the grid, so a slow query cannot stall the UI.",
            "Mara Jensen",
            "mara@contoso.example",
            38,
            &["4c1d9a2e5b7f0c8d6a3e1b9f7c5d2a4e6b8c0f1d"],
        ),
        commit(
            "4c1d9a2e5b7f0c8d6a3e1b9f7c5d2a4e6b8c0f1d",
            "Cache price snapshots per storefront",
            "Ivo Petrov",
            "ivo@contoso.example",
            190,
            &["6b0e8f4a2c9d1e7b5a3f0c8d6e4b2a1f9c7d5e3b"],
        ),
        commit(
            "6b0e8f4a2c9d1e7b5a3f0c8d6e4b2a1f9c7d5e3b",
            "Rename availability service and update callers",
            "Priya Raman",
            "priya@contoso.example",
            420,
            &["a1b2c3d4e5f60718293a4b5c6d7e8f9012a3b4c5"],
        ),
        commit(
            "a1b2c3d4e5f60718293a4b5c6d7e8f9012a3b4c5",
            "Add health checks for the catalog API",
            "Mara Jensen",
            "mara@contoso.example",
            1_510,
            &["d4c3b2a1f0e9d8c7b6a59483726150493a2b1c0d"],
        ),
        commit(
            "d4c3b2a1f0e9d8c7b6a59483726150493a2b1c0d",
            "Split pricing rules out of the product model",
            "Tomas Lind",
            "tomas@contoso.example",
            3_120,
            &["0f1e2d3c4b5a69788796a5b4c3d2e1f001122334"],
        ),
        commit(
            "0f1e2d3c4b5a69788796a5b4c3d2e1f001122334",
            "Document the Aspire local run",
            "Priya Raman",
            "priya@contoso.example",
            5_040,
            &["5566778899aabbccddeeff001122334455667788"],
        ),
        commit(
            "5566778899aabbccddeeff001122334455667788",
            "Use the Platform approval gate in the pipeline",
            "Ivo Petrov",
            "ivo@contoso.example",
            9_260,
            &["99aabbccddeeff00112233445566778899aabbcc"],
        ),
    ];
    let selected = commits[0].id.clone();
    let mut detail = crate::explorer::RepoCommitDetailState {
        id: selected.clone(),
        request: 1,
        commit: Some(commits[0].clone()),
        changes: vec![
            // Azure DevOps can include folder placeholders alongside files; History must ignore
            // them and list only actual file changes.
            change("/src/Catalog.Api/Controllers", "edit", true),
            change(
                "/src/Catalog.Api/Controllers/SearchController.cs",
                "edit",
                false,
            ),
            change("/src/Catalog.Core/Search", "add", true),
            change("/src/Catalog.Core/Search/ISearchIndex.cs", "add", false),
            RepoCommitChange {
                path: "/src/Catalog.Core/Search/SearchPage.cs".into(),
                original_path: Some("/src/Catalog.Core/Search/PagedSearch.cs".into()),
                change_type: "rename".into(),
                is_folder: false,
            },
            change(
                "/src/Catalog.Core/Products/ProductService.cs",
                "edit",
                false,
            ),
            change(
                "/src/Catalog.Core/Products/ProductCatalog.cs",
                "edit",
                false,
            ),
            change("/src/Catalog.Core/Legacy", "delete", true),
            change("/src/Catalog.Core/Legacy/LegacySearch.cs", "delete", false),
            change("/assets", "rename", true),
            change("/assets/catalog-logo.png", "edit", false),
            change("/docs/architecture.md", "edit", false),
        ],
        loading: false,
        loaded: true,
        ..crate::explorer::RepoCommitDetailState::default()
    };
    detail.apply_diff_result(
        "/src/Catalog.Core/Search/ISearchIndex.cs",
        Ok(commit_added_diff()),
    );
    let state = RepoCommitsState {
        reference: Some(RepoRef::new(
            RepoRefKind::Branch,
            repo.default_branch.clone(),
        )),
        commits: commits.clone(),
        loaded: true,
        next_skip: commits.len(),
        exhausted: true,
        requested_skip: 0,
        request: 1,
        detail_seq: 1,
        selected: Some(selected),
        detail: Some(detail),
        ..RepoCommitsState::default()
    };
    s.repo_commits.insert(repo.key(), state);
}

/// Commit history with the changed-file text filter narrowing the summary list, while every
/// summary count still reflects the whole commit.
pub fn repository_commits_files_filtered(s: &mut State) {
    repository_commits(s);
    if let Some(detail) = s
        .repo_commits
        .values_mut()
        .next()
        .and_then(|state| state.detail.as_mut())
    {
        detail.file_filter = rune::TextEdit::new("search");
    }
}

/// Commit history with the list collapsed to its rail so the detail and diff own the width.
pub fn repository_commits_list_collapsed(s: &mut State) {
    repository_commits(s);
    s.repo_history_collapsed = true;
}

/// Commit history with the kind filter restricted to Added files via the summary badge.
pub fn repository_commits_kind_filtered(s: &mut State) {
    repository_commits(s);
    if let Some(detail) = s
        .repo_commits
        .values_mut()
        .next()
        .and_then(|state| state.detail.as_mut())
    {
        detail.kind_filter = Some(crate::explorer::CommitChangeKind::Added);
    }
}

fn commit_diff(
    path: &str,
    change_type: &str,
    original_path: Option<&str>,
    old: &str,
    new: &str,
) -> FileDiff {
    let change = PrChange {
        path: path.into(),
        original_path: original_path.map(str::to_string),
        change_type: change_type.into(),
        ..PrChange::default()
    };
    crate::diff::build_file_diff(
        &change,
        if old.is_empty() {
            FileContent::empty()
        } else {
            FileContent::text(old)
        },
        if new.is_empty() {
            FileContent::empty()
        } else {
            FileContent::text(new)
        },
    )
}

fn commit_edited_diff() -> FileDiff {
    commit_diff(
        "/src/Catalog.Api/Controllers/SearchController.cs",
        "edit",
        None,
        "namespace Catalog.Api.Controllers;\n\
         \n\
         [ApiController]\n\
         [Route(\"api/search\")]\n\
         public sealed class SearchController : ControllerBase\n\
         {\n\
             private const int DefaultPageSize = 20;\n\
         \n\
             public async Task<SearchResponse> Search(string query, int page = 1)\n\
             {\n\
                 var size = DefaultPageSize;\n\
                 var results = await _search.QueryAsync(query, page, size);\n\
                 return new SearchResponse(results, page, size);\n\
             }\n\
         }\n",
        "namespace Catalog.Api.Controllers;\n\
         \n\
         [ApiController]\n\
         [Route(\"api/search\")]\n\
         public sealed class SearchController : ControllerBase\n\
         {\n\
             private const int DefaultPageSize = 20;\n\
             private const int MaxPageSize = 100;\n\
         \n\
             public async Task<SearchResponse> Search(string query, int page = 1, int? pageSize = null)\n\
             {\n\
                 var size = Math.Clamp(pageSize ?? DefaultPageSize, 1, MaxPageSize);\n\
                 var results = await _search.QueryAsync(query, page, size);\n\
                 return new SearchResponse(results, page, size);\n\
             }\n\
         }\n",
    )
}

fn commit_added_diff() -> FileDiff {
    commit_diff(
        "/src/Catalog.Core/Search/ISearchIndex.cs",
        "add",
        None,
        "",
        "namespace Catalog.Core.Search;\n\
         \n\
         public interface ISearchIndex\n\
         {\n\
             Task<SearchPage> QueryAsync(string query, int page, int size);\n\
         }\n\
         \n\
         public sealed record SearchPage(IReadOnlyList<Product> Items, int Total);\n",
    )
}

fn commit_deleted_diff() -> FileDiff {
    commit_diff(
        "/src/Catalog.Core/Legacy/LegacySearch.cs",
        "delete",
        Some("/src/Catalog.Core/Legacy/LegacySearch.cs"),
        "namespace Catalog.Core.Legacy;\n\
         \n\
         public sealed class LegacySearch\n\
         {\n\
             public string BuildFilter(string query) => $\"name eq '{query}'\";\n\
         }\n",
        "",
    )
}

fn commit_renamed_diff() -> FileDiff {
    commit_diff(
        "/src/Catalog.Core/Search/SearchPage.cs",
        "rename",
        Some("/src/Catalog.Core/Search/PagedSearch.cs"),
        "namespace Catalog.Core.Search;\n\
         \n\
         public sealed class PagedSearch\n\
         {\n\
             public PagedSearch(IReadOnlyList<Product> items, int total)\n\
             {\n\
                 Items = items;\n\
                 Total = total;\n\
             }\n\
         \n\
             public IReadOnlyList<Product> Items { get; }\n\
             public int Total { get; }\n\
         }\n",
        "namespace Catalog.Core.Search;\n\
         \n\
         public sealed record SearchPage(IReadOnlyList<Product> Items, int Total)\n\
         {\n\
             public int Count => Items.Count;\n\
         }\n",
    )
}

fn commit_product_diff() -> FileDiff {
    commit_diff(
        "/src/Catalog.Core/Products/ProductCatalog.cs",
        "edit",
        None,
        "namespace Catalog.Core.Products;\n\
         \n\
         public sealed class ProductCatalog\n\
         {\n\
             private readonly List<Product> _products = new();\n\
         \n\
             public void Add(Product product)\n\
             {\n\
                 _products.Add(product);\n\
             }\n\
         }\n",
        "namespace Catalog.Core.Products;\n\
         \n\
         public sealed class ProductCatalog\n\
         {\n\
             private readonly List<Product> _products = new();\n\
         \n\
             public void Add(Product product)\n\
             {\n\
                 ArgumentNullException.ThrowIfNull(product);\n\
                 _products.Add(product);\n\
             }\n\
         \n\
             public IReadOnlyList<Product> All => _products;\n\
         }\n",
    )
}

fn commit_binary_diff() -> FileDiff {
    let change = PrChange {
        path: "/assets/catalog-logo.png".into(),
        change_type: "edit".into(),
        ..PrChange::default()
    };
    crate::diff::build_file_diff(&change, FileContent::binary(), FileContent::binary())
}

fn commit_too_large_diff() -> FileDiff {
    let change = PrChange {
        path: "/src/Catalog.Core/Products/ProductCatalog.cs".into(),
        change_type: "edit".into(),
        ..PrChange::default()
    };
    crate::diff::build_file_diff(
        &change,
        FileContent::too_large("File is larger than 1.5 MB and was not loaded."),
        FileContent::too_large("File is larger than 1.5 MB and was not loaded."),
    )
}

fn commit_missing_diff() -> FileDiff {
    let change = PrChange {
        path: "/src/Catalog.Core/Products/ProductCatalog.cs".into(),
        change_type: "edit".into(),
        ..PrChange::default()
    };
    crate::diff::build_file_diff(
        &change,
        FileContent::missing(),
        FileContent::text("namespace Catalog.Core.Products;\n"),
    )
}

fn commit_truncated_diff() -> FileDiff {
    let mut diff = commit_product_diff();
    diff.truncated = true;
    diff.note = Some(
        "Showing the first 1,800 diff lines. Open the file in Azure DevOps for the rest.".into(),
    );
    diff
}

fn show_commit_diff(s: &mut State, path: &str, diff: FileDiff) {
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let Some(state) = s.repo_commits.get_mut(&repo.key()) else {
        return;
    };
    let Some(detail) = state.detail.as_mut() else {
        return;
    };
    detail.selected_file = Some(crate::explorer::normalize_item_path(path));
    detail.apply_diff_result(path, Ok(diff));
}

/// Edited commit file in the unified layout, with syntax highlighting and intraline spans.
pub fn repository_commit_diff(s: &mut State) {
    repository_commits(s);
    show_commit_diff(
        s,
        "/src/Catalog.Api/Controllers/SearchController.cs",
        commit_edited_diff(),
    );
}

/// The same edited commit file in the side-by-side layout.
pub fn repository_commit_diff_split(s: &mut State) {
    repository_commit_diff(s);
    if let Some(state) = s.repo_commits.values_mut().next() {
        state.diff_layout = DiffLayout::SideBySide;
    }
}

/// Edited commit file in the light theme.
pub fn repository_commit_diff_light(s: &mut State) {
    repository_commit_diff(s);
    s.theme = ThemeChoice::Light;
}

/// Added commit file: the base side is empty and split stays unavailable.
pub fn repository_commit_diff_added(s: &mut State) {
    repository_commits(s);
    show_commit_diff(
        s,
        "/src/Catalog.Core/Search/ISearchIndex.cs",
        commit_added_diff(),
    );
}

/// Deleted commit file: the source side is empty and all lines are removals.
pub fn repository_commit_diff_deleted(s: &mut State) {
    repository_commits(s);
    show_commit_diff(
        s,
        "/src/Catalog.Core/Legacy/LegacySearch.cs",
        commit_deleted_diff(),
    );
}

/// Renamed commit file comparing the original path at the parent with the new path at the commit.
pub fn repository_commit_diff_renamed(s: &mut State) {
    repository_commits(s);
    show_commit_diff(
        s,
        "/src/Catalog.Core/Search/SearchPage.cs",
        commit_renamed_diff(),
    );
}

/// Root commit: the detail has no parent, so the added file compares against an empty base.
pub fn repository_commit_diff_root(s: &mut State) {
    repository_commits(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let Some(state) = s.repo_commits.get_mut(&repo.key()) else {
        return;
    };
    let Some(mut root) = state.commits.last().cloned() else {
        return;
    };
    root.parents.clear();
    root.message = "Initial catalog import\n\nSeed the repository with the catalog service and search contracts.".into();
    if let Some(slot) = state.commits.last_mut() {
        *slot = root.clone();
    }
    let path = "/src/Catalog.Core/Search/ISearchIndex.cs";
    let changes = vec![change(path, "edit", false)];
    let mut detail = crate::explorer::RepoCommitDetailState {
        id: root.id.clone(),
        request: 1,
        commit: Some(root),
        changes,
        loading: false,
        loaded: true,
        ..crate::explorer::RepoCommitDetailState::default()
    };
    detail.selected_file = Some(path.into());
    detail.apply_diff_result(path, Ok(commit_added_diff()));
    state.selected = Some(detail.id.clone());
    state.detail = Some(detail);
}

/// Binary/image commit file with the clear fallback notice and Azure DevOps action.
pub fn repository_commit_diff_binary(s: &mut State) {
    repository_commits(s);
    show_commit_diff(s, "/assets/catalog-logo.png", commit_binary_diff());
}

/// Oversized commit file with the fallback notice.
pub fn repository_commit_diff_too_large(s: &mut State) {
    repository_commits(s);
    show_commit_diff(
        s,
        "/src/Catalog.Core/Products/ProductCatalog.cs",
        commit_too_large_diff(),
    );
}

/// Missing commit file content with the unavailable fallback notice.
pub fn repository_commit_diff_missing(s: &mut State) {
    repository_commits(s);
    show_commit_diff(
        s,
        "/src/Catalog.Core/Products/ProductCatalog.cs",
        commit_missing_diff(),
    );
}

/// Truncated commit diff with its partial-preview banner.
pub fn repository_commit_diff_truncated(s: &mut State) {
    repository_commits(s);
    show_commit_diff(
        s,
        "/src/Catalog.Core/Products/ProductCatalog.cs",
        commit_truncated_diff(),
    );
}

/// Loading skeleton for a commit file diff before any content arrives.
pub fn repository_commit_diff_loading(s: &mut State) {
    repository_commits(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let Some(state) = s.repo_commits.get_mut(&repo.key()) else {
        return;
    };
    let Some(detail) = state.detail.as_mut() else {
        return;
    };
    let path =
        crate::explorer::normalize_item_path("/src/Catalog.Api/Controllers/SearchController.cs");
    detail.selected_file = Some(path.clone());
    detail.file_seq = 1;
    detail.loading_files.insert(path, 1);
}

/// Failed commit file diff with the inline Retry action.
pub fn repository_commit_diff_error(s: &mut State) {
    repository_commits(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let Some(state) = s.repo_commits.get_mut(&repo.key()) else {
        return;
    };
    let Some(detail) = state.detail.as_mut() else {
        return;
    };
    let path =
        crate::explorer::normalize_item_path("/src/Catalog.Api/Controllers/SearchController.cs");
    detail.selected_file = Some(path.clone());
    detail
        .file_errors
        .insert(path, "Azure DevOps returned HTTP 503 for this file.".into());
}

fn commit(
    id: &str,
    message: &str,
    author: &str,
    email: &str,
    minutes: i64,
    parents: &[&str],
) -> RepoCommit {
    RepoCommit {
        id: id.into(),
        message: message.into(),
        author_name: author.into(),
        author_email: email.into(),
        authored: ago(minutes),
        committed: ago(minutes.saturating_sub(2)),
        parents: parents.iter().map(|parent| parent.to_string()).collect(),
        remote_url: None,
    }
}

fn change(path: &str, change_type: &str, is_folder: bool) -> RepoCommitChange {
    RepoCommitChange {
        path: path.into(),
        original_path: None,
        change_type: change_type.into(),
        is_folder,
    }
}

fn branch_policy_scope(
    repository_id: &str,
    ref_name: &str,
    match_kind: &str,
    policy_name: &str,
    policy_kind: &str,
    is_blocking: bool,
) -> BranchPolicyScope {
    BranchPolicyScope {
        repository_id: repository_id.into(),
        ref_name: ref_name.into(),
        match_kind: match_kind.into(),
        policy_name: policy_name.into(),
        policy_kind: policy_kind.into(),
        is_blocking,
    }
}

/// Fixture branch-policy scopes for tests that seed the branch cache without a backend.
#[cfg(test)]
pub(crate) fn branch_policy_scopes_for_test(
    repository_id: &str,
    repo_name: &str,
) -> Vec<BranchPolicyScope> {
    fixture_branch_scopes(repository_id, "main", repo_name)
}

/// Branch policies shared by fixture repositories: exact policies on the default branch and a
/// wildcard release policy. Both patterns feed the branch-policy popover.
fn fixture_branch_scopes(
    repository_id: &str,
    default_branch: &str,
    repo_name: &str,
) -> Vec<BranchPolicyScope> {
    let default_ref = format!("refs/heads/{default_branch}");
    vec![
        branch_policy_scope(
            repository_id,
            &default_ref,
            "Exact",
            "Require a minimum number of reviewers",
            "Required reviewers",
            true,
        ),
        branch_policy_scope(
            repository_id,
            &default_ref,
            "Exact",
            &format!("Build: {repo_name} CI"),
            "Build",
            true,
        ),
        branch_policy_scope(
            repository_id,
            "refs/heads/release/",
            "Prefix",
            "Check for linked work items",
            "Work item linking",
            false,
        ),
        branch_policy_scope(
            repository_id,
            "refs/heads/release/",
            "Prefix",
            "Build: Release validation",
            "Build",
            true,
        ),
    ]
}

/// Code mode after the Search service reported unavailable and the bounded local walk landed
/// matches with a cap note. The fixture is deterministic and starts no worker.
pub fn repository_code_search_local(s: &mut State) {
    repository_code_search(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    if let Some(code) = s.repo_code_search.get_mut(&repo.key()) {
        code.unavailable = true;
        code.local = true;
        code.unavailable_message = Some("Code search is unavailable for this organization.".into());
        code.note = Some("Local search stopped after checking 42 files.".into());
        code.loaded = true;
        code.exhausted = true;
        code.total = code.results.len();
    }
}

/// New branch form opened from the Refs toolbar with the cached default branch commit source.
pub fn repo_create_branch(s: &mut State) {
    repository_branches(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    s.open_repo_create_form(&repo, crate::state::RepoWriteKind::Branch, None);
    if let Some(form) = s.repo_create_form.as_mut() {
        form.name = rune::TextEdit::new("feature/local-search");
    }
}

/// New tag form opened from a commit row, prefilled with the selected commit id.
pub fn repo_create_tag_from_commit(s: &mut State) {
    repository_commits(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let Some(commit) = s
        .repo_commits(&repo)
        .and_then(|state| state.detail.as_ref().map(|detail| detail.id.clone()))
    else {
        return;
    };
    s.open_repo_create_form(&repo, crate::state::RepoWriteKind::Tag, Some(&commit));
    if let Some(form) = s.repo_create_form.as_mut() {
        form.name = rune::TextEdit::new("v2.5.0");
    }
}

/// Delete branch confirmation for a non-default cached branch.
pub fn repo_delete_branch(s: &mut State) {
    repository_branches(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    s.open_repo_delete_form(
        &repo,
        crate::state::RepoWriteKind::Branch,
        "feature/catalog-cache",
    );
}

/// Delete tag confirmation for a cached tag.
pub fn repo_delete_tag(s: &mut State) {
    repository_branches(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    s.open_repo_delete_form(&repo, crate::state::RepoWriteKind::Tag, "v2.4.0");
}

/// New branch form with its inline duplicate-name error shown.
pub fn repo_create_error(s: &mut State) {
    repo_create_branch(s);
    if let Some(form) = s.repo_create_form.as_mut() {
        form.name = rune::TextEdit::new("main");
    }
    s.submit_repo_create_form();
}

/// Branches and tags with realistic ahead/behind stats, a default branch and a long branch name
/// that must truncate rather than overflow at the 1040x680 minimum.
pub fn repository_branches(s: &mut State) {
    repositories(s);
    s.repo_mode = RepoMode::Files;
    s.repo_files_view = RepoFilesView::Refs;
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let names = vec![
        "main".to_string(),
        "feature/catalog-cache".to_string(),
        "fix/price-rounding".to_string(),
        "release/2.4".to_string(),
        "spike/search".to_string(),
        "user/trojan/ado-links".to_string(),
        "user/mara/availability-refactor-with-a-very-long-branch-name".to_string(),
    ];
    let mut stats = std::collections::HashMap::new();
    for (index, name) in names.iter().take(5).enumerate() {
        stats.insert(
            name.clone(),
            BranchStats {
                name: name.clone(),
                commit: format!("{:08x}", 0x9f2c4e1a_u32.wrapping_sub(index as u32 * 0x1111)),
                author: [
                    "Mara Jensen",
                    "Ivo Petrov",
                    "Priya Raman",
                    "Tomas Lind",
                    "Mara Jensen",
                ][index]
                    .into(),
                authored: ago(38 + index as i64 * 300),
                comment: [
                    "Bound the catalog search page size",
                    "Cache price snapshots per storefront",
                    "Rename availability service and update callers",
                    "Add health checks for the catalog API",
                    "Split pricing rules out of the product model",
                ][index]
                    .into(),
                ahead: [0, 3, 1, 12, 0][index],
                behind: [0, 6, 2, 24, 0][index],
                is_base_version: index == 0,
            },
        );
    }
    let full_id = |short: &str| format!("{short}00000000000000000000000000000000");
    let mut tags = vec![
        RepoTag {
            name: "v2.4.0".into(),
            commit: "9f2c4e1a".into(),
            object_id: full_id("9f2c4e1a"),
            commit_id: full_id("9f2c4e1a"),
        },
        RepoTag {
            name: "v2.4.0-beta.2".into(),
            commit: "4c1d9a2e".into(),
            object_id: full_id("4c1d9a2e"),
            commit_id: full_id("4c1d9a2e"),
        },
        RepoTag {
            name: "v2.3.1".into(),
            commit: "6b0e8f4a".into(),
            object_id: full_id("6b0e8f4a"),
            commit_id: full_id("6b0e8f4a"),
        },
        RepoTag {
            name: "v2.3.0".into(),
            commit: "a1b2c3d4".into(),
            object_id: full_id("a1b2c3d4"),
            commit_id: full_id("a1b2c3d4"),
        },
    ];
    sort_tags_newest_first(&mut tags);
    let branch_shorts: [&str; 7] = [
        "9f2c4e1a", "4c1d9a2e", "6b0e8f4a", "a1b2c3d4", "d4c3b2a1", "0f1e2d3c", "55667788",
    ];
    let commits = names
        .iter()
        .zip(branch_shorts)
        .map(|(name, short)| (name.clone(), full_id(short)))
        .collect();
    s.repo_branches.insert(
        crate::state::branch_key(&repo.org_url, &repo.project, &repo.name),
        BranchState {
            branches: names.clone(),
            commits,
            protected: ["main".to_string(), "release/2.4".to_string()]
                .into_iter()
                .collect(),
            policy_scopes: fixture_branch_scopes(&repo.id, "main", &repo.name),
            protection_loaded: true,
            loading: false,
            error: None,
        },
    );
    s.repo_tags.insert(
        repo.key(),
        RepoTagState {
            tags: tags.clone(),
            loading: false,
            error: None,
        },
    );
    let state = RepoBranchesState {
        tab: RepoBranchesTab::Branches,
        branches: names,
        tags,
        loaded: true,
        tags_loaded: true,
        request: 1,
        stats: stats.clone(),
        stats_cursor: stats.len(),
        stats_target: stats.len(),
        ..RepoBranchesState::default()
    };
    s.repo_branch_lists.insert(
        crate::state::branch_key(&repo.org_url, &repo.project, &repo.name),
        state,
    );
}

/// Refs with the branch-policy popover open on the protected default branch (exact policies).
pub fn repository_branch_policy_popover(s: &mut State) {
    repository_branches(s);
    let repo_key = s
        .selected_repo_ref()
        .map(|repo| s.repo_scope_key(&repo.org_url, &repo.project, &repo.name))
        .unwrap_or_default();
    s.repo_branch_policy_popover = Some(crate::state::BranchPolicyPopover {
        repo_key,
        anchor: "repo-branch-policy-main".into(),
        branch: "main".into(),
        is_default: true,
    });
}

/// Refs with the branch-policy popover open on a release branch matched by wildcard policies.
pub fn repository_branch_policy_wildcard(s: &mut State) {
    repository_branches(s);
    let repo_key = s
        .selected_repo_ref()
        .map(|repo| s.repo_scope_key(&repo.org_url, &repo.project, &repo.name))
        .unwrap_or_default();
    s.repo_branch_policy_popover = Some(crate::state::BranchPolicyPopover {
        repo_key,
        anchor: "repo-branch-policy-release/2.4".into(),
        branch: "release/2.4".into(),
        is_default: false,
    });
}

/// Browse branch picker open with the wildcard branch policy popover anchored to a picker row.
pub fn repository_branch_picker_policy(s: &mut State) {
    repository_branch_picker(s);
    let repo_key = s
        .selected_repo_ref()
        .map(|repo| s.repo_scope_key(&repo.org_url, &repo.project, &repo.name))
        .unwrap_or_default();
    s.repo_branch_policy_popover = Some(crate::state::BranchPolicyPopover {
        repo_key,
        anchor: "repo-explorer-branch-release/7.2-policy".into(),
        branch: "release/7.2".into(),
        is_default: false,
    });
}

pub fn pr_create(s: &mut State) {
    repositories(s);
    s.repo_mode = RepoMode::PullRequests;
    s.open_pr_create_form();
    if let Some(form) = s.pr_create.as_mut() {
        form.source = rune::TextEdit::new("feature/proj-41851-catalog");
        form.title = rune::TextEdit::new("Warm the catalog page cache after deploys");
        form.description = rune::TextEdit::new(
            "Warm the catalog page cache after a deploy so the first pagination request is fast.",
        );
        form.draft = false;
    }
}

fn tree_entry(path: &str, is_folder: bool, size: Option<u64>) -> RepoTreeEntry {
    RepoTreeEntry {
        path: path.into(),
        name: path.rsplit('/').next().unwrap_or(path).into(),
        is_folder,
        object_id: None,
        size,
    }
}

/// A sidebar scene with a collapsed project and a non-alphabetical project and repository
/// order, used for screenshots and the drag/order regression tests.
pub fn sidebar_reordered(s: &mut State) {
    repositories(s);
    let platform = s
        .projects
        .iter()
        .find(|project| project.name == "Platform")
        .map(Project::key)
        .expect("Platform fixture");
    let web = s
        .projects
        .iter()
        .find(|project| project.name == "Web")
        .map(Project::key)
        .expect("Web fixture");
    s.move_project(&web, &platform, false);
    s.move_repo(CONTOSO, "Platform", "Shared", "Catalog", false);
    s.toggle_sidebar_project(&web);
}

pub fn repository_prs(s: &mut State) {
    repositories(s);
    s.repo_mode = RepoMode::PullRequests;
    if let Some(pr) = catalog_pr() {
        s.selected_pr = Some(pr.key());
        s.pr_detail = Some(PrDetail {
            key: pr.key(),
            policies: vec![
                evaluated_policy(
                    "Build: Catalog CI",
                    "rejected",
                    "Build",
                    "eval-catalog-ci",
                    Some(8842),
                ),
                policy("Required reviewers", "queued", "Required reviewers"),
                policy("Comment requirements", "approved", "Comment requirements"),
            ],
            ..PrDetail::default()
        });
        s.pr_comments = Some(fixture_pr_comments(&pr));
    }
}

pub fn repository_prs_detail(s: &mut State) {
    repository_prs(s);
    if let Some(pr) = catalog_pr() {
        s.diff_stats.insert(
            pr.key(),
            DiffStats {
                files: 118,
                viewed: 2,
                threads: 5,
            },
        );
    }
}

/// Repository pull requests with the lazy closed history already loaded: the All filter shows
/// cached open/merged rows plus one older merged and one abandoned history row.
pub fn repository_prs_history(s: &mut State) {
    repository_prs(s);
    s.repo_pr_filter = RepoPrFilter::All;
    let Some(repo) = repos().into_iter().find(|repo| repo.name == "Catalog") else {
        return;
    };
    s.selected_repo = Some(repo.key());
    let older_merged = merged_prs()
        .into_iter()
        .find(|pr| pr.project == "Platform" && pr.repo == "Catalog")
        .map(|mut pr| {
            pr.id = 31_812;
            pr.title = "feat: PROJ-40998 archived catalog imports".into();
            pr.source = "feat/PROJ-40998-archived-imports".into();
            pr.created = ago(52_400);
            pr.updated = ago(51_900);
            pr.closed = Some(ago(51_800));
            pr
        })
        .into_iter()
        .collect::<Vec<_>>();
    let abandoned = abandoned_prs()
        .into_iter()
        .filter(|pr| pr.repo == repo.name)
        .collect::<Vec<_>>();
    s.repo_pr_history = RepoPrHistory {
        scope: repo.key(),
        merged: RepoPrHistoryTrack {
            rows: older_merged,
            loaded: true,
            exhausted: true,
            page: 1,
            ..RepoPrHistoryTrack::default()
        },
        abandoned: RepoPrHistoryTrack {
            rows: abandoned,
            loaded: true,
            exhausted: true,
            page: 1,
            ..RepoPrHistoryTrack::default()
        },
        ..RepoPrHistory::default()
    };
    // The history scene is a queue view; a selected PR would hide the queue at compact widths.
    close_pr_fixture(s);
}

/// Repository-scoped diff workspace with the queue column visible. Used for the wide and compact
/// queue-visibility screenshots and regressions.
pub fn repository_diff(s: &mut State) {
    repository_prs_detail(s);
    diff_viewer(s);
    s.screen = Screen::Repositories;
    s.repo_mode = RepoMode::PullRequests;
    if let Some(repo) = repos().into_iter().find(|repo| repo.name == "Catalog") {
        s.selected_repo = Some(repo.key());
    }
    s.repo_pr_list_collapsed = false;
}

pub fn pull_requests(s: &mut State) {
    install(s);
    s.screen = Screen::PullRequests;
    s.pr_view = PrView::Open;
    if let Some(pr) = catalog_pr() {
        s.selected_pr = Some(pr.key());
        s.pr_detail = Some(PrDetail {
            key: pr.key(),
            policies: vec![
                evaluated_policy(
                    "Build: Catalog CI",
                    "rejected",
                    "Build",
                    "eval-catalog-ci",
                    Some(8842),
                ),
                policy("Required reviewers", "queued", "Required reviewers"),
                policy("Comment requirements", "approved", "Comment requirements"),
            ],
            ..PrDetail::default()
        });
        s.pr_comments = Some(fixture_pr_comments(&pr));
        s.diff_stats.insert(
            pr.key(),
            DiffStats {
                files: 118,
                viewed: 2,
                threads: 5,
            },
        );
    }
}

/// The global pull-request inbox with the detail pane closed so row quick actions are visible.
/// A few rows carry deterministic cached policy lists so the scene shows real check counts,
/// running markers and the inline retry without any network work.
pub fn pull_requests_inbox(s: &mut State) {
    pull_requests(s);
    close_pr_fixture(s);
    let rows: Vec<PullRequest> = s.all_open_prs().into_iter().cloned().collect();
    for pr in rows {
        let policies: Vec<Policy> = match pr.id {
            31_931 => vec![
                evaluated_policy("Build: Gateway", "approved", "Build", "eval-gateway", None),
                evaluated_policy(
                    "Required reviewers",
                    "approved",
                    "Required reviewers",
                    "eval-reviewers",
                    None,
                ),
                policy("Comment requirements", "approved", "Comment requirements"),
            ],
            31_915 => vec![
                evaluated_policy(
                    "Build: Catalog CI",
                    "rejected",
                    "Build",
                    "eval-catalog-ci",
                    Some(8842),
                ),
                policy("Required reviewers", "approved", "Required reviewers"),
                policy("Comment requirements", "approved", "Comment requirements"),
            ],
            1_207 => vec![
                policy("Build: Mobile CI", "approved", "Build"),
                policy("Required reviewers", "queued", "Required reviewers"),
            ],
            _ => continue,
        };
        s.pr_checks.insert(pr.key(), policies);
    }
    let mut abandoned = abandoned_prs();
    if let Some(mut second) = abandoned.first().cloned() {
        second.id = 30_855;
        second.title = "fix: PROJ-41330 stop the retired pricing preview".into();
        second.author = "Jonas Berg".into();
        second.author_unique = "jonas.berg@contoso.com".into();
        second.source = "fix/PROJ-41330-retired-pricing".into();
        second.repo = "GatewayApi".into();
        second.web_url = crate::model::pr_web_url(
            "https://dev.azure.com/contoso",
            "Platform",
            "GatewayApi",
            30_855,
        );
        abandoned.push(second);
    }
    s.pr_inbox_abandoned = PrInboxAbandoned {
        rows: abandoned,
        scope: "fixture".into(),
        loading: false,
        error: None,
        exhausted: true,
        page: 1,
    };
}

/// The inbox with the always-visible filter strip and representative active filters. All six
/// dimensions render without any network work.
pub fn pull_requests_filters(s: &mut State) {
    pull_requests_inbox(s);
    let platform = s
        .projects
        .iter()
        .find(|project| project.name == "Platform")
        .map(Project::key)
        .expect("fixture Platform project");
    s.pr_projects = vec![platform];
    s.pr_repos = vec!["Catalog".into()];
}

/// The inbox with a handful of saved views held in memory. The third preset exactly matches the
/// opening state, so the chip strip shows an active view; nothing is written to the DB pref.
pub fn pull_requests_saved_views(s: &mut State) {
    pull_requests_inbox(s);
    let platform = s
        .projects
        .iter()
        .find(|project| project.name == "Platform")
        .map(Project::key)
        .expect("fixture Platform project");
    s.pr_presets = vec![
        PrFilterPreset {
            name: "Review queue".into(),
            view: PrView::Open,
            projects: Vec::new(),
            repos: Vec::new(),
            authors: vec!["alex@contoso.com".into()],
            sort: PrSort::Updated,
            sort_direction: None,
            group: PrGroup::Project,
            ..Default::default()
        },
        PrFilterPreset {
            name: "My merged work".into(),
            view: PrView::Merged,
            projects: vec![platform.clone()],
            repos: Vec::new(),
            authors: vec!["alex@contoso.com".into()],
            sort: PrSort::Created,
            sort_direction: None,
            group: PrGroup::None,
            ..Default::default()
        },
        PrFilterPreset {
            name: "Catalog open PRs".into(),
            view: PrView::Open,
            projects: vec![platform],
            repos: vec!["Catalog".into()],
            authors: Vec::new(),
            sort: PrSort::Title,
            sort_direction: None,
            group: PrGroup::Repository,
            ..Default::default()
        },
        PrFilterPreset {
            name: "All open by project".into(),
            view: PrView::Open,
            projects: Vec::new(),
            repos: Vec::new(),
            authors: Vec::new(),
            sort: PrSort::Updated,
            sort_direction: None,
            group: PrGroup::Project,
            ..Default::default()
        },
        PrFilterPreset {
            name: "Everything waiting on my review across Platform and Web".into(),
            view: PrView::Open,
            projects: Vec::new(),
            repos: Vec::new(),
            authors: Vec::new(),
            sort: PrSort::Updated,
            sort_direction: None,
            group: PrGroup::Repository,
            ..Default::default()
        },
        PrFilterPreset {
            name: "Recent activity".into(),
            view: PrView::Merged,
            projects: Vec::new(),
            repos: Vec::new(),
            authors: Vec::new(),
            sort: PrSort::Updated,
            sort_direction: None,
            group: PrGroup::Project,
            ..Default::default()
        },
    ];
    s.pr_view = PrView::Open;
    s.pr_projects.clear();
    s.pr_repos.clear();
    s.pr_authors.clear();
    s.pr_source_branch.clear();
    s.pr_target_branch.clear();
    s.pr_sort = PrSort::Created;
    s.pr_group = PrGroup::Project;
    s.pr_followed_only = false;
    s.pr_presets_open = false;
    s.pr_preset_name = rune::TextEdit::default();
}

/// The saved-view inbox in the light theme, used for UX screenshots.
pub fn pull_requests_saved_views_light(s: &mut State) {
    pull_requests_saved_views(s);
    s.theme = ThemeChoice::Light;
}

/// The saved-view inbox with one chip's management menu open. Opening the menu never applies the
/// view, so the active chip stays "All open by project" while the menu shows Anchored below its
/// own chip.
pub fn pull_requests_saved_view_menu(s: &mut State) {
    pull_requests_saved_views(s);
    s.open_pr_preset_menu(2);
}

/// The saved-view inbox with the inline rename editor open on one chip.
pub fn pull_requests_saved_view_rename(s: &mut State) {
    pull_requests_saved_views(s);
    s.begin_pr_preset_rename(2);
}

/// The pull-request inbox with three visible rows selected and the contextual bulk action bar
/// visible. One selected row is already read so both Mark read and Mark unread are enabled.
pub fn pull_requests_bulk_selection(s: &mut State) {
    pull_requests_inbox(s);
    let rows: Vec<PullRequest> = s.visible_prs().into_iter().take(3).cloned().collect();
    if let Some(first) = rows.first() {
        s.mark_pr_seen(first);
    }
    for pr in &rows {
        s.toggle_pr_selected(pr);
    }
}

/// The always-visible filter strip with active filters, a search query and a matching saved view
/// so the active-filter summary names both the saved view and the custom filters.
pub fn pull_requests_active_filters(s: &mut State) {
    pull_requests_inbox(s);
    let platform = s
        .projects
        .iter()
        .find(|project| project.name == "Platform")
        .map(Project::key)
        .expect("fixture Platform project");
    s.pr_view = PrView::Open;
    s.pr_projects = vec![platform.clone()];
    s.pr_repos = vec!["Catalog".into()];
    s.pr_group = PrGroup::Project;
    s.search = rune::TextEdit::new("pagination");
    s.pr_presets = vec![PrFilterPreset {
        name: "Catalog open PRs".into(),
        view: PrView::Open,
        projects: vec![platform],
        repos: vec!["Catalog".into()],
        authors: Vec::new(),
        sort: PrSort::Created,
        sort_direction: Some(crate::state::SortDirection::Desc),
        group: PrGroup::Project,
        search: "pagination".into(),
        ..Default::default()
    }];
}

/// Older completed pull requests already loaded past the recent snapshot, shown with the lazy
/// history footer at its end state. The rows are clones with old timestamps so the scene is
/// deterministic and never asks Azure DevOps for a page.
pub fn pull_requests_history(s: &mut State) {
    pull_requests_inbox(s);
    let template = merged_prs()
        .into_iter()
        .next()
        .expect("fixture merged pull request");
    let older = |id: i64, title: &str, source: &str, updated_secs: i64, closed_secs: i64| {
        let mut pr = template.clone();
        pr.id = id;
        pr.title = title.into();
        pr.source = source.into();
        pr.created = ago(updated_secs + 600);
        pr.updated = ago(updated_secs);
        pr.closed = Some(ago(closed_secs));
        pr.auto_complete = None;
        pr
    };
    s.pr_view = PrView::Merged;
    s.pr_cursor = None;
    s.pr_inbox_history = crate::state::PrInboxHistory {
        rows: vec![
            older(
                24_817,
                "feat: PROJ-39510 archived catalog search",
                "feat/PROJ-39510-archived-search",
                43_300,
                43_200,
            ),
            older(
                24_703,
                "fix: PROJ-39488 archived pricing cache",
                "fix/PROJ-39488-pricing-cache",
                61_400,
                61_200,
            ),
        ],
        scope: "fixture".into(),
        loading: false,
        error: None,
        exhausted: true,
        page: 2,
    };
}

/// A deterministic unread inbox: three never-opened PRs are New, two opened PRs changed after
/// their seen snapshot are Updated, and everything else is already read. The scene opens the
/// global Pull requests view where the markers and summary are rendered.
pub fn pr_activity(s: &mut State) {
    install(s);
    s.screen = Screen::PullRequests;
    s.pr_view = PrView::Open;
    let new_ids = [31931, 812, 1207];
    let seen: Vec<PullRequest> = s
        .snapshots
        .values()
        .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
        .filter(|pr| !new_ids.contains(&pr.id))
        .cloned()
        .collect();
    for pr in seen {
        s.mark_pr_seen(&pr);
    }
    for snapshot in s.snapshots.values_mut() {
        for pr in snapshot
            .prs_open
            .iter_mut()
            .chain(snapshot.prs_merged.iter_mut())
        {
            match pr.id {
                31915 => {
                    pr.updated = ago(3);
                    if let Some(reviewer) = pr
                        .reviewers
                        .iter_mut()
                        .find(|reviewer| reviewer.unique_name == "alex@contoso.com")
                    {
                        reviewer.vote = 10;
                    }
                }
                31944 => {
                    pr.updated = ago(18);
                    if let Some(reviewer) = pr
                        .reviewers
                        .iter_mut()
                        .find(|reviewer| reviewer.unique_name == "alex@contoso.com")
                    {
                        reviewer.vote = 10;
                    }
                }
                _ => {}
            }
        }
    }
}

pub fn pipelines(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    if let Some(pipeline) = pipeline_data().into_iter().find(|p| p.id == 102) {
        s.selected_pipeline = Some(pipeline.key());
    }
    let detail = failed_run_detail();
    let key = detail.run.key();
    let cache_key = format!(
        "runlog|{}|{}|{}|1640",
        detail.run.org_url, detail.run.project, detail.run.id
    );
    let payload = serde_json::json!({
        "fetched_at": crate::model::now_iso(),
        "lines": log_lines(),
    });
    let _ = s.db.cache_put(&cache_key, &payload.to_string());
    s.selected_pipeline_run = Some(key.clone());
    s.run_detail_tab = crate::state::RunDetailTab::Timeline;
    s.run_view = Some(RunView {
        key: key.clone(),
        loading: false,
        ..RunView::default()
    });
    // Route through the normal message path so the scene shows the same automatic failed-log
    // selection and log-pane reveal the app performs after a poll.
    s.apply(crate::state::Msg::RunDetail {
        key,
        result: Ok(detail),
    });
}

/// Wide three-pane overview with a previewed failed run so the inspector exercise failure hints.
pub fn pipelines_overview(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    let detail = failed_run_detail();
    let key = detail.run.key();
    s.selected_pipeline = Some("https://dev.azure.com/contoso|Platform|102".into());
    s.selected_pipeline_run = Some(key.clone());
    s.pipeline_preview = Some(crate::state::RunPreview {
        key,
        detail: Some(detail),
        log: Some(RunLog::new("6".into(), log_lines(), false, None, true)),
        loading: false,
        error: None,
        request: 1,
        ..crate::state::RunPreview::default()
    });
}

pub fn pipelines_overview_light(s: &mut State) {
    pipelines_overview(s);
    s.theme = crate::state::ThemeChoice::Light;
}

/// Overview with queued, cancelling and canceled runs for exhaustive status facet checks.
#[cfg(test)]
pub fn pipelines_status_states(s: &mut State) {
    pipelines_overview(s);
    let key = Snapshot::key(CONTOSO, "Platform");
    if let Some(snapshot) = s.snapshots.get_mut(&key) {
        snapshot.runs.extend([
            run(
                "Platform",
                102,
                "Gateway API",
                9901,
                "20261129.12",
                "notstarted",
                "none",
                1,
                None,
                "main",
                "GatewayApi",
                "Alex Morgan",
            ),
            run(
                "Platform",
                102,
                "Gateway API",
                9902,
                "20261129.13",
                "cancelling",
                "none",
                2,
                None,
                "main",
                "GatewayApi",
                "Alex Morgan",
            ),
            run(
                "Platform",
                102,
                "Gateway API",
                9903,
                "20261129.14",
                "completed",
                "canceled",
                3,
                Some(1),
                "main",
                "GatewayApi",
                "Alex Morgan",
            ),
        ]);
    }
}

/// Overview with the secondary Filters popover open and one facet selected, for visual and
/// anchoring checks that never start work.
pub fn pipelines_filters_open(s: &mut State) {
    pipelines_overview(s);
    s.pipeline_mine_only = true;
    s.pipeline_filters_open = true;
}

/// The pipeline definition surface opened from the tree leaf, inspector or favourite.
pub fn pipelines_detail(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    if let Some(pipeline) = s
        .all_pipelines()
        .into_iter()
        .find(|pipeline| pipeline.id == 101)
        .cloned()
    {
        s.selected_pipeline_run = s.pipeline_runs(&pipeline).first().map(|run| run.key());
        s.selected_pipeline = Some(pipeline.key());
    }
    s.pipeline_detail_open = true;
}

/// Pipeline detail with the definition more-options menu open, showing enable/disable,
/// pause/resume, and their confirmation affordances.
pub fn pipelines_detail_menu(s: &mut State) {
    pipelines_detail(s);
    if let Some(pipeline) = s
        .all_pipelines()
        .into_iter()
        .find(|pipeline| pipeline.id == 101)
        .cloned()
    {
        s.open_pipeline_detail_menu(&pipeline);
    }
}

/// Folder grouping across projects, with a wider tree for checking shared folder rows.
pub fn pipelines_folders(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
}

pub fn pipelines_live(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    let detail = running_run_detail();
    let key = detail.run.key();
    let cache_key = format!(
        "runlog|{}|{}|{}|1640",
        detail.run.org_url, detail.run.project, detail.run.id
    );
    let payload = serde_json::json!({
        "fetched_at": crate::model::now_iso(),
        "lines": log_lines(),
    });
    let _ = s.db.cache_put(&cache_key, &payload.to_string());
    s.run_view = Some(RunView {
        key: key.clone(),
        loading: false,
        ..RunView::default()
    });
    // Route through the normal message path so the scene shows the same automatic failed-log
    // selection the app performs after a poll.
    s.apply(crate::state::Msg::RunDetail {
        key,
        result: Ok(detail),
    });
}

/// Failed run with the log viewer's line-number gutter enabled to review numbered rows and
/// wrapping at both supported sizes.
pub fn pipelines_log_lines(s: &mut State) {
    pipelines(s);
    s.run_log_line_numbers = true;
    s.run_log_wrap = true;
}

/// Active run with its running step selected and live follow at the bottom of its cached output.
pub fn pipelines_live_log(s: &mut State) {
    pipelines(s);
    let detail = running_run_detail();
    let key = detail.run.key();
    s.selected_pipeline = Some(format!(
        "{}|{}|{}",
        detail.run.org_url, detail.run.project, detail.run.pipeline_id
    ));
    s.selected_pipeline_run = Some(key.clone());
    let cache_key = format!(
        "runlog|{}|{}|{}|2000",
        detail.run.org_url, detail.run.project, detail.run.id
    );
    let payload = serde_json::json!({
        "fetched_at": crate::model::now_iso(),
        "lines": live_log_lines(),
    });
    let _ = s.db.cache_put(&cache_key, &payload.to_string());
    let mut clean = detail.clone();
    if let Some(record) = clean.records.iter_mut().find(|record| record.id == "6") {
        record.result = "succeeded".into();
    }
    s.run_view = Some(RunView {
        key: key.clone(),
        loading: false,
        ..RunView::default()
    });
    s.apply(crate::state::Msg::RunDetail {
        key,
        result: Ok(clean),
    });
    let record = s
        .run_view
        .as_ref()
        .and_then(|view| view.detail.as_ref())
        .and_then(|detail| detail.records.iter().find(|record| record.id == "7"))
        .cloned();
    if let Some(record) = record {
        s.load_log(&record);
    }
    if let Some(view) = s.run_view.as_mut() {
        view.log_follow_paused = false;
    }
}

/// Active run whose live follow was paused by scrolling up, showing the Paused indicator and
/// Jump to latest control.
pub fn pipelines_live_paused(s: &mut State) {
    pipelines_live_log(s);
    if let Some(view) = s.run_view.as_mut() {
        view.log_follow_paused = true;
    }
}

/// Run detail with the steps pane collapsed so the log reader spans the full width.
pub fn pipelines_steps_collapsed(s: &mut State) {
    pipelines(s);
    if !s.run_timeline_collapsed {
        s.toggle_run_timeline_collapsed();
    }
}

/// Run detail with a wider persisted steps/log split to review the resized divider.
pub fn pipelines_split_resized(s: &mut State) {
    pipelines(s);
    s.set_run_timeline_ratio(0.52);
}

/// Failed run with the steps pane's quick Failed filter active.
pub fn pipelines_steps_filtered(s: &mut State) {
    pipelines(s);
    if let Some(view) = s.run_view.as_mut() {
        view.step_failed_only = true;
    }
}

pub fn releases(s: &mut State) {
    install_releases(s);
}

pub fn releases_detail(s: &mut State) {
    install_releases(s);
    let detail = release_detail_fixture();
    s.selected_release = Some(detail.version.clone());
    s.release_detail = Some(release_detail_state("2.9.0", detail));
}

pub fn releases_detail_jira(s: &mut State) {
    releases_detail(s);
    s.release_detail_tab = crate::state::ReleaseDetailTab::Jira;
}

pub fn releases_light(s: &mut State) {
    releases_detail(s);
    s.theme = ThemeChoice::Light;
}

pub fn releases_list_light(s: &mut State) {
    releases(s);
    s.theme = ThemeChoice::Light;
}

pub fn releases_empty(s: &mut State) {
    install_releases(s);
    s.releases.releases.clear();
    s.releases.jira_references.clear();
    s.releases.fetched_at = Some(ago(1));
}

pub fn releases_error(s: &mut State) {
    install_releases(s);
    s.releases.releases.clear();
    s.releases.jira_references.clear();
    s.releases.jira_refs_error = None;
    s.releases.error = Some(
        "ReleaseTracker took too long to respond. Check the URL and network connection. \
         (https://release-tracker.example.com/api/releases)"
            .into(),
    );
}

pub fn settings_release_tracker(s: &mut State) {
    settings(s);
    s.settings_category = SettingsCategory::Releases;
    s.release_tracker_url = rune::TextEdit::new("release-tracker");
    s.release_tracker_status = Some((
        false,
        "The ReleaseTracker URL is not valid: relative URL without a base".into(),
    ));
}

pub fn trigger(s: &mut State) {
    install(s);
    s.screen = Screen::Pipelines;
    if let Some(pipeline) = pipeline_data().into_iter().find(|p| p.id == 101) {
        s.selected_pipeline = Some(pipeline.key());
        s.trigger = Some(TriggerForm {
            org_url: pipeline.org_url.clone(),
            org_name: pipeline.org_name.clone(),
            project: pipeline.project.clone(),
            pipeline_id: pipeline.id,
            pipeline_name: pipeline.name.clone(),
            repo: "GatewayApi".into(),
            // Start empty so the scenes show the full picker; the placeholder still reads "main".
            branch: rune::TextEdit::default(),
            parameters: rune::TextEdit::default(),
            parameter_fields: vec![
                TriggerParameter {
                    definition: PipelineParameter {
                        name: "deployEnvironment".into(),
                        display_name: Some("Deploy environment".into()),
                        kind: "string".into(),
                        default: Some("staging".into()),
                        values: vec!["staging".into(), "production".into()],
                        help: Some("Target environment for this run.".into()),
                    },
                    value: rune::TextEdit::new("staging"),
                },
                TriggerParameter {
                    definition: PipelineParameter {
                        name: "runSmokeTests".into(),
                        display_name: Some("Run smoke tests".into()),
                        kind: "boolean".into(),
                        default: Some("false".into()),
                        values: Vec::new(),
                        help: Some("Run the post-deploy smoke test suite.".into()),
                    },
                    value: rune::TextEdit::new("false"),
                },
            ],
            parameters_loading: false,
            parameters_error: None,
            error: None,
            running: false,
        });
    }
}

pub fn onboarding(s: &mut State) {
    install(s);
    s.orgs.clear();
    s.projects.clear();
    s.selected.clear();
    s.snapshots.clear();
    s.favorites.clear();
    s.recents.clear();
    s.sync = SyncState::default();
    s.screen = Screen::Setup;
    s.setup_step = SetupStep::SignIn;
    s.setup_repos.clear();
    s.setup_repo_tree = rune_kit::TreeModel::new().key("setup-repo-tree");
    s.setup_repos_loading = false;
    s.setup_repos_error = None;
    s.setup_repos_seq = 0;
    s.org_form = OrgForm::reset();
    s.confirm_remove_org = None;
    s.org_form.input = rune::TextEdit::new("contoso");
}

pub fn onboarding_checking(s: &mut State) {
    onboarding(s);
    s.env = crate::model::Environment::default();
    s.env_loading = true;
    s.env_checked = false;
}

pub fn onboarding_organization(s: &mut State) {
    onboarding(s);
    s.setup_step = SetupStep::Organization;
    s.org_form.input = rune::TextEdit::new(CONTOSO);
}

pub fn onboarding_cli_missing(s: &mut State) {
    onboarding(s);
    s.env = crate::model::Environment {
        installed: false,
        checked_at: ago(1),
        error: Some("Azure CLI (`az`) was not found on PATH.".into()),
        ..crate::model::Environment::default()
    };
}

pub fn onboarding_pat(s: &mut State) {
    onboarding(s);
    s.auth_method = AuthMethod::Pat;
    s.env = crate::model::Environment {
        installed: true,
        version: Some("Personal access token".into()),
        checked_at: ago(1),
        ..crate::model::Environment::default()
    };
    s.pat_saved = false;
    s.pat_status = None;
}

pub fn onboarding_projects(s: &mut State) {
    onboarding(s);
    s.setup_step = SetupStep::Organization;
    let org = org_contoso();
    let names = [
        ("Platform", "Core services and shared libraries"),
        ("Web", "Customer-facing web applications"),
        ("Operations", "Support scripts and tooling"),
        ("Data", "Analytics and reporting"),
        ("Mobile", "iOS and Android clients"),
        ("Payments", "Billing and settlement"),
        ("Identity", "Authentication and access"),
        ("Search", "Catalog search and indexing"),
        ("Notifications", "Email, push and SMS delivery"),
        ("Reporting", "Operational reporting"),
        ("Integrations", "Partner APIs and connectors"),
        ("Infrastructure", "Cloud infrastructure as code"),
        ("Quality", "Test automation and release gates"),
        ("Security", "Security scanning and compliance"),
        ("Developer Experience", "Internal developer platform"),
        ("Observability", "Metrics, logs and tracing"),
        ("Documentation", "Architecture and runbooks"),
        ("Legacy", "Maintenance-only systems"),
    ];
    let mut rows: Vec<Project> = names
        .iter()
        .enumerate()
        .map(|(i, (name, description))| {
            project("contoso", CONTOSO, name, &format!("proj-{i}"), description)
        })
        .collect();
    rows[0].selected = true;
    rows[1].selected = true;
    s.org_form = OrgForm {
        open: true,
        input: rune::TextEdit::new("contoso"),
        filter: rune::TextEdit::default(),
        loading: false,
        error: None,
        org: Some(org),
        chosen: ["Platform".to_string(), "Web".to_string()]
            .into_iter()
            .collect(),
        projects: rows,
        prefilled: None,
    };
}

pub fn onboarding_repositories(s: &mut State) {
    onboarding_projects(s);
    s.setup_step = SetupStep::Repositories;
    let groups = [
        (
            "Platform",
            vec![
                repo("Platform", "repo-catalog", "Catalog", "main"),
                repo("Platform", "repo-gateway", "GatewayApi", "main"),
                repo("Platform", "repo-shared", "Shared", "main"),
            ],
        ),
        (
            "Web",
            vec![
                repo("Web", "repo-storefront", "Storefront", "main"),
                repo("Web", "repo-designsystem", "DesignSystem", "main"),
            ],
        ),
    ];
    s.set_setup_repo_groups(
        groups
            .into_iter()
            .map(|(project, repos)| {
                let chosen = repos.iter().map(|repo| repo.name.clone()).collect();
                SetupRepoGroup {
                    project: project.into(),
                    repos,
                    chosen,
                }
            })
            .collect(),
    );
    s.setup_repos_loading = false;
    s.setup_repos_error = None;
}

pub fn org_form(s: &mut State) {
    repositories(s);
    let org = org_contoso();
    s.org_form = OrgForm {
        open: true,
        input: rune::TextEdit::new("contoso"),
        filter: rune::TextEdit::default(),
        loading: false,
        error: None,
        org: Some(org),
        chosen: ["Platform".to_string(), "Web".to_string()]
            .into_iter()
            .collect(),
        projects: vec![
            project(
                "contoso",
                CONTOSO,
                "Platform",
                "proj-platform",
                "Core services and shared libraries",
            ),
            project(
                "contoso",
                CONTOSO,
                "Web",
                "proj-web",
                "Customer-facing web applications",
            ),
            project(
                "contoso",
                CONTOSO,
                "Operations",
                "proj-ops",
                "Support scripts and tooling",
            ),
            project(
                "contoso",
                CONTOSO,
                "Data",
                "proj-data",
                "Analytics and reporting",
            ),
        ],
        prefilled: None,
    };
}

pub fn empty(s: &mut State) {
    install(s);
    for snapshot in s.snapshots.values_mut() {
        snapshot.repos.clear();
        snapshot.prs_open.clear();
        snapshot.prs_merged.clear();
        snapshot.pipelines.clear();
        snapshot.runs.clear();
    }
    s.favorites.clear();
    s.recents.clear();
    s.screen = Screen::Dashboard;
}

pub fn error(s: &mut State) {
    install(s);
    s.screen = Screen::Dashboard;
    s.sync.last_synced = Some(ago(48));
    s.sync.error = Some("Azure DevOps is unreachable. Showing cached data.".into());
    for snapshot in s.snapshots.values_mut() {
        snapshot.from_cache = true;
        snapshot
            .errors
            .push("Azure DevOps request timed out.".into());
    }
}

pub fn light(s: &mut State) {
    install_releases(s);
    s.theme = ThemeChoice::Light;
    s.screen = Screen::Dashboard;
}

pub fn remove_org(s: &mut State) {
    org_form(s);
    if let Some(org) = s.org_form.org.clone() {
        s.confirm_remove_org = Some(org);
    }
}

pub fn settings(s: &mut State) {
    install(s);
    s.screen = Screen::Dashboard;
    s.settings_open = true;
    s.settings_category = SettingsCategory::General;
    for index in 0..12 {
        let payload = format!("{{\"fixture\":\"{}\"}}", "x".repeat(360));
        let _ = s.db.cache_put(&format!("run|fixture-{index}"), &payload);
    }
}

pub fn settings_connections(s: &mut State) {
    settings(s);
    s.settings_category = SettingsCategory::Connections;
    s.jira.enabled = true;
    s.jira.base_url = rune::TextEdit::new("https://contoso.atlassian.net");
    s.jira.email = rune::TextEdit::new("alex@contoso.com");
    s.jira.projects = rune::TextEdit::new("PROJ");
    s.jira.status = Some((true, "Connected as Alex Morgan (alex@contoso.com)".into()));
    s.jira_token = Some("fixture-token".into());
    s.env_checked_at = Some(ago(60));
}

pub fn settings_connections_pat(s: &mut State) {
    settings_connections(s);
    s.auth_method = AuthMethod::Pat;
    s.env = crate::model::Environment {
        installed: true,
        version: Some("Personal access token".into()),
        logged_in: true,
        user: Some(Me {
            id: String::new(),
            display_name: "Alex Morgan".into(),
            unique_name: "alex@contoso.com".into(),
        }),
        checked_at: ago(60),
        ..crate::model::Environment::default()
    };
    s.pat_saved = true;
    s.pat_status = Some((true, "Personal access token accepted.".into()));
}

pub fn settings_releases(s: &mut State) {
    settings(s);
    s.settings_category = SettingsCategory::Releases;
    s.release_tracker_status = Some((true, "ReleaseTracker URL saved.".into()));
    s.release_tracker_verified_at = Some(ago(120));
    s.jira_components_status = Some((true, "Jira Platform components saved.".into()));
}

pub fn settings_storage(s: &mut State) {
    settings(s);
    s.settings_category = SettingsCategory::Storage;
}

pub fn settings_about(s: &mut State) {
    settings(s);
    s.settings_category = SettingsCategory::About;
}

fn update_release() -> updater::Release {
    updater::Release {
        tag_name: "v0.4.0".into(),
        body: Some(
            "What's new in 0.4.0\n\n\
             • Faster pull-request refresh and diff prefetch\n\
             • Verified in-app update downloads\n\
             • Clearer review readiness and keyboard focus\n\n\
             macOS 13 or newer. Azure CLI sign-in is required for Azure DevOps access."
                .into(),
        ),
        html_url: "https://github.com/trojanmartin/DevBridge/releases/tag/v0.4.0".into(),
        published_at: Some(ago(180)),
        assets: vec![updater::ReleaseAsset {
            name: "DevBridge-0.4.0-macos-arm64.zip".into(),
            browser_download_url:
                "https://github.com/trojanmartin/DevBridge/releases/download/v0.4.0/DevBridge-0.4.0-macos-arm64.zip"
                    .into(),
            size: 21_208_349,
        }],
    }
}

/// The startup update notification over the Dashboard.
pub fn update_prompt(s: &mut State) {
    dashboard(s);
    s.update.phase = UpdatePhase::Available;
    s.update.release = Some(update_release());
    s.update.last_checked = Some(ago(1));
    s.update.modal_open = true;
}

/// The one-time release notes shown on the first launch after installing a new version.
pub fn whats_new(s: &mut State) {
    dashboard(s);
    let version = env!("CARGO_PKG_VERSION");
    let mut release = update_release();
    release.tag_name = format!("v{version}");
    release.html_url = format!("https://github.com/trojanmartin/DevBridge/releases/tag/v{version}");
    release.body = Some(
        "- Faster pull-request refresh and diff prefetch\n\
         - Release notes now open once after installing a new version\n\
         - More reliable merge-conflict resolution against Azure DevOps"
            .into(),
    );
    s.whats_new.release = Some(release);
    s.whats_new.open = true;
}

/// The post-update release notes in the light theme.
pub fn whats_new_light(s: &mut State) {
    whats_new(s);
    s.theme = ThemeChoice::Light;
}

/// The same prompt after the download was verified and staged.
pub fn update_ready(s: &mut State) {
    update_prompt(s);
    s.update.phase = UpdatePhase::Ready;
    s.update.staged = Some(updater::StagedUpdate {
        target: updater::Target::MacOsArm64,
        staged_path: std::path::PathBuf::from("/private/tmp/DevBridge.app"),
        temp_dir: std::path::PathBuf::from("/private/tmp/devbridge-update-fixture"),
    });
}

pub fn settings_search(s: &mut State) {
    settings(s);
    s.settings_search = rune::TextEdit::new("release tracker");
}

pub fn settings_search_empty(s: &mut State) {
    settings(s);
    s.settings_search = rune::TextEdit::new("no such setting");
}

pub fn settings_links(s: &mut State) {
    settings(s);
    s.settings_category = SettingsCategory::Links;
    s.deep_links.status = Some(DeepLinkStatus {
        supported: true,
        brew: Some("/opt/homebrew/bin/brew".into()),
        finicky_app: Some("/Applications/Finicky.app".into()),
        config_path: Some("/Users/alex/.finicky.js".into()),
        config_state: ConfigState::Missing,
        default_browser: Some("com.microsoft.edgemac".into()),
        default_browser_name: "Microsoft Edge".into(),
        finicky_default: false,
        devbridge_bundle_id: Some("com.trojanmartin.devbridge.beta".into()),
        app_bundle: Some("/Applications/DevBridge Beta.app".into()),
        scheme_registered: true,
        browser_picker: Some(
            r"C:\Users\alex\AppData\Local\DevBridge\BrowserPicker\BrowserPicker.exe".into(),
        ),
        browser_picker_managed: true,
        browser_picker_configured: false,
        browser_picker_fallback: None,
        browser_picker_default: false,
    });
}

pub fn settings_links_confirm(s: &mut State) {
    settings_links(s);
    s.deep_links.confirm = true;
}

pub fn settings_links_enabled(s: &mut State) {
    settings_links(s);
    s.deep_links.enabled = true;
    s.deep_links.fallback_browser = Some("com.microsoft.edgemac".into());
    if let Some(status) = &mut s.deep_links.status {
        if cfg!(windows) {
            status.default_browser_name = "Browser Picker".into();
            status.browser_picker_default = true;
            status.browser_picker_configured = true;
            status.browser_picker_fallback = Some("Microsoft Edge".into());
        } else {
            status.config_state = ConfigState::Managed;
            status.default_browser = Some("se.johnste.finicky".into());
            status.default_browser_name = "Finicky".into();
            status.finicky_default = true;
        }
    }
}

fn diff_line(kind: DiffLineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
    DiffLine {
        kind,
        old_no: old,
        new_no: new,
        text: text.into(),
        intraline: Vec::new(),
    }
}

fn catalog_diff() -> FileDiff {
    let mut diff = FileDiff {
        path: "src/Catalog.Api/Program.cs".into(),
        old_path: None,
        change_type: "edit".into(),
        additions: 4,
        deletions: 2,
        old_line_count: 120,
        new_line_count: 120,
        lines: vec![
            diff_line(DiffLineKind::Hunk, None, None, "@@ -84,7 +84,9 @@"),
            diff_line(
                DiffLineKind::Context,
                Some(84),
                Some(84),
                "builder.Services.AddCatalogModules();",
            ),
            diff_line(
                DiffLineKind::Context,
                Some(85),
                Some(85),
                "builder.Services.AddCatalogMessaging();",
            ),
            diff_line(
                DiffLineKind::Removed,
                Some(86),
                None,
                "builder.Services.AddGastroLegacy();",
            ),
            diff_line(
                DiffLineKind::Removed,
                Some(87),
                None,
                "builder.Services.AddGastroApi();",
            ),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(86),
                "builder.Services.AddGastroModule();",
            ),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(87),
                "builder.Services.AddGastroConsumers();",
            ),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(88),
                "builder.Services.AddGastroHealthChecks();",
            ),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(89),
                "builder.Services.AddGastroOpenApi();",
            ),
            diff_line(
                DiffLineKind::Context,
                Some(88),
                Some(90),
                "builder.Services.AddOutbox();",
            ),
            diff_line(
                DiffLineKind::Context,
                Some(89),
                Some(91),
                "var app = builder.Build();",
            ),
            diff_line(DiffLineKind::Hunk, None, None, "@@ -112,3 +114,4 @@"),
            diff_line(
                DiffLineKind::Context,
                Some(112),
                Some(114),
                "app.MapCatalogEndpoints();",
            ),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(115),
                "app.MapGastroEndpoints();",
            ),
            diff_line(DiffLineKind::Context, Some(113), Some(116), "app.Run();"),
        ],
        ..FileDiff::default()
    };
    // The fixture goes through the same pairing the real builder applies, so screenshots and
    // render tests show the changed words inside the paired edit lines.
    crate::diff::apply_intraline_spans(&mut diff.lines);
    diff
}

fn gastro_module_diff() -> FileDiff {
    FileDiff {
        path: "src/Catalog.Modules/Gastro/GastroModule.cs".into(),
        change_type: "add".into(),
        additions: 9,
        deletions: 0,
        old_line_count: 0,
        new_line_count: 9,
        lines: vec![
            diff_line(DiffLineKind::Hunk, None, None, "@@ -0,0 +1,9 @@"),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(1),
                "namespace Catalog.Modules.Gastro;",
            ),
            diff_line(DiffLineKind::Added, None, Some(2), ""),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(3),
                "public static class GastroModule",
            ),
            diff_line(DiffLineKind::Added, None, Some(4), "{"),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(5),
                "    public static IServiceCollection AddGastroModule(this IServiceCollection services)",
            ),
            diff_line(DiffLineKind::Added, None, Some(6), "    {"),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(7),
                "        return services.AddGastroConsumers();",
            ),
            diff_line(DiffLineKind::Added, None, Some(8), "    }"),
            diff_line(DiffLineKind::Added, None, Some(9), "}"),
        ],
        ..FileDiff::default()
    }
}

fn line_position(line: u32) -> Option<PrLinePosition> {
    Some(PrLinePosition {
        line: Some(line),
        offset: Some(1),
    })
}

fn comment_author(name: &str) -> PrThreadAuthor {
    PrThreadAuthor {
        display_name: Some(name.into()),
        unique_name: Some(if name == "Alex Morgan" {
            "alex@contoso.com".into()
        } else {
            format!(
                "{}@contoso.com",
                name.to_ascii_lowercase().replace(' ', ".")
            )
        }),
    }
}

fn fixture_comment(id: i64, author: &str, content: &str, minutes: i64) -> PrThreadComment {
    PrThreadComment {
        id,
        parent_comment_id: Some(0),
        author: Some(comment_author(author)),
        content: Some(content.into()),
        published_date: Some(ago(minutes)),
        last_updated_date: Some(ago(minutes)),
        is_deleted: false,
    }
}

fn line_thread_context(path: &str, side: CommentSide, line: u32) -> PrThreadContext {
    let (left_start, left_end, right_start, right_end) = match side {
        CommentSide::Left => (line_position(line), line_position(line), None, None),
        CommentSide::Right => (None, None, line_position(line), line_position(line)),
    };
    PrThreadContext {
        file_path: Some(path.into()),
        left_file_start: left_start,
        left_file_end: left_end,
        right_file_start: right_start,
        right_file_end: right_end,
    }
}

fn fixture_thread(
    id: i64,
    status: &str,
    context: Option<PrThreadContext>,
    comments: Vec<PrThreadComment>,
) -> PrThread {
    PrThread {
        id,
        status: Some(status.into()),
        published_date: Some(ago(180)),
        last_updated_date: Some(ago(40)),
        is_deleted: false,
        comments,
        thread_context: context,
    }
}

fn diff_threads() -> ThreadIndex {
    ThreadIndex::from_threads(vec![
        fixture_thread(
            9_101,
            "active",
            Some(line_thread_context(
                "/src/Catalog.Api/Program.cs",
                CommentSide::Right,
                86,
            )),
            vec![
                fixture_comment(
                    91_011,
                    "Priya Raman",
                    "This replaces both legacy registrations; keep the health check here too.",
                    180,
                ),
                fixture_comment(
                    91_012,
                    "Alex Morgan",
                    "Good catch — the health check registration moved down.",
                    42,
                ),
            ],
        ),
        fixture_thread(
            9_102,
            "resolved",
            Some(line_thread_context(
                "/src/Catalog.Api/Program.cs",
                CommentSide::Right,
                87,
            )),
            vec![fixture_comment(
                91_021,
                "Sam Lee",
                "The module now owns consumer registration.",
                120,
            )],
        ),
        fixture_thread(
            9_103,
            "wontFix",
            Some(PrThreadContext {
                file_path: Some("/src/Catalog.Api/Program.cs".into()),
                ..PrThreadContext::default()
            }),
            vec![fixture_comment(
                91_031,
                "Alex Morgan",
                "Keep the legacy registration documented for one release.",
                600,
            )],
        ),
        fixture_thread(
            9_104,
            "active",
            Some(line_thread_context(
                "/src/Catalog.Api/Program.cs",
                CommentSide::Left,
                86,
            )),
            vec![fixture_comment(
                91_041,
                "Priya Raman",
                "This removed line is still referenced by the deployment steps.",
                240,
            )],
        ),
        fixture_thread(
            9_105,
            "active",
            Some(line_thread_context(
                "/src/Catalog.Modules/Gastro/GastroModule.cs",
                CommentSide::Right,
                3,
            )),
            vec![fixture_comment(
                91_051,
                "Sam Lee",
                "Please add XML docs for the public module entry point.",
                90,
            )],
        ),
        fixture_thread(
            9_106,
            "active",
            None,
            vec![fixture_comment(
                91_061,
                "Priya Raman",
                "Deployment steps are in a follow-up PR; this one stays focused.",
                300,
            )],
        ),
        fixture_thread(
            9_107,
            "active",
            None,
            vec![PrThreadComment {
                id: 91_071,
                parent_comment_id: Some(0),
                author: Some(PrThreadAuthor {
                    display_name: Some("Microsoft.VisualStudio.Services.TFS".into()),
                    unique_name: Some("Microsoft.VisualStudio.Services.TFS".into()),
                }),
                content: Some("Alex Morgan approved this pull request.".into()),
                published_date: Some(ago(30)),
                last_updated_date: Some(ago(30)),
                is_deleted: false,
            }],
        ),
    ])
}

fn fixture_pr_comments(pr: &PullRequest) -> PrComments {
    PrComments {
        key: pr.key(),
        pr: pr.clone(),
        threads: diff_threads(),
        loading: false,
        me_unique: Some("alex@contoso.com".into()),
        ..PrComments::default()
    }
}

fn viewed_fixture_files() -> std::collections::HashSet<String> {
    [
        "Catalog.AppHost/AppHost.cs",
        "src/Catalog.Modules/Gastro/GastroEndpoints.cs",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn diff_fixture_files() -> Vec<PrChange> {
    let mut files = vec![
        PrChange {
            path: "/Catalog.AppHost/AppHost.cs".into(),
            change_type: "edit".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/src/Catalog.Api/Program.cs".into(),
            change_type: "edit".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/src/Catalog.Modules/Gastro/GastroModule.cs".into(),
            change_type: "add".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/src/Catalog.Modules/Gastro/GastroEndpoints.cs".into(),
            change_type: "add".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/ocelot/ocelot.catalog.gastro.json".into(),
            change_type: "add".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/src/Catalog.Api/Deployment/Steps/GastroDeploymentSteps.cs".into(),
            change_type: "add".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/src/Catalog.Modules/Gastro/Catalog.Modules.Gastro.csproj".into(),
            change_type: "add".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/tests/Catalog.Modules.Gastro.Tests/GastroApiTests.cs".into(),
            change_type: "add".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/src/Catalog.Contracts/Gastro/GastroDtos.cs".into(),
            change_type: "add".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/ocelot/ocelot.catalog.json".into(),
            original_path: Some("/ocelot/ocelot.catalog.legacy.json".into()),
            change_type: "rename".into(),
            ..PrChange::default()
        },
        PrChange {
            path: "/src/Catalog.Modules/Gastro/Legacy/GastroLegacyClient.cs".into(),
            change_type: "delete".into(),
            original_path: Some("/src/Catalog.Modules/Gastro/Legacy/GastroLegacyClient.cs".into()),
            ..PrChange::default()
        },
        PrChange {
            path: "/docs/gastro-migration.md".into(),
            change_type: "add".into(),
            ..PrChange::default()
        },
    ];
    for index in 0..106 {
        files.push(PrChange {
            path: format!("/src/Catalog.Modules/Gastro/Generated/Handler{index:03}.cs"),
            change_type: if index % 19 == 0 { "add" } else { "edit" }.into(),
            ..PrChange::default()
        });
    }
    files
}

pub fn diff_viewer(s: &mut State) {
    pull_requests(s);
    let Some(pr) = catalog_pr() else {
        return;
    };
    let files = diff_fixture_files();
    let all_files = files.clone();
    let selected = "/src/Catalog.Api/Program.cs".to_string();
    let mut file_cache = std::collections::HashMap::new();
    file_cache.insert(selected.clone(), Arc::new(catalog_diff()));
    file_cache.insert(
        "/src/Catalog.Modules/Gastro/GastroModule.cs".into(),
        Arc::new(gastro_module_diff()),
    );
    let mut expanded_folders = std::collections::HashSet::new();
    expanded_folders.insert("/src".to_string());
    expanded_folders.insert("/src/Catalog.Api".to_string());
    let mut file_contents = std::collections::HashMap::new();
    file_contents.insert(
        FileSide::Source,
        Arc::new(FileContent::text(
            "using Catalog.Contracts;\n\nvar builder = WebApplication.CreateBuilder(args);\nvar app = builder.Build();\n\napp.MapGastroEndpoints();\napp.Run();\n",
        )),
    );
    file_contents.insert(
        FileSide::Base,
        Arc::new(FileContent::text(
            "using Catalog.Contracts;\n\nvar builder = WebApplication.CreateBuilder(args);\nvar app = builder.Build();\n\napp.Run();\n",
        )),
    );
    let latest_iteration = PrIteration {
        id: 7,
        source_commit: "213612f86b2919e08b3ea598b83ee16e321b6263".into(),
        target_commit: "66f708c2fa07dc97e48b770bd3e1c0fa870c3263".into(),
        common_commit: "a5ced4cb02e5c63410b27c3dbd92750820d951a6".into(),
        created: ago(180),
    };
    let iterations = vec![
        PrIteration {
            id: 5,
            source_commit: "70385a2a0b9a7f85a2b5cbb6b1b2a6d53b7c9f11".into(),
            target_commit: latest_iteration.target_commit.clone(),
            common_commit: latest_iteration.common_commit.clone(),
            created: ago(320),
        },
        PrIteration {
            id: 6,
            source_commit: "f4e95d1e6e24a2e75f0be83c99f1d7aeb5c9f102".into(),
            target_commit: latest_iteration.target_commit.clone(),
            common_commit: latest_iteration.common_commit.clone(),
            created: ago(240),
        },
        latest_iteration.clone(),
    ];
    s.diff_view = Some(DiffView {
        key: pr.key(),
        pr,
        iteration: Some(latest_iteration.clone()),
        files,
        iterations,
        all_iteration: Some(latest_iteration),
        all_files,
        loading_files: false,
        error: None,
        filter: rune::TextEdit::default(),
        expanded_folders,
        list_mode: DiffListMode::Changed,
        selected: Some(selected.clone()),
        file_loading: false,
        file_error: None,
        file: Some(Arc::new(catalog_diff())),
        file_cache,
        content_mode: DiffContentMode::Diff,
        file_side: FileSide::Source,
        file_contents,
        file_content_loading: None,
        file_content_error: None,
        source: None,
        threads: diff_threads(),
        threads_loading: false,
        threads_error: None,
        thread_busy: None,
        thread_error: None,
        comment_edit: None,
        me_unique: Some("alex@contoso.com".into()),
        selected_line: None,
        composer: None,
        viewed: viewed_fixture_files(),
        show_all_inline_threads: false,
        files_open: false,
        auto_advance: true,
        source_user_collapsed: std::collections::HashSet::new(),
        source_auto_expanded: 0,
        source_auto_stopped: false,
        pending_jump: None,
        ..DiffView::default()
    });
    s.pr_tab = crate::state::PrTab::Diff;
}

/// Diff viewer with a changed raster image selected, showing its decoded before/after sides.
/// Like [`repository_image`], the images are placed directly so rendering never fetches.
pub fn diff_viewer_image(s: &mut State) {
    diff_viewer(s);
    let base_bytes = fixture_image_bytes(FIXTURE_IMAGE_BASE_B64);
    let source_bytes = fixture_image_bytes(FIXTURE_IMAGE_SOURCE_B64);
    let base_image = s.load_image_bytes(base_bytes.clone());
    let source_image = s.load_image_bytes(source_bytes.clone());
    let path = "/assets/catalog-logo.png".to_string();
    let Some(view) = s.diff_view.as_mut() else {
        return;
    };
    let change = PrChange {
        path: path.clone(),
        change_type: "edit".into(),
        is_binary: Some(true),
        ..PrChange::default()
    };
    if !view.files.iter().any(|file| file.path == path) {
        view.files.push(change.clone());
        view.all_files.push(change);
    }
    view.selected = Some(path.clone());
    view.reveal_path(&path);
    view.selected_line = None;
    view.composer = None;
    view.find.reset();
    view.file = None;
    view.file_loading = false;
    view.file_error = None;
    view.content_mode = DiffContentMode::Diff;
    view.files_open = false;
    view.image_loading = false;
    view.image_error = None;
    view.image_request = view.image_request.wrapping_add(1);
    view.image = Some(DiffImagePreview {
        path: path.clone(),
        base: DiffImageSide {
            path: Some(path.clone()),
            state: base_image.map_or(DiffImageSideState::Missing, |image| {
                DiffImageSideState::Ready {
                    image,
                    bytes: base_bytes.len(),
                }
            }),
        },
        source: DiffImageSide {
            path: Some(path),
            state: source_image.map_or(DiffImageSideState::Missing, |image| {
                DiffImageSideState::Ready {
                    image,
                    bytes: source_bytes.len(),
                }
            }),
        },
    });
    s.sync_diff_image_viewer();
}

/// Compact diff layout with the changed-file drawer open, used for screenshots and the
/// master-detail regression at the minimum window size.
pub fn diff_viewer_files(s: &mut State) {
    diff_viewer(s);
    if let Some(view) = &mut s.diff_view {
        view.files_open = true;
    }
}

/// Every changed file marked viewed, so the next-unreviewed action is disabled and the header
/// shows the finished review state without any extra request.
pub fn diff_viewer_all_viewed(s: &mut State) {
    diff_viewer(s);
    s.mark_all_diff_viewed();
    if let Some(view) = &mut s.diff_view {
        view.files_open = true;
    }
}

/// The hide-viewed filter on with the selected file itself viewed. The detail stays open while
/// the tree omits viewed rows and shows the selected-hidden hint.
pub fn diff_viewer_hide_viewed(s: &mut State) {
    diff_viewer(s);
    if let Some(view) = &mut s.diff_view {
        if let Some(selected) = view.selected.clone() {
            view.set_viewed(&selected, true);
        }
        view.hide_viewed = true;
        view.files_open = true;
        view.tree_revision = view.tree_revision.wrapping_add(1);
    }
}

/// Whole-file mode with a small, fully loaded file whose first hunks are visible without
/// scrolling. Used for the changed-line screenshot and layout regression.
pub fn diff_viewer_file(s: &mut State) {
    diff_viewer(s);
    let Some(view) = &mut s.diff_view else {
        return;
    };
    let selected = "/src/Catalog.Api/Program.cs".to_string();
    let diff = FileDiff {
        path: "src/Catalog.Api/Program.cs".into(),
        change_type: "edit".into(),
        additions: 3,
        deletions: 1,
        old_line_count: 6,
        new_line_count: 8,
        lines: vec![
            diff_line(DiffLineKind::Hunk, None, None, "@@ -1,6 +1,8 @@"),
            diff_line(
                DiffLineKind::Context,
                Some(1),
                Some(1),
                "using Catalog.Contracts;",
            ),
            diff_line(
                DiffLineKind::Context,
                Some(2),
                Some(2),
                "var builder = WebApplication.CreateBuilder(args);",
            ),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(3),
                "builder.Services.AddCatalogModules();",
            ),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(4),
                "builder.Services.AddGastroModule();",
            ),
            diff_line(
                DiffLineKind::Context,
                Some(3),
                Some(5),
                "var app = builder.Build();",
            ),
            diff_line(
                DiffLineKind::Removed,
                Some(4),
                None,
                "app.MapLegacyEndpoints();",
            ),
            diff_line(
                DiffLineKind::Context,
                Some(5),
                Some(6),
                "app.MapCatalogEndpoints();",
            ),
            diff_line(
                DiffLineKind::Added,
                None,
                Some(7),
                "app.MapGastroEndpoints();",
            ),
            diff_line(DiffLineKind::Context, Some(6), Some(8), "app.Run();"),
        ],
        ..FileDiff::default()
    };
    view.content_mode = DiffContentMode::File;
    view.file_side = FileSide::Source;
    view.files_open = false;
    view.file_content_loading = None;
    view.file_content_error = None;
    view.file_contents.clear();
    view.file_contents.insert(
        FileSide::Source,
        Arc::new(FileContent::text(
            "using Catalog.Contracts;\n\
             var builder = WebApplication.CreateBuilder(args);\n\
             builder.Services.AddCatalogModules();\n\
             builder.Services.AddGastroModule();\n\
             var app = builder.Build();\n\
             app.MapCatalogEndpoints();\n\
             app.MapGastroEndpoints();\n\
             app.Run();\n",
        )),
    );
    view.file_contents.insert(
        FileSide::Base,
        Arc::new(FileContent::text(
            "using Catalog.Contracts;\n\
             var builder = WebApplication.CreateBuilder(args);\n\
             var app = builder.Build();\n\
             app.MapLegacyEndpoints();\n\
             app.MapCatalogEndpoints();\n\
             app.Run();\n",
        )),
    );
    view.file_cache.insert(selected, Arc::new(diff.clone()));
    view.file = Some(Arc::new(diff));
    view.threads = ThreadIndex::default();
    view.threads_loading = false;
    view.threads_error = None;
    view.composer = None;
    view.selected_line = None;
}

/// Side-by-side layout using the same loaded fixture diff.
pub fn diff_viewer_split(s: &mut State) {
    diff_viewer(s);
    if let Some(view) = &mut s.diff_view {
        view.diff_layout = DiffLayout::SideBySide;
    }
}

/// Commits tab with a deterministic read-only history.
pub fn pr_commits_tab(s: &mut State) {
    pr_detail(s);
    s.pr_tab = PrTab::Commits;
    let Some(pr) = catalog_pr() else {
        return;
    };
    s.pr_commits = Some(PrCommitsState {
        key: pr.key(),
        pr,
        commits: vec![
            PrCommit {
                id: "8c41f2a6d0e4b7c9a1f3e5d7c9b1a3f5e7d9c1b3".into(),
                message: "Expose catalog pagination in the public API".into(),
                author_name: "Marta Kovač".into(),
                author_email: "marta@contoso.com".into(),
                authored: ago(180),
            },
            PrCommit {
                id: "2b7e9d1c3a5f7e9b1d3c5a7f9e1b3d5c7a9f1e3b".into(),
                message: "Add cursor metadata to catalog responses".into(),
                author_name: "Marta Kovač".into(),
                author_email: "marta@contoso.com".into(),
                authored: ago(240),
            },
            PrCommit {
                id: "f1a3c5e7b9d1f3a5c7e9b1d3f5a7c9e1b3d5f7a9".into(),
                message: "Document continuationToken and migration notes".into(),
                author_name: "Alex Morgan".into(),
                author_email: "alex@contoso.com".into(),
                authored: ago(300),
            },
        ],
        loading: false,
        loaded: true,
        ..PrCommitsState::default()
    });
}

/// Updates tab with the latest iteration plus two earlier updates.
pub fn pr_updates_tab(s: &mut State) {
    pr_detail(s);
    s.pr_tab = PrTab::Updates;
    let Some(pr) = catalog_pr() else {
        return;
    };
    s.pr_updates = Some(PrUpdatesState {
        key: pr.key(),
        pr,
        iterations: vec![
            PrIteration {
                id: 5,
                source_commit: "18b2e4a6c8d0f2a4b6c8e0d2f4a6b8c0d2e4f6a8".into(),
                target_commit: "66f708c2fa07dc97e48b770bd3e1c0fa870c3263".into(),
                common_commit: "a5ced4cb02e5c63410b27c3dbd92750820d951a6".into(),
                created: ago(420),
            },
            PrIteration {
                id: 6,
                source_commit: "42d4f6a8b0c2e4d6f8a0b2c4d6e8f0a2b4c6d8e0".into(),
                target_commit: "66f708c2fa07dc97e48b770bd3e1c0fa870c3263".into(),
                common_commit: "a5ced4cb02e5c63410b27c3dbd92750820d951a6".into(),
                created: ago(300),
            },
            PrIteration {
                id: 7,
                source_commit: "213612f86b2919e08b3ea598b83ee16e321b6263".into(),
                target_commit: "66f708c2fa07dc97e48b770bd3e1c0fa870c3263".into(),
                common_commit: "a5ced4cb02e5c63410b27c3dbd92750820d951a6".into(),
                created: ago(180),
            },
        ],
        loading: false,
        loaded: true,
        ..PrUpdatesState::default()
    });
}

/// Conflict resolver workspace with a deterministic active PR in conflict state. The first
/// conflicted text file is selected and its three blobs are preloaded, so the scene renders two
/// region cards and a ready result editor with no worker threads.
pub fn pr_conflicts(s: &mut State) {
    pull_requests(s);
    let Some(mut pr) = catalog_pr() else {
        return;
    };
    pr.merge_status = "conflicts".into();
    let key = pr.key();
    for snapshot in s.snapshots.values_mut() {
        if let Some(row) = snapshot.prs_open.iter_mut().find(|row| row.key() == key) {
            *row = pr.clone();
        }
    }
    let base = "using Catalog.Contracts;\n\nvar builder = WebApplication.CreateBuilder(args);\nvar app = builder.Build();\napp.MapLegacyEndpoints();\napp.MapCatalogEndpoints();\napp.Run();\n";
    let target = "using Catalog.Contracts;\n\nvar builder = WebApplication.CreateBuilder(args);\nbuilder.Services.AddResponseCompression();\nvar app = builder.Build();\napp.MapTargetLegacyEndpoints();\napp.MapCatalogEndpoints();\napp.Run();\n";
    let source = "using Catalog.Contracts;\n\nvar builder = WebApplication.CreateBuilder(args);\nbuilder.Services.AddOutputCache();\nvar app = builder.Build();\napp.MapSourceLegacyEndpoints();\napp.MapCatalogEndpoints();\napp.Run();\n";
    let legacy = "namespace Catalog.Api;\n\npublic static class LegacyEndpoint\n{\n    public static void MapLegacy(this WebApplication app)\n    {\n        app.MapGet(\"/legacy/catalog\", () => Results.Ok(new { status = \"ok\" }));\n    }\n}\n";
    let raw = serde_json::json!([
        {
            "conflictId": 101,
            "conflictPath": "src/Catalog.Api/Program.cs",
            "conflictType": "editEdit",
            "resolutionStatus": "unresolved",
            "mergeBaseCommit": { "commitId": "a5ced4cb02e5c63410b27c3dbd92750820d951a6" },
            "mergeTargetCommit": { "commitId": "66f708c2fa07dc97e48b770bd3e1c0fa870c3263" },
            "mergeSourceCommit": { "commitId": "213612f86b2919e08b3ea598b83ee16e321b6263" },
            "baseBlob": { "objectId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": base.len() },
            "targetBlob": { "objectId": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "size": target.len() },
            "sourceBlob": { "objectId": "cccccccccccccccccccccccccccccccccccccccc", "size": source.len() },
            "customServerField": "kept-on-round-trip"
        },
        {
            "conflictId": 102,
            "conflictPath": "/src/Catalog.Api/LegacyEndpoint.cs",
            "conflictType": "editDelete",
            "resolutionStatus": "unresolved",
            "baseBlob": { "objectId": "dddddddddddddddddddddddddddddddddddddddd", "size": legacy.len() },
            "targetBlob": { "objectId": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee", "size": legacy.len() }
        },
        {
            "conflictId": 103,
            "conflictPath": "assets/catalog-logo.png",
            "conflictType": "renameRename",
            "resolutionStatus": "resolved",
            "resolution": {
                "mergeType": "takeTargetContent",
                "userMergedBlob": null,
                "userMergedContent": null,
                "author": { "id": "user-alex" }
            },
            "resolvedBy": { "displayName": "Alex Morgan" },
            "resolvedDate": ago(45),
            "baseBlob": { "objectId": "f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0", "size": 2048 },
            "targetBlob": { "objectId": "f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1", "size": 4096 },
            "sourceBlob": { "objectId": "f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2", "size": 8192 }
        }
    ]);
    let conflicts = conflicts::parse_conflicts(&raw);
    let mut blobs = std::collections::HashMap::new();
    let mut ready_text = |id: &str, text: &str| {
        blobs.insert(
            id.to_string(),
            ConflictBlobState::Ready(ConflictBlob::Text(text.to_string())),
        );
    };
    ready_text("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", base);
    ready_text("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", target);
    ready_text("cccccccccccccccccccccccccccccccccccccccc", source);
    ready_text("dddddddddddddddddddddddddddddddddddddddd", legacy);
    ready_text("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee", legacy);
    for id in [
        "f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0",
        "f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1f1",
        "f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2f2",
    ] {
        blobs.insert(
            id.to_string(),
            ConflictBlobState::Ready(ConflictBlob::Binary {
                note: "Binary file. Choose the target or source side.".into(),
            }),
        );
    }
    s.pr_tab = PrTab::Conflicts;
    s.pr_conflicts = Some(PrConflictsState {
        key,
        pr,
        conflicts,
        loading: false,
        loaded: true,
        error: None,
        request: 0,
        selected: Some(101),
        show_detail: true,
        blobs,
        blob_requests: std::collections::HashMap::new(),
        draft: None,
        saving: None,
        apply_error: None,
        notice: None,
    });
    s.recompute_selected_conflict_draft();
    let _ = ConflictDraft::default();
}

/// Light-theme variant of the conflict resolver scene for screenshots and regression checks.
pub fn pr_conflicts_light(s: &mut State) {
    pr_conflicts(s);
    s.theme = ThemeChoice::Light;
}

/// Conflict workspace with every rename/add pick-one type plus a directory/file conflict that
/// stays external. All blobs are preloaded so rendering never starts a read.
pub fn pr_conflicts_rename(s: &mut State) {
    pr_conflicts(s);
    let target_text = "namespace Catalog.Api;\n\npublic static class TargetCatalog {}\n";
    let source_text = "namespace Catalog.Api;\n\npublic static class SourceCatalog {}\n";
    let raw = serde_json::json!([
        {
            "conflictId": 201,
            "conflictPath": "src/Catalog.Api/AddRename.cs",
            "conflictType": "addRename",
            "resolutionStatus": "unresolved",
            "targetBlob": { "objectId": "1010101010101010101010101010101010101010", "size": target_text.len() },
            "sourceBlob": { "objectId": "2020202020202020202020202020202020202020", "size": source_text.len() }
        },
        {
            "conflictId": 202,
            "conflictPath": "src/Catalog.Api/Rename1to2.cs",
            "conflictType": "rename1to2",
            "resolutionStatus": "unresolved",
            "targetBlob": { "objectId": "3030303030303030303030303030303030303030", "size": target_text.len() },
            "sourceBlob": { "objectId": "4040404040404040404040404040404040404040", "size": source_text.len() }
        },
        {
            "conflictId": 203,
            "conflictPath": "src/Catalog.Api/Rename2to1.cs",
            "conflictType": "rename2to1",
            "resolutionStatus": "unresolved",
            "targetBlob": { "objectId": "5050505050505050505050505050505050505050", "size": target_text.len() },
            "sourceBlob": { "objectId": "6060606060606060606060606060606060606060", "size": source_text.len() }
        },
        {
            "conflictId": 204,
            "conflictPath": "src/Catalog.Api/RenameAdd.cs",
            "conflictType": "renameAdd",
            "resolutionStatus": "unresolved",
            "targetBlob": { "objectId": "7070707070707070707070707070707070707070", "size": target_text.len() },
            "sourceBlob": { "objectId": "8080808080808080808080808080808080808080", "size": source_text.len() }
        },
        {
            "conflictId": 205,
            "conflictPath": "src/Catalog.Api/Generated",
            "conflictType": "directoryFile",
            "resolutionStatus": "unresolved"
        }
    ]);
    let conflicts = conflicts::parse_conflicts(&raw);
    let mut blobs = std::collections::HashMap::new();
    for (text_index, ids) in [
        (
            target_text,
            [
                "1010101010101010101010101010101010101010",
                "3030303030303030303030303030303030303030",
                "5050505050505050505050505050505050505050",
                "7070707070707070707070707070707070707070",
            ],
        ),
        (
            source_text,
            [
                "2020202020202020202020202020202020202020",
                "4040404040404040404040404040404040404040",
                "6060606060606060606060606060606060606060",
                "8080808080808080808080808080808080808080",
            ],
        ),
    ] {
        for id in ids {
            blobs.insert(
                id.to_string(),
                ConflictBlobState::Ready(ConflictBlob::Text(text_index.to_string())),
            );
        }
    }
    if let Some(state) = s.pr_conflicts.as_mut() {
        state.conflicts = conflicts;
        state.blobs = blobs;
        state.blob_requests.clear();
        state.selected = Some(201);
        state.show_detail = true;
        state.draft = None;
        state.saving = None;
        state.apply_error = None;
        state.notice = None;
    }
    s.recompute_selected_conflict_draft();
}

/// Light-theme variant of the rename/add conflict pick-one scene.
pub fn pr_conflicts_rename_light(s: &mut State) {
    pr_conflicts_rename(s);
    s.theme = ThemeChoice::Light;
}

/// PR detail with the Review details sheet open on the bounded image gallery: one decoded image,
/// a loading placeholder, an external image link and a failed attachment. The images are placed
/// directly so rendering never fetches.
pub fn pr_images(s: &mut State) {
    pr_detail(s);
    let Some(mut pr) = catalog_pr() else {
        return;
    };
    let base = format!(
        "https://dev.azure.com/contoso/proj-platform/_apis/git/repositories/Catalog/pullRequests/{}/attachments",
        pr.id
    );
    let ready_url = format!("{base}/catalog-list.png");
    let loading_url = format!("{base}/retry-state.png");
    let error_url = format!("{base}/wireframe.png");
    pr.description = format!(
        "Expose catalog pagination through the public API.\n\n![Catalog list]({ready_url})\n\n![Retry state]({loading_url})\n\n![External diagram](https://example.test/catalog-diagram.png)"
    );
    let key = pr.key();
    for snapshot in s.snapshots.values_mut() {
        if let Some(row) = snapshot.prs_open.iter_mut().find(|row| row.key() == key) {
            *row = pr.clone();
        }
    }
    let mut comments = fixture_pr_comments(&pr);
    let mut threads: Vec<PrThread> = comments.threads.threads().cloned().collect();
    if let Some(thread) = threads.iter_mut().find(|thread| thread.id == 9_106)
        && let Some(comment) = thread.comments.first_mut()
    {
        comment.content = Some(format!(
            "Deployment steps are in a follow-up PR; this one stays focused.\n\n![Wireframe]({error_url})"
        ));
    }
    comments.threads = ThreadIndex::from_threads(threads);
    s.pr_comments = Some(comments);
    let bytes = fixture_image_bytes(FIXTURE_IMAGE_BASE_B64);
    let ready = s.load_image_bytes(bytes.clone());
    if let Some(image) = ready {
        s.pr_inline_images.insert(
            ready_url,
            PrInlineImageState::Ready {
                image,
                bytes: bytes.len(),
            },
        );
    }
    s.pr_inline_images
        .insert(loading_url, PrInlineImageState::Loading { request: 1 });
    s.pr_inline_images.insert(
        error_url,
        PrInlineImageState::Error("The attachment is no longer available.".into()),
    );
    s.mark_pr_inline_images_for(&key);
    s.pr_description_open = true;
    s.pr_tab = PrTab::Overview;
    s.screen = Screen::Repositories;
    s.repo_mode = RepoMode::PullRequests;
    s.pr_review_sheet = Some(key);
}

/// Light-theme variant of the PR inline image preview scene.
pub fn pr_images_light(s: &mut State) {
    pr_images(s);
    s.theme = ThemeChoice::Light;
}

pub fn diff_viewer_comments(s: &mut State) {
    diff_viewer(s);
    if let Some(view) = &mut s.diff_view {
        view.selected_line = Some(crate::state::DiffLineSelection {
            side: CommentSide::Right,
            line: 86,
        });
        view.composer = Some(CommentComposer {
            target: crate::comments::ThreadTarget::Line {
                path: "src/Catalog.Api/Program.cs".into(),
                side: CommentSide::Right,
                line: 86,
                end_line: 86,
            },
            reply: Some(crate::state::ThreadReply {
                thread_id: 9_101,
                parent_comment_id: 91_012,
                parent_author: Some("Alex Morgan".into()),
                parent_body: Some("Good catch — the health check registration moved down.".into()),
            }),
            text: rune::TextEdit::new(
                "Thanks — I will keep the health check with the new registration.",
            ),
            posting: false,
            error: None,
            mention: crate::state::MentionState::default(),
        });
    }
}

pub fn diff_viewer_comments_light(s: &mut State) {
    diff_viewer_comments(s);
    s.theme = ThemeChoice::Light;
}

pub fn diff_viewer_light(s: &mut State) {
    diff_viewer(s);
    s.theme = ThemeChoice::Light;
}

/// A repository-scoped PR detail in the light theme. Used for UX screenshots and detail-layout
/// regression tests.
pub fn pr_detail_light(s: &mut State) {
    pr_detail(s);
    s.theme = ThemeChoice::Light;
}

pub fn pr_detail_queue_collapsed(s: &mut State) {
    pr_detail(s);
    s.repo_pr_list_collapsed = true;
}

/// PR detail with the explicit complete/merge confirmation open.
pub fn pr_merge(s: &mut State) {
    pr_detail(s);
    if let Some(detail) = s.pr_detail.as_mut() {
        for policy in &mut detail.policies {
            policy.status = "approved".into();
        }
    }
    if let Some(pr) = catalog_pr() {
        s.merge_form = Some(MergeForm {
            pr,
            strategy: MergeStrategy::Squash,
            delete_source_branch: false,
            bypass_policy: false,
            bypass_reason: rune::TextEdit::default(),
            jira_followup: crate::state::JiraFollowupDraft::default(),
            pending_jira_followup: None,
            request: 0,
            busy: false,
            error: None,
        });
    }
}

/// Auto-complete confirmation with linked Jira issues (a Story and a Bug) and their optional
/// transition/worklog choices selected, used for deterministic modal screenshots and tests.
pub fn pr_jira_followup(s: &mut State) {
    pr_detail(s);
    if let Some(pr) = catalog_pr() {
        s.jira_links
            .insert(pr.key(), vec!["PROJ-41851".into(), "PROJ-41053".into()]);
        s.open_pr_auto_complete(&pr);
        if let Some(action) = s.pr_action.as_mut() {
            action.jira_followup.transition.insert("PROJ-41851".into());
            action.jira_followup.transition.insert("PROJ-41053".into());
            action.jira_followup.log_work.insert("PROJ-41851".into());
            action.jira_followup.time_spent = rune::TextEdit::new("1h 30m");
            action.jira_followup.comment =
                rune::TextEdit::new("Catalog pagination cache warmup and tests");
        }
    }
}

pub fn pr_jira_followup_light(s: &mut State) {
    pr_jira_followup(s);
    s.theme = ThemeChoice::Light;
}

/// Auto-complete confirmation with linked Story, Bug, Epic and custom issue types. The Story
/// overrides its default Done target to Fixed, the Epic keeps the Done default, and the shared
/// pull-request comment opt-in is enabled.
fn seed_review_jira_issue_types(s: &mut State) {
    let mut epic = s.jira_issues.get("PROJ-41053").cloned().unwrap_or_default();
    epic.key = "PROJ-40000".into();
    epic.summary = "Catalog API foundations".into();
    epic.issue_type = "Epic".into();
    epic.status = "In Progress".into();
    let mut custom = epic.clone();
    custom.key = "PROJ-42100".into();
    custom.summary = "Catalog latency spike".into();
    custom.issue_type = "Spike".into();
    s.jira_issues.insert("PROJ-40000".into(), epic);
    s.jira_issues.insert("PROJ-42100".into(), custom);
}

pub fn pr_jira_followup_targets(s: &mut State) {
    pr_jira_followup(s);
    seed_review_jira_issue_types(s);
    if let Some(pr) = catalog_pr() {
        s.jira_links.insert(
            pr.key(),
            vec![
                "PROJ-41851".into(),
                "PROJ-41053".into(),
                "PROJ-40000".into(),
                "PROJ-42100".into(),
            ],
        );
        s.open_pr_auto_complete(&pr);
        if let Some(action) = s.pr_action.as_mut() {
            action.jira_followup.transition.clear();
            action.jira_followup.targets.clear();
            for key in ["PROJ-41851", "PROJ-41053", "PROJ-40000", "PROJ-42100"] {
                action.jira_followup.transition.insert(key.into());
            }
            action
                .jira_followup
                .targets
                .insert("PROJ-41851".into(), crate::jira::JiraFollowupTarget::Fixed);
            action.jira_followup.pr_comment = true;
        }
    }
}

pub fn pr_jira_followup_targets_light(s: &mut State) {
    pr_jira_followup_targets(s);
    s.theme = ThemeChoice::Light;
}

/// PR detail with the Review details sheet open on the Jira follow-up targets for linked Story,
/// Bug, Epic, Spike and already-Done issues.
pub fn pr_review_jira(s: &mut State) {
    pr_detail(s);
    seed_review_jira_issue_types(s);
    if let Some(pr) = catalog_pr() {
        s.jira_links.insert(
            pr.key(),
            vec![
                "PROJ-41851".into(),
                "PROJ-41053".into(),
                "PROJ-40000".into(),
                "PROJ-42100".into(),
                "PROJ-40522".into(),
            ],
        );
        s.pr_review_sheet = Some(pr.key());
    }
}

pub fn pr_review_jira_light(s: &mut State) {
    pr_review_jira(s);
    s.theme = ThemeChoice::Light;
}

/// Linked Jira issues with the inline search collapsed, so the issue list is the card's focus.
pub fn jira_linked(s: &mut State) {
    jira_prs(s);
    s.close_jira_link_search();
}

/// The inline Jira link search with representative results inside the linked-issues card.
pub fn jira_link(s: &mut State) {
    jira_prs(s);
    if let Some(pr) = catalog_pr() {
        let results = ["PROJ-41851", "PROJ-41053"]
            .into_iter()
            .filter_map(|key| s.jira_issues.get(key).cloned())
            .collect();
        s.jira_detail_open = true;
        s.jira_link.pr_key = pr.key();
        s.jira_link.query = rune::TextEdit::new("catalog");
        s.jira_link.results = results;
    }
}

/// The inline Jira link search with the raised twenty-five result bound and enough rows to
/// exercise the scrollable results list.
pub fn jira_link_many(s: &mut State) {
    jira_prs(s);
    if let Some(pr) = catalog_pr() {
        let base = s.jira_issues.get("PROJ-41053").cloned().unwrap_or_default();
        s.jira_detail_open = true;
        s.jira_link.pr_key = pr.key();
        s.jira_link.query = rune::TextEdit::new("catalog");
        s.jira_link.loading = false;
        s.jira_link.error = None;
        s.jira_link.results = (1..=28)
            .map(|index| {
                let mut issue = base.clone();
                issue.key = format!("PROJ-{}", 41000 + index);
                issue.summary = format!("Catalog search result {index}");
                issue.web_url = format!("https://contoso.atlassian.net/browse/{}", issue.key);
                issue
            })
            .collect();
    }
}

/// The inline new-issue form filled in with a representative Story.
pub fn jira_create(s: &mut State) {
    jira_prs(s);
    s.jira_detail_open = true;
    s.cache_jira_project_metadata(
        "PROJ",
        JiraProjectMetadata {
            components: vec!["Platform".into(), "Checkout".into(), "Catalog API".into()],
            fix_versions: vec!["1.4.59".into(), "1.5.0".into(), "1.5.1".into()],
            epics: vec![
                JiraIssue {
                    key: "PROJ-40000".into(),
                    summary: "Catalog API foundations".into(),
                    status: "In Progress".into(),
                    status_category_key: "indeterminate".into(),
                    status_category_name: "In Progress".into(),
                    issue_type: "Epic".into(),
                    assignee: Some("Marta Kovač".into()),
                    priority: Some("High".into()),
                    updated: ago(240),
                    web_url: "https://contoso.atlassian.net/browse/PROJ-40000".into(),
                    ..JiraIssue::default()
                },
                JiraIssue {
                    key: "PROJ-40001".into(),
                    summary: "Storefront performance".into(),
                    status: "To Do".into(),
                    status_category_key: "new".into(),
                    status_category_name: "To Do".into(),
                    issue_type: "Epic".into(),
                    assignee: Some("Jonas Berg".into()),
                    updated: ago(480),
                    web_url: "https://contoso.atlassian.net/browse/PROJ-40001".into(),
                    ..JiraIssue::default()
                },
            ],
        },
    );
    s.open_jira_create_form();
    if let Some(form) = s.jira_create.as_mut() {
        form.project = "PROJ".into();
        form.matched_project = Some("PROJ".into());
        form.summary = rune::TextEdit::new("Catalog pagination cache warmup");
        form.description = rune::TextEdit::new(
            "Warm the catalog page cache after a deploy so the first pagination request is fast.",
        );
        form.selected_component = Some("Platform".into());
        form.selected_fix_version = Some("1.4.59".into());
    }
    s.jira_user = Some(crate::jira::JiraUser {
        account_id: "5b10ac8d82e05b22cc7d4ef5".into(),
        display_name: "Alex Morgan".into(),
        email: "alex@contoso.com".into(),
        name: "alex".into(),
    });
}

/// The opened PR with the ADO-style action menu visible.
pub fn pr_actions_menu(s: &mut State) {
    pr_detail(s);
    if let Some(pr) = catalog_pr() {
        s.pr_action_menu = Some(pr);
    }
}

/// PR detail with the explicit Change target branch dialog open over the cached branches.
pub fn pr_change_target(s: &mut State) {
    pr_detail(s);
    if let Some(pr) = catalog_pr() {
        s.open_pr_change_target(&pr);
    }
}

pub fn pr_change_target_light(s: &mut State) {
    pr_change_target(s);
    s.theme = ThemeChoice::Light;
}

/// PR detail where Azure DevOps marks the signed-in user's approval as needing reapproval.
pub fn pr_reapprove(s: &mut State) {
    pr_detail(s);
    if let Some(me) = s.env.user.clone() {
        for snapshot in s.snapshots.values_mut() {
            for pr in snapshot.prs_open.iter_mut() {
                for reviewer in &mut pr.reviewers {
                    if reviewer.unique_name.eq_ignore_ascii_case(&me.unique_name) {
                        reviewer.vote = 10;
                        reviewer.is_reapprove = true;
                    }
                }
            }
        }
    }
}

pub fn pr_reapprove_light(s: &mut State) {
    pr_reapprove(s);
    s.theme = ThemeChoice::Light;
}

pub fn pr_detail(s: &mut State) {
    jira_prs(s);
    s.screen = Screen::Repositories;
    if let Some(repo) = repos().into_iter().find(|repo| repo.name == "Catalog") {
        s.selected_repo = Some(repo.key());
        install_repo_readme(s, &repo);
    }
    s.repo_mode = RepoMode::PullRequests;
    if let Some(pr) = catalog_pr() {
        s.diff_stats.insert(
            pr.key(),
            DiffStats {
                files: 118,
                viewed: 2,
                threads: 5,
            },
        );
    }
}

/// PR detail with the Review details sheet open on a resolved reviewer group (including the
/// signed-in user), a second group still loading its members, and an individual approved
/// reviewer. The Reviewers card keeps its concise group summaries behind the sheet.
/// The active PR overview with the checks & review blocker summary showing a failed blocking
/// check, its run/re-run actions and the waiting required reviewer.
pub fn pr_blockers(s: &mut State) {
    pr_detail(s);
    s.pr_tab = PrTab::Overview;
    s.pr_description_open = true;
}

/// The active PR overview with every reported check and reviewer approval green, showing the
/// healthy readiness summary.
pub fn pr_blockers_healthy(s: &mut State) {
    pr_detail(s);
    s.pr_tab = PrTab::Overview;
    if let Some(detail) = s.pr_detail.as_mut() {
        for policy in &mut detail.policies {
            policy.status = "approved".into();
        }
    }
    for snapshot in s.snapshots.values_mut() {
        for pr in snapshot.prs_open.iter_mut() {
            if pr.id == 31_915 {
                for reviewer in &mut pr.reviewers {
                    reviewer.vote = 10;
                    reviewer.is_reapprove = false;
                }
            }
        }
    }
    s.pr_tab = PrTab::Overview;
}

pub fn pr_detail_reviewer_groups(s: &mut State) {
    pr_detail(s);
    s.group_members.insert(
        group_members_key(CONTOSO, "group-platform"),
        ReviewerGroupEntry {
            loading: false,
            loaded: true,
            members: vec![
                GroupMember {
                    id: "user-alex".into(),
                    display_name: "Alex Morgan".into(),
                    unique_name: "alex@contoso.com".into(),
                    mail: "alex@contoso.com".into(),
                },
                GroupMember {
                    id: "user-marta".into(),
                    display_name: "Marta Kovač".into(),
                    unique_name: "marta.kovac@contoso.com".into(),
                    mail: "marta.kovac@contoso.com".into(),
                },
                GroupMember {
                    id: "user-priya".into(),
                    display_name: "Priya Nair".into(),
                    unique_name: "priya.nair@fabrikam.com".into(),
                    mail: "priya.nair@fabrikam.com".into(),
                },
                GroupMember {
                    id: "user-sam".into(),
                    display_name: "Sam Okafor".into(),
                    unique_name: "sam.okafor@fabrikam.com".into(),
                    mail: "sam.okafor@fabrikam.com".into(),
                },
            ],
            error: None,
            retry_at: None,
        },
    );
    s.group_members.insert(
        group_members_key(CONTOSO, "group-security"),
        ReviewerGroupEntry {
            loading: true,
            loaded: false,
            members: Vec::new(),
            error: None,
            retry_at: None,
        },
    );
    for snapshot in s.snapshots.values_mut() {
        for pr in snapshot
            .prs_open
            .iter_mut()
            .chain(snapshot.prs_merged.iter_mut())
        {
            if pr.id == 31915 {
                pr.reviewers = vec![
                    Reviewer {
                        id: "group-platform".into(),
                        name: "Platform Reviewers".into(),
                        unique_name: "platform-reviewers@contoso.com".into(),
                        vote: 0,
                        required: true,
                        descriptor: "aadgp.platform".into(),
                        is_container: true,
                        ..Reviewer::default()
                    },
                    Reviewer {
                        id: "group-security".into(),
                        name: "Security Reviewers".into(),
                        unique_name: "security-reviewers@contoso.com".into(),
                        vote: 0,
                        required: false,
                        descriptor: "aadgp.security".into(),
                        is_container: true,
                        ..Reviewer::default()
                    },
                    reviewer("Marta Kovač", "marta.kovac@contoso.com", 10, false),
                ];
            }
        }
    }
    s.pr_review_sheet = catalog_pr().map(|pr| pr.key());
}

pub fn jira_prs(s: &mut State) {
    pull_requests(s);
    s.jira.enabled = true;
    s.jira_link.open = true;
    s.jira_token = Some("fixture-token".into());
    s.jira.base_url = rune::TextEdit::new("https://contoso.atlassian.net");
    s.jira.email = rune::TextEdit::new("alex@contoso.com");
    s.jira.projects = rune::TextEdit::new("PROJ");
    for (key, summary, status, category, kind) in [
        (
            "PROJ-41851",
            "Catalog pagination API",
            "In Progress",
            "indeterminate",
            "Story",
        ),
        (
            "PROJ-41053",
            "Gateway timeout retries",
            "Ready for QA",
            "indeterminate",
            "Bug",
        ),
        (
            "PROJ-42007",
            "Offline sync queue",
            "In Review",
            "indeterminate",
            "Story",
        ),
        ("PROJ-40522", "SKU search filters", "Done", "done", "Story"),
    ] {
        s.jira_issues.insert(
            key.into(),
            JiraIssue {
                key: key.into(),
                summary: summary.into(),
                status: status.into(),
                status_category_key: category.into(),
                status_category_name: category.into(),
                issue_type: kind.into(),
                assignee: Some("Alex Morgan".into()),
                priority: Some(if key == "PROJ-41851" { "High" } else { "Medium" }.into()),
                description: if key == "PROJ-41851" {
                    "Expose catalog pagination through the public API with cursor metadata so storefront clients can page through large catalogs without re-fetching the first page.\n\nAcceptance criteria:\n- Cursor-based paging for /catalog/items\n- Stable ordering by catalog item id\n- OpenAPI and migration notes updated".into()
                } else {
                    format!(
                        "As a catalog operator I want {summary} so that storefront data stays consistent.\n\nAcceptance criteria: API, UI and tests are updated."
                    )
                },
                fix_versions: if key == "PROJ-41851" {
                    vec!["1.4.59".into(), "1.5.0".into()]
                } else {
                    vec!["1.4.59".into()]
                },
                components: if key == "PROJ-41851" {
                    vec!["Platform".into(), "Catalog API".into()]
                } else {
                    vec!["Platform".into()]
                },
                epic: (key == "PROJ-41851").then(|| "PROJ-40000".into()),
                updated: ago(120),
                web_url: format!("https://contoso.atlassian.net/browse/{key}"),
            },
        );
    }
}

pub fn shortcuts(s: &mut State) {
    install(s);
    s.screen = Screen::Dashboard;
    s.shortcuts_open = true;
}

/// The command palette open on a realistic query, so the cached groups all contribute.
pub fn palette(s: &mut State) {
    install(s);
    s.screen = Screen::Dashboard;
    if let Some(repo) = repos().into_iter().find(|repo| repo.name == "Catalog") {
        s.selected_repo = Some(repo.key());
    }
    s.open_palette();
    s.palette = rune::TextEdit::new("catalog");
}

pub fn palette_light(s: &mut State) {
    palette(s);
    s.theme = ThemeChoice::Light;
}

/// An empty palette showing every command and a taste of each cached group.
pub fn palette_empty(s: &mut State) {
    install(s);
    s.screen = Screen::Dashboard;
    s.open_palette();
}

/// The Attention popover open over the Dashboard with unread pull requests, a failed check,
/// failing runs and a cached pending approval. Everything is derived from loaded fixture state.
pub fn attention(s: &mut State) {
    pull_requests_inbox(s);
    // Mirror the unread inbox fixture: three never-opened PRs are New, two changed after seen.
    let new_ids = [31931, 812, 1207];
    let seen: Vec<PullRequest> = s
        .snapshots
        .values()
        .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
        .filter(|pr| !new_ids.contains(&pr.id))
        .cloned()
        .collect();
    for pr in seen {
        s.mark_pr_seen(&pr);
    }
    for snapshot in s.snapshots.values_mut() {
        for pr in snapshot
            .prs_open
            .iter_mut()
            .chain(snapshot.prs_merged.iter_mut())
        {
            match pr.id {
                31915 => {
                    pr.updated = ago(3);
                    if let Some(reviewer) = pr
                        .reviewers
                        .iter_mut()
                        .find(|reviewer| reviewer.unique_name == "alex@contoso.com")
                    {
                        reviewer.vote = 10;
                    }
                }
                31944 => {
                    pr.updated = ago(18);
                    if let Some(reviewer) = pr
                        .reviewers
                        .iter_mut()
                        .find(|reviewer| reviewer.unique_name == "alex@contoso.com")
                    {
                        reviewer.vote = 10;
                    }
                }
                _ => {}
            }
        }
    }
    // One cached run detail carries a pending approval so the popover shows that group too.
    let detail = evidence_run_detail();
    let key = detail.run.key();
    s.pipeline_preview = Some(RunPreview {
        key,
        detail: Some(detail),
        loading: false,
        ..RunPreview::default()
    });
    s.screen = Screen::Dashboard;
    s.attention_open = true;
}

/// The Attention popover when every actionable group is clear: no unread PRs, no failed checks,
/// no failing runs and no pending approvals.
pub fn attention_clear(s: &mut State) {
    install(s);
    let rows: Vec<PullRequest> = s
        .snapshots
        .values()
        .flat_map(|snapshot| snapshot.prs_open.iter().chain(snapshot.prs_merged.iter()))
        .cloned()
        .collect();
    for pr in rows {
        s.mark_pr_seen(&pr);
    }
    s.pr_checks.clear();
    for snapshot in s.snapshots.values_mut() {
        for run in &mut snapshot.runs {
            if run.failed() {
                run.result = "succeeded".into();
            }
        }
    }
    s.run_view = None;
    s.pipeline_preview = None;
    s.screen = Screen::Dashboard;
    s.attention_open = true;
}

/// Fresh status chip: a successful recent sync.
pub fn status_fresh(s: &mut State) {
    install(s);
    s.screen = Screen::Dashboard;
    s.sync.last_synced = Some(ago(6));
    s.sync.error = None;
    s.sync.in_flight = 0;
}

/// Background sync in progress with the previous successful sync still visible.
pub fn status_syncing(s: &mut State) {
    install(s);
    s.screen = Screen::Dashboard;
    s.sync.last_synced = Some(ago(12));
    s.sync.error = None;
    s.sync.in_flight = 2;
}

/// Offline status with cached data: the topbar chip, banner and freshness tooltip all agree.
pub fn status_offline(s: &mut State) {
    error(s);
}

/// The Azure DevOps link form, pre-filled with a cached pull request URL.
pub fn ado_link(s: &mut State) {
    pull_requests(s);
    close_pr_fixture(s);
    s.link_form = AdoLinkForm {
        open: true,
        url: rune::TextEdit::new(
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
        ),
        ..AdoLinkForm::default()
    };
}

/// The link form reporting a workspace error.
pub fn ado_link_error(s: &mut State) {
    ado_link(s);
    s.link_form.error = Some(
        "Repository Catalog is not synced. Select it in Workspace to open this pull request."
            .into(),
    );
}

/// The link form while a direct fetch is in flight.
pub fn ado_link_loading(s: &mut State) {
    ado_link(s);
    s.link_form.busy = true;
    s.link_form.pending = Some(crate::ado_link::AdoPrLink {
        org_name: "contoso".into(),
        org_url: CONTOSO.into(),
        project: "Platform".into(),
        repository: "Catalog".into(),
        id: 31999,
        web_url: "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31999".into(),
    });
}

/// The link form in the light theme.
pub fn ado_link_light(s: &mut State) {
    ado_link(s);
    s.theme = ThemeChoice::Light;
}

pub fn loading(s: &mut State) {
    install(s);
    s.snapshots.clear();
    s.releases.loading = true;
    s.sync.in_flight = 3;
    s.sync.last_synced = None;
    s.screen = Screen::Dashboard;
}

/// Compact density on the global pull-request inbox, rendered at both review sizes.
pub fn compact_inbox(s: &mut State) {
    pull_requests_inbox(s);
    s.density = Density::Compact;
}

/// Compact density on the Dashboard so rows, skeletons and cards share one rhythm.
pub fn compact_dashboard(s: &mut State) {
    dashboard(s);
    s.density = Density::Compact;
}

/// Settings → General with compact density selected, so the density control is visible in the
/// Appearance card alongside the chosen compact lists.
pub fn compact_settings(s: &mut State) {
    settings(s);
    s.density = Density::Compact;
}

/// The global inbox while its first page is in flight: predictable list skeleton rows.
pub fn loading_inbox(s: &mut State) {
    install(s);
    s.screen = Screen::PullRequests;
    s.pr_view = PrView::Open;
    s.snapshots.clear();
    s.sync.in_flight = 3;
    s.sync.last_synced = None;
}

/// Repository Files while the explorer tree is still loading: shared detail-card skeleton.
pub fn loading_repository(s: &mut State) {
    repositories(s);
    let Some(repo) = s.selected_repo_ref().cloned() else {
        return;
    };
    let key = repo.key();
    let mut explorer = RepoExplorerState::new(Some(RepoRef::new(
        RepoRefKind::Branch,
        repo.default_branch.clone(),
    )));
    explorer.dirs.insert(
        "/".into(),
        crate::explorer::RepoTreeDir {
            loading: true,
            ..Default::default()
        },
    );
    s.repo_explorer.insert(key.clone(), explorer);
    s.repo_readme.insert(
        key.clone(),
        RepoReadmeState {
            key: format!("{key}|readme"),
            request: 1,
            loading: true,
            readme: None,
            readme_error: None,
            loaded_at: None,
        },
    );
}

/// The pull-request inbox with an active filter that matches nothing: empty-state copy and the
/// Clear filters action.
pub fn pr_inbox_empty(s: &mut State) {
    pull_requests_inbox(s);
    s.pr_authors = vec!["nobody@example.com".into()];
}

/// A safe local follow toggle with the Undo toast visible over the inbox.
pub fn toast_undo(s: &mut State) {
    pull_requests_inbox(s);
    if let Some(pr) = s.all_open_prs().into_iter().next().cloned() {
        s.toggle_pr_follow(&pr);
    }
}

/// Read-only live scene for development: `DEBRIDGE_LIVE=1 cargo run -- --scene live --snap live.png`.
/// It reads from the REST API using the Azure CLI's default organization/project and never
/// mutates anything.
pub fn live(s: &mut State) {
    if !live_base(s) {
        return;
    }
    if let Some(pr) = s
        .snapshots
        .values()
        .flat_map(|snap| snap.prs_open.iter())
        .next()
        .cloned()
    {
        let project_id = s.project_id(&pr.org_url, &pr.project);
        let policies = s
            .backend
            .as_ref()
            .and_then(|backend| {
                backend
                    .policies(&pr.org_url, &pr.project, &project_id, pr.id)
                    .ok()
            })
            .unwrap_or_default();
        s.screen = Screen::PullRequests;
        s.selected_pr = Some(pr.key());
        s.pr_detail = Some(PrDetail {
            key: pr.key(),
            policies,
            loading: false,
            error: None,
        });
    }
}

pub fn live_dashboard(s: &mut State) {
    if live_base(s) {
        s.screen = Screen::Dashboard;
    }
}

pub fn live_repositories(s: &mut State) {
    if live_base(s) {
        s.screen = Screen::Repositories;
        if let Some(repo) = s
            .snapshots
            .values()
            .flat_map(|snap| snap.repos.iter())
            .next()
            .cloned()
        {
            s.select_repo(&repo);
        }
    }
}

pub fn live_pipelines(s: &mut State) {
    if !live_base(s) {
        return;
    }
    s.screen = Screen::Pipelines;
}

pub fn live_run(s: &mut State) {
    if !live_base(s) {
        return;
    }
    let run = s
        .snapshots
        .values()
        .flat_map(|snap| snap.runs.iter())
        .find(|run| run.failed())
        .cloned();
    if let Some(run) = run {
        s.screen = Screen::Pipelines;
        if let Some(backend) = &s.backend {
            match backend.run_detail(&run.org_url, &run.project, run.id) {
                Ok(detail) => {
                    s.run_view = Some(RunView {
                        key: run.key(),
                        detail: Some(detail),
                        loading: false,
                        error: None,
                        log: None,
                        stage_overrides: Default::default(),
                        artifacts_expanded: false,
                        ..RunView::default()
                    });
                }
                Err(err) => {
                    s.run_view = Some(RunView {
                        key: run.key(),
                        loading: false,
                        error: Some(err.message()),
                        ..RunView::default()
                    });
                }
            }
        }
    }
}

fn live_base(s: &mut State) -> bool {
    if std::env::var("DEBRIDGE_LIVE").is_err() {
        dashboard(s);
        return false;
    }
    let Some(backend) = crate::backend::Backend::detect() else {
        error(s);
        return false;
    };
    let env = crate::az::Az::probe_environment();
    let Some(default_org) = env.default_org.clone() else {
        error(s);
        return false;
    };
    let Ok(org) = crate::az::normalize_org(&default_org) else {
        error(s);
        return false;
    };
    let mut projects = match backend.projects(&org.url) {
        Ok(projects) => projects,
        Err(err) => {
            error(s);
            s.sync.error = Some(err.message());
            return false;
        }
    };
    let chosen = env
        .default_project
        .clone()
        .filter(|name| projects.iter().any(|p| &p.name == name))
        .or_else(|| projects.first().map(|p| p.name.clone()));
    for project in &mut projects {
        project.selected = Some(&project.name) == chosen.as_ref();
    }
    let Some(project) = projects.iter().find(|p| p.selected).cloned() else {
        error(s);
        return false;
    };

    install(s);
    s.env = env;
    s.env_loading = false;
    s.env_checked = true;
    s.backend = Some(backend.clone());
    s.expanded_orgs.insert(org.url.clone());
    s.orgs = vec![org.clone()];
    s.projects = projects;
    s.selected = s
        .projects
        .iter()
        .filter(|p| p.selected)
        .map(Project::key)
        .collect();
    let snapshot = backend.snapshot(&org, &project);
    s.sync.last_synced = Some(ago(0));
    s.sync.error = snapshot.errors.first().cloned();
    s.snapshots.clear();
    s.snapshots.insert(
        Snapshot::key(&snapshot.org_url, &snapshot.project),
        snapshot,
    );
    s.favorites.clear();
    s.recents.clear();
    s.theme = ThemeChoice::Dark;
    s.screen = Screen::Dashboard;
    s.selected_pr = None;
    s.pr_detail = None;
    s.jira_detail_open = true;
    s.org_form = OrgForm::reset();
    s.confirm_remove_org = None;
    true
}

/// Used by tests: the fixture snapshots must agree with the fixture project list.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::favorite_key;
    use std::collections::HashSet;

    #[test]
    fn fixtures_cover_every_selected_project() {
        let snaps = snapshots();
        let projects = projects();
        assert_eq!(snaps.len(), projects.len());
        for project in &projects {
            let snap = snaps
                .iter()
                .find(|s| s.project == project.name && s.org_url == project.org_url)
                .expect("snapshot for project");
            assert!(!snap.repos.is_empty());
            assert!(!snap.prs_open.is_empty());
        }
    }

    #[test]
    fn favourite_keys_are_stable() {
        let fav = fav("repo", "Platform", "repo-catalog", "Catalog");
        assert_eq!(
            fav.key(),
            favorite_key("repo", CONTOSO, "Platform", "repo-catalog")
        );
        let chosen: HashSet<String> = ["Platform".to_string()].into_iter().collect();
        assert!(chosen.contains("Platform"));
    }
}
