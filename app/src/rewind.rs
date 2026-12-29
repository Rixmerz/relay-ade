//! Undoing a leg: when a leg starts, Relay notes the folder's git state
//! (branch, HEAD, a snapshot of uncommitted work made with `git stash create`,
//! which leaves the working tree alone, and which files were untracked). Undo
//! puts the folder back there. Nothing is lost on the way: what is in the
//! folder at that moment is stashed first, and commits made since the leg
//! started stay on a `relay/undone-...` branch.

use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Where snapshots are pinned: `git stash create` leaves its commit without a
/// reference, and git would delete it after two weeks.
const PINS: &str = "refs/relay/legs/";
/// Snapshots kept pinned per repository; older legs can no longer be undone.
const PINS_KEPT: usize = 100;

/// The store key holding a leg's starting point.
pub fn key(session_id: i64, goal_id: i64) -> String {
    format!("rewind:{session_id}:{goal_id}")
}

/// Where a leg started.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Start {
    head: String,
    /// Uncommitted work at the time; `None` when the tree was clean.
    stash: Option<String>,
    /// The branch checked out; `None` when detached, or not recorded.
    branch: Option<String>,
    /// No branch was checked out.
    detached: bool,
    /// Untracked files and folders (ending in `/`) that were already there.
    untracked: Vec<String>,
    /// When the leg started: a leg sent again gets a new starting point.
    pub started_at: Option<i64>,
}

impl Start {
    pub fn head(&self) -> &str {
        &self.head
    }

    pub fn to_text(&self) -> String {
        json!({
            "head": self.head, "stash": self.stash, "branch": self.branch,
            "detached": self.detached,
            "untracked": self.untracked, "started_at": self.started_at,
        })
        .to_string()
    }

    /// Reads what `to_text` wrote, or the "HEAD SNAPSHOT" older versions kept.
    pub fn parse(text: &str) -> Option<Self> {
        let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(text) else {
            let mut parts = text.split_whitespace().map(str::to_string);
            return Some(Self {
                head: parts.next()?,
                stash: parts.next(),
                ..Self::default()
            });
        };
        let text = |k: &str| v[k].as_str().map(str::to_string);
        Some(Self {
            head: text("head")?,
            stash: text("stash"),
            branch: text("branch"),
            detached: v["detached"].as_bool().unwrap_or(false),
            untracked: v["untracked"]
                .as_array()?
                .iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect(),
            started_at: v["started_at"].as_i64(),
        })
    }
}

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(args);
    c
}

fn finish(out: std::io::Result<std::process::Output>) -> Result<String, String> {
    let out = out.map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        // Only the line end goes: a file name may start with a space.
        Ok(String::from_utf8_lossy(&out.stdout)
            .trim_end_matches('\n')
            .to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    finish(command(dir, args).output())
}

/// The root of the repository `dir` is in.
pub fn repo_root(dir: &Path) -> Option<std::path::PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(Into::into)
}

/// A mark of the files' state, to tell whether they changed meanwhile:
/// the commit, and every uncommitted file with its size and time.
pub fn tree(dir: &Path) -> Option<String> {
    let top = repo_root(dir)?;
    let mut mark = git(&top, &["rev-parse", "HEAD"]).unwrap_or_default();
    let names = git(
        &top,
        &["ls-files", "-z", "-m", "-d", "-o", "--exclude-standard"],
    )
    .ok()?;
    for n in names.split('\0').filter(|n| !n.is_empty()) {
        let meta = std::fs::metadata(top.join(n));
        let state = meta.map(|m| (m.len(), m.modified().ok())).ok();
        mark.push_str(&format!("\n{n} {state:?}"));
    }
    Some(mark)
}

