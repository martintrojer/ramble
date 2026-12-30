//! Markdown parsing into a [`Document`] with byte ranges for blocks,
//! headings and links. No rendering.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use mdroots::syntax::{self as md, FrontmatterFormat, ParseOptions, markdown_options, slug};
use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, Parser, Tag, TagEnd};

/// Which delimiters a front-matter block used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FmKind {
    /// `---` ... `---`
    #[default]
    Yaml,
    /// `+++` ... `+++`
    Toml,
}

/// A parsed markdown document. `source` is the full input text; every
/// range below is a byte range into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub source: String,
    /// Top-level blocks in document order; nested blocks live in
    /// `children` / `items`.
    pub blocks: Vec<Block>,
    /// Every heading, in order, with its GitHub-style slug.
    pub headings: Vec<Heading>,
    /// Every link (inline, reference, autolink, wikilink), in order.
    pub links: Vec<Link>,
    /// Inline code spans outside any link, in order: candidates for
    /// code-path links. The app keeps those naming an existing file
    /// ([`Document::add_links`]); `doc` itself does no I/O.
    pub code_spans: Vec<CodeSpan>,
    /// Byte range of a leading front-matter block (`---` ... `---` YAML or
    /// `+++` ... `+++` TOML), fences included. It is metadata: no block,
    /// heading or link.
    pub front_matter: Option<Range<usize>>,
    /// The delimiters of `front_matter` (YAML when there is none).
    pub front_matter_kind: FmKind,
    /// The front-matter block at `front_matter`, as [`mdroots::syntax`]
    /// read it: entries, their source lines, the bytes between the fences.
    pub fm: Option<md::Frontmatter>,
    /// The entries of `fm` as written, with their source lines (empty
    /// without front matter).
    pub fm_fields: Vec<md::Field>,
    /// True when the input had invalid UTF-8 that was replaced with U+FFFD.
    pub lossy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// 1..=6
    pub level: u8,
    /// Plain text of the heading (inline markup stripped).
    pub text: String,
    /// GitHub slug: lowercase, spaces to `-`, punctuation except `-`/`_`
    /// removed; duplicates get `-1`, `-2`, ... in document order.
    pub slug: String,
    /// Byte range of the whole heading construct.
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkKind {
    /// `[text](dest)`, `[text][ref]`, `<https://...>`, `<mailto:...>`.
    /// Bare URLs are plain text.
    Markdown,
    /// `[[target]]` or `[[target|label]]`.
    Wiki,
    /// An inline code span naming an existing file (added by the app, not
    /// by [`parse`]). Language-server results never apply to these.
    CodePath,
}

/// An inline code span outside any link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeSpan {
    /// Full span, including the backticks.
    pub range: Range<usize>,
    /// The code text (what the renderer draws).
    pub text_range: Range<usize>,
    /// The code text as CommonMark reads it.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub kind: LinkKind,
    /// Destination as written: a URL, a relative path, `path#anchor`,
    /// `#anchor`, or a wikilink target.
    pub dest: String,
    /// Full source span, including brackets and `(dest)`.
    pub range: Range<usize>,
    /// Source span of the visible text only (what the renderer draws).
    /// For a wikilink without a label this is the target text. When the
    /// text crosses lines inside a container it spans the `> ` / indent
    /// prefixes too; the drawn, prefix-free pieces come from [`inlines`].
    pub text_range: Range<usize>,
    /// [`LinkKind::CodePath`] only: the existing file the text names.
    pub resolved: Option<PathBuf>,
    /// [`LinkKind::CodePath`] only: the `:LINE` suffix, if any.
    pub line: Option<usize>,
}

/// Block-level structure. Inline content is kept as a source range and
/// re-walked by the renderer with [`inlines`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        range: Range<usize>,
        inline: Range<usize>,
    },
    Paragraph {
        range: Range<usize>,
        inline: Range<usize>,
    },
    /// `lang` is the fence info string's first token, cut at the first `,`
    /// or whitespace, with surrounding `{`/`}` and a leading `.` stripped,
    /// lowercased (`rust,ignore` -> `rust`, `{.python}` -> `python`). None
    /// for indented blocks and empty info strings. `lines` are the code's
    /// text pieces with container prefixes (`> `, list indentation) already
    /// skipped; `code` spans the first to the last piece.
    CodeBlock {
        lang: Option<String>,
        range: Range<usize>,
        code: Range<usize>,
        lines: Vec<CodePiece>,
    },
    BlockQuote {
        range: Range<usize>,
        alert: Option<AlertKind>,
        children: Vec<Block>,
    },
    List {
        range: Range<usize>,
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Table {
        range: Range<usize>,
        alignments: Vec<Alignment>,
        header: Vec<Range<usize>>,
        rows: Vec<Vec<Range<usize>>>,
    },
    Rule {
        range: Range<usize>,
    },
    /// Raw HTML block, shown as literal text.
    Html {
        range: Range<usize>,
    },
    /// `[^label]: ...` definition.
    FootnoteDefinition {
        label: String,
        range: Range<usize>,
        children: Vec<Block>,
    },
}

