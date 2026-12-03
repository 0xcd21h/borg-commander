//! An AI agent connected through `borg mcp`: it sees what the user sees and can show things
//! in a panel, while everything that changes the machine (a command, a new file, an edit)
//! waits for the user's approval here, in a dialog that shows all of it.

use borg_i18n::tr;
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    path::PathBuf,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthChar;

use crate::{AppState, Console, Effect, Mount, Overlay, View};

mod forward;
mod words;

pub use forward::{
    AskBoard, AskFeed, End, Ended, HostAnswer, HostAsk, HostEvent, Refusal, Waiting, WatchedHost, check_answer,
    computer_name,
};
pub(crate) use forward::{approve_all_off, receive as receive_host};

/// How many entries the log of what agents did keeps.
const LOG_LIMIT: usize = 1000;
/// The widest the approval dialog and the log grow, so code stays readable.
const DIALOG_WIDTH: u16 = 100;
const MARGIN: u16 = 4;
/// Rows of the approval dialog besides its lines: borders, heading, place, buttons, gaps.
const APPROVAL_CHROME: u16 = 8;
/// Columns before a numbered diff line: the number, the change mark, and spaces.
const NUMBER_WIDTH: usize = 7;
/// What a tab shows as in an approval dialog.
const TAB: &str = "    ";
/// How far the rows of a pairing code stand in from the dialog's text.
const CODE_INDENT: &str = "  ";
/// How long a newly shown approval ignores Yes, so a key meant for the shell, an editor or the
/// dialog before it cannot approve what the user has not read.
pub const APPROVAL_GRACE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// How many agents are connected now.
    Connected { clients: usize },
    /// An agent asks to do something that changes the machine.
    Ask { id: u64, ask: Ask },
    /// The agent stopped waiting for the answer to an ask.
    Withdrawn { id: u64 },
    /// A person answered an ask here from their own borg, on the computer `by`, whose panel
    /// shows this session.
    AnsweredFrom { id: u64, approved: bool, by: String },
    /// An entry for the log of what agents did.
    Note(String),
    /// An approved command is about to run in a container's shell: the Docker view shows it.
    ShowShell { container: String, name: String },
    /// An agent asks to show a folder in a panel, with `focus` selected in it; `mount` (id and
    /// name) puts the panel in that container's filesystem.
    Reveal { dir: PathBuf, focus: Option<String>, mount: Option<(String, String)> },
    /// An approved command goes into the host's console: `line` is typed at its prompt.
    Type { line: String },
    /// Text an agent puts at the console's cursor for the user to review: nothing runs.
    Paste { text: String },
    /// An approved ask is done; `notice` says how it went.
    Finished { id: u64, notice: String },
    /// The pairing link the Connect dialog shows, or why there is none.
    Pairing(Result<String, String>),
    /// The computers paired with this borg through borg cloud.
    Paired { computers: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskKind {
    Run,
    Create,
    Edit,
    /// A computer asks to pair with this borg through borg cloud.
    Pair,
    /// Another computer asks to read, while the user wants those reads approved.
    Read,
    Upload,
    /// A paired computer asks to run commands and change files without individual prompts.
    ApprovalMode,
    /// An agent asks to search a process's memory.
    Memory,
    /// An agent asks to scan a process's memory with rules or check its integrity.
    Scan,
    /// An agent asks to capture traffic.
    Capture,
}

/// What an agent asks to do, as the approval dialog shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub kind: AskKind,
    /// The command, or the file's path: what the dialog and later notices name.
    pub summary: String,
    /// Where it happens: a folder, or a container.
    pub place: String,
    /// The computer that asked through borg cloud; none for an agent on this one.
    pub origin: Option<String>,
    /// The command's lines, or the change to the file.
    pub body: Vec<DiffLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Same,
    Added,
    Removed,
    /// Unchanged lines a diff leaves out; the text says how many.
    Gap,
}

/// How a line of an approval dialog wraps when it is wider than the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineWrap {
    /// Cut wherever the width falls, as a command or a file has to show exactly.
    Cells,
    /// Broken between words, and between the characters of scripts written without spaces.
    Words,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub change: Change,
    /// The line's number in the file: the new file's, or the old one's for a removed line.
    pub number: Option<usize>,
    pub text: String,
    pub wrap: LineWrap,
}

impl DiffLine {
    /// A line of a command, a path or a file, shown as it is.
    pub fn code(text: impl Into<String>) -> Self {
        Self { change: Change::Same, number: None, text: text.into(), wrap: LineWrap::Cells }
    }

