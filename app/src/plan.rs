//! A plan Claude proposes for a large goal: milestones, their legs and the
//! check that closes each. It arrives through `relay ctl plan` as a draft;
//! nothing is queued until the user approves it, so the agent never signs
//! off on its own definition of done.

use eframe::egui::{self, RichText};
use serde_json::Value;

use crate::App;
use crate::theme::{self, MUTED, TEXT, TEXT_2};

/// A milestone of the draft, with which parts the user kept.
pub struct DraftStep {
    pub name: String,
    pub gate: Option<String>,
    pub legs: Vec<(String, bool)>,
    pub on: bool,
}

pub struct Draft {
    pub session: i64,
    pub goal: String,
    pub steps: Vec<DraftStep>,
}

impl Draft {
    fn kept_legs(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| s.on)
            .map(|s| s.legs.iter().filter(|l| l.1).count())
            .sum()
    }
}

/// The plans waiting for the user, oldest first. Closing the dialog keeps
/// them; only approving or discarding one takes it out.
#[derive(Default)]
pub struct Pending {
    drafts: Vec<Draft>,
    open: bool,
    /// The plan being read; `None` lists them all.
    shown: Option<usize>,
}

impl Pending {
    /// Keeps a new plan and shows it, unless the user is reading another:
    /// swapping it under the pointer would get approved something unread.
    pub fn add(&mut self, d: Draft) {
        self.drafts.push(d);
        if !self.open {
            self.open = true;
            self.shown = Some(self.drafts.len() - 1);
        }
    }

    pub fn len(&self) -> usize {
        self.drafts.len()
    }

    /// Opens the only plan, or the list when there are several.
    pub fn review(&mut self) {
        self.open = true;
        self.shown = (self.drafts.len() == 1).then_some(0);
    }

    /// Takes a plan out. What is left shows as a list, so a second click on
    /// Approve never lands on a plan the user has not read.
    pub fn take(&mut self, i: usize) -> Option<Draft> {
        let d = (i < self.drafts.len()).then(|| self.drafts.remove(i));
        self.shown = None;
        self.open &= !self.drafts.is_empty();
        d
    }

    /// Drops the plans of sessions that no longer exist.
    pub fn retain_sessions(&mut self, exists: impl Fn(i64) -> bool) {
        let before = self.drafts.len();
        self.drafts.retain(|d| exists(d.session));
        if self.drafts.len() != before {
            self.shown = None;
            self.open &= !self.drafts.is_empty();
        }
    }
}

