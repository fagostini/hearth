//! What the Flutter app can call. Thin wrappers over hearth_core::client. Dart passes
//! the pairing file's path (app-private storage) and the 32-byte key that encrypts it,
//! which Dart keeps in the platform keystore (Android Keystore, iOS Keychain, libsecret).
use crate::frb_generated::StreamSink;
use hearth_core::{client, Body};

// Plain copies of hearth_core's types for Dart (flutter_rust_bridge generates classes
// for types defined here).
use std::path::Path;

/// One child's status as the PC reported it.
pub struct Kid {
    pub user: String,
    pub used_s: i64,
    /// -1 = no limit.
    pub left_s: i64,
    pub over: bool,
    /// Over because it's outside the allowed hours (not the daily limit).
    pub hours: bool,
    /// Over because a parent locked it for today.
    pub parent: bool,
    /// Time used up; only the always-allowed apps stay open.
    pub allowed: bool,
    /// Blocklist sites looked up today, most often first (at most 10), and how many in all.
    pub blocked: Vec<String>,
    pub blocked_n: u32,
    /// Teen mode (protocol 10): limits only warn; the PC sends totals only.
    pub teen: bool,
    /// AI chat services used today (protocol 11): names only, never what was said.
    pub ai: Vec<String>,
}

/// A Steam game (id "steam:" plus its AppId), or a desktop app (its app ID).
pub struct Game {
    pub id: String,
    pub name: String,
}

/// One parent action on the PC (protocol 8); see hearth_core::AuditEntry.
pub struct AuditItem {
    pub at: i64,
    pub who: String,
    pub kind: String,
    pub user: String,
    pub n: u32,
}

pub struct Rules {
    pub user: String,
    pub school_minutes: u32,
    pub weekend_minutes: u32,
    pub school_window: Option<String>,
    pub weekend_window: Option<String>,
    pub apps: Vec<AppRule>,
    pub web: Option<WebRule>,
    /// Apps that stay open once the daily time is used up (protocol 4).
    pub allowed: Vec<String>,
    /// Only `allowed` apps run, all day (protocol 7).
    pub apps_only: bool,
    /// The child's installed Steam games (protocol 9), to offer as apps to limit.
    pub games: Vec<Game>,
    /// Teen mode (protocol 10).
    pub teen: bool,
    /// "YYYY-MM": teen mode switches itself on from that month; "" = none.
    pub teen_from: String,
    /// The web rule from before filtering was switched off (the PC keeps it), to restore.
    pub web_off: Option<WebRule>,
    /// A rule per weekday, Monday first (protocol 12): seven, or none for school days and
    /// weekends only.
    pub days: Vec<DayRule>,
    /// What the family calls the child (protocol 12); "" = the account name.
    pub name: String,
}

pub struct DayRule {
    pub minutes: u32,
    pub window: Option<String>,
}

pub struct AppRule {
    pub app: String,
    /// 0 = blocked.
    pub minutes: u32,
}

pub struct WebRule {
    pub safesearch: bool,
    pub block: Vec<String>,
    /// Ready-made lists: "adult", "gambling", "social", "malware" (protocol 6).
    pub categories: Vec<String>,
    /// Allowlist mode: only `allow` sites resolve (protocol 7).
    pub allow_only: bool,
    pub allow: Vec<String>,
}

pub struct DayUse {
    pub date: String,
    pub used_s: i64,
    pub extra_s: i64,
    pub limit_s: i64,
}

pub struct AppUse {
    pub app: String,
    pub seconds: i64,
}

pub struct ChildHistory {
    pub user: String,
    pub days: Vec<DayUse>,
    pub apps: Vec<AppUse>,
}

impl From<hearth_core::Rules> for Rules {
    fn from(r: hearth_core::Rules) -> Self {
        Self {
            user: r.user,
            school_minutes: r.school_minutes,
            weekend_minutes: r.weekend_minutes,
            school_window: r.school_window,
            weekend_window: r.weekend_window,
            apps: r.apps.into_iter().map(|a| AppRule { app: a.app, minutes: a.minutes }).collect(),
            web: r.web.map(WebRule::from),
            web_off: r.web_off.map(WebRule::from),
            allowed: r.allowed.unwrap_or_default(),
            apps_only: r.apps_only.unwrap_or(false),
            games: r.games.unwrap_or_default().into_iter().map(|g| Game { id: g.id, name: g.name }).collect(),
            teen: r.teen.unwrap_or(false),
            teen_from: r.teen_from.unwrap_or_default(),
            days: r.days.unwrap_or_default().into_iter().map(|d| DayRule { minutes: d.minutes, window: d.window }).collect(),
            name: r.name.unwrap_or_default(),
        }
    }
}