/// The folder's state now, or `None` outside git and when git cannot record
/// the uncommitted work (a merge under way): undoing without it would lose it.
pub fn snapshot(dir: &Path) -> Option<Start> {
    // The session may run in a subfolder; undo acts on the whole repository.
    let top = git(dir, &["rev-parse", "--show-toplevel"]).ok()?;
    let dir = Path::new(&top);
    let head = git(dir, &["rev-parse", "HEAD"]).ok()?;
    let stash = git(dir, &["stash", "create"])
        .inspect_err(|e| log::warn!("this leg cannot be undone: {e}"))
        .ok()?;
    let stash = Some(stash).filter(|s| !s.is_empty());
    if let Some(s) = &stash {
        pin(dir, s);
    }
    let untracked = git(
        dir,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--directory",
        ],
    )
    .ok()?;
    let branch = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).ok();
    Some(Start {
        head,
        stash,
        detached: branch.is_none(),
        branch,
        untracked: paths(&untracked),
        started_at: None,
    })
}

fn paths(nul_separated: &str) -> Vec<String> {
    nul_separated
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect()
}

/// Keeps a snapshot from being collected, and lets go of the oldest ones.
fn pin(dir: &Path, stash: &str) {
    let r = git(dir, &["update-ref", &format!("{PINS}{stash}"), stash]);
    if let Err(e) = r {
        log::warn!("cannot pin the snapshot of this leg: {e}");
        return;
    }
    let all = git(
        dir,
        &[
            "for-each-ref",
            "--sort=-creatordate",
            "--format=%(refname)",
            PINS,
        ],
    )
    .unwrap_or_default();
    for old in all.lines().skip(PINS_KEPT) {
        if let Err(e) = git(dir, &["update-ref", "-d", old]) {
            log::warn!("cannot drop {old}: {e}");
        }
    }
}

/// Refuses an undo that would touch another branch's work, before anything
/// in the folder changes.
fn check(dir: &Path, start: &Start) -> Result<(), String> {
    let exists = |id: &str| git(dir, &["cat-file", "-e", &format!("{id}^{{commit}}")]).is_ok();
    if !exists(&start.head) || start.stash.as_deref().is_some_and(|s| !exists(s)) {
        return Err("git no longer has the starting point of this leg; nothing was changed".into());
    }
    let now = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).ok();
    if let Some(was) = &start.branch
        && now.as_ref() != Some(was)
    {
        return Err(format!(
            "the leg started on branch {was} and the folder is on {}; switch back to {was} first. Nothing was changed",
            now.as_deref().unwrap_or("no branch")
        ));
    }
    if let Some(now) = now.filter(|_| start.detached) {
        return Err(format!(
            "the leg started with no branch checked out and the folder is on {now} now; nothing was changed"
        ));
    }
    if git(dir, &["merge-base", "--is-ancestor", &start.head, "HEAD"]).is_err() {
        return Err(
            "the branch no longer contains the commit this leg started from (it was rebased or switched); nothing was changed".into(),
        );
    }
    Ok(())
}

/// Refuses an undo that would write over ignored files: neither `git status`
/// nor the stash sees them, so their content would be gone. A leg that stops
/// tracking a file (`.env`) and ignores it leaves one behind.
fn check_ignored(dir: &Path, start: &Start) -> Result<(), String> {
    let mut then = std::collections::HashSet::new();
    let trees = std::iter::once(&start.head).chain(&start.stash);
    for tree in trees.clone() {
        let files = git(dir, &["ls-tree", "-r", "-z", "--name-only", tree])?;
        then.extend(paths(&files));
    }
    let folders: std::collections::HashSet<&Path> = then
        .iter()
        .flat_map(|f| Path::new(f).ancestors().skip(1))
        .collect();
    let same = |f: &str| {
        let now = git(dir, &["hash-object", "--", f]).ok();
        now.is_some()
            && trees.clone().all(|t| {
                git(dir, &["rev-parse", "-q", "--verify", &format!("{t}:{f}")]).ok() == now
            })
    };
    let ignored = git(
        dir,
        &[
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
        ],
    )?;
    let lost = paths(&ignored).into_iter().find(|f| {
        if then.contains(f) {
            return !same(f);
        }
        let path = Path::new(f);
        folders.contains(path)
            || path
                .ancestors()
                .skip(1)
                .any(|a| a.to_str().is_some_and(|a| then.contains(a)))
    });
    match lost {
        Some(f) => Err(format!(
            "undoing would overwrite {f}, which git ignores now and would not keep; move it elsewhere first. Nothing was changed"
        )),
        None => Ok(()),
    }
}

