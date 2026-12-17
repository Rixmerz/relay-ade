//! The night shift: every open session with queued legs runs them on its own
//! (auto-pass), and when the user is back a morning report says what was
//! finished, what failed its check and what waits on them. Gates still stop
//! a milestone after two failed fixes, so a bad night ends in "Needs you",
//! not in a loop.

use eframe::egui::{self, RichText};
use relay_core::engine::GoalStatus;
use relay_core::milestones::State;

use crate::App;
use crate::theme::{self, MUTED, TEXT, TEXT_2};

/// Unix seconds the running shift started at; absent when none runs.
pub const SINCE: &str = "shift_since";

/// What happened in one session since the shift started.
pub struct SessionReport {
    pub name: String,
    pub done: Vec<(String, Option<i64>)>,
    pub left: usize,
    pub needs_you: Option<String>,
}

pub struct Report {
    pub since: i64,
    pub sessions: Vec<SessionReport>,
    /// Milestones that ran out of fixes or could not be checked.
    pub stuck: Vec<(String, &'static str)>,
}

impl App {
    pub(crate) fn shift_since(&self) -> Option<i64> {
        self.store.setting(SINCE).ok().flatten()?.parse().ok()
    }

    /// Starts the shift: auto-pass on in every open session with queued legs.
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
            if queued {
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
            let needs_you = self.needs_you.get(&id).cloned();
            let goals = self.board(id).goals();
            let done: Vec<(String, Option<i64>)> = goals
                .iter()
                .filter(|g| g.status == GoalStatus::Done && !g.checkpoint)
                .filter(|g| g.finished_at.is_some_and(|t| t >= since))
                .map(|g| {
                    (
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
                let why = match m.state {
                    State::NeedsYou => "failed its check twice",
                    State::Unverified => "could not be checked",
                    _ => continue,
                };
                stuck.push((format!("{} · {}", p.name, m.name), why));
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
                RichText::new("While you were away")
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

fn body(ui: &mut egui::Ui, rep: &Report) {
    let done: usize = rep.sessions.iter().map(|s| s.done.len()).sum();
    let waiting: Vec<&SessionReport> = rep
        .sessions
        .iter()
        .filter(|s| s.needs_you.is_some())
        .collect();
    ui.label(
        RichText::new(format!(
            "{} finished · {} stuck · {} waiting on you",
            crate::board::legs(done),
            rep.stuck.len(),
            waiting.len()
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
        for (text, took) in &s.done {
            let t = took
                .map(|t| format!("  ({} min)", t.max(0) / 60))
                .unwrap_or_default();
            ui.add(egui::Label::new(format!("✔ {text}{t}")).wrap());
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
