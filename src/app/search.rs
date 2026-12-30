//! In-page search (`/ ? n N * #`): literal, smartcase, hits kept as source
//! byte ranges so they survive resize and reload.

use std::ops::Range;

use super::page::{Drawn, drawn_graphemes};
use super::{App, Mode, Page};
use crate::render::{ScreenSpan, Segment, SrcMap};

enum HitPosition<'a> {
    Drawn(&'a Segment),
    Folded(usize),
}

#[derive(Debug, Clone)]
struct FoldedBody {
    range: Range<usize>,
    // Raw view retains folds but has no heading block rows.
    last_row: Option<usize>,
}

fn folded_bodies(page: &Page) -> Vec<FoldedBody> {
    let mut bodies: Vec<FoldedBody> = Vec::new();
    // The renderer emits top-level blocks in index order.
    let mut rows = page
        .rendered
        .row_blocks
        .iter()
        .enumerate()
        .filter_map(|(row, &block)| block.map(|b| (row, b)))
        .peekable();
    for &heading in &page.folds.headings {
        let Some(range) = page.doc.section_body_range(heading) else {
            continue;
        };
        // Ascending heading order puts each outer fold before its children.
        if bodies.last().is_some_and(|b| range.start < b.range.end) {
            continue;
        }
        let mut last_row = None;
        if !page.raw {
            while let Some((row, block)) = rows.next_if(|&(_, block)| block <= heading) {
                if block == heading {
                    last_row = Some(row);
                }
            }
        }
        bodies.push(FoldedBody { range, last_row });
    }
    bodies
}

fn folded_body_at(bodies: &[FoldedBody], byte: usize) -> Option<&FoldedBody> {
    let i = bodies.partition_point(|b| b.range.end <= byte);
    bodies.get(i).filter(|b| b.range.start <= byte)
}

