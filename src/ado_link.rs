//! Parse Azure DevOps web links into the identifiers DevBridge uses.
//!
//! The parser understands modern (`dev.azure.com`) and legacy (`*.visualstudio.com`) hosts,
//! including the optional `DefaultCollection` path segment, percent-encoded project and
//! repository names, query strings, fragments and trailing slashes. It accepts pull requests,
//! individual pipeline runs and repository homes.
//!
//! The same module unwraps the `devbridge://open?url=...` scheme the operating system hands the
//! app, so an external link router can deliver any of those targets.

use crate::model::{pr_web_url, repo_web_url, run_web_url};

/// A validated pull-request link, normalized to DevBridge's organization/repository identifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoPrLink {
    pub org_name: String,
    /// Canonical organization URL, without a trailing slash.
    pub org_url: String,
    pub project: String,
    pub repository: String,
    pub id: i64,
    /// Canonical pull-request URL derived from the normalized fields.
    pub web_url: String,
}

/// A validated pipeline-run link. Azure DevOps identifies runs by build id, not definition id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoPipelineLink {
    pub org_name: String,
    pub org_url: String,
    pub project: String,
    pub id: i64,
    /// Canonical run URL derived from the normalized fields.
    pub web_url: String,
}

/// A validated repository link. The repository is resolved against the cached project snapshot
/// before navigation, so an excluded repository is never shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdoRepositoryLink {
    pub org_name: String,
    pub org_url: String,
    pub project: String,
    pub repository: String,
    /// Canonical repository URL derived from the normalized fields.
    pub web_url: String,
}

/// A supported Azure DevOps web link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdoLink {
    PullRequest(AdoPrLink),
    PipelineRun(AdoPipelineLink),
    Repository(AdoRepositoryLink),
}

struct AdoUrl {
    org_name: String,
    org_url: String,
    project: String,
    /// Decoded path segments after the project (`_git/...`, `_build/...`).
    rest: Vec<String>,
    /// The same path segments before percent-decoding, for numeric ids where encoding is not
    /// accepted.
    raw_rest: Vec<String>,
    query: Vec<(String, String)>,
}

/// Parse an Azure DevOps pull-request URL. Kept for callers that only accept pull requests; the
/// link form and external deep links use [`parse_any`].
#[cfg(test)]
pub fn parse(input: &str) -> Result<AdoPrLink, String> {
    match parse_any(input)? {
        AdoLink::PullRequest(link) => Ok(link),
        _ => Err(pull_request_shape_message()),
    }
}

/// Parse any supported Azure DevOps URL.
///
/// Accepted shapes:
/// - `https://dev.azure.com/{org}/{project}/_git/{repo}/pullrequest/{id}`
/// - `https://dev.azure.com/{org}/{project}/_build/results?buildId={id}`
/// - `https://dev.azure.com/{org}/{project}/_git/{repo}`
/// - the same paths on `https://{org}.visualstudio.com`, optionally under
///   `DefaultCollection`.
pub fn parse_any(input: &str) -> Result<AdoLink, String> {
    parse_any_depth(input, 0)
}

