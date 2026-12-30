//! Loading documents and laying them out at the current width.

use std::cell::OnceCell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;

use super::{App, Cursor, Mode, Page};
use crate::doc::{self, Document, FoldKey};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::render::{self, RenderedPage, Segment, SrcMap};

/// A layout-independent position: a source byte and a row offset. Offset
/// 0: the position is on that byte. Otherwise it is on a row with no
/// source, that many rows below (positive) or above (negative) the row
/// drawing the byte.
pub(super) type Anchor = (usize, isize);

/// How a page is shown again (reload, history): what replaces the config's
/// folds and the rendered view, known before the first layout.
pub(super) struct PageView {
    pub(super) raw: bool,
    pub(super) fm_folded: bool,
    /// The folded headings; ones the document no longer has are ignored.
    pub(super) folded_headings: Vec<FoldKey>,
}

impl App {
    /// Load and render `path`, cursor to the top. An I/O error is returned;
    /// a binary file leaves the current page unchanged and sets the status.
    pub fn open_file(&mut self, path: &Path) -> anyhow::Result<()> {
        let bytes = std::fs::read(path).with_context(|| format!("{}", path.display()))?;
        self.open_bytes(path, &bytes, None);
        Ok(())
    }

    /// Show `bytes` as the page for `path`, as `view` or (`None`) as a new
    /// page. False (page unchanged) when the bytes look binary.
    pub(super) fn open_bytes(
        &mut self,
        path: &Path,
        bytes: &[u8],
        view: Option<&PageView>,
    ) -> bool {
        let Some(doc) = doc::from_bytes(bytes) else {
            self.set_status("looks binary");
            return false;
        };
        let lossy = doc.lossy;
        self.loaded_hash = Some(super::watch::content_hash(bytes));
        self.set_page(Some(path.to_path_buf()), doc, view);
        if lossy {
            self.set_status("not valid UTF-8");
        }
        true
    }

    pub(super) fn open_stdin(&mut self, text: Arc<String>, view: Option<&PageView>) {
        self.loaded_hash = None;
        self.set_page(None, doc::parse(text.as_ref().clone()), view);
        self.stdin = Some(text);
    }

    fn set_page(&mut self, path: Option<PathBuf>, mut doc: Document, view: Option<&PageView>) {
        self.add_code_path_links(path.as_deref(), &mut doc);
        // Before the layout, so the first render uses the right width.
        let first = self.sidebar_page_loading();
        self.sidebar_auto_reading();
        let raw = view.is_some_and(|v| v.raw);
        let folds = match view {
            Some(v) => super::fold::folds_from_keys(&doc, v.fm_folded, &v.folded_headings),
            None => render::FoldState::from_config(
                &doc,
                self.config.render.fold,
                self.config.render.fold_front_matter,
            ),
        };
        let rendered = self.render_page(&doc, raw, &folds);
        self.page = Some(Page {
            path,
            doc,
            rendered,
            raw,
            folds,
        });
        self.placeholder = None;
        self.rebuild_rows();
        self.cursor = Cursor::default();
        self.want_col = 0;
        self.scroll = 0;
        self.status.clear();
        self.stdin = None;
        self.banner = None;
        self.visual = Default::default();
        // The selection anchor and a pending `y` belong to the old page.
        if matches!(self.mode, Mode::Visual(_) | Mode::OpPending) {
            self.mode = Mode::Normal;
        }
        self.refresh_search();
        self.retarget_watch();
        self.lsp_page_changed();
        self.sync_tree();
        self.sidebar_page_loaded(first);
        self.review_page_changed();
    }

    /// Lay out `doc` at the current width, as raw source or rendered
    /// with `folds` applied.
    pub(super) fn render_page(
        &self,
        doc: &Document,
        raw: bool,
        folds: &render::FoldState,
    ) -> RenderedPage {
        let width = self.render_width();
        let cache = &mut *self.highlight.borrow_mut();
        if raw {
            render::render_raw_cached(doc, width, &self.theme, Some(cache))
        } else {
            render::render_page_cached(doc, width, &self.theme, folds, Some(cache))
        }
    }

