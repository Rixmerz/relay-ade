//! relay: an ADE for goal stacking with Claude Code.

mod board;
mod chat;
mod chat_tools;
mod control;
#[expect(
    dead_code,
    reason = "generated whole by EDS; Relay does not use every token"
)]
mod eds;
mod fonts;
mod hook;
mod intro;
mod milestones;
mod notify;
mod overview;
mod palette;
mod phone;
mod plan;
mod primary;
mod quiet;
mod resume;
mod rewind;
mod rich;
mod session;
mod shift;
mod sidebar;
mod term;
mod theme;
mod themes;
mod todos;
#[cfg(test)]
mod ui_tests;
mod update;
#[cfg(target_os = "linux")]
mod wl_drop;

use eframe::egui;
use relay_core::engine::{Action, Engine, Outcome};
use relay_store::Store;
use session::{Incoming, SessionEvent};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use term::{Launch, Terminal};

const LAST_SESSION: &str = "last_session";
/// Sessions running when Relay last changed them, as comma-separated ids.
const OPEN_SESSIONS: &str = "open_sessions";
/// "1" when sessions that were running at exit relaunch on start.
pub(crate) const REOPEN: &str = "reopen_sessions";
/// "1": desktop notices only when Claude waits on the user.
pub(crate) const NOTIFY_NEEDS_ONLY: &str = "notify_needs_only";
/// A key from `themes::list`.
pub(crate) const THEME: &str = "theme";
/// Context tokens above which Relay sends `/compact` before the next leg;
/// "0" turns it off. Unset means `engine::COMPACT_ABOVE`.
pub(crate) const COMPACT_ABOVE: &str = "compact_above";
/// "0": Relay never asks Claude to take stock of a leg that takes too long.
const TAKE_STOCK: &str = "take_stock";

/// The variable that picks Claude Code's renderer; "0" is the classic one.
const NO_FLICKER: &str = "CLAUDE_CODE_NO_FLICKER";

/// Claude Code's fullscreen renderer (the default for installs first used
/// from May 2026, and saved by `/tui fullscreen` or its prompt) keeps the
/// conversation off the terminal's scrollback, so Relay's scroll bar, search
/// and links see nothing. Relay is itself the terminal, so its sessions run
/// the classic renderer, which this variable forces over a saved `tui`
/// setting. Only a renderer variable already in Relay's environment wins.
fn classic_renderer(has_env: impl Fn(&str) -> bool) -> Option<(&'static str, &'static str)> {
    let chose_env = has_env(NO_FLICKER) || has_env("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN");
    (!chose_env).then_some((NO_FLICKER, "0"))
}

/// "off" when the user turned prompt stacking off; on by default.
pub(crate) const STACKING: &str = "stacking";
const HOOK_FLAG_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// What a session is doing, as the sidebar and top bar show it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SessionState {
    Stopped,
    Idle,
    Working,
    /// Claude waits for the user: a permission prompt or a question.
    NeedsYou,
    /// Held by a usage limit until it resets.
    Limited,
}

impl SessionState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Idle => "Idle",
            Self::Working => "Agent working",
            Self::NeedsYou => "Needs you",
            Self::Limited => "Usage limit",
        }
    }

    pub(crate) fn color(self) -> egui::Color32 {
        match self {
            Self::Stopped | Self::Limited => theme::LINE_FIELD(),
            Self::Idle => theme::MUTED(),
            Self::Working => theme::BATON(),
            Self::NeedsYou => theme::WAITING(),
        }
    }
}

/// When a usage limit names no reset time, try again after this long.
const LIMIT_RETRY_MIN: u32 = 30;

/// Minutes from `now`, in local time, until a usage limit resets.
fn minutes_to(reset: relay_core::transcript::Reset, now: jiff::civil::DateTime) -> Option<u32> {
    let Some((month, day)) = reset.date else {
        let minute = now.hour() as u32 * 60 + now.minute() as u32;
        return Some(relay_core::transcript::minutes_until(reset.minute, minute));
    };
    let (month, day) = (i8::try_from(month).ok()?, i8::try_from(day).ok()?);
    let (hour, minute) = (reset.minute / 60, reset.minute % 60);
    let at = |year| {
        let date = jiff::civil::Date::new(year, month, day).ok()?;
        Some(date.at(i8::try_from(hour).ok()?, i8::try_from(minute).ok()?, 0, 0))
    };
    // A message late in December names a day of January.
    let left = [now.year(), now.year() + 1].into_iter().find_map(|y| {
        let secs = now.duration_until(at(y)?).as_secs();
        (secs > -3600).then_some(secs.max(0))
    })?;
    u32::try_from(left / 60 + 1).ok()
}

/// Quotes a dropped path for the shell when it needs it.
fn shell_quote(path: &str) -> String {
    let plain = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c));
    if plain {
        path.to_string()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

/// A session whose terminal is running.
struct Live {
    terminal: Terminal,
    /// Every write to the terminal goes through here, in order.
    input: session::InputQueue,
    stop_tailer: Arc<AtomicBool>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop_tailer.store(true, Ordering::Relaxed);
    }
}

pub struct App {
    store: Store,
    boards: HashMap<i64, Engine>,
    live: HashMap<i64, Live>,
    selected: Option<i64>,
    tx: Sender<SessionEvent>,
    rx: Receiver<SessionEvent>,
    /// Whether the Relay window has keyboard focus; notifications only go out
    /// while it does not.
    window_focused: bool,
    /// When `ui` last ran. A window on another workspace gets no frames, so
    /// the ticker treats a long gap as "not looking" (notifications go out).
    last_frame: std::time::Instant,
    /// Panels folded away with Ctrl+Shift+B (sidebar) and Ctrl+Shift+G (relay).
    hide_sidebar: bool,
    hide_board: bool,
    /// Focus the terminal on the next frame (after opening a session).
    focus_terminal: bool,
    pub(crate) ui_state: sidebar::SidebarState,
    pub(crate) board_state: board::BoardState,
    error: Option<String>,
    /// A busy flag is waiting out its grace period; keep frames coming to clear it.
    flag_pending: bool,
    /// Sessions where Claude waits for the user, with what it asked.
    needs_you: HashMap<i64, String>,
    /// The failing files the queue already stopped for, by session.
    told_red: HashMap<i64, String>,
    /// Sessions held by a usage limit, and when to pick the work up again.
    /// Wall clock, since `Instant` stands still while the machine sleeps.
    limit_until: HashMap<i64, std::time::SystemTime>,
    pub(crate) palette: palette::PaletteState,
    /// The center shows every session at a glance instead of a terminal.
    pub(crate) overview: bool,
    /// The chat about the sessions, shown in place of the terminal.
    pub(crate) chat: chat::ChatState,
    pub(crate) todos: todos::TodoState,
    /// A second terminal shown beside the selected one.
    pub(crate) split: Option<i64>,
    /// The milestones view replaces the terminal while open.
    pub(crate) milestones_view: milestones::ViewState,
    /// The plans Claude proposed, waiting for the user's approval.
    pub(crate) plans: plan::Pending,
    /// The night shift's report, while it is shown.
    pub(crate) shift_report: Option<shift::Report>,
    /// The phone page's link, once it listens.
    pub(crate) phone_addr: Option<String>,
    pub(crate) update: update::Updater,
    /// For worker threads (gates) to wake the UI when they answer.
    pub(crate) egui_ctx: Option<egui::Context>,
    pub(crate) intro: intro::IntroState,
    /// Requests from `relay ctl`, answered on the UI thread.
    control: Option<std::sync::mpsc::Receiver<control::Request>>,
    /// Paths dropped on the window under Wayland (see wl_drop).
    wl_dropped: Option<std::sync::mpsc::Receiver<Vec<String>>>,
    /// What Relay did, for `relay ctl log`.
    pub(crate) trace: control::Trace,
    /// Prompts typed into a terminal and not yet seen leaving its input box:
    /// (text, when typed or last retried, Enter retries so far).
    unsent: HashMap<i64, (String, std::time::Instant, u8)>,
    /// Actions held while the terminal shows no input box (Claude starting,
    /// or a dialog whose default answer an Enter would pick).
    held: HashMap<i64, Vec<Action>>,
    /// The leg start last recorded for undo, per session: (leg, started at).
    noted: HashMap<i64, (i64, Option<i64>)>,
    /// Boards that could not be read. What is in memory for them is not what
    /// is stored, so it must never be saved over it.
    unread: HashSet<i64>,
    /// Each board as last saved, so an unchanged one is not written again.
    saved: HashMap<i64, Vec<relay_core::engine::Goal>>,
    update_asked: std::time::Instant,
    /// Milestones with a leg that finished during their check.
    pub(crate) recheck: HashSet<i64>,
    /// Milestones whose check failed on files a leg was changing, with the
    /// session each belongs to: checked again once the folder is quiet.
    pub(crate) unsettled: Vec<(i64, i64)>,
    pub(crate) settle_asked: std::time::Instant,
}