/// One text piece of a code block: `pad` spaces with no source bytes, then
/// the source bytes `range`. The pad is the code-owned rest of a tab that a
/// container prefix or the code indent only partly consumed (`>\tx` in a
/// fence keeps two of the tab's columns); the tab is the byte before
/// `range`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodePiece {
    pub pad: usize,
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub range: Range<usize>,
    /// `Some(checked)` for a task-list item.
    pub task: Option<bool>,
    pub children: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

/// One inline segment inside a block's inline range, as the renderer sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Text drawn as-is. `range` is the source bytes of exactly that text.
    Text {
        range: Range<usize>,
        style: InlineStyle,
    },
    /// Inline code; `range` covers the code text without backticks.
    /// `link` indexes `Document::links` when the code is link text (inside
    /// a link, or a code-path link).
    Code {
        range: Range<usize>,
        link: Option<usize>,
    },
    /// Soft line break (reflowed to a space).
    SoftBreak,
    /// Hard line break.
    HardBreak,
    /// Footnote reference `[^label]`; `range` is the label text.
    FootnoteRef { label: String, range: Range<usize> },
    /// Math: `$…$` (`display: false`) or `$$…$$` (`display: true`).
    Math {
        /// The LaTeX as CommonMark reads it: no delimiters, no container
        /// prefixes. Convert this, never a slice of the source.
        tex: String,
        display: bool,
        /// Where converted output maps: the LaTeX without delimiters or
        /// container prefixes. For math over several lines this is the
        /// first non-blank line (prefix-free), so it never covers `> `.
        range: Range<usize>,
        /// The whole construct, delimiters included, one range per source
        /// line with container prefixes skipped (shown when math is off).
        raw: Vec<Range<usize>>,
        /// Index into `Document::links` when the math is link text.
        link: Option<usize>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InlineStyle {
    pub strong: bool,
    pub emphasis: bool,
    pub strikethrough: bool,
    /// Index into `Document::links` when this text is a link's visible text.
    pub link: Option<usize>,
}

/// Parse markdown. Never fails: invalid UTF-8 is handled by the caller
/// via [`from_bytes`]. A leading byte order mark is dropped (it would hide
/// front matter from the parser); `source` and every range exclude it.
pub fn parse(mut source: String) -> Document {
    if source.starts_with('\u{feff}') {
        source.drain(..'\u{feff}'.len_utf8());
    }
    let mut opts = ParseOptions::default();
    // An unfenced header (Logseq `key:: v`, MultiMarkdown, JSON) is prose
    // to ramble; only `---` / `+++` blocks are front matter.
    opts.unfenced_frontmatter = false;
    let md_doc = md::parse_with(&source, &opts);
    let fm = md_doc
        .frontmatter()
        .filter(|f| matches!(f.format, FrontmatterFormat::Yaml | FrontmatterFormat::Toml))
        .cloned();
    let fm_fields = if fm.is_some() {
        md_doc.frontmatter_fields().to_vec()
    } else {
        Vec::new()
    };
    // pulldown-cmark emits no metadata block for a blank one.
    let blank = fm
        .as_ref()
        .filter(|f| source[f.inner()].trim().is_empty())
        .map(|f| f.range.clone());
    let masked = mask(&source, blank);
    let events = events(&masked);
    let mut i = 0;
    let blocks = parse_blocks(&source, &events, &mut i);
    let (headings, links) = semantic(&md_doc);
    let code_spans = collect_code_spans(&source, &events);
    let front_matter = fm.as_ref().map(|f| f.range.clone());
    let front_matter_kind = match fm.as_ref().map(|f| f.format) {
        Some(FrontmatterFormat::Toml) => FmKind::Toml,
        _ => FmKind::Yaml,
    };
    Document {
        source,
        blocks,
        headings,
        links,
        code_spans,
        front_matter,
        front_matter_kind,
        fm,
        fm_fields,
        lossy: false,
    }
}

/// `src` with the non-blank bytes of `range` (an empty front-matter
/// block, ASCII only) replaced by spaces, offsets kept: pulldown-cmark
/// emits no metadata block for one, so without this the body would start
/// with rules or `+++`.
fn mask(src: &str, range: Option<Range<usize>>) -> Cow<'_, str> {
    let Some(r) = range else {
        return Cow::Borrowed(src);
    };
    let mut m = src.as_bytes().to_vec();
    m[r].iter_mut()
        .filter(|b| !b.is_ascii_whitespace())
        .for_each(|b| *b = b' ');
    Cow::Owned(String::from_utf8(m).expect("ASCII replaced by ASCII"))
}

