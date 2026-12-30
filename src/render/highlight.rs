//! Syntect highlighting, and the bounded cache that keeps it between
//! layouts. Only styles are cached; wrapping, offsets and links are laid
//! out afresh from them every time.

use std::collections::{BTreeMap, HashMap};
use std::mem::size_of;
use std::rc::Rc;

use ratatui::style::Style;
use syntect::easy::HighlightLines;
use syntect::highlighting::Theme as SyntaxTheme;
use syntect::parsing::SyntaxReference;

use super::{syntaxes, syntect_style};

/// One style run: its style and byte length. Adjacent runs of the same
/// style stay apart, since graphemes are split per run.
type Run = (Style, usize);
/// The runs of each line of a highlighted text.
type Styles = Vec<Vec<Run>>;

/// Most code blocks kept.
const CODE_ENTRIES: usize = 16 * 1024;
/// Most bytes kept for code blocks, texts and runs together.
const CODE_BYTES: usize = 48 << 20;
/// Most raw documents kept (the current one and the one before).
const RAW_ENTRIES: usize = 2;
/// Most bytes kept for raw documents, sources and runs together.
const RAW_BYTES: usize = 48 << 20;

/// Position of `syntax` in the static set.
fn syntax_index(syntax: &SyntaxReference) -> usize {
    syntaxes()
        .syntaxes()
        .iter()
        .position(|s| std::ptr::eq(s, syntax))
        .expect("syntax comes from the static set")
}

/// Heap bytes of `styles` with exactly sized vectors.
fn styles_bytes(styles: &Styles) -> usize {
    styles.iter().map(|l| line_bytes(l.len())).sum()
}

fn line_bytes(runs: usize) -> usize {
    size_of::<Vec<Run>>() + runs * size_of::<Run>()
}

/// A code block's syntax and the exact text given to syntect.
#[derive(Debug, PartialEq, Eq, Hash)]
pub(super) struct CodeKey {
    syntax: usize,
    text: String,
}

