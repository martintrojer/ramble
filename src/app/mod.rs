//! Owns state, applies actions, runs the event loop
//! (key | mouse | fs-watch | lsp | resize | tick).
//!
//! Layout: `keys` (key → [`Action`] table and dispatch), `motion` (cursor
//! motions), `follow` (links and history), `page` (loading and layout),
//! `effect` (side effects run outside the TUI), `run` (terminal and loop),
//! `search` (`/ ? n N * #`), `marks` (marks, path/link yank), `visual`
//! (visual mode, the `y` operator), `launch` (launchers), `watch` (live
//! reload), `mouse` (clicks, drag, wheel) over `layout` (hit-testing),
//! `comment` (comment capture and prompt) and `review_glue` (the
//! debrief-review batch, markers, `]r` / `[r`).
//! Later units add a file and register in the tables here and in `keys`.

mod clue;
mod cmdline;
mod codepath;
mod comment;
mod editor_follow;
mod effect;
mod fold;
mod follow;
mod help;
mod hints;
mod keys;
mod launch;
mod layout;
mod lsp_glue;
mod marks;
mod mdroots_glue;
mod motion;
mod mouse;
mod page;
mod pane_nav;
mod picker;
mod raw;
mod review_glue;
mod run;
mod scroll;
mod search;
pub mod sidebar;
pub(crate) mod sidebar_width;
pub mod textbox;
mod visual;
mod watch;

use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Instant;

use crossterm::event::{KeyEvent, MouseEvent};

use crate::config::Config;
use crate::doc::Document;
use crate::nav::History;
use crate::render::{HighlightCache, RenderedPage, Theme};
use crate::theme;

pub use clue::{CLUE_DELAY, ClueRow};
pub use cmdline::CmdAction;
pub use codepath::resolve as resolve_code_path;
pub use comment::{CommentAction, CommentBox, EMPTY_COMMENT, NO_SOURCE_LINE};
pub use editor_follow::FOLLOW_GRACE;
pub use effect::{Clipboard, Effect, osc52};
pub use help::{HelpAction, HelpLine, HelpView, help_list_rows, help_rect};
pub use hints::{HINT_ALPHABET, hint_labels};
pub use keys::{Action, KeyResult};
pub use launch::{
    Exit, LaunchCommand, LaunchVars, VCS_MARKERS, expand, parse_key, system_run, vcs_root,
};
pub use layout::{Hit, Layout, ListArea};
pub use lsp_glue::{SPINNER_AFTER, server_spec, tag as lsp_tag};
pub use mdroots_glue::MdrootsOptions;
pub use mouse::{MULTI_CLICK, WHEEL_ROWS};
pub use pane_nav::{Dir, MUX_WAIT, StillRunning, focus_command};
pub use picker::{PICKER_TAG_BASE, PickerAction, PickerView, filter as picker_filter};
pub use review_glue::{
    FileMarks, MARKER as REVIEW_MARKER, Markers, NO_MORE_REVIEW, NO_REVIEW, REVIEW_POLL, canonical,
};
pub use run::{TermCmd, run, suspend_and_run, term_setup, term_teardown};
pub use search::find_all;
pub use sidebar::Focus;
pub use visual::{VisualAction, VisualKind};
pub use watch::{DEBOUNCE, DELETED_BANNER, FileWatcher, FsEvent, content_hash};

use motion::Cell;

/// What the interactive TUI opens with. Produced by `cli`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartTarget {
    /// Open this markdown file.
    File(PathBuf),
    /// Open the file tree here with nothing loaded.
    Dir(PathBuf),
    /// A document read from stdin (keys then come from /dev/tty).
    Stdin(String),
}

#[derive(Debug, Clone)]
pub struct StartOptions {
    pub target: StartTarget,
    /// Tree root per docs/design.md § cli (argument dir, else VCS root, else $HOME).
    pub tree_root: PathBuf,
    pub config: Config,
    /// Where review batches live; `None` means `debrief_review::cache_dir()`.
    pub review_cache: Option<PathBuf>,
    /// Where the [mdroots](https://github.com/martintrojer/mdroots) backend
    /// keeps its index (pages no `[[lsp.server]]` serves).
    pub mdroots: MdrootsOptions,
}

/// Message shown in the content area when no file is loaded; see
/// [`App::placeholder`] for the key hint after it.
pub const NO_FILE_MESSAGE: &str = "No file loaded. Pick one in the file tree";

/// Cursor position in rendered-row coordinates (display columns).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
}