/// Path of the running binary for the hook to call. After a rebuild while relay
/// runs, Linux reports the old inode as "<path> (deleted)"; the new binary sits
/// at the plain path, which is the one that works.
fn current_exe_path() -> Option<String> {
    let exe = std::env::current_exe().ok()?.to_string_lossy().into_owned();
    Some(installed_path(&exe).to_string())
}

fn installed_path(exe: &str) -> &str {
    exe.strip_suffix(" (deleted)").unwrap_or(exe)
}

/// The desktop's "open with the default program" command.
pub(crate) const OPENER: &str = if cfg!(target_os = "macos") {
    "open"
} else {
    "xdg-open"
};

/// Opens a file, folder or link with the desktop's default program.
pub(crate) fn open_path(target: &str) {
    match std::process::Command::new(OPENER).arg(target).spawn() {
        // Waited for on a thread, or each one leaves a zombie process.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => log::warn!("cannot open {target}: {e}"),
    }
}

/// A folder's last component, or the whole path when it has none.
pub(crate) fn folder_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

/// Below this window width the sidebar folds into a rail.
const NARROW: f32 = 1000.0;

/// Setting key for a session's terminal font size.
fn font_key(session_id: i64) -> String {
    format!("font_size:{session_id}")
}

/// Overrides where Relay keeps its database, for an isolated test instance.
const DATA_DIR_ENV: &str = "RELAY_DATA_DIR";

/// The folder Relay keeps its database and bundled plugin in.
pub(crate) fn data_base() -> PathBuf {
    // A test instance gets its own folder so it never resumes or rewrites
    // the user's sessions.
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV) {
        return PathBuf::from(dir);
    }
    if cfg!(test) {
        return std::env::temp_dir().join(format!("relay-tests-{}", std::process::id()));
    }
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("relay")
}

fn db_path() -> PathBuf {
    let dir = data_base();
    let made =
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700)
            .create(&dir);
    if let Err(e) = made {
        log::error!("cannot create {}: {e}", dir.display());
    }
    let db = dir.join("relay.db");
    if std::env::var_os(DATA_DIR_ENV).is_some() || db.exists() {
        return db;
    }
    // Relay was called stax: carry an old database over once so projects survive.
    let old = dir.with_file_name("stax").join("stax.db");
    if old.exists()
        && let Err(e) = std::fs::copy(&old, &db)
    {
        log::warn!("cannot migrate {}: {e}", old.display());
    }
    db
}

impl App {
    fn new(store: Store) -> Self {
        let (tx, rx) = channel();
        if let Err(e) = store.reset_interrupted_checks() {
            log::warn!("could not reset interrupted milestone checks: {e}");
        }
        // Show the last session again, but do not launch it: that takes a click.
        let selected = store
            .setting(LAST_SESSION)
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .filter(|id| store.session(*id).ok().flatten().is_some());
        Self {
            store,
            boards: HashMap::new(),
            live: HashMap::new(),
            selected,
            tx,
            rx,
            focus_terminal: false,
            window_focused: true,
            last_frame: std::time::Instant::now(),
            hide_sidebar: false,
            hide_board: false,
            ui_state: Default::default(),
            board_state: Default::default(),
            error: None,
            flag_pending: false,
            needs_you: HashMap::new(),
            told_red: HashMap::new(),
            limit_until: HashMap::new(),
            palette: Default::default(),
            overview: false,
            chat: Default::default(),
            todos: Default::default(),
            split: None,
            milestones_view: Default::default(),
            plans: Default::default(),
            shift_report: None,
            phone_addr: None,
            update: update::Updater::default(),
            egui_ctx: None,
            intro: Default::default(),
            control: None,
            wl_dropped: None,
            trace: control::Trace::default(),
            unsent: HashMap::new(),
            held: HashMap::new(),
            noted: HashMap::new(),
            unread: HashSet::new(),
            saved: HashMap::new(),
            update_asked: std::time::Instant::now(),
            recheck: HashSet::new(),
            unsettled: Vec::new(),
            settle_asked: std::time::Instant::now(),
        }
    }

    pub(crate) fn report<T>(&mut self, r: Result<T, impl std::fmt::Display>) -> Option<T> {
        match r {
            Ok(v) => Some(v),
            Err(e) => {
                log::error!("{e}");
                self.error = Some(e.to_string());
                None
            }
        }
    }

    pub(crate) fn board(&mut self, session_id: i64) -> &mut Engine {
        if !self.boards.contains_key(&session_id) || self.unread.contains(&session_id) {
            self.load_board(session_id);
        }
        self.boards.entry(session_id).or_default()
    }

    /// Reads a board from the database. On failure the session gets an empty
    /// one that is never saved, and the next use tries to read it again.
    fn load_board(&mut self, session_id: i64) {
        let read = self.store.goals(session_id).and_then(|goals| {
            let last = self.store.last_goal_id(session_id)?;
            Ok((goals, last))
        });
        match read {
            Ok((goals, last_id)) => {
                self.saved.insert(session_id, goals.clone());
                let mut board = Engine::new(goals);
                board.reserve_ids(last_id);
                board.compact_above = self.compact_above();
                board.take_stock_after = self.take_stock_after();
                self.unread.remove(&session_id);
                // Legs added while the board could not be read.
                if let Some(meanwhile) = self.boards.remove(&session_id) {
                    for g in meanwhile.goals() {
                        board.push_goal(g.clone());
                    }
                }
                self.boards.insert(session_id, board);
            }
            Err(e) => {
                self.boards.entry(session_id).or_default();
                if self.unread.insert(session_id) {
                    log::error!("cannot read the legs of session {session_id}: {e}");
                    self.error = Some(format!(
                        "Cannot read this session's legs ({e}). They are not changed; Relay keeps trying"
                    ));
                }
            }
        }
    }

    /// Drops everything kept about sessions that no longer exist.
    pub(crate) fn forget_deleted(&mut self) {
        let store = &self.store;
        self.plans
            .retain_sessions(|id| !matches!(store.session(id), Ok(None)));
        let gone: Vec<i64> = self
            .boards
            .keys()
            .copied()
            .filter(|id| matches!(store.session(*id), Ok(None)))
            .collect();
        for id in gone {
            self.live.remove(&id);
            self.boards.remove(&id);
            self.saved.remove(&id);
            self.told_red.remove(&id);
            self.unread.remove(&id);
            self.forget_run(id);
            if self.selected == Some(id) {
                self.selected = None;
            }
        }
    }

    /// Drops what only holds while a session's terminal runs.
    fn forget_run(&mut self, session_id: i64) {
        self.needs_you.remove(&session_id);
        self.limit_until.remove(&session_id);
        self.unsent.remove(&session_id);
        self.held.remove(&session_id);
        self.noted.remove(&session_id);
    }

    /// Every session, as (id, "project / folder / session"), in sidebar order.
    pub(crate) fn all_sessions(&self) -> Vec<(i64, String)> {
        let mut out = Vec::new();
        for p in self.store.projects().unwrap_or_default() {
            for r in self.store.routes(p.id).unwrap_or_default() {
                let folder = folder_of(&r.path);
                for s in self.store.sessions(r.id).unwrap_or_default() {
                    out.push((s.id, format!("{} / {folder} / {}", p.name, s.name)));
                }
            }
        }
        out
    }

    /// Whether prompts typed while Claude works go to the queue (default on).
    pub(crate) fn stacking_on(&self) -> bool {
        self.store.setting(STACKING).ok().flatten().as_deref() != Some("off")
    }

    /// Turns stacking on or off for every session, running ones included.
    pub(crate) fn set_stacking(&mut self, on: bool) {
        let r = self
            .store
            .set_setting(STACKING, if on { "on" } else { "off" });
        self.report(r);
        self.sync_stacking();
    }

