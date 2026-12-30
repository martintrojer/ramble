//! Tests for `ramble::doc`: parsing, ranges, slugs and inline segments.

use std::fs;

use proptest::prelude::*;
use ramble::doc::{
    AlertKind, Alignment, Block, Document, Inline, InlineStyle, LinkKind, from_bytes, inlines,
    parse,
};

fn fixture(name: &str) -> Document {
    let path = format!("{}/tests/fixtures/doc/{name}", env!("CARGO_MANIFEST_DIR"));
    parse(fs::read_to_string(path).unwrap())
}

fn s(doc: &Document, r: &std::ops::Range<usize>) -> String {
    doc.source[r.clone()].to_owned()
}

/// Concatenated source text of the drawn `Text` segments in `range`.
fn drawn(doc: &Document, range: std::ops::Range<usize>) -> String {
    inlines(doc, range)
        .iter()
        .map(|i| match i {
            Inline::Text { range, .. } | Inline::Code { range, .. } => s(doc, range),
            Inline::SoftBreak => " ".into(),
            Inline::HardBreak => "\n".into(),
            Inline::FootnoteRef { label, .. } => format!("[{label}]"),
            Inline::Math { tex, .. } => format!("${tex}$"),
        })
        .collect()
}

fn first_paragraph_inline(doc: &Document) -> std::ops::Range<usize> {
    doc.blocks
        .iter()
        .find_map(|b| match b {
            Block::Paragraph { inline, .. } => Some(inline.clone()),
            _ => None,
        })
        .expect("a paragraph")
}

#[test]
fn heading_slugs() {
    let doc = fixture("headings.md");
    let got: Vec<(u8, &str, &str)> = doc
        .headings
        .iter()
        .map(|h| (h.level, h.text.as_str(), h.slug.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            (1, "Hello World", "hello-world"),
            (2, "Hello World", "hello-world-1"),
            (2, "Hello, World!", "hello-world-2"),
            (3, "What's new? 😀 Emoji", "whats-new--emoji"),
            (2, "日本語", "日本語"),
            (2, "snake_case and-dash", "snake_case-and-dash"),
            (1, "Custom styled", "my-id"),
            (2, "Hello World", "hello-world-3"),
        ]
    );
    assert_eq!(s(&doc, &doc.headings[0].range), "# Hello World\n");
}

#[test]
fn heading_slugs_keep_combining_marks() {
    let doc = parse("## हिन्दी\n\n## e\u{301}te!\n\n## \u{20DD}x 😀\n".to_owned());
    let slugs: Vec<&str> = doc.headings.iter().map(|h| h.slug.as_str()).collect();
    // Mn (virama U+094D, acute U+0301) and Me (U+20DD) are kept like
    // github-slugger; punctuation and emoji are still dropped.
    assert_eq!(slugs, ["हिन्दी", "e\u{301}te", "\u{20DD}x-"]);
}

