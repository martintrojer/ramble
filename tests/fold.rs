//! Heading and front-matter folds: the `z` keys, `Enter`, the cursor rule,
//! reload, history, config and raw view (docs/specs/2026-12-05-heading-folding.md).

#![allow(non_snake_case)]

use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ramble::app::{App, StartOptions, StartTarget};
use ramble::config::{Config, FoldLevel, SidebarShow};
use tempfile::TempDir;

const SRC: &str = "# A\n\nintro [b](b.md)\n\n## B\n\nb body\n\n### C\n\nc body\n\n## D\n\nd body\n\n### F\n\n# E\n";

fn opts(dir: &Path, path: &Path, edit: impl FnOnce(&mut Config)) -> StartOptions {
    let mut config = Config::default();
    config.sidebar.show = SidebarShow::Never;
    config.lsp.server = vec![];
    edit(&mut config);
    StartOptions {
        target: StartTarget::File(path.to_path_buf()),
        tree_root: dir.to_path_buf(),
        config,
        review_cache: None,
        mdroots: ramble::app::MdrootsOptions::memory(),
    }
}

fn app_with(src: &str, edit: impl FnOnce(&mut Config)) -> (TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.md");
    std::fs::write(&path, src).unwrap();
    std::fs::write(dir.path().join("b.md"), "# B\n").unwrap();
    let app = App::new(opts(dir.path(), &path, edit), (40, 40)).unwrap();
    (dir, app)
}

fn app(src: &str) -> (TempDir, App) {
    app_with(src, |_| {})
}

fn keys(app: &mut App, s: &str) {
    for c in s.chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
}

fn enter(app: &mut App) {
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
}

fn text(app: &App) -> Vec<String> {
    app.page()
        .unwrap()
        .rendered
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

fn find(app: &App, prefix: &str) -> usize {
    text(app)
        .iter()
        .position(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no row {prefix:?} in {:?}", text(app)))
}

fn goto(app: &mut App, prefix: &str) {
    let r = find(app, prefix);
    keys(app, &format!("{}G", r + 1));
    assert_eq!(app.cursor().row, r);
}

fn visible(app: &App, s: &str) -> bool {
    text(app).iter().any(|l| l.contains(s))
}

fn folded(app: &App, s: &str) -> bool {
    text(app).iter().any(|l| l.starts_with(&format!("▸ {s}")))
}

#[test]
fn za_toggles_a_heading() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "B");
    keys(&mut app, "za");
    assert!(folded(&app, "B"));
    assert!(!visible(&app, "b body") && !visible(&app, "c body"));
    assert!(visible(&app, "d body"));
    keys(&mut app, "za");
    assert!(visible(&app, "b body") && visible(&app, "c body"));
    assert!(!folded(&app, "B"));
}

#[test]
fn za_inside_a_body_folds_the_enclosing_heading() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "c body");
    keys(&mut app, "za");
    assert!(folded(&app, "C"), "{:?}", text(&app));
    assert!(visible(&app, "b body"));
    assert_eq!(app.cursor().row, find(&app, "▸ C"));
}

#[test]
fn za_on_an_empty_body_heading_folds_the_enclosing_one() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "F");
    keys(&mut app, "za");
    assert!(folded(&app, "D"), "{:?}", text(&app));
    assert_eq!(app.cursor().row, find(&app, "▸ D"));
    // E is empty at top level: nothing encloses it.
    goto(&mut app, "E");
    let before = text(&app);
    keys(&mut app, "za");
    assert_eq!(text(&app), before);
}

#[test]
fn zA_toggles_recursively() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "B");
    keys(&mut app, "zA");
    assert!(folded(&app, "B"));
    keys(&mut app, "zo");
    assert!(folded(&app, "C"), "zA folded the nested heading too");
    keys(&mut app, "zc");
    keys(&mut app, "zA");
    assert!(!folded(&app, "B") && !folded(&app, "C"), "{:?}", text(&app));
}

#[test]
fn zc_and_zC() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "B");
    keys(&mut app, "zc");
    assert!(folded(&app, "B"));
    assert!(!folded(&app, "C") || !visible(&app, "▸ C"));
    keys(&mut app, "zo");
    assert!(!folded(&app, "B") && !folded(&app, "C"), "zc left C open");
    goto(&mut app, "B");
    keys(&mut app, "zC");
    keys(&mut app, "zo");
    assert!(folded(&app, "C"), "zC folded C too");
    // zc on a folded heading closes the enclosing one.
    goto(&mut app, "▸ C");
    keys(&mut app, "zc");
    assert!(folded(&app, "B"));
}

#[test]
fn zo_opens_one_level_and_zO_all() {
    let (_d, mut app) = app(SRC);
    keys(&mut app, "zM");
    goto(&mut app, "▸ A");
    keys(&mut app, "zo");
    assert!(visible(&app, "intro"));
    assert!(folded(&app, "B") && folded(&app, "D"), "{:?}", text(&app));
    keys(&mut app, "zc");
    keys(&mut app, "zO");
    assert!(visible(&app, "c body") && visible(&app, "d body"));
}

#[test]
fn zO_on_an_unfolded_parent_opens_folded_children() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "C");
    keys(&mut app, "zc");
    goto(&mut app, "B");
    keys(&mut app, "zc");
    keys(&mut app, "zo");
    assert!(folded(&app, "C"));
    keys(&mut app, "zO");
    assert!(
        !folded(&app, "C") && visible(&app, "c body"),
        "{:?}",
        text(&app)
    );
}