fn parse_any_depth(input: &str, depth: u8) -> Result<AdoLink, String> {
    if depth < 4
        && let Some(inner) = safelinks_inner(input)
    {
        return parse_any_depth(&inner, depth + 1);
    }

    let url = parse_ado_url(input)?;
    let rest = url.rest.as_slice();

    if rest.len() == 4
        && rest[0].eq_ignore_ascii_case("_git")
        && rest[2].eq_ignore_ascii_case("pullrequest")
    {
        validate_name(&rest[1], "repository")?;
        let raw_id = url.raw_rest.get(3).map(String::as_str).unwrap_or_default();
        let id = parse_positive(raw_id, "Pull request id")?;
        return Ok(AdoLink::PullRequest(AdoPrLink {
            org_name: url.org_name,
            org_url: url.org_url.clone(),
            project: url.project.clone(),
            repository: rest[1].clone(),
            id,
            web_url: pr_web_url(&url.org_url, &url.project, &rest[1], id),
        }));
    }

    if rest.len() == 2 && rest[0].eq_ignore_ascii_case("_git") {
        validate_name(&rest[1], "repository")?;
        return Ok(AdoLink::Repository(AdoRepositoryLink {
            org_name: url.org_name,
            org_url: url.org_url.clone(),
            project: url.project.clone(),
            repository: rest[1].clone(),
            web_url: repo_web_url(&url.org_url, &url.project, &rest[1]),
        }));
    }

    if (rest.len() == 2
        && rest[0].eq_ignore_ascii_case("_build")
        && rest[1].eq_ignore_ascii_case("results"))
        || (rest.len() == 1 && rest[0].eq_ignore_ascii_case("_build"))
    {
        let raw_id = url
            .query
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("buildId"))
            .map(|(_, value)| value.as_str())
            .ok_or_else(|| {
                "The pipeline link is missing its buildId query parameter.".to_string()
            })?;
        let id = parse_positive(raw_id, "Build id")?;
        return Ok(AdoLink::PipelineRun(AdoPipelineLink {
            org_name: url.org_name,
            org_url: url.org_url.clone(),
            project: url.project.clone(),
            id,
            web_url: run_web_url(&url.org_url, &url.project, id),
        }));
    }

    Err(link_shape_message())
}

/// Parse a `devbridge://open?url=<percent-encoded Azure DevOps URL>` deep link. A raw Azure
/// DevOps URL is accepted too, so a router that cannot rewrite can launch the app with the
/// original link.
pub fn parse_deep_link(input: &str) -> Result<AdoLink, String> {
    let raw = input.trim();
    let Some((scheme, rest)) = raw.split_once("://") else {
        return parse_any(raw);
    };
    if !scheme.eq_ignore_ascii_case("devbridge") {
        return parse_any(raw);
    }

    let (action, query) = rest.split_once('?').unwrap_or((rest, ""));
    if !action.trim_matches('/').eq_ignore_ascii_case("open") {
        return Err("DevBridge only understands devbridge://open?url=... links.".into());
    }

    let mut wrapped = None;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key.eq_ignore_ascii_case("url") {
            wrapped = Some(value);
            break;
        }
    }
    let wrapped =
        wrapped.ok_or_else(|| "The DevBridge link is missing its url parameter.".to_string())?;
    let decoded = percent_decode(wrapped).map_err(|_| {
        "The DevBridge link's url parameter is not valid percent-encoding.".to_string()
    })?;
    parse_any(&decoded)
}

/// Extract the Azure DevOps target from a Microsoft SafeLinks or Teams link wrapper. The inner
/// URL is returned only after the wrapper host/path is recognized; `parse_any_depth` applies the
/// normal Azure DevOps validation and recursion limit.
fn safelinks_inner(input: &str) -> Option<String> {
    let raw = input.trim();
    let (scheme, rest) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let rest = rest.split('#').next().unwrap_or_default();
    let (authority, path_and_query) = rest.split_once('/').unwrap_or((rest, ""));
    let authority = authority.trim();
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return None;
    }

    let host = authority.to_ascii_lowercase();
    let path = path_and_query.split('?').next().unwrap_or_default();
    let is_wrapper = host == "teams.public.onecdn.static.microsoft"
        || host == "statics.teams.cdn.office.net"
        || host.ends_with(".safelinks.protection.outlook.com")
        || path.to_ascii_lowercase().contains("safelink");
    if !is_wrapper {
        return None;
    }

    let (_, query) = path_and_query.split_once('?')?;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if key.eq_ignore_ascii_case("url") {
            let decoded = percent_decode(value).ok()?;
            let decoded = decoded.trim();
            if decoded
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http"))
            {
                return Some(decoded.to_string());
            }
        }
    }
    None
}

