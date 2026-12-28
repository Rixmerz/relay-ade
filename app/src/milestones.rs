//! Milestones (Ctrl+Shift+M): a project's legs grouped into steps, each closed
//! by a gate. Relay organises, hook-n-hooks runs the check and says whether it
//! tested anything (`hk verdict`), and the good-practices rules say how the
//! code is written. A gate never holds the queue: it runs in the background, and a
//! failure only adds a fix leg at the end.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use relay_core::engine::{Goal, GoalStatus};
use relay_core::milestones::{self as ms, Gate, Kind, Outcome, State};
use relay_store::Milestone;

use crate::session::{Incoming, SessionEvent};
use crate::theme::{self, BATON, BRICK, DONE, LINE, LINE_FIELD, MUTED, RAISED, TEXT, TEXT_2};
use crate::{App, notify, rewind, session};

/// Past this a gate counts as not checked, and the milestone moves on.
const GATE_TIMEOUT: Duration = Duration::from_secs(600);
/// How often a check that waits for a quiet folder looks again.
const SETTLE_EVERY: Duration = Duration::from_secs(2);
/// Added to the limit hk gets, so that its own "still running" arrives.
const HK_LAST_WORDS: Duration = Duration::from_secs(15);
const HK_VERIFY: &str = "hk verify";
/// Said where the user sees it: a gate without hk trusts exit codes alone.
const NO_HK: &str = "hook-n-hooks (hk) is not installed: a check only looks at the exit code, so a run without tests passes unnoticed.";

#[derive(Default)]
pub struct ViewState {
    pub open: bool,
    new_name: String,
    /// Draft legs typed under a milestone, by milestone id.
    drafts: HashMap<i64, String>,
    /// Gate command drafts, by milestone id.
    gates: HashMap<i64, String>,
    /// A large goal to ask Claude to plan.
    big_goal: String,
    /// The milestone showing its editors; `None` means the first one not passed.
    expanded: Option<i64>,
    /// The org standards found above a project folder, and when: the view
    /// repaints often, and the walk reads files up to the home folder.
    org: Option<(PathBuf, Instant, Option<ms::OrgStandards>)>,
    /// Whether hk is there, and when Relay looked.
    hk: Option<(Instant, bool)>,
}

impl ViewState {
    fn has_hk(&mut self) -> bool {
        match self.hk {
            Some((at, there)) if at.elapsed() < ORG_FRESH => there,
            _ => {
                let there = find_hk().is_some();
                self.hk = Some((Instant::now(), there));
                there
            }
        }
    }
}

/// How long a found (or missing) org standards block is trusted.
const ORG_FRESH: Duration = Duration::from_secs(5);

/// The org standards block nearest above `dir`, read again every few seconds.
fn org_standards(st: &mut ViewState, dir: &Path) -> Option<ms::OrgStandards> {
    let fresh = st
        .org
        .as_ref()
        .is_some_and(|(d, at, _)| d == dir && at.elapsed() < ORG_FRESH);
    if !fresh {
        let found = ms::find_org_standards(dir, dirs::home_dir().as_deref());
        st.org = Some((dir.to_path_buf(), Instant::now(), found));
    }
    st.org.as_ref().and_then(|(_, _, o)| o.clone())
}

/// The project the view shows: the selected session's, else the first one.
fn current_project(app: &App) -> Option<(i64, String, PathBuf)> {
    let place = app
        .selected
        .and_then(|s| app.store.session_place(s).ok().flatten());
    let (pid, dir) = match place {
        Some(p) => p,
        None => {
            let p = app.store.projects().ok()?.into_iter().next()?;
            let r = app.store.routes(p.id).ok()?.into_iter().next()?;
            (p.id, r.path)
        }
    };
    let name = app
        .store
        .projects()
        .ok()?
        .into_iter()
        .find(|p| p.id == pid)?
        .name;
    Some((pid, name, PathBuf::from(dir)))
}

/// The session new legs of this project go to: the selected one if it is in
/// the project, else the project's first session.
fn target_session(app: &App, project: i64) -> Option<i64> {
    if let Some(s) = app.selected
        && app.store.session_place(s).ok().flatten().map(|p| p.0) == Some(project)
    {
        return Some(s);
    }
    let r = app.store.routes(project).ok()?;
    r.iter()
        .find_map(|r| app.store.sessions(r.id).ok()?.into_iter().next())
        .map(|s| s.id)
}

/// The command a milestone's gate runs, and what kind of check it is.
pub fn gate_command(m: &Milestone, dir: &Path) -> (String, Gate) {
    if let Some(g) = m.gate.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
        let gate = if g == HK_VERIFY {
            Gate::HkVerify
        } else {
            Gate::Own
        };
        return (g.to_string(), gate);
    }
    match ms::default_check(ms::detect(dir), dir) {
        Some(c) => (c.cmd, if c.tests { Gate::Tests } else { Gate::Build }),
        None => (HK_VERIFY.to_string(), Gate::HkVerify),
    }
}

impl App {
    /// Queues a leg in a session and puts it in a milestone.
    pub(crate) fn add_milestone_leg(&mut self, session_id: i64, milestone: i64, text: &str) {
        let before = self.board(session_id).goals().len();
        let actions = self.board(session_id).add_goal(text);
        let goals = self.board(session_id).goals();
        let id = (goals.len() > before)
            .then(|| goals.last().map(|g| g.id))
            .flatten();
        self.apply(session_id, actions);
        if let Some(id) = id {
            let r = self.store.assign_leg(session_id, id, Some(milestone));
            self.report(r);
        }
    }