/// Identity of a foldable heading across reloads: `(level, slug,
/// occurrence)`, counting earlier top-level headings with the same
/// `(level, slug)`.
pub type FoldKey = (u8, String, usize);

impl Block {
    /// Byte range of the whole block.
    pub fn range(&self) -> Range<usize> {
        match self {
            Block::Heading { range, .. }
            | Block::Paragraph { range, .. }
            | Block::CodeBlock { range, .. }
            | Block::BlockQuote { range, .. }
            | Block::List { range, .. }
            | Block::Table { range, .. }
            | Block::Rule { range }
            | Block::Html { range }
            | Block::FootnoteDefinition { range, .. } => range.clone(),
        }
    }
}

impl Document {
    /// End (exclusive block index) of the section of the top-level heading
    /// at `block_idx`: the next top-level heading of the same or a higher
    /// rank, or `blocks.len()`. A non-heading (or out of range) gives
    /// `block_idx.saturating_add(1)`.
    pub fn section_end(&self, block_idx: usize) -> usize {
        let Some(Block::Heading { level, .. }) = self.blocks.get(block_idx) else {
            return block_idx.saturating_add(1);
        };
        (block_idx + 1..self.blocks.len())
            .find(|&j| matches!(&self.blocks[j], Block::Heading { level: l, .. } if l <= level))
            .unwrap_or(self.blocks.len())
    }

    /// Source bytes hidden when the heading at `block_idx` is folded, from
    /// the heading's end to the start of the line of the next section.
    /// `None` for a non-heading or a heading with an empty body.
    pub fn section_body_range(&self, block_idx: usize) -> Option<Range<usize>> {
        let Some(Block::Heading { range, .. }) = self.blocks.get(block_idx) else {
            return None;
        };
        let end = self.section_end(block_idx);
        if block_idx + 1 == end {
            return None;
        }
        let body_end = match self.blocks.get(end) {
            Some(b) => {
                let at = b.range().start;
                self.source[..at].rfind('\n').map_or(0, |i| i + 1)
            }
            None => self.source.len(),
        };
        Some(range.end..body_end.max(range.end))
    }

    /// Lines a folded heading hides: the source lines spanned by its body
    /// blocks, trailing newlines excluded; 0 for an empty body.
    pub fn section_hidden_lines(&self, block_idx: usize) -> usize {
        if !matches!(self.blocks.get(block_idx), Some(Block::Heading { .. })) {
            return 0;
        }
        let end = self.section_end(block_idx);
        if block_idx + 1 == end {
            return 0;
        }
        let from = self.blocks[block_idx + 1].range().start;
        let to = self.blocks[end - 1].range().end;
        let text = self.source[from..to.max(from)].trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            0
        } else {
            text.matches('\n').count() + 1
        }
    }

    /// The innermost foldable top-level heading whose section holds block
    /// `block_idx`.
    pub fn enclosing_heading(&self, block_idx: usize) -> Option<usize> {
        (0..block_idx.min(self.blocks.len())).rev().find(|&i| {
            matches!(self.blocks[i], Block::Heading { .. }) && self.section_end(i) > block_idx
        })
    }

    /// All top-level headings' `(block_idx, FoldKey)` in a single O(N) pass.
    pub fn top_level_fold_keys(&self) -> Vec<(usize, FoldKey)> {
        let slugs: HashMap<(usize, usize, u8), &str> = self
            .headings
            .iter()
            .map(|h| ((h.range.start, h.range.end, h.level), h.slug.as_str()))
            .collect();
        let mut counts: HashMap<(u8, &str), usize> = HashMap::new();
        let mut out = Vec::new();
        for (i, b) in self.blocks.iter().enumerate() {
            if let Block::Heading { level, range, .. } = b
                && let Some(&slug) = slugs.get(&(range.start, range.end, *level))
            {
                let occ = counts.entry((*level, slug)).or_insert(0);
                out.push((i, (*level, slug.to_string(), *occ)));
                *occ += 1;
            }
        }
        out
    }

    /// The [`FoldKey`] of the top-level heading at `block_idx`.
    pub fn fold_key(&self, block_idx: usize) -> Option<FoldKey> {
        let Some(Block::Heading { level, range, .. }) = self.blocks.get(block_idx) else {
            return None;
        };
        let slug = &self
            .headings
            .iter()
            .find(|h| h.range == *range && h.level == *level)?
            .slug;
        let occurrence = self.blocks[..block_idx]
            .iter()
            .filter(|b| match b {
                Block::Heading {
                    level: l, range: r, ..
                } => {
                    *l == *level
                        && self
                            .headings
                            .iter()
                            .any(|h| h.range == *r && h.level == *l && h.slug == *slug)
                }
                _ => false,
            })
            .count();
        Some((*level, slug.clone(), occurrence))
    }

    /// Merge `extra` into `links`, keeping them sorted by source position.
    /// Link indices shift; call before rendering. [`inlines`] finds a
    /// link by its range, so nothing else needs rebuilding.
    pub fn add_links(&mut self, extra: Vec<Link>) {
        self.links.extend(extra);
        self.links.sort_by_key(|l| l.range.start);
    }
}