    /// A sentence or a label, wrapped between words.
    pub fn prose(text: impl Into<String>) -> Self {
        Self { change: Change::Same, number: None, text: text.into(), wrap: LineWrap::Words }
    }

    /// A line of a diff: what happened to it, and its number in the file.
    pub fn diff(change: Change, number: Option<usize>, text: impl Into<String>) -> Self {
        Self { change, number, text: text.into(), wrap: LineWrap::Cells }
    }
}

/// The approval dialog for one ask.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub id: u64,
    pub ask: Ask,
    /// The host session the ask waits in, when it came from a borg a panel here shows; none for
    /// an ask of this borg.
    pub host: Option<HostAsk>,
    /// The first row shown, after wrapping.
    pub scroll: usize,
    pub accept: bool,
    /// The dialog fills the screen.
    pub full: bool,
    /// Until when Yes is ignored, a moment after the dialog appeared.
    pub guarded_until: Instant,
}

/// How to connect Claude to this borg, as the Connect dialog shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectInfo {
    /// The name Claude knows this borg by, such as `borg-web1`.
    pub name: String,
    /// The borg program to start, by its full path.
    pub program: String,
    /// How SSH reaches this machine, guessed from the connection the user came in on; `None`
    /// when Borg runs on the user's own computer.
    pub ssh: Option<String>,
    /// The relay borg cloud uses, as saved; empty while none is set.
    pub relay: String,
}

/// The Connect dialog: the relay borg cloud goes through, the target SSH reaches this machine
/// as, and which command is picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect {
    pub relay: crate::input::LineInput,
    pub target: crate::input::LineInput,
    /// Which command Enter copies: through borg cloud, start now, or keep.
    pub pick: usize,
}

/// The commands the Connect dialog offers.
pub const CONNECT_CLOUD: usize = 0;
pub const CONNECT_START: usize = 1;
pub const CONNECT_KEEP: usize = 2;
const CONNECT_CHOICES: usize = 3;

#[derive(Debug, Clone, Default)]
pub struct Agent {
    pub clients: usize,
    /// The approved command running now, and what it is.
    pub running: Option<(u64, String)>,
    /// Asks waiting for the user's answer, oldest first.
    asks: Vec<(u64, Ask)>,
    /// What agents did, oldest first, while the user keeps the log, earlier runs of the session too.
    pub log: Vec<String>,
    pub connect: ConnectInfo,
    /// The pairing link borg cloud gave, or why there is none; `None` until asked for.
    pub pairing: Option<Result<String, String>>,
    /// The computers paired with this borg through borg cloud.
    pub computers: Vec<String>,
    /// Paired computers whose changes this session currently approves automatically.
    pub auto_approve: Vec<String>,
    /// How the latest asks here ended, newest last, for the borgs that show them too.
    ended: VecDeque<Ended>,
    /// The host sessions the panels here show, with the asks that wait in them.
    pub hosts: Vec<WatchedHost>,
}

impl Agent {
    pub fn connected(&self) -> bool {
        self.clients > 0
    }

    /// Whether an agent waits for an answer, or runs a command it was allowed.
    pub(crate) fn busy(&self) -> bool {
        !self.asks.is_empty() || self.running.is_some()
    }

    /// Starts the log with what agents did in earlier runs of the session, oldest first.
    pub fn restore_log(&mut self, entries: Vec<String>) {
        self.log = entries;
        keep_newest(&mut self.log);
    }
}

fn keep_newest(log: &mut Vec<String>) {
    let overflow = log.len().saturating_sub(LOG_LIMIT);
    log.drain(..overflow);
}

pub(crate) fn receive(state: &mut AppState, event: AgentEvent) -> Vec<Effect> {
    match event {
        AgentEvent::Connected { clients } => {
            if clients > state.agent.clients {
                state.notice = Some(tr!(agent_connected).into());
            }
            state.agent.clients = clients;
        }
        AgentEvent::Ask { id, ask } => state.agent.asks.push((id, ask)),
        AgentEvent::Withdrawn { id } => withdraw(state, id),
        AgentEvent::AnsweredFrom { id, approved, by } => return forward::answered_from(state, id, approved, &by),
        AgentEvent::Note(entry) if state.settings.preferences.agent_log => {
            state.agent.log.push(entry.clone());
            keep_newest(&mut state.agent.log);
            return vec![Effect::SaveAgentNote(entry)];
        }
        AgentEvent::Note(_) => {}
        AgentEvent::ShowShell { container, name } => return crate::docker::show_shell(state, &container, &name),
        AgentEvent::Reveal { dir, focus, mount } => return reveal(state, dir, focus, mount),
        AgentEvent::Type { line } => return type_line(state, &line),
        AgentEvent::Paste { text } => return paste(state, &text),
        AgentEvent::Pairing(pairing) => state.agent.pairing = Some(pairing),
        AgentEvent::Paired { computers } => state.agent.computers = computers,
        AgentEvent::Finished { id, notice } => {
            if state.agent.running.as_ref().is_some_and(|(running, _)| *running == id) {
                state.agent.running = None;
            }
            state.notice = Some(notice);
            return state.reload_all();
        }
    }
    Vec::new()
}