/// Puts the folder back where the leg started. Returns what was done.
pub fn rewind(dir: &Path, start: &Start, leg: &str) -> Result<String, String> {
    check(dir, start)?;
    let top = git(dir, &["rev-parse", "--show-toplevel"])?;
    let dir = Path::new(&top);
    check_ignored(dir, start)?;
    let before = git(dir, &["rev-parse", "HEAD"])?;
    let mut kept = Vec::new();
    if before != start.head {
        let branch = format!("relay/undone-{}", before.get(..10).unwrap_or(&before));
        git(dir, &["branch", "--force", &branch, &before])?;
        kept.push(format!("commits made since are on branch {branch}"));
    }
    let dirty = !git(dir, &["status", "--porcelain"])?.is_empty();
    // Where files that were untracked at the start can be now: committed by
    // the leg, or in the stash made here (its third parent holds untracked files).
    let mut sources = vec![before];
    if dirty {
        let old_stash = git(dir, &["rev-parse", "-q", "--verify", "refs/stash"]).ok();
        let msg = format!("relay: before undoing \"{}\"", short(leg));
        git(dir, &["stash", "push", "--include-untracked", "-m", &msg])?;
        let stash = git(dir, &["rev-parse", "-q", "--verify", "refs/stash"]).ok();
        if let Some(s) = stash.filter(|s| old_stash.as_ref() != Some(s)) {
            sources.extend([s.clone(), format!("{s}^3")]);
            kept.push("uncommitted changes are in `git stash list`".into());
        }
    }
    let kept = kept.join("; ");
    let failed = |e: String| {
        if kept.is_empty() {
            e
        } else {
            format!("{e}. Nothing is lost: {kept}")
        }
    };
    git(dir, &["reset", "--hard", &start.head]).map_err(failed)?;
    for source in &sources {
        restore_untracked(dir, source, &start.untracked).map_err(failed)?;
    }
    if let Some(s) = &start.stash {
        git(dir, &["stash", "apply", s]).map_err(failed)?;
    }
    Ok(if kept.is_empty() {
        "Folder back where the leg started".into()
    } else {
        format!("Folder back where the leg started; {kept}")
    })
}

/// Writes back the files of `source` that were already untracked or ignored
/// when the leg started: they are the user's, not the leg's. Called with the
/// folder's `.gitignore` files back as they were then.
fn restore_untracked(dir: &Path, source: &str, untracked: &[String]) -> Result<(), String> {
    // A stash without untracked files has no third parent.
    let Ok(files) = git(dir, &["ls-tree", "-r", "-z", "--name-only", source]) else {
        return Ok(());
    };
    let was_there = |f: &String| {
        untracked
            .iter()
            .any(|u| f == u || (u.ends_with('/') && f.starts_with(u.as_str())))
    };
    // Fails when none is ignored.
    let ignored = git_with(dir, &["check-ignore", "-z", "--stdin"], &files).unwrap_or_default();
    let ignored: std::collections::HashSet<String> = paths(&ignored).into_iter().collect();
    let mine: Vec<String> = paths(&files)
        .into_iter()
        .filter(|f| ignored.contains(f) || was_there(f))
        .collect();
    if mine.is_empty() {
        return Ok(());
    }
    let from = format!("--source={source}");
    let args = [
        "--literal-pathspecs",
        "restore",
        &from,
        "--worktree",
        "--pathspec-from-file=-",
        "--pathspec-file-nul",
    ];
    git_with(dir, &args, &mine.join("\0")).map(drop)
}