/// Decode bytes (lossy UTF-8) and parse. Returns `None` when the first
/// 8 KiB contain a NUL byte (treated as binary).
pub fn from_bytes(bytes: &[u8]) -> Option<Document> {
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    let (text, lossy) = match String::from_utf8_lossy(bytes) {
        Cow::Borrowed(s) => (s.to_owned(), false),
        Cow::Owned(s) => (s, true),
    };
    let mut doc = parse(text);
    doc.lossy = lossy;
    Some(doc)
}

/// Walk the inline content of `inline` (a block's inline range) into
/// segments in source order.
pub fn inlines(doc: &Document, inline: Range<usize>) -> Vec<Inline> {
    inline_walker(doc)(inline)
}

/// Reuse the cached events after the first non-empty range in a layout.
/// Borrowing the document keeps those byte ranges valid for the whole layout.
pub(crate) fn inline_walker(doc: &Document) -> impl Fn(Range<usize>) -> Vec<Inline> + '_ {
    let events = OnceCell::new();
    move |inline| {
        if inline.is_empty() {
            return Vec::new();
        }
        let events = events.get_or_init(|| cached_inline_events(&doc.source));
        walk_inlines(doc, inline, events)
    }
}

fn walk_inlines(doc: &Document, inline: Range<usize>, events: &[InlineEvent]) -> Vec<Inline> {
    let mut out = Vec::new();
    let (mut strong, mut emphasis, mut strike) = (0u32, 0u32, 0u32);
    let mut link_stack: Vec<Option<usize>> = Vec::new();
    // Every event starting inside `inline` sits at or after this index
    // (`max_start` is a prefix maximum, so it is sorted).
    let first = events.partition_point(|e| e.max_start < inline.start);
    for e in &events[first..] {
        let range = e.range.clone();
        if !matches!(e.ev, Ev::End(_)) && range.start >= inline.end {
            break;
        }
        if range.start < inline.start || range.end > inline.end {
            continue;
        }
        let style = InlineStyle {
            strong: strong > 0,
            emphasis: emphasis > 0,
            strikethrough: strike > 0,
            link: link_stack.last().copied().flatten(),
        };
        match &e.ev {
            Ev::Start(Mark::Strong) => strong += 1,
            Ev::End(Mark::Strong) => strong = strong.saturating_sub(1),
            Ev::Start(Mark::Emphasis) => emphasis += 1,
            Ev::End(Mark::Emphasis) => emphasis = emphasis.saturating_sub(1),
            Ev::Start(Mark::Strike) => strike += 1,
            Ev::End(Mark::Strike) => strike = strike.saturating_sub(1),
            Ev::Start(Mark::Link) => link_stack.push(link_index(doc, &range)),
            Ev::End(Mark::Link) => {
                link_stack.pop();
            }
            Ev::Text => push_lines(&mut out, &doc.source, range, |range| Inline::Text {
                range,
                style,
            }),
            Ev::Code => {
                let link = style.link.or_else(|| link_index(doc, &range));
                push_lines(
                    &mut out,
                    &doc.source,
                    code_content(&doc.source, range),
                    |range| Inline::Code { range, link },
                )
            }
            Ev::SoftBreak => out.push(Inline::SoftBreak),
            Ev::HardBreak => out.push(Inline::HardBreak),
            Ev::Math { tex, display } => out.push(math_inline(
                &doc.source,
                range,
                tex.clone(),
                *display,
                style.link,
            )),
            Ev::FootnoteRef(label) => out.push(Inline::FootnoteRef {
                label: label.clone(),
                range: range.start + 2..range.end - 1,
            }),
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Strong,
    Emphasis,
    Strike,
    Link,
}

/// Owned, inline-only view of a pulldown-cmark event.
#[derive(Debug, Clone)]
enum Ev {
    Start(Mark),
    End(Mark),
    Text,
    Code,
    SoftBreak,
    HardBreak,
    FootnoteRef(String),
    Math { tex: String, display: bool },
}

#[derive(Debug, Clone)]
struct InlineEvent {
    ev: Ev,
    range: Range<usize>,
    /// Maximum `range.start` over this and all earlier events.
    max_start: usize,
}

thread_local! {
    /// Inline events of the last source seen on this thread. Parse the whole
    /// source so reference links and container prefixes resolve correctly.
    static INLINE_CACHE: RefCell<Option<(String, Rc<Vec<InlineEvent>>)>> =
        const { RefCell::new(None) };
}

fn cached_inline_events(src: &str) -> Rc<Vec<InlineEvent>> {
    INLINE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((cached_src, events)) = &*cache
            && cached_src == src
        {
            return Rc::clone(events);
        }
        let events = Rc::new(inline_events(src));
        *cache = Some((src.to_owned(), Rc::clone(&events)));
        events
    })
}

