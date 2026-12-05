# Heading & Front-Matter Folding

Agreed with the user 2026-12-05. Calls marked *(my call)* were filled in while
writing or refining the spec.

## Problem

Long markdown documents are hard to scan when every section is expanded.
Ramble already folds YAML/TOML front matter (`za`, `Enter` on the marker),
but has no heading folding and no config for initial fold state. Users want
Neovim-style folding at any heading level (`#` through `######`), unified
with front-matter folding and driven by the same keys and glyphs.

## Decisions

### 1. Section model (`src/doc.rs`)

- Top-level `Block::Heading { level, range, .. }` entries in `Document::blocks`
  define foldable sections (levels `1..=6`) (agreed).
- A top-level heading at block index `i` with level `L` owns blocks
  `i + 1 .. end`, where `end` is the index of the next top-level heading with
  `level <= L`, or `doc.blocks.len()` if none exists.
- A heading with an empty body (`i + 1 == end`) has nothing to fold and is
  treated as non-foldable *(my call)*.
- Headings nested inside blockquotes, lists, or footnote definitions are not
  foldable *(my call — keeps section boundaries unambiguous)*.
- **Body byte range** of a foldable heading at block `i` (section `i+1..end`):
  `heading.range.end .. body_end`, where `body_end` is the **start of the
  source line** containing `doc.blocks[end].range().start` (walking back to
  the byte after the preceding `\n`, or `0`) if `end < doc.blocks.len()`,
  else `doc.source.len()` *(my call — covers blank lines between body blocks
  without capturing leading indentation of the next heading `  # B`)*.
- **Hidden line count `N`**: slice
  `doc.blocks[i + 1].range().start .. doc.blocks[end - 1].range().end`, trim
  trailing `\r`/`\n`, and count `\n` + 1 (0 if empty) *(my call — avoids
  overcounting trailing newlines absorbed by block/list ranges)*.
- **Joining blocks to `doc.headings`**: `doc.headings` includes nested
  headings, so top-level `Block::Heading` entries are matched to
  `doc.headings` by `(range, level)`, never by positional index.
- Helper methods on `Block` / `Document` in `src/doc.rs`:
  - `Block::range(&self) -> Range<usize>`
  - `Document::section_end(&self, block_idx: usize) -> usize`
  - `Document::section_body_range(&self, block_idx: usize) -> Option<Range<usize>>`
  - `Document::section_hidden_lines(&self, block_idx: usize) -> usize`
  - `Document::enclosing_heading(&self, block_idx: usize) -> Option<usize>`
    (innermost foldable top-level heading whose section contains `block_idx`)
  - `Document::fold_key(&self, block_idx: usize) -> Option<FoldKey>` where
    `FoldKey = (u8, String, usize)` is `(level, slug, occurrence)` counting
    prior top-level headings with the same `(level, slug)` *(my call —
    best-effort identity across reloads/history; handles duplicate explicit
    `{#id}` slugs)*.

### 2. Per-page `FoldState` (`src/render.rs`, `src/app/mod.rs`)

- Replaces `Page::fm_expanded` with `FoldState` on `Page`:
  ```rust
  #[derive(Debug, Clone, Default, PartialEq, Eq)]
  pub struct FoldState {
      /// Front matter folded (meaningful only when `doc.front_matter.is_some()`).
      pub fm_folded: bool,
      /// Block indices in `doc.blocks` of folded foldable top-level headings.
      pub headings: BTreeSet<usize>,
  }
  ```
- Initialized on page open from `config.render.fold` and
  `config.render.fold_front_matter` (agreed).
- Not persisted to disk across sessions (agreed).
- **Live reload (`src/app/watch.rs`)**: carried fold state replaces the config
  default (`fm_folded` carries over; folded headings carry over best-effort
  by `FoldKey`; unmatched new headings start unfolded) *(my call)*.
- **Jump history (`src/nav.rs`, `src/app/follow.rs`)**: `nav::Entry` stores
  `fm_folded: bool` and `folded_headings: Vec<FoldKey>` alongside `raw`.
  - Same-page jumps snapshot `nav::Entry` **before** unfolding the destination.
  - `restore` always re-renders with the restored `raw` and `folds` before
    `reanchor` (not short-circuiting when `raw` is unchanged) *(my call)*.
- `App::front_matter_expanded(&self) -> bool` returns
  `self.page.as_ref().is_some_and(|p| p.doc.front_matter.is_some() && !p.folds.fm_folded)`
  to preserve existing public API semantics.

### 3. Config (`src/config.rs`, `config.default.toml`)

