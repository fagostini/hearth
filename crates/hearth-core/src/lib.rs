//! hearth-core: what the PC (hearthd) and the parent's phone app share: Hearth's message
//! types (`Body`) and protocol version. The crypto, pairing and relay client live in
//! relay-core (shared with Trimtab and Fireside) and are re-exported here, so
//! `hearth_core::Channel` etc. keep working.
pub use relay_core::*;

use serde::{Deserialize, Serialize};

/// Message protocol version, sent in `Body::Hello`. 1 = before Hello existed (a peer that
/// never sends Hello is version 1 and understands none of the variants added since).
/// 2 = Hello, Module. 3 = Lock, Grant. 4 = Rules.allowed. 5 = Alert. 6 = WebRule.categories.
/// 7 = allowlist mode (Rules.apps_only, WebRule.allow_only / allow). 8 = GetAudit, Audit.
/// 9 = Steam games: "steam:<AppId>" and "games" app IDs, Rules.games. 10 = teen mode.
/// 11 = AI chat services. 12 = Rules.days / name, GetApps / Apps, Topic, Part.
pub const PROTO: u16 = 12;

/// Ready-made blocklists a WebRule can turn on, by name.
pub const CATEGORIES: &[&str] = &["adult", "gambling", "social", "malware", "ai"];

// ---------- messages ----------

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct ChildStatus {
    pub user: String,
    /// Seconds used today and left today (-1 = no limit).
    pub used_s: i64,
    pub left_s: i64,
    /// "ok" or "over".
    pub state: String,
    /// Why "over": "limit" (daily time used up), "hours" (outside the allowed hours) or
    /// "parent" (a parent locked it for today) or "allowed" (time used up, only the
    /// always-allowed apps stay open). Empty from older PCs.
    #[serde(default)]
    pub reason: String,
    /// Sites from the child's blocklist looked up today, most often first (at most 10), and
    /// how many different ones in all. Empty from older PCs.
    #[serde(default)]
    pub blocked: Vec<String>,
    #[serde(default)]
    pub blocked_n: u32,
    /// Teen mode: the PC sends totals only (no site names; History has no apps).
    #[serde(default)]
    pub teen: bool,
    /// AI chat services looked up today (their main domain, e.g. "chatgpt.com"): which ones,
    /// never what was said. Empty from older PCs, and in teen mode.
    #[serde(default)]
    pub ai: Vec<String>,
}

/// A child's rules as the app edits them. "School days" are Monday to Friday.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Rules {
    pub user: String,
    pub school_minutes: u32,
    pub weekend_minutes: u32,
    /// "HH:MM-HH:MM", same day. None = any time.
    pub school_window: Option<String>,
    pub weekend_window: Option<String>,
    pub apps: Vec<AppRule>,
    /// None = no web filtering for this child.
    pub web: Option<WebRule>,
    /// Desktop app IDs that stay open once the daily time is used up: everything else closes
    /// instead of the screen locking. None from older phones, which don't know the field:
    /// the PC then keeps what it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed: Option<Vec<String>>,
    /// Only the `allowed` apps run, all day (not just once time is up). None: older phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apps_only: Option<bool>,
    /// PC -> phone only: the child's installed Steam games, so the phone can offer them as
    /// apps to limit ("steam:<AppId>"; "games" = all of them together). Ignored on SetRules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub games: Option<Vec<Game>>,
    /// Teen mode: the daily and per-app limits only warn (the teen sets their own daily goal),
    /// allowed hours and a parent's lock still lock, and the phone sees totals only. None:
    /// older phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teen: Option<bool>,
    /// "YYYY-MM": from that month teen mode switches itself on, once (the PC then clears
    /// this, so a parent can switch it off again). "" = none. None: older phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teen_from: Option<String>,
    /// PC -> phone: the web rule as it was when filtering was switched off, so switching it
    /// back on brings back the blocked sites and lists, from any phone. The PC fills this in
    /// itself (see `keep_unknown`); what a phone sends is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_off: Option<WebRule>,
    /// A rule per weekday, Monday first (protocol 12): seven entries replace the school
    /// day / weekend fields above, which the phone still fills in (from Monday and Saturday)
    /// for older peers. Empty: school days and weekends only. None: older phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<Vec<DayRule>>,
    /// What the family calls the child ("Mia" for the account "mia2014"), the same on every
    /// phone (protocol 12). "" = none. None: older phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One weekday's rule.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct DayRule {
    pub minutes: u32,
    /// "HH:MM-HH:MM", same day. None = any time.
    pub window: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Game {
    /// "steam:<AppId>", or a desktop app ID in `Body::Apps`.
    pub id: String,
    pub name: String,
}