/// Reads a `plan` request: `{"goal": "...", "milestones": [{"name": "...",
/// "gate": "cargo test", "legs": ["..."]}]}`.
pub fn parse(session: i64, c: &Value) -> Result<Draft, String> {
    let list = c["milestones"]
        .as_array()
        .filter(|l| !l.is_empty())
        .ok_or("missing \"milestones\": a list of {name, gate?, legs}")?;
    let mut steps = Vec::new();
    for m in list {
        let name = m["name"]
            .as_str()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .ok_or("every milestone needs a \"name\"")?;
        let legs: Vec<(String, bool)> = m["legs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str().map(str::trim).filter(|l| !l.is_empty()))
            .map(|l| (l.to_string(), true))
            .collect();
        if legs.is_empty() {
            return Err(format!("milestone {name:?} has no legs"));
        }
        let gate = m["gate"]
            .as_str()
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .map(str::to_string);
        steps.push(DraftStep {
            name: name.to_string(),
            gate,
            legs,
            on: true,
        });
    }
    Ok(Draft {
        session,
        goal: c["goal"].as_str().unwrap_or_default().trim().to_string(),
        steps,
    })
}

/// The prompt that asks Claude for a plan of a large goal, without doing it.
pub fn ask_prompt(goal: &str) -> String {
    format!(
        "Plan this goal, do not implement it yet: {goal}. Split it into milestones that follow the good-practices rules (behavior spec, 1:1 logic, UI and backend parity, test coverage, real and load tests, local deploy, as they apply), each with checkable legs and the command that checks it, then propose it with `$RELAY_BIN ctl plan` as the goal-stacking skill describes."
    )
}

impl App {
    /// Turns the approved parts of the draft into milestones and legs.
    pub(crate) fn approve_plan(&mut self, d: &Draft) {
        let Some((project, _)) = self.store.session_place(d.session).ok().flatten() else {
            self.error = Some("The session of this plan no longer exists".into());
            return;
        };
        for step in d.steps.iter().filter(|s| s.on) {
            let r = self.store.add_milestone(project, &step.name);
            let Some(ms) = self.report(r) else {
                continue;
            };
            if let Some(g) = &step.gate {
                let r = self.store.set_milestone_gate(ms, Some(g));
                self.report(r);
            }
            for (leg, keep) in &step.legs {
                if *keep {
                    self.add_milestone_leg(d.session, ms, leg);
                }
            }
        }
    }
}

/// What the user did in the dialog this frame.
enum Act {
    Show(usize),
    List,
    Approve(usize),
    Discard(usize),
    Later,
}

/// The top bar's way back to the plans that wait, while there are any.
pub fn bar_button(app: &mut App, ui: &mut egui::Ui, compact: bool) {
    let n = app.plans.len();
    if n == 0 {
        return;
    }
    let label = match (n, compact) {
        (1, true) => "Plan".to_string(),
        (1, false) => "Review plan".to_string(),
        (_, true) => format!("Plans {n}"),
        (_, false) => format!("Review {n} plans"),
    };
    if ui
        .add(theme::primary_button(&label))
        .on_hover_text("Claude proposed this; nothing is queued until you approve")
        .clicked()
    {
        app.plans.review();
    }
    ui.add_space(8.0);
}

/// The plans dialog: the list when several wait, or one plan to untick what
/// to leave out, then approve or discard. Closing it decides nothing.
pub fn dialog(app: &mut App, ctx: &egui::Context) {
    if !app.plans.open || app.plans.drafts.is_empty() {
        return;
    }
    let places: Vec<String> = app
        .plans
        .drafts
        .iter()
        .map(|d| {
            app.breadcrumb(d.session)
                .map(|(p, f, s)| format!("{p} / {f} / {s}"))
                .unwrap_or_default()
        })
        .collect();
    let shown = app.plans.shown;
    let drafts = &mut app.plans.drafts;
    let mut act = None;
    // One id per view: a shared one keeps the last view's size for a frame,
    // and the buttons move under the pointer.
    let modal = egui::Modal::new(egui::Id::unique(("plan-draft", shown)))
        .frame(theme::dialog_frame())
        .show(ctx, |ui| {
            ui.set_width(600.0);
            act = match shown {
                Some(i) => draft_ui(ui, drafts, i, &places[i]),
                None => list_ui(ui, drafts, &places),
            };
        });
    if act.is_none() && modal.should_close() {
        act = Some(Act::Later);
    }
    match act {
        Some(Act::Show(i)) => app.plans.shown = Some(i),
        Some(Act::List) => app.plans.shown = None,
        Some(Act::Approve(i)) => {
            if let Some(d) = app.plans.take(i) {
                app.approve_plan(&d);
            }
        }
        Some(Act::Discard(i)) => drop(app.plans.take(i)),
        Some(Act::Later) => app.plans.open = false,
        None => {}
    }
}

/// Every waiting plan, with its session and size.
fn list_ui(ui: &mut egui::Ui, drafts: &[Draft], places: &[String]) -> Option<Act> {
    let mut act = None;
    ui.label(
        RichText::new("Plans waiting for you")
            .font(theme::title(17.0))
            .color(TEXT()),
    );
    ui.label(
        RichText::new("Nothing is queued until you approve. Open a plan to review it.")
            .small()
            .color(MUTED()),
    );
    ui.add_space(10.0);
    egui::ScrollArea::vertical()
        .max_height(list_height(ui))
        .min_scrolled_height(list_height(ui))
        .show(ui, |ui| {
            for (i, (d, place)) in drafts.iter().zip(places).enumerate() {
                ui.push_id(i, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if ui.button("Review").clicked() {
                            act = Some(Act::Show(i));
                        }
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            let title = if d.goal.is_empty() {
                                &d.steps[0].name
                            } else {
                                &d.goal
                            };
                            ui.add(
                                egui::Label::new(RichText::new(title).color(TEXT()).strong())
                                    .truncate(),
                            );
                            let size = format!(
                                "{place} · {} milestones, {} legs",
                                d.steps.len(),
                                d.kept_legs()
                            );
                            ui.add(
                                egui::Label::new(RichText::new(size).small().color(MUTED()))
                                    .truncate(),
                            );
                        });
                    });
                });
                ui.add_space(8.0);
            }
        });
    ui.add_space(12.0);
    if ui.button("Later").clicked() {
        act = Some(Act::Later);
    }
    act
}

