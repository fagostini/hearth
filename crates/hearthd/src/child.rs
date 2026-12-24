//! A child as the daemon tracks it: rules, today's usage, open request. Also what the
//! phone gets about children (status, history) and handing web rules to the resolver.
use crate::{api, config, dns, store};
use anyhow::Context;
use chrono::Datelike;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tracing::{error, info, warn};

pub struct Child {
    pub user: String,
    pub uid: u32,
    pub rules: hearth_core::Rules,
    pub days: [config::Day; 7],
    pub used: Duration,
    /// Daily app limits (app ID -> limit) and today's use per app.
    pub app_limits: HashMap<String, Duration>,
    pub app_used: HashMap<String, Duration>,
    pub over_since: Option<Instant>,
    /// Extra time a parent approved today, and the id of an unanswered request.
    pub bonus: Duration,
    /// Unanswered request: (id, minutes, reason). Resent when a phone asks for a
    /// status, so a phone that restarted (or paired later) still sees it.
    pub pending: Option<(String, u32, String)>,
    /// Latest answer shown to the child: (counter, text).
    pub answer: (u32, String),
    /// When the child last asked, for the cooldown.
    pub asked_at: Option<Instant>,
    /// Locked because it's outside the allowed hours (time may be left), not the daily limit.
    pub over_hours: bool,
    /// A parent locked the child for the rest of today (Body::Lock).
    pub parent_lock: bool,
    /// Time used up, but only other apps are closed: the always-allowed ones stay open.
    pub only_allowed: bool,
    /// Tamper alerts sent today ("kind:app"), so each goes out once a day.
    pub alerted: std::collections::HashSet<String>,
    /// App ID -> when the tick recently started closing it, to spot reopening.
    pub closes: HashMap<String, Vec<Instant>>,
    /// Times the child unlocked a paused session (time up, apps frozen) since time ran out.
    pub unlocks: u32,
    /// Teen mode: the teen's own daily goal in minutes (None = the rules' daily minutes), and
    /// whether they were told today that they reached it.
    pub goal: Option<u64>,
    pub goal_told: bool,
}

impl Child {
    /// Switch to new rules (from the database or a phone). Checks them first; on error
    /// nothing changes.
    pub fn set_rules(&mut self, rules: hearth_core::Rules) -> anyhow::Result<()> {
        self.days = config::days_from(&rules)?;
        let allowed = rules.allowed.as_deref().unwrap_or_default();
        anyhow::ensure!(allowed.len() <= 50, "at most 50 always-allowed apps");
        anyhow::ensure!(allowed.iter().all(|a| !a.is_empty() && a.len() <= 255), "always-allowed app IDs must be 1-255 characters");
        if let Some(m) = rules.teen_from.as_deref().filter(|m| !m.is_empty()) {
            anyhow::ensure!(m.len() == 7 && chrono::NaiveDate::parse_from_str(&format!("{m}-01"), "%Y-%m-%d").is_ok(), "teen mode date must be YYYY-MM");
        }
        self.app_limits = rules.apps.iter().map(|a| (a.app.clone(), Duration::from_secs(a.minutes as u64 * 60))).collect();
        self.rules = rules;
        Ok(())
    }
}

/// Hand the web rules to the resolver (hearth-dns runs unprivileged and can't read the
/// database) and point the firewall at the children who have them.
pub async fn apply_web(children: &[Child], path: &std::path::Path) {
    // Ports over all children, not only filtered ones, so turning filtering on for one child
    // doesn't move the others.
    let ports = dns::ports(&children.iter().map(|c| c.uid).collect::<Vec<_>>());
    let web: Vec<dns::WebPolicy> = children
        .iter()
        .filter_map(|c| {
            let w = c.rules.web.as_ref()?;
            let Some(&port) = ports.get(&c.uid) else {
                error!(user = c.user, "too many children for resolver ports: web filtering is OFF for this child");
                return None;
            };
            Some(dns::WebPolicy {
                user: c.user.clone(),
                uid: c.uid,
                port,
                safesearch: w.safesearch,
                block: w.block.clone(),
                categories: w.categories.clone().unwrap_or_default(),
                allow_only: w.allow_only.unwrap_or(false),
                allow: w.allow.clone().unwrap_or_default(),
            })
        })
        .collect();
    if let Err(e) = dns::write_policies(path, &web) {
        warn!(%e, "web rules not written: filtering keeps its old rules");
    }
    dns::apply_nft(&web.iter().map(|w| (w.uid, w.port)).collect::<Vec<_>>()).await;
}