/// A loaded document and its layout at the current width.
#[derive(Debug, Clone)]
pub struct Page {
    /// `None` for a stdin document.
    pub path: Option<PathBuf>,
    pub doc: Document,
    pub rendered: RenderedPage,
    /// Shown as raw markdown source (`gR`, `:Raw`).
    pub raw: bool,
    /// What is folded (`za` and friends); the config default on every
    /// newly opened page.
    pub folds: crate::render::FoldState,
}

/// Input mode; selects the key table in [`App::keymap`]. Later units add
/// Search / Command / Picker / Hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Normal,
    /// Typing a `/` or `?` pattern.
    Search,
    /// Typing a sidebar filter (`/` in a sidebar pane).
    Filter,
    /// The picker overlay is open.
    Picker,
    /// Typing a `:` command.
    Command,
    /// Typing a hint label after `s`.
    Hint,
    /// The `g?` help overlay is open.
    Help,
    /// Selecting text (`v`, `V`, `C-v`).
    Visual(VisualKind),
    /// `y` typed, waiting for a motion.
    OpPending,
    /// Typing a comment (`cc`, visual `c`).
    Comment,
}

/// Everything the event loop feeds the app. Background threads (fs watch,
/// LSP) send through [`App::sender`].
#[derive(Debug, Clone)]
pub enum AppEvent {
    Key(KeyEvent),
    Resize(u16, u16),
    Tick(Instant),
    /// The watched file changed or disappeared (debounced).
    FsWatch(PathBuf, FsEvent),
    /// An event from a language server (`run` drains the app's own LSP
    /// channel with [`App::pump_lsp`]; this variant injects one directly).
    Lsp(crate::lsp::LspEvent),
    /// A mouse event and when it arrived (double clicks are timed with it).
    Mouse(MouseEvent, Instant),
    /// Text pasted into the terminal (bracketed paste).
    Paste(String),
    /// The editor's cursor (`--follow`): 1-based source line of a file,
    /// and when it arrived.
    Follow(PathBuf, usize, Instant),
}

