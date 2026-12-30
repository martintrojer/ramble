//! Folds (`za zA zc zC zo zO zm zr zM zR`, `Enter`): the per-page
//! [`FoldState`] of front matter and headings, and the re-layout.
//! Everything is a no-op in raw view, which ignores folds.

use std::cell::OnceCell;

use super::App;
use super::page::Anchor;
use crate::doc::{Block, Document, FoldKey};
use crate::render::{self, FoldPatch, FoldState};

/// What the cursor row belongs to.
enum Where {
    FrontMatter,
    /// A row belonging directly to top-level block `usize`.
    Block(usize),
    /// A blank separator row immediately following top-level block `usize`.
    AfterBlock(usize),
}

fn foldable(doc: &Document, i: usize) -> bool {
    doc.section_body_range(i).is_some()
}

fn level(doc: &Document, i: usize) -> u8 {
    match doc.blocks[i] {
        Block::Heading { level, .. } => level,
        _ => 0,
    }
}

/// Foldable headings inside the section of heading `b`.
fn nested(doc: &Document, b: usize) -> impl Iterator<Item = usize> + '_ {
    (b + 1..doc.section_end(b)).filter(|&i| foldable(doc, i))
}

/// Foldable headings shown (not inside a folded one), with whether each
/// is folded.
fn visible(doc: &Document, folds: &FoldState) -> Vec<(usize, bool)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < doc.blocks.len() {
        if foldable(doc, i) {
            let folded = folds.headings.contains(&i);
            out.push((i, folded));
            if folded {
                i = doc.section_end(i);
                continue;
            }
        }
        i += 1;
    }
    out
}

/// The folded headings of `folds` by identity.
pub(super) fn fold_keys(doc: &Document, folds: &FoldState) -> Vec<FoldKey> {
    if folds.headings.is_empty() {
        return Vec::new();
    }
    doc.top_level_fold_keys()
        .into_iter()
        .filter(|(i, _)| folds.headings.contains(i))
        .map(|(_, k)| k)
        .collect()
}

/// Folds of `doc` from saved state: headings are matched by [`FoldKey`],
/// unmatched ones start unfolded.
pub(super) fn folds_from_keys(doc: &Document, fm_folded: bool, keys: &[FoldKey]) -> FoldState {
    let headings = if keys.is_empty() {
        Default::default()
    } else {
        let wanted: std::collections::HashSet<&FoldKey> = keys.iter().collect();
        doc.top_level_fold_keys()
            .into_iter()
            .filter(|(i, k)| foldable(doc, *i) && wanted.contains(k))
            .map(|(i, _)| i)
            .collect()
    };
    FoldState {
        fm_folded,
        headings,
    }
}

impl App {
    /// Whether the current page's front matter is expanded.
    pub fn front_matter_expanded(&self) -> bool {
        self.page
            .as_ref()
            .is_some_and(|p| p.doc.front_matter.is_some() && !p.folds.fm_folded)
    }

    fn fold_where(&self) -> Option<Where> {
        let p = self.page.as_ref().filter(|p| !p.raw)?;
        let r = self.cursor.row;
        if p.rendered.fm_rows.contains(&r) {
            return Some(Where::FrontMatter);
        }
        if let Some(Some(b)) = p.rendered.row_blocks.get(r).copied() {
            return Some(Where::Block(b));
        }
        let top = r.min(p.rendered.row_blocks.len().checked_sub(1)?);
        (0..top)
            .rev()
            .find_map(|i| p.rendered.row_blocks[i])
            .map(Where::AfterBlock)
    }

    /// `Enter` folds instead of following: on the front-matter marker, or
    /// on a foldable heading's rows when the cursor is not on a link.
    pub(super) fn enter_folds(&self) -> bool {
        let Some(p) = self.page.as_ref().filter(|p| !p.raw) else {
            return false;
        };
        if self.cursor.row == 0 && p.rendered.fm_rows.contains(&0) {
            return true;
        }
        let heading = p
            .rendered
            .row_blocks
            .get(self.cursor.row)
            .copied()
            .flatten()
            .is_some_and(|b| foldable(&p.doc, b));
        heading && self.link_under_cursor().is_none()
    }

