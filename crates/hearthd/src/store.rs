//! Daily usage per child in SQLite (root-owned, 0600).
use rusqlite::{params, Connection, OptionalExtension};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

pub struct Store(Connection);

/// Everything in the database as JSON, table by table (`hearthd export`), opened read-only
/// beside the running daemon. Every table, so new ones are never left out; the parent PIN's
/// hash is the one value replaced.
pub fn export(path: &Path) -> anyhow::Result<serde_json::Value> {
    use rusqlite::types::ValueRef;
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = serde_json::Map::new();
    for t in tables {
        let mut q = db.prepare(&format!("SELECT * FROM \"{t}\""))?;
        let cols: Vec<String> = q.column_names().map(String::from).collect();
        let rows = q.query_map([], |r| {
            let mut row = serde_json::Map::new();
            for (i, c) in cols.iter().enumerate() {
                let v = match r.get_ref(i)? {
                    ValueRef::Null => serde_json::Value::Null,
                    ValueRef::Integer(n) => n.into(),
                    ValueRef::Real(f) => f.into(),
                    ValueRef::Text(s) => String::from_utf8_lossy(s).into(),
                    ValueRef::Blob(b) => format!("{} bytes", b.len()).into(),
                };
                row.insert(c.clone(), v);
            }
            Ok(serde_json::Value::Object(row))
        })?;
        let mut rows: Vec<serde_json::Value> = rows.collect::<Result<_, _>>()?;
        if t == "setting" {
            for r in &mut rows {
                if r["key"] == "pin" {
                    r["value"] = "(set; stored as a salted hash)".into();
                }
            }
        }
        out.insert(t, rows.into());
    }
    Ok(out.into())
}

/// Schema changes in order; `PRAGMA user_version` counts how many ran. Append, never edit:
/// a released entry has already run on someone's PC. 1 is the 0.1 schema (IF NOT EXISTS, so
/// a 0.1 database, which has those tables at version 0, passes through it unchanged).
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS usage (
        day TEXT NOT NULL, uid INTEGER NOT NULL, seconds INTEGER NOT NULL,
        PRIMARY KEY (day, uid));
     CREATE TABLE IF NOT EXISTS app_usage (
        day TEXT NOT NULL, uid INTEGER NOT NULL, app TEXT NOT NULL, seconds INTEGER NOT NULL,
        PRIMARY KEY (day, uid, app));
     CREATE TABLE IF NOT EXISTS bonus (
        day TEXT NOT NULL, uid INTEGER NOT NULL, seconds INTEGER NOT NULL,
        PRIMARY KEY (day, uid));
     CREATE TABLE IF NOT EXISTS rules (user TEXT PRIMARY KEY, json TEXT NOT NULL)",
    // A child's household-wide id: stays the same when other devices (more PCs, a phone)
    // join, where the Linux username means nothing.
    "CREATE TABLE child (user TEXT PRIMARY KEY, id TEXT NOT NULL UNIQUE)",
    // Programs seen running as each app (apps::Learned).
    "CREATE TABLE app_exe (app TEXT NOT NULL, exe TEXT NOT NULL, PRIMARY KEY (app, exe))",
    // Days a parent locked a child for (Body::Lock), so a restart keeps the lock.
    "CREATE TABLE parent_lock (day TEXT NOT NULL, uid INTEGER NOT NULL, PRIMARY KEY (day, uid))",
    // Small settings: the parent PIN (salted hash).
    "CREATE TABLE setting (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    // Parent actions for the audit list (Body::Audit), kept 30 days.
    "CREATE TABLE audit (at INTEGER NOT NULL, who TEXT NOT NULL, kind TEXT NOT NULL, user TEXT NOT NULL, n INTEGER NOT NULL)",
    // Time per app on a child's phone (Hearth Kid), as the phone reports it. Apart from
    // app_usage, which the PC rewrites from memory: the two never overwrite each other.
    "CREATE TABLE device_usage (day TEXT NOT NULL, uid INTEGER NOT NULL, app TEXT NOT NULL, seconds INTEGER NOT NULL, PRIMARY KEY (day, uid, app))",
];