    /// After legs finish: gates every milestone whose legs are now all done.
    pub(crate) fn gate_finished(&mut self, session_id: i64, before: &[Goal]) {
        let was_done = |id: i64| {
            before
                .iter()
                .any(|g| g.id == id && g.status == GoalStatus::Done)
        };
        let newly: Vec<i64> = self
            .board(session_id)
            .goals()
            .iter()
            .filter(|g| g.status == GoalStatus::Done && !was_done(g.id))
            .map(|g| g.id)
            .collect();
        if newly.is_empty() {
            return;
        }
        // The goals table must hold the new statuses before legs are counted.
        self.persist(session_id);
        let mut seen = Vec::new();
        for id in newly {
            let Ok(Some(m)) = self.store.leg_milestone(session_id, id) else {
                continue;
            };
            if seen.contains(&m) {
                continue;
            }
            seen.push(m);
            let legs = self.store.milestone_legs(m).unwrap_or_default();
            let all_done = legs.iter().all(|l| l.goal.status == GoalStatus::Done);
            if all_done {
                self.start_gate(m, session_id);
            }
        }
    }

    /// Runs the milestone's check on a worker thread; the answer comes back as
    /// [`Incoming::Gate`] for `session_id`, the session a fix leg would go to.
    pub(crate) fn start_gate(&mut self, milestone: i64, session_id: i64) {
        let Ok(Some(m)) = self.store.milestone(milestone) else {
            return;
        };
        if m.state == State::Checking {
            // A leg finished while the check runs, and that check may not
            // have seen its work: check once more when it answers.
            self.recheck.insert(milestone);
            return;
        }
        let Some((_, dir)) = self.store.session_place(session_id).ok().flatten() else {
            return;
        };
        let dir = PathBuf::from(dir);
        let (cmd, gate) = gate_command(&m, &dir);
        // Legs commit their work: without the commit the first one started
        // from, hk would only see the last.
        let base = (gate != Gate::Own)
            .then(|| self.milestone_base(m.id))
            .flatten();
        let r = self
            .store
            .set_milestone_state(m.id, State::Checking, m.fixes, Some(&cmd));
        self.report(r);
        let tx = self.tx.clone();
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let before = rewind::tree(&dir);
            let hk = find_hk();
            let run = Run {
                cmd: &cmd,
                gate,
                base: base.as_deref(),
            };
            let (check, out) = run_gate(hk.as_deref(), run, &dir, GATE_TIMEOUT);
            let moved = before.is_some() && before != rewind::tree(&dir);
            let _ = tx.send(SessionEvent {
                session_id,
                event: Incoming::Gate(GateResult {
                    milestone,
                    moved,
                    check,
                    out,
                }),
            });
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }

    /// The commit the milestone's earliest leg started from, if recorded.
    fn milestone_base(&self, milestone: i64) -> Option<String> {
        let legs = self.store.milestone_legs(milestone).ok()?;
        let first = legs
            .iter()
            .filter(|l| l.goal.started_at.is_some())
            .min_by_key(|l| l.goal.started_at)?;
        let key = rewind::key(first.session_id, first.goal.id);
        let text = self.store.setting(&key).ok().flatten()?;
        Some(rewind::Start::parse(&text)?.head().to_string())
    }

    /// Runs the checks that failed on files another leg was changing, once
    /// nobody works in their folder.
    pub(crate) fn settled_gates(&mut self) {
        // This runs every frame, and asks git.
        if self.unsettled.is_empty() || self.settle_asked.elapsed() < SETTLE_EVERY {
            return;
        }
        self.settle_asked = Instant::now();
        for (milestone, session) in std::mem::take(&mut self.unsettled) {
            let dir = self.store.session_place(session).ok().flatten();
            match dir.and_then(|(_, d)| self.working_in(&d)) {
                Some(_) => self.unsettled.push((milestone, session)),
                None => self.start_gate(milestone, session),
            }
        }
    }

    /// A gate answered: record it, and queue a fix leg when it failed.
    pub(crate) fn on_gate(&mut self, session_id: i64, gate: GateResult) {
        let Ok(Some(m)) = self.store.milestone(gate.milestone) else {
            return;
        };
        if self.recheck.remove(&m.id) {
            let r = self
                .store
                .set_milestone_state(m.id, State::Open, m.fixes, None);
            self.report(r);
            self.start_gate(m.id, session_id);
            return;
        }
        let out = gate.out;
        // The queue went on during the check: what failed may be the next
        // leg's half-written code, and a fix leg would chase it.
        if gate.moved && matches!(out, Outcome::Failed(_)) {
            let place = self.store.session_place(session_id).ok().flatten();
            if place.is_some_and(|(_, d)| self.working_in(&d).is_some()) {
                let note = "Failed while another leg was changing files; it runs again once the folder is quiet.";
                let r = self
                    .store
                    .set_milestone_state(m.id, State::Open, m.fixes, Some(note));
                self.report(r);
                self.unsettled.push((m.id, session_id));
                return;
            }
        }
        let (state, fixes, leg) = ms::after_gate(m.fixes, &out, &m.name, &gate.check);
        let fixes = if state == State::Passed { 0 } else { fixes };
        let note = match &out {
            Outcome::Passed(how) => format!("{} passed{how}", gate.check),
            Outcome::Failed(log) | Outcome::Unverified(log) => log.clone(),
        };
        let r = self
            .store
            .set_milestone_state(m.id, state, fixes, Some(&note));
        self.report(r);
        if let Some(text) = leg {
            self.add_milestone_leg(session_id, m.id, &text);
        }
        let (title, body) = match state {
            State::Passed => ("Relay: milestone passed", format!("{} · {note}", m.name)),
            State::Fixing => (
                "Relay: milestone check failed",
                format!("{}: a fix leg is queued.", m.name),
            ),
            State::NeedsYou => (
                "Relay: milestone needs you",
                format!("{}: still failing after {} fixes.", m.name, ms::MAX_FIXES),
            ),
            _ => (
                "Relay: milestone not checked",
                format!("{}: {note}", m.name),
            ),
        };
        notify::send(title, &body);
    }
}

