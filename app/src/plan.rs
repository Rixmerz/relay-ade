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

/// The draft dialog: untick what to leave out, then approve or discard.
pub fn dialog(app: &mut App, ctx: &egui::Context) {
    let Some(d) = app.plan.as_mut() else { return };
    let (mut approve, mut discard) = (false, false);
    let modal = egui::Modal::new(egui::Id::unique("plan-draft"))
        .frame(theme::dialog_frame())
        .show(ctx, |ui| {
            ui.set_width(600.0);
            ui.label(
                RichText::new("Claude proposes a plan")
                    .font(theme::title(17.0))
                    .color(TEXT()),
            );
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
                .max_height(420.0)
                .show(ui, |ui| steps_ui(ui, &mut d.steps));
            ui.add_space(12.0);
            let n: usize = d
                .steps
                .iter()
                .filter(|s| s.on)
                .map(|s| s.legs.iter().filter(|l| l.1).count())
                .sum();
            ui.horizontal(|ui| {
                approve = ui
                    .add_enabled(n > 0, theme::primary_button(&format!("Approve and queue {n} legs")))
                    .clicked();
                discard = ui.button("Discard").clicked();
            });
        });
    if approve {
        if let Some(d) = app.plan.take() {
            app.approve_plan(&d);
        }
    } else if discard || modal.should_close() {
        app.plan = None;
    }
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