fn draft_ui(ui: &mut egui::Ui, drafts: &mut [Draft], i: usize, place: &str) -> Option<Act> {
    let mut act = None;
    let waiting = drafts.len();
    let d = &mut drafts[i];
    ui.label(
        RichText::new("Claude proposes a plan")
            .font(theme::title(17.0))
            .color(TEXT()),
    );
    ui.add(egui::Label::new(RichText::new(place).small().color(MUTED())).truncate());
    if !d.goal.is_empty() {
        ui.label(RichText::new(&d.goal).color(TEXT_2()));
    }
    ui.add_space(2.0);
    ui.label(
        RichText::new(
            "Nothing is queued until you approve. Untick a milestone or a leg to leave it out.",
        )
        .small()
        .color(MUTED()),
    );
    ui.add_space(10.0);
    egui::ScrollArea::vertical()
        .id_salt(("plan-steps", i))
        .max_height(list_height(ui))
        .min_scrolled_height(list_height(ui))
        .show(ui, |ui| steps_ui(ui, &mut d.steps));
    ui.add_space(12.0);
    let n = d.kept_legs();
    ui.horizontal(|ui| {
        let approve = theme::primary_button(&format!("Approve and queue {n} legs"));
        if ui.add_enabled(n > 0, approve).clicked() {
            act = Some(Act::Approve(i));
        }
        if ui
            .button("Later")
            .on_hover_text("Keeps the plan; the top bar brings it back")
            .clicked()
        {
            act = Some(Act::Later);
        }
        if ui.button("Discard").clicked() {
            act = Some(Act::Discard(i));
        }
        if waiting > 1 && ui.button(format!("All plans ({waiting})")).clicked() {
            act = Some(Act::List);
        }
    });
    act
}

/// Room for the scrolling part: a small window keeps the buttons in sight.
fn list_height(ui: &egui::Ui) -> f32 {
    (ui.ctx().content_rect().height() - 260.0).clamp(80.0, 420.0)
}

fn steps_ui(ui: &mut egui::Ui, steps: &mut [DraftStep]) {
    for (i, s) in steps.iter_mut().enumerate() {
        theme::with_marks(ui, |ui| {
            ui.checkbox(
                &mut s.on,
                RichText::new(format!("{}. {}", i + 1, s.name)).strong(),
            )
        });
        ui.add_enabled_ui(s.on, |ui| {
            ui.indent(("plan-step", i), |ui| {
                for (leg, keep) in &mut s.legs {
                    theme::with_marks(ui, |ui| ui.checkbox(keep, leg.as_str()));
                }
                let check = s.gate.as_deref().unwrap_or("the project's usual check");
                ui.label(
                    RichText::new(format!("Checked by: {check}"))
                        .small()
                        .color(MUTED()),
                );
            });
        });
        ui.add_space(6.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_plan_needs_named_milestones_with_legs() {
        assert!(parse(1, &json!({})).is_err());
        assert!(parse(1, &json!({"milestones": [{"name": "Spec"}]})).is_err());
        assert!(parse(1, &json!({"milestones": [{"legs": ["x"]}]})).is_err());
        let d = parse(
            1,
            &json!({"goal": "migrate", "milestones": [
                {"name": "Spec", "legs": ["record current behavior", " "]},
                {"name": "Port", "gate": "cargo test", "legs": ["port 1:1"]}
            ]}),
        )
        .unwrap();
        assert_eq!(d.steps.len(), 2);
        assert_eq!(d.steps[0].legs.len(), 1);
        assert_eq!(d.steps[1].gate.as_deref(), Some("cargo test"));
        assert!(d.steps.iter().all(|s| s.on));
    }
}
