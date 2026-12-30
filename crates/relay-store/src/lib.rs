//! SQLite persistence: projects > routes (paths) > sessions > goals.

use relay_core::engine::{Goal, GoalStatus, Outcome};
pub use relay_core::milestones::State as MsState;
use rusqlite::{Connection, OptionalExtension, params};
use std::borrow::Borrow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::path::Path;

pub use rusqlite::Error;
pub type Result<T> = rusqlite::Result<T>;

#[derive(Debug, Clone, PartialEq)]
pub struct Project {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub id: i64,
    pub project_id: i64,
    pub path: String,
}

/// Something the user wants to remember to do, apart from any queue.
#[derive(Debug, Clone, PartialEq)]
pub struct Todo {
    pub id: i64,
    pub text: String,
    /// The session it is about, while that session exists.
    pub session_id: Option<i64>,
    /// A day, as `2026-01-31`.
    pub due: Option<String>,
    pub created_at: i64,
    pub done_at: Option<i64>,
}

const TODO_COLS: &str = "id, text, session_id, due, created_at, done_at";

fn todo_from_row(r: &rusqlite::Row) -> Result<Todo> {
    Ok(Todo {
        id: r.get(0)?,
        text: r.get(1)?,
        session_id: r.get(2)?,
        due: r.get(3)?,
        created_at: r.get(4)?,
        done_at: r.get(5)?,
    })
}

/// A leg found by [`Store::search_goals`], with where it lives.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub session_id: i64,
    pub session: String,
    pub project: String,
    pub goal: Goal,
}

/// File paths are stored one per line.
fn files_to_text(files: &[String]) -> Option<String> {
    (!files.is_empty()).then(|| files.join("\n"))
}

