//! Milestones: groups of legs with a gate that checks them once all are done.
//!
//! Pure rules only: what kind of project a folder holds, which milestones and
//! good-practices rules fit it, the command that checks it, and what a gate's
//! result means for the milestone. Gates never hold the queue: a failure adds
//! a fix leg at the end, and gives up after [`MAX_FIXES`].

use std::path::Path;

/// Fix legs a milestone may add before it waits for the user instead.
pub const MAX_FIXES: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Rust,
    Shopify,
    Web,
    Deno,
    Python,
    Go,
    Docs,
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Rust => "Rust project",
            Kind::Shopify => "Shopify theme",
            Kind::Web => "Web app",
            Kind::Deno => "Deno project",
            Kind::Python => "Python project",
            Kind::Go => "Go project",
            Kind::Docs => "Document",
            Kind::Other => "Project",
        }
    }

    /// The usual path for this kind of work, as milestone names.
    pub fn template(self) -> &'static [&'static str] {
        match self {
            Kind::Rust => &["Spec", "Core", "Tests", "Release"],
            Kind::Shopify => &["Sections", "Responsive", "Performance", "Publish"],
            Kind::Web | Kind::Deno => &[
                "Scaffold",
                "Data and auth",
                "Screens",
                "End-to-end tests",
                "Deploy",
            ],
            Kind::Python => &["API", "Tests", "Packaging"],
            Kind::Go => &["Core", "Tests", "Release"],
            Kind::Docs => &["Outline", "Draft", "Review", "Export"],
            Kind::Other => &["Plan", "Build", "Ship"],
        }
    }

    /// The good-practices rule files Claude loads for this kind, besides the
    /// ones that always load.
    pub fn rules(self) -> &'static [&'static str] {
        match self {
            Kind::Rust => &["rust.md"],
            Kind::Shopify => &["html.md", "css.md"],
            Kind::Web => &["typescript.md", "typescript-tests.md", "react.md", "css.md"],
            Kind::Deno => &["deno.md", "typescript.md"],
            Kind::Python => &["python.md", "python-tests.md"],
            Kind::Go => &["go.md"],
            Kind::Docs | Kind::Other => &[],
        }
    }
}

/// The path for moving a system to a new stack: each step proves the new one
/// behaves like the old before the next starts.
pub const MIGRATION: [&str; 8] = [
    "Spec of current behavior",
    "Port 1:1",
    "UI parity",
    "Backend parity",
    "Test coverage",
    "Real-world tests",
    "Load tests",
    "Local deploy",
];

/// Rule files that load in every project.
pub const ALWAYS_RULES: [&str; 4] = ["general.md", "repo.md", "secrets.md", "workflow.md"];

/// Reads the folder's marker files. Shopify comes before Web because themes
/// often carry a package.json for their tooling.
pub fn detect(dir: &Path) -> Kind {
    let has = |f: &str| dir.join(f).exists();
    if has("Cargo.toml") {
        Kind::Rust
    } else if has("config/settings_schema.json") {
        Kind::Shopify
    } else if has("deno.json") || has("deno.jsonc") {
        Kind::Deno
    } else if has("package.json") {
        Kind::Web
    } else if has("pyproject.toml") || has("setup.py") {
        Kind::Python
    } else if has("go.mod") {
        Kind::Go
    } else if has_docs(dir) {
        Kind::Docs
    } else {
        Kind::Other
    }
}

fn has_docs(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            p.extension()
                .is_some_and(|x| x == "docx" || x == "tex" || x == "odt")
        })
}

/// An organization standards layer: a marked block in a `CLAUDE.md` of a
/// folder above the project, so it applies to every repository under that
/// folder and is never committed with any of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgStandards {
    pub name: String,
    /// Lines of the block that start with `- `: one requirement each.
    pub requirements: usize,
    /// The `CLAUDE.md` that holds the block.
    pub path: std::path::PathBuf,
}

const ORG_OPEN: &str = "<!-- good-practices:org-standards";
const ORG_CLOSE: &str = "<!-- /good-practices:org-standards -->";

