//! The optional language-server backend's glue ([`crate::backend::lsp`]);
//! the built-in backend's is `mdroots_glue`.
//!
//! Connects [`crate::lsp::Client`] to the app (docs/design.md § Backends): one client
//! per (server, server root), started lazily off the UI thread; `didOpen` +
//! `documentLink` on every open and reload, `didClose` on leaving the page
//! (reload included); link targets, broken links
//! (diagnostics), `gd` via documentLink / definition, and `K` hover.
//!
//! Every request carries a tag `(page_id << 32) | version`; a reply for
//! another page or an older version is dropped.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use lsp_types::Uri;
use serde_json::{Value, json};

use super::App;
use crate::config::{PositionEncoding, ServerConfig, ServerKind};
use crate::doc::LinkKind;
use crate::lsp::{
    Client, Encoding, Kind, LineIndex, LspEvent, ServerSpec, byte_to_position, canonical_uri,
    select_server, uri_to_path,
};
use crate::nav::{self, Target};

/// A request pending this long shows the spinner in the status line.
pub const SPINNER_AFTER: Duration = Duration::from_secs(2);
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// Maps a config server entry to a client spec. `name` is filled in per
/// server root by [`instance_spec`].
pub fn server_spec(c: &ServerConfig) -> ServerSpec {
    ServerSpec {
        name: kind_label(c.kind).into(),
        kind: match c.kind {
            ServerKind::Zk => Kind::Zk,
            ServerKind::Marksman => Kind::Marksman,
            ServerKind::Generic => Kind::Generic,
        },
        command: c.command.clone(),
        root_markers: c.root_markers.clone(),
        encoding_override: c.position_encoding.map(|e| match e {
            PositionEncoding::Utf8 => Encoding::Utf8,
            PositionEncoding::Utf16 => Encoding::Utf16,
            PositionEncoding::Utf32 => Encoding::Utf32,
        }),
    }
}

fn kind_label(kind: ServerKind) -> &'static str {
    match kind {
        ServerKind::Zk => "zk",
        ServerKind::Marksman => "marksman",
        ServerKind::Generic => "generic",
    }
}

fn spec_kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Zk => "zk",
        Kind::Marksman => "marksman",
        Kind::Generic => "generic",
    }
}

/// The spec for one (server, root) instance: name `"<kind>@<root>"`.
fn instance_spec(spec: &ServerSpec, root: &Path) -> ServerSpec {
    ServerSpec {
        name: format!("{}@{}", spec_kind_label(spec.kind), root.display()),
        ..spec.clone()
    }
}

/// The request tag for `page_id` and document `version`.
pub fn tag(page_id: u64, version: i32) -> u64 {
    (page_id << 32) | u64::from(version as u32)
}

enum Instance {
    Starting,
    Running(Box<Client>),
    /// Crashed or failed to start: no-LSP for this root, never respawned.
    Dead,
}

/// What background threads send.
enum Incoming {
    Event(LspEvent),
    Started(String, Result<Box<Client>, StartError>),
}

/// Why a server failed to start.
struct StartError {
    kind: &'static str,
    /// The command does not exist (spawn ENOENT): quiet no-LSP mode.
    not_found: bool,
    /// The innermost cause, one line, at most [`REASON_MAX`] chars.
    reason: String,
}

/// Longest start-failure reason shown in the status line.
const REASON_MAX: usize = 60;

impl StartError {
    fn new(kind: Kind, e: &anyhow::Error) -> Self {
        let not_found = e.chain().any(|c| {
            c.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
        });
        let cause = e.root_cause().to_string();
        let line = first_line(&cause);
        let reason = if line.chars().count() > REASON_MAX {
            let mut r: String = line.chars().take(REASON_MAX - 1).collect();
            r.push('…');
            r
        } else {
            line.to_string()
        };
        Self {
            kind: spec_kind_label(kind),
            not_found,
            reason,
        }
    }

