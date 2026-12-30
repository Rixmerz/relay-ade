//! Goal queue state machine for one Claude session. Pure: it consumes transcript
//! events and user commands and returns the keystrokes the terminal must receive.

use crate::transcript::TranscriptEvent;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GoalStatus {
    #[default]
    Queued,
    Doing,
    Done,
}

/// What is known about a finished leg. Kept apart from its status, because a
/// leg that only left the queue must not look like one that was checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// Claude's `/goal` evaluator marked it met.
    Met,
    /// Met, but the project's tests failed when its turn ended, and the queue
    /// waits for the user to decide.
    Red,
    /// The same, and the user went on.
    RedPassed,
    /// It went as a plain prompt: nothing checked it.
    Sent,
    /// The user said it was done.
    ByHand,
}

/// What made the queue wait for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The tests fail after a leg.
    Red,
    /// A review stop.
    Review,
}

impl Outcome {
    /// Whether the project's tests failed when the leg ended.
    pub fn is_red(self) -> bool {
        matches!(self, Self::Red | Self::RedPassed)
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Goal {
    pub id: i64,
    pub text: String,
    pub status: GoalStatus,
    /// Last assistant message when the goal was met.
    pub summary: Option<String>,
    /// The `/goal` evaluator's reason for marking it met.
    pub reason: Option<String>,
    /// Unix seconds when the leg was last sent to Claude.
    #[serde(default)]
    pub started_at: Option<i64>,
    /// Unix seconds when the leg was met.
    #[serde(default)]
    pub finished_at: Option<i64>,
    /// Output tokens Claude spent on this leg.
    #[serde(default)]
    pub tokens: Option<i64>,
    /// Files Claude edited or wrote during this leg, in first-touch order.
    #[serde(default)]
    pub files: Vec<String>,
    /// A review stop, not work: auto-pass halts when it reaches it.
    #[serde(default)]
    pub checkpoint: bool,
    /// Typed in Claude's prompt and moved here by the hook, not added in Relay.
    #[serde(default)]
    pub stacked: bool,
    /// How the leg goes to Claude: `Some(true)` as a plain prompt,
    /// `Some(false)` as `/goal`, `None` decided by the text (a question goes
    /// plain, since the evaluator can never mark a question met).
    #[serde(default)]
    pub as_prompt: Option<bool>,
    /// How it ended. `None` while it waits or runs, and on legs finished
    /// before Relay kept this.
    #[serde(default)]
    pub outcome: Option<Outcome>,
}

impl Goal {
    /// Whether the leg is the user's own to do ("User: create the tenant"):
    /// auto-pass never sends it to Claude, whose `/goal` would loop on it.
    pub fn is_for_user(&self) -> bool {
        self.text
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("user:"))
    }

    /// Whether Relay set this leg aside because Claude could only wait on
    /// the user; auto-pass skips it until the user moves it.
    pub fn is_stalled(&self) -> bool {
        self.reason.as_deref().is_some_and(|r| {
            SET_ASIDE
                .iter()
                .chain(&CUT_SHORT)
                .any(|why| r.starts_with(why))
        })
    }

    /// Whether this leg was cut short with its work half done: its terminal
    /// closed, the user interrupted it or it ran out of time. It holds the
    /// queue until the user sends it again or marks it done.
    pub fn is_interrupted(&self) -> bool {
        let why = self.reason.as_deref().unwrap_or_default();
        self.status == GoalStatus::Queued && CUT_SHORT.iter().any(|c| why.starts_with(c))
    }

    /// Whether starting this leg types it as a plain prompt instead of `/goal`.
    pub fn sends_as_prompt(&self) -> bool {
        self.as_prompt.unwrap_or_else(|| is_question(&self.text))
    }
}

/// Turn ends a passed prompt may take to show up before it counts as lost.
const ALONG_TURNS: u8 = 2;

/// Reason recorded on a leg sent with Pass now while another leg ran.
pub const PASSED_ALONG: &str = "Sent alongside the running leg";

/// A question asks for an answer, not a state to reach: the `/goal` evaluator
/// rejects it, so it goes to Claude as a plain prompt.
pub fn is_question(text: &str) -> bool {
    let t = text.trim();
    t.ends_with('?') || t.starts_with('¿')
}

/// The legs a pasted text stands for. A list (every non-blank line starts
/// with `- `, `* `, `• `, `+ `, `- [ ] `, `1. ` or `2) `) is one leg per item;
/// anything else is a single leg, so a prompt written in paragraphs is not
/// cut apart.
pub fn split_goals(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let is_list = lines.len() > 1
        && lines
            .iter()
            .all(|l| strip_marker(l).len() < l.trim_start().len());
    if is_list {
        return lines
            .iter()
            .filter(|l| !is_ticked(l))
            .map(|l| words(strip_marker(l)))
            .filter(|l| !l.is_empty())
            .collect();
    }
    let one = lines.join(" ");
    let one = words(strip_marker(&one));
    if one.is_empty() {
        Vec::new()
    } else {
        vec![one]
    }
}

/// `text` with single spaces: how a leg and what Claude echoes are compared.
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An item of a checklist that is already done.
fn is_ticked(line: &str) -> bool {
    let l = line.trim_start();
    ["- [x] ", "- [X] ", "* [x] ", "* [X] "]
        .iter()
        .any(|m| l.starts_with(m))
}

fn strip_marker(line: &str) -> &str {
    let l = line.trim_start();
    for m in ["- [ ] ", "* [ ] ", "- ", "* ", "• ", "+ "] {
        if let Some(rest) = l.strip_prefix(m) {
            return rest;
        }
    }
    let digits = l.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 {
        let rest = &l[digits..];
        if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return r;
        }
    }
    l
}

/// Tools whose `detail` is a file they change.
const EDIT_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// Unix time in seconds, for leg timestamps.
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// Ctrl+B: sends the running Bash tool to the background.
    CtrlB,
    /// Esc: interrupts the current turn.
    Esc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Type the text and press Enter.
    Send(String),
    Key(Key),
    WaitMs(u64),
}

const GOAL_CLEAR: &str = "/goal clear";
/// Starts the `/compact` Relay sends between legs; the next leg's text follows.
pub const COMPACT_FOR: &str = "/compact Keep only what the next goal needs: ";
/// Context size above which Relay compacts before the next leg, by default.
pub const COMPACT_ABOVE: u64 = 150_000;
/// Added to every leg sent as `/goal`. Legs are typed short ("fix the
/// footer"), and the evaluator only reads the conversation: without this it
/// can mark a leg met on a bare "done". The card keeps the text as typed.
pub const GOAL_PROOF: &str = " (Met only when the closing message names each check that was run with its real result, and any check that could not be run.)";

/// The leg's text, from a condition that may carry `GOAL_PROOF`.
fn as_typed(condition: &str) -> String {
    let c = condition.trim();
    words(c.strip_suffix(GOAL_PROOF.trim()).unwrap_or(c))
}

/// The words Claude Code takes for `/goal clear`.
const CLEAR_WORDS: [&str; 6] = ["clear", "stop", "off", "reset", "none", "cancel"];

/// Whether a prompt is `/goal clear` in any of its forms.
fn is_goal_clear(prompt: &str) -> bool {
    prompt
        .trim()
        .strip_prefix("/goal ")
        .is_some_and(|w| CLEAR_WORDS.iter().any(|c| w.trim().eq_ignore_ascii_case(c)))
}

/// Characters of a tool's target shown as the session's activity.
const ACTIVITY_MAX: usize = 80;

fn cut(text: &str) -> String {
    match text.char_indices().nth(ACTIVITY_MAX) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_string(),
    }
}
/// Seconds of work on one leg after which Relay asks Claude to take stock, by
/// default. Few legs that end well take this long.
pub const TAKE_STOCK_AFTER: i64 = 2 * 60 * 60;
/// The most a silence between two events counts as work. The longest command
/// Claude waits for takes ten minutes; past this the computer slept, a usage
/// limit held the session or nobody answered a dialog.
const GAP_MAX: i64 = 15 * 60;
/// Verdicts that still find the leg not met after Relay asked to take stock
/// before it stops the leg. The first can come before Claude reads the message.
const STOCK_GRACE: u8 = 2;

/// What Relay types in the running turn of a leg that takes too long. hk
/// knows by the `[Relay] ` that it is not a request of the user.
fn take_stock_prompt(worked: i64) -> String {
    let hours = worked / 3600;
    let time = match hours {
        0 => format!("{} minutes", worked / 60),
        1 => "1 hour".to_string(),
        h => format!("{h} hours"),
    };
    format!(
        "[Relay] This leg has taken {time} of work and its goal is not met. Finish the step under way \
         and start nothing new. If one short step is left, do it and close the goal. If not, tell the user \
         what is done and its evidence, what is missing, why it takes this long, and a smaller goal that \
         would end; then run \"$RELAY_BIN\" ctl --json \
         '{{\"cmd\":\"blocked\",\"holds_queue\":true,\"reason\":\"<what the user must decide>\"}}' and stop."
    )
}

/// Whether a message of Claude's ends by asking the user something.
fn ends_asking(text: &str) -> bool {
    let closing = |c: char| !c.is_alphanumeric() && c != '?';
    text.trim_end_matches(closing).ends_with('?')
}

/// Time for the TUI to settle after Ctrl+B / Esc before the next input.
const SETTLE_SHORT_MS: u64 = 400;
const SETTLE_LONG_MS: u64 = 1200;

#[derive(Debug, Default)]
pub struct Engine {
    goals: Vec<Goal>,
    /// The highest id ever given to a leg here. A deleted leg's id is not
    /// given again: its undo point and milestone would pass to the new leg.
    last_id: i64,
    /// When false, goals are only queued; nothing is sent automatically.
    /// Starts false so a restart never resumes work without a click.
    pub autorun: bool,
    busy: bool,
    running_tools: HashMap<String, String>,
    last_text: Option<String>,
    /// A goal finished and the queue drained: `/goal clear` is owed.
    clear_pending: bool,
    /// `/goal clear` commands relay sent itself that have not echoed back yet;
    /// their "Goal cleared" must not be mistaken for the user's.
    own_clears: u32,
    /// The `/goal clear` being processed now is one of `own_clears`.
    clearing_own: bool,
    /// A leg Claude reported blocked mid-turn: its `/goal clear` waits in
    /// Claude's input until the turn ends, and nothing may start before it
    /// or the clear would land on the new leg's goal.
    block_clear: bool,
    /// The `/goal` evaluator's latest reason for *not* marking the leg met.
    pending_reason: Option<String>,
    /// The tool Claude started last in this turn, and what it works on.
    activity: Option<(String, Option<String>)>,
    /// Context size of the last API call: what the next turn will carry.
    context_tokens: u64,
    last_message_id: Option<String>,
    /// Claude stopped on a usage limit; the message it showed.
    rate_limited: Option<String>,
    /// The running leg went as a plain prompt (Pass now), with no `/goal`
    /// evaluator: it is done when the turn of that prompt ends.
    plain: Option<PlainLeg>,
    /// Legs passed into a running turn, not yet seen in the transcript:
    /// (id, text, turn ends since). Each is done only once Claude takes its
    /// prompt, which can come after the turn it was typed into ends.
    along: Vec<(i64, String, u8)>,
    /// The running leg's `/goal` was typed but Claude has not shown it yet,
    /// and how many times it was typed again. Keys typed while Claude
    /// compacts its context are lost: the leg then waited for a verdict on a
    /// goal Claude never had, and the queue stopped.
    unconfirmed: Option<u8>,
    /// Claude has not said "Goal set" for the running leg's `/goal` yet. If
    /// the command ends without it, Claude refused the goal.
    awaiting_set: bool,
    /// The goal Claude noted last, before it logs the command that set it.
    just_set: Option<String>,
    /// A Stop hook blocked, so the turn end that comes next is not one.
    stop_blocked: bool,
    /// The turn went on past a blocked stop: when Claude gives up on the
    /// hook, only its closing line says that the turn is over.
    held_open: bool,
    /// Background work Claude started and has not heard back from. Claude
    /// Code gives no verdict on a goal while some runs.
    background: u32,
    /// Tools Claude started in the turn under way.
    turn_tools: u32,
    /// Verdicts in a row that found the running leg not met after a turn in
    /// which Claude used no tool: it is only saying it waits for something.
    stalls: u8,
    /// Set when the running leg was paused for stalling; the app shows it once.
    stalled: Option<String>,
    /// Turns in a row that ended with no verdict on the running leg after
    /// Claude had confirmed its `/goal`: Claude lost the goal (a resumed or
    /// restarted session), and the card would stay Doing forever.
    silent_turns: u8,
    /// The running leg's lost `/goal` was already typed again once.
    revived: bool,
    /// A verdict on the goal came in the turn under way.
    verdict_this_turn: bool,
    /// The leg whose goal was met in the turn under way.
    met: Option<i64>,
    /// Compact the conversation before starting a leg when the context is
    /// larger than this; `None` never compacts.
    pub compact_above: Option<u64>,
    /// The `/compact` Relay sent has not finished: nothing may be typed,
    /// since keys typed while Claude compacts are lost.
    compacting: bool,
    /// The leg the last compaction was for: it starts next even if the
    /// context is still large, so a compaction that frees little never loops.
    compacted_for: Option<i64>,
    /// Relay typed the Esc whose interruption comes next: not the user's.
    own_esc: bool,
    /// The user interrupted the running leg and Claude has not worked since.
    user_stopped: bool,
    /// Seconds of work on one leg after which Claude is asked to take stock;
    /// `None` never asks.
    pub take_stock_after: Option<i64>,
    /// Seconds of work on the running leg, and when the last event came.
    worked: i64,
    last_event: Option<i64>,
    /// Times Claude was asked to take stock of the running leg, and the
    /// verdicts since the first that still found it not met.
    stocks: u8,
    unmet_since_stock: u8,
    /// Set when Claude was asked to take stock; the app shows it once.
    overran: Option<String>,
}

