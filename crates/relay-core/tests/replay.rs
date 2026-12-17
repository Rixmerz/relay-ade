//! Replays a real transcript (trimmed) recorded while relay drove two goals.

use relay_core::engine::{Action, Engine, GOAL_PROOF, GoalStatus};
use relay_core::transcript::parse_line;

const FIXTURE: &str = include_str!("fixtures/two_goals_then_clear.jsonl");

#[test]
fn real_transcript_drives_board_and_queue_stays_usable() {
    let mut e = Engine::default();
    e.add_goal("Run: echo alpha. Goal met when alpha printed.");
    e.add_goal("Run: echo beta. Goal met when beta printed.");
    let mut sent = e.set_autorun(true);
    for line in FIXTURE.lines() {
        for ev in parse_line(line) {
            sent.extend(e.on_event(ev));
        }
    }
    let texts: Vec<_> = sent
        .iter()
        .filter_map(|a| match a {
            Action::Send(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    // The fixture predates the proof clause: its conditions echo back without
    // it, as a session started by an older relay would, and still match.
    assert_eq!(
        texts,
        [
            &format!("/goal Run: echo alpha. Goal met when alpha printed.{GOAL_PROOF}"),
            &format!("/goal Run: echo beta. Goal met when beta printed.{GOAL_PROOF}"),
            "/goal clear",
        ]
    );
    assert!(e.goals().iter().all(|g| g.status == GoalStatus::Done));
    assert!(
        e.goals()
            .iter()
            .all(|g| g.summary.is_some() && g.reason.is_some())
    );
    assert!(
        !e.is_busy(),
        "the local /goal clear must not leave the agent busy"
    );
    assert_eq!(
        e.add_goal("third"),
        vec![Action::Send(format!("/goal third{GOAL_PROOF}"))]
    );
}