#[test]
fn zm_and_zr_step_by_level() {
    let (_d, mut app) = app(SRC);
    keys(&mut app, "zm"); // deepest open: ### C and F(empty, not foldable) -> level 3
    assert!(folded(&app, "C") && !folded(&app, "B"), "{:?}", text(&app));
    keys(&mut app, "zm"); // now ## B, D
    assert!(folded(&app, "B") && folded(&app, "D"));
    assert!(!folded(&app, "A"));
    keys(&mut app, "zm");
    assert!(folded(&app, "A"));
    keys(&mut app, "zr"); // shallowest folded visible: A
    assert!(!folded(&app, "A") && folded(&app, "B"), "{:?}", text(&app));
    keys(&mut app, "zr");
    assert!(!folded(&app, "B") && !folded(&app, "D"));
    assert!(visible(&app, "▸ C") || folded(&app, "C"));
    keys(&mut app, "zr");
    assert!(!folded(&app, "C") && visible(&app, "c body"));
}

#[test]
fn zM_and_zR_close_and_open_everything_including_front_matter() {
    let src = format!("---\ntitle: x\n---\n\n{SRC}");
    let (_d, mut app) = app(&src);
    keys(&mut app, "zR");
    assert!(app.front_matter_expanded());
    assert!(visible(&app, "c body"));
    keys(&mut app, "zM");
    assert!(!app.front_matter_expanded());
    assert!(folded(&app, "A"));
    assert!(!visible(&app, "intro"));
    keys(&mut app, "zR");
    assert!(app.front_matter_expanded() && visible(&app, "intro"));
}

#[test]
fn front_matter_keys() {
    let src = "---\ntitle: x\n---\n\n# H\n\nbody\n";
    let (_d, mut app) = app(src);
    assert!(!app.front_matter_expanded());
    keys(&mut app, "zo");
    assert!(app.front_matter_expanded());
    keys(&mut app, "zc");
    assert!(!app.front_matter_expanded());
    keys(&mut app, "zO");
    assert!(app.front_matter_expanded());
    keys(&mut app, "zC");
    assert!(!app.front_matter_expanded());
    keys(&mut app, "zA");
    assert!(app.front_matter_expanded());
    keys(&mut app, "za");
    assert!(!app.front_matter_expanded());
}

#[test]
fn cursor_goes_to_the_outermost_folded_ancestor() {
    let (_d, mut app) = app(SRC);
    // Cursor deep in A's body, then zM-style fold from the top.
    keys(&mut app, "zR");
    goto(&mut app, "c body");
    keys(&mut app, "l");
    keys(&mut app, "zM");
    assert_eq!(app.cursor().row, find(&app, "▸ A"));
    assert_eq!(app.cursor().col, 0);
}

#[test]
fn cursor_in_front_matter_goes_to_row_zero() {
    let src = "---\ntitle: x\nb: 1\n---\n\n# H\n\nbody\n";
    let (_d, mut app) = app(src);
    keys(&mut app, "zo");
    keys(&mut app, "3G");
    assert_eq!(app.cursor().row, 2);
    keys(&mut app, "zc");
    assert_eq!(app.cursor().row, 0);
}

#[test]
fn enter_toggles_a_heading_and_follows_a_link() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "B");
    enter(&mut app);
    assert!(folded(&app, "B"));
    enter(&mut app);
    assert!(!folded(&app, "B"));
    // On a link in the body Enter follows.
    goto(&mut app, "intro");
    keys(&mut app, "0w");
    enter(&mut app);
    assert!(app.title().ends_with("b.md"), "{}", app.title());
    // Enter on a heading with a link in it follows the link.
    let (_d, mut app) = self::app("# [x](b.md)\n\nbody\n");
    keys(&mut app, "0");
    enter(&mut app);
    assert!(app.title().ends_with("b.md"), "{}", app.title());
    // Enter in a body paragraph (no link) does nothing to folds.
    let (_d, mut app) = self::app(SRC);
    goto(&mut app, "b body");
    enter(&mut app);
    assert!(visible(&app, "b body"));
}

#[test]
fn reload_carries_folds_by_key() {
    let (d, mut app) = app(SRC);
    goto(&mut app, "D");
    keys(&mut app, "zc");
    goto(&mut app, "C");
    keys(&mut app, "zc");
    let new = SRC.replace("# A\n", "# Z\n\ntext\n\n## New\n\nnew body\n\n# A\n");
    std::fs::write(d.path().join("a.md"), new).unwrap();
    app.reload();
    assert!(folded(&app, "D") && folded(&app, "C"), "{:?}", text(&app));
    assert!(!folded(&app, "New"), "new headings start unfolded");
    assert!(visible(&app, "new body") && visible(&app, "b body"));
}

#[test]
fn reload_replaces_the_config_default() {
    let (d, mut app) = app_with(SRC, |c| c.render.fold = FoldLevel::Level(2));
    assert!(folded(&app, "B"));
    keys(&mut app, "zR");
    std::fs::write(d.path().join("a.md"), format!("{SRC}\nmore\n")).unwrap();
    app.reload();
    assert!(!folded(&app, "B"), "{:?}", text(&app));
}

#[test]
fn history_restores_folds() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "B");
    keys(&mut app, "zc");
    goto(&mut app, "intro");
    keys(&mut app, "0w");
    enter(&mut app);
    assert!(app.title().ends_with("b.md"));
    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(app.title().ends_with("a.md"));
    assert!(folded(&app, "B"), "{:?}", text(&app));
    assert!(!folded(&app, "D"));
}

#[test]
fn config_fold_level() {
    let (_d, app) = app_with(SRC, |c| c.render.fold = FoldLevel::Level(2));
    assert!(!folded(&app, "A") && folded(&app, "B") && folded(&app, "D"));
    assert!(visible(&app, "intro") && !visible(&app, "b body"));
    let (_d, app) = app_with(SRC, |c| c.render.fold = FoldLevel::Level(1));
    assert!(folded(&app, "A") && !visible(&app, "intro"));
}

