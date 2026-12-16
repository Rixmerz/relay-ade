//! `relay hook`: the Claude Code UserPromptSubmit hook shipped by the stacking
//! plugin. A prompt typed as `>> text` in Claude's own input is diverted to the
//! relay queue of the session instead of reaching Claude. The hook fires as soon
//! as the prompt is submitted, even while Claude is busy, so the text never
//! enters Claude's own message queue.

use std::io::{Read, Write};

/// Prefix that marks a prompt as a goal to stack.
pub const PREFIX: &str = ">>";
/// Set by relay in each session terminal: the file the hook appends goals to.
pub const INBOX_ENV: &str = "RELAY_INBOX";

/// Writes the stacking plugin bundled in the binary to the data dir and returns
/// its folder, so every session loads it with `--plugin-dir` and no install.
pub fn bundled_plugin() -> std::io::Result<std::path::PathBuf> {
    let root = dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("relay/plugin/stacking");
    let files: [(&str, &str); 3] = [
        (
            ".claude-plugin/plugin.json",
            include_str!("../../plugin/stacking/.claude-plugin/plugin.json"),
        ),
        (
            "hooks/hooks.json",
            include_str!("../../plugin/stacking/hooks/hooks.json"),
        ),
        (
            "skills/goal-stacking/SKILL.md",
            include_str!("../../plugin/stacking/skills/goal-stacking/SKILL.md"),
        ),
    ];
    for (rel, body) in files {
        let path = root.join(rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, body)?;
    }
    Ok(root)
}

/// Present next to the inbox while Claude is working a turn in that session.
pub fn busy_flag(inbox: &std::path::Path) -> std::path::PathBuf {
    let mut p = inbox.as_os_str().to_owned();
    p.push(".busy");
    p.into()
}

/// The goal text a prompt stacks, as one line: anything after the prefix, or,
/// while Claude is busy, the whole prompt. Slash commands always pass, so the
/// user keeps control of the session (`/goal clear`, `/model`, ...).
pub fn stacked_text(prompt: &str, busy: bool) -> Option<String> {
    let trimmed = prompt.trim_start();
    if trimmed.starts_with('/') {
        return None;
    }
    let rest = match trimmed.strip_prefix(PREFIX) {
        Some(rest) => rest,
        None if busy => trimmed,
        None => return None,
    };
    let text = rest.split_whitespace().collect::<Vec<_>>().join(" ");
    (!text.is_empty()).then_some(text)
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
    let prompt = serde_json::from_str::<serde_json::Value>(&input)
        .ok()
        .and_then(|v| v.get("prompt")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    let flag = busy_flag(std::path::Path::new(&inbox));
    let busy = flag.exists();
    let Some(text) = stacked_text(&prompt, busy) else {
        // A prompt reaching Claude starts a turn. Mark it busy now: the
        // transcript, which relay reads, records the turn only a moment later,
        // and a message typed in between must still stack.
        if !prompt.trim_start().starts_with('/') && !prompt.trim().is_empty() {
            let _ = std::fs::write(&flag, b"");
        }
        return 0;
    };
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&inbox)
        .and_then(|mut f| writeln!(f, "{text}"));
    if let Err(e) = written {
        // Let the prompt through rather than lose it.
        eprintln!("relay hook: cannot write {inbox}: {e}");
        return 0;
    }
    let out = serde_json::json!({
        "decision": "block",
        "reason": format!("Stacked in relay: {text}"),
    });
    println!("{out}");
    0
}

#[cfg(test)]
mod tests {
    use super::stacked_text;

    #[test]
    fn prefix_marks_a_goal() {
        assert_eq!(
            stacked_text(">> fix the login", false),
            Some("fix the login".into())
        );
        assert_eq!(stacked_text("  >>fix\n  it", false), Some("fix it".into()));
    }

    #[test]
    fn idle_prompts_pass() {
        assert_eq!(stacked_text("fix >> it", false), None);
        assert_eq!(stacked_text(">>   ", false), None);
        assert_eq!(stacked_text("", false), None);
    }

    #[test]
    fn anything_typed_while_busy_is_stacked() {
        assert_eq!(stacked_text("a", true), Some("a".into()));
        assert_eq!(stacked_text(">> b", true), Some("b".into()));
        assert_eq!(stacked_text("   ", true), None);
    }

    #[test]
    fn slash_commands_always_pass() {
        assert_eq!(stacked_text("/goal clear", true), None);
        assert_eq!(stacked_text("/model", false), None);
    }
}
