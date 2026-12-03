//! Pure in-file search state and matching helpers.
//!
//! The viewer never scans more than the content it already renders: the preview is bounded to
//! [`crate::explorer::MAX_PREVIEW_LINES`] lines and diff rows to the loaded, capped diff. Matching
//! folds ASCII only, so every byte offset stays valid for the original UTF-8 text. Matches never
//! overlap, and both the per-line and total result counts are bounded.
//!
//! [`FindState`] is shared by the diff workspace and the repository explorer. The UI recomputes
//! [`FindHit`]s deterministically from the displayed content every frame, so a layout or content
//! switch can never leave a stale hit list behind. Only the active match identity (part, line and
//! byte start) is stored.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use rune::{ScrollPos, TextEdit};

use crate::diff::MAX_LINE_CHARS;

/// Total matches retained for one file. Beyond this the count itself stays bounded and the reader
/// can narrow the query.
pub const MAX_FIND_MATCHES: usize = 500;
/// A very repetitive line should not crowd out every other line's matches.
pub const MAX_FIND_MATCHES_PER_LINE: usize = 50;

/// The stable identity of one match. `part` distinguishes the Base and Source columns of a split
/// whole-file view; diff rows and single-column previews use part `0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct FindAnchor {
    pub part: u8,
    pub line: usize,
    pub start: usize,
}

/// One non-overlapping match in a rendered line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindHit {
    pub part: u8,
    /// Zero-based line number in the rendered preview, or the index into the displayed diff rows.
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

impl FindHit {
    pub fn anchor(self) -> FindAnchor {
        FindAnchor {
            part: self.part,
            line: self.line,
            start: self.start,
        }
    }

    /// A stable key for the active paint-only highlight. The UI uses it with
    /// `Tx::scroll_center_in` so only the file viewport moves.
    pub fn key(self, prefix: &str) -> String {
        format!("{prefix}-{}-{}-{}", self.part, self.line, self.start)
    }
}

/// The matches for the currently displayed content plus the row count used to estimate the
/// viewport's top line. `rows` is a rendering estimate only; it never drives matching.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindHits {
    pub hits: Vec<FindHit>,
    pub rows: usize,
}

/// Per-viewer find bar state. Closing keeps the query (so reopening restores it) but drops the
/// active match; changing files resets the whole value.
#[derive(Clone, Debug, Default)]
pub struct FindState {
    pub open: bool,
    pub query: TextEdit,
    pub active: Option<FindAnchor>,
    /// Latest reported scroll geometry. It is a cell because `on_scroll_offset` fires without a
    /// view run, and reading it from a key handler must not allocate or borrow the state tree.
    scroll: Rc<Cell<ScrollPos>>,
}

impl FindState {
    /// Drop the query, active match and remembered scroll position. Called when the selected file
    /// changes or the surrounding view is left.
    pub fn reset(&mut self) {
        *self = FindState::default();
    }

    pub fn has_query(&self) -> bool {
        !self.query.text.is_empty()
    }

    /// Remember the file viewport's latest offset. This only updates a cell; it is safe to call
    /// from the scroll handler every frame.
    pub fn watch_scroll(&self) -> impl Fn(ScrollPos) + 'static {
        let scroll = Rc::clone(&self.scroll);
        move |pos| scroll.set(pos)
    }

    pub fn close(&mut self) {
        self.open = false;
        self.active = None;
    }

    pub fn current_index(&self, hits: &[FindHit]) -> Option<usize> {
        let active = self.active?;
        hits.iter().position(|hit| {
            hit.part == active.part && hit.line == active.line && hit.start == active.start
        })
    }

    pub fn active_hit<'a>(&self, hits: &'a [FindHit]) -> Option<&'a FindHit> {
        self.current_index(hits).and_then(|index| hits.get(index))
    }

    pub fn active_key(&self, hits: &[FindHit], prefix: &str) -> Option<String> {
        self.active_hit(hits).map(|hit| hit.key(prefix))
    }

    /// Pick the match nearest the current viewport: the first hit at or after the estimated top
    /// row, wrapping to the first match once the viewport has passed the last one. This is cheap
    /// and stable because rows are already in display order.
    pub fn sync(&mut self, hits: &[FindHit], rows: usize) {
        self.active =
            nearest_hit_index(hits, self.scroll.get(), rows).map(|index| hits[index].anchor());
    }

    /// Move to the next or previous match, wrapping around. With no current match, land on the
    /// closest visible match instead of skipping past it.
    pub fn step(&mut self, hits: &[FindHit], forward: bool) {
        if hits.is_empty() {
            self.active = None;
            return;
        }
        let next = match self.current_index(hits) {
            Some(index) if forward => (index + 1) % hits.len(),
            Some(index) => (index + hits.len() - 1) % hits.len(),
            None => nearest_hit_index(hits, self.scroll.get(), 0).unwrap_or(0),
        };
        self.active = Some(hits[next].anchor());
    }

    /// The count shown beside the field: empty before typing, `No matches`, or the active match
    /// position out of the total.
    pub fn status(&self, hits: &[FindHit]) -> String {
        if !self.has_query() {
            return String::new();
        }
        if hits.is_empty() {
            return "No matches".into();
        }
        match self.current_index(hits) {
            Some(index) => format!("{} / {}", index + 1, hits.len()),
            None => format!("{} matches", hits.len()),
        }
    }
}