/// The name and requirement count of the first org-standards block in
/// `text`. A block without its closing marker is not counted: a half-written
/// file must not show a number that will change.
pub fn parse_org_standards(text: &str) -> Option<(String, usize)> {
    let mut lines = text.lines();
    let open = lines.find(|l| l.trim_start().starts_with(ORG_OPEN))?;
    let name = open
        .split_once("name=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(n, _)| n.trim().to_string())
        .unwrap_or_default();
    let mut requirements = 0;
    for l in lines {
        if l.trim() == ORG_CLOSE {
            return Some((name, requirements));
        }
        if l.starts_with("- ") {
            requirements += 1;
        }
    }
    None
}

/// The nearest org-standards block above `project`: each `CLAUDE.md` from the
/// project's parent up to `home` (included) or the filesystem root. The
/// project's own folder is skipped, since a file there would be committed.
pub fn find_org_standards(project: &Path, home: Option<&Path>) -> Option<OrgStandards> {
    for dir in project.ancestors().skip(1) {
        let path = dir.join("CLAUDE.md");
        if let Some((name, requirements)) = std::fs::read_to_string(&path)
            .ok()
            .as_deref()
            .and_then(parse_org_standards)
        {
            return Some(OrgStandards {
                name,
                requirements,
                path,
            });
        }
        if home.is_some_and(|h| h == dir) {
            break;
        }
    }
    None
}

/// The command that checks the whole project, or `None` when there is no
/// usual one and the gate falls back to `hk verify`.
pub fn default_check(kind: Kind, dir: &Path) -> Option<String> {
    let cmd = match kind {
        Kind::Rust => "cargo test --workspace",
        Kind::Deno => "deno test -A",
        Kind::Python => "pytest -q",
        Kind::Go => "go test ./...",
        Kind::Web => {
            let pkg = std::fs::read_to_string(dir.join("package.json")).unwrap_or_default();
            let scripts: serde_json::Value = serde_json::from_str(&pkg).unwrap_or_default();
            let has = |s: &str| scripts["scripts"][s].is_string();
            // What `npm init` writes; it always fails.
            let placeholder = scripts["scripts"]["test"]
                .as_str()
                .is_some_and(|t| t.contains("no test specified"));
            if has("test") && !placeholder {
                "npm test"
            } else if has("build") {
                "npm run build"
            } else {
                return None;
            }
        }
        Kind::Shopify | Kind::Docs | Kind::Other => return None,
    };
    Some(cmd.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Open,
    Checking,
    Passed,
    /// The check failed and a fix leg is in the queue.
    Fixing,
    /// Fixes ran out; the user decides.
    NeedsYou,
    /// The check could not run (no command, missing tool, timeout).
    Unverified,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Checking => "checking",
            State::Passed => "passed",
            State::Fixing => "fixing",
            State::NeedsYou => "needs_you",
            State::Unverified => "unverified",
        }
    }

    pub fn parse(s: &str) -> State {
        match s {
            "checking" => State::Checking,
            "passed" => State::Passed,
            "fixing" => State::Fixing,
            "needs_you" => State::NeedsYou,
            "unverified" => State::Unverified,
            _ => State::Open,
        }
    }
}

/// What a gate run returned.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Passed,
    Failed(String),
    Unverified(String),
}

/// `hk verify` uses 0 passed, 1 failed, 2 not checked; any other command is
/// pass or fail, and `None` (it never started or timed out) is not checked.
pub fn outcome(code: Option<i32>, via_hk_verify: bool, output: &str) -> Outcome {
    match code {
        Some(0) => Outcome::Passed,
        Some(2) if via_hk_verify => Outcome::Unverified(tail(output, 3)),
        Some(_) => Outcome::Failed(tail(output, 12)),
        None => Outcome::Unverified(tail(output, 3)),
    }
}

/// The last `n` non-blank lines.
pub fn tail(output: &str, n: usize) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// The milestone's next state, its fix count, and the fix leg to queue, if any.
pub fn after_gate(
    fixes: u32,
    out: &Outcome,
    name: &str,
    check: &str,
) -> (State, u32, Option<String>) {
    match out {
        Outcome::Passed => (State::Passed, fixes, None),
        Outcome::Unverified(_) => (State::Unverified, fixes, None),
        Outcome::Failed(_) if fixes >= MAX_FIXES => (State::NeedsYou, fixes, None),
        Outcome::Failed(_) => (State::Fixing, fixes + 1, Some(fix_leg(name, check))),
    }
}