/// The host console takes a command now: it is the console, its shell reports its prompts,
/// and it sits at an empty prompt with nothing running.
pub fn host_console_ready(state: &AppState) -> bool {
    state.console == Console::Host
        && state.shell.integrated
        && crate::update::shell_ready(state)
        && !state.shell.captured()
}

/// Types an approved command at the host console's prompt, kept out of the shell's history,
/// and shows the console while it runs, as a command typed in the panels does.
fn type_line(state: &mut AppState, line: &str) -> Vec<Effect> {
    state.shell.return_view = state.view;
    state.shell.submit();
    state.view = View::Shell;
    vec![Effect::Write([crate::command::HISTORY_SKIP, line.as_bytes(), crate::command::SUBMIT].concat())]
}

/// Why an agent's text cannot go into the console, if it cannot. Text goes in as a paste
/// where the program there takes pastes (shells and editors insert a paste, never run it),
/// and as typed keys only as one line at a shell's prompt, where nothing runs without Enter.
pub fn typing_refusal(state: &AppState, text: &str) -> Option<&'static str> {
    let pastes = state.shell.observed.mode.contains(borg_term::TermMode::BRACKETED_PASTE);
    let at_prompt = state.shell.integrated && !state.shell.busy();
    if pastes || (at_prompt && !text.contains('\n')) {
        None
    } else if at_prompt {
        Some(tr!(agent_type_lines))
    } else {
        Some(tr!(agent_type_program))
    }
}

/// Puts an agent's text at the console's cursor without pressing Enter, and shows the
/// console when the text is more than the command line shows.
fn paste(state: &mut AppState, text: &str) -> Vec<Effect> {
    if (text.contains('\n') || state.shell.busy()) && state.view == View::Panels {
        state.shell.return_view = View::Panels;
        state.view = View::Shell;
    }
    state.shell.mark_typed();
    state.notice = Some(tr!(agent_typed).into());
    vec![Effect::Write(borg_term::encode_paste(text, state.shell.observed.mode))]
}

/// Asks about the oldest waiting request over whatever is on screen: one of this borg's first,
/// then one a host session in a panel here waits for.
pub(crate) fn surface(state: &mut AppState, now: Instant) {
    if state.approval.is_some() {
        return;
    }
    let (id, ask, host) = if state.agent.asks.is_empty() {
        let Some((id, ask, host)) = forward::next_host_ask(state) else { return };
        (id, ask, Some(host))
    } else {
        let (id, ask) = state.agent.asks.remove(0);
        (id, ask, None)
    };
    let guarded_until = now + APPROVAL_GRACE;
    state.screensaver = false;
    state.intro = None;
    state.approval = Some(Approval { id, ask, host, scroll: 0, accept: false, full: false, guarded_until });
}

/// Whether an ask of this borg waits for an answer: in the dialog, or behind it.
fn waits_here(state: &AppState, id: u64) -> bool {
    state.agent.asks.iter().any(|(waiting, _)| *waiting == id)
        || state.approval.as_ref().is_some_and(|approval| approval.host.is_none() && approval.id == id)
}

fn withdraw(state: &mut AppState, id: u64) {
    if waits_here(state, id) {
        forward::ended(state, id, End::Withdrawn);
    }
    state.agent.asks.retain(|(waiting, _)| *waiting != id);
    if let Some(approval) = state.approval.take_if(|approval| approval.host.is_none() && approval.id == id) {
        state.notice = Some(tr!(agent_withdrawn, summary = approval.ask.summary));
    }
}

/// An answer to an ask of this borg, from its own screen or another computer's: the footer
/// shows a command, a write or a capture until borg reports it done; a pairing, a read or an
/// upload is answered at once, and nothing would clear it.
fn decide(state: &mut AppState, id: u64, ask: &Ask, approved: bool, by: Option<String>) -> Vec<Effect> {
    if approved && matches!(ask.kind, AskKind::Run | AskKind::Create | AskKind::Edit | AskKind::Capture) {
        state.agent.running = Some((id, ask.summary.clone()));
    }
    forward::ended(state, id, End::Answered { approved, by });
    vec![Effect::AgentAnswer { id, approved }]
}

