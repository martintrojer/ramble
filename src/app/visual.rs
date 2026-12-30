//! Visual mode (`v`, `V`, `C-v`, `gv`) and the yank operator (`y{motion}`,
//! `yy`, `Y`, `yf`, `yF`, `yu`).
//!
//! What is copied is source text, so a yanked paragraph pastes as markdown:
//! - charwise: the source bytes from the first selected drawn grapheme to
//!   the last one, inclusive. Hidden markup at the edges (the `**` before
//!   the first drawn character) is left out; markup between selected
//!   characters is kept.
//! - linewise: the whole source lines the selected rows were drawn from,
//!   each with its newline. Rows drawn from no source (blank separators)
//!   add nothing.
//! - blockwise: the rendered text of the rectangle (source columns do not
//!   line up with rendered ones), one row per line, trailing blanks
//!   trimmed.

use std::ops::Range;

use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::comment::CommentAction;
use super::keys::{Action, KeyResult, MAX_COUNT};
use super::page::Anchor;
use super::{App, Cursor, Mode};
use crate::render::{ScreenSpan, Segment};

/// The kind of a visual selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualKind {
    /// `v`
    Char,
    /// `V`
    Line,
    /// `C-v`
    Block,
}

/// Visual-mode and yank-operator actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualAction {
    /// `v` / `V` / `C-v`: start (or switch to) a selection of this kind.
    Start(VisualKind),
    /// `gv`: reselect the last selection.
    Reselect,
    /// `Esc` / `C-c` in visual mode.
    Cancel,
    /// `o`: swap the anchor and the cursor.
    Swap,
    /// `y` in visual mode.
    Yank,
    /// `Y` in visual mode: whole lines.
    YankLines,
    /// `y` in normal mode: wait for a motion (the typed count).
    OpStart(Option<usize>),
    /// `yy` / `Y`: this many rows' source lines.
    OpLines(usize),
    /// `yf` (absolute, true) / `yF` (relative to the tree root).
    OpPath(bool),
    /// `yu`: the link target under the cursor, else the file path.
    OpLink,
    /// A key after `y` that is not a motion.
    OpCancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Selection {
    kind: VisualKind,
    anchor: Cursor,
    cursor: Cursor,
}

/// A [`Selection`] as source anchors, to survive a re-layout.
#[derive(Debug, Clone, Copy)]
struct SelectionAnchors {
    kind: VisualKind,
    anchor: Option<Anchor>,
    cursor: Option<Anchor>,
}

/// The visual selections as source anchors: the active selection's anchor
/// and cursor (with the cursor's position before the re-layout: the
/// caller's normal-mode restore moves it off a blank row) and the `gv`
/// selection.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct VisualAnchors {
    active: Option<Anchor>,
    cursor: Option<(Cursor, Option<Anchor>)>,
    last: Option<SelectionAnchors>,
}

/// Visual and operator-pending state.
#[derive(Debug, Clone, Default)]
pub(super) struct VisualState {
    /// Anchor of the active selection (in `Mode::Visual`).
    anchor: Cursor,
    /// The last selection, for `gv`.
    last: Option<Selection>,
    /// Source anchors of `last`, preserved across fold/unfold cycles so
    /// closing and reopening a fold does not permanently retarget `gv`.
    last_anchors: Option<SelectionAnchors>,
    /// Count typed before `y`.
    op_count: Option<usize>,
}

impl VisualState {
    /// A selection exists for `gv`.
    pub(super) fn has_last(&self) -> bool {
        self.last.is_some()
    }
}

/// How a motion extends an operator range (vim `:help exclusive`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MotionKind {
    Exclusive,
    Inclusive,
    Linewise,
}

/// Actions that move the cursor and so extend a selection.
fn is_motion(a: Action) -> bool {
    use Action as A;
    matches!(
        a,
        A::Left(_)
            | A::Right(_)
            | A::Down(_)
            | A::Up(_)
            | A::LineStart
            | A::LineEnd(_)
            | A::WordForward(_)
            | A::WordBackward(_)
            | A::WordEnd(_)
            | A::ParagraphForward(_)
            | A::ParagraphBackward(_)
            | A::GotoTop(_)
            | A::GotoBottom(_)
            | A::ScreenTop(_)
            | A::ScreenBottom(_)
            | A::ScreenMiddle
            | A::HalfPageDown
            | A::HalfPageUp
            | A::PageDown
            | A::PageUp
            | A::SearchNext(..)
            | A::SearchWord(_)
            | A::GotoMark(_)
            | A::LinkMotion(..)
            | A::LinkRepeat(..)
            | A::HeadingMotion(..)
    )
}

