//! REST-only Azure DevOps backend facade.
//!
//! Every data request goes through [`AzRest`]. The Azure CLI is not a data source; it is only
//! used by [`AzRest`] to mint a short-lived OAuth bearer token. A saved personal access token is
//! the alternate credential.

use crate::az_rest::{
    AzRest, AzRestError, RepoCodeSearchRequest, RepoCommitsRequest, RepoFilePushError,
    RepoFilePushOutcome,
};
use crate::comments::{self, PrThread, ThreadStatus, ThreadTarget};
use crate::conflicts::{self, ConflictBlob, PrConflict};
use crate::diff::{FileContent, FileDiff, FileSide, PrChange, PrCommit, PrDiffFiles, PrIteration};
use crate::explorer::{
    BranchStats, RepoCodeSearchPage, RepoCommit, RepoCommitChange, RepoRefKind, RepoTreePage,
};
use crate::model::{
    ApprovalDecision, BranchPolicyScope, GroupMember, IdentityRef, MergeStrategy, NewPullRequest,
    Org, PipelineQueueStatus, PipelineRun, Policy, Project, PullRequest, Repo, RepoTag, Reviewer,
    RunDetail, Snapshot,
};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

#[derive(Clone)]
pub struct Backend {
    rest: AzRest,
}

/// Why a pull-request review vote was not sent. Votes are a write and only reach the network
/// after an explicit Approve/Reject action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoteError {
    /// A value outside Azure DevOps' vote set (10, 5, -5, -10 or 0).
    InvalidVote(i32),
    /// The signed-in user's Azure DevOps identity id could not be read.
    CurrentUser(String),
    /// Azure DevOps rejected or could not receive the review update.
    Request(String),
}

