//! Bounded Markdown image extraction and Azure DevOps pull-request attachment recognition.
//!
//! Pull-request descriptions and review comments can reference images pasted into Azure DevOps.
//! Those images are stored as pull-request attachments and served through the authenticated REST
//! endpoint `GET /{project}/_apis/git/repositories/{repositoryId}/pullRequests/{id}/attachments/{file}`.
//! Everything in this module is pure: extraction, URL validation and attachment matching never
//! touch the network or cache. Rendering hides Markdown images and draws the bounded previews
//! from state supplied by the poll-driven worker.

use reqwest::Url;

use crate::comments::PrThread;
use crate::diff;
use crate::model::PullRequest;

/// At most this many images are previewed beneath one pull-request description or comment body.
pub const MAX_INLINE_IMAGES_PER_CARD: usize = 4;
/// At most this many images are previewed across one review thread.
pub const MAX_INLINE_IMAGES_PER_THREAD: usize = 4;
/// At most this many distinct images are fetched for one pull request.
pub const MAX_INLINE_IMAGES_PER_PR: usize = 12;
/// Longest accepted image URL; keeps Markdown parsing and request logging bounded.
pub const MAX_IMAGE_URL_CHARS: usize = 2_048;
/// Longest alt text kept for an inline image label.
pub const MAX_IMAGE_ALT_CHARS: usize = 160;

/// One Markdown image reference (`![alt](src "title")`), in source order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownImage {
    pub alt: String,
    pub url: String,
}

/// One image gathered from a pull request description or review comment for the read-only gallery
/// in Review details. `source` names where it was referenced without exposing raw URLs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrGalleryImage {
    pub alt: String,
    pub url: String,
    pub source: String,
}

/// A recognized Azure DevOps pull-request attachment that can be fetched through the
/// authenticated REST provider. `project` and `repository` are taken from the URL path because
/// Azure DevOps writes project and repository GUIDs into pasted-image Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrAttachmentImage {
    pub url: String,
    pub project: String,
    pub repository: String,
    pub pull_request_id: i64,
    pub file_name: String,
}

/// Extract up to `limit` distinct HTTP(S) Markdown images from `markdown`. Fenced code blocks,
/// inline code spans, escaped `!` markers and malformed image tags are ignored. Image syntax must
/// close on the same line, and URLs are bounded and stripped of surrounding whitespace.
pub fn extract_markdown_images(markdown: &str, limit: usize) -> Vec<MarkdownImage> {
    if limit == 0 {
        return Vec::new();
    }
    let mut images: Vec<MarkdownImage> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut fence: Option<(char, usize)> = None;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some((fence_char, fence_len)) = fence {
            if is_fence_marker(trimmed, fence_char, fence_len) {
                fence = None;
            }
            continue;
        }
        if let Some((ch, len)) = fence_start(trimmed) {
            fence = Some((ch, len));
            continue;
        }
        parse_line_images(line, limit, &mut seen, &mut images);
        if images.len() >= limit {
            break;
        }
    }
    images
}

fn is_fence_marker(line: &str, ch: char, min_len: usize) -> bool {
    let count = line
        .chars()
        .take_while(|candidate| *candidate == ch)
        .count();
    count >= min_len && line[count..].trim().is_empty()
}

fn fence_start(line: &str) -> Option<(char, usize)> {
    for ch in ['`', '~'] {
        let count = line
            .chars()
            .take_while(|candidate| *candidate == ch)
            .count();
        if count >= 3 {
            return Some((ch, count));
        }
    }
    None
}

