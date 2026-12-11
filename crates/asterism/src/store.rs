use std::path::Path;

use asterism_proto::types::{
    DiffSide, IssueRef, NotificationEntry, Project, Session, SessionKind, SessionStatus, Task,
    Workspace, NOTIFICATION_KIND_WAITING,
};
use rusqlite::types::Type;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::de::DeserializeOwned;
use serde::Serialize;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS projects (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS tasks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER NOT NULL,
    title TEXT NOT NULL,
    slug TEXT NOT NULL DEFAULT '',
    branch TEXT NOT NULL DEFAULT '',
    base_branch TEXT NOT NULL,
    worktree_path TEXT NOT NULL DEFAULT '',
    prompt TEXT,
    archived INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    agent_ref TEXT,
    last_text TEXT
);
";

/// Each entry upgrades the schema by one version; `PRAGMA user_version` records how many ran.
const MIGRATIONS: &[&str] = &[
    SCHEMA,
    "ALTER TABLE projects ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE tasks ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE tasks ADD COLUMN last_activity_at INTEGER NOT NULL DEFAULT 0;
     UPDATE projects SET created_at = unixepoch();
     UPDATE tasks SET created_at = unixepoch(), last_activity_at = unixepoch();",
    "ALTER TABLE tasks ADD COLUMN issue_source TEXT;
     ALTER TABLE tasks ADD COLUMN issue_key TEXT;
     ALTER TABLE tasks ADD COLUMN issue_url TEXT;",
    "ALTER TABLE projects ADD COLUMN default_base TEXT;",
    "CREATE TABLE review_comments (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        task_id INTEGER NOT NULL,
        thread_id TEXT NOT NULL,
        path TEXT NOT NULL,
        line INTEGER NOT NULL,
        side TEXT NOT NULL,
        line_text TEXT NOT NULL,
        body TEXT NOT NULL,
        resolved INTEGER NOT NULL DEFAULT 0,
        published INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL
     );
     CREATE INDEX review_comments_task ON review_comments(task_id);
     CREATE TABLE review_viewed (
        task_id INTEGER NOT NULL,
        path TEXT NOT NULL,
        content_hash TEXT NOT NULL,
        PRIMARY KEY (task_id, path)
     );",
    "CREATE TABLE remote_devices (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL,
        token_hash TEXT NOT NULL UNIQUE,
        created_at INTEGER NOT NULL,
        last_seen_at INTEGER
     );",
    "CREATE TABLE notifications (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        kind TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        task_id INTEGER,
        session_id INTEGER,
        task_title TEXT,
        project_name TEXT,
        resolved_at INTEGER,
        read_at INTEGER
     );
     CREATE INDEX notifications_session ON notifications(session_id);
     CREATE INDEX notifications_task ON notifications(task_id);",
    "CREATE TABLE workspaces (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL,
        label TEXT NOT NULL,
        position INTEGER NOT NULL,
        repos TEXT NOT NULL DEFAULT '',
        worktrees TEXT NOT NULL DEFAULT ''
     );
     INSERT INTO workspaces (name, label, position) VALUES ('Default', 'D', 0);
     ALTER TABLE projects ADD COLUMN workspace_id INTEGER NOT NULL DEFAULT 0;
     UPDATE projects SET workspace_id = (SELECT id FROM workspaces LIMIT 1);",
    "ALTER TABLE workspaces ADD COLUMN color TEXT NOT NULL DEFAULT '';",
    "ALTER TABLE tasks ADD COLUMN archived_at INTEGER;
     UPDATE tasks SET archived_at = unixepoch() WHERE archived = 1;",
    "CREATE TABLE machines (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL UNIQUE,
        destination TEXT NOT NULL,
        created_at INTEGER NOT NULL DEFAULT 0
     );",
    "ALTER TABLE tasks ADD COLUMN machine_id INTEGER;
     ALTER TABLE tasks ADD COLUMN remote_id INTEGER;
     ALTER TABLE sessions ADD COLUMN remote_id INTEGER;",
    "CREATE TABLE machines_new (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL UNIQUE,
        destination TEXT NOT NULL,
        created_at INTEGER NOT NULL DEFAULT 0
     );
     INSERT INTO machines_new SELECT id, name, destination, created_at FROM machines;
     DROP TABLE machines;
     ALTER TABLE machines_new RENAME TO machines;",
    "ALTER TABLE projects ADD COLUMN default_machine_id INTEGER;",
    "ALTER TABLE machines ADD COLUMN provider TEXT;
     ALTER TABLE machines ADD COLUMN provider_ref TEXT;
     ALTER TABLE machines ADD COLUMN owned INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE machines ADD COLUMN delete_with_tasks INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE machines ADD COLUMN hibernated INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE pending_vms (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        provider TEXT NOT NULL,
        name TEXT NOT NULL,
        created_at INTEGER NOT NULL
     );",
    "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    "ALTER TABLE projects ADD COLUMN origin_url TEXT;",
    // Machine tasks live on the machine's own server now; their hub mirrors go, the columns stay unused.
    "DELETE FROM notifications WHERE task_id IN (SELECT id FROM tasks WHERE machine_id IS NOT NULL);
     DELETE FROM review_comments WHERE task_id IN (SELECT id FROM tasks WHERE machine_id IS NOT NULL);
     DELETE FROM review_viewed WHERE task_id IN (SELECT id FROM tasks WHERE machine_id IS NOT NULL);
     DELETE FROM sessions WHERE task_id IN (SELECT id FROM tasks WHERE machine_id IS NOT NULL);
     DELETE FROM tasks WHERE machine_id IS NOT NULL;
     UPDATE projects SET default_machine_id = NULL;",
    "ALTER TABLE machines ADD COLUMN home TEXT NOT NULL DEFAULT '.asterism-machine';",
    // Devices this server paired with a managed server, so removing the machine can revoke them.
    "CREATE TABLE machine_devices (
        machine_id INTEGER NOT NULL,
        device_id INTEGER NOT NULL,
        PRIMARY KEY (machine_id, device_id)
     );",
    // Scratch tasks have no project; SQLite can only drop NOT NULL by rebuilding the table.
    "CREATE TABLE tasks_new (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        project_id INTEGER,
        title TEXT NOT NULL,
        slug TEXT NOT NULL DEFAULT '',
        branch TEXT NOT NULL DEFAULT '',
        base_branch TEXT NOT NULL,
        worktree_path TEXT NOT NULL DEFAULT '',
        prompt TEXT,
        archived INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL DEFAULT 0,
        last_activity_at INTEGER NOT NULL DEFAULT 0,
        issue_source TEXT,
        issue_key TEXT,
        issue_url TEXT,
        archived_at INTEGER,
        machine_id INTEGER,
        remote_id INTEGER
     );
     INSERT INTO tasks_new (id, project_id, title, slug, branch, base_branch, worktree_path, prompt,
        archived, created_at, last_activity_at, issue_source, issue_key, issue_url, archived_at,
        machine_id, remote_id)
     SELECT id, project_id, title, slug, branch, base_branch, worktree_path, prompt,
        archived, created_at, last_activity_at, issue_source, issue_key, issue_url, archived_at,
        machine_id, remote_id FROM tasks;
     DELETE FROM sqlite_sequence WHERE name = 'tasks_new';
     INSERT INTO sqlite_sequence (name, seq) SELECT 'tasks_new', seq FROM sqlite_sequence WHERE name = 'tasks';
     DROP TABLE tasks;
     ALTER TABLE tasks_new RENAME TO tasks;",
    "ALTER TABLE sessions ADD COLUMN cwd TEXT;
     ALTER TABLE sessions ADD COLUMN shell_origin INTEGER NOT NULL DEFAULT 0;",
];