/// Search state of the current page.
#[derive(Debug, Clone, Default)]
pub(super) struct Search {
    /// The committed (or, while typing, the typed) pattern.
    pattern: String,
    /// Whole-word matching (`*` / `#`).
    whole_word: bool,
    /// Direction of the last search: `/` and `*` forward.
    forward: bool,
    /// Drawn or folded matches in source order, without overlap.
    hits: Vec<Range<usize>>,
    /// Outermost folded bodies in source order, without overlap.
    folded: Vec<FoldedBody>,
    /// The prompt text while typing; `None` outside search mode.
    prompt: Option<String>,
    /// Pattern, whole-word flag and direction before the prompt opened
    /// (restored by Esc).
    saved: Option<(String, bool, bool)>,
    /// Last hit landed on by `search_next`, with the cursor `(row, col)` it
    /// landed on: keeps source-hit identity across consecutive `n`/`N` when
    /// multiple hits share a screen cell (e.g. combining marks).
    last_hit: Option<(Range<usize>, (usize, usize))>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The first byte at or after `from` where a match starting with `first` can
/// start; a char boundary when `from` is one.
fn next_candidate(text: &str, from: usize, first: char, fold: bool) -> Option<usize> {
    let rest = &text.as_bytes()[from..];
    let at = match first.to_ascii_lowercase() {
        // The Kelvin sign (U+212A, bytes E2 84 AA) also lowercases to `k`;
        // it is the only non-ASCII char that lowercases to an ASCII one.
        'k' | '\u{212A}' if fold => memchr::memchr3(b'k', b'K', 0xE2, rest),
        c @ 'a'..='z' if fold => memchr::memchr2(c as u8, c.to_ascii_uppercase() as u8, rest),
        c if c.is_ascii() => memchr::memchr(first as u8, rest),
        _ => rest.iter().position(|b| !b.is_ascii()),
    }?;
    Some(from + at)
}

/// Literal matches of `pat` in `text`. Case-insensitive unless `pat` has
/// an uppercase letter (smartcase); whole-word searches (`*` / `#`) are
/// always case-insensitive, as in vim. Non-overlapping, in order.
pub fn find_all(text: &str, pat: &str, whole_word: bool) -> Vec<Range<usize>> {
    let Some(first) = pat.chars().next() else {
        return Vec::new();
    };
    let fold = whole_word || !pat.chars().any(char::is_uppercase);
    let eq = |a: char, b: char| {
        if fold {
            a == b || a.to_lowercase().eq(b.to_lowercase())
        } else {
            a == b
        }
    };
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = next_candidate(text, i, first, fold) {
        i = at;
        let rest = &text[i..];
        let mut src = rest.char_indices();
        let mut end = None;
        let mut ok = true;
        for p in pat.chars() {
            match src.next() {
                Some((_, c)) if eq(c, p) => {}
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            end = Some(i + src.next().map_or(rest.len(), |(j, _)| j));
        }
        let step = rest.chars().next().map_or(1, char::len_utf8);
        match end {
            Some(e)
                if !whole_word
                    || (!text[..i].chars().next_back().is_some_and(is_word)
                        && !text[e..].chars().next().is_some_and(is_word)) =>
            {
                out.push(i..e);
                i = e.max(i + step);
            }
            _ => i += step,
        }
    }
    out
}

/// The source byte of the character drawn at (`row`, `col`), always on a
/// char boundary of `src`, or `None` on a row with no drawn source.
fn char_at(map: &SrcMap, src: &str, row: usize, col: usize) -> Option<usize> {
    let mut byte = map.source_at(row, col)?;
    let lo = map.segments.partition_point(|s| s.span.row < row);
    let seg = map.segments[lo..]
        .iter()
        .take_while(|s| s.span.row == row)
        .find(|s| (s.span.col_start..s.span.col_end).contains(&col));
    if let Some(g) = seg
        .and_then(|s| drawn_graphemes(src, s))
        .and_then(|gs| gs.into_iter().find(|g| (g.col..g.col + g.w).contains(&col)))
    {
        byte = g.src.start;
    }
    // `source_at` scales columns to bytes, so it can land inside a char.
    while !src.is_char_boundary(byte) {
        byte -= 1;
    }
    Some(byte)
}

/// Screen spans drawn from `range` of `src`, trimmed to the columns of
/// `range` within each segment (a hit across a wrap yields one span per
/// row).
pub(super) fn hit_spans<'a>(
    map: &'a SrcMap,
    src: &'a str,
    range: &'a Range<usize>,
) -> impl Iterator<Item = ScreenSpan> + 'a {
    map.segments_for(range.clone())
        .map(|s| hit_span(s, range, drawn_graphemes(src, s).as_deref()))
}

fn hit_span(s: &Segment, range: &Range<usize>, graphemes: Option<&[Drawn]>) -> ScreenSpan {
    let cols = s.span.col_end - s.span.col_start;
    let len = (s.src.end - s.src.start).max(1);
    let at = |b: usize| s.span.col_start + (b - s.src.start) * cols / len;
    let (a, b) = match graphemes {
        Some(gs) => {
            let mut hit = gs
                .iter()
                .filter(|g| g.src.start < range.end && range.start < g.src.end);
            let first = hit.next();
            let last = hit.next_back().or(first);
            (
                first.map_or(s.span.col_start, |g| g.col),
                last.map_or(s.span.col_start, |g| g.col + g.w),
            )
        }
        None => (
            at(range.start.max(s.src.start)),
            at(range.end.min(s.src.end)),
        ),
    };
    let a = a.min(s.span.col_end.saturating_sub(1));
    ScreenSpan {
        row: s.span.row,
        col_start: a,
        col_end: b.max(a + 1).min(s.span.col_end),
    }
}

impl App {
    /// The search prompt (`/foo` or `?foo`) while typing, else `None`.
    pub fn search_prompt(&self) -> Option<String> {
        let p = self.search.prompt.as_ref()?;
        Some(format!(
            "{}{p}",
            if self.search.forward { '/' } else { '?' }
        ))
    }

