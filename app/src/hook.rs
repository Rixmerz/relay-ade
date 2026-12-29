//! `relay hook`: the Claude Code UserPromptSubmit hook shipped by the relay
//! plugin. A prompt typed as `>> text` in Claude's own input is diverted to the
//! relay queue of the session instead of reaching Claude. The hook fires as soon
//! as the prompt is submitted, even while Claude is busy, so the text never
//! enters Claude's own message queue.

use std::io::{Read, Write};

/// Prefix that marks a prompt as a goal to stack.
pub const PREFIX: &str = ">>";
/// Starts a prompt that goes to Claude now even while it works.
pub const SEND_PREFIX: &str = "<<";
/// Starts an inbox line that says Claude waits for the user (a permission
/// prompt, a question), not a goal. Typed text cannot contain it.
pub const NEEDS_MARK: char = '\u{1}';
/// Starts an inbox line that says which conversation a prompt went to.
pub const CONVERSATION_MARK: char = '\u{2}';

/// The conversation a prompt was sent in. After `/clear` or `/resume` the
/// terminal shows another one, with its own transcript, and Relay would wait
/// on the old one for ever.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    pub id: String,
    pub transcript: std::path::PathBuf,
    /// Bytes the transcript had before this prompt.
    pub length: u64,
    /// The hook's parent processes, nearest first.
    parents: Vec<u32>,
}

/// Steps from a hook up to the Claude that ran it: itself, or its shell.
const HOOK_DEPTH: usize = 2;

impl Conversation {
    fn from_payload(payload: &serde_json::Value) -> Option<Self> {
        let transcript = std::path::PathBuf::from(payload["transcript_path"].as_str()?);
        Some(Self {
            id: payload["session_id"].as_str()?.to_string(),
            length: transcript.metadata().map_or(0, |m| m.len()),
            transcript,
            parents: parents(),
        })
    }

    fn to_line(&self) -> String {
        let v = serde_json::json!({
            "id": self.id, "transcript": self.transcript,
            "length": self.length, "parents": self.parents,
        });
        format!("{CONVERSATION_MARK}{v}")
    }

    pub fn parse(text: &str) -> Option<Self> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        Some(Self {
            id: v["id"].as_str()?.to_string(),
            transcript: v["transcript"].as_str()?.into(),
            length: v["length"].as_u64()?,
            parents: v["parents"]
                .as_array()?
                .iter()
                .filter_map(|p| u32::try_from(p.as_u64()?).ok())
                .collect(),
        })
    }

    /// Whether the terminal's own Claude (`pid`) ran the hook. A `claude -p`
    /// that a tool started inherits the inbox too, but sits further down.
    pub fn is_from(&self, pid: u32) -> bool {
        self.parents.iter().take(HOOK_DEPTH).any(|p| *p == pid)
    }
}

fn parents() -> Vec<u32> {
    let mut out = vec![std::os::unix::process::parent_id()];
    while out.len() < HOOK_DEPTH
        && let Some(up) = out.last().and_then(|p| parent_of(*p))
    {
        out.push(up);
    }
    out
}

fn parent_of(pid: u32) -> Option<u32> {
    // `ps` and not /proc, which macOS does not have.
    let out = std::process::Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// Claude's own reminder that it sat idle; not a reason to call the user.
const IDLE_NOTICE: &str = "idle_prompt";

/// The inbox line for a Notification hook payload, if it means Claude waits.
pub fn needs_line(payload: &serde_json::Value) -> Option<String> {
    let msg = payload["message"]
        .as_str()
        .unwrap_or("Claude is waiting for you");
    // Claude versions that send no type: their idle reminder reads like this.
    let idle = match payload["notification_type"].as_str() {
        Some(t) => t == IDLE_NOTICE,
        None => msg.contains("waiting for your input"),
    };
    if idle {
        return None;
    }
    let one = msg.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(format!("{NEEDS_MARK}{one}"))
}

fn append(inbox: &str, lines: &[String]) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(inbox)?;
    lines.iter().try_for_each(|l| writeln!(f, "{l}"))
}

