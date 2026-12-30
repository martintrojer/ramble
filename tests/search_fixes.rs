//! Regression tests for `*` / `#` on multi-byte and wide text, also after
//! whitespace collapsed in prose, `?` then Esc keeping the search
//! direction, and `#` from inside a word.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ramble::app::{App, Cursor, StartOptions, StartTarget};
use ramble::config::{Config, SidebarShow};
use ramble::render::{FoldState, Theme, render_page, render_raw};
use ratatui::{Terminal, backend::TestBackend};
use tempfile::TempDir;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn app_with(content: &str) -> (TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("doc.md");
    std::fs::write(&path, content).unwrap();
    let mut config = Config::default();
    config.sidebar.show = SidebarShow::Never;
    config.lsp.server = vec![];
    let opts = StartOptions {
        target: StartTarget::File(path),
        tree_root: dir.path().to_path_buf(),
        config,
        review_cache: None,
        mdroots: ramble::app::MdrootsOptions::memory(),
    };
    (dir, App::new(opts, (40, 12)).unwrap())
}

fn keys(app: &mut App, s: &str) {
    for c in s.chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
}

fn esc(app: &mut App) {
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
}

fn at(row: usize, col: usize) -> Cursor {
    Cursor { row, col }
}

fn row_text(app: &App, row: usize) -> String {
    app.page().unwrap().rendered.lines[row]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// (column, word drawn under it) for each grapheme of `text`; the word is
/// `None` on non-word characters.
fn words_by_col(text: &str) -> Vec<(usize, Option<String>)> {
    let gs: Vec<&str> = text.graphemes(true).collect();
    let word = |g: &str| g.chars().next().is_some_and(is_word);
    let mut out = Vec::new();
    let mut col = 0;
    for (i, g) in gs.iter().enumerate() {
        let w = word(g).then(|| {
            let a = gs[..i].iter().rposition(|g| !word(g)).map_or(0, |j| j + 1);
            let b = gs[i..]
                .iter()
                .position(|g| !word(g))
                .map_or(gs.len(), |j| i + j);
            gs[a..b].concat()
        });
        out.push((col, w));
        col += g.width();
    }
    out
}

/// `*` and `#` on every column of the first row of `line`, drawn as
/// `drawn`, find the word drawn under the cursor and land on its start.
fn assert_star_and_hash_find_drawn_words(line: &str, drawn: &str) {
    let (_d, mut app) = app_with(&format!("{line}\n"));
    assert_eq!(row_text(&app, 0), drawn, "{line:?} drawn");
    for (col, want) in words_by_col(drawn) {
        for key in ["*", "#"] {
            esc(&mut app);
            keys(&mut app, "0");
            while app.cursor().col < col {
                keys(&mut app, "l");
            }
            assert_eq!(app.cursor(), at(0, col), "{line:?}");
            keys(&mut app, key);
            let src = &app.page().unwrap().doc.source;
            let found: Vec<&str> = app.search_hits().iter().map(|h| &src[h.clone()]).collect();
            match &want {
                Some(w) => {
                    assert_eq!(found, vec![w.as_str()], "{line:?} col {col} {key}");
                    let start = drawn.find(w.as_str()).unwrap();
                    let start_col = drawn[..start].width();
                    assert_eq!(app.cursor(), at(0, start_col), "{line:?} col {col} {key}");
                }
                None => {
                    assert_eq!(
                        app.status(),
                        "No word under cursor",
                        "{line:?} col {col} {key}"
                    );
                }
            }
        }
    }
}

#[test]
fn star_and_hash_on_multibyte_and_wide_text_find_the_word_under_the_cursor() {
    for line in ["éa", "日本 abc", "&amp;éééé"] {
        assert_star_and_hash_find_drawn_words(line, line);
    }
}

#[test]
fn star_and_hash_after_collapsed_whitespace_find_the_drawn_word() {
    // Prose collapses a tab (or a wide space) to one drawn space, so the
    // source widths do not add up to the segment as they do verbatim.
    for (line, drawn) in [
        ("é\tabc", "é abc"),
        ("日本\tabc x", "日本 abc x"),
        ("é\u{3000}abc", "é abc"),
    ] {
        assert_star_and_hash_find_drawn_words(line, drawn);
    }
}

#[test]
fn question_then_esc_keeps_the_search_direction() {
    let (_d, mut app) = app_with("foo one\n\nfoo two\n\nfoo three\n");
    keys(&mut app, "/foo");
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.cursor(), at(2, 0));
    keys(&mut app, "?");
    assert_eq!(app.search_prompt().as_deref(), Some("?"));
    esc(&mut app);
    keys(&mut app, "n");
    assert_eq!(app.cursor(), at(4, 0), "n still searches forward");
    keys(&mut app, "/");
    assert_eq!(app.search_prompt().as_deref(), Some("/"));
    esc(&mut app);
    keys(&mut app, "?foo");
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.cursor(), at(2, 0));
    keys(&mut app, "/");
    esc(&mut app);
    keys(&mut app, "n");
    assert_eq!(app.cursor(), at(0, 0), "n still searches backward");
}

#[test]
fn hash_inside_a_word_skips_that_word_like_vim() {
    let (_d, mut app) = app_with("foo x foo\n");
    keys(&mut app, "$");
    assert_eq!(app.cursor(), at(0, 8));
    keys(&mut app, "#");
    assert_eq!(app.cursor(), at(0, 0), "previous occurrence, not this one");
    // `*` from inside a word is unchanged: the next occurrence.
    keys(&mut app, "0l*");
    assert_eq!(app.cursor(), at(0, 6));
    // Three occurrences: `#` from inside the last goes to the middle one.
    let (_d, mut app) = app_with("foo foo foo\n");
    keys(&mut app, "$#");
    assert_eq!(app.cursor(), at(0, 4));
}