    /// Screen spans of every search hit on the current page.
    pub fn search_highlights(&self) -> Vec<ScreenSpan> {
        let Some(p) = &self.page else {
            return Vec::new();
        };
        self.search
            .hits
            .iter()
            .flat_map(|h| hit_spans(&p.rendered.srcmap, &p.doc.source, h))
            .collect()
    }

    /// Search highlights on the rows the content view will draw.
    pub(crate) fn search_highlights_in(&self, rows: Range<usize>) -> Vec<ScreenSpan> {
        let Some(p) = &self.page else {
            return Vec::new();
        };
        let hits = &self.search.hits;
        if hits.is_empty() {
            return Vec::new();
        }
        let mut spans = Vec::new();
        for s in p.rendered.srcmap.segments_in(rows) {
            let lo = hits.partition_point(|h| h.end <= s.src.start);
            let hi = hits.partition_point(|h| h.start < s.src.end);
            if lo == hi {
                continue;
            }
            let graphemes = drawn_graphemes(&p.doc.source, s);
            // Segments never share cells. Keep hits within each segment in
            // source order so shared cells get the same last paint.
            spans.extend(
                hits[lo..hi]
                    .iter()
                    .map(|h| hit_span(s, h, graphemes.as_deref())),
            );
        }
        spans
    }

    /// Search hits as source byte ranges.
    pub fn search_hits(&self) -> &[Range<usize>] {
        &self.search.hits
    }

    /// Resume search navigation from the cursor's screen position.
    pub(super) fn reset_search_last_hit(&mut self) {
        self.search.last_hit = None;
    }

    /// Recompute hits from the pattern and the current source.
    pub(super) fn refresh_search(&mut self) {
        self.reset_search_last_hit();
        self.search.hits.clear();
        self.search.folded.clear();
        let Some(p) = self
            .page
            .as_ref()
            .filter(|_| !self.search.pattern.is_empty())
        else {
            return;
        };
        let map = &p.rendered.srcmap;
        self.search.folded = folded_bodies(p);
        self.search.hits = find_all(&p.doc.source, &self.search.pattern, self.search.whole_word);
        self.search.hits.retain(|h| {
            map.segments_for(h.clone()).next().is_some()
                || folded_body_at(&self.search.folded, h.start)
                    .is_some_and(|b| h.end <= b.range.end)
        });
    }

    /// `/` (forward) or `?`: open the prompt.
    pub(super) fn search_start(&mut self, forward: bool) {
        self.search.saved = Some((
            self.search.pattern.clone(),
            self.search.whole_word,
            self.search.forward,
        ));
        self.search.prompt = Some(String::new());
        self.search.forward = forward;
        self.mode = Mode::Search;
    }

    /// A typed character (or `None` for Backspace) in the prompt.
    pub(super) fn search_edit(&mut self, c: Option<char>) {
        let Some(prompt) = &mut self.search.prompt else {
            return;
        };
        match c {
            Some(c) => prompt.push(c),
            None if prompt.is_empty() => return self.search_cancel(),
            None => {
                prompt.pop();
            }
        }
        self.search_typed();
    }

    /// Pasted text (one line) appended to the pattern being typed.
    pub(super) fn search_insert(&mut self, text: &str) {
        let Some(prompt) = &mut self.search.prompt else {
            return;
        };
        prompt.push_str(text);
        self.search_typed();
    }

    /// The prompt changed: search for what it holds now.
    fn search_typed(&mut self) {
        let Some(prompt) = &self.search.prompt else {
            return;
        };
        self.search.pattern = prompt.clone();
        self.search.whole_word = false;
        self.refresh_search();
    }

    /// Enter: commit the pattern and jump to the first hit.
    pub(super) fn search_commit(&mut self) {
        self.mode = Mode::Normal;
        let typed = self.search.prompt.take().unwrap_or_default();
        let saved = self.search.saved.take();
        if typed.is_empty() {
            // Empty pattern repeats the last one, as in vim.
            if let Some((pat, ww, _)) = saved {
                self.search.pattern = pat;
                self.search.whole_word = ww;
            }
            self.refresh_search();
        }
        self.search_next(true, 1);
    }