const PROJECT_COLUMNS: &str = "id, name, path, created_at, default_base, workspace_id, origin_url";
const WORKSPACE_COLUMNS: &str = "id, name, label, position, repos, worktrees, color";
const TASK_COLUMNS: &str =
    "id, project_id, title, slug, branch, base_branch, worktree_path, prompt, archived, created_at, last_activity_at, issue_source, issue_key, issue_url";
const SESSION_COLUMNS: &str = "id, task_id, kind, status, agent_ref, cwd, shell_origin";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSession {
    pub session: Session,
    pub agent_ref: Option<String>,
    pub cwd: Option<String>,
    /// A shell hibernated as the agent it ran; it wakes as a shell again.
    pub shell_origin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredReviewComment {
    pub id: i64,
    pub thread_id: String,
    pub path: String,
    pub line: u32,
    pub side: DiffSide,
    pub line_text: String,
    pub body: String,
    pub resolved: bool,
    pub published: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRemoteDevice {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMachine {
    pub id: i64,
    pub name: String,
    pub destination: String,
    pub created_at: i64,
    pub provider: Option<StoredProvider>,
    /// The managed server's data dir, relative to `$HOME` on the machine.
    pub home: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredProvider {
    pub provider: String,
    pub vm_ref: String,
    pub owned: bool,
    pub delete_with_tasks: bool,
    pub hibernated: bool,
}

pub const NEW_MACHINE_HOME: &str = ".asterism";
const MACHINE_COLUMNS: &str =
    "id, name, destination, created_at, provider, provider_ref, owned, delete_with_tasks, hibernated, home";
const REMOTE_DEVICE_COLUMNS: &str = "id, name, created_at, last_seen_at";
const NOTIFICATION_COLUMNS: &str =
    "id, kind, created_at, task_id, session_id, task_title, project_name, resolved_at, read_at";
/// Active waiting entries clear only by resolving, never by being read.
const READABLE: &str = "read_at IS NULL AND NOT (kind = 'waiting' AND resolved_at IS NULL)";

fn side_str(side: DiffSide) -> &'static str {
    match side {
        DiffSide::Old => "old",
        DiffSide::New => "new",
    }
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> rusqlite::Result<Self> {
        let version: usize = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let tx = conn.transaction()?;
        for (i, migration) in MIGRATIONS.iter().enumerate().skip(version) {
            tx.execute_batch(migration)?;
            tx.pragma_update(None, "user_version", i + 1)?;
        }
        tx.commit()?;
        conn.execute(
            "UPDATE projects SET workspace_id = (SELECT id FROM workspaces ORDER BY position, id LIMIT 1)
             WHERE workspace_id NOT IN (SELECT id FROM workspaces)",
            [],
        )?;
        Ok(Self { conn })
    }

    pub fn add_project(&self, name: &str, path: &str) -> rusqlite::Result<Project> {
        let first: i64 = self.conn.query_row(
            "SELECT id FROM workspaces ORDER BY position, id LIMIT 1",
            [],
            |row| row.get(0),
        )?;
        self.add_project_in(name, path, first)
    }

    pub fn add_project_in(
        &self,
        name: &str,
        path: &str,
        workspace_id: i64,
    ) -> rusqlite::Result<Project> {
        self.conn.execute(
            "INSERT OR IGNORE INTO projects (name, path, created_at, workspace_id) VALUES (?1, ?2, unixepoch(), ?3)",
            params![name, path, workspace_id],
        )?;
        self.conn.query_row(
            &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE path = ?1"),
            [path],
            project_row,
        )
    }

    pub fn workspaces(&self) -> rusqlite::Result<Vec<Workspace>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {WORKSPACE_COLUMNS} FROM workspaces ORDER BY position, id"
        ))?;
        let rows = stmt.query_map([], workspace_row)?;
        rows.collect()
    }

    pub fn workspace(&self, id: i64) -> rusqlite::Result<Option<Workspace>> {
        self.conn
            .query_row(
                &format!("SELECT {WORKSPACE_COLUMNS} FROM workspaces WHERE id = ?1"),
                [id],
                workspace_row,
            )
            .optional()
    }

    pub fn add_workspace(
        &self,
        name: &str,
        label: &str,
        repos: &str,
        worktrees: &str,
        color: &str,
    ) -> rusqlite::Result<Workspace> {
        self.conn.execute(
            "INSERT INTO workspaces (name, label, position, repos, worktrees, color)
             VALUES (?1, ?2, (SELECT COALESCE(MAX(position), -1) + 1 FROM workspaces), ?3, ?4, ?5)",
            params![name, label, repos, worktrees, color],
        )?;
        self.conn.query_row(
            &format!("SELECT {WORKSPACE_COLUMNS} FROM workspaces WHERE id = last_insert_rowid()"),
            [],
            workspace_row,
        )
    }

    pub fn update_workspace(&self, w: &Workspace) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE workspaces SET name = ?2, label = ?3, repos = ?4, worktrees = ?5, color = ?6
             WHERE id = ?1",
            params![w.id, w.name, w.label, w.repos, w.worktrees, w.color],
        )?;
        Ok(())
    }

    pub fn delete_workspace(&self, id: i64, move_to: i64) -> rusqlite::Result<Vec<i64>> {
        let tx = self.conn.unchecked_transaction()?;
        let moved = {
            let mut stmt =
                tx.prepare("SELECT id FROM projects WHERE workspace_id = ?1 ORDER BY id")?;
            let rows = stmt.query_map([id], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<i64>>>()?
        };
        tx.execute(
            "UPDATE projects SET workspace_id = ?2 WHERE workspace_id = ?1",
            params![id, move_to],
        )?;
        tx.execute("DELETE FROM workspaces WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(moved)
    }

    pub fn set_project_workspace(
        &self,
        project_id: i64,
        workspace_id: i64,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE projects SET workspace_id = ?2 WHERE id = ?1",
            params![project_id, workspace_id],
        )?;
        Ok(())
    }

    pub fn projects(&self) -> rusqlite::Result<Vec<Project>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {PROJECT_COLUMNS} FROM projects ORDER BY id"
        ))?;
        let rows = stmt.query_map([], project_row)?;
        rows.collect()
    }

    pub fn project(&self, id: i64) -> rusqlite::Result<Option<Project>> {
        self.conn
            .query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
                [id],
                project_row,
            )
            .optional()
    }

    pub fn set_project_origin(&self, id: i64, origin: Option<&str>) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE projects SET origin_url = ?2 WHERE id = ?1",
            params![id, origin],
        )?;
        Ok(())
    }

    pub fn remove_project(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM sessions WHERE task_id IN (SELECT id FROM tasks WHERE project_id = ?1)",
            [id],
        )?;
        self.conn
            .execute("DELETE FROM tasks WHERE project_id = ?1", [id])?;
        self.conn
            .execute("DELETE FROM projects WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn set_project_default_base(&self, id: i64, base: Option<&str>) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE projects SET default_base = ?2 WHERE id = ?1",
            params![id, base],
        )?;
        Ok(())
    }

    pub fn insert_task(
        &self,
        project_id: i64,
        title: &str,
        prompt: Option<&str>,
        base_branch: &str,
    ) -> rusqlite::Result<i64> {
        self.conn.execute(
            "INSERT INTO tasks (project_id, title, prompt, base_branch, created_at, last_activity_at)
             VALUES (?1, ?2, ?3, ?4, unixepoch(), unixepoch())",
            params![project_id, title, prompt, base_branch],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn insert_scratch_task(&self, title: &str, home: &str) -> rusqlite::Result<Task> {
        self.conn.query_row(
            &format!(
                "INSERT INTO tasks (title, base_branch, worktree_path, created_at, last_activity_at)
                 VALUES (?1, '', ?2, unixepoch(), unixepoch()) RETURNING {TASK_COLUMNS}"
            ),
            params![title, home],
            task_row,
        )
    }

    pub fn set_task_issue(&self, id: i64, issue: &IssueRef) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE tasks SET issue_source = ?2, issue_key = ?3, issue_url = ?4 WHERE id = ?1",
            params![id, issue.source, issue.key, issue.url],
        )?;
        Ok(())
    }

    pub fn set_task_title(&self, id: i64, title: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE tasks SET title = ?2 WHERE id = ?1",
            params![id, title],
        )?;
        Ok(())
    }

    pub fn set_task_base_branch(&self, id: i64, base_branch: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE tasks SET base_branch = ?2 WHERE id = ?1",
            params![id, base_branch],
        )?;
        Ok(())
    }

    pub fn set_task_location(
        &self,
        id: i64,
        slug: &str,
        branch: &str,
        worktree_path: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE tasks SET slug = ?2, branch = ?3, worktree_path = ?4 WHERE id = ?1",
            params![id, slug, branch, worktree_path],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, id: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM sessions WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn delete_task(&self, id: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM review_comments WHERE task_id = ?1", [id])?;
        self.conn
            .execute("DELETE FROM review_viewed WHERE task_id = ?1", [id])?;
        self.conn.execute("DELETE FROM tasks WHERE id = ?1", [id])?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_review_comment(
        &self,
        task_id: i64,
        thread_id: Option<&str>,
        path: &str,
        line: u32,
        side: DiffSide,
        line_text: &str,
        body: &str,
    ) -> rusqlite::Result<String> {
        self.conn.execute(
            "INSERT INTO review_comments (task_id, thread_id, path, line, side, line_text, body, created_at)
             VALUES (?1, COALESCE(?2, ''), ?3, ?4, ?5, ?6, ?7, unixepoch())",
            params![task_id, thread_id, path, line, side_str(side), line_text, body],
        )?;
        let id = self.conn.last_insert_rowid();
        match thread_id {
            Some(thread) => Ok(thread.to_string()),
            None => {
                let thread = format!("local-{id}");
                self.conn.execute(
                    "UPDATE review_comments SET thread_id = ?1 WHERE id = ?2",
                    params![thread, id],
                )?;
                Ok(thread)
            }
        }
    }

    pub fn review_comments(&self, task_id: i64) -> rusqlite::Result<Vec<StoredReviewComment>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, thread_id, path, line, side, line_text, body, resolved, published, created_at
             FROM review_comments WHERE task_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([task_id], |row| {
            Ok(StoredReviewComment {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                path: row.get(2)?,
                line: row.get(3)?,
                side: if row.get::<_, String>(4)? == "old" {
                    DiffSide::Old
                } else {
                    DiffSide::New
                },
                line_text: row.get(5)?,
                body: row.get(6)?,
                resolved: row.get(7)?,
                published: row.get(8)?,
                created_at: row.get(9)?,
            })
        })?;
        rows.collect()
    }

    pub fn set_review_thread_resolved(
        &self,
        task_id: i64,
        thread_id: &str,
        resolved: bool,
    ) -> rusqlite::Result<usize> {
        self.conn.execute(
            "UPDATE review_comments SET resolved = ?3 WHERE task_id = ?1 AND thread_id = ?2",
            params![task_id, thread_id, resolved],
        )
    }

    pub fn set_review_thread_published(
        &self,
        task_id: i64,
        thread_id: &str,
    ) -> rusqlite::Result<usize> {
        self.conn.execute(
            "UPDATE review_comments SET published = 1 WHERE task_id = ?1 AND thread_id = ?2",
            params![task_id, thread_id],
        )
    }

    pub fn set_review_viewed(
        &self,
        task_id: i64,
        path: &str,
        hash: Option<&str>,
    ) -> rusqlite::Result<()> {
        match hash {
            Some(hash) => self.conn.execute(
                "INSERT INTO review_viewed (task_id, path, content_hash) VALUES (?1, ?2, ?3)
                 ON CONFLICT (task_id, path) DO UPDATE SET content_hash = excluded.content_hash",
                params![task_id, path, hash],
            ),
            None => self.conn.execute(
                "DELETE FROM review_viewed WHERE task_id = ?1 AND path = ?2",
                params![task_id, path],
            ),
        }
        .map(|_| ())
    }

    pub fn review_viewed(&self, task_id: i64) -> rusqlite::Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT path, content_hash FROM review_viewed WHERE task_id = ?1 ORDER BY path",
        )?;
        let rows = stmt.query_map([task_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect()
    }

    pub fn touch_task(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE tasks SET last_activity_at = unixepoch() WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    pub fn set_task_active(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE tasks SET archived = 0, archived_at = NULL WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    pub fn delete_task_sessions(&self, task_id: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM sessions WHERE task_id = ?1", [task_id])?;
        Ok(())
    }

    pub fn set_task_archived(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE tasks SET archived = 1, archived_at = unixepoch() WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    pub fn task(&self, id: i64) -> rusqlite::Result<Option<Task>> {
        self.conn
            .query_row(
                &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"),
                [id],
                task_row,
            )
            .optional()
    }

    pub fn tasks(
        &self,
        project_id: Option<i64>,
        include_archived: bool,
    ) -> rusqlite::Result<Vec<Task>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks
             WHERE (?1 IS NULL OR project_id = ?1) AND (?2 OR archived = 0) ORDER BY id"
        ))?;
        let rows = stmt.query_map(params![project_id, include_archived], task_row)?;
        rows.collect()
    }

    /// Archived tasks whose archiving happened at or before `cutoff` (unix seconds).
    pub fn archived_due(&self, cutoff: i64) -> rusqlite::Result<Vec<Task>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks WHERE archived = 1 AND archived_at <= ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([cutoff], task_row)?;
        rows.collect()
    }

    pub fn insert_session(
        &self,
        task_id: i64,
        kind: &SessionKind,
        status: SessionStatus,
    ) -> rusqlite::Result<i64> {
        self.conn.execute(
            "INSERT INTO sessions (task_id, kind, status) VALUES (?1, ?2, ?3)",
            params![task_id, to_text(kind), to_text(&status)],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn set_session_status(&self, id: i64, status: SessionStatus) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET status = ?2 WHERE id = ?1",
            params![id, to_text(&status)],
        )?;
        Ok(())
    }

    pub fn set_session_kind(&self, id: i64, kind: &SessionKind) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET kind = ?2 WHERE id = ?1",
            params![id, to_text(kind)],
        )?;
        Ok(())
    }

    pub fn set_session_agent_ref(&self, id: i64, agent_ref: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET agent_ref = ?2 WHERE id = ?1",
            params![id, agent_ref],
        )?;
        Ok(())
    }

    pub fn set_session_cwd(&self, id: i64, cwd: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET cwd = ?2 WHERE id = ?1",
            params![id, cwd],
        )?;
        Ok(())
    }

    pub fn set_session_shell_origin(&self, id: i64, shell_origin: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET shell_origin = ?2 WHERE id = ?1",
            params![id, shell_origin],
        )?;
        Ok(())
    }

    pub fn set_session_last_text(&self, id: i64, text: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET last_text = ?2 WHERE id = ?1",
            params![id, text],
        )?;
        Ok(())
    }

    /// `None` if the session does not exist; `Some(None)` if it never stored a final screen.
    pub fn session_last_text(&self, id: i64) -> rusqlite::Result<Option<Option<String>>> {
        self.conn
            .query_row(
                "SELECT last_text FROM sessions WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn session(&self, id: i64) -> rusqlite::Result<Option<StoredSession>> {
        self.conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"),
                [id],
                session_row,
            )
            .optional()
    }

    pub fn sessions(&self, task_id: Option<i64>) -> rusqlite::Result<Vec<StoredSession>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SESSION_COLUMNS} FROM sessions WHERE (?1 IS NULL OR task_id = ?1) ORDER BY id"
        ))?;
        let rows = stmt.query_map([task_id], session_row)?;
        rows.collect()
    }

    pub fn insert_notification(
        &self,
        kind: &str,
        task_id: Option<i64>,
        session_id: Option<i64>,
        task_title: Option<&str>,
        project_name: Option<&str>,
    ) -> rusqlite::Result<NotificationEntry> {
        self.conn.query_row(
            &format!(
                "INSERT INTO notifications (kind, created_at, task_id, session_id, task_title, project_name)
                 VALUES (?1, unixepoch(), ?2, ?3, ?4, ?5) RETURNING {NOTIFICATION_COLUMNS}"
            ),
            params![kind, task_id, session_id, task_title, project_name],
            notification_row,
        )
    }

    pub fn active_waiting(&self, session_id: i64) -> rusqlite::Result<Option<NotificationEntry>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {NOTIFICATION_COLUMNS} FROM notifications
                     WHERE kind = ?1 AND session_id = ?2 AND resolved_at IS NULL"
                ),
                params![NOTIFICATION_KIND_WAITING, session_id],
                notification_row,
            )
            .optional()
    }

    pub fn resolve_waiting(&self, session_id: i64) -> rusqlite::Result<Option<NotificationEntry>> {
        self.conn
            .query_row(
                &format!(
                    "UPDATE notifications SET resolved_at = unixepoch(), read_at = unixepoch()
                     WHERE kind = ?1 AND session_id = ?2 AND resolved_at IS NULL
                     RETURNING {NOTIFICATION_COLUMNS}"
                ),
                params![NOTIFICATION_KIND_WAITING, session_id],
                notification_row,
            )
            .optional()
    }

    pub fn resolve_all_waiting(&self) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE notifications SET resolved_at = unixepoch(), read_at = unixepoch()
             WHERE kind = ?1 AND resolved_at IS NULL",
            [NOTIFICATION_KIND_WAITING],
        )?;
        Ok(())
    }

    pub fn notifications(&self) -> rusqlite::Result<Vec<NotificationEntry>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {NOTIFICATION_COLUMNS} FROM notifications ORDER BY id"
        ))?;
        let rows = stmt.query_map([], notification_row)?;
        rows.collect()
    }

    pub fn mark_notification_read(&self, id: i64) -> rusqlite::Result<Option<NotificationEntry>> {
        self.conn
            .query_row(
                &format!(
                    "UPDATE notifications SET read_at = unixepoch() WHERE id = ?1 AND {READABLE}
                     RETURNING {NOTIFICATION_COLUMNS}"
                ),
                [id],
                notification_row,
            )
            .optional()
    }

    pub fn mark_all_notifications_read(&self) -> rusqlite::Result<Vec<NotificationEntry>> {
        let mut stmt = self.conn.prepare(&format!(
            "UPDATE notifications SET read_at = unixepoch() WHERE {READABLE}
             RETURNING {NOTIFICATION_COLUMNS}"
        ))?;
        let rows = stmt.query_map([], notification_row)?;
        rows.collect()
    }

    pub fn delete_task_notifications(&self, task_id: i64) -> rusqlite::Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare("DELETE FROM notifications WHERE task_id = ?1 RETURNING id")?;
        let rows = stmt.query_map([task_id], |row| row.get(0))?;
        rows.collect()
    }

    pub fn prune_notifications(&self, older_than: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM notifications WHERE read_at IS NOT NULL AND read_at < ?1",
            [older_than],
        )?;
        Ok(())
    }

    pub fn add_machine(&self, name: &str, destination: &str) -> rusqlite::Result<StoredMachine> {
        self.conn.execute(
            "INSERT INTO machines (name, destination, created_at, home) VALUES (?1, ?2, unixepoch(), ?3)",
            params![name, destination, NEW_MACHINE_HOME],
        )?;
        self.conn.query_row(
            &format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE id = ?1"),
            [self.conn.last_insert_rowid()],
            machine_row,
        )
    }

    pub fn add_provided_machine(
        &self,
        name: &str,
        destination: &str,
        p: &StoredProvider,
    ) -> rusqlite::Result<StoredMachine> {
        self.conn.execute(
            "INSERT INTO machines (name, destination, created_at, provider, provider_ref, owned, delete_with_tasks, hibernated, home)
             VALUES (?1, ?2, unixepoch(), ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                name,
                destination,
                p.provider,
                p.vm_ref,
                p.owned,
                p.delete_with_tasks,
                p.hibernated,
                NEW_MACHINE_HOME
            ],
        )?;
        self.conn.query_row(
            &format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE id = ?1"),
            [self.conn.last_insert_rowid()],
            machine_row,
        )
    }

    pub fn set_machine_destination(&self, id: i64, destination: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE machines SET destination = ?2 WHERE id = ?1",
            params![id, destination],
        )?;
        Ok(())
    }

    pub fn set_machine_hibernated(&self, id: i64, hibernated: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE machines SET hibernated = ?2 WHERE id = ?1",
            params![id, hibernated],
        )?;
        Ok(())
    }

    pub fn set_machine_delete_with_tasks(&self, id: i64, on: bool) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE machines SET delete_with_tasks = ?2 WHERE id = ?1",
            params![id, on],
        )?;
        Ok(())
    }

    pub fn add_pending_vm(&self, provider: &str, name: &str) -> rusqlite::Result<i64> {
        self.conn.execute(
            "INSERT INTO pending_vms (provider, name, created_at) VALUES (?1, ?2, unixepoch())",
            params![provider, name],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn remove_pending_vm(&self, id: i64) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM pending_vms WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn pending_vms(&self) -> rusqlite::Result<Vec<(i64, String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, provider, name FROM pending_vms ORDER BY id")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        rows.collect()
    }

    pub fn server_id(&self) -> rusqlite::Result<String> {
        let stored = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'server_id'", [], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(id) = stored {
            return Ok(id);
        }
        let id = crate::remote::token::generate()
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('server_id', ?1)",
            [&id],
        )?;
        Ok(id)
    }

    pub fn machines(&self) -> rusqlite::Result<Vec<StoredMachine>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {MACHINE_COLUMNS} FROM machines ORDER BY id"
        ))?;
        let rows = stmt.query_map([], machine_row)?;
        rows.collect()
    }

    pub fn machine(&self, id: i64) -> rusqlite::Result<Option<StoredMachine>> {
        self.conn
            .query_row(
                &format!("SELECT {MACHINE_COLUMNS} FROM machines WHERE id = ?1"),
                [id],
                machine_row,
            )
            .optional()
    }

    /// Also drops the machine's recorded devices.
    pub fn remove_machine(&self, id: i64) -> rusqlite::Result<bool> {
        self.conn
            .execute("DELETE FROM machine_devices WHERE machine_id = ?1", [id])?;
        Ok(self
            .conn
            .execute("DELETE FROM machines WHERE id = ?1", [id])?
            > 0)
    }

    pub fn add_machine_device(&self, machine_id: i64, device_id: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO machine_devices (machine_id, device_id) VALUES (?1, ?2)",
            [machine_id, device_id],
        )?;
        Ok(())
    }

    pub fn remove_machine_device(&self, machine_id: i64, device_id: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM machine_devices WHERE machine_id = ?1 AND device_id = ?2",
            [machine_id, device_id],
        )?;
        Ok(())
    }

    pub fn machine_devices(&self, machine_id: i64) -> rusqlite::Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(
            "SELECT device_id FROM machine_devices WHERE machine_id = ?1 ORDER BY device_id",
        )?;
        let rows = stmt.query_map([machine_id], |row| row.get(0))?;
        rows.collect()
    }

    pub fn add_remote_device(
        &self,
        name: &str,
        token_hash: &str,
    ) -> rusqlite::Result<StoredRemoteDevice> {
        self.conn.execute(
            "INSERT INTO remote_devices (name, token_hash, created_at) VALUES (?1, ?2, unixepoch())",
            params![name, token_hash],
        )?;
        self.conn.query_row(
            &format!("SELECT {REMOTE_DEVICE_COLUMNS} FROM remote_devices WHERE id = ?1"),
            [self.conn.last_insert_rowid()],
            remote_device_row,
        )
    }

    pub fn remote_device(&self, id: i64) -> rusqlite::Result<Option<StoredRemoteDevice>> {
        self.conn
            .query_row(
                &format!("SELECT {REMOTE_DEVICE_COLUMNS} FROM remote_devices WHERE id = ?1"),
                [id],
                remote_device_row,
            )
            .optional()
    }

    pub fn remote_devices(&self) -> rusqlite::Result<Vec<StoredRemoteDevice>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {REMOTE_DEVICE_COLUMNS} FROM remote_devices ORDER BY id"
        ))?;
        let rows = stmt.query_map([], remote_device_row)?;
        rows.collect()
    }

    pub fn remote_device_by_token(&self, token_hash: &str) -> rusqlite::Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT id FROM remote_devices WHERE token_hash = ?1",
                [token_hash],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_remote_device_token(&self, id: i64, token_hash: &str) -> rusqlite::Result<bool> {
        let changed = self.conn.execute(
            "UPDATE remote_devices SET token_hash = ?2 WHERE id = ?1",
            params![id, token_hash],
        )?;
        Ok(changed > 0)
    }

    pub fn remove_remote_device(&self, id: i64) -> rusqlite::Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM remote_devices WHERE id = ?1", [id])?
            > 0)
    }

    pub fn touch_remote_device(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE remote_devices SET last_seen_at = unixepoch() WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }
}