pub(crate) fn on_approval_key(
    state: &mut AppState,
    mut approval: Approval,
    key: &KeyEvent,
    now: Instant,
) -> Vec<Effect> {
    let view_only = approval.host.as_ref().is_some_and(|host| host.view_only.is_some());
    let decided = match key.code {
        KeyCode::Esc if view_only => {
            forward::settle(state, &approval);
            return Vec::new();
        }
        _ if view_only => None,
        KeyCode::Char(_) => crate::keyboard::answer(key),
        KeyCode::Esc => Some(false),
        KeyCode::Enter => Some(approval.accept),
        _ => None,
    };
    if decided == Some(true) && now < approval.guarded_until {
        state.approval = Some(approval);
        return Vec::new();
    }
    if let Some(approved) = decided {
        return match approval.host.take() {
            Some(host) => forward::answer_host(state, approval.id, host, approved),
            None => decide(state, approval.id, &approval.ask, approved, None),
        };
    }
    let screen = Rect::new(0, 0, state.cols, state.rows);
    let (_, body) = approval_layout(&approval, screen);
    let page = usize::from(body.height.max(2) - 1);
    let last = approval_rows(&approval.ask.body, body.width).len().saturating_sub(usize::from(body.height));
    match key.code {
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => approval.accept = !approval.accept,
        KeyCode::Up => approval.scroll = approval.scroll.saturating_sub(1),
        KeyCode::Down => approval.scroll += 1,
        KeyCode::PageUp => approval.scroll = approval.scroll.saturating_sub(page),
        KeyCode::PageDown => approval.scroll += page,
        KeyCode::Home => approval.scroll = 0,
        KeyCode::End => approval.scroll = last,
        KeyCode::F(3) => approval.full = !approval.full,
        _ => {}
    }
    approval.scroll = approval.scroll.min(last);
    state.approval = Some(approval);
    Vec::new()
}

pub(crate) fn on_approval_pointer(
    state: &mut AppState,
    approval: Approval,
    pointer: crate::Pointer,
    now: Instant,
) -> Vec<Effect> {
    match pointer {
        crate::Pointer::Confirm(accept) => {
            let answer = KeyCode::Char(if accept { crate::keyboard::YES_KEY } else { crate::keyboard::NO_KEY });
            on_approval_key(state, approval, &answer.into(), now)
        }
        crate::Pointer::DialogScroll(delta) => {
            state.approval = Some(approval);
            scroll_dialog(state, delta);
            Vec::new()
        }
        _ => {
            state.approval = Some(approval);
            Vec::new()
        }
    }
}

/// Scrolls the approval dialog or the log by `delta` rows, as the mouse wheel does.
pub(crate) fn scroll_dialog(state: &mut AppState, delta: isize) {
    let screen = Rect::new(0, 0, state.cols, state.rows);
    if let Some(approval) = state.approval.as_mut() {
        let (_, body) = approval_layout(approval, screen);
        let last = approval_rows(&approval.ask.body, body.width).len().saturating_sub(usize::from(body.height));
        approval.scroll = approval.scroll.saturating_add_signed(delta).min(last);
        return;
    }
    if let Some(Overlay::AgentLog { scroll }) = state.overlay.as_mut() {
        let body = log_layout(screen).1;
        let last = log_rows(&state.agent.log, body.width).len().saturating_sub(usize::from(body.height));
        *scroll = scroll.unwrap_or(last).saturating_add_signed(delta).min(last).into();
        if *scroll == Some(last) {
            *scroll = None;
        }
    }
}

