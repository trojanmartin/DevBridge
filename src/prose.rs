//! Inline prose decoration shared by every rendered Markdown body.
//!
//! Comment bodies, pull-request descriptions and repository READMEs render links as rounded
//! pills and decorate Jira keys, pull-request numbers and cached `@mentions` inline. Everything
//! here is a pure function of the text plus cached state: rendering never fetches, writes or
//! starts a worker. Tokens that cannot be resolved from cached data are left as plain text.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::LazyLock;

use regex::Regex;
use rune::{Color, El, InlineAlign, InlineBox, PillStyle, TextStyle, Tx, row, text};
use rune_kit::{
    InlineBoxItem, InlineDecorations, InlineTextCtx, Markdown, MarkdownStyle, MissingImage,
};

use crate::model::{PullRequest, external_web_url};
use crate::state::State;

static JIRA_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b[A-Z][A-Z0-9]{1,9}-[0-9]{1,9}\b").expect("valid Jira token regex")
});
static PR_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"#[0-9]{1,9}\b").expect("valid pull-request token regex"));

/// One resolved inline token, in byte offsets of the rendered Markdown block.
#[derive(Clone, Debug)]
pub enum ProseToken {
    /// A cached Jira issue key and its web URL.
    Jira { key: String, url: String },
    /// A cached pull request in the same organization and project.
    Pr { id: i64, pr: Box<PullRequest> },
    /// A display name known from the surrounding pull-request state.
    Mention { name: String },
}

/// A resolved token plus the byte range it occupies in one Markdown inline block.
#[derive(Clone, Debug)]
pub struct ProseHit {
    pub range: std::ops::Range<usize>,
    pub token: ProseToken,
}

/// The cached identities a Markdown body may link to. Build it once per surface render; every
/// lookup is in-memory and never starts work.
#[derive(Clone, Debug, Default)]
pub struct ProseLinks {
    jira: HashMap<String, String>,
    prs: HashMap<i64, PullRequest>,
    /// Display names sorted longest first so `@Alex Morgan` wins over `@Alex`.
    mentions: Vec<String>,
    revision: u64,
}

impl ProseLinks {
    /// Build from cached issues, pull requests and known display names. The first pull request
    /// seen for an id wins, so callers pass same-repository rows before the rest of the project.
    pub fn new(
        jira: impl IntoIterator<Item = (String, String)>,
        prs: impl IntoIterator<Item = PullRequest>,
        mentions: impl IntoIterator<Item = String>,
    ) -> Self {
        let mut links = ProseLinks::default();
        for (key, url) in jira {
            let key = key.trim().to_ascii_uppercase();
            let url = url.trim();
            if !key.is_empty() && !url.is_empty() {
                links.jira.entry(key).or_insert_with(|| url.to_string());
            }
        }
        for pr in prs {
            links.prs.entry(pr.id).or_insert(pr);
        }
        for name in mentions {
            let name = name.trim();
            if !name.is_empty() {
                links.mentions.push(name.to_string());
            }
        }
        links.mentions.sort_by(|a, b| {
            b.chars()
                .count()
                .cmp(&a.chars().count())
                .then_with(|| a.cmp(b))
        });
        links.mentions.dedup();
        links.revision = links.hash_revision();
        links
    }

    fn hash_revision(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let mut jira: Vec<(&String, &String)> = self.jira.iter().collect();
        jira.sort_unstable();
        jira.hash(&mut hasher);
        let mut prs: Vec<(i64, String, String)> = self
            .prs
            .iter()
            .map(|(id, pr)| (*id, pr.org_url.clone(), pr.project.clone()))
            .collect();
        prs.sort_unstable();
        prs.hash(&mut hasher);
        self.mentions.hash(&mut hasher);
        hasher.finish()
    }