    /// Mirrors the setting as the flag file the hook reads. The runtime
    /// folder is emptied on reboot, so this runs at every start too.
    pub(crate) fn sync_stacking(&mut self) {
        let flag = session::runtime_dir().join(hook::STACKING_OFF);
        let r = if self.stacking_on() {
            std::fs::remove_file(&flag).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            })
        } else {
            std::fs::create_dir_all(session::runtime_dir())
                .and_then(|()| std::fs::write(&flag, b""))
        };
        if let Err(e) = r {
            self.error = Some(format!("Cannot switch stacking: {e}"));
        }
    }

    pub(crate) fn state(&mut self, session_id: i64) -> SessionState {
        if !self.is_live(session_id) {
            return SessionState::Stopped;
        }
        if self.needs_you.contains_key(&session_id) {
            return SessionState::NeedsYou;
        }
        if self.limit_until.contains_key(&session_id) {
            return SessionState::Limited;
        }
        if self.board(session_id).is_busy() {
            SessionState::Working
        } else {
            SessionState::Idle
        }
    }

    /// Local clock time a held session resumes at, as "15:05".
    pub(crate) fn resume_time(&self, session_id: i64) -> Option<String> {
        let at = self.limit_until.get(&session_id)?;
        let left = at
            .duration_since(std::time::SystemTime::now())
            .unwrap_or_default();
        let when = jiff::ZonedDateTime::now()
            .checked_add(jiff::SignedDuration::try_from(left).ok()?)
            .ok()?;
        Some(when.strftime("%H:%M").to_string())
    }

    fn any_leg_running(&mut self) -> bool {
        self.live_ids()
            .into_iter()
            .any(|id| self.board(id).doing().is_some())
    }

    /// Records where the running leg started in git, once per start, so it
    /// can be undone later.
    fn note_leg_start(&mut self, session_id: i64) {
        let Some((gid, started)) = self.board(session_id).doing().map(|g| (g.id, g.started_at))
        else {
            return;
        };
        if self.noted.get(&session_id) == Some(&(gid, started)) {
            return;
        }
        self.noted.insert(session_id, (gid, started));
        let Some((_, dir)) = self.store.session_place(session_id).ok().flatten() else {
            return;
        };
        let key = rewind::key(session_id, gid);
        // A leg sent again starts from here, not from its first try: legs
        // that ran in between must not be undone with it.
        let r = match rewind::snapshot(std::path::Path::new(&dir)) {
            Some(mut start) => {
                start.started_at = started;
                self.store.set_setting(&key, &start.to_text())
            }
            None => self.store.delete_setting(&key),
        };
        self.report(r);
    }

    /// Undoes a finished leg in its folder and queues it again.
    pub(crate) fn rewind_leg(&mut self, session_id: i64, goal_id: i64) {
        let start = self
            .store
            .setting(&rewind::key(session_id, goal_id))
            .ok()
            .flatten()
            .and_then(|t| rewind::Start::parse(&t));
        let place = self.store.session_place(session_id).ok().flatten();
        let leg = self
            .board(session_id)
            .goals()
            .iter()
            .find(|g| g.id == goal_id)
            .cloned()
            .unwrap_or_default();
        // A record of another start is some older leg's, not this one's.
        let start = start.filter(|s| s.started_at.is_none() || s.started_at == leg.started_at);
        let (Some(start), Some((_, dir))) = (start, place) else {
            self.error = Some("No starting point was recorded for this leg (not a git folder, or it ran before Relay kept them)".into());
            return;
        };
        if let Some(other) = self.working_in(&dir) {
            self.error = Some(format!(
                "\"{other}\" is working in this folder; stop it before undoing a leg"
            ));
            return;
        }
        match rewind::rewind(std::path::Path::new(&dir), &start, &leg.text) {
            Ok(note) => {
                self.trace
                    .push(session_id, format!("rewound leg {goal_id}: {note}"));
                let actions = self.board(session_id).retry(goal_id);
                self.apply(session_id, actions);
            }
            Err(e) => self.error = Some(format!("Could not undo the leg: {e}")),
        }
    }

    /// A session whose Claude is at work in `dir`, by name.
    /// Two folders of one repository share its commits and files.
    pub(crate) fn working_in(&mut self, dir: &str) -> Option<String> {
        let place_of = |d: &str| {
            let d = std::path::Path::new(d);
            rewind::repo_root(d).unwrap_or_else(|| d.to_path_buf())
        };
        let here = place_of(dir);
        self.live_ids().into_iter().find_map(|id| {
            let place = self.store.session_place(id).ok().flatten()?;
            if !self.board(id).is_busy() || (place.1 != dir && place_of(&place.1) != here) {
                return None;
            }
            Some(self.store.session(id).ok().flatten()?.name)
        })
    }

    /// The context size that makes Relay compact between legs; `None` is off.
    pub(crate) fn compact_above(&self) -> Option<u64> {
        let set = self.store.setting(COMPACT_ABOVE).ok().flatten();
        match set.and_then(|v| v.parse::<u64>().ok()) {
            Some(0) => None,
            Some(n) => Some(n),
            None => Some(relay_core::engine::COMPACT_ABOVE),
        }
    }

    /// Turns compaction between legs on (at the default size) or off, for
    /// every session at once.
    pub(crate) fn set_compact(&mut self, on: bool) {
        let value = if on {
            relay_core::engine::COMPACT_ABOVE
        } else {
            0
        };
        let r = self.store.set_setting(COMPACT_ABOVE, &value.to_string());
        self.report(r);
        let above = self.compact_above();
        for b in self.boards.values_mut() {
            b.compact_above = above;
        }
    }

    /// Seconds of work after which Claude takes stock of a leg; `None` is off.
    pub(crate) fn take_stock_after(&self) -> Option<i64> {
        let set = self.store.setting(TAKE_STOCK).ok().flatten();
        (set.as_deref() != Some("0")).then_some(relay_core::engine::TAKE_STOCK_AFTER)
    }

    /// Turns taking stock on or off, for every session at once.
    pub(crate) fn set_take_stock(&mut self, on: bool) {
        let r = self
            .store
            .set_setting(TAKE_STOCK, if on { "1" } else { "0" });
        self.report(r);
        let after = self.take_stock_after();
        for b in self.boards.values_mut() {
            b.take_stock_after = after;
        }
    }

    /// "Notify only when Claude needs you": finished legs stay silent.
    pub(crate) fn notify_needs_only(&self) -> bool {
        self.store
            .setting(NOTIFY_NEEDS_ONLY)
            .ok()
            .flatten()
            .as_deref()
            == Some("1")
    }

    /// Changes to theme `key` and remembers it.
    pub(crate) fn use_theme(&mut self, ctx: &egui::Context, key: &str) {
        if let Some((palette, light)) = themes::find(&self.store, key) {
            theme::set(ctx, palette, light);
            let r = self.store.set_setting(THEME, key);
            self.report(r);
        }
    }

    /// Notifies on the desktop unless the user is already looking at it.
    fn notify_unless_seen(&self, session_id: i64, title: &str, body: &str) {
        if !self.window_focused || self.selected != Some(session_id) {
            notify::send(title, body);
        }
    }

    pub(crate) fn is_live(&self, session_id: i64) -> bool {
        self.live
            .get(&session_id)
            .is_some_and(|l| !l.terminal.exited())
    }

    /// Selecting a session is the only thing that launches it.
    pub(crate) fn open_session(&mut self, ctx: &egui::Context, session_id: i64) {
        self.selected = Some(session_id);
        quiet::opened(self, session_id);
        self.focus_terminal = true;
        // Picked while chatting: the session is what the user wants to see.
        self.chat.open = false;
        let r = self
            .store
            .set_setting(LAST_SESSION, &session_id.to_string());
        self.report(r);
        if self.is_live(session_id) {
            return;
        }
        self.live.remove(&session_id);
        let Some(Some(s)) = self.report(self.store.session(session_id)) else {
            return;
        };
        let Some(route) = self.report(self.store.route(s.route_id)) else {
            return;
        };
        // Claude only writes a transcript after the first prompt; resuming an
        // id without one exits at once, so a fresh id is started instead.
        let transcript = s.claude_id.as_deref().and_then(session::find_transcript);
        if let Some(t) = &transcript {
            self.settle_interrupted(session_id, t);
        }
        let program = s.claude_id.as_ref().map(|uuid| {
            let flag = if transcript.is_some() {
                "--resume"
            } else {
                "--session-id"
            };
            let mut args = vec![flag.to_string(), uuid.clone()];
            args.extend(sidebar::ClaudeOptions::load(&self.store, session_id).args());
            // With the hook in the global settings, the plugin comes without
            // its own copy, or every prompt would stack twice. The skill and
            // /relay:plan still load.
            let hooks = !intro::installed_globally();
            match hook::bundled_plugin(hooks) {
                Ok(dir) => args.extend(["--plugin-dir".into(), dir.to_string_lossy().into_owned()]),
                Err(e) => log::warn!("relay plugin not loaded, `>>` will not stack: {e}"),
            }
            ("claude".to_string(), args)
        });
        let mut env = HashMap::new();
        env.insert("RELAY_SESSION_ID".into(), session_id.to_string());
        let inbox = session::inbox_path(session_id);
        hook::open_inbox(&inbox);
        env.insert(hook::INBOX_ENV.into(), inbox.to_string_lossy().into_owned());
        // An inherited RELAY_BIN wins, so tests can point the hook at the real binary.
        let bin = std::env::var("RELAY_BIN").ok().or_else(current_exe_path);
        if let Some(bin) = bin {
            env.insert("RELAY_BIN".into(), bin);
        }
        if let Some((k, v)) = classic_renderer(|k| std::env::var_os(k).is_some()) {
            env.insert(k.into(), v.into());
        }
        // Relay compacts between legs: hk may say so to the person, but not
        // send the same turn back to compact again.
        if self.compact_above().is_some() {
            env.insert("HK_COMPACT_MODE".into(), "suggest".into());
        }
        let launch = Launch {
            cwd: PathBuf::from(&route.path),
            program,
            env,
        };
        let Some(mut terminal) = self.report(Terminal::spawn(ctx, launch, session_id as u64))
        else {
            return;
        };
        if let Ok(Some(size)) = self.store.setting(&font_key(session_id)) {
            terminal.font_size = size.parse().unwrap_or(terminal.font_size);
        }
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(uuid) = &s.claude_id {
            session::spawn_tailer(
                session::Tail {
                    session_id,
                    uuid: uuid.clone(),
                    inbox,
                    pid: terminal.pid,
                },
                self.tx.clone(),
                ctx.clone(),
                stop.clone(),
            );
        }
        self.live.insert(
            session_id,
            Live {
                input: session::InputQueue::new(terminal.writer(), terminal.screen_reader()),
                terminal,
                stop_tailer: stop,
            },
        );
        self.remember_open();
    }

    /// The tailer reads a transcript from its end on, so what Claude did since
    /// Relay stopped reading is looked up here: a leg it finished is done, and
    /// is not sent again.
    fn settle_interrupted(&mut self, session_id: i64, transcript: &std::path::Path) {
        let before = self.board(session_id).goals().to_vec();
        let Some(leg) = before.iter().find(|g| g.is_interrupted()) else {
            return;
        };
        let past = session::events_since(transcript, leg.started_at.unwrap_or(0));
        self.board(session_id).settle_interrupted(past);
        self.persist(session_id);
        let done = |g: &relay_core::engine::Goal| {
            g.id == leg.id && g.status == relay_core::engine::GoalStatus::Done
        };
        if self.board(session_id).goals().iter().any(done) {
            self.gate_finished(session_id, &before);
            self.close_hk_requests(session_id, &leg.text, true);
        }
    }

    /// Saves which sessions run now; quitting keeps the last list, which is
    /// what "Reopen sessions on start" relaunches.
    fn remember_open(&mut self) {
        let ids: Vec<String> = self.live_ids().iter().map(i64::to_string).collect();
        let r = self.store.set_setting(OPEN_SESSIONS, &ids.join(","));
        self.report(r);
    }

    /// With the setting on, relaunches the session you were in when Relay
    /// closed, if it was running then. Only that one: launching every
    /// session that ran left the user no say in which to open, and each one
    /// starts a Claude. The others wait in the sidebar for a click.
    fn reopen(&mut self, ctx: &egui::Context) {
        let on = self.store.setting(REOPEN).ok().flatten().as_deref() == Some("1");
        if !on {
            return;
        }
        let was_open = self
            .store
            .setting(OPEN_SESSIONS)
            .ok()
            .flatten()
            .unwrap_or_default();
        let running: Vec<i64> = was_open.split(',').filter_map(|v| v.parse().ok()).collect();
        if let Some(id) = self.selected.filter(|id| running.contains(id)) {
            self.open_session(ctx, id);
        }
    }

    pub(crate) fn close_session(&mut self, session_id: i64) {
        hook::close_inbox(&session::inbox_path(session_id));
        if self.live.remove(&session_id).is_some() {
            self.chat.asks.closed(session_id);
            quiet::touch(self, session_id);
            self.forget_run(session_id);
            self.board(session_id).detach();
            self.persist(session_id);
            self.remember_open();
        }
    }

    /// Runs engine actions on the session's terminal, if it is open. Actions for
    /// a closed terminal are dropped: the engine only emits them while autorun
    /// is on, and autorun turns off when the terminal is gone.
    pub(crate) fn apply(&mut self, session_id: i64, actions: Vec<Action>) {
        self.act(session_id, actions, true);
    }

    /// `mark` tells the hook that plain prompts among `actions` are Relay's
    /// own; actions held earlier were marked already.
    fn act(&mut self, session_id: i64, mut actions: Vec<Action>, mark: bool) {
        // A plain prompt (Pass now) would be stacked back by the hook while
        // Claude is busy; mark it as Relay's own first.
        for a in &actions {
            if let Action::Send(t) = a
                && mark
                && !t.starts_with('/')
                && self.live.contains_key(&session_id)
                && let Err(e) = hook::mark_sent(&session::inbox_path(session_id), t)
            {
                log::warn!("cannot mark the prompt as Relay's: {e}");
            }
        }
        let typing = actions.iter().any(|a| matches!(a, Action::Send(_)));
        // What a dialog refused goes before anything newer.
        self.collect_refused(session_id);
        let no_box = self
            .live
            .get(&session_id)
            .is_some_and(|l| session::input_box(&l.terminal.screen_text()).is_none());
        if typing
            && (no_box || self.held.contains_key(&session_id) || self.unsent_in_box(session_id))
        {
            self.trace.push(
                session_id,
                format!("held until the input box shows {actions:?}"),
            );
            // Stopping a leg starts with Esc, which a dialog must get: it is
            // what turns the dialog down. Only the typing waits.
            let from = actions
                .iter()
                .position(|a| matches!(a, Action::Send(_)))
                .unwrap_or(0);
            let typing = actions.split_off(from);
            if let Some(l) = self.live.get(&session_id) {
                l.input.actions(actions);
            }
            self.held.entry(session_id).or_default().extend(typing);
            self.persist(session_id);
            return;
        }
        if !actions.is_empty() {
            self.trace.push(session_id, format!("actions {actions:?}"));
        }
        if let Some(t) = actions.iter().rev().find_map(|a| match a {
            Action::Send(t) => Some(t.clone()),
            _ => None,
        }) {
            self.unsent
                .insert(session_id, (t, std::time::Instant::now(), 0));
        }
        // Written down first: if Relay ended between the two, the leg would
        // look unsent, and go again without anyone being asked.
        self.note_leg_start(session_id);
        self.persist(session_id);
        if let Some(l) = self.live.get(&session_id) {
            l.input.actions(actions);
        }
    }

    pub(crate) fn persist(&mut self, session_id: i64) {
        let goals = self.board(session_id).goals();
        // Most transcript events change nothing on the board.
        let goals = goals.to_vec();
        if self.unread.contains(&session_id) || self.saved.get(&session_id) == Some(&goals) {
            return;
        }
        let r = self.store.save_goals(session_id, &goals);
        if self.report(r).is_some() {
            self.saved.insert(session_id, goals);
        }
    }

    fn drain_events(&mut self) {
        while let Ok(SessionEvent { session_id, event }) = self.rx.try_recv() {
            self.trace.push(session_id, control::describe(&event));
            let actions = match event {
                Incoming::Transcript(ev) => self.on_transcript(session_id, ev),
                Incoming::Gate(gate) => {
                    self.on_gate(session_id, gate);
                    continue;
                }
                Incoming::Conversation(uuid) => {
                    // The next launch resumes what the terminal shows now.
                    let r = self.store.set_claude_id(session_id, &uuid);
                    self.report(r);
                    continue;
                }
                Incoming::NeedsYou(msg) => {
                    // One notice per wait: Claude repeats its idle prompt.
                    if !self.needs_you.contains_key(&session_id) {
                        self.notify_unless_seen(session_id, "Relay: Claude needs you", &msg);
                    }
                    self.needs_you.insert(session_id, msg);
                    Vec::new()
                }
                Incoming::Stacked(text) => {
                    // Claude puts a blocked prompt back in its input box.
                    if let Some(l) = self.live.get(&session_id) {
                        l.input.clear();
                    }
                    // Stacking from Claude's prompt means "run this next":
                    // the baton passes on its own, no switch to remember.
                    let board = self.board(session_id);
                    let before = board.goals().len();
                    let mut actions = board.add_goal(&text);
                    if board.goals().len() == before {
                        // Already queued: the first copy keeps its place.
                        self.trace
                            .push(session_id, "stacked text already queued; not added".into());
                        continue;
                    }
                    if let Some(id) = board.goals().last().map(|g| g.id) {
                        board.mark_stacked(id);
                    }
                    let board = self.board(session_id);
                    // A queue that stopped for the user waits for their word.
                    let held = board.held_by_red().is_some() || board.held_for_review();
                    if !board.autorun && !held {
                        actions.extend(board.set_autorun(true));
                    }
                    let last = board.goals().last().cloned();
                    let last = last.as_ref();
                    if let Some(g) =
                        last.filter(|g| g.status == relay_core::engine::GoalStatus::Queued)
                    {
                        self.board_state.stacked =
                            Some((session_id, g.id, std::time::Instant::now()));
                    }
                    actions
                }
            };
            self.apply(session_id, actions);
        }
        // A dead terminal cannot receive goals.
        let dead: Vec<i64> = self
            .live
            .iter()
            .filter(|(_, l)| l.terminal.exited())
            .map(|(id, _)| *id)
            .collect();
        for id in dead {
            self.close_session(id);
        }
        // Tell `relay hook` which sessions are mid-turn: input typed there stacks.
        let ids: Vec<i64> = self.live.keys().copied().collect();
        self.flag_pending = false;
        for id in ids {
            let busy = self.board(id).is_busy();
            let flag = hook::busy_flag(&session::inbox_path(id));
            // The hook raises the flag as a prompt goes in, before the transcript
            // shows the turn; give the transcript a few seconds to catch up.
            let age = std::fs::metadata(&flag)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok());
            match (busy, age) {
                (true, None) => {
                    let _ = std::fs::write(&flag, b"");
                }
                (false, Some(age)) if age > HOOK_FLAG_GRACE => {
                    let _ = std::fs::remove_file(&flag);
                }
                (false, Some(_)) => self.flag_pending = true,
                _ => {}
            }
        }
    }

    fn on_transcript(
        &mut self,
        session_id: i64,
        ev: relay_core::transcript::TranscriptEvent,
    ) -> Vec<Action> {
        use relay_core::transcript::TranscriptEvent as E;
        // Claude moved on, so whatever it asked was answered.
        if matches!(
            ev,
            E::ToolEnd { .. } | E::TurnEnd | E::Interrupted | E::UserPrompt(_) | E::CommandDone
        ) {
            self.needs_you.remove(&session_id);
        }
        // Claude took the prompt Relay typed: pressing Enter on it again
        // would submit whatever sits in the box as a second prompt.
        if let E::UserPrompt(p) | E::PromptQueued(p) = &ev
            && self
                .unsent
                .get(&session_id)
                .is_some_and(|(t, _, _)| t.trim() == p.trim())
        {
            self.unsent.remove(&session_id);
        }
        // Before the board hears that the turn is over and sends the next leg.
        if let Some(leg) = self.board(session_id).met_in_turn(&ev)
            && let Some(hk) = milestones::find_hk()
        {
            self.stop_if_red(&hk, session_id, leg);
        }
        // A met verdict on a leg Relay sent: its hk request, if any, is done.
        let met = matches!(ev, E::GoalStatus { met: true, .. });
        let asked = self.chat.asks.is_waiting(session_id).then(|| ev.clone());
        let board = self.board(session_id);
        let before = board.goals().to_vec();
        let was_held = board.held_for_review();
        let doing = board.doing().map(|g| g.id);
        let actions = board.on_event(ev);
        if let Some(ev) = asked {
            let idle = !board.is_busy();
            self.chat.asks.on_event(session_id, &ev, idle);
        }
        let board = self.board(session_id);
        let is_done = |g: &&relay_core::engine::Goal| {
            g.status == relay_core::engine::GoalStatus::Done && !g.checkpoint
        };
        let ended: Vec<(String, bool)> = board
            .goals()
            .iter()
            .filter(is_done)
            .filter(|g| !before.iter().filter(is_done).any(|b| b.id == g.id))
            .map(|g| (g.text.clone(), met && doing == Some(g.id)))
            .collect();
        if let Some(leg) = board.take_stalled() {
            let held = board.goals().iter().any(|g| g.is_interrupted());
            let msg = if board.autorun && !held {
                format!("Set aside a leg Claude can only wait on; the queue goes on: {leg}")
            } else {
                format!("A leg needs you, and the legs after it wait for it: {leg}")
            };
            // Not kept as a "needs you" notice: the `/goal clear` that follows
            // would clear it at once. The card keeps the reason.
            self.notify_unless_seen(session_id, "Relay: Claude needs you", &msg);
        }
        if let Some(leg) = self.board(session_id).take_overran() {
            self.notify_unless_seen(session_id, "Relay: a leg is taking long", &leg);
        }
        let board = self.board(session_id);
        let review = !was_held && board.held_for_review();
        let note = notify::finished(&before, board.goals()).filter(|_| !review);
        let done = relay_core::engine::GoalStatus::Done;
        let any_done = board
            .goals()
            .iter()
            .any(|g| g.status == done && !before.iter().any(|b| b.id == g.id && b.status == done));
        let limited = board.rate_limited().map(str::to_string);
        if limited.is_none() {
            // The user went on by hand before the time was up.
            self.limit_until.remove(&session_id);
        }
        let quiet = self.notify_needs_only();
        if review {
            let last = before.iter().find(|g| Some(g.id) == doing);
            let last = last.map(|g| format!("After: {}", g.text));
            self.notify_unless_seen(
                session_id,
                "Relay: stopped for your review",
                &last.unwrap_or_default(),
            );
        }
        if let Some((title, body)) = note.filter(|_| !self.window_focused && !quiet) {
            notify::send(&title, &body);
        }
        if let Some(msg) = limited.filter(|_| !self.limit_until.contains_key(&session_id)) {
            let now = jiff::ZonedDateTime::now().datetime();
            let wait = relay_core::transcript::parse_reset(&msg)
                .and_then(|r| minutes_to(r, now))
                .unwrap_or(LIMIT_RETRY_MIN);
            let at =
                std::time::SystemTime::now() + std::time::Duration::from_secs(u64::from(wait) * 60);
            self.limit_until.insert(session_id, at);
            let when = self.resume_time(session_id).unwrap_or_default();
            notify::send(
                "Relay: usage limit",
                &format!("The queue resumes at {when}. {msg}"),
            );
        }
        if any_done {
            self.gate_finished(session_id, &before);
        }
        for (leg, met) in ended {
            self.close_hk_requests(session_id, &leg, met);
        }
        actions
    }

    /// Resumes sessions whose usage limit has reset, and stops legs that ran
    /// past their session's time limit.
    fn timers(&mut self, ctx: &egui::Context) {
        self.settled_gates();
        let now = std::time::SystemTime::now();
        let due: Vec<i64> = self
            .limit_until
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            self.limit_until.remove(&id);
            let actions = self.board(id).resume_after_limit();
            self.apply(id, actions);
        }
        let mut next_check = None;
        for l in self.live.values() {
            if let Some(text) = l.terminal.take_copied() {
                ctx.copy_text(text);
            }
        }
        for id in self.live_ids() {
            let limit: u64 = self
                .store
                .setting(&board::limit_key(id))
                .ok()
                .flatten()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let started = self.board(id).doing().and_then(|g| g.started_at);
            let (Some(started), true) = (started, limit > 0) else {
                continue;
            };
            let ran = (relay_core::engine::now_secs() - started).max(0) as u64;
            if ran >= limit * 60 {
                let actions = self.halt(id);
                self.apply(id, actions);
                notify::send(
                    "Relay: leg stopped",
                    &format!("It ran past the {limit} min limit and went back to the queue."),
                );
            } else {
                next_check =
                    Some(next_check.map_or(limit * 60 - ran, |n: u64| n.min(limit * 60 - ran)));
            }
        }
        let limit_wait = self
            .limit_until
            .values()
            .map(|at| at.duration_since(now).unwrap_or_default().as_secs())
            .min();
        if let Some(secs) = next_check.into_iter().chain(limit_wait).min() {
            ctx.request_repaint_after(std::time::Duration::from_secs(secs.clamp(1, 60)));
        }
    }

    /// Types the paths of files dropped on the window into the terminal, for
    /// Claude to read.
    fn drop_files(&mut self, ui: &egui::Ui) {
        let mut dropped: Vec<String> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path())
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_string_lossy().into_owned())
                .collect()
        });
        if let Some(rx) = &self.wl_dropped {
            dropped.extend(rx.try_iter().flatten());
        }
        // A file name can hold a line end or an escape, which the terminal
        // would take as keys.
        let before = dropped.len();
        dropped.retain(|p| !p.chars().any(char::is_control));
        if dropped.len() < before {
            self.error =
                Some("A dropped file has control characters in its name; rename it first".into());
        }
        if dropped.is_empty() {
            return;
        }
        if let Some(l) = self.selected.and_then(|s| self.live.get(&s)) {
            let quoted: Vec<String> = dropped.iter().map(|p| shell_quote(p)).collect();
            l.input.raw(format!("{} ", quoted.join(" ")).as_bytes());
            self.focus_terminal = true;
        }
    }

    /// "project / folder / session" for the selected session.
    fn breadcrumb(&self, session_id: i64) -> Option<(String, String, String)> {
        let s = self.store.session(session_id).ok()??;
        let r = self.store.route(s.route_id).ok()?;
        let p = self
            .store
            .projects()
            .ok()?
            .into_iter()
            .find(|p| p.id == r.project_id)?;
        Some((p.name, folder_of(&r.path), s.name))
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        use egui::RichText;
        use theme::{TEXT, TEXT_2};
        ui.horizontal(|ui| {
            ui.set_height(40.0);
            theme::paint_baton(ui, 22.0);
            // Narrow windows keep the baton mark and give the wordmark's room
            // to the view buttons.
            let compact = ui.available_width() < 760.0;
            if !compact {
                ui.label(
                    RichText::new("Relay")
                        .font(theme::title(15.0))
                        .color(TEXT()),
                );
            }
            ui.add_space(12.0);
            let Some(sid) = self.selected else {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.view_switch(ui, compact);
                });
                return;
            };
            let crumb = self.breadcrumb(sid);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let state = self.state(sid);
                let legs = self
                    .board(sid)
                    .goals()
                    .iter()
                    .filter(|g| !g.checkpoint)
                    .map(|g| (g.status, g.outcome))
                    .collect::<Vec<_>>();
                let text = match (state, self.resume_time(sid)) {
                    (SessionState::Limited, Some(t)) => format!("Usage limit · resumes {t}"),
                    _ => state.label().to_string(),
                };
                let pill = theme::status_pill(ui, &text, state.color());
                if let Some(msg) = self.needs_you.get(&sid) {
                    pill.on_hover_text(msg);
                }
                ui.add_space(8.0);
                update::bar_button(self, ui);
                plan::bar_button(self, ui, compact);
                // The leg dots give way first when the window narrows.
                if ui.available_width() > 560.0 {
                    leg_progress(ui, &legs);
                    ui.add_space(16.0);
                }
                self.view_switch(ui, compact);
                // The path takes what is left and elides, so it never runs
                // under the view buttons.
                ui.add_space(12.0);
                if let Some((p, f, s)) = crumb {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        // Short of room, the session's name is what to keep.
                        let whole = format!("{p} / {f} / {s}");
                        let font = egui::TextStyle::Body.resolve(ui.style());
                        let size = ui.painter().layout_no_wrap(whole.clone(), font, TEXT_2());
                        let fits = size.size().x <= ui.available_width();
                        let shown = if fits { whole.clone() } else { s };
                        let label = egui::Label::new(RichText::new(shown).color(TEXT_2()));
                        ui.add(label.truncate()).on_hover_text(whole);
                    });
                }
            });
        });
    }

    /// Terminal, Milestones or All sessions: the views of the center, always
    /// in sight so none hides behind a shortcut. Laid out right to left.
    fn view_switch(&mut self, ui: &mut egui::Ui, compact: bool) {
        let current = if self.chat.open {
            3
        } else if self.milestones_view.open {
            1
        } else if self.overview {
            2
        } else {
            0
        };
        let views = [
            (3, "Chat", "Ctrl+Shift+J"),
            (2, "All sessions", "Ctrl+Shift+O"),
            (1, "Milestones", "Ctrl+Shift+M"),
            (0, "Terminal", ""),
        ];
        if !compact && ui.button("?").on_hover_text("How Relay works").clicked() {
            intro::open(self);
        }
        if ui
            .button("Search")
            .on_hover_text("Go to a session, run any action or find a past leg (Ctrl+Shift+P)")
            .clicked()
        {
            palette::open(self);
        }
        for (id, label, key) in views {
            let r = ui.selectable_label(current == id, label);
            let r = if key.is_empty() {
                r
            } else {
                r.on_hover_text(key)
            };
            if r.clicked() {
                if (id == 3) != self.chat.open {
                    chat::toggle(self);
                }
                self.milestones_view.open = id == 1;
                self.overview = id == 2;
            }
        }
    }

    fn error_banner(&mut self, ui: &mut egui::Ui) {
        let Some(e) = self.error.clone() else { return };
        egui::Frame::new()
            .fill(theme::RAISED())
            .inner_margin(egui::Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("Error: {e}")).color(theme::BRICK()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(theme::compact_button("Dismiss")).clicked() {
                            self.error = None;
                        }
                    });
                });
            });
    }

    /// Running sessions in tab order: what Ctrl+1..9 and the rail switch between.
    fn live_ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self.live.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    /// App-wide keys, read before the terminal sees the frame's input.
    fn shortcuts(&mut self, ui: &mut egui::Ui) {
        const DIGITS: [egui::Key; 9] = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ];
        let cmd = egui::Modifiers::COMMAND;
        let cmd_shift = cmd | egui::Modifiers::SHIFT;
        let picked = ui.input_mut(|i| DIGITS.iter().position(|k| i.consume_key(cmd, *k)));
        if let Some(id) = picked.and_then(|n| self.live_ids().get(n).copied()) {
            self.open_session(ui.ctx(), id);
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, egui::Key::B)) {
            self.hide_sidebar = !self.hide_sidebar;
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, egui::Key::G)) {
            self.hide_board = !self.hide_board;
        }
        // Ctrl+K alone is the terminal's "delete to end of line".
        if ui.input_mut(|i| i.consume_key(cmd_shift, egui::Key::K)) {
            self.hide_sidebar = false;
            self.ui_state.focus_filter = true;
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, egui::Key::P)) {
            palette::open(self);
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, egui::Key::O)) {
            self.overview = !self.overview;
            self.milestones_view.open = false;
            self.chat.open = false;
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, egui::Key::M)) {
            self.milestones_view.open = !self.milestones_view.open;
            self.overview = false;
            self.chat.open = false;
        }
        if ui.input_mut(|i| i.consume_key(cmd_shift, egui::Key::J)) {
            chat::toggle(self);
        }
        let pass = ui.input_mut(|i| i.consume_key(cmd_shift, egui::Key::Enter));
        if let Some(sid) = self.selected.filter(|s| pass && self.is_live(*s)) {
            let next = self
                .board(sid)
                .goals()
                .iter()
                .find(|g| g.status == relay_core::engine::GoalStatus::Queued && !g.checkpoint)
                .map(|g| g.id);
            if let Some(id) = next {
                let actions = self.board(sid).send_goal_now(id);
                self.apply(sid, actions);
            }
        }
    }

    /// The folded sidebar: one button per running session, and one to unfold.
    fn rail(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        let mut open = None;
        ui.vertical_centered(|ui| {
            let unfold = ui
                .add(egui::Button::new("☰").min_size(egui::vec2(36.0, 32.0)))
                .on_hover_text("Show the sidebar (Ctrl+Shift+B)");
            if unfold.clicked() {
                self.hide_sidebar = false;
            }
            ui.add_space(6.0);
            for (n, id) in self.live_ids().into_iter().enumerate() {
                let name = self
                    .breadcrumb(id)
                    .map(|(_, f, s)| format!("{f} · {s}"))
                    .unwrap_or_default();
                let short: String = name
                    .split(" · ")
                    .last()
                    .unwrap_or("")
                    .chars()
                    .take(2)
                    .collect();
                let selected = self.selected == Some(id);
                let state = self.state(id);
                let r = ui
                    .add(egui::Button::selectable(selected, short).min_size(egui::vec2(36.0, 36.0)))
                    .on_hover_text(format!("{name} · {} (Ctrl+{})", state.label(), n + 1));
                sidebar::paint_state(
                    ui.painter(),
                    r.rect.right_top() + egui::vec2(-5.0, 5.0),
                    state,
                );
                if selected {
                    let rr = r.rect;
                    ui.painter().line_segment(
                        [rr.left_top(), rr.left_bottom()],
                        egui::Stroke::new(3.0, theme::BATON()),
                    );
                }
                if r.clicked() {
                    open = Some(id);
                }
            }
        });
        if let Some(id) = open {
            self.open_session(ui.ctx(), id);
        }
    }

    fn center(&mut self, ui: &mut egui::Ui) {
        if self.chat.open {
            chat::show(self, ui);
            return;
        }
        if self.milestones_view.open {
            milestones::show(self, ui);
            return;
        }
        if self.overview {
            overview::show(self, ui);
            return;
        }
        let split = self
            .split
            .filter(|s| Some(*s) != self.selected && self.is_live(*s));
        self.split = split;
        let Some(other) = split else {
            self.terminal_pane(ui);
            return;
        };
        let gap = 8.0;
        // The row also puts its own space on each side of the line.
        let around = 2.0 * ui.spacing().item_spacing.x;
        let w = (ui.available_width() - gap - around) / 2.0;
        let h = ui.available_height();
        ui.horizontal(|ui| {
            ui.allocate_ui(egui::vec2(w, h), |ui| self.terminal_pane(ui));
            let (line, _) = ui.allocate_exact_size(egui::vec2(gap, h), egui::Sense::hover());
            ui.painter().vline(
                line.center().x,
                line.y_range(),
                egui::Stroke::new(1.0, theme::LINE()),
            );
            ui.allocate_ui(egui::vec2(w, h), |ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        let name = self
                            .breadcrumb(other)
                            .map(|(_, f, s)| format!("{f} · {s}"))
                            .unwrap_or_default();
                        ui.label(egui::RichText::new(name).small().color(theme::TEXT_2()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(theme::compact_button("✕"))
                                .on_hover_text("Close split view")
                                .clicked()
                            {
                                self.split = None;
                            }
                        });
                    });
                    if let Some(l) = self.live.get_mut(&other) {
                        l.terminal.show(ui);
                    }
                });
            });
        });
    }

    fn terminal_pane(&mut self, ui: &mut egui::Ui) {
        let Some(sid) = self.selected else {
            let first = self.store.projects().is_ok_and(|p| p.is_empty());
            if first {
                theme::empty_state(
                    ui,
                    "Start with a project: a folder, and a Claude session that works in it.",
                );
                ui.vertical_centered(|ui| {
                    if ui
                        .add(theme::primary_button("Create your first project"))
                        .clicked()
                    {
                        self.hide_sidebar = false;
                        sidebar::open_new_project(self);
                    }
                });
            } else {
                theme::empty_state(
                    ui,
                    "Pick a session on the left. It launches when you click it.",
                );
            }
            return;
        };
        match self.live.get_mut(&sid) {
            Some(l) if !l.terminal.exited() => {
                let before = l.terminal.font_size;
                let resp = l.terminal.show(ui);
                // Typing in the terminal answers whatever Claude asked.
                if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.needs_you.remove(&sid);
                }
                let after = l.terminal.font_size;
                if after != before {
                    let r = self.store.set_setting(&font_key(sid), &after.to_string());
                    self.report(r);
                }
                // Goals are typed in Claude's own prompt; the plugin hook stacks them.
                if std::mem::take(&mut self.focus_terminal) {
                    resp.request_focus();
                }
            }
            _ => {
                ui.vertical_centered(|ui| {
                    theme::empty_state(ui, "This session is not running.");
                    if ui.add(theme::primary_button("Launch session")).clicked() {
                        self.open_session(ui.ctx(), sid);
                    }
                });
            }
        }
    }
}