impl CodeKey {
    pub(super) fn new(syntax: &SyntaxReference, text: String) -> Self {
        Self {
            syntax: syntax_index(syntax),
            text,
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// Bytes an entry takes besides its styles.
    fn bytes(&self) -> usize {
        self.text.len() + size_of::<Self>() + size_of::<CodeEntry>()
    }
}

#[derive(Debug)]
struct CodeEntry {
    styles: Rc<Styles>,
    bytes: usize,
    /// Its key in `HighlightCache::code_order`.
    used: u64,
}

#[derive(Debug)]
struct RawEntry {
    syntax: usize,
    source: String,
    styles: Rc<Styles>,
    bytes: usize,
}

/// Highlighted code blocks and raw documents, least recently used out
/// first. Styles depend on the syntax theme, which is not in the keys: one
/// cache serves one theme. Texts over the byte budget are never kept.
#[derive(Debug)]
pub(crate) struct HighlightCache {
    code: HashMap<Rc<CodeKey>, CodeEntry>,
    /// The keys of `code`, least recently used first.
    code_order: BTreeMap<u64, Rc<CodeKey>>,
    code_bytes: usize,
    code_max: (usize, usize),
    clock: u64,
    /// Most recently used last.
    raw: Vec<RawEntry>,
    raw_bytes: usize,
    raw_max: (usize, usize),
}

impl Default for HighlightCache {
    fn default() -> Self {
        Self::with_limits((CODE_ENTRIES, CODE_BYTES), (RAW_ENTRIES, RAW_BYTES))
    }
}

impl HighlightCache {
    /// Limits are (entries, bytes).
    fn with_limits(code_max: (usize, usize), raw_max: (usize, usize)) -> Self {
        Self {
            code: HashMap::new(),
            code_order: BTreeMap::new(),
            code_bytes: 0,
            code_max,
            clock: 0,
            raw: Vec::new(),
            raw_bytes: 0,
            raw_max,
        }
    }

    pub(super) fn code(&mut self, key: &CodeKey) -> Option<Rc<Styles>> {
        let e = self.code.get_mut(key)?;
        self.clock += 1;
        if let Some(k) = self.code_order.remove(&e.used) {
            self.code_order.insert(self.clock, k);
        }
        e.used = self.clock;
        Some(e.styles.clone())
    }

    /// Bytes of styles worth recording for `key`.
    pub(super) fn code_budget(&self, key: &CodeKey) -> usize {
        self.code_max.1.saturating_sub(key.bytes())
    }

    pub(super) fn insert_code(&mut self, mut key: CodeKey, styles: Styles) {
        key.text.shrink_to_fit();
        let bytes = key.bytes() + styles_bytes(&styles);
        let (max_entries, max_bytes) = self.code_max;
        if bytes > max_bytes || max_entries == 0 || self.code.contains_key(&key) {
            return;
        }
        while self.code.len() >= max_entries || self.code_bytes + bytes > max_bytes {
            let Some((_, old)) = self.code_order.pop_first() else {
                break;
            };
            if let Some(e) = self.code.remove(&old) {
                self.code_bytes -= e.bytes;
            }
        }
        self.clock += 1;
        let key = Rc::new(key);
        self.code_order.insert(self.clock, key.clone());
        self.code_bytes += bytes;
        let entry = CodeEntry {
            styles: Rc::new(styles),
            bytes,
            used: self.clock,
        };
        self.code.insert(key, entry);
    }

    pub(super) fn raw(&mut self, syntax: &SyntaxReference, source: &str) -> Option<Rc<Styles>> {
        let syntax = syntax_index(syntax);
        // Comparing strings compares their lengths first.
        let i = self
            .raw
            .iter()
            .position(|e| e.syntax == syntax && e.source == source)?;
        let e = self.raw.remove(i);
        let styles = e.styles.clone();
        self.raw.push(e);
        Some(styles)
    }

    /// Bytes of styles worth recording for `source`.
    pub(super) fn raw_budget(&self, source: &str) -> usize {
        self.raw_max.1.saturating_sub(source.len())
    }

    pub(super) fn insert_raw(&mut self, syntax: &SyntaxReference, source: &str, styles: Styles) {
        let bytes = source.len() + styles_bytes(&styles);
        let (max_entries, max_bytes) = self.raw_max;
        if bytes > max_bytes || max_entries == 0 {
            return;
        }
        while self.raw.len() >= max_entries || self.raw_bytes + bytes > max_bytes {
            self.raw_bytes -= self.raw.remove(0).bytes;
        }
        self.raw_bytes += bytes;
        self.raw.push(RawEntry {
            syntax: syntax_index(syntax),
            source: source.to_string(),
            styles: Rc::new(styles),
            bytes,
        });
    }
}

/// Styles a text line by line, from the cache or with syntect.
pub(super) struct LineStyler<'t> {
    from: Source<'t>,
    next: usize,
}

enum Source<'t> {
    Cache(Rc<Styles>),
    Syntect {
        hl: Box<HighlightLines<'t>>,
        /// The current line's runs.
        line: Vec<Run>,
        /// Every line so far and the bytes still allowed; `None` when the
        /// result is not to be cached (no cache, an error, too big).
        record: Option<(Styles, usize)>,
    },
}

impl<'t> LineStyler<'t> {
    /// `cached` styles win; else highlight from a fresh state, recording at
    /// most `budget` bytes of styles (`None`: record nothing).
    pub(super) fn new(
        cached: Option<Rc<Styles>>,
        budget: Option<usize>,
        syntax: &SyntaxReference,
        theme: &'t SyntaxTheme,
    ) -> Self {
        let from = match cached {
            Some(styles) => Source::Cache(styles),
            None => Source::Syntect {
                hl: Box::new(HighlightLines::new(syntax, theme)),
                line: Vec::new(),
                record: budget.map(|b| (Vec::new(), b)),
            },
        };
        Self { from, next: 0 }
    }

    /// The runs of the next line, `text` (its newline included). A line
    /// syntect fails on is one run in `fallback`.
    pub(super) fn line(&mut self, text: &str, fallback: Style) -> &[Run] {
        let i = self.next;
        self.next += 1;
        match &mut self.from {
            Source::Cache(styles) => &styles[i],
            Source::Syntect { hl, line, record } => {
                line.clear();
                match hl.highlight_line(text, syntaxes()) {
                    Ok(runs) => {
                        line.extend(runs.iter().map(|(st, s)| (syntect_style(*st), s.len())));
                        *record = record.take().and_then(|(mut styles, left)| {
                            let left = left.checked_sub(line_bytes(line.len()))?;
                            // `to_vec` sizes the copy exactly.
                            styles.push(line.to_vec());
                            Some((styles, left))
                        });
                    }
                    Err(_) => {
                        line.push((fallback, text.len()));
                        *record = None;
                    }
                }
                line
            }
        }
    }