    /// Resolve every token in `text` that lies in `runs` (plain prose outside links and code).
    /// The result is sorted by start offset and never contains overlapping tokens.
    pub fn hits(&self, text: &str, runs: &[std::ops::Range<usize>]) -> Vec<ProseHit> {
        let mut hits: Vec<ProseHit> = Vec::new();
        for run in runs {
            let Some(slice) = text.get(run.clone()) else {
                continue;
            };
            for found in JIRA_TOKEN.find_iter(slice) {
                let key = found.as_str().to_ascii_uppercase();
                let Some(url) = self.jira.get(&key) else {
                    continue;
                };
                hits.push(ProseHit {
                    range: run.start + found.start()..run.start + found.end(),
                    token: ProseToken::Jira {
                        key,
                        url: url.clone(),
                    },
                });
            }
            for found in PR_TOKEN.find_iter(slice) {
                let start = run.start + found.start();
                if start > 0
                    && text[..start]
                        .chars()
                        .next_back()
                        .is_some_and(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '&' | '#'))
                {
                    continue;
                }
                let Ok(id) = found.as_str()[1..].parse::<i64>() else {
                    continue;
                };
                let Some(pr) = self.prs.get(&id) else {
                    continue;
                };
                hits.push(ProseHit {
                    range: start..run.start + found.end(),
                    token: ProseToken::Pr {
                        id,
                        pr: Box::new(pr.clone()),
                    },
                });
            }
            for name in &self.mentions {
                let needle = format!("@{name}");
                for (offset, _) in slice.match_indices(&needle) {
                    let start = run.start + offset;
                    let end = start + needle.len();
                    if start > 0
                        && text[..start]
                            .chars()
                            .next_back()
                            .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
                    {
                        continue;
                    }
                    if text[end..]
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
                    {
                        continue;
                    }
                    hits.push(ProseHit {
                        range: start..end,
                        token: ProseToken::Mention { name: name.clone() },
                    });
                }
            }
        }
        hits.sort_by(|a, b| {
            a.range
                .start
                .cmp(&b.range.start)
                .then_with(|| token_rank(&a.token).cmp(&token_rank(&b.token)))
                .then_with(|| b.range.end.cmp(&a.range.end))
        });
        let mut out: Vec<ProseHit> = Vec::with_capacity(hits.len());
        let mut last_end = 0usize;
        for hit in hits {
            if hit.range.start >= last_end && hit.range.start < hit.range.end {
                last_end = hit.range.end;
                out.push(hit);
            }
        }
        out
    }

    /// Build one block's inline decorations from already-resolved hits.
    fn decorations(
        &self,
        paint: &ProsePaint,
        hits: &[ProseHit],
        key_prefix: &str,
    ) -> InlineDecorations {
        let mut out = InlineDecorations::new();
        for hit in hits {
            match &hit.token {
                ProseToken::Jira { key, url } => {
                    let url = url.clone();
                    let label = key.clone();
                    let key = format!("{key_prefix}-jira-{key}-{}", hit.range.start);
                    out.push_inline_box(
                        InlineBoxItem::replace(
                            hit.range.clone(),
                            paint.slot(&label),
                            paint.chip(
                                &key,
                                &label,
                                paint.jira,
                                move |_: &mut State, tx: &mut Tx| {
                                    let _ = tx.open_url(&external_web_url(&url));
                                },
                            ),
                        )
                        .a11y_exclude_replaced(true),
                    );
                }
                ProseToken::Pr { id, pr } => {
                    let pr = pr.clone();
                    let label = format!("#{id}");
                    let key = format!("{key_prefix}-pr-{id}-{}", hit.range.start);
                    out.push_inline_box(
                        InlineBoxItem::replace(
                            hit.range.clone(),
                            paint.slot(&label),
                            paint.chip(&key, &label, paint.pr, move |s: &mut State, _: &mut Tx| {
                                s.open_pr(&pr)
                            }),
                        )
                        .a11y_exclude_replaced(true),
                    );
                }
                ProseToken::Mention { name } => {
                    let label = format!("@{name}");
                    let slug: String = name
                        .chars()
                        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
                        .collect();
                    let key = format!("{key_prefix}-mention-{slug}-{}", hit.range.start);
                    out.push_inline_box(
                        InlineBoxItem::replace(
                            hit.range.clone(),
                            paint.slot(&label),
                            paint.mention_chip(&key, &label),
                        )
                        .a11y_exclude_replaced(true),
                    );
                }
            }
        }
        out
    }
}

fn token_rank(token: &ProseToken) -> u8 {
    match token {
        ProseToken::Jira { .. } => 0,
        ProseToken::Pr { .. } => 1,
        ProseToken::Mention { .. } => 2,
    }
}

