//! Closing hook-n-hooks requests that Relay finished.
//!
//! hk records every prompt the user submits (slash commands aside) as an open
//! request of that Claude session. A prompt Relay's hook stacks is blocked
//! from reaching Claude, but hk's own hook runs on the same submit and still
//! records it, verbatim: `>> fix the footer`, or a typed list. `relay hook`
//! tells hk that it holds it, so hk does not show it to Claude as pending.
//! Relay later sends that leg as `/goal`, which hk skips, so nothing else
//! closes the request. These rules find the requests a finished leg completes.

use crate::engine::split_goals;
use serde_json::Value;

/// Starts a prompt that stacks even while Claude is idle (see `relay hook`).
const STACK_PREFIX: &str = ">>";

/// A request of hk's ledger that is not closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: u64,
    /// Kept from Claude by Relay's queue, not one Claude is working on.
    pub held: bool,
    pub text: String,
    /// Unix seconds when hk recorded it; 0 when it does not say.
    pub at: i64,
}

/// The open requests of `session` in the output of `hk requests list --json`.
/// Anything unreadable gives none: closing is best effort.
pub fn open_requests(json: &str, session: &str) -> Vec<Request> {
    let Ok(Value::Array(all)) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    all.iter()
        .filter(|r| r["session"].as_str() == Some(session))
        .filter_map(|r| {
            Some(Request {
                id: r["id"].as_u64()?,
                held: match r["status"].as_str()? {
                    "held" => true,
                    "open" => false,
                    _ => return None,
                },
                text: r["text"].as_str()?.to_string(),
                at: r["ts"].as_i64().unwrap_or(0),
            })
        })
        .collect()
}

/// The legs Relay made of a prompt hk recorded: the stacking prefix goes, and
/// a pasted list is one leg per item, as `relay hook` splits it.
fn legs_of(prompt: &str) -> Vec<String> {
    let t = crate::transcript::without_paste_tags(prompt);
    let t = t.trim_start();
    split_goals(t.strip_prefix(STACK_PREFIX).unwrap_or(t))
}

fn words(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The requests the leg `met` completes: those whose prompt stacked it. A
/// prompt that stacked several legs closes only once all of them are done
/// (`done` holds the session's finished legs and when each one finished), so a
/// list is not closed by its first item. A leg that finished before the
/// request was made says nothing about it.
pub fn completed_by(open: &[Request], met: &str, done: &[(&str, i64)]) -> Vec<u64> {
    let met = words(met);
    if met.is_empty() {
        return Vec::new();
    }
    let finished = |leg: &String, since: i64| {
        *leg == met
            || done
                .iter()
                .any(|(text, at)| *at >= since && words(text) == *leg)
    };
    open.iter()
        .filter(|r| {
            let legs = legs_of(&r.text);
            legs.contains(&met) && legs.iter().all(|l| finished(l, r.at))
        })
        .map(|r| r.id)
        .collect()
}

/// The `--evidence` hk keeps on a request Relay closed.
pub fn evidence(condition: &str) -> String {
    format!("relay: goal met: {}", words(condition))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(id: u64, text: &str) -> Request {
        Request {
            id,
            held: false,
            text: text.into(),
            at: 100,
        }
    }

    #[test]
    fn reads_the_open_requests_of_one_session() {
        let json = r#"[
            {"id":1,"session":"s1","text":"fix the footer","status":"open","ts":100},
            {"id":2,"session":"s2","text":"fix the footer","status":"open"},
            {"id":3,"session":"s1","text":"old","status":"done"},
            {"id":4,"session":"s1","status":"open"},
            {"id":5,"session":"s1","text":">> next","status":"held","note":"relay","ts":100}
        ]"#;
        let held = Request {
            held: true,
            ..req(5, ">> next")
        };
        assert_eq!(
            open_requests(json, "s1"),
            vec![req(1, "fix the footer"), held]
        );
        assert!(open_requests("hk: not json", "s1").is_empty());
        assert!(open_requests("{}", "s1").is_empty());
    }

    #[test]
    fn a_stacked_prompt_is_closed_by_its_leg() {
        let open = [
            req(1, "  fix the   footer\n"),
            req(2, ">> add the login test"),
            req(3, ">>write the notes"),
            req(4, "something else entirely"),
        ];
        assert_eq!(completed_by(&open, "fix the footer", &[]), [1]);
        assert_eq!(completed_by(&open, "add the login test", &[]), [2]);
        assert_eq!(completed_by(&open, "write the notes", &[]), [3]);
        assert!(
            completed_by(&open, "fix the", &[]).is_empty(),
            "exact, not a prefix"
        );
        assert!(completed_by(&open, "  ", &[]).is_empty());
    }

    #[test]
    fn a_stacked_list_closes_once_every_item_is_done() {
        let open = [req(7, ">> - fix a\n- fix b")];
        assert!(completed_by(&open, "fix a", &[]).is_empty());
        assert_eq!(completed_by(&open, "fix b", &[("fix a", 101)]), [7]);
        // "fix a" was also done once before this list was asked for.
        assert!(completed_by(&open, "fix b", &[("fix a", 99)]).is_empty());
        // Prose is one leg, not one per line.
        let prose = [req(8, "rework the header\nso it wraps on phones")];
        assert_eq!(
            completed_by(&prose, "rework the header so it wraps on phones", &[]),
            [8]
        );
    }

    #[test]
    fn evidence_names_the_condition_on_one_line() {
        assert_eq!(
            evidence("fix the\n footer"),
            "relay: goal met: fix the footer"
        );
    }
}
