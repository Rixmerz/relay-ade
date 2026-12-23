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

/// Holds the plain prompt Relay is about to type (Pass now), so the hook lets
/// it through instead of stacking it back while Claude is busy.
pub fn sent_marker(inbox: &std::path::Path) -> std::path::PathBuf {
    let mut p = inbox.as_os_str().to_owned();
    p.push(".sent");
    p.into()
}

/// Whether `prompt` is the one Relay marked; the mark is used once.
fn sent_by_relay(inbox: &std::path::Path, prompt: &str) -> bool {
    let marker = sent_marker(inbox);
    let prompt = relay_core::transcript::without_paste_tags(prompt);
    let ours = std::fs::read_to_string(&marker).is_ok_and(|t| t.trim() == prompt.trim());
    if ours {
        let _ = std::fs::remove_file(marker);
    }
    ours
}

/// Present next to the inbox while Claude is working a turn in that session.
pub fn busy_flag(inbox: &std::path::Path) -> std::path::PathBuf {
    let mut p = inbox.as_os_str().to_owned();
    p.push(".busy");
    p.into()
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

/// Outside relay (no inbox) the hook lets every prompt through untouched.
pub fn run() -> i32 {
    let Ok(inbox) = std::env::var(INBOX_ENV) else {
        return 0;
    };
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
    if stacking_off(&inbox) {
        return 0;
    }
    let prompt = payload["prompt"].as_str().unwrap_or_default().to_string();
    let flag = busy_flag(std::path::Path::new(&inbox));
    let busy = flag.exists() && !sent_by_relay(std::path::Path::new(&inbox), &prompt);
    let legs = stacked_text(&prompt, busy);
    if legs.is_empty() {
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
        std::fs::write(sent_marker(&inbox), "fix the footer\n").unwrap();
        assert!(!sent_by_relay(&inbox, "something else"));
        assert!(sent_by_relay(&inbox, "fix the footer"));
        assert!(
            !sent_by_relay(&inbox, "fix the footer"),
            "the mark is used once"
        );
        // Claude Code hands the hook a long paste wrapped in a tag.
        std::fs::write(sent_marker(&inbox), "line 1\nline 2").unwrap();
        let wrapped = "<pasted_content id=\"85d7\">\nline 1\nline 2\n</pasted_content id=\"85d7\">";
        assert!(sent_by_relay(&inbox, wrapped));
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
