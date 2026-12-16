//! SQLite persistence: projects > routes (paths) > sessions > goals.

use relay_core::engine::{Goal, GoalStatus};
pub use relay_core::milestones::State as MsState;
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

const GOAL_COLS: &str = "g.id, g.text, g.status, g.summary, g.reason, g.started_at, g.finished_at, g.tokens, g.files, g.checkpoint, g.stacked, g.as_prompt";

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
        ("stacked", "INTEGER NOT NULL DEFAULT 0"),
        ("as_prompt", "INTEGER"),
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

    pub fn rename_project(&self, id: i64, name: &str) -> Result<()> {
        self.conn
            .execute("UPDATE projects SET name=?1 WHERE id=?2", params![name, id])?;
        Ok(())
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
        let mut st = self.conn.prepare(
            "SELECT id, project_id, name, gate, state, fixes, note FROM milestones
             WHERE project_id=?1 ORDER BY position",
        )?;
        st.query_map([project_id], Self::milestone_from_row)?
            .collect()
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
        let mut st = self
            .conn
            .prepare("SELECT goal_id, milestone_id FROM milestone_legs WHERE session_id=?1")?;
        st.query_map([session_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    /// The project a session belongs to, and the folder it runs in.
    pub fn session_place(&self, session_id: i64) -> Result<Option<(i64, String)>> {
        self.conn
            .query_row(
                "SELECT r.project_id, r.path FROM sessions s JOIN routes r ON r.id = s.route_id
                 WHERE s.id=?1",
                [session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }

    /// A milestone's legs that are still on a board; deleted legs drop out.
    pub fn milestone_legs(&self, milestone_id: i64) -> Result<Vec<MilestoneLeg>> {
        let sql = format!(
            "SELECT {GOAL_COLS}, g.session_id FROM milestone_legs m
             JOIN goals g ON g.session_id = m.session_id AND g.id = m.goal_id
             WHERE m.milestone_id=?1 ORDER BY g.session_id, g.position"
        );
        let mut st = self.conn.prepare(&sql)?;
        st.query_map([milestone_id], |r| {
            Ok(MilestoneLeg {
                goal: goal_from_row(r)?,
                session_id: r.get(12)?,
            })
        })?
        .collect()
    }

    /// Replaces the stored board of a session with `goals` (in display order).
    pub fn save_goals(&mut self, session_id: i64, goals: &[Goal]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM goals WHERE session_id=?1", [session_id])?;
        for (pos, g) in goals.iter().enumerate() {
            tx.execute(
                "INSERT INTO goals(session_id, id, position, text, status, summary, reason,
                                   started_at, finished_at, tokens, files, checkpoint, stacked, as_prompt)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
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
                    g.checkpoint,
                    g.stacked,
                    g.as_prompt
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
                session_id: r.get(12)?,
                session: r.get(13)?,
                project: r.get(14)?,
            })
        })?
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