impl From<Rules> for hearth_core::Rules {
    fn from(r: Rules) -> Self {
        Self {
            user: r.user,
            school_minutes: r.school_minutes,
            weekend_minutes: r.weekend_minutes,
            school_window: r.school_window,
            weekend_window: r.weekend_window,
            apps: r.apps.into_iter().map(|a| hearth_core::AppRule { app: a.app, minutes: a.minutes }).collect(),
            web: r.web.map(|w| hearth_core::WebRule {
                safesearch: w.safesearch,
                block: w.block,
                categories: Some(w.categories),
                allow_only: Some(w.allow_only),
                allow: Some(w.allow),
            }),
            allowed: Some(r.allowed),
            apps_only: Some(r.apps_only),
            games: None, // the PC's list, not sent back
            teen: Some(r.teen),
            teen_from: Some(r.teen_from),
            web_off: None, // the PC's copy, not sent back
            days: Some(r.days.into_iter().map(|d| hearth_core::DayRule { minutes: d.minutes, window: d.window }).collect()),
            name: Some(r.name),
        }
    }
}

impl From<hearth_core::WebRule> for WebRule {
    fn from(w: hearth_core::WebRule) -> Self {
        Self {
            safesearch: w.safesearch,
            block: w.block,
            categories: w.categories.unwrap_or_default(),
            allow_only: w.allow_only.unwrap_or(false),
            allow: w.allow.unwrap_or_default(),
        }
    }
}

pub enum Msg {
    Status { children: Vec<Kid> },
    Request { id: String, user: String, minutes: u32, reason: String },
    History { children: Vec<ChildHistory> },
    Rules { children: Vec<Rules> },
    /// Something the PC wants the parent to read (e.g. why a change was refused).
    Notice { text: String },
    /// A child seems to be getting around the rules (protocol 5).
    Alert { user: String, kind: String, app: String },
    /// Parent actions, newest first (protocol 8). `new`: just done on another phone or at
    /// the PC; else the answer to `request_audit`.
    Audit { entries: Vec<AuditItem>, fresh: bool },
    /// Desktop apps on the PC that `user` could be limited in (protocol 12), in parts:
    /// `part` counts from 0, `more` says another follows.
    Apps { user: String, part: u16, more: bool, apps: Vec<Game> },
    /// The PC's answer to `hello`: its protocol version and the modules it has.
    Hello { proto: u16, caps: Vec<String> },
    /// A module's message; `payload` is JSON.
    Module { id: String, v: u16, payload: String },
    /// Connected to the relay again.
    Online,
    /// Can't reach the relay; retrying.
    Problem { text: String },
}

fn key(k: &[u8]) -> anyhow::Result<client::StateKey> {
    k.try_into().map_err(|_| anyhow::anyhow!("state key must be 32 bytes"))
}

#[flutter_rust_bridge::frb(sync)]
pub fn is_paired(state_path: String, state_key: Vec<u8>) -> bool {
    key(&state_key).is_ok_and(|k| client::is_paired(Path::new(&state_path), Some(&k)))
}

pub fn pair(state_path: String, state_key: Vec<u8>, qr: String, phone_name: String) -> anyhow::Result<()> {
    client::pair(Path::new(&state_path), Some(&key(&state_key)?), &qr, &phone_name)
}

/// Tell the PC which protocol version and modules (`caps`, e.g. "learning.v1") this app
/// understands. The PC answers with its own (`Msg::Hello`); an older PC doesn't answer,
/// which means protocol 1.
pub fn hello(state_path: String, state_key: Vec<u8>, caps: Vec<String>) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::Hello { proto: hearth_core::PROTO, caps })
}

/// Send a module's message to the PC. `payload` is JSON.
pub fn send_module(state_path: String, state_key: Vec<u8>, id: String, v: u16, payload: String) -> anyhow::Result<()> {
    let payload = serde_json::from_str(&payload)?;
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::Module { id, v, payload })
}

pub fn request_status(state_path: String, state_key: Vec<u8>) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::GetStatus)
}

pub fn request_history(state_path: String, state_key: Vec<u8>) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::GetHistory)
}

pub fn request_audit(state_path: String, state_key: Vec<u8>) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::GetAudit)
}