/// The nearest match index for a viewport offset. The top row is estimated from the viewport's
/// content height and the rendered row count; this is intentionally approximate so the viewer
/// does not need per-row layout handlers. When the viewport is past every match, wrap to the
/// first.
pub fn nearest_hit_index(hits: &[FindHit], scroll: ScrollPos, rows: usize) -> Option<usize> {
    if hits.is_empty() {
        return None;
    }
    let content = (scroll.max[1] + scroll.viewport[1]).max(0.0);
    let top = if content > 0.0 && rows > 0 {
        ((scroll.offset[1].max(0.0) / content) * rows as f32).floor() as usize
    } else {
        0
    };
    hits.iter().position(|hit| hit.line >= top).or(Some(0))
}

/// Non-overlapping ASCII-case-insensitive matches in one line, capped per line.
pub fn find_ranges(haystack: &str, needle: &str) -> Vec<Range<usize>> {
    find_ranges_capped(haystack, needle, MAX_FIND_MATCHES_PER_LINE)
}

/// The union of several page/local filter queries over one displayed string. Ranges are sorted
/// and deduplicated so a filter pair that names the same term paints once.
pub fn filter_ranges(text: &str, queries: &[&str]) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for query in queries {
        ranges.extend(find_ranges(text, query));
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    ranges.dedup();
    ranges
}

fn find_ranges_capped(haystack: &str, needle: &str, cap: usize) -> Vec<Range<usize>> {
    if cap == 0 || needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }
    let hay = haystack.as_bytes();
    let want = needle.as_bytes();
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + want.len() <= hay.len() {
        if hay[at].eq_ignore_ascii_case(&want[0])
            && hay[at..at + want.len()]
                .iter()
                .zip(want)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            out.push(at..at + want.len());
            if out.len() == cap {
                break;
            }
            at += want.len();
        } else {
            at += 1;
        }
    }
    out
}

/// The displayed form of one preview line: CR stripped and very long lines clipped exactly like
/// the source renderer. The second value is the clip byte offset within the raw line, used by the
/// syntax-span slicer.
pub fn preview_line_text(line: &str) -> (String, usize) {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let clip_end = line
        .char_indices()
        .nth(MAX_LINE_CHARS)
        .map_or(line.len(), |(index, _)| index);
    let mut display = line[..clip_end].to_string();
    if clip_end < line.len() {
        display.push('…');
    }
    (display, clip_end)
}

/// Find matches across a bounded preview, returning the rendered row count for the nearest-match
/// estimate. Rows are the same `split_inclusive('\n')` rows the source renderer draws.
pub fn find_in_text(source: &str, query: &str) -> FindHits {
    find_in_text_parts([(0u8, source)], query)
}

/// [`find_in_text`] over several columns. `part` distinguishes split Base/Source columns.
pub fn find_in_text_parts<'a>(
    parts: impl IntoIterator<Item = (u8, &'a str)>,
    query: &str,
) -> FindHits {
    let mut hits = Vec::new();
    let mut rows = 0usize;
    if query.is_empty() {
        return FindHits { hits, rows };
    }
    'parts: for (part, source) in parts {
        let (preview, _) = crate::explorer::preview_slice(source);
        // Count the whole bounded preview up front so the nearest-match estimate still sees the
        // real row count after the match cap stops the scan early.
        let part_rows = preview.split_inclusive('\n').count();
        for (line_index, raw) in preview.split_inclusive('\n').enumerate() {
            if hits.len() >= MAX_FIND_MATCHES {
                rows = rows.max(part_rows);
                break 'parts;
            }
            let line = raw.strip_suffix('\n').unwrap_or(raw);
            let (display, _) = preview_line_text(line);
            for range in find_ranges(&display, query) {
                if hits.len() >= MAX_FIND_MATCHES {
                    break;
                }
                hits.push(FindHit {
                    part,
                    line: line_index,
                    start: range.start,
                    end: range.end,
                });
            }
        }
        rows = rows.max(part_rows);
    }
    hits.sort_by_key(|hit| (hit.line, hit.part, hit.start));
    FindHits { hits, rows }
}

