//! Local persistence. SQLite is an application database and cache; Azure DevOps stays the
//! source of truth. Credentials are never written here.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{Favorite, FollowedPr, Org, PrSeen, Project, Recent, Snapshot, now_iso};

pub struct Store {
    conn: Connection,
    path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub bytes: u64,
}

impl Store {
    pub fn open_default() -> Result<Store, String> {
        if let Ok(value) = std::env::var("DEBRIDGE_DB") {
            let trimmed = value.trim();
            if trimmed == ":memory:" {
                return Store::open_in_memory();
            }
            if !trimmed.is_empty() {
                return Store::open(Path::new(trimmed));
            }
        }
        let dir = data_dir();
        Store::open(&dir.join("devbridge.db"))
    }

    pub fn open(path: &Path) -> Result<Store, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .map_err(|err| format!("could not open {}: {err}", path.display()))?;
        let mut store = Self::from_conn(conn)?;
        store.path = Some(path.to_path_buf());
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Store, String> {
        let conn = Connection::open_in_memory()
            .map_err(|err| format!("could not open database: {err}"))?;
        Self::from_conn(conn)
    }

    /// The SQLite file this session uses, for the read-only About diagnostics. In-memory
    /// databases (tests and `DEBRIDGE_DB=:memory:`) have no file.
    pub fn path_label(&self) -> String {
        self.path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "In-memory database".into())
    }

    fn from_conn(conn: Connection) -> Result<Store, String> {
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|err| format!("could not configure SQLite: {err}"))?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "foreign_keys", "ON");
        let mut store = Store { conn, path: None };
        store
            .migrate()
            .map_err(|err| format!("could not migrate database: {err}"))?;
        Ok(store)
    }

    fn migrate(&mut self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS orgs (
                url TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                added_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS projects (
                org_url TEXT NOT NULL REFERENCES orgs(url) ON DELETE CASCADE,
                name TEXT NOT NULL,
                id TEXT NOT NULL DEFAULT '',
                description TEXT NOT NULL DEFAULT '',
                visibility TEXT NOT NULL DEFAULT '',
                last_update TEXT,
                selected INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (org_url, name)
            );
            CREATE TABLE IF NOT EXISTS favorites (
                kind TEXT NOT NULL,
                org_url TEXT NOT NULL,
                project TEXT NOT NULL,
                item_id TEXT NOT NULL,
                name TEXT NOT NULL,
                created_at TEXT NOT NULL,
                PRIMARY KEY (kind, org_url, project, item_id)
            );
            CREATE TABLE IF NOT EXISTS recents (
                kind TEXT NOT NULL,
                org_url TEXT NOT NULL,
                project TEXT NOT NULL,
                item_id TEXT NOT NULL,
                name TEXT NOT NULL,
                accessed_at TEXT NOT NULL,
                PRIMARY KEY (kind, org_url, project, item_id)
            );
            CREATE TABLE IF NOT EXISTS pr_seen (
                org_url TEXT NOT NULL,
                project TEXT NOT NULL,
                pr_id INTEGER NOT NULL,
                fingerprint TEXT NOT NULL,
                seen_at TEXT NOT NULL,
                PRIMARY KEY (org_url, project, pr_id)
            );
            CREATE TABLE IF NOT EXISTS pr_followed (
                org_url TEXT NOT NULL,
                project TEXT NOT NULL,
                pr_id INTEGER NOT NULL,
                followed_at TEXT NOT NULL,
                PRIMARY KEY (org_url, project, pr_id)
            );
            CREATE TABLE IF NOT EXISTS prefs (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS cache (
                key TEXT PRIMARY KEY,
                payload TEXT NOT NULL,
                fetched_at TEXT NOT NULL
            );
            "#,
        )?;
        self.conn.pragma_update(None, "user_version", 2)?;
        Ok(())
    }

    pub fn load_orgs(&self) -> rusqlite::Result<Vec<Org>> {
        let mut stmt = self
            .conn
            .prepare("SELECT name, url FROM orgs ORDER BY name COLLATE NOCASE")?;
        let rows = stmt.query_map([], |row| {
            Ok(Org {
                name: row.get(0)?,
                url: row.get(1)?,
            })
        })?;
        rows.collect()
    }

    pub fn save_org(&mut self, org: &Org) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO orgs (url, name, added_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(url) DO UPDATE SET name = excluded.name",
            params![org.url, org.name, now_iso()],
        )?;
        Ok(())
    }

    pub fn delete_org(&mut self, url: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM orgs WHERE url = ?1", params![url])?;
        self.conn
            .execute("DELETE FROM favorites WHERE org_url = ?1", params![url])?;
        self.conn
            .execute("DELETE FROM recents WHERE org_url = ?1", params![url])?;
        self.delete_pr_seen(url)?;
        self.conn
            .execute("DELETE FROM pr_followed WHERE org_url = ?1", params![url])?;
        self.conn.execute(
            "DELETE FROM cache WHERE key LIKE ?1",
            params![format!("{url}|%")],
        )?;
        Ok(())
    }

    pub fn load_projects(&self, org_url: &str) -> rusqlite::Result<Vec<Project>> {
        let mut stmt = self.conn.prepare(
            "SELECT org_url, name, id, description, visibility, last_update, selected
             FROM projects WHERE org_url = ?1 ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map(params![org_url], |row| {
            Ok(Project {
                org_url: row.get(0)?,
                org_name: String::new(),
                name: row.get(1)?,
                id: row.get(2)?,
                description: row.get(3)?,
                visibility: row.get(4)?,
                last_update: row.get(5)?,
                selected: row.get::<_, i64>(6)? != 0,
            })
        })?;
        rows.collect()
    }

    #[cfg(test)]
    pub fn selected_projects(&self) -> rusqlite::Result<Vec<(Org, Project)>> {
        let mut stmt = self.conn.prepare(
            "SELECT o.name, o.url, p.name, p.id, p.description, p.visibility, p.last_update
             FROM projects p JOIN orgs o ON o.url = p.org_url
             WHERE p.selected = 1
             ORDER BY o.name COLLATE NOCASE, p.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |row| {
            let org = Org {
                name: row.get(0)?,
                url: row.get(1)?,
            };
            let project = Project {
                org_name: org.name.clone(),
                org_url: org.url.clone(),
                name: row.get(2)?,
                id: row.get(3)?,
                description: row.get(4)?,
                visibility: row.get(5)?,
                last_update: row.get(6)?,
                selected: true,
            };
            Ok((org, project))
        })?;
        rows.collect()
    }

    pub fn save_projects(&mut self, org: &Org, projects: &[Project]) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        for project in projects {
            tx.execute(
                "INSERT INTO projects (org_url, name, id, description, visibility, last_update, selected)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)
                 ON CONFLICT(org_url, name) DO UPDATE SET
                    id = excluded.id,
                    description = excluded.description,
                    visibility = excluded.visibility,
                    last_update = excluded.last_update",
                params![
                    org.url,
                    project.name,
                    project.id,
                    project.description,
                    project.visibility,
                    project.last_update,
                ],
            )?;
        }
        tx.commit()
    }

    pub fn set_project_selected(
        &mut self,
        org_url: &str,
        project: &str,
        selected: bool,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE projects SET selected = ?3 WHERE org_url = ?1 AND name = ?2",
            params![org_url, project, if selected { 1 } else { 0 }],
        )?;
        Ok(())
    }

    pub fn favorites(&self) -> rusqlite::Result<Vec<Favorite>> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, org_url, project, item_id, name FROM favorites ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Favorite {
                kind: row.get(0)?,
                org_url: row.get(1)?,
                project: row.get(2)?,
                item_id: row.get(3)?,
                name: row.get(4)?,
            })
        })?;
        rows.collect()
    }

    pub fn set_favorite(&mut self, fav: &Favorite, on: bool) -> rusqlite::Result<()> {
        if on {
            self.conn.execute(
                "INSERT INTO favorites (kind, org_url, project, item_id, name, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(kind, org_url, project, item_id) DO UPDATE SET name = excluded.name",
                params![
                    fav.kind,
                    fav.org_url,
                    fav.project,
                    fav.item_id,
                    fav.name,
                    now_iso()
                ],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM favorites WHERE kind = ?1 AND org_url = ?2 AND project = ?3 AND item_id = ?4",
                params![fav.kind, fav.org_url, fav.project, fav.item_id],
            )?;
        }
        Ok(())
    }

    pub fn recents(&self, limit: usize) -> rusqlite::Result<Vec<Recent>> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, org_url, project, item_id, name, accessed_at
             FROM recents ORDER BY accessed_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(Recent {
                kind: row.get(0)?,
                org_url: row.get(1)?,
                project: row.get(2)?,
                item_id: row.get(3)?,
                name: row.get(4)?,
            })
        })?;
        rows.collect()
    }

    pub fn touch_recent(&mut self, recent: &Recent) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO recents (kind, org_url, project, item_id, name, accessed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(kind, org_url, project, item_id) DO UPDATE SET
                name = excluded.name, accessed_at = excluded.accessed_at",
            params![
                recent.kind,
                recent.org_url,
                recent.project,
                recent.item_id,
                recent.name,
                now_iso()
            ],
        )?;
        self.conn.execute(
            "DELETE FROM recents WHERE kind = ?1 AND rowid NOT IN (
                SELECT rowid FROM recents WHERE kind = ?1 ORDER BY accessed_at DESC LIMIT 12
             )",
            params![recent.kind],
        )?;
        Ok(())
    }

    pub fn load_pr_seen(&self) -> rusqlite::Result<Vec<PrSeen>> {
        let mut stmt = self
            .conn
            .prepare("SELECT org_url, project, pr_id, fingerprint, seen_at FROM pr_seen")?;
        let rows = stmt.query_map([], |row| {
            Ok(PrSeen {
                org_url: row.get(0)?,
                project: row.get(1)?,
                pr_id: row.get(2)?,
                fingerprint: row.get(3)?,
                seen_at: row.get(4)?,
            })
        })?;
        rows.collect()
    }

    pub fn set_pr_seen(&mut self, seen: &PrSeen) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO pr_seen (org_url, project, pr_id, fingerprint, seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(org_url, project, pr_id) DO UPDATE SET
                fingerprint = excluded.fingerprint,
                seen_at = excluded.seen_at",
            params![
                seen.org_url,
                seen.project,
                seen.pr_id,
                seen.fingerprint,
                seen.seen_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_pr_seen(&mut self, org_url: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM pr_seen WHERE org_url = ?1", params![org_url])?;
        Ok(())
    }

    /// Forget one row's seen fingerprint, used by bulk Mark unread.
    pub fn delete_pr_seen_row(
        &mut self,
        org_url: &str,
        project: &str,
        pr_id: i64,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM pr_seen WHERE org_url = ?1 AND project = ?2 AND pr_id = ?3",
            params![org_url, project, pr_id],
        )?;
        Ok(())
    }

    pub fn load_followed_prs(&self) -> rusqlite::Result<Vec<FollowedPr>> {
        let mut stmt = self.conn.prepare(
            "SELECT org_url, project, pr_id, followed_at FROM pr_followed ORDER BY followed_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(FollowedPr {
                org_url: row.get(0)?,
                project: row.get(1)?,
                pr_id: row.get(2)?,
            })
        })?;
        rows.collect()
    }

    /// Add or remove one app-local follow marker. This never touches Azure DevOps.
    pub fn set_pr_followed(
        &mut self,
        org_url: &str,
        project: &str,
        pr_id: i64,
        followed: bool,
    ) -> rusqlite::Result<()> {
        if followed {
            self.conn.execute(
                "INSERT INTO pr_followed (org_url, project, pr_id, followed_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(org_url, project, pr_id) DO NOTHING",
                params![org_url, project, pr_id, now_iso()],
            )?;
        } else {
            self.delete_pr_followed(org_url, project, pr_id)?;
        }
        Ok(())
    }

    pub fn delete_pr_followed(
        &mut self,
        org_url: &str,
        project: &str,
        pr_id: i64,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "DELETE FROM pr_followed WHERE org_url = ?1 AND project = ?2 AND pr_id = ?3",
            params![org_url, project, pr_id],
        )?;
        Ok(())
    }

    pub fn delete_all_pr_seen(&mut self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM pr_seen", [])?;
        Ok(())
    }

    pub fn pref(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM prefs WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn set_pref(&mut self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO prefs (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn save_snapshot(&mut self, snapshot: &Snapshot) -> rusqlite::Result<()> {
        let key = Snapshot::key(&snapshot.org_url, &snapshot.project);
        let payload = serde_json::to_string(snapshot).unwrap_or_default();
        self.conn.execute(
            "INSERT INTO cache (key, payload, fetched_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET payload = excluded.payload, fetched_at = excluded.fetched_at",
            params![key, payload, snapshot.fetched_at],
        )?;
        Ok(())
    }

    #[cfg(test)]
    pub fn load_snapshot(
        &self,
        org_url: &str,
        project: &str,
    ) -> rusqlite::Result<Option<Snapshot>> {
        let key = Snapshot::key(org_url, project);
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM cache WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload
            .and_then(|payload| serde_json::from_str::<Snapshot>(&payload).ok())
            .map(|mut snapshot| {
                snapshot.from_cache = true;
                snapshot
            }))
    }

    pub fn load_snapshots(&self) -> rusqlite::Result<Vec<Snapshot>> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM cache ORDER BY fetched_at DESC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for payload in rows {
            if let Ok(mut snapshot) = serde_json::from_str::<Snapshot>(&payload?) {
                snapshot.from_cache = true;
                out.push(snapshot);
            }
        }
        Ok(out)
    }

    pub fn cache_stats(&self) -> rusqlite::Result<CacheStats> {
        self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(LENGTH(payload)), 0) FROM cache",
            [],
            |row| {
                Ok(CacheStats {
                    entries: row.get::<_, i64>(0)? as usize,
                    bytes: row.get::<_, i64>(1)? as u64,
                })
            },
        )
    }

    pub fn clear_cache(&mut self) -> rusqlite::Result<usize> {
        self.conn.execute("DELETE FROM cache", [])
    }

    pub fn cache_get(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT payload FROM cache WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn cache_put(&mut self, key: &str, payload: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO cache (key, payload, fetched_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET payload = excluded.payload, fetched_at = excluded.fetched_at",
            params![key, payload, now_iso()],
        )?;
        // Detail and issue caches are convenience data; keep the local DB bounded.
        for (prefix, limit) in [
            ("run|", 200_i64),
            ("jira|", 400_i64),
            ("jira-meta|", 100_i64),
            ("release-list|", 10_i64),
            ("release-detail|", 200_i64),
            ("release-jira-ref|", 400_i64),
            ("release-jira-gap|", 400_i64),
        ] {
            if key.starts_with(prefix) {
                self.conn.execute(
                    "DELETE FROM cache WHERE key LIKE ?1 AND key NOT IN (
                        SELECT key FROM cache WHERE key LIKE ?1 ORDER BY fetched_at DESC LIMIT ?2
                     )",
                    params![format!("{prefix}%"), limit],
                )?;
            }
        }
        Ok(())
    }

    pub fn cache_delete_prefix(&mut self, prefix: &str) -> rusqlite::Result<usize> {
        self.conn.execute(
            "DELETE FROM cache WHERE key LIKE ?1",
            params![format!("{prefix}%")],
        )
    }
}