fn inline_events(src: &str) -> Vec<InlineEvent> {
    let mut max_start = 0;
    Parser::new_ext(src, markdown_options())
        .into_offset_iter()
        .filter_map(|(event, range)| {
            let ev = match event {
                Event::Start(Tag::Strong) => Ev::Start(Mark::Strong),
                Event::End(TagEnd::Strong) => Ev::End(Mark::Strong),
                Event::Start(Tag::Emphasis) => Ev::Start(Mark::Emphasis),
                Event::End(TagEnd::Emphasis) => Ev::End(Mark::Emphasis),
                Event::Start(Tag::Strikethrough) => Ev::Start(Mark::Strike),
                Event::End(TagEnd::Strikethrough) => Ev::End(Mark::Strike),
                Event::Start(Tag::Link { .. }) => Ev::Start(Mark::Link),
                Event::End(TagEnd::Link) => Ev::End(Mark::Link),
                // Inline HTML is shown literally.
                Event::Text(_) | Event::InlineHtml(_) => Ev::Text,
                Event::InlineMath(tex) => Ev::Math {
                    tex: tex.to_string(),
                    display: false,
                },
                Event::DisplayMath(tex) => Ev::Math {
                    tex: tex.to_string(),
                    display: true,
                },
                Event::Code(_) => Ev::Code,
                Event::SoftBreak => Ev::SoftBreak,
                Event::HardBreak => Ev::HardBreak,
                Event::FootnoteReference(label) => Ev::FootnoteRef(label.to_string()),
                _ => return None,
            };
            max_start = max_start.max(range.start);
            Some(InlineEvent {
                ev,
                range,
                max_start,
            })
        })
        .collect()
}

type Events<'a> = [(Event<'a>, Range<usize>)];

fn events(src: &str) -> Vec<(Event<'_>, Range<usize>)> {
    Parser::new_ext(src, markdown_options())
        .into_offset_iter()
        .collect()
}

fn link_index(doc: &Document, range: &Range<usize>) -> Option<usize> {
    let from = doc.links.partition_point(|l| l.range.start < range.start);
    doc.links[from..]
        .iter()
        .take_while(|l| l.range.start == range.start)
        .position(|l| l.range == *range)
        .map(|p| from + p)
}

/// Push `range` as one segment per source line, joined by soft breaks.
/// Continuation lines skip their container prefix (`> ` of block quotes,
/// list-item indentation), so no segment ever covers prefix bytes. A
/// paragraph continuation line cannot start with `>` (that would open a
/// block quote), so skipping leading whitespace and `>` is exact except
/// for a lazy line indented 4+ spaces whose text starts with `>`.
fn push_lines(
    out: &mut Vec<Inline>,
    src: &str,
    range: Range<usize>,
    make: impl Fn(Range<usize>) -> Inline,
) {
    let mut start = range.start;
    let mut first = true;
    loop {
        if !first {
            out.push(Inline::SoftBreak);
            let rest = &src[start..range.end];
            start += rest.len() - rest.trim_start_matches([' ', '\t', '>']).len();
        }
        first = false;
        let nl = src[start..range.end].find('\n').map(|n| start + n);
        let mut end = nl.unwrap_or(range.end);
        if src[start..end].ends_with('\r') {
            end -= 1;
        }
        if start < end || (nl.is_none() && start == range.start) {
            out.push(make(start..end));
        }
        match nl {
            Some(nl) => start = nl + 1,
            None => break,
        }
    }
}