Two new fields under `[render]` (agreed):
- `fold = "off"` (default) or `1..=6` (`FoldLevel::Off | FoldLevel::Level(u8)`,
  deserialized with an untagged visitor matching `SidebarWidth`):
  - `fold = N` folds every foldable top-level heading with `level >= N` on
    page open (e.g. `fold = 2` keeps `#` open and folds `##`, `###`, …;
    corresponds to Neovim's `foldlevel = N - 1`).
  - Any other value (`0`, `7`, booleans, unknown strings) is a config error.
- `fold_front_matter = true` (default): whether front matter starts folded on
  page open (`false` starts it expanded).

### 4. Glyphs & Rendering (`src/render.rs`)

- Shared glyph constants: `FOLD_CLOSED = "▸"` (`U+25B8`) used for both folded
  front matter and folded headings; `FOLD_OPEN = "▾"` (`U+25BE`) kept for
  expanded front matter (agreed).
- Unfolded headings render identically to today (no `▾` prefix), keeping the
  default reading view clean and existing snapshots unchanged (agreed).
- Folded headings render:
  - Dim `▸ ` prefix on the first wrapped row (subsequent wrapped rows indent
    by 2 columns to align *(my call)*).
  - Dim ` · N lines` suffix (` · 1 line` for singular) appended to the last
    wrapped row (wrapping to a new 2-column-indented row if it does not fit
    *(my call)*).
  - For `#` and `##`, the underline rule (`━━━` / `───`) still renders below
    the folded heading.
- **Blank separators**: `Renderer::blocks` tracks whether a block has been
  emitted (`emitted: bool`) and skips hidden blocks *before* emitting
  inter-block blank rows, so folded sections never leave extra blank rows.
- **`SrcMap` stays strictly drawn-only**: Both `▸ ` and ` · N lines` are
  decorative (`src: None`); hidden body bytes are NOT inserted into `SrcMap`.
  This keeps `source_at`/`col_for` exact and prevents hidden links from
  appearing as phantom targets in `]l`/`[l`/`s` *(my call)*.
- **Explicit row metadata on `RenderedPage`**:
  - `fm_rows: Range<usize>` — rendered row range of front matter (empty when
    absent or in raw/print mode).
  - `row_blocks: Vec<Option<usize>>` — for each rendered row, `Some(block_idx)`
    for rows belonging to top-level block `block_idx` (including heading text,
    wrapped lines, suffix row, and `#`/`##` underline rule) or `None` for
    front matter and blank separators.
  - `heading_rows: Vec<Option<usize>>` — parallel to `doc.headings`, recording
    the exact first rendered row of every visible heading (including nested
    and empty headings), and `None` for headings hidden inside a folded
    ancestor.
- **Signature**: `render_page(doc: &Document, width: u16, theme: &Theme, folds: &FoldState) -> RenderedPage`.
- **Print mode (`render()`, `main.rs`) and Raw view (`gR`)**: ignore all folds.

### 5. Unified Neovim Keybindings (`src/app/keys.rs`, `src/app/fold.rs`, `help.rs`, `clue.rs`)

Replace `Action::ToggleFrontMatter` with unified fold actions (all no-ops in
raw view) (agreed):

| Key | Action | Behavior |
|---|---|---|
| `za` | `FoldToggle { recursive: false }` | On `fm_rows`: toggle `fm_folded`. On a foldable heading's rows: toggle it. On an empty-body heading or inside a section body: fold innermost enclosing foldable heading. |
| `zA` | `FoldToggle { recursive: true }` | On `fm_rows`: same as `za`. On a folded heading: open it and all nested foldable subheadings. On an unfolded heading or inside a section body: fold target heading and all nested foldable subheadings. |
| `zc` | `FoldClose { recursive: false }` | On `fm_rows`: fold front matter. Otherwise: fold the foldable heading on cursor row (if unfolded) or the innermost enclosing unfolded foldable heading. |
| `zC` | `FoldClose { recursive: true }` | Same as `zc`, plus folds all nested foldable subheadings inside that section. |
| `zo` | `FoldOpen { recursive: false }` | On `fm_rows`: expand front matter. On a folded heading's rows: unfold that heading (one level; nested folded subheadings stay folded). |
| `zO` | `FoldOpen { recursive: true }` | On `fm_rows`: expand front matter. On a heading's rows (folded or unfolded): unfold it and all nested folded subheadings in its section. |
| `zm` | `FoldMore` | Find max `level` among currently visible unfolded foldable headings; fold all foldable headings with `level >= L`. Front matter unaffected *(my call)*. |
| `zr` | `FoldLess` | Find min `level` among currently visible folded headings; unfold all folded headings with `level <= L`. Front matter unaffected *(my call)*. |
| `zM` | `FoldCloseAll` | Fold all foldable headings and front matter. |
| `zR` | `FoldOpenAll` | Unfold all headings and expand front matter. |
| `Enter` | Context toggle | On front-matter marker row (`row == 0` in `fm_rows`): toggle front matter. On a foldable heading's rows when cursor is *not* on a link: toggle that heading. Otherwise: `Follow` as today. |

- **Cursor rule after any fold change** (`apply_folds`): save `cursor_anchor()`
  and `visual_anchors()`, re-layout, then:
  - If cursor's saved byte is now inside folded front matter → move cursor to
    row 0, col 0.
  - Else if cursor's saved byte is now inside a folded heading's hidden body
    → move cursor to the first row of its outermost folded ancestor heading,
    col 0.
  - Else → `restore_anchor`.
  - Always restore `visual_anchors()`, `refresh_search()`, and `keep_visible()`.

### 6. Navigation, Search, Outline, Visual, Review, Follow

- **Auto-unfold helpers** (`src/app/fold.rs`):
  - `App::unfold_to_byte(&mut self, byte: usize) -> bool`: **no-op in raw
    view**; otherwise removes every folded heading whose `section_body_range`
    contains `byte` (and unfolds front matter if `doc.front_matter` contains
    `byte`), then re-layouts via `apply_folds` preserving visual anchors.
  - `App::unfold_to_line(&mut self, line: usize) -> bool`: converts 1-based
    source line to its byte offset in `doc.source` and calls `unfold_to_byte`.
- **Call sites that auto-unfold before resolving the target row**:
  - `goto_source_line` (`picker.rs`, covers `--line`, Notes picker, `:e`)
  - `follow_code_path` (`codepath.rs`, `file.md:42`)
  - `follow_local` same-page `#anchor` (`follow.rs` — snapshot history
    *before* unfolding!) AND `open_link_file` cross-file `file.md#anchor`
    (`follow.rs`, used by both local and LSP follow — unfold `heading.range.start`
    and resolve via `rendered.heading_rows[hi]`)
  - `goto_mark` (`marks.rs`)
  - `land_on_link_to` and `follow_link_index` (`picker.rs`, `lsp_glue.rs`,
    `mdroots_glue.rs`)
  - `review_goto` and `]r` / `[r` (`review_glue.rs`)
  - `follow_event` (`editor_follow.rs`)
  - `pane_open` for Outline (`sidebar.rs` — after closing peek if needed)
  - `search_commit` and `search_next` (`search.rs`)
- **Leaving raw view (`set_raw(false)` in `raw.rs`)**: uses the same cursor
  placement rule as `apply_folds` — if the cursor's byte in raw view is
  inside a folded heading's body (or folded front matter), move to the
  outermost folded ancestor heading (or row 0) instead of stranding via
  `restore_anchor`.
- **`/search` (`src/app/search.rs`)**:
  - `refresh_search` retains matches from `find_all` that are either drawn in
    `srcmap` OR lie inside any folded heading's `section_body_range`.
  - `search_next` traverses `self.search.hits` by **source byte order**
    (retaining hit `Range<usize>` identity rather than deduplicating screen
    coords):
    - Determine the cursor's current source byte; pick the next/previous hit
      in `self.search.hits` (wrapping once).
    - If that hit lies inside a folded body, call `unfold_to_byte(h.start)`
      and re-check `hit_spans(&p.rendered.srcmap, &p.doc.source, &h)`.
    - If `hit_spans` is empty (the match was undrawn markdown syntax),
      advance past `h` (bounded by total hits so it always terminates).
    - Return `bool` indicating whether a landable hit was reached.
- **Outline sidebar (`src/app/sidebar.rs`)**:
  - `OutlineItem` carries `heading_idx: usize` and `row: Option<usize>`
    (from `rendered.heading_rows[hi]`).
  - `outline()` keeps all headings (does not drop `row: None`).
  - `pane_open` closes peek if active, calls
    `unfold_to_byte(doc.headings[item.heading_idx].range.start)`, then jumps
    to `rendered.heading_rows[item.heading_idx]`.
- **`]]` / `[[` (`src/app/hints.rs`)**:
  - Reads visible heading rows directly from
    `p.rendered.heading_rows.iter().flatten()` (exact even for empty `###`
    headings).
- **Visual / operator-pending (`src/app/visual.rs`)**:
  - `op_motion` saves its start as `self.cursor_anchor()`, runs the motion,
    and re-resolves the start with `self.reanchor(old, anchor)` (canceling
    the yank if a search motion returns `false` / didn't land).
  - Linewise yank (`V`, `yy`) covering any row of a folded heading expands
    its copied source range to include that heading's section body (matching
    Neovim). Charwise yank (`v`) copies the continuous source range between
    start and end bytes (`char_text` in `visual.rs`), so selecting across a
    folded section naturally includes its hidden body (also matching Neovim)
    *(my call)*.
- **Review markers & navigation (`src/app/review_glue.rs`)**:
  - `rows_for_lines` maps a hidden comment line inside a folded heading's
    body to that folded heading's first row (via `row_blocks` / section
    lookup), not its underline rule.
  - `]r` / `[r` selects the next/prev comment by **source line** (keeping
    distinct comments inside the same folded section distinct), calls
    `unfold_to_line(target_line)`, and jumps to the revealed row.