/// A child's rules (from the database once imported; the TOML only seeds the first run) and
/// today's usage so far.
pub fn load(store: &store::Store, day: &str, r: config::ChildRule, uid: u32) -> anyhow::Result<Child> {
    let rules = match store.load_rules(&r.user)? {
        Some(saved) => saved,
        None => {
            let imported = r.to_rules().with_context(|| format!("rule for {}", r.user))?;
            store.save_rules(&imported)?;
            info!(user = r.user, "rules imported from the config file");
            imported
        }
    };
    let used = Duration::from_secs(store.load(day, uid)?);
    let id = store.child_id(&r.user)?;
    info!(user = r.user, uid, id, school_min = rules.school_minutes, weekend_min = rules.weekend_minutes, used_s = used.as_secs(), "child");
    let app_used = store.load_apps(day, uid)?.into_iter().map(|(a, s)| (a, Duration::from_secs(s))).collect();
    let bonus = Duration::from_secs(store.load_bonus(day, uid)?);
    let parent_lock = store.parent_lock(day, uid)?;
    let mut c = Child {
        user: r.user,
        uid,
        days: Default::default(),
        rules: Default::default(),
        used,
        app_limits: HashMap::new(),
        app_used,
        over_since: None,
        bonus,
        pending: None,
        answer: (0, String::new()),
        asked_at: None,
        over_hours: false,
        parent_lock,
        only_allowed: false,
        alerted: Default::default(),
        closes: Default::default(),
        unlocks: 0,
        goal: None,
        goal_told: false,
    };
    c.set_rules(rules).with_context(|| format!("saved rules for {}", c.user))?;
    c.goal = store.setting(&format!("goal:{}", c.user))?.and_then(|g| g.parse().ok());
    Ok(c)
}

pub fn save_usage(store: &store::Store, day: &str, children: &[Child]) -> anyhow::Result<()> {
    for c in children {
        store.save(day, c.uid, c.used.as_secs())?;
        for (a, u) in &c.app_used {
            store.save_app(day, c.uid, a, u.as_secs())?;
        }
    }
    Ok(())
}

/// The last 7 days per child, for the phone's week view.
pub fn history_body(children: &[Child], store: &store::Store) -> anyhow::Result<hearth_core::Body> {
    let today = chrono::Local::now().date_naive();
    let from = (today - chrono::Days::new(6)).to_string();
    let mut out = Vec::new();
    for c in children {
        let rows = store.days_since(c.uid, &from)?;
        let mut days = Vec::new();
        for i in (0..7).rev() {
            let date = today - chrono::Days::new(i);
            let key = date.to_string();
            let (used, extra) = rows.iter().find(|r| r.0 == key).map_or((0, 0), |r| (r.1, r.2));
            // ponytail: limit from today's rules; store past limits if rules change often.
            let limit = c.days[date.weekday().num_days_from_monday() as usize].minutes as i64 * 60;
            days.push(hearth_core::DayUse { date: key, used_s: used, extra_s: extra, limit_s: limit });
        }
        // Teen mode: totals only.
        let apps = if c.rules.teen == Some(true) { vec![] } else { store.apps_since(c.uid, &from)? };
        let apps = apps.into_iter().map(|(app, seconds)| hearth_core::AppUse { app, seconds }).collect();
        out.push(hearth_core::ChildHistory { user: c.user.clone(), days, apps });
    }
    Ok(hearth_core::Body::History { children: out })
}