    /// Compute new folds from the current ones and the cursor, and apply.
    fn fold_with(&mut self, f: impl FnOnce(&Document, &mut FoldState, Option<Where>)) {
        let w = self.fold_where();
        let Some(p) = self.page.as_ref().filter(|p| !p.raw) else {
            return;
        };
        let mut folds = p.folds.clone();
        f(&p.doc, &mut folds, w);
        self.apply_folds(folds);
    }

    /// `za` / `zA`.
    pub(super) fn fold_toggle(&mut self, recursive: bool) {
        self.fold_with(|doc, folds, w| match w {
            Some(Where::FrontMatter) => folds.fm_folded = !folds.fm_folded,
            Some(Where::Block(b)) => {
                let (t, close) = if foldable(doc, b) {
                    (b, !folds.headings.contains(&b))
                } else if let Some(t) = doc.enclosing_heading(b) {
                    (t, true)
                } else {
                    return;
                };
                set(doc, folds, t, close, recursive);
            }
            Some(Where::AfterBlock(b)) => {
                let t = if foldable(doc, b) && !folds.headings.contains(&b) {
                    Some(b)
                } else {
                    doc.enclosing_heading(b)
                };
                if let Some(t) = t {
                    set(doc, folds, t, true, recursive);
                }
            }
            None => {}
        });
    }

    /// `zc` / `zC`.
    pub(super) fn fold_close(&mut self, recursive: bool) {
        self.fold_with(|doc, folds, w| match w {
            Some(Where::FrontMatter) => folds.fm_folded = true,
            Some(Where::Block(b) | Where::AfterBlock(b)) => {
                let t = if foldable(doc, b) && !folds.headings.contains(&b) {
                    Some(b)
                } else {
                    doc.enclosing_heading(b)
                };
                if let Some(t) = t {
                    set(doc, folds, t, true, recursive);
                }
            }
            None => {}
        });
    }

    /// `zo` / `zO`.
    pub(super) fn fold_open(&mut self, recursive: bool) {
        self.fold_with(|doc, folds, w| match w {
            Some(Where::FrontMatter) => folds.fm_folded = false,
            Some(Where::Block(b)) if foldable(doc, b) => set(doc, folds, b, false, recursive),
            _ => {}
        });
    }

    /// `zm`: fold every heading as deep as the deepest open visible one.
    pub(super) fn fold_more(&mut self) {
        self.fold_with(|doc, folds, _| {
            let deepest = visible(doc, folds)
                .into_iter()
                .filter(|&(_, folded)| !folded)
                .map(|(i, _)| level(doc, i))
                .max();
            if let Some(l) = deepest {
                folds.headings.extend(
                    (0..doc.blocks.len()).filter(|&i| foldable(doc, i) && level(doc, i) >= l),
                );
            }
        });
    }

    /// `zr`: open every heading as shallow as the shallowest folded visible one.
    pub(super) fn fold_less(&mut self) {
        self.fold_with(|doc, folds, _| {
            let shallowest = visible(doc, folds)
                .into_iter()
                .filter(|&(_, folded)| folded)
                .map(|(i, _)| level(doc, i))
                .min();
            if let Some(l) = shallowest {
                folds.headings.retain(|&i| level(doc, i) > l);
            }
        });
    }

    /// `zM`.
    pub(super) fn fold_close_all(&mut self) {
        self.fold_with(|doc, folds, _| {
            if doc.front_matter.is_some() {
                folds.fm_folded = true;
            }
            folds.headings = (0..doc.blocks.len())
                .filter(|&i| foldable(doc, i))
                .collect();
        });
    }

    /// `zR`.
    pub(super) fn fold_open_all(&mut self) {
        self.fold_with(|doc, folds, _| {
            if doc.front_matter.is_some() {
                folds.fm_folded = false;
            }
            folds.headings.clear();
        });
    }

    /// Source byte of the cursor for fold-containment checks: on an anchored
    /// row with no drawn segments (blank raw line or empty code line), uses
    /// that row's own source line start instead of borrowing the row above.
    pub(super) fn fold_cursor_byte(&self) -> Option<usize> {
        let p = self.page.as_ref()?;
        let row = self.cursor.row;
        if p.rendered.anchored.get(row) == Some(&true) && self.row_segments(row).is_empty() {
            let line = p.rendered.source_lines.get(row).copied()?;
            return Some(line_start_byte(&p.doc.source, line));
        }
        self.cursor_anchor().map(|(b, _)| b)
    }