    pub(super) fn render_width(&self) -> u16 {
        let cols = self
            .size
            .0
            .saturating_sub(self.sidebar_cols())
            .saturating_sub(self.review_gutter());
        cols.min(self.config.render.max_width).max(1)
    }

    /// Forget every row's cells: called after each layout replacement.
    pub(super) fn rebuild_rows(&mut self) {
        self.review.line_rows.get_mut().clear();
        let n = self.page.as_ref().map_or(0, |p| p.rendered.lines.len());
        self.rows = std::iter::repeat_with(OnceCell::new).take(n).collect();
    }

    /// Where the cursor is, as a source byte (see [`App::anchor_at`]).
    pub(super) fn cursor_anchor(&self) -> Option<Anchor> {
        self.anchor_at(self.cursor)
    }

    /// Where `c` is, layout-independently: the source byte drawn at `c`
    /// (offset 0). On a row with no source (a blank separator) the last
    /// byte of the nearest row above with source and the number of rows
    /// down from it, or, above the first such row, the first byte of the
    /// next one and the (negative) rows up from it.
    pub(super) fn anchor_at(&self, c: Cursor) -> Option<Anchor> {
        let p = self.page.as_ref()?;
        let map = &p.rendered.srcmap;
        if let Some(b) = source_at(map, &p.doc.source, c.row, c.col) {
            return Some((b, 0));
        }
        let rows = |r: usize| self.row_segments(r);
        if let Some(r) = (0..c.row).rev().find(|&r| !rows(r).is_empty()) {
            let b = rows(r).iter().map(|s| s.src.end - 1).max()?;
            return Some((b, (c.row - r) as isize));
        }
        let n = p.rendered.lines.len();
        let r = (c.row + 1..n).find(|&r| !rows(r).is_empty())?;
        let b = rows(r).iter().map(|s| s.src.start).min()?;
        Some((b, c.row as isize - r as isize))
    }

    /// Row and (unsnapped) column of an anchor on the current layout.
    fn anchor_row_col(&self, (byte, off): Anchor) -> Option<(usize, usize)> {
        let p = self.page.as_ref()?;
        let map = &p.rendered.srcmap;
        let row = map.row_for(byte)?;
        if off == 0 {
            return Some((row, col_for(map, &p.doc.source, byte)));
        }
        let last = p.rendered.lines.len().saturating_sub(1);
        Some((row.saturating_add_signed(off).min(last), 0))
    }

    /// The position of an anchor from [`App::anchor_at`] on the current
    /// layout, on a grapheme boundary.
    pub(super) fn anchor_cursor(&self, anchor: Anchor) -> Option<Cursor> {
        let (row, col) = self.anchor_row_col(anchor)?;
        Some(Cursor {
            row,
            col: self.snap_col(row, col),
        })
    }

    /// Where `old`, which was at `anchor` before a re-layout, is now:
    /// `old` itself when it still maps to `anchor` (the layout did not move
    /// it; exact on blank rows too), else the anchor's new position.
    pub(super) fn reanchor(&self, old: Cursor, anchor: Option<Anchor>) -> Option<Cursor> {
        let a = anchor?;
        if self.anchor_at(old) == Some(a) {
            return Some(old);
        }
        self.anchor_cursor(a)
    }

    /// Put the cursor back on an anchor from [`App::cursor_anchor`]. From
    /// a blank row it lands at the start of the row holding the anchor
    /// byte (the row above), not on the blank row.
    pub(super) fn restore_anchor(&mut self, anchor: Option<Anchor>) {
        let at = anchor.and_then(|(b, off)| self.anchor_row_col((b, 0)).map(|rc| (rc, off)));
        if let Some(((row, col), off)) = at {
            self.cursor.row = row;
            self.want_col = if off == 0 { col } else { 0 };
        }
        self.set_col(self.want_col);
    }