/// What `c`'s own phone enforces: the "phone:" entries of its app limits and always-allowed
/// apps, its allowed hours per weekday, and teen mode. `version` changes with any of them.
pub fn kid_rules(c: &Child) -> hearth_core::KidRules {
    let phone = |a: &str| a.strip_prefix("phone:").map(str::to_string);
    let mut r = hearth_core::KidRules {
        version: String::new(),
        apps: c.rules.apps.iter().filter_map(|a| phone(&a.app).map(|app| hearth_core::AppRule { app, minutes: a.minutes })).collect(),
        allowed: c.rules.allowed.iter().flatten().filter_map(|a| phone(a)).collect(),
        hours: c.days.iter().map(|d| d.window.map(|(a, b)| format!("{}-{}", a.format("%H:%M"), b.format("%H:%M")))).collect(),
        teen: c.rules.teen == Some(true),
    };
    // ponytail: std's hasher; a Rust upgrade that changes it only costs each phone one resend.
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(&r).unwrap_or_default().hash(&mut h);
    r.version = format!("{:016x}", h.finish());
    r
}

/// Today's status of every child, for the parent's phone.
/// Every child's rules for the phones, with their installed Steam games to pick from.
/// One message per child: the relay takes 4096 bytes a message, and phones merge by user.
/// ponytail: one child with a very long block list or Steam library can still be too big
/// (the relay logs a warning); split the lists off like `Apps` if that turns up.
pub fn rules_bodies(children: &[Child]) -> Vec<hearth_core::Body> {
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let one = |c: &Child| {
        let games = crate::config::home_of(&passwd, &c.user).map(|h| crate::apps::steam_games(&h)).unwrap_or_default();
        hearth_core::Body::Rules { children: vec![hearth_core::Rules { games: (!games.is_empty()).then_some(games), ..c.rules.clone() }] }
    };
    if children.is_empty() {
        return vec![hearth_core::Body::Rules { children: vec![] }]; // still an answer
    }
    children.iter().map(one).collect()
}

pub fn status_body(children: &[Child], shared: &api::Shared) -> hearth_core::Body {
    let map = shared.lock().unwrap();
    let blocked = dns::blocked_today(std::path::Path::new(dns::BLOCKED_PATH), &crate::today());
    let ai = dns::ai_today(std::path::Path::new(dns::BLOCKED_PATH), &crate::today());
    hearth_core::Body::Status {
        children: children
            .iter()
            .map(|c| {
                let (left, state, _) = map.get(&c.uid).cloned().unwrap_or((-1, "ok".into(), String::new()));
                let reason = if state != "over" {
                    ""
                } else if c.parent_lock {
                    "parent"
                } else if c.only_allowed {
                    "allowed"
                } else if c.over_hours {
                    "hours"
                } else {
                    "limit"
                };
                let (blocked, blocked_n) = blocked.get(&c.user).cloned().unwrap_or_default();
                let teen = c.rules.teen == Some(true);
                let blocked = if teen { vec![] } else { blocked }; // teen mode: the count only
                let ai = if teen { vec![] } else { ai.get(&c.user).cloned().unwrap_or_default() };
                hearth_core::ChildStatus {
                    user: c.user.clone(),
                    used_s: c.used.as_secs() as i64,
                    left_s: left,
                    state,
                    reason: reason.into(),
                    blocked,
                    blocked_n,
                    teen,
                    ai,
                }
            })
            .collect(),
    }
}

/// "org.kde.gcompris" -> "Gcompris", "minecraft_minecraft" -> "Minecraft" (like the app).
/// An app ID in words; Steam games by their name from `games`.
fn app_name(id: &str, games: &[hearth_core::Game]) -> String {
    if id == "games" {
        return "All games".into();
    }
    if let Some(n) = id.strip_prefix("steam:") {
        return games.iter().find(|g| g.id == id).map_or_else(|| format!("Steam game {n}"), |g| g.name.clone());
    }
    let last = id.rsplit('.').next().unwrap_or(id).split('_').next().unwrap_or(id);
    let mut c = last.chars();
    c.next().map_or_else(|| id.to_string(), |f| f.to_uppercase().chain(c).collect())
}