fn parse_ado_url(input: &str) -> Result<AdoUrl, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("Paste an Azure DevOps link.".into());
    }

    let (scheme, rest) = raw.split_once("://").ok_or_else(not_a_link_message)?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return Err(not_a_link_message());
    }

    // A fragment can never be part of the path, and Azure DevOps regularly appends
    // `?_a=files`, `?view=logs` and similar view hints.
    let rest = rest.split('#').next().unwrap_or_default();
    let (authority, path_and_query) = rest.split_once('/').unwrap_or((rest, ""));
    let authority = authority.trim();
    if authority.is_empty() {
        return Err(not_a_link_message());
    }
    if authority.contains('@') || authority.contains(':') || authority.contains(char::is_whitespace)
    {
        return Err(
            "That Azure DevOps URL has an unexpected host. Remove credentials, ports or spaces."
                .into(),
        );
    }

    let (path, query) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));
    let query = parse_query(query)?;
    let raw_segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let host = authority.to_ascii_lowercase();

    let (org_name, org_url, project, rest, raw_rest) = if host == "dev.azure.com" {
        if raw_segments.len() < 3 {
            return Err(link_shape_message());
        }
        let org = decode_segment(raw_segments[0], "organization")?;
        validate_org(&org)?;
        let project = decode_segment(raw_segments[1], "project")?;
        (
            org.clone(),
            format!("https://dev.azure.com/{org}"),
            project,
            decode_segments(&raw_segments[2..])?,
            raw_segments[2..]
                .iter()
                .map(|segment| (*segment).to_string())
                .collect(),
        )
    } else if let Some(org) = host.strip_suffix(".visualstudio.com") {
        if org.is_empty() || org.contains('.') {
            return Err(
                "That visualstudio.com host does not name an Azure DevOps organization.".into(),
            );
        }
        validate_org(org)?;
        let mut start = 0;
        // `DefaultCollection` is the legacy collection prefix. A project may itself be named
        // DefaultCollection, so only skip it when another supported collection path follows.
        if raw_segments.len() >= 3
            && raw_segments[0].eq_ignore_ascii_case("DefaultCollection")
            && !raw_segments[1].eq_ignore_ascii_case("_git")
            && !raw_segments[1].eq_ignore_ascii_case("_build")
        {
            start = 1;
        }
        let raw_segments = &raw_segments[start..];
        if raw_segments.len() < 2 {
            return Err(link_shape_message());
        }
        let project = decode_segment(raw_segments[0], "project")?;
        (
            org.to_string(),
            format!("https://{org}.visualstudio.com"),
            project,
            decode_segments(&raw_segments[1..])?,
            raw_segments[1..]
                .iter()
                .map(|segment| (*segment).to_string())
                .collect(),
        )
    } else {
        return Err(not_azure_message(&host));
    };

    Ok(AdoUrl {
        org_name,
        org_url,
        project,
        rest,
        raw_rest,
        query,
    })
}

fn decode_segments(raw: &[&str]) -> Result<Vec<String>, String> {
    raw.iter().map(|segment| percent_decode(segment)).collect()
}

fn parse_positive(raw: &str, what: &str) -> Result<i64, String> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("{what} must be a positive number."));
    }
    let id = raw
        .parse::<i64>()
        .map_err(|_| format!("That {what} is too large."))?;
    if id <= 0 {
        return Err(format!("{what} must be a positive number."));
    }
    Ok(id)
}

fn decode_segment(raw: &str, what: &str) -> Result<String, String> {
    let value = percent_decode(raw)
        .map_err(|_| format!("The link contains invalid percent-encoding in the {what}."))?;
    validate_name(&value, what)?;
    Ok(value)
}

fn validate_name(value: &str, what: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("The link is missing a {what}."));
    }
    if value.contains('/') || value.contains('\\') || value.chars().any(char::is_control) {
        return Err(format!("The link's {what} contains an invalid character."));
    }
    Ok(())
}

fn parse_query(raw: &str) -> Result<Vec<(String, String)>, String> {
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode(key)
                .map_err(|_| "The link has invalid percent-encoding in its query.".to_string())?;
            let value = percent_decode(value)
                .map_err(|_| "The link has invalid percent-encoding in its query.".to_string())?;
            Ok((key, value))
        })
        .collect()
}