/// The approval dialog's frame and the area its lines scroll in.
pub fn approval_layout(approval: &Approval, screen: Rect) -> (Rect, Rect) {
    let (width, most) = if approval.full {
        (screen.width, screen.height)
    } else {
        (screen.width.saturating_sub(MARGIN).min(DIALOG_WIDTH), screen.height.saturating_sub(MARGIN))
    };
    // Borders and a column of padding on each side.
    let body_width = width.saturating_sub(4);
    let rows = u16::try_from(approval_rows(&approval.ask.body, body_width).len()).unwrap_or(u16::MAX);
    let height = if approval.full { most } else { rows.saturating_add(APPROVAL_CHROME).min(most) };
    let frame = Rect {
        x: screen.x + (screen.width.saturating_sub(width)) / 2,
        y: screen.y + (screen.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    // Below the top border, the heading and a gap; above the place, buttons and gaps.
    let body = Rect {
        x: frame.x + 2,
        y: frame.y + 3,
        width: body_width,
        height: height.saturating_sub(APPROVAL_CHROME).max(1),
    };
    (frame, body)
}

/// The approval dialog's lines as shown `width` columns wide: each wrapped, a diff's with its
/// number and change mark first.
pub fn approval_rows(body: &[DiffLine], width: u16) -> Vec<(Change, String)> {
    let numbered = body.iter().any(|line| line.number.is_some() || line.change != Change::Same);
    let mut rows = Vec::new();
    for line in body {
        let prefix = if numbered {
            let mark = match line.change {
                Change::Same | Change::Gap => ' ',
                Change::Added => '+',
                Change::Removed => '-',
            };
            let number = line.number.map_or_else(String::new, |n| n.to_string());
            format!("{number:>4} {mark} ")
        } else {
            String::new()
        };
        let indent = if numbered { NUMBER_WIDTH } else { 0 };
        let room = usize::from(width).saturating_sub(indent).max(1);
        let pieces = match line.wrap {
            LineWrap::Cells => wrap(&line.text, room),
            LineWrap::Words => words::wrap(&line.text.replace('\t', TAB), room),
        };
        for (index, piece) in pieces.into_iter().enumerate() {
            let lead = if index == 0 { prefix.clone() } else { " ".repeat(prefix.chars().count()) };
            rows.push((line.change, format!("{lead}{piece}")));
        }
    }
    rows
}

/// The approval dialog's line above its buttons: where the ask happens, the file first for a
/// change, then the computer that asked when another one did.
pub fn approval_place(ask: &Ask) -> String {
    let place = match ask.kind {
        AskKind::Run => tr!(agent_in_place, place = ask.place),
        AskKind::Create | AskKind::Edit if ask.place.is_empty() => ask.summary.clone(),
        AskKind::Create | AskKind::Edit => tr!(agent_file_place, path = ask.summary, place = ask.place),
        AskKind::Pair
        | AskKind::Read
        | AskKind::Upload
        | AskKind::ApprovalMode
        | AskKind::Memory
        | AskKind::Scan
        | AskKind::Capture => ask.place.clone(),
    };
    match &ask.origin {
        None => place,
        Some(origin) if place.is_empty() => tr!(agent_asked_from, origin = origin),
        Some(origin) => tr!(agent_from, place = place, origin = origin),
    }
}

/// The log dialog's frame and the area its entries scroll in: most of the screen.
pub fn log_layout(screen: Rect) -> (Rect, Rect) {
    let width = screen.width.saturating_sub(MARGIN).min(DIALOG_WIDTH);
    let height = screen.height.saturating_sub(MARGIN);
    let frame = Rect {
        x: screen.x + (screen.width.saturating_sub(width)) / 2,
        y: screen.y + (screen.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    let body =
        Rect { x: frame.x + 2, y: frame.y + 1, width: width.saturating_sub(4), height: height.saturating_sub(2) };
    (frame, body)
}

/// The log's entries as shown `width` columns wide, with a blank row between entries.
pub fn log_rows(log: &[String], width: u16) -> Vec<String> {
    let mut rows = Vec::new();
    for entry in log {
        if !rows.is_empty() {
            rows.push(String::new());
        }
        for line in entry.lines() {
            rows.extend(wrap(line, usize::from(width).max(1)));
        }
    }
    rows
}

/// Splits a line into pieces at most `width` columns wide, keeping tabs as spaces.
fn wrap(line: &str, width: usize) -> Vec<String> {
    let mut pieces = vec![String::new()];
    let mut used = 0;
    for c in line.replace('\t', TAB).chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width && used > 0 {
            pieces.push(String::new());
            used = 0;
        }
        if let Some(piece) = pieces.last_mut() {
            piece.push(c);
        }
        used += w;
    }
    pieces
}

pub(crate) fn on_log_key(state: &mut AppState, scroll: Option<usize>, key: &KeyEvent) -> Vec<Effect> {
    let screen = Rect::new(0, 0, state.cols, state.rows);
    let body = log_layout(screen).1;
    let last = log_rows(&state.agent.log, body.width).len().saturating_sub(usize::from(body.height));
    let page = usize::from(body.height.max(2) - 1);
    let at = scroll.unwrap_or(last);
    let at = match key.code {
        KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
            state.overlay = None;
            return Vec::new();
        }
        KeyCode::Up => at.saturating_sub(1),
        KeyCode::Down => at + 1,
        KeyCode::PageUp => at.saturating_sub(page),
        KeyCode::PageDown => at + page,
        KeyCode::Home => 0,
        KeyCode::End => last,
        _ => at,
    };
    let at = at.min(last);
    state.overlay = Some(Overlay::AgentLog { scroll: (at < last).then_some(at) });
    Vec::new()
}

/// Opens the log of what agents did, or says why there is none.
pub(crate) fn open_log(state: &mut AppState) -> Vec<Effect> {
    if !state.settings.preferences.agent_log {
        state.notice = Some(tr!(agent_log_off).into());
    } else if state.agent.log.is_empty() {
        state.notice = Some(tr!(agent_log_empty).into());
    } else {
        state.overlay = Some(Overlay::AgentLog { scroll: None });
    }
    Vec::new()
}

pub(crate) fn open_connect(state: &mut AppState) -> Vec<Effect> {
    let relay = crate::input::LineInput::new(state.agent.connect.relay.clone());
    let target = crate::input::LineInput::new(state.agent.connect.ssh.clone().unwrap_or_default());
    state.overlay = Some(Overlay::Connect(Connect { relay, target, pick: CONNECT_CLOUD }));
    if !state.settings.preferences.agent_cloud {
        state.agent.pairing = Some(Err(tr!(agent_cloud_off).into()));
        return Vec::new();
    }
    state.agent.pairing = None;
    vec![Effect::StartPairing]
}

pub(crate) fn on_connect_key(state: &mut AppState, mut connect: Connect, key: &KeyEvent) -> Vec<Effect> {
    match key.code {
        KeyCode::Esc => {
            state.overlay = None;
            return Vec::new();
        }
        KeyCode::Tab | KeyCode::Down => connect.pick = (connect.pick + 1) % CONNECT_CHOICES,
        KeyCode::BackTab | KeyCode::Up => connect.pick = (connect.pick + CONNECT_CHOICES - 1) % CONNECT_CHOICES,
        KeyCode::F(8) if !state.agent.computers.is_empty() => {
            state.agent.computers.clear();
            state.notice = Some(tr!(agent_cloud_forgotten).into());
            state.overlay = Some(Overlay::Connect(connect));
            return vec![Effect::ForgetComputers];
        }
        KeyCode::Enter if connect.pick == CONNECT_CLOUD && connect.relay.text().trim() != state.agent.connect.relay => {
            let relay = connect.relay.text().trim().to_owned();
            state.agent.connect.relay = relay.clone();
            state.agent.pairing = None;
            state.overlay = Some(Overlay::Connect(connect));
            return vec![Effect::SetRelay(relay)];
        }
        KeyCode::Enter => {
            let Some(command) = picked_command(state, &connect) else { return Vec::new() };
            state.overlay = None;
            state.notice = Some(tr!(agent_connect_copied).into());
            return crate::clipboard::copy(state, command);
        }
        // For terminals that do not take the clipboard: the command as plain text to select.
        KeyCode::F(3) => {
            let shown = picked_command(state, &connect).map(Effect::ShowPlain);
            state.overlay = Some(Overlay::Connect(connect));
            return shown.into_iter().collect();
        }
        _ => {
            if let Some(input) = connect_field(&mut connect, state.agent.connect.ssh.is_some()) {
                input.apply(key);
            }
        }
    }
    state.overlay = Some(Overlay::Connect(connect));
    Vec::new()
}

/// The command the Connect dialog has picked; `None` while borg cloud has no link to show.
fn picked_command(state: &AppState, connect: &Connect) -> Option<String> {
    let [start, keep] = connect_commands(&state.agent.connect, connect.target.text().trim());
    match connect.pick {
        CONNECT_CLOUD => match &state.agent.pairing {
            Some(Ok(link)) => Some(pair_command(link)),
            _ => None,
        },
        CONNECT_START => Some(start),
        _ => Some(keep),
    }
}

/// The field the picked block of the Connect dialog edits: the relay for borg cloud, and the
/// SSH target for the commands that go through SSH.
pub(crate) fn connect_field(connect: &mut Connect, ssh: bool) -> Option<&mut crate::input::LineInput> {
    match connect.pick {
        CONNECT_CLOUD => Some(&mut connect.relay),
        _ if ssh => Some(&mut connect.target),
        _ => None,
    }
}

/// The commands that connect Claude Code to this borg: one that starts Claude connected now,
/// and one that keeps the connection for every session. Over SSH they reach `target`.
pub fn connect_commands(info: &ConnectInfo, target: &str) -> [String; 2] {
    let (command, args) = match &info.ssh {
        Some(_) => {
            // SSH hands the remote command to the login shell, so the program is quoted there;
            // BatchMode fails at once where a password would be asked.
            let remote = format!("{} mcp", shell_quote(&info.program));
            ("ssh".to_owned(), vec!["-o".to_owned(), "BatchMode=yes".to_owned(), target.to_owned(), remote])
        }
        None => (info.program.clone(), vec!["mcp".to_owned()]),
    };
    let json_args: Vec<String> = args.iter().map(|arg| json_string(arg)).collect();
    let config = format!(
        r#"{{"mcpServers":{{{}:{{"command":{},"args":[{}]}}}}}}"#,
        json_string(&info.name),
        json_string(&command),
        json_args.join(",")
    );
    let shell_args: Vec<String> = args.iter().map(|arg| shell_quote(arg)).collect();
    [
        format!("claude --mcp-config {}", shell_quote(&config)),
        format!("claude mcp add {} -- {} {}", info.name, shell_quote(&command), shell_args.join(" ")),
    ]
}

/// What the approval dialog shows when the paired computer `origin` asks for Approve all in
/// the session named `session`.
pub fn approve_all_ask(origin: &str, session: &str) -> Ask {
    Ask {
        kind: AskKind::ApprovalMode,
        summary: origin.to_owned(),
        place: tr!(agent_session_place, name = session),
        origin: None,
        body: vec![
            DiffLine::prose(tr!(agent_approve_all_question, origin = origin)),
            DiffLine::prose(tr!(agent_approve_all_limits)),
        ],
    }
}

/// What the approval dialog shows when a computer asks to pair: its name, the code both ends
/// show, a row of symbols at a time, and whether its Borg is too old for post-quantum.
pub fn pair_ask(name: &str, code: &[String], pre_quantum: bool) -> Ask {
    let mut body = vec![DiffLine::prose(tr!(agent_pair_computer, name = name)), DiffLine::prose("")];
    body.extend(code.iter().map(|row| DiffLine::prose(format!("{CODE_INDENT}{row}"))));
    body.extend([DiffLine::prose(""), DiffLine::prose(tr!(agent_pair_check))]);
    if pre_quantum {
        body.extend([DiffLine::prose(""), DiffLine::prose(tr!(agent_pair_pre_quantum))]);
    }
    Ask { kind: AskKind::Pair, summary: name.to_owned(), place: String::new(), origin: None, body }
}

/// What the approval dialog shows when another computer asks to upload a file: where it goes,
/// the file it sends when that computer names it, and its size.
pub fn upload_ask(destination: String, source: Option<&str>, size: String, origin: Option<String>) -> Ask {
    let mut body = vec![DiffLine::code(destination.clone())];
    body.extend(source.map(|path| DiffLine::prose(tr!(agent_upload_source, path = path))));
    body.push(DiffLine::prose(size.clone()));
    Ask { kind: AskKind::Upload, summary: destination, place: size, origin, body }
}

/// The command that pairs the user's computer with this borg through borg cloud.
pub fn pair_command(link: &str) -> String {
    format!("borg pair {}", shell_quote(link))
}

/// `text` as one shell word: unchanged when it is plain, otherwise in single quotes.
pub fn shell_quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '=' | '@' | ':' | ','));
    if plain { text.to_owned() } else { format!("'{}'", text.replace('\'', r"'\''")) }
}

