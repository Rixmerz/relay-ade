//! The night shift: every open session with queued legs runs them on its own
//! (auto-pass), and when the user is back a morning report says what was
//! finished, what failed its check and what waits on them. Gates still stop
//! a milestone after two failed fixes, so a bad night ends in "Needs you",
//! not in a loop.

use eframe::egui::{self, RichText};
use relay_core::engine::{GoalStatus, Stop};
use relay_core::milestones::State;

use crate::App;
use crate::theme::{self, MUTED, TEXT, TEXT_2};

/// Unix seconds the running shift started at; absent when none runs.
pub const SINCE: &str = "shift_since";

/// What happened in one session since the shift started.
pub struct SessionReport {
    pub name: String,
    pub done: Vec<(&'static str, String, Option<i64>)>,
    pub left: usize,
    /// Why the session waits for the user.
    pub needs_you: Option<String>,
}

pub struct Report {
    pub since: i64,
    pub sessions: Vec<SessionReport>,
    /// Milestones that ran out of fixes or could not be checked.
    pub stuck: Vec<(String, String)>,
}

impl App {
    pub(crate) fn shift_since(&self) -> Option<i64> {
        self.store.setting(SINCE).ok().flatten()?.parse().ok()
    }

    /// Open sessions whose queue stopped for the user, and still has legs.
    pub(crate) fn held_sessions(&mut self) -> Vec<String> {
        let all = self.all_sessions().into_iter();
        let held = all.filter(|(id, _)| self.is_live(*id) && self.board(*id).stop().is_some());
        held.map(|(_, name)| name).collect()
    }

    /// Starts the shift: auto-pass on in every open session with queued legs,
    /// but for those whose queue stopped for the user.
    /// Returns how many sessions run.
    pub(crate) fn start_shift(&mut self) -> usize {
        let now = relay_core::engine::now_secs();
        let r = self.store.set_setting(SINCE, &now.to_string());
        self.report(r);
        let mut n = 0;
        for id in self.live_ids() {
            let queued = self
                .board(id)
                .goals()
                .iter()
                .any(|g| g.status == GoalStatus::Queued);
            if queued && self.board(id).stop().is_none() {
                let actions = self.board(id).set_autorun(true);
                self.apply(id, actions);
                n += 1;
            }
        }
        n
    }

    /// Ends the shift and opens its report.
    pub(crate) fn end_shift(&mut self) {
        if let Some(since) = self.shift_since() {
            self.shift_report = Some(self.build_report(since));
        }
        let r = self.store.set_setting(SINCE, "");
        self.report(r);
    }

    pub(crate) fn build_report(&mut self, since: i64) -> Report {
        let mut sessions = Vec::new();
        for (id, name) in self.all_sessions() {
            let stop = self.board(id).stop().map(|s| match s {
                Stop::Red => "the queue stopped: the tests fail".to_string(),
                Stop::Review => "the queue stopped for your review".to_string(),
            });
            let needs_you = self.needs_you.get(&id).cloned().or(stop);
            let goals = self.board(id).goals();
            let done: Vec<(&'static str, String, Option<i64>)> = goals
                .iter()
                .filter(|g| g.status == GoalStatus::Done && !g.checkpoint)
                .filter(|g| g.finished_at.is_some_and(|t| t >= since))
                .map(|g| {
                    (
                        crate::board::ending(g).mark,
                        g.text.clone(),
                        g.started_at.zip(g.finished_at).map(|(a, b)| b - a),
                    )
                })
                .collect();
            let left = goals
                .iter()
                .filter(|g| g.status != GoalStatus::Done)
                .count();
            if !done.is_empty() || needs_you.is_some() || left > 0 {
                sessions.push(SessionReport {
                    name,
                    done,
                    left,
                    needs_you,
                });
            }
        }
        let mut stuck = Vec::new();
        for p in self.store.projects().unwrap_or_default() {
            for m in self.store.milestones(p.id).unwrap_or_default() {
                let fixes = relay_core::milestones::MAX_FIXES;
                let still = format!("still failing after {fixes} fixes");
                let why = match m.state {
                    State::NeedsYou => still.as_str(),
                    State::Unverified => "could not be checked",
                    _ => continue,
                };
                stuck.push((format!("{} · {}", p.name, m.name), why.to_string()));
            }
        }
        Report {
            since,
            sessions,
            stuck,
        }
    }
}

/// The morning report dialog.
pub fn dialog(app: &mut App, ctx: &egui::Context) {
    let Some(rep) = app.shift_report.as_ref() else {
        return;
    };
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique("shift-report"))
        .frame(theme::dialog_frame())
        .show(ctx, |ui| {
            ui.set_width(600.0);
            let hours = (relay_core::engine::now_secs() - rep.since).max(0) as u64;
            ui.label(
                RichText::new("Night shift report")
                    .font(theme::title(17.0))
                    .color(TEXT()),
            );
            ui.label(
                RichText::new(format!("Shift started {}", crate::resume::ago(hours)))
                    .small()
                    .color(MUTED()),
            );
            ui.add_space(10.0);
            egui::ScrollArea::vertical()
                .max_height(440.0)
                .show(ui, |ui| body(ui, rep));
            ui.add_space(12.0);
            close = ui.add(theme::primary_button("Close")).clicked();
        });
    if close || modal.should_close() {
        app.shift_report = None;
    }
}

fn count(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {what}{s}")
}

fn body(ui: &mut egui::Ui, rep: &Report) {
    let done: usize = rep.sessions.iter().map(|s| s.done.len()).sum();
    let waiting: Vec<&SessionReport> = rep
        .sessions
        .iter()
        .filter(|s| s.needs_you.is_some())
        .collect();
    let red = rep.sessions.iter().flat_map(|s| &s.done);
    let red = red.filter(|(mark, ..)| *mark == "✖").count();
    let red = if red > 0 {
        format!(", {red} with failing tests")
    } else {
        String::new()
    };
    ui.label(
        RichText::new(format!(
            "{} finished{red} · {} stuck · {} waiting on you",
            crate::board::legs(done),
            count(rep.stuck.len(), "milestone"),
            count(waiting.len(), "session")
        ))
        .strong()
        .color(TEXT()),
    );
    ui.add_space(8.0);
    if !rep.stuck.is_empty() || !waiting.is_empty() {
        ui.label(RichText::new("Needs a decision").color(TEXT_2()));
        for (m, why) in &rep.stuck {
            ui.label(format!("‖ {m}: {why}"));
        }
        for s in &waiting {
            ui.label(format!(
                "‖ {}: {}",
                s.name,
                s.needs_you.as_deref().unwrap_or("")
            ));
        }
        ui.add_space(8.0);
    }
    for s in &rep.sessions {
        ui.label(RichText::new(&s.name).strong().color(TEXT()));
        for (mark, text, took) in &s.done {
            let t = took
                .map(|t| format!("  ({} min)", t.max(0) / 60))
                .unwrap_or_default();
            ui.add(egui::Label::new(format!("{mark} {text}{t}")).wrap());
        }
        if s.left > 0 {
            ui.label(
                RichText::new(crate::board::legs(s.left) + " still queued")
                    .small()
                    .color(MUTED()),
            );
        }
        ui.add_space(6.0);
    }
}