pub struct GateResult {
    pub milestone: i64,
    /// The files changed while the check ran.
    pub moved: bool,
    pub check: String,
    pub out: Outcome,
}

/// What a gate runs.
#[derive(Clone, Copy)]
struct Run<'a> {
    cmd: &'a str,
    gate: Gate,
    /// The commit `hk verify` compares with.
    base: Option<&'a str>,
}

/// Runs a milestone's check, and gives the command that answered with what it
/// said. hk runs it when there is one, and also says whether anything was
/// tested; without it the command runs as is, and its exit code is all there is.
fn run_gate(hk: Option<&Path>, run: Run, dir: &Path, limit: Duration) -> (String, Outcome) {
    let Run { cmd, gate, base } = run;
    let Some(hk) = hk else {
        if gate == Gate::HkVerify {
            let why = format!("{NO_HK} This project has no other check.");
            return (cmd.into(), Outcome::Unverified(why));
        }
        let (code, printed) = run_command(shell(cmd), cmd, dir, limit);
        return (cmd.into(), ms::outcome(code, gate, &printed));
    };
    let ask = |args: &[&str]| ask_verdict(hk, args, gate, dir, limit);
    let usual = match (gate, base) {
        (Gate::HkVerify, Some(base)) => ask(&["--base", base]),
        (Gate::HkVerify, None) => ask(&[]),
        _ => ask(&["--run", cmd]),
    };
    // The usual command tests one of the languages of a repository. What the
    // milestone changed in the others is checked too.
    if let (Gate::Tests, Outcome::Passed(_), Some(base)) = (gate, &usual, base)
        && let failed @ Outcome::Failed(_) = ask(&["--base", base])
    {
        return (format!("{HK_VERIFY} --base {base}"), failed);
    }
    (cmd.into(), usual)
}

fn ask_verdict(hk: &Path, args: &[&str], gate: Gate, dir: &Path, limit: Duration) -> Outcome {
    let mut c = Command::new(hk);
    let secs = limit.as_secs().to_string();
    c.arg("verdict").arg(dir).args(args);
    c.args(["--timeout", secs.as_str()]);
    let (_, printed) = run_command(c, "hk verdict", dir, limit + HK_LAST_WORDS);
    ms::hk_outcome(gate, &printed).unwrap_or_else(|| {
        let said = printed.lines().next().unwrap_or("it said nothing");
        let hk = hk.display();
        Outcome::Unverified(format!("Not checked: update hook-n-hooks ({hk}: {said})"))
    })
}

/// The window waits for these answers, which hk reads from its own files.
const ASK_LIMIT: Duration = Duration::from_secs(2);