    /// Update the terminal size and re-render when the layout width changes,
    /// keeping the cursor and visual selections on the same source bytes.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let anchor = self.cursor_anchor();
        let visual = self.visual_anchors();
        self.size = (cols, rows);
        if self
            .page
            .as_ref()
            .is_some_and(|p| p.rendered.width == self.render_width())
        {
            self.reset_search_last_hit();
        } else {
            if let Some(p) = &self.page {
                let rendered = self.render_page(&p.doc, p.raw, &p.folds);
                if let Some(p) = &mut self.page {
                    p.rendered = rendered;
                }
            }
            self.rebuild_rows();
            self.refresh_search();
        }
        self.restore_anchor(anchor);
        self.restore_visual_anchors(visual);
        self.keep_visible();
    }
}

/// The segments drawn on `row`.
pub(super) fn row_segments(map: &SrcMap, row: usize) -> &[Segment] {
    let lo = map.segments.partition_point(|s| s.span.row < row);
    let hi = map.segments.partition_point(|s| s.span.row <= row);
    &map.segments[lo..hi]
}

/// One source grapheme of a segment and the columns it is drawn on.
pub(super) struct Drawn {
    pub(super) src: Range<usize>,
    pub(super) col: usize,
    pub(super) w: usize,
}

/// The source graphemes of `seg` with their columns, when the segment
/// draws its source one grapheme per cell as the renderer does: verbatim
/// (tabs as four columns, control characters as one) or as prose, where
/// each whitespace grapheme is collapsed to one space. `None` when neither
/// adds up to the span (converted math, markers): callers then scale.
pub(super) fn drawn_graphemes(src: &str, seg: &Segment) -> Option<Vec<Drawn>> {
    let text = src.get(seg.src.clone())?;
    let layout = |collapsed: bool| {
        let mut col = seg.span.col_start;
        let mut out = Vec::new();
        for (i, g) in text.grapheme_indices(true) {
            let w = if collapsed && g.chars().all(char::is_whitespace) {
                1
            } else if g == "\t" {
                4
            } else if g.chars().any(char::is_control) {
                1
            } else {
                g.width()
            };
            let start = seg.src.start + i;
            out.push(Drawn {
                src: start..start + g.len(),
                col,
                w,
            });
            col += w;
        }
        (col == seg.span.col_end).then_some(out)
    };
    layout(false).or_else(|| layout(true))
}

/// The source byte drawn at (`row`, `col`): exactly the grapheme there
/// when the segment draws its source grapheme by grapheme (see
/// [`drawn_graphemes`]), else [`SrcMap::source_at`]'s scaled estimate.
fn source_at(map: &SrcMap, source: &str, row: usize, col: usize) -> Option<usize> {
    let exact = row_segments(map, row)
        .iter()
        .find(|s| (s.span.col_start..s.span.col_end).contains(&col))
        .and_then(|s| drawn_graphemes(source, s))
        .and_then(|gs| gs.into_iter().find(|g| (g.col..g.col + g.w).contains(&col)))
        .map(|g| g.src.start);
    exact.or_else(|| map.source_at(row, col))
}

/// Screen column of `byte` on the first segment drawn at or after it:
/// the column of the grapheme holding it, exactly when the segment draws
/// its source grapheme by grapheme, else scaled.
fn col_for(map: &SrcMap, source: &str, byte: usize) -> usize {
    let Some(s) = map.segments.iter().find(|s| s.src.end > byte) else {
        return 0;
    };
    if byte <= s.src.start {
        return s.span.col_start;
    }
    if let Some(gs) = drawn_graphemes(source, s) {
        return gs
            .iter()
            .rev()
            .find(|g| g.w > 0 && g.src.start <= byte)
            .map_or(s.span.col_start, |g| g.col);
    }
    let cols = s.span.col_end - s.span.col_start;
    let len = (s.src.end - s.src.start).max(1);
    s.span.col_start + (byte - s.src.start) * cols / len
}

#[cfg(test)]
mod tests {
    use super::super::motion::row_cells;
    use super::super::{MdrootsOptions, StartOptions, StartTarget};
    use super::*;
    use crate::config::{Config, SidebarShow};

