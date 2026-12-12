//! A compact Markdown handoff for one pull request.
//!
//! The inbox row and the detail header copy this text to the clipboard. It is built only from
//! cached [`PullRequest`] state, so rendering or copying never reaches Azure DevOps.

use crate::model::PullRequest;

/// Longest description excerpt copied with a pull request.
const DESCRIPTION_MAX: usize = 2_000;

/// Format one pull request as Markdown: identity, ownership, cached readiness, the Azure DevOps
/// link and an optional description excerpt.
pub fn pr_markdown(pr: &PullRequest) -> String {
    let title = one_line(&pr.title);
    let title = if title.is_empty() {
        format!("#{}", pr.id)
    } else {
        format!("#{} {title}", pr.id)
    };
    let mut lines = vec![title, String::new()];
    lines.push(format!(
        "{} / {} · {} · {} → {}",
        one_line(&pr.project),
        one_line(&pr.repo),
        one_line(&pr.author),
        one_line(&pr.source),
        one_line(&pr.target)
    ));
    lines.push(String::new());
    lines.push(state_line(pr));
    let link = pr.web_url.trim();
    if !link.is_empty() {
        lines.push(String::new());
        lines.push(link.to_string());
    }
    let description = description_excerpt(&pr.description);
    if !description.is_empty() {
        lines.push(String::new());
        lines.push(description);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The cached status, draft flag, merge readiness and review votes. Nothing is fetched.
fn state_line(pr: &PullRequest) -> String {
    let status = if pr.is_merged() {
        "Merged".to_string()
    } else if pr.is_active() {
        if pr.draft {
            "Active · Draft".to_string()
        } else {
            format!("Active · {}", pr.merge_label())
        }
    } else {
        "Closed".to_string()
    };
    let mut parts = vec![status];
    if !pr.reviewers.is_empty() {
        let approved = pr.approvals();
        let total = pr.reviewers.len();
        parts.push(format!("{approved}/{total} approved"));
        let rejected = pr.reviewers.iter().filter(|r| r.rejected()).count();
        if rejected > 0 {
            parts.push(format!("{rejected} rejected"));
        }
    }
    format!("**Status:** {}", parts.join(" · "))
}

/// Collapse all whitespace runs to one space. Titles, names and branches must stay on the line
/// they belong to even when cached text contains a newline or a tab.
fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalize a description for the handoff and cap it at [`DESCRIPTION_MAX`] characters.
/// Paragraph breaks survive, but trailing spaces, CRLF and long blank runs do not.
fn description_excerpt(value: &str) -> String {
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::new();
    let mut blank = 0;
    for line in normalized.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if blank > 0 {
                out.push('\n');
            }
        }
        out.push_str(line);
        blank = 0;
    }
    truncate_chars(out.trim(), DESCRIPTION_MAX)
}

/// Truncate to at most `max` characters, adding an ellipsis when content was removed.
fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Reviewer;

    fn sample() -> PullRequest {
        PullRequest {
            org_url: "https://dev.azure.com/contoso".into(),
            project: "Platform".into(),
            repo: "GatewayApi".into(),
            id: 31_931,
            title: "fix:  retry\tgateway\ntimeouts".into(),
            description: "First paragraph.\r\n\r\n\r\nSecond   paragraph with   spacing.  ".into(),
            author: "Alex Morgan".into(),
            author_unique: "alex@contoso.com".into(),
            source: "fix/gateway-retry".into(),
            target: "main".into(),
            status: "active".into(),
            merge_status: "succeeded".into(),
            web_url: "https://dev.azure.com/contoso/Platform/_git/GatewayApi/pullrequest/31931"
                .into(),
            reviewers: vec![
                Reviewer {
                    name: "Elena Rossi".into(),
                    unique_name: "elena@contoso.com".into(),
                    vote: 10,
                    required: true,
                    ..Reviewer::default()
                },
                Reviewer {
                    name: "Kenji Sato".into(),
                    unique_name: "kenji@contoso.com".into(),
                    vote: -10,
                    required: false,
                    ..Reviewer::default()
                },
            ],
            ..PullRequest::default()
        }
    }

    #[test]
    fn formats_a_compact_handoff() {
        let markdown = pr_markdown(&sample());
        assert_eq!(
            markdown.lines().next(),
            Some("#31931 fix: retry gateway timeouts")
        );
        assert!(
            markdown.contains("\nPlatform / GatewayApi · Alex Morgan · fix/gateway-retry → main\n")
        );
        assert!(markdown.contains("**Status:** Active · Mergeable · 1/2 approved · 1 rejected"));
        assert!(
            markdown.contains(
                "https://dev.azure.com/contoso/Platform/_git/GatewayApi/pullrequest/31931"
            )
        );
        assert!(
            markdown.contains("First paragraph.\n\nSecond   paragraph with   spacing."),
            "{markdown}"
        );
    }

    #[test]
    fn drafts_merge_states_and_closed_rows_use_cached_readiness() {
        let mut pr = sample();
        pr.draft = true;
        assert!(pr_markdown(&pr).contains("Active · Draft"));
        pr.draft = false;
        pr.merge_status = "conflicts".into();
        assert!(pr_markdown(&pr).contains("Active · Conflicts"));
        pr.status = "completed".into();
        assert!(pr_markdown(&pr).contains("**Status:** Merged"));
        pr.status = "abandoned".into();
        assert!(pr_markdown(&pr).contains("**Status:** Closed"));
    }

    #[test]
    fn description_excerpt_is_capped_and_whitespace_is_normalized() {
        let mut pr = sample();
        pr.description = "x".repeat(5_000);
        let markdown = pr_markdown(&pr);
        let excerpt = markdown.trim_end().rsplit('\n').next().expect("excerpt");
        assert_eq!(excerpt.chars().count(), DESCRIPTION_MAX);
        assert!(excerpt.ends_with('…'));

        pr.description = "  one\ttwo   three  \n\n\n\nfour  ".into();
        let markdown = pr_markdown(&pr);
        assert!(markdown.contains("one\ttwo   three\n\nfour"), "{markdown}");
        assert!(!markdown.contains("\r"));
    }

    #[test]
    fn empty_optional_fields_do_not_leave_fragments() {
        let mut pr = sample();
        pr.title.clear();
        pr.description.clear();
        pr.web_url.clear();
        let markdown = pr_markdown(&pr);
        assert!(markdown.starts_with("#31931\n\n"));
        assert!(!markdown.contains("**Link:**"));
        assert_eq!(markdown.matches("\n\n").count(), 2);
    }
}