/// How long a typed prompt may sit in the input box before Enter is pressed again.
const UNSENT_CHECK: std::time::Duration = std::time::Duration::from_secs(3);
const UNSENT_RETRIES: u8 = 3;

/// How often an open Relay looks whether the daily update check is due.
const UPDATE_ASK: std::time::Duration = std::time::Duration::from_secs(3600);
/// How often the ticker advances the queue when no frame does it.
const TICK: std::time::Duration = std::time::Duration::from_millis(200);
/// A window that drew nothing for this long is not being looked at.
const UNSEEN_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

impl App {
    /// The work that must go on while the window is hidden: a window on
    /// another workspace gets no frames, and without this the queue, the
    /// notifications and `relay ctl` all stopped until someone looked.
    fn tick(&mut self) {
        let still = self.last_frame.elapsed();
        if still > UNSEEN_AFTER {
            self.window_focused = false;
        } else if still > UNSEEN_AFTER / 2
            && self.window_focused
            && let Some(ctx) = &self.egui_ctx
        {
            // Nothing to draw looks the same as hidden: ask for a frame, which
            // only a window on screen gets.
            ctx.request_repaint();
        }
        control::drain(self);
        self.drain_events();
        chat::drain(self);
        if let Some(ctx) = self.egui_ctx.clone() {
            self.timers(&ctx);
        }
        self.resend_stuck();
        self.release_held();
        if self.update_asked.elapsed() > UPDATE_ASK
            && let Some(ctx) = self.egui_ctx.clone()
        {
            self.update_asked = std::time::Instant::now();
            update::check_daily(self, &ctx);
        }
    }