/// Ask which desktop apps `user` has on the PC (protocol 12); answered with `Msg::Apps`.
pub fn request_apps(state_path: String, state_key: Vec<u8>, user: String) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::GetApps { user })
}

pub fn request_rules(state_path: String, state_key: Vec<u8>) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::GetRules)
}

pub fn set_rules(state_path: String, state_key: Vec<u8>, rules: Rules) -> anyhow::Result<()> {
    // A long block list doesn't fit one relay message.
    let k = key(&state_key)?;
    hearth_core::parts(Body::SetRules { rules: rules.into() }).into_iter().try_for_each(|b| client::send(Path::new(&state_path), Some(&k), b))
}

/// Lock a child for the rest of today, or lift that lock (protocol 3).
pub fn lock(state_path: String, state_key: Vec<u8>, user: String, on: bool) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::Lock { user, on })
}

/// Extra time today without a request (protocol 3).
pub fn grant(state_path: String, state_key: Vec<u8>, user: String, minutes: u32) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::Grant { user, minutes })
}

pub fn answer(state_path: String, state_key: Vec<u8>, id: String, approve: bool, minutes: u32) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::ExtensionReply { id, approve, minutes })
}

/// Stream of messages from the PC. Runs until the Dart side stops listening.
/// The PC's last status, rules, week and hello, kept (encrypted like the pairing) so the
/// app shows them, with their age, while the PC can't be reached.
fn cache_path(state_path: &str) -> String {
    format!("{state_path}.cache")
}

fn remember(state_path: &str, k: &client::StateKey, body: &Body) {
    let slot = match body {
        Body::Status { .. } => "status",
        Body::Rules { .. } => "rules",
        Body::History { .. } => "history",
        Body::Hello { .. } => "hello",
        _ => return,
    };
    let path = cache_path(state_path);
    let mut c: serde_json::Map<String, serde_json::Value> = client::load_file(Path::new(&path), Some(k)).unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if slot == "status" {
        c.insert("at".into(), now.into());
    }
    c.insert(slot.into(), serde_json::to_value(body).unwrap_or_default());
    let _ = client::save_file(Path::new(&path), Some(k), &c);
}

/// What `remember` kept: when the last status came (unix seconds, 0 = never) and the messages.
pub struct Cached {
    pub at: i64,
    pub msgs: Vec<Msg>,
}

pub fn cached(state_path: String, state_key: Vec<u8>) -> anyhow::Result<Cached> {
    let c: serde_json::Map<String, serde_json::Value> = client::load_file(Path::new(&cache_path(&state_path)), Some(&key(&state_key)?)).unwrap_or_default();
    let msgs = ["hello", "rules", "history", "status"]
        .iter()
        .filter_map(|s| c.get(*s).cloned())
        .filter_map(|v| serde_json::from_value::<Body>(v).ok())
        .filter_map(to_msg)
        .collect();
    Ok(Cached { at: c.get("at").and_then(|v| v.as_i64()).unwrap_or(0), msgs })
}

/// Forget it (after pairing with a possibly different PC).
pub fn forget_cache(state_path: String) {
    let _ = std::fs::remove_file(cache_path(&state_path));
}

/// Runs on a thread of its own, not the bridge's small worker pool: it blocks for as long
/// as the stream is open, and one per PC on every resume would starve every other call.
pub fn listen(state_path: String, state_key: Vec<u8>, sink: StreamSink<Msg>) -> anyhow::Result<()> {
    let k = key(&state_key)?;
    std::thread::spawn(move || listen_on(state_path, k, sink));
    Ok(())
}

fn listen_on(state_path: String, k: client::StateKey, sink: StreamSink<Msg>) -> anyhow::Result<()> {
    let sink = &sink;
    client::listen(
        Path::new(&state_path),
        Some(&k),
        |body| {
            let Some(body) = hearth_core::join(&state_path, body) else { return true };
            // The PC changed topic (a phone was unpaired): follow it, nothing to show.
            if hearth_core::follow_topic(Path::new(&state_path), Some(&k), &body) {
                return true;
            }
            remember(&state_path, &k, &body);
            match to_msg(body) {
                Some(msg) => sink.add(msg).is_ok(), // false once Dart has cancelled the stream
                None => true,
            }
        },
        // Dart cancels on every resume: stop here too, or this loop retries forever.
        |link| {
            sink.add(match link {
                None => Msg::Online,
                Some(text) => Msg::Problem { text },
            })
            .is_ok()
        },
    )
}