/// Idle "not met" verdicts in a row before Relay pauses the leg. Claude Code
/// keeps a `/goal` going for as long as it is unmet, so a goal that needs
/// the user (hardware, a decision) otherwise loops every few seconds.
const STALL_LIMIT: u8 = 3;
/// The reason a paused leg shows on its card.
pub const STALLED: &str = "Paused: Claude was only waiting on you";
/// The reason on a leg whose `/goal` the user cleared by hand.
pub const CLEARED: &str = "Set aside: you cleared its /goal";
/// The reason on a leg Claude reported blocked on the user.
pub const BLOCKED: &str = "Blocked: Claude needs you";
/// The reason on a leg whose `/goal` Claude Code did not take.
pub const REFUSED: &str =
    "Refused: Claude did not take this /goal (it may be too long, or hooks are off)";
/// The reason on a leg typed several times that never reached Claude.
pub const LOST: &str = "Not delivered: Claude never got this prompt";
/// The reason on a leg that ran when its terminal closed. The legs after it
/// may build on what it left half done, and sending it again could do its work
/// twice: only this one holds the queue until the user says what to do.
pub const INTERRUPTED: &str = "Interrupted: the session closed before Relay saw how this ended";
/// The reason on a leg the user interrupted: Claude answered them, and its
/// `/goal` would send it back to the work they had just stopped.
pub const USER_STOPPED: &str = "Stopped: you interrupted it";
/// The reason on a leg that went on too long after Claude was asked to stop.
pub const OUT_OF_TIME: &str = "Stopped: it took too long without being met";
/// What the reason of a leg cut short starts with: it holds the queue.
const CUT_SHORT: [&str; 3] = [INTERRUPTED, USER_STOPPED, OUT_OF_TIME];
/// What the reason of a leg set aside starts with. Auto-pass skips it, unless
/// it was cut short.
const SET_ASIDE: [&str; 5] = [STALLED, CLEARED, BLOCKED, REFUSED, LOST];
/// Turns with no verdict before a confirmed `/goal` counts as lost.
const SILENT_LIMIT: u8 = 2;
/// The same while background work runs.
const SILENT_LIMIT_WAITING: u8 = 6;

/// Times a lost `/goal` is typed again before Relay stops trying.
const GOAL_RESENDS: u8 = 2;

#[derive(Debug, Clone, Default)]
struct PlainLeg {
    text: String,
    /// Its prompt showed up in the transcript, so the next turn end is its own
    /// and not the interrupted turn's.
    seen: bool,
}

impl Engine {
    /// Restores a board. A goal that was running when relay closed goes back to
    /// the head of the queue, marked as cut short: its terminal is gone and
    /// must be relaunched (see `settle_interrupted`).
    pub fn new(mut goals: Vec<Goal>) -> Self {
        if let Some(d) = goals.iter().position(|g| g.status == GoalStatus::Doing) {
            let mut g = goals.remove(d);
            g.status = GoalStatus::Queued;
            g.reason = Some(INTERRUPTED.to_string());
            goals.insert(0, g);
        }
        let last_id = goals.iter().map(|g| g.id).max().unwrap_or(0);
        Self {
            goals,
            last_id,
            ..Self::default()
        }
    }

    /// New legs get ids above `last`, the highest one ever stored.
    pub fn reserve_ids(&mut self, last: i64) {
        self.last_id = self.last_id.max(last);
    }