/// Asks hk something it answers at once, with `input` on its stdin. `None`
/// when it did not end in time; an hk without the command says so at once.
pub(crate) fn ask_hk(
    hk: &Path,
    dir: &Path,
    args: &[&str],
    input: &str,
    limit: Duration,
) -> Option<String> {
    let mut child = Command::new(hk)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // On its own thread: a long input fills the pipe of an hk that does not
    // read. Dropped after writing, since hk reads to the end.
    if let Some(mut to) = child.stdin.take() {
        let input = input.to_string();
        std::thread::spawn(move || std::io::Write::write_all(&mut to, input.as_bytes()));
    }
    let (out, closed) = collect(child.stdout.take());
    let start = Instant::now();
    let ended = loop {
        match child.try_wait() {
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(5)),
            Ok(Some(_)) => break true,
            _ => break false,
        }
    };
    if !ended {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let _ = closed.recv_timeout(limit);
    let out = out.lock().unwrap_or_else(PoisonError::into_inner);
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
thread_local! {
    /// The hk of the test on this thread.
    pub(crate) static TEST_HK: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// The hk to ask: `HK_BIN`, else the one whose hooks run in the sessions
/// (it leaves its path at the start of each), else the one on `PATH`. The
/// plugin keeps its own copy, which is on no `PATH` but Claude's.
pub(crate) fn find_hk() -> Option<PathBuf> {
    let named = std::env::var_os("HK_BIN").map(PathBuf::from);
    // A test must not depend on what the machine it runs on has installed.
    #[cfg(test)]
    let named = TEST_HK.with_borrow(Clone::clone).or(named);
    if cfg!(test) {
        return named;
    }
    let data = std::env::var_os("HK_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(dirs::data_dir()?.join("hk")));
    let noted = data
        .and_then(|d| std::fs::read_to_string(d.join("bin-path")).ok())
        .map(|t| PathBuf::from(t.trim()));
    let path = std::env::var_os("PATH").unwrap_or_default();
    [named, noted]
        .into_iter()
        .flatten()
        .chain(std::env::split_paths(&path).map(|d| d.join("hk")))
        .find(|p| p.is_file())
}

fn shell(cmd: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", cmd]);
    c
}

fn run_command(mut c: Command, cmd: &str, dir: &Path, limit: Duration) -> (Option<i32>, String) {
    // Its own process group, so a timeout kills what hk started too.
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    c.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => return (None, format!("could not start `{cmd}`: {e}")),
    };
    // Both pipes are read on their own threads so a chatty command cannot
    // fill one and stall.
    let (out, out_done) = collect(child.stdout.take());
    let (err, err_done) = collect(child.stderr.take());
    let start = Instant::now();
    let (code, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (status.code(), false),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(100)),
            r => {
                let _ = child.kill();
                break (None, r.is_ok());
            }
        }
    };
    // What the command left behind (a server, a watcher) keeps the pipes
    // open, and waiting for them to close could take for ever.
    let _ = Command::new("kill")
        // `--` so the negative pid (the group) is not read as an option.
        .args(["-s", "KILL", "--", &format!("-{}", child.id())])
        .stderr(Stdio::null())
        .status();
    let _ = child.wait();
    let last_words = Instant::now() + PIPE_GRACE;
    for done in [out_done, err_done] {
        let _ = done.recv_timeout(last_words.saturating_duration_since(Instant::now()));
    }
    let text = |b: &Mutex<Vec<u8>>| {
        String::from_utf8_lossy(&b.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    };
    let mut text = text(&out) + &text(&err);
    if timed_out {
        text.push_str(&format!("\ntimed out after {} s", limit.as_secs()));
    }
    (code, text)
}

/// Time for a finished command's last output to arrive.
const PIPE_GRACE: Duration = Duration::from_secs(2);
/// Output kept per pipe; past it the oldest half goes, since errors come last.
const OUTPUT_MAX: usize = 4 * 1024 * 1024;

/// Reads a pipe on its own thread. The receiver hears once it closed.
fn collect(
    pipe: Option<impl Read + Send + 'static>,
) -> (Arc<Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>) {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let (closed, done) = std::sync::mpsc::channel();
    let into = kept.clone();
    std::thread::spawn(move || {
        let mut chunk = [0; 8192];
        if let Some(mut pipe) = pipe {
            while let Ok(n @ 1..) = pipe.read(&mut chunk) {
                let mut all = into.lock().unwrap_or_else(PoisonError::into_inner);
                all.extend_from_slice(&chunk[..n]);
                if all.len() > OUTPUT_MAX {
                    all.drain(..OUTPUT_MAX / 2);
                }
            }
        }
        let _ = closed.send(());
    });
    (kept, done)
}

impl App {
    /// A turn that met a leg's `/goal` is over. The evaluator only reads what
    /// Claude said; hk ran the tests, and may have let the turn end on red:
    /// then the queue stops here, once for each state of the files.
    pub(crate) fn stop_if_red(&mut self, hk: &Path, session_id: i64, leg: i64) {
        let Ok(Some(s)) = self.store.session(session_id) else {
            return;
        };
        let (Some(claude), Ok(Some((_, dir)))) =
            (s.claude_id, self.store.session_place(session_id))
        else {
            return;
        };
        let args = ["verdict", ".", "--last", "--session", &claude];
        let Some(red) = ask_hk(hk, Path::new(&dir), &args, "", ASK_LIMIT)
            .and_then(|printed| ms::left_red(&printed))
        else {
            return;
        };
        let why = format!("Met, but `{}` fails", red.check);
        if self.told_red.insert(session_id, red.tree.clone()) == Some(red.tree) {
            // The user chose to go on: the queue does, but the card says it.
            self.board(session_id).mark_red(leg, &why);
            return;
        }
        self.board(session_id).stop_after(leg, &why);
        let msg = format!("{why}. The legs after it wait: send it again, or go on anyway.");
        // With the queue hidden, a focused window shows nothing of this.
        if self.hide_board {
            crate::notify::send("Relay: the tests fail", &msg);
        } else {
            self.notify_unless_seen(session_id, "Relay: the tests fail", &msg);
        }
    }

    /// A leg is done: closes the hk requests its prompt opened, on a worker
    /// thread. One that went as a plain prompt (not `met`) only closes the copy
    /// Relay held: hk recorded it again when it reached Claude. Best effort:
    /// without `hk`, or on any failure, the queue goes on and the reason is
    /// only logged.
    pub(crate) fn close_hk_requests(&mut self, session_id: i64, leg: &str, met: bool) {
        let Some(hk) = find_hk() else {
            return;
        };
        let Ok(Some(s)) = self.store.session(session_id) else {
            return;
        };
        let (Some(claude), Ok(Some((_, dir)))) =
            (s.claude_id, self.store.session_place(session_id))
        else {
            return;
        };
        let done: Vec<(String, i64)> = self
            .board(session_id)
            .goals()
            .iter()
            .filter(|g| g.status == GoalStatus::Done && !g.checkpoint)
            .map(|g| (g.text.clone(), g.finished_at.unwrap_or(0)))
            .collect();
        let leg = leg.to_string();
        std::thread::spawn(move || {
            close_requests(&hk, Path::new(&dir), &claude, (&leg, met), &done);
        });
    }
}

fn close_requests(
    hk: &Path,
    dir: &Path,
    session: &str,
    (leg, met): (&str, bool),
    done: &[(String, i64)],
) {
    let hk = |args: &[&str]| {
        Command::new(hk)
            .arg("requests")
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .output()
    };
    let list = match hk(&["list", "--json"]) {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        Ok(o) => {
            log::warn!(
                "hk requests list failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            );
            return;
        }
        Err(e) => {
            log::warn!("could not run hk requests list: {e}");
            return;
        }
    };
    let mut open = relay_core::requests::open_requests(&list, session);
    open.retain(|r| met || r.held);
    let done: Vec<(&str, i64)> = done.iter().map(|(t, at)| (t.as_str(), *at)).collect();
    let evidence = if met {
        relay_core::requests::evidence(leg)
    } else {
        "relay: sent to Claude as a prompt".to_string()
    };
    for id in relay_core::requests::completed_by(&open, leg, &done) {
        let id = id.to_string();
        match hk(&["done", id.as_str(), "--evidence", evidence.as_str()]) {
            Ok(o) if o.status.success() => log::info!("closed hk request #{id}: {evidence}"),
            Ok(o) => log::warn!(
                "hk requests done {id} failed: {}",
                String::from_utf8_lossy(&o.stdout).trim()
            ),
            Err(e) => log::warn!("could not run hk requests done {id}: {e}"),
        }
    }
}

fn state_label(s: State) -> &'static str {
    match s {
        State::Open => "Open",
        State::Checking => "Checking…",
        State::Passed => "Passed",
        State::Fixing => "Fix queued",
        State::NeedsYou => "Needs you",
        State::Unverified => "Not checked",
    }
}

/// The station marker on the track: a diamond, filled once passed. Its shape
/// and label carry the state too, not only its color.
fn paint_marker(painter: &egui::Painter, c: egui::Pos2, s: State) {
    let r = 7.0;
    let pts = vec![
        c + egui::vec2(0.0, -r),
        c + egui::vec2(r, 0.0),
        c + egui::vec2(0.0, r),
        c + egui::vec2(-r, 0.0),
    ];
    let (fill, stroke) = match s {
        State::Passed => (DONE(), DONE()),
        State::Checking => (BATON(), BATON()),
        State::Fixing => (egui::Color32::TRANSPARENT, BATON()),
        State::NeedsYou => (BRICK(), BRICK()),
        State::Unverified => (egui::Color32::TRANSPARENT, MUTED()),
        State::Open => (RAISED(), LINE_FIELD()),
    };
    painter.add(egui::Shape::convex_polygon(
        pts,
        fill,
        egui::Stroke::new(1.5, stroke),
    ));
}

/// The good-practices rules installed for the user or in the project. Which
/// ones fit a project is for their installer to know.
fn installed_rules(claude_dir: Option<PathBuf>, project: &Path) -> Vec<String> {
    let roots = [claude_dir, Some(project.join(".claude"))];
    let mut names: Vec<String> = roots
        .into_iter()
        .flatten()
        .filter_map(|r| std::fs::read_dir(r.join("rules/good-practices")).ok())
        .flatten()
        .flatten()
        .filter_map(|f| f.file_name().into_string().ok())
        .filter(|f| f.ends_with(".md"))
        .collect();
    names.sort();
    names.dedup();
    names
}

enum Act {
    Template,
    Migration,
    AskPlan(String),
    Add(String),
    Delete(i64),
    Check(i64),
    AddLeg(i64, String),
    SetGate(i64, String),
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let Some((pid, pname, dir)) = current_project(app) else {
        header(ui, "Milestones", None);
        theme::empty_state(
            ui,
            "No projects yet. Create a project to plan its milestones.",
        );
        return;
    };
    let kind = ms::detect(&dir);
    header(ui, &format!("Milestones · {pname}"), Some(kind));
    let list = app.store.milestones(pid).unwrap_or_default();
    let mut act = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.label(
            RichText::new(
                "Legs grouped into steps. When every leg of a step is done, Relay runs the project's check in the background. The queue keeps going, and a failed check adds one leg to fix it.",
            )
            .color(TEXT_2()),
        );
        ui.add_space(4.0);
        rules_line(ui, &dir);
        if !app.milestones_view.has_hk() {
            ui.label(RichText::new(NO_HK).small().color(TEXT_2()));
        }
        if let Some(org) = org_standards(&mut app.milestones_view, &dir) {
            org_line(ui, &org);
        }
            ui.add_space(8.0);
            ask_plan_row(ui, &mut app.milestones_view, &mut act);
            ui.add_space(12.0);
            if list.is_empty() {
                empty(ui, kind, &mut act);
            }
            let active = app
                .milestones_view
                .expanded
                .or_else(|| list.iter().find(|m| m.state != State::Passed).map(|m| m.id));
            for (i, m) in list.iter().enumerate() {
                let legs = app.store.milestone_legs(m.id).unwrap_or_default();
                let ctx = Station {
                    expanded: active == Some(m.id),
                    m,
                    legs: &legs,
                    last: i + 1 == list.len(),
                    check: gate_command(m, &dir).0,
                };
                station(ui, &mut app.milestones_view, &ctx, &mut act);
            }
            if !list.is_empty() {
                ui.add_space(8.0);
                add_row(ui, &mut app.milestones_view, &mut act);
            }
        });
    let Some(a) = act else { return };
    match a {
        Act::Template => {
            for name in kind.template() {
                let r = app.store.add_milestone(pid, name);
                app.report(r);
            }
        }
        Act::Migration => {
            for name in ms::MIGRATION {
                let r = app.store.add_milestone(pid, name);
                app.report(r);
            }
        }
        Act::AskPlan(goal) => {
            if let Some(s) = target_session(app, pid) {
                let actions = app.board(s).add_goal(&crate::plan::ask_prompt(goal.trim()));
                app.apply(s, actions);
            }
        }
        Act::Add(name) => {
            let r = app.store.add_milestone(pid, name.trim());
            app.report(r);
        }
        Act::Delete(id) => {
            let r = app.store.delete_milestone(id);
            app.report(r);
        }
        Act::Check(id) => {
            if let Some(s) = target_session(app, pid) {
                app.start_gate(id, s);
            }
        }
        Act::AddLeg(id, text) => {
            if let Some(s) = target_session(app, pid) {
                for leg in relay_core::engine::split_goals(&text) {
                    app.add_milestone_leg(s, id, &leg);
                }
            }
        }
        Act::SetGate(id, gate) => {
            let g = gate.trim();
            let r = app
                .store
                .set_milestone_gate(id, (!g.is_empty()).then_some(g));
            app.report(r);
        }
    }
}