    /// Sends held actions once their terminal shows Claude's input box again.
    fn release_held(&mut self) {
        for sid in self.live_ids() {
            self.collect_refused(sid);
        }
        let ready: Vec<i64> = self
            .held
            .keys()
            .copied()
            .filter(|sid| match self.live.get(sid) {
                Some(l) => {
                    session::input_box(&l.terminal.screen_text()).is_some()
                        && !self.unsent_in_box(*sid)
                }
                None => true,
            })
            .collect();
        for sid in ready {
            if let Some(actions) = self.held.remove(&sid)
                && self.live.contains_key(&sid)
            {
                self.act(sid, actions, false);
            }
        }
    }

    /// Holds what a dialog kept from being typed, before anything held since.
    fn collect_refused(&mut self, sid: i64) {
        let refused = self
            .live
            .get(&sid)
            .map(|l| l.input.take_refused())
            .unwrap_or_default();
        if refused.is_empty() {
            return;
        }
        self.trace
            .push(sid, format!("a dialog opened first; held {refused:?}"));
        self.held.entry(sid).or_default().splice(0..0, refused);
    }

    /// Whether Relay's last prompt still sits in the input box, waiting for
    /// its Enter. Typing something else would erase it.
    fn unsent_in_box(&self, sid: i64) -> bool {
        let (Some((text, _, _)), Some(l)) = (self.unsent.get(&sid), self.live.get(&sid)) else {
            return false;
        };
        session::box_holds(&l.terminal.screen_text(), text)
    }

