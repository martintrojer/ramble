//! Folds (`za zA zc zC zo zO zm zr zM zR`, `Enter`): the per-page
//! [`FoldState`] of front matter and headings, and the re-layout.
//! Everything is a no-op in raw view, which ignores folds.

use super::App;
use super::page::Anchor;
use crate::doc::{Block, Document, FoldKey};
use crate::render::FoldState;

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

impl App {
    /// Whether the current page's front matter is expanded.
    pub fn front_matter_expanded(&self) -> bool {
        self.page
            .as_ref()
            .is_some_and(|p| p.doc.front_matter.is_some() && !p.folds.fm_folded)
    }

    /// Set the current page's folds from saved state, without laying out:
    /// headings are matched by [`FoldKey`], unmatched ones start unfolded.
    pub(super) fn set_folds_from_keys(&mut self, fm_folded: bool, keys: &[FoldKey]) {
        let Some(p) = &mut self.page else { return };
        let headings = if keys.is_empty() {
            Default::default()
        } else {
            let wanted: std::collections::HashSet<&FoldKey> = keys.iter().collect();
            p.doc
                .top_level_fold_keys()
                .into_iter()
                .filter(|(i, k)| foldable(&p.doc, *i) && wanted.contains(k))
                .map(|(i, _)| i)
                .collect()
        };
        p.folds = FoldState {
            fm_folded,
            headings,
        };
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
        let rendered = self.render_page(&p.doc, false, &folds);
        if let Some(p) = &mut self.page {
            p.folds = folds;
            p.rendered = rendered;
        }
        self.rebuild_rows();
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