/// Owned colours and fonts for inline prose; independent of the borrowed [`Kit`] so the render
/// hook can live in `'static` Markdown callbacks.
#[derive(Clone, Copy)]
pub struct ProsePaint {
    pill: PillStyle,
    jira: ChipPaint,
    pr: ChipPaint,
    mention_fg: Color,
    mention_bg: Color,
    mention_ring: Color,
    font: TextStyle,
    revision: u64,
}

/// Colours of one inline token chip.
#[derive(Clone, Copy)]
struct ChipPaint {
    fg: Color,
    bg: Color,
    ring: Color,
}

impl ProsePaint {
    pub fn from_kit(k: &rune_kit::Kit) -> Self {
        let jira = ChipPaint {
            fg: k.c.text_accent,
            bg: k.c.layer_03,
            ring: k.c.border_strong,
        };
        let pr = ChipPaint {
            fg: k.c.text_base,
            bg: k.c.layer_03,
            ring: k.c.border_strong,
        };
        let pill = PillStyle::new()
            .bg(k.c.layer_03)
            .fg(k.c.text_accent)
            .ring(k.c.border_strong, 1.0)
            .radius(999.0);
        let mention_fg = k.c.text_accent;
        let mention_bg = k.c.layer_03;
        let mention_ring = k.c.border_strong;
        let font = TextStyle::new(k.ty.small.size, 600.0);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for color in [
            jira.fg,
            jira.bg,
            jira.ring,
            pr.fg,
            pr.bg,
            pr.ring,
            mention_fg,
            mention_bg,
            mention_ring,
        ] {
            for channel in [color.r, color.g, color.b, color.a] {
                channel.to_bits().hash(&mut hasher);
            }
        }
        font.hash(&mut hasher);
        ProsePaint {
            pill,
            jira,
            pr,
            mention_fg,
            mention_bg,
            mention_ring,
            font,
            revision: hasher.finish(),
        }
    }

    fn slot(&self, label: &str) -> InlineBox {
        let width = rune::text::measure(label, &[], self.font, None).0;
        let height = self.font.size + 6.0;
        InlineBox::new((width + 14.0).max(20.0), height).align(InlineAlign::TextCenter)
    }

    fn mention_chip(&self, key: &str, label: &str) -> El {
        row()
            .key(key.to_string())
            .role("text")
            .label(label.to_string())
            .center()
            .radius(999.0)
            .fill(self.mention_bg)
            .border(1.0, self.mention_ring)
            .child(
                text(label.to_string())
                    .font(self.font)
                    .color(self.mention_fg),
            )
    }

    fn chip(
        &self,
        key: &str,
        label: &str,
        colors: ChipPaint,
        press: impl Fn(&mut State, &mut Tx) + 'static,
    ) -> El {
        row()
            .key(key.to_string())
            .role("button")
            .label(label.to_string())
            .focusable(true)
            .center()
            .radius(999.0)
            .fill(colors.bg)
            .border(1.0, colors.ring)
            .on_press(press)
            .child(text(label.to_string()).font(self.font).color(colors.fg))
    }
}

/// The Markdown builder shared by comment bodies, PR descriptions and READMEs: links render as
/// pills (no favicon lookup) and inline tokens decorate as chips or mention badges.
pub fn markdown(
    k: &rune_kit::Kit,
    body: impl Into<String>,
    links: &ProseLinks,
    key_prefix: &str,
) -> Markdown {
    let paint = ProsePaint::from_kit(k);
    let links: Rc<ProseLinks> = Rc::new(links.clone());
    let decorate = links.clone();
    let prefix = key_prefix.to_string();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (links.revision, paint.revision, key_prefix).hash(&mut hasher);
    let revision = hasher.finish();
    let pill = paint.pill;
    Markdown::new(body)
        .link_pill(move |_url| Some((pill, None)))
        .link_pill_key(paint.revision)
        .on_inline_text(move |ctx: &InlineTextCtx<'_>, text: &str| {
            let runs = ctx.plain_runs();
            let hits = decorate.hits(text, &runs);
            if hits.is_empty() {
                InlineDecorations::new()
            } else {
                decorate.decorations(&paint, &hits, &prefix)
            }
        })
        .on_inline_text_key(revision)
}