#[test]
fn config_fold_front_matter_false() {
    let src = "---\ntitle: x\n---\n\n# H\n\nbody\n";
    let (_d, mut app) = app_with(src, |c| c.render.fold_front_matter = false);
    assert!(app.front_matter_expanded());
    keys(&mut app, "za");
    assert!(!app.front_matter_expanded());
}

#[test]
fn raw_view_ignores_folds_and_keys() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "B");
    keys(&mut app, "zc");
    keys(&mut app, "gR");
    assert!(visible(&app, "b body"), "raw shows everything");
    let before = app.page().unwrap().folds.clone();
    for k in ["za", "zA", "zc", "zC", "zo", "zO", "zm", "zr", "zM", "zR"] {
        keys(&mut app, k);
    }
    assert_eq!(app.page().unwrap().folds, before);
    assert!(!app.unfold_to_byte(SRC.find("b body").unwrap()));
    assert_eq!(app.page().unwrap().folds, before);
    // Cursor in a folded body in raw view: leaving puts it on the heading.
    let r = text(&app).iter().position(|l| l == "b body").unwrap();
    keys(&mut app, &format!("{}G", r + 1));
    keys(&mut app, "gR");
    assert_eq!(app.cursor().row, find(&app, "▸ B"));
    assert_eq!(app.cursor().col, 0);
}

#[test]
fn unfold_helpers_open_what_hides_a_byte() {
    let (_d, mut app) = app(SRC);
    goto(&mut app, "A");
    keys(&mut app, "zM");
    assert!(app.unfold_to_byte(SRC.find("c body").unwrap()));
    assert!(visible(&app, "c body"), "{:?}", text(&app));
    assert!(folded(&app, "D"), "unrelated folds stay");
    assert!(
        !app.unfold_to_byte(SRC.find("c body").unwrap()),
        "nothing left to open"
    );
    let line = SRC[..SRC.find("d body").unwrap()].matches('\n').count() + 1;
    assert!(app.unfold_to_line(line));
    assert!(visible(&app, "d body"));
}

#[test]
fn unfold_to_line_preserves_front_matter_at_eof() {
    for (src, opens) in [
        ("---\ntitle: Note\n---", true),
        ("---\ntitle: Note\n---\n", false),
    ] {
        let (_d, mut app) = app(src);
        assert_eq!(app.unfold_to_line(4), opens);
        assert_eq!(app.unfold_to_line(0), !opens);
    }
}

#[test]
fn blank_separator_after_folded_heading_does_not_reopen_it() {
    let (_d, mut app) = app("# A\n\nbody\n\n# B\n\nmore\n");
    keys(&mut app, "zc");
    assert!(folded(&app, "A"));
    // Row 0: ▸ A · 1 line, Row 1: ━━━, Row 2: blank separator, Row 3: B.
    let sep = text(&app).iter().position(|l| l.is_empty()).unwrap();
    keys(&mut app, &format!("{}G", sep + 1));
    for k in ["zo", "zO", "za", "zA"] {
        keys(&mut app, k);
        assert!(
            folded(&app, "A"),
            "{k} on blank separator must not reopen A"
        );
    }
}

#[test]
fn leaving_raw_from_blank_body_line_lands_on_first_row_of_wrapped_heading() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.md");
    let src = "# A very long heading that wraps across rows\n\nbody\n";
    std::fs::write(&path, src).unwrap();
    let mut app = App::new(opts(dir.path(), &path, |_| {}), (18, 20)).unwrap();
    keys(&mut app, "zc");
    assert!(folded(&app, "A very"));
    keys(&mut app, "gR");
    // Move to the blank source line (row after the wrapped `# ...` line).
    let blank_row = text(&app).iter().position(|l| l.is_empty()).unwrap();
    keys(&mut app, &format!("{}G", blank_row + 1));
    keys(&mut app, "gR");
    assert_eq!(
        app.cursor().row,
        0,
        "must land on first row of wrapped heading"
    );
}

#[test]
fn gv_survives_fold_and_unfold_without_retargeting() {
    let (_d, mut app) = app("# A\n\nhello world\n\n# B\n\nother\n");
    goto(&mut app, "hello world");
    keys(&mut app, "vl");
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    // Fold A, then reopen A, then gv: must reselect on "hello world", not B.
    keys(&mut app, "zc");
    assert!(folded(&app, "A"));
    keys(&mut app, "zo");
    keys(&mut app, "gv");
    assert_eq!(app.cursor().row, find(&app, "hello world"));
}

#[test]
fn zR_without_front_matter_is_noop_and_keeps_cursor_on_underline() {
    let (_d, mut app) = app("# A\n\nbody\n");
    // Move to underline row 1.
    keys(&mut app, "j");
    assert_eq!(app.cursor().row, 1);
    keys(&mut app, "zR");
    assert_eq!(
        app.cursor().row,
        1,
        "zR with nothing folded must not move cursor"
    );
}

// ---- Navigation, search, outline, visual, review and follow ----

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use ramble::app::{Clipboard, FOLLOW_GRACE, Focus};
use ramble::config::SidebarMode;

#[derive(Clone, Default)]
struct Clip(Rc<RefCell<Vec<String>>>);

impl Clipboard for Clip {
    fn copy(&mut self, text: &str) -> anyhow::Result<()> {
        self.0.borrow_mut().push(text.to_string());
        Ok(())
    }
}

fn fold2(c: &mut Config) {
    c.render.fold = FoldLevel::Level(2);
}

