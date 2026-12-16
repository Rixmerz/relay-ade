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
}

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
/// Time for the TUI to settle after Ctrl+B / Esc before the next input.
const SETTLE_SHORT_MS: u64 = 400;
const SETTLE_LONG_MS: u64 = 1200;

#[derive(Debug, Default)]
pub struct Engine {
    goals: Vec<Goal>,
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
}

impl Engine {
    /// Restores a board. A goal that was running when relay closed goes back to
    /// the head of the queue: its terminal is gone and must be relaunched.
    pub fn new(mut goals: Vec<Goal>) -> Self {
        if let Some(d) = goals.iter().position(|g| g.status == GoalStatus::Doing) {
            let mut g = goals.remove(d);
            g.status = GoalStatus::Queued;
            goals.insert(0, g);
        }
        Self {
            goals,
            ..Self::default()
        }
    }

    pub fn goals(&self) -> &[Goal] {
        &self.goals
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn bash_running(&self) -> bool {
        self.running_tools.values().any(|n| n == "Bash")
    }

    fn next_id(&self) -> i64 {
        self.goals.iter().map(|g| g.id).max().unwrap_or(0) + 1
    }

    fn doing_index(&self) -> Option<usize> {
        self.goals
            .iter()
            .position(|g| g.status == GoalStatus::Doing)
    }

    pub fn add_goal(&mut self, text: &str) -> Vec<Action> {
        // `/goal` takes one line, and the evaluator echoes the condition back
        // as typed; one-line text keeps that echo matching the card.
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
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

    pub fn set_autorun(&mut self, on: bool) -> Vec<Action> {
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
        let goal = self.goals.remove(from);
        let queued: Vec<usize> = (0..self.goals.len())
            .filter(|&i| self.goals[i].status == GoalStatus::Queued)
            .collect();
        let at = queued.get(to).copied().unwrap_or(self.goals.len());
        self.goals.insert(at, goal);
    }

    /// Rewrites a queued goal's text. Running and finished goals keep theirs,
    /// since Claude has already seen them.
    pub fn edit(&mut self, id: i64, text: &str) {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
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
            .find(|g| g.id == id && g.status == GoalStatus::Done)
            .map(|g| g.text.clone())
        else {
            return Vec::new();
        };
        self.add_goal(&text)
    }

    /// Deletes a goal that is not running. Confirmation is the UI's job.
    pub fn delete(&mut self, id: i64) {
        self.goals
            .retain(|g| g.id != id || g.status == GoalStatus::Doing);
    }

    /// Runs a queued goal now, interrupting the current turn if needed.
    /// A goal already running is put back at the head of the queue.
    pub fn send_goal_now(&mut self, id: i64) -> Vec<Action> {
        let Some(target) = self
            .goals
            .iter()
            .position(|g| g.id == id && g.status == GoalStatus::Queued)
        else {
            return Vec::new();
        };
        let mut actions = self.interrupt_prefix();
        if let Some(d) = self.doing_index() {
            let mut prev = self.goals.remove(d);
            prev.status = GoalStatus::Queued;
            self.goals.insert(0, prev);
            actions.push(Action::Send(GOAL_CLEAR.into()));
            self.own_clears += 1;
            actions.push(Action::WaitMs(SETTLE_LONG_MS));
        }
        let idx = self.goals.iter().position(|g| g.id == id).unwrap_or(target);
        actions.push(self.start(idx));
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
        a.push(Action::WaitMs(SETTLE_LONG_MS));
        self.running_tools.clear();
        self.busy = false;
        a
    }

    fn start(&mut self, idx: usize) -> Action {
        self.goals[idx].status = GoalStatus::Doing;
        self.goals[idx].started_at = Some(now_secs());
        self.busy = true;
        self.clear_pending = false;
        self.last_text = None;
        Action::Send(format!("/goal {}", self.goals[idx].text))
    }

    fn pump(&mut self) -> Vec<Action> {
        if !self.autorun || self.busy || self.doing_index().is_some() {
            return Vec::new();
        }
        if let Some(i) = self
            .goals
            .iter()
            .position(|g| g.status == GoalStatus::Queued)
        {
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

    pub fn on_event(&mut self, ev: TranscriptEvent) -> Vec<Action> {
        use TranscriptEvent as E;
        match ev {
            E::UserPrompt(p) => {
                self.busy = true;
                if p.trim() == GOAL_CLEAR {
                    self.clearing_own = self.own_clears > 0;
                    self.own_clears = self.own_clears.saturating_sub(1);
                }
            }
            E::ToolStart { id, name } => {
                self.running_tools.insert(id, name);
            }
            E::ToolEnd { id } => {
                self.running_tools.remove(&id);
            }
            E::AssistantText(t) => self.last_text = Some(t),
            E::GoalStatus {
                met: true,
                condition,
                reason,
            } => self.goal_met(&condition, reason),
            E::GoalStatus { .. } => {}
            E::GoalCleared => self.goal_cleared(),
            E::Interrupted | E::TurnEnd | E::CommandDone => {
                self.busy = false;
                self.running_tools.clear();
                return self.pump();
            }
        }
        Vec::new()
    }

    fn goal_met(&mut self, condition: &str, reason: Option<String>) {
        let Some(d) = self.doing_index() else { return };
        // Only a goal relay sent may move the board; correlate by its text.
        if self.goals[d].text.trim() != condition.trim() {
            return;
        }
        let g = &mut self.goals[d];
        g.status = GoalStatus::Done;
        g.summary = self.last_text.take();
        g.reason = reason;
        g.finished_at = Some(now_secs());
        self.clear_pending = true;
    }

    /// The user cleared the goal by hand: the running card goes back to the
    /// queue and autorun stops so relay does not fight the user.
    fn goal_cleared(&mut self) {
        if std::mem::take(&mut self.clearing_own) {
            return;
        }
        self.requeue_doing();
        self.autorun = false;
    }

    /// Puts the running goal back at the head of the queue.
    fn requeue_doing(&mut self) {
        if let Some(d) = self.doing_index() {
            let mut g = self.goals.remove(d);
            g.status = GoalStatus::Queued;
            self.goals.insert(0, g);
        }
    }

    /// The terminal closed or died: nothing is running any more, and the queue
    /// waits for the user to turn autorun back on.
    pub fn detach(&mut self) {
        self.requeue_doing();
        self.autorun = false;
        self.busy = false;
        self.running_tools.clear();
        self.clear_pending = false;
        self.own_clears = 0;
        self.clearing_own = false;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use TranscriptEvent as E;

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
        assert_eq!(e.set_autorun(true), vec![Action::Send("/goal a".into())]);
    }

    #[test]
    fn advances_on_met_then_clears_after_last() {
        let mut e = running(&["a", "b"]);
        assert_eq!(e.goals()[0].status, GoalStatus::Doing);
        e.on_event(E::AssistantText("did a".into()));
        assert!(e.on_event(met("a")).is_empty(), "wait for the turn to end");
        assert_eq!(e.on_event(E::TurnEnd), vec![Action::Send("/goal b".into())]);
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
    fn send_goal_now_requeues_running_goal() {
        let mut e = running(&["a", "b"]);
        let b = e.goals()[1].id;
        let acts = e.send_goal_now(b);
        assert_eq!(acts.last(), Some(&Action::Send("/goal b".into())));
        assert!(acts.contains(&Action::Send(GOAL_CLEAR.into())));
        assert_eq!(e.goals()[0].text, "a");
        assert_eq!(e.goals()[0].status, GoalStatus::Queued);
        assert_eq!(e.goals()[1].status, GoalStatus::Doing);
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
    fn manual_clear_requeues_and_stops_autorun() {
        let mut e = running(&["a"]);
        e.on_event(E::GoalCleared);
        assert!(!e.autorun);
        assert_eq!(e.goals()[0].status, GoalStatus::Queued);
        assert!(e.on_event(E::TurnEnd).is_empty());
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
    fn own_clear_from_send_now_keeps_new_goal() {
        let mut e = running(&["a", "b"]);
        let b = e.goals()[1].id;
        e.send_goal_now(b);
        e.on_event(E::UserPrompt(GOAL_CLEAR.into()));
        e.on_event(E::GoalCleared);
        assert!(e.autorun);
        assert_eq!(e.goals()[1].status, GoalStatus::Doing);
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
        assert!(!e.autorun, "a clear typed by the user stops the queue");
    }

    #[test]
    fn detach_requeues_and_unblocks() {
        let mut e = running(&["a"]);
        e.detach();
        assert!(!e.is_busy());
        assert_eq!(e.goals()[0].status, GoalStatus::Queued);
        assert_eq!(e.set_autorun(true), vec![Action::Send("/goal a".into())]);
    }

    #[test]
    fn multi_line_goal_becomes_one_line() {
        let mut e = running(&["fix\n  the   bug"]);
        assert_eq!(e.goals()[0].text, "fix the bug");
        e.on_event(met("fix the bug"));
        assert_eq!(e.goals()[0].status, GoalStatus::Done);
    }
}