fn hm(secs: u64) -> String {
    let m = secs.div_ceil(60);
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The child's own view of today: time, why it's locked, and every rule that applies to them,
/// in plain lines (the child's status window shows it as is). `left_s` < 0: no limit.
pub fn my_day(c: &Child, left_s: i64, weekday: usize) -> String {
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    let games = crate::config::home_of(&passwd, &c.user).map(|h| crate::apps::steam_games(&h)).unwrap_or_default();
    let mut out = Vec::new();
    let used = hm(c.used.as_secs());
    let teen = c.rules.teen == Some(true);
    out.push(if teen {
        // the agent's status window looks for this start to offer "Set my goal"
        format!("Teen mode: you set your own limits · {used} used today · your goal: {}", hm(c.goal.unwrap_or(c.days[weekday].minutes) * 60))
    } else if left_s < 0 {
        format!("No daily limit · {used} used today")
    } else {
        format!("{} left today · {used} used", hm(left_s as u64))
    });
    if c.parent_lock {
        out.push("Your parent locked the PC for today.".into());
    } else if c.only_allowed && c.over_hours {
        out.push("Outside your allowed hours: only your always-allowed apps work now.".into());
    } else if c.only_allowed && left_s == 0 {
        out.push("Time's up: only your always-allowed apps work now.".into());
    } else if c.only_allowed {
        out.push("Only your allowed apps can be used now.".into());
    } else if c.over_hours {
        out.push("Outside your allowed hours.".into());
    }
    if let Some((a, b)) = c.days[weekday].window {
        out.push(format!("Allowed today: {}–{}", a.format("%H:%M"), b.format("%H:%M")));
    }
    let apps: Vec<String> = c
        .rules
        .apps
        .iter()
        .filter(|a| !teen && !a.app.starts_with("phone:")) // the phone's own, not this PC's
        .map(|a| match a.minutes {
            0 => format!("{} blocked", app_name(&a.app, &games)),
            m => format!("{} {} of {}", app_name(&a.app, &games), hm(c.app_used.get(&a.app).map_or(0, |d| d.as_secs())), hm(m as u64 * 60)),
        })
        .collect();
    if !apps.is_empty() {
        out.push(format!("Apps: {}", apps.join(", ")));
    }
    if let Some(allowed) = c.rules.allowed.as_deref().filter(|a| !a.is_empty()) {
        let names: Vec<String> = allowed.iter().filter(|a| !a.starts_with("phone:")).map(|a| app_name(a, &games)).collect();
        let only = if c.rules.apps_only == Some(true) { " (the only apps you can use)" } else { " (even when time is up)" };
        out.push(format!("Always allowed: {}{only}", names.join(", ")));
    }
    if let Some(w) = &c.rules.web {
        if w.allow_only == Some(true) {
            out.push(format!("Websites: only {}", w.allow.as_deref().unwrap_or_default().join(", ")));
        } else {
            let mut web = vec!["Websites: filtered".to_string()];
            if w.safesearch {
                web.push("SafeSearch".into());
            }
            if !w.block.is_empty() {
                web.push(match w.block.len() {
                    1 => "1 blocked site".into(),
                    n => format!("{n} blocked sites"),
                });
            }
            let cats = w.categories.as_deref().unwrap_or_default();
            if !cats.is_empty() {
                web.push(format!("blocked: {}", cats.join(", ")));
            }
            out.push(web.join(" · "));
        }
    }
    if let Some((_, m, _)) = &c.pending {
        out.push(format!("Waiting for your parent: {m} more minutes"));
    } else if c.answer.0 > 0 {
        out.push(format!("Last answer: {}", c.answer.1));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn my_day_in_words() {
        let kid = |user: &str| super::Child {
            user: user.into(),
            uid: 1001,
            rules: Default::default(),
            days: Default::default(),
            app_limits: Default::default(),
            used: std::time::Duration::from_secs(40 * 60),
            app_used: [("minecraft".to_string(), std::time::Duration::from_secs(25 * 60))].into(),
            over_since: None,
            bonus: Default::default(),
            pending: Some(("x".into(), 15, String::new())),
            answer: (0, String::new()),
            asked_at: None,
            over_hours: false,
            parent_lock: false,
            only_allowed: false,
            alerted: Default::default(),
            closes: Default::default(),
            unlocks: 0,
            goal: None,
            goal_told: false,
        };
        // One relay message per child (4096 bytes each), and still an answer with none.
        let per_child = super::rules_bodies(&[kid("mia"), kid("leo")]);
        assert_eq!(per_child.len(), 2);
        assert!(per_child.iter().all(|b| matches!(b, hearth_core::Body::Rules { children } if children.len() == 1)));
        assert_eq!(super::rules_bodies(&[]), vec![hearth_core::Body::Rules { children: vec![] }]);
        let mut c = kid("mia");
        c.rules.apps = vec![
            hearth_core::AppRule { app: "minecraft".into(), minutes: 60 },
            hearth_core::AppRule { app: "org.vinegarhq.Sober".into(), minutes: 0 },
            hearth_core::AppRule { app: "phone:YouTube".into(), minutes: 30 },
        ];
        c.rules.allowed = Some(vec!["org.kde.gcompris".into(), "phone:Maps".into()]);
        c.rules.web = Some(hearth_core::WebRule { safesearch: true, block: vec!["tiktok.com".into()], categories: Some(vec!["gambling".into()]), ..Default::default() });
        c.days[0].window = Some((chrono::NaiveTime::from_hms_opt(7, 0, 0).unwrap(), chrono::NaiveTime::from_hms_opt(20, 30, 0).unwrap()));
        assert_eq!(
            super::my_day(&c, 80 * 60, 0),
            "1 h 20 min left today · 40 min used\n\
             Allowed today: 07:00–20:30\n\
             Apps: Minecraft 25 min of 1 h, Sober blocked\n\
             Always allowed: Gcompris (even when time is up)\n\
             Websites: filtered · SafeSearch · 1 blocked site · blocked: gambling\n\
             Waiting for your parent: 15 more minutes"
        );
        // The phone's own rules: only "phone:" entries, without the prefix.
        let k = super::kid_rules(&c);
        assert_eq!(k.apps, vec![hearth_core::AppRule { app: "YouTube".into(), minutes: 30 }]);
        assert_eq!(k.allowed, vec!["Maps".to_string()]);
        assert_eq!((k.hours[0].as_deref(), k.hours[1].as_deref(), k.teen), (Some("07:00-20:30"), None, false));
        c.rules.apps[2].minutes = 45;
        assert_ne!(super::kid_rules(&c).version, k.version, "a change makes a new version");
        c.rules.apps[2].minutes = 30;
        c.rules.apps[0].minutes = 90;
        assert_eq!(super::kid_rules(&c).version, k.version, "PC-only changes leave the phone's version alone");
        c.rules.apps[0].minutes = 60;
        c.parent_lock = true;
        assert!(super::my_day(&c, -1, 1).starts_with("No daily limit · 40 min used today\nYour parent locked the PC for today."));

        // Only allowed apps: "time's up" only when it is.
        c.parent_lock = false;
        c.only_allowed = true;
        assert!(super::my_day(&c, 80 * 60, 1).contains("\nOnly your allowed apps can be used now."));
        assert!(super::my_day(&c, 0, 1).contains("\nTime's up: only your always-allowed apps work now."));
        c.over_hours = true;
        assert!(super::my_day(&c, 0, 1).contains("\nOutside your allowed hours: only your always-allowed"));
        c.only_allowed = false;
        c.over_hours = false;

        // Teen mode: their own goal, no app list (the agent looks for the "Teen mode" start).
        c.rules.teen = Some(true);
        c.days[0].minutes = 120;
        let teen = super::my_day(&c, -1, 0);
        assert!(teen.starts_with("Teen mode: you set your own limits · 40 min used today · your goal: 2 h\nAllowed today: 07:00–20:30"));
        assert!(!teen.contains("Minecraft"));
        c.goal = Some(90);
        assert!(super::my_day(&c, -1, 0).contains("your goal: 1 h 30 min"));
    }
}