/// Runs git with `input` on its standard input.
fn git_with(dir: &Path, args: &[&str], input: &str) -> Result<String, String> {
    let mut child = command(dir, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("git: {e}"))?;
    // On its own thread: git answers while it still reads.
    let writer = child.stdin.take().map(|mut stdin| {
        let input = input.to_string();
        std::thread::spawn(move || stdin.write_all(input.as_bytes()))
    });
    let out = finish(child.wait_with_output())?;
    match writer.map(std::thread::JoinHandle::join) {
        Some(Ok(Err(e))) => Err(format!("git: {e}")),
        Some(Err(_)) => Err("git: could not send it the file names".into()),
        _ => Ok(out),
    }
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

    fn repo(name: &str) -> std::path::PathBuf {
        let tmp = std::env::temp_dir().join(format!("relay-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        run(&tmp, &["init", "-q", "-b", "main"]);
        run(&tmp, &["config", "user.email", "t@example.com"]);
        run(&tmp, &["config", "user.name", "t"]);
        // The developer's own global hooks could refuse these commits.
        run(&tmp, &["config", "core.hooksPath", "/dev/null"]);
        std::fs::write(tmp.join("a.txt"), "one").unwrap();
        run(&tmp, &["add", "."]);
        run(&tmp, &["commit", "-qm", "one"]);
        tmp
    }

    fn read(dir: &Path, file: &str) -> Option<String> {
        std::fs::read_to_string(dir.join(file)).ok()
    }

    #[test]
    fn an_edited_file_the_leg_made_ignored_is_not_overwritten() {
        let tmp = repo("ignored");
        std::fs::write(tmp.join(".env"), "old").unwrap();
        run(&tmp, &["add", "."]);
        run(&tmp, &["commit", "-qm", "env"]);
        let start = snapshot(&tmp).unwrap();
        run(&tmp, &["rm", "-q", "--cached", ".env"]);
        std::fs::write(tmp.join(".gitignore"), ".env\n").unwrap();
        run(&tmp, &["add", ".gitignore"]);
        run(&tmp, &["commit", "-qm", "leg"]);
        std::fs::write(tmp.join(".env"), "edited since").unwrap();
        let e = rewind(&tmp, &start, "x").unwrap_err();
        assert!(
            e.contains(".env") && e.contains("Nothing was changed"),
            "{e}"
        );
        assert_eq!(read(&tmp, ".env").as_deref(), Some("edited since"));
        // Untouched since the start, there is nothing to lose.
        std::fs::write(tmp.join(".env"), "old").unwrap();
        rewind(&tmp, &start, "x").unwrap();
        assert_eq!(read(&tmp, ".env").as_deref(), Some("old"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_file_ignored_before_the_leg_stays_when_the_leg_stops_ignoring_it() {
        let tmp = repo("unignored");
        std::fs::write(tmp.join(".gitignore"), ".env\n").unwrap();
        run(&tmp, &["add", "."]);
        run(&tmp, &["commit", "-qm", "ignore"]);
        std::fs::write(tmp.join(".env"), "mine").unwrap();
        let start = snapshot(&tmp).unwrap();
        std::fs::write(tmp.join(".gitignore"), "").unwrap();
        rewind(&tmp, &start, "x").unwrap();
        assert_eq!(read(&tmp, ".env").as_deref(), Some("mine"));
        assert_eq!(read(&tmp, ".gitignore").as_deref(), Some(".env\n"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_leg_started_without_a_branch_never_moves_one() {
        let tmp = repo("detached");
        run(&tmp, &["checkout", "-q", "--detach"]);
        let start = Start::parse(&snapshot(&tmp).unwrap().to_text()).unwrap();
        run(&tmp, &["checkout", "-q", "main"]);
        std::fs::write(tmp.join("a.txt"), "two").unwrap();
        run(&tmp, &["commit", "-qam", "two"]);
        assert!(rewind(&tmp, &start, "x").unwrap_err().contains("main"));
        assert_eq!(read(&tmp, "a.txt").as_deref(), Some("two"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_tree_mark_changes_with_the_files() {
        let tmp = repo("mark");
        let first = tree(&tmp).unwrap();
        assert_eq!(tree(&tmp).unwrap(), first);
        std::fs::write(tmp.join("new.txt"), "1").unwrap();
        let second = tree(&tmp).unwrap();
        assert_ne!(first, second);
        run(&tmp, &["add", "-A"]);
        run(&tmp, &["commit", "-qm", "new"]);
        assert_ne!(tree(&tmp).unwrap(), second);
        let sub = tmp.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(repo_root(&sub), repo_root(&tmp));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn untracked_files_from_before_the_leg_stay() {
        let tmp = repo("untracked");
        std::fs::create_dir(tmp.join("mine")).unwrap();
        std::fs::write(tmp.join("notes [1].txt"), "mine").unwrap();
        std::fs::write(tmp.join("mine/b.txt"), "mine too").unwrap();
        // The session may run in a subfolder of the repository.
        let start = snapshot(&tmp.join("mine")).unwrap();
        std::fs::write(tmp.join("new.txt"), "leg").unwrap();
        rewind(&tmp, &start, "x").unwrap();
        assert_eq!(read(&tmp, "notes [1].txt").as_deref(), Some("mine"));
        assert_eq!(read(&tmp, "mine/b.txt").as_deref(), Some("mine too"));
        assert_eq!(read(&tmp, "new.txt"), None);
        assert!(
            git(&tmp, &["diff", "--cached", "--name-only"])
                .unwrap()
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn untracked_files_the_leg_committed_come_back_untracked() {
        let tmp = repo("swept");
        std::fs::write(tmp.join("notes.txt"), "mine").unwrap();
        let start = snapshot(&tmp).unwrap();
        run(&tmp, &["add", "."]);
        run(&tmp, &["commit", "-qm", "leg"]);
        rewind(&tmp, &start, "x").unwrap();
        assert_eq!(read(&tmp, "notes.txt").as_deref(), Some("mine"));
        assert_eq!(
            git(&tmp, &["status", "--porcelain"]).unwrap(),
            "?? notes.txt"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn commits_made_since_stay_on_a_branch() {
        let tmp = repo("commits");
        let start = snapshot(&tmp).unwrap();
        run(&tmp, &["commit", "-q", "--allow-empty", "-m", "user work"]);
        let note = rewind(&tmp, &start, "x").unwrap();
        assert!(note.contains("relay/undone-"), "{note}");
        let log = git(&tmp, &["log", "--branches", "--format=%s"]).unwrap();
        assert!(log.contains("user work"));
        assert_eq!(git(&tmp, &["log", "--format=%s"]).unwrap(), "one");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn another_branch_or_rewritten_history_is_refused_untouched() {
        let tmp = repo("branch");
        run(&tmp, &["switch", "-qc", "feature"]);
        run(&tmp, &["commit", "-q", "--allow-empty", "-m", "base"]);
        let mut start = snapshot(&tmp).unwrap();
        run(&tmp, &["switch", "-q", "main"]);
        std::fs::write(tmp.join("a.txt"), "editing").unwrap();
        let e = rewind(&tmp, &start, "x").unwrap_err();
        assert!(e.contains("feature") && e.contains("main"), "{e}");
        // An older record names no branch: history still tells.
        start.branch = None;
        assert!(rewind(&tmp, &start, "x").is_err());
        assert_eq!(read(&tmp, "a.txt").as_deref(), Some("editing"));
        assert!(git(&tmp, &["stash", "list"]).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_lost_snapshot_is_noticed_before_anything_changes() {
        let tmp = repo("lost");
        let mut start = snapshot(&tmp).unwrap();
        start.stash = Some("0123456789012345678901234567890123456789".into());
        std::fs::write(tmp.join("a.txt"), "now").unwrap();
        assert!(rewind(&tmp, &start, "x").is_err());
        assert_eq!(read(&tmp, "a.txt").as_deref(), Some("now"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn snapshots_survive_git_gc() {
        let tmp = repo("gc");
        std::fs::write(tmp.join("a.txt"), "draft").unwrap();
        let start = snapshot(&tmp).unwrap();
        run(&tmp, &["checkout", "-q", "a.txt"]);
        run(&tmp, &["gc", "-q", "--prune=now"]);
        rewind(&tmp, &start, "x").unwrap();
        assert_eq!(read(&tmp, "a.txt").as_deref(), Some("draft"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_starting_point_survives_being_stored() {
        let start = Start {
            head: "abc".into(),
            stash: Some("def".into()),
            detached: false,
            branch: Some("main".into()),
            untracked: vec!["a b.txt".into(), "d/".into()],
            started_at: Some(7),
        };
        assert_eq!(Start::parse(&start.to_text()), Some(start));
        let old = Start::parse("abc def").unwrap();
        assert_eq!(
            (old.head.as_str(), old.stash.as_deref()),
            ("abc", Some("def"))
        );
        assert_eq!(Start::parse(""), None);
    }
}
