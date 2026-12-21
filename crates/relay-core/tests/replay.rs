//! Replays a real transcript (trimmed) recorded while relay drove two goals.

use relay_core::engine::{Action, COMPACT_FOR, Engine, GOAL_PROOF, GoalStatus};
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

const COMPACT_FIXTURE: &str = include_str!("fixtures/compact_between_legs.jsonl");

/// Replays the fixture, returning every text Relay typed and, for each, the
/// fixture line it answered.
fn replay_sends(e: &mut Engine, fixture: &str) -> Vec<(usize, String)> {
    let mut sent: Vec<(usize, String)> = Vec::new();
    let mut keep = |line: usize, actions: Vec<Action>| {
        for a in actions {
            if let Action::Send(t) = a {
                sent.push((line, t));
            }
        }
    };
    keep(0, e.set_autorun(true));
    for (n, line) in fixture.lines().enumerate() {
        for ev in parse_line(line) {
            keep(n + 1, e.on_event(ev));
        }
    }
    sent
}

const ALPHA: &str = "Run: echo alpha. Goal met when alpha printed.";
const BETA: &str = "Run: echo beta. Goal met when beta printed.";

#[test]
fn a_large_context_is_compacted_before_the_next_leg() {
    let mut e = Engine::default();
    e.compact_above = Some(relay_core::engine::COMPACT_ABOVE);
    e.add_goal(ALPHA);
    e.add_goal(BETA);
    let sent = replay_sends(&mut e, COMPACT_FIXTURE);
    let texts: Vec<&str> = sent.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(
        texts,
        [
            &format!("/goal {ALPHA}{GOAL_PROOF}"),
            &format!("{COMPACT_FOR}{BETA}"),
            &format!("/goal {BETA}{GOAL_PROOF}"),
            "/goal clear",
        ]
    );
    // The /compact follows alpha's turn end, and beta waits for the
    // command's own output, after the compaction's boundary and echo.
    let line_of = |needle: &str| {
        COMPACT_FIXTURE
            .lines()
            .position(|l| l.contains(needle))
            .unwrap()
            + 1
    };
    assert_eq!(sent[1].0, line_of("stop_hook_summary"));
    assert_eq!(sent[2].0, line_of("Compacted (ctrl+o"));
    assert!(sent[2].0 > line_of("compact_boundary"));
    assert!(e.goals().iter().all(|g| g.status == GoalStatus::Done));
    assert!(!e.is_busy() && !e.is_compacting());
}

#[test]
fn without_the_setting_no_compaction_is_sent() {
    let mut e = Engine::default();
    e.add_goal(ALPHA);
    e.add_goal(BETA);
    let sent = replay_sends(&mut e, COMPACT_FIXTURE);
    assert!(
        sent.iter().all(|(_, t)| !t.starts_with("/compact")),
        "{sent:?}"
    );
    assert!(e.goals().iter().all(|g| g.status == GoalStatus::Done));
}

#[test]
fn a_turn_end_during_the_compaction_types_nothing() {
    use relay_core::transcript::TranscriptEvent as E;
    let mut e = Engine::default();
    e.compact_above = Some(relay_core::engine::COMPACT_ABOVE);
    e.add_goal(ALPHA);
    e.add_goal(BETA);
    // Up to alpha's turn end, which sends the /compact.
    let upto = COMPACT_FIXTURE
        .lines()
        .position(|l| l.contains("stop_hook_summary"))
        .unwrap();
    let head: String = COMPACT_FIXTURE
        .lines()
        .take(upto + 1)
        .map(|l| format!("{l}\n"))
        .collect();
    let sent = replay_sends(&mut e, &head);
    assert_eq!(sent.last().unwrap().1, format!("{COMPACT_FOR}{BETA}"));
    assert!(e.is_compacting());
    // A stray turn end (a hook, a background task) is not the command's end.
    assert!(e.on_event(E::TurnEnd).is_empty());
    assert!(e.on_event(E::Compacted(Some(18_000))).is_empty());
    // A compaction that fails still ends: the leg goes on, and is not
    // compacted for again even though the context stayed large.
    e.on_event(E::Compacted(None));
    let usage = E::Usage {
        message_id: "m".into(),
        output: 1,
        context: 200_000,
    };
    e.on_event(usage);
    assert_eq!(
        e.on_event(E::CommandDone),
        vec![Action::Send(format!("/goal {BETA}{GOAL_PROOF}"))]
    );
    assert!(!e.is_compacting());
}
