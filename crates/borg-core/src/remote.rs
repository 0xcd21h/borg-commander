use borg_i18n::tr;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

use crossterm::event::{KeyCode, KeyEvent};

use crate::{AppState, Effect, Overlay, RemoteMount, Side};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteHostInfo {
    pub version: Option<String>,
    pub platform: Option<String>,
    pub service: Option<bool>,
    pub latency_ms: Option<u64>,
    pub relay: String,
    pub exchange: Option<KeyExchange>,
}

/// How this computer and a host agreed on the keys of their connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeyExchange {
    /// X25519 together with ML-KEM-768, safe from a quantum computer later.
    PostQuantum,
    /// X25519 alone, with a host whose Borg is from before post-quantum connections.
    PreQuantum,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteChoice {
    pub identity: String,
    pub host_label: Option<String>,
    pub session_label: Option<String>,
    pub machine: String,
    pub session: Option<String>,
    pub name: String,
    pub info: RemoteHostInfo,
}

impl RemoteChoice {
    pub fn host_name(&self) -> &str {
        self.host_label.as_deref().unwrap_or(&self.machine)
    }
    pub fn session_name(&self) -> &str {
        self.session_label.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteNames(pub BTreeMap<String, RemoteHostNames>);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHostNames {
    pub host: Option<String>,
    #[serde(default)]
    pub sessions: BTreeMap<String, String>,
}

impl RemoteNames {
    pub fn validate(name: &str) -> Result<(), String> {
        if name.chars().count() > 40 || name.chars().any(char::is_control) {
            return Err(tr!(remote_name_invalid).into());
        }
        Ok(())
    }

    pub fn set(&mut self, identity: &str, session: Option<&str>, name: &str) -> Result<(), String> {
        Self::validate(name)?;
        let name = name.trim();
        let labels = self.0.entry(identity.into()).or_default();
        match session {
            None => labels.host = (!name.is_empty()).then(|| name.into()),
            Some(session) => {
                if name.is_empty() {
                    labels.sessions.remove(session);
                } else {
                    labels.sessions.insert(session.into(), name.into());
                }
            }
        }
        if labels.host.is_none() && labels.sessions.is_empty() {
            self.0.remove(identity);
        }
        Ok(())
    }

    pub fn apply(&self, choice: &mut RemoteChoice) {
        let labels = self.0.get(&choice.identity);
        choice.host_label = labels.and_then(|labels| labels.host.clone());
        choice.session_label =
            labels.and_then(|labels| choice.session.as_ref().and_then(|id| labels.sessions.get(id))).cloned();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteClient {
    pub name: String,
    pub fingerprint: String,
    pub connections: Option<usize>,
    #[serde(default)]
    pub key_changed: Option<KeyChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyChange {
    pub when: String,
    pub was: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBrowser {
    pub side: Side,
    pub choices: Vec<RemoteChoice>,
    pub selected: usize,
    pub loading: bool,
    pub connecting: bool,
    pub error: Option<String>,
    pub clients: Option<Vec<RemoteClient>>,
    pub show_clients: bool,
    pub client_selected: usize,
    pub deleting: Option<(String, String)>,
    pub forgetting: Option<String>,
    /// The host being updated, until it comes back on the new version.
    pub updating: Option<String>,
    /// The list holds one host's sessions for the hosts screen, which its questions return to.
    pub from_overview: bool,
}

impl RemoteBrowser {
    /// Whether the list waits for a removal, a forgetting or an update to finish.
    pub fn busy(&self) -> bool {
        self.deleting.is_some() || self.forgetting.is_some() || self.updating.is_some()
    }
}

pub(crate) fn on_key(state: &mut AppState, mut browser: RemoteBrowser, key: &KeyEvent) -> Vec<Effect> {
    if browser.busy() {
        if key.code == KeyCode::Esc {
            state.overlay = None;
        }
        return Vec::new();
    }
    if browser.connecting {
        if key.code != KeyCode::Esc {
            return Vec::new();
        }
        browser.connecting = false;
        state.overlay = Some(Overlay::Remotes(browser));
        return vec![Effect::CancelRemoteConnection];
    }
    if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
        browser.show_clients = !browser.show_clients;
        return show(state, browser);
    }
    let key = &crate::keyboard::latin(key);
    if browser.show_clients { clients_key(state, browser, key.code) } else { sessions_key(state, browser, key) }
}

/// Where a question the list asked returns to: the list, or the hosts screen it was opened for.
pub(crate) fn back_to(browser: RemoteBrowser) -> Option<Overlay> {
    (!browser.from_overview).then_some(Overlay::Remotes(browser))
}

fn show(state: &mut AppState, browser: RemoteBrowser) -> Vec<Effect> {
    state.overlay = Some(Overlay::Remotes(browser));
    Vec::new()
}

/// Where Up, Down, Home and End move a list's choice; `None` for any other key.
fn moved(selected: usize, last: usize, code: KeyCode) -> Option<usize> {
    match code {
        KeyCode::Up => Some(selected.saturating_sub(1)),
        KeyCode::Down => Some((selected + 1).min(last)),
        KeyCode::Home => Some(0),
        KeyCode::End => Some(last),
        _ => None,
    }
}

/// The keys of the list of computers paired here: moving, R to read it again, and Esc.
fn clients_key(state: &mut AppState, mut browser: RemoteBrowser, code: KeyCode) -> Vec<Effect> {
    let last = browser.clients.as_ref().map_or(0, |clients| clients.len().saturating_sub(1));
    if let Some(selected) = moved(browser.client_selected, last, code) {
        browser.client_selected = selected;
        return show(state, browser);
    }
    match code {
        KeyCode::Esc => state.overlay = None,
        KeyCode::Char('r') | KeyCode::Char('R') => {
            browser.loading = true;
            state.overlay = Some(Overlay::Remotes(browser));
            return vec![Effect::OpenRemotes];
        }
        _ => {}
    }
    Vec::new()
}

/// The keys of the list of remote sessions: moving, mounting one in the panel or mirroring it,
/// renaming, deleting a session or forgetting its machine, U to update the machine, R to read
/// the list again, and Esc.
fn sessions_key(state: &mut AppState, mut browser: RemoteBrowser, key: &KeyEvent) -> Vec<Effect> {
    let last = browser.choices.len().saturating_sub(1);
    if let Some(selected) = moved(browser.selected, last, key.code) {
        browser.selected = selected;
        browser.error = None;
        return show(state, browser);
    }
    let shift = key.modifiers.contains(crossterm::event::KeyModifiers::SHIFT);
    match key.code {
        KeyCode::Delete | KeyCode::F(8) => ask_delete(state, browser, shift),
        KeyCode::F(2) => ask_rename(state, browser, shift),
        KeyCode::Esc => {
            state.overlay = None;
            Vec::new()
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            browser.loading = true;
            browser.error = None;
            state.overlay = Some(Overlay::Remotes(browser));
            vec![Effect::OpenRemotes]
        }
        KeyCode::Enter => open_choice(state, browser, true),
        KeyCode::Char('m') | KeyCode::Char('M') => open_choice(state, browser, false),
        KeyCode::Char('u') | KeyCode::Char('U') => ask_update(state, browser),
        KeyCode::Char('o') | KeyCode::Char('O') => crate::hosts::open(state),
        _ => show(state, browser),
    }
}

/// Delete or F8 asks before deleting the chosen session, or before forgetting its machine when
/// it has no session or with Shift. The Default session is never deleted.
fn ask_delete(state: &mut AppState, mut browser: RemoteBrowser, forget: bool) -> Vec<Effect> {
    let Some(choice) = browser.choices.get(browser.selected) else { return Vec::new() };
    if choice.session.is_none() || forget {
        state.overlay = Some(Overlay::Confirm(crate::Confirm {
            title: tr!(remote_host_forget_title),
            message: tr!(remote_host_forget_confirm, machine = choice.host_name()),
            purpose: crate::ConfirmPurpose::RemoteHostForget {
                machine: choice.machine.clone(),
                browser: Box::new(browser),
            },
            accept: false,
        }));
        return Vec::new();
    }
    let Some(session) = choice.session.clone() else { return Vec::new() };
    if session == "default" {
        browser.error = Some(format!("{} {}", tr!(remote_session_default_protected), tr!(remote_host_forget_shortcut)));
        return show(state, browser);
    }
    state.overlay = Some(Overlay::Confirm(crate::Confirm {
        title: tr!(remote_session_delete_title),
        message: tr!(remote_session_delete_confirm, session = choice.session_name(), machine = choice.host_name()),
        purpose: crate::ConfirmPurpose::RemoteSessionDelete {
            machine: choice.machine.clone(),
            session,
            browser: Box::new(browser),
        },
        accept: false,
    }));
    Vec::new()
}

/// U asks before updating the chosen machine, which needs a session there to reach it.
pub(crate) fn ask_update(state: &mut AppState, mut browser: RemoteBrowser) -> Vec<Effect> {
    let Some(choice) = browser.choices.get(browser.selected) else { return Vec::new() };
    if choice.session.is_none() {
        browser.error = Some(tr!(remote_host_no_session, machine = choice.host_name()));
        return show(state, browser);
    }
    state.overlay = Some(Overlay::Confirm(crate::Confirm {
        title: tr!(remote_host_update_title),
        message: tr!(remote_host_update_confirm, machine = choice.host_name()),
        purpose: crate::ConfirmPurpose::RemoteHostUpdate {
            machine: choice.machine.clone(),
            browser: Box::new(browser),
        },
        accept: false,
    }));
    Vec::new()
}

/// F2 asks for a new name for the chosen machine, or with Shift for its session.
pub(crate) fn ask_rename(state: &mut AppState, browser: RemoteBrowser, session: bool) -> Vec<Effect> {
    let Some(choice) = browser.choices.get(browser.selected) else { return Vec::new() };
    if choice.identity.is_empty() || (session && choice.session.is_none()) {
        return Vec::new();
    }
    let value = if session { choice.session_name() } else { choice.host_name() };
    state.overlay = Some(Overlay::Prompt(crate::Prompt {
        title: if session { tr!(remote_rename_session) } else { tr!(remote_rename_host) },
        label: tr!(remote_name_label).into(),
        input: crate::LineInput::new(value),
        purpose: crate::PromptPurpose::RemoteName {
            identity: choice.identity.clone(),
            session: if session { choice.session.clone() } else { None },
            original: if session { choice.name.clone() } else { choice.machine.clone() },
            browser: Box::new(browser),
        },
        option_focused: false,
        typed: None,
    }));
    Vec::new()
}

/// Enter mounts the chosen session in the panel, and M mirrors it instead.
pub(crate) fn open_choice(state: &mut AppState, mut browser: RemoteBrowser, mount: bool) -> Vec<Effect> {
    let Some(choice) = browser.choices.get(browser.selected) else { return Vec::new() };
    let Some(session) = choice.session.clone() else {
        browser.error = Some(tr!(remote_host_no_session, machine = choice.host_name()));
        return show(state, browser);
    };
    let (machine, name) = (choice.machine.clone(), choice.name.clone());
    if mount {
        state.overlay = None;
        return vec![Effect::MountRemote { side: browser.side, machine, session, name }];
    }
    state.overlay = Some(Overlay::Remotes(browser));
    mirror(state, machine, session)
}

/// Alt-H: opens the list of remote Borgs, the computers paired here first when there are any.
pub(crate) fn browse(state: &mut AppState) -> Vec<Effect> {
    state.overlay = Some(Overlay::Remotes(RemoteBrowser {
        side: state.active,
        choices: Vec::new(),
        selected: 0,
        loading: true,
        connecting: false,
        error: None,
        clients: None,
        show_clients: !state.agent.computers.is_empty(),
        client_selected: 0,
        deleting: None,
        forgetting: None,
        updating: None,
        from_overview: false,
    }));
    vec![Effect::OpenRemotes]
}

/// Mirrors the remote session a panel shows, or says how to choose one.
pub(crate) fn mirror_mounted(state: &mut AppState) -> Vec<Effect> {
    match state.panels.iter().find_map(|panel| panel.remote_mount.as_ref()) {
        Some(mount) => mirror(state, mount.machine.clone(), mount.session.clone()),
        None => {
            state.notice = Some(tr!(remote_mirror_choose).into());
            Vec::new()
        }
    }
}

pub(crate) fn mirror(state: &mut AppState, machine: String, session: String) -> Vec<Effect> {
    if let Some(Overlay::Remotes(browser)) = state.overlay.as_mut() {
        browser.show_clients = false;
        browser.connecting = true;
        browser.error = None;
    } else {
        let name = state
            .panels
            .iter()
            .filter_map(|panel| panel.remote_mount.as_ref())
            .find(|mount| mount.machine == machine && mount.session == session)
            .map_or_else(|| session.clone(), |mount| mount.name.clone());
        let mut choice = RemoteChoice {
            identity: state.remote_identities.get(&machine).cloned().unwrap_or_default(),
            machine: machine.clone(),
            session: Some(session.clone()),
            name,
            ..Default::default()
        };
        state.remote_names.apply(&mut choice);
        state.overlay = Some(Overlay::Remotes(RemoteBrowser {
            side: state.active,
            choices: vec![choice],
            selected: 0,
            loading: false,
            connecting: true,
            error: None,
            clients: None,
            show_clients: false,
            client_selected: 0,
            deleting: None,
            forgetting: None,
            updating: None,
            from_overview: false,
        }));
    }
    vec![Effect::MirrorRemote { machine, session }]
}

pub(crate) fn deleted(
    state: &mut AppState,
    machine: String,
    session: String,
    result: Result<(), String>,
) -> Vec<Effect> {
    let key = (machine.clone(), session.clone());
    let mut effects = Vec::new();
    if result.is_ok() {
        state.notice = Some(tr!(remote_session_deleted).into());
        for side in Side::ALL {
            if state
                .panel(side)
                .remote_mount
                .as_ref()
                .is_some_and(|mount| mount.machine == machine && mount.session == session)
                && let Some(effect) = unmount(state, side)
            {
                effects.push(effect);
            }
        }
        state.remote_consoles.remove(&key);
        if state.console == (crate::Console::Remote { machine: machine.clone(), session: session.clone() }) {
            state.shell = state.parked_host.take().unwrap_or_else(|| crate::ShellStatus::new(Default::default()));
            state.console = crate::Console::Host;
            state.view = crate::View::Panels;
            effects.push(Effect::UseConsole(crate::Console::Host));
        }
        effects.push(Effect::CloseRemoteConsole { machine: machine.clone(), session: session.clone() });
        if state.failed_remote_console.as_ref() == Some(&key) {
            state.failed_remote_console = None;
            state.remote_console_failure = None;
        }
    }
    if let Some(Overlay::Remotes(browser)) = state.overlay.as_mut() {
        if browser.deleting.as_ref() == Some(&key) {
            browser.deleting = None;
        }
        match result {
            Ok(()) => {
                browser
                    .choices
                    .retain(|choice| choice.machine != machine || choice.session.as_deref() != Some(&session));
                browser.selected = browser.selected.min(browser.choices.len().saturating_sub(1));
                browser.error = None;
                browser.loading = true;
                effects.push(Effect::OpenRemotes);
            }
            Err(error) => browser.error = Some(error),
        }
    } else {
        state.notice = Some(match result {
            Ok(()) => tr!(remote_session_deleted).into(),
            Err(error) => error,
        });
    }
    effects
}

/// How an update of a paired host went, as the Borg that asked for it saw the host come back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostUpdate {
    /// It moved to this version.
    Moved(String),
    /// It runs this version, the latest already.
    Current(String),
}

pub(crate) fn updated(state: &mut AppState, machine: String, result: Result<HostUpdate, String>) -> Vec<Effect> {
    let name = state
        .overlay
        .as_ref()
        .and_then(|overlay| match overlay {
            Overlay::Remotes(browser) => browser.choices.iter().find(|choice| choice.machine == machine),
            _ => None,
        })
        .map_or_else(|| machine.clone(), |choice| choice.host_name().to_owned());
    let outcome = result.map(|update| match update {
        HostUpdate::Moved(version) => tr!(remote_host_updated, machine = name, version = version),
        HostUpdate::Current(version) => tr!(remote_host_current, machine = name, version = version),
    });
    match state.overlay.as_mut() {
        Some(Overlay::Remotes(browser)) if browser.updating.as_ref() == Some(&machine) => {
            browser.updating = None;
            match outcome {
                Ok(notice) => {
                    state.notice = Some(notice);
                    browser.error = None;
                    browser.loading = true;
                    return vec![Effect::OpenRemotes];
                }
                Err(error) => browser.error = Some(error),
            }
        }
        _ => state.notice = Some(outcome.unwrap_or_else(|error| error)),
    }
    Vec::new()
}

pub(crate) fn forgotten(state: &mut AppState, machine: String, result: Result<(), String>) -> Vec<Effect> {
    let mut effects = Vec::new();
    if result.is_ok() {
        let mut consoles = state
            .remote_consoles
            .keys()
            .filter(|(host, _)| host == &machine)
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        for side in Side::ALL {
            if let Some(mount) = state.panel(side).remote_mount.as_ref().filter(|mount| mount.machine == machine) {
                consoles.insert((machine.clone(), mount.session.clone()));
                if let Some(effect) = unmount(state, side) {
                    effects.push(effect);
                }
            }
        }
        if let crate::Console::Remote { machine: host, session } = &state.console
            && host == &machine
        {
            consoles.insert((machine.clone(), session.clone()));
            state.shell = state.parked_host.take().unwrap_or_else(|| crate::ShellStatus::new(Default::default()));
            state.console = crate::Console::Host;
            state.view = crate::View::Panels;
            effects.push(Effect::UseConsole(crate::Console::Host));
        }
        state.remote_consoles.retain(|(host, _), _| host != &machine);
        effects.extend(consoles.into_iter().map(|(machine, session)| Effect::CloseRemoteConsole { machine, session }));
        state.remote_identities.remove(&machine);
        if state.failed_remote_console.as_ref().is_some_and(|(host, _)| host == &machine) {
            state.failed_remote_console = None;
            state.remote_console_failure = None;
        }
        state.notice = Some(tr!(remote_host_forgotten).into());
    }
    if let Some(Overlay::Remotes(browser)) = state.overlay.as_mut() {
        browser.forgetting = None;
        match result {
            Ok(()) => {
                browser.choices.retain(|choice| choice.machine != machine);
                browser.selected = browser.selected.min(browser.choices.len().saturating_sub(1));
                browser.error = None;
            }
            Err(error) => browser.error = Some(error),
        }
        browser.loading = true;
        effects.push(Effect::OpenRemotes);
    } else if let Err(error) = result {
        state.notice = Some(error);
    }
    effects
}

pub(crate) fn connected(state: &mut AppState, result: Result<(), String>) {
    let Some(Overlay::Remotes(browser)) = state.overlay.as_mut() else { return };
    if !browser.connecting {
        return;
    }
    match result {
        Ok(()) => state.overlay = None,
        Err(error) => {
            browser.connecting = false;
            browser.error = Some(error);
        }
    }
}

/// Mount a paired session in one panel; the other remains on this computer.
pub fn mount(state: &mut AppState, side: Side, machine: String, session: String, name: String) -> Vec<Effect> {
    if state.failed_remote_console.as_ref() == Some(&(machine.clone(), session.clone())) {
        state.failed_remote_console = None;
        state.remote_console_failure = None;
    }
    let host = state
        .panel(side)
        .remote_mount
        .as_ref()
        .map_or_else(|| state.panel(side).dir().to_path_buf(), |old| old.host.clone());
    let old = state.panel(side);
    let mut panel = crate::Panel::new(PathBuf::from("/"), old.rows(), old.mode(), old.sort());
    panel.remote_mount = Some(RemoteMount { machine, session, name, host });
    *state.panel_mut(side) = panel;
    vec![state.navigate(side, PathBuf::from("/"), None)]
}

pub fn unmount(state: &mut AppState, side: Side) -> Option<Effect> {
    let mount = state.panel_mut(side).remote_mount.take()?;
    let old = state.panel(side);
    *state.panel_mut(side) = crate::Panel::new(mount.host.clone(), old.rows(), old.mode(), old.sort());
    Some(state.navigate(side, mount.host, None))
}

pub(crate) fn blocked_console_notice(state: &AppState) -> String {
    if let Some(mount) = &state.active_panel().remote_mount
        && state.failed_remote_console.as_ref() == Some(&(mount.machine.clone(), mount.session.clone()))
        && let Some(error) = &state.remote_console_failure
    {
        return error.clone();
    }
    borg_i18n::tr!(docker_command_line_host).into()
}

pub(crate) fn apply_names(state: &mut AppState) {
    let browser = match state.overlay.as_mut() {
        Some(Overlay::Remotes(browser)) => Some(browser),
        Some(Overlay::Prompt(crate::Prompt { purpose: crate::PromptPurpose::RemoteName { browser, .. }, .. })) => {
            Some(browser.as_mut())
        }
        _ => None,
    };
    if let Some(browser) = browser {
        for choice in &mut browser.choices {
            state.remote_names.apply(choice);
        }
    }
}

pub(crate) fn catalog(state: &mut AppState, mut choices: Vec<RemoteChoice>, complete: bool) {
    for choice in &mut choices {
        if !choice.identity.is_empty() {
            state.remote_identities.insert(choice.machine.clone(), choice.identity.clone());
            if let Some(exchange) = choice.info.exchange {
                state.remote_exchanges.insert(choice.identity.clone(), exchange);
            }
        }
        state.remote_names.apply(choice);
    }
    let browser = match state.overlay.as_mut() {
        Some(Overlay::Remotes(browser)) => Some(browser),
        Some(Overlay::Prompt(crate::Prompt { purpose: crate::PromptPurpose::RemoteName { browser, .. }, .. })) => {
            Some(browser.as_mut())
        }
        _ => None,
    };
    if let Some(browser) = browser {
        if browser.loading
            && complete
            && choices.is_empty()
            && browser.clients.as_ref().is_some_and(|clients| !clients.is_empty())
        {
            browser.show_clients = true;
        }
        let selected =
            browser.choices.get(browser.selected).map(|choice| (choice.machine.clone(), choice.session.clone()));
        browser.choices = choices;
        browser.selected = selected
            .and_then(|(machine, session)| {
                browser.choices.iter().position(|choice| choice.machine == machine && choice.session == session)
            })
            .unwrap_or_else(|| browser.selected.min(browser.choices.len().saturating_sub(1)));
        browser.loading = !complete;
    }
}

pub(crate) fn clients(state: &mut AppState, clients: Vec<RemoteClient>) {
    state.agent.computers = clients.iter().map(|client| client.name.clone()).collect();
    let browser = match state.overlay.as_mut() {
        Some(Overlay::Remotes(browser)) => browser,
        Some(Overlay::Prompt(crate::Prompt { purpose: crate::PromptPurpose::RemoteName { browser, .. }, .. })) => {
            browser
        }
        _ => return,
    };
    if browser.clients.is_none() && !browser.loading && browser.choices.is_empty() && !clients.is_empty() {
        browser.show_clients = true;
    }
    let selected = browser
        .clients
        .as_ref()
        .and_then(|clients| clients.get(browser.client_selected))
        .map(|client| client.fingerprint.clone());
    browser.client_selected = selected
        .and_then(|selected| clients.iter().position(|client| client.fingerprint == selected))
        .unwrap_or_else(|| browser.client_selected.min(clients.len().saturating_sub(1)));
    browser.clients = Some(clients);
}

pub(crate) fn computer_key_locked(state: &mut AppState, wrong: bool) {
    let prompting = matches!(&state.overlay, Some(Overlay::Prompt(prompt)) if prompt.purpose == crate::PromptPurpose::ComputerKeyPassword);
    if state.overlay.is_some() && !prompting {
        state.notice = Some(tr!(cloud_key_locked).into());
        return;
    }
    state.overlay = Some(Overlay::Prompt(crate::Prompt {
        title: tr!(cloud_unlock_title),
        label: if wrong { tr!(cloud_unlock_wrong) } else { tr!(cloud_unlock_label) }.into(),
        input: crate::LineInput::default(),
        purpose: crate::PromptPurpose::ComputerKeyPassword,
        option_focused: false,
        typed: None,
    }));
}