#[test]
fn heading_attributes_excluded_from_inline() {
    let doc = fixture("headings.md");
    let inline = doc
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Heading { inline, range, .. } if s(&doc, range).contains("{#my-id}") => {
                Some(inline.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(s(&doc, &inline), "Custom *styled*");
    let segs = inlines(&doc, inline);
    assert!(matches!(
        &segs[1],
        Inline::Text { style: InlineStyle { emphasis: true, .. }, range } if s(&doc, range) == "styled"
    ));
}

#[test]
fn links_dest_range_and_text_range() {
    let doc = fixture("links.md");
    let got: Vec<(LinkKind, String, String, String)> = doc
        .links
        .iter()
        .map(|l| {
            (
                l.kind.clone(),
                l.dest.clone(),
                s(&doc, &l.range),
                s(&doc, &l.text_range),
            )
        })
        .collect();
    use LinkKind::*;
    let e = |k, d: &str, r: &str, t: &str| (k, d.to_owned(), r.to_owned(), t.to_owned());
    assert_eq!(
        got,
        vec![
            e(
                Markdown,
                "https://example.com",
                "[inline](https://example.com)",
                "inline"
            ),
            e(Markdown, "./ref.md", "[ref][r]", "ref"),
            e(
                Markdown,
                "https://auto.example",
                "<https://auto.example>",
                "https://auto.example"
            ),
            e(Wiki, "target", "[[target]]", "target"),
            e(Wiki, "other note", "[[other note|the label]]", "the label"),
            e(
                Markdown,
                "notes/a.md#intro",
                "[doc](notes/a.md#intro)",
                "doc"
            ),
            e(
                Markdown,
                "mailto:me@example.com",
                "<mailto:me@example.com>",
                "mailto:me@example.com"
            ),
        ]
    );
}

#[test]
fn inlines_link_style_points_at_doc_links() {
    let doc = fixture("links.md");
    let segs = inlines(&doc, first_paragraph_inline(&doc));
    let linked: Vec<(usize, String)> = segs
        .iter()
        .filter_map(|i| match i {
            Inline::Text { range, style } => style.link.map(|l| (l, s(&doc, range))),
            _ => None,
        })
        .collect();
    let expect: Vec<(usize, String)> = doc
        .links
        .iter()
        .enumerate()
        .map(|(i, l)| (i, s(&doc, &l.text_range)))
        .collect();
    assert_eq!(linked, expect);
    assert!(drawn(&doc, first_paragraph_inline(&doc)).contains("bare https://bare.example stays"));
}

#[test]
fn inlines_escapes_entities_code_html_breaks() {
    let src = "a &amp; b \\* c ``x` y`` <b>hi</b>  \nnext\nline **s** ~~d~~".to_owned();
    let doc = parse(src);
    let segs = inlines(&doc, first_paragraph_inline(&doc));
    let texts: Vec<String> = segs
        .iter()
        .map(|i| match i {
            Inline::Text { range, .. } => s(&doc, range),
            Inline::Code { range, .. } => format!("`{}`", s(&doc, range)),
            Inline::SoftBreak => "<soft>".into(),
            Inline::HardBreak => "<hard>".into(),
            Inline::FootnoteRef { .. } => "<fn>".into(),
            Inline::Math { .. } => "<math>".into(),
        })
        .collect();
    assert_eq!(
        texts,
        [
            "a ", "&amp;", " b ", "* c ", "`x` y`", " ", "<b>", "hi", "</b>", "<hard>", "next",
            "<soft>", "line ", "s", " ", "d"
        ]
    );
    let style_of = |t: &str| {
        segs.iter().find_map(|i| match i {
            Inline::Text { range, style } if s(&doc, range) == t => Some(*style),
            _ => None,
        })
    };
    assert!(style_of("s").unwrap().strong);
    assert!(style_of("d").unwrap().strikethrough);
    assert_eq!(style_of("next").unwrap(), InlineStyle::default());
}

#[test]
fn inlines_inside_quote_and_list_skip_prefixes() {
    let doc = parse("> one\n> two\n\n- [x] item\n  more\n".to_owned());
    let Block::BlockQuote { children, .. } = &doc.blocks[0] else {
        panic!()
    };
    let Block::Paragraph { inline, .. } = &children[0] else {
        panic!()
    };
    assert_eq!(drawn(&doc, inline.clone()), "one two");
    let Block::List { items, .. } = &doc.blocks[1] else {
        panic!()
    };
    assert_eq!(items[0].task, Some(true));
    let Block::Paragraph { inline, .. } = &items[0].children[0] else {
        panic!()
    };
    assert_eq!(drawn(&doc, inline.clone()), "item more");
}

#[test]
fn reference_link_inside_quote_keeps_link_style() {
    let doc = parse("> see [x][r]\n\n[r]: http://r\n".to_owned());
    let Block::BlockQuote { children, .. } = &doc.blocks[0] else {
        panic!()
    };
    let Block::Paragraph { inline, .. } = &children[0] else {
        panic!()
    };
    let segs = inlines(&doc, inline.clone());
    assert!(matches!(
        segs.last(),
        Some(Inline::Text {
            style: InlineStyle { link: Some(0), .. },
            ..
        })
    ));
    assert_eq!(doc.links[0].dest, "http://r");
}

#[test]
fn blocks_tables_tasks_alerts_footnotes_code() {
    let doc = fixture("blocks.md");
    let b = &doc.blocks;
    assert_eq!(b.len(), 8, "{b:#?}");

    let Block::Table {
        alignments,
        header,
        rows,
        range,
    } = &b[0]
    else {
        panic!("{:?}", b[0])
    };
    assert!(s(&doc, range).starts_with("| Left"));
    assert_eq!(
        alignments,
        &[
            Alignment::Left,
            Alignment::Center,
            Alignment::Right,
            Alignment::None
        ]
    );
    let cells = |v: &[std::ops::Range<usize>]| -> Vec<String> {
        v.iter().map(|r| drawn(&doc, r.clone())).collect()
    };
    assert_eq!(cells(header), ["Left", "Mid", "Right", "None"]);
    assert_eq!(rows.len(), 2);
    assert_eq!(cells(&rows[1]), ["e", "f", "g", "h"]);

    let Block::List { items, start, .. } = &b[1] else {
        panic!()
    };
    assert_eq!(*start, None);
    let tasks: Vec<Option<bool>> = items.iter().map(|i| i.task).collect();
    assert_eq!(tasks, [Some(false), Some(true), None]);
    assert_eq!(s(&doc, &items[1].range), "- [x] done\n");

    let Block::BlockQuote {
        alert, children, ..
    } = &b[2]
    else {
        panic!()
    };
    assert_eq!(*alert, Some(AlertKind::Warning));
    let Block::Paragraph { inline, .. } = &children[0] else {
        panic!()
    };
    assert_eq!(s(&doc, inline), "Careful now.");
    assert!(matches!(&b[3], Block::BlockQuote { alert: None, .. }));

    let Block::Paragraph { inline, .. } = &b[4] else {
        panic!()
    };
    let segs = inlines(&doc, inline.clone());
    let Some(Inline::FootnoteRef { label, range }) = segs
        .iter()
        .find(|i| matches!(i, Inline::FootnoteRef { .. }))
    else {
        panic!("{segs:?}")
    };
    assert_eq!(label, "n");
    assert_eq!(s(&doc, range), "n");

    let Block::FootnoteDefinition {
        label,
        children,
        range,
    } = &b[5]
    else {
        panic!()
    };
    assert_eq!(label, "n");
    assert!(s(&doc, range).starts_with("[^n]: The note body."));
    assert!(
        matches!(&children[0], Block::Paragraph { inline, .. } if s(&doc, inline) == "The note body.")
    );

    let Block::CodeBlock { lang, code, .. } = &b[6] else {
        panic!()
    };
    assert_eq!(lang.as_deref(), Some("rust"));
    assert_eq!(s(&doc, code), "fn main() {}\n");
    assert!(matches!(&b[7], Block::Rule { range } if s(&doc, range).starts_with("---")));
}

#[test]
fn all_alert_kinds() {
    let doc = parse(
        "> [!NOTE]\n> a\n\n> [!TIP]\n> a\n\n> [!IMPORTANT]\n> a\n\n\
         > [!WARNING]\n> a\n\n> [!CAUTION]\n> a\n\n> [!note]\n> a\n"
            .to_owned(),
    );
    let alerts: Vec<Option<AlertKind>> = doc
        .blocks
        .iter()
        .map(|b| match b {
            Block::BlockQuote { alert, .. } => *alert,
            other => panic!("{other:?}"),
        })
        .collect();
    use AlertKind::*;
    assert_eq!(
        alerts,
        [
            Some(Note),
            Some(Tip),
            Some(Important),
            Some(Warning),
            Some(Caution),
            Some(Note)
        ]
    );
}

/// Renders segments as strings: Text verbatim, Code in backticks, breaks
/// as markers. Panics if any drawn range contains a newline.
fn seg_strings(doc: &Document, inline: std::ops::Range<usize>) -> Vec<String> {
    inlines(doc, inline)
        .iter()
        .map(|i| {
            let out = match i {
                Inline::Text { range, .. } => s(doc, range),
                Inline::Code { range, .. } => format!("`{}`", s(doc, range)),
                Inline::SoftBreak => "<soft>".into(),
                Inline::HardBreak => "<hard>".into(),
                Inline::FootnoteRef { label, .. } => format!("[^{label}]"),
                Inline::Math { range, .. } => format!("${}$", s(doc, range)),
            };
            assert!(!out.contains('\n'), "segment crosses a line: {out:?}");
            out
        })
        .collect()
}

#[test]
fn multiline_constructs_in_quote_exclude_prefix() {
    let doc = parse("> `a\n> b` and <span\n> x> [c\n> d](x)\n".to_owned());
    let Block::BlockQuote { children, .. } = &doc.blocks[0] else {
        panic!()
    };
    let Block::Paragraph { inline, .. } = &children[0] else {
        panic!()
    };
    assert_eq!(
        seg_strings(&doc, inline.clone()),
        [
            "`a`", "<soft>", "`b`", " and ", "<span", "<soft>", "x>", " ", "c", "<soft>", "d"
        ]
    );
    // text_range spans start..end of the visible text (prefix included).
    assert_eq!(s(&doc, &doc.links[0].text_range), "c\n> d");
}

#[test]
fn multiline_code_span_in_nested_list_excludes_indent() {
    let doc = parse("> - item `one\n>   two  three`\n".to_owned());
    let Block::BlockQuote { children, .. } = &doc.blocks[0] else {
        panic!()
    };
    let Block::List { items, .. } = &children[0] else {
        panic!()
    };
    let Block::Paragraph { inline, .. } = &items[0].children[0] else {
        panic!()
    };
    assert_eq!(
        seg_strings(&doc, inline.clone()),
        ["item ", "`one`", "<soft>", "`two  three`"]
    );
}

#[test]
fn single_line_code_keeps_padding_rules() {
    let doc = parse("`` `x` `` and `` ``\n".to_owned());
    assert_eq!(
        seg_strings(&doc, first_paragraph_inline(&doc)),
        ["``x``", " and ", "` `"]
    );
}

#[test]
fn loose_list_task_items() {
    let doc = parse("- [ ] a\n\n- [x] b\n\n- c\n".to_owned());
    let Block::List { items, .. } = &doc.blocks[0] else {
        panic!()
    };
    let tasks: Vec<Option<bool>> = items.iter().map(|i| i.task).collect();
    assert_eq!(tasks, [Some(false), Some(true), None]);
}

#[test]
fn nested_blocks_are_not_top_level() {
    let doc = parse("- a\n  - b\n\n> q\n".to_owned());
    assert_eq!(doc.blocks.len(), 2);
    let Block::List { items, .. } = &doc.blocks[0] else {
        panic!()
    };
    assert!(matches!(&items[0].children[1], Block::List { .. }));
}

#[test]
fn ordered_list_start_and_html_block() {
    let doc = parse("3. x\n4. y\n\n<div>\nraw\n</div>\n".to_owned());
    assert!(
        matches!(&doc.blocks[0], Block::List { start: Some(3), items, .. } if items.len() == 2)
    );
    assert!(
        matches!(&doc.blocks[1], Block::Html { range } if s(&doc, range) == "<div>\nraw\n</div>\n")
    );
}

#[test]
fn images_are_not_links() {
    let doc = parse("![alt](i.png) ![[embed]] [t](d)\n".to_owned());
    assert_eq!(doc.links.len(), 1);
    assert_eq!(doc.links[0].dest, "d");
}

#[test]
fn from_bytes_binary_and_lossy() {
    let mut bin = vec![b'a'; 100];
    bin.push(0);
    assert!(from_bytes(&bin).is_none());

    let mut late_nul = vec![b'a'; 8192];
    late_nul.push(0);
    assert!(
        from_bytes(&late_nul).is_some(),
        "NUL after 8 KiB is not binary"
    );

    let doc = from_bytes(b"ok \xff\xfe text").unwrap();
    assert!(doc.lossy);
    assert!(doc.source.contains('\u{FFFD}'));

    let doc = from_bytes("fine é".as_bytes()).unwrap();
    assert!(!doc.lossy);
    assert_eq!(doc.source, "fine é");
}

#[test]
fn non_ascii_before_link_keeps_byte_ranges() {
    let doc = parse("é😀 then [link](x.md) and [[wiki]]\n".to_owned());
    assert_eq!(s(&doc, &doc.links[0].range), "[link](x.md)");
    assert_eq!(s(&doc, &doc.links[0].text_range), "link");
    assert_eq!(doc.links[0].range.start, "é😀 then ".len());
    assert_eq!(s(&doc, &doc.links[1].text_range), "wiki");
    let segs = inlines(&doc, first_paragraph_inline(&doc));
    assert!(matches!(&segs[0], Inline::Text { range, .. } if s(&doc, range) == "é😀 then "));
}

fn word() -> impl Strategy<Value = String> {
    "[a-zA-Zé😀日]{1,6}"
}

fn piece() -> impl Strategy<Value = (String, Option<String>)> {
    prop_oneof![
        (word(), "[a-z]{1,5}(\\.md)?(#[a-z]{1,4})?")
            .prop_map(|(w, d)| (format!("[{w}]({d})"), Some(w))),
        word().prop_map(|w| (format!("[[{w}]]"), Some(w))),
        (word(), word()).prop_map(|(t, l)| (format!("[[{t}|{l}]]"), Some(l))),
        word().prop_map(|w| (w, None)),
    ]
}

proptest! {
    #[test]
    fn link_text_range_is_drawn_text(pieces in prop::collection::vec(piece(), 1..8)) {
        let src = pieces.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>().join(" ");
        let doc = parse(src.clone());
        let expected: Vec<&String> = pieces.iter().filter_map(|(_, t)| t.as_ref()).collect();
        prop_assert_eq!(doc.links.len(), expected.len(), "{}", src);
        let segs = inlines(&doc, first_paragraph_inline(&doc));
        for (i, (link, text)) in doc.links.iter().zip(expected).enumerate() {
            prop_assert!(link.range.start <= link.text_range.start && link.text_range.end <= link.range.end);
            prop_assert_eq!(&doc.source[link.text_range.clone()], text.as_str());
            let drawn: String = segs.iter().filter_map(|seg| match seg {
                Inline::Text { range, style } if style.link == Some(i) => Some(&doc.source[range.clone()]),
                _ => None,
            }).collect();
            prop_assert_eq!(drawn, text.as_str());
        }
    }
}

#[test]
fn code_spans_outside_links_and_add_links_reindexes_inline_code() {
    use ramble::doc::Link;
    let src = "`a.rs` [`in`](x) `` b c `` ![`img`](i.png)\n";
    let mut doc = parse(src.into());
    let texts: Vec<_> = doc.code_spans.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, ["a.rs", "b c"]);
    let first = doc.code_spans[0].clone();
    assert_eq!(s(&doc, &first.range), "`a.rs`");
    assert_eq!(s(&doc, &first.text_range), "a.rs");
    // Inside a link the code carries that link's index.
    let all = inlines(&doc, 0..src.len() - 1);
    let code_links: Vec<_> = all
        .iter()
        .filter_map(|i| match i {
            Inline::Code { link, .. } => Some(*link),
            _ => None,
        })
        .collect();
    assert_eq!(code_links, [None, Some(0), None, None]);

    doc.add_links(vec![Link {
        kind: LinkKind::CodePath,
        dest: "a.rs".into(),
        range: first.range.clone(),
        text_range: first.text_range.clone(),
        resolved: Some("/a.rs".into()),
        line: None,
    }]);
    assert_eq!(doc.links[0].kind, LinkKind::CodePath);
    assert_eq!(doc.links[1].dest, "x");
    let code_links: Vec<_> = inlines(&doc, 0..src.len() - 1)
        .iter()
        .filter_map(|i| match i {
            Inline::Code { link, .. } => Some(*link),
            _ => None,
        })
        .collect();
    assert_eq!(code_links, [Some(0), Some(1), None, None]);
}

fn visible_rows(doc: &Document) -> Vec<String> {
    let page = ramble::render::render(doc, 40, &ramble::render::Theme::catppuccin_mocha());
    ramble::render::to_ansi(&page)
        .lines()
        .map(|l| {
            let mut out = String::new();
            let mut chars = l.chars();
            while let Some(c) = chars.next() {
                if c == '\x1b' {
                    chars.by_ref().find(|c| c.is_ascii_alphabetic());
                } else {
                    out.push(c);
                }
            }
            out.trim().to_owned()
        })
        .filter(|l| !l.is_empty())
        .collect()
}

#[test]
fn yaml_front_matter_is_metadata() {
    let src = "---\ntitle: X\ntags: [a]\nsee: \"[x](y.md)\"\n---\n\n# Real\n";
    let doc = parse(src.to_owned());
    let texts: Vec<&str> = doc.headings.iter().map(|h| h.text.as_str()).collect();
    assert_eq!(texts, vec!["Real"]);
    assert!(doc.links.is_empty());
    assert_eq!(
        doc.front_matter,
        Some(0.."---\ntitle: X\ntags: [a]\nsee: \"[x](y.md)\"\n---".len())
    );
    assert!(matches!(
        doc.blocks.as_slice(),
        [Block::Heading { level: 1, .. }]
    ));
    assert_eq!(visible_rows(&doc).first().map(String::as_str), Some("Real"));
}

#[test]
fn leading_rule_without_closing_fence_is_not_front_matter() {
    let src = "---\nJust text after a rule.\n\nMore text.\n";
    let doc = parse(src.to_owned());
    assert_eq!(doc.front_matter, None);
    assert!(matches!(
        doc.blocks.as_slice(),
        [
            Block::Rule { .. },
            Block::Paragraph { .. },
            Block::Paragraph { .. }
        ]
    ));
    assert!(doc.headings.is_empty());
}

// ---------------------------------------------------------------------------
// Math

/// The math segments of the first paragraph: (tex, display, range text).
fn maths(doc: &Document) -> Vec<(String, bool, String)> {
    inlines(doc, first_paragraph_inline(doc))
        .iter()
        .filter_map(|i| match i {
            Inline::Math {
                tex,
                display,
                range,
                ..
            } => Some((tex.clone(), *display, s(doc, range))),
            _ => None,
        })
        .collect()
}

#[test]
fn inline_and_display_math_parse() {
    let doc = parse("a $x^2$ b $$\\frac{1}{2}$$ c\n".to_owned());
    assert_eq!(
        maths(&doc),
        vec![
            ("x^2".into(), false, "x^2".into()),
            ("\\frac{1}{2}".into(), true, "\\frac{1}{2}".into()),
        ]
    );
    assert_eq!(
        drawn(&doc, first_paragraph_inline(&doc)),
        "a $x^2$ b $\\frac{1}{2}$ c"
    );
}

#[test]
fn escaped_dollar_and_code_span_are_not_math() {
    let doc = parse("\\$5 and `$x$` and $5 and $6\n".to_owned());
    assert!(maths(&doc).is_empty());
    assert_eq!(
        drawn(&doc, first_paragraph_inline(&doc)),
        "$5 and $x$ and $5 and $6"
    );
}

#[test]
fn display_math_in_quote_maps_past_prefixes() {
    let src = "> $$\n> \\frac{a}{b}\n> $$\n";
    let doc = parse(src.to_owned());
    let Block::BlockQuote { children, .. } = &doc.blocks[0] else {
        panic!("{:?}", doc.blocks);
    };
    let Block::Paragraph { inline, .. } = &children[0] else {
        panic!("{children:?}");
    };
    let segs = inlines(&doc, inline.clone());
    let [
        Inline::Math {
            tex,
            display,
            range,
            raw,
            ..
        },
    ] = segs.as_slice()
    else {
        panic!("{segs:?}");
    };
    assert!(*display);
    assert_eq!(tex.trim(), "\\frac{a}{b}");
    assert_eq!(s(&doc, range), "\\frac{a}{b}");
    let raw: Vec<String> = raw.iter().map(|r| s(&doc, r)).collect();
    assert_eq!(raw, vec!["$$", "\\frac{a}{b}", "$$"]);
}

#[test]
fn math_range_skips_padding_spaces() {
    let doc = parse("a $$ \\frac{1}{2} $$ c\n".to_owned());
    let m = maths(&doc);
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!(m[0].2, "\\frac{1}{2}");
}

/// Every block under `blocks`, depth first, with the inline ranges the
/// renderer walks (paragraphs, headings, table cells).
fn walk<'a>(
    blocks: &'a [Block],
    out: &mut Vec<&'a Block>,
    inline: &mut Vec<std::ops::Range<usize>>,
) {
    for b in blocks {
        out.push(b);
        match b {
            Block::Heading { inline: i, .. } | Block::Paragraph { inline: i, .. } => {
                inline.push(i.clone())
            }
            Block::Table { header, rows, .. } => {
                inline.extend(header.iter().cloned());
                inline.extend(rows.iter().flatten().cloned());
            }
            Block::BlockQuote { children, .. } | Block::FootnoteDefinition { children, .. } => {
                walk(children, out, inline)
            }
            Block::List { items, .. } => {
                for item in items {
                    walk(&item.children, out, inline);
                }
            }
            _ => {}
        }
    }
}