/// Scrolling that may move the cursor: fine in visual mode, not after `y`.
fn is_scroll(a: Action) -> bool {
    use Action as A;
    matches!(
        a,
        A::LineDown | A::LineUp | A::CenterCursor | A::CursorToTop | A::CursorToBottom
    )
}

fn motion_kind(a: Action) -> MotionKind {
    use Action as A;
    match a {
        A::Down(_)
        | A::Up(_)
        | A::GotoTop(_)
        | A::GotoBottom(_)
        | A::ScreenTop(_)
        | A::ScreenBottom(_)
        | A::ScreenMiddle
        | A::HalfPageDown
        | A::HalfPageUp
        | A::PageDown
        | A::PageUp
        | A::GotoMark(_) => MotionKind::Linewise,
        A::WordEnd(_) | A::LineEnd(_) => MotionKind::Inclusive,
        _ => MotionKind::Exclusive,
    }
}

/// One drawn grapheme of a rendered row: its column, width and byte range
/// in the row's text.
struct Grapheme {
    col: usize,
    w: usize,
    text: Range<usize>,
}

fn line_text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// Drawn graphemes of `text` (zero-width ones skipped, as motions do).
fn graphemes(text: &str) -> Vec<Grapheme> {
    let mut col = 0;
    let mut out = Vec::new();
    for (i, g) in text.grapheme_indices(true) {
        let w = g.width();
        if w == 0 {
            continue;
        }
        out.push(Grapheme {
            col,
            w,
            text: i..i + g.len(),
        });
        col += w;
    }
    out
}

fn ordered(a: Cursor, b: Cursor) -> (Cursor, Cursor) {
    if (a.row, a.col) <= (b.row, b.col) {
        (a, b)
    } else {
        (b, a)
    }
}

/// The smallest range holding both `a` and `b`.
fn cover(a: Range<usize>, b: Range<usize>) -> Range<usize> {
    a.start.min(b.start)..a.end.max(b.end)
}

/// `Copied …` status text.
fn copied(text: &str) -> String {
    let lines = text.lines().count();
    if text.contains('\n') {
        return format!("Copied {lines} line{}", if lines == 1 { "" } else { "s" });
    }
    let mut short: String = text.chars().take(40).collect();
    if text.chars().nth(40).is_some() {
        short.push('…');
    }
    format!("Copied {short}")
}