/// Short and fixed on purpose: the leg is typed into Claude's prompt, and the
/// `/goal` evaluator echoes the condition back for Relay to match. Raw check
/// output could carry control bytes or break that echo, so it stays in the
/// milestone's note, and Claude runs the check itself to see it.
fn fix_leg(name: &str, check: &str) -> String {
    let clean = |t: &str| t.chars().filter(|c| !c.is_control()).collect::<String>();
    format!(
        "Run `{}` and fix what fails the \"{}\" milestone check, following the good-practices rules; finish when it passes.",
        clean(check),
        clean(name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder per call: tests run in parallel and share names.
    fn dir_with(files: &[&str]) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!(
            "relay-ms-{}-{n}-{}",
            std::process::id(),
            files.join("+").replace('/', "_")
        ));
        let _ = std::fs::remove_dir_all(&d);
        for f in files {
            let p = d.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "{}").unwrap();
        }
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn detects_kinds_by_marker_files() {
        assert_eq!(detect(&dir_with(&["Cargo.toml"])), Kind::Rust);
        assert_eq!(
            detect(&dir_with(&["package.json", "config/settings_schema.json"])),
            Kind::Shopify
        );
        assert_eq!(detect(&dir_with(&["package.json"])), Kind::Web);
        assert_eq!(detect(&dir_with(&["pyproject.toml"])), Kind::Python);
        assert_eq!(detect(&dir_with(&["informe.docx"])), Kind::Docs);
        assert_eq!(detect(&dir_with(&["notes.txt"])), Kind::Other);
    }

    #[test]
    fn web_check_comes_from_package_scripts() {
        let d = dir_with(&["package.json"]);
        assert_eq!(default_check(Kind::Web, &d), None);
        std::fs::write(
            d.join("package.json"),
            r#"{"scripts":{"build":"vite build"}}"#,
        )
        .unwrap();
        assert_eq!(
            default_check(Kind::Web, &d).as_deref(),
            Some("npm run build")
        );
        std::fs::write(
            d.join("package.json"),
            r#"{"scripts":{"build":"x","test":"vitest"}}"#,
        )
        .unwrap();
        assert_eq!(default_check(Kind::Web, &d).as_deref(), Some("npm test"));
        let init = r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#;
        std::fs::write(d.join("package.json"), init).unwrap();
        assert_eq!(default_check(Kind::Web, &d), None, "npm init's placeholder");
    }

    #[test]
    fn exit_codes_map_to_outcomes() {
        assert_eq!(outcome(Some(0), true, ""), Outcome::Passed);
        assert!(matches!(
            outcome(Some(2), true, "x"),
            Outcome::Unverified(_)
        ));
        assert!(matches!(outcome(Some(2), false, "x"), Outcome::Failed(_)));
        assert!(matches!(
            outcome(None, false, "timeout"),
            Outcome::Unverified(_)
        ));
    }

    #[test]
    fn failures_queue_a_fix_until_the_limit() {
        let fail = Outcome::Failed("test a ... FAILED\nassert left == right".into());
        let (s, n, leg) = after_gate(0, &fail, "Core", "cargo test");
        assert_eq!((s, n), (State::Fixing, 1));
        let leg = leg.unwrap();
        assert!(leg.starts_with("Run `cargo test` and fix") && !leg.contains("FAILED"));
        assert_eq!(
            after_gate(MAX_FIXES, &fail, "Core", "x"),
            (State::NeedsYou, MAX_FIXES, None)
        );
        assert_eq!(
            after_gate(1, &Outcome::Passed, "Core", "x"),
            (State::Passed, 1, None)
        );
    }

    #[test]
    fn fix_leg_drops_control_bytes() {
        let (_, _, leg) = after_gate(0, &Outcome::Failed("x".into()), "Co\x1bre", "cargo\ttest");
        assert_eq!(leg.unwrap().chars().filter(|c| c.is_control()).count(), 0);
    }

    const ORG: &str = "# Team notes\n\n<!-- good-practices:org-standards name=\"acme\" -->\n# Organization standards: acme\n\n- Every service logs as JSON (source: log-lint)\n- Migrations are reversible (source: migrate check)\n  - an indented detail is not a requirement\nNot a - requirement\n<!-- /good-practices:org-standards -->\n- after the block\n";

    #[test]
    fn org_standards_block_counts_its_requirement_lines() {
        assert_eq!(parse_org_standards(ORG), Some(("acme".into(), 2)));
        let open_only = "<!-- good-practices:org-standards name=\"x\" -->\n- a\n";
        assert_eq!(parse_org_standards(open_only), None, "no closing marker");
        assert_eq!(parse_org_standards("# nothing here\n- a\n"), None);
        let unnamed = "<!-- good-practices:org-standards -->\n- a\r\n<!-- /good-practices:org-standards -->\r\n";
        assert_eq!(parse_org_standards(unnamed), Some((String::new(), 1)));
    }

    #[test]
    fn org_standards_come_from_the_nearest_folder_above_the_project() {
        let home = dir_with(&[]);
        let project = home.join("work/team/repo");
        std::fs::create_dir_all(&project).unwrap();
        // The project's own CLAUDE.md is committed with it: never read.
        std::fs::write(project.join("CLAUDE.md"), ORG).unwrap();
        assert_eq!(find_org_standards(&project, Some(&home)), None);

        std::fs::write(home.join("CLAUDE.md"), ORG.replace("acme", "outer")).unwrap();
        let found = find_org_standards(&project, Some(&home)).unwrap();
        assert_eq!((found.name.as_str(), found.requirements), ("outer", 2));
        assert_eq!(found.path, home.join("CLAUDE.md"));

        // A nearer folder wins; a CLAUDE.md without a block is passed over.
        std::fs::write(home.join("work/team/CLAUDE.md"), "# plain notes\n").unwrap();
        std::fs::write(home.join("work/CLAUDE.md"), ORG).unwrap();
        let found = find_org_standards(&project, Some(&home)).unwrap();
        assert_eq!(found.name, "acme");
        assert_eq!(found.path, home.join("work/CLAUDE.md"));

        // The walk stops at home: a block above it is not this user's.
        let inner_home = home.join("work/team");
        assert_eq!(find_org_standards(&project, Some(&inner_home)), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn state_round_trips() {
        for s in [
            State::Open,
            State::Checking,
            State::Passed,
            State::Fixing,
            State::NeedsYou,
            State::Unverified,
        ] {
            assert_eq!(State::parse(s.as_str()), s);
        }
    }
}