fn migrate(db: &Connection) -> anyhow::Result<()> {
    let at = db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
    if at > MIGRATIONS.len() {
        // A newer Hearth ran here and was downgraded. Older code ignores newer tables.
        tracing::warn!(db = at, known = MIGRATIONS.len(), "database is from a newer Hearth");
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(at) {
        // One transaction per step: a crash leaves the database at a whole version.
        db.execute_batch(&format!("BEGIN; {sql}; PRAGMA user_version = {}; COMMIT;", i + 1))?;
    }
    Ok(())
}

impl Store {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        migrate(&db)?;
        Ok(Self(db))
    }

    pub fn load(&self, day: &str, uid: u32) -> anyhow::Result<u64> {
        let s = self
            .0
            .query_row("SELECT seconds FROM usage WHERE day = ?1 AND uid = ?2", params![day, uid], |r| r.get::<_, i64>(0))
            .optional()?;
        Ok(s.unwrap_or(0) as u64)
    }

    pub fn save(&self, day: &str, uid: u32, seconds: u64) -> anyhow::Result<()> {
        self.0.execute(
            "INSERT INTO usage (day, uid, seconds) VALUES (?1, ?2, ?3)
             ON CONFLICT (day, uid) DO UPDATE SET seconds = excluded.seconds",
            params![day, uid, seconds as i64],
        )?;
        Ok(())
    }
}