/// Find matches over already rendered rows. Callers pass their display order; the returned hits
/// are sorted by row for navigation.
pub fn find_in_lines<'a>(
    lines: impl IntoIterator<Item = (u8, usize, &'a str)>,
    query: &str,
) -> Vec<FindHit> {
    let mut hits = Vec::new();
    if query.is_empty() {
        return hits;
    }
    'lines: for (part, line, text) in lines {
        for range in find_ranges(text, query) {
            if hits.len() >= MAX_FIND_MATCHES {
                break 'lines;
            }
            hits.push(FindHit {
                part,
                line,
                start: range.start,
                end: range.end,
            });
        }
    }
    hits.sort_by_key(|hit| (hit.line, hit.part, hit.start));
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_and_no_match_return_nothing() {
        assert!(find_ranges("hello world", "").is_empty());
        assert!(find_ranges("hello world", "absent").is_empty());
    }

    #[test]
    fn ascii_case_is_ignored_and_all_non_overlapping_matches_are_found() {
        let ranges = find_ranges("Builder builder BUILDING build", "build");
        assert_eq!(ranges, vec![0..5, 8..13, 16..21, 25..30]);
    }

    #[test]
    fn matches_do_not_overlap() {
        assert_eq!(find_ranges("aaaaa", "aa"), vec![0..2, 2..4]);
    }

    #[test]
    fn utf8_byte_offsets_stay_on_character_boundaries() {
        let haystack = "héllo Héllo";
        let ranges = find_ranges(haystack, "héllo");
        assert_eq!(ranges, vec![0..6, 7..13]);
        assert_eq!(&haystack[ranges[0].clone()], "héllo");
        assert_eq!(&haystack[ranges[1].clone()], "Héllo");
    }

    #[test]
    fn per_line_matches_are_capped() {
        let haystack = "a".repeat(MAX_FIND_MATCHES_PER_LINE + 10);
        assert_eq!(find_ranges(&haystack, "a").len(), MAX_FIND_MATCHES_PER_LINE);
    }

    #[test]
    fn filter_ranges_combine_page_and_local_queries_once() {
        let ranges = filter_ranges("Builder gateway", &["build", "gate"]);
        assert_eq!(ranges, vec![0..5, 8..12]);
        assert_eq!(
            filter_ranges("builder", &["build", "build"]),
            vec![0..5],
            "the same term is painted once"
        );
        assert!(filter_ranges("builder", &[""]).is_empty());
    }

    #[test]
    fn text_matches_are_capped_across_lines_and_keep_the_row_estimate() {
        let source = "xx xx xx\n".repeat(200);
        let hits = find_in_text(&source, "xx");
        assert_eq!(hits.hits.len(), MAX_FIND_MATCHES);
        assert_eq!(hits.rows, 200);
        assert!(
            hits.hits
                .windows(2)
                .all(|pair| pair[0].line <= pair[1].line)
        );
    }

    #[test]
    fn split_parts_are_distinguished_and_line_sorted() {
        let hits = find_in_text_parts([(1u8, "one hit\n"), (0u8, "hit one\n")], "hit");
        assert_eq!(hits.hits.len(), 2);
        assert_eq!(hits.hits[0].part, 0);
        assert_eq!(hits.hits[1].part, 1);
        assert!(hits.hits[0].line <= hits.hits[1].line);
    }

    #[test]
    fn nearest_match_prefers_the_first_at_or_after_the_viewport_top() {
        let mut scroll = ScrollPos::default();
        scroll.max = [0.0, 900.0];
        scroll.viewport = [0.0, 100.0];
        scroll.offset = [0.0, 500.0];
        let hits: Vec<FindHit> = [0usize, 2, 4, 8]
            .into_iter()
            .map(|line| FindHit {
                line,
                start: 0,
                end: 1,
                ..FindHit::default()
            })
            .collect();
        // 500 / 1000 of 10 rows puts the top at row 5.
        assert_eq!(nearest_hit_index(&hits, scroll, 10), Some(3));
        scroll.offset[1] = 995.0;
        assert_eq!(nearest_hit_index(&hits, scroll, 10), Some(0));
    }

    #[test]
    fn status_reports_empty_no_matches_and_position() {
        let mut find = FindState::default();
        assert_eq!(find.status(&[]), "");
        find.query = TextEdit::new("build");
        assert_eq!(find.status(&[]), "No matches");
        let hits = vec![
            FindHit {
                line: 1,
                start: 0,
                end: 5,
                ..FindHit::default()
            },
            FindHit {
                line: 2,
                start: 0,
                end: 5,
                ..FindHit::default()
            },
        ];
        assert_eq!(find.status(&hits), "2 matches");
        find.active = Some(hits[0].anchor());
        assert_eq!(find.status(&hits), "1 / 2");
        find.step(&hits, true);
        assert_eq!(find.status(&hits), "2 / 2");
        find.step(&hits, true);
        assert_eq!(find.status(&hits), "1 / 2");
        find.step(&hits, false);
        assert_eq!(find.status(&hits), "2 / 2");
    }
}