fn header(ui: &mut egui::Ui, title: &str, kind: Option<Kind>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(theme::title(15.0)).color(TEXT()));
        if let Some(k) = kind {
            ui.label(RichText::new(k.label()).small().color(TEXT_2()));
        }
    });
    ui.add_space(6.0);
}

fn rules_line(ui: &mut egui::Ui, dir: &Path) {
    let rules = installed_rules(session::claude_dir(), dir);
    let title = match rules.len() {
        0 => "Good practices: not installed, neither for you nor in this project".to_string(),
        1 => "Good practices: 1 rule file".to_string(),
        n => format!("Good practices: {n} rule files"),
    };
    let title = RichText::new(title).small().color(TEXT_2());
    if rules.is_empty() {
        ui.label(title);
        return;
    }
    // Folded: dozens of names would push the milestones off the screen.
    egui::CollapsingHeader::new(title)
        .id_salt("rules")
        .show_unindented(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for f in rules {
                    ui.label(RichText::new(f).small().monospace().color(TEXT()));
                }
            });
        });
}

/// The organization standards layer, from a `CLAUDE.md` above the project.
fn org_line(ui: &mut egui::Ui, org: &ms::OrgStandards) {
    let name = if org.name.is_empty() {
        String::new()
    } else {
        format!(": {}", org.name)
    };
    let n = org.requirements;
    let plural = if n == 1 { "" } else { "s" };
    ui.label(
        RichText::new(format!(
            "Organization standards{name} \u{2014} {n} requirement{plural} ({})",
            org.path.display()
        ))
        .small()
        .color(TEXT_2()),
    )
    .on_hover_text("A block in a CLAUDE.md above the project folder: Claude loads it, and it is never committed");
}