    /// Stops the running leg. Its prompt may not be typed yet, held by a
    /// dialog or by the user's draft: then it must not be typed at all.
    pub(crate) fn halt(&mut self, sid: i64) -> Vec<Action> {
        let prompt = self.board(sid).doing_prompt();
        let actions = self.board(sid).halt();
        let Some(prompt) = prompt else { return actions };
        self.collect_refused(sid);
        if let Some(held) = self.held.get_mut(&sid) {
            held.retain(|a| !matches!(a, Action::Send(t) if *t == prompt));
            if held.is_empty() {
                self.held.remove(&sid);
            }
        }
        self.unsent
            .retain(|id, (t, _, _)| *id != sid || *t != prompt);
        if let Some(l) = self.live.get(&sid) {
            l.input.cancel(&prompt);
        }
        actions
    }

    /// Presses Enter again on a prompt still sitting in Claude's input box.
    /// A Claude that is still starting up drops the Enter, and the leg then
    /// waits forever for a prompt that was never sent.
    fn resend_stuck(&mut self) {
        let due: Vec<i64> = self
            .unsent
            .iter()
            .filter(|(_, (_, at, _))| at.elapsed() > UNSENT_CHECK)
            .map(|(id, _)| *id)
            .collect();
        for sid in due {
            let Some((text, _, tries)) = self.unsent.remove(&sid) else {
                continue;
            };
            let Some(l) = self.live.get(&sid) else {
                continue;
            };
            let screen = l.terminal.screen_text();
            if !session::box_holds(&screen, &text) {
                // A dialog covers the box; the prompt may still be under it.
                if session::input_box(&screen).is_none() {
                    self.unsent
                        .insert(sid, (text, std::time::Instant::now(), tries));
                }
                continue;
            }
            // Its hooks are still running: the box empties when they end.
            if tries < UNSENT_RETRIES && hook::reached_hook(&session::inbox_path(sid), &text) {
                self.unsent
                    .insert(sid, (text, std::time::Instant::now(), tries + 1));
                continue;
            }
            let head: String = text.chars().take(24).collect();
            if tries >= UNSENT_RETRIES {
                self.trace
                    .push(sid, format!("unsent after {tries} retries: {head}"));
                continue;
            }
            self.trace
                .push(sid, format!("Enter again for unsent prompt: {head}"));
            l.input.enter(&text);
            self.unsent
                .insert(sid, (text, std::time::Instant::now(), tries + 1));
        }
    }