/// Decode `%XX` escapes and nothing else. `+` stays a plus: Azure DevOps names can contain it.
fn percent_decode(raw: &str) -> Result<String, String> {
    let mut bytes = Vec::with_capacity(raw.len());
    let input = raw.as_bytes();
    let mut index = 0;
    while index < input.len() {
        if input[index] == b'%' {
            if index + 2 >= input.len() {
                return Err("incomplete percent-encoding".into());
            }
            let high = hex_digit(input[index + 1]).ok_or("invalid percent-encoding")?;
            let low = hex_digit(input[index + 2]).ok_or("invalid percent-encoding")?;
            bytes.push(high * 16 + low);
            index += 3;
        } else {
            bytes.push(input[index]);
            index += 1;
        }
    }
    String::from_utf8(bytes).map_err(|_| "percent-encoded text is not valid UTF-8".into())
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn validate_org(org: &str) -> Result<(), String> {
    if org.is_empty() {
        return Err("The link is missing an organization.".into());
    }
    if !org
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(
            "That organization name contains characters Azure DevOps does not allow.".into(),
        );
    }
    Ok(())
}

fn not_a_link_message() -> String {
    "That is not an Azure DevOps link. Paste a pull request, pipeline run or repository URL from \
     dev.azure.com or an organization.visualstudio.com host."
        .into()
}

#[cfg(test)]
fn pull_request_shape_message() -> String {
    "That Azure DevOps link does not point to a pull request. Expected \
     .../_git/{repository}/pullrequest/{id}."
        .into()
}

fn link_shape_message() -> String {
    "That Azure DevOps link does not point to a pull request, pipeline run or repository.".into()
}

