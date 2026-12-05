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