    /// Claude shows a dialog (permission, question) instead of its input box:
    /// typed keys would answer it.
    pub(crate) fn dialog_open(&self, sid: i64) -> bool {
        self.needs_you.contains_key(&sid)
            || self
                .live
                .get(&sid)
                .is_some_and(|l| session::input_box(&l.terminal.screen_text()).is_none())
    }
}

/// Owns the app for eframe and shares it with the ticker thread.
struct Shell(std::sync::Arc<std::sync::Mutex<App>>);

impl eframe::App for Shell {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let mut app = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        eframe::App::ui(&mut *app, ui, frame);
    }

    /// winit closes the Wayland connection after this, while the drop
    /// listener's thread still reads from it. Ending the process here, with
    /// every terminal shut down, leaves no moment for that.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let mut app = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for sid in app.live_ids() {
            hook::close_inbox(&session::inbox_path(sid));
        }
        app.live.clear();
        app.chat = chat::ChatState::default();
        if app.wl_dropped.is_some() {
            std::process::exit(0);
        }
    }
}

/// macOS delivers drops through winit; there is no listener to start.
#[cfg(not(target_os = "linux"))]
fn wayland_drop(_cc: &eframe::CreationContext) -> Option<std::sync::mpsc::Receiver<Vec<String>>> {
    None
}