/// Set by relay in each session terminal: the file the hook appends goals to.
pub const INBOX_ENV: &str = "RELAY_INBOX";

/// Writes the relay plugin bundled in the binary to the data dir and returns
/// its folder, so every session loads it with `--plugin-dir` and no install.
/// Without `hooks`, the copy carries only the skill and the commands: for a
/// machine whose global settings already run the hook, which would otherwise
/// fire twice and stack every prompt twice.
pub fn bundled_plugin(hooks: bool) -> std::io::Result<std::path::PathBuf> {
    bundled_plugin_in(&crate::data_base(), hooks)
}

fn bundled_plugin_in(base: &std::path::Path, hooks: bool) -> std::io::Result<std::path::PathBuf> {
    // The folder stays named `relay`: Claude Code names the plugin after it.
    let root = base.join(if hooks {
        "plugin/relay"
    } else {
        "plugin-no-hook/relay"
    });
    let files: [(&str, &str); 4] = [
        (
            ".claude-plugin/plugin.json",
            include_str!("../../plugin/relay/.claude-plugin/plugin.json"),
        ),
        (
            "hooks/hooks.json",
            include_str!("../../plugin/relay/hooks/hooks.json"),
        ),
        (
            "skills/goal-stacking/SKILL.md",
            include_str!("../../plugin/relay/skills/goal-stacking/SKILL.md"),
        ),
        (
            "commands/plan.md",
            include_str!("../../plugin/relay/commands/plan.md"),
        ),
    ];
    for (rel, body) in files {
        if !hooks && rel.starts_with("hooks/") {
            continue;
        }
        let path = root.join(rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Running sessions read these files: replace them whole, and only
        // when they changed.
        if std::fs::read_to_string(&path).is_ok_and(|old| old == body) {
            continue;
        }
        let staged = path.with_extension("new");
        std::fs::write(&staged, body)?;
        std::fs::rename(&staged, &path)?;
    }
    Ok(root)
}

/// Folder with the plain prompts Relay is about to type (Pass now), one file
/// each, so the hook lets them through instead of stacking them back while
/// Claude is busy. One each: a second prompt must not take the first's place.
pub fn sent_marks(inbox: &std::path::Path) -> std::path::PathBuf {
    beside(inbox, ".sent.d")
}

fn beside(inbox: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let mut p = inbox.as_os_str().to_owned();
    p.push(suffix);
    p.into()
}

/// Marks a prompt as Relay's own before it is typed.
pub fn mark_sent(inbox: &std::path::Path, prompt: &str) -> std::io::Result<()> {
    let dir = sent_marks(inbox);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(uuid::Uuid::new_v4().to_string()), prompt)
}

/// The file that marks `prompt` as Relay's own.
fn mark_of(inbox: &std::path::Path, prompt: &str) -> Option<std::path::PathBuf> {
    // Compared as typed: control characters are dropped on the way. Without
    // spaces: a paste tag can close inside a word and leave a line end there.
    let plain = |t: &str| {
        let mut t = crate::term::plain_text(t);
        t.retain(|c| !c.is_whitespace());
        t
    };
    let prompt = plain(&relay_core::transcript::without_paste_tags(prompt));
    std::fs::read_dir(sent_marks(inbox))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        // The single file an older Relay, still running after an update, leaves.
        .chain([beside(inbox, ".sent")])
        .find(|p| std::fs::read_to_string(p).is_ok_and(|t| plain(&t) == prompt))
}

/// Whether `prompt` is one Relay marked; each mark is used once.
fn sent_by_relay(inbox: &std::path::Path, prompt: &str) -> bool {
    let mark = mark_of(inbox, prompt);
    if let Some(p) = &mark {
        let _ = std::fs::remove_file(p);
    }
    mark.is_some()
}

