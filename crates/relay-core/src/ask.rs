//! Questions Relay's chat asks a running session, and the answers it reads
//! back from that session's transcript.
//!
//! The question goes in as a plain prompt, never as a leg. A working Claude
//! takes it into the running turn, where its answer is one text among many:
//! each question asks for a tag at the start of the answer, and that tag is
//! what tells the answer apart.

use crate::transcript::TranscriptEvent;
use std::time::{Duration, Instant};

/// What a prompt sent by the chat starts with, for the person reading the
/// session's terminal and for the history.
pub const FROM_CHAT: &str = "[Relay chat]";
/// Longest question typed into a session.
const MAX_QUESTION: usize = 1500;
/// Answered questions kept for a late `get_answer`.
const KEPT: usize = 50;
/// A question still unanswered after this long no longer blocks the next one.
const GIVE_UP: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Waiting,
    Got(String),
    Failed(String),
}

struct Ask {
    id: u64,
    session: i64,
    prompt: String,
    at: Instant,
    /// Claude took the prompt; texts before that answer something else.
    seen: bool,
    last_text: Option<String>,
    answer: Answer,
}

#[derive(Default)]
pub struct Asks {
    last_id: u64,
    list: Vec<Ask>,
}

fn tag(id: u64) -> String {
    format!("Answer {id}:")
}

/// One line, so it is typed and not pasted, and with no control characters.
fn one_line(text: &str) -> String {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| w.chars().filter(|c| !c.is_control()).collect())
        .collect();
    words.join(" ").chars().take(MAX_QUESTION).collect()
}

impl Asks {
    /// Registers a question and returns its number and the prompt to type.
    /// `None` when the session still owes an answer, or nothing is asked.
    pub fn add(&mut self, session: i64, question: &str) -> Option<(u64, String)> {
        let question = one_line(question);
        if question.is_empty() || self.is_waiting(session) {
            return None;
        }
        if let Some(old) = self.waiting(session) {
            old.answer = Answer::Failed("no answer came in time".into());
        }
        self.last_id += 1;
        let id = self.last_id;
        let prompt = format!(
            "{FROM_CHAT} {question} (Answer from what you already know, in a few lines. Change nothing and start no new work for this; then go on with what you were doing. Start the answer with \"{}\")",
            tag(id)
        );
        if self.list.len() >= KEPT {
            self.list.remove(0);
        }
        self.list.push(Ask {
            id,
            session,
            prompt: prompt.clone(),
            at: Instant::now(),
            seen: false,
            last_text: None,
            answer: Answer::Waiting,
        });
        Some((id, prompt))
    }

    fn waiting(&mut self, session: i64) -> Option<&mut Ask> {
        self.list
            .iter_mut()
            .find(|a| a.session == session && a.answer == Answer::Waiting)
    }

    pub fn is_waiting(&self, session: i64) -> bool {
        self.list.iter().any(|a| {
            a.session == session && a.answer == Answer::Waiting && a.at.elapsed() < GIVE_UP
        })
    }

    /// Reads one event of a session. `idle` is whether the session has
    /// nothing running once the event is taken in.
    pub fn on_event(&mut self, session: i64, ev: &TranscriptEvent, idle: bool) {
        use TranscriptEvent as E;
        let Some(ask) = self.waiting(session) else {
            return;
        };
        match ev {
            E::UserPrompt(p) if p.trim() == ask.prompt => ask.seen = true,
            _ if !ask.seen => {}
            E::AssistantText(t) => match t.split_once(&tag(ask.id)) {
                Some((_, rest)) if !rest.trim().is_empty() => {
                    ask.answer = Answer::Got(rest.trim().to_string());
                }
                _ => ask.last_text = Some(t.clone()),
            },
            E::Interrupted => {
                ask.answer = Answer::Failed("the user interrupted the session".into());
            }
            E::RateLimited(msg) => ask.answer = Answer::Failed(msg.clone()),
            // Answered without the tag: what the turn closed with is it.
            E::TurnEnd | E::TurnClosed if idle => {
                ask.answer = match ask.last_text.take() {
                    Some(t) => Answer::Got(t),
                    None => Answer::Failed("the session ended its turn without an answer".into()),
                };
            }
            _ => {}
        }
    }