/// Starts the Wayland drop listener when the window runs on Wayland.
#[cfg(target_os = "linux")]
fn wayland_drop(cc: &eframe::CreationContext) -> Option<std::sync::mpsc::Receiver<Vec<String>>> {
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    let RawDisplayHandle::Wayland(h) = cc.display_handle().ok()?.as_raw() else {
        return None;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    // SAFETY: winit's wl_display lives until the event loop is dropped, and
    // `Shell::on_exit` ends the process before that.
    unsafe { wl_drop::start(h.display.as_ptr(), tx, cc.egui_ctx.clone()) };
    Some(rx)
}

fn start_ticker(app: std::sync::Weak<std::sync::Mutex<App>>) {
    std::thread::spawn(move || {
        while let Some(app) = app.upgrade() {
            app.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .tick();
            drop(app);
            std::thread::sleep(TICK);
        }
    });
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.egui_ctx.is_none() {
            self.egui_ctx = Some(ui.ctx().clone());
        }
        let focused = ui.input(|i| i.viewport().focused.unwrap_or(true));
        // Back at the window after a shift whose queues all stopped: report.
        if focused
            && !self.window_focused
            && self.shift_since().is_some()
            && !self.any_leg_running()
        {
            self.end_shift();
        }
        self.window_focused = focused;
        self.last_frame = std::time::Instant::now();
        self.shortcuts(ui);
        control::drain(self);
        self.drain_events();
        chat::drain(self);
        sidebar::take_picked(self, ui.ctx());
        resume::take_found(self, ui.ctx());
        self.timers(ui.ctx());
        self.drop_files(ui);
        let bar = egui::Frame::new()
            .fill(theme::CANVAS())
            .inner_margin(egui::Margin::symmetric(12, 2));
        egui::Panel::top("top")
            .frame(bar)
            .show(ui, |ui| self.top_bar(ui));
        if self.error.is_some() {
            egui::Panel::top("error")
                .frame(egui::Frame::NONE)
                .show(ui, |ui| self.error_banner(ui));
        }
        let side = egui::Frame::new()
            .fill(theme::SURFACE())
            .inner_margin(egui::Margin::symmetric(10, 4));
        // Side panels scale with the window so the terminal keeps most of it.
        let w = ui.available_width();
        let side_max = (w * 0.24).max(180.0);
        // The board never takes the room the terminal needs: a board wider
        // than what is left would be drawn under the terminal and off the edge.
        let board_max = (w * 0.32).max(260.0).min((w - 56.0 - 320.0).max(200.0));
        // Narrow windows fold the sidebar into a rail of session buttons.
        let rail = w < NARROW || self.hide_sidebar;
        if rail {
            egui::Panel::left("rail")
                .frame(side)
                .resizable(false)
                .exact_size(56.0)
                .show(ui, |ui| self.rail(ui));
        } else {
            egui::Panel::left("sidebar")
                .frame(side)
                .resizable(true)
                .size_range(180.0..=side_max)
                .default_size(230.0_f32.min(side_max))
                .show(ui, |ui| sidebar::show(self, ui));
        }
        if !self.hide_board {
            egui::Panel::right("board")
                .frame(side)
                .resizable(true)
                .size_range(200.0_f32.min(board_max)..=board_max)
                .default_size(320.0_f32.min(board_max))
                .show(ui, |ui| {
                    // The chat is about every session: one's legs say little there.
                    if self.chat.open {
                        todos::show(self, ui);
                    } else {
                        board::show(self, ui);
                    }
                });
        }
        egui::CentralPanel::no_frame()
            .frame(egui::Frame::new().fill(theme::CANVAS()))
            .show(ui, |ui| {
                egui::CentralPanel::no_frame()
                    .frame(
                        egui::Frame::new()
                            .fill(theme::SUNKEN())
                            .inner_margin(egui::Margin::same(8)),
                    )
                    .show(ui, |ui| self.center(ui));
            });
        palette::show(self, ui.ctx());
        plan::dialog(self, ui.ctx());
        shift::dialog(self, ui.ctx());
        intro::show(self, ui.ctx());
        if self.flag_pending {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
        }
        // Delete confirmations and the undo toast expire; keep repainting.
        if self.board_state.undo.is_some() || self.ui_state.armed.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}

/// Room the leg strip leaves for the view buttons and the path to its left.
const LEG_STRIP_RESERVE: f32 = 600.0;

/// "3 of 6 done" and one segment per leg: green only where a check said so.
fn leg_progress(ui: &mut egui::Ui, legs: &[(relay_core::engine::GoalStatus, Option<Outcome>)]) {
    use relay_core::engine::GoalStatus;
    if legs.is_empty() {
        return;
    }
    // The segments share what the view buttons and the path leave, so a long
    // queue thins them instead of running over the wordmark on the left.
    const GAP: f32 = 4.0;
    let budget = (ui.available_width() - LEG_STRIP_RESERVE).max(0.0);
    let width = (budget / legs.len() as f32 - GAP).min(18.0);
    if width >= 2.0 {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            // Laid out right to left, so the last leg is drawn first.
            for (st, outcome) in legs.iter().rev() {
                let color = match st {
                    GoalStatus::Done if outcome.is_some_and(Outcome::is_red) => theme::BRICK(),
                    GoalStatus::Done if *outcome == Some(Outcome::Met) => theme::DONE(),
                    GoalStatus::Done => theme::MUTED(),
                    GoalStatus::Doing => theme::BATON(),
                    GoalStatus::Queued => theme::LINE_FIELD(),
                };
                let (r, _) = ui.allocate_exact_size(egui::vec2(width, 6.0), egui::Sense::hover());
                ui.painter().rect_filled(r, (width / 2.0).min(3.0), color);
            }
        });
    }
    let finished = legs.iter().filter(|(s, _)| *s == GoalStatus::Done).count();
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(format!("{finished} of {} done", legs.len()))
            .small()
            .color(theme::MUTED()),
    );
}

/// An app opened from the Dock or Finder gets launchd's bare PATH, without
/// Homebrew or ~/.local/bin, so `claude` and `hk` would not be found. Take
/// the PATH the user's login shell sets up instead.
#[cfg(target_os = "macos")]
fn login_path() {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let out = std::process::Command::new(shell)
        .args(["-ilc", "printf %s \"$PATH\""])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    if let Ok(o) = out
        && o.status.success()
        && let Ok(path) = String::from_utf8(o.stdout)
        && let Some(path) = path.lines().last().filter(|p| p.contains('/'))
    {
        // SAFETY: called first in main, before any thread starts.
        unsafe { std::env::set_var("PATH", path) };
    }
}

/// A Linux session hands its PATH to the apps it starts.
#[cfg(not(target_os = "macos"))]
fn login_path() {}

/// Takes the lock that keeps a second Relay off this data folder. A folder
/// whose file system has no locks is used without one.
fn lock_instance(dir: &std::path::Path) -> Result<Option<std::fs::File>, String> {
    let path = dir.join("relay.lock");
    let open = std::fs::create_dir_all(dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
    });
    let file = open.map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err("Relay is already running; use its window".into())
        }
        Err(std::fs::TryLockError::Error(e)) => {
            log::warn!("cannot lock {}: {e}", path.display());
            Ok(None)
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("hook") => std::process::exit(hook::run()),
        Some("ctl") => std::process::exit(control::client(&args[1..])),
        Some("chat-tools") => std::process::exit(chat_tools::run(&args[1..])),
        _ => {}
    }
    env_logger::init();
    login_path();
    // Two Relays on one database overwrite each other's boards and both read
    // every inbox. Held until the process ends.
    let _only_one = match lock_instance(&data_base()) {
        Ok(lock) => lock,
        Err(e) => {
            log::error!("{e}");
            notify::send("Relay did not start", &e);
            std::process::exit(1);
        }
    };
    let store = match Store::open(&db_path()) {
        Ok(s) => s,
        Err(e) => {
            log::error!("cannot open database: {e}");
            // Started from the desktop, nobody sees the log.
            notify::send("Relay cannot start", &e.to_string());
            std::process::exit(1);
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 860.0])
            .with_min_inner_size([640.0, 420.0])
            .with_title("Relay")
            .with_app_id("relay")
            .with_icon(std::sync::Arc::new(theme::window_icon())),
        ..Default::default()
    };
    eframe::run_native(
        "relay",
        options,
        Box::new(|cc| {
            theme::install(&cc.egui_ctx);
            if let Some((palette, light)) = themes::find(&store, &themes::current(&store)) {
                theme::set(&cc.egui_ctx, palette, light);
            }
            let mut app = App::new(store);
            app.control = control::serve(cc.egui_ctx.clone());
            app.wl_dropped = wayland_drop(cc);
            app.egui_ctx = Some(cc.egui_ctx.clone());
            app.sync_stacking();
            if app.phone_enabled() {
                app.start_phone();
            }
            update::check_daily(&mut app, &cc.egui_ctx);
            app.reopen(&cc.egui_ctx);
            if !matches!(app.store.setting(intro::SEEN), Ok(Some(_))) {
                intro::open(&mut app);
            }
            let app = std::sync::Arc::new(std::sync::Mutex::new(app));
            start_ticker(std::sync::Arc::downgrade(&app));
            Ok(Box::new(Shell(app)))
        }),
    )
}
