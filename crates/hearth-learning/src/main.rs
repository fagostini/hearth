//! hearth-learning: an optional Hearth module (see hearthd's modules.rs for the contract).
//! Runs as its own system user, never as root, with its own SQLite database.
//!
//! - Parents (through the phone, `Module` messages with id "learning") set homework tasks
//!   for a child, each with an optional reward in minutes of screen time.
//! - The child sees their tasks and ticks them off (`hearth-agent --tasks`, calling
//!   org.hearth.Learning1 here); a reward reaches hearthd as `Modules1.Credit`.
//! - Practice reported through org.hearth.Events1 (learning apps, and the reading log:
//!   `hearth-agent --read`) is kept as the learning log, with minutes per child per day.
//!
//! Phone messages (JSON, v1): {"get":true}, {"add":{"user","text","minutes"}}, {"del":id}.
//! Every one is answered with {"state":{...}} (see `Ledger::state`), also sent whenever a
//! child ticks a task off or an app reports.
use anyhow::Context;
use futures_util::StreamExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tracing::{info, warn};
use zbus::{Connection as Bus, fdo, interface, message::Header};

const ID: &str = "learning";
/// Most reward one task may carry (hearthd also caps a Credit at an hour).
const MAX_REWARD: u32 = 60;

struct Ledger(Connection);