#[test]
fn source_spans_match_a_linear_scan_across_layouts() {
    let doc = ramble::doc::parse(
        "---\ntitle: A note\ntags: [one, two]\n---\n\n\
         | Left | Right |\n| --- | --- |\n\
         | a long cell that wraps onto several rows | right cell text |\n\n\
         $$\n\\frac{1}{2}\n$$\n\n[](target.md) a\u{0301} 日本\n"
            .into(),
    );
    let theme = Theme::catppuccin_mocha();
    for width in [20, 40, 120] {
        let expanded = render_page(&doc, width, &theme, &FoldState::default());
        let folded = render_page(
            &doc,
            width,
            &theme,
            &FoldState {
                fm_folded: true,
                ..FoldState::default()
            },
        );
        if width == 20 {
            assert!(
                expanded
                    .srcmap
                    .segments
                    .windows(2)
                    .any(|pair| pair[0].src.start > pair[1].src.start),
                "fixture must exercise source ranges that run backwards"
            );
        }
        let raw = render_raw(&doc, width, &theme);
        for (view, page) in [("expanded", expanded), ("folded", folded), ("raw", raw)] {
            let map = page.srcmap;
            for pair in map.segments.windows(2) {
                let [a, b] = [&pair[0].span, &pair[1].span];
                assert!(a.row < b.row || a.row == b.row && a.col_end <= b.col_start);
            }
            for start in 0..=doc.source.len() {
                for end in start..=doc.source.len() {
                    let expected: Vec<_> = map
                        .segments
                        .iter()
                        .filter(|s| {
                            if start == end {
                                s.src.contains(&start)
                            } else {
                                s.src.start < end && start < s.src.end
                            }
                        })
                        .map(|s| s.span)
                        .collect();
                    assert_eq!(
                        map.spans_for(start..end),
                        expected,
                        "{width} {view} {start}..{end}"
                    );
                }
            }
        }
    }
}

#[test]
fn viewport_search_paint_matches_full_highlights() {
    let source = format!(
        "outside a\n\n{}a\u{0301} a aa\n\n$\\alpha\\alpha\\alpha$\n\n{}",
        "filler\n\n".repeat(18),
        "filler a\n\n".repeat(12),
    );
    let (_d, mut app) = app_with(&source);
    app.goto_source_line(37);
    keys(&mut app, "/a");
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let cursor = app.cursor();
    let palette = app.theme().palette;
    let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
    term.draw(|f| ramble::ui::draw(f, &app)).unwrap();
    let area = app.layout().text.unwrap();
    let rows = app.scroll()..app.scroll() + usize::from(area.height);
    let full = app.search_highlights();
    assert!(row_text(&app, cursor.row).contains("a\u{0301}"));
    assert!(rows.contains(&(cursor.row + 2)));
    assert!(
        row_text(&app, cursor.row + 2).contains('α'),
        "cursor {cursor:?}, viewport {rows:?}: {:?}",
        rows.clone()
            .map(|row| row_text(&app, row))
            .collect::<Vec<_>>(),
    );
    assert!(full.iter().any(|s| s.row < rows.start));
    assert!(full.iter().any(|s| s.row >= rows.end));
    let mut expected = vec![vec![None; usize::from(area.width)]; rows.len()];
    for span in full.iter().filter(|s| rows.contains(&s.row)) {
        let cols = span.col_start..span.col_end;
        let color = if cursor.row == span.row && cols.contains(&cursor.col) {
            palette.orange
        } else {
            palette.yellow
        };
        expected[span.row - rows.start][cols].fill(Some(color));
    }
    assert!(
        expected
            .iter()
            .flatten()
            .any(|&c| c == Some(palette.orange))
    );
    assert!(
        expected
            .iter()
            .flatten()
            .any(|&c| c == Some(palette.yellow))
    );
    let screen = term.backend().buffer();
    for (y, row) in expected.iter().enumerate() {
        for (x, &color) in row.iter().enumerate() {
            let bg = screen[(area.x + x as u16, area.y + y as u16)].bg;
            let actual = [palette.orange, palette.yellow].contains(&bg).then_some(bg);
            assert_eq!(actual, color, "viewport cell ({x}, {y})");
        }
    }
}

#[test]
fn next_and_previous_use_source_order_in_a_wrapped_table() {
    let (_d, mut app) = app_with(
        "| Left | Right |\n| --- | --- |\n\
         | a very long phrase that wraps across many rows x | x words here |\n\n\
         bottom\n",
    );
    keys(&mut app, "/x");
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let left = app.cursor();
    assert!(row_text(&app, left.row).contains("rows x"));
    keys(&mut app, "n");
    let right = app.cursor();
    assert!(row_text(&app, right.row).contains("x words"));
    assert!(left.row > right.row, "left hit wraps below the right hit");
    keys(&mut app, "N");
    assert_eq!(app.cursor(), left);
    keys(&mut app, "GN");
    assert_eq!(
        app.cursor(),
        right,
        "backwards from below picks the last source hit"
    );
    keys(&mut app, "ggn");
    assert_eq!(
        app.cursor(),
        left,
        "forwards from above picks the first source hit"
    );
}