/// The language of a fence info string; see [`Block::CodeBlock`].
fn fence_lang(info: &str) -> Option<String> {
    let first = info.trim_start().trim_start_matches('{').trim_start();
    let end = first
        .find(|c: char| c == ',' || c == '}' || c.is_whitespace())
        .unwrap_or(first.len());
    let lang = first[..end].trim_start_matches('.');
    (!lang.is_empty()).then(|| lang.to_lowercase())
}

/// An [`Inline::Math`] for the math event at `range` (delimiters included).
fn math_inline(
    src: &str,
    range: Range<usize>,
    tex: String,
    display: bool,
    link: Option<usize>,
) -> Inline {
    let pieces = |r: Range<usize>| {
        let mut out = Vec::new();
        push_lines(&mut out, src, r, |range| Inline::Text {
            range,
            style: InlineStyle::default(),
        });
        out.into_iter()
            .filter_map(|i| match i {
                Inline::Text { range, .. } => Some(range),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // A math event spans both delimiters.
    let delim = if display { 2 } else { 1 };
    let start = (range.start + delim).min(range.end);
    let inner = start..range.end.saturating_sub(delim).max(start);
    let first = pieces(inner.clone())
        .into_iter()
        .find_map(|r| {
            let s = &src[r.clone()];
            let t = s.trim_start();
            let start = r.start + s.len() - t.len();
            let end = start + t.trim_end().len();
            (start < end).then_some(start..end)
        })
        .unwrap_or(inner.start..inner.start);
    Inline::Math {
        tex,
        display,
        range: first,
        raw: pieces(range),
        link,
    }
}

/// Inline code span without the backtick fences and the single padding
/// space CommonMark strips.
fn code_content(src: &str, range: Range<usize>) -> Range<usize> {
    let s = &src[range.clone()];
    let ticks = s.len() - s.trim_start_matches('`').len();
    let (mut start, mut end) = (range.start + ticks, range.end - ticks);
    if start > end {
        return range.start..range.start;
    }
    let inner = &src[start..end];
    let pad = |c: char| c == ' ' || c == '\n';
    if inner.len() >= 2 && inner.starts_with(pad) && inner.ends_with(pad) && !inner.chars().all(pad)
    {
        start += 1;
        end -= 1;
    }
    start..end
}

fn is_inline_event(event: &Event<'_>) -> bool {
    match event {
        Event::Start(tag) => matches!(
            tag,
            Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Superscript
                | Tag::Subscript
                | Tag::Link { .. }
                | Tag::Image { .. }
        ),
        Event::End(tag) => matches!(
            tag,
            TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Superscript
                | TagEnd::Subscript
                | TagEnd::Link
                | TagEnd::Image
        ),
        Event::Text(_)
        | Event::Code(_)
        | Event::InlineMath(_)
        | Event::DisplayMath(_)
        | Event::InlineHtml(_)
        | Event::FootnoteReference(_)
        | Event::SoftBreak
        | Event::HardBreak => true,
        Event::Html(_) | Event::Rule | Event::TaskListMarker(_) => false,
    }
}

/// Consume inline events from `i` and return their source span. Stops at
/// the first block-level event (or an `End` of an enclosing block).
fn inline_run(events: &Events<'_>, i: &mut usize, at: usize) -> Range<usize> {
    let mut span: Option<Range<usize>> = None;
    while let Some((event, range)) = events.get(*i) {
        if matches!(event, Event::TaskListMarker(_)) {
            // Read by the enclosing item (`task_marker`); not text.
            *i += 1;
            continue;
        }
        if !is_inline_event(event) {
            break;
        }
        span = Some(match span {
            None => range.clone(),
            Some(s) => s.start.min(range.start)..s.end.max(range.end),
        });
        *i += 1;
    }
    span.unwrap_or(at..at)
}

/// Skip to just past the `End` matching the `Start` at `events[*i - 1]`.
fn skip_to_end(events: &Events<'_>, i: &mut usize) {
    let mut depth = 1usize;
    while let Some((event, _)) = events.get(*i) {
        *i += 1;
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            }
            _ => {}
        }
    }
}

/// Parse sibling blocks until the `End` of the enclosing container
/// (consumed) or the end of input.
fn parse_blocks(src: &str, events: &Events<'_>, i: &mut usize) -> Vec<Block> {
    let mut blocks = Vec::new();
    while let Some((event, range)) = events.get(*i) {
        let range = range.clone();
        if is_inline_event(event) {
            // Tight list items carry inline content without a Paragraph.
            let inline = inline_run(events, i, range.start);
            blocks.push(Block::Paragraph {
                range: inline.clone(),
                inline,
            });
            continue;
        }
        *i += 1;
        let tag = match event {
            Event::End(_) => return blocks,
            Event::Rule => {
                blocks.push(Block::Rule { range });
                continue;
            }
            Event::Html(_) => {
                blocks.push(Block::Html { range });
                continue;
            }
            Event::Start(tag) => tag,
            _ => continue, // TaskListMarker: read by the enclosing item.
        };
        match tag {
            Tag::Paragraph => {
                let inline = inline_run(events, i, range.start);
                skip_to_end(events, i);
                blocks.push(Block::Paragraph { range, inline });
            }
            Tag::Heading { level, .. } => {
                let inline = inline_run(events, i, range.start);
                skip_to_end(events, i);
                blocks.push(Block::Heading {
                    level: *level as u8,
                    range,
                    inline,
                });
            }
            Tag::CodeBlock(kind) => {
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => fence_lang(info),
                    CodeBlockKind::Indented => None,
                };
                let mut code: Option<Range<usize>> = None;
                let mut lines = Vec::new();
                let mut pad = 0;
                while let Some((Event::Text(t), r)) = events.get(*i) {
                    *i += 1;
                    code = Some(match code {
                        None => r.clone(),
                        Some(c) => c.start..r.end,
                    });
                    // Synthesized spaces: the parser's text, not the source's.
                    if r.is_empty() {
                        pad += t.len();
                        continue;
                    }
                    lines.push(CodePiece {
                        pad: std::mem::take(&mut pad),
                        range: r.clone(),
                    });
                }
                skip_to_end(events, i);
                let code = code.unwrap_or_else(|| {
                    let at = match kind {
                        CodeBlockKind::Fenced(_) => src[range.clone()]
                            .find('\n')
                            .map_or(range.end, |n| range.start + n + 1),
                        CodeBlockKind::Indented => range.start,
                    };
                    at..at
                });
                blocks.push(Block::CodeBlock {
                    lang,
                    range,
                    code,
                    lines,
                });
            }
            Tag::BlockQuote(kind) => {
                let alert = kind.map(|k| match k {
                    BlockQuoteKind::Note => AlertKind::Note,
                    BlockQuoteKind::Tip => AlertKind::Tip,
                    BlockQuoteKind::Important => AlertKind::Important,
                    BlockQuoteKind::Warning => AlertKind::Warning,
                    BlockQuoteKind::Caution => AlertKind::Caution,
                });
                let children = parse_blocks(src, events, i);
                blocks.push(Block::BlockQuote {
                    range,
                    alert,
                    children,
                });
            }
            Tag::List(start) => {
                let start = *start;
                let mut items = Vec::new();
                while let Some((event, item_range)) = events.get(*i) {
                    *i += 1;
                    match event {
                        Event::Start(Tag::Item) => {
                            let task = task_marker(events, *i);
                            let children = parse_blocks(src, events, i);
                            items.push(ListItem {
                                range: item_range.clone(),
                                task,
                                children,
                            });
                        }
                        Event::End(_) => break,
                        _ => {}
                    }
                }
                blocks.push(Block::List {
                    range,
                    start,
                    items,
                });
            }
            Tag::Table(aligns) => {
                let alignments = aligns
                    .iter()
                    .map(|a| match a {
                        pulldown_cmark::Alignment::None => Alignment::None,
                        pulldown_cmark::Alignment::Left => Alignment::Left,
                        pulldown_cmark::Alignment::Center => Alignment::Center,
                        pulldown_cmark::Alignment::Right => Alignment::Right,
                    })
                    .collect();
                let mut header = Vec::new();
                let mut rows: Vec<Vec<Range<usize>>> = Vec::new();
                let mut in_head = false;
                while let Some((event, r)) = events.get(*i) {
                    *i += 1;
                    match event {
                        Event::Start(Tag::TableHead) => in_head = true,
                        Event::End(TagEnd::TableHead) => in_head = false,
                        Event::Start(Tag::TableRow) => rows.push(Vec::new()),
                        Event::Start(Tag::TableCell) => {
                            if in_head {
                                header.push(r.clone());
                            } else if let Some(row) = rows.last_mut() {
                                row.push(r.clone());
                            }
                            skip_to_end(events, i);
                        }
                        Event::End(TagEnd::Table) => break,
                        _ => {}
                    }
                }
                blocks.push(Block::Table {
                    range,
                    alignments,
                    header,
                    rows,
                });
            }
            Tag::HtmlBlock => {
                skip_to_end(events, i);
                blocks.push(Block::Html { range });
            }
            Tag::FootnoteDefinition(label) => {
                let label = label.to_string();
                let children = parse_blocks(src, events, i);
                blocks.push(Block::FootnoteDefinition {
                    label,
                    range,
                    children,
                });
            }
            // Front matter (metadata, recorded in `Document::front_matter`),
            // not enabled (definition lists) or unexpected: keep the walk
            // balanced.
            _ => skip_to_end(events, i),
        }
    }
    blocks
}

