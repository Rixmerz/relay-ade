//! Glue between a live terminal and the goal engine: a transcript tailer thread
//! and an action runner that types into the PTY.

use crate::term::PtyWriter;
use relay_core::engine::{Action, Key};
use relay_core::transcript::{TranscriptEvent, parse_line};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

const POLL: Duration = Duration::from_millis(250);
/// Pause between typing a prompt and pressing Enter, so the TUI does not take
/// the Enter as part of a paste.
const ENTER_DELAY: Duration = Duration::from_millis(150);

pub enum Incoming {
    Transcript(TranscriptEvent),
    /// A goal typed as `>> text` in Claude's input, diverted by `relay hook`.
    Stacked(String),
    /// Claude waits for the user: a permission prompt or a question.
    NeedsYou(String),
    /// A milestone gate finished on its worker thread.
    Gate {
        milestone: i64,
        code: Option<i32>,
        via_hk_verify: bool,
        check: String,
        output: String,
    },
}

pub struct SessionEvent {
    pub session_id: i64,
    pub event: Incoming,
}

/// Per-session file `relay hook` appends stacked goals to.
pub fn inbox_path(session_id: i64) -> PathBuf {
    let dir = dirs::runtime_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("relay");
    let _ = std::fs::create_dir_all(&dir);
    dir.join(format!("inbox-{session_id}"))
}

/// Reads complete new lines of `path` past `offset`, keeping a partial line.
fn read_new_lines(path: &PathBuf, offset: &mut u64, pending: &mut String) -> Vec<String> {
    let Ok(mut f) = File::open(path) else {
        return Vec::new();
    };
    if f.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }
    let mut buf = String::new();
    let Ok(n) = f.read_to_string(&mut buf) else {
        return Vec::new();
    };
    *offset += n as u64;
    pending.push_str(&buf);
    let complete = pending.rfind('\n').map(|i| i + 1).unwrap_or(0);
    pending
        .drain(..complete)
        .collect::<String>()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Finds `~/.claude/projects/<any>/<uuid>.jsonl`. Claude mangles the cwd into
/// the folder name; searching avoids depending on that mangling.
pub fn find_transcript(uuid: &str) -> Option<PathBuf> {
    let root = dirs::home_dir()?.join(".claude/projects");
    let name = format!("{uuid}.jsonl");
    std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|d| d.path().join(&name))
        .find(|p| p.is_file())
}

/// Tails the session transcript from its current end (history is ignored, so a
/// resumed session does not replay old goals) and forwards parsed events.
pub fn spawn_tailer(
    session_id: i64,
    uuid: String,
    inbox: PathBuf,
    tx: Sender<SessionEvent>,
    ctx: eframe::egui::Context,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let mut offset: u64 = find_transcript(&uuid)
            .and_then(|p| p.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let mut path: Option<PathBuf> = None;
        let mut pending = String::new();
        let (mut inbox_offset, mut inbox_pending) = (0u64, String::new());
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(POLL);
            let mut events: Vec<Incoming> =
                read_new_lines(&inbox, &mut inbox_offset, &mut inbox_pending)
                    .into_iter()
                    .map(|l| match l.strip_prefix(crate::hook::NEEDS_MARK) {
                        Some(msg) => Incoming::NeedsYou(msg.to_string()),
                        None => Incoming::Stacked(l),
                    })
                    .collect();
            if path.is_none() {
                path = find_transcript(&uuid);
            }
            if let Some(p) = &path {
                for line in read_new_lines(p, &mut offset, &mut pending) {
                    events.extend(parse_line(&line).into_iter().map(Incoming::Transcript));
                }
            }
            let mut sent = false;
            for event in events {
                sent |= tx.send(SessionEvent { session_id, event }).is_ok();
            }
            if sent {
                ctx.request_repaint();
            }
        }
    });
}

/// Runs engine actions in order on a background thread (they contain waits).
pub fn run_actions(writer: PtyWriter, actions: Vec<Action>) {
    if actions.is_empty() {
        return;
    }
    thread::spawn(move || {
        for a in actions {
            match a {
                Action::Send(text) if text.contains('\n') => {
                    // Bracketed paste keeps newlines from submitting early.
                    writer.write(format!("\x1b[200~{text}\x1b[201~").as_bytes());
                    thread::sleep(ENTER_DELAY);
                    writer.write(b"\r");
                }
                Action::Send(text) => {
                    writer.write(text.as_bytes());
                    thread::sleep(ENTER_DELAY);
                    writer.write(b"\r");
                }
                Action::Key(Key::CtrlB) => writer.write(&[0x02]),
                Action::Key(Key::Esc) => writer.write(&[0x1b]),
                Action::WaitMs(ms) => thread::sleep(Duration::from_millis(ms)),
            }
        }
    });
}