    /// The session's terminal is gone, and its answer with it.
    pub fn closed(&mut self, session: i64) {
        if let Some(ask) = self.waiting(session) {
            ask.answer = Answer::Failed("the session was closed".into());
        }
    }

    pub fn answer(&self, id: u64) -> Option<&Answer> {
        self.list.iter().find(|a| a.id == id).map(|a| &a.answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TranscriptEvent as E;

    fn asked() -> (Asks, u64, String) {
        let mut a = Asks::default();
        let (id, prompt) = a.add(1, "What is\nleft \u{1b}for prod?").unwrap();
        (a, id, prompt)
    }

    #[test]
    fn a_question_is_one_plain_line_that_never_reads_as_a_command() {
        let (_, _, prompt) = asked();
        assert!(prompt.starts_with("[Relay chat] What is left for prod? "));
        assert!(!prompt.chars().any(char::is_control));
        let mut a = Asks::default();
        assert!(a.add(1, " \n ").is_none());
        for t in ["/clear", "!rm x", ">> stack me"] {
            assert!(a.add(9, t).unwrap().1.starts_with(FROM_CHAT));
            a.closed(9);
        }
    }

    #[test]
    fn the_tagged_text_answers_in_the_middle_of_a_working_turn() {
        let (mut a, id, prompt) = asked();
        // Text of the leg that was running, before Claude read the question.
        a.on_event(1, &E::AssistantText("Answer 1: not this".into()), false);
        a.on_event(1, &E::UserPrompt(prompt), false);
        a.on_event(1, &E::AssistantText("Still on the footer.".into()), false);
        // Another session's text is not an answer.
        a.on_event(2, &E::AssistantText("Answer 1: wrong session".into()), true);
        assert_eq!(a.answer(id), Some(&Answer::Waiting));
        a.on_event(
            1,
            &E::AssistantText("Sure.\nAnswer 1: two PRs".into()),
            false,
        );
        assert_eq!(a.answer(id), Some(&Answer::Got("two PRs".into())));
    }

    #[test]
    fn without_the_tag_the_turns_last_text_answers() {
        let (mut a, id, prompt) = asked();
        a.on_event(1, &E::UserPrompt(prompt), false);
        a.on_event(1, &E::AssistantText("Nothing is left.".into()), false);
        // A Stop hook sent Claude back to work: not over yet.
        a.on_event(1, &E::TurnEnd, false);
        assert_eq!(a.answer(id), Some(&Answer::Waiting));
        a.on_event(1, &E::TurnEnd, true);
        assert_eq!(a.answer(id), Some(&Answer::Got("Nothing is left.".into())));
    }

    #[test]
    fn a_question_that_cannot_be_answered_fails_and_frees_the_session() {
        let ends = [
            (E::Interrupted, "interrupted"),
            (E::RateLimited("usage limit".into()), "usage limit"),
            (E::TurnEnd, "without an answer"),
        ];
        for (ev, why) in ends {
            let (mut a, id, prompt) = asked();
            assert!(a.add(1, "again?").is_none(), "one at a time");
            a.on_event(1, &E::UserPrompt(prompt), false);
            a.on_event(1, &ev, true);
            assert!(matches!(a.answer(id), Some(Answer::Failed(m)) if m.contains(why)));
            assert!(a.add(1, "again?").is_some());
        }
        let (mut a, id, _) = asked();
        a.closed(1);
        assert!(matches!(a.answer(id), Some(Answer::Failed(_))));
        assert_eq!(a.answer(99), None);
    }
}
