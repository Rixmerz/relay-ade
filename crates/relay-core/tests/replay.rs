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

/// Claude Code sessions recorded with their texts replaced: "GOAL" is the
/// goal, "a prompt" is what the user typed.
fn after_each_line(e: &mut Engine, fixture: &str) -> Vec<(String, Vec<Action>, bool)> {
    let mut out = Vec::new();
    for line in fixture.lines() {
        let mut actions = Vec::new();
        for ev in parse_line(line) {
            actions.extend(e.on_event(ev));
        }
        out.push((line.to_string(), actions, e.is_busy()));
    }
    out
}

fn two_legs() -> Engine {
    let mut e = Engine::default();
    e.add_goal("GOAL");
    e.add_goal("next");
    assert_eq!(e.set_autorun(true).len(), 1);
    e
}

fn next_leg() -> Vec<Action> {
    vec![Action::Send(format!("/goal next{GOAL_PROOF}"))]
}

#[test]
fn claude_stays_busy_while_a_stop_hook_sends_it_back_to_work() {
    let mut e = two_legs();
    let steps = after_each_line(&mut e, include_str!("fixtures/blocked_then_met.jsonl"));
    let ends: Vec<_> = steps
        .iter()
        .filter(|(l, _, _)| l.contains("stop_hook_summary"))
        .collect();
    let (last, blocked) = ends.split_last().unwrap();
    assert!(blocked.len() >= 2);
    for (_, actions, busy) in blocked {
        assert!(actions.is_empty() && *busy, "{actions:?}");
    }
    assert_eq!(last.1, next_leg());
    // The closing line that follows belongs to the leg that ended.
    let (line, actions, busy) = steps.last().unwrap();
    assert!(line.contains("turn_duration") && actions.is_empty() && *busy);
    assert_eq!(e.goals()[0].status, GoalStatus::Done);
}

#[test]
fn a_goal_cleared_by_hand_is_set_aside_and_not_done() {
    let mut e = two_legs();
    let steps = after_each_line(&mut e, include_str!("fixtures/manual_clear.jsonl"));
    assert_eq!(steps.last().unwrap().1, next_leg());
    let leg = e.goals().iter().find(|g| g.text == "GOAL").unwrap();
    assert!(leg.status == GoalStatus::Queued && leg.is_stalled());
}

#[test]
fn a_goal_that_waits_on_background_work_is_not_typed_again() {
    let mut e = two_legs();
    let steps = after_each_line(&mut e, include_str!("fixtures/background_work.jsonl"));
    let sent: Vec<_> = steps.into_iter().flat_map(|(_, a, _)| a).collect();
    assert_eq!(sent, next_leg());
}

#[test]
fn a_prompt_the_usage_limit_stopped_is_not_done() {
    let mut e = Engine::default();
    e.add_goal("a prompt");
    e.set_as_prompt(e.goals()[0].id, true);
    e.set_autorun(true);
    let fixture = include_str!("fixtures/usage_limit.jsonl");
    let at = fixture.find("turn_duration").unwrap();
    let head = &fixture[..at + fixture[at..].find('\n').unwrap()];
    after_each_line(&mut e, head);
    assert_eq!(e.goals()[0].status, GoalStatus::Doing);
    assert!(e.rate_limited().is_some() && !e.is_busy());
    assert_eq!(
        e.resume_after_limit(),
        vec![Action::Send("continue".into())]
    );
}

/// Relay reads a format Claude Code does not document. After a Claude Code
/// update, run this on the transcript of an interactive session that used a
/// tool and ended a turn (`claude -p` does not record the end); what it names is what Relay no longer sees:
///
/// `RELAY_CANARY=~/.claude/projects/<p>/<id>.jsonl cargo test -p relay-core
/// --test replay canary -- --ignored`
#[test]
#[ignore = "needs a transcript of the installed Claude Code"]
fn canary_a_current_transcript_still_parses() {
    use relay_core::transcript::TranscriptEvent as E;
    let Ok(path) = std::env::var("RELAY_CANARY") else {
        eprintln!("canary skipped: RELAY_CANARY names no transcript");
        return;
    };
    let text = std::fs::read_to_string(path).unwrap();
    let events: Vec<E> = text.lines().flat_map(parse_line).collect();
    type Seen = (&'static str, fn(&E) -> bool);
    let expected: [Seen; 6] = [
        ("a prompt", |e| matches!(e, E::UserPrompt(_))),
        ("Claude's text", |e| matches!(e, E::AssistantText(_))),
        ("a tool's start", |e| matches!(e, E::ToolStart { .. })),
        ("a tool's end", |e| matches!(e, E::ToolEnd { .. })),
        (
            "token usage",
            |e| matches!(e, E::Usage { context, .. } if *context > 0),
        ),
        ("a turn's end", |e| matches!(e, E::TurnEnd | E::TurnClosed)),
    ];
    let missing: Vec<&str> = expected
        .iter()
        .filter(|(_, is)| !events.iter().any(is))
        .map(|(what, _)| *what)
        .collect();
    assert!(missing.is_empty(), "not seen any more: {missing:?}");
}