fn files_from_text(t: Option<String>) -> Vec<String> {
    t.map(|t| t.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

const GOAL_COLS: &str = "g.id, g.text, g.status, g.summary, g.reason, g.started_at, g.finished_at, g.tokens, g.files, g.checkpoint, g.stacked, g.as_prompt, g.outcome";

/// Reads a goal from a row whose first columns are `GOAL_COLS`.
fn goal_from_row(r: &rusqlite::Row) -> Result<Goal> {
    let status: String = r.get(2)?;
    Ok(Goal {
        id: r.get(0)?,
        text: r.get(1)?,
        status: status_from(&status),
        summary: r.get(3)?,
        reason: r.get(4)?,
        started_at: r.get(5)?,
        finished_at: r.get(6)?,
        tokens: r.get(7)?,
        files: files_from_text(r.get(8)?),
        checkpoint: r.get(9)?,
        stacked: r.get(10)?,
        as_prompt: r.get(11)?,
        outcome: r
            .get::<_, Option<String>>(12)?
            .and_then(|o| outcome_from(&o)),
    })
}

/// A step of a project made of legs from any of its sessions. Membership is
/// kept apart from the goals table, which is rewritten on every save.
#[derive(Debug, Clone, PartialEq)]
pub struct Milestone {
    pub id: i64,
    pub project_id: i64,
    pub name: String,
    /// The command that checks it; `None` uses the project's usual check.
    pub gate: Option<String>,
    pub state: MsState,
    pub fixes: u32,
    /// The last check's output, or why it could not run.
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MilestoneLeg {
    pub session_id: i64,
    pub goal: Goal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: i64,
    pub route_id: i64,
    pub name: String,
    /// Claude session UUID; `None` for a plain shell.
    pub claude_id: Option<String>,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects (
  id INTEGER PRIMARY KEY, name TEXT NOT NULL, position INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS routes (
  id INTEGER PRIMARY KEY,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  path TEXT NOT NULL, position INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (
  id INTEGER PRIMARY KEY,
  route_id INTEGER NOT NULL REFERENCES routes(id) ON DELETE CASCADE,
  name TEXT NOT NULL, claude_id TEXT,
  position INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS goals (
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  id INTEGER NOT NULL, position INTEGER NOT NULL, text TEXT NOT NULL,
  status TEXT NOT NULL, summary TEXT, reason TEXT,
  started_at INTEGER, finished_at INTEGER,
  tokens INTEGER, files TEXT, checkpoint INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (session_id, id));
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS todos (
  id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL,
  session_id INTEGER REFERENCES sessions(id) ON DELETE SET NULL,
  due TEXT, created_at INTEGER NOT NULL, done_at INTEGER);
CREATE TABLE IF NOT EXISTS milestones (
  id INTEGER PRIMARY KEY,
  project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name TEXT NOT NULL, position INTEGER NOT NULL,
  gate TEXT, state TEXT NOT NULL DEFAULT 'open',
  fixes INTEGER NOT NULL DEFAULT 0, note TEXT);
CREATE TABLE IF NOT EXISTS milestone_legs (
  session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  goal_id INTEGER NOT NULL,
  milestone_id INTEGER NOT NULL REFERENCES milestones(id) ON DELETE CASCADE,
  PRIMARY KEY (session_id, goal_id));
CREATE INDEX IF NOT EXISTS milestone_legs_by_milestone ON milestone_legs(milestone_id);
";

/// The format of the data (`PRAGMA user_version`). Raise it when a Relay that
/// does not know the change would misread or lose something: a new status, or a
/// new column of `goals`, whose rows are written anew on every save. It then
/// leaves the file alone instead.
const FORMAT: i64 = 2;

/// The setting holding the highest session id ever given. SQLite reuses the
/// id of a deleted last row, and the new session would inherit what is kept
/// under the old one's.
const LAST_SESSION_ID: &str = "last_session_id";
/// Settings kept per session, as `prefix` + session id.
const PER_SESSION: [&str; 4] = ["claude_options:", "leg_limit:", "font_size:", "inactive:"];

pub struct Store {
    conn: Connection,
    cache: RefCell<Cache>,
}

/// Rows the window reads again on every frame, as last read. Good until this
/// connection writes anything; only one Relay at a time has the file open.
#[derive(Default)]
struct Cache {
    /// `Connection::total_changes` when the rows were read.
    changes: u64,
    projects: HashMap<(), Vec<Project>>,
    routes: HashMap<i64, Vec<Route>>,
    sessions: HashMap<i64, Vec<Session>>,
    places: HashMap<i64, Option<(i64, String)>>,
    settings: HashMap<String, Option<String>>,
    milestones: HashMap<i64, Vec<Milestone>>,
    leg_milestones: HashMap<i64, HashMap<i64, i64>>,
}

fn status_str(s: GoalStatus) -> &'static str {
    match s {
        GoalStatus::Queued => "queued",
        GoalStatus::Doing => "doing",
        GoalStatus::Done => "done",
    }
}

fn outcome_str(o: Outcome) -> &'static str {
    match o {
        Outcome::Met => "met",
        Outcome::Red => "red",
        Outcome::RedPassed => "red_passed",
        Outcome::Sent => "sent",
        Outcome::ByHand => "by_hand",
    }
}

fn outcome_from(s: &str) -> Option<Outcome> {
    match s {
        "met" => Some(Outcome::Met),
        "red" => Some(Outcome::Red),
        "red_passed" => Some(Outcome::RedPassed),
        "sent" => Some(Outcome::Sent),
        "by_hand" => Some(Outcome::ByHand),
        _ => None,
    }
}

fn status_from(s: &str) -> GoalStatus {
    match s {
        "doing" => GoalStatus::Doing,
        "done" => GoalStatus::Done,
        _ => GoalStatus::Queued,
    }
}

/// Brings a database made by an older Relay up to the current schema.
/// Columns are only ever added, so older builds can still read it.
fn migrate(conn: &Connection) -> Result<()> {
    add_columns(
        conn,
        "goals",
        &[
            ("started_at", "INTEGER"),
            ("finished_at", "INTEGER"),
            ("tokens", "INTEGER"),
            ("files", "TEXT"),
            ("checkpoint", "INTEGER NOT NULL DEFAULT 0"),
            ("stacked", "INTEGER NOT NULL DEFAULT 0"),
            ("as_prompt", "INTEGER"),
            ("outcome", "TEXT"),
        ],
    )?;
    add_columns(
        conn,
        "sessions",
        &[("last_goal_id", "INTEGER NOT NULL DEFAULT 0")],
    )
}

/// How the legs finished before format 2 ended, read from the reason their
/// card kept. One without a reason stays unknown: it may have been checked.
/// A red one holds nothing: nobody knows whether the user went on.
const PAST_OUTCOMES: &str = "
UPDATE goals SET outcome = CASE
    WHEN reason GLOB 'Met, but `*` fails*' THEN 'red_passed'
    WHEN reason LIKE 'Sent alongside%' THEN 'sent'
    WHEN reason LIKE 'You marked it done%' THEN 'by_hand'
    ELSE 'met' END
  WHERE outcome IS NULL AND status = 'done' AND checkpoint = 0 AND reason IS NOT NULL;
";

fn add_columns(conn: &Connection, table: &str, columns: &[(&str, &str)]) -> Result<()> {
    let mut st = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let there: Vec<String> = st
        .query_map([table], |r| r.get(0))?
        .collect::<Result<_>>()?;
    for (col, ty) in columns {
        if !there.iter().any(|c| c == col) {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {ty}"))?;
        }
    }
    Ok(())
}

/// The legs hold what the user asked and what Claude answered: nobody else on
/// the machine reads them. SQLite gives its side files the mode of the
/// database, except to those already there.
fn close_to_others(path: &Path) {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let _ = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path);
    for side in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(side);
        let _ = std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600));
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        close_to_others(path);
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        let format: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if format > FORMAT {
            return Err(Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_SCHEMA),
                Some(format!(
                    "a newer Relay wrote this data (format {format}, this one knows {FORMAT}): update Relay"
                )),
            ));
        }
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;",
        )?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        if format < FORMAT {
            conn.execute_batch(PAST_OUTCOMES)?;
            conn.pragma_update(None, "user_version", FORMAT)?;
        }
        Ok(Self {
            conn,
            cache: RefCell::default(),
        })
    }

    /// The rows under `key` in the part of the cache `pick` names, read with
    /// `load` when a write came since. An error is not kept.
    fn cached<K, Q, V>(
        &self,
        pick: fn(&mut Cache) -> &mut HashMap<K, V>,
        key: &Q,
        load: impl FnOnce() -> Result<V>,
    ) -> Result<V>
    where
        K: Borrow<Q> + Eq + Hash,
        Q: ToOwned<Owned = K> + Eq + Hash + ?Sized,
        V: Clone,
    {
        let changes = self.conn.total_changes();
        {
            let mut cache = self.cache.borrow_mut();
            if cache.changes != changes {
                *cache = Cache {
                    changes,
                    ..Cache::default()
                };
            }
            if let Some(rows) = pick(&mut cache).get(key) {
                return Ok(rows.clone());
            }
        }
        let rows = load()?;
        pick(&mut self.cache.borrow_mut()).insert(key.to_owned(), rows.clone());
        Ok(rows)
    }

    fn next_pos(&self, table: &str, parent_col: Option<(&str, i64)>) -> Result<i64> {
        let (sql, p) = match parent_col {
            Some((col, id)) => (
                format!("SELECT COALESCE(MAX(position)+1,0) FROM {table} WHERE {col}=?1"),
                Some(id),
            ),
            None => (
                format!("SELECT COALESCE(MAX(position)+1,0) FROM {table}"),
                None,
            ),
        };
        match p {
            Some(id) => self.conn.query_row(&sql, [id], |r| r.get(0)),
            None => self.conn.query_row(&sql, [], |r| r.get(0)),
        }
    }

    pub fn add_project(&self, name: &str) -> Result<i64> {
        let pos = self.next_pos("projects", None)?;
        self.conn.execute(
            "INSERT INTO projects(name, position) VALUES (?1, ?2)",
            params![name, pos],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_project(&self, id: i64, name: &str) -> Result<()> {
        self.conn
            .execute("UPDATE projects SET name=?1 WHERE id=?2", params![name, id])?;
        Ok(())
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        self.cached(
            |c| &mut c.projects,
            &(),
            || {
                let mut st = self
                    .conn
                    .prepare_cached("SELECT id, name FROM projects ORDER BY position, id")?;
                st.query_map([], |r| {
                    Ok(Project {
                        id: r.get(0)?,
                        name: r.get(1)?,
                    })
                })?
                .collect()
            },
        )
    }

    /// Persists a new project order (ids in display order).
    pub fn reorder_projects(&mut self, ids: &[i64]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for (pos, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE projects SET position=?1 WHERE id=?2",
                params![pos as i64, id],
            )?;
        }
        tx.commit()
    }

    pub fn delete_project(&mut self, id: i64) -> Result<()> {
        self.delete_with_sessions("projects", id)
    }

    /// Deletes a row and the settings of the sessions that go with it.
    fn delete_with_sessions(&mut self, table: &str, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(&format!("DELETE FROM {table} WHERE id=?1"), [id])?;
        for prefix in PER_SESSION {
            tx.execute(
                "DELETE FROM settings WHERE substr(key, 1, length(?1)) = ?1
                 AND CAST(substr(key, length(?1) + 1) AS INTEGER) NOT IN (SELECT id FROM sessions)",
                [prefix],
            )?;
        }
        // Undo points: `rewind:<session>:<leg>`; the cast stops at the colon.
        tx.execute(
            "DELETE FROM settings WHERE key LIKE 'rewind:%'
             AND CAST(substr(key, 8) AS INTEGER) NOT IN (SELECT id FROM sessions)",
            [],
        )?;
        tx.commit()
    }

    pub fn add_route(&self, project_id: i64, path: &str) -> Result<i64> {
        let pos = self.next_pos("routes", Some(("project_id", project_id)))?;
        self.conn.execute(
            "INSERT INTO routes(project_id, path, position) VALUES (?1, ?2, ?3)",
            params![project_id, path, pos],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn routes(&self, project_id: i64) -> Result<Vec<Route>> {
        self.cached(
            |c| &mut c.routes,
            &project_id,
            || {
                let mut st = self.conn.prepare_cached(
            "SELECT id, project_id, path FROM routes WHERE project_id=?1 ORDER BY position, id",
        )?;
                st.query_map([project_id], |r| {
                    Ok(Route {
                        id: r.get(0)?,
                        project_id: r.get(1)?,
                        path: r.get(2)?,
                    })
                })?
                .collect()
            },
        )
    }

    pub fn route(&self, id: i64) -> Result<Route> {
        self.conn.query_row(
            "SELECT id, project_id, path FROM routes WHERE id=?1",
            [id],
            |r| {
                Ok(Route {
                    id: r.get(0)?,
                    project_id: r.get(1)?,
                    path: r.get(2)?,
                })
            },
        )
    }

    pub fn delete_route(&mut self, id: i64) -> Result<()> {
        self.delete_with_sessions("routes", id)
    }

    pub fn add_session(&self, route_id: i64, name: &str, claude_id: Option<&str>) -> Result<i64> {
        let pos = self.next_pos("sessions", Some(("route_id", route_id)))?;
        let tx = self.conn.unchecked_transaction()?;
        let id: i64 = tx.query_row(
            "SELECT 1 + MAX(
               (SELECT COALESCE(MAX(id), 0) FROM sessions),
               (SELECT COALESCE(MAX(CAST(value AS INTEGER)), 0) FROM settings WHERE key=?1))",
            [LAST_SESSION_ID],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO sessions(id, route_id, name, claude_id, position) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, route_id, name, claude_id, pos],
        )?;
        self.set_setting(LAST_SESSION_ID, &id.to_string())?;
        tx.commit()?;
        Ok(id)
    }

    pub fn sessions(&self, route_id: i64) -> Result<Vec<Session>> {
        self.cached(|c| &mut c.sessions, &route_id, || {
        let mut st = self.conn.prepare_cached(
            "SELECT id, route_id, name, claude_id FROM sessions WHERE route_id=?1 ORDER BY position, id",
        )?;
        st.query_map([route_id], |r| {
            Ok(Session {
                id: r.get(0)?,
                route_id: r.get(1)?,
                name: r.get(2)?,
                claude_id: r.get(3)?,
            })
        })?
        .collect()
        })
    }

    pub fn session(&self, id: i64) -> Result<Option<Session>> {
        self.conn
            .query_row(
                "SELECT id, route_id, name, claude_id FROM sessions WHERE id=?1",
                [id],
                |r| {
                    Ok(Session {
                        id: r.get(0)?,
                        route_id: r.get(1)?,
                        name: r.get(2)?,
                        claude_id: r.get(3)?,
                    })
                },
            )
            .optional()
    }

    /// Points the session at another Claude conversation, e.g. one picked to resume.
    pub fn set_claude_id(&self, id: i64, claude_id: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE sessions SET claude_id=?2 WHERE id=?1",
                params![id, claude_id],
            )
            .map(drop)
    }

    pub fn delete_session(&mut self, id: i64) -> Result<()> {
        // The id may be the highest one given by a Relay that did not record it.
        let last = self.setting(LAST_SESSION_ID)?;
        if last.and_then(|v| v.parse().ok()).unwrap_or(0) < id {
            self.set_setting(LAST_SESSION_ID, &id.to_string())?;
        }
        self.delete_with_sessions("sessions", id)
    }

    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM settings WHERE key=?1", [key])
            .map(drop)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.cached(
            |c| &mut c.settings,
            key,
            || {
                self.conn
                    .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
                        r.get(0)
                    })
                    .optional()
            },
        )
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key, value],
            )
            .map(drop)
    }

    /// The list to do: dated ones first, by day, then in the order added.
    pub fn open_todos(&self) -> Result<Vec<Todo>> {
        self.todos("WHERE done_at IS NULL ORDER BY due IS NULL, due, id", 500)
    }

    /// What was done, the latest first.
    pub fn done_todos(&self, limit: i64) -> Result<Vec<Todo>> {
        let done = "WHERE done_at IS NOT NULL ORDER BY done_at DESC, id DESC";
        self.todos(done, limit)
    }

    fn todos(&self, which: &str, limit: i64) -> Result<Vec<Todo>> {
        let sql = format!("SELECT {TODO_COLS} FROM todos {which} LIMIT ?1");
        let mut q = self.conn.prepare_cached(&sql)?;
        q.query_map([limit], todo_from_row)?.collect()
    }

    pub fn todo(&self, id: i64) -> Result<Option<Todo>> {
        let sql = format!("SELECT {TODO_COLS} FROM todos WHERE id=?1");
        self.conn.query_row(&sql, [id], todo_from_row).optional()
    }

    /// Adds an item as given, but for its id, and returns the id.
    pub fn add_todo(&self, t: &Todo) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO todos(text, session_id, due, created_at, done_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![t.text, t.session_id, t.due, t.created_at, t.done_at],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn save_todo(&self, t: &Todo) -> Result<()> {
        self.conn
            .execute(
                "UPDATE todos SET text=?2, session_id=?3, due=?4, done_at=?5 WHERE id=?1",
                params![t.id, t.text, t.session_id, t.due, t.done_at],
            )
            .map(drop)
    }

    pub fn delete_todo(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM todos WHERE id=?1", [id])
            .map(drop)
    }

    pub fn add_milestone(&self, project_id: i64, name: &str) -> Result<i64> {
        let pos = self.next_pos("milestones", Some(("project_id", project_id)))?;
        self.conn.execute(
            "INSERT INTO milestones(project_id, name, position) VALUES (?1, ?2, ?3)",
            params![project_id, name, pos],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    fn milestone_from_row(r: &rusqlite::Row) -> Result<Milestone> {
        let state: String = r.get(4)?;
        Ok(Milestone {
            id: r.get(0)?,
            project_id: r.get(1)?,
            name: r.get(2)?,
            gate: r.get(3)?,
            state: MsState::parse(&state),
            fixes: r.get(5)?,
            note: r.get(6)?,
        })
    }

    /// A check cut short by quitting Relay never answers; its milestone goes
    /// back to open so it can be checked again. Call once at startup.
    pub fn reset_interrupted_checks(&self) -> Result<usize> {
        self.conn.execute(
            "UPDATE milestones SET state='open', note='Relay closed during the check' WHERE state='checking'",
            [],
        )
    }

    pub fn milestones(&self, project_id: i64) -> Result<Vec<Milestone>> {
        self.cached(
            |c| &mut c.milestones,
            &project_id,
            || {
                let mut st = self.conn.prepare_cached(
                    "SELECT id, project_id, name, gate, state, fixes, note FROM milestones
             WHERE project_id=?1 ORDER BY position, id",
                )?;
                st.query_map([project_id], Self::milestone_from_row)?
                    .collect()
            },
        )
    }

    pub fn milestone(&self, id: i64) -> Result<Option<Milestone>> {
        self.conn
            .query_row(
                "SELECT id, project_id, name, gate, state, fixes, note FROM milestones WHERE id=?1",
                [id],
                Self::milestone_from_row,
            )
            .optional()
    }

    pub fn delete_milestone(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM milestones WHERE id=?1", [id])
            .map(drop)
    }

    pub fn set_milestone_gate(&self, id: i64, gate: Option<&str>) -> Result<()> {
        self.conn
            .execute(
                "UPDATE milestones SET gate=?2 WHERE id=?1",
                params![id, gate],
            )
            .map(drop)
    }

    pub fn set_milestone_state(
        &self,
        id: i64,
        state: MsState,
        fixes: u32,
        note: Option<&str>,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE milestones SET state=?2, fixes=?3, note=?4 WHERE id=?1",
                params![id, state.as_str(), fixes, note],
            )
            .map(drop)
    }

    /// Puts a leg in a milestone, or takes it out with `None`.
    pub fn assign_leg(&self, session_id: i64, goal_id: i64, milestone: Option<i64>) -> Result<()> {
        match milestone {
            Some(m) => self.conn.execute(
                "INSERT INTO milestone_legs(session_id, goal_id, milestone_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT(session_id, goal_id) DO UPDATE SET milestone_id=excluded.milestone_id",
                params![session_id, goal_id, m],
            ),
            None => self.conn.execute(
                "DELETE FROM milestone_legs WHERE session_id=?1 AND goal_id=?2",
                params![session_id, goal_id],
            ),
        }
        .map(drop)
    }

    /// The milestone a leg belongs to.
    pub fn leg_milestone(&self, session_id: i64, goal_id: i64) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT milestone_id FROM milestone_legs WHERE session_id=?1 AND goal_id=?2",
                params![session_id, goal_id],
                |r| r.get(0),
            )
            .optional()
    }

    /// goal id -> milestone id for one session's legs.
    pub fn session_leg_milestones(
        &self,
        session_id: i64,
    ) -> Result<std::collections::HashMap<i64, i64>> {
        self.cached(
            |c| &mut c.leg_milestones,
            &session_id,
            || {
                let mut st = self.conn.prepare_cached(
                    "SELECT goal_id, milestone_id FROM milestone_legs WHERE session_id=?1",
                )?;
                st.query_map([session_id], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect()
            },
        )
    }

    /// The project a session belongs to, and the folder it runs in.
    pub fn session_place(&self, session_id: i64) -> Result<Option<(i64, String)>> {
        self.cached(
            |c| &mut c.places,
            &session_id,
            || {
                self.conn
            .query_row(
                "SELECT r.project_id, r.path FROM sessions s JOIN routes r ON r.id = s.route_id
                 WHERE s.id=?1",
                [session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            },
        )
    }

    /// A milestone's legs that are still on a board; deleted legs drop out.
    pub fn milestone_legs(&self, milestone_id: i64) -> Result<Vec<MilestoneLeg>> {
        let sql = format!(
            "SELECT {GOAL_COLS}, g.session_id FROM milestone_legs m
             JOIN goals g ON g.session_id = m.session_id AND g.id = m.goal_id
             WHERE m.milestone_id=?1 ORDER BY g.session_id, g.position, g.id"
        );
        let mut st = self.conn.prepare_cached(&sql)?;
        st.query_map([milestone_id], |r| {
            Ok(MilestoneLeg {
                goal: goal_from_row(r)?,
                session_id: r.get(13)?,
            })
        })?
        .collect()
    }

    /// Replaces the stored board of a session with `goals` (in display order).
    pub fn save_goals(&mut self, session_id: i64, goals: &[Goal]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM goals WHERE session_id=?1", [session_id])?;
        let mut insert = tx.prepare_cached(
                "INSERT INTO goals(session_id, id, position, text, status, summary, reason,
                                   started_at, finished_at, tokens, files, checkpoint, stacked, as_prompt, outcome)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        )?;
        for (pos, g) in goals.iter().enumerate() {
            insert.execute(params![
                session_id,
                g.id,
                pos as i64,
                g.text,
                status_str(g.status),
                g.summary,
                g.reason,
                g.started_at,
                g.finished_at,
                g.tokens,
                files_to_text(&g.files),
                g.checkpoint,
                g.stacked,
                g.as_prompt,
                g.outcome.map(outcome_str)
            ])?;
        }
        drop(insert);
        let last = goals.iter().map(|g| g.id).max().unwrap_or(0);
        tx.execute(
            "UPDATE sessions SET last_goal_id=?2 WHERE id=?1 AND last_goal_id < ?2",
            [session_id, last],
        )?;
        tx.commit()
    }

    /// The highest leg id a session ever had, deleted legs included.
    pub fn last_goal_id(&self, session_id: i64) -> Result<i64> {
        self.conn.query_row(
            "SELECT MAX(
               COALESCE((SELECT last_goal_id FROM sessions WHERE id=?1), 0),
               COALESCE((SELECT MAX(goal_id) FROM milestone_legs WHERE session_id=?1), 0),
               COALESCE((SELECT MAX(id) FROM goals WHERE session_id=?1), 0))",
            [session_id],
            |r| r.get(0),
        )
    }

    pub fn goals(&self, session_id: i64) -> Result<Vec<Goal>> {
        let sql = format!(
            "SELECT {GOAL_COLS} FROM goals g WHERE g.session_id=?1 ORDER BY g.position, g.id"
        );
        let mut st = self.conn.prepare_cached(&sql)?;
        st.query_map([session_id], goal_from_row)?.collect()
    }

    /// Legs of every project whose text or summary contains `query` (case
    /// ignored), newest first.
    pub fn search_goals(&self, query: &str, limit: usize) -> Result<Vec<Found>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        // SQLite's LIKE only folds ASCII case, so "Á" would not find "á".
        let q = q.to_lowercase();
        let sql = format!(
            "SELECT {GOAL_COLS}, s.id, s.name, p.name FROM goals g
             JOIN sessions s ON s.id = g.session_id
             JOIN routes r ON r.id = s.route_id
             JOIN projects p ON p.id = r.project_id
             WHERE g.checkpoint = 0
             ORDER BY COALESCE(g.finished_at, g.started_at, 0) DESC"
        );
        let mut st = self.conn.prepare_cached(&sql)?;
        let all = st.query_map([], |r| {
            Ok(Found {
                goal: goal_from_row(r)?,
                session_id: r.get(13)?,
                session: r.get(14)?,
                project: r.get(15)?,
            })
        })?;
        let has = |t: &str| t.to_lowercase().contains(&q);
        all.filter(|f| {
            f.as_ref().map_or(true, |f| {
                has(&f.goal.text) || f.goal.summary.as_deref().is_some_and(has)
            })
        })
        .take(limit)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todos_go_by_day_and_outlive_their_session() -> Result<()> {
        let mut s = Store::in_memory()?;
        let p = s.add_project("p")?;
        let r = s.add_route(p, "/x")?;
        let sid = s.add_session(r, "s", None)?;
        let item = |text: &str, due: Option<&str>| Todo {
            id: 0,
            text: text.into(),
            session_id: Some(sid),
            due: due.map(str::to_string),
            created_at: 1,
            done_at: None,
        };
        let some_day = s.add_todo(&item("some day", None))?;
        s.add_todo(&item("later", Some("2026-02-01")))?;
        let soon = s.add_todo(&item("soon", Some("2026-01-31")))?;
        let texts = |l: Vec<Todo>| l.into_iter().map(|t| t.text).collect::<Vec<_>>();
        assert_eq!(texts(s.open_todos()?), ["soon", "later", "some day"]);
        for (id, at) in [(soon, 10), (some_day, 20)] {
            let mut t = s.todo(id)?.unwrap();
            t.done_at = Some(at);
            s.save_todo(&t)?;
        }
        assert_eq!(texts(s.open_todos()?), ["later"]);
        assert_eq!(texts(s.done_todos(9)?), ["some day", "soon"]);
        s.delete_session(sid)?;
        assert_eq!(s.todo(soon)?.unwrap().session_id, None);
        s.delete_todo(soon)?;
        assert_eq!(texts(s.done_todos(9)?), ["some day"]);
        Ok(())
    }

    #[test]
    fn milestone_legs_survive_board_saves_and_drop_deleted_legs() -> Result<()> {
        let mut s = Store::in_memory()?;
        let p = s.add_project("p")?;
        let r = s.add_route(p, "/x")?;
        let sid = s.add_session(r, "s", None)?;
        let leg = |id, text: &str| Goal {
            id,
            text: text.into(),
            ..Default::default()
        };
        s.save_goals(sid, &[leg(1, "a"), leg(2, "b")])?;
        let m = s.add_milestone(p, "Core")?;
        s.assign_leg(sid, 1, Some(m))?;
        s.assign_leg(sid, 2, Some(m))?;
        s.save_goals(sid, &[leg(1, "a"), leg(2, "b")])?;
        assert_eq!(s.milestone_legs(m)?.len(), 2);
        s.save_goals(sid, &[leg(2, "b")])?;
        let legs = s.milestone_legs(m)?;
        assert_eq!((legs.len(), legs[0].goal.text.as_str()), (1, "b"));
        s.set_milestone_state(m, MsState::Fixing, 1, Some("boom"))?;
        let ms = s.milestone(m)?.unwrap();
        assert_eq!(
            (ms.state, ms.fixes, ms.note.as_deref()),
            (MsState::Fixing, 1, Some("boom"))
        );
        s.set_milestone_state(m, MsState::Checking, 1, None)?;
        assert_eq!(s.reset_interrupted_checks()?, 1);
        assert_eq!(s.milestone(m)?.unwrap().state, MsState::Open);
        s.delete_project(p)?;
        assert!(s.milestone(m)?.is_none());
        Ok(())
    }

    #[test]
    fn old_goal_tables_gain_the_time_columns() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE goals (session_id INTEGER NOT NULL, id INTEGER NOT NULL,
             position INTEGER NOT NULL, text TEXT NOT NULL, status TEXT NOT NULL,
             summary TEXT, reason TEXT, PRIMARY KEY (session_id, id));
             INSERT INTO goals VALUES (1, 1, 0, 'old', 'done', NULL, NULL);",
        )?;
        let s = Store::init(conn)?;
        let g = &s.goals(1)?[0];
        assert_eq!((g.text.as_str(), g.started_at), ("old", None));
        // Running it twice must not fail on columns that now exist.
        migrate(&s.conn)?;
        Ok(())
    }

    #[test]
    fn only_the_user_reads_the_file() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("relay-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("relay.db");
        // As an older Relay left it.
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let s = Store::open(&path)?;
        s.add_project("p")?;
        for f in std::fs::read_dir(&dir).unwrap().flatten() {
            let mode = f.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{:?}", f.file_name());
        }
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn a_newer_format_is_left_alone() -> Result<()> {
        let path = std::env::temp_dir().join(format!("relay-format-{}.db", std::process::id()));
        let s = Store::open(&path)?;
        s.add_project("p")?;
        s.conn.pragma_update(None, "user_version", FORMAT + 1)?;
        drop(s);
        let before = std::fs::read(&path).unwrap();
        let refused = Store::open(&path).err().unwrap().to_string();
        assert!(refused.contains("update Relay"), "{refused}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[test]
    fn legs_finished_before_format_2_say_how_they_ended() -> Result<()> {
        let path = std::env::temp_dir().join(format!("relay-outcomes-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut s = Store::open(&path)?;
        let (_, sid) = session(&s)?;
        let done = |id, reason: Option<&str>| Goal {
            id,
            text: format!("leg {id}"),
            status: GoalStatus::Done,
            reason: reason.map(str::to_string),
            ..Goal::default()
        };
        let waiting = Goal {
            id: 6,
            reason: Some("Set aside".into()),
            ..Goal::default()
        };
        let old = [
            done(1, Some("the tests pass")),
            done(2, Some("Met, but `x` fails. the tests pass")),
            done(3, Some("Sent alongside the running leg")),
            done(4, Some("You marked it done")),
            done(5, None),
            done(7, Some("Met, but the docs stay as they were")),
            waiting,
        ];
        s.save_goals(sid, &old)?;
        // As the last Relay with format 1 left it.
        s.conn
            .execute_batch("ALTER TABLE goals DROP COLUMN outcome; PRAGMA user_version = 1;")?;
        drop(s);
        let ends = |s: &Store| -> Result<Vec<_>> {
            Ok(s.goals(sid)?.into_iter().map(|g| g.outcome).collect())
        };
        let known = [
            Outcome::Met,
            Outcome::RedPassed,
            Outcome::Sent,
            Outcome::ByHand,
        ]
        .map(Some);
        let expected = [&known[..], &[None, Some(Outcome::Met), None]].concat();
        assert_eq!(ends(&Store::open(&path)?)?, expected);
        assert_eq!(ends(&Store::open(&path)?)?, expected, "and only once");
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    #[test]
    fn tree_roundtrip_and_cascade() -> Result<()> {
        let mut s = Store::in_memory()?;
        let a = s.add_project("a")?;
        let b = s.add_project("b")?;
        s.reorder_projects(&[b, a])?;
        let names: Vec<_> = s.projects()?.into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["b", "a"]);

        let r = s.add_route(a, "/tmp/x")?;
        let sid = s.add_session(r, "main", Some("uuid-1"))?;
        assert_eq!(s.sessions(r)?[0].claude_id.as_deref(), Some("uuid-1"));

        let g = Goal {
            id: 1,
            text: "t".into(),
            status: GoalStatus::Done,
            summary: Some("s".into()),
            reason: None,
            ..Goal::default()
        };
        s.save_goals(sid, std::slice::from_ref(&g))?;
        assert_eq!(s.goals(sid)?, vec![g.clone()]);

        let mut h = g.clone();
        h.id = 2;
        h.text = "Fix 100% of the login bug".into();
        h.tokens = Some(42);
        h.files = vec!["/a.rs".into(), "/b.rs".into()];
        h.stacked = true;
        h.as_prompt = Some(true);
        h.outcome = Some(Outcome::Red);
        s.save_goals(sid, &[g.clone(), h.clone()])?;
        assert_eq!(s.goals(sid)?[1], h);
        let found = s.search_goals("LOGIN", 10)?;
        assert_eq!((found.len(), found[0].project.as_str()), (1, "a"));
        assert_eq!(s.search_goals("100%", 10)?.len(), 1);
        assert!(s.search_goals("_", 10)?.is_empty());
        s.save_goals(sid, std::slice::from_ref(&g))?;

        s.set_setting("k", "1")?;
        s.set_setting("k", "2")?;
        assert_eq!(s.setting("k")?.as_deref(), Some("2"));
        assert_eq!(s.setting("missing")?, None);

        s.delete_project(a)?;
        assert!(s.session(sid)?.is_none());
        assert!(s.goals(sid)?.is_empty());
        Ok(())
    }

    fn session(s: &Store) -> Result<(i64, i64)> {
        let p = s.add_project("p")?;
        let r = s.add_route(p, "/x")?;
        Ok((r, s.add_session(r, "a", None)?))
    }

    #[test]
    fn a_new_session_never_inherits_from_a_deleted_one() -> Result<()> {
        let mut s = Store::in_memory()?;
        let (r, a) = session(&s)?;
        let kept = s.add_session(r, "kept", None)?;
        for id in [a, kept] {
            s.set_setting(&format!("claude_options:{id}"), "{}")?;
            s.set_setting(&format!("rewind:{id}:1"), "abc")?;
            s.set_setting(&format!("inactive:{id}"), "1")?;
        }
        let b = s.add_session(r, "b", None)?;
        s.delete_session(b)?;
        s.delete_session(a)?;
        assert!(s.add_session(r, "c", None)? > b, "id given twice");
        assert_eq!(s.setting(&format!("claude_options:{a}"))?, None);
        assert_eq!(s.setting(&format!("rewind:{a}:1"))?, None);
        assert_eq!(s.setting(&format!("inactive:{a}"))?, None);
        assert!(s.setting(&format!("claude_options:{kept}"))?.is_some());
        assert!(s.setting(&format!("rewind:{kept}:1"))?.is_some());
        s.delete_project(1)?;
        assert_eq!(s.setting(&format!("rewind:{kept}:1"))?, None);
        Ok(())
    }

    #[test]
    fn the_highest_leg_id_outlives_the_leg() -> Result<()> {
        let mut s = Store::in_memory()?;
        let (_, sid) = session(&s)?;
        let leg = |id| Goal {
            id,
            text: "t".into(),
            ..Goal::default()
        };
        s.save_goals(sid, &[leg(1), leg(5)])?;
        s.save_goals(sid, &[leg(1)])?;
        assert_eq!(s.last_goal_id(sid)?, 5);
        Ok(())
    }

    #[test]
    fn search_ignores_case_in_any_alphabet() -> Result<()> {
        let mut s = Store::in_memory()?;
        let (_, sid) = session(&s)?;
        let g = Goal {
            id: 1,
            text: "Revisar MIGRACIÓN".into(),
            ..Goal::default()
        };
        s.save_goals(sid, &[g])?;
        assert_eq!(s.search_goals("migración", 5)?.len(), 1);
        Ok(())
    }

    #[test]
    fn what_was_read_before_a_write_is_read_again() {
        let mut store = Store::in_memory().unwrap();
        assert!(store.projects().unwrap().is_empty());
        let p = store.add_project("p").unwrap();
        assert_eq!(store.projects().unwrap().len(), 1);
        store.rename_project(p, "q").unwrap();
        assert_eq!(store.projects().unwrap()[0].name, "q");
        assert!(store.routes(p).unwrap().is_empty());
        let r = store.add_route(p, "/tmp").unwrap();
        assert_eq!(store.routes(p).unwrap().len(), 1);
        let s = store.add_session(r, "s", None).unwrap();
        assert_eq!(store.sessions(r).unwrap()[0].claude_id, None);
        store.set_claude_id(s, "u").unwrap();
        assert_eq!(
            store.sessions(r).unwrap()[0].claude_id.as_deref(),
            Some("u")
        );
        assert_eq!(store.setting("k").unwrap(), None);
        store.set_setting("k", "v").unwrap();
        assert_eq!(store.setting("k").unwrap().as_deref(), Some("v"));
        store.delete_setting("k").unwrap();
        assert_eq!(store.setting("k").unwrap(), None);
        let m = store.add_milestone(p, "m").unwrap();
        assert!(store.session_leg_milestones(s).unwrap().is_empty());
        store.assign_leg(s, 1, Some(m)).unwrap();
        assert_eq!(store.session_leg_milestones(s).unwrap()[&1], m);
        assert_eq!(store.milestones(p).unwrap().len(), 1);
        assert!(store.session_place(s).unwrap().is_some());
        // Gone by the cascade of another table's delete.
        store.delete_project(p).unwrap();
        assert!(store.session_place(s).unwrap().is_none());
        assert!(store.sessions(r).unwrap().is_empty());
        assert!(store.milestones(p).unwrap().is_empty());
        assert!(store.session_leg_milestones(s).unwrap().is_empty());
    }
}