/// Links and headings come from mdroots, blocks and inlines from ramble's
/// own parse: every heading is a heading block, and every link with text
/// sits in one inline range whose segments the renderer ties to it.
#[test]
fn mdroots_links_and_headings_fall_on_layout_boundaries() {
    let root = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    let mut dirs = vec![std::path::PathBuf::from(root)];
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "md") {
                files.push(p);
            }
        }
    }
    assert!(files.len() >= 9, "{files:?}");
    let (mut links, mut headings) = (0, 0);
    for path in files {
        let doc = from_bytes(&fs::read(&path).unwrap()).unwrap();
        let (mut blocks, mut ranges) = (Vec::new(), Vec::new());
        walk(&doc.blocks, &mut blocks, &mut ranges);
        for h in &doc.headings {
            headings += 1;
            assert!(
                blocks.iter().any(
                    |b| matches!(b, Block::Heading { level, range, .. } if *level == h.level && *range == h.range)
                ),
                "{path:?}: heading {h:?} is no heading block"
            );
        }
        for (i, l) in doc.links.iter().enumerate() {
            links += 1;
            let inline = ranges
                .iter()
                .find(|r| r.start <= l.range.start && l.range.end <= r.end)
                .unwrap_or_else(|| panic!("{path:?}: link {l:?} in no inline range"));
            assert!(l.range.start <= l.text_range.start && l.text_range.end <= l.range.end);
            if l.text_range.is_empty() {
                continue;
            }
            let tied = inlines(&doc, inline.clone()).iter().any(|seg| match seg {
                Inline::Text { style, .. } => style.link == Some(i),
                Inline::Code { link, .. } | Inline::Math { link, .. } => *link == Some(i),
                _ => false,
            });
            assert!(tied, "{path:?}: no drawn segment of link {l:?}");
        }
    }
    assert!(
        links >= 14 && headings >= 15,
        "{links} links, {headings} headings"
    );
}