fn to_text<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn from_text<T: DeserializeOwned>(column: usize, text: String) -> rusqlite::Result<T> {
    serde_json::from_str(&text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(e)))
}

fn project_row(row: &Row) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        path: row.get(2)?,
        created_at: row.get(3)?,
        default_base: row.get(4)?,
        workspace_id: row.get(5)?,
        origin_url: row.get(6)?,
    })
}

fn workspace_row(row: &Row) -> rusqlite::Result<Workspace> {
    Ok(Workspace {
        id: row.get(0)?,
        name: row.get(1)?,
        label: row.get(2)?,
        position: row.get(3)?,
        repos: row.get(4)?,
        worktrees: row.get(5)?,
        color: row.get(6)?,
    })
}

fn task_row(row: &Row) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        project_id: row.get(1)?,
        title: row.get(2)?,
        slug: row.get(3)?,
        branch: row.get(4)?,
        base_branch: row.get(5)?,
        worktree_path: row.get(6)?,
        prompt: row.get(7)?,
        archived: row.get::<_, i64>(8)? != 0,
        created_at: row.get(9)?,
        last_activity_at: row.get(10)?,
        issue: match (
            row.get::<_, Option<String>>(11)?,
            row.get::<_, Option<String>>(12)?,
            row.get::<_, Option<String>>(13)?,
        ) {
            (Some(source), Some(key), Some(url)) => Some(IssueRef { source, key, url }),
            _ => None,
        },
    })
}