impl VoteError {
    pub fn message(&self) -> String {
        match self {
            VoteError::InvalidVote(vote) => {
                format!("A pull-request vote must be 10, 5, -5, -10 or 0, not {vote}.")
            }
            VoteError::CurrentUser(message) => {
                format!("Could not identify the signed-in Azure DevOps user. {message}")
            }
            VoteError::Request(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for VoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for VoteError {}

/// Why a pull-request comment was not sent. Comments are a write and the payload is validated
/// before the request leaves the process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommentError {
    /// The draft or target is incomplete.
    Invalid(String),
    /// Azure DevOps rejected or could not receive the thread.
    Request(String),
}

impl CommentError {
    pub fn message(&self) -> String {
        match self {
            CommentError::Invalid(message) | CommentError::Request(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for CommentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for CommentError {}

impl Backend {
    /// Build the REST provider. The credential may arrive later: a PAT can be saved after launch
    /// and the Azure CLI can be installed later, so construction never fails on authentication.
    pub fn detect() -> Option<Backend> {
        AzRest::detect().map(|rest| Backend { rest })
    }

    pub fn projects(&self, org_url: &str) -> Result<Vec<Project>, AzRestError> {
        self.rest.projects(org_url)
    }

    /// Repositories for onboarding's repository step. Read-only GET.
    pub fn repos(&self, org_url: &str, project: &str) -> Result<Vec<Repo>, AzRestError> {
        self.rest.repos(org_url, project)
    }

    #[cfg(test)]
    pub fn pull_requests(
        &self,
        org_url: &str,
        project: &str,
        status: &str,
        top: u32,
    ) -> Result<Vec<crate::model::PullRequest>, AzRestError> {
        self.rest.pull_requests(org_url, project, status, top)
    }

    pub fn snapshot(&self, org: &Org, project: &Project) -> Snapshot {
        self.rest.snapshot(org, project)
    }

    pub fn snapshot_sections(
        &self,
        org: &Org,
        project: &Project,
        want: crate::model::SnapshotSections,
    ) -> Snapshot {
        self.rest.snapshot_sections(org, project, want)
    }

    /// Refresh only a project's run list for the running-pipeline poll.
    pub fn runs(
        &self,
        org_url: &str,
        project: &str,
        top: u32,
    ) -> Result<Vec<crate::model::PipelineRun>, crate::az_rest::AzRestError> {
        self.rest.runs(org_url, project, top)
    }

    /// Refresh only queued/running runs for the fast running-pipeline poll.
    pub fn runs_active(
        &self,
        org_url: &str,
        project: &str,
        top: u32,
    ) -> Result<Vec<crate::model::PipelineRun>, crate::az_rest::AzRestError> {
        self.rest.runs_active(org_url, project, top)
    }

    /// One bounded page of the repository-scoped pull-request history. The path-scoped endpoint
    /// (`git/repositories/{repositoryId}/pullrequests`) narrows by repository UUID, so no
    /// project-wide page has to be filtered client side. Older caches without a repository id
    /// fall back to the project-wide list and keep only this repository's rows.
    pub fn repo_pull_requests_page(
        &self,
        org_url: &str,
        project: &str,
        repository: &Repo,
        status: &str,
        top: u32,
        skip: u32,
    ) -> Result<Vec<crate::model::PullRequest>, AzRestError> {
        if repository.id.trim().is_empty() {
            let rows = self
                .rest
                .pull_requests_page(org_url, project, status, top, skip)?;
            return Ok(rows
                .into_iter()
                .filter(|pr| pr.repo.eq_ignore_ascii_case(&repository.name))
                .collect());
        }
        self.rest
            .repo_pull_requests_page(org_url, project, &repository.id, status, top, skip)
    }

    /// One page of active pull requests beyond the cached snapshot page. The snapshot still
    /// supplies the fast first paint; the inbox and repository queue page the rest explicitly.
    pub fn active_pull_requests(
        &self,
        org_url: &str,
        project: &str,
        top: u32,
        skip: u32,
    ) -> Result<Vec<crate::model::PullRequest>, AzRestError> {
        self.rest
            .pull_requests_page(org_url, project, "active", top, skip)
    }

    /// One bounded page of completed pull requests for lazy inbox history. Only the history loader calls
    /// this; rendering and refresh never do.
    pub fn completed_pull_requests(
        &self,
        org_url: &str,
        project: &str,
        top: u32,
        skip: u32,
    ) -> Result<Vec<crate::model::PullRequest>, AzRestError> {
        self.rest
            .pull_requests_page(org_url, project, "completed", top, skip)
    }

    /// One bounded page of abandoned pull requests for lazy inbox history. Only the abandoned
    /// loader calls this; rendering and refresh never do.
    pub fn abandoned_pull_requests(
        &self,
        org_url: &str,
        project: &str,
        top: u32,
        skip: u32,
    ) -> Result<Vec<crate::model::PullRequest>, AzRestError> {
        self.rest
            .pull_requests_page(org_url, project, "abandoned", top, skip)
    }

    /// Create a pull request from the repository's explicit creation form.
    pub fn create_pull_request(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        request: NewPullRequest<'_>,
    ) -> Result<PullRequest, AzRestError> {
        self.rest
            .create_pull_request(org_url, project, repository, request)
    }

    /// Fetch one pull request directly for the Azure DevOps link opener.
    pub fn pull_request(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<PullRequest, AzRestError> {
        self.rest
            .pull_request(org_url, project, repository, pull_request_id)
    }

    pub fn tags(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
    ) -> Result<Vec<RepoTag>, AzRestError> {
        self.rest.tags(org_url, project, repository)
    }

    /// Branch names with their cached tip commit ids, used by ref forms and delete guards.
    pub fn branch_refs(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
    ) -> Result<Vec<(String, String)>, AzRestError> {
        self.rest.branch_refs(org_url, project, repository)
    }

    /// Mutating. Only reached from the explicit Create branch form.
    pub fn create_branch(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        name: &str,
        commit: &str,
    ) -> Result<(), AzRestError> {
        self.rest
            .create_branch(org_url, project, repository, name, commit)
    }

    /// Mutating. Only reached from the explicit Create tag form.
    pub fn create_tag(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        name: &str,
        commit: &str,
    ) -> Result<(), AzRestError> {
        self.rest
            .create_tag(org_url, project, repository, name, commit)
    }

    /// Mutating. Only reached from the explicit Commit changes sheet after local validation.
    #[allow(clippy::too_many_arguments)]
    pub fn commit_repo_file(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        content: &str,
        target_branch: &str,
        old_commit: &str,
        message: &str,
    ) -> Result<RepoFilePushOutcome, RepoFilePushError> {
        self.rest.push_file_change(
            org_url,
            project,
            repository,
            path,
            content,
            target_branch,
            old_commit,
            message,
        )
    }

    /// Mutating. Only reached from the explicit Delete branch confirmation.
    pub fn delete_branch(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        name: &str,
        old_commit: &str,
    ) -> Result<(), AzRestError> {
        self.rest
            .delete_branch(org_url, project, repository, name, old_commit)
    }

    /// Mutating. Only reached from the explicit Delete tag confirmation.
    pub fn delete_tag(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        name: &str,
        old_object_id: &str,
    ) -> Result<(), AzRestError> {
        self.rest
            .delete_tag(org_url, project, repository, name, old_object_id)
    }

    /// Enabled branch-policy scopes for the repository; read-only metadata for protection badges
    /// and safe completion defaults.
    pub fn branch_policy_scopes(
        &self,
        org_url: &str,
        project: &str,
        repository_id: &str,
    ) -> Result<Vec<BranchPolicyScope>, AzRestError> {
        self.rest
            .branch_policy_scopes(org_url, project, repository_id)
    }

    /// One bounded commits page at a ref, optionally narrowed to one file path.
    pub fn repo_commits(
        &self,
        request: RepoCommitsRequest<'_>,
    ) -> Result<Vec<RepoCommit>, AzRestError> {
        self.rest.repo_commits(request)
    }

    /// One commit's full message, author/committer and parents.
    pub fn repo_commit(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        commit_id: &str,
    ) -> Result<RepoCommit, AzRestError> {
        self.rest
            .repo_commit(org_url, project, repository, commit_id)
    }

    /// One commit's changed files, bounded before they reach the UI.
    pub fn repo_commit_changes(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        commit_id: &str,
    ) -> Result<(Vec<RepoCommitChange>, bool), AzRestError> {
        self.rest
            .repo_commit_changes(org_url, project, repository, commit_id)
    }

    /// Before/after diff for one changed commit file against its parent (or empty base at root).
    pub fn repo_commit_file_diff(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        commit_id: &str,
        parent_id: Option<&str>,
        change: &RepoCommitChange,
    ) -> Result<FileDiff, AzRestError> {
        self.rest
            .repo_commit_file_diff(org_url, project, repository, commit_id, parent_id, change)
    }

    /// Ahead/behind for one branch, compared with the default branch.
    pub fn branch_stats(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        branch: &str,
        base: Option<&str>,
    ) -> Result<BranchStats, AzRestError> {
        self.rest
            .branch_stats(org_url, project, repository, branch, base)
    }

    /// The README variant at the repository's default branch, capped for rendering.
    pub fn repo_readme(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        default_branch: &str,
    ) -> Result<Option<crate::model::RepoReadme>, AzRestError> {
        self.rest
            .repo_readme(org_url, project, repository, default_branch)
    }

    /// The README preview at a path already chosen from the cached root listing.
    pub fn repo_readme_at(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        branch: &str,
    ) -> Result<Option<crate::model::RepoReadme>, AzRestError> {
        self.rest
            .repo_readme_at(org_url, project, repository, path, branch)
    }

    #[cfg(test)]
    pub(crate) fn test_with_rest(rest: AzRest) -> Backend {
        Backend { rest }
    }

    /// One read-only directory of a repository at a branch or tag.
    pub fn repo_tree(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        scope_path: &str,
        reference: &str,
        kind: RepoRefKind,
    ) -> Result<RepoTreePage, AzRestError> {
        self.rest
            .repo_tree(org_url, project, repository, scope_path, reference, kind)
    }

    /// One bounded page of read-only code search results for a repository at a ref.
    pub fn code_search(
        &self,
        request: RepoCodeSearchRequest<'_>,
    ) -> Result<RepoCodeSearchPage, AzRestError> {
        self.rest.code_search(request)
    }

    /// Bounded local content search over the repository tree when the Search service is
    /// unavailable. Uses the same read-only Git Items endpoints the explorer uses.
    pub fn local_code_search(
        &self,
        request: RepoCodeSearchRequest<'_>,
        cancel: Arc<AtomicBool>,
    ) -> Result<RepoCodeSearchPage, AzRestError> {
        let scope = crate::explorer::LocalCodeSearchScope {
            project: request.project,
            repository: request.repository,
            branch: request.reference,
        };
        let reference = request.reference;
        let kind = request.reference_kind;
        let skip = request.skip as usize;
        crate::explorer::local_code_search(
            scope,
            request.query,
            skip,
            || cancel.load(std::sync::atomic::Ordering::SeqCst),
            |scope_path| {
                self.repo_tree(
                    request.org_url,
                    request.project,
                    request.repository,
                    scope_path,
                    reference,
                    kind,
                )
                .map_err(|error| error.message())
            },
            |path| {
                self.repo_file_content(
                    request.org_url,
                    request.project,
                    request.repository,
                    path,
                    reference,
                    kind,
                )
                .map_err(|error| error.message())
            },
        )
        .map_err(AzRestError::Command)
    }

    /// Forget a remembered "code search unavailable" answer before an explicit retry.
    pub fn reset_code_search_capability(&self, org_url: &str) {
        self.rest.reset_code_search_capability(org_url);
    }

    /// Forget a remembered test-summary route for an organization.
    pub fn reset_test_summary_route(&self, org_url: &str) {
        self.rest.reset_test_summary_route(org_url);
    }

    /// One read-only file at a branch or tag for the repository explorer.
    pub fn repo_file_content(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        reference: &str,
        kind: RepoRefKind,
    ) -> Result<FileContent, AzRestError> {
        self.rest
            .repo_file_content(org_url, project, repository, path, reference, kind)
    }

    /// One bounded raster image at a branch, tag or commit. GET-only.
    pub fn repo_file_bytes(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        reference: &str,
        kind: RepoRefKind,
    ) -> Result<crate::diff::ImageFetch, AzRestError> {
        self.rest
            .repo_file_bytes(org_url, project, repository, path, reference, kind)
    }

    /// One bounded pull-request attachment image (an image pasted into the description or a
    /// comment) through the authenticated REST attachment endpoint. GET-only.
    pub fn pr_attachment_image(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        file_name: &str,
    ) -> Result<crate::diff::ImageFetch, AzRestError> {
        self.rest
            .pr_attachment_image(org_url, project, repository, pull_request_id, file_name)
    }

    /// The before/after image sides for one changed file. The provider reads at most two blobs.
    pub fn pr_image_sides(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        change: &crate::diff::PrChange,
        iteration: &crate::diff::PrIteration,
    ) -> crate::diff::PrImageSides {
        self.rest
            .pr_image_sides(org_url, project, repository, change, iteration)
    }

    pub fn run_detail(
        &self,
        org_url: &str,
        project: &str,
        id: i64,
    ) -> Result<RunDetail, AzRestError> {
        self.rest.run_detail(org_url, project, id)
    }

    pub fn run_log(
        &self,
        org_url: &str,
        project: &str,
        build_id: i64,
        log_id: i64,
    ) -> Result<Vec<String>, AzRestError> {
        self.rest.run_log(org_url, project, build_id, log_id)
    }

    /// Full server log for the explicit Save log action, with a higher bounded safety cap.
    pub fn run_log_full(
        &self,
        org_url: &str,
        project: &str,
        build_id: i64,
        log_id: i64,
    ) -> Result<Vec<String>, AzRestError> {
        self.rest.run_log_full(org_url, project, build_id, log_id)
    }

    /// Approve or reject one pipeline approval after explicit confirmation.
    pub fn update_approval(
        &self,
        org_url: &str,
        project: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        comment: &str,
    ) -> Result<(), AzRestError> {
        self.rest
            .update_approval(org_url, project, approval_id, decision, comment)
    }

    pub fn policies(
        &self,
        org_url: &str,
        project: &str,
        project_id: &str,
        pull_request_id: i64,
    ) -> Result<Vec<Policy>, AzRestError> {
        self.rest
            .policies(org_url, project, project_id, pull_request_id)
    }

    /// Requeue one failed policy evaluation with the bodyless preview PATCH.
    pub fn requeue_policy_evaluation(
        &self,
        org_url: &str,
        project: &str,
        evaluation_id: &str,
    ) -> Result<(), AzRestError> {
        self.rest
            .requeue_policy_evaluation(org_url, project, evaluation_id)
    }

    /// The latest iteration and changed-file list for the PR diff viewer.
    pub fn diff_files(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<PrDiffFiles, AzRestError> {
        self.rest
            .pr_diff_files(org_url, project, repository, pull_request_id)
    }

    /// Changed files introduced by one iteration, optionally compared with a previous iteration.
    pub fn diff_iteration_files(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        iteration_id: i32,
        compare_to: Option<i32>,
    ) -> Result<Vec<PrChange>, AzRestError> {
        self.rest.pr_changes(
            org_url,
            project,
            repository,
            pull_request_id,
            iteration_id,
            compare_to,
        )
    }

    /// Read-only pull-request commit history for the Commits tab.
    pub fn pr_commits(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<Vec<PrCommit>, AzRestError> {
        self.rest
            .pr_commits(org_url, project, repository, pull_request_id)
    }

    /// Read-only merge-conflict list for the Conflicts tab. Lazily called after an explicit tab
    /// open/refresh; never during render.
    pub fn pr_conflicts(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<Vec<PrConflict>, AzRestError> {
        let values = self
            .rest
            .pr_conflicts(org_url, project, repository, pull_request_id)?;
        Ok(conflicts::parse_conflicts(&serde_json::Value::Array(
            values,
        )))
    }

    /// The signed-in user's Azure DevOps identity id, read-only and cached in memory.
    pub fn current_user_id(&self, org_url: &str) -> Result<String, AzRestError> {
        self.rest.current_user_id(org_url)
    }

    /// Resolve one conflict through an explicit PATCH. The caller builds and validates the body
    /// with [`crate::conflicts::resolution_body`] and never invokes this during refresh/render.
    pub fn update_pr_conflict(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        conflict_id: i64,
        body: &serde_json::Value,
    ) -> Result<PrConflict, AzRestError> {
        let value = self.rest.update_pr_conflict(
            org_url,
            project,
            repository,
            pull_request_id,
            conflict_id,
            body,
        )?;
        conflicts::parse_conflict(&value).ok_or_else(|| {
            AzRestError::Malformed(
                "Azure DevOps accepted the conflict resolution but returned an unusable conflict."
                    .into(),
            )
        })
    }

    /// Read one conflict blob (bounded GET) and decode it as text/binary/oversized.
    pub fn conflict_blob(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        path: &str,
        blob_id: &str,
    ) -> Result<ConflictBlob, AzRestError> {
        let fetch = self
            .rest
            .conflict_blob(org_url, project, repository, blob_id)?;
        Ok(conflicts::decode_conflict_blob(path, fetch))
    }

    /// Read-only iteration history for the Updates tab.
    pub fn pr_iterations(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<Vec<PrIteration>, AzRestError> {
        self.rest
            .pr_iterations(org_url, project, repository, pull_request_id)
    }

    /// Lazily load and locally diff one changed file.
    pub fn diff_file(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        change: &PrChange,
        iteration: &PrIteration,
    ) -> Result<FileDiff, AzRestError> {
        self.rest
            .pr_file_diff(org_url, project, repository, change, iteration)
    }

    /// Lazily read the whole source or base side of one changed file at the PR iteration.
    pub fn diff_file_content(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        change: &PrChange,
        iteration: &PrIteration,
        side: FileSide,
    ) -> Result<FileContent, AzRestError> {
        self.rest
            .pr_file_content(org_url, project, repository, change, iteration, side)
    }

    /// Every visible comment thread on a pull request.
    pub fn pr_threads(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
    ) -> Result<Vec<PrThread>, AzRestError> {
        self.rest
            .pr_threads(org_url, project, repository, pull_request_id)
    }

    /// Post one explicit user comment to a pull request, file or diff line.
    ///
    /// The body is validated and built before any network call. Never call this during refresh,
    /// tests or live read-only verification.
    pub fn post_pr_comment(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        content: &str,
        target: &ThreadTarget,
    ) -> Result<(), CommentError> {
        let body = comments::new_thread_body(content, target).map_err(CommentError::Invalid)?;
        self.rest
            .create_pr_thread(org_url, project, repository, pull_request_id, &body)
            .map_err(|err| CommentError::Request(err.message()))
    }

    /// Reply to one existing review thread.
    ///
    /// The reply body is validated before any network call. Only an explicitly submitted reply
    /// composer reaches this method; refreshes and selection never do.
    pub fn reply_to_pr_thread(
        &self,
        pr: &PullRequest,
        thread_id: i64,
        parent_comment_id: i64,
        content: &str,
    ) -> Result<(), CommentError> {
        let body =
            comments::reply_body(content, parent_comment_id).map_err(CommentError::Invalid)?;
        self.rest
            .create_pr_thread_comment(&pr.org_url, &pr.project, &pr.repo, pr.id, thread_id, &body)
            .map_err(|err| CommentError::Request(err.message()))
    }

    /// Set an existing review thread's status (`active`, `fixed` or `closed`).
    ///
    /// Mutating. Only the explicit Resolve/Close/Reopen actions call this; refreshes never do.
    pub fn set_pr_thread_status(
        &self,
        pr: &PullRequest,
        thread_id: i64,
        status: ThreadStatus,
    ) -> Result<(), CommentError> {
        self.rest
            .update_pr_thread(
                &pr.org_url,
                &pr.project,
                &pr.repo,
                pr.id,
                thread_id,
                &status.body(),
            )
            .map_err(|err| CommentError::Request(err.message()))
    }

    /// Approve (+10), reapprove or reject (-10) a pull request as the signed-in user.
    /// Explicit user action only. The caller prevents concurrent votes and never calls this
    /// during refresh or verification. `is_reapprove` refreshes an existing approval vote.
    #[allow(clippy::too_many_arguments)]
    pub fn vote_pull_request(
        &self,
        org_url: &str,
        project: &str,
        repository: &str,
        pull_request_id: i64,
        vote: i32,
        is_reapprove: bool,
    ) -> Result<(), VoteError> {
        if !matches!(vote, 10 | 5 | -5 | -10 | 0) {
            return Err(VoteError::InvalidVote(vote));
        }
        if is_reapprove && !matches!(vote, 10 | 5) {
            return Err(VoteError::InvalidVote(vote));
        }
        let reviewer_id = self
            .rest
            .current_user_id(org_url)
            .map_err(|err| VoteError::CurrentUser(err.message()))?;
        self.rest
            .vote_pull_request(
                org_url,
                project,
                repository,
                pull_request_id,
                &reviewer_id,
                vote,
                is_reapprove,
            )
            .map_err(|err| VoteError::Request(err.message()))
    }

    /// Abandon an active pull request after explicit confirmation.
    pub fn abandon_pull_request(&self, pr: &PullRequest) -> Result<PullRequest, AzRestError> {
        self.rest.abandon_pull_request(pr)
    }

    /// Reactivate an abandoned pull request after explicit confirmation.
    pub fn reactivate_pull_request(&self, pr: &PullRequest) -> Result<PullRequest, AzRestError> {
        self.rest.reactivate_pull_request(pr)
    }

    /// Retarget an active pull request after explicit confirmation in the Change target branch
    /// dialog.
    pub fn change_pull_request_target(
        &self,
        pr: &PullRequest,
        target: &str,
    ) -> Result<PullRequest, AzRestError> {
        self.rest.change_pull_request_target(pr, target)
    }

    /// Edit the signed-in author's own thread comment after an explicit Save.
    pub fn edit_pr_comment(
        &self,
        pr: &PullRequest,
        thread_id: i64,
        comment_id: i64,
        content: &str,
    ) -> Result<(), CommentError> {
        let body = comments::edit_comment_body(content).map_err(CommentError::Invalid)?;
        self.rest
            .update_pr_thread_comment(
                &pr.org_url,
                &pr.project,
                &pr.repo,
                pr.id,
                thread_id,
                comment_id,
                &body,
            )
            .map_err(|err| CommentError::Request(err.message()))
    }

    /// Delete the signed-in author's own thread comment after explicit confirmation.
    pub fn delete_pr_comment(
        &self,
        pr: &PullRequest,
        thread_id: i64,
        comment_id: i64,
    ) -> Result<(), CommentError> {
        self.rest
            .delete_pr_thread_comment(
                &pr.org_url,
                &pr.project,
                &pr.repo,
                pr.id,
                thread_id,
                comment_id,
            )
            .map_err(|err| CommentError::Request(err.message()))
    }

    /// Set auto-complete as the signed-in identity. The identity id comes from the existing
    /// connectionData cache; no separate identity picker is needed for this action.
    pub fn set_auto_complete(
        &self,
        pr: &PullRequest,
        strategy: MergeStrategy,
        delete_source_branch: bool,
    ) -> Result<PullRequest, AzRestError> {
        let identity_id = self.rest.current_user_id(&pr.org_url)?;
        self.rest
            .set_auto_complete(pr, &identity_id, strategy, delete_source_branch)
    }

    pub fn cancel_auto_complete(&self, pr: &PullRequest) -> Result<PullRequest, AzRestError> {
        self.rest.cancel_auto_complete(pr)
    }

    pub fn set_pull_request_draft(
        &self,
        pr: &PullRequest,
        draft: bool,
    ) -> Result<PullRequest, AzRestError> {
        self.rest.set_pull_request_draft(pr, draft)
    }

    pub fn edit_pull_request(
        &self,
        pr: &PullRequest,
        title: &str,
        description: &str,
    ) -> Result<PullRequest, AzRestError> {
        self.rest.edit_pull_request(pr, title, description)
    }

    pub fn search_identities(
        &self,
        org_url: &str,
        query: &str,
    ) -> Result<Vec<IdentityRef>, AzRestError> {
        self.rest.search_identities(org_url, query)
    }

    /// Expand a reviewer group into its Graph user members. Read-only and bounded.
    pub fn group_members(
        &self,
        org_url: &str,
        group_id: &str,
        descriptor: &str,
    ) -> Result<Vec<GroupMember>, AzRestError> {
        self.rest.group_members(org_url, group_id, descriptor)
    }

    pub fn add_pull_request_reviewer(
        &self,
        pr: &PullRequest,
        identity_id: &str,
    ) -> Result<(), AzRestError> {
        self.rest.add_pull_request_reviewer(pr, identity_id)
    }

    /// Remove a reviewer by id, or resolve the id by unique name for older cached snapshots.
    pub fn remove_pull_request_reviewer(
        &self,
        pr: &PullRequest,
        reviewer: &Reviewer,
    ) -> Result<(), AzRestError> {
        let id = if reviewer.id.trim().is_empty() {
            let identities = self
                .rest
                .search_identities(&pr.org_url, &reviewer.unique_name)?;
            identities
                .into_iter()
                .find(|identity| {
                    (!reviewer.unique_name.trim().is_empty()
                        && identity
                            .unique_name
                            .eq_ignore_ascii_case(reviewer.unique_name.trim()))
                        || identity
                            .display_name
                            .eq_ignore_ascii_case(reviewer.name.trim())
                })
                .map(|identity| identity.id)
                .ok_or_else(|| {
                    AzRestError::Command(format!(
                        "Could not resolve the Azure DevOps identity for {}.",
                        reviewer.unique_name
                    ))
                })?
        } else {
            reviewer.id.clone()
        };
        self.rest.remove_pull_request_reviewer(pr, &id)
    }

    /// Explicit user action only. The caller confirms the merge strategy and never calls this
    /// during refresh.
    pub fn complete_pull_request(
        &self,
        pr: &PullRequest,
        strategy: MergeStrategy,
        delete_source_branch: bool,
        bypass_policy: bool,
        bypass_reason: Option<&str>,
    ) -> Result<(), AzRestError> {
        self.rest.complete_pull_request(
            pr,
            strategy,
            delete_source_branch,
            bypass_policy,
            bypass_reason,
        )
    }

    pub fn trigger(
        &self,
        org_url: &str,
        project: &str,
        pipeline_id: i64,
        branch: &str,
        parameters: &[(String, String)],
    ) -> Result<PipelineRun, AzRestError> {
        self.rest
            .trigger(org_url, project, pipeline_id, branch, parameters)
    }

    /// The YAML definition used to discover runtime parameters for the run dialog.
    pub fn pipeline_yaml(
        &self,
        org_url: &str,
        project: &str,
        pipeline_id: i64,
    ) -> Result<String, AzRestError> {
        self.rest.pipeline_yaml(org_url, project, pipeline_id)
    }

    pub fn cancel_run(
        &self,
        org_url: &str,
        project: &str,
        build_id: i64,
    ) -> Result<(), AzRestError> {
        self.rest.cancel_run(org_url, project, build_id)
    }

    /// Set a pipeline definition's queue state through the Build API. Mutating; only reached
    /// from the explicit definition confirmation modal.
    pub fn set_definition_queue_status(
        &self,
        org_url: &str,
        project: &str,
        pipeline_id: i64,
        status: PipelineQueueStatus,
    ) -> Result<(), AzRestError> {
        self.rest
            .set_definition_queue_status(org_url, project, pipeline_id, status)
    }
}
