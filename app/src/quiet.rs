//! Sessions nobody used for days. The sidebar folds them under "Inactive",
//! so the ones in use are not lost among them.

use crate::theme::{MUTED, with_marks};
use crate::{App, session};
use eframe::egui::{self, RichText};
use relay_core::engine::{GoalStatus, now_secs};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Setting: days without use after which a session is folded; 0 never does.
const AFTER: &str = "quiet_after_days";
const DEFAULT_DAYS: i64 = 3;
const CHOICES: [(i64, &str); 5] = [
    (1, "1 day"),
    (3, "3 days"),
    (7, "1 week"),
    (14, "2 weeks"),
    (0, "Never"),
];
const DAY_SECS: i64 = 24 * 3600;
/// How long a transcript's date is trusted before it is read again: every
/// frame would mean hundreds of file lookups.
const FRESH: Duration = Duration::from_secs(300);

/// When each session's transcript last changed, and when that was read.
#[derive(Default)]
pub struct Dates(HashMap<i64, (Instant, Option<i64>)>);

fn used_key(session: i64) -> String {
    format!("used:{session}")
}

/// Notes that a session was used now: closed, or just added to the list.
pub fn touch(app: &mut App, session: i64) {
    let r = app
        .store
        .set_setting(&used_key(session), &now_secs().to_string());
    app.report(r);
}

fn days(app: &App) -> i64 {
    let set = app.store.setting(AFTER).ok().flatten();
    set.and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_DAYS)
}

fn transcript_date(app: &mut App, session: i64) -> Option<i64> {
    if let Some((read, at)) = app.ui_state.dates.0.get(&session)
        && read.elapsed() < FRESH
    {
        return *at;
    }
    let claude = app.store.session(session).ok().flatten()?.claude_id;
    let at = claude
        .and_then(|id| session::find_transcript(&id))
        .and_then(|p| p.metadata().ok()?.modified().ok())
        .and_then(|t| i64::try_from(t.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok());
    app.ui_state.dates.0.insert(session, (Instant::now(), at));
    at
}

/// The last sign of use; `None` for a session that was never used, which is
/// new and not forgotten.
fn last_used(app: &mut App, session: i64) -> Option<i64> {
    let noted = app.store.setting(&used_key(session)).ok().flatten();
    let noted = noted.and_then(|v| v.parse().ok());
    let written = transcript_date(app, session);
    let legs = app.board(session).goals().iter();
    let leg = legs.filter_map(|g| g.finished_at.or(g.started_at)).max();
    noted.max(written).max(leg)
}

/// Whether a session has nothing going on: closed, not the one on screen, and
/// with no leg left to run.
fn at_rest(app: &mut App, session: i64) -> bool {
    let shown = app.selected == Some(session);
    let pending = |s: GoalStatus| s != GoalStatus::Done;
    !app.is_live(session) && !shown && !app.board(session).goals().iter().any(|g| pending(g.status))
}

/// The sessions to fold.
pub fn sessions(app: &mut App) -> HashSet<i64> {
    let limit = days(app) * DAY_SECS;
    if limit <= 0 {
        return HashSet::new();
    }
    let now = now_secs();
    let all = app.all_sessions();
    all.into_iter()
        .map(|(id, _)| id)
        .filter(|id| at_rest(app, *id) && last_used(app, *id).is_some_and(|t| now - t >= limit))
        .collect()
}

/// "Inactive · 3", folded. It starts open when there is nothing else to show.
pub fn group(ui: &mut egui::Ui, count: usize, alone: bool, add: impl FnOnce(&mut egui::Ui)) {
    let title = RichText::new(format!("Inactive · {count}")).small();
    egui::CollapsingHeader::new(title.color(MUTED()))
        .id_salt("inactive")
        .default_open(alone)
        .show_unindented(ui, add)
        .header_response
        .on_hover_text(
            "Sessions you have not used lately. Change after how long in Settings, above",
        );
}

/// The setting, in the sidebar's Settings menu.
pub fn menu(app: &mut App, ui: &mut egui::Ui) {
    let current = days(app);
    let mut chosen = current;
    ui.label(
        RichText::new("Fold sessions not used for")
            .small()
            .color(MUTED()),
    );
    with_marks(ui, |ui| {
        ui.horizontal(|ui| {
            for (n, label) in CHOICES {
                ui.radio_value(&mut chosen, n, label);
            }
        });
    });
    if chosen != current {
        let r = app.store.set_setting(AFTER, &chosen.to_string());
        app.report(r);
    }
}
