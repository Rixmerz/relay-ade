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
    Java,
    Dotnet,
    Php,
    Ruby,
    Swift,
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
            Kind::Java => "Java or Kotlin project",
            Kind::Dotnet => ".NET project",
            Kind::Php => "PHP project",
            Kind::Ruby => "Ruby project",
            Kind::Swift => "Swift package",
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
            Kind::Go | Kind::Java | Kind::Dotnet | Kind::Php | Kind::Ruby | Kind::Swift => {
                &["Core", "Tests", "Release"]
            }
            Kind::Docs => &["Outline", "Draft", "Review", "Export"],
            Kind::Other => &["Plan", "Build", "Ship"],
        }
    }

    /// The good-practices rule files Claude loads for this kind, besides the
    /// ones that always load. Its `tests/run.sh` keeps these names.
    pub fn rules(self) -> &'static [&'static str] {
        match self {
            Kind::Rust => &["general.md", "rust.md"],
            Kind::Shopify => &["html.md", "css.md"],
            Kind::Web => &[
                "general.md",
                "typescript.md",
                "typescript-tests.md",
                "react.md",
                "css.md",
            ],
            Kind::Deno => &["general.md", "deno.md", "typescript.md"],
            Kind::Python => &["general.md", "python.md", "python-tests.md"],
            Kind::Go => &["general.md", "go.md"],
            Kind::Java => &["general.md", "java.md", "java-tests.md", "kotlin.md"],
            Kind::Dotnet => &["general.md", "csharp.md", "csharp-tests.md"],
            Kind::Php => &["general.md", "php.md"],
            Kind::Ruby => &["general.md", "ruby.md"],
            Kind::Swift => &["general.md", "swift.md"],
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

/// Rule files that load in every project: the ones without `paths:`.
pub const ALWAYS_RULES: [&str; 4] = ["00-how-to.md", "repo.md", "secrets.md", "workflow.md"];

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
    } else if has("pom.xml") || has("build.gradle") || has("build.gradle.kts") {
        Kind::Java
    } else if has_file(dir, &["sln", "slnx", "csproj", "fsproj", "vbproj"]) {
        Kind::Dotnet
    } else if has("composer.json") {
        Kind::Php
    } else if has("Gemfile") {
        Kind::Ruby
    } else if has("Package.swift") {
        Kind::Swift
    } else if has_file(dir, &["docx", "tex", "odt"]) {
        Kind::Docs
    } else {
        Kind::Other
    }
}

/// Whether a file right in `dir` has one of these extensions.
fn has_file(dir: &Path, extensions: &[&str]) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            p.extension()
                .is_some_and(|x| extensions.iter().any(|e| x == *e))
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

/// The usual check of a project, and whether it runs tests or only builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub cmd: String,
    pub tests: bool,
}

/// The command that checks the whole project, or `None` when there is no
/// usual one and the gate falls back to `hk verify`.
pub fn default_check(kind: Kind, dir: &Path) -> Option<Check> {
    let has = |f: &str| dir.join(f).exists();
    let wrapper = |script: &str, tool: &str| {
        if has(script) {
            format!("./{script}")
        } else {
            tool.to_string()
        }
    };
    let cmd = match kind {
        Kind::Rust => "cargo test --workspace".into(),
        Kind::Deno => "deno test -A".into(),
        Kind::Go => "go test ./...".into(),
        Kind::Dotnet => "dotnet test".into(),
        Kind::Swift => "swift test".into(),
        Kind::Python if has("uv.lock") => "uv run pytest -q".into(),
        Kind::Python if has("poetry.lock") => "poetry run pytest -q".into(),
        Kind::Python => "pytest -q".into(),
        Kind::Java if has("pom.xml") => wrapper("mvnw", "mvn") + " -q test",
        Kind::Java => wrapper("gradlew", "gradle") + " test",
        Kind::Ruby if has("spec") => "bundle exec rspec".into(),
        Kind::Ruby if has("bin/rails") => "bin/rails test".into(),
        Kind::Ruby if has("Rakefile") => "bundle exec rake test".into(),
        Kind::Php => {
            let composer = json_file(&dir.join("composer.json"));
            if !composer["scripts"]["test"].is_null() {
                "composer test".into()
            } else {
                let tool = ["vendor/bin/pest", "vendor/bin/phpunit"]
                    .into_iter()
                    .find(|t| has(t))?;
                tool.to_string()
            }
        }
        Kind::Web => return web_check(dir),
        Kind::Ruby | Kind::Shopify | Kind::Docs | Kind::Other => return None,
    };
    Some(Check { cmd, tests: true })
}