/// 1-based line of byte `at` in `src`.
fn line_of(src: &str, at: usize) -> usize {
    src.as_bytes()[..at.min(src.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

/// Bytes of the whole 1-based source lines `a..=b`, newline included.
pub(super) fn line_bytes(src: &str, a: usize, b: usize) -> std::ops::Range<usize> {
    let mut starts = std::iter::once(0).chain(src.match_indices('\n').map(|(i, _)| i + 1));
    let start = starts.clone().nth(a - 1).unwrap_or(src.len());
    let end = starts.nth(b).unwrap_or(src.len());
    start..end
}

impl App {
    /// Keys after `y`: `yy`, `yf`, `yF`, `yu`, or a count and a motion.
    pub(super) fn op_keymap(&self, keys: &[crossterm::event::KeyEvent]) -> KeyResult {
        use VisualAction as V;
        use crossterm::event::{KeyCode, KeyModifiers};
        let count = match (self.visual.op_count, self.count) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(1).saturating_mul(b.unwrap_or(1)).min(MAX_COUNT)),
        };
        let act = |v| KeyResult::Action(Action::Visual(v));
        if let [k] = keys {
            let plain = !k.modifiers.contains(KeyModifiers::CONTROL);
            match k.code {
                KeyCode::Esc => return act(V::OpCancel),
                KeyCode::Char('y' | 'Y') if plain => return act(V::OpLines(count.unwrap_or(1))),
                KeyCode::Char('f') if plain => return act(V::OpPath(true)),
                KeyCode::Char('F') if plain => return act(V::OpPath(false)),
                KeyCode::Char('u') if plain => return act(V::OpLink),
                KeyCode::Char('0') if plain && self.count.is_none() => {
                    return KeyResult::Action(Action::LineStart);
                }
                _ => {}
            }
        }
        match self.normal_keymap_with(keys, count) {
            KeyResult::Action(a) if is_motion(a) => KeyResult::Action(a),
            KeyResult::Action(_) | KeyResult::None => act(V::OpCancel),
            r => r,
        }
    }

    /// Keys in visual mode: motions extend the selection.
    pub(super) fn visual_keymap(&self, keys: &[crossterm::event::KeyEvent]) -> KeyResult {
        use VisualAction as V;
        use crossterm::event::{KeyCode, KeyModifiers};
        let act = |v| KeyResult::Action(Action::Visual(v));
        if let [k] = keys {
            let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
            match k.code {
                KeyCode::Esc => return act(V::Cancel),
                KeyCode::Char('v') if ctrl => return act(V::Start(VisualKind::Block)),
                KeyCode::Char(c) if !ctrl => match c {
                    'y' => return act(V::Yank),
                    'Y' => return act(V::YankLines),
                    'o' => return act(V::Swap),
                    'c' if self.review_enabled() => {
                        return KeyResult::Action(Action::Comment(CommentAction::Start(true)));
                    }
                    'v' => return act(V::Start(VisualKind::Char)),
                    'V' => return act(V::Start(VisualKind::Line)),
                    _ => {}
                },
                _ => {}
            }
        }
        match self.normal_keymap_with(keys, self.count) {
            KeyResult::Action(a) if is_motion(a) || is_scroll(a) => KeyResult::Action(a),
            KeyResult::Action(_) => KeyResult::None,
            r => r,
        }
    }

    /// Run an action from a key: after `y` a motion becomes `y{motion}`.
    pub(super) fn dispatch(&mut self, a: Action) {
        if self.mode == Mode::OpPending && is_motion(a) {
            self.op_motion(a);
        } else {
            self.apply(a);
        }
    }

    /// The visual selection kind, when visual mode is on.
    pub fn visual_kind(&self) -> Option<VisualKind> {
        match self.mode {
            Mode::Visual(k) => Some(k),
            _ => None,
        }
    }

    /// Status-line mode label: `VISUAL  `, `V-LINE  `, `V-BLOCK  `, or "".
    pub fn visual_label(&self) -> &'static str {
        match self.visual_kind() {
            Some(VisualKind::Char) => "VISUAL  ",
            Some(VisualKind::Line) => "V-LINE  ",
            Some(VisualKind::Block) => "V-BLOCK  ",
            None => "",
        }
    }

    /// `C-c`: cancel visual mode or a pending `y`. False when neither is on.
    pub(super) fn visual_interrupt(&mut self) -> bool {
        match self.mode {
            Mode::Visual(_) => self.visual_cancel(),
            Mode::OpPending => self.mode = Mode::Normal,
            _ => return false,
        }
        self.pending.clear();
        self.count = None;
        true
    }

    /// First and last row of the active selection.
    pub(super) fn visual_rows(&self) -> Option<(usize, usize)> {
        let s = self.selection()?;
        let (lo, hi) = ordered(s.anchor, s.cursor);
        Some((lo.row, hi.row))
    }

    fn selection(&self) -> Option<Selection> {
        Some(Selection {
            kind: self.visual_kind()?,
            anchor: self.visual.anchor,
            cursor: self.cursor,
        })
    }

    /// The visual selections as source anchors, before a re-layout.
    pub(super) fn visual_anchors(&self) -> VisualAnchors {
        VisualAnchors {
            active: self
                .visual_kind()
                .and_then(|_| self.anchor_at(self.visual.anchor)),
            cursor: self
                .visual_kind()
                .map(|_| (self.cursor, self.anchor_at(self.cursor))),
            last: self.visual.last_anchors.or_else(|| {
                self.visual.last.map(|s| SelectionAnchors {
                    kind: s.kind,
                    anchor: self.anchor_at(s.anchor),
                    cursor: self.anchor_at(s.cursor),
                })
            }),
        }
    }

    /// Put the visual selections back on their source bytes after a
    /// re-layout. A position that no longer maps keeps its row and column,
    /// clamped to the page; endpoints hidden inside a fold project to the
    /// fold's heading row while keeping `last_anchors` intact for when it
    /// reopens.
    pub(super) fn restore_visual_anchors(&mut self, a: VisualAnchors) {
        let last_row = self.last_row();
        let place = |app: &Self, old: Cursor, anchor: Option<Anchor>| {
            if let Some(row) = anchor.and_then(|(b, _)| app.fold_hidden_row(b)) {
                return Cursor { row, col: 0 };
            }
            app.reanchor(old, anchor).unwrap_or(Cursor {
                row: old.row.min(last_row),
                col: old.col,
            })
        };
        if self.visual_kind().is_some() {
            self.visual.anchor = place(self, self.visual.anchor, a.active);
            if let Some((old, anchor)) = a.cursor {
                self.cursor = place(self, old, anchor);
                self.want_col = self.cursor.col;
            }
        }
        if let (Some(s), Some(sa)) = (self.visual.last, a.last) {
            self.visual.last = Some(Selection {
                kind: sa.kind,
                anchor: place(self, s.anchor, sa.anchor),
                cursor: place(self, s.cursor, sa.cursor),
            });
            self.visual.last_anchors = Some(sa);
        }
    }

    fn visual_cancel(&mut self) {
        let s = self.selection();
        self.visual.last = s;
        self.visual.last_anchors = s.map(|s| SelectionAnchors {
            kind: s.kind,
            anchor: self.anchor_at(s.anchor),
            cursor: self.anchor_at(s.cursor),
        });
        self.mode = Mode::Normal;
    }

    pub(super) fn visual_action(&mut self, a: VisualAction) {
        use VisualAction as V;
        match a {
            V::Start(kind) => match self.mode {
                Mode::Visual(k) if k == kind => self.visual_cancel(),
                Mode::Visual(_) => self.mode = Mode::Visual(kind),
                _ if self.page.is_some() => {
                    self.visual.anchor = self.cursor;
                    self.mode = Mode::Visual(kind);
                }
                _ => {}
            },
            V::Reselect => {
                let Some(s) = self.visual.last else { return };
                self.visual.anchor = s.anchor;
                self.mode = Mode::Visual(s.kind);
                self.cursor = s.cursor;
                self.want_col = s.cursor.col;
                self.clamp_cursor();
            }
            V::Cancel => self.visual_cancel(),
            V::Swap => {
                std::mem::swap(&mut self.visual.anchor, &mut self.cursor);
                self.want_col = self.cursor.col;
                self.clamp_cursor();
            }
            V::Yank | V::YankLines => {
                let Some(start) = self.yank_selection(a == V::YankLines) else {
                    return;
                };
                self.visual_cancel();
                self.cursor = start;
                self.set_col(start.col);
            }
            V::OpStart(count) => {
                if self.page.is_some() {
                    self.visual.op_count = count;
                    self.mode = Mode::OpPending;
                }
            }
            V::OpLines(n) => {
                self.mode = Mode::Normal;
                let row = self.cursor.row;
                let last = (row + n.max(1) - 1).min(self.last_row());
                let text = self.lines_text(row, last);
                self.copy_text(text);
            }
            V::OpPath(absolute) => {
                self.mode = Mode::Normal;
                self.yank_path(absolute);
            }
            V::OpLink => {
                self.mode = Mode::Normal;
                self.yank();
            }
            V::OpCancel => self.mode = Mode::Normal,
        }
    }

    /// Copy the active selection (whole lines if `lines`) and return where
    /// visual `y` puts the cursor. Visual mode stays on (mouse yanks keep
    /// the selection visible; `V::Yank` cancels after).
    pub(super) fn yank_selection(&mut self, lines: bool) -> Option<Cursor> {
        let s = self.selection()?;
        let (lo, hi) = ordered(s.anchor, s.cursor);
        let text = match s.kind {
            _ if lines => self.lines_text(lo.row, hi.row),
            VisualKind::Line => self.lines_text(lo.row, hi.row),
            VisualKind::Char => self.char_text(lo, hi),
            VisualKind::Block => {
                let (c1, c2) = (
                    s.anchor.col.min(s.cursor.col),
                    s.anchor.col.max(s.cursor.col),
                );
                self.block_text(lo.row..=hi.row, c1, c2)
            }
        };
        self.copy_text(text);
        Some(match s.kind {
            VisualKind::Block => Cursor {
                row: lo.row,
                col: s.anchor.col.min(s.cursor.col),
            },
            _ => lo,
        })
    }

    /// Start a `kind` selection from `anchor` to `cursor` (the mouse).
    pub(super) fn visual_select(&mut self, kind: VisualKind, anchor: Cursor, cursor: Cursor) {
        if self.page.is_none() {
            return;
        }
        self.visual.anchor = anchor;
        self.mode = Mode::Visual(kind);
        self.cursor = cursor;
        self.set_col(cursor.col);
    }

    /// Leave visual mode as `Esc` does.
    pub(super) fn visual_leave(&mut self) {
        if self.visual_kind().is_some() {
            self.visual_cancel();
        }
    }

    /// `y{motion}`: run the motion, yank what it covered, put the cursor at
    /// the start of the range (as vim).
    pub(super) fn op_motion(&mut self, motion: Action) {
        self.mode = Mode::Normal;
        let (old, want) = (self.cursor, self.want_col);
        let anchor = self.cursor_anchor();
        // A motion that fails (`'a` with mark a unset, a search that
        // finds nothing) cancels the operator, as in vim; its status
        // message stays.
        let moved = match motion {
            Action::GotoMark(c) => self.goto_mark(c),
            Action::SearchNext(same, c) => self.search_next(same, c.map_or(1, |c| c.max(1))),
            _ => {
                self.apply(motion);
                true
            }
        };
        if !moved {
            return;
        }
        // The motion may have unfolded and re-laid out the page: find the
        // start on its source byte.
        let start = self.reanchor(old, anchor).unwrap_or(old);
        let end = self.cursor;
        let (lo, hi) = ordered(start, end);
        let mut linewise = motion_kind(motion) == MotionKind::Linewise;
        let text = match motion_kind(motion) {
            MotionKind::Linewise => self.lines_text(lo.row, hi.row),
            MotionKind::Inclusive => self.char_text(lo, hi),
            MotionKind::Exclusive => {
                if lo == hi {
                    self.cursor = start;
                    self.want_col = want;
                    return;
                }
                // `:help exclusive-linewise`: ending in column 0 of a later
                // row from at or before the first non-blank is linewise.
                if hi.col == 0 && hi.row > lo.row && lo.col <= self.first_non_blank(lo.row) {
                    linewise = true;
                    self.lines_text(lo.row, hi.row - 1)
                } else {
                    let hi = self.before(hi, lo.row);
                    self.char_text(lo, hi)
                }
            }
        };
        if linewise {
            self.cursor.row = lo.row;
            self.want_col = want;
            self.clamp_cursor();
        } else {
            self.cursor = lo;
            self.set_col(lo.col);
        }
        self.copy_text(text);
    }

    /// Column of the first drawn non-blank grapheme of `row` (0 if none).
    fn first_non_blank(&self, row: usize) -> usize {
        let Some(line) = self.page.as_ref().and_then(|p| p.rendered.lines.get(row)) else {
            return 0;
        };
        let text = line_text(line);
        graphemes(&text)
            .iter()
            .find(|g| !text[g.text.clone()].trim().is_empty())
            .map_or(0, |g| g.col)
    }

    /// The last position before the exclusive end `hi`. At column 0 of a
    /// later row it is the end of the previous row (vim's exclusive rule).
    fn before(&self, hi: Cursor, lo_row: usize) -> Cursor {
        if hi.col > 0 {
            Cursor {
                row: hi.row,
                col: hi.col - 1,
            }
        } else if hi.row > lo_row {
            Cursor {
                row: hi.row - 1,
                col: usize::MAX,
            }
        } else {
            hi
        }
    }

    fn copy_text(&mut self, text: String) {
        if text.is_empty() {
            self.set_status("Nothing to yank");
            return;
        }
        match self.clipboard.copy(&text) {
            Ok(()) => self.set_status(copied(&text)),
            Err(e) => self.set_status(format!("copy failed: {e:#}")),
        }
    }

    pub(super) fn row_segments(&self, row: usize) -> &[Segment] {
        let Some(p) = &self.page else { return &[] };
        super::page::row_segments(&p.rendered.srcmap, row)
    }

    /// Source bytes of the grapheme drawn at `g` on `row`, on grapheme
    /// boundaries. Graphemes of a segment map one to one onto its source
    /// graphemes; when the counts differ (escapes, entities, reflowed
    /// newlines) the index is scaled.
    fn grapheme_bytes(
        &self,
        row: usize,
        text: &str,
        gs: &[Grapheme],
        i: usize,
    ) -> Option<Range<usize>> {
        let p = self.page.as_ref()?;
        let g = &gs[i];
        let seg = self
            .row_segments(row)
            .iter()
            .find(|s| (s.span.col_start..s.span.col_end).contains(&g.col))?;
        let drawn: Vec<&Grapheme> = gs
            .iter()
            .filter(|h| (seg.span.col_start..seg.span.col_end).contains(&h.col))
            .collect();
        let k = drawn.iter().position(|h| h.col == g.col)?;
        let src = p.doc.source.get(seg.src.clone())?;
        let sg: Vec<(usize, &str)> = src.grapheme_indices(true).collect();
        if sg.is_empty() {
            return None;
        }
        let drawn_text: String = drawn.iter().map(|h| &text[h.text.clone()]).collect();
        let (a, b) = if sg.len() == drawn.len() || drawn_text == src {
            (k, k + 1)
        } else {
            let a = k * sg.len() / drawn.len();
            (a, ((k + 1) * sg.len() / drawn.len()).max(a + 1))
        };
        let a = a.min(sg.len() - 1);
        let b = b.min(sg.len()).max(a + 1);
        let start = seg.src.start + sg[a].0;
        let end = seg.src.start + sg[b - 1].0 + sg[b - 1].1.len();
        Some(start..end)
    }

    /// Source bytes from the first to the last grapheme of `row` that lies
    /// in `lo..=hi` and is drawn from source.
    fn row_bytes(&self, row: usize, lo: Cursor, hi: Cursor) -> Option<Range<usize>> {
        let text = line_text(self.page.as_ref()?.rendered.lines.get(row)?);
        let gs = graphemes(&text);
        let selected = |i: &usize| {
            let g = &gs[*i];
            !((row == lo.row && g.col + g.w <= lo.col) || (row == hi.row && g.col > hi.col))
        };
        let bytes = |i| self.grapheme_bytes(row, &text, &gs, i);
        // Drawn graphemes without source (prefixes, bullets) map to
        // nothing; take the first and last that do.
        let first = (0..gs.len()).filter(selected).find_map(bytes)?;
        let last = (0..gs.len()).rev().filter(selected).find_map(bytes)?;
        Some(cover(first, last))
    }

    /// Charwise: source bytes from the first to the last drawn grapheme in
    /// `lo..=hi` (inclusive positions; `col` usize::MAX = end of row).
    fn char_text(&self, lo: Cursor, hi: Cursor) -> String {
        self.char_range(lo, hi)
            .and_then(|r| Some(self.page.as_ref()?.doc.source[r].to_string()))
            .unwrap_or_default()
    }

    /// The bytes [`App::char_text`] copies: what [`App::row_bytes`] of every
    /// selected row covers. Mapping graphemes is slow, so once the outermost
    /// rows with source are mapped, a row between them is only mapped when
    /// one of its segments reaches outside the range so far (wrapped table
    /// cells, footnotes): a row's bytes always lie within its segments.
    fn char_range(&self, lo: Cursor, hi: Cursor) -> Option<Range<usize>> {
        let mut rows = lo.row..hi.row.min(self.last_row()) + 1;
        let row_bytes = |row| self.row_bytes(row, lo, hi);
        let mut range = rows.find_map(row_bytes)?;
        if let Some(b) = rows.by_ref().rev().find_map(row_bytes) {
            range = cover(range, b);
        }
        let map = &self.page.as_ref()?.rendered.srcmap;
        // Bottom up: the lowest row most likely has the last byte.
        for segs in map
            .segments_in(rows)
            .chunk_by(|a, b| a.span.row == b.span.row)
            .rev()
        {
            let inside = |s: &Segment| range.start <= s.src.start && s.src.end <= range.end;
            if !segs.iter().all(inside)
                && let Some(b) = row_bytes(segs[0].span.row)
            {
                range = cover(range, b);
            }
        }
        Some(range)
    }

    /// 1-based inclusive source lines represented by rows `lo..=hi`.
    /// Comments (`anchors`) include blank rows with a source anchor. Linewise
    /// yanks expand folded headings through their section bodies.
    pub(super) fn source_line_range(
        &self,
        lo: usize,
        hi: usize,
        anchors: bool,
    ) -> Option<(usize, usize)> {
        let p = self.page.as_ref()?;
        let src = p.doc.source.as_str();
        let mut bytes: Option<(usize, usize)> = None;
        let mut add_bytes = |start, last| {
            bytes = Some(bytes.map_or((start, last), |(lo, hi)| (lo.min(start), hi.max(last))));
        };
        let mut lines: Option<(usize, usize)> = None;
        let mut add_lines = |start, last| {
            lines = Some(lines.map_or((start, last), |(lo, hi)| (lo.min(start), hi.max(last))));
        };
        let mut last_fold = None;
        for row in lo..=hi.min(self.last_row()) {
            let segs = self.row_segments(row);
            let a = segs.iter().map(|s| s.src.start).min();
            let b = segs.iter().map(|s| s.src.end).max();
            if let (Some(a), Some(b)) = (a, b) {
                add_bytes(a, b.saturating_sub(1).max(a));
            } else if anchors && p.rendered.anchored.get(row).copied().unwrap_or(false) {
                let l = p.rendered.source_lines[row];
                add_lines(l, l);
            }
            // A folded heading's underline or empty title can have no segments.
            if !anchors
                && let Some(h) = p.rendered.row_blocks.get(row).copied().flatten()
                && Some(h) != last_fold
                && p.folds.headings.contains(&h)
                && let Some(body) = p.doc.section_body_range(h)
            {
                last_fold = Some(h);
                add_bytes(p.doc.blocks[h].range().start, body.end.saturating_sub(1));
            }
        }
        // Line numbers are monotonic in byte order, so only the extrema need scans.
        if let Some((start, last)) = bytes {
            add_lines(line_of(src, start), line_of(src, last));
        }
        lines
    }

    /// Linewise: the whole source lines rows `lo..=hi` were drawn from.
    fn lines_text(&self, lo: usize, hi: usize) -> String {
        let Some(p) = &self.page else {
            return String::new();
        };
        let src = &p.doc.source;
        let Some((a, b)) = self.source_line_range(lo, hi, false) else {
            return String::new();
        };
        let mut text = src[line_bytes(src, a, b)].to_string();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text
    }

    /// Blockwise: the rendered text of columns `c1..=c2` on each row.
    fn block_text(&self, rows: std::ops::RangeInclusive<usize>, c1: usize, c2: usize) -> String {
        let Some(p) = &self.page else {
            return String::new();
        };
        let out: Vec<String> = rows
            .filter(|&r| r < p.rendered.lines.len())
            .map(|r| {
                let text = line_text(&p.rendered.lines[r]);
                graphemes(&text)
                    .iter()
                    .filter(|g| g.col + g.w > c1 && g.col <= c2)
                    .map(|g| &text[g.text.clone()])
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect();
        out.join("\n")
    }

    /// Screen spans of the visual selection, for drawing.
    pub fn selection_spans(&self) -> Vec<ScreenSpan> {
        self.selection_spans_in(0..self.last_row() + 1)
    }

    /// Screen spans for the selected rows inside a viewport.
    pub(crate) fn selection_spans_in(&self, rows: Range<usize>) -> Vec<ScreenSpan> {
        let (Some(s), Some(p)) = (self.selection(), &self.page) else {
            return Vec::new();
        };
        let (lo, hi) = ordered(s.anchor, s.cursor);
        let (c1, c2) = (
            s.anchor.col.min(s.cursor.col),
            s.anchor.col.max(s.cursor.col),
        );
        let mut out = Vec::new();
        for row in lo.row.max(rows.start)..(hi.row.min(self.last_row()) + 1).min(rows.end) {
            let Some(line) = p.rendered.lines.get(row) else {
                break;
            };
            let gs = graphemes(&line_text(line));
            let keep = |g: &&Grapheme| match s.kind {
                VisualKind::Line => true,
                VisualKind::Block => g.col + g.w > c1 && g.col <= c2,
                VisualKind::Char => {
                    !((row == lo.row && g.col + g.w <= lo.col) || (row == hi.row && g.col > hi.col))
                }
            };
            let sel: Vec<&Grapheme> = gs.iter().filter(keep).collect();
            let span = match (sel.first(), sel.last()) {
                (Some(a), Some(b)) => ScreenSpan {
                    row,
                    col_start: a.col,
                    col_end: b.col + b.w,
                },
                // An empty row: one cell, so the selection shows.
                _ if s.kind != VisualKind::Block => ScreenSpan {
                    row,
                    col_start: 0,
                    col_end: 1,
                },
                _ => continue,
            };
            out.push(span);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::{MdrootsOptions, StartOptions, StartTarget};
    use super::*;
    use crate::config::{Config, FoldLevel, SidebarShow};

    /// Blocks drawn in every way a row can map to source.
    const BLOCKS: &[(&str, &str)] = &[
        (
            "prose",
            "Plain *some* **bold** text that wraps\nover a soft break, and a hard one  \nhere &amp; an \\* escape.\n",
        ),
        (
            "utf8",
            "Caf\u{e9} e\u{301}t\u{e9} \u{65e5}\u{672c}\u{8a9e}\u{306e}\u{6587}\u{7ae0} \u{1f469}\u{200d}**\u{1f469}** x*\u{301}y* \u{1f1e6}**\u{1f1e7}\u{1f1e8}** end\n",
        ),
        (
            "table",
            "| long first cell that wraps a lot | b |\n|---|--:|\n| caf\u{e9} one two three four | x |\n| y | another cell which wraps \u{65e5}\u{672c} |\n",
        ),
        (
            "mixed",
            "> quoted text that is long enough to wrap\n> - item [link](x.md)\n\n1. one\n2. two `code`\n\n---\n\n$\\alpha^2 + \\beta$ math\n",
        ),
        ("code", "```rust\nfn a() {\n\tb();\n\n}\n```\n"),
        (
            "footnote",
            "Early[^n] ref.\n\n[^n]: The note body, drawn elsewhere.\n\nLate text.\n",
        ),
        (
            "heading",
            "## Folded *head*\n\nhidden body\n\n### Child\n\nmore hidden\n",
        ),
        ("setext", "Top\n===\n\n\n\nafter blanks\n"),
        ("html", "<div>\n  raw html\n</div>\n\n<!-- note -->\n"),
    ];

    fn app(dir: &Path, text: &str, cols: u16, fold: FoldLevel) -> App {
        let path = dir.join("a.md");
        std::fs::write(&path, text).unwrap();
        let mut config = Config::default();
        config.sidebar.show = SidebarShow::Never;
        config.lsp.server = vec![];
        config.render.fold = fold;
        let opts = StartOptions {
            target: StartTarget::File(path),
            tree_root: dir.to_path_buf(),
            config,
            review_cache: Some(dir.join("cache")),
            mdroots: MdrootsOptions::memory(),
        };
        App::new(opts, (cols, 12)).unwrap()
    }

    /// Compare with mapping every selected grapheme of every row, over every
    /// pair of rows.
    fn check(app: &App, what: &str) {
        let p = app.page.as_ref().unwrap();
        let mapped: Vec<Vec<(usize, usize, Range<usize>)>> = (0..app.total_rows())
            .map(|row| {
                let text = line_text(&p.rendered.lines[row]);
                let gs = graphemes(&text);
                (0..gs.len())
                    .filter_map(|i| {
                        let src = app.grapheme_bytes(row, &text, &gs, i)?;
                        Some((gs[i].col, gs[i].col + gs[i].w, src))
                    })
                    .collect()
            })
            .collect();
        let reference = |lo: Cursor, hi: Cursor| {
            let mut range: Option<Range<usize>> = None;
            for (row, gs) in mapped.iter().enumerate().take(hi.row + 1).skip(lo.row) {
                let mut sel = gs
                    .iter()
                    .filter(|(_, end, _)| row != lo.row || *end > lo.col)
                    .filter(|(col, _, _)| row != hi.row || *col <= hi.col)
                    .map(|(_, _, src)| src.clone());
                let first = sel.next();
                for b in first.into_iter().chain(sel.next_back()) {
                    range = Some(range.map_or(b.clone(), |r| cover(r, b)));
                }
            }
            range.map_or("", |r| &p.doc.source[r])
        };
        for a in 0..mapped.len() {
            for b in a..mapped.len() {
                for (c1, c2) in [(0, usize::MAX), (3, 11), (11, 3)] {
                    let (lo, hi) = ordered(Cursor { row: a, col: c1 }, Cursor { row: b, col: c2 });
                    let got = app.char_text(lo, hi);
                    assert_eq!(got, reference(lo, hi), "{what}: {lo:?}..={hi:?}");
                }
            }
        }
    }

    #[test]
    fn charwise_text_matches_mapping_every_grapheme() {
        let dir = tempfile::tempdir().unwrap();
        let all: String = BLOCKS.iter().map(|(_, b)| format!("{b}\n")).collect();
        for cols in [16, 40] {
            for (name, text) in BLOCKS.iter().copied().chain([("all", all.as_str())]) {
                for fold in [FoldLevel::Off, FoldLevel::Level(2)] {
                    let mut app = app(dir.path(), text, cols, fold);
                    check(&app, &format!("{name} at {cols}, fold {fold:?}"));
                    app.set_raw(true);
                    check(&app, &format!("{name} raw at {cols}"));
                }
            }
        }
    }

    #[test]
    fn charwise_text_maps_rows_reaching_past_the_last_one() {
        let dir = tempfile::tempdir().unwrap();
        // The first cell wraps past the end of the second one, so the last
        // byte is drawn neither on the first row nor on the last.
        let text = "intro\n\n| a b c d e f g h i j k l m | zz |\n|---|---|\n";
        let app = app(dir.path(), text, 16, FoldLevel::Off);
        let hi = Cursor {
            row: app.last_row(),
            col: usize::MAX,
        };
        let got = app.char_text(Cursor::default(), hi);
        assert_eq!(got, "intro\n\n| a b c d e f g h i j k l m | zz");
    }

    #[test]
    fn charwise_text_of_blank_rows_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let app = app(dir.path(), "one\n\ntwo\n", 40, FoldLevel::Off);
        let at = |row, col| Cursor { row, col };
        assert_eq!(app.char_text(at(1, 0), at(1, usize::MAX)), "");
        assert_eq!(app.char_text(at(1, 0), at(2, usize::MAX)), "two");
        assert_eq!(app.char_text(at(0, 0), at(1, 0)), "one");
        assert_eq!(app.char_text(at(9, 0), at(9, 5)), "");
    }
}