    /// Esc in the prompt: close it and restore the previous pattern and
    /// direction.
    pub(super) fn search_cancel(&mut self) {
        self.mode = Mode::Normal;
        self.search.prompt = None;
        if let Some((pat, ww, forward)) = self.search.saved.take() {
            self.search.pattern = pat;
            self.search.whole_word = ww;
            self.search.forward = forward;
        }
        self.refresh_search();
    }

    /// Esc in normal mode: clear the highlights.
    pub(super) fn search_clear(&mut self) {
        self.search.pattern.clear();
        self.search.hits.clear();
    }

    /// `*` (forward) / `#`: whole-word search for the word under the cursor.
    /// Both skip the word under the cursor, as in vim: `#` searches back
    /// from the word's start, not from the cursor.
    pub(super) fn search_word(&mut self, forward: bool) {
        let Some((word, start)) = self.word_under_cursor() else {
            self.set_status("No word under cursor");
            return;
        };
        self.search.pattern = word;
        self.search.whole_word = true;
        self.search.forward = forward;
        self.refresh_search();
        if !forward
            && let Some(p) = &self.page
            && let Some(s) =
                hit_spans(&p.rendered.srcmap, &p.doc.source, &(start..start + 1)).next()
        {
            self.cursor.row = s.row;
            self.cursor.col = s.col_start;
        }
        self.search_next(true, 1);
    }

    /// The word under the cursor and the source byte it starts at.
    fn word_under_cursor(&self) -> Option<(String, usize)> {
        let p = self.page.as_ref()?;
        let src = &p.doc.source;
        let byte = char_at(&p.rendered.srcmap, src, self.cursor.row, self.cursor.col)?;
        let at = src[byte..].chars().next()?;
        if !is_word(at) {
            return None;
        }
        let start = src[..byte]
            .char_indices()
            .rev()
            .take_while(|&(_, c)| is_word(c))
            .last()
            .map_or(byte, |(i, _)| i);
        let end = src[byte..]
            .char_indices()
            .find(|&(_, c)| !is_word(c))
            .map_or(src.len(), |(i, _)| byte + i);
        Some((src[start..end].to_string(), start))
    }

    /// `n` (`same` = true) / `N`, `count` times.
    /// `n` / `N` have a previous search to repeat.
    pub(crate) fn can_search_next(&self) -> bool {
        !self.search.pattern.is_empty()
    }