/// `a.md` is `src`; `others` are written next to it.
fn app_files(
    src: &str,
    others: &[(&str, &str)],
    edit: impl FnOnce(&mut Config),
) -> (TempDir, App, Clip) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.md");
    std::fs::write(&path, src).unwrap();
    for (n, b) in others {
        std::fs::write(dir.path().join(n), b).unwrap();
    }
    let clip = Clip::default();
    let app = App::new(opts(dir.path(), &path, edit), (40, 40))
        .unwrap()
        .with_clipboard(clip.clone());
    (dir, app, clip)
}

fn esc(app: &mut App) {
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
}

fn search(app: &mut App, pat: &str) {
    keys(app, "/");
    keys(app, pat);
    enter(app);
}

#[test]
fn heading_motions_skip_hidden_headings_and_land_on_empty_ones() {
    let (_d, mut app) = app_with(SRC, fold2);
    // A, B (folded, hides C), D (folded, hides F), E.
    keys(&mut app, "gg]]");
    assert_eq!(app.cursor().row, find(&app, "▸ B"));
    keys(&mut app, "]]");
    assert_eq!(app.cursor().row, find(&app, "▸ D"));
    keys(&mut app, "]]");
    assert_eq!(app.cursor().row, find(&app, "E"), "C and F are hidden");
    keys(&mut app, "[[");
    assert_eq!(app.cursor().row, find(&app, "▸ D"));
    // Open D: F is an empty visible heading and is a stop.
    keys(&mut app, "zo");
    keys(&mut app, "]]");
    assert_eq!(app.cursor().row, find(&app, "F"));
    keys(&mut app, "]]");
    assert_eq!(app.cursor().row, find(&app, "E"));
    keys(&mut app, "[[");
    assert_eq!(app.cursor().row, find(&app, "F"));
}

#[test]
fn link_motions_and_hints_ignore_hidden_links() {
    let src = "# A\n\n[v](v.md)\n\n## B\n\n[h](h.md)\n";
    let (_d, mut app, _) = app_files(src, &[], fold2);
    keys(&mut app, "gg]l");
    let v = app.cursor().row;
    assert_eq!(v, find(&app, "v"));
    keys(&mut app, "]l");
    assert_eq!(app.cursor().row, v, "h is hidden");
    assert_eq!(app.status(), "No more links");
    keys(&mut app, "[l");
    assert_eq!(app.cursor().row, v);
    keys(&mut app, "s");
    assert_eq!(app.hints().len(), 1);
    esc(&mut app);
}

#[test]
fn outline_jump_unfolds_a_hidden_heading() {
    let (_d, mut app, _) = app_files(SRC, &[], |c| {
        fold2(c);
        c.sidebar.default = SidebarMode::Outline;
        c.sidebar.show = SidebarShow::Always;
        c.sidebar.auto_hide_below = 0;
    });
    let items = app.outline();
    let c = items.iter().position(|o| o.text == "C").unwrap();
    assert_eq!(items.len(), 6, "hidden headings stay in the outline");
    assert_eq!(items[c].row, None);
    assert!(items[c].heading_idx > 0);
    app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
    keys(&mut app, "h");
    assert_eq!(app.focus(), Focus::Outline);
    for _ in 0..items.len() {
        if app.outline_selected() == Some(c) {
            break;
        }
        keys(&mut app, "j");
    }
    assert_eq!(app.outline_selected(), Some(c));
    enter(&mut app);
    assert_eq!(app.focus(), Focus::Content);
    assert!(!folded(&app, "B") && folded(&app, "C"));
    assert_eq!(app.cursor().row, find(&app, "▸ C"));
    assert_eq!(app.outline()[c].row, Some(app.cursor().row));
}

#[test]
fn same_page_anchor_unfolds_and_ctrl_o_restores_the_folds() {
    let src = "# A\n\n[go](#c)\n\n## B\n\nb\n\n### C\n\nc body\n";
    let (_d, mut app, _) = app_files(src, &[], fold2);
    assert!(folded(&app, "B"));
    goto(&mut app, "go");
    let here = app.cursor().row;
    enter(&mut app);
    assert!(!folded(&app, "B"), "{:?}", text(&app));
    assert_eq!(app.cursor().row, find(&app, "▸ C"));
    app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(folded(&app, "B"), "{:?}", text(&app));
    assert!(!visible(&app, "▸ C"));
    assert_eq!(app.cursor().row, here);
}

#[test]
fn cross_file_anchor_unfolds_with_fold_level() {
    let other = "# O\n\n## P\n\np\n\n### Sec\n\ns body\n";
    let (_d, mut app, _) = app_files("# A\n\n[o](o.md#sec)\n", &[("o.md", other)], fold2);
    goto(&mut app, "o");
    enter(&mut app);
    assert!(!folded(&app, "P"), "{:?}", text(&app));
    assert!(folded(&app, "Sec"), "the heading itself stays folded");
    assert_eq!(app.cursor().row, find(&app, "▸ Sec"));
}

#[test]
fn search_unfolds_hidden_hits_and_n_continues() {
    let (_d, mut app, _) = app_files(SRC, &[], fold2);
    assert!(!visible(&app, "d body"));
    search(&mut app, "d body");
    assert!(visible(&app, "d body") && !folded(&app, "D"));
    assert_eq!(app.cursor().row, find(&app, "d body"));
    keys(&mut app, "gg");
    // `n` from the top lands on the same single hit again.
    keys(&mut app, "n");
    assert_eq!(app.cursor().row, find(&app, "d body"));
    // Fold it away and come back with `N`.
    goto(&mut app, "D");
    keys(&mut app, "zc");
    assert!(!visible(&app, "d body"));
    keys(&mut app, "N");
    assert_eq!(app.cursor().row, find(&app, "d body"));
}

