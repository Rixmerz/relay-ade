//! Undoing a leg: when a leg starts, Relay notes the folder's git state
//! (HEAD plus a snapshot of uncommitted work, made with `git stash create`,
//! which leaves the working tree alone). Undo puts the folder back there.
//! Whatever is in the folder at that moment is stashed first, so nothing is
//! lost: `git stash list` shows it.

use std::path::Path;
use std::process::Command;

/// The store key holding a leg's starting point.
pub fn key(session_id: i64, goal_id: i64) -> String {
    format!("rewind:{session_id}:{goal_id}")
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// "HEAD SNAPSHOT" for a git folder (SNAPSHOT empty when the tree is clean),
/// or `None` outside git.
pub fn snapshot(dir: &Path) -> Option<String> {
    let head = git(dir, &["rev-parse", "HEAD"]).ok()?;
    let stash = git(dir, &["stash", "create"]).unwrap_or_default();
    Some(format!("{head} {stash}").trim().to_string())
}

/// Puts the folder back where the leg started. Returns what was done.
pub fn rewind(dir: &Path, snap: &str, leg: &str) -> Result<String, String> {
    let mut parts = snap.split_whitespace();
    let head = parts.next().ok_or("no starting point was recorded")?;
    let stash = parts.next();
    let dirty = !git(dir, &["status", "--porcelain"])?.is_empty();
    if dirty {
        let msg = format!("relay: before undoing \"{}\"", short(leg));
        git(dir, &["stash", "push", "--include-untracked", "-m", &msg])?;
    }
    git(dir, &["reset", "--hard", head])?;
    if let Some(s) = stash {
        git(dir, &["stash", "apply", s])?;
    }
    Ok(if dirty {
        "Folder back where the leg started; what was there is in `git stash list`".into()
    } else {
        "Folder back where the leg started".into()
    })
}

fn short(s: &str) -> String {
    s.chars().take(60).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        git(dir, args).unwrap();
    }

    #[test]
    fn a_leg_is_undone_and_later_work_is_kept_aside() {
        let tmp = std::env::temp_dir().join(format!("relay-rewind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        run(&tmp, &["init", "-q"]);
        run(&tmp, &["config", "user.email", "t@example.com"]);
        run(&tmp, &["config", "user.name", "t"]);
        std::fs::write(tmp.join("a.txt"), "one").unwrap();
        run(&tmp, &["add", "."]);
        run(&tmp, &["commit", "-qm", "one"]);
        // Uncommitted work before the leg must survive the undo.
        std::fs::write(tmp.join("a.txt"), "draft").unwrap();
        let snap = snapshot(&tmp).unwrap();
        // The leg: a commit and a new file.
        std::fs::write(tmp.join("a.txt"), "leg").unwrap();
        run(&tmp, &["commit", "-qam", "leg"]);
        std::fs::write(tmp.join("b.txt"), "new").unwrap();

        let note = rewind(&tmp, &snap, "do it").unwrap();
        assert!(note.contains("stash"));
        assert_eq!(std::fs::read_to_string(tmp.join("a.txt")).unwrap(), "draft");
        assert!(!tmp.join("b.txt").exists());
        assert!(
            git(&tmp, &["stash", "list"])
                .unwrap()
                .contains("before undoing")
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn outside_git_there_is_no_snapshot() {
        assert_eq!(snapshot(Path::new("/")), None);
    }
}