#[test]
fn mdroots_link_edge_cases() {
    let dests = |src: &str| -> Vec<(LinkKind, String, String)> {
        let doc = parse(src.into());
        doc.links
            .iter()
            .map(|l| (l.kind.clone(), l.dest.clone(), s(&doc, &l.text_range)))
            .collect()
    };
    let w = |d: &str, t: &str| (LinkKind::Wiki, d.to_owned(), t.to_owned());
    let m = |d: &str, t: &str| (LinkKind::Markdown, d.to_owned(), t.to_owned());
    // Reference definitions, code, comments, HTML, bare URLs and paths,
    // tags, footnotes, images and embeds are not links.
    assert_eq!(
        dests(
            "[r]: ./ref.md\n\n[x][r] `[[c]]` <!-- [[d]] --> <a href=\"h\">h</a> \
             https://u.v ./p.md #tag [^1] ![i](i.png) ![[e]]\n\n[^1]: f\n"
        ),
        vec![m("./ref.md", "x")]
    );
    // An org-style `[[target][text]]` is a wikilink to `target`.
    assert_eq!(dests("[[t][d]]"), vec![w("t", "d")]);
    // A wikilink across lines is no link.
    assert_eq!(dests("x [[a\nb]] y"), vec![]);
    // Links inside an unfenced `key:: value` header stay links: ramble
    // reads it as prose.
    assert_eq!(
        dests("key:: [x](y)\n\nbody [[w]]\n"),
        vec![m("y", "x"), w("w", "w")]
    );
    // Links in fenced front matter are not.
    assert_eq!(
        dests("---\nk: \"[a](b)\"\n---\n[c](d)\n"),
        vec![m("d", "c")]
    );
}