#[test]
fn search_skips_undrawn_syntax_in_a_folded_body() {
    let src = "# Top\n\n## S\n\nsee [ab](ab.md)\n\n## T\n\nab last\n";
    let (_d, mut app, _) = app_files(src, &[], fold2);
    search(&mut app, "ab");
    assert_eq!(app.cursor().row, find(&app, "see ab"));
    keys(&mut app, "zc");
    assert!(folded(&app, "S") && folded(&app, "T"));
    goto(&mut app, "▸ T");
    // Backwards from T the nearest hit is the link destination, which is
    // never drawn: skipped for the link text.
    keys(&mut app, "N");
    assert!(!folded(&app, "S"));
    let row = app.cursor().row;
    assert_eq!(row, find(&app, "see ab"));
    assert!(app.cursor().col >= 4, "on the link text");
}

#[test]
fn a_search_with_only_undrawn_hits_does_not_land() {
    let src = "# Top\n\n## S\n\nsee [x](dest.md)\n";
    let (_d, mut app, _) = app_files(src, &[], fold2);
    let before = app.cursor();
    search(&mut app, "dest");
    assert_eq!(app.cursor(), before);
    assert!(app.status().contains("not found"), "{}", app.status());
}

#[test]
fn mark_jump_unfolds_and_yanks_across_the_unfold() {
    let (_d, mut app, clip) = app_files(SRC, &[], fold2);
    goto(&mut app, "▸ B");
    keys(&mut app, "zo");
    goto(&mut app, "b body");
    keys(&mut app, "ma");
    keys(&mut app, "zc");
    assert!(folded(&app, "B"));
    keys(&mut app, "gg");
    keys(&mut app, "'a");
    assert!(!folded(&app, "B"));
    assert_eq!(app.cursor().row, find(&app, "b body"));
    // y'a from the folded heading yanks from it through the mark.
    keys(&mut app, "zc");
    assert!(folded(&app, "B"));
    keys(&mut app, "y'a");
    assert!(!folded(&app, "B"));
    let got = clip.0.borrow().last().cloned().unwrap();
    assert!(got.starts_with("## B"), "{got:?}");
    assert!(got.contains("b body"), "{got:?}");
    assert!(!got.contains("c body"), "{got:?}");
}

#[test]
fn yn_yanks_from_the_start_across_the_unfold() {
    let src = "# A\n\nintro\n\n## D\n\nd body\n\n# E\n";
    let (_d, mut app, clip) = app_files(src, &[], fold2);
    keys(&mut app, "gg");
    search(&mut app, "d body");
    goto(&mut app, "D");
    keys(&mut app, "zc");
    keys(&mut app, "gg");
    keys(&mut app, "yn");
    assert!(!folded(&app, "D"));
    let got = clip.0.borrow().last().cloned().unwrap();
    assert!(got.contains("intro") && got.contains("## D"), "{got:?}");
    assert!(!got.contains("d body"), "{got:?}");
    assert_eq!(app.cursor().row, 0, "cursor back at the start");
}

#[test]
fn a_failed_search_motion_cancels_the_yank() {
    let (_d, mut app, clip) = app_files("# A\n\n## B\n\nb\n", &[], fold2);
    search(&mut app, "b");
    keys(&mut app, "gg");
    keys(&mut app, "/nope");
    enter(&mut app);
    keys(&mut app, "yn");
    assert!(clip.0.borrow().is_empty(), "{:?}", clip.0.borrow());
}

#[test]
fn yy_on_a_folded_heading_copies_its_whole_section() {
    let (_d, mut app, clip) = app_files(SRC, &[], fold2);
    goto(&mut app, "▸ B");
    keys(&mut app, "yy");
    let got = clip.0.borrow().last().cloned().unwrap();
    assert!(got.starts_with("## B\n"), "{got:?}");
    assert!(got.contains("b body") && got.contains("c body"), "{got:?}");
    assert!(!got.contains("## D"), "{got:?}");
    goto(&mut app, "▸ B");
    keys(&mut app, "V");
    keys(&mut app, "y");
    let got2 = clip.0.borrow().last().cloned().unwrap();
    assert_eq!(got, got2);
}

#[test]
fn follow_event_and_goto_source_line_unfold() {
    let (dir, mut app, _) = app_files(SRC, &[], fold2);
    let path = dir.path().join("a.md");
    // Line 11 is "c body".
    let later = Instant::now() + FOLLOW_GRACE * 2;
    app.follow_event(&path, 11, later);
    assert!(visible(&app, "c body"), "{:?}", text(&app));
    assert!(!folded(&app, "B"));
    assert_eq!(app.cursor().row, find(&app, "c body"));
    // Line 15 is "d body".
    app.goto_source_line(15);
    assert!(visible(&app, "d body") && !folded(&app, "D"));
    assert_eq!(app.cursor().row, find(&app, "d body"));
}

#[test]
fn review_markers_and_jumps_use_the_folded_heading_row() {
    use debrief_review::{Comment, Review};
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let cache = base.join("cache");
    let path = root.join("doc.md");
    // Lines: 1 Top, 3 S, 5 alpha, 7 beta, 9 T, 11 gamma.
    std::fs::write(&path, "# Top\n\n## S\n\nalpha\n\nbeta\n\n## T\n\ngamma\n").unwrap();
    let mut r = Review::open(&cache, &root).unwrap();
    for l in [5u32, 7, 11] {
        r.add(Comment::on_file("doc.md", l..=l, "x", "note"))
            .unwrap();
    }
    let mut config = Config::default();
    config.sidebar.show = SidebarShow::Never;
    config.lsp.server = vec![];
    fold2(&mut config);
    let mut app = App::new(
        StartOptions {
            target: StartTarget::File(path),
            tree_root: root,
            config,
            review_cache: Some(cache),
            mdroots: ramble::app::MdrootsOptions::memory(),
        },
        (40, 40),
    )
    .unwrap();
    let (s, t) = (find(&app, "▸ S"), find(&app, "▸ T"));
    assert_eq!(
        app.review_marked_rows(),
        [s, t],
        "heading rows, not the rule"
    );
    keys(&mut app, "gg]r");
    assert!(!folded(&app, "S") && folded(&app, "T"));
    assert_eq!(app.cursor().row, find(&app, "alpha"));
    keys(&mut app, "]r");
    assert_eq!(app.cursor().row, find(&app, "beta"));
    keys(&mut app, "]r");
    assert!(!folded(&app, "T"));
    assert_eq!(app.cursor().row, find(&app, "gamma"));
    keys(&mut app, "[r");
    assert_eq!(app.cursor().row, find(&app, "beta"));
}