fn parse_line_images(
    line: &str,
    limit: usize,
    seen: &mut std::collections::HashSet<String>,
    images: &mut Vec<MarkdownImage>,
) {
    let mut index = 0usize;
    while index < line.len() && images.len() < limit {
        let rest = &line[index..];
        if rest.starts_with('`') {
            let ticks = rest.chars().take_while(|ch| *ch == '`').count();
            let marker: String = std::iter::repeat_n('`', ticks).collect();
            if let Some(close) = rest[ticks..].find(&marker) {
                index += ticks + close + ticks;
            } else {
                index += ticks;
            }
            continue;
        }
        if rest.starts_with("![") && !escaped_at(line, index) {
            match parse_image_at(line, index) {
                Some((image, next)) => {
                    if seen.insert(image.url.clone()) {
                        images.push(image);
                    }
                    index = next;
                    continue;
                }
                None => {
                    index += 1;
                    continue;
                }
            }
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        index += ch.len_utf8();
    }
}

fn escaped_at(line: &str, index: usize) -> bool {
    let bytes = &line.as_bytes()[..index];
    let mut backslashes = 0usize;
    for byte in bytes.iter().rev() {
        if *byte == b'\\' {
            backslashes += 1;
        } else {
            break;
        }
    }
    backslashes % 2 == 1
}

fn parse_image_at(line: &str, start: usize) -> Option<(MarkdownImage, usize)> {
    let mut index = start + 2;
    let alt_start = index;
    let mut bracket_depth = 0usize;
    let bytes = line.as_bytes();
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => {
                index = (index + 2).min(bytes.len());
                continue;
            }
            b'[' => bracket_depth += 1,
            b']' if bracket_depth == 0 => break,
            b']' => bracket_depth -= 1,
            _ => {}
        }
        index += 1;
    }
    if index >= bytes.len() || bytes[index] != b']' {
        return None;
    }
    let alt = line[alt_start..index].trim().to_string();
    index += 1;
    if index >= bytes.len() || bytes[index] != b'(' {
        return None;
    }
    index += 1;
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
        index += 1;
    }
    if index >= bytes.len() {
        return None;
    }
    let url = if bytes[index] == b'<' {
        let url_start = index + 1;
        index = url_start;
        while index < bytes.len() && bytes[index] != b'>' {
            if bytes[index] == b'\\' && index + 1 < bytes.len() {
                index += 2;
                continue;
            }
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        let url = line[url_start..index].to_string();
        index += 1;
        url
    } else {
        let url_start = index;
        let mut parens = 0usize;
        while index < bytes.len() {
            match bytes[index] {
                b'\\' if index + 1 < bytes.len() => {
                    index += 2;
                    continue;
                }
                b'(' => parens += 1,
                b')' if parens == 0 => break,
                b')' => parens -= 1,
                b' ' | b'\t' => break,
                _ => {}
            }
            index += 1;
        }
        line[url_start..index].to_string()
    };
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
        index += 1;
    }
    if index < bytes.len() && matches!(bytes[index], b'"' | b'\'' | b'(') {
        let open = bytes[index];
        let close = if open == b'(' { b')' } else { open };
        index += 1;
        while index < bytes.len() && bytes[index] != close {
            if bytes[index] == b'\\' && index + 1 < bytes.len() {
                index += 2;
                continue;
            }
            index += 1;
        }
        if index >= bytes.len() {
            return None;
        }
        index += 1;
        while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
            index += 1;
        }
    }
    if index >= bytes.len() || bytes[index] != b')' {
        return None;
    }
    index += 1;
    let url = normalize_image_url(&unescape_markdown(&url))?;
    let alt: String = unescape_markdown(&alt)
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_IMAGE_ALT_CHARS)
        .collect();
    Some((MarkdownImage { alt, url }, index))
}

fn unescape_markdown(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out.replace("&amp;", "&")
}

fn normalize_image_url(raw: &str) -> Option<String> {
    let url = raw.trim();
    if url.is_empty()
        || url.chars().count() > MAX_IMAGE_URL_CHARS
        || url.chars().any(char::is_control)
    {
        return None;
    }
    let parsed = Url::parse(url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    parsed.host_str()?;
    Some(parsed.to_string())
}

/// Recognize a pasted Azure DevOps pull-request attachment URL for `pr`. Returns `None` for any
/// other image (external hosts, another organization or pull request, non-image attachments or
/// unexpected URL shapes), so callers skip authenticated fetching and can open it externally.
pub fn parse_pr_attachment(url: &str, pr: &PullRequest) -> Option<PrAttachmentImage> {
    let image_url = Url::parse(url.trim()).ok()?;
    if image_url.scheme() != "https"
        || !image_url.username().is_empty()
        || image_url.password().is_some()
    {
        return None;
    }
    let current_org = Url::parse(pr.org_url.trim()).ok()?;
    let org = ado_org_identity(&current_org)?;
    if ado_org_identity(&image_url)? != org {
        return None;
    }
    let segments: Vec<String> = image_url
        .path_segments()?
        .map(percent_decode)
        .collect::<Option<Vec<_>>>()?;
    let apis_index = segments
        .iter()
        .position(|segment| segment.eq_ignore_ascii_case("_apis"))?;
    let expected_prefix = if image_url
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("dev.azure.com"))
    {
        2
    } else {
        1
    };
    if apis_index != expected_prefix || segments.len() != apis_index + 8 {
        return None;
    }
    let project = segments.get(apis_index - 1)?.trim();
    let tail = &segments[apis_index + 1..];
    if !tail[0].eq_ignore_ascii_case("git")
        || !tail[1].eq_ignore_ascii_case("repositories")
        || !tail[3].eq_ignore_ascii_case("pullRequests")
        || !tail[5].eq_ignore_ascii_case("attachments")
    {
        return None;
    }
    let repository = tail[2].trim();
    let pull_request_id = tail[4].parse::<i64>().ok()?;
    let file_name = tail[6].trim();
    if project.is_empty()
        || repository.is_empty()
        || project.len() > 200
        || repository.len() > 200
        || file_name.is_empty()
        || file_name.len() > 200
        || file_name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
        || pull_request_id != pr.id
        || !diff::is_image_path(file_name)
    {
        return None;
    }
    Some(PrAttachmentImage {
        url: url.trim().to_string(),
        project: project.to_string(),
        repository: repository.to_string(),
        pull_request_id,
        file_name: file_name.to_string(),
    })
}