impl Rules {
    /// Fill in what an older phone left out (it doesn't know those fields) from `old`, so
    /// saving rules there doesn't wipe them.
    pub fn keep_unknown(&mut self, old: &Rules) {
        self.allowed = self.allowed.take().or_else(|| old.allowed.clone());
        self.apps_only = self.apps_only.or(old.apps_only);
        self.teen = self.teen.or(old.teen);
        self.teen_from = self.teen_from.take().or_else(|| old.teen_from.clone());
        self.name = self.name.take().or_else(|| old.name.clone());
        // An older phone knows school days and weekends only. Unchanged there: the per-day
        // rules stay. Changed there: that edit wins, or it would seem to do nothing.
        let same = (self.school_minutes, self.weekend_minutes, &self.school_window, &self.weekend_window)
            == (old.school_minutes, old.weekend_minutes, &old.school_window, &old.weekend_window);
        if self.days.is_none() && same {
            self.days = old.days.clone();
        }
        if let Some(w) = self.web.as_mut() {
            let o = old.web.as_ref();
            w.categories = w.categories.take().or_else(|| o.and_then(|o| o.categories.clone()));
            w.allow_only = w.allow_only.or(o.and_then(|o| o.allow_only));
            w.allow = w.allow.take().or_else(|| o.and_then(|o| o.allow.clone()));
        }
        // Filtering on: nothing to keep. Switched off now: keep what was on. Still off: keep
        // what was kept.
        self.web_off = match (&self.web, &old.web) {
            (Some(_), _) => None,
            (None, Some(w)) => Some(w.clone()),
            (None, None) => old.web_off.clone(),
        };
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AppRule {
    /// Desktop app ID, e.g. "org.kde.konsole" or "firefox_firefox".
    pub app: String,
    /// Daily minutes; 0 = blocked.
    pub minutes: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct WebRule {
    pub safesearch: bool,
    pub block: Vec<String>,
    /// Ready-made lists on top of `block` (names from CATEGORIES). None from older phones,
    /// which don't know the field: the PC then keeps what it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<String>>,
    /// Allowlist mode: only sites in `allow` (and everything under them) resolve. None:
    /// older phone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
}

/// One parent action on the PC. The phone words it from `kind`: "approved" / "grant" /
/// "pin" (`n` minutes), "declined", "lock", "unlock", "rules", "pinfail"; others: a generic line.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AuditEntry {
    /// Unix seconds.
    pub at: i64,
    /// The phone's name, "PC" (`sudo hearthd …`) or "PIN" (the parent PIN at the PC).
    pub who: String,
    pub kind: String,
    pub user: String,
    #[serde(default)]
    pub n: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct DayUse {
    /// "YYYY-MM-DD", oldest first.
    pub date: String,
    pub used_s: i64,
    /// Extra time a parent approved that day.
    pub extra_s: i64,
    /// The day's limit from the rules (without extra time); 0 = no screen time at all.
    pub limit_s: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AppUse {
    pub app: String,
    pub seconds: i64,
}

/// What a child's phone enforces. App names are as the phone reports them ("YouTube"); in the
/// child's Rules they're the "phone:<name>" entries of `apps` and `allowed`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct KidRules {
    /// Changes whenever anything below does.
    pub version: String,
    /// Daily minutes per app; 0 = blocked.
    pub apps: Vec<AppRule>,
    /// Apps that stay usable outside the allowed hours.
    pub allowed: Vec<String>,
    /// Allowed hours per weekday, Monday first: "HH:MM-HH:MM", or None = any time.
    pub hours: Vec<Option<String>>,
    /// Teen mode: nothing is blocked.
    pub teen: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct ChildHistory {
    pub user: String,
    /// Last 7 days including today.
    pub days: Vec<DayUse>,
    /// Time open per limited app over those days, most used first.
    pub apps: Vec<AppUse>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
// ponytail: a few hundred bytes per message, sent a few times a minute; Box if that changes.
#[allow(clippy::large_enum_variant)]
pub enum Body {
    /// PC -> phone: current state of every child.
    Status { children: Vec<ChildStatus> },
    /// PC -> phone: a child asks for more time.
    ExtensionRequest { id: String, user: String, minutes: u32, reason: String },
    /// Phone -> PC: the parent's answer. `minutes` may differ from what was asked.
    ExtensionReply { id: String, approve: bool, minutes: u32 },
    /// Phone -> PC: send a fresh Status.
    GetStatus,
    /// Phone -> PC: send History.
    GetHistory,
    /// PC -> phone: the last 7 days per child.
    History { children: Vec<ChildHistory> },
    /// Phone -> PC (protocol 8): send the audit list.
    GetAudit,
    /// PC -> phone (protocol 8): parent actions, newest first. `new`: it just happened (sent
    /// to the other phones, so a second parent hears about it); else the answer to GetAudit.
    Audit { entries: Vec<AuditEntry>, new: bool },
    /// Phone -> PC: send Rules.
    GetRules,
    /// PC -> phone: every child's current rules (also the answer to SetRules).
    Rules { children: Vec<Rules> },
    /// Phone -> PC: replace one child's rules.
    SetRules { rules: Rules },
    /// PC -> phone: something the parent should read, e.g. why a change was refused.
    Notice { text: String },
    /// Phone -> PC: where to send wake-ups while the app is closed (a UnifiedPush
    /// endpoint URL), or None to stop. The PC posts the same sealed envelopes there.
    SetPush { endpoint: Option<String> },
    /// Both ways. The phone sends it when it (re)connects; the PC answers with its own.
    /// `caps` names the modules this side has, e.g. "learning.v1". Send a peer only what
    /// its Hello says it understands: older peers drop unknown variants without a word.
    Hello { proto: u16, caps: Vec<String> },
    /// Both ways: a module's own message. hearth-core never looks inside `payload`; the
    /// module's crate defines it. Only sent to a peer whose `caps` list `id`.
    Module { id: String, v: u16, payload: serde_json::Value },
    /// PC -> phone (protocol 5): a child seems to be getting around the rules. The phone
    /// words it from `kind` ("reopen", "elsewhere", "linger", "clock", "pin" with the minutes
    /// in `app`, "pinfail", "phone_limits": app limits switched off on the child's phone, "phone_quiet": no report from
    /// it for 6 hours;
    /// others: a generic line) and `app` (a desktop app ID, or empty).
    /// Tamper alerts go out once per kind and app a day; "pin" every time.
    Alert { user: String, kind: String, app: String },
    /// Phone -> PC (protocol 3): lock a child for the rest of today (`on`), or lift that lock.
    Lock { user: String, on: bool },
    /// Phone -> PC (protocol 3): extra time for a child today, without a request.
    Grant { user: String, minutes: u32 },
    /// Child's phone (Hearth Kid) -> PC: time per app on that phone for `day` ("YYYY-MM-DD"),
    /// the totals so far. Only a device paired with `hearthd pair --child` may send it; the PC
    /// sets `user` from the pairing, whatever the phone wrote. Never sent to parents' phones.
    /// `rules`: the `version` of the KidRules the phone has ("" = none); the PC sends newer ones.
    DeviceUsage {
        user: String,
        day: String,
        apps: Vec<AppUse>,
        #[serde(default)]
        rules: String,
        /// Hearth Kid's app limits are switched off on the phone (Accessibility).
        #[serde(default)]
        limits_off: bool,
    },
    /// PC -> child's phone: the rules that apply on that phone. Sent when its `version`
    /// differs from what the phone's last report said it has. Never sent to parents' phones.
    KidRules { rules: KidRules },
    /// Protocol 12. PC -> phone: the relay topic changed (a phone was unpaired); listen and
    /// send there from now on. Phone -> PC: "I'm there". A peer that never answers (older
    /// app, a child's phone) is still served on the topic it has.
    Topic { topic: String },
    /// Phone -> PC (protocol 12): which desktop apps could `user` be limited in?
    GetApps { user: String },
    /// PC -> phone (protocol 12): the answer, in parts small enough for the relay (`part`
    /// counts from 0; `more`: another follows). App ID and name, sorted by name.
    Apps { user: String, part: u16, more: bool, apps: Vec<Game> },
    /// Both ways (protocol 12): a slice of a message too long for the relay (see `parts`).
    /// `id` names the whole message, `part` counts from 0, `of` is how many there are;
    /// `data` is that slice of its JSON. An older peer ignores these, and so misses a
    /// message it could never have received in one piece either.
    Part { id: String, part: u16, of: u16, data: String },
    /// A variant this build doesn't know (sent by a newer peer). Ignore it.
    #[serde(other)]
    Unknown,
}

/// The relay (ntfy) takes 4096 bytes a message; longer ones become attachments nobody
/// opens. A body whose JSON is at most this long fits once sealed (see the test).
const WHOLE: usize = 2600;
/// JSON-escaped bytes of the original in one `Part`.
const SLICE: usize = 2400;
/// The most parts a message may have (about 300 kB), and half-received messages kept.
const MOST_PARTS: usize = 128;
const KEPT: usize = 8;

/// `body` as the messages to send: itself, or `Part`s when it's too long for the relay.
pub fn parts(body: Body) -> Vec<Body> {
    let json = serde_json::to_string(&body).unwrap_or_default();
    if json.len() <= WHOLE {
        return vec![body];
    }
    // Cut where the slice, escaped again inside the Part's JSON, stays within SLICE.
    let (mut slices, mut room) = (vec![String::new()], SLICE);
    for c in json.chars() {
        let cost = match c {
            '"' | '\\' => 2,
            c if c.is_control() => 6,
            c => c.len_utf8(),
        };
        if cost > room {
            slices.push(String::new());
            room = SLICE;
        }
        room -= cost;
        slices.last_mut().expect("never empty").push(c);
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    json.hash(&mut h);
    let (id, of) = (format!("{:016x}", h.finish()), slices.len() as u16);
    slices.into_iter().enumerate().map(|(i, data)| Body::Part { id: id.clone(), part: i as u16, of, data }).collect()
}

/// Half-received messages: (sender, id, slices so far).
type Halves = Vec<(String, String, Vec<Option<String>>)>;
static HALVES: std::sync::Mutex<Halves> = std::sync::Mutex::new(Vec::new());

/// The other end of `parts`, for every opened message from `from`: the message itself,
/// the whole message once its last `Part` is in (in any order), or None while parts are
/// missing. Parts come sealed like everything else, so only a paired peer can send them.
pub fn join(from: &str, body: Body) -> Option<Body> {
    let Body::Part { id, part, of, data } = body else { return Some(body) };
    let (part, of) = (part as usize, of as usize);
    if of == 0 || of > MOST_PARTS || part >= of || data.len() > SLICE {
        return None;
    }
    let mut all = HALVES.lock().unwrap();
    let i = match all.iter().position(|(f, d, got)| f == from && *d == id && got.len() == of) {
        Some(i) => i,
        None => {
            if all.len() >= KEPT {
                all.remove(0); // the oldest never finished
            }
            all.push((from.to_string(), id, vec![None; of]));
            all.len() - 1
        }
    };
    all[i].2[part] = Some(data);
    if all[i].2.iter().any(Option::is_none) {
        return None;
    }
    let json: String = all.remove(i).2.into_iter().flatten().collect();
    // Never a Part inside a Part.
    serde_json::from_str(&json).ok().filter(|b| !matches!(b, Body::Part { .. }))
}

/// For the phone apps, on every message from the PC: when it says the topic changed, move
/// there and tell the PC so. True if `body` was that message.
#[cfg(feature = "client")]
pub fn follow_topic(path: &std::path::Path, key: Option<&client::StateKey>, body: &Body) -> bool {
    let Body::Topic { topic } = body else { return false };
    // An odd name is refused; a failed answer is made up for at the next Hello or report.
    if client::set_topic(path, key, topic).is_ok() {
        let _ = client::send(path, key, Body::Topic { topic: topic.clone() });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_messages_in_parts() {
        let (pc, phone, mut pc_peer, mut phone_peer) = paired();
        // The longest rules the PC accepts, full of characters that grow when escaped.
        let web = WebRule { block: (0..2000).map(|i| format!("site-{i}.example.com")).collect(), ..Default::default() };
        let big = Body::Rules { children: vec![Rules { user: "mia".into(), name: Some("\"\\\u{1}é".repeat(10)), web: Some(web), ..Default::default() }] };
        let sent = parts(big.clone());
        assert!(sent.len() > 10 && sent.len() <= MOST_PARTS);
        // Every part fits the relay once sealed, and so does the longest unsplit message.
        let unsplit = Body::Notice { text: "\"".repeat((WHOLE - 30) / 2) };
        assert_eq!(parts(unsplit.clone()), vec![unsplit.clone()]);
        for b in sent.iter().chain([&unsplit]) {
            let wire = Channel::new(&pc, &mut pc_peer).unwrap().seal(b.clone(), 1).unwrap();
            assert!(wire.len() <= 4096, "{} bytes", wire.len());
            assert_eq!(&Channel::new(&phone, &mut phone_peer).unwrap().open::<Body>(&wire).unwrap(), b);
        }
        // Whole again in any order, once; a short message passes straight through.
        let mut got: Vec<Body> = sent.iter().rev().filter_map(|b| join("pc", b.clone())).collect();
        assert_eq!(got.pop(), Some(big));
        assert!(got.is_empty());
        assert_eq!(join("pc", Body::GetRules), Some(Body::GetRules));
        // Nonsense is dropped: a part past the end, and parts from another sender don't mix.
        assert_eq!(join("pc", Body::Part { id: "x".into(), part: 2, of: 2, data: String::new() }), None);
        assert_eq!(join("a", sent[0].clone()), None);
        assert!(sent[1..].iter().all(|b| join("b", b.clone()).is_none()));
    }

    fn paired() -> (Identity, Identity, Peer, Peer) {
        let (pc, phone) = (Identity::generate(), Identity::generate());
        let offer = PairOffer::from_qr(&PairOffer::new(&pc, "https://ntfy.sh/", None).to_qr()).unwrap();
        assert_eq!(offer.relay, "https://ntfy.sh");
        let (req, phone_side) = PairRequest::new(&phone, &offer, "Mum's phone").unwrap();
        let pc_side = offer.verify(&req).unwrap();
        (pc, phone, pc_side, phone_side)
    }

    #[test]
    fn new_messages_roundtrip() {
        let (pc, phone, mut pc_peer, mut phone_peer) = paired();
        let rules = Rules {
            user: "mia".into(),
            school_minutes: 120,
            weekend_minutes: 180,
            school_window: Some("07:00-20:30".into()),
            weekend_window: None,
            apps: vec![AppRule { app: "org.kde.konsole".into(), minutes: 0 }],
            web: Some(WebRule {
                safesearch: true,
                block: vec!["tiktok.com".into()],
                categories: Some(vec!["adult".into()]),
                allow_only: Some(true),
                allow: Some(vec!["pbskids.org".into()]),
            }),
            allowed: Some(vec!["org.kde.gcompris".into()]),
            apps_only: Some(false),
            games: Some(vec![Game { id: "steam:570".into(), name: "Dota 2".into() }]),
            teen: Some(true),
            teen_from: Some("2027-09".into()),
            web_off: None,
            days: Some(vec![DayRule { minutes: 30, window: Some("16:00-18:00".into()) }; 7]),
            name: Some("Mia".into()),
        };
        let wire = Channel::new(&phone, &mut phone_peer).unwrap().seal(Body::SetRules { rules: rules.clone() }, 1).unwrap();
        assert_eq!(Channel::new(&pc, &mut pc_peer).unwrap().open::<Body>(&wire).unwrap(), Body::SetRules { rules });
    }

    #[test]
    fn rules_from_an_older_phone_leave_allowed_unset() {
        let old: Rules = serde_json::from_str(r#"{"user":"mia","school_minutes":60,"weekend_minutes":90,"school_window":null,"weekend_window":null,"apps":[],"web":null}"#).unwrap();
        assert_eq!(old.allowed, None, "the PC keeps its list");
        let new = Rules {
            allowed: Some(vec!["org.kde.gcompris".into()]),
            apps_only: Some(true),
            teen: Some(true),
            web: Some(WebRule { allow_only: Some(true), allow: Some(vec!["pbskids.org".into()]), ..Default::default() }),
            ..old.clone()
        };
        let back: Rules = serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        assert_eq!(back.allowed.as_deref(), Some(&["org.kde.gcompris".to_string()][..]));
        // An older phone saves rules: it sends none of the newer fields, the PC keeps them.
        let mut from_old = Rules { web: Some(WebRule { safesearch: true, ..Default::default() }), ..old };
        from_old.keep_unknown(&new);
        assert_eq!(from_old.allowed, new.allowed);
        assert_eq!(from_old.apps_only, Some(true));
        assert_eq!(from_old.teen, Some(true), "an older phone doesn't switch teen mode off");
        let w = from_old.web.unwrap();
        assert_eq!((w.allow_only, w.allow.as_deref()), (Some(true), Some(&["pbskids.org".to_string()][..])));
        assert!(w.safesearch, "what the older phone did send stays");
    }

    #[test]
    fn per_day_rules_and_older_phones() {
        let days = Some(vec![DayRule { minutes: 45, window: None }; 7]);
        let pc = Rules { user: "mia".into(), school_minutes: 45, weekend_minutes: 45, days: days.clone(), name: Some("Mia".into()), ..Default::default() };
        // An older phone saves something else: per-day rules and the name stay.
        let mut other = Rules { teen: Some(true), days: None, name: None, ..pc.clone() };
        other.keep_unknown(&pc);
        assert_eq!((other.days, other.name.as_deref()), (days, Some("Mia")));
        // It changes the school-day minutes: that has to take effect, so per-day rules go.
        let mut edit = Rules { school_minutes: 60, days: None, name: None, ..pc.clone() };
        edit.keep_unknown(&pc);
        assert_eq!(edit.days, None);
        // A current phone switching per-day rules off sends an empty list, which is kept.
        let mut off = Rules { days: Some(vec![]), ..pc.clone() };
        off.keep_unknown(&pc);
        assert_eq!(off.days, Some(vec![]));
    }

    #[test]
    fn web_rule_kept_while_filtering_is_off() {
        let on = Rules { user: "mia".into(), web: Some(WebRule { block: vec!["example.com".into()], categories: Some(vec!["adult".into()]), ..Default::default() }), ..Default::default() };
        let mut off = Rules { web: None, ..on.clone() };
        off.keep_unknown(&on);
        assert_eq!(off.web_off, on.web, "switched off: the PC keeps the old rule");
        let mut again = Rules { teen: Some(true), web_off: None, ..off.clone() };
        again.keep_unknown(&off);
        assert_eq!(again.web_off, on.web, "another change while off keeps it");
        let mut back = Rules { web: again.web_off.clone(), ..again.clone() };
        back.keep_unknown(&again);
        assert_eq!((back.web, back.web_off), (on.web, None), "back on: restored, nothing kept");
    }

    #[test]
    fn newer_variants_open_as_unknown() {
        let (pc, phone, mut pc_peer, mut phone_peer) = paired();
        // A newer PC's message type, sealed by hand: it must open (and use up its sequence
        // number) as Unknown, not fail and look like tampering.
        #[derive(Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Future {
            LockNow { user: String },
        }
        let wire = Channel::new(&pc, &mut pc_peer).unwrap().seal(Future::LockNow { user: "alice".into() }, 1).unwrap();
        assert_eq!(Channel::new(&phone, &mut phone_peer).unwrap().open::<Body>(&wire).unwrap(), Body::Unknown);

        for b in [
            Body::Hello { proto: PROTO, caps: vec!["learning.v1".into()] },
            Body::Lock { user: "mia".into(), on: true },
            Body::Grant { user: "mia".into(), minutes: 15 },
            Body::Alert { user: "mia".into(), kind: "reopen".into(), app: "minecraft".into() },
            Body::GetAudit,
            Body::Audit { entries: vec![AuditEntry { at: 1, who: "Anna's phone".into(), kind: "grant".into(), user: "mia".into(), n: 15 }], new: true },
            Body::Module { id: "learning".into(), v: 1, payload: serde_json::json!({"task": "spelling", "done": true}) },
        ] {
            let wire = Channel::new(&phone, &mut phone_peer).unwrap().seal(b.clone(), 2).unwrap();
            assert_eq!(Channel::new(&pc, &mut pc_peer).unwrap().open::<Body>(&wire).unwrap(), b);
        }
    }
}
