//! SQLite persistence: projects > routes (paths) > sessions > goals.

use relay_core::engine::{Goal, GoalStatus};
use rusqlite::{Connection, OptionalExtension, params};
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

const GOAL_COLS: &str = "g.id, g.text, g.status, g.summary, g.reason, g.started_at, g.finished_at, g.tokens, g.files, g.checkpoint";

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
    })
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
";

pub struct Store {
    conn: Connection,
}

fn status_str(s: GoalStatus) -> &'static str {
    match s {
        GoalStatus::Queued => "queued",
        GoalStatus::Doing => "doing",
        GoalStatus::Done => "done",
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
    let mut st = conn.prepare("SELECT name FROM pragma_table_info('goals')")?;
    let cols: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<Result<_>>()?;
    let added = [
        ("started_at", "INTEGER"),
        ("finished_at", "INTEGER"),
        ("tokens", "INTEGER"),
        ("files", "TEXT"),
        ("checkpoint", "INTEGER NOT NULL DEFAULT 0"),
    ];
    for (col, ty) in added {
        if !cols.iter().any(|c| c == col) {
            conn.execute_batch(&format!("ALTER TABLE goals ADD COLUMN {col} {ty}"))?;
        }
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self { conn })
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

    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut st = self
            .conn
            .prepare("SELECT id, name FROM projects ORDER BY position")?;
        st.query_map([], |r| {
            Ok(Project {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?
        .collect()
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

    pub fn delete_project(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM projects WHERE id=?1", [id])
            .map(drop)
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
        let mut st = self.conn.prepare(
            "SELECT id, project_id, path FROM routes WHERE project_id=?1 ORDER BY position",
        )?;
        st.query_map([project_id], |r| {
            Ok(Route {
                id: r.get(0)?,
                project_id: r.get(1)?,
                path: r.get(2)?,
            })
        })?
        .collect()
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

    pub fn delete_route(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM routes WHERE id=?1", [id])
            .map(drop)
    }

    pub fn add_session(&self, route_id: i64, name: &str, claude_id: Option<&str>) -> Result<i64> {
        let pos = self.next_pos("sessions", Some(("route_id", route_id)))?;
        self.conn.execute(
            "INSERT INTO sessions(route_id, name, claude_id, position) VALUES (?1, ?2, ?3, ?4)",
            params![route_id, name, claude_id, pos],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn sessions(&self, route_id: i64) -> Result<Vec<Session>> {
        let mut st = self.conn.prepare(
            "SELECT id, route_id, name, claude_id FROM sessions WHERE route_id=?1 ORDER BY position",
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

    pub fn delete_session(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM sessions WHERE id=?1", [id])
            .map(drop)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()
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

    /// Replaces the stored board of a session with `goals` (in display order).
    pub fn save_goals(&mut self, session_id: i64, goals: &[Goal]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM goals WHERE session_id=?1", [session_id])?;
        for (pos, g) in goals.iter().enumerate() {
            tx.execute(
                "INSERT INTO goals(session_id, id, position, text, status, summary, reason,
                                   started_at, finished_at, tokens, files, checkpoint)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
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
                    g.checkpoint
                ],
            )?;
        }
        tx.commit()
    }

    pub fn goals(&self, session_id: i64) -> Result<Vec<Goal>> {
        let sql =
            format!("SELECT {GOAL_COLS} FROM goals g WHERE g.session_id=?1 ORDER BY g.position");
        let mut st = self.conn.prepare(&sql)?;
        st.query_map([session_id], goal_from_row)?.collect()
    }

    /// Legs of every project whose text or summary contains `query` (case
    /// ignored), newest first.
    pub fn search_goals(&self, query: &str, limit: usize) -> Result<Vec<Found>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let escaped = q
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let like = format!("%{escaped}%");
        let sql = format!(
            "SELECT {GOAL_COLS}, s.id, s.name, p.name FROM goals g
             JOIN sessions s ON s.id = g.session_id
             JOIN routes r ON r.id = s.route_id
             JOIN projects p ON p.id = r.project_id
             WHERE (g.text LIKE ?1 ESCAPE '\\' OR g.summary LIKE ?1 ESCAPE '\\')
               AND g.checkpoint = 0
             ORDER BY COALESCE(g.finished_at, g.started_at, 0) DESC
             LIMIT ?2"
        );
        let mut st = self.conn.prepare(&sql)?;
        st.query_map(params![like, limit as i64], |r| {
            Ok(Found {
                goal: goal_from_row(r)?,
                session_id: r.get(10)?,
                session: r.get(11)?,
                project: r.get(12)?,
            })
        })?
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
