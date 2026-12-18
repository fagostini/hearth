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
//! - Drill: parents send word lists (spelling words, vocabulary pairs, a times table) for
//!   a child; the child practises the cards that are due (`hearth-agent --drill`), each card
//!   moving through review boxes as it's answered right.
//!
//! - Earn: per child, every `per` minutes of learning earns `gives` minutes of screen time,
//!   at most `cap` a day, paid through `Modules1.Credit` as learning is logged. 1:1 means
//!   learning time doesn't eat into free time.
//!
//! - Week: each child's last 7 days (learning minutes, tasks done, words known, stuck words)
//!   is part of the state, and sent once a week (Sunday evening) as {"digest":[...]} for
//!   the phone to show as a notification.
//!
//! Phone messages (JSON, v1): {"get":true}, {"add":{"user","text","minutes"}}, {"del":id},
//! {"words":{"user","list","items":[[front,back],...]}}, {"droplist":{"user","list"}},
//! {"earn":{"user","per","gives","cap"}} (per 0 = off).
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
const MAX_CARDS: usize = 100;
/// Most screen minutes learning may earn in a day (hearthd caps one Credit at an hour).
const MAX_EARN: u32 = 60;
/// Days until a card is due again after a right answer, by the box it moves into.
const BOX_DAYS: [i64; 6] = [0, 1, 2, 4, 8, 16];

struct Ledger(Connection);