    /// The new styles to cache, once every line was asked for.
    pub(super) fn finish(self) -> Option<Styles> {
        let Source::Syntect {
            record: Some((mut styles, _)),
            ..
        } = self.from
        else {
            return None;
        };
        styles.shrink_to_fit();
        Some(styles)
    }
}

#[cfg(test)]
impl HighlightCache {
    /// Bumped once per code block laid out (hit or new).
    pub(crate) fn code_uses(&self) -> u64 {
        self.clock
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Document, parse};
    use crate::render::{
        FoldState, RenderedPage, Theme, render_page, render_page_cached, render_raw,
        render_raw_cached,
    };

    const BIG: usize = 1 << 20;

    fn cache(code: (usize, usize), raw: (usize, usize)) -> HighlightCache {
        HighlightCache::with_limits(code, raw)
    }

    fn same(a: &RenderedPage, b: &RenderedPage, what: &str) {
        assert_eq!(format!("{a:?}"), format!("{b:?}"), "{what}");
    }

    /// Lay `d` out through `c`, checked against the uncached layout.
    fn page(c: &mut HighlightCache, d: &Document, width: u16) {
        let (t, f) = (Theme::catppuccin_mocha(), FoldState::default());
        let got = render_page_cached(d, width, &t, &f, Some(c));
        same(&got, &render_page(d, width, &t, &f), &d.source);
    }

    fn raw(c: &mut HighlightCache, d: &Document, width: u16) {
        let t = Theme::catppuccin_mocha();
        let got = render_raw_cached(d, width, &t, Some(c));
        same(&got, &render_raw(d, width, &t), &d.source);
    }

    fn block(lang: &str, body: &str) -> Document {
        parse(format!("```{lang}\n{body}```\n"))
    }

    const SOURCES: &[&str] = &[
        "```rust\nfn main() {\n    let s = \"a\n\n  b\"; // c\n}\n```\n",
        "```python\ndef f(x):\n\n\treturn f\"{x}\"\n```\n",
        "```json\n{\"a\": [1, null]}\n```\n",
        "```nosuchlang\nplain <b> text\n```\n",
        "```\nno language\n```\n",
        "```rust\r\nfn a() {}\r\n\r\nfn b() {}\r\n```\r\n",
        "```rust\nlet unterminated = 1;",
        "```rust\n```\n",
        "    indented\n\n\tcode\n",
        "- item\n\n  \t\tlet padded = 1;\n\n  ```rust\n  \tlet x = 2;\n  ```\n",
        "> ```rust\n> /* open\n>\n> close */ fn q() {}\n> ```\n",
        "```rust\n// e\u{301} \u{1f469}\u{200d}\u{1f4bb} \u{65e5}\u{672c}\n```\n",
    ];

    #[test]
    fn cached_code_blocks_lay_out_like_uncached_ones() {
        let mut c = HighlightCache::default();
        for src in SOURCES {
            let d = parse((*src).into());
            for width in [80, 9, 3, 80] {
                page(&mut c, &d, width);
            }
        }
        let kept = c.code.len();
        assert!(kept > 6, "blocks are kept: {kept}");
        for src in SOURCES {
            page(&mut c, &parse((*src).into()), 40);
        }
        assert_eq!(c.code.len(), kept, "a second pass only hits");
    }

    #[test]
    fn a_block_moved_in_the_source_hits_and_keeps_its_new_offsets() {
        let mut c = HighlightCache::default();
        page(&mut c, &block("rust", "let a = 1;\n"), 40);
        page(
            &mut c,
            &parse("intro\n\n> ```rust\n> let a = 1;\n> ```\n".into()),
            40,
        );
        assert_eq!(c.code.len(), 1);
        // The same text in another language is another entry.
        page(&mut c, &block("python", "let a = 1;\n"), 40);
        assert_eq!(c.code.len(), 2);
    }

    #[test]
    fn code_entries_are_bounded_and_the_least_recently_used_goes_first() {
        let mut c = cache((2, BIG), (0, 0));
        let docs = ["a\n", "b\n", "c\n"].map(|b| block("rust", b));
        let texts = |c: &HighlightCache| -> Vec<String> {
            assert_eq!(c.code.len(), c.code_order.len());
            c.code_order.values().map(|k| k.text.clone()).collect()
        };
        page(&mut c, &docs[0], 40);
        page(&mut c, &docs[1], 40);
        page(&mut c, &docs[0], 40);
        assert_eq!(texts(&c), ["b\n", "a\n"]);
        page(&mut c, &docs[2], 40);
        assert_eq!(texts(&c), ["a\n", "c\n"]);
        page(&mut c, &docs[1], 40);
        assert_eq!(texts(&c), ["c\n", "b\n"]);
    }