/// Whether the hook already got a plain prompt Relay typed. Claude shows it in
/// the input box until every hook ends, and another Enter would submit it
/// again, now without its mark. Commands carry no mark, so nothing is known.
pub fn reached_hook(inbox: &std::path::Path, prompt: &str) -> bool {
    !prompt.starts_with('/') && mark_of(inbox, prompt).is_none()
}

/// Present next to the inbox once Relay closed the session. Claude can outlive
/// its terminal in the background, and what its hook stacked nobody would read.
fn closed_flag(inbox: &std::path::Path) -> std::path::PathBuf {
    beside(inbox, ".closed")
}

fn is_closed(inbox: &std::path::Path) -> bool {
    closed_flag(inbox).exists()
}

/// Relay stops reading the inbox: prompts reach Claude as typed from here on.
pub fn close_inbox(inbox: &std::path::Path) {
    let _ = std::fs::remove_file(busy_flag(inbox));
    if let Err(e) = std::fs::write(closed_flag(inbox), b"") {
        log::warn!("cannot mark the session as closed: {e}");
    }
}

/// Starts the inbox of a session anew: what an earlier run left was already
/// read or is stale.
pub fn open_inbox(inbox: &std::path::Path) {
    let _ = std::fs::remove_file(inbox);
    let _ = std::fs::remove_dir_all(sent_marks(inbox));
    let _ = std::fs::remove_file(busy_flag(inbox));
    let _ = std::fs::remove_file(closed_flag(inbox));
}

/// Present next to the inbox while Claude is working a turn in that session.
pub fn busy_flag(inbox: &std::path::Path) -> std::path::PathBuf {
    beside(inbox, ".busy")
}

/// The legs a prompt stacks: whatever follows the prefix or, while Claude is
/// busy, the whole prompt; a pasted list becomes one leg per item. Slash
/// commands always pass, so the user keeps control of the session
/// (`/goal clear`, `/model`, ...). So do a prompt starting with `<<` and a
/// question: Claude Code hands either to the running turn, which is what a
/// quick "how is it going?" means.
pub fn stacked_text(prompt: &str, busy: bool) -> Vec<String> {
    let trimmed = prompt.trim_start();
    if trimmed.starts_with('/') || trimmed.starts_with(SEND_PREFIX) || is_machine(trimmed) {
        return Vec::new();
    }
    match trimmed.strip_prefix(PREFIX) {
        Some(rest) => relay_core::engine::split_goals(rest),
        None if busy && !relay_core::engine::is_question(trimmed) => {
            relay_core::engine::split_goals(trimmed)
        }
        None => Vec::new(),
    }
}

/// Prompts Claude Code submits itself, not the user: a subagent's report
/// (`<task-notification>`), command output and reminders arrive wrapped in a
/// tag, and plugin messages announce themselves. They must reach Claude, or a
/// finished subagent's result would sit in the queue instead of the chat.
fn is_machine(prompt: &str) -> bool {
    let first = prompt.lines().next().unwrap_or_default();
    let tagged = prompt
        .strip_prefix('<')
        .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_lowercase()));
    // `/goal` echoes its result ("Goal set: ...") and Claude Code can submit
    // that echo as a prompt; stacking it would queue a leg of Claude's own words.
    let goal_echo = ["Goal set: ", "Goal cleared: ", "No goal set"]
        .iter()
        .any(|p| first.starts_with(p));
    // hook-n-hooks submits the agent's own next prompt after a compaction;
    // the hook sees it bare, without the "plugin sent a message" header the
    // transcript shows, and it must reach Claude to resume the work.
    let hk = first.starts_with("[hk] ");
    tagged
        || goal_echo
        || hk
        || (first.contains("plugin sent a message") && first.starts_with("The "))
}

/// Present in Relay's runtime folder while the user has turned stacking off:
/// prompts then reach Claude as typed. "Needs you" notices keep working.
pub const STACKING_OFF: &str = "stacking-off";