impl Ledger {
    fn open(path: &str) -> anyhow::Result<Self> {
        let db = Connection::open(path).with_context(|| path.to_string())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS task (id INTEGER PRIMARY KEY, user TEXT NOT NULL, text TEXT NOT NULL,
                 minutes INTEGER NOT NULL, created INTEGER NOT NULL, done_at INTEGER);
             CREATE TABLE IF NOT EXISTS event (at INTEGER NOT NULL, user TEXT NOT NULL, app TEXT NOT NULL,
                 kind TEXT NOT NULL, minutes INTEGER NOT NULL, detail TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS card (id INTEGER PRIMARY KEY, user TEXT NOT NULL, list TEXT NOT NULL,
                 front TEXT NOT NULL, back TEXT NOT NULL, box INTEGER NOT NULL DEFAULT 0, due INTEGER NOT NULL,
                 wrong INTEGER NOT NULL DEFAULT 0, UNIQUE (user, list, front));
             CREATE TABLE IF NOT EXISTS earn (user TEXT PRIMARY KEY, per INTEGER NOT NULL, gives INTEGER NOT NULL, cap INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS paid (at INTEGER NOT NULL, user TEXT NOT NULL, minutes INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);",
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

    /// Add cards to a child's list. `back` empty = a spelling word (the answer is the word).
    /// Cards already in the list keep their progress.
    fn words(&self, user: &str, list: &str, items: &[(String, String)], now: i64) -> anyhow::Result<()> {
        let (user, list) = (user.trim(), list.trim());
        anyhow::ensure!(!user.is_empty() && user.len() <= 64, "bad user");
        anyhow::ensure!(!list.is_empty() && list.chars().count() <= 60, "a list name is 1-60 characters");
        anyhow::ensure!(!items.is_empty() && items.len() <= MAX_CARDS, "a list has 1-{MAX_CARDS} cards");
        for (front, back) in items {
            let (front, back) = (front.trim(), back.trim());
            let back = if back.is_empty() { front } else { back };
            anyhow::ensure!(!front.is_empty() && front.chars().count() <= 60 && back.chars().count() <= 60, "a card is 1-60 characters");
            self.0.execute(
                "INSERT OR IGNORE INTO card (user, list, front, back, due) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![user, list, front, back, now],
            )?;
        }
        Ok(())
    }

    fn drop_list(&self, user: &str, list: &str) -> anyhow::Result<()> {
        self.0.execute("DELETE FROM card WHERE user = ?1 AND list = ?2", params![user, list])?;
        Ok(())
    }

    /// Up to 10 of `user`'s cards due now, least known first: [{id, list, prompt, look}].
    /// `look` = a spelling word: shown, hidden, then written from memory.
    fn due(&self, user: &str, now: i64) -> anyhow::Result<Vec<Value>> {
        let mut q = self.0.prepare("SELECT id, list, front, front = back FROM card WHERE user = ?1 AND due <= ?2 ORDER BY box, due, id LIMIT 10")?;
        let rows = q.query_map(params![user, now], |r| {
            Ok(json!({ "id": r.get::<_, i64>(0)?, "list": r.get::<_, String>(1)?, "prompt": r.get::<_, String>(2)?, "look": r.get::<_, bool>(3)? }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Check an answer to one of `user`'s cards and move it between boxes: right = up one box,
    /// back in `BOX_DAYS[box]` days; wrong = box 0, due again now. Returns (right, the answer).
    // ponytail: Leitner boxes, not FSRS; a kid's word list lives a few weeks. fsrs-rs if lists stay for months.
    fn answer(&self, id: i64, user: &str, given: &str, now: i64) -> anyhow::Result<Option<(bool, String)>> {
        let card: Option<(String, u32)> = self
            .0
            .query_row("SELECT back, box FROM card WHERE id = ?1 AND user = ?2", params![id, user], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((back, bx)) = card else { return Ok(None) };
        let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let right = norm(given) == norm(&back);
        if right {
            let bx = (bx as usize + 1).min(BOX_DAYS.len() - 1);
            // an hour early, so "tomorrow" means tomorrow's practice whatever the time of day
            let due = now + BOX_DAYS[bx] * 86400 - 3600;
            self.0.execute("UPDATE card SET box = ?1, due = ?2 WHERE id = ?3", params![bx as u32, due, id])?;
        } else {
            self.0.execute("UPDATE card SET box = 0, due = ?1, wrong = wrong + 1 WHERE id = ?2", params![now, id])?;
        }
        Ok(Some((right, back)))
    }

    fn set_earn(&self, user: &str, per: u32, gives: u32, cap: u32) -> anyhow::Result<()> {
        let user = user.trim();
        anyhow::ensure!(!user.is_empty() && user.len() <= 64, "bad user");
        if per == 0 {
            self.0.execute("DELETE FROM earn WHERE user = ?1", params![user])?;
            return Ok(());
        }
        anyhow::ensure!(per <= 120 && (1..=60).contains(&gives) && (1..=MAX_EARN).contains(&cap), "earn rule out of range");
        self.0.execute("INSERT OR REPLACE INTO earn (user, per, gives, cap) VALUES (?1, ?2, ?3, ?4)", params![user, per, gives, cap])?;
        Ok(())
    }

    /// Screen minutes `user` has earned by learning since `day_start` and not been paid yet.
    // ponytail: learning minutes come through Events1, which a child can call with any number;
    // the daily cap is the guard, and every entry shows in the parent's log.
    fn owed(&self, user: &str, day_start: i64) -> anyhow::Result<u32> {
        let rule: Option<(u32, u32, u32)> =
            self.0.query_row("SELECT per, gives, cap FROM earn WHERE user = ?1", params![user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let Some((per, gives, cap)) = rule else { return Ok(0) };
        let learned: u32 = self.0.query_row("SELECT COALESCE(SUM(minutes), 0) FROM event WHERE user = ?1 AND at >= ?2", params![user, day_start], |r| r.get(0))?;
        let earned = (learned / per * gives).min(cap);
        Ok(earned.saturating_sub(self.paid(user, day_start)?))
    }

    fn paid(&self, user: &str, day_start: i64) -> anyhow::Result<u32> {
        Ok(self.0.query_row("SELECT COALESCE(SUM(minutes), 0) FROM paid WHERE user = ?1 AND at >= ?2", params![user, day_start], |r| r.get(0))?)
    }

    fn pay(&self, user: &str, minutes: u32, now: i64) -> anyhow::Result<()> {
        self.0.execute("INSERT INTO paid (at, user, minutes) VALUES (?1, ?2, ?3)", params![now, user, minutes])?;
        self.0.execute("DELETE FROM paid WHERE at < ?1", params![now - 7 * 86400])?;
        Ok(())
    }

    /// Each child's earn rule with what it paid today: {user: {per, gives, cap, today}}.
    fn earn_state(&self, day_start: i64) -> anyhow::Result<serde_json::Map<String, Value>> {
        let mut q = self.0.prepare("SELECT user, per, gives, cap FROM earn")?;
        let rules: Vec<(String, u32, u32, u32)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
        rules
            .into_iter()
            .map(|(u, per, gives, cap)| {
                let today = self.paid(&u, day_start)?;
                Ok((u, json!({ "per": per, "gives": gives, "cap": cap, "today": today })))
            })
            .collect()
    }

    /// Each child's learning since `since`: [{user, minutes, reading, tasks, known, cards, stuck}].
    fn week(&self, since: i64) -> anyhow::Result<Vec<Value>> {
        let mut q = self.0.prepare(
            "SELECT u.user,
                (SELECT COALESCE(SUM(minutes), 0) FROM event WHERE user = u.user AND at >= ?1),
                (SELECT COALESCE(SUM(minutes), 0) FROM event WHERE user = u.user AND at >= ?1 AND kind = 'reading'),
                (SELECT COUNT(*) FROM task WHERE user = u.user AND done_at >= ?1),
                (SELECT COUNT(*) FROM card WHERE user = u.user AND box >= 4),
                (SELECT COUNT(*) FROM card WHERE user = u.user),
                (SELECT COALESCE(GROUP_CONCAT(front, char(10)), '') FROM
                    (SELECT front FROM card WHERE user = u.user AND wrong >= 3 AND box < 2 ORDER BY wrong DESC LIMIT 5))
             FROM (SELECT user FROM event UNION SELECT user FROM task UNION SELECT user FROM card) u ORDER BY u.user",
        )?;
        let rows = q.query_map(params![since], |r| {
            let stuck: String = r.get(6)?;
            Ok(json!({ "user": r.get::<_, String>(0)?, "minutes": r.get::<_, u32>(1)?, "reading": r.get::<_, u32>(2)?,
                       "tasks": r.get::<_, u32>(3)?, "known": r.get::<_, u32>(4)?, "cards": r.get::<_, u32>(5)?,
                       "stuck": stuck.lines().collect::<Vec<_>>() }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// True once per ISO week, from Sunday 18:00 local: time for the weekly digest.
    fn digest_due(&self, now: chrono::DateTime<chrono::Local>) -> anyhow::Result<bool> {
        use chrono::{Datelike, Timelike};
        if now.weekday() != chrono::Weekday::Sun || now.hour() < 18 {
            return Ok(false);
        }
        let week = format!("{:?}", now.iso_week());
        let sent: Option<String> = self.0.query_row("SELECT v FROM meta WHERE k = 'digest'", [], |r| r.get(0)).optional()?;
        if sent.as_deref() == Some(&week) {
            return Ok(false);
        }
        self.0.execute("INSERT OR REPLACE INTO meta (k, v) VALUES ('digest', ?1)", params![week])?;
        Ok(true)
    }

    /// Per child and list: cards, how many are mastered (box 4+), due now, and stuck ones.
    fn drill_state(&self, now: i64) -> anyhow::Result<Vec<Value>> {
        let mut q = self.0.prepare(
            "SELECT user, list, COUNT(*), SUM(box >= 4), SUM(due <= ?1),
                    COALESCE(GROUP_CONCAT(CASE WHEN wrong >= 3 AND box < 2 THEN front END, char(10)), '')
             FROM card GROUP BY user, list ORDER BY user, list",
        )?;
        let rows = q.query_map(params![now], |r| {
            let stuck: String = r.get(5)?;
            Ok(json!({ "user": r.get::<_, String>(0)?, "list": r.get::<_, String>(1)?, "cards": r.get::<_, u32>(2)?,
                       "mastered": r.get::<_, u32>(3)?, "due": r.get::<_, u32>(4)?,
                       "stuck": stuck.lines().collect::<Vec<_>>() }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Everything the phone shows: tasks, today's learning log, minutes per child today, drill lists.
    fn state(&self, day_start: i64, now: i64) -> anyhow::Result<Value> {
        // one line per app and detail: the agent reports a running learning app every 5 minutes
        let mut q = self.0.prepare(
            "SELECT MAX(at) AS last, user, app, kind, SUM(minutes), detail FROM event WHERE at >= ?1
             GROUP BY user, app, kind, detail ORDER BY last DESC LIMIT 50",
        )?;
        let log: Vec<Value> = q
            .query_map(params![day_start], |r| {
                Ok(json!({ "at": r.get::<_, i64>(0)?, "user": r.get::<_, String>(1)?, "app": r.get::<_, String>(2)?,
                           "kind": r.get::<_, String>(3)?, "minutes": r.get::<_, u32>(4)?, "detail": r.get::<_, String>(5)? }))
            })?
            .collect::<Result<_, _>>()?;
        let mut q = self.0.prepare("SELECT user, SUM(minutes) FROM event WHERE at >= ?1 GROUP BY user")?;
        let minutes: serde_json::Map<String, Value> =
            q.query_map(params![day_start], |r| Ok((r.get::<_, String>(0)?, Value::from(r.get::<_, u32>(1)?))))?.collect::<Result<_, _>>()?;
        Ok(json!({ "state": { "tasks": self.tasks(None, day_start)?, "log": log, "minutes": minutes, "drill": self.drill_state(now)?,
                               "earn": self.earn_state(day_start)?, "week": self.week(day_start - 6 * 86400)? } }))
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
    Words { user: String, list: String, items: Vec<(String, String)> },
    Droplist { user: String, list: String },
    Earn { user: String, per: u32, gives: u32, cap: u32 },
}

type Shared = Arc<Mutex<Ledger>>;

/// hearthd's Modules1, for Send and Credit.
async fn daemon(bus: &Bus, method: &str, body: &(impl serde::Serialize + zbus::zvariant::DynamicType)) -> zbus::Result<()> {
    bus.call_method(Some("org.hearth.Daemon1"), "/org/hearth/Daemon1", Some("org.hearth.Modules1"), method, body).await?;
    Ok(())
}

/// Credit `user` with what learning earned and isn't paid yet. A failed Credit stays owed and
/// is paid with the next learning logged.
async fn pay_earned(bus: &Bus, ledger: &Shared, user: &str) {
    let owed = ledger.lock().unwrap().owed(user, day_start());
    let minutes = match owed {
        Ok(0) => return,
        Ok(m) => m,
        Err(e) => return warn!("{e:#}: earnings not read"),
    };
    match daemon(bus, "Credit", &(ID, user, minutes * 60, format!("Learning: {minutes} more minutes"))).await {
        Ok(()) => {
            info!(user, minutes, "learning paid");
            if let Err(e) = ledger.lock().unwrap().pay(user, minutes, now()) {
                warn!("{e:#}: payment not recorded");
            }
        }
        Err(e) => warn!(%e, "learning not credited"),
    }
}

/// Sunday evening, once: the week for every child, as a notification on the phones.
// ponytail: checked hourly; a PC that's off all Sunday evening skips that week's digest.
async fn send_digest(bus: &Bus, ledger: &Shared) {
    let week = {
        let l = ledger.lock().unwrap();
        match l.digest_due(chrono::Local::now()) {
            Ok(true) => l.week(day_start() - 6 * 86400),
            Ok(false) => return,
            Err(e) => Err(e),
        }
    };
    match week {
        Ok(w) if !w.is_empty() => {
            if let Err(e) = daemon(bus, "Send", &(ID, json!({ "digest": w }).to_string())).await {
                warn!(%e, "weekly digest not sent");
            }
        }
        Ok(_) => {}
        Err(e) => warn!("{e:#}: weekly digest not read"),
    }
}

async fn send_state(bus: &Bus, ledger: &Shared) {
    let state = ledger.lock().unwrap().state(day_start(), now());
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

    /// The caller's drill cards due now, as JSON (see `Ledger::due`).
    async fn drill(&self, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] bus: &Bus) -> fdo::Result<String> {
        let user = caller(&hdr, bus).await?;
        let d = self.ledger.lock().unwrap().due(&user, now()).map_err(|e| fdo::Error::Failed(format!("{e:#}")))?;
        Ok(Value::from(d).to_string())
    }

    /// Check the caller's answer to card `id`: (right, the right answer).
    async fn answer(&self, id: i64, given: String, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] bus: &Bus) -> fdo::Result<(bool, String)> {
        let user = caller(&hdr, bus).await?;
        let a = self.ledger.lock().unwrap().answer(id, &user, &given, now()).map_err(|e| fdo::Error::Failed(format!("{e:#}")))?;
        a.ok_or_else(|| fdo::Error::InvalidArgs("no such card".into()))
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
    let mut hourly = tokio::time::interval(std::time::Duration::from_secs(3600));
    send_state(&bus, &ledger).await; // the phones may have missed changes while it was off

    let dbus = fdo::DBusProxy::new(&bus).await?;
    let mut stream = zbus::MessageStream::from(&bus);
    loop {
        let msg = tokio::select! {
            m = stream.next() => match m { Some(m) => m, None => break },
            _ = hourly.tick() => {
                send_digest(&bus, &ledger).await;
                continue;
            }
        };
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
                    Ok(FromPhone::Words { user, list, items }) => ledger.lock().unwrap().words(&user, &list, &items, now()),
                    Ok(FromPhone::Droplist { user, list }) => ledger.lock().unwrap().drop_list(&user, &list),
                    Ok(FromPhone::Earn { user, per, gives, cap }) => ledger.lock().unwrap().set_earn(&user, per, gives, cap),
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
                pay_earned(&bus, &ledger, &user).await;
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
        l.log(t, "mia", "org.kde.gcompris", "practice", 5, "").unwrap();
        l.log(t, "mia", "org.kde.gcompris", "practice", 5, "").unwrap();
        l.log(day - 1, "mia", "reading", "reading", 30, "yesterday").unwrap();
        let s = l.state(day, t).unwrap();
        assert_eq!(s["state"]["minutes"]["mia"], 30);
        assert_eq!(s["state"]["log"].as_array().unwrap().len(), 2);
        assert!(s["state"]["log"].as_array().unwrap().iter().any(|e| e["app"] == "org.kde.gcompris" && e["minutes"] == 10), "5-minute reports add up");
        assert_eq!(s["state"]["tasks"].as_array().unwrap().len(), 3);

        assert!(matches!(serde_json::from_str::<FromPhone>(r#"{"add":{"user":"mia","text":"x","minutes":5}}"#).unwrap(), FromPhone::Add { .. }));
        assert!(matches!(serde_json::from_str::<FromPhone>(r#"{"del":3}"#).unwrap(), FromPhone::Del(3)));
        assert!(matches!(serde_json::from_str::<FromPhone>(r#"{"get":true}"#).unwrap(), FromPhone::Get(_)));
    }

    #[test]
    fn drill_boxes() {
        let l = Ledger::open(":memory:").unwrap();
        let t = 1_000_000;
        let items = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        l.words("mia", "Spelling 4", &items(&[("necessary", ""), ("rhythm", "")]), t).unwrap();
        l.words("mia", "Times 7", &items(&[("7 × 8", "56")]), t).unwrap();
        assert!(l.words("mia", "x", &[], t).is_err());
        assert!(l.words("mia", "x", &items(&[("a", &"b".repeat(61))]), t).is_err());

        let due = l.due("mia", t).unwrap();
        assert_eq!(due.len(), 3);
        assert!(l.due("leo", t).unwrap().is_empty(), "only the child's own cards");
        let id = |p: &str| due.iter().find(|c| c["prompt"] == p).unwrap()["id"].as_i64().unwrap();
        assert_eq!(due.iter().find(|c| c["prompt"] == "rhythm").unwrap()["look"], true);
        assert_eq!(due.iter().find(|c| c["prompt"] == "7 × 8").unwrap()["look"], false);

        assert_eq!(l.answer(id("7 × 8"), "leo", "56", t).unwrap(), None, "not someone else's card");
        assert_eq!(l.answer(id("7 × 8"), "mia", " 56 ", t).unwrap(), Some((true, "56".into())));
        assert_eq!(l.answer(id("necessary"), "mia", "Necessary", t).unwrap(), Some((true, "necessary".into())), "case ignored");
        for _ in 0..3 {
            assert_eq!(l.answer(id("rhythm"), "mia", "rythm", t).unwrap(), Some((false, "rhythm".into())));
        }
        let left = l.due("mia", t).unwrap();
        assert_eq!(left.len(), 1, "wrong ones stay due");
        assert_eq!(left[0]["prompt"], "rhythm");
        assert_eq!(l.due("mia", t + 86400).unwrap().len(), 3, "right ones back tomorrow");

        // re-sending a list keeps progress; mastered after four right days in a row
        l.words("mia", "Times 7", &items(&[("7 × 8", "56")]), t).unwrap();
        for d in 1..4 {
            l.answer(id("7 × 8"), "mia", "56", t + d * 20 * 86400).unwrap();
        }
        let s = l.state(t, t).unwrap();
        let lists = s["state"]["drill"].as_array().unwrap();
        let spelling = lists.iter().find(|x| x["list"] == "Spelling 4").unwrap();
        assert_eq!(spelling["stuck"], json!(["rhythm"]));
        assert_eq!(spelling["cards"], 2);
        assert_eq!(lists.iter().find(|x| x["list"] == "Times 7").unwrap()["mastered"], 1);

        assert!(matches!(
            serde_json::from_str::<FromPhone>(r#"{"words":{"user":"mia","list":"T","items":[["7 × 8","56"]]}}"#).unwrap(),
            FromPhone::Words { .. }
        ));
        l.drop_list("mia", "Spelling 4").unwrap();
        assert_eq!(l.state(t, t).unwrap()["state"]["drill"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn week_and_digest() {
        use chrono::TimeZone;
        let l = Ledger::open(":memory:").unwrap();
        let t = 1_000_000;
        l.log(t, "mia", "reading", "reading", 20, "").unwrap();
        l.log(t, "mia", "hearth-drill", "drill", 5, "").unwrap();
        l.log(t - 8 * 86400, "mia", "reading", "reading", 99, "last week").unwrap();
        l.add("mia", "Spelling", 0, t).unwrap();
        let id = l.tasks(Some("mia"), 0).unwrap()[0]["id"].as_i64().unwrap();
        l.done(id, "mia", t).unwrap();
        l.words("leo", "Times 7", &[("7 × 8".into(), "56".into())], t).unwrap();
        let c = l.due("leo", t).unwrap()[0]["id"].as_i64().unwrap();
        for _ in 0..3 {
            l.answer(c, "leo", "54", t).unwrap();
        }
        let w = l.week(t - 6 * 86400).unwrap();
        assert_eq!(w.len(), 2);
        assert_eq!(w[1], json!({"user": "mia", "minutes": 25, "reading": 20, "tasks": 1, "known": 0, "cards": 0, "stuck": []}));
        assert_eq!(w[0]["stuck"], json!(["7 × 8"]));

        let sun = chrono::Local.with_ymd_and_hms(2026, 12, 20, 18, 30, 0).unwrap();
        assert!(!l.digest_due(sun - chrono::Duration::hours(1)).unwrap(), "not before 18:00");
        assert!(l.digest_due(sun).unwrap());
        assert!(!l.digest_due(sun + chrono::Duration::hours(1)).unwrap(), "once a week");
        assert!(l.digest_due(sun + chrono::Duration::days(7)).unwrap(), "next week again");
    }

    #[test]
    fn earn_rule() {
        let l = Ledger::open(":memory:").unwrap();
        let (day, t) = (1_000_000, 1_000_100);
        l.log(t, "mia", "hearth-drill", "drill", 25, "").unwrap();
        assert_eq!(l.owed("mia", day).unwrap(), 0, "no rule, nothing earned");
        assert!(l.set_earn("mia", 10, 5, 61).is_err());
        l.set_earn("mia", 10, 5, 15).unwrap();
        assert_eq!(l.owed("mia", day).unwrap(), 10, "25 min = 2 whole blocks of 10");
        l.pay("mia", 10, t).unwrap();
        assert_eq!(l.owed("mia", day).unwrap(), 0);
        l.log(t, "mia", "reading", "reading", 200, "").unwrap();
        assert_eq!(l.owed("mia", day).unwrap(), 5, "capped at 15 a day");
        assert_eq!(l.owed("mia", day + 86400).unwrap(), 0, "a new day starts from zero");
        assert_eq!(l.state(day, t).unwrap()["state"]["earn"]["mia"]["today"], 10);
        l.set_earn("mia", 0, 0, 0).unwrap();
        assert_eq!(l.owed("mia", day).unwrap(), 0, "off");
        assert!(matches!(
            serde_json::from_str::<FromPhone>(r#"{"earn":{"user":"mia","per":10,"gives":10,"cap":30}}"#).unwrap(),
            FromPhone::Earn { .. }
        ));
    }
}