#[test]
fn search_n_from_folded_underline_unfolds_body_hit() {
    let src = "# Top\n\nneedle\n\n## S\n\nneedle\n\n## T\n\nneedle\n";
    let (_d, mut app) = app_with(src, fold2);
    // Move to folded ## S underline row, then search for needle and press n.
    let s_row = find(&app, "▸ S");
    keys(&mut app, &format!("{}G", s_row + 2)); // underline row
    keys(&mut app, "/needle");
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!folded(&app, "S"), "n from folded underline must unfold S");
    assert!(folded(&app, "T"), "must not skip S to T");
}

#[test]
fn search_syntax_overlap_hit_advances_with_n() {
    let src = "# Top\n\n## S\n\n[hit](b.md)\n\n## T\n\n[hit](b.md)\n";
    let (_d, mut app) = app_with(src, fold2);
    keys(&mut app, "/[hit");
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!folded(&app, "S"));
    let first_row = app.cursor().row;
    keys(&mut app, "n");
    assert!(!folded(&app, "T"), "n must advance to second [hit");
    assert_ne!(app.cursor().row, first_row);
}

#[test]
fn search_count_preserves_source_hit_identity_on_combining_marks() {
    let src = "A a\u{0301}\u{0301} b\u{0301}\n";
    let (_d, mut app) = app(src);
    keys(&mut app, "/\u{0301}");
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let a_col = app.cursor().col;
    // Second hit is the second combining mark on `a` (same cell), not `b`.
    keys(&mut app, "n");
    assert_eq!(app.cursor().col, a_col, "2nd hit shares cell with 1st");
    // Third hit moves to `b`.
    keys(&mut app, "n");
    assert!(app.cursor().col > a_col, "3rd hit advances to b");
}

#[test]
fn counted_search_preserves_shared_cells_across_nested_folds() {
    let src = "A a\u{0301}\n\n## S\n\n### Nested\n\n\
               B b\u{0301}\u{0301}\n\nC c\u{0301}\u{0301}\n\n\
               ## T\n\nD d\u{0301}\n\nE e\u{0301}\n";
    let (_d, mut app) = app_with(src, fold2);
    keys(&mut app, "/\u{0301}");
    enter(&mut app);
    assert_eq!(app.cursor().row, find(&app, "A "));
    assert!(folded(&app, "S") && folded(&app, "T"));
    keys(&mut app, "5n");
    assert_eq!(app.cursor().row, find(&app, "D "));
    assert_eq!(app.cursor().col, 2);
    assert!(app.page().unwrap().folds.headings.is_empty());
    keys(&mut app, "5N");
    assert_eq!(app.cursor().row, find(&app, "A "));
    assert_eq!(app.cursor().col, 2);
}

#[test]
fn raw_search_wrap_skips_undrawn_hits_in_a_retained_fold() {
    let src = "## S\n\n\u{0301}\n\nA a\u{0301}\n\nB b\u{0301}\n\n\u{0301}\n";
    let (_d, mut app) = app_with(src, fold2);
    let folds = app.page().unwrap().folds.clone();
    assert!(folded(&app, "S"));
    keys(&mut app, "gR/\u{0301}");
    enter(&mut app);
    assert_eq!(app.search_hits().len(), 4, "the fold retains undrawn hits");
    assert_eq!(app.search_highlights().len(), 2);
    assert_eq!(app.cursor().row, find(&app, "A "));
    keys(&mut app, "N");
    assert_eq!(app.cursor().row, find(&app, "B "));
    assert!(app.status().contains("continuing at BOTTOM"));
    keys(&mut app, "n");
    assert_eq!(app.cursor().row, find(&app, "A "));
    assert!(app.status().contains("continuing at TOP"));
    assert_eq!(app.page().unwrap().folds, folds);
}

#[test]
fn review_jump_keeps_reflowed_lines_distinct_and_backward_from_underline_never_jumps_forward() {
    use debrief_review::{Comment, Review};
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let cache = base.join("cache");
    let path = root.join("doc.md");
    // Lines: 1 Top, 3 S, 5 alpha, 6 beta (reflowed onto same row as alpha).
    std::fs::write(&path, "# Top\n\n## S\n\nalpha\nbeta\n").unwrap();
    let mut r = Review::open(&cache, &root).unwrap();
    for l in [5u32, 6] {
        r.add(Comment::on_file("doc.md", l..=l, "x", "note"))
            .unwrap();
    }
    let mut config = Config::default();
    config.sidebar.show = SidebarShow::Never;
    config.lsp.server = vec![];
    fold2(&mut config);
    let mut app = App::new(
        StartOptions {
            target: StartTarget::File(path),
            tree_root: root,
            config,
            review_cache: Some(cache),
            mdroots: ramble::app::MdrootsOptions::memory(),
        },
        (40, 40),
    )
    .unwrap();
    // From folded S's underline, [r must not jump forward into S's body.
    let s = find(&app, "▸ S");
    keys(&mut app, &format!("{}G", s + 2));
    keys(&mut app, "[r");
    assert!(folded(&app, "S"), "[r from underline must not jump forward");
    // ]r unfolds S and visits line 5 (alpha), then ]r again visits line 6 (beta).
    keys(&mut app, "]r");
    assert!(!folded(&app, "S"));
    let col_alpha = app.cursor().col;
    keys(&mut app, "]r");
    assert!(
        app.cursor().col > col_alpha,
        "second ]r must advance to reflowed beta on line 6"
    );
}