/// Normalize a GitHub release body before rendering it with the shared Markdown renderer.
/// Release notes keep headings, list markers, emphasis and links; legacy bullet glyph lines are
/// converted to standard Markdown list items so older releases use the same spacing.
pub fn normalize_release_notes(body: &str) -> String {
    body.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix('•') {
                let indent = &line[..line.len() - trimmed.len()];
                format!("{indent}- {}", rest.trim_start())
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Apply the app's body style to a prose Markdown body. Kept separate so each surface can choose
/// its own typography while sharing the inline decoration rules.
pub fn styled(
    k: &rune_kit::Kit,
    body: impl Into<String>,
    links: &ProseLinks,
    key_prefix: &str,
) -> Markdown {
    let style = MarkdownStyle::from_kit(k).body_font(k.ty.text_small);
    markdown(k, body, links, key_prefix).style(style)
}

/// Like [`styled`], but hides Markdown images so a caller can render bounded inline image
/// previews (with loading/error fallbacks) directly beneath the prose instead of showing the
/// renderer's broken-image placeholder.
pub fn styled_hiding_images(
    k: &rune_kit::Kit,
    body: impl Into<String>,
    links: &ProseLinks,
    key_prefix: &str,
) -> Markdown {
    styled(k, body, links, key_prefix).missing_image(MissingImage::Hidden)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PullRequest;

    fn pr(id: i64, repo: &str) -> PullRequest {
        PullRequest {
            id,
            repo: repo.into(),
            project: "Platform".into(),
            org_url: "https://dev.azure.com/contoso".into(),
            ..PullRequest::default()
        }
    }

    fn links() -> ProseLinks {
        ProseLinks::new(
            [(
                "PROJ-41851".into(),
                "https://example/browse/PROJ-41851".into(),
            )],
            [pr(31915, "Catalog"), pr(31931, "GatewayApi")],
            ["Alex Morgan".into(), "Alex".into(), "Sam Lee".into()],
        )
    }

    fn kinds(text: &str, links: &ProseLinks) -> Vec<(String, String)> {
        let all = 0..text.len();
        links
            .hits(text, std::slice::from_ref(&all))
            .into_iter()
            .map(|hit| {
                let source = text[hit.range.clone()].to_string();
                let kind = match hit.token {
                    ProseToken::Jira { .. } => "jira",
                    ProseToken::Pr { .. } => "pr",
                    ProseToken::Mention { .. } => "mention",
                };
                (kind.into(), source)
            })
            .collect()
    }

    #[test]
    fn resolves_cached_jira_prs_and_mentions_and_leaves_unknown_tokens_plain() {
        let links = links();
        assert_eq!(
            kinds(
                "Fixes PROJ-41851 and #31915 for @Alex Morgan, then PROJ-99999 #99999 @Nobody.",
                &links
            ),
            vec![
                ("jira".into(), "PROJ-41851".into()),
                ("pr".into(), "#31915".into()),
                ("mention".into(), "@Alex Morgan".into()),
            ]
        );
    }

    #[test]
    fn longest_mention_wins_and_boundaries_reject_email_like_runs() {
        let links = links();
        assert_eq!(
            kinds("Thanks @Alex Morgan and @Alex!", &links),
            vec![
                ("mention".into(), "@Alex Morgan".into()),
                ("mention".into(), "@Alex".into()),
            ]
        );
        assert!(kinds("mail alex@Alex Morgan", &links).is_empty());
        assert!(kinds("@Alexandra", &links).is_empty());
    }

    #[test]
    fn jira_matches_case_insensitively_and_pr_tokens_reject_larger_numbers() {
        let links = links();
        assert_eq!(
            kinds("proj-41851 and #31915, not #319150 or &#31915;", &links)
                .into_iter()
                .map(|(kind, text)| (kind, text.to_ascii_uppercase()))
                .collect::<Vec<_>>(),
            vec![
                ("jira".into(), "PROJ-41851".into()),
                ("pr".into(), "#31915".into()),
            ]
        );
    }

    #[test]
    fn hits_skip_code_and_link_ranges_supplied_by_the_renderer() {
        let links = links();
        let text = "`PROJ-41851` and [PROJ-41851](https://example)";
        // `` `PROJ-41851` `` is 0..13, the link label starts after " and [".
        let link_start = text.find("[PROJ").unwrap() + 1;
        let runs = [
            0..0,
            14..19,
            link_start + "PROJ-41851".len() + 2..text.len(),
        ];
        assert!(links.hits(text, &runs).is_empty());
    }
}