    /// Lay the page out with `folds`, keeping the cursor on its source byte
    /// (see [`App::fold_place`]) and the visual selections. Nothing in raw
    /// view or when nothing changes.
    pub(super) fn apply_folds(&mut self, folds: FoldState) {
        let Some(p) = &self.page else { return };
        if p.raw || p.folds == folds {
            return;
        }
        let anchor = self.cursor_anchor();
        let fold_byte = self.fold_cursor_byte();
        let segless_block = if self.row_segments(self.cursor.row).is_empty() {
            p.rendered
                .row_blocks
                .get(self.cursor.row)
                .copied()
                .flatten()
        } else {
            None
        };
        let visual = self.visual_anchors();
        match self.fold_patch(&folds) {
            Some(patch) => {
                if let FoldPatch::Splice(s) = patch
                    && let Some(p) = &mut self.page
                {
                    self.rows.splice(
                        s.rows.clone(),
                        std::iter::repeat_with(OnceCell::new).take(s.fragment.lines.len()),
                    );
                    p.rendered.splice(*s);
                    self.review.line_rows.get_mut().clear();
                }
            }
            None => {
                let rendered = self.render_page(&p.doc, false, &folds);
                if let Some(p) = &mut self.page {
                    p.rendered = rendered;
                }
                self.rebuild_rows();
            }
        }
        if let Some(p) = &mut self.page {
            p.folds = folds;
        }
        self.refresh_search();
        if let Some(row) = segless_block.and_then(|b| {
            self.page
                .as_ref()
                .and_then(|p| p.rendered.row_blocks.iter().position(|x| *x == Some(b)))
        }) {
            self.cursor.row = row;
            self.want_col = 0;
            self.set_col(0);
        } else {
            self.fold_place(anchor, fold_byte);
        }
        self.restore_visual_anchors(visual);
        self.keep_visible();
    }

    /// The patch from the current layout to the one with `folds`; `None`
    /// when the page must be laid out in full.
    fn fold_patch(&self, folds: &FoldState) -> Option<FoldPatch> {
        #[cfg(test)]
        if tests::FULL.get() {
            return None;
        }
        let p = self.page.as_ref().filter(|p| !p.raw)?;
        if self.rows.len() != p.rendered.lines.len() {
            return None;
        }
        let width = self.render_width();
        render::fold_patch(
            &p.doc,
            width,
            &self.theme,
            &p.rendered,
            &p.folds,
            folds,
            Some(&mut self.highlight.borrow_mut()),
        )
    }

    /// Put the cursor back on `anchor` after a re-layout: on row 0 when its
    /// byte is now in folded front matter, on the first row of the
    /// outermost folded heading whose body holds it, else on the byte.
    pub(super) fn fold_place(&mut self, anchor: Option<Anchor>, fold_byte: Option<usize>) {
        match fold_byte.and_then(|byte| self.fold_hidden_row(byte)) {
            Some(row) => {
                self.cursor.row = row;
                self.want_col = 0;
                self.set_col(0);
            }
            None => self.restore_anchor(anchor),
        }
    }

    /// The row standing in for `byte` when a fold hides it.
    pub(super) fn fold_hidden_row(&self, byte: usize) -> Option<usize> {
        let p = self.page.as_ref().filter(|p| !p.raw)?;
        if p.folds.fm_folded
            && p.doc
                .front_matter
                .as_ref()
                .is_some_and(|r| r.contains(&byte))
        {
            return Some(0);
        }
        // Ascending block index: the first match is the outermost.
        let h = p.folds.headings.iter().find(|&&i| {
            p.doc
                .section_body_range(i)
                .is_some_and(|r| r.contains(&byte))
        })?;
        p.rendered.row_blocks.iter().position(|b| *b == Some(*h))
    }

    /// Unfold whatever hides source `byte`; true when something opened.
    /// Nothing in raw view.
    pub fn unfold_to_byte(&mut self, byte: usize) -> bool {
        let Some(p) = self.page.as_ref().filter(|p| !p.raw) else {
            return false;
        };
        let mut folds = p.folds.clone();
        folds.headings.retain(|&i| {
            !p.doc
                .section_body_range(i)
                .is_some_and(|r| r.contains(&byte))
        });
        if p.doc
            .front_matter
            .as_ref()
            .is_some_and(|r| r.contains(&byte))
        {
            folds.fm_folded = false;
        }
        if folds == p.folds {
            return false;
        }
        self.apply_folds(folds);
        true
    }

