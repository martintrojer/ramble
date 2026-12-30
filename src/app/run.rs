//! The terminal and the event loop.

use std::collections::HashSet;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, MouseEventKind,
};
use ratatui::DefaultTerminal;

use super::{App, AppEvent, Focus, Hit, Mode, StartOptions};
use crate::ui;

/// How long one loop iteration waits for terminal input.
const POLL: Duration = Duration::from_millis(100);
const HEARTBEAT: Duration = Duration::from_secs(1);
const BATCH_LIMIT: usize = 32;
const BATCH_TIME: Duration = Duration::from_millis(16);

/// Run the TUI until the user quits; `line` (`--line`) puts the cursor on
/// that source line of the opened file, and `follow` (`--follow`) listens
/// for the editor's cursor.
pub fn run(opts: StartOptions, line: Option<usize>, follow: bool) -> anyhow::Result<()> {
    let size = crossterm::terminal::size().context("reading terminal size")?;
    let mouse = opts.config.mouse.enabled;
    let mut app = App::new(opts, size)?;
    if let Some(line) = line {
        app.goto_source_line(line);
    }
    push_title();
    // Installs a panic hook that restores the terminal before unwinding.
    let mut terminal = ratatui::try_init().context("initialising terminal")?;
    term_cmds(&term_setup(mouse))?;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = term_cmds(&term_teardown(mouse));
        pop_title();
        hook(info);
    }));
    let result = event_loop(&mut terminal, &mut app, mouse, follow);
    let _ = term_cmds(&term_teardown(mouse));
    ratatui::restore();
    pop_title();
    result
}

/// A terminal mode change made around the TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermCmd {
    EnableMouse,
    DisableMouse,
    /// Bracketed paste: a paste arrives as one [`Event::Paste`], not as
    /// keys (a pasted newline would be Enter).
    EnablePaste,
    DisablePaste,
}

/// What entering the TUI (or coming back from a launched program) sends:
/// bracketed paste, and mouse capture when `mouse` (`[mouse] enabled`).
pub fn term_setup(mouse: bool) -> Vec<TermCmd> {
    let mut cmds = vec![TermCmd::EnablePaste];
    if mouse {
        cmds.push(TermCmd::EnableMouse);
    }
    cmds
}

/// What leaving the TUI (exit, panic, launching a program) sends.
pub fn term_teardown(mouse: bool) -> Vec<TermCmd> {
    let mut cmds = vec![TermCmd::DisablePaste];
    if mouse {
        cmds.push(TermCmd::DisableMouse);
    }
    cmds
}

fn term_cmds(cmds: &[TermCmd]) -> std::io::Result<()> {
    let mut out = std::io::stdout();
    for c in cmds {
        match c {
            TermCmd::EnableMouse => crossterm::execute!(out, EnableMouseCapture)?,
            TermCmd::DisableMouse => crossterm::execute!(out, DisableMouseCapture)?,
            TermCmd::EnablePaste => crossterm::execute!(out, EnableBracketedPaste)?,
            TermCmd::DisablePaste => crossterm::execute!(out, DisableBracketedPaste)?,
        }
    }
    Ok(())
}

/// XTWINOPS: save the terminal title on the terminal's title stack.
const PUSH_TITLE: &str = "\x1b[22;0t";
/// XTWINOPS: restore the title saved by [`PUSH_TITLE`].
const POP_TITLE: &str = "\x1b[23;0t";

fn push_title() {
    let _ = write_flush(&mut std::io::stdout(), PUSH_TITLE.as_bytes());
}

fn pop_title() {
    let _ = write_flush(&mut std::io::stdout(), POP_TITLE.as_bytes());
}

fn write_flush(out: &mut impl std::io::Write, bytes: &[u8]) -> std::io::Result<()> {
    out.write_all(bytes)?;
    out.flush()
}

/// The title to send, if `next` differs from the one last sent.
fn title_change<'a>(last: Option<&str>, next: &'a str) -> Option<&'a str> {
    (last != Some(next)).then_some(next)
}

/// Set the terminal title to the app's when it changed since `last`.
fn update_title(app: &App, last: &mut Option<String>) -> std::io::Result<()> {
    let next = app.title_text();
    if let Some(t) = title_change(last.as_deref(), &next) {
        crossterm::execute!(std::io::stdout(), crossterm::terminal::SetTitle(t))?;
        *last = Some(next);
    }
    Ok(())
}

fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    mouse: bool,
    follow: bool,
) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<AppEvent>();
    app.set_sender(tx.clone());
    if let Err(e) = app.start_watcher() {
        app.set_status(format!("live reload off: {e:#}"));
    }
    if follow {
        app.follow_start();
    }
    let mut title = None;
    let mut dirty = true;
    let mut last_draw = Instant::now();
    let mut stashed = None;
    while !app.should_quit() {
        update_title(app, &mut title)?;
        if app.effect_suspends() {
            suspend_and_run(terminal, mouse, || app.run_pending_effect())?;
            title = None; // the command may have set its own title
            dirty = true;
        } else if app.pending_effect().is_some() {
            app.run_pending_effect();
            dirty = true;
        }
        if app.take_clear_request() {
            terminal.clear()?;
            dirty = true;
        }
        if dirty
            || redraw_due(
                app.lsp_spinning(),
                app.scrollbars().needs_redraw(),
                last_draw.elapsed(),
            )
        {
            terminal.draw(|f| ui::draw(f, app))?;
            last_draw = Instant::now();
            dirty = false;
        }
        let mut input = stashed.take();
        if input.is_none() && event::poll(POLL)? {
            input = Some(event::read()?);
        }
        if let Some(input) = input {
            let (changed, next) = terminal_burst(app, input)?;
            dirty |= changed;
            stashed = next;
        }
        for ev in coalesce_fs_events(rx.try_iter().collect()) {
            app.event(ev);
            dirty = true;
        }
        dirty |= app.pump_lsp(Duration::ZERO) > 0;
        dirty |= app.pump_mdroots(Duration::ZERO) > 0;
        dirty |= app.tick(Instant::now());
        write_terminal_output(app, &mut std::io::stdout())?;
    }
    Ok(())
}

fn redraw_due(spinning: bool, scrollbar: bool, since_draw: Duration) -> bool {
    spinning || scrollbar || since_draw >= HEARTBEAT
}

fn terminal_burst(app: &mut App, first: Event) -> std::io::Result<(bool, Option<Event>)> {
    let started = Instant::now();
    let mut current = first;
    let mut count = 0;
    let mut dirty = false;
    loop {
        let previous = can_batch(app, &current).then(|| current.clone());
        dirty |= handle_terminal_event(app, current);
        count += 1;
        let Some(previous) = previous.filter(|ev| can_batch(app, ev)) else {
            return Ok((dirty, None));
        };
        // With use-dev-tty, crossterm may skip the read at zero timeout.
        if !batch_open(app, count, started.elapsed()) || !event::poll(Duration::from_millis(1))? {
            return Ok((dirty, None));
        }
        current = event::read()?;
        if !same_batch_event(&previous, &current) || !batch_open(app, count, started.elapsed()) {
            return Ok((dirty, Some(current)));
        }
    }
}

fn batch_open(app: &App, count: usize, elapsed: Duration) -> bool {
    count < BATCH_LIMIT
        && elapsed < BATCH_TIME
        && !app.should_quit()
        && app.pending_effect().is_none()
        && !app.clear_request
}

fn can_batch(app: &App, event: &Event) -> bool {
    matches!(app.mode(), Mode::Normal | Mode::Visual(_))
        && match event {
            Event::Key(_) => app.focus() == Focus::Content,
            Event::Mouse(m)
                if matches!(
                    m.kind,
                    MouseEventKind::ScrollDown | MouseEventKind::ScrollUp
                ) =>
            {
                app.hover_popup().is_none()
                    && matches!(app.hit(m.column, m.row), Hit::Text { .. } | Hit::Gutter)
            }
            _ => false,
        }
}

fn same_batch_event(previous: &Event, next: &Event) -> bool {
    match (previous, next) {
        // KeyEvent equality normalizes case and Shift.
        (Event::Key(a), Event::Key(b)) => {
            (a.code, a.modifiers, a.kind, a.state) == (b.code, b.modifiers, b.kind, b.state)
        }
        (Event::Mouse(a), Event::Mouse(b)) => a == b,
        _ => false,
    }
}