/// "Ask Claude for a plan": a large goal goes to Claude as a planning leg;
/// its answer comes back as a draft to approve (see `plan`).
fn ask_plan_row(ui: &mut egui::Ui, st: &mut ViewState, act: &mut Option<Act>) {
    ui.horizontal(|ui| {
        let field = theme::field(
            ui,
            egui::TextEdit::singleline(&mut st.big_goal)
                .hint_text("A large goal, e.g. migrate the API from Express to Axum")
                .desired_width(ui.available_width() - 170.0),
        );
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ask = ui
            .add_enabled(
                !st.big_goal.trim().is_empty(),
                egui::Button::new("Ask Claude for a plan"),
            )
            .on_hover_text(
                "Claude splits it into milestones and legs; you approve before anything queues",
            )
            .clicked();
        if (ask || enter) && !st.big_goal.trim().is_empty() {
            *act = Some(Act::AskPlan(std::mem::take(&mut st.big_goal)));
        }
    });
}

fn empty(ui: &mut egui::Ui, kind: Kind, act: &mut Option<Act>) {
    theme::empty_state(
        ui,
        "No milestones yet. Start from the usual path for this kind of project.",
    );
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(kind.template().join("  →  ")).color(TEXT_2()));
        ui.add_space(8.0);
        if ui.add(theme::primary_button("Use this path")).clicked() {
            *act = Some(Act::Template);
        }
        ui.add_space(6.0);
        if ui
            .button("Use the migration path")
            .on_hover_text(ms::MIGRATION.join("  →  "))
            .clicked()
        {
            *act = Some(Act::Migration);
        }
    });
}

struct Station<'a> {
    expanded: bool,
    m: &'a Milestone,
    legs: &'a [relay_store::MilestoneLeg],
    last: bool,
    check: String,
}

fn station(ui: &mut egui::Ui, st: &mut ViewState, s: &Station, act: &mut Option<Act>) {
    let m = s.m;
    let done = s
        .legs
        .iter()
        .filter(|l| l.goal.status == GoalStatus::Done)
        .count();
    let total = s.legs.len();
    let top = ui.cursor().min;
    ui.horizontal(|ui| {
        ui.add_space(28.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let fold = if s.expanded { "▾" } else { "▸" };
                let name = ui
                    .add(
                        egui::Label::new(
                            RichText::new(format!("{} {fold}", m.name))
                                .font(theme::title(14.0))
                                .color(TEXT()),
                        )
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Show or hide its check and the field for a new leg");
                if name.clicked() {
                    st.expanded = if s.expanded { Some(-1) } else { Some(m.id) };
                }
                ui.label(RichText::new(state_label(m.state)).small().color(TEXT_2()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    crate::sidebar::more_button(ui, |ui| {
                        if ui.button("Check now").clicked() {
                            *act = Some(Act::Check(m.id));
                        }
                        ui.separator();
                        if ui
                            .button(RichText::new("Delete milestone").color(BRICK()))
                            .clicked()
                        {
                            *act = Some(Act::Delete(m.id));
                        }
                    });
                    if total > 0 {
                        ui.label(
                            RichText::new(format!("{done}/{total} legs"))
                                .monospace()
                                .color(MUTED()),
                        );
                    }
                });
            });
            if total > 0 {
                let w = ui.available_width();
                let (bar, _) = ui.allocate_exact_size(egui::vec2(w, 4.0), egui::Sense::hover());
                ui.painter().rect_filled(bar, 2.0, LINE());
                let mut fill = bar;
                fill.set_width(w * done as f32 / total as f32);
                ui.painter().rect_filled(fill, 2.0, DONE());
            }
            for l in s.legs {
                let (mark, color) = match l.goal.status {
                    GoalStatus::Done => (crate::board::ending(&l.goal).mark, TEXT_2()),
                    GoalStatus::Doing => ("▶", TEXT()),
                    GoalStatus::Queued => ("·", TEXT()),
                };
                ui.add(
                    egui::Label::new(RichText::new(format!("{mark} {}", l.goal.text)).color(color))
                        .truncate(),
                );
            }
            if let Some(note) = m.note.as_deref().filter(|_| m.state != State::Open) {
                let color = if matches!(m.state, State::NeedsYou | State::Fixing) {
                    TEXT()
                } else {
                    MUTED()
                };
                ui.add(
                    egui::Label::new(RichText::new(note).monospace().size(11.5).color(color))
                        .truncate(),
                )
                .on_hover_text(note);
            }
            if s.expanded {
                gate_row(ui, st, m, &s.check, act);
                leg_row(ui, st, m.id, act);
            }
        });
    });
    let bottom = ui.cursor().min.y;
    let x = top.x + 12.0;
    let painter = ui.painter();
    let marker = egui::pos2(x, top.y + 10.0);
    if !s.last {
        painter.vline(
            x,
            (marker.y + 8.0)..=(bottom + 12.0),
            egui::Stroke::new(2.0, LINE_FIELD()),
        );
    }
    paint_marker(painter, marker, m.state);
    ui.add_space(16.0);
}