    /// [`App::unfold_to_byte`] for the start of 1-based source `line`.
    pub fn unfold_to_line(&mut self, line: usize) -> bool {
        let Some(p) = self.page.as_ref().filter(|p| !p.raw) else {
            return false;
        };
        let src = p.doc.source.as_str();
        let scan = if p.folds.headings.is_empty() {
            let Some(fm) = p.doc.front_matter.as_ref().filter(|_| p.folds.fm_folded) else {
                return false;
            };
            // Only front matter can hide this line. If the prefix has no
            // such line start, the rest of the file is outside the fold.
            &src[..fm.end]
        } else {
            src
        };
        let byte = find_line_start(scan, line).unwrap_or_else(|| src.len().saturating_sub(1));
        self.unfold_to_byte(byte)
    }
}

pub(super) fn line_start_byte(src: &str, line: usize) -> usize {
    find_line_start(src, line).unwrap_or_else(|| src.len().saturating_sub(1))
}

fn find_line_start(src: &str, line: usize) -> Option<usize> {
    match line {
        0 | 1 => Some(0),
        _ => src.match_indices('\n').nth(line - 2).map(|(i, _)| i + 1),
    }
}

/// Fold (`close`) or open heading `t`, and its nested ones when `recursive`.
fn set(doc: &Document, folds: &mut FoldState, t: usize, close: bool, recursive: bool) {
    let all = std::iter::once(t).chain(nested(doc, t).filter(|_| recursive));
    for i in all.collect::<Vec<_>>() {
        if close {
            folds.headings.insert(i);
        } else {
            folds.headings.remove(&i);
        }
    }
}