fn json_file(path: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

/// The `test` script, else `build`, with the project's own package manager.
fn web_check(dir: &Path) -> Option<Check> {
    let package = json_file(&dir.join("package.json"));
    let script = |s: &str| package["scripts"][s].as_str();
    // What `npm init` writes; it always fails.
    let test = script("test").filter(|t| !t.contains("no test specified"));
    let name = if test.is_some() {
        "test"
    } else {
        script("build")?;
        "build"
    };
    let has = |f: &str| dir.join(f).exists();
    let named = package["packageManager"]
        .as_str()
        .and_then(|p| p.split('@').next());
    let manager = match named {
        Some(m @ ("npm" | "pnpm" | "yarn" | "bun")) => m,
        _ if has("pnpm-lock.yaml") => "pnpm",
        _ if has("yarn.lock") => "yarn",
        _ if has("bun.lock") || has("bun.lockb") => "bun",
        _ => "npm",
    };
    Some(Check {
        // `run` always: `bun test` is Bun's own test runner, not the script.
        cmd: format!("{manager} run {name}"),
        tests: test.is_some(),
    })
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

/// What a gate run returned, with what the milestone's note says of it.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// What is known of the tests that ran; goes after "`<check>` passed".
    Passed(String),
    Failed(String),
    Unverified(String),
}

const ONLY_BUILDS: &str = "It builds, but the project has no tests to run.";

/// What a gate runs, for reading its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// The command the user gave the milestone: its exit code is the answer.
    Own,
    /// The project's usual tests.
    Tests,
    /// The project's build: it has no tests.
    Build,
    HkVerify,
}

/// The object `hk verdict` prints, in whatever else reached the terminal.
/// `None`: an hk older than that command, or one that changed its answer.
///
/// hk's tests keep the shape of the samples in `tests/hk_verdict`.
fn verdict(printed: &str) -> Option<serde_json::Value> {
    printed.lines().rev().find_map(|l| {
        let v: serde_json::Value = serde_json::from_str(l).ok()?;
        (v["hk_verdict"] == 1).then_some(v)
    })
}

/// Tests that a session's last turn left failing, as `hk verdict --last`
/// tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Red {
    pub check: String,
    /// Stays the same while the files hk judged do.
    pub tree: String,
}

pub fn left_red(printed: &str) -> Option<Red> {
    let v = verdict(printed)?;
    (v["verdict"] == "failed").then(|| Red {
        check: v["commands"][0].as_str().unwrap_or("the check").into(),
        tree: v["tree"].as_str().unwrap_or_default().into(),
    })
}

/// What `hk verdict` answered, for a gate. It tells a run that tested
/// something from one that only ended well.
pub fn hk_outcome(gate: Gate, printed: &str) -> Option<Outcome> {
    let v = verdict(printed)?;
    let text = v["text"].as_str().unwrap_or_default();
    Some(match (v["verdict"].as_str()?, v["tests"].as_u64()) {
        ("failed", _) => Outcome::Failed(tail(text, 12)),
        ("passed", _) if gate == Gate::Build => Outcome::Unverified(ONLY_BUILDS.into()),
        ("passed", Some(1)) => Outcome::Passed(" · 1 test".into()),
        ("passed", Some(n)) => Outcome::Passed(format!(" · {n} tests")),
        ("passed", None) if gate == Gate::Own => Outcome::Passed(String::new()),
        ("passed", None) => Outcome::Passed("; how many tests ran is not known".into()),
        _ => Outcome::Unverified(tail(text, 3)),
    })
}