    /// Screen position of hit `h` for ordering: its first drawn cell, or
    /// (hidden in a folded heading) after the last row belonging to that
    /// folded heading block. `None` for undrawn syntax outside any fold.
    fn hit_pos(&self, h: &Range<usize>) -> Option<HitPosition<'_>> {
        let p = self.page.as_ref()?;
        if let Some(s) = p.rendered.srcmap.segments_for(h.clone()).next() {
            return Some(HitPosition::Drawn(s));
        }
        let row = folded_body_at(&self.search.folded, h.start)?.last_row?;
        Some(HitPosition::Folded(row))
    }

    fn next_search_hit(
        &self,
        after: Option<usize>,
        cur: (usize, usize),
        forward: bool,
    ) -> Option<(Range<usize>, bool)> {
        let src = &self.page.as_ref()?.doc.source;
        let hits = &self.search.hits;
        let candidates = match after {
            Some(b) if forward => &hits[hits.partition_point(|h| h.start <= b)..],
            Some(b) => &hits[..hits.partition_point(|h| h.start < b)],
            None => hits,
        };
        let ahead = |h: &&Range<usize>| {
            let Some(pos) = self.hit_pos(h) else {
                return false;
            };
            if after.is_some() {
                return true;
            }
            let order = match pos {
                HitPosition::Drawn(s) => s.span.row.cmp(&cur.0).then_with(|| {
                    hit_span(s, h, drawn_graphemes(src, s).as_deref())
                        .col_start
                        .cmp(&cur.1)
                }),
                HitPosition::Folded(row) => (row, usize::MAX).cmp(&cur),
            };
            if forward {
                order.is_gt()
            } else {
                order.is_lt()
            }
        };
        let next = if forward {
            candidates.iter().find(ahead)
        } else {
            candidates.iter().rfind(ahead)
        };
        if let Some(h) = next {
            return Some((h.clone(), false));
        }
        let placed = |h: &&Range<usize>| self.hit_pos(h).is_some();
        let wrap = if forward {
            hits.iter().find(placed)
        } else {
            hits.iter().rfind(placed)
        };
        wrap.map(|h| (h.clone(), true))
    }

    /// `n` / `N`, `count` times, over the hits in source order. A hit in a
    /// folded heading unfolds it; one that turns out to be undrawn syntax
    /// is skipped. True when the cursor landed on a hit.
    pub(super) fn search_next(&mut self, same: bool, count: usize) -> bool {
        if !self.can_search_next() {
            self.set_status("No previous search");
            return false;
        }
        if self.search.hits.is_empty() {
            self.set_status(format!("Pattern not found: {}", self.search.pattern));
            return false;
        }
        let forward = self.search.forward == same;
        let mut wrapped = false;
        let mut landed = false;
        for _ in 0..count.max(1) {
            // Compare screen positions, not source bytes: a blank or rule
            // row has no byte under it but still sits between the hits
            // above and below it (vim searches onward from the cursor).
            // When the cursor is still on the last landed hit's cell,
            // advance by its source byte so multiple hits sharing a cell
            // (e.g. combining marks) keep distinct stops.
            let cur = (self.cursor.row, self.cursor.col);
            let mut after: Option<usize> = self
                .search
                .last_hit
                .as_ref()
                .filter(|(_, pos)| *pos == cur)
                .map(|(r, _)| r.start);
            let mut found = None;
            for _ in 0..=self.search.hits.len() {
                let Some((h, wrap)) = self.next_search_hit(after, cur, forward) else {
                    break;
                };
                wrapped |= wrap;
                let hidden = self.unfold_to_byte(h.start);
                let drawn = self
                    .page
                    .as_ref()
                    .and_then(|p| hit_spans(&p.rendered.srcmap, &p.doc.source, &h).next());
                if let Some(s) = drawn {
                    found = Some((h, s.row, s.col_start));
                    break;
                }
                if !hidden && self.hit_pos(&h).is_some() {
                    break; // drawn nowhere and not folded: cannot land
                }
                after = Some(h.start);
            }
            let Some((h, row, col)) = found else { break };
            self.cursor.row = row;
            self.set_col(col);
            self.search.last_hit = Some((h, (self.cursor.row, self.cursor.col)));
            landed = true;
        }
        if !landed {
            self.set_status(format!("Pattern not found: {}", self.search.pattern));
        } else if wrapped {
            self.set_status(if forward {
                "search hit BOTTOM, continuing at TOP"
            } else {
                "search hit TOP, continuing at BOTTOM"
            });
        } else {
            self.status.clear();
        }
        landed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn smartcase_and_utf8() {
        assert_eq!(
            find_all("Foo foo FOO", "foo", false),
            vec![0..3, 4..7, 8..11]
        );
        assert_eq!(find_all("Foo foo FOO", "Foo", false), vec![0..3]);
        assert_eq!(find_all("é É x", "é", false), vec![0..2, 3..5]);
        assert!(find_all("abc", "", false).is_empty());
    }

    /// The char-by-char scanner `find_all` must agree with.
    fn find_all_reference(text: &str, pat: &str, whole_word: bool) -> Vec<Range<usize>> {
        let fold = whole_word || !pat.chars().any(char::is_uppercase);
        let eq = |a: char, b: char| a == b || (fold && a.to_lowercase().eq(b.to_lowercase()));
        let mut out = Vec::new();
        let mut i = 0;
        while let Some(c) = text[i..].chars().next() {
            let mut rest = text[i..].chars();
            let hit = !pat.is_empty() && pat.chars().all(|p| rest.next().is_some_and(|c| eq(c, p)));
            let end = text.len() - rest.as_str().len();
            if hit
                && !(whole_word
                    && (text[..i].chars().next_back().is_some_and(is_word)
                        || text[end..].chars().next().is_some_and(is_word)))
            {
                out.push(i..end);
                i = end;
            } else {
                i += c.len_utf8();
            }
        }
        out
    }

    #[test]
    fn only_the_kelvin_sign_folds_to_ascii() {
        let folds: Vec<char> = ('\u{80}'..=char::MAX)
            .filter(|c| {
                let mut l = c.to_lowercase();
                l.next().is_some_and(|l| l.is_ascii()) && l.next().is_none()
            })
            .collect();
        assert_eq!(folds, ['\u{212A}']);
        // Chars sharing the Kelvin sign's lead byte are not hits.
        let text = "\u{201C}k\u{201D} \u{212A}elvin K";
        assert_eq!(find_all(text, "k", false), vec![3..4, 8..11, 17..18]);
        assert_eq!(find_all(text, "K", false), vec![17..18]);
        assert_eq!(find_all(text, "K", true), vec![3..4, 17..18]);
    }

    /// Mostly few distinct chars, so patterns hit often: case pairs, chars
    /// whose lowercase is ASCII, longer or absent, and shared lead bytes.
    /// (A regex would merge the classes and pick evenly from all of Unicode.)
    fn text(len: Range<usize>) -> impl Strategy<Value = String> {
        let ascii: Vec<char> = "kKsSiIeE _.1".chars().collect();
        let folding: Vec<char> = "\u{212A}\u{130}\u{131}\u{DF}\u{1E9E}\u{17F}\u{E9}\u{C9}\u{301}\u{201C}\u{2126}\u{65E5}\u{1F600}"
            .chars()
            .collect();
        let c = prop_oneof![
            4 => proptest::sample::select(ascii),
            4 => proptest::sample::select(folding),
            1 => any::<char>(),
        ];
        proptest::collection::vec(c, len).prop_map(String::from_iter)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(20_000))]

        #[test]
        fn find_all_matches_the_reference_scanner(
            text in text(0..40),
            pat in text(0..4),
            // Or a pattern cut from the text itself.
            cut in proptest::option::of((any::<proptest::sample::Index>(), 1usize..5)),
            whole_word: bool,
        ) {
            let pat = match cut {
                Some((at, n)) if !text.is_empty() => {
                    let at = at.index(text.chars().count());
                    text.chars().skip(at).take(n).collect()
                }
                _ => pat,
            };
            prop_assert_eq!(
                find_all(&text, &pat, whole_word),
                find_all_reference(&text, &pat, whole_word)
            );
        }
    }

    #[test]
    fn char_at_lands_on_a_char_boundary_when_columns_are_scaled() {
        use crate::render::Segment;
        // Six bytes of "ééé" drawn on two columns (as converted math is):
        // the widths do not add up, so the column is scaled to a byte.
        let src = "ééé";
        let seg = |cols| Segment {
            src: 0..src.len(),
            span: ScreenSpan {
                row: 0,
                col_start: 0,
                col_end: cols,
            },
            link: None,
        };
        let map = SrcMap::new(vec![seg(4)]);
        assert_eq!(map.source_at(0, 1), Some(1), "scaled byte inside \"é\"");
        assert_eq!(char_at(&map, src, 0, 1), Some(0));
        assert_eq!(char_at(&map, src, 0, 3), Some(4));
        // Widths add up: each column maps to its own grapheme.
        let map = SrcMap::new(vec![seg(3)]);
        assert_eq!(char_at(&map, src, 0, 1), Some(2));
        assert_eq!(char_at(&map, src, 0, 9), Some(4), "past the end snaps");
    }

    #[test]
    fn whole_word() {
        assert_eq!(
            find_all("foo food _foo foo.", "foo", true),
            vec![0..3, 14..17]
        );
        assert_eq!(find_all("Foo foo", "Foo", true), vec![0..3, 4..7]);
    }
}