    pub fn goals(&self) -> &[Goal] {
        &self.goals
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// Why the running leg is not met yet, as the evaluator last said.
    pub fn pending_reason(&self) -> Option<&str> {
        self.pending_reason.as_deref()
    }

    /// What Claude is doing right now: tool name and its target.
    pub fn activity(&self) -> Option<(&str, Option<&str>)> {
        self.activity
            .as_ref()
            .map(|(n, d)| (n.as_str(), d.as_deref()))
    }

    pub fn context_tokens(&self) -> u64 {
        self.context_tokens
    }

    /// The leg running as a plain prompt, and whether Claude has taken it.
    pub fn plain_leg(&self) -> Option<(&str, bool)> {
        self.plain.as_ref().map(|p| (p.text.as_str(), p.seen))
    }

    pub fn rate_limited(&self) -> Option<&str> {
        self.rate_limited.as_deref()
    }

    /// Picks the work up again after a usage limit reset.
    pub fn resume_after_limit(&mut self) -> Vec<Action> {
        if self.rate_limited.take().is_none() {
            return Vec::new();
        }
        if let Some(d) = self.doing_index() {
            self.busy = true;
            // A prompt the limit kept from Claude is typed again, not continued.
            let text = match &self.plain {
                Some(p) if !p.seen => self.goals[d].text.clone(),
                _ => "continue".into(),
            };
            return vec![Action::Send(text)];
        }
        self.pump()
    }

    /// The running leg, if any.
    pub fn doing(&self) -> Option<&Goal> {
        self.doing_index().map(|i| &self.goals[i])
    }

    pub fn bash_running(&self) -> bool {
        self.running_tools.values().any(|n| n == "Bash")
    }

    fn next_id(&mut self) -> i64 {
        self.last_id += 1;
        self.last_id
    }

    fn doing_index(&self) -> Option<usize> {
        self.goals
            .iter()
            .position(|g| g.status == GoalStatus::Doing)
    }

    pub fn add_goal(&mut self, text: &str) -> Vec<Action> {
        // `/goal` takes one line, and the evaluator echoes the condition back
        // as typed; one-line text keeps that echo matching the card.
        let text = words(text);
        // The same prompt stacked twice (sent again, or pasted again) would
        // run twice; one queued copy is enough.
        if text.is_empty() || self.is_queued(&text) {
            return Vec::new();
        }
        let id = self.next_id();
        self.goals.push(Goal {
            id,
            text,
            status: GoalStatus::Queued,
            ..Goal::default()
        });
        self.pump()
    }

    /// Whether a leg with this text (spacing aside) already waits in the queue.
    pub fn is_queued(&self, text: &str) -> bool {
        let text = words(text);
        self.goals
            .iter()
            .any(|g| g.status == GoalStatus::Queued && !g.checkpoint && words(&g.text) == text)
    }

    /// Chooses how a queued leg goes to Claude (see `Goal::as_prompt`).
    pub fn set_as_prompt(&mut self, id: i64, as_prompt: bool) {
        if let Some(g) = self
            .goals
            .iter_mut()
            .find(|g| g.id == id && g.status == GoalStatus::Queued)
        {
            g.as_prompt = Some(as_prompt);
        }
    }

    /// Adds a review stop at the end of the queue.
    pub fn add_checkpoint(&mut self) {
        let id = self.next_id();
        self.goals.push(Goal {
            id,
            text: "Stop here for review".into(),
            checkpoint: true,
            ..Goal::default()
        });
    }

    /// Removes a queued leg so it can move to another session.
    pub fn take_goal(&mut self, id: i64) -> Option<Goal> {
        // Already typed into Claude here: elsewhere it would run twice.
        if self.is_passing(id) {
            return None;
        }
        let i = self
            .goals
            .iter()
            .position(|g| g.id == id && g.status == GoalStatus::Queued)?;
        self.owe_clear(id);
        Some(self.goals.remove(i))
    }

    /// Appends a leg taken from another session, under a fresh id.
    pub fn push_goal(&mut self, mut goal: Goal) -> Vec<Action> {
        goal.id = self.next_id();
        goal.status = GoalStatus::Queued;
        // Moved by the user, like in `reorder`: the queue it goes to has
        // nothing half done.
        if goal.is_interrupted() {
            goal.reason = None;
        }
        self.goals.push(goal);
        self.pump()
    }

    /// Puts a deleted leg back where it was (undo).
    pub fn restore(&mut self, goal: Goal, at: usize) {
        if self.goals.iter().any(|g| g.id == goal.id) {
            return;
        }
        let at = at.min(self.goals.len());
        self.goals.insert(at, goal);
    }

    pub fn set_autorun(&mut self, on: bool) -> Vec<Action> {
        if on {
            self.let_red_go();
        }
        self.autorun = on;
        self.pump()
    }

    /// Moves a queued goal to `to` among the queued goals (0 = next to run).
    pub fn reorder(&mut self, id: i64, to: usize) {
        let Some(from) = self
            .goals
            .iter()
            .position(|g| g.id == id && g.status == GoalStatus::Queued)
        else {
            return;
        };
        let mut goal = self.goals.remove(from);
        // Moving a paused leg is the user saying it can go on.
        if goal.is_stalled() {
            goal.reason = None;
        }
        let queued: Vec<usize> = (0..self.goals.len())
            .filter(|&i| self.goals[i].status == GoalStatus::Queued)
            .collect();
        let at = queued.get(to).copied().unwrap_or(self.goals.len());
        self.goals.insert(at, goal);
    }

    /// Rewrites a queued goal's text. Running and finished goals keep theirs,
    /// since Claude has already seen them.
    pub fn edit(&mut self, id: i64, text: &str) {
        let text = words(text);
        // A passed leg is known by its text when Claude takes it.
        if text.is_empty() || self.is_passing(id) {
            return;
        }
        if let Some(g) = self
            .goals
            .iter_mut()
            .find(|g| g.id == id && g.status == GoalStatus::Queued)
        {
            g.text = text;
        }
    }

    /// Queues a finished goal again as a new leg; the finished one stays as
    /// history.
    pub fn retry(&mut self, id: i64) -> Vec<Action> {
        let Some(text) = self
            .goals
            .iter()
            .find(|g| g.id == id && g.status == GoalStatus::Done && !g.checkpoint)
            .map(|g| g.text.clone())
        else {
            return Vec::new();
        };
        self.add_goal(&text)
    }

    /// Does a leg over, ahead of the rest of the queue: one cut short, or one
    /// that ended with failing tests. The copy of a finished one goes to Claude
    /// the same way it did.
    pub fn again(&mut self, id: i64) -> Vec<Action> {
        let Some(g) = self.goals.iter().find(|g| g.id == id) else {
            return Vec::new();
        };
        let (done, text) = (g.status == GoalStatus::Done, g.text.clone());
        let as_prompt = g.as_prompt;
        let mut id = id;
        if done {
            // Off, or the first leg of the queue would go before this one.
            self.autorun = false;
            self.retry(id);
            let copy = |g: &&Goal| g.status == GoalStatus::Queued && g.text == text;
            let Some(copy) = self.goals.iter().find(copy) else {
                return Vec::new();
            };
            id = copy.id;
            if let Some(way) = as_prompt {
                self.set_as_prompt(id, way);
            }
        }
        self.reorder(id, 0);
        self.set_autorun(true)
    }

    /// Whether a leg started now would reach Claude: no turn, leg, compaction,
    /// usage limit or `/goal clear` is in the way.
    pub fn can_start(&self) -> bool {
        !self.busy
            && !self.compacting
            && !self.block_clear
            && self.doing_index().is_none()
            && self.rate_limited.is_none()
    }

    /// Starts a queued leg the way its card says, `/goal` included, while
    /// nothing is under way (see [`Self::can_start`]); otherwise it does nothing
    /// and returns no action. Auto-pass stays as it is.
    pub fn start_leg(&mut self, id: i64) -> Vec<Action> {
        let queued = |g: &Goal| g.id == id && g.status == GoalStatus::Queued && !g.checkpoint;
        let idle = self.can_start();
        match self.goals.iter().position(queued) {
            Some(i) if idle && !self.is_passing(id) => vec![self.start(i)],
            _ => Vec::new(),
        }
    }

    /// Deletes a goal that is not running. Confirmation is the UI's job.
    pub fn delete(&mut self, id: i64) {
        self.owe_clear(id);
        self.goals
            .retain(|g| g.id != id || g.status == GoalStatus::Doing);
    }

    /// Sends a queued leg to Claude now as a plain prompt. While Claude works,
    /// the prompt joins the running turn and the running leg keeps its goal.
    pub fn send_goal_now(&mut self, id: i64) -> Vec<Action> {
        let Some(idx) = self
            .goals
            .iter()
            .position(|g| g.id == id && g.status == GoalStatus::Queued && !g.checkpoint)
        else {
            return Vec::new();
        };
        let text = self.goals[idx].text.clone();
        // Already on its way: a second click would type it again, and the
        // hook would queue the copy as a new leg.
        if self.is_passing(id) {
            return Vec::new();
        }
        if self.busy || self.doing_index().is_some() {
            // Claude Code takes a prompt typed mid-turn into the running turn,
            // so the active `/goal` and its leg keep going untouched. The leg
            // stays queued until the transcript shows the prompt arrived: a
            // dialog on screen can swallow the keys, and a lost prompt must
            // not look done.
            if !self.along.iter().any(|(a, _, _)| *a == id) {
                self.along.push((id, text.clone(), 0));
            }
            return vec![Action::Send(text)];
        }
        let mut action = self.start(idx);
        // Pass now sends the text as typed, not as a /goal.
        self.start_plain(text.clone());
        if let Action::Send(t) = &mut action {
            *t = text;
        }
        vec![action]
    }

    /// A leg sent with Pass now whose prompt Claude has not taken yet.
    pub fn is_passing(&self, id: i64) -> bool {
        self.along.iter().any(|(a, _, _)| *a == id)
    }

    /// Marks a leg as one the hook moved here from Claude's prompt.
    pub fn mark_stacked(&mut self, id: i64) {
        if let Some(g) = self.goals.iter_mut().find(|g| g.id == id) {
            g.stacked = true;
        }
    }

    /// What was typed for the running leg.
    pub fn doing_prompt(&self) -> Option<String> {
        let text = &self.doing()?.text;
        Some(match self.plain {
            Some(_) => text.clone(),
            None => format!("/goal {text}{GOAL_PROOF}"),
        })
    }

    /// Stops the running leg: interrupts the turn, clears its `/goal`, puts it
    /// back at the head of the queue and turns auto-pass off.
    pub fn halt(&mut self) -> Vec<Action> {
        if self.doing_index().is_none() {
            return Vec::new();
        }
        let mut actions = self.interrupt_prefix();
        self.requeue_doing();
        self.autorun = false;
        self.own_clears += 1;
        self.busy = true;
        actions.push(Action::Send(GOAL_CLEAR.into()));
        actions
    }

    /// Sends free text right away (to complement the running goal).
    pub fn send_now(&mut self, text: &str) -> Vec<Action> {
        let text = text.trim();
        if text.is_empty() {
            return Vec::new();
        }
        let mut actions = self.interrupt_prefix();
        actions.push(Action::Send(text.to_string()));
        self.busy = true;
        actions
    }

    fn interrupt_prefix(&mut self) -> Vec<Action> {
        if !self.busy {
            return Vec::new();
        }
        let mut a = Vec::new();
        if self.bash_running() {
            a.push(Action::Key(Key::CtrlB));
            a.push(Action::WaitMs(SETTLE_SHORT_MS));
        }
        a.push(Action::Key(Key::Esc));
        self.own_esc = true;
        a.push(Action::WaitMs(SETTLE_LONG_MS));
        self.running_tools.clear();
        self.busy = false;
        self.stop_blocked = false;
        self.held_open = false;
        a
    }

    /// The running leg went as a plain prompt.
    fn start_plain(&mut self, text: String) {
        self.plain = Some(PlainLeg { text, seen: false });
        self.awaiting_set = false;
    }

    /// What was counted for the leg before says nothing about this one.
    fn new_leg(&mut self) {
        self.stalls = 0;
        self.silent_turns = 0;
        self.revived = false;
        self.user_stopped = false;
        self.worked = 0;
        // The wait before the leg is not work on it.
        self.last_event = None;
        self.stocks = 0;
        self.unmet_since_stock = 0;
    }

    fn start(&mut self, idx: usize) -> Action {
        self.let_red_go();
        self.goals[idx].status = GoalStatus::Doing;
        self.goals[idx].started_at = Some(now_secs());
        // What an earlier try left on the card says nothing about this one.
        self.goals[idx].finished_at = None;
        self.goals[idx].reason = None;
        self.goals[idx].summary = None;
        self.goals[idx].outcome = None;
        self.unconfirmed = Some(0);
        self.new_leg();
        self.awaiting_set = false;
        self.busy = true;
        self.clear_pending = false;
        self.met = None;
        self.last_text = None;
        self.pending_reason = None;
        let text = self.goals[idx].text.clone();
        if self.goals[idx].sends_as_prompt() {
            self.start_plain(text.clone());
            return Action::Send(text);
        }
        self.plain = None;
        Action::Send(format!("/goal {text}{GOAL_PROOF}"))
    }

    fn pump(&mut self) -> Vec<Action> {
        if !self.autorun || self.busy || self.rate_limited.is_some() || self.doing_index().is_some()
        {
            return Vec::new();
        }
        if self.block_clear || self.compacting || self.goals.iter().any(Goal::is_interrupted) {
            return Vec::new();
        }
        if let Some(i) = self.goals.iter().position(|g| {
            g.status == GoalStatus::Queued
                && !g.is_stalled()
                && !g.is_for_user()
                && !self.along.iter().any(|(a, _, _)| *a == g.id)
        }) {
            if self.goals[i].checkpoint {
                return self.reach_checkpoint(i);
            }
            if let Some(compact) = self.compact_before(i) {
                return compact;
            }
            return vec![self.start(i)];
        }
        if self.clear_pending {
            self.clear_pending = false;
            self.busy = true;
            self.own_clears += 1;
            return vec![Action::Send(GOAL_CLEAR.into())];
        }
        Vec::new()
    }

    /// Before leg `i` starts: a `/compact` that keeps what the leg needs, when
    /// the context passed the threshold and this leg has not had one yet. The
    /// leg starts once the command is over (`CommandDone`), even if it failed.
    fn compact_before(&mut self, i: usize) -> Option<Vec<Action>> {
        let id = self.goals[i].id;
        let over = self.compact_above.is_some_and(|t| self.context_tokens > t);
        if !over || self.compacted_for == Some(id) {
            return None;
        }
        self.compacted_for = Some(id);
        self.compacting = true;
        self.busy = true;
        let text = &self.goals[i].text;
        Some(vec![Action::Send(format!("{COMPACT_FOR}{text}"))])
    }

    /// Whether a `/compact` Relay sent is still running.
    pub fn is_compacting(&self) -> bool {
        self.compacting
    }

    /// Auto-pass met a review stop: it is marked passed and auto-pass turns
    /// off. A goal that finished before it is still cleared.
    fn reach_checkpoint(&mut self, i: usize) -> Vec<Action> {
        let now = now_secs();
        let g = &mut self.goals[i];
        g.status = GoalStatus::Done;
        g.started_at = Some(now);
        g.finished_at = Some(now);
        self.autorun = false;
        if std::mem::take(&mut self.clear_pending) {
            self.busy = true;
            self.own_clears += 1;
            return vec![Action::Send(GOAL_CLEAR.into())];
        }
        Vec::new()
    }

    fn on_tool_start(&mut self, id: String, name: String, detail: Option<String>) {
        if let (Some(d), Some(file)) = (self.doing_index(), detail.as_ref())
            && EDIT_TOOLS.contains(&name.as_str())
            && !self.goals[d].files.contains(file)
        {
            self.goals[d].files.push(file.clone());
        }
        self.turn_tools += 1;
        self.activity = Some((name.clone(), detail.as_deref().map(cut)));
        // Claude works: also when it woke up by itself, or after a limit.
        self.busy = true;
        self.rate_limited = None;
        self.running_tools.insert(id, name);
    }

    fn on_usage(&mut self, message_id: String, output: u64, context: u64) {
        // One API message is written as several lines that repeat its usage.
        if self.last_message_id.as_deref() == Some(message_id.as_str()) {
            return;
        }
        self.last_message_id = Some(message_id);
        self.context_tokens = context;
        if let Some(d) = self.doing_index() {
            let t = self.goals[d].tokens.get_or_insert(0);
            *t = t.saturating_add(output as i64);
        }
    }

    pub fn on_event(&mut self, ev: TranscriptEvent) -> Vec<Action> {
        self.count_work(now_secs());
        let tool_ended = matches!(ev, TranscriptEvent::ToolEnd { .. });
        let actions = self.board_event(ev);
        // With no tool running no permission dialog can be on screen, and one
        // would take what is typed as its answer.
        if actions.is_empty() && tool_ended && self.running_tools.is_empty() {
            return self.take_stock();
        }
        actions
    }

    fn count_work(&mut self, now: i64) {
        let last = self.last_event.replace(now);
        if self.doing_index().is_some() {
            self.worked += last.map_or(0, |t| (now - t).clamp(0, GAP_MAX));
        }
    }

    /// Asks Claude, in the turn under way, to take stock of a leg that has
    /// taken too long, once per `take_stock_after` of work. A turn can last
    /// hours, and nothing else would stop it before it ends.
    fn take_stock(&mut self) -> Vec<Action> {
        let Some(after) = self.take_stock_after else {
            return Vec::new();
        };
        let due = after.saturating_mul(i64::from(self.stocks) + 1);
        let judged = self.plain.is_none() && self.unconfirmed.is_none();
        let Some(d) = self.doing_index().filter(|_| judged && self.worked >= due) else {
            return Vec::new();
        };
        self.stocks = self.stocks.saturating_add(1);
        self.overran = Some(self.goals[d].text.clone());
        vec![Action::Send(take_stock_prompt(self.worked))]
    }

    /// The text of a leg Claude was just asked to take stock of, once.
    pub fn take_overran(&mut self) -> Option<String> {
        self.overran.take()
    }

    fn board_event(&mut self, ev: TranscriptEvent) -> Vec<Action> {
        use TranscriptEvent as E;
        match ev {
            E::UserPrompt(p) => self.on_prompt(&p),
            E::PastedCommand(p) => {
                self.busy = true;
                // Claude works on the leg, but no evaluator will say it is
                // met: it is done when this turn ends, like any prompt.
                let goal = p.strip_prefix("/goal ").map(as_typed);
                if let Some(text) = goal
                    && self.doing().is_some_and(|g| words(&g.text) == text)
                {
                    self.plain = Some(PlainLeg { text, seen: true });
                    self.unconfirmed = None;
                }
            }
            // In Claude's own queue the prompt is delivered: keeping the card
            // until Claude reads it made it look unsent for a whole long step.
            E::PromptQueued(p) => {
                self.took_along(&p);
                if self
                    .plain
                    .as_ref()
                    .is_some_and(|l| words(&l.text) == words(&p))
                {
                    self.unconfirmed = None;
                }
            }
            E::ToolStart { id, name, detail } => self.on_tool_start(id, name, detail),
            E::BackgroundStarted => self.background += 1,
            E::Woken => {
                self.busy = true;
                self.background = self.background.saturating_sub(1);
                // The turns before this one were waiting for that work.
                self.silent_turns = 0;
            }
            E::Usage {
                message_id,
                output,
                context,
            } => self.on_usage(message_id, output, context),
            E::RateLimited(msg) => {
                // Often no turn end follows, and a prompt cut short by the
                // limit is not done.
                self.rate_limited = Some(msg);
                self.busy = false;
                self.running_tools.clear();
                self.activity = None;
            }
            E::ToolEnd { id } => {
                self.running_tools.remove(&id);
            }
            E::AssistantText(t) => {
                self.awaiting_set = false;
                self.last_text = Some(t);
            }
            E::GoalSet(condition) => {
                self.goal_seen(&condition);
                self.just_set = Some(as_typed(&condition));
            }
            E::GoalStatus {
                met: true,
                condition,
                reason,
            } => {
                self.silent_turns = 0;
                self.verdict_this_turn = true;
                self.goal_met(&condition, reason);
            }
            E::GoalStatus {
                reason, condition, ..
            } => self.goal_unmet(&condition, reason),
            E::GoalCleared => self.goal_cleared(),
            // The old context size no longer holds: without this the next
            // check would see it and compact again.
            E::Compacted(after) => self.context_tokens = after.unwrap_or(0),
            E::StopBlocked => self.stop_blocked = true,
            E::TurnEnd if std::mem::take(&mut self.stop_blocked) => {
                self.held_open = true;
                return self.turn_goes_on();
            }
            // The usual closing line: the turn end before it did the work,
            // and by now Claude may be on the next leg.
            E::TurnClosed if !self.held_open => {}
            E::TurnEnd | E::TurnClosed => return self.turn_over(&E::TurnEnd),
            E::Interrupted => {
                let own = std::mem::take(&mut self.own_esc);
                self.user_stopped = !own && self.doing_index().is_some();
                return self.turn_over(&E::Interrupted);
            }
            E::CommandDone => return self.turn_over(&E::CommandDone),
        }
        Vec::new()
    }

    /// Stops the running leg at the end of a turn that left it not met, when
    /// going on is not what the user wants: they interrupted it and Claude only
    /// answered or asked them something, or it took too long and Claude was
    /// already asked to stop. Without this the `/goal` sends Claude back to it.
    fn cut_short(&mut self) -> Option<Vec<Action>> {
        let answered = self.turn_tools == 0 || self.last_text.as_deref().is_some_and(ends_asking);
        self.user_stopped &= answered;
        if !self.verdict_this_turn || self.doing_index().is_none() {
            return None;
        }
        if self.stocks > 0 {
            self.unmet_since_stock = self.unmet_since_stock.saturating_add(1);
        }
        let why = if self.user_stopped {
            USER_STOPPED
        } else if self.unmet_since_stock >= STOCK_GRACE {
            OUT_OF_TIME
        } else {
            return None;
        };
        let mut actions = self.interrupt_prefix();
        let not_yet = self.pending_reason.take();
        self.set_aside(match not_yet {
            Some(w) => format!("{why}. {w}"),
            None => why.to_string(),
        });
        self.verdict_this_turn = false;
        self.own_clears += 1;
        self.busy = true;
        actions.push(Action::Send(GOAL_CLEAR.into()));
        Some(actions)
    }

    /// Claude took a prompt.
    fn on_prompt(&mut self, p: &str) {
        self.busy = true;
        // If the limit still holds, Claude's answer says so again.
        if !p.starts_with('/') {
            self.rate_limited = None;
        }
        self.took_along(p);
        if let Some(pl) = self.plain.as_mut()
            && words(&pl.text) == words(p)
        {
            pl.seen = true;
            self.unconfirmed = None;
        }
        if is_goal_clear(p) {
            self.block_clear = false;
            self.clearing_own = self.own_clears > 0;
            self.own_clears = self.own_clears.saturating_sub(1);
        } else if let Some(condition) = p.trim().strip_prefix("/goal ") {
            self.goal_typed(condition);
        }
    }

    /// The evaluator found the goal not met yet.
    fn goal_unmet(&mut self, condition: &str, reason: Option<String>) {
        self.awaiting_set = false;
        self.goal_seen(condition);
        self.silent_turns = 0;
        self.verdict_this_turn = true;
        if self.doing_index().is_some() {
            self.stalls = if self.turn_tools == 0 {
                self.stalls.saturating_add(1)
            } else {
                0
            };
            self.pending_reason = reason;
        }
    }

    /// A Stop hook sent Claude back to work: nothing ended, but a goal Claude
    /// can only wait on shows here, one idle verdict after another.
    fn turn_goes_on(&mut self) -> Vec<Action> {
        let cut = self.cut_short();
        self.turn_tools = 0;
        self.verdict_this_turn = false;
        if let Some(stop) = cut {
            return stop;
        }
        if self.stalls >= STALL_LIMIT && self.doing_index().is_some() {
            let clear = self.pause_stalled();
            // It waits in Claude's input; the next leg must not pass it.
            self.block_clear = true;
            return clear;
        }
        Vec::new()
    }

    /// The turn, or a local command, is over: the next leg may start.
    fn turn_over(&mut self, end: &TranscriptEvent) -> Vec<Action> {
        use TranscriptEvent as E;
        self.stop_blocked = false;
        self.held_open = false;
        self.met = None;
        self.running_tools.clear();
        self.activity = None;
        self.busy = false;
        let cut = matches!(end, E::TurnEnd)
            .then(|| self.cut_short())
            .flatten();
        self.turn_tools = 0;
        // A turn end inside a compaction is not its end; the command's
        // output (or the user's Esc) is.
        if !matches!(end, E::TurnEnd) {
            self.compacting = false;
        }
        if !matches!(end, E::Interrupted) {
            self.own_esc = false;
        }
        if let Some(stop) = cut {
            return stop;
        }
        if self.rate_limited.is_some() {
            return Vec::new();
        }
        let turn_end = matches!(end, E::TurnEnd);
        if turn_end && self.plain.as_ref().is_some_and(|p| p.seen) {
            self.plain = None;
            if let Some(d) = self.doing_index() {
                let g = &mut self.goals[d];
                g.status = GoalStatus::Done;
                g.outcome = Some(Outcome::Sent);
                g.summary = self.last_text.take();
                g.finished_at = Some(now_secs());
            }
            return self.pump();
        }
        // Claude Code submits a prompt queued at the end of a turn as
        // the next one, so a passed leg gets one more turn end to show
        // up; after that it was lost and goes back to waiting.
        if !matches!(end, E::CommandDone) {
            for a in &mut self.along {
                a.2 += 1;
            }
            self.along.retain(|a| a.2 < ALONG_TURNS);
        }
        // The `/goal` command ended without setting a goal.
        if std::mem::take(&mut self.awaiting_set) && matches!(end, E::CommandDone) {
            self.set_aside(REFUSED.to_string());
            return self.pump();
        }
        if self.stalls >= STALL_LIMIT && self.doing_index().is_some() {
            return self.pause_stalled();
        }
        if self.goal_went_silent(end) {
            if self.revived {
                return self.pause_stalled();
            }
            self.revived = true;
            self.unconfirmed = Some(0);
        }
        self.verdict_this_turn = false;
        if let Some(again) = self.resend_lost(end) {
            return again;
        }
        self.pump()
    }

    /// Puts the running leg back at the head of the queue, where auto-pass
    /// skips it, with `why` on its card.
    fn set_aside(&mut self, why: String) {
        if self.doing_index().is_none() {
            return;
        }
        self.stalls = 0;
        self.unconfirmed = None;
        self.plain = None;
        self.requeue_doing();
        if let Some(g) = self.goals.first_mut() {
            g.reason = Some(why);
            self.stalled = Some(g.text.clone());
        }
    }

    /// Sets aside a leg Claude can only wait on: clears its `/goal` and puts
    /// it back at the head of the queue with the evaluator's last reason.
    /// Auto-pass stays on and skips it, so the legs after it keep running
    /// without the user; moving the paused card lets it run again.
    fn pause_stalled(&mut self) -> Vec<Action> {
        let why = self.pending_reason.take();
        self.set_aside(match &why {
            Some(w) => format!("{STALLED}. {w}"),
            None => STALLED.to_string(),
        });
        self.own_clears += 1;
        self.busy = true;
        vec![Action::Send(GOAL_CLEAR.into())]
    }

    /// Claude reported that only the user can unblock the running leg: its
    /// `/goal` is cleared at once and the leg set aside with `why`, instead
    /// of waiting for idle verdicts. With `holds_queue` the legs after it
    /// depend on it, so auto-pass stops; otherwise the queue goes on.
    /// Returns nothing when no leg is running.
    pub fn blocked(&mut self, why: &str, holds_queue: bool) -> Vec<Action> {
        if self.doing_index().is_none() {
            return Vec::new();
        }
        self.pending_reason = None;
        let why = why.trim();
        self.set_aside(if why.is_empty() {
            BLOCKED.to_string()
        } else {
            format!("{BLOCKED}. {why}")
        });
        if holds_queue {
            self.autorun = false;
        }
        self.own_clears += 1;
        self.block_clear = true;
        self.busy = true;
        vec![Action::Send(GOAL_CLEAR.into())]
    }

    /// The leg that was met in the turn `ev` ends. The verdict is written
    /// while the other Stop hooks may still run, and one of them can send
    /// Claude back to work: what the turn left is known only when it is over.
    pub fn met_in_turn(&self, ev: &TranscriptEvent) -> Option<i64> {
        let over = match ev {
            TranscriptEvent::TurnEnd => !self.stop_blocked,
            TranscriptEvent::TurnClosed => self.held_open,
            _ => false,
        };
        self.met.filter(|_| over)
    }

    /// Leg `id` was met but left something failing: auto-pass stops, since the
    /// legs after it would build on that, and its card keeps why.
    pub fn stop_after(&mut self, id: i64, why: &str) {
        self.autorun = false;
        self.mark_red(id, why);
        if let Some(g) = self.goals.iter_mut().find(|g| g.id == id) {
            g.outcome = Some(Outcome::Red);
        }
    }

    /// Leg `id` was met but left something failing: its card says so, and the
    /// queue goes on.
    pub fn mark_red(&mut self, id: i64, why: &str) {
        if let Some(g) = self.goals.iter_mut().find(|g| g.id == id) {
            g.reason = Some(match &g.reason {
                Some(r) => format!("{why}. {r}"),
                None => why.to_string(),
            });
            g.outcome = Some(Outcome::RedPassed);
        }
    }

    /// The leg whose failing tests hold the queue, until auto-pass is turned on
    /// or another leg starts.
    pub fn held_by_red(&self) -> Option<&Goal> {
        let held = |g: &&Goal| g.outcome == Some(Outcome::Red);
        self.goals.iter().rev().find(held)
    }

    /// The user went on with the tests failing: that leg holds nothing now,
    /// after a restart either.
    fn let_red_go(&mut self) {
        for g in &mut self.goals {
            if g.outcome == Some(Outcome::Red) {
                g.outcome = Some(Outcome::RedPassed);
            }
        }
    }

    /// Whether the last thing auto-pass met was a review stop, and it still
    /// waits there.
    pub fn held_for_review(&self) -> bool {
        let last = self
            .goals
            .iter()
            .rev()
            .find(|g| g.status == GoalStatus::Done && g.outcome != Some(Outcome::Sent));
        !self.autorun && self.doing().is_none() && last.is_some_and(|g| g.checkpoint)
    }

    /// Why the queue waits for the user with legs still in it, if it does.
    pub fn stop(&self) -> Option<Stop> {
        let left = self.goals.iter().any(|g| g.status == GoalStatus::Queued);
        if !left {
            None
        } else if self.held_by_red().is_some() {
            Some(Stop::Red)
        } else {
            self.held_for_review().then_some(Stop::Review)
        }
    }

    /// The text of a leg just paused for stalling, once.
    pub fn take_stalled(&mut self) -> Option<String> {
        self.stalled.take()
    }

    /// Claude showed a goal; if it is the running leg's, its `/goal` arrived.
    fn goal_seen(&mut self, condition: &str) {
        if self
            .doing_index()
            .is_some_and(|d| words(&self.goals[d].text) == as_typed(condition))
        {
            self.unconfirmed = None;
        }
    }

    /// Counts a turn that ended with no verdict on a running leg whose
    /// `/goal` Claude had confirmed; true once that happened SILENT_LIMIT
    /// times in a row, when Claude no longer has the goal.
    fn goal_went_silent(&mut self, end: &TranscriptEvent) -> bool {
        if std::mem::take(&mut self.verdict_this_turn)
            || !matches!(end, TranscriptEvent::TurnEnd)
            || self.doing_index().is_none()
            || self.unconfirmed.is_some()
            || self.plain.is_some()
        {
            return false;
        }
        self.silent_turns = self.silent_turns.saturating_add(1);
        // Background work holds the verdict back; that is not silence. A
        // server never reports an end, though, so patience has a limit too.
        let limit = if self.background > 0 {
            SILENT_LIMIT_WAITING
        } else {
            SILENT_LIMIT
        };
        if self.silent_turns < limit {
            return false;
        }
        self.silent_turns = 0;
        true
    }

    /// A turn ended and the running leg's prompt never showed up: type it
    /// again, a bounded number of times.
    fn resend_lost(&mut self, end: &TranscriptEvent) -> Option<Vec<Action>> {
        // An interrupt is the user stopping Claude: typing the goal again
        // would undo that.
        if !matches!(end, TranscriptEvent::TurnEnd) {
            return None;
        }
        let d = self.doing_index()?;
        let tries = self.unconfirmed?;
        if tries >= GOAL_RESENDS {
            self.set_aside(LOST.to_string());
            return Some(self.pump());
        }
        self.unconfirmed = Some(tries + 1);
        self.busy = true;
        let text = &self.goals[d].text;
        Some(vec![Action::Send(if self.plain.is_some() {
            text.clone()
        } else {
            format!("/goal {text}{GOAL_PROOF}")
        })])
    }

    /// Marks a passed leg done once the transcript shows Claude Code has it.
    fn took_along(&mut self, prompt: &str) {
        let Some(k) = self
            .along
            .iter()
            .position(|(_, t, _)| words(t) == words(prompt))
        else {
            return;
        };
        let (id, _, _) = self.along.remove(k);
        let Some(i) = self.goals.iter().position(|g| g.id == id) else {
            return;
        };
        let mut g = self.goals.remove(i);
        g.status = GoalStatus::Done;
        g.started_at = Some(now_secs());
        g.finished_at = g.started_at;
        g.reason = Some(PASSED_ALONG.into());
        g.outcome = Some(Outcome::Sent);
        let at = self.doing_index().map_or(0, |d| d + 1);
        self.goals.insert(at, g);
    }

    fn goal_met(&mut self, condition: &str, reason: Option<String>) {
        self.goal_seen(condition);
        let Some(d) = self.doing_index() else { return };
        // Only a goal relay sent may move the board; correlate by its text.
        if words(&self.goals[d].text) != as_typed(condition) {
            return;
        }
        let g = &mut self.goals[d];
        g.status = GoalStatus::Done;
        g.outcome = Some(Outcome::Met);
        g.summary = self.last_text.take();
        g.reason = reason;
        g.finished_at = Some(now_secs());
        self.met = Some(g.id);
        self.clear_pending = true;
    }

    /// A `/goal` reached Claude. Relay's own matches the running leg; one the
    /// user typed becomes the running leg, so the board shows what Claude
    /// works on. It replaced any goal Claude had, which goes back to the head
    /// of the queue; a queued leg with the same text is taken instead of
    /// copied.
    fn goal_typed(&mut self, condition: &str) {
        let text = as_typed(condition);
        if text.is_empty() {
            return;
        }
        // Claude Code notes a goal it takes before the command itself.
        self.awaiting_set = self.just_set.take().as_deref() != Some(text.as_str());
        if self
            .doing_index()
            .is_some_and(|d| words(&self.goals[d].text) == text)
        {
            self.unconfirmed = None;
            return;
        }
        self.requeue_doing();
        let queued = self.goals.iter().position(|g| {
            g.status == GoalStatus::Queued && !g.checkpoint && words(&g.text) == text
        });
        let mut g = match queued {
            Some(i) => self.goals.remove(i),
            None => Goal {
                id: self.next_id(),
                text,
                stacked: true,
                ..Goal::default()
            },
        };
        g.status = GoalStatus::Doing;
        g.started_at = Some(now_secs());
        g.as_prompt = Some(false);
        g.reason = None;
        self.new_leg();
        self.unconfirmed = None;
        let at = self
            .goals
            .iter()
            .position(|g| g.status != GoalStatus::Done)
            .unwrap_or(self.goals.len());
        self.goals.insert(at, g);
        self.plain = None;
        self.last_text = None;
        self.pending_reason = None;
    }

    /// The user cleared the goal by hand: the running card goes back to the
    /// head of the queue, set aside so relay does not type it again, and
    /// auto-pass goes on with the next leg instead of waiting for the user.
    fn goal_cleared(&mut self) {
        if std::mem::take(&mut self.clearing_own) {
            // The goal of a leg just stopped can land after Relay decided to
            // clear it. It is gone now, so its card must not stay running.
            if self.plain.is_none() {
                self.requeue_doing();
            }
            return;
        }
        if self.doing_index().is_none() {
            return;
        }
        self.requeue_doing();
        if let Some(g) = self.goals.first_mut() {
            g.reason = Some(CLEARED.to_string());
        }
    }

    /// Puts the running goal back at the head of the queue.
    fn requeue_doing(&mut self) {
        if let Some(d) = self.doing_index() {
            let mut g = self.goals.remove(d);
            g.status = GoalStatus::Queued;
            self.goals.insert(0, g);
            self.plain = None;
        }
    }

    /// What became of the leg a closed terminal left running. `past` is what
    /// the transcript says since the leg started, with the second of each
    /// event. Claude may have finished it; anything else, a leg that looks
    /// like it never arrived included, stays as it is, for the user.
    pub fn settle_interrupted(&mut self, past: Vec<(i64, TranscriptEvent)>) {
        use TranscriptEvent as E;
        let Some(i) = self.goals.iter().position(Goal::is_interrupted) else {
            return;
        };
        let text = words(&self.goals[i].text);
        let mut said = None;
        for (at, ev) in past {
            match ev {
                E::AssistantText(t) => said = Some(t),
                E::GoalStatus {
                    met: true,
                    condition,
                    reason,
                } if as_typed(&condition) == text => {
                    self.finished(i, at, reason, said);
                    return;
                }
                _ => {}
            }
        }
    }

    /// The user says a leg cut short needs no more work.
    pub fn mark_done(&mut self, id: i64) -> Vec<Action> {
        let cut_short = |g: &Goal| g.id == id && g.is_interrupted();
        if let Some(i) = self.goals.iter().position(cut_short) {
            self.owe_clear(id);
            let at = self.finished(i, now_secs(), Some("You marked it done".into()), None);
            self.goals[at].outcome = Some(Outcome::ByHand);
        }
        self.pump()
    }

    /// Claude Code brings a goal back when its session resumes: the one of a
    /// leg cut short that leaves the queue has to go, unless the next leg's
    /// takes its place.
    fn owe_clear(&mut self, id: i64) {
        self.clear_pending |= self.goals.iter().any(|g| g.id == id && g.is_interrupted());
    }

    /// Leg `i`, met, out of the queue and after the ones done before it.
    /// Returns its new place.
    fn finished(
        &mut self,
        i: usize,
        at: i64,
        why: Option<String>,
        summary: Option<String>,
    ) -> usize {
        let mut g = self.goals.remove(i);
        g.status = GoalStatus::Done;
        g.finished_at = Some(at);
        g.reason = why;
        g.summary = summary;
        g.outcome = Some(Outcome::Met);
        let waits = |g: &Goal| g.status != GoalStatus::Done;
        let to = self.goals.iter().position(waits);
        let to = to.unwrap_or(self.goals.len());
        self.goals.insert(to, g);
        to
    }

    /// The terminal closed or died: nothing is running any more, and the queue
    /// waits for the user to turn autorun back on.
    pub fn detach(&mut self) {
        let ran = self.doing_index().is_some();
        self.requeue_doing();
        if ran && let Some(g) = self.goals.first_mut() {
            g.reason = Some(INTERRUPTED.to_string());
        }
        // Everything else was about that terminal: a leg passed into it, a
        // usage limit or a count of silent turns must not reach the next one.
        *self = Self {
            goals: std::mem::take(&mut self.goals),
            last_id: self.last_id,
            context_tokens: self.context_tokens,
            compact_above: self.compact_above,
            take_stock_after: self.take_stock_after,
            ..Self::default()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TranscriptEvent as E;

    /// What relay types for a leg sent as `/goal`.
    fn sent(leg: &str) -> String {
        format!("/goal {leg}{GOAL_PROOF}")
    }

    #[test]
    fn proof_clause_is_sent_but_the_card_keeps_the_text_as_typed() {
        let mut e = running(&["fix the footer"]);
        let echo = sent("fix the footer");
        assert!(echo.ends_with(GOAL_PROOF) && !echo.contains('\n'));
        // Relay's own /goal echoes back with the clause: still the same leg.
        e.on_event(E::UserPrompt(echo.clone()));
        assert_eq!(e.goals().len(), 1);
        assert_eq!(e.goals()[0].text, "fix the footer");
        e.on_event(met(echo.strip_prefix("/goal ").unwrap()));
        assert_eq!(e.goals()[0].status, GoalStatus::Done);
    }

    fn met(c: &str) -> E {
        E::GoalStatus {
            met: true,
            condition: c.into(),
            reason: Some("ok".into()),
        }
    }

    fn running(goals: &[&str]) -> Engine {
        let mut e = Engine {
            autorun: true,
            ..Engine::default()
        };

        for g in goals {
            e.add_goal(g);
        }
        e
    }

    #[test]
    fn edit_changes_only_queued_goals() {
        let mut e = Engine::default();
        e.add_goal("a");
        e.add_goal("b");
        let (a, b) = (e.goals[0].id, e.goals[1].id);
        e.goals[0].status = GoalStatus::Done;
        e.edit(b, "  b   better ");
        e.edit(a, "rewritten");
        e.edit(b, "   ");
        assert_eq!(e.goals[0].text, "a");
        assert_eq!(e.goals[1].text, "b better");
    }

    #[test]
    fn a_leg_can_be_sent_as_a_prompt_or_as_goal() {
        let mut e = Engine::default();
        e.add_goal("summarize the diff");
        e.add_goal("does it build?");
        let (a, b) = (e.goals[0].id, e.goals[1].id);
        assert!(!e.goals[0].sends_as_prompt());
        assert!(
            e.goals[1].sends_as_prompt(),
            "questions go plain by default"
        );
        e.set_as_prompt(a, true);
        e.set_as_prompt(b, false);
        assert_eq!(
            e.set_autorun(true),
            vec![Action::Send("summarize the diff".into())]
        );
        e.goals[0].status = GoalStatus::Done;
        e.busy = false;
        e.plain = None;
        assert_eq!(e.pump(), vec![Action::Send(sent("does it build?"))]);
    }

    #[test]
    fn a_goal_typed_in_claude_shows_as_the_running_leg() {
        let mut e = Engine::default();
        e.add_goal("write the notes");
        e.on_event(E::UserPrompt("/goal  fix   the footer".into()));
        assert_eq!(e.goals.len(), 2);
        let d = e.doing_index().expect("a running leg");
        assert_eq!(e.goals[d].text, "fix the footer");
        assert!(e.goals[d].stacked, "it came from Claude's prompt");
        assert!(e.on_event(met("fix the footer")).is_empty());
        assert_eq!(e.goals[d].status, GoalStatus::Done);

        // Typing a queued leg's text takes that leg instead of a copy.
        e.on_event(E::UserPrompt("/goal write the notes".into()));
        assert_eq!(e.goals.len(), 2);
        assert_eq!(e.goals[1].status, GoalStatus::Doing);

        // Relay's own /goal echo changes nothing.
        e.on_event(E::UserPrompt("/goal write the notes".into()));
        assert_eq!(e.goals.len(), 2);
        e.on_event(E::UserPrompt("/goal clear".into()));
        assert_eq!(e.goals.len(), 2);
    }

    #[test]
    fn a_typed_goal_sends_the_running_one_back_to_the_queue() {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt("/goal c".into()));
        let texts: Vec<_> = e
            .goals
            .iter()
            .map(|g| (g.text.as_str(), g.status))
            .collect();
        assert_eq!(
            texts,
            [
                ("c", GoalStatus::Doing),
                ("a", GoalStatus::Queued),
                ("b", GoalStatus::Queued)
            ]
        );
    }

    #[test]
    fn the_same_text_is_queued_once() {
        let mut e = Engine::default();
        e.add_goal("fix the footer");
        e.add_goal("  fix   the footer ");
        assert_eq!(e.goals.len(), 1, "a queued copy is enough");
        e.goals[0].status = GoalStatus::Done;
        e.add_goal("fix the footer");
        assert_eq!(e.goals.len(), 2, "a finished leg can be queued again");
    }

    #[test]
    fn retry_queues_a_finished_goal_again() {
        let mut e = Engine::default();
        e.add_goal("a");
        let a = e.goals[0].id;
        e.goals[0].status = GoalStatus::Done;
        assert!(e.retry(a).is_empty(), "autorun is off, nothing is sent");
        assert_eq!(e.goals.len(), 2);
        assert_eq!(e.goals[1].text, "a");
        assert_eq!(e.goals[1].status, GoalStatus::Queued);
        assert!(e.retry(e.goals[1].id).is_empty());
        assert_eq!(e.goals.len(), 2, "only finished goals can be retried");
    }

    #[test]
    fn queues_without_autorun() {
        let mut e = Engine::default();
        assert!(e.add_goal("a").is_empty());
        assert_eq!(e.goals()[0].status, GoalStatus::Queued);
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("a"))]);
    }

    #[test]
    fn advances_on_met_then_clears_after_last() {
        let mut e = running(&["a", "b"]);
        assert_eq!(e.goals()[0].status, GoalStatus::Doing);
        e.on_event(E::AssistantText("did a".into()));
        assert!(e.on_event(met("a")).is_empty(), "wait for the turn to end");
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("b"))]);
        assert_eq!(e.goals()[0].summary.as_deref(), Some("did a"));
        e.on_event(met("b"));
        assert_eq!(
            e.on_event(E::TurnEnd),
            vec![Action::Send(GOAL_CLEAR.into())]
        );
        assert!(e.on_event(E::TurnEnd).is_empty(), "clear is sent once");
    }

    #[test]
    fn turn_end_without_met_does_not_advance() {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt(sent("a")));
        assert!(e.on_event(E::TurnEnd).is_empty());
        assert_eq!(e.goals()[1].status, GoalStatus::Queued);
    }

    #[test]
    fn foreign_goal_met_is_ignored() {
        let mut e = running(&["a"]);
        e.on_event(met("typed by hand"));
        assert_eq!(e.goals()[0].status, GoalStatus::Doing);
    }

    #[test]
    fn send_now_while_bash_runs_backgrounds_then_cancels() {
        let mut e = running(&["a"]);
        e.on_event(E::ToolStart {
            id: "t".into(),
            name: "Bash".into(),
            detail: None,
        });
        assert_eq!(
            e.send_now("also do y"),
            vec![
                Action::Key(Key::CtrlB),
                Action::WaitMs(SETTLE_SHORT_MS),
                Action::Key(Key::Esc),
                Action::WaitMs(SETTLE_LONG_MS),
                Action::Send("also do y".into()),
            ]
        );
        assert_eq!(
            e.goals()[0].status,
            GoalStatus::Doing,
            "complement keeps the goal"
        );
    }

    #[test]
    fn send_now_when_idle_types_directly() {
        let mut e = Engine::default();
        assert_eq!(e.send_now("hi"), vec![Action::Send("hi".into())]);
    }

    #[test]
    fn pass_now_joins_the_running_turn_and_keeps_its_goal() {
        let mut e = running(&["a", "b", "c"]);
        let b = e.goals()[1].id;
        // No Esc, no `/goal clear`: just the text, typed into the turn.
        assert_eq!(e.send_goal_now(b), vec![Action::Send("b".into())]);
        let status = |e: &Engine| e.goals().iter().find(|g| g.id == b).unwrap().status;
        assert_eq!(
            status(&e),
            GoalStatus::Queued,
            "done only once Claude takes it"
        );
        e.on_event(E::UserPrompt("b".into()));
        assert_eq!(e.doing().map(|g| g.text.as_str()), Some("a"));
        let b_goal = e.goals().iter().find(|g| g.id == b).unwrap();
        assert_eq!(
            (b_goal.status, b_goal.reason.as_deref()),
            (GoalStatus::Done, Some(PASSED_ALONG))
        );
        // The running leg still finishes on its own goal.
        e.on_event(met("a"));
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("c"))]);
    }

    #[test]
    fn a_passed_leg_leaves_the_queue_once_claude_code_queues_it() {
        let mut e = running(&["a", "b"]);
        let b = e.goals()[1].id;
        e.send_goal_now(b);
        e.on_event(E::PromptQueued("someone else's".into()));
        assert!(e.is_passing(b));
        e.on_event(E::PromptQueued("b".into()));
        let done = |e: &Engine| {
            e.goals()
                .iter()
                .filter(|g| g.text == "b" && g.status == GoalStatus::Done)
                .count()
        };
        assert_eq!((done(&e), e.is_passing(b)), (1, false));
        // Claude reads it later, even turns later: no copy and no second send.
        e.on_event(met("a"));
        let clear = vec![Action::Send(GOAL_CLEAR.into())];
        assert_eq!(e.on_event(E::TurnEnd), clear, "nothing left to send");
        e.on_event(E::UserPrompt("b".into()));
        assert_eq!(e.on_event(E::TurnEnd), Vec::new());
        assert_eq!((done(&e), e.goals().len()), (1, 2));
    }

    #[test]
    fn a_goal_lost_during_a_compaction_is_typed_again() {
        let mut e = running(&["a", "b"]);
        e.on_event(met("a"));
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("b"))]);
        // The keys land while Claude compacts: no "Goal set", only the turn
        // hk starts afterwards, which ends with no verdict.
        e.on_event(E::UserPrompt("[hk] continue the work".into()));
        assert_eq!(
            e.on_event(E::TurnEnd),
            vec![Action::Send(sent("b"))],
            "typed again"
        );
        // This time it arrives; later turn ends wait for the verdict.
        e.on_event(E::UserPrompt(sent("b")));
        e.on_event(E::GoalStatus {
            met: false,
            condition: sent("b").trim_start_matches("/goal ").into(),
            reason: None,
        });
        assert_eq!(e.on_event(E::TurnEnd), Vec::new());
    }

    fn not_met(c: &str) -> E {
        E::GoalStatus {
            met: false,
            condition: c.into(),
            reason: Some("needs the adapter".into()),
        }
    }

    #[test]
    fn a_leg_claude_can_only_wait_on_is_paused_after_three_idle_verdicts() {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt(sent("a")));
        // Turns with work never count, however many are not met.
        for _ in 0..5 {
            e.on_event(E::ToolStart {
                id: "t".into(),
                name: "Bash".into(),
                detail: None,
            });
            e.on_event(not_met("a"));
            assert_eq!(e.on_event(E::TurnEnd), Vec::new());
        }
        // "Still waiting for the adapter", with no tool: two are tolerated.
        for _ in 0..2 {
            e.on_event(not_met("a"));
            assert_eq!(e.on_event(E::TurnEnd), Vec::new());
        }
        e.on_event(not_met("a"));
        assert_eq!(
            e.on_event(E::TurnEnd),
            vec![Action::Send(GOAL_CLEAR.into())]
        );
        let head = &e.goals()[0];
        assert_eq!((head.text.as_str(), head.status), ("a", GoalStatus::Queued));
        assert!(head.reason.as_deref().unwrap().starts_with(STALLED));
        assert!(e.autorun, "auto-pass stays on");
        assert_eq!(e.take_stalled().as_deref(), Some("a"));
        assert_eq!(e.take_stalled(), None);
        // Once the clear is through, the next leg starts and the paused one
        // is skipped, so the queue goes on without the user.
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        assert_eq!(e.on_event(E::CommandDone), vec![Action::Send(sent("b"))]);
        e.on_event(E::UserPrompt(sent("b")));
        e.on_event(E::GoalStatus {
            met: true,
            condition: "b".into(),
            reason: None,
        });
        assert_eq!(
            e.on_event(E::TurnEnd),
            vec![Action::Send(GOAL_CLEAR.into())]
        );
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        assert_eq!(
            e.on_event(E::CommandDone),
            Vec::new(),
            "a is not sent again"
        );
        // Moving the paused card is the user letting it run again.
        let a = e.goals()[0].id;
        e.reorder(a, 0);
        assert!(!e.goals()[0].is_stalled());
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("a"))]);
    }

    #[test]
    fn a_leg_for_the_user_is_never_sent_to_claude() {
        let mut e = Engine::default();
        e.add_goal("User: create the tenant");
        e.add_goal("b");
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("b"))]);
        assert_eq!(e.goals()[0].status, GoalStatus::Queued);
    }

    /// Claude reports the leg blocked mid-turn; the clear reaches Claude
    /// after that turn ends.
    fn block_mid_turn(holds_queue: bool) -> Engine {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt(sent("a")));
        assert_eq!(
            e.blocked("approve the production bypass", holds_queue),
            vec![Action::Send(GOAL_CLEAR.into())]
        );
        let head = &e.goals()[0];
        assert_eq!((head.text.as_str(), head.status), ("a", GoalStatus::Queued));
        assert_eq!(
            head.reason.as_deref(),
            Some("Blocked: Claude needs you. approve the production bypass")
        );
        assert_eq!(e.take_stalled().as_deref(), Some("a"));
        e.on_event(not_met("a"));
        assert_eq!(
            e.on_event(E::TurnEnd),
            Vec::new(),
            "nothing starts before the clear"
        );
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        e
    }

    #[test]
    fn a_blocked_leg_is_set_aside_and_the_queue_goes_on() {
        let mut e = block_mid_turn(false);
        assert!(e.autorun);
        assert_eq!(e.on_event(E::CommandDone), vec![Action::Send(sent("b"))]);
    }

    #[test]
    fn a_blocked_leg_the_rest_depends_on_holds_the_queue() {
        let mut e = block_mid_turn(true);
        assert!(!e.autorun);
        assert_eq!(e.on_event(E::CommandDone), Vec::new());
        // Moving the card and turning auto-pass on runs it again.
        let a = e.goals()[0].id;
        e.reorder(a, 0);
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("a"))]);
    }

    #[test]
    fn blocked_with_no_running_leg_does_nothing() {
        let mut e = Engine::default();
        e.add_goal("a");
        assert_eq!(e.blocked("x", false), Vec::new());
        assert_eq!(e.goals()[0].reason, None);
    }

    #[test]
    fn a_goal_that_never_arrives_is_typed_again_only_twice() {
        let mut e = running(&["a"]);
        e.on_event(E::UserPrompt("unrelated".into()));
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("a"))]);
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("a"))]);
        assert_eq!(e.on_event(E::TurnEnd), Vec::new());
    }

    #[test]
    fn a_passed_prompt_lost_in_a_dialog_goes_back_to_waiting() {
        let mut e = running(&["a", "b", "c"]);
        let b = e.goals()[1].id;
        e.send_goal_now(b);
        // The keys went into a dialog: no UserPrompt ever comes.
        e.on_event(met("a"));
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("c"))]);
        e.on_event(met("c"));
        let next = e.on_event(E::TurnEnd);
        assert_eq!(next, vec![Action::Send(sent("b"))], "b runs, not lost");
    }

    #[test]
    fn a_passed_prompt_taken_after_the_turn_ends_runs_once() {
        let mut e = running(&["a", "b", "c"]);
        let b = e.goals()[1].id;
        e.send_goal_now(b);
        e.on_event(met("a"));
        // Claude Code submits the queued prompt as the next turn.
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("c"))]);
        e.on_event(E::UserPrompt("b".into()));
        let b_goal = e.goals().iter().find(|g| g.id == b).unwrap();
        assert_eq!(b_goal.status, GoalStatus::Done);
        e.on_event(met("c"));
        e.on_event(E::TurnEnd);
        let sent_b = e
            .goals()
            .iter()
            .filter(|g| g.status == GoalStatus::Queued)
            .count();
        assert_eq!(sent_b, 0, "b is not queued again");
    }

    #[test]
    fn pass_now_twice_sends_the_prompt_once() {
        let mut e = running(&["a", "b"]);
        let b = e.goals()[1].id;
        assert_eq!(e.send_goal_now(b), vec![Action::Send("b".into())]);
        assert!(e.is_passing(b));
        assert_eq!(
            e.send_goal_now(b),
            Vec::new(),
            "a second click types nothing"
        );
        e.on_event(E::UserPrompt("b".into()));
        assert!(!e.is_passing(b));
    }

    #[test]
    fn pass_now_after_an_interrupt_does_not_start_a_second_leg() {
        let mut e = running(&["a", "b"]);
        let b = e.goals()[1].id;
        e.on_event(E::Interrupted);
        assert!(!e.is_busy());
        assert_eq!(e.send_goal_now(b), vec![Action::Send("b".into())]);
        let doing = e
            .goals()
            .iter()
            .filter(|g| g.status == GoalStatus::Doing)
            .count();
        assert_eq!(doing, 1);
    }

    #[test]
    fn pass_now_while_idle_is_done_when_its_own_turn_ends() {
        let mut e = Engine::new(Vec::new());
        e.add_goal("b");
        e.add_goal("a");
        let b = e.goals()[0].id;
        assert_eq!(e.send_goal_now(b), vec![Action::Send("b".into())]);
        e.set_autorun(true);
        e.on_event(E::UserPrompt("b".into()));
        e.on_event(E::AssistantText("did b".into()));
        let next = e.on_event(E::TurnEnd);
        let b_goal = e.goals().iter().find(|g| g.id == b).unwrap();
        assert_eq!(
            (b_goal.status, b_goal.summary.as_deref()),
            (GoalStatus::Done, Some("did b"))
        );
        assert_eq!(b_goal.outcome, Some(Outcome::Sent), "nothing checked it");
        assert_eq!(next, vec![Action::Send(sent("a"))]);
    }

    #[test]
    fn a_question_leg_goes_as_a_plain_prompt() {
        let mut e = Engine::new(Vec::new());
        assert!(e.set_autorun(true).is_empty());
        assert_eq!(
            e.add_goal("como va?"),
            vec![Action::Send("como va?".into())]
        );
        e.on_event(E::UserPrompt("como va?".into()));
        e.add_goal("fix the footer");
        let next = e.on_event(E::TurnEnd);
        assert_eq!(e.goals()[0].status, GoalStatus::Done);
        assert_eq!(next, vec![Action::Send(sent("fix the footer"))]);
        assert!(is_question("¿listo"));
        assert!(!is_question("fix why it fails"));
    }

    #[test]
    fn reorder_and_delete() {
        let mut e = Engine::new(Vec::new());
        for g in ["a", "b", "c"] {
            e.add_goal(g);
        }
        e.reorder(3, 0);
        let order: Vec<_> = e.goals().iter().map(|g| g.text.as_str()).collect();
        assert_eq!(order, ["c", "a", "b"]);
        e.delete(1);
        assert_eq!(e.goals().len(), 2);
    }

    #[test]
    fn running_goal_cannot_be_deleted() {
        let mut e = running(&["a"]);
        e.delete(1);
        assert_eq!(e.goals().len(), 1);
    }

    #[test]
    fn a_met_leg_is_judged_when_its_turn_is_over() {
        let mut e = running(&["a", "b"]);
        assert_eq!(e.met_in_turn(&E::TurnEnd), None);
        e.on_event(met("a"));
        // hk sent Claude back to work after the verdict: not over yet.
        e.on_event(E::StopBlocked);
        assert_eq!(e.met_in_turn(&E::TurnEnd), None);
        assert!(e.on_event(E::TurnEnd).is_empty());
        assert_eq!(e.met_in_turn(&E::AssistantText("fixed".into())), None);
        // The next stop goes through, or Claude gives up on the hook.
        assert_eq!(e.met_in_turn(&E::TurnEnd), Some(1));
        assert_eq!(e.met_in_turn(&E::TurnClosed), Some(1));
        e.stop_after(1, "Met, but `x` fails");
        assert_eq!(e.goals()[0].outcome, Some(Outcome::Red));
        assert!(e.on_event(E::TurnEnd).is_empty(), "the next leg waits");
        assert_eq!(e.held_by_red().map(|g| g.id), Some(1));
        assert_eq!(e.met_in_turn(&E::TurnEnd), None, "said once");
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("b"))]);
        // The closing line of a turn already over ends nothing.
        e.on_event(met("b"));
        assert_eq!(e.met_in_turn(&E::TurnClosed), None);
    }

    #[test]
    fn a_red_leg_goes_again_before_the_rest() {
        let mut e = running(&["a", "b"]);
        e.on_event(met("a"));
        e.stop_after(1, "Met, but `x` fails");
        e.on_event(E::TurnEnd);
        assert_eq!(e.again(1), vec![Action::Send(sent("a"))]);
        let left: Vec<_> = e
            .goals()
            .iter()
            .map(|g| (g.text.as_str(), g.status))
            .collect();
        assert_eq!(
            left,
            [
                ("a", GoalStatus::Done),
                ("a", GoalStatus::Doing),
                ("b", GoalStatus::Queued)
            ]
        );
        assert!(e.held_by_red().is_none());
        assert_eq!(e.doing().and_then(|g| g.outcome), None);
    }

    #[test]
    fn one_leg_starts_with_its_goal_and_auto_pass_stays_off() {
        let mut e = Engine::default();
        e.add_goal("a");
        e.add_goal("b");
        let b = e.goals()[1].id;
        assert_eq!(e.start_leg(b), vec![Action::Send(sent("b"))]);
        assert!(e.start_leg(1).is_empty(), "one at a time");
        e.on_event(met("b"));
        e.on_event(E::TurnEnd);
        assert!(!e.autorun);
        let of = |t: &str| e.goals().iter().find(|g| g.text == t).unwrap();
        assert_eq!(of("b").outcome, Some(Outcome::Met));
        assert_eq!(of("a").status, GoalStatus::Queued);
    }

    #[test]
    fn a_red_leg_holds_nothing_once_the_user_went_on() {
        let mut e = running(&["a", "b"]);
        e.on_event(met("a"));
        e.stop_after(1, "Met, but `x` fails");
        e.on_event(E::TurnEnd);
        e.set_autorun(true);
        e.halt();
        assert!(!e.autorun && e.held_by_red().is_none());
        let a = e.goals().iter().find(|g| g.id == 1).unwrap();
        assert_eq!(a.outcome, Some(Outcome::RedPassed));
        let again = Engine::new(e.goals().to_vec());
        assert!(again.held_by_red().is_none(), "after a restart either");
    }

    #[test]
    fn a_red_leg_goes_again_the_way_it_went() {
        let mut e = Engine::default();
        e.add_goal("does it build?");
        e.set_as_prompt(1, false);
        e.set_autorun(true);
        e.on_event(met("does it build?"));
        e.stop_after(1, "Met, but `x` fails");
        e.on_event(E::TurnEnd);
        assert_eq!(e.again(1), vec![Action::Send(sent("does it build?"))]);
    }

    #[test]
    fn a_leg_never_starts_into_a_pending_clear_or_compaction() {
        let mut e = running(&["a", "b"]);
        let b = e.goals()[1].id;
        e.blocked("needs a key", true);
        e.on_event(E::TurnEnd);
        assert!(!e.can_start());
        assert!(e.start_leg(b).is_empty(), "the clear would wipe it");

        let mut e = Engine::default();
        e.add_goal("a");
        e.compacting = true;
        assert!(e.start_leg(1).is_empty(), "the keys would be lost");
        e.compacting = false;
        assert_eq!(e.start_leg(1), vec![Action::Send(sent("a"))]);
    }

    #[test]
    fn a_leg_passed_at_a_review_stop_does_not_hide_the_stop() {
        let mut e = running(&["a"]);
        e.add_checkpoint();
        e.add_goal("b");
        e.add_goal("c");
        e.on_event(met("a"));
        e.on_event(E::TurnEnd);
        e.on_event(E::CommandDone);
        let b = e.goals()[2].id;
        e.send_goal_now(b);
        e.on_event(E::UserPrompt("b".into()));
        e.on_event(E::TurnEnd);
        assert_eq!(e.goals()[2].outcome, Some(Outcome::Sent));
        assert!(e.held_for_review());
        assert_eq!(e.stop(), Some(Stop::Review));
        e.set_autorun(true);
        assert_eq!(e.stop(), None);
    }

    #[test]
    fn a_review_stop_says_it_holds_the_queue() {
        let mut e = running(&["a"]);
        e.add_checkpoint();
        e.add_goal("b");
        e.on_event(met("a"));
        e.on_event(E::TurnEnd);
        assert!(e.held_for_review());
        e.on_event(E::CommandDone);
        e.set_autorun(true);
        assert!(!e.held_for_review());
    }

    #[test]
    fn manual_clear_sets_the_leg_aside_and_goes_on() {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        assert!(e.autorun, "auto-pass stays on");
        let head = &e.goals()[0];
        assert_eq!((head.text.as_str(), head.status), ("a", GoalStatus::Queued));
        assert!(head.is_stalled(), "a is not typed again");
        assert_eq!(e.on_event(E::CommandDone), vec![Action::Send(sent("b"))]);
    }

    #[test]
    fn a_goal_claude_lost_is_typed_again_then_set_aside() {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt(sent("a")));
        e.on_event(not_met("a"));
        e.on_event(E::ToolStart {
            id: "t".into(),
            name: "Bash".into(),
            detail: None,
        });
        assert_eq!(e.on_event(E::TurnEnd), Vec::new());
        // The session was resumed: turns end and no verdict comes any more.
        assert_eq!(e.on_event(E::TurnEnd), Vec::new());
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("a"))]);
        // Typing it again did not bring the evaluator back either.
        e.on_event(E::UserPrompt(sent("a")));
        assert_eq!(e.on_event(E::TurnEnd), Vec::new());
        assert_eq!(
            e.on_event(E::TurnEnd),
            vec![Action::Send(GOAL_CLEAR.into())]
        );
        assert!(e.goals()[0].is_stalled());
        assert!(e.autorun);
    }

    #[test]
    fn restored_doing_goal_does_not_resume() {
        let g = Goal {
            id: 1,
            text: "a".into(),
            status: GoalStatus::Doing,
            summary: None,
            reason: None,
            ..Goal::default()
        };
        let mut e = Engine::new(vec![g]);
        assert_eq!(e.goals()[0].status, GoalStatus::Queued);
        assert!(e.on_event(E::TurnEnd).is_empty());
    }

    #[test]
    fn user_clear_after_own_noop_clear_is_still_seen() {
        let mut e = running(&["a"]);
        e.on_event(met("a"));
        e.on_event(E::TurnEnd); // relay sends its own /goal clear
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::CommandDone); // "No goal set": no GoalCleared
        e.add_goal("b");
        assert_eq!(e.goals()[1].status, GoalStatus::Doing);
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        assert!(e.autorun, "a clear typed by the user sets b aside");
        assert!(e.goals().iter().any(|g| g.text == "b" && g.is_stalled()));
    }

    #[test]
    fn a_leg_cut_short_holds_the_queue_until_the_user_decides() {
        let mut e = running(&["a", "b"]);
        e.detach();
        assert!(!e.is_busy());
        assert!(e.goals()[0].is_interrupted());
        // Neither sent again nor passed over.
        assert!(e.set_autorun(true).is_empty());
        // Another start of Relay says the same.
        let mut e = Engine::new(running(&["a", "b"]).goals().to_vec());
        assert!(e.set_autorun(true).is_empty());
        e.reorder(1, 0);
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("a"))]);

        let mut e = Engine::new(running(&["a", "b"]).goals().to_vec());
        e.autorun = true;
        assert_eq!(e.mark_done(1), vec![Action::Send(sent("b"))]);
        assert_eq!(e.goals()[0].status, GoalStatus::Done);
        // Claude Code brings the old goal back; with nothing after it, it goes.
        let clear = vec![Action::Send(GOAL_CLEAR.into())];
        let mut e = Engine::new(running(&["a"]).goals().to_vec());
        e.autorun = true;
        assert_eq!(e.mark_done(1), clear);
        let mut e = Engine::new(running(&["a"]).goals().to_vec());
        e.delete(1);
        assert_eq!(e.set_autorun(true), clear);
        // In another session's queue there is nothing half done to wait for.
        let mut e = Engine::new(running(&["a"]).goals().to_vec());
        let mut other = Engine::default();
        other.push_goal(e.take_goal(1).unwrap());
        assert_eq!(other.set_autorun(true), vec![Action::Send(sent("a"))]);
        assert_eq!(e.set_autorun(true), clear);
        // Only a leg cut short is marked by hand.
        let mut e = running(&["a", "b"]);
        assert!(e.mark_done(2).is_empty());
        assert_eq!(e.goals()[1].status, GoalStatus::Queued);
    }

    #[test]
    fn the_transcript_says_how_a_leg_cut_short_ended() {
        let cut = || {
            let mut old = running(&["old"]);
            old.on_event(met("old"));
            let mut goals = old.goals().to_vec();
            goals.extend(running(&["", "a", "b"]).goals().to_vec());
            goals[1].id = 2;
            goals[2].id = 3;
            Engine::new(goals)
        };
        let typed = |t: &str| E::UserPrompt(sent(t));
        // Met after Relay stopped reading: done, and the queue goes on.
        let mut e = cut();
        e.settle_interrupted(vec![
            (10, typed("a")),
            (12, E::AssistantText("all green".into())),
            (15, met(typed_condition("a").as_str())),
        ]);
        let texts: Vec<_> = e.goals().iter().map(|g| g.text.as_str()).collect();
        assert_eq!(texts, ["old", "a", "b"]);
        let a = &e.goals()[1];
        assert_eq!((a.status, a.finished_at), (GoalStatus::Done, Some(15)));
        assert_eq!(a.summary.as_deref(), Some("all green"));
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("b"))]);
        // Another goal's verdict is not its own.
        let mut e = cut();
        e.settle_interrupted(vec![(10, typed("a")), (15, met("c"))]);
        assert!(e.goals()[0].is_interrupted());
        // Not seen there at all, as after a `/clear`: no reason to repeat it.
        let mut e = cut();
        e.settle_interrupted(vec![(10, typed("something else"))]);
        assert!(e.set_autorun(true).is_empty());
    }

    /// What Claude Code repeats back for a leg sent as `/goal`.
    fn typed_condition(leg: &str) -> String {
        sent(leg).trim_start_matches("/goal ").to_string()
    }

    #[test]
    fn multi_line_goal_becomes_one_line() {
        let mut e = running(&["fix\n  the   bug"]);
        assert_eq!(e.goals()[0].text, "fix the bug");
        e.on_event(met("fix the bug"));
        assert_eq!(e.goals()[0].status, GoalStatus::Done);
    }

    fn usage(id: &str, output: u64) -> E {
        E::Usage {
            message_id: id.into(),
            output,
            context: 1000,
        }
    }

    #[test]
    fn split_goals_drops_list_markers_and_blanks() {
        let t = "- fix a\n\n* fix b\n1. fix c\n2) fix d\n• fix e\n- [ ] fix f";
        assert_eq!(
            split_goals(t),
            ["fix a", "fix b", "fix c", "fix d", "fix e", "fix f"]
        );
        assert_eq!(split_goals("2024 plan"), ["2024 plan"]);
        assert_eq!(split_goals("- only one"), ["only one"]);
        // Prose stays one leg even when it spans lines.
        assert_eq!(
            split_goals("Fix the login.\nThen check:\n- tests"),
            ["Fix the login. Then check: - tests"]
        );
        assert!(split_goals("  \n ").is_empty());
    }

    #[test]
    fn leg_counts_tokens_once_per_message_and_files_once() {
        let mut e = running(&["a"]);
        e.on_event(usage("m1", 10));
        e.on_event(usage("m1", 10));
        e.on_event(usage("m2", 5));
        for id in ["t1", "t2"] {
            e.on_event(E::ToolStart {
                id: id.into(),
                name: "Edit".into(),
                detail: Some("/x.rs".into()),
            });
        }
        e.on_event(E::ToolStart {
            id: "t3".into(),
            name: "Read".into(),
            detail: Some("/y.rs".into()),
        });
        let g = e.doing().expect("running");
        assert_eq!(
            (g.tokens, g.files.clone()),
            (Some(15), vec!["/x.rs".to_string()])
        );
        assert_eq!(e.activity(), Some(("Read", Some("/y.rs"))));
        assert_eq!(e.context_tokens(), 1000);
        e.on_event(E::TurnEnd);
        assert_eq!(e.activity(), None);
    }

    #[test]
    fn unmet_reason_shows_until_next_leg() {
        let mut e = running(&["a", "b"]);
        e.on_event(E::GoalStatus {
            met: false,
            condition: "a".into(),
            reason: Some("tests fail".into()),
        });
        assert_eq!(e.pending_reason(), Some("tests fail"));
        e.on_event(met("a"));
        e.on_event(E::TurnEnd);
        assert_eq!(e.pending_reason(), None);
    }

    #[test]
    fn checkpoint_stops_auto_pass_and_clears_the_goal() {
        let mut e = running(&["a"]);
        e.add_checkpoint();
        e.add_goal("b");
        e.on_event(met("a"));
        assert_eq!(
            e.on_event(E::TurnEnd),
            vec![Action::Send("/goal clear".into())]
        );
        assert!(!e.autorun);
        assert!(e.goals()[1].checkpoint && e.goals()[1].status == GoalStatus::Done);
        assert_eq!(e.goals()[2].status, GoalStatus::Queued);
        // Turning auto-pass on again runs the leg after the stop.
        e.on_event(E::CommandDone);
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("b"))]);
    }

    #[test]
    fn usage_limit_holds_the_queue_until_resumed() {
        let mut e = running(&["a"]);
        e.on_event(E::RateLimited("hit your limit".into()));
        e.on_event(E::TurnEnd);
        assert_eq!(e.rate_limited(), Some("hit your limit"));
        assert_eq!(
            e.resume_after_limit(),
            vec![Action::Send("continue".into())]
        );
        assert_eq!(e.resume_after_limit(), vec![]);
    }

    #[test]
    fn legs_move_between_sessions_and_deletes_undo() {
        let mut a = Engine::default();
        a.add_goal("x");
        a.add_goal("y");
        let mut b = Engine::default();
        b.add_goal("z");
        let g = a.take_goal(1).expect("queued");
        b.push_goal(g);
        assert_eq!(b.goals()[1].text, "x");
        assert_eq!(b.goals()[1].id, 2);
        let y = a.goals()[0].clone();
        a.delete(y.id);
        a.restore(y, 0);
        assert_eq!(a.goals()[0].text, "y");
    }

    #[test]
    fn halt_requeues_the_leg_and_stops_auto_pass() {
        let mut e = running(&["a", "b"]);
        assert_eq!(
            e.halt(),
            vec![
                Action::Key(Key::Esc),
                Action::WaitMs(SETTLE_LONG_MS),
                Action::Send("/goal clear".into())
            ]
        );
        assert!(!e.autorun && e.doing().is_none());
        assert_eq!(e.goals()[0].text, "a");
        // Its own clear does not count as the user's.
        e.on_event(E::UserPrompt("/goal clear".into()));
        e.on_event(E::GoalCleared);
        assert_eq!(e.halt(), vec![]);
    }

    /// The keys that stop a turn and clear its goal.
    fn stop_and_clear() -> Vec<Action> {
        vec![
            Action::Key(Key::Esc),
            Action::WaitMs(SETTLE_LONG_MS),
            Action::Send(GOAL_CLEAR.into()),
        ]
    }

    /// The evaluator sends Claude back to leg `a` at the end of its turn.
    fn sent_back(e: &mut Engine) -> Vec<Action> {
        e.on_event(E::StopBlocked);
        e.on_event(not_met("a"));
        e.on_event(E::TurnEnd)
    }

    fn a_tool(e: &mut Engine) -> Vec<Action> {
        e.on_event(E::ToolStart {
            id: "t".into(),
            name: "Bash".into(),
            detail: None,
        });
        e.on_event(E::ToolEnd { id: "t".into() })
    }

    /// Leg `a` of two runs and the user interrupts it to say something.
    fn interrupted_by_the_user() -> Engine {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt(sent("a")));
        a_tool(&mut e);
        e.on_event(E::Interrupted);
        e.on_event(E::UserPrompt("what do we have so far?".into()));
        e
    }

    #[test]
    fn a_leg_the_user_interrupted_waits_once_claude_answered() {
        let mut e = interrupted_by_the_user();
        e.on_event(E::AssistantText("Three of five.".into()));
        assert_eq!(sent_back(&mut e), stop_and_clear());
        assert_eq!(e.take_stalled().as_deref(), Some("a"));
        // Relay's own Esc and clear end: nothing else starts.
        assert!(e.on_event(E::Interrupted).is_empty());
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        assert!(e.on_event(E::CommandDone).is_empty(), "b waits for a");
        let a = e.goals()[0].clone();
        assert!(a.is_interrupted() && a.is_stalled());
        assert!(a.reason.is_some_and(|r| r.starts_with(USER_STOPPED)));
        assert_eq!(e.again(a.id), vec![Action::Send(sent("a"))]);
        assert_eq!(e.goals()[0].reason, None);
    }

    #[test]
    fn a_question_from_claude_after_an_interruption_waits_for_its_answer() {
        let mut e = interrupted_by_the_user();
        a_tool(&mut e);
        e.on_event(E::AssistantText(
            "Two ways. **Which one do you want?**".into(),
        ));
        assert_eq!(sent_back(&mut e), stop_and_clear());
    }

    #[test]
    fn a_correction_claude_acts_on_does_not_stop_the_leg() {
        let mut e = interrupted_by_the_user();
        a_tool(&mut e);
        e.on_event(E::AssistantText("Done that way.".into()));
        assert!(sent_back(&mut e).is_empty());
        // The interruption was dealt with: a later idle turn is not about it.
        assert!(sent_back(&mut e).is_empty());
        assert_eq!(e.doing().map(|g| g.text.as_str()), Some("a"));
    }

    #[test]
    fn text_sent_from_relay_is_not_the_user_stopping_the_leg() {
        let mut e = running(&["a"]);
        e.on_event(E::UserPrompt(sent("a")));
        e.send_now("use the other file");
        e.on_event(E::Interrupted);
        e.on_event(E::UserPrompt("use the other file".into()));
        assert!(sent_back(&mut e).is_empty());
    }

    /// Leg `a` of two after `hours` of work, asked about every hour.
    fn worked_for(hours: i64) -> Engine {
        let mut e = running(&["a", "b"]);
        e.take_stock_after = Some(3600);
        e.on_event(E::UserPrompt(sent("a")));
        e.worked = hours * 3600;
        e
    }

    #[test]
    fn a_long_leg_is_asked_to_take_stock_once_per_period() {
        let mut e = worked_for(1);
        let asked = a_tool(&mut e);
        let [Action::Send(text)] = asked.as_slice() else {
            panic!("asked {asked:?}");
        };
        assert!(text.starts_with("[Relay] This leg has taken 1 hour of work"));
        assert!(!text.contains('\n'), "a line break would send it in parts");
        assert_eq!(e.take_overran().as_deref(), Some("a"));
        assert_eq!(e.take_overran(), None);
        assert!(a_tool(&mut e).is_empty(), "asked already");
        e.worked = 2 * 3600;
        assert_eq!(a_tool(&mut e).len(), 1, "and again after another period");
        assert_eq!(e.doing().map(|g| g.text.as_str()), Some("a"));
    }

    #[test]
    fn a_long_leg_that_goes_on_after_taking_stock_is_stopped() {
        let mut e = worked_for(1);
        a_tool(&mut e);
        assert!(sent_back(&mut e).is_empty(), "it may not have read it yet");
        a_tool(&mut e);
        assert_eq!(sent_back(&mut e), stop_and_clear());
        let a = &e.goals()[0];
        assert!(a.is_interrupted(), "the queue waits");
        assert!(
            a.reason
                .as_ref()
                .is_some_and(|r| r.starts_with(OUT_OF_TIME))
        );
    }

    #[test]
    fn a_long_leg_that_is_met_ends_like_any_other() {
        let mut e = worked_for(1);
        a_tool(&mut e);
        e.on_event(met("a"));
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("b"))]);
        assert!(a_tool(&mut e).is_empty(), "b starts from zero");
    }

    #[test]
    fn nothing_is_typed_while_another_tool_may_ask_for_permission() {
        let mut e = worked_for(1);
        for id in ["one", "two"] {
            e.on_event(E::ToolStart {
                id: id.into(),
                name: "Bash".into(),
                detail: None,
            });
        }
        assert!(e.on_event(E::ToolEnd { id: "one".into() }).is_empty());
        assert_eq!(e.on_event(E::ToolEnd { id: "two".into() }).len(), 1);
    }

    #[test]
    fn a_leg_never_takes_stock_when_it_is_off_or_runs_as_a_prompt() {
        let mut e = worked_for(9);
        e.take_stock_after = None;
        assert!(a_tool(&mut e).is_empty());
        let mut e = running(&["ready?"]);
        e.take_stock_after = Some(3600);
        e.on_event(E::UserPrompt("ready?".into()));
        e.worked = 9 * 3600;
        assert!(a_tool(&mut e).is_empty());
    }

    #[test]
    fn time_asleep_is_not_work() {
        let mut e = running(&["a"]);
        e.count_work(1_000);
        e.count_work(1_600);
        assert_eq!(e.worked, 600);
        e.count_work(1_600 + 8 * 3600);
        assert_eq!(e.worked, 600 + GAP_MAX);
        e.count_work(0);
        assert_eq!(e.worked, 600 + GAP_MAX, "the clock went back");
    }

    #[test]
    fn the_wait_before_a_leg_is_not_work_on_it() {
        let mut e = Engine::default();
        e.add_goal("a");
        e.count_work(1_000);
        e.set_autorun(true);
        e.count_work(1_600);
        assert_eq!(e.worked, 0);
        e.count_work(1_700);
        assert_eq!(e.worked, 100);
        // A goal typed in Claude's own prompt starts from zero too.
        e.on_event(E::UserPrompt("/goal b".into()));
        assert_eq!((e.worked, e.last_event), (0, None));
    }

    #[test]
    fn every_word_that_clears_a_goal_sets_the_leg_aside() {
        for w in CLEAR_WORDS {
            let mut e = running(&["a", "b"]);
            e.on_event(E::UserPrompt(sent("a")));
            e.on_event(E::UserPrompt(format!("/goal {w}")));
            e.on_event(E::GoalCleared);
            assert_eq!(e.goals().len(), 2, "{w} is not a leg");
            assert_eq!(e.on_event(E::CommandDone), vec![Action::Send(sent("b"))]);
        }
    }

    #[test]
    fn a_goal_claude_refuses_is_set_aside_and_the_queue_goes_on() {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt(sent("a")));
        // The command ends and no goal was set.
        assert_eq!(e.on_event(E::CommandDone), vec![Action::Send(sent("b"))]);
        let a = e.goals().iter().find(|g| g.text == "a").unwrap();
        assert!(a.is_stalled() && a.reason.as_deref() == Some(REFUSED));
        // One that is set and only then runs is not refused.
        e.on_event(E::GoalSet(sent("b").trim_start_matches("/goal ").into()));
        e.on_event(E::UserPrompt(sent("b")));
        assert!(e.on_event(E::CommandDone).is_empty());
        assert_eq!(e.doing().map(|g| g.text.as_str()), Some("b"));
    }

    #[test]
    fn a_lost_plain_prompt_is_typed_again_then_set_aside() {
        let mut e = running(&["ready?", "b"]);
        let again = vec![Action::Send("ready?".into())];
        assert_eq!(e.on_event(E::TurnEnd), again);
        assert_eq!(e.on_event(E::TurnEnd), again);
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("b"))]);
        assert_eq!(e.goals()[0].reason.as_deref(), Some(LOST));
    }

    #[test]
    fn a_plain_leg_a_stop_hook_holds_open_is_not_done_yet() {
        let mut e = running(&["ready?"]);
        e.on_event(E::UserPrompt("ready?".into()));
        e.on_event(E::StopBlocked);
        assert!(e.on_event(E::TurnEnd).is_empty());
        assert!(e.is_busy() && e.doing().is_some());
        // Claude Code gave up on the hook: only the closing line follows.
        e.on_event(E::TurnClosed);
        assert!(!e.is_busy() && e.doing().is_none());
    }

    #[test]
    fn a_goal_stuck_behind_its_stop_hook_is_paused_once_cleared() {
        let mut e = running(&["a", "b"]);
        e.on_event(E::UserPrompt(sent("a")));
        let mut typed = Vec::new();
        for _ in 0..STALL_LIMIT {
            e.on_event(E::StopBlocked);
            e.on_event(not_met("a"));
            typed.extend(e.on_event(E::TurnEnd));
        }
        assert_eq!(typed, vec![Action::Send(GOAL_CLEAR.into())]);
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        assert_eq!(e.on_event(E::CommandDone), vec![Action::Send(sent("b"))]);
    }

    #[test]
    fn nothing_of_a_closed_terminal_reaches_the_next_one() {
        let mut e = running(&["a", "b"]);
        let b = e.goals()[1].id;
        e.send_goal_now(b);
        e.on_event(E::RateLimited("hit your limit".into()));
        e.detach();
        assert!(!e.is_passing(b) && e.rate_limited().is_none() && !e.autorun);
        e.reorder(e.goals()[0].id, 0);
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("a"))]);
        e.add_goal("c");
        assert_eq!(e.goals()[2].id, b + 1, "ids go on");
    }

    #[test]
    fn a_leg_on_its_way_to_claude_stays_as_it_is() {
        let mut e = running(&["a", "b"]);
        let b = e.goals()[1].id;
        e.send_goal_now(b);
        e.edit(b, "other");
        assert!(e.take_goal(b).is_none());
        assert_eq!(e.goals()[1].text, "b");
    }

    #[test]
    fn a_leg_started_again_drops_what_the_last_try_left() {
        let mut e = running(&["a"]);
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        e.on_event(E::CommandDone);
        assert!(e.goals()[0].is_stalled());
        e.on_event(E::UserPrompt(sent("a")));
        let a = e.doing().unwrap();
        assert!(a.reason.is_none() && !a.is_stalled());
    }

    #[test]
    fn done_items_of_a_checklist_are_not_queued() {
        assert_eq!(
            split_goals("- [x] old\n- [ ] fix   a\n* [ ] fix b"),
            ["fix a", "fix b"]
        );
    }

    #[test]
    fn a_leg_keeps_the_whole_path_of_its_files() {
        let mut e = running(&["a"]);
        let path = format!("/{}/x.rs", "deep/".repeat(30));
        e.on_event(E::ToolStart {
            id: "t".into(),
            name: "Edit".into(),
            detail: Some(path.clone()),
        });
        assert_eq!(e.goals()[0].files, [path]);
        assert!(e.activity().unwrap().1.unwrap().chars().count() <= ACTIVITY_MAX + 1);
    }

    #[test]
    fn a_goal_that_lands_after_stop_does_not_stay_running() {
        let mut e = running(&["a"]);
        assert_eq!(e.halt().last(), Some(&Action::Send(GOAL_CLEAR.into())));
        e.on_event(E::UserPrompt(sent("a")));
        assert!(e.doing().is_some());
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        e.on_event(E::CommandDone);
        assert!(e.doing().is_none());
        assert_eq!(e.set_autorun(true), vec![Action::Send(sent("a"))]);
    }

    #[test]
    fn a_goal_claude_read_as_a_paste_ends_with_its_turn() {
        let mut e = running(&["a", "b"]);
        assert_eq!(e.doing_prompt(), Some(sent("a")));
        e.on_event(E::PastedCommand(sent("a")));
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send(sent("b"))]);
        assert_eq!(e.goals()[0].status, GoalStatus::Done);
    }

    #[test]
    fn a_usage_limit_during_a_compaction_does_not_hold_the_queue() {
        let mut e = Engine {
            compact_above: Some(1),
            context_tokens: 2,
            ..Engine::default()
        };
        e.add_goal("a");
        e.set_autorun(true);
        assert!(e.is_compacting());
        e.on_event(E::RateLimited("hit your limit".into()));
        e.on_event(E::CommandDone);
        assert_eq!(e.resume_after_limit(), vec![Action::Send(sent("a"))]);
    }
}