/// A command run without hk: its exit code is all there is, and `None` (it
/// never started or timed out) is not checked. pytest uses 5 for no tests. A
/// milestone passes only on something that tested it: a build that works is
/// said, not taken for a pass.
pub fn outcome(code: Option<i32>, gate: Gate, output: &str) -> Outcome {
    match code {
        Some(0) if gate == Gate::Build => Outcome::Unverified(ONLY_BUILDS.into()),
        Some(0) if gate == Gate::Own => Outcome::Passed(String::new()),
        Some(0) => Outcome::Passed("; nobody counted its tests, hk is not installed".into()),
        Some(5) if gate == Gate::Tests && output.contains("no tests ran") => {
            Outcome::Unverified(tail(output, 3))
        }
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
        Outcome::Passed(_) => (State::Passed, fixes, None),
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

    fn cmd(kind: Kind, dir: &Path) -> Option<(String, bool)> {
        default_check(kind, dir).map(|c| (c.cmd, c.tests))
    }

    #[test]
    fn web_check_comes_from_package_scripts() {
        let d = dir_with(&["package.json"]);
        assert_eq!(cmd(Kind::Web, &d), None);
        let package = |t: &str| std::fs::write(d.join("package.json"), t).unwrap();
        package(r#"{"scripts":{"build":"vite build"}}"#);
        assert_eq!(cmd(Kind::Web, &d), Some(("npm run build".into(), false)));
        package(r#"{"scripts":{"build":"x","test":"vitest"}}"#);
        assert_eq!(cmd(Kind::Web, &d), Some(("npm run test".into(), true)));
        std::fs::write(d.join("pnpm-lock.yaml"), "").unwrap();
        assert_eq!(cmd(Kind::Web, &d), Some(("pnpm run test".into(), true)));
        package(r#"{"packageManager":"yarn@4.1.0","scripts":{"test":"vitest"}}"#);
        assert_eq!(cmd(Kind::Web, &d), Some(("yarn run test".into(), true)));
        package(r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#);
        assert_eq!(cmd(Kind::Web, &d), None, "npm init's placeholder");
    }

    #[test]
    fn checks_use_the_projects_own_runner() {
        for (files, kind, want) in [
            (
                &["pyproject.toml", "uv.lock"][..],
                Kind::Python,
                "uv run pytest -q",
            ),
            (&["setup.py"], Kind::Python, "pytest -q"),
            (&["pom.xml", "mvnw"], Kind::Java, "./mvnw -q test"),
            (&["build.gradle.kts"], Kind::Java, "gradle test"),
            (&["App.sln"], Kind::Dotnet, "dotnet test"),
            (
                &["composer.json", "vendor/bin/phpunit"],
                Kind::Php,
                "vendor/bin/phpunit",
            ),
            (
                &["Gemfile", "spec/a_spec.rb"],
                Kind::Ruby,
                "bundle exec rspec",
            ),
            (&["Package.swift"], Kind::Swift, "swift test"),
        ] {
            let d = dir_with(files);
            assert_eq!(detect(&d), kind, "{files:?}");
            assert_eq!(cmd(kind, &d), Some((want.into(), true)), "{files:?}");
        }
        // Nothing to run: `hk verify` answers, and says when it cannot.
        assert_eq!(cmd(Kind::Php, &dir_with(&["composer.json"])), None);
    }

    #[test]
    fn exit_codes_map_to_outcomes() {
        let unverified = |c, g, t| matches!(outcome(c, g, t), Outcome::Unverified(_));
        assert_eq!(outcome(Some(0), Gate::Own, ""), Outcome::Passed("".into()));
        // Passed, and the note says what nobody looked at.
        assert!(matches!(
            outcome(Some(0), Gate::Tests, "0 tests"),
            Outcome::Passed(how) if how.contains("nobody counted")
        ));
        assert!(matches!(
            outcome(Some(2), Gate::Own, "x"),
            Outcome::Failed(_)
        ));
        assert!(unverified(None, Gate::Own, "timeout"));
        assert!(unverified(Some(0), Gate::Build, ""));
        assert!(unverified(Some(5), Gate::Tests, "no tests ran in 0.01s"));
    }

    #[test]
    fn hk_answers_map_to_outcomes() {
        let passed = include_str!("../tests/hk_verdict/passed.json");
        let failed = include_str!("../tests/hk_verdict/failed.json");
        let nothing = include_str!("../tests/hk_verdict/not_checked.json");
        let read = |gate, text: &str| hk_outcome(gate, text).unwrap();
        for gate in [Gate::Own, Gate::Tests, Gate::HkVerify] {
            assert_eq!(read(gate, passed), Outcome::Passed(" · 12 tests".into()));
            assert!(matches!(read(gate, failed), Outcome::Failed(_)));
            // It ended well and tested nothing: not a pass, whoever chose it.
            assert!(matches!(read(gate, nothing), Outcome::Unverified(_)));
        }
        assert!(matches!(read(Gate::Build, passed), Outcome::Unverified(_)));
        let uncounted = passed.replace("12,", "null,");
        assert_eq!(read(Gate::Own, &uncounted), Outcome::Passed("".into()));
        assert!(matches!(
            read(Gate::Tests, &uncounted),
            Outcome::Passed(how) if how.contains("not known")
        ));
        // Whatever else reached the terminal does not hide the answer.
        let noisy = format!("a warning\n{passed}\nhk: another");
        assert_eq!(
            read(Gate::Tests, &noisy),
            Outcome::Passed(" · 12 tests".into())
        );
        // An older hk prints text, a newer one may change the answer.
        assert_eq!(hk_outcome(Gate::Tests, "✓ npm test"), None);
        let other = passed.replace("\"hk_verdict\":1", "\"hk_verdict\":2");
        assert_eq!(hk_outcome(Gate::Tests, &other), None);

        let red = left_red(&failed.replace("\"tree\":null", "\"tree\":\"77\"")).unwrap();
        assert_eq!(
            (red.check.as_str(), red.tree.as_str()),
            ("cargo test --workspace", "77")
        );
        assert_eq!((left_red(passed), left_red(nothing)), (None, None));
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
            after_gate(1, &Outcome::Passed(String::new()), "Core", "x"),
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