fn gate_row(
    ui: &mut egui::Ui,
    st: &mut ViewState,
    m: &Milestone,
    check: &str,
    act: &mut Option<Act>,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Check").small().color(TEXT_2()));
        let saved = m.gate.as_deref().unwrap_or("");
        // The draft lives only while it is typed: kept longer, it would hide
        // and then overwrite a gate set elsewhere.
        let draft = st.gates.entry(m.id).or_insert_with(|| saved.to_string());
        let field = theme::field(
            ui,
            egui::TextEdit::singleline(draft)
                .hint_text(check)
                .font(egui::TextStyle::Monospace)
                .desired_width(260.0),
        );
        if field.lost_focus() && draft.trim() != saved.trim() {
            *act = Some(Act::SetGate(m.id, draft.clone()));
        }
        if !field.has_focus() {
            st.gates.remove(&m.id);
        }
    })
    .response
    .on_hover_text(
        "Runs once every leg is done, in the background. Empty uses the project's usual check.",
    );
}

fn leg_row(ui: &mut egui::Ui, st: &mut ViewState, id: i64, act: &mut Option<Act>) {
    ui.horizontal(|ui| {
        let draft = st.drafts.entry(id).or_default();
        let field = theme::field(
            ui,
            egui::TextEdit::singleline(draft)
                .hint_text("Add a leg to this milestone")
                .desired_width(ui.available_width() - 60.0),
        );
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let add = ui
            .add_enabled(!draft.trim().is_empty(), egui::Button::new("Add"))
            .clicked();
        if (enter || add) && !draft.trim().is_empty() {
            *act = Some(Act::AddLeg(id, std::mem::take(draft)));
        }
    });
}

