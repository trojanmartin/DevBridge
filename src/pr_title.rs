//! Pull-request title formatting for explicitly linked Jira issues.
//!
//! The prefix and key list are generated, while the descriptive remainder is preserved. Removing
//! every key also removes the prefix so a title never keeps a dangling `feat:`/`fix:`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

static PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(feat|fix)\s*:\s*").expect("valid title prefix regex"));
static KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\s*(?:[,;|]\s*)?\b[A-Z][A-Z0-9]{1,9}-[0-9]{1,9}\b\s*(?:[,;:]\s*)?")
        .expect("valid issue key regex")
});
static EMPTY_BRACKETS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(\s*\)|\[\s*\]|\{\s*\}").expect("valid empty bracket regex"));
static SPACES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid whitespace regex"));

/// Format a pull-request title around the explicit linked Jira keys.
///
/// `issue_types` maps issue keys to Jira issue-type names; Bug selects `fix`, everything else
/// (or missing data) selects `feat`. An existing title prefix wins over inference. The title
/// text between/after old keys is normalized without changing its wording.
pub fn format_title(
    current: &str,
    keys: &[String],
    issue_types: &HashMap<String, String>,
) -> String {
    let current = current.trim();
    let (existing_prefix, body) = PREFIX
        .find(current)
        .map(|prefix| {
            let value = prefix.as_str().trim().trim_end_matches(':').trim();
            let kind = if value.eq_ignore_ascii_case("fix") {
                "fix"
            } else {
                "feat"
            };
            (Some(kind), current[prefix.end()..].trim())
        })
        .unwrap_or((None, current));

    let mut description = KEY.replace_all(body, " ").into_owned();
    loop {
        let next = EMPTY_BRACKETS.replace_all(&description, " ").into_owned();
        if next == description {
            break;
        }
        description = next;
    }
    description = SPACES.replace_all(&description, " ").into_owned();
    let description = description
        .trim()
        .trim_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, ',' | ';' | ':' | '-' | '|' | '/')
        })
        .trim();

    if keys.is_empty() {
        return description.to_string();
    }

    let prefix = existing_prefix.map(str::to_string).unwrap_or_else(|| {
        if keys.iter().any(|key| {
            issue_types
                .get(key)
                .is_some_and(|kind| kind.eq_ignore_ascii_case("Bug"))
        }) {
            "fix".into()
        } else {
            "feat".into()
        }
    });
    let key_list = keys.join(", ");
    if description.is_empty() {
        format!("{prefix}: {key_list}")
    } else {
        format!("{prefix}: {key_list} {description}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, kind)| ((*key).to_string(), (*kind).to_string()))
            .collect()
    }

    #[test]
    fn adds_feat_for_stories_and_fix_for_bugs() {
        let story = types(&[("PROJ-1", "Story")]);
        assert_eq!(
            format_title("Add pagination", &["PROJ-1".into()], &story),
            "feat: PROJ-1 Add pagination"
        );
        let bug = types(&[("PROJ-1", "Bug")]);
        assert_eq!(
            format_title("Retry gateway timeouts", &["PROJ-1".into()], &bug),
            "fix: PROJ-1 Retry gateway timeouts"
        );
    }

    #[test]
    fn preserves_an_existing_prefix_and_replaces_old_keys() {
        let issue_types = types(&[("PROJ-1", "Story"), ("PROJ-2", "Bug"), ("PROJ-3", "Story")]);
        assert_eq!(
            format_title(
                "fix: PROJ-1, PROJ-2 Add retries",
                &["PROJ-1".into(), "PROJ-3".into()],
                &issue_types
            ),
            "fix: PROJ-1, PROJ-3 Add retries"
        );
        assert_eq!(
            format_title(
                "feat: PROJ-1 Add pagination",
                &["PROJ-1".into(), "PROJ-2".into()],
                &issue_types
            ),
            "feat: PROJ-1, PROJ-2 Add pagination"
        );
    }

    #[test]
    fn bug_wins_when_several_issues_infer_the_prefix() {
        let issue_types = types(&[("PROJ-1", "Story"), ("PROJ-2", "Bug")]);
        assert_eq!(
            format_title(
                "Add pagination",
                &["PROJ-1".into(), "PROJ-2".into()],
                &issue_types
            ),
            "fix: PROJ-1, PROJ-2 Add pagination"
        );
    }

    #[test]
    fn removing_every_key_removes_the_prefix_and_keeps_description() {
        let empty = HashMap::new();
        assert_eq!(
            format_title("fix: PROJ-1, PROJ-2 Retry: gateway, timeouts", &[], &empty),
            "Retry: gateway, timeouts"
        );
        assert_eq!(
            format_title("feat: PROJ-1 Add pagination (PROJ-1)", &[], &empty),
            "Add pagination"
        );
        assert_eq!(
            format_title("fix: PROJ-1 Retry gateway timeouts", &[], &empty),
            "Retry gateway timeouts"
        );
    }

    #[test]
    fn cleans_punctuation_around_removed_keys() {
        let empty = HashMap::new();
        assert_eq!(
            format_title("PROJ-1, PROJ-2: Add pagination", &[], &empty),
            "Add pagination"
        );
        assert_eq!(
            format_title("Add pagination - PROJ-1;", &[], &empty),
            "Add pagination"
        );
        assert_eq!(
            format_title("Add [PROJ-1] pagination", &[], &empty),
            "Add pagination"
        );
    }

    #[test]
    fn inserts_keys_without_damaging_existing_description() {
        let story = types(&[("PROJ-9", "Story")]);
        assert_eq!(
            format_title(
                "Add pagination: cursor + tokens",
                &["PROJ-9".into()],
                &story
            ),
            "feat: PROJ-9 Add pagination: cursor + tokens"
        );
        assert_eq!(
            format_title("feat:PROJ-1 Add pagination", &["PROJ-1".into()], &story),
            "feat: PROJ-1 Add pagination"
        );
        assert_eq!(format_title("", &["PROJ-9".into()], &story), "feat: PROJ-9");
    }

    #[test]
    fn empty_keys_without_description_returns_empty_text() {
        assert_eq!(format_title("feat: PROJ-1", &[], &HashMap::new()), "");
    }
}