fn session_row(row: &Row) -> rusqlite::Result<StoredSession> {
    Ok(StoredSession {
        session: Session {
            id: row.get(0)?,
            task_id: row.get(1)?,
            kind: from_text(2, row.get(2)?)?,
            status: from_text(3, row.get(3)?)?,
            resumable: None,
        },
        agent_ref: row.get(4)?,
        cwd: row.get(5)?,
        shell_origin: row.get(6)?,
    })
}

fn notification_row(row: &Row) -> rusqlite::Result<NotificationEntry> {
    Ok(NotificationEntry {
        id: row.get(0)?,
        kind: row.get(1)?,
        created_at: row.get(2)?,
        task_id: row.get(3)?,
        session_id: row.get(4)?,
        task_title: row.get(5)?,
        project_name: row.get(6)?,
        resolved_at: row.get(7)?,
        read_at: row.get(8)?,
    })
}

fn machine_row(row: &Row) -> rusqlite::Result<StoredMachine> {
    Ok(StoredMachine {
        id: row.get(0)?,
        name: row.get(1)?,
        destination: row.get(2)?,
        created_at: row.get(3)?,
        provider: match row.get::<_, Option<String>>(4)? {
            Some(provider) => Some(StoredProvider {
                provider,
                vm_ref: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                owned: row.get(6)?,
                delete_with_tasks: row.get(7)?,
                hibernated: row.get(8)?,
            }),
            None => None,
        },
        home: row.get(9)?,
    })
}