/// PC-to-phone messages the app shows; phone-to-PC ones (our own) give None.
fn to_msg(body: Body) -> Option<Msg> {
    Some(match body {
                Body::Status { children } => Msg::Status {
                    children: children
                        .into_iter()
                        .map(|c| Kid { over: c.state == "over", hours: c.reason == "hours", parent: c.reason == "parent", allowed: c.reason == "allowed", blocked: c.blocked, blocked_n: c.blocked_n, teen: c.teen, ai: c.ai, user: c.user, used_s: c.used_s, left_s: c.left_s })
                        .collect(),
                },
                Body::ExtensionRequest { id, user, minutes, reason } => Msg::Request { id, user, minutes, reason },
                Body::History { children } => Msg::History {
                    children: children
                        .into_iter()
                        .map(|c| ChildHistory {
                            user: c.user,
                            days: c.days.into_iter().map(|d| DayUse { date: d.date, used_s: d.used_s, extra_s: d.extra_s, limit_s: d.limit_s }).collect(),
                            apps: c.apps.into_iter().map(|a| AppUse { app: a.app, seconds: a.seconds }).collect(),
                        })
                        .collect(),
                },
                Body::Rules { children } => Msg::Rules { children: children.into_iter().map(Rules::from).collect() },
                Body::Notice { text } => Msg::Notice { text },
                Body::Alert { user, kind, app } => Msg::Alert { user, kind, app },
                Body::Audit { entries, new } => Msg::Audit {
                    entries: entries.into_iter().map(|e| AuditItem { at: e.at, who: e.who, kind: e.kind, user: e.user, n: e.n }).collect(),
                    fresh: new,
                },
                Body::Hello { proto, caps } => Msg::Hello { proto, caps },
                Body::Module { id, v, payload } => Msg::Module { id, v, payload: payload.to_string() },
                Body::Apps { user, part, more, apps } => Msg::Apps { user, part, more, apps: apps.into_iter().map(|g| Game { id: g.id, name: g.name }).collect() },
        _ => return None,
    })
}

pub fn set_push(state_path: String, state_key: Vec<u8>, endpoint: Option<String>) -> anyhow::Result<()> {
    client::send(Path::new(&state_path), Some(&key(&state_key)?), Body::SetPush { endpoint })
}

/// Decrypt a message that arrived by push while the app was closed.
pub fn open_push(state_path: String, state_key: Vec<u8>, payload: Vec<u8>) -> anyhow::Result<Option<Msg>> {
    let k = key(&state_key)?;
    let body = client::open_push(Path::new(&state_path), Some(&k), &payload)?;
    let Some(body) = hearth_core::join(&state_path, body) else { return Ok(None) };
    hearth_core::follow_topic(Path::new(&state_path), Some(&k), &body);
    Ok(to_msg(body))
}

/// What the PC sent since the app last heard from the relay (hourly background check).
pub fn poll(state_path: String, state_key: Vec<u8>) -> anyhow::Result<Vec<Msg>> {
    let k = key(&state_key)?;
    let bodies: Vec<Body> = client::poll(Path::new(&state_path), Some(&k))?;
    let bodies: Vec<Body> = bodies.into_iter().filter_map(|b| hearth_core::join(&state_path, b)).collect();
    for b in &bodies {
        hearth_core::follow_topic(Path::new(&state_path), Some(&k), b);
    }
    Ok(bodies.into_iter().filter_map(to_msg).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_keeps_the_last_status_encrypted() {
        let dir = std::env::temp_dir().join(format!("hearth-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("pairing.bin").to_string_lossy().into_owned();
        let k = [7u8; 32];
        let status = |used| Body::Status { children: vec![hearth_core::ChildStatus { user: "mia".into(), used_s: used, ..Default::default() }] };
        remember(&state, &k, &status(60));
        remember(&state, &k, &status(120));
        remember(&state, &k, &Body::GetStatus); // not kept
        let c = cached(state.clone(), k.to_vec()).unwrap();
        assert!(c.at > 0);
        assert!(matches!(&c.msgs[..], [Msg::Status { children }] if children[0].used_s == 120));
        assert!(!std::fs::read(cache_path(&state)).unwrap().windows(3).any(|w| w == b"mia"), "encrypted");
        assert!(cached(state.clone(), [8u8; 32].to_vec()).unwrap().msgs.is_empty(), "wrong key: nothing");
        forget_cache(state.clone());
        assert!(cached(state, k.to_vec()).unwrap().msgs.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