fn handle_terminal_event(app: &mut App, event: Event) -> bool {
    let event = match event {
        Event::Key(key) => AppEvent::Key(key),
        Event::Resize(cols, rows) => AppEvent::Resize(cols, rows),
        Event::Mouse(m) if m.kind != MouseEventKind::Moved => AppEvent::Mouse(m, Instant::now()),
        Event::Paste(text) => AppEvent::Paste(text),
        _ => return false,
    };
    app.event(event);
    true
}

/// Within each run of consecutive [`AppEvent::FsWatch`] events, keep only
/// the last one per path, so a save storm reloads once. No event moves
/// across another kind: a `Follow` can change which page is current.
fn coalesce_fs_events(events: Vec<AppEvent>) -> Vec<AppEvent> {
    let mut seen = HashSet::new();
    let mut kept: Vec<AppEvent> = events
        .into_iter()
        .rev()
        .filter(|ev| match ev {
            AppEvent::FsWatch(path, _) => seen.insert(path.clone()),
            _ => {
                seen.clear();
                true
            }
        })
        .collect();
    kept.reverse();
    kept
}

/// Write the bytes the app queued for the terminal (OSC 52) to `out`.
fn write_terminal_output(app: &mut App, out: &mut impl std::io::Write) -> std::io::Result<()> {
    let bytes = app.take_terminal_output();
    if !bytes.is_empty() {
        out.write_all(&bytes)?;
        out.flush()?;
    }
    Ok(())
}