/// `text` as one prompt line: each line break (`\r\n`, `\n`, `\r`) and
/// tab becomes a space; other control characters are dropped.
fn paste_line(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

/// Runs an editor on a file (at a line, if given) outside the TUI.
type Editor = dyn FnMut(&Path, Option<usize>) -> anyhow::Result<()>;

pub struct App {
    config: Config,
    tree_root: PathBuf,
    theme: Theme,
    size: (u16, u16),
    page: Option<Page>,
    /// Grapheme cells per rendered row of the current page, each computed
    /// on first use ([`App::cells`]); replaced with every layout.
    rows: Vec<OnceCell<Vec<Cell>>>,
    /// Syntax highlighting kept between layouts and pages. Holds styles of
    /// `theme`, which never changes.
    highlight: RefCell<HighlightCache>,
    placeholder: Option<&'static str>,
    cursor: Cursor,
    /// Desired column for vertical motions (`usize::MAX` after `$`).
    want_col: usize,
    scroll: usize,
    status: String,
    /// Bumped by every [`App::set_status`]; tells a message set by this
    /// key from one left by an earlier key.
    status_gen: u64,
    mode: Mode,
    /// Typed count, shared by all modes.
    count: Option<usize>,
    /// Keys of an unfinished multi-key sequence, shared by all modes.
    pending: Vec<KeyEvent>,
    quit: bool,
    history: History,
    /// Text of the current page when it came from stdin (kept for history).
    stdin: Option<Arc<String>>,
    /// Opens an external URL or a viewable file (PDF, image, media) with
    /// `open` / `xdg-open` by default.
    opener: Box<dyn FnMut(&str)>,
    /// Edits any other non-markdown file (`$VISUAL` / `$EDITOR` / `vi` by
    /// default).
    editor: Box<Editor>,
    /// A side effect to run outside the TUI; `run` drains it.
    pending_effect: Option<Effect>,
    /// Feeds [`AppEvent`]s back into the loop; set by `run`.
    sender: Option<Sender<AppEvent>>,
    search: search::Search,
    marks: marks::Marks,
    clipboard: Box<dyn Clipboard>,
    /// Bytes for the terminal (OSC 52) that `run` writes to stdout.
    term_out: Rc<RefCell<Vec<u8>>>,
    /// Runs launcher commands (`launch::system_run` by default).
    runner: Box<launch::Runner>,
    /// Runs the multiplexer's focus move at a pane edge and a follow
    /// launcher's split (`pane_nav::spawn_capped` by default: never
    /// blocks long).
    pane_runner: Box<launch::Runner>,
    pane_focus: Option<pane_nav::PaneFocus>,
    /// Environment lookup for `${editor}` and the multiplexer's
    /// variables (`$TMUX`, `$REX_SESSION`, ...).
    env: Box<launch::EnvLookup>,
    /// Launcher key sequences after the leader, with indices into
    /// `config.launch`.
    leader_bindings: Vec<(Vec<char>, usize)>,
    /// When a launcher last reloaded the page (its own fs event is ignored).
    launch_reloaded_at: Option<Instant>,
    watcher: Option<FileWatcher>,
    /// Hash of the bytes the current file page was built from: the
    /// watcher's baseline.
    loaded_hash: Option<u64>,
    /// Banner over the content, e.g. the file was deleted.
    banner: Option<String>,
    /// Language servers and per-page LSP state.
    lsp: lsp_glue::LspState,
    /// The in-process mdroots backend and its per-page state.
    mdroots: mdroots_glue::MdrootsState,
    /// The clock, advanced by [`App::tick`].
    now: Instant,
    sidebar: sidebar::Sidebar,
    picker: picker::PickerState,
    /// The `:` command being typed.
    cmdline: Option<String>,
    hints: hints::Hints,
    review: review_glue::ReviewState,
    /// The comment being typed.
    comment: Option<comment::Draft>,
    help: help::HelpState,
    /// `R` asked `run` to clear the terminal before the next draw.
    clear_request: bool,
    visual: visual::VisualState,
    clue: clue::ClueState,
    /// Where the last frame drew everything; set by `ui::draw`.
    layout: std::cell::Cell<Layout>,
    mouse: mouse::MouseState,
    /// When each list's scrollbar last moved (it auto-hides).
    scrollbars: crate::ui::scrollbar::Scrollbars,
    /// `--follow`: editor updates are dropped until then (the reader just
    /// used ramble).
    follow_quiet_until: Option<Instant>,
    /// The follow socket while listening (`--follow`, or the first
    /// `follow = true` launcher); dropping it removes the socket.
    #[cfg(unix)]
    follow_listener: Option<debrief_follow::Listener>,
    #[cfg(not(unix))]
    follow_listener: Option<()>,
}

impl App {
    /// Load the start target and lay it out for a terminal of `size`
    /// (cols, rows).
    pub fn new(opts: StartOptions, size: (u16, u16)) -> anyhow::Result<App> {
        let term_out = Rc::new(RefCell::new(Vec::new()));
        let (leader_bindings, key_errors) = launch::bindings(&opts.config.launch);
        let sidebar = sidebar::Sidebar::new(&opts.config.sidebar, &opts.target);
        let lsp = lsp_glue::LspState::new(&opts.config.lsp.server);
        let theme = opts
            .config
            .resolve_theme()
            .map(|r| theme::Theme::new(&r))
            .map_err(|e| anyhow::anyhow!("[theme] {}: {}", e.key, e.msg))?;
        let theme = Theme::new(opts.config.render.math, theme);
        let mut app = App {
            config: opts.config,
            tree_root: opts.tree_root,
            theme,
            size,
            page: None,
            rows: Vec::new(),
            highlight: Default::default(),
            placeholder: None,
            cursor: Cursor::default(),
            want_col: 0,
            scroll: 0,
            status: String::new(),
            status_gen: 0,
            mode: Mode::Normal,
            count: None,
            pending: Vec::new(),
            quit: false,
            history: History::new(),
            stdin: None,
            opener: Box::new(effect::system_open),
            editor: Box::new(effect::system_edit),
            pending_effect: None,
            sender: None,
            search: search::Search::default(),
            marks: marks::Marks::new(),
            clipboard: Box::new(effect::Osc52 {
                out: term_out.clone(),
            }),
            term_out,
            runner: Box::new(launch::system_run),
            pane_runner: Box::new(pane_nav::spawn_capped),
            pane_focus: Some(pane_nav::PaneFocus::default()),
            env: Box::new(|k| std::env::var(k).ok()),
            leader_bindings,
            launch_reloaded_at: None,
            watcher: None,
            loaded_hash: None,
            banner: None,
            lsp,
            mdroots: mdroots_glue::MdrootsState::new(opts.mdroots),
            now: Instant::now(),
            sidebar,
            picker: Default::default(),
            cmdline: None,
            hints: hints::Hints::default(),
            review: review_glue::ReviewState::new(opts.review_cache),
            comment: None,
            help: Default::default(),
            clear_request: false,
            visual: Default::default(),
            clue: Default::default(),
            layout: Default::default(),
            mouse: Default::default(),
            scrollbars: Default::default(),
            follow_quiet_until: None,
            follow_listener: None,
        };
        match opts.target {
            StartTarget::File(path) => app.open_file(&path)?,
            StartTarget::Dir(_) => app.placeholder = Some(NO_FILE_MESSAGE),
            StartTarget::Stdin(text) => app.open_stdin(Arc::new(text), None),
        }
        app.sync_tree();
        app.sidebar_relayout(false);
        app.sidebar_fit();
        app.sidebar_focus_tree();
        let problems: Vec<String> = app
            .config
            .warnings
            .iter()
            .cloned()
            .chain(key_errors)
            .collect();
        if !problems.is_empty() {
            app.set_status(problems.join("; "));
        }
        Ok(app)
    }

    /// Replace the clipboard sink (tests record).
    pub fn with_clipboard(mut self, clipboard: impl Clipboard + 'static) -> Self {
        self.clipboard = Box::new(clipboard);
        self
    }

    /// Replace the launcher runner (tests record argv and cwd).
    pub fn with_runner(
        mut self,
        runner: impl FnMut(&LaunchCommand) -> anyhow::Result<Exit> + 'static,
    ) -> Self {
        self.runner = Box::new(runner);
        self
    }

    /// Replace the runner of the multiplexer hand-off at a pane edge and
    /// of a follow launcher's split (tests record the command).
    pub fn with_pane_runner(
        mut self,
        runner: impl FnMut(&LaunchCommand) -> anyhow::Result<Exit> + 'static,
    ) -> Self {
        self.pane_runner = Box::new(runner);
        self.pane_focus = None;
        self
    }

    /// Replace the environment lookup used for `${editor}` and the
    /// multiplexer's variables.
    pub fn with_env(mut self, env: impl Fn(&str) -> Option<String> + 'static) -> Self {
        self.env = Box::new(env);
        self
    }

    /// Take the bytes queued for the terminal (OSC 52 clipboard writes).
    pub fn take_terminal_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.term_out.borrow_mut())
    }

    /// Replace the side effects: `opener` gets external URLs and viewable
    /// files, `editor` other non-markdown files. Tests pass recording closures.
    pub fn with_effects(
        mut self,
        opener: impl FnMut(&str) + 'static,
        mut editor: impl FnMut(&Path) -> anyhow::Result<()> + 'static,
    ) -> Self {
        self.opener = Box::new(opener);
        self.editor = Box::new(move |path, _line| editor(path));
        self
    }

    /// Replace the editor with one that also gets the line to open at
    /// (code-path links with `:LINE`). Tests pass a recording closure.
    pub fn with_editor(
        mut self,
        editor: impl FnMut(&Path, Option<usize>) -> anyhow::Result<()> + 'static,
    ) -> Self {
        self.editor = Box::new(editor);
        self
    }

    /// Give the app the loop's event sender (for background threads).
    pub fn set_sender(&mut self, tx: Sender<AppEvent>) {
        self.sender = Some(tx);
    }

    /// A sender into the event loop, once `run` has set one.
    pub fn sender(&self) -> Option<Sender<AppEvent>> {
        self.sender.clone()
    }

    /// Process one event from the loop.
    pub fn event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Key(key) => {
                self.follow_touch(Instant::now());
                self.handle_key(key);
            }
            AppEvent::Resize(cols, rows) => {
                self.sidebar_terminal_resized(cols, rows);
            }
            AppEvent::Tick(now) => {
                self.tick(now);
            }
            AppEvent::FsWatch(path, ev) => self.fs_event(&path, ev),
            AppEvent::Lsp(ev) => self.lsp_event(ev),
            AppEvent::Mouse(m, now) => {
                // Hovering on the way to another pane isn't using ramble.
                if m.kind != crossterm::event::MouseEventKind::Moved {
                    self.follow_touch(now);
                }
                self.clearing_stale_status(|a| a.mouse(m, now));
            }
            AppEvent::Paste(text) => {
                self.follow_touch(Instant::now());
                self.paste(&text);
            }
            AppEvent::Follow(path, line, now) => self.follow_event(&path, line, now),
        }
    }

    /// A bracketed paste: typed into the comment box with its newlines,
    /// or into the open prompt (`/` search, `:` command, sidebar filter,
    /// picker) as one line, newlines and tabs as spaces. Anywhere else it
    /// is dropped, never replayed as keys.
    pub fn paste(&mut self, text: &str) {
        if self.mode == Mode::Comment {
            return self.comment_paste(text);
        }
        let text = paste_line(text);
        match self.mode {
            Mode::Search => self.search_insert(&text),
            Mode::Command => {
                if let Some(s) = &mut self.cmdline {
                    s.push_str(&text);
                }
            }
            Mode::Filter => self.filter_insert(&text),
            Mode::Picker => self.picker_insert(&text),
            _ => {}
        }
    }

    /// Called once per loop iteration (at least every 100 ms): advances the
    /// clock used for the slow-request spinner, opens the key clue and
    /// re-reads the review batch once a second. Returns whether either
    /// changed what needs to be drawn.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.now = now;
        let clue_changed = self.clue_tick(now);
        let review_changed = self.review_tick(now);
        clue_changed || review_changed
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// First visible rendered row.
    pub fn scroll(&self) -> usize {
        self.scroll
    }

    /// The settings this run started with.
    pub fn config(&self) -> &crate::config::Config {
        &self.config
    }

    /// The lists' auto-hiding scrollbars.
    pub fn scrollbars(&self) -> &crate::ui::scrollbar::Scrollbars {
        &self.scrollbars
    }

    /// The colours and render options of this run.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn page(&self) -> Option<&Page> {
        self.page.as_ref()
    }

    /// Terminal size (cols, rows).
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Rows available for content (the last row is the status line).
    pub fn viewport_height(&self) -> usize {
        (self.size.1 as usize).saturating_sub(1).max(1)
    }

    /// Centered message for the content area when nothing is loaded, with
    /// the keys to reach a file: `Enter` while the tree has focus, else
    /// the `C-w` key pointing at the sidebar's side first.
    pub fn placeholder(&self) -> Option<String> {
        let msg = self.placeholder?;
        let to_sidebar = match self.sidebar_side() {
            crate::config::SidebarSide::Left => "C-w h",
            crate::config::SidebarSide::Right => "C-w l",
        };
        Some(if self.focus() == Focus::Content {
            format!("{msg} ({to_sidebar}, then Enter).")
        } else {
            format!("{msg} (Enter).")
        })
    }

    /// Index into the page's `doc.links` for the link under the cursor.
    pub fn link_under_cursor(&self) -> Option<usize> {
        let p = self.page.as_ref()?;
        let Cursor { row, col } = self.cursor;
        p.rendered
            .srcmap
            .segments
            .iter()
            .find(|s| s.span.row == row && (s.span.col_start..s.span.col_end).contains(&col))
            .and_then(|s| s.link)
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_gen += 1;
    }

    /// Run `f` (one key or mouse event). A status message left by an
    /// earlier event is cleared when `f` moves the cursor, so the status
    /// line shows the comment on the new line; one `f` sets stays.
    fn clearing_stale_status(&mut self, f: impl FnOnce(&mut App)) {
        let (cursor, gen_) = (self.cursor, self.status_gen);
        f(self);
        if self.cursor != cursor && self.status_gen == gen_ {
            self.status.clear();
        }
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn should_quit(&self) -> bool {
        self.quit
    }

    /// Status-line title: path relative to the tree root, or `[stdin]`.
    pub fn title(&self) -> String {
        match &self.page {
            Some(Page { path: None, .. }) => "[stdin]".into(),
            Some(Page {
                path: Some(path), ..
            }) => path
                .strip_prefix(&self.tree_root)
                .unwrap_or(path)
                .display()
                .to_string(),
            None => "[no file]".into(),
        }
    }

    /// Terminal window / pane title: `ramble — ` + [`App::title`], or
    /// plain `ramble` with no page. Control characters are dropped so a
    /// file name cannot end or inject an escape sequence.
    pub fn title_text(&self) -> String {
        if self.page.is_none() {
            return "ramble".into();
        }
        let name: String = self.title().chars().filter(|c| !c.is_control()).collect();
        format!("ramble — {name}")
    }

    /// Back-history depth: entries behind the current page.
    pub fn history_depth(&self) -> usize {
        self.history.depth()
    }

    /// Forward-history depth: entries ahead of the current page.
    pub fn forward_depth(&self) -> usize {
        self.history.forward_depth()
    }

    /// Position through the page: `All`, `Top`, or `NN%`.
    pub fn position_label(&self) -> String {
        let total = self.total_rows();
        let vh = self.viewport_height();
        if total <= vh {
            "All".into()
        } else if self.scroll == 0 {
            "Top".into()
        } else {
            format!("{}%", ((self.scroll + vh) * 100 / total).min(100))
        }
    }

    fn total_rows(&self) -> usize {
        self.rows.len()
    }

    fn last_row(&self) -> usize {
        self.total_rows().saturating_sub(1)
    }

    fn max_scroll(&self) -> usize {
        (self.total_rows() + self.comment_overscroll()).saturating_sub(self.viewport_height())
    }
}