fn add_row(ui: &mut egui::Ui, st: &mut ViewState, act: &mut Option<Act>) {
    ui.horizontal(|ui| {
        ui.add_space(28.0);
        let field = theme::field(
            ui,
            egui::TextEdit::singleline(&mut st.new_name)
                .hint_text("New milestone")
                .desired_width((ui.available_width() - 130.0).clamp(120.0, 240.0)),
        );
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ok = !st.new_name.trim().is_empty();
        if (ui
            .add_enabled(ok, egui::Button::new("Add milestone"))
            .clicked()
            || enter)
            && ok
        {
            *act = Some(Act::Add(std::mem::take(&mut st.new_name)));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_kills_the_whole_check() {
        let start = Instant::now();
        let run = Run {
            cmd: "sleep 30",
            gate: Gate::Own,
            base: None,
        };
        let (_, out) = run_gate(None, run, Path::new("/tmp"), Duration::from_secs(1));
        assert!(
            matches!(&out, Outcome::Unverified(t) if t.contains("timed out")),
            "{out:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "took {:?}",
            start.elapsed()
        );
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    #[test]
    fn the_rules_shown_are_the_ones_installed() {
        let base = std::env::temp_dir().join(format!("relay-rules-{}", std::process::id()));
        let (user, project) = (base.join("user"), base.join("project"));
        for (root, name) in [
            (user.clone(), "general.md"),
            (project.join(".claude"), "general.md"),
            (project.join(".claude"), "zig.md"),
            (project.join(".claude"), ".sums"),
        ] {
            let dir = root.join("rules/good-practices");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(name), "x").unwrap();
        }
        // A rule Relay never heard of shows like any other.
        let found = installed_rules(Some(user), &project);
        assert_eq!(found, ["general.md", "zig.md"]);
        assert!(installed_rules(None, &base).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    fn gate(cmd: &str, limit: u64) -> (Option<i32>, String, Duration) {
        let start = Instant::now();
        let (code, out) = run_command(
            shell(cmd),
            cmd,
            &std::env::temp_dir(),
            Duration::from_secs(limit),
        );
        (code, out, start.elapsed())
    }

    #[test]
    fn a_process_left_behind_does_not_hold_the_gate() {
        let (code, out, took) = gate("echo ok; sleep 30 & true", 60);
        assert_eq!((code, out.as_str()), (Some(0), "ok\n"));
        assert!(took < Duration::from_secs(10), "took {took:?}");
    }

    #[test]
    fn a_gate_past_its_limit_ends_and_says_so() {
        let (code, out, took) = gate("echo start; sleep 30", 1);
        assert_eq!(code, None);
        assert!(out.contains("start") && out.contains("timed out"), "{out}");
        assert!(took < Duration::from_secs(10), "took {took:?}");
    }

    /// An hk that writes down how it was called and prints `answer`.
    fn fake_hk(name: &str, answer: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("relay-hk-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("answer"), answer).unwrap();
        let hk = dir.join("hk");
        let script = "#!/bin/sh\nd=$(dirname \"$0\")\nprintf '%s\\n' \"$@\" > \"$d/args\"\ncat \"$d/answer\"\n";
        crate::ui_tests::write_script(&hk, script);
        hk
    }

    #[test]
    fn hk_runs_the_check_and_says_whether_it_tested_anything() {
        let nothing = include_str!("../../crates/relay-core/tests/hk_verdict/not_checked.json");
        let hk = fake_hk("json", nothing);
        let limit = Duration::from_secs(600);
        let run = |gate, base| {
            let cmd = "npm run test";
            let (_, out) = run_gate(Some(&hk), Run { cmd, gate, base }, Path::new("/tmp"), limit);
            let args = std::fs::read_to_string(hk.with_file_name("args")).unwrap();
            (out, args.lines().map(String::from).collect::<Vec<_>>())
        };
        let (out, args) = run(Gate::Tests, None);
        assert!(
            matches!(&out, Outcome::Unverified(t) if t.contains("ran no tests")),
            "{out:?}"
        );
        let want = "verdict /tmp --run|npm run test|--timeout 600";
        assert_eq!(args.join(" "), want.replace('|', " "));
        assert!(args.contains(&"npm run test".to_string()), "one argument");
        let (_, args) = run(Gate::HkVerify, Some("abc123"));
        assert_eq!(args.join(" "), "verdict /tmp --base abc123 --timeout 600");
        let _ = std::fs::remove_dir_all(hk.parent().unwrap());
    }

    /// A Rust project with a web folder: `cargo test` says nothing of the web.
    #[test]
    fn what_changed_in_another_language_is_checked_too() {
        let hk = fake_hk("mixed", "");
        let answers = |base: &str| {
            let passed = include_str!("../../crates/relay-core/tests/hk_verdict/passed.json");
            // Not echo: some shells read the escapes of the JSON.
            let script = format!(
                "#!/bin/sh\ncase \"$*\" in\n*--base*) printf '%s\\n' '{}' ;;\n*) printf '%s\\n' '{}' ;;\nesac\n",
                base.trim(),
                passed.trim()
            );
            crate::ui_tests::write_script(&hk, &script);
        };
        let run = |gate| {
            let run = Run {
                cmd: "cargo test --workspace",
                gate,
                base: Some("abc123"),
            };
            run_gate(Some(&hk), run, Path::new("/tmp"), Duration::from_secs(9))
        };
        answers(include_str!(
            "../../crates/relay-core/tests/hk_verdict/failed.json"
        ));
        let (check, out) = run(Gate::Tests);
        assert!(matches!(out, Outcome::Failed(_)), "{out:?}");
        // The fix leg must run what failed, not what passed.
        assert_eq!(check, "hk verify --base abc123");
        // The user's own command is the whole answer.
        assert!(matches!(run(Gate::Own).1, Outcome::Passed(_)));
        // Nothing more to test there: what the usual command said stands.
        answers(include_str!(
            "../../crates/relay-core/tests/hk_verdict/not_checked.json"
        ));
        let (check, out) = run(Gate::Tests);
        assert!(matches!(out, Outcome::Passed(_)), "{out:?}");
        assert_eq!(check, "cargo test --workspace");
        let _ = std::fs::remove_dir_all(hk.parent().unwrap());
    }

    #[test]
    fn an_hk_too_old_to_answer_is_named_not_believed() {
        let hk = fake_hk("old", "hk: unknown command `verdict`\n\nUsage: ...\n");
        let run = Run {
            cmd: "npm run test",
            gate: Gate::Tests,
            base: None,
        };
        let (_, out) = run_gate(Some(&hk), run, Path::new("/tmp"), Duration::from_secs(9));
        assert!(
            matches!(&out, Outcome::Unverified(t) if t.contains("update hook-n-hooks")
                && t.contains("unknown command")),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(hk.parent().unwrap());
    }

    #[test]
    fn without_hk_the_exit_code_speaks_and_the_note_says_so() {
        let run = |cmd, gate| {
            let limit = Duration::from_secs(9);
            run_gate(
                None,
                Run {
                    cmd,
                    gate,
                    base: None,
                },
                Path::new("/tmp"),
                limit,
            )
            .1
        };
        assert!(matches!(run("true", Gate::Tests), Outcome::Passed(how) if how.contains("hk")));
        assert_eq!(run("true", Gate::Own), Outcome::Passed(String::new()));
        assert!(matches!(run("false", Gate::Tests), Outcome::Failed(_)));
        assert!(matches!(
            run("hk verify", Gate::HkVerify),
            Outcome::Unverified(_)
        ));
    }

    #[test]
    fn output_that_is_not_text_is_kept() {
        let (code, out, _) = gate("printf 'a\\377b' >&2; exit 3", 10);
        assert_eq!((code, out.as_str()), (Some(3), "a\u{fffd}b"));
    }
}