/// Leave raw mode, bracketed paste, mouse capture (when `mouse`) and the
/// alternate screen, run `f` (which may use the terminal), then re-enter
/// and clear so the next draw repaints fully.
pub fn suspend_and_run<R>(
    terminal: &mut DefaultTerminal,
    mouse: bool,
    f: impl FnOnce() -> R,
) -> anyhow::Result<R> {
    term_cmds(&term_teardown(mouse))?;
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen)?;
    let r = f();
    crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen)?;
    crossterm::terminal::enable_raw_mode()?;
    term_cmds(&term_setup(mouse))?;
    terminal.clear()?;
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{CLUE_DELAY, Effect, FsEvent, Layout, StartOptions, StartTarget};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent};
    use ratatui::layout::Rect;

    fn test_app(dir: &tempfile::TempDir) -> App {
        let path = dir.path().join("a.md");
        std::fs::write(&path, "# A\n").unwrap();
        App::new(
            StartOptions {
                target: StartTarget::File(path),
                tree_root: dir.path().to_path_buf(),
                config: crate::config::Config {
                    lsp: crate::config::LspConfig { server: vec![] },
                    ..Default::default()
                },
                review_cache: None,
                mdroots: crate::app::MdrootsOptions::memory(),
            },
            (40, 10),
        )
        .unwrap()
    }

    fn key(c: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
    }

    fn mouse(kind: MouseEventKind, column: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row: 2,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn only_identical_keys_and_page_wheels_can_batch() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        app.set_layout(Layout {
            gutter: Some(Rect::new(4, 0, 1, 9)),
            text: Some(Rect::new(5, 0, 35, 9)),
            ..Layout::default()
        });
        let wheel = mouse(MouseEventKind::ScrollDown, 5);
        assert!(can_batch(&app, &key('j')));
        assert!(can_batch(&app, &wheel));
        assert!(can_batch(&app, &mouse(MouseEventKind::ScrollDown, 4)));
        assert!(!can_batch(&app, &mouse(MouseEventKind::ScrollDown, 3)));
        assert!(!can_batch(&app, &mouse(MouseEventKind::Moved, 5)));
        assert!(same_batch_event(&wheel, &wheel));
        assert!(!same_batch_event(
            &wheel,
            &mouse(MouseEventKind::ScrollDown, 6)
        ));
        assert!(!same_batch_event(
            &wheel,
            &mouse(MouseEventKind::ScrollUp, 5)
        ));
        assert!(same_batch_event(&key('j'), &key('j')));
        assert!(!same_batch_event(&key('j'), &key('k')));
        let shifted = Event::Key(KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT));
        assert!(!same_batch_event(&key('J'), &shifted));
        app.set_hover_popup("hover".into());
        assert!(!can_batch(&app, &wheel));
        handle_terminal_event(&mut app, key('/'));
        assert!(!can_batch(&app, &key('j')));
    }

    #[test]
    fn bounds_and_pending_terminal_actions_stop_batching() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        assert!(batch_open(&app, 31, Duration::from_millis(15)));
        assert!(!batch_open(&app, 32, Duration::ZERO));
        assert!(!batch_open(&app, 1, Duration::from_millis(16)));
        app.pending_effect = Some(Effect::SendReview);
        assert!(!batch_open(&app, 1, Duration::ZERO));
        app.pending_effect = None;
        app.clear_request = true;
        assert!(!batch_open(&app, 1, Duration::ZERO));
        app.clear_request = false;
        handle_terminal_event(&mut app, key('q'));
        assert!(!batch_open(&app, 1, Duration::ZERO));
    }

    #[test]
    fn redraw_ignores_motion_but_catches_a_new_clue_and_timed_updates() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(&dir);
        assert!(!handle_terminal_event(
            &mut app,
            mouse(MouseEventKind::Moved, 5)
        ));
        assert!(!handle_terminal_event(&mut app, Event::FocusGained));
        assert!(handle_terminal_event(&mut app, key('g')));
        let now = Instant::now();
        assert!(!app.tick(now));
        assert!(app.tick(now + CLUE_DELAY));
        assert!(app.clue_visible());
        assert!(!app.tick(now + CLUE_DELAY * 2));
        assert!(!redraw_due(false, false, Duration::from_millis(999)));
        assert!(redraw_due(false, false, Duration::from_secs(1)));
        assert!(redraw_due(true, false, Duration::ZERO));
        assert!(redraw_due(false, true, Duration::ZERO));
    }

    #[test]
    fn mouse_capture_follows_the_config_and_paste_is_always_bracketed() {
        assert_eq!(
            term_setup(true),
            [TermCmd::EnablePaste, TermCmd::EnableMouse]
        );
        assert_eq!(
            term_teardown(true),
            [TermCmd::DisablePaste, TermCmd::DisableMouse]
        );
        assert_eq!(term_setup(false), [TermCmd::EnablePaste]);
        assert_eq!(term_teardown(false), [TermCmd::DisablePaste]);
    }

    #[test]
    fn title_is_sent_only_when_it_changes() {
        assert_eq!(title_change(None, "ramble"), Some("ramble"));
        assert_eq!(title_change(Some("ramble"), "ramble"), None);
        assert_eq!(
            title_change(Some("ramble"), "ramble — a.md"),
            Some("ramble — a.md")
        );
    }

    /// `(file, removed)` for FsWatch, `None` for anything else.
    fn shape(events: &[AppEvent]) -> Vec<Option<(&str, bool)>> {
        events
            .iter()
            .map(|ev| match ev {
                AppEvent::FsWatch(p, e) => Some((p.to_str().unwrap(), *e == FsEvent::Removed)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn queued_fs_events_coalesce_per_path_but_not_across_other_events() {
        let changed = |p: &str| AppEvent::FsWatch(p.into(), FsEvent::Changed);
        let removed = |p: &str| AppEvent::FsWatch(p.into(), FsEvent::Removed);
        let follow = AppEvent::Follow("b".into(), 1, Instant::now());
        let out = coalesce_fs_events(vec![
            changed("a"),
            changed("b"),
            removed("a"),
            changed("b"),
            follow,
            removed("a"),
            changed("a"),
            AppEvent::Resize(1, 1),
            changed("a"),
            removed("a"),
        ]);
        assert_eq!(
            shape(&out),
            [
                Some(("a", true)),
                Some(("b", false)),
                None,
                Some(("a", false)),
                None,
                Some(("a", true)),
            ]
        );
        assert!(matches!(out[2], AppEvent::Follow(..)));
    }

    #[test]
    fn yank_reaches_the_terminal_as_osc52() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        let mut app = test_app(&dir);
        app.yank();
        let mut out = Vec::new();
        write_terminal_output(&mut app, &mut out).unwrap();
        let abs = std::path::absolute(&path).unwrap();
        assert_eq!(
            out,
            crate::app::osc52(&abs.display().to_string()).into_bytes()
        );
        out.clear();
        write_terminal_output(&mut app, &mut out).unwrap();
        assert!(out.is_empty(), "queue drained");
    }
}
