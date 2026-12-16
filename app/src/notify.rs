//! Desktop notifications when a leg finishes, so the user need not watch the
//! window. Sent through `notify-send`; nothing happens where it is missing.

use relay_core::engine::{Goal, GoalStatus};

/// Title and body for the legs that finished between two board states.
pub fn finished(before: &[Goal], after: &[Goal]) -> Option<(String, String)> {
    let was_done = |id| {
        before
            .iter()
            .any(|g| g.id == id && g.status == GoalStatus::Done)
    };
    let newly: Vec<&Goal> = after
        .iter()
        .filter(|g| g.status == GoalStatus::Done && !was_done(g.id))
        .collect();
    let last = newly.last()?;
    let waiting = after
        .iter()
        .filter(|g| g.status != GoalStatus::Done)
        .count();
    let title = if waiting == 0 {
        "Relay: every leg finished".to_string()
    } else {
        format!("Relay: leg finished, {waiting} to go")
    };
    Some((title, last.text.clone()))
}

/// Set in a test instance so it never notifies the desktop.
pub const QUIET_ENV: &str = "RELAY_QUIET";

pub fn send(title: &str, body: &str) {
    // Tests drive the real UI paths that notify; they must not reach the
    // desktop of whoever runs them.
    if cfg!(test) || std::env::var_os(QUIET_ENV).is_some() {
        return;
    }
    let r = std::process::Command::new("notify-send")
        .args(["--app-name=Relay", "--icon=relay-ade", title, body])
        .spawn();
    match r {
        // Wait on a thread, or each notification leaves a zombie process.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => log::debug!("no desktop notification: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(id: i64, status: GoalStatus) -> Goal {
        Goal {
            id,
            text: format!("goal {id}"),
            status,
            summary: None,
            reason: None,
            ..Goal::default()
        }
    }

    #[test]
    fn a_finished_leg_is_announced_with_what_is_left() {
        let before = [g(1, GoalStatus::Doing), g(2, GoalStatus::Queued)];
        let after = [g(1, GoalStatus::Done), g(2, GoalStatus::Doing)];
        let (title, body) = finished(&before, &after).unwrap();
        assert_eq!(title, "Relay: leg finished, 1 to go");
        assert_eq!(body, "goal 1");
    }

    #[test]
    fn the_last_leg_says_every_leg_finished() {
        let before = [g(1, GoalStatus::Doing)];
        let after = [g(1, GoalStatus::Done)];
        assert_eq!(
            finished(&before, &after).unwrap().0,
            "Relay: every leg finished"
        );
    }

    #[test]
    fn nothing_new_means_no_notification() {
        let same = [g(1, GoalStatus::Done), g(2, GoalStatus::Queued)];
        assert_eq!(finished(&same, &same), None);
    }
}