impl Ledger {
    fn open(path: &str) -> anyhow::Result<Self> {
        let db = Connection::open(path).with_context(|| path.to_string())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS task (id INTEGER PRIMARY KEY, user TEXT NOT NULL, text TEXT NOT NULL,
                 minutes INTEGER NOT NULL, created INTEGER NOT NULL, done_at INTEGER);
             CREATE TABLE IF NOT EXISTS event (at INTEGER NOT NULL, user TEXT NOT NULL, app TEXT NOT NULL,
                 kind TEXT NOT NULL, minutes INTEGER NOT NULL, detail TEXT NOT NULL);",
        )?;
        Ok(Self(db))
    }

    fn add(&self, user: &str, text: &str, minutes: u32, now: i64) -> anyhow::Result<()> {
        let (user, text) = (user.trim(), text.trim());
        anyhow::ensure!(!user.is_empty() && user.len() <= 64, "bad user");
        anyhow::ensure!(!text.is_empty() && text.chars().count() <= 200, "a task is 1-200 characters");
        self.0.execute(
            "INSERT INTO task (user, text, minutes, created) VALUES (?1, ?2, ?3, ?4)",
            params![user, text, minutes.min(MAX_REWARD), now],
        )?;
        Ok(())
    }

    fn del(&self, id: i64) -> anyhow::Result<()> {
        self.0.execute("DELETE FROM task WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Tick a task off for `user` (only their own, only once). Returns its text and reward.
    fn done(&self, id: i64, user: &str, now: i64) -> anyhow::Result<Option<(String, u32)>> {
        let t: Option<(String, u32)> = self
            .0
            .query_row("SELECT text, minutes FROM task WHERE id = ?1 AND user = ?2 AND done_at IS NULL", params![id, user], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        if t.is_some() {
            self.0.execute("UPDATE task SET done_at = ?1 WHERE id = ?2", params![now, id])?;
        }
        Ok(t)
    }

    fn log(&self, at: i64, user: &str, app: &str, kind: &str, minutes: u32, detail: &str) -> anyhow::Result<()> {
        self.0.execute(
            "INSERT INTO event (at, user, app, kind, minutes, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![at, user, app, kind, minutes, detail],
        )?;
        // ponytail: kept 90 days; the weekly digest (later in Phase 4) reads from here.
        self.0.execute("DELETE FROM event WHERE at < ?1", params![at - 90 * 86400])?;
        Ok(())
    }

    /// Open tasks, plus those done since `day_start`; `user` None = every child.
    fn tasks(&self, user: Option<&str>, day_start: i64) -> anyhow::Result<Vec<Value>> {
        let mut q = self.0.prepare(
            "SELECT id, user, text, minutes, done_at FROM task
             WHERE (done_at IS NULL OR done_at >= ?1) AND (?2 IS NULL OR user = ?2) ORDER BY done_at IS NOT NULL, id",
        )?;
        let rows = q.query_map(params![day_start, user], |r| {
            Ok(json!({ "id": r.get::<_, i64>(0)?, "user": r.get::<_, String>(1)?, "text": r.get::<_, String>(2)?,
                       "minutes": r.get::<_, u32>(3)?, "done": r.get::<_, Option<i64>>(4)?.is_some() }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Everything the phone shows: tasks, today's learning log, minutes per child today.
    fn state(&self, day_start: i64) -> anyhow::Result<Value> {
        let mut q = self.0.prepare("SELECT at, user, app, kind, minutes, detail FROM event WHERE at >= ?1 ORDER BY at DESC LIMIT 50")?;
        let log: Vec<Value> = q
            .query_map(params![day_start], |r| {
                Ok(json!({ "at": r.get::<_, i64>(0)?, "user": r.get::<_, String>(1)?, "app": r.get::<_, String>(2)?,
                           "kind": r.get::<_, String>(3)?, "minutes": r.get::<_, u32>(4)?, "detail": r.get::<_, String>(5)? }))
            })?
            .collect::<Result<_, _>>()?;
        let mut q = self.0.prepare("SELECT user, SUM(minutes) FROM event WHERE at >= ?1 GROUP BY user")?;
        let minutes: serde_json::Map<String, Value> =
            q.query_map(params![day_start], |r| Ok((r.get::<_, String>(0)?, Value::from(r.get::<_, u32>(1)?))))?.collect::<Result<_, _>>()?;
        Ok(json!({ "state": { "tasks": self.tasks(None, day_start)?, "log": log, "minutes": minutes } }))
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn day_start() -> i64 {
    let today = chrono::Local::now().date_naive().and_hms_opt(0, 0, 0).expect("midnight");
    today.and_local_timezone(chrono::Local).earliest().map_or_else(now, |t| t.timestamp())
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum FromPhone {
    Get(serde::de::IgnoredAny),
    Add { user: String, text: String, minutes: u32 },
    Del(i64),
}

type Shared = Arc<Mutex<Ledger>>;

/// hearthd's Modules1, for Send and Credit.
async fn daemon(bus: &Bus, method: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) -> zbus::Result<()> {
    bus.call_method(Some("org.hearth.Daemon1"), "/org/hearth/Daemon1", Some("org.hearth.Modules1"), method, body).await?;
    Ok(())
}

async fn send_state(bus: &Bus, ledger: &Shared) {
    let state = ledger.lock().unwrap().state(day_start());
    match state {
        Ok(s) => {
            if let Err(e) = daemon(bus, "Send", &(ID, s.to_string())).await {
                warn!(%e, "state not sent to the phones");
            }
        }
        Err(e) => warn!("{e:#}: state not read"),
    }
}

/// The user name of the D-Bus caller, from the bus (not from anything it sends).
async fn caller(hdr: &Header<'_>, bus: &Bus) -> fdo::Result<String> {
    let sender = hdr.sender().ok_or_else(|| fdo::Error::AccessDenied("no sender".into()))?;
    let uid = fdo::DBusProxy::new(bus).await?.get_connection_unix_user(sender.clone().into()).await?;
    user_name(uid).ok_or_else(|| fdo::Error::AccessDenied("unknown user".into()))
}

fn user_name(uid: u32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: buffers are ours and sized as passed; `out` is only read when set.
    let rc = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr().cast(), buf.len(), &mut out) };
    if rc != 0 || out.is_null() {
        return None;
    }
    // SAFETY: getpwuid_r succeeded, so pw_name points into `buf`.
    Some(unsafe { std::ffi::CStr::from_ptr(pw.pw_name) }.to_string_lossy().into_owned())
}

/// org.hearth.Learning1: what the child's session calls (hearth-agent --tasks).
struct Child {
    ledger: Shared,
}

#[interface(name = "org.hearth.Learning1")]
impl Child {
    /// The caller's open tasks and those done today, as JSON: [{id, text, minutes, done}].
    async fn tasks(&self, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] bus: &Bus) -> fdo::Result<String> {
        let user = caller(&hdr, bus).await?;
        let t = self.ledger.lock().unwrap().tasks(Some(&user), day_start()).map_err(|e| fdo::Error::Failed(format!("{e:#}")))?;
        Ok(Value::from(t).to_string())
    }

    /// Tick one of the caller's tasks off; its reward goes to hearthd. A sentence to show.
    async fn done(&self, id: i64, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] bus: &Bus) -> fdo::Result<String> {
        let user = caller(&hdr, bus).await?;
        let t = self.ledger.lock().unwrap().done(id, &user, now()).map_err(|e| fdo::Error::Failed(format!("{e:#}")))?;
        let Some((text, minutes)) = t else { return Ok("That task is already done.".into()) };
        info!(user, text, minutes, "task done");
        let mut reply = format!("Done: {text}.");
        if minutes > 0 {
            match daemon(bus, "Credit", &(ID, &user, minutes * 60, format!("{text}: {minutes} more minutes"))).await {
                Ok(()) => reply += &format!(" You earned {minutes} more minutes."),
                Err(e) => warn!(%e, "reward not credited"),
            }
        }
        send_state(bus, &self.ledger).await;
        Ok(reply)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_target(false).without_time().init();
    let dir = std::env::var("STATE_DIRECTORY").unwrap_or("/var/lib/hearth-learning".into());
    let ledger: Shared = Arc::new(Mutex::new(Ledger::open(&std::env::var("HEARTH_LEARNING_DB").unwrap_or(format!("{dir}/learning.db")))?));
    let bus = zbus::connection::Builder::system()
        .name(format!("org.hearth.Module.{ID}"))
        .serve_at("/org/hearth/Learning1", Child { ledger: ledger.clone() })
        .build()
        .await?;
    info!("hearth-learning running");
    send_state(&bus, &ledger).await; // the phones may have missed changes while it was off

    let dbus = fdo::DBusProxy::new(&bus).await?;
    let mut stream = zbus::MessageStream::from(&bus);
    while let Some(msg) = stream.next().await {
        let Ok(msg) = msg else { continue };
        let hdr = msg.header();
        if hdr.message_type() != zbus::message::Type::Signal || hdr.interface().map(|i| i.as_str()) != Some("org.hearth.Module1") {
            continue;
        }
        // Only hearthd's signals count: anyone may call Learning1, so anyone could send here.
        let owner = dbus.get_name_owner("org.hearth.Daemon1".try_into()?).await.ok();
        if owner.is_none() || hdr.sender().map(|s| s.as_str()) != owner.as_ref().map(|o| o.as_str()) {
            continue;
        }
        match hdr.member().map(|m| m.as_str()) {
            Some("Received") => {
                let Ok((_v, payload)) = msg.body().deserialize::<(u16, String)>() else { continue };
                let res = match serde_json::from_str::<FromPhone>(&payload) {
                    Ok(FromPhone::Get(_)) => Ok(()),
                    Ok(FromPhone::Add { user, text, minutes }) => ledger.lock().unwrap().add(&user, &text, minutes, now()),
                    Ok(FromPhone::Del(id)) => ledger.lock().unwrap().del(id),
                    Err(e) => Err(e.into()),
                };
                if let Err(e) = res {
                    warn!("{e:#}: phone message ignored");
                }
                send_state(&bus, &ledger).await;
            }
            Some("Event") => {
                let Ok((user, app, kind, minutes, detail)) = msg.body().deserialize::<(String, String, String, u32, String)>() else { continue };
                if let Err(e) = ledger.lock().unwrap().log(now(), &user, &app, &kind, minutes, &detail) {
                    warn!("{e:#}: event not saved");
                }
                send_state(&bus, &ledger).await;
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_rewards_and_log() {
        let l = Ledger::open(":memory:").unwrap();
        let (day, t) = (1_000_000, 1_000_100);
        l.add("mia", "Spelling list 4", 15, t).unwrap();
        l.add("mia", "Read 20 minutes", 500, t).unwrap();
        l.add("leo", "Times table 7", 0, t).unwrap();
        assert!(l.add("mia", "  ", 5, t).is_err());

        assert_eq!(l.tasks(Some("mia"), day).unwrap().len(), 2);
        assert_eq!(l.tasks(Some("mia"), day).unwrap()[1]["minutes"], 60, "reward capped");
        let first = l.tasks(Some("mia"), day).unwrap()[0]["id"].as_i64().unwrap();
        assert_eq!(l.done(first, "leo", t).unwrap(), None, "only the child's own task");
        assert_eq!(l.done(first, "mia", t).unwrap(), Some(("Spelling list 4".into(), 15)));
        assert_eq!(l.done(first, "mia", t).unwrap(), None, "only once");
        assert_eq!(l.tasks(Some("mia"), day).unwrap()[1]["done"], true, "done today, listed last");
        assert_eq!(l.tasks(Some("mia"), t + 86400).unwrap().len(), 1, "gone the next day");

        l.log(t, "mia", "reading", "reading", 20, "The Hobbit").unwrap();
        l.log(t, "mia", "org.kde.gcompris", "practice", 10, "make-ten").unwrap();
        l.log(day - 1, "mia", "reading", "reading", 30, "yesterday").unwrap();
        let s = l.state(day).unwrap();
        assert_eq!(s["state"]["minutes"]["mia"], 30);
        assert_eq!(s["state"]["log"].as_array().unwrap().len(), 2);
        assert_eq!(s["state"]["tasks"].as_array().unwrap().len(), 3);

        assert!(matches!(serde_json::from_str::<FromPhone>(r#"{"add":{"user":"mia","text":"x","minutes":5}}"#).unwrap(), FromPhone::Add { .. }));
        assert!(matches!(serde_json::from_str::<FromPhone>(r#"{"del":3}"#).unwrap(), FromPhone::Del(3)));
        assert!(matches!(serde_json::from_str::<FromPhone>(r#"{"get":true}"#).unwrap(), FromPhone::Get(_)));
    }
}