    fn app(dir: &Path, text: &str) -> App {
        let path = dir.join("a.md");
        std::fs::write(&path, text).unwrap();
        let mut config = Config::default();
        config.sidebar.show = SidebarShow::Never;
        config.lsp.server = vec![];
        let opts = StartOptions {
            target: StartTarget::File(path),
            tree_root: dir.to_path_buf(),
            config,
            review_cache: Some(dir.join("cache")),
            mdroots: MdrootsOptions::memory(),
        };
        App::new(opts, (40, 12)).unwrap()
    }

    fn computed(app: &App) -> usize {
        app.rows.iter().filter(|c| c.get().is_some()).count()
    }

    /// Every row's cells are those of the line drawn there now.
    fn check_cells(app: &App) {
        let lines = &app.page.as_ref().unwrap().rendered.lines;
        assert_eq!(app.total_rows(), lines.len());
        for (r, line) in lines.iter().enumerate() {
            assert_eq!(app.cells(r), row_cells(line), "row {r}");
        }
        assert!(app.cells(lines.len()).is_empty());
    }

    const TEXT: &str = "# T\n\nfoo, b\u{e9}e \u{65e5}\u{672c} [l](x)\n\n```rust\nlet a = 1;\n\nlet b;\n```\n\n- one\n- two\n";

    #[test]
    fn cells_are_computed_on_use_and_match_the_drawn_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), TEXT);
        assert!(computed(&app) < app.total_rows(), "not all up front");
        check_cells(&app);
        app.resize(9, 12);
        assert!(computed(&app) < app.total_rows());
        check_cells(&app);
        app.set_raw(true);
        check_cells(&app);
        app.page = None;
        assert!(app.cells(0).is_empty());
    }

    #[test]
    fn a_new_layout_with_as_many_rows_drops_the_old_cells() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), "one two\n\nx\n");
        check_cells(&app);
        let rows = app.total_rows();
        std::fs::write(dir.path().join("a.md"), "a bc, d\n\nlonger\n").unwrap();
        app.reload();
        assert_eq!(app.total_rows(), rows);
        check_cells(&app);
    }

    #[test]
    fn row_has_source_asks_the_anchor_before_the_cells() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), TEXT);
        app.rebuild_rows();
        let p = app.page.as_ref().unwrap();
        for (r, line) in p.rendered.lines.iter().enumerate() {
            let want = !row_cells(line).is_empty() || p.rendered.anchored[r];
            assert_eq!(app.row_has_source(r), want, "row {r}");
            assert_eq!(app.rows[r].get().is_none(), p.rendered.anchored[r]);
        }
        assert!(p.rendered.anchored.contains(&false), "has separators");
        assert!(!app.row_has_source(app.total_rows()));
    }

    /// Layouts run by `f` on a rendered page with one code block.
    fn layouts(app: &mut App, f: impl FnOnce(&mut App)) -> u64 {
        let before = app.highlight.borrow().code_uses();
        f(app);
        app.highlight.borrow().code_uses() - before
    }

    #[test]
    fn reload_and_history_restore_lay_the_page_out_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), &format!("{TEXT}\n# Folded\n\nbody\n"));
        let last = app.page.as_ref().unwrap().doc.source.find("body").unwrap();
        let folds = |app: &App| app.page.as_ref().unwrap().folds.clone();
        // A fold the config default does not have.
        app.cursor = app.anchor_cursor((last, 0)).unwrap();
        for c in "zc".chars() {
            app.handle_key(crossterm::event::KeyCode::Char(c).into());
        }
        let folded = folds(&app);
        assert_eq!(folded.headings.len(), 1);
        assert_eq!(layouts(&mut app, App::reload), 1);
        assert_eq!(folds(&app), folded);

        let b = dir.path().join("b.md");
        std::fs::write(&b, "other\n").unwrap();
        app.open_link_file(b, None, "b.md");
        assert_eq!(layouts(&mut app, App::back), 1);
        assert_eq!(folds(&app), folded);

        // Raw: no rendered layout on the way.
        app.set_raw(true);
        assert_eq!(layouts(&mut app, App::reload), 0);
        assert!(app.raw());
        assert_eq!(folds(&app), folded);
    }
}