/// Whether stacking is off for the inbox's Relay. Read on every prompt, so
/// the switch applies to sessions already running.
fn stacking_off(inbox: &str) -> bool {
    std::path::Path::new(inbox)
        .parent()
        .is_some_and(|dir| dir.join(STACKING_OFF).exists())
}

/// hk's hook runs on this same submit and records the prompt as pending, and
/// would remind Claude of it after a compaction or in another session: Claude
/// would then start work that waits in the queue. Best effort: an older hk
/// does not know the command.
fn hold_in_hk(hk: &std::path::Path, payload: &serde_json::Value, limit: std::time::Duration) {
    let (Some(session), Some(prompt)) =
        (payload["session_id"].as_str(), payload["prompt"].as_str())
    else {
        return;
    };
    let dir = std::path::Path::new(payload["cwd"].as_str().unwrap_or("."));
    let args = ["requests", "hold", "--session", session, "--by", "relay"];
    crate::milestones::ask_hk(hk, dir, &args, prompt, limit);
}

/// Outside relay (no inbox) the hook lets every prompt through untouched.
pub fn run() -> i32 {
    let Ok(inbox) = std::env::var(INBOX_ENV) else {
        return 0;
    };
    if is_closed(std::path::Path::new(&inbox)) {
        return 0;
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    let payload: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    if payload["hook_event_name"].as_str() == Some("Notification") {
        if let Some(line) = needs_line(&payload)
            && let Err(e) = append(&inbox, &[line])
        {
            eprintln!("relay hook: cannot write {inbox}: {e}");
        }
        return 0;
    }
    let off = stacking_off(&inbox);
    let prompt = payload["prompt"].as_str().unwrap_or_default().to_string();
    let flag = busy_flag(std::path::Path::new(&inbox));
    // Looked up even when idle: a mark left behind would later let the same
    // text through when the user types it.
    let own = sent_by_relay(std::path::Path::new(&inbox), &prompt);
    let busy = flag.exists() && !own;
    let legs = if off {
        Vec::new()
    } else {
        stacked_text(&relay_core::transcript::without_paste_tags(&prompt), busy)
    };
    if legs.is_empty() {
        if let Some(c) = Conversation::from_payload(&payload)
            && let Err(e) = append(&inbox, &[c.to_line()])
        {
            eprintln!("relay hook: cannot write {inbox}: {e}");
        }
        // A prompt reaching Claude starts a turn. Mark it busy now: the
        // transcript, which relay reads, records the turn only a moment later,
        // and a message typed in between must still stack.
        if !prompt.trim_start().starts_with('/') && !prompt.trim().is_empty() {
            let _ = std::fs::write(&flag, b"");
        }
        return 0;
    }
    if let Err(e) = append(&inbox, &legs) {
        // Let the prompt through rather than lose it.
        eprintln!("relay hook: cannot write {inbox}: {e}");
        return 0;
    }
    if let Some(hk) = crate::milestones::find_hk() {
        // The user waits for this hook, so hk gets a moment and no more.
        hold_in_hk(&hk, &payload, std::time::Duration::from_secs(2));
    }
    let out = serde_json::json!({
        "decision": "block",
        "reason": match legs.as_slice() {
            [one] => format!("Stacked in relay: {one}"),
            many => format!("Stacked {} legs in relay", many.len()),
        },
    });
    println!("{out}");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stacked_prompt_is_held_in_hk_and_a_stuck_hk_does_not_hold_the_user() {
        let dir = std::env::temp_dir().join(format!("relay-hold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hk = dir.join("hk");
        let install = |script: &str| {
            crate::ui_tests::write_script(&hk, &format!("#!/bin/sh\n{script}\n"));
        };
        install("echo \"$@\" > args; cat > prompt");
        let payload = serde_json::json!({
            "session_id": "s-1", "cwd": dir, "prompt": ">> fix a\nand b"});
        hold_in_hk(&hk, &payload, std::time::Duration::from_secs(9));
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        assert_eq!(read("args"), "requests hold --session s-1 --by relay\n");
        assert_eq!(read("prompt"), ">> fix a\nand b", "as hk's own hook got it");
        install("exec sleep 30");
        let long = serde_json::json!({"session_id": "s-1", "prompt": "x".repeat(200_000)});
        let start = std::time::Instant::now();
        hold_in_hk(&hk, &long, std::time::Duration::from_millis(200));
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_off_switch_sits_beside_the_inbox() {
        let dir = std::env::temp_dir().join(format!("relay-off-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let inbox = dir.join("inbox-1");
        let inbox = inbox.to_str().unwrap();
        assert!(!stacking_off(inbox));
        std::fs::write(dir.join(STACKING_OFF), b"").unwrap();
        assert!(stacking_off(inbox));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_the_hook_the_plugin_still_brings_the_skill_and_commands() {
        let base = std::env::temp_dir().join(format!("relay-plug-{}", std::process::id()));
        let full = bundled_plugin_in(&base, true).unwrap();
        let bare = bundled_plugin_in(&base, false).unwrap();
        assert_ne!(full, bare);
        assert_eq!(bare.file_name(), full.file_name(), "both load as `relay`");
        for rel in [
            "skills/goal-stacking/SKILL.md",
            "commands/plan.md",
            ".claude-plugin/plugin.json",
        ] {
            assert!(full.join(rel).exists() && bare.join(rel).exists(), "{rel}");
        }
        assert!(full.join("hooks/hooks.json").exists());
        assert!(!bare.join("hooks").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn relay_own_plain_prompt_is_recognised_once() {
        let dir = std::env::temp_dir().join(format!("relay-sent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let inbox = dir.join("inbox");
        mark_sent(&inbox, "fix the footer\n").unwrap();
        mark_sent(&inbox, "and the header").unwrap();
        assert!(!sent_by_relay(&inbox, "something else"));
        assert!(sent_by_relay(&inbox, "fix the footer"));
        assert!(
            !sent_by_relay(&inbox, "fix the footer"),
            "the mark is used once"
        );
        assert!(
            sent_by_relay(&inbox, "and the header"),
            "a second prompt keeps its own mark"
        );
        // Claude Code hands the hook a long paste wrapped in a tag.
        mark_sent(&inbox, "line 1\nline 2").unwrap();
        let wrapped = "<pasted_content id=\"85d7\">\nline 1\nline 2\n</pasted_content id=\"85d7\">";
        assert!(sent_by_relay(&inbox, wrapped));
        // A long line read in two parts: the tag closes inside a word.
        mark_sent(&inbox, "how it integrates the checkout").unwrap();
        let cut = "<pasted_content id=\"85d7\">\nhow it integr\n</pasted_content id=\"85d7\">\nates the checkout";
        assert!(sent_by_relay(&inbox, cut));
    }

    #[test]
    fn a_prompt_the_hook_got_is_not_waiting_for_its_enter() {
        let dir = std::env::temp_dir().join(format!("relay-got-{}", std::process::id()));
        let inbox = dir.join("inbox");
        mark_sent(&inbox, "fix it").unwrap();
        assert!(!reached_hook(&inbox, "fix it"));
        assert!(sent_by_relay(&inbox, "fix it"));
        assert!(reached_hook(&inbox, "fix it"));
        assert!(!reached_hook(&inbox, "/goal fix it"), "never marked");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_closed_session_takes_no_prompts_until_it_opens_again() {
        let dir = std::env::temp_dir().join(format!("relay-closed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let inbox = dir.join("inbox");
        std::fs::write(busy_flag(&inbox), b"").unwrap();
        close_inbox(&inbox);
        assert!(is_closed(&inbox) && !busy_flag(&inbox).exists());
        open_inbox(&inbox);
        assert!(!is_closed(&inbox));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_terminals_own_claude_moves_the_conversation() {
        let c = Conversation {
            id: "new".into(),
            transcript: "/t/new.jsonl".into(),
            length: 7,
            parents: vec![30, 20],
        };
        let line = c.to_line();
        let back = Conversation::parse(line.strip_prefix(CONVERSATION_MARK).unwrap()).unwrap();
        assert_eq!(back, c);
        assert!(back.is_from(20) && back.is_from(30));
        assert!(!back.is_from(10), "a nested Claude's hook");
        assert_eq!(
            parents().first(),
            Some(&std::os::unix::process::parent_id())
        );
        assert_eq!(parents().len(), HOOK_DEPTH);
    }

    #[test]
    fn claude_code_own_prompts_pass_even_while_busy() {
        let report = "<task-notification>\n<task-id>a1</task-id>\n<status>completed</status>\n</task-notification>";
        assert!(stacked_text(report, true).is_empty());
        assert!(stacked_text("<system-reminder>x</system-reminder>", true).is_empty());
        assert!(stacked_text("The hook-n-hooks plugin sent a message:\nhi", true).is_empty());
        assert!(stacked_text("Goal set: como va?", true).is_empty());
        assert!(
            stacked_text(
                "[hk] your own prompt to yourself, written before the compaction: install DBreaker",
                true
            )
            .is_empty(),
            "hk's post-compaction prompt resumes the work"
        );
        assert_eq!(stacked_text("[hkx] not hk", true).len(), 1);
        assert!(stacked_text("como va?", true).is_empty());
        assert!(stacked_text("<< look at the log too", true).is_empty());
        assert_eq!(
            stacked_text(">> como va?", true),
            ["como va?"],
            ">> still stacks"
        );
        assert!(
            stacked_text(">> Goal cleared: x", false).len() == 1,
            "only the bare echo is Claude's"
        );
        // What the user types still stacks, including text that merely has a `<`.
        assert_eq!(
            stacked_text("fix the <Header> layout", true),
            vec!["fix the <Header> layout"]
        );
        assert_eq!(stacked_text("<3 thanks, now add tests", true).len(), 1);
    }

    #[test]
    fn notifications_mark_the_session_as_waiting_except_idle() {
        let perm = serde_json::json!({"message": "Claude needs your\npermission to use Bash", "notification_type": "permission_prompt"});
        assert_eq!(
            needs_line(&perm),
            Some(format!(
                "{NEEDS_MARK}Claude needs your permission to use Bash"
            ))
        );
        let idle = serde_json::json!({"message": "waiting", "notification_type": "idle_prompt"});
        assert_eq!(needs_line(&idle), None);
        let untyped = serde_json::json!({"message": "Claude is waiting for your input"});
        assert_eq!(needs_line(&untyped), None);
    }

    fn one(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    #[test]
    fn prefix_marks_a_goal() {
        assert_eq!(
            stacked_text(">> fix the login", false),
            one("fix the login")
        );
        assert_eq!(stacked_text("  >>fix\n  it", false), one("fix it"));
        assert_eq!(
            stacked_text(">> - fix a\n- fix b", false),
            vec!["fix a".to_string(), "fix b".to_string()]
        );
    }

    #[test]
    fn idle_prompts_pass() {
        assert!(stacked_text("fix >> it", false).is_empty());
        assert!(stacked_text(">>   ", false).is_empty());
        assert!(stacked_text("", false).is_empty());
    }

    #[test]
    fn anything_typed_while_busy_is_stacked() {
        assert_eq!(stacked_text("a", true), one("a"));
        assert_eq!(stacked_text(">> b", true), one("b"));
        assert!(stacked_text("   ", true).is_empty());
    }

    #[test]
    fn slash_commands_always_pass() {
        assert!(stacked_text("/goal clear", true).is_empty());
        assert!(stacked_text("/model", false).is_empty());
    }
}