#[test]
fn yy_on_folded_underline_and_empty_title_yanks_whole_section() {
    let (_d, mut a1, clip1) = app_files("## S\n\nbody line\n\n## T\n\nother\n", &[], |_| {});
    keys(&mut a1, "zcj"); // underline of folded ## S
    keys(&mut a1, "yy");
    assert_eq!(
        clip1.0.borrow().last().map(String::as_str),
        Some("## S\n\nbody line\n\n")
    );

    let (_d2, mut a2, clip2) = app_files("##\n\nbody line\n\n## T\n\nother\n", &[], |_| {});
    keys(&mut a2, "zc");
    keys(&mut a2, "yy");
    assert_eq!(
        clip2.0.borrow().last().map(String::as_str),
        Some("##\n\nbody line\n\n")
    );
}

#[test]
fn review_picker_unfolds_folded_comment() {
    use debrief_review::{Comment, Review};
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("repo");
    std::fs::create_dir_all(root.join(".git")).unwrap();
    let cache = base.join("cache");
    let path = root.join("doc.md");
    std::fs::write(&path, "# Top\n\n## S\n\nhidden line\n").unwrap();
    let mut r = Review::open(&cache, &root).unwrap();
    r.add(Comment::on_file("doc.md", 5..=5, "x", "check this"))
        .unwrap();
    let mut config = Config::default();
    config.sidebar.show = SidebarShow::Never;
    config.lsp.server = vec![];
    fold2(&mut config);
    let mut app = App::new(
        StartOptions {
            target: StartTarget::File(path),
            tree_root: root,
            config,
            review_cache: Some(cache),
            mdroots: ramble::app::MdrootsOptions::memory(),
        },
        (40, 40),
    )
    .unwrap();
    assert!(folded(&app, "S"));
    // Open review picker (`<leader>rl`) and press Enter on the comment.
    keys(&mut app, " rl");
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!folded(&app, "S"));
    assert_eq!(app.cursor().row, find(&app, "hidden line"));
}

#[test]
fn raw_goto_source_line_does_not_mutate_stored_folds() {
    let (_d, mut app) = app_with(SRC, fold2);
    let before = app.page().unwrap().folds.clone();
    keys(&mut app, "gR");
    app.goto_source_line(11); // "c body" inside folded B
    assert_eq!(app.page().unwrap().folds, before);
    assert_eq!(text(&app)[app.cursor().row], "c body");
}

/// Reload and history restore bring back the folds and the raw view with
/// the sidebar and review gutter taking columns: the page is laid out for
/// the width left, and the cursor stays on its text at its screen row.
#[test]
fn reload_and_history_keep_the_view_beside_a_sidebar_and_a_review_gutter() {
    use debrief_review::{Comment, Review};
    use ramble::config::SidebarMode;
    use ramble::render::{Theme, render_page, render_raw};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join(".git")).unwrap();
    let path = root.join("a.md");
    let words = "some words to wrap ".repeat(6);
    let body: String = (0..30)
        .map(|i| format!("[link{i}](b.md) {words}\n\n"))
        .collect();
    let src = format!("# Head\n\nhidden\n\n# Second heading\n\n{body}");
    std::fs::write(&path, &src).unwrap();
    std::fs::write(root.join("b.md"), "# B\n").unwrap();
    let cache = root.join("cache");
    let mut o = opts(&root, &path, |c| {
        c.sidebar.show = SidebarShow::Always;
        c.sidebar.default = SidebarMode::Outline;
    });
    o.review_cache = Some(cache.clone());
    let mut app = App::new(o, (90, 14)).unwrap();

    // The page equals a fresh layout at the width left for it.
    let check = |app: &App, raw: bool| {
        let p = app.page().unwrap();
        assert_eq!(p.raw, raw);
        assert_eq!(p.folds.headings.len(), 1, "Head stays folded");
        let width = 90 - app.sidebar_cols() - app.review_gutter();
        let t = Theme::catppuccin_mocha();
        let want = if raw {
            render_raw(&p.doc, width, &t)
        } else {
            render_page(&p.doc, width, &t, &p.folds)
        };
        assert_eq!(p.rendered.lines, want.lines);
        assert_eq!(p.rendered.srcmap, want.srcmap);
    };
    let row = |app: &App| text(app)[app.cursor().row].clone();

    goto(&mut app, "Head");
    keys(&mut app, "zc");
    for raw in [false, true] {
        if raw {
            keys(&mut app, "gR");
        }
        goto(&mut app, if raw { "[link20]" } else { "link20" });
        keys(&mut app, "0zt2k2j");
        assert!(app.scroll() > 0);

        // The reload finds a new comment (the gutter opens) and a wider
        // outline (the sidebar grows).
        let (gutter, cols) = (app.review_gutter(), app.sidebar_cols());
        if !raw {
            let mut r = Review::open(&cache, &root).unwrap();
            r.add(Comment::on_file("a.md", 7..=7, "x", "n")).unwrap();
        }
        let wide = "wide ".repeat(if raw { 5 } else { 4 });
        std::fs::write(&path, format!("{src}\n# {wide}\n")).unwrap();
        app.reload();
        check(&app, raw);
        assert_eq!((gutter, app.review_gutter()), (u16::from(raw), 1));
        assert!(app.sidebar_cols() > cols, "{} > {cols}", app.sidebar_cols());
        assert!(row(&app).contains("link20"), "{}", row(&app));

        let (cursor, scroll) = (app.cursor(), app.scroll());
        if raw {
            keys(&mut app, "l");
        }
        enter(&mut app);
        assert!(app.title().ends_with("b.md"));
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert!(app.title().ends_with("a.md"));
        check(&app, raw);
        assert_eq!(app.scroll(), scroll);
        assert_eq!(app.cursor().row, cursor.row);
    }
}