/// Collect the distinct supported pull-request attachment images referenced by the description
/// (up to [`MAX_INLINE_IMAGES_PER_CARD`]) and review-comment threads (up to
/// [`MAX_INLINE_IMAGES_PER_THREAD`] per thread), capped at [`MAX_INLINE_IMAGES_PER_PR`] overall.
/// Unsupported external images are skipped here and opened externally by the UI.
pub fn collect_pr_attachments(pr: &PullRequest, threads: &[&PrThread]) -> Vec<PrAttachmentImage> {
    fn add_body(
        pr: &PullRequest,
        body: &str,
        limit: usize,
        out: &mut Vec<PrAttachmentImage>,
        seen: &mut std::collections::HashSet<String>,
        used: &mut usize,
    ) {
        for image in extract_markdown_images(body, limit) {
            if out.len() >= MAX_INLINE_IMAGES_PER_PR {
                break;
            }
            *used += 1;
            let Some(target) = parse_pr_attachment(&image.url, pr) else {
                continue;
            };
            if seen.insert(target.url.clone()) {
                out.push(target);
            }
        }
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut used = 0usize;
    add_body(
        pr,
        &pr.description,
        MAX_INLINE_IMAGES_PER_CARD,
        &mut out,
        &mut seen,
        &mut used,
    );
    for thread in threads {
        let mut thread_used = 0usize;
        for comment in &thread.comments {
            if out.len() >= MAX_INLINE_IMAGES_PER_PR || thread_used >= MAX_INLINE_IMAGES_PER_THREAD
            {
                break;
            }
            add_body(
                pr,
                comment.body(),
                MAX_INLINE_IMAGES_PER_THREAD - thread_used,
                &mut out,
                &mut seen,
                &mut thread_used,
            );
        }
    }
    out
}

/// Gather the bounded image references shown in Review details, in description-then-comment
/// order. The same per-card, per-thread and overall limits as attachment fetching apply, and
/// repeated URLs appear once. External images stay in the list so they can still open in the
/// browser; nothing here touches the network or an image cache.
pub fn collect_pr_gallery_images(pr: &PullRequest, threads: &[&PrThread]) -> Vec<PrGalleryImage> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |image: MarkdownImage, source: String, out: &mut Vec<PrGalleryImage>| {
        if out.len() >= MAX_INLINE_IMAGES_PER_PR || !seen.insert(image.url.clone()) {
            return;
        }
        out.push(PrGalleryImage {
            alt: image.alt,
            url: image.url,
            source,
        });
    };
    for image in extract_markdown_images(&pr.description, MAX_INLINE_IMAGES_PER_CARD) {
        add(image, "Description".into(), &mut out);
    }
    for thread in threads {
        if out.len() >= MAX_INLINE_IMAGES_PER_PR {
            break;
        }
        let mut thread_used = 0usize;
        for comment in &thread.comments {
            if out.len() >= MAX_INLINE_IMAGES_PER_PR || thread_used >= MAX_INLINE_IMAGES_PER_THREAD
            {
                break;
            }
            let images =
                extract_markdown_images(comment.body(), MAX_INLINE_IMAGES_PER_THREAD - thread_used);
            thread_used += images.len();
            let source = format!("Comment by {}", comment.author_name());
            for image in images {
                if out.len() >= MAX_INLINE_IMAGES_PER_PR {
                    break;
                }
                add(image, source.clone(), &mut out);
            }
        }
    }
    out
}

fn ado_org_identity(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host == "dev.azure.com" {
        let first = url.path_segments()?.next()?;
        let org = percent_decode(first)?;
        let org = org.trim();
        (!org.is_empty()).then(|| org.to_ascii_lowercase())
    } else if let Some(org) = host.strip_suffix(".visualstudio.com") {
        (!org.is_empty() && !org.contains('.')).then(|| org.to_string())
    } else {
        None
    }
}