    #[test]
    fn code_bytes_are_bounded_and_oversized_blocks_are_drawn_but_not_kept() {
        let max = 4000;
        let mut c = cache((100, max), (0, 0));
        for i in 0..50 {
            page(&mut c, &block("rust", &format!("let v{i} = {i};\n")), 40);
            let sum: usize = c.code.values().map(|e| e.bytes).sum();
            assert_eq!(sum, c.code_bytes);
            assert!(sum <= max, "{sum}");
        }
        let kept = c.code.len();
        assert!((2..50).contains(&kept), "{kept}");
        // Too many runs, then a text over the budget by itself.
        page(&mut c, &block("rust", &"f(1, 2);\n".repeat(200)), 40);
        page(&mut c, &block("text", &"x".repeat(max + 1)), 40);
        assert_eq!(c.code.len(), kept, "nothing evicted for them");
    }

    #[test]
    fn cached_raw_views_lay_out_like_uncached_ones() {
        let mut c = HighlightCache::default();
        let extra = [
            "",
            "\n",
            "a\n\n\n",
            "# T\r\n\r\n\t- **b** [l](x.md)\r\n",
            "no newline",
        ];
        for src in SOURCES.iter().chain(&extra) {
            let d = parse((*src).into());
            for width in [80, 7, 1, 80] {
                raw(&mut c, &d, width);
                assert_eq!(c.raw.last().unwrap().source, *src);
            }
            assert!(c.raw.len() <= RAW_ENTRIES);
        }
    }

    #[test]
    fn raw_misses_on_a_changed_source_of_the_same_length() {
        let mut c = HighlightCache::default();
        raw(&mut c, &parse("# one\n\n*a*\n".into()), 40);
        raw(&mut c, &parse("# two\n\n`a`\n".into()), 40);
        assert_eq!(c.raw.len(), 2);
        raw(&mut c, &parse("# one\n\n*a*\n".into()), 40);
        assert_eq!(c.raw.len(), 2, "still there");
    }

    #[test]
    fn a_raw_hit_uses_the_current_links() {
        let mut c = HighlightCache::default();
        let mut d = parse("see [a](a.md) and `b.rs`\n".into());
        raw(&mut c, &d, 40);
        let mut link = d.links[0].clone();
        link.range = 18..24;
        d.links.push(link);
        raw(&mut c, &d, 40);
        assert_eq!(c.raw.len(), 1);
        let t = Theme::catppuccin_mocha();
        let p = render_raw_cached(&d, 40, &t, Some(&mut c));
        assert!(p.srcmap.segments.iter().any(|s| s.link == Some(1)));
        d.links.clear();
        raw(&mut c, &d, 40);
    }

    #[test]
    fn raw_bytes_are_bounded_and_oversized_sources_are_drawn_but_not_kept() {
        let mut c = cache((0, 0), (2, 2000));
        for i in 0..5 {
            raw(&mut c, &parse(format!("# doc {i}\n\n**b**\n")), 40);
            let sum: usize = c.raw.iter().map(|e| e.bytes).sum();
            assert_eq!(sum, c.raw_bytes);
            assert!(sum <= 2000 && !c.raw.is_empty());
        }
        let kept = c.raw.len();
        raw(&mut c, &parse("*a* `b`\n".repeat(100)), 40);
        raw(&mut c, &parse("x".repeat(2001)), 40);
        assert_eq!(c.raw.len(), kept);
    }

    #[test]
    fn an_unrecordable_line_drops_the_whole_text() {
        let t = Theme::catppuccin_mocha();
        let syntax = syntaxes().find_syntax_plain_text();
        let fits = 2 * line_bytes(1);
        for (budget, kept) in [(Some(fits), true), (Some(fits - 1), false), (None, false)] {
            let mut s = LineStyler::new(None, budget, syntax, &t.syntax);
            assert_eq!(s.line("a\n", Style::new())[0].1, 2);
            assert_eq!(s.line("b\n", Style::new())[0].1, 2);
            assert_eq!(s.finish().is_some(), kept);
        }
    }
}