fn data_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        return home()
            .map(|h| {
                h.join("Library")
                    .join("Application Support")
                    .join("DevBridge")
            })
            .unwrap_or_else(|| PathBuf::from(".devbridge"));
    }
    if cfg!(windows)
        && let Some(appdata) = std::env::var_os("APPDATA")
    {
        return PathBuf::from(appdata).join("DevBridge");
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("DevBridge");
    }
    home()
        .map(|h| h.join(".local").join("share").join("DevBridge"))
        .unwrap_or_else(|| PathBuf::from(".devbridge"))
}

fn home() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

#[cfg(test)]
pub fn favorite_for(
    kind: &str,
    org_url: &str,
    project: &str,
    item_id: &str,
    name: &str,
) -> Favorite {
    Favorite {
        kind: kind.into(),
        org_url: org_url.into(),
        project: project.into(),
        item_id: item_id.into(),
        name: name.into(),
    }
}

#[cfg(test)]
pub fn favorite_exists(
    favorites: &[Favorite],
    kind: &str,
    org_url: &str,
    project: &str,
    item_id: &str,
) -> bool {
    use crate::model::favorite_key;
    let key = favorite_key(kind, org_url, project, item_id);
    favorites.iter().any(|f| f.key() == key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Pipeline, Repo};

    fn org() -> Org {
        Org::new("contoso", "https://dev.azure.com/contoso")
    }

    fn project(name: &str) -> Project {
        Project {
            org_url: org().url,
            org_name: org().name,
            name: name.into(),
            id: "id".into(),
            description: String::new(),
            visibility: "private".into(),
            last_update: None,
            selected: false,
        }
    }

    #[test]
    fn project_selection_survives_a_refresh() {
        let mut store = Store::open_in_memory().unwrap();
        store.save_org(&org()).unwrap();
        store
            .save_projects(&org(), &[project("Alpha"), project("Beta")])
            .unwrap();
        store
            .set_project_selected(&org().url, "Alpha", true)
            .unwrap();

        // A later discovery pass must not clear the user's selection.
        store
            .save_projects(
                &org(),
                &[project("Alpha"), project("Beta"), project("Gamma")],
            )
            .unwrap();
        let selected = store.selected_projects().unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].1.name, "Alpha");
        assert!(selected[0].1.selected);
    }

    #[test]
    fn favourites_and_recents_round_trip() {
        let mut store = Store::open_in_memory().unwrap();
        let fav = favorite_for("repo", &org().url, "Alpha", "42", "GatewayApi");
        store.set_favorite(&fav, true).unwrap();
        assert!(favorite_exists(
            &store.favorites().unwrap(),
            "repo",
            &org().url,
            "Alpha",
            "42"
        ));

        let recent = Recent {
            kind: "repo".into(),
            org_url: org().url.clone(),
            project: "Alpha".into(),
            item_id: "42".into(),
            name: "GatewayApi".into(),
        };
        store.touch_recent(&recent).unwrap();
        assert_eq!(store.recents(5).unwrap().len(), 1);
    }

    #[test]
    fn pr_seen_state_round_trips_and_follows_org_removal() {
        let mut store = Store::open_in_memory().unwrap();
        store.save_org(&org()).unwrap();
        let seen = PrSeen {
            org_url: org().url,
            project: "Alpha".into(),
            pr_id: 31_915,
            fingerprint: "updated|active|succeeded".into(),
            seen_at: now_iso(),
        };
        store.set_pr_seen(&seen).unwrap();
        let rows = store.load_pr_seen().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0], seen);

        // Re-opening a PR replaces its fingerprint instead of adding a duplicate row.
        let changed = PrSeen {
            fingerprint: "newer|active|succeeded".into(),
            seen_at: now_iso(),
            ..seen.clone()
        };
        store.set_pr_seen(&changed).unwrap();
        let rows = store.load_pr_seen().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].fingerprint, "newer|active|succeeded");

        store.delete_org(&org().url).unwrap();
        assert!(store.load_pr_seen().unwrap().is_empty());
    }

    #[test]
    fn followed_prs_round_trip_and_follow_org_removal() {
        let mut store = Store::open_in_memory().unwrap();
        store.save_org(&org()).unwrap();
        assert!(store.load_followed_prs().unwrap().is_empty());

        store
            .set_pr_followed(&org().url, "Alpha", 31_915, true)
            .unwrap();
        store
            .set_pr_followed(&org().url, "Alpha", 31_931, true)
            .unwrap();
        let rows = store.load_followed_prs().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .any(|row| row.key() == "https://dev.azure.com/contoso|Alpha|31931")
        );

        // Following twice is idempotent instead of adding a duplicate row.
        store
            .set_pr_followed(&org().url, "Alpha", 31_915, true)
            .unwrap();
        assert_eq!(store.load_followed_prs().unwrap().len(), 2);

        store
            .set_pr_followed(&org().url, "Alpha", 31_915, false)
            .unwrap();
        assert_eq!(store.load_followed_prs().unwrap().len(), 1);
        store
            .delete_pr_followed(&org().url, "Alpha", 31_931)
            .unwrap();
        assert!(store.load_followed_prs().unwrap().is_empty());

        store
            .set_pr_followed(&org().url, "Alpha", 31_915, true)
            .unwrap();
        store.delete_org(&org().url).unwrap();
        assert!(store.load_followed_prs().unwrap().is_empty());
    }

    #[test]
    fn snapshots_round_trip_as_cache() {
        let mut store = Store::open_in_memory().unwrap();
        let snapshot = Snapshot {
            org_url: org().url,
            project: "Alpha".into(),
            repos: vec![Repo {
                name: "GatewayApi".into(),
                ..Repo::default()
            }],
            pipelines: vec![Pipeline {
                name: "CI".into(),
                ..Pipeline::default()
            }],
            fetched_at: now_iso(),
            ..Snapshot::default()
        };
        store.save_snapshot(&snapshot).unwrap();
        let loaded = store
            .load_snapshot(&snapshot.org_url, "Alpha")
            .unwrap()
            .unwrap();
        assert_eq!(loaded.repos[0].name, "GatewayApi");
        assert!(loaded.from_cache);
        assert_eq!(store.load_snapshots().unwrap().len(), 1);
    }

    #[test]
    fn jira_project_metadata_cache_survives_a_store_reopen() {
        let path = std::env::temp_dir().join(format!(
            "devbridge-jira-meta-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let key = "jira-meta|https://example.atlassian.net|PROJ";
        let payload = r#"{"fetched_at":"2026-12-28T00:00:00Z","metadata":{"components":["Platform"],"fix_versions":["1.5.0"],"epics":[]}}"#;
        {
            let mut store = Store::open(&path).expect("open temp store");
            store.cache_put(key, payload).unwrap();
        }
        let mut store = Store::open(&path).expect("reopen temp store");
        assert_eq!(store.cache_get(key).unwrap().as_deref(), Some(payload));
        assert_eq!(
            store.cache_delete_prefix("jira-meta|").unwrap(),
            1,
            "settings invalidation removes persisted project metadata"
        );
        assert!(store.cache_get(key).unwrap().is_none());
        drop(store);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("db-wal"));
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
    }

    #[test]
    fn cache_stats_and_clear_work() {
        let mut store = Store::open_in_memory().unwrap();
        assert_eq!(store.cache_stats().unwrap(), CacheStats::default());
        store.cache_put("run|a", "{\"x\":1}").unwrap();
        store.cache_put("jira|PROJ-1", "{\"y\":2}").unwrap();
        let stats = store.cache_stats().unwrap();
        assert_eq!(stats.entries, 2);
        assert!(stats.bytes > 0);
        assert_eq!(store.clear_cache().unwrap(), 2);
        assert_eq!(store.cache_stats().unwrap(), CacheStats::default());
    }
}