fn percent_decode(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = *bytes.get(index + 1)?;
            let low = *bytes.get(index + 2)?;
            let hex = |byte: u8| -> Option<u8> {
                match byte {
                    b'0'..=b'9' => Some(byte - b'0'),
                    b'a'..=b'f' => Some(byte - b'a' + 10),
                    b'A'..=b'F' => Some(byte - b'A' + 10),
                    _ => None,
                }
            };
            out.push((hex(high)? << 4) | hex(low)?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pr() -> PullRequest {
        PullRequest {
            org_url: "https://dev.azure.com/contoso".into(),
            project: "Platform".into(),
            repo: "Catalog".into(),
            id: 31_915,
            ..PullRequest::default()
        }
    }

    #[test]
    fn extracts_markdown_images_and_skips_code_and_unsafe_urls() {
        let markdown = "Before ![shot](https://dev.azure.com/contoso/P/_apis/git/repositories/R/pullRequests/31915/attachments/a.png \"Title\") after\n\
            `![inline](https://example.test/inline.png)`\n\
            ```md\n![fenced](https://example.test/fenced.png)\n```\n\
            ![angle](<https://example.test/angle image.png>)\n\
            ![parens](https://example.test/a_(b).png)\n\
            ![bad](javascript:alert(1))\n\
            ![relative](docs/local.png)\n\
            \\![escaped](https://example.test/escaped.png)\n\
            ![again](https://dev.azure.com/contoso/P/_apis/git/repositories/R/pullRequests/31915/attachments/a.png)";
        let images = extract_markdown_images(markdown, 10);
        assert_eq!(images.len(), 3);
        assert_eq!(
            images[0].url,
            "https://dev.azure.com/contoso/P/_apis/git/repositories/R/pullRequests/31915/attachments/a.png"
        );
        assert_eq!(images[0].alt, "shot");
        assert_eq!(images[1].url, "https://example.test/angle%20image.png");
        assert_eq!(images[2].url, "https://example.test/a_(b).png");
    }

    #[test]
    fn extraction_dedupes_and_honors_the_limit() {
        let markdown = (0..8)
            .map(|index| format!("![image {index}](https://example.test/{index}.png)"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(extract_markdown_images(&markdown, 3).len(), 3);
        assert!(extract_markdown_images(&markdown, 0).is_empty());
        let repeated = "![a](https://example.test/a.png) ![b](https://example.test/a.png)";
        assert_eq!(extract_markdown_images(repeated, 4).len(), 1);
        assert!(extract_markdown_images("![x](https://example.test/x.png", 4).is_empty());
        assert!(extract_markdown_images("![x](https://example.test/x.png \"open)", 4).is_empty());
    }

    #[test]
    fn recognizes_only_this_pull_requests_ado_attachment_urls() {
        let pr = test_pr();
        let attachment = "https://dev.azure.com/contoso/proj-guid/_apis/git/repositories/repo-guid/pullRequests/31915/attachments/123e4567-e89b-12d3-a456-426614174000.png?api-version=7.1";
        let parsed = parse_pr_attachment(attachment, &pr).expect("ado attachment");
        assert_eq!(parsed.project, "proj-guid");
        assert_eq!(parsed.repository, "repo-guid");
        assert_eq!(parsed.pull_request_id, 31_915);
        assert_eq!(parsed.file_name, "123e4567-e89b-12d3-a456-426614174000.png");

        let legacy = "https://contoso.visualstudio.com/Platform/_apis/git/repositories/Catalog/pullRequests/31915/attachments/error%20shot.PNG";
        let parsed = parse_pr_attachment(legacy, &pr).expect("legacy host attachment");
        assert_eq!(parsed.file_name, "error shot.PNG");

        for rejected in [
            "https://dev.azure.com/other/Platform/_apis/git/repositories/Catalog/pullRequests/31915/attachments/a.png",
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/999/attachments/a.png",
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/31915/attachments/a.txt",
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/31915/attachments/a%2Fb.png",
            "https://example.test/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/31915/attachments/a.png",
            "http://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/31915/attachments/a.png",
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/31915/attachments/",
            "https://dev.azure.com/contoso/Platform/_apis/git/repositories/Catalog/pullRequests/31915/attachments/a.png/extra",
        ] {
            assert!(
                parse_pr_attachment(rejected, &pr).is_none(),
                "should reject {rejected}"
            );
        }
    }

    fn thread_with_bodies(bodies: &[&str]) -> PrThread {
        PrThread {
            id: 1,
            comments: bodies
                .iter()
                .enumerate()
                .map(|(index, body)| crate::comments::PrThreadComment {
                    id: index as i64 + 1,
                    content: Some((*body).to_string()),
                    ..crate::comments::PrThreadComment::default()
                })
                .collect(),
            ..PrThread::default()
        }
    }

    #[test]
    fn collects_bounded_pr_attachments_across_description_and_threads() {
        let mut pr = test_pr();
        let base = "https://dev.azure.com/contoso/P/_apis/git/repositories/R/pullRequests/31915/attachments";
        pr.description = (0..6)
            .map(|index| format!("![shot]({base}/desc{index}.png)"))
            .collect::<Vec<_>>()
            .join("\n");
        let thread_body = (0..6)
            .map(|index| format!("![thread]({base}/thread{index}.png)"))
            .collect::<Vec<_>>()
            .join(" ");
        let external = thread_with_bodies(&["![ext](https://example.test/ext.png)"]);
        let thread = thread_with_bodies(&[thread_body.as_str()]);
        let collected = collect_pr_attachments(&pr, &[&thread, &external]);
        assert_eq!(
            collected.len(),
            MAX_INLINE_IMAGES_PER_CARD + MAX_INLINE_IMAGES_PER_THREAD
        );
        assert_eq!(collected[0].file_name, "desc0.png");
        assert_eq!(
            collected[MAX_INLINE_IMAGES_PER_CARD].file_name,
            "thread0.png"
        );
        assert!(
            !collected
                .iter()
                .any(|image| image.file_name == "thread4.png"),
            "per-thread cap applies"
        );

        // The overall PR cap still wins when many threads contribute.
        pr.description.clear();
        let many: Vec<PrThread> = (0..MAX_INLINE_IMAGES_PER_PR + 3)
            .map(|thread_index| thread_with_bodies(&[&format!("![t]({base}/t{thread_index}.png)")]))
            .collect();
        let refs: Vec<&PrThread> = many.iter().collect();
        let collected = collect_pr_attachments(&pr, &refs);
        assert_eq!(collected.len(), MAX_INLINE_IMAGES_PER_PR);
    }

    #[test]
    fn gallery_collects_bounded_unique_images_from_description_and_comments() {
        let mut pr = test_pr();
        let base = "https://dev.azure.com/contoso/P/_apis/git/repositories/R/pullRequests/31915/attachments";
        pr.description = format!(
            "![one]({base}/desc0.png)\n\n![ext](https://example.test/diagram.png)\n\n![again]({base}/desc0.png)"
        );
        let thread = thread_with_bodies(&[
            &format!("![two]({base}/thread0.png) ![ext](https://example.test/diagram.png)"),
            &format!("![three]({base}/thread1.png)"),
        ]);
        let gallery = collect_pr_gallery_images(&pr, &[&thread]);
        assert_eq!(gallery.len(), 4);
        assert_eq!(gallery[0].url, format!("{base}/desc0.png"));
        assert_eq!(gallery[0].source, "Description");
        assert_eq!(gallery[1].url, "https://example.test/diagram.png");
        assert_eq!(gallery[2].url, format!("{base}/thread0.png"));
        assert!(gallery[2].source.starts_with("Comment by "));
        assert_eq!(gallery[3].url, format!("{base}/thread1.png"));

        pr.description.clear();
        let many: Vec<PrThread> = (0..MAX_INLINE_IMAGES_PER_PR + 3)
            .map(|index| thread_with_bodies(&[&format!("![t]({base}/t{index}.png)")]))
            .collect();
        let refs: Vec<&PrThread> = many.iter().collect();
        assert_eq!(
            collect_pr_gallery_images(&pr, &refs).len(),
            MAX_INLINE_IMAGES_PER_PR
        );
        assert!(collect_pr_gallery_images(&pr, &[]).is_empty());
    }

    #[test]
    fn attachment_caps_are_bounded() {
        const {
            assert!(MAX_INLINE_IMAGES_PER_CARD <= MAX_INLINE_IMAGES_PER_THREAD);
            assert!(MAX_INLINE_IMAGES_PER_THREAD <= MAX_INLINE_IMAGES_PER_PR);
            assert!(MAX_IMAGE_ALT_CHARS > 0 && MAX_IMAGE_URL_CHARS > MAX_IMAGE_ALT_CHARS);
        }
        assert_eq!(MAX_INLINE_IMAGES_PER_CARD, 4);
        assert_eq!(MAX_INLINE_IMAGES_PER_PR, 12);
    }
}