/// Documents whose layout stresses a fold splice, by what they exercise.
const SPLICE_DOCS: &[(&str, &str)] = &[
    ("nested", SRC),
    ("separator source line", "# A\n\nbody\n\n# B\n"),
    (
        "first and last",
        "intro\n\n# A\n\na needle\n\n# Z\n\nlast needle",
    ),
    ("empty titles", "#\n\na\n\n##\n\nb needle\n\n#\n\nc\n"),
    (
        "skipped levels",
        "### C\n\nc\n\n# A\n\n#### D\n\nd needle\n\n## B\n\nb\n\n# E\n\n###### F\n\nf\n",
    ),
    (
        "nested headings",
        "# A\n\n- # In list\n- x\n\n> ## In quote\n>\n> needle\n\n## B\n\nfoot[^1]\n\n[^1]: note\n\n    # In note\n\n# C\n\n> # Last\n",
    ),
    (
        "blocks",
        "# Table\n\n| a | needle |\n|---|--:|\n| 1 | two words |\n\n## Math\n\n$$\\frac{a}{b}$$\n\n```math\nx^2\n```\n\n## Code\n\n```rust\nfn needle() {}\n\n\tlet x;\n```\n\n# Html\n\n<div>\nneedle\n</div>\n\n---\n\n## Empty code\n\n```\n```\n\n# End\n",
    ),
    (
        "unicode",
        "# 日本語 見出し\n\nテキスト needle テキスト\n\n## é 👩‍👩‍👧 é\n\nneedle e\u{301}\n\n# Ω\n\nω [needle](b.md)\n",
    ),
];

/// The page is what a full layout of its document and folds gives.
fn assert_full_layout(app: &App, width: u16, at: &str) {
    let p = app.page().unwrap();
    let full = ramble::render::render_page(&p.doc, width, app.theme(), &p.folds);
    assert_eq!(format!("{:?}", p.rendered), format!("{full:?}"), "{at}");
}

#[test]
fn a_fold_change_gives_the_full_layout() {
    const KEYS: &[&str] = &[
        "za", "]]", "zA", "j", "zc", "]]", "zC", "k", "zo", "]]", "zO", "zm", "]]", "zm", "zr",
        "za", "G", "zm", "zr", "zr", "zM", "zo", "zM", "zm", "zR", "/needle", "n", "zc", "n", "zM",
        "n", "N", "v", "gg", "za", "G", "za", "gv", "zR",
    ];
    let fm = "---\ntitle: x\ntags: [a, b]\n---\n\n";
    for &(name, body) in SPLICE_DOCS {
        let crlf = format!("{fm}{body}").replace('\n', "\r\n");
        for src in [body, crlf.as_str()] {
            for width in [10, 17, 80] {
                // Each start reaches other headings with the same keys.
                for start in ["ggzo", "3]]"] {
                    let (_d, mut app) = app(src);
                    app.resize(width, 40);
                    keys(&mut app, start);
                    for (i, k) in KEYS.iter().enumerate() {
                        keys(&mut app, k);
                        if k.starts_with('/') {
                            enter(&mut app);
                        }
                        let at = format!("{name}, width {width}, from {start}, key {i} {k}");
                        assert_full_layout(&app, width, &at);
                    }
                }
            }
        }
    }
}

/// Cursor, selection, search hits and heading motions after a fold change
/// are what they are after laying the same page out from scratch.
#[test]
fn positions_after_a_fold_change_match_a_fresh_layout() {
    for &(name, src) in SPLICE_DOCS {
        for fold in ["zc", "zo", "zm", "zr", "zA"] {
            for before in ["G", "2]]jzc", "zM]]"] {
                let (_d, mut app) = app(src);
                keys(&mut app, "/needle");
                enter(&mut app);
                keys(&mut app, before);
                keys(&mut app, fold);
                keys(&mut app, "V");
                let seen = |app: &App| {
                    (
                        app.search_hits().to_vec(),
                        app.search_highlights(),
                        text(app),
                    )
                };
                // Walk the headings and words of the page: the motion cells.
                let walk = |app: &mut App| {
                    let mut at = Vec::new();
                    for k in ["gg", "]]", "]]", "]]", "[[", "gg", "$", "j", "j", "j"]
                        .into_iter()
                        .chain(std::iter::repeat_n("w", 30))
                        .chain(["n", "N"])
                    {
                        keys(app, k);
                        at.push((app.cursor(), app.selection_spans()));
                    }
                    at
                };
                let now = seen(&app);
                let here = app.cursor();
                // A width change lays the page out in full.
                let (_e, mut fresh) = self::app(src);
                fresh.resize(39, 40);
                keys(&mut fresh, "/needle");
                enter(&mut fresh);
                keys(&mut fresh, before);
                keys(&mut fresh, fold);
                keys(&mut fresh, "V");
                fresh.resize(40, 40);
                let at = format!("{name}: {before} {fold}");
                assert_eq!(now, seen(&fresh), "{at}");
                assert_eq!(here.row, fresh.cursor().row, "{at}");
                assert_eq!(walk(&mut app), walk(&mut fresh), "{at}");
            }
        }
    }
}