impl Store {
    pub fn load_apps(&self, day: &str, uid: u32) -> anyhow::Result<std::collections::HashMap<String, u64>> {
        let mut q = self.0.prepare("SELECT app, seconds FROM app_usage WHERE day = ?1 AND uid = ?2")?;
        let rows = q.query_map(params![day, uid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn load_rules(&self, user: &str) -> anyhow::Result<Option<hearth_core::Rules>> {
        let j: Option<String> = self.0.query_row("SELECT json FROM rules WHERE user = ?1", params![user], |r| r.get(0)).optional()?;
        Ok(j.map(|j| serde_json::from_str(&j)).transpose()?)
    }

    pub fn save_rules(&self, r: &hearth_core::Rules) -> anyhow::Result<()> {
        self.0.execute(
            "INSERT INTO rules (user, json) VALUES (?1, ?2) ON CONFLICT (user) DO UPDATE SET json = excluded.json",
            params![r.user, serde_json::to_string(r)?],
        )?;
        Ok(())
    }

    /// The child's household id, made the first time it's asked for.
    pub fn child_id(&self, user: &str) -> anyhow::Result<String> {
        let id = fs::read_to_string("/proc/sys/kernel/random/uuid")?.trim().to_string();
        self.0.execute("INSERT INTO child (user, id) VALUES (?1, ?2) ON CONFLICT (user) DO NOTHING", params![user, id])?;
        Ok(self.0.query_row("SELECT id FROM child WHERE user = ?1", params![user], |r| r.get(0))?)
    }

    /// Add an audit entry and forget those older than 30 days.
    pub fn audit_add(&self, e: &hearth_core::AuditEntry) -> anyhow::Result<()> {
        self.0.execute("INSERT INTO audit (at, who, kind, user, n) VALUES (?1, ?2, ?3, ?4, ?5)", params![e.at, e.who, e.kind, e.user, e.n])?;
        self.0.execute("DELETE FROM audit WHERE at < ?1", params![e.at - 30 * 86400])?;
        Ok(())
    }

    /// The newest `limit` entries, newest first.
    pub fn audit_list(&self, limit: u32) -> anyhow::Result<Vec<hearth_core::AuditEntry>> {
        let mut q = self.0.prepare("SELECT at, who, kind, user, n FROM audit ORDER BY at DESC, rowid DESC LIMIT ?1")?;
        let rows = q.query_map(params![limit], |r| Ok(hearth_core::AuditEntry { at: r.get(0)?, who: r.get(1)?, kind: r.get(2)?, user: r.get(3)?, n: r.get(4)? }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        Ok(self.0.query_row("SELECT value FROM setting WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
    }

    /// None deletes it.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> anyhow::Result<()> {
        match value {
            Some(v) => self.0.execute("INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2", params![key, v])?,
            None => self.0.execute("DELETE FROM setting WHERE key = ?1", params![key])?,
        };
        Ok(())
    }

    pub fn parent_lock(&self, day: &str, uid: u32) -> anyhow::Result<bool> {
        Ok(self.0.query_row("SELECT 1 FROM parent_lock WHERE day = ?1 AND uid = ?2", params![day, uid], |_| Ok(())).optional()?.is_some())
    }

    pub fn set_parent_lock(&self, day: &str, uid: u32, on: bool) -> anyhow::Result<()> {
        let sql = if on { "INSERT OR IGNORE INTO parent_lock (day, uid) VALUES (?1, ?2)" } else { "DELETE FROM parent_lock WHERE day = ?1 AND uid = ?2" };
        self.0.execute(sql, params![day, uid])?;
        Ok(())
    }

    pub fn load_learned(&self) -> anyhow::Result<crate::apps::Learned> {
        let mut q = self.0.prepare("SELECT exe, app FROM app_exe")?;
        let mut out = crate::apps::Learned::new();
        for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (exe, app) = row?;
            out.entry(exe).or_default().insert(app);
        }
        Ok(out)
    }

    pub fn learn(&self, app: &str, exe: &str) -> anyhow::Result<()> {
        self.0.execute("INSERT OR IGNORE INTO app_exe (app, exe) VALUES (?1, ?2)", params![app, exe])?;
        Ok(())
    }

    /// Seconds used and approved extra per day since `from` ("YYYY-MM-DD", inclusive).
    pub fn days_since(&self, uid: u32, from: &str) -> anyhow::Result<Vec<(String, i64, i64)>> {
        let mut q = self.0.prepare(
            "SELECT u.day, u.seconds, COALESCE(b.seconds, 0) FROM usage u
             LEFT JOIN bonus b ON b.day = u.day AND b.uid = u.uid
             WHERE u.uid = ?1 AND u.day >= ?2 ORDER BY u.day",
        )?;
        let rows = q.query_map(params![uid, from], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Seconds per app since `from`, most used first.
    pub fn apps_since(&self, uid: u32, from: &str) -> anyhow::Result<Vec<(String, i64)>> {
        let mut q = self.0.prepare(
            "SELECT app, SUM(seconds) s FROM (
                 SELECT app, seconds FROM app_usage WHERE uid = ?1 AND day >= ?2
                 UNION ALL SELECT 'phone:' || app, seconds FROM device_usage WHERE uid = ?1 AND day >= ?2
             ) GROUP BY app ORDER BY s DESC",
        )?;
        let rows = q.query_map(params![uid, from], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Extra time approved by a parent for that day.
    pub fn load_bonus(&self, day: &str, uid: u32) -> anyhow::Result<u64> {
        let s = self
            .0
            .query_row("SELECT seconds FROM bonus WHERE day = ?1 AND uid = ?2", params![day, uid], |r| r.get::<_, i64>(0))
            .optional()?;
        Ok(s.unwrap_or(0) as u64)
    }

    pub fn save_bonus(&self, day: &str, uid: u32, seconds: u64) -> anyhow::Result<()> {
        self.0.execute(
            "INSERT INTO bonus (day, uid, seconds) VALUES (?1, ?2, ?3)
             ON CONFLICT (day, uid) DO UPDATE SET seconds = excluded.seconds",
            params![day, uid, seconds as i64],
        )?;
        Ok(())
    }

    /// A child's phone's totals for `day`: replaces what it reported before for that day.
    pub fn save_device_usage(&self, day: &str, uid: u32, apps: &[(String, u64)]) -> anyhow::Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute("DELETE FROM device_usage WHERE day = ?1 AND uid = ?2", params![day, uid])?;
        for (app, s) in apps {
            tx.execute("INSERT INTO device_usage (day, uid, app, seconds) VALUES (?1, ?2, ?3, ?4)", params![day, uid, app, *s as i64])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn save_app(&self, day: &str, uid: u32, app: &str, seconds: u64) -> anyhow::Result<()> {
        self.0.execute(
            "INSERT INTO app_usage (day, uid, app, seconds) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (day, uid, app) DO UPDATE SET seconds = excluded.seconds",
            params![day, uid, app, seconds as i64],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("hearth-test-{}", std::process::id()));
        let s = super::Store::open(&dir.join("h.db")).unwrap();
        assert_eq!(s.load("2026-11-21", 1001).unwrap(), 0);
        s.save("2026-11-21", 1001, 60).unwrap();
        s.save("2026-11-21", 1001, 90).unwrap();
        assert_eq!(s.load("2026-11-21", 1001).unwrap(), 90);
        assert_eq!(s.load("2026-11-22", 1001).unwrap(), 0);
        s.save_app("2026-11-21", 1001, "org.mozilla.firefox", 30).unwrap();
        s.save_app("2026-11-21", 1001, "org.mozilla.firefox", 45).unwrap();
        assert_eq!(s.load_apps("2026-11-21", 1001).unwrap()["org.mozilla.firefox"], 45);
        s.save_bonus("2026-11-21", 1001, 600).unwrap();
        s.save("2026-11-20", 1001, 30).unwrap();
        assert_eq!(s.days_since(1001, "2026-11-20").unwrap(), vec![("2026-11-20".into(), 30, 0), ("2026-11-21".into(), 90, 600)]);
        assert_eq!(s.apps_since(1001, "2026-11-15").unwrap(), vec![("org.mozilla.firefox".into(), 45)]);
        s.save_device_usage("2026-11-21", 1001, &[("YouTube".into(), 600), ("Maps".into(), 5)]).unwrap();
        s.save_device_usage("2026-11-21", 1001, &[("YouTube".into(), 900)]).unwrap(); // replaces the day's report
        assert_eq!(s.apps_since(1001, "2026-11-15").unwrap(), vec![("phone:YouTube".into(), 900), ("org.mozilla.firefox".into(), 45)]);
        assert_eq!(s.load_apps("2026-11-21", 1001).unwrap().len(), 1, "phone time never enters the PC's own counting");
        let r = hearth_core::Rules { user: "mia".into(), school_minutes: 60, ..Default::default() };
        assert!(s.load_rules("mia").unwrap().is_none());
        s.save_rules(&r).unwrap();
        assert_eq!(s.load_rules("mia").unwrap(), Some(r));
        let id = s.child_id("mia").unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(s.child_id("mia").unwrap(), id, "stable");
        assert_ne!(s.child_id("leo").unwrap(), id);
        s.learn("org.mozilla.firefox", "/usr/lib/firefox/firefox").unwrap();
        s.learn("org.kde.kcalc", "/usr/lib/firefox/firefox").unwrap(); // a renamed unit adds, never replaces
        s.learn("org.mozilla.firefox", "/usr/lib/firefox/firefox").unwrap();
        assert_eq!(s.load_learned().unwrap()["/usr/lib/firefox/firefox"].len(), 2);
        assert!(!s.parent_lock("2026-11-21", 1001).unwrap());
        s.set_parent_lock("2026-11-21", 1001, true).unwrap();
        s.set_parent_lock("2026-11-21", 1001, true).unwrap();
        assert!(s.parent_lock("2026-11-21", 1001).unwrap());
        assert!(!s.parent_lock("2026-11-22", 1001).unwrap(), "only that day");
        s.set_parent_lock("2026-11-21", 1001, false).unwrap();
        assert!(!s.parent_lock("2026-11-21", 1001).unwrap());
        assert_eq!(s.setting("pin").unwrap(), None);
        s.set_setting("pin", Some("a$b")).unwrap();
        s.set_setting("pin", Some("c$d")).unwrap();
        let x = super::export(&dir.join("h.db")).unwrap();
        assert_eq!(x["setting"][0]["value"], "(set; stored as a salted hash)");
        assert!(x["usage"].as_array().is_some_and(|u| !u.is_empty()) && x["audit"].is_array() && x.get("child").is_some());
        assert_eq!(s.setting("pin").unwrap().as_deref(), Some("c$d"));
        s.set_setting("pin", None).unwrap();
        assert_eq!(s.setting("pin").unwrap(), None);
        let e = |at, kind: &str| hearth_core::AuditEntry { at, who: "PC".into(), kind: kind.into(), user: "mia".into(), n: 15 };
        s.audit_add(&e(1_000_000, "grant")).unwrap();
        s.audit_add(&e(5_000_000, "lock")).unwrap();
        s.audit_add(&e(5_000_000, "unlock")).unwrap();
        let list = s.audit_list(10).unwrap();
        assert_eq!(list.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["unlock", "lock"], "newest first, over 30 days gone");
        assert_eq!(s.audit_list(1).unwrap().len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn upgrades_a_0_1_database() {
        let dir = std::env::temp_dir().join(format!("hearth-migrate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("h.db");
        {
            // 0.1 made its tables without setting user_version.
            let db = rusqlite::Connection::open(&path).unwrap();
            db.execute_batch(super::MIGRATIONS[0]).unwrap();
            db.execute("INSERT INTO usage VALUES ('2026-11-21', 1001, 90)", []).unwrap();
        }
        let s = super::Store::open(&path).unwrap();
        assert_eq!(s.load("2026-11-21", 1001).unwrap(), 90, "data kept");
        let v = s.0.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).unwrap() as usize;
        assert_eq!(v, super::MIGRATIONS.len());
        s.child_id("mia").unwrap();
        drop(s);
        super::Store::open(&path).unwrap(); // reopening runs nothing twice
        std::fs::remove_dir_all(dir).unwrap();
    }
}