/// The spliced layout against the full one, down to the private state
/// (motion cells, search, visual anchors). `tests/fold.rs` holds the
/// key-driven checks of the public page.
#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::path::Path;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use proptest::prelude::*;

    use super::*;
    use crate::app::{StartOptions, StartTarget};
    use crate::config::{Config, SidebarShow};

    thread_local! {
        /// Lay out in full on every fold change.
        pub(super) static FULL: Cell<bool> = const { Cell::new(false) };
    }

    fn app(dir: &Path, src: &str, cols: u16) -> App {
        let path = dir.join("a.md");
        std::fs::write(&path, src).unwrap();
        let mut config = Config::default();
        config.sidebar.show = SidebarShow::Never;
        config.lsp.server = vec![];
        let opts = StartOptions {
            target: StartTarget::File(path),
            tree_root: dir.to_path_buf(),
            config,
            review_cache: None,
            mdroots: crate::app::MdrootsOptions::memory(),
        };
        App::new(opts, (cols, 12)).unwrap()
    }

    /// Everything a fold change may touch.
    fn state(app: &App) -> [String; 4] {
        let p = app.page.as_ref().unwrap();
        [
            format!("{:?}", p.rendered),
            format!(
                "{:?}",
                (0..app.rows.len())
                    .map(|r| app.cells(r))
                    .collect::<Vec<_>>()
            ),
            format!("{:?} {:?}", p.folds, app.search),
            format!(
                "{:?} {} {} {:?} {:?} {:?}",
                app.cursor, app.want_col, app.scroll, app.visual, app.mode, app.status
            ),
        ]
    }

    #[derive(Debug, Clone)]
    enum Op {
        Keys(&'static str),
        /// Fold exactly the foldable headings whose bit is set.
        Folds(u32),
    }

    fn run(app: &mut App, op: &Op) {
        match op {
            Op::Keys(s) => {
                for c in s.chars() {
                    let code = match c {
                        '\n' => KeyCode::Enter,
                        '\x1b' => KeyCode::Esc,
                        c => KeyCode::Char(c),
                    };
                    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
                }
            }
            Op::Folds(bits) => {
                let p = app.page.as_ref().unwrap();
                let headings = (0..p.doc.blocks.len())
                    .filter(|&i| foldable(&p.doc, i))
                    .enumerate()
                    .filter(|(k, _)| bits >> (k % 32) & 1 == 1)
                    .map(|(_, i)| i)
                    .collect();
                let fm_folded = p.folds.fm_folded;
                app.apply_folds(FoldState {
                    fm_folded,
                    headings,
                });
            }
        }
    }

    #[test]
    fn reopening_rendered_code_uses_the_highlight_cache() {
        let dir = tempfile::tempdir().unwrap();
        let src = "# Code\n\n```rust\nfn demo() {}\n```\n";
        let mut app = app(dir.path(), src, 80);
        let open_rows = app.rows.len();
        assert_eq!(app.highlight.borrow().code_uses(), 1);

        for (close, open) in [("zc", "zo"), ("zM", "zR")] {
            run(&mut app, &Op::Keys(close));
            assert!(app.rows.len() < open_rows);
            let before = app.highlight.borrow().code_uses();
            run(&mut app, &Op::Keys(open));
            assert_eq!(app.rows.len(), open_rows);
            assert_eq!(app.highlight.borrow().code_uses(), before + 1, "{open}");
        }
    }

    const BLOCKS: &[&str] = &[
        "plain needle body",
        "two source lines\nneedle *here* with [a link](b.md) and `code`, long enough to wrap",
        "日本語のテキスト needle e\u{301}e\u{301} 👩‍👩‍👧 mixed wide text",
        "- one\n- # Needle in a list\n  - nested\n\n    para\n- [x] done\n-",
        "> ## In a quote\n>\n> needle\n> - x",
        "> [!NOTE]\n> alert needle",
        "| a | needle |\n|---|--:|\n| 1 | two words |\n| | |",
        "```rust\nfn needle() {}\n\n\tlet x = 1;\n```",
        "```\n```",
        "```math\n\\frac{a}{b}\n```",
        "$$\\frac{a}{b}$$",
        "math $x^2$ inline[^1]",
        "[^1]: a note\n\n    # Noted\n\n    needle",
        "[^longlabel]: ### Deep",
        "[ref]: https://example.com",
        "<div>\nneedle\n</div>",
        "<!-- hidden -->",
        "---",
        "Setext needle\n===",
        "Setext two\n---",
    ];

    fn docs() -> impl Strategy<Value = String> {
        let title = prop_oneof![
            4 => Just(" Title"),
            1 => Just(""),
            1 => Just(" [needle](b.md) 日本語 title long enough to wrap"),
        ];
        let block = prop_oneof![
            (1..=6usize, title).prop_map(|(l, t)| format!("{}{t}", "#".repeat(l))),
            (1..=2usize).prop_map(|l| format!("{} Same", "#".repeat(l))),
            proptest::sample::select(BLOCKS).prop_map(str::to_string),
        ];
        let fm = proptest::sample::select(vec![
            "",
            "",
            "---\ntitle: needle\ntags: [a, b]\n---\n\n",
            "---\nnot: [parsed\n---\n",
        ]);
        // A single newline between blocks leaves separators out of the source.
        let sep = proptest::sample::select(vec!["\n\n", "\n\n", "\n\n\n", "\n"]);
        let blocks = proptest::collection::vec((block, sep), 1..16);
        (fm, blocks, any::<bool>(), any::<bool>()).prop_map(|(fm, blocks, crlf, eol)| {
            let mut src = fm.to_string();
            for (b, sep) in blocks {
                src.push_str(&b);
                src.push_str(sep);
            }
            if !eol {
                src.truncate(src.trim_end().len());
            }
            if crlf {
                src = src.replace('\n', "\r\n");
            }
            src
        })
    }

    fn ops() -> impl Strategy<Value = Vec<Op>> {
        let folds = proptest::sample::select(vec![
            "za", "zA", "zc", "zC", "zo", "zO", "zm", "zr", "zM", "zR", "ggza",
        ]);
        let moves = proptest::sample::select(vec![
            "j",
            "3j",
            "k",
            "G",
            "gg",
            "}",
            "{",
            "5w",
            "$",
            "]]",
            "[[",
            "v",
            "V",
            "\x1b",
            "gv",
            "/needle\n",
            "/e\n",
            "n",
            "N",
            "\x1b",
        ]);
        let op = prop_oneof![
            3 => folds.prop_map(Op::Keys),
            3 => moves.prop_map(Op::Keys),
            2 => any::<u32>().prop_map(Op::Folds),
        ];
        proptest::collection::vec(op, 1..16)
    }

    proptest! {
        #[test]
        fn a_spliced_page_is_the_full_page(
            src in docs(),
            cols in prop_oneof![1u16..=9, 10u16..=20, Just(80u16)],
            ops in ops(),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let mut spliced = app(dir.path(), &src, cols);
            let mut full = app(dir.path(), &src, cols);
            for (i, op) in ops.iter().enumerate() {
                run(&mut spliced, op);
                FULL.set(true);
                run(&mut full, op);
                FULL.set(false);
                for (a, b) in state(&spliced).iter().zip(&state(&full)) {
                    prop_assert_eq!(a, b, "op {}: {:?}", i, op);
                }
            }
        }
    }

    const SRC: &str = "# A\n\nbody\n\n## B\n\nb\n\n### C\n\nc\n\n## D\n\nd\n\n# E\n\ne\n";

    fn folds(headings: &[usize]) -> FoldState {
        FoldState {
            fm_folded: false,
            headings: headings.iter().copied().collect(),
        }
    }

    /// The old rows replaced on going from folds `from` to `to`: `None` for
    /// a full layout, an empty range when the layout stands.
    fn patched(app: &mut App, from: &[usize], to: &[usize]) -> Option<std::ops::Range<usize>> {
        app.apply_folds(folds(from));
        Some(match app.fold_patch(&folds(to))? {
            FoldPatch::Unchanged => 0..0,
            FoldPatch::Splice(s) => s.rows,
        })
    }

    #[test]
    fn only_the_changed_sections_are_laid_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), SRC, 80);
        // Blocks: A 0, B 2, C 4, D 6, E 8. Levels 1 and 2 have a rule row.
        let row = |app: &App, b: usize| {
            let rows = &app.page.as_ref().unwrap().rendered.row_blocks;
            rows.iter().position(|x| *x == Some(b)).unwrap()
        };
        let (b, d, n) = (row(&app, 2), row(&app, 6), app.rows.len());
        // B's separator to the end of D's rows; nothing below.
        assert_eq!(patched(&mut app, &[], &[2]), Some(b - 1..d + 2));
        assert_eq!(patched(&mut app, &[], &[8]), Some(row(&app, 8) - 1..n));
        // C is hidden before and after.
        assert_eq!(patched(&mut app, &[2], &[2, 4]), Some(0..0));
        assert_eq!(patched(&mut app, &[0], &[0, 2, 4, 6]), Some(0..0));
        // Hidden in only one state: B's section counts.
        assert_eq!(patched(&mut app, &[], &[2, 4]), Some(b - 1..d + 2));
        assert!(patched(&mut app, &[0], &[0, 4, 8]).unwrap().start > 0);
    }

    #[test]
    fn anything_unexpected_is_laid_out_in_full() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), SRC, 80);
        // Not a heading, and out of range.
        assert_eq!(patched(&mut app, &[], &[1]), None);
        assert_eq!(patched(&mut app, &[], &[2, 99]), None);
        assert!(patched(&mut app, &[], &[2]).is_some());

        let fm = FoldState {
            fm_folded: !app.page.as_ref().unwrap().folds.fm_folded,
            ..folds(&[2])
        };
        assert!(app.fold_patch(&fm).is_none());

        app.size.0 = 60;
        assert!(app.fold_patch(&folds(&[2])).is_none(), "stale width");
        app.size.0 = 80;

        let cells = app.rows.pop().unwrap();
        assert!(app.fold_patch(&folds(&[2])).is_none(), "motion cells");
        app.rows.push(cells);

        fn page(app: &mut App) -> &mut crate::render::RenderedPage {
            &mut app.page.as_mut().unwrap().rendered
        }
        let good = page(&mut app).clone();
        page(&mut app).anchored.pop();
        assert!(app.fold_patch(&folds(&[2])).is_none(), "row lengths");
        *page(&mut app) = good.clone();
        // The last replaced row ends on another source line, so the rows
        // below it could not stand.
        let d = good.row_blocks.iter().position(|x| *x == Some(6)).unwrap();
        page(&mut app).source_lines[d + 1] += 1;
        assert!(app.fold_patch(&folds(&[2])).is_none(), "source line");
        *page(&mut app) = good.clone();
        page(&mut app).row_blocks[d - 1] = Some(5);
        page(&mut app).row_blocks[d + 2] = Some(7);
        assert!(app.fold_patch(&folds(&[2])).is_none(), "ownership");
        *page(&mut app) = good;
        assert!(app.fold_patch(&folds(&[2])).is_some());
    }
}
