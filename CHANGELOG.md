# Changelog

All notable changes to ramble are documented here. Entries cover `v0.4.0` onward.

## [0.5.1] - 2026-12-30

### Performance
- **Rendering & folding:** Per-layout inline-event walker (#3), bounded `syntect` `HighlightCache` for code blocks and raw view, lazy `OnceCell` row cells, single-layout reload/history restore (#14), guarded incremental heading fold-toggle splicing (#13) with `HighlightCache` reuse (#15), height-only resize skip & O(lines+links) raw link sweep (#6), and O(H) duplicate heading slugs (#11).
- **Search, visual & navigation:** Indexed `SrcMap` (`max_end`/`min_start`), viewport-clipped search highlights & broken-link scan, lazy `n`/`N` (#7), `memchr` + non-ASCII skip in `find_all`, bounded interior-row charwise yank (#16), O(rows) linewise visual yank & viewport-clipped selection draw (#2), and fast-path `unfold_to_line` / binary-search `editor_follow` (#11).
- **Sidebar, review, comments & picker:** Viewport-sliced files/outline sidebar, zero-syscall non-symlink review marks, `BTreeMap` `Markers::under`, cached binary-searched review row mappings (#9, #15), `TextBox` `GraphemeCursor` & wrapped-row cache (#10), empty-pattern picker fast path, viewport-sliced picker draw, and call-local backlink/codepath memos (#5).
- **TUI loop, LSP & file watching:** Dirty-gated redraws, safe input burst batching, async serial `pane_nav` worker (#12), LSP `LineIndex`/`Overlaps` & reply-local URI/backlink caches (#4), watch reload coalescing, `mdroots` link index, and faster `walk_notes`/`Tree` walks (#8).

### Changed
- Updated `mdroots` to `0.4.3`, `debrief-review` to `0.6.11`, and `debrief-follow` to `0.6.11`.

## [0.5.0] - 2026-12-05

### Added
- Heading folding (`#`–`######`) unified with front-matter folding using Neovim `z` bindings (`za`/`zA`, `zc`/`zC`, `zo`/`zO`, `zm`/`zr`, `zM`/`zR`, plus `Enter` on the front-matter marker or a foldable heading without a link) and shared `▸` fold glyph with hidden line count (`▸ Title · N lines`).
- `[render] fold = "off" | 1..=6` (fold headings at level `>= N` on page open) and `[render] fold_front_matter = true | false` config options.
- Auto-unfold on jumps (outline, same-page & cross-file `#anchor` links, `/search` with `n`/`N`, marks, `--line`, `--follow`, `]r`/`[r`, and the review picker), jump-history & live-reload fold carryover, and linewise yank (`yy`/`V`) of folded sections.
- Nix flake (`flake.nix`) and CI check (#1).

## [0.4.9] - 2026-11-28

### Fixed
- Updated to `debrief-follow` and `debrief-review` 0.6.9 so rex is detected from `$REX_BLOCK` alone without requiring `$REX_SESSION` (removed in Rex 0.1.0-preview.25), omitting `-s` when `$REX_SESSION` is unset.

### Docs
- Put rex on parity with tmux in `README.md`, `docs/guide.md`, `docs/design.md`, and `config.default.toml`, including a `~/.config/rex/init.lua` `ctrl+h/j/k/l` passthrough snippet beside `~/.tmux.conf`.

## [0.4.8] - 2026-11-10

### Changed
- Release profile now uses fat LTO, a single codegen unit, and stripped symbols (~13.7 MB -> 9.3 MB on macOS arm64).

## [0.4.7] - 2026-11-03

### Added
- Rex multiplexer support alongside tmux for `C-h/j/k/l` pane moves, `<leader>O` follow splits, and `--follow` / `--goto` window scoping (via `debrief-follow` 0.6.6).

## [0.4.6] - 2026-10-31

### Added
- `<leader>O` opens `$EDITOR` in a tmux split beside ramble without suspending the TUI and starts following its cursor.

## [0.4.5] - 2026-10-29

### Added
- `--follow` and `--goto`: live preview mode that tracks the editor's cursor across markdown files over a window-scoped Unix socket.

## [0.4.4] - 2026-10-27

### Added
- Auto-hiding thumb-only scrollbars on long lists.

## [0.4.3] - 2026-10-23

### Changed
- Updated `mdroots` to 0.4.0 (quick fixes, link conversion, notebook commands, and `rename_notes`).

## [0.4.2] - 2026-10-22

### Added
- Open viewable linked files with the system opener while refusing executables.

## [0.4.1] - 2026-10-22

### Changed
- Updated `mdroots` to 0.3.2 and `debrief-review` to 0.6.1.

## [0.4.0] - 2026-10-21

### Added
- Configurable `[theme]` section with built-in schemes, base16/base24 files, per-colour overrides, and background fill.

### Docs
- Reorganised `config.default.toml` with section banners and prose examples.

[0.5.1]: https://github.com/martintrojer/ramble/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/martintrojer/ramble/compare/v0.4.9...v0.5.0
[0.4.9]: https://github.com/martintrojer/ramble/compare/v0.4.8...v0.4.9
[0.4.8]: https://github.com/martintrojer/ramble/compare/v0.4.7...v0.4.8
[0.4.7]: https://github.com/martintrojer/ramble/compare/v0.4.6...v0.4.7
[0.4.6]: https://github.com/martintrojer/ramble/compare/v0.4.5...v0.4.6
[0.4.5]: https://github.com/martintrojer/ramble/compare/v0.4.4...v0.4.5
[0.4.4]: https://github.com/martintrojer/ramble/compare/v0.4.3...v0.4.4
[0.4.3]: https://github.com/martintrojer/ramble/compare/v0.4.2...v0.4.3
[0.4.2]: https://github.com/martintrojer/ramble/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/martintrojer/ramble/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/martintrojer/ramble/compare/v0.3.4...v0.4.0