/// Task marker of the item whose children start at `i`: directly inside a
/// tight item, or as the first event of a loose item's first paragraph.
fn task_marker(events: &Events<'_>, i: usize) -> Option<bool> {
    let at = |k: usize| match events.get(k) {
        Some((Event::TaskListMarker(checked), _)) => Some(*checked),
        _ => None,
    };
    at(i).or_else(|| match events.get(i) {
        Some((Event::Start(Tag::Paragraph), _)) => at(i + 1),
        _ => None,
    })
}

fn collect_code_spans(src: &str, events: &Events<'_>) -> Vec<CodeSpan> {
    let mut spans = Vec::new();
    // Open links and images: code inside them is not a candidate.
    let mut depth = 0usize;
    for (event, range) in events {
        match event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => depth += 1,
            Event::End(TagEnd::Link | TagEnd::Image) => depth = depth.saturating_sub(1),
            Event::Code(text) if depth == 0 => spans.push(CodeSpan {
                range: range.clone(),
                text_range: code_content(src, range.clone()),
                text: text.to_string(),
            }),
            _ => {}
        }
    }
    spans
}

/// Headings and links of `doc` (the [`mdroots::syntax`] parse of the
/// source) in ramble's shapes. It uses [`markdown_options`] like the
/// layout parse, so every range lines up with it.
fn semantic(doc: &md::Document) -> (Vec<Heading>, Vec<Link>) {
    let has_ids = doc.headings().any(|h| h.id().is_some());
    let mut used = HashSet::new();
    let mut next_suffix: HashMap<String, usize> = HashMap::new();
    let headings = doc
        .headings()
        .map(|h| Heading {
            level: h.level,
            text: h.text.to_string(),
            slug: if !has_ids {
                h.slug.to_string()
            } else if let Some(id) = h.id() {
                // Explicit IDs claim the slug verbatim, even on collision.
                used.insert(id.to_string());
                id.to_string()
            } else {
                let base = slug::github(&h.text);
                if used.insert(base.clone()) {
                    base
                } else {
                    // Used slugs are never removed, so earlier suffixes
                    // for this base are still taken.
                    let suffix = next_suffix.entry(base.clone()).or_insert(1);
                    loop {
                        let candidate = format!("{base}-{suffix}");
                        *suffix += 1;
                        if used.insert(candidate.clone()) {
                            break candidate;
                        }
                    }
                }
            },
            range: h.range.clone(),
        })
        .collect();

    // mdroots reports a reference definition `[r]: dest` as a link too.
    let defs: HashSet<Range<usize>> = doc.link_defs().map(|d| d.range.clone()).collect();
    let links = doc
        .links()
        .filter(|l| matches!(l.context, md::Context::Prose | md::Context::Heading))
        .filter(|l| !defs.contains(&l.range))
        .filter_map(|l| {
            let kind = match l.kind {
                md::LinkKind::Markdown | md::LinkKind::Autolink | md::LinkKind::Reference => {
                    LinkKind::Markdown
                }
                // `[[t][d]]` is a wikilink to pulldown; mdroots splits it.
                md::LinkKind::Wiki | md::LinkKind::Org => LinkKind::Wiki,
                _ => return None,
            };
            Some(Link {
                kind,
                dest: l.target().raw().to_string(),
                range: l.range.clone(),
                text_range: l.text_range.clone(),
                resolved: None,
                line: None,
            })
        })
        .collect();
    (headings, links)
}
