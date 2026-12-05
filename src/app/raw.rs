//! Raw view (`gR`, `:Raw`): the current page's markdown source instead of
//! the rendered layout. Per page; history entries and live reload keep it.

use super::App;

impl App {
    /// Whether the current page shows its raw source.
    pub fn raw(&self) -> bool {
        self.page.as_ref().is_some_and(|p| p.raw)
    }

    /// `gR` / `:Raw`: toggle the raw view of the current page.
    pub(super) fn toggle_raw(&mut self) {
        if self.page.is_some() {
            self.set_raw(!self.raw());
        }
    }

    /// Show the current page raw (or rendered), keeping the cursor on the
    /// same source byte (and the visual selections), as resize does.
    pub(super) fn set_raw(&mut self, on: bool) {
        if self.page.is_none() || self.raw() == on {
            return;
        }
        let anchor = self.cursor_anchor();
        let fold_byte = self.fold_cursor_byte();
        let visual = self.visual_anchors();
        self.relayout_raw(on);
        // Leaving raw view, a cursor inside a folded body goes to its heading.
        self.fold_place(anchor, fold_byte);
        self.restore_visual_anchors(visual);
        self.keep_visible();
    }

    /// Re-lay out the current page raw (or rendered) without moving the
    /// cursor, always re-rendering (the folds may have changed). Reload
    /// and history restore call this before placing it.
    pub(super) fn relayout_raw(&mut self, on: bool) {
        let Some(p) = &self.page else { return };
        let rendered = self.render_page(&p.doc, on, &p.folds);
        if let Some(p) = &mut self.page {
            p.raw = on;
            p.rendered = rendered;
        }
        self.rebuild_rows();
        self.refresh_search();
    }
}
