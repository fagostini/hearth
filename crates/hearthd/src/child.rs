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
}

impl Child {
    /// Switch to new rules (from the database or a phone). Checks them first; on error
    /// nothing changes.
    pub fn set_rules(&mut self, rules: hearth_core::Rules) -> anyhow::Result<()> {
        self.days = config::days_from(&rules)?;
        let allowed = rules.allowed.as_deref().unwrap_or_default();
        anyhow::ensure!(allowed.len() <= 50, "at most 50 always-allowed apps");
        anyhow::ensure!(allowed.iter().all(|a| !a.is_empty() && a.len() <= 255), "always-allowed app IDs must be 1-255 characters");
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
    };
    c.set_rules(rules).with_context(|| format!("saved rules for {}", c.user))?;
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
        let apps = store.apps_since(c.uid, &from)?.into_iter().map(|(app, seconds)| hearth_core::AppUse { app, seconds }).collect();
        out.push(hearth_core::ChildHistory { user: c.user.clone(), days, apps });
    }
    Ok(hearth_core::Body::History { children: out })
}

/// Today's status of every child, for the parent's phone.
pub fn status_body(children: &[Child], shared: &api::Shared) -> hearth_core::Body {
    let map = shared.lock().unwrap();
    let blocked = dns::blocked_today(std::path::Path::new(dns::BLOCKED_PATH), &crate::today());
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
                hearth_core::ChildStatus {
                    user: c.user.clone(),
                    used_s: c.used.as_secs() as i64,
                    left_s: left,
                    state,
                    reason: reason.into(),
                    blocked,
                    blocked_n,
                }
            })
            .collect(),
    }
}