## Scope

- **In scope**: Top-level heading folding (`#`–`######`), unified with front
  matter, Neovim `z` keybindings + `Enter`, `[render] fold` and
  `[render] fold_front_matter` config, auto-unfold on jumps/search/follow/review,
  history & reload preservation, help/clue/guide/design docs, tests.
- **Out of scope**: Persisting fold state to disk, folding non-heading blocks
  (code blocks, lists, tables), folding headings inside blockquotes/lists,
  mouse click on heading fold glyph.

## Testing

- Unit tests in `src/doc.rs` / `tests/doc.rs`: `Block::range`, `section_end`,
  `section_body_range` (excluding next heading's leading indentation),
  `section_hidden_lines` (trailing newlines trimmed), `enclosing_heading`,
  `FoldKey` with duplicate `{#id}` slugs.
- `tests/render.rs`: folded heading (`▸ `, ` · N lines`, ` · 1 line`, `#`/`##`
  underline preserved, wrapped heading alignment, no extra blank separators,
  `SrcMap` excludes hidden body bytes, `row_blocks`, `fm_rows`, and
  `heading_rows` accurate including empty headings).
- `tests/config.rs`: `render.fold = "off"`, `1..=6`, invalid values rejected
  (`0`, `7`, `true`, `"yes"`), `render.fold_front_matter` default `true` and
  `false`.
- `tests/frontmatter.rs` + `tests/fold.rs`:
  - `za`/`zA`/`zc`/`zC`/`zo`/`zO`/`zm`/`zr`/`zM`/`zR` on headings and front
    matter, including `zO` on an unfolded parent with folded children and `za`
    on an empty-body heading.
  - Cursor moves to outermost folded ancestor when any fold command hides it.
  - `Enter` toggles heading when not on a link, follows link when on a link
    inside a heading.
  - `]]`/`[[` skips hidden headings and works on empty visible headings;
    `]l`/`[l`/`s` ignore hidden links.
  - Auto-unfold on Outline jump, same-page `#anchor` link (with `C-o`
    restoring the pre-jump fold state), cross-file `other.md#anchor` link
    with `fold = N`, `/search` + `n`/`N` (including skipping undrawn syntax
    in a folded section), mark `'a`, `y'a`/`yn` yank, `yy` on folded heading,
    `--follow`, `goto_source_line`, and `]r`/review picker.
  - Live reload preserves fold state by `FoldKey` (new headings start
    unfolded); raw view ignores folds and raw jumps do not mutate stored folds.

## Checklist

1. Config: `FoldLevel` and `fold_front_matter` in `src/config.rs` and
   `config.default.toml`.
2. Section helpers & `FoldKey` in `src/doc.rs`.
3. `FoldState`, shared `▸`/`▾` glyphs, folded heading rendering, `row_blocks`
   / `fm_rows` / `heading_rows`, and updated `render_page` in `src/render.rs`.
4. Replace `fm_expanded` with `folds: FoldState` across `src/app/mod.rs`,
   `page.rs`, `raw.rs`, `watch.rs`, `nav.rs`, `follow.rs`, and `fold.rs`.
5. Unified Neovim `z` keybindings + `Enter` in `keys.rs`, `help.rs`, `clue.rs`.
6. Auto-unfold & integration in `sidebar.rs`, `follow.rs`, `search.rs`,
   `marks.rs`, `hints.rs`, `picker.rs`, `codepath.rs`, `editor_follow.rs`,
   `visual.rs`, `review_glue.rs`.
7. Docs (`docs/guide.md`, `docs/design.md`), tests, and slow gate.