fn not_azure_message(host: &str) -> String {
    format!(
        "{host} is not an Azure DevOps host. Expected dev.azure.com or an \
         organization.visualstudio.com URL."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(input: &str) -> AdoPrLink {
        parse(input).unwrap_or_else(|error| panic!("{input} should parse: {error}"))
    }

    #[test]
    fn parses_modern_dev_azure_links() {
        let link = ok("https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915");
        assert_eq!(link.org_name, "contoso");
        assert_eq!(link.org_url, "https://dev.azure.com/contoso");
        assert_eq!(link.project, "Platform");
        assert_eq!(link.repository, "Catalog");
        assert_eq!(link.id, 31915);
        assert_eq!(
            link.web_url,
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915"
        );
    }

    #[test]
    fn parses_visualstudio_links() {
        let link = ok("https://contoso.visualstudio.com/Platform/_git/Catalog/pullrequest/42");
        assert_eq!(link.org_name, "contoso");
        assert_eq!(link.org_url, "https://contoso.visualstudio.com");
        assert_eq!(link.project, "Platform");
        assert_eq!(link.repository, "Catalog");
        assert_eq!(link.id, 42);
        assert_eq!(
            link.web_url,
            "https://contoso.visualstudio.com/Platform/_git/Catalog/pullrequest/42"
        );
    }

    #[test]
    fn parses_legacy_default_collection_links() {
        for url in [
            "https://contoso.visualstudio.com/DefaultCollection/Platform/_git/Catalog/pullrequest/42",
            "https://contoso.visualstudio.com/defaultcollection/Platform/_git/Catalog/pullrequest/42",
            "https://contoso.visualstudio.com/DefaultCollection/Platform/_git/Catalog/pullrequest/42/",
        ] {
            let link = ok(url);
            assert_eq!(link.org_url, "https://contoso.visualstudio.com");
            assert_eq!(link.project, "Platform");
            assert_eq!(link.repository, "Catalog");
            assert_eq!(link.id, 42);
        }
    }

    #[test]
    fn a_project_named_default_collection_is_not_treated_as_the_legacy_prefix() {
        let link =
            ok("https://contoso.visualstudio.com/DefaultCollection/_git/Catalog/pullrequest/7");
        assert_eq!(link.project, "DefaultCollection");
        assert_eq!(link.repository, "Catalog");
    }

    #[test]
    fn strips_queries_fragments_and_trailing_slashes() {
        for url in [
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915/",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915?view=files",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915#discussion",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915/?_a=files#top",
        ] {
            let link = ok(url);
            assert_eq!(link.id, 31915);
            assert_eq!(link.project, "Platform");
        }
    }

    #[test]
    fn decodes_percent_encoded_project_and_repository_names() {
        let link = ok(
            "https://dev.azure.com/contoso/My%20Project/_git/Repo%20With%20Spaces/pullrequest/9",
        );
        assert_eq!(link.project, "My Project");
        assert_eq!(link.repository, "Repo With Spaces");
        assert_eq!(
            link.web_url,
            "https://dev.azure.com/contoso/My%20Project/_git/Repo%20With%20Spaces/pullrequest/9"
        );

        let unicode = ok(
            "https://contoso.visualstudio.com/Produkt%20%C3%9Cberblick/_git/Katalog%2B/pullrequest/10",
        );
        assert_eq!(unicode.project, "Produkt Überblick");
        assert_eq!(unicode.repository, "Katalog+");
    }

    #[test]
    fn matches_hosts_and_structural_segments_case_insensitively() {
        for url in [
            "HTTPS://DEV.AZURE.COM/Contoso/Platform/_GIT/Catalog/PULLREQUEST/12",
            "https://Contoso.VisualStudio.com/Platform/_git/Catalog/PullRequest/12",
        ] {
            let link = ok(url);
            assert_eq!(link.project, "Platform");
            assert_eq!(link.repository, "Catalog");
            assert_eq!(link.id, 12);
        }
        let modern = ok("HTTPS://DEV.AZURE.COM/Contoso/Platform/_GIT/Catalog/PULLREQUEST/12");
        assert_eq!(modern.org_name, "Contoso");
    }

    #[test]
    fn rejects_non_pull_request_links_and_non_azure_hosts() {
        for url in [
            "https://dev.azure.com/contoso/Platform/_git/Catalog",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/0",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/-4",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/issues/12",
            "https://dev.azure.com/contoso/_git/Catalog/pullrequest/12",
            "https://dev.azure.com/Platform/_git/Catalog/pullrequest/12",
            "https://example.com/contoso/Platform/_git/Catalog/pullrequest/12",
            "https://contoso.visualstudio.com.evil.example/Platform/_git/Catalog/pullrequest/12",
            "https://visualstudio.com/Platform/_git/Catalog/pullrequest/12",
            "ftp://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/12",
            "not a url",
            "",
        ] {
            assert!(
                parse(url).is_err(),
                "{url} should not parse as a pull request link"
            );
        }
    }

    #[test]
    fn rejects_malformed_percent_encoding_and_injected_paths() {
        for url in [
            "https://dev.azure.com/contoso/Platform%2/_git/Catalog/pullrequest/12",
            "https://dev.azure.com/contoso/Platform/_git/Catalog%ZZ/pullrequest/12",
            "https://dev.azure.com/contoso/Platform%2FExtra/_git/Catalog/pullrequest/12",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/1%32",
        ] {
            assert!(parse(url).is_err(), "{url} should not parse");
        }
    }

    #[test]
    fn rejects_hosts_with_ports_or_credentials() {
        for url in [
            "https://user@dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/12",
            "https://dev.azure.com:443/contoso/Platform/_git/Catalog/pullrequest/12",
        ] {
            assert!(parse(url).is_err(), "{url} should not parse");
        }
    }

    #[test]
    fn parses_pipeline_run_links_on_modern_and_legacy_hosts() {
        for url in [
            "https://dev.azure.com/contoso/Platform/_build/results?buildId=8842",
            "https://dev.azure.com/contoso/Platform/_build/results/?buildId=8842&view=logs",
            "https://dev.azure.com/contoso/Platform/_build?buildId=8842",
            "https://contoso.visualstudio.com/Platform/_build/results?buildId=8842",
            "https://contoso.visualstudio.com/DefaultCollection/Platform/_build/results?buildId=8842",
            "https://contoso.visualstudio.com/DefaultCollection/Platform/_build?buildId=8842",
        ] {
            let link = match parse_any(url).unwrap_or_else(|error| panic!("{url}: {error}")) {
                AdoLink::PipelineRun(link) => link,
                other => panic!("{url} parsed as {other:?}"),
            };
            assert_eq!(link.org_name, "contoso");
            let expected_org = if url.contains("visualstudio.com") {
                "https://contoso.visualstudio.com"
            } else {
                "https://dev.azure.com/contoso"
            };
            assert_eq!(link.org_url, expected_org);
            assert_eq!(link.project, "Platform");
            assert_eq!(link.id, 8842);
            assert_eq!(
                link.web_url,
                format!("{expected_org}/Platform/_build/results?buildId=8842")
            );
        }
    }

    #[test]
    fn parses_repository_links_on_modern_and_legacy_hosts() {
        for url in [
            "https://dev.azure.com/contoso/Platform/_git/Catalog",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/",
            "https://dev.azure.com/contoso/Platform/_git/Catalog?path=/src/main.rs",
            "https://contoso.visualstudio.com/Platform/_git/Catalog",
            "https://contoso.visualstudio.com/DefaultCollection/Platform/_git/Catalog",
        ] {
            let link = match parse_any(url).unwrap_or_else(|error| panic!("{url}: {error}")) {
                AdoLink::Repository(link) => link,
                other => panic!("{url} parsed as {other:?}"),
            };
            assert_eq!(link.org_name, "contoso");
            let expected_org = if url.contains("visualstudio.com") {
                "https://contoso.visualstudio.com"
            } else {
                "https://dev.azure.com/contoso"
            };
            assert_eq!(link.project, "Platform");
            assert_eq!(link.repository, "Catalog");
            assert_eq!(
                link.web_url,
                format!("{expected_org}/Platform/_git/Catalog")
            );
        }
    }

    #[test]
    fn parse_any_distinguishes_the_three_link_shapes() {
        assert!(matches!(
            parse_any("https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/12"),
            Ok(AdoLink::PullRequest(_))
        ));
        assert!(matches!(
            parse_any("https://dev.azure.com/contoso/Platform/_git/Catalog"),
            Ok(AdoLink::Repository(_))
        ));
        assert!(matches!(
            parse_any("https://dev.azure.com/contoso/Platform/_build/results?buildId=12"),
            Ok(AdoLink::PipelineRun(_))
        ));
        for url in [
            "https://dev.azure.com/contoso/Platform/_build/results",
            "https://dev.azure.com/contoso/Platform/_build/results?buildId=0",
            "https://dev.azure.com/contoso/Platform/_build/results?buildId=-2",
            "https://dev.azure.com/contoso/Platform/_build/results?definitionId=4",
            "https://dev.azure.com/contoso/Platform/_git/Catalog/branches",
            "https://dev.azure.com/contoso/Platform/_git",
        ] {
            assert!(parse_any(url).is_err(), "{url} should not parse");
        }
    }

    #[test]
    fn parses_deep_links_for_every_supported_target() {
        for (wrapped, expected) in [
            (
                "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
                AdoLink::PullRequest(ok(
                    "https://dev.azure.com/contoso/Platform/_git/Catalog/pullrequest/31915",
                )),
            ),
            (
                "https://dev.azure.com/contoso/Platform/_build/results?buildId=8842",
                AdoLink::PipelineRun(AdoPipelineLink {
                    org_name: "contoso".into(),
                    org_url: "https://dev.azure.com/contoso".into(),
                    project: "Platform".into(),
                    id: 8842,
                    web_url: "https://dev.azure.com/contoso/Platform/_build/results?buildId=8842"
                        .into(),
                }),
            ),
            (
                "https://dev.azure.com/contoso/Platform/_git/Catalog",
                AdoLink::Repository(AdoRepositoryLink {
                    org_name: "contoso".into(),
                    org_url: "https://dev.azure.com/contoso".into(),
                    project: "Platform".into(),
                    repository: "Catalog".into(),
                    web_url: "https://dev.azure.com/contoso/Platform/_git/Catalog".into(),
                }),
            ),
        ] {
            let encoded: String = wrapped
                .chars()
                .map(|c| match c {
                    'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
                    other => format!("%{:02X}", other as u32),
                })
                .collect();
            let link = parse_deep_link(&format!("devbridge://open?url={encoded}"))
                .unwrap_or_else(|error| panic!("{wrapped}: {error}"));
            assert_eq!(link, expected);
            assert_eq!(
                parse_deep_link(wrapped).unwrap(),
                link,
                "raw URLs are accepted for direct launches"
            );
        }
    }

    #[test]
    fn rejects_malformed_deep_links_and_non_devbridge_schemes() {
        for link in [
            "",
            "not a link",
            "myapp://open?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog",
            "devbridge://pr?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog",
            "devbridge://open",
            "devbridge://open?url=",
            "devbridge://open?foo=bar",
            "devbridge://open?url=https%3A%2F%2Fexample.com%2Fnot-a-pr",
            "devbridge://open?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog%ZZ",
        ] {
            assert!(
                parse_deep_link(link).is_err(),
                "{link} should not parse as a DevBridge link"
            );
        }
    }

    #[test]
    fn unwraps_teams_and_outlook_safelinks() {
        let teams = "https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?locale=en-us&url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FErp%2Fpullrequest%2F31938&dest=https%3A%2F%2Fteams.microsoft.com%2Fapi%2Fmt";
        let link = match parse_any(teams).expect("Teams SafeLinks wrapper") {
            AdoLink::PullRequest(link) => link,
            other => panic!("parsed as {other:?}"),
        };
        assert_eq!(link.org_name, "contoso");
        assert_eq!(link.project, "Platform");
        assert_eq!(link.repository, "Erp");
        assert_eq!(link.id, 31938);

        let outlook = "https://eur03.safelinks.protection.outlook.com/?url=https%3A%2F%2Fdev.azure.com%2Fcontoso%2FPlatform%2F_git%2FCatalog%2Fpullrequest%2F7&data=05%7C02%7C";
        let link = match parse_any(outlook).expect("Outlook SafeLinks wrapper") {
            AdoLink::PullRequest(link) => link,
            other => panic!("parsed as {other:?}"),
        };
        assert_eq!(link.org_name, "contoso");
        assert_eq!(link.id, 7);
    }

    #[test]
    fn safelinks_wrappers_only_unwrap_to_azure_devops_targets() {
        for url in [
            "https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?url=https%3A%2F%2Fexample.com%2Fnot-ado",
            "https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?url=javascript%3Aalert(1)",
            "https://teams.public.onecdn.static.microsoft/evergreen-assets/safelinks/2/atp-safelinks.html?locale=en-us",
        ] {
            assert!(parse_any(url).is_err(), "{url} should not parse as ADO");
        }
    }

    #[test]
    fn deep_links_unwrap_safelinks_too() {
        let wrapped = "devbridge://open?url=https%3A%2F%2Fteams.public.onecdn.static.microsoft%2Fevergreen-assets%2Fsafelinks%2F2%2Fatp-safelinks.html%3Furl%3Dhttps%253A%252F%252Fdev.azure.com%252Fcontoso%252FPlatform%252F_git%252FCatalog%252Fpullrequest%252F31915";
        let link = match parse_deep_link(wrapped).expect("wrapped SafeLinks link") {
            AdoLink::PullRequest(link) => link,
            other => panic!("parsed as {other:?}"),
        };
        assert_eq!(link.project, "Platform");
        assert_eq!(link.repository, "Catalog");
        assert_eq!(link.id, 31915);
    }
}