fn json_string(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Shows a folder in the inactive panel, so the user's own panel stays where it is: on this
/// machine, or in a container's filesystem.
fn reveal(state: &mut AppState, dir: PathBuf, focus: Option<String>, mount: Option<(String, String)>) -> Vec<Effect> {
    let side = state.active.other();
    state.aside = None;
    let panel = state.panel(side);
    let host = panel.mount.as_ref().map_or_else(|| panel.dir().to_path_buf(), |mount| mount.host.clone());
    state.panel_mut(side).mount = mount.map(|(id, name)| Mount { id, name, host });
    vec![state.navigate(side, dir, focus)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restored_log_keeps_the_newest_entries_in_order() {
        let mut agent = Agent::default();
        agent.restore_log((0..LOG_LIMIT + 2).map(|n| n.to_string()).collect());
        assert_eq!(agent.log.len(), LOG_LIMIT);
        assert_eq!(agent.log.first().map(String::as_str), Some("2"));
        assert_eq!(agent.log.last(), Some(&(LOG_LIMIT + 1).to_string()));
    }

    #[test]
    fn connect_commands_start_claude_connected_or_keep_the_server() {
        let info = ConnectInfo {
            name: "borg-web1".into(),
            program: "/home/deploy/.local/bin/borg".into(),
            ssh: Some("deploy@10.0.3.17".into()),
            relay: String::new(),
        };
        let [start, keep] = connect_commands(&info, "prod");
        assert_eq!(
            start,
            r#"claude --mcp-config '{"mcpServers":{"borg-web1":{"command":"ssh","args":["-o","BatchMode=yes","prod","/home/deploy/.local/bin/borg mcp"]}}}'"#
        );
        assert_eq!(keep, "claude mcp add borg-web1 -- ssh -o BatchMode=yes prod '/home/deploy/.local/bin/borg mcp'");

        let local =
            ConnectInfo { name: "borg".into(), program: "/opt/my tools/borg".into(), ssh: None, relay: String::new() };
        let [start, keep] = connect_commands(&local, "");
        assert_eq!(
            start,
            r#"claude --mcp-config '{"mcpServers":{"borg":{"command":"/opt/my tools/borg","args":["mcp"]}}}'"#
        );
        assert_eq!(keep, "claude mcp add borg -- '/opt/my tools/borg' mcp");
    }

    #[test]
    fn diff_rows_carry_numbers_and_marks_and_wrap_under_their_text() {
        let body = vec![
            DiffLine::diff(Change::Same, Some(9), "server {"),
            DiffLine::diff(Change::Removed, Some(10), "listen 80;"),
            DiffLine::diff(Change::Added, Some(10), "listen 8080 default_server;"),
        ];
        let rows = approval_rows(&body, 20);
        assert_eq!(rows[0], (Change::Same, "   9   server {".into()));
        assert_eq!(rows[1], (Change::Removed, "  10 - listen 80;".into()));
        assert_eq!(rows[2], (Change::Added, "  10 + listen 8080 d".into()));
        assert_eq!(rows[3], (Change::Added, "       efault_server".into()));
        assert_eq!(rows[4], (Change::Added, "       ;".into()));
        let command = approval_rows(&[DiffLine::code("echo hi")], 20);
        assert_eq!(command, [(Change::Same, "echo hi".into())], "a command has no numbers");
    }

    #[test]
    fn the_approval_place_names_the_file_where_it_is_and_who_asked() {
        let remote = Some("dev@harbor [873dd93b…]".to_owned());
        let ask = |kind, summary: &str, place: &str, origin: &Option<String>| Ask {
            kind,
            summary: summary.into(),
            place: place.into(),
            origin: origin.clone(),
            body: Vec::new(),
        };
        let site = "/etc/nginx/sites-available/menu";
        let cases = [
            (ask(AskKind::Create, "~/notes.txt", "", &None), "~/notes.txt"),
            (
                ask(AskKind::Edit, site, "the web container", &None),
                "/etc/nginx/sites-available/menu in the web container",
            ),
            (
                ask(AskKind::Create, site, "", &remote),
                "/etc/nginx/sites-available/menu · asked from dev@harbor [873dd93b…]",
            ),
            (
                ask(AskKind::Edit, site, "the web container", &remote),
                "/etc/nginx/sites-available/menu in the web container · asked from dev@harbor [873dd93b…]",
            ),
            (ask(AskKind::Run, "nginx -t", "/etc/nginx", &None), "in /etc/nginx"),
            (ask(AskKind::Run, "nginx -t", "/etc/nginx", &remote), "in /etc/nginx · asked from dev@harbor [873dd93b…]"),
            (ask(AskKind::Read, "notes.txt", "", &remote), "asked from dev@harbor [873dd93b…]"),
            (ask(AskKind::Upload, "big.bin", "12 bytes", &remote), "12 bytes · asked from dev@harbor [873dd93b…]"),
            (ask(AskKind::Pair, "me@laptop", "", &None), ""),
        ];
        for (ask, shown) in cases {
            assert_eq!(approval_place(&ask), shown, "{ask:?}");
        }
    }

    #[test]
    fn an_upload_names_the_file_it_sends_when_the_computer_does() {
        let text = |ask: &Ask| ask.body.iter().map(|line| line.text.clone()).collect::<Vec<_>>();
        let named = upload_ask("/srv/app/notes.txt".into(), Some("~/notes.txt"), "12 bytes".into(), None);
        assert_eq!(text(&named), ["/srv/app/notes.txt", "Source: ~/notes.txt", "12 bytes"]);
        let unnamed = upload_ask("/srv/app/notes.txt".into(), None, "12 bytes".into(), None);
        assert_eq!(text(&unnamed), ["/srv/app/notes.txt", "12 bytes"]);
    }
}