fn remote_device_row(row: &Row) -> rusqlite::Result<StoredRemoteDevice> {
    Ok(StoredRemoteDevice {
        id: row.get(0)?,
        name: row.get(1)?,
        created_at: row.get(2)?,
        last_seen_at: row.get(3)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use asterism_proto::types::{DiffSide, SessionKind, SessionStatus};

    #[test]
    fn server_id_is_stable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.db");
        let id = {
            let store = Store::open(&path).unwrap();
            let id = store.server_id().unwrap();
            assert!(!id.is_empty());
            assert_eq!(store.server_id().unwrap(), id);
            id
        };
        assert_eq!(Store::open(&path).unwrap().server_id().unwrap(), id);
    }

    fn waiting(store: &Store, task_id: i64, session_id: i64) -> NotificationEntry {
        store
            .insert_notification(
                NOTIFICATION_KIND_WAITING,
                Some(task_id),
                Some(session_id),
                Some("t"),
                Some("p"),
            )
            .unwrap()
    }

    fn other(store: &Store, task_id: i64) -> NotificationEntry {
        store
            .insert_notification("test", Some(task_id), None, None, None)
            .unwrap()
    }

    #[test]
    fn machine_ids_are_never_reused() {
        let store = Store::open_in_memory().unwrap();
        let a = store.add_machine("a", "a").unwrap().id;
        store.remove_machine(a).unwrap();
        assert_ne!(store.add_machine("b", "b").unwrap().id, a);
    }

    #[test]
    fn database_from_main_gains_machines() {
        // Schema as released on main (0.29.0): nine shared migrations, then archived_at as the tenth.
        let mut conn = Connection::open_in_memory().unwrap();
        let tx = conn.transaction().unwrap();
        for migration in &MIGRATIONS[..9] {
            tx.execute_batch(migration).unwrap();
        }
        tx.execute_batch("ALTER TABLE tasks ADD COLUMN archived_at INTEGER;")
            .unwrap();
        tx.pragma_update(None, "user_version", 10).unwrap();
        tx.commit().unwrap();
        let store = Store::init(conn).unwrap();
        store.add_machine("vm", "dev@vm").unwrap();
        assert_eq!(store.machines().unwrap().len(), 1);
    }

    #[test]
    fn waiting_entry_resolves_once() {
        let store = Store::open_in_memory().unwrap();
        let entry = waiting(&store, 1, 7);
        assert_eq!(store.active_waiting(7).unwrap(), Some(entry));
        let resolved = store.resolve_waiting(7).unwrap().unwrap();
        assert!(resolved.resolved_at.is_some() && resolved.read_at.is_some());
        assert_eq!(store.resolve_waiting(7).unwrap(), None);
        assert_eq!(store.active_waiting(7).unwrap(), None);
    }

    #[test]
    fn active_waiting_cannot_be_read() {
        let store = Store::open_in_memory().unwrap();
        let entry = waiting(&store, 1, 7);
        assert_eq!(store.mark_notification_read(entry.id).unwrap(), None);
        assert!(store.mark_all_notifications_read().unwrap().is_empty());
        assert_eq!(store.notifications().unwrap()[0].read_at, None);
    }

    #[test]
    fn other_kinds_are_read_individually_and_all() {
        let store = Store::open_in_memory().unwrap();
        let a = other(&store, 1);
        let b = other(&store, 1);
        assert!(store
            .mark_notification_read(a.id)
            .unwrap()
            .unwrap()
            .read_at
            .is_some());
        assert_eq!(store.mark_notification_read(a.id).unwrap(), None);
        let all = store.mark_all_notifications_read().unwrap();
        assert_eq!(all.iter().map(|n| n.id).collect::<Vec<_>>(), vec![b.id]);
    }

    #[test]
    fn resolve_all_waiting_clears_stale_entries() {
        let store = Store::open_in_memory().unwrap();
        waiting(&store, 1, 1);
        waiting(&store, 1, 2);
        store.resolve_all_waiting().unwrap();
        assert_eq!(store.active_waiting(1).unwrap(), None);
        assert_eq!(store.active_waiting(2).unwrap(), None);
    }

    #[test]
    fn prune_keeps_unread_and_active() {
        let store = Store::open_in_memory().unwrap();
        let active = waiting(&store, 1, 1);
        let unread = other(&store, 1);
        let read = other(&store, 1);
        store
            .conn
            .execute(
                "UPDATE notifications SET read_at = 0 WHERE id = ?1",
                [read.id],
            )
            .unwrap();
        store.prune_notifications(1).unwrap();
        let ids: Vec<i64> = store
            .notifications()
            .unwrap()
            .iter()
            .map(|n| n.id)
            .collect();
        assert_eq!(ids, vec![active.id, unread.id]);
    }

    #[test]
    fn delete_task_notifications_returns_ids() {
        let store = Store::open_in_memory().unwrap();
        let a = other(&store, 1);
        let b = waiting(&store, 1, 3);
        other(&store, 2);
        let mut deleted = store.delete_task_notifications(1).unwrap();
        deleted.sort();
        assert_eq!(deleted, vec![a.id, b.id]);
        assert_eq!(store.notifications().unwrap().len(), 1);
    }

    #[test]
    fn upgrading_keeps_tasks_and_adds_issue_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            for m in &MIGRATIONS[..2] {
                conn.execute_batch(m).unwrap();
            }
            conn.pragma_update(None, "user_version", 2).unwrap();
            conn.execute("INSERT INTO projects (name, path) VALUES ('p', '/p')", [])
                .unwrap();
            conn.execute(
                "INSERT INTO tasks (project_id, title, base_branch) VALUES (1, 'old', 'main')",
                [],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let task = store.task(1).unwrap().unwrap();
        assert_eq!((task.title.as_str(), task.issue.clone()), ("old", None));
        let issue = IssueRef {
            source: "linear".into(),
            key: "TRA-1".into(),
            url: "u".into(),
        };
        store.set_task_issue(1, &issue).unwrap();
        assert_eq!(store.task(1).unwrap().unwrap().issue, Some(issue));
    }

    #[test]
    fn migration_drops_machine_task_mirrors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            let before = MIGRATIONS
                .iter()
                .position(|m| m.contains("ADD COLUMN origin_url"))
                .unwrap()
                + 1;
            for m in &MIGRATIONS[..before] {
                conn.execute_batch(m).unwrap();
            }
            conn.pragma_update(None, "user_version", before).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id, name, path, default_machine_id) VALUES (1, 'p', '/p', 3);
                 INSERT INTO tasks (id, project_id, title, base_branch) VALUES (1, 1, 'local', 'main');
                 INSERT INTO tasks (id, project_id, title, base_branch, archived, machine_id, remote_id)
                    VALUES (2, 1, 'archived', 'main', 1, 3, 10);
                 INSERT INTO tasks (id, project_id, title, base_branch, machine_id, remote_id)
                    VALUES (3, 1, 'active', 'main', 3, 11);
                 INSERT INTO sessions (task_id, kind, status) VALUES (1, '\"shell\"', '\"idle\"');
                 INSERT INTO sessions (task_id, kind, status, remote_id) VALUES (3, '\"shell\"', '\"idle\"', 5);
                 INSERT INTO notifications (kind, created_at, task_id) VALUES ('\"waiting\"', 0, 1);
                 INSERT INTO notifications (kind, created_at, task_id) VALUES ('\"waiting\"', 0, 3);",
            )
            .unwrap();
        }
        let check = || {
            let store = Store::open(&path).unwrap();
            let tasks: Vec<i64> = store
                .tasks(None, true)
                .unwrap()
                .iter()
                .map(|t| t.id)
                .collect();
            assert_eq!(tasks, [1]);
            let orphans: i64 = store
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM sessions WHERE task_id NOT IN (SELECT id FROM tasks)",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(orphans, 0);
            let sessions: i64 = store
                .conn
                .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
                .unwrap();
            assert_eq!(sessions, 1);
            let notified: Vec<i64> = store
                .conn
                .prepare("SELECT task_id FROM notifications")
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert_eq!(notified, [1]);
            let default: Option<i64> = store
                .conn
                .query_row("SELECT default_machine_id FROM projects", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(default, None);
        };
        check();
        check();
    }

    #[test]
    fn migration_keeps_tasks_and_allows_null_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let row = "SELECT id, project_id, title, slug, branch, base_branch, worktree_path, prompt,
                   archived, created_at, last_activity_at, issue_source, issue_key, issue_url,
                   archived_at, machine_id, remote_id FROM tasks";
        let before = MIGRATIONS
            .iter()
            .position(|m| m.contains("CREATE TABLE tasks_new"))
            .unwrap();
        let read = |conn: &Connection| -> Vec<String> {
            conn.prepare(row)
                .unwrap()
                .query_map([], |r| {
                    (0..17)
                        .map(|i| {
                            r.get::<_, rusqlite::types::Value>(i)
                                .map(|v| format!("{v:?}"))
                        })
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap()
                .map(|r| r.unwrap().join("|"))
                .collect()
        };
        let original = {
            let conn = Connection::open(&path).unwrap();
            for m in &MIGRATIONS[..before] {
                conn.execute_batch(m).unwrap();
            }
            conn.pragma_update(None, "user_version", before).unwrap();
            conn.execute_batch(
                "INSERT INTO tasks (id, project_id, title, slug, branch, base_branch, worktree_path,
                    prompt, archived, created_at, last_activity_at, issue_source, issue_key, issue_url,
                    archived_at, machine_id, remote_id)
                 VALUES (5, 1, 't', 's', 'b', 'main', '/w', 'p', 1, 10, 20, 'linear', 'K-1', 'u', 30, 7, 8);
                 INSERT INTO tasks (project_id, title, base_branch) VALUES (1, 'gone', 'main');
                 DELETE FROM tasks WHERE title = 'gone';",
            )
            .unwrap();
            read(&conn)
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(read(&store.conn), original);
        let scratch = store.insert_scratch_task("Terminal 1", "/home/u").unwrap();
        assert_eq!(scratch.project_id, None);
        assert_eq!(scratch.worktree_path, "/home/u");
        assert!(scratch.id > 6, "deleted task ids are not reused");
    }

    #[test]
    fn migration_puts_existing_projects_into_default_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            let before = MIGRATIONS
                .iter()
                .position(|m| m.contains("CREATE TABLE workspaces"))
                .unwrap();
            for m in &MIGRATIONS[..before] {
                conn.execute_batch(m).unwrap();
            }
            conn.pragma_update(None, "user_version", before).unwrap();
            conn.execute("INSERT INTO projects (name, path) VALUES ('p', '/p')", [])
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let ws = store.workspaces().unwrap();
        assert_eq!(ws.len(), 1);
        assert_eq!(
            (ws[0].name.as_str(), ws[0].label.as_str()),
            ("Default", "D")
        );
        assert_eq!((ws[0].repos.as_str(), ws[0].worktrees.as_str()), ("", ""));
        assert_eq!(store.project(1).unwrap().unwrap().workspace_id, ws[0].id);
    }

    #[test]
    fn open_repoints_orphaned_projects_to_the_first_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let first = Store::open(&path).unwrap().workspaces().unwrap()[0].id;
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute(
                "INSERT INTO projects (name, path, workspace_id) VALUES ('p', '/p', 0)",
                [],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.project(1).unwrap().unwrap().workspace_id, first);
    }

    #[test]
    fn projects_land_in_a_workspace_and_can_move() {
        let store = Store::open_in_memory().unwrap();
        let first = store.workspaces().unwrap()[0].id;
        let work = store
            .add_workspace("Work", "W", "/w/repos", "/w/wt", "")
            .unwrap();
        assert_eq!(work.position, 1);
        let p = store.add_project("repo", "/src/repo").unwrap();
        assert_eq!(p.workspace_id, first);
        let q = store
            .add_project_in("other", "/src/other", work.id)
            .unwrap();
        assert_eq!(q.workspace_id, work.id);
        assert_eq!(
            store
                .add_project_in("repo", "/src/repo", work.id)
                .unwrap()
                .workspace_id,
            first
        );
        store.set_project_workspace(p.id, work.id).unwrap();
        assert_eq!(store.project(p.id).unwrap().unwrap().workspace_id, work.id);
    }

    #[test]
    fn deleting_a_workspace_moves_its_projects() {
        let store = Store::open_in_memory().unwrap();
        let first = store.workspaces().unwrap()[0].id;
        let work = store.add_workspace("Work", "W", "", "", "").unwrap();
        let p = store.add_project_in("repo", "/src/repo", work.id).unwrap();
        assert_eq!(store.delete_workspace(work.id, first).unwrap(), vec![p.id]);
        assert_eq!(store.project(p.id).unwrap().unwrap().workspace_id, first);
        assert_eq!(store.workspace(work.id).unwrap(), None);
    }

    #[test]
    fn workspace_update_roundtrips() {
        let store = Store::open_in_memory().unwrap();
        let work = store.add_workspace("Work", "W", "", "", "").unwrap();
        let updated = Workspace {
            name: "Job".into(),
            label: "J".into(),
            repos: "/j/r".into(),
            worktrees: "/j/w".into(),
            color: "teal".into(),
            ..work
        };
        store.update_workspace(&updated).unwrap();
        assert_eq!(store.workspace(updated.id).unwrap(), Some(updated));
    }

    #[test]
    fn add_project_is_idempotent_by_path() {
        let store = Store::open_in_memory().unwrap();
        let a = store.add_project("repo", "/src/repo").unwrap();
        let b = store.add_project("repo", "/src/repo").unwrap();
        assert_eq!(a, b);
        assert_eq!(store.projects().unwrap(), vec![a]);
    }

    #[test]
    fn tasks_roundtrip_and_filter_archived() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("repo", "/src/repo").unwrap();
        let id = store
            .insert_task(p.id, "Fix login", Some("go"), "main")
            .unwrap();
        store
            .set_task_location(id, "1-fix-login", "asterism/1-fix-login", "/wt")
            .unwrap();
        let task = store.task(id).unwrap().unwrap();
        assert_eq!(task.branch, "asterism/1-fix-login");
        assert_eq!(task.prompt.as_deref(), Some("go"));
        assert!(!task.archived);

        store.set_task_archived(id).unwrap();
        assert!(store.tasks(Some(p.id), false).unwrap().is_empty());
        assert_eq!(store.tasks(None, true).unwrap().len(), 1);
    }

    #[test]
    fn archived_due_follows_archive_and_restore() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("repo", "/src/repo").unwrap();
        let id = store.insert_task(p.id, "t", None, "main").unwrap();
        let far = i64::MAX;
        assert!(store.archived_due(far).unwrap().is_empty());
        store.set_task_archived(id).unwrap();
        assert_eq!(store.archived_due(far).unwrap()[0].id, id);
        assert!(store.archived_due(0).unwrap().is_empty());
        store.set_task_active(id).unwrap();
        assert!(store.archived_due(far).unwrap().is_empty());
    }

    #[test]
    fn review_comments_group_into_threads_and_go_with_their_task() {
        let store = Store::open_in_memory().unwrap();
        let project = store.add_project("p", "/p").unwrap();
        let task = store.insert_task(project.id, "t", None, "main").unwrap();
        let thread = store
            .add_review_comment(task, None, "a.rs", 3, DiffSide::New, "let x = 1;", "first")
            .unwrap();
        assert!(thread.starts_with("local-"));
        store
            .add_review_comment(
                task,
                Some(&thread),
                "a.rs",
                3,
                DiffSide::New,
                "let x = 1;",
                "reply",
            )
            .unwrap();
        let all = store.review_comments(task).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all
            .iter()
            .all(|c| c.thread_id == thread && !c.resolved && !c.published));
        assert_eq!(
            store
                .set_review_thread_resolved(task, &thread, true)
                .unwrap(),
            2
        );
        assert_eq!(store.set_review_thread_published(task, &thread).unwrap(), 2);
        let all = store.review_comments(task).unwrap();
        assert!(all.iter().all(|c| c.resolved && c.published));
        store.set_review_viewed(task, "a.rs", Some("abc")).unwrap();
        store.set_review_viewed(task, "a.rs", Some("def")).unwrap();
        assert_eq!(
            store.review_viewed(task).unwrap(),
            vec![("a.rs".into(), "def".into())]
        );
        store.set_review_viewed(task, "a.rs", None).unwrap();
        assert!(store.review_viewed(task).unwrap().is_empty());
        store.set_review_viewed(task, "b.rs", Some("x")).unwrap();
        store.delete_task(task).unwrap();
        assert!(store.review_comments(task).unwrap().is_empty());
        assert!(store.review_viewed(task).unwrap().is_empty());
    }

    #[test]
    fn sessions_store_kind_status_and_agent_ref() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("repo", "/src/repo").unwrap();
        let task = store.insert_task(p.id, "t", None, "main").unwrap();
        let kind = SessionKind::Agent {
            name: "claude".into(),
        };
        let id = store
            .insert_session(task, &kind, SessionStatus::Working)
            .unwrap();
        store
            .set_session_status(id, SessionStatus::WaitingInput)
            .unwrap();
        store.set_session_agent_ref(id, "abc").unwrap();

        let stored = store.session(id).unwrap().unwrap();
        assert_eq!(stored.session.kind, kind);
        assert_eq!(stored.session.status, SessionStatus::WaitingInput);
        assert_eq!(stored.agent_ref.as_deref(), Some("abc"));
        assert_eq!(store.session_last_text(id).unwrap(), Some(None));
        store.set_session_last_text(id, "bye").unwrap();
        assert_eq!(
            store.session_last_text(id).unwrap(),
            Some(Some("bye".into()))
        );
        assert_eq!(store.session_last_text(id + 1).unwrap(), None);
        assert_eq!(store.sessions(Some(task)).unwrap().len(), 1);
        assert!(store.sessions(Some(task + 1)).unwrap().is_empty());
    }

    #[test]
    fn migrates_a_pre_timestamp_database() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute(
            "INSERT INTO projects (name, path) VALUES ('repo', '/src/repo')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (project_id, title, base_branch) VALUES (1, 't', 'main')",
            [],
        )
        .unwrap();

        let store = Store::init(conn).unwrap();
        let version: usize = store
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len());
        let task = store.task(1).unwrap().unwrap();
        assert!(task.created_at > 0);
        assert_eq!(task.last_activity_at, task.created_at);
        assert!(store.project(1).unwrap().unwrap().created_at > 0);
    }

    #[test]
    fn new_rows_get_timestamps_and_touch_updates_activity() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("repo", "/src/repo").unwrap();
        assert!(p.created_at > 0);
        let id = store.insert_task(p.id, "t", None, "main").unwrap();
        store
            .conn
            .execute("UPDATE tasks SET last_activity_at = 0 WHERE id = ?1", [id])
            .unwrap();
        store.touch_task(id).unwrap();
        let task = store.task(id).unwrap().unwrap();
        assert!(task.created_at > 0);
        assert!(task.last_activity_at >= task.created_at);
    }

    #[test]
    fn project_default_base_roundtrips() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("repo", "/src/repo").unwrap();
        assert_eq!(p.default_base, None);
        store
            .set_project_default_base(p.id, Some("origin/develop"))
            .unwrap();
        assert_eq!(
            store
                .project(p.id)
                .unwrap()
                .unwrap()
                .default_base
                .as_deref(),
            Some("origin/develop")
        );
        store.set_project_default_base(p.id, None).unwrap();
        assert_eq!(store.project(p.id).unwrap().unwrap().default_base, None);
    }

    #[test]
    fn machines_round_trip() {
        let store = Store::open_in_memory().unwrap();
        let m = store.add_machine("vm01", "ubuntu@vm01.internal").unwrap();
        assert_eq!(store.machines().unwrap(), vec![m.clone()]);
        assert_eq!(store.machine(m.id).unwrap(), Some(m.clone()));
        assert!(store.remove_machine(m.id).unwrap());
        assert!(store.machines().unwrap().is_empty());
    }

    #[test]
    fn machine_names_are_unique() {
        let store = Store::open_in_memory().unwrap();
        store.add_machine("vm01", "a").unwrap();
        assert!(store.add_machine("vm01", "b").is_err());
    }

    #[test]
    fn remote_devices_are_found_by_token_hash_only() {
        let store = Store::open_in_memory().unwrap();
        let phone = store.add_remote_device("phone", "h1").unwrap();
        let tablet = store.add_remote_device("tablet", "h2").unwrap();
        assert_eq!(phone.name, "phone");
        assert_eq!(phone.last_seen_at, None);
        assert_eq!(store.remote_device_by_token("h2").unwrap(), Some(tablet.id));
        assert_eq!(store.remote_device_by_token("nope").unwrap(), None);

        assert!(store.set_remote_device_token(phone.id, "h3").unwrap());
        assert_eq!(store.remote_device_by_token("h1").unwrap(), None);
        assert_eq!(store.remote_device_by_token("h3").unwrap(), Some(phone.id));
        assert!(!store.set_remote_device_token(999, "h4").unwrap());

        store.touch_remote_device(phone.id).unwrap();
        assert!(store
            .remote_device(phone.id)
            .unwrap()
            .unwrap()
            .last_seen_at
            .is_some());

        assert!(store.remove_remote_device(tablet.id).unwrap());
        assert!(!store.remove_remote_device(tablet.id).unwrap());
        let names: Vec<_> = store
            .remote_devices()
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["phone"]);
    }

    #[test]
    fn remove_project_drops_its_tasks_and_sessions() {
        let store = Store::open_in_memory().unwrap();
        let p = store.add_project("repo", "/src/repo").unwrap();
        let task = store.insert_task(p.id, "t", None, "main").unwrap();
        store
            .insert_session(task, &SessionKind::Shell, SessionStatus::Exited)
            .unwrap();
        store.remove_project(p.id).unwrap();
        assert!(store.projects().unwrap().is_empty());
        assert!(store.tasks(None, true).unwrap().is_empty());
        assert!(store.sessions(None).unwrap().is_empty());
    }

    #[test]
    fn migrated_machine_has_no_provider() {
        let store = Store::open_in_memory().unwrap();
        let m = store.add_machine("vm", "u@vm").unwrap();
        assert_eq!(m.provider, None);
    }

    #[test]
    fn provided_machine_round_trips() {
        let store = Store::open_in_memory().unwrap();
        let p = StoredProvider {
            provider: "vmfake".into(),
            vm_ref: "a".into(),
            owned: true,
            delete_with_tasks: true,
            hibernated: true,
        };
        let m = store.add_provided_machine("vm", "u@vm", &p).unwrap();
        assert_eq!(m.provider, Some(p.clone()));
        assert_eq!(store.machine(m.id).unwrap().unwrap(), m);
        store.set_machine_hibernated(m.id, false).unwrap();
        store.set_machine_delete_with_tasks(m.id, false).unwrap();
        store.set_machine_destination(m.id, "u@new").unwrap();
        let m = store.machine(m.id).unwrap().unwrap();
        assert_eq!(m.destination, "u@new");
        let p = m.provider.unwrap();
        assert!(!p.hibernated && !p.delete_with_tasks && p.owned);
    }

    #[test]
    fn pending_vms_add_list_remove() {
        let store = Store::open_in_memory().unwrap();
        let a = store.add_pending_vm("vmfake", "one").unwrap();
        let b = store.add_pending_vm("vmfake", "two").unwrap();
        assert_eq!(
            store.pending_vms().unwrap(),
            vec![
                (a, "vmfake".to_string(), "one".to_string()),
                (b, "vmfake".to_string(), "two".to_string())
            ]
        );
        store.remove_pending_vm(a).unwrap();
        assert_eq!(store.pending_vms().unwrap().len(), 1);
    }
}