#[test]
fn explicit_heading_ids_are_slugs_and_text_slugs_avoid_them() {
    let doc = parse("# A {#a}\n# A\n# a\n## A-1\n# B {#b}\n# B\n".into());
    let slugs: Vec<_> = doc.headings.iter().map(|h| h.slug.as_str()).collect();
    assert_eq!(slugs, ["a", "a-1", "a-2", "a-1-1", "b", "b-1"]);
}

#[test]
fn duplicate_heading_slugs_probe_past_taken_suffixes_per_base() {
    for ids in [
        "",
        "# Explicit {#a-4}\n# Repeat {#a-4}\n# Verbatim {#A-1}\n# Earlier {#a}\n",
    ] {
        let doc = parse(format!(
            "# A-2\n# A\n# A\n# A\n# A-1\n# !\n# ?\n# .\n{ids}# A\n"
        ));
        let mut expected = vec!["a-2", "a", "a-1", "a-3", "a-1-1", "", "-1", "-2"];
        if ids.is_empty() {
            expected.push("a-4");
        } else {
            expected.extend(["a-4", "a-4", "A-1", "a", "a-5"]);
        }
        assert_eq!(
            doc.headings
                .iter()
                .map(|h| h.slug.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

mod folding {
    use ramble::doc::{Block, parse};

    #[test]
    fn block_range_matches_every_variant() {
        let doc = parse(
            "# H\n\npara\n\n```\nc\n```\n\n> q\n\n- l\n\n|a|\n|-|\n|b|\n\n---\n\n<div>\n\n</div>\n\n[^1]: f\n"
                .into(),
        );
        let mut seen = [false; 9];
        for b in &doc.blocks {
            let (idx, expected) = match b {
                Block::Heading { range, .. } => (0, range),
                Block::Paragraph { range, .. } => (1, range),
                Block::CodeBlock { range, .. } => (2, range),
                Block::BlockQuote { range, .. } => (3, range),
                Block::List { range, .. } => (4, range),
                Block::Table { range, .. } => (5, range),
                Block::Rule { range } => (6, range),
                Block::Html { range } => (7, range),
                Block::FootnoteDefinition { range, .. } => (8, range),
            };
            seen[idx] = true;
            assert_eq!(b.range(), *expected);
        }
        assert!(seen.iter().all(|&s| s), "all 9 Block variants exercised");
    }

    #[test]
    fn section_end_and_hidden_lines_saturate_on_usize_max() {
        let doc = parse("# A\n\nbody\n".into());
        assert_eq!(doc.section_end(usize::MAX), usize::MAX);
        assert_eq!(doc.section_hidden_lines(usize::MAX), 0);
        assert_eq!(doc.section_body_range(usize::MAX), None);
    }

    #[test]
    fn section_end_by_level() {
        let doc = parse("# A\n\na\n\n## B\n\nb\n\n### C\n\nc\n\n## D\n\nd\n\n# E\n\ne\n".into());
        // blocks: A a B b C c D d E e
        assert_eq!(doc.blocks.len(), 10);
        assert_eq!(doc.section_end(0), 8);
        assert_eq!(doc.section_end(2), 6);
        assert_eq!(doc.section_end(4), 6);
        assert_eq!(doc.section_end(6), 8);
        assert_eq!(doc.section_end(8), 10);
        // Non-heading and out of range.
        assert_eq!(doc.section_end(1), 2);
        assert_eq!(doc.section_end(99), 100);
    }

    #[test]
    fn section_end_skips_nested_headings() {
        let doc = parse("# A\n\n> # Q\n\n- # L\n\n## B\n".into());
        assert_eq!(doc.section_end(0), doc.blocks.len());
        assert!(doc.headings.len() > 2);
    }

    #[test]
    fn body_range_stops_before_next_heading_line_and_indent() {
        let doc = parse("# A\n\nbody\n\n  # B\n\nx\n".into());
        let r = doc.section_body_range(0).unwrap();
        // The heading's range includes its newline.
        assert_eq!(r.start, 4);
        assert_eq!(&doc.source[r.clone()], "\nbody\n\n");
        assert_eq!(doc.source[r.end..].trim_start(), "# B\n\nx\n");
        assert!(doc.source[r.end..].starts_with("  # B"));
    }

    #[test]
    fn body_range_of_last_section_runs_to_source_end() {
        let doc = parse("# A\n\nbody\n\n\n".into());
        let r = doc.section_body_range(0).unwrap();
        assert_eq!(r.end, doc.source.len());
    }

    #[test]
    fn empty_body_and_non_heading_have_no_range() {
        let doc = parse("# A\n## B\n\nb\n".into());
        assert_eq!(doc.section_body_range(0).map(|r| r.end > 0), Some(true));
        let doc = parse("# A\n# B\n\npara\n".into());
        assert_eq!(doc.section_body_range(0), None);
        assert_eq!(doc.section_hidden_lines(0), 0);
        assert_eq!(doc.section_body_range(2), None);
        assert_eq!(doc.section_hidden_lines(2), 0);
        assert_eq!(doc.section_body_range(99), None);
    }

    #[test]
    fn hidden_lines_trim_trailing_newlines() {
        let doc = parse("# A\n\none\ntwo\n\n\n# B\n\nx\n\n\n\n".into());
        assert_eq!(doc.section_hidden_lines(0), 2);
        assert_eq!(doc.section_hidden_lines(2), 1);
        let doc = parse("# A\r\n\r\none\r\ntwo\r\n".into());
        assert_eq!(doc.section_hidden_lines(0), 2);
    }

    #[test]
    fn hidden_lines_count_blank_lines_between_blocks() {
        let doc = parse("# A\n\none\n\ntwo\n\n- a\n- b\n".into());
        // one, blank, two, blank, - a, - b
        assert_eq!(doc.section_hidden_lines(0), 6);
    }

    #[test]
    fn enclosing_heading_is_innermost() {
        let doc = parse("# A\n\na\n\n## B\n\nb\n\n## C\n## D\n\nd\n\n# E\n".into());
        // A a B b C D d E = 0..8
        assert_eq!(doc.blocks.len(), 8);
        assert_eq!(doc.enclosing_heading(0), None);
        assert_eq!(doc.enclosing_heading(1), Some(0));
        assert_eq!(doc.enclosing_heading(2), Some(0));
        assert_eq!(doc.enclosing_heading(3), Some(2));
        // C is empty-body: D is a sibling, so D's section isn't C's.
        assert_eq!(doc.enclosing_heading(5), Some(0));
        assert_eq!(doc.enclosing_heading(6), Some(5));
        // E closes everything.
        assert_eq!(doc.enclosing_heading(7), None);
        assert_eq!(doc.enclosing_heading(99), None);
    }

    #[test]
    fn nested_headings_are_not_foldable() {
        let doc = parse("> # Q\n>\n> text\n\n- # L\n\n  more\n".into());
        for i in 0..doc.blocks.len() {
            assert_eq!(doc.section_body_range(i), None);
            assert_eq!(doc.enclosing_heading(i), None);
            assert_eq!(doc.fold_key(i), None);
        }
    }

    #[test]
    fn fold_key_counts_duplicates_per_level_and_slug() {
        let doc = parse("# Intro\n\na\n\n## Intro\n\nb\n\n# Intro\n\nc\n\n## Intro\n\nd\n".into());
        let keys: Vec<_> = (0..doc.blocks.len())
            .filter_map(|i| doc.fold_key(i))
            .collect();
        assert_eq!(keys.len(), 4);
        assert_eq!(keys[0].0, 1);
        // Auto-deduplicated slugs (`intro`, `intro-1`) already differ.
        assert_eq!(keys[0], (1, "intro".into(), 0));
        assert_eq!(keys[1], (2, "intro-1".into(), 0));
        assert_eq!(keys[2], (1, "intro-2".into(), 0));
        assert_eq!(keys[3], (2, "intro-3".into(), 0));
        assert_eq!(doc.fold_key(1), None);
    }

    #[test]
    fn fold_key_duplicate_explicit_ids() {
        let doc = parse("# A {#x}\n\na\n\n# B {#x}\n\nb\n".into());
        assert_eq!(doc.fold_key(0), Some((1, "x".into(), 0)));
        assert_eq!(doc.fold_key(2), Some((1, "x".into(), 1)));
    }

    #[test]
    fn fold_key_ignores_nested_headings_and_separates_levels() {
        let doc = parse(
            "> # Q {#q}\n>\n> # X {#x}\n\n# A {#x}\n\na\n\n## B {#x}\n\nb\n\n# C {#x}\n\nc\n"
                .into(),
        );
        let keys: Vec<_> = (0..doc.blocks.len())
            .filter_map(|i| doc.fold_key(i))
            .collect();
        assert_eq!(
            keys,
            vec![(1, "x".into(), 0), (2, "x".into(), 0), (1, "x".into(), 1),]
        );
    }
}