    /// The status message: kind only, no instance name or root.
    fn status(&self) -> String {
        if self.not_found {
            format!("{} not installed; no LSP", self.kind)
        } else {
            format!("{} failed to start: {}", self.kind, self.reason)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReqKind {
    DocumentLink,
    /// `gd` on link `i`.
    Definition(usize),
    Hover,
}

struct Request {
    id: u64,
    kind: ReqKind,
    sent_at: Instant,
}

/// LSP state owned by [`App`].
pub(super) struct LspState {
    specs: Vec<ServerSpec>,
    instances: HashMap<String, Instance>,
    tx: Sender<Incoming>,
    rx: Receiver<Incoming>,
    /// Last version sent per canonical path; never reset this session.
    versions: HashMap<PathBuf, i32>,
    /// Bumped on every page shown (open, follow, back/forward, reload).
    page_id: u64,
    /// The document `didOpen` was last sent for and not closed yet: instance
    /// name and the exact URI sent, which `didClose` reuses (re-resolving the
    /// path could name another file once a symlink changes). At most one
    /// document is open at a time.
    open: Option<(String, Uri)>,
    // Per page, reset by `lsp_page_changed`.
    /// Instance name and kind for the current page.
    instance: Option<(String, Kind)>,
    version: Option<i32>,
    /// documentLink target per local link index.
    targets: HashMap<usize, PathBuf>,
    /// The `#anchor` mdroots gave per local link index, raw (percent-
    /// encoded as written).
    anchors: HashMap<usize, String>,
    /// Byte ranges of the current page's diagnostics.
    diagnostics: Vec<Range<usize>>,
    broken: BTreeSet<usize>,
    requests: Vec<Request>,
    hover: Option<String>,
    /// Kinds whose start failure was already shown this session.
    start_failures_shown: BTreeSet<&'static str>,
    /// A backlink opened this page but found no link back yet: the page
    /// it came from and the cursor then. The documentLink reply redoes the
    /// search if the cursor is still there.
    backlink: Option<(PathBuf, super::Cursor)>,
}

impl LspState {
    pub(super) fn new(servers: &[ServerConfig]) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            specs: servers.iter().map(server_spec).collect(),
            instances: HashMap::new(),
            tx,
            rx,
            versions: HashMap::new(),
            page_id: 0,
            open: None,
            instance: None,
            version: None,
            targets: HashMap::new(),
            anchors: HashMap::new(),
            diagnostics: Vec::new(),
            broken: BTreeSet::new(),
            requests: Vec::new(),
            hover: None,
            start_failures_shown: BTreeSet::new(),
            backlink: None,
        }
    }

    fn client(&self) -> Option<&Client> {
        let (name, _) = self.instance.as_ref()?;
        match self.instances.get(name)? {
            Instance::Running(c) => Some(c),
            _ => None,
        }
    }
}

fn start_in_background(spec: ServerSpec, root: PathBuf, tx: Sender<Incoming>) {
    std::thread::spawn(move || {
        let (ev_tx, ev_rx) = mpsc::channel::<LspEvent>();
        let fwd = tx.clone();
        std::thread::spawn(move || {
            for ev in ev_rx {
                if fwd.send(Incoming::Event(ev)).is_err() {
                    return;
                }
            }
        });
        let result = Client::start(&spec, &root, ev_tx)
            .map(Box::new)
            .map_err(|e| StartError::new(spec.kind, &e));
        let _ = tx.send(Incoming::Started(spec.name, result));
    });
}

/// Plain text of a hover `contents` value (MarkupContent, MarkedString, or
/// an array of MarkedStrings).
fn hover_text(contents: &Value) -> String {
    match contents {
        Value::String(s) => s.clone(),
        Value::Array(xs) => xs
            .iter()
            .map(hover_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(o) => o
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

/// The first file of a definition reply (Location, Location[], LocationLink[]).
fn definition_path(v: &Value) -> Option<PathBuf> {
    let first = match v {
        Value::Array(xs) => xs.first()?,
        other => other,
    };
    let uri = first
        .get("uri")
        .or_else(|| first.get("targetUri"))?
        .as_str()?;
    uri_to_path(&uri.parse().ok()?)
}

impl App {
    /// Called by `set_page` for every page shown: `didClose` for the page
    /// left, a new page id, fresh per-page LSP state, then `didOpen` + `documentLink` (starting the
    /// server first if needed). A page no configured server selects (no
    /// root marker found) goes to mdroots instead; a selected server that
    /// is dead or missing does not fall back. Stdin pages get neither.
    pub(super) fn lsp_page_changed(&mut self) {
        self.mdroots_reset();
        let l = &mut self.lsp;
        // Close the page being left (a reload closes and reopens it): LSP
        // 3.17 forbids a second didOpen for a document already open.
        if let Some((name, uri)) = l.open.take()
            && let Some(Instance::Running(client)) = l.instances.get(&name)
        {
            let _ = client.did_close(&uri);
        }
        l.page_id += 1;
        l.instance = None;
        l.version = None;
        l.targets.clear();
        l.anchors.clear();
        l.diagnostics.clear();
        l.broken.clear();
        l.requests.clear();
        l.hover = None;
        l.backlink = None;
        let Some(path) = self.page.as_ref().and_then(|p| p.path.clone()) else {
            return;
        };
        let Some((spec, root)) = select_server(&l.specs, &path) else {
            self.mdroots_page_changed(path);
            return;
        };
        let spec = instance_spec(spec, &root);
        l.instance = Some((spec.name.clone(), spec.kind));
        if !l.instances.contains_key(&spec.name) {
            l.instances.insert(spec.name.clone(), Instance::Starting);
            start_in_background(spec, root, l.tx.clone());
            return;
        }
        self.lsp_open_current();
    }

    /// Send `didOpen` (next version) and `documentLink` for the current page,
    /// if its server is running. `lsp_page_changed` sends the matching
    /// `didClose` when the page goes.
    fn lsp_open_current(&mut self) {
        let Some(page) = &self.page else { return };
        let Some(path) = &page.path else { return };
        let l = &mut self.lsp;
        let Some(client) = l.client() else { return };
        let key = crate::lsp::uri_to_path(&canonical_uri(path)).unwrap_or_else(|| path.clone());
        let version = l.versions.get(&key).map_or(1, |v| v + 1);
        let uri = match client.did_open(path, &page.doc.source, version) {
            Ok(uri) => uri,
            Err(e) => {
                self.status = format!("LSP: {e:#}");
                return;
            }
        };
        let tag = tag(l.page_id, version);
        let sent = client.request(
            "textDocument/documentLink",
            json!({"textDocument": {"uri": &uri}}),
            tag,
        );
        l.versions.insert(key, version);
        l.version = Some(version);
        l.open = l.instance.as_ref().map(|(name, _)| (name.clone(), uri));
        if let Ok(id) = sent {
            l.requests.push(Request {
                id,
                kind: ReqKind::DocumentLink,
                sent_at: self.now,
            });
        }
    }

    /// Apply pending LSP events, blocking up to `timeout` for the first.
    /// Returns how many were applied. `run` calls it every loop iteration.
    pub fn pump_lsp(&mut self, timeout: Duration) -> usize {
        let first = match self.lsp.rx.recv_timeout(timeout) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return 0,
        };
        self.incoming(first);
        let mut n = 1;
        while let Ok(m) = self.lsp.rx.try_recv() {
            self.incoming(m);
            n += 1;
        }
        n
    }

    fn incoming(&mut self, m: Incoming) {
        match m {
            Incoming::Event(ev) => self.lsp_event(ev),
            Incoming::Started(name, Ok(client)) => {
                if matches!(self.lsp.instances.get(&name), Some(Instance::Dead)) {
                    return; // Exited before its start was seen.
                }
                self.lsp
                    .instances
                    .insert(name.clone(), Instance::Running(client));
                if self.lsp.instance.as_ref().is_some_and(|(n, _)| *n == name) {
                    self.lsp_open_current();
                }
            }
            Incoming::Started(name, Err(e)) => {
                self.lsp.instances.insert(name, Instance::Dead);
                // Once per kind per session.
                if self.lsp.start_failures_shown.insert(e.kind) {
                    self.status = e.status();
                }
            }
        }
    }

    /// One event from a language server.
    pub fn lsp_event(&mut self, ev: LspEvent) {
        match ev {
            LspEvent::Response {
                server,
                id,
                tag: t,
                result,
            } => self.lsp_response(&server, id, t, result),
            LspEvent::Diagnostics {
                server,
                uri,
                version,
                diagnostics,
            } => {
                if !self.is_current_instance(&server) {
                    return;
                }
                let Some(page) = &self.page else { return };
                let Some(path) = &page.path else { return };
                if uri_to_path(&uri) != uri_to_path(&canonical_uri(path)) {
                    return;
                }
                if version.is_some() && version != self.lsp.version {
                    return;
                }
                let Some(enc) = self.lsp.client().map(Client::encoding) else {
                    return;
                };
                let src = &page.doc.source;
                let lines = LineIndex::new(src);
                self.lsp.diagnostics = diagnostics
                    .iter()
                    .map(|d| {
                        lines.position_to_byte(src, d.range.start, enc)
                            ..lines.position_to_byte(src, d.range.end, enc)
                    })
                    .collect();
                let mut by_start = self.lsp.diagnostics.clone();
                by_start.sort_by_key(|r| r.start);
                let diagnosed = Overlaps::new(by_start.iter());
                self.lsp.broken = page
                    .doc
                    .links
                    .iter()
                    .enumerate()
                    .filter(|(_, link)| link.kind != LinkKind::CodePath)
                    .filter(|(_, link)| diagnosed.first(&link.range).is_some())
                    .map(|(i, _)| i)
                    .collect();
            }
            LspEvent::Exited { server, error } => {
                let was_running =
                    matches!(self.lsp.instances.get(&server), Some(Instance::Running(_)));
                self.lsp.instances.insert(server.clone(), Instance::Dead);
                // A server that never got running is reported by `Started`.
                if !was_running {
                    return;
                }
                if self.is_current_instance(&server) {
                    self.lsp.requests.clear();
                }
                let kind = server.split('@').next().unwrap_or(&server);
                self.status = match error {
                    Some(e) => format!("{kind}: {}; LSP off", first_line(&e)),
                    None => format!("{kind}: stopped; LSP off"),
                };
            }
        }
    }

    fn is_current_instance(&self, server: &str) -> bool {
        self.lsp.instance.as_ref().is_some_and(|(n, _)| n == server)
    }

    fn lsp_response(&mut self, server: &str, id: u64, t: u64, result: Result<Value, String>) {
        if t & super::picker::PICKER_TAG_BASE != 0 {
            if self.is_current_instance(server) {
                self.picker_response(t, result);
            }
            return;
        }
        let current = self
            .lsp
            .version
            .is_some_and(|v| t == tag(self.lsp.page_id, v));
        let Some(pos) = self.lsp.requests.iter().position(|r| r.id == id) else {
            return;
        };
        if !current || !self.is_current_instance(server) {
            // Another page or an older version: drop.
            self.lsp.requests.remove(pos);
            return;
        }
        let req = self.lsp.requests.remove(pos);
        match req.kind {
            ReqKind::DocumentLink => {
                if let Ok(v) = result {
                    self.apply_document_links(&v);
                }
                if let Some((from, at)) = self.lsp.backlink.take()
                    && self.cursor == at
                {
                    self.land_on_link_to(&from);
                }
            }
            ReqKind::Definition(i) => {
                if self.link_under_cursor() != Some(i) {
                    return; // The cursor moved: drop.
                }
                match result.ok().as_ref().and_then(definition_path) {
                    Some(path) => self.follow_lsp_path(i, path),
                    None => self.follow_local(),
                }
            }
            ReqKind::Hover => {
                let text = result
                    .ok()
                    .and_then(|v| v.get("contents").map(hover_text))
                    .unwrap_or_default();
                if text.trim().is_empty() {
                    self.status = "No hover information".into();
                } else {
                    self.lsp.hover = Some(text.trim().to_string());
                }
            }
        }
    }

    /// Match each documentLink range to the local link it overlaps.
    fn apply_document_links(&mut self, v: &Value) {
        let Some(enc) = self.lsp.client().map(Client::encoding) else {
            return;
        };
        let Some(page) = &self.page else { return };
        let src = &page.doc.source;
        let lines = LineIndex::new(src);
        // `doc.links` is sorted by start, so these are too.
        let (indices, ranges): (Vec<usize>, Vec<&Range<usize>>) = page
            .doc
            .links
            .iter()
            .enumerate()
            .filter(|(_, l)| l.kind != LinkKind::CodePath)
            .map(|(i, l)| (i, &l.range))
            .unzip();
        let links = Overlaps::new(ranges.into_iter());
        // Resolving a target touches the filesystem: once per URI and reply.
        let mut paths: HashMap<&str, Option<PathBuf>> = HashMap::new();
        for dl in v.as_array().into_iter().flatten() {
            let Ok(range) = serde_json::from_value::<lsp_types::Range>(dl["range"].clone()) else {
                continue;
            };
            let Some(target) = dl["target"].as_str() else {
                continue;
            };
            let r = lines.position_to_byte(src, range.start, enc)
                ..lines.position_to_byte(src, range.end, enc);
            let Some(k) = links.first(&r) else {
                continue;
            };
            let path = paths
                .entry(target)
                .or_insert_with(|| target.parse().ok().and_then(|u| uri_to_path(&u)));
            if let Some(path) = path {
                self.lsp.targets.insert(indices[k], path.clone());
            }
        }
    }

    /// Open `path` for link `i`, taking the `#anchor` from mdroots when it
    /// gave one (percent-decoded like the local parse), else the local
    /// parse.
    fn follow_lsp_path(&mut self, i: usize, path: PathBuf) {
        let Some(link) = self.page.as_ref().and_then(|p| p.doc.links.get(i)).cloned() else {
            return;
        };
        let anchor = match self.lsp.anchors.get(&i) {
            Some(a) => Some(nav::percent_decode(a)),
            None => match nav::resolve(&link.dest, &link.kind, &self.link_dir()) {
                Target::File { anchor, .. } => anchor,
                _ => None,
            },
        };
        let as_written = link.dest.split('#').next().unwrap_or("").to_string();
        self.open_link_file(path, anchor, &as_written);
    }

    /// `gd` through the language server. True when handled (followed, or a
    /// definition request is on its way); false to use the local parse.
    pub(super) fn lsp_follow(&mut self) -> bool {
        let Some(i) = self.link_under_cursor() else {
            return false;
        };
        let Some(link) = self.page.as_ref().and_then(|p| p.doc.links.get(i)).cloned() else {
            return false;
        };
        // Code paths are resolved locally (no language server knows them).
        if link.kind == LinkKind::CodePath {
            return false;
        }
        // Anchors and URLs always come from the local parse.
        if !matches!(
            nav::resolve(&link.dest, &link.kind, &self.link_dir()),
            Target::File { .. }
        ) {
            return false;
        }
        if let Some(path) = self.lsp.targets.get(&i).cloned() {
            self.follow_lsp_path(i, path);
            return true;
        }
        let has_definition = self.lsp.client().is_some_and(|c| {
            c.capabilities()
                .definition_provider
                .as_ref()
                .is_some_and(|p| !matches!(p, lsp_types::OneOf::Left(false)))
        });
        has_definition
            && self.lsp_link_request("textDocument/definition", i, ReqKind::Definition(i))
    }

    /// `K` can ask for a hover: the running server offers hover, or
    /// mdroots serves the page and has a note to preview at the cursor.
    pub(crate) fn can_hover(&self) -> bool {
        if self.mdroots_active() {
            return self.mdroots_can_hover();
        }
        self.lsp.client().is_some_and(|c| {
            c.capabilities()
                .hover_provider
                .as_ref()
                .is_some_and(|p| !matches!(p, lsp_types::HoverProviderCapability::Simple(false)))
        })
    }

    /// `K`: the comments on the cursor line when it has any, else the
    /// link preview.
    pub(super) fn hover(&mut self) {
        if let Some(text) = self.review_hover_text() {
            // A late reply to an earlier link hover must not replace these.
            self.lsp.requests.retain(|r| r.kind != ReqKind::Hover);
            self.mdroots_hover_cancel();
            self.lsp.hover = Some(text);
            return;
        }
        let Some(i) = self.link_under_cursor() else {
            self.set_status("No link under cursor");
            return;
        };
        if self.mdroots_active() {
            self.mdroots_hover();
            return;
        }
        if !self.can_hover() || !self.lsp_link_request("textDocument/hover", i, ReqKind::Hover) {
            self.set_status("No hover (no language server)");
        }
    }

    /// Send `method` at link `i`'s text. True when sent.
    fn lsp_link_request(&mut self, method: &str, i: usize, kind: ReqKind) -> bool {
        let Some(page) = &self.page else { return false };
        let (Some(path), Some(link)) = (&page.path, page.doc.links.get(i)) else {
            return false;
        };
        let (Some(client), Some(version)) = (self.lsp.client(), self.lsp.version) else {
            return false;
        };
        let pos = byte_to_position(&page.doc.source, link.text_range.start, client.encoding());
        let sent = client.request(
            method,
            json!({"textDocument": {"uri": canonical_uri(path)}, "position": pos}),
            tag(self.lsp.page_id, version),
        );
        let Ok(id) = sent else { return false };
        // One definition / hover at a time: a new one replaces the old.
        self.lsp
            .requests
            .retain(|r| r.kind == ReqKind::DocumentLink);
        self.lsp.requests.push(Request {
            id,
            kind,
            sent_at: self.now,
        });
        true
    }

    /// The current page's running server: client, kind, and server root.
    pub(super) fn lsp_running(&self) -> Option<(&Client, Kind, PathBuf)> {
        let (name, kind) = self.lsp.instance.as_ref()?;
        let root = name.split_once('@')?.1;
        Some((self.lsp.client()?, *kind, PathBuf::from(root)))
    }

    /// Close the hover popup.
    pub(super) fn hover_close(&mut self) {
        self.lsp.hover = None;
    }

    /// Open the hover popup with `text` (the mdroots preview).
    pub(super) fn set_hover_popup(&mut self, text: String) {
        self.lsp.hover = Some(text);
    }

    /// Text of the open hover popup.
    pub fn hover_popup(&self) -> Option<&str> {
        self.lsp.hover.as_deref()
    }

    /// The documentLink target of link `i` on the current page.
    /// Redo the backlink landing on `from` when this page's documentLink
    /// reply arrives, if the cursor is still at `at`.
    pub(super) fn lsp_await_backlink(&mut self, from: PathBuf, at: super::Cursor) {
        self.lsp.backlink = Some((from, at));
    }

    /// The pending backlink landing, if any (see `lsp_await_backlink`).
    pub(super) fn lsp_backlink(&self) -> Option<(PathBuf, super::Cursor)> {
        self.lsp.backlink.clone()
    }

    pub(super) fn lsp_await_backlink_clear(&mut self) {
        self.lsp.backlink = None;
    }

    /// Replace the page's link targets, anchors and broken links (the
    /// mdroots backend's answer).
    pub(super) fn lsp_set_links(
        &mut self,
        targets: HashMap<usize, PathBuf>,
        anchors: HashMap<usize, String>,
        broken: BTreeSet<usize>,
    ) {
        self.lsp.targets = targets;
        self.lsp.anchors = anchors;
        self.lsp.broken = broken;
    }

    #[cfg(test)]
    pub(super) fn link_anchor(&self, i: usize) -> Option<&str> {
        self.lsp.anchors.get(&i).map(String::as_str)
    }

    pub fn link_target(&self, i: usize) -> Option<&Path> {
        self.lsp.targets.get(&i).map(PathBuf::as_path)
    }

    /// Links a diagnostic covers (drawn muted).
    pub fn broken_links(&self) -> &BTreeSet<usize> {
        &self.lsp.broken
    }

    /// Id of the current page visit (bumped on every page shown).
    pub fn page_id(&self) -> u64 {
        self.lsp.page_id
    }

    /// Document version last sent in `didOpen` for the current page.
    pub fn lsp_version(&self) -> Option<i32> {
        self.lsp.version
    }

    /// True when a request has been pending longer than [`SPINNER_AFTER`].
    pub fn lsp_spinning(&self) -> bool {
        self.oldest_slow_request().is_some()
    }

    fn oldest_slow_request(&self) -> Option<Duration> {
        self.lsp
            .requests
            .iter()
            .map(|r| self.now.saturating_duration_since(r.sent_at))
            .chain(self.mdroots_waiting())
            .filter(|d| *d > SPINNER_AFTER)
            .max()
    }

    /// Backend state for the status line: `zk ●` running, `zk ○` starting;
    /// for a page mdroots serves, `mdroots ●` from its root's workspace,
    /// `mdroots ○` from the single-file one; `—` none (or no answer yet).
    /// A spinner follows while a request is slow.
    pub fn lsp_label(&self) -> String {
        let mut label = match &self.lsp.instance {
            Some((name, kind)) => {
                let kind = spec_kind_label(*kind);
                match self.lsp.instances.get(name) {
                    Some(Instance::Running(_)) => format!("{kind} ●"),
                    Some(Instance::Starting) => format!("{kind} ○"),
                    Some(Instance::Dead) | None => return "—".into(),
                }
            }
            None => match self.mdroots_label() {
                Some(l) => l,
                None => return "—".into(),
            },
        };
        if let Some(d) = self.oldest_slow_request() {
            let frame = (d.as_millis() / 100) as usize % SPINNER.len();
            label.push(' ');
            label.push(SPINNER[frame]);
        }
        label
    }
}

/// Ranges sorted by start, for overlap queries (`a.start < b.end &&
/// b.start < a.end`, also for empty and inverted ranges): each entry is a
/// start and the largest end up to and including it.
struct Overlaps(Vec<(usize, usize)>);

impl Overlaps {
    fn new<'a>(sorted: impl Iterator<Item = &'a Range<usize>>) -> Self {
        let mut max_end = 0;
        let v: Vec<_> = sorted
            .map(|r| {
                max_end = max_end.max(r.end);
                (r.start, max_end)
            })
            .collect();
        debug_assert!(v.is_sorted_by_key(|&(start, _)| start));
        Overlaps(v)
    }

    /// Position of the first range overlapping `q`.
    fn first(&self, q: &Range<usize>) -> Option<usize> {
        // The first range ending past `q.start`. If it starts at or after
        // `q.end`, so does every later one.
        let k = self.0.partition_point(|&(_, max_end)| max_end <= q.start);
        self.0
            .get(k)
            .is_some_and(|&(start, _)| start < q.end)
            .then_some(k)
    }
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pair of nested, adjacent, empty and inverted ranges over a small
    /// domain agrees with the linear search.
    #[test]
    fn overlaps_first_matches_a_linear_search() {
        let all: Vec<Range<usize>> = (0..5).flat_map(|s| (0..5).map(move |e| s..e)).collect();
        for a in &all {
            for b in &all {
                let mut set = [a, b];
                set.sort_by_key(|r| r.start);
                let index = Overlaps::new(set.into_iter());
                for q in &all {
                    let linear = set.iter().position(|r| r.start < q.end && q.start < r.end);
                    assert_eq!(index.first(q), linear, "{set:?} {q:?}");
                }
            }
        }
    }
}
