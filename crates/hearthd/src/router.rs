//! What arrives from outside the tick: the local D-Bus API (child's agent, `hearthd` CLI)
//! and messages from the parents' phones through the relay.
use crate::{
    Daemon, api,
    child::{apply_web, history_body, status_body},
};
use chrono::Datelike;
use std::time::{Duration, Instant};
use tracing::{error, info, warn};

/// Between time requests, so a script can't flood the parent's phone (and the relay's rate limit).
const ASK_COOLDOWN: Duration = Duration::from_secs(5 * 60);

impl Daemon {
    pub async fn on_api(&mut self, ev: api::Event) {
        match ev {
            api::Event::ModuleSend { id, payload, reply } => {
                let _ = reply.send(self.module_send(&id, &payload));
                return;
            }
            api::Event::Credit { id, user, seconds, reason, reply } => {
                let _ = reply.send(self.credit(&id, &user, seconds, &reason));
                return;
            }
            api::Event::Report { uid, app, kind, minutes, detail } => {
                self.report(uid, &app, &kind, minutes, &detail).await;
                return;
            }
            api::Event::Grant { user, minutes, reply } => {
                let res = self.give_time(&user, minutes, "at the PC").await;
                if let Ok(m) = res {
                    self.audit("PC", "", "grant", &user, m, true);
                }
                let res = res.map(|m| format!("Gave {user} {m} more minutes today."));
                let _ = reply.send(res);
                return;
            }
            api::Event::SetLock { user, on, reply } => {
                let res = self.set_lock(&user, on, "at the PC").await;
                if res.is_ok() {
                    self.audit("PC", "", if on { "lock" } else { "unlock" }, &user, 0, true);
                }
                let res = res.map(|()| {
                    if on { format!("{user} is locked for the rest of today.") } else { format!("{user} is unlocked.") }
                });
                let _ = reply.send(res);
                return;
            }
            api::Event::SetPin { pin, reply } => {
                let res = if pin.is_empty() {
                    self.store.set_setting("pin", None).map(|()| "Parent PIN removed.".to_string())
                } else if !crate::pin::valid(&pin) {
                    Err(anyhow::anyhow!("The PIN must be 4 to 12 digits."))
                } else {
                    self.store.set_setting("pin", Some(&crate::pin::make(&pin))).map(|()| "Parent PIN set.".to_string())
                };
                let _ = reply.send(res.map_err(|e| format!("{e:#}")));
                return;
            }
            api::Event::UsePin { uid, pin, minutes, reply } => {
                let _ = reply.send(self.use_pin(uid, &pin, minutes).await);
                return;
            }
            _ => {}
        }
        let (children, relay) = (&mut self.children, &mut self.relay);
        match ev {
            api::Event::Pair { child, reply } => {
                let res = match (relay.as_mut(), &child) {
                    (None, _) => Err("no relay configured (set relay = \"https://…\" in hearthd.toml)".to_string()),
                    (Some(_), Some(u)) if !children.iter().any(|c| &c.user == u) => Err(format!("{u} isn't a child on this PC")),
                    (Some(r), _) => Ok(r.start_pairing(child)),
                };
                let _ = reply.send(res);
            }
            api::Event::Phones(reply) => {
                let _ = reply.send(relay.as_ref().map(|r| r.phones()).unwrap_or_default());
            }
            api::Event::Unpair { key, reply } => {
                let _ = reply.send(relay.as_mut().ok_or_else(|| "no relay configured".to_string()).and_then(|r| r.unpair(&key)));
            }
            api::Event::Ask { uid, minutes, reason, reply } => {
                let msg = match (children.iter_mut().find(|c| c.uid == uid), relay.as_mut()) {
                    (None, _) => "No time limits apply to you.".to_string(),
                    (_, None) => "Your parent hasn't set up their phone yet.".into(),
                    (Some(_), Some(r)) if r.paired() == 0 => "Your parent hasn't set up their phone yet.".into(),
                    (Some(c), _) if c.pending.is_some() => "You already asked. Waiting for an answer.".into(),
                    (Some(c), _) if c.asked_at.is_some_and(|t| t.elapsed() < ASK_COOLDOWN) => {
                        "You asked a few minutes ago. Try again a bit later.".into()
                    }
                    (Some(c), Some(r)) => {
                        let id = format!("{}-{}", c.uid, chrono::Utc::now().timestamp());
                        info!(user = c.user, minutes, "asking parent for more time");
                        c.pending = Some((id.clone(), minutes, reason.clone()));
                        c.asked_at = Some(Instant::now());
                        r.broadcast(hearth_core::Body::ExtensionRequest { id, user: c.user.clone(), minutes, reason });
                        "Asked. You'll get a notification when your parent answers.".into()
                    }
                };
                let _ = reply.send(msg);
            }
            api::Event::MyDay { uid, reply } => {
                let msg = match children.iter().find(|c| c.uid == uid) {
                    None => "Hearth doesn't limit this account.".to_string(),
                    Some(c) => {
                        let left = self.status.lock().unwrap().get(&uid).map_or(-1, |s| s.0);
                        crate::child::my_day(c, left, chrono::Local::now().weekday().num_days_from_monday() as usize)
                    }
                };
                let _ = reply.send(msg);
            }
            api::Event::SetGoal { uid, minutes, reply } => {
                let msg = match children.iter_mut().find(|c| c.uid == uid) {
                    Some(c) if c.rules.teen == Some(true) => {
                        let goal = (minutes > 0).then(|| u64::from(minutes.min(24 * 60)));
                        match self.store.set_setting(&format!("goal:{}", c.user), goal.map(|g| g.to_string()).as_deref()) {
                            Ok(()) => {
                                c.goal = goal;
                                c.goal_told = false; // told again if already past the new goal
                                match goal {
                                    Some(g) => format!("Your goal: {g} minutes a day."),
                                    None => "Your goal is back to your parent's daily time.".into(),
                                }
                            }
                            Err(e) => format!("Couldn't save your goal: {e:#}"),
                        }
                    }
                    Some(_) => "Only in teen mode.".into(),
                    None => "Hearth doesn't limit this account.".into(),
                };
                let _ = reply.send(msg);
            }
            api::Event::ModuleSend { .. }
            | api::Event::Credit { .. }
            | api::Event::Report { .. }
            | api::Event::Grant { .. }
            | api::Event::SetLock { .. }
            | api::Event::SetPin { .. }
            | api::Event::UsePin { .. } => unreachable!("handled above"),
        }
    }

    pub async fn on_phone(&mut self, text: &str) {
        let Some(r) = self.relay.as_mut() else { return };
        let Some((from, body)) = r.receive(text) else { return };
        let (children, store) = (&mut self.children, &self.store);
        match body {
            hearth_core::Body::DeviceUsage { user, day, apps, rules, limits_off } => {
                let Some(c) = children.iter_mut().find(|c| c.user == user) else {
                    return warn!(child = user, "usage from the phone of someone who isn't a child here");
                };
                match device_usage(chrono::Local::now().date_naive(), &day, apps) {
                    Ok(apps) => match store.save_device_usage(&day, c.uid, &apps) {
                        Ok(()) => info!(child = user, day, apps = apps.len(), "phone usage received"),
                        Err(e) => error!(child = user, "{e:#}: phone usage not saved"),
                    },
                    Err(e) => warn!(child = user, "phone usage refused: {e:#}"),
                }
                // Its rules are out of date (changed, or a change it missed while offline).
                let now = crate::child::kid_rules(c);
                if now.version != rules {
                    r.send_kid(&from, now);
                }
                if limits_alert(&mut c.alerted, c.rules.teen == Some(true), limits_off) {
                    warn!(child = user, "app limits switched off on the child's phone");
                    r.broadcast_where(hearth_core::Body::Alert { user, kind: "phone_limits".into(), app: String::new() }, |h| h.proto >= 5);
                }
            }
            hearth_core::Body::GetRules => {
                for b in crate::child::rules_bodies(children) {
                    r.send(&from, b);
                }
            }
            hearth_core::Body::GetApps { user } => {
                let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
                let apps = children.iter().find(|c| c.user == user).and_then(|c| crate::config::home_of(&passwd, &c.user)).map(|h| crate::apps::installed(&h)).unwrap_or_default();
                let parts = crate::apps::parts(apps, 2400);
                let n = parts.len();
                for (i, apps) in parts.into_iter().enumerate() {
                    r.send(&from, hearth_core::Body::Apps { user: user.clone(), part: i as u16, more: i + 1 < n, apps });
                }
            }
            hearth_core::Body::GetHistory => match history_body(children, store) {
                Ok(h) => r.send(&from, h),
                Err(e) => warn!(%e, "history query failed"),
            },
            hearth_core::Body::SetRules { mut rules } => {
                let res = match children.iter_mut().find(|c| c.user == rules.user) {
                    None => Err(anyhow::anyhow!("no child called {}", rules.user)),
                    Some(c) => {
                        rules.games = None; // the PC's list, not a rule
                        rules.name = rules.name.map(|n| n.trim().to_string());
                        rules.keep_unknown(&c.rules); // an older app leaves out what it doesn't know
                        c.set_rules(rules.clone()).and_then(|()| store.save_rules(&rules))
                    }
                };
                let ok = res.is_ok();
                match res {
                    Ok(()) => {
                        info!(user = rules.user, "rules changed from the phone");
                        if let Some(c) = children.iter().find(|c| c.user == rules.user) {
                            for k in r.kids_of(&c.user) {
                                r.send_kid(&k, crate::child::kid_rules(c));
                            }
                        }
                        apply_web(children, &self.web_path).await;
                        // New hours or minutes can lock or free a child: the next tick sends that.
                        self.enf.announce = true;
                    }
                    Err(e) => {
                        warn!(user = rules.user, %e, "rules from the phone refused");
                        r.send(&from, hearth_core::Body::Notice { text: format!("Rules not changed: {e}") });
                    }
                }
                // Always answer with what is in force now, so the app shows the truth.
                for b in crate::child::rules_bodies(children) {
                    r.broadcast(b);
                }
                if ok {
                    let who = r.name_of(&from);
                    self.audit(&who, &from, "rules", &rules.user, 0, true);
                }
            }
            hearth_core::Body::GetStatus => {
                r.send(&from, status_body(children, &self.status));
                for c in children.iter() {
                    if let Some((id, minutes, reason)) = &c.pending {
                        r.send(&from, hearth_core::Body::ExtensionRequest { id: id.clone(), user: c.user.clone(), minutes: *minutes, reason: reason.clone() });
                    }
                }
            }
            hearth_core::Body::ExtensionReply { id, approve, minutes } => {
                if let Some(c) = children.iter_mut().find(|c| c.pending.as_ref().is_some_and(|p| p.0 == id)) {
                    c.pending = None;
                    let text = if approve {
                        let m = minutes.min(240);
                        c.bonus += Duration::from_secs(m as u64 * 60);
                        if let Err(e) = store.save_bonus(&self.day, c.uid, c.bonus.as_secs()) {
                            error!(user = c.user, "{e:#}: extra time applied but not saved");
                        }
                        info!(user = c.user, minutes = m, "parent approved more time");
                        format!("Your parent gave you {m} more minutes.")
                    } else {
                        info!(user = c.user, "parent declined more time");
                        "Your parent said no this time.".to_string()
                    };
                    c.answer = (c.answer.0 + 1, text);
                    let (user, n) = (c.user.clone(), if approve { minutes.min(240) } else { 0 });
                    let who = r.name_of(&from);
                    self.audit(&who, &from, if approve { "approved" } else { "declined" }, &user, n, true);
                } else {
                    // Answered after midnight, after a restart, or on another phone.
                    r.send(&from, hearth_core::Body::Notice { text: "That request had already expired, so nothing changed.".into() });
                }
            }
            hearth_core::Body::GetAudit => match store.audit_list(100) {
                Ok(entries) => r.send(&from, hearth_core::Body::Audit { entries, new: false }),
                Err(e) => warn!("{e:#}: audit list not read"),
            },
            hearth_core::Body::Module { id, v, payload } => self.module_received(&id, v, &payload).await,
            hearth_core::Body::Lock { user, on } => {
                let who = r.name_of(&from);
                match self.set_lock(&user, on, "from the phone").await {
                    Ok(()) => self.audit(&who, &from, if on { "lock" } else { "unlock" }, &user, 0, true),
                    Err(e) => self.notice(&from, e),
                }
            }
            hearth_core::Body::Grant { user, minutes } => {
                let who = r.name_of(&from);
                match self.give_time(&user, minutes, "from the phone").await {
                    Ok(m) => self.audit(&who, &from, "grant", &user, m, true),
                    Err(e) => self.notice(&from, e),
                }
            }
            _ => {}
        }
    }

    /// Keep a parent action for the audit list; with `tell`, send it to the other phones
    /// (not `from`, which did it) so a second parent hears about it.
    /// Teen mode by date: from the month in `teen_from` it switches itself on, once (the
    /// field is cleared, so a parent can switch it off again); every phone is told.
    pub fn teen_by_date(&mut self) {
        let month = self.day.get(..7).unwrap_or_default().to_string();
        let mut changed = Vec::new();
        for c in &mut self.children {
            if !teen_due(c.rules.teen_from.as_deref(), &month) {
                continue;
            }
            let rules = hearth_core::Rules { teen: Some(true), teen_from: None, ..c.rules.clone() };
            match c.set_rules(rules.clone()).and_then(|()| self.store.save_rules(&rules)) {
                Ok(()) => changed.push(c.user.clone()),
                Err(e) => warn!(user = c.user, "{e:#}: teen mode not switched on"),
            }
        }
        for user in &changed {
            info!(user, "teen mode on: the date the parents set");
            self.audit("PC", "", "teen", user, 0, true);
        }
        if let Some(r) = self.relay.as_mut().filter(|_| !changed.is_empty()) {
            for b in crate::child::rules_bodies(&self.children) {
                r.broadcast(b);
            }
        }
    }

    fn audit(&mut self, who: &str, from: &str, kind: &str, user: &str, n: u32, tell: bool) {
        let e = hearth_core::AuditEntry { at: chrono::Utc::now().timestamp(), who: who.into(), kind: kind.into(), user: user.into(), n };
        if let Err(e) = self.store.audit_add(&e) {
            warn!("{e:#}: audit entry not saved");
        }
        if let Some(r) = self.relay.as_mut().filter(|_| tell) {
            r.broadcast_others(hearth_core::Body::Audit { entries: vec![e], new: true }, from, |h| h.proto >= 8);
        }
    }

    fn notice(&mut self, to: &str, text: String) {
        if let Some(r) = self.relay.as_mut() {
            r.send(to, hearth_core::Body::Notice { text });
        }
    }

    /// Extra time for a child today (phone, `hearthd grant` or the parent PIN), applied on the
    /// spot. Returns the minutes given (at most 4 h at once).
    pub async fn give_time(&mut self, user: &str, minutes: u32, via: &str) -> Result<u32, String> {
        let day = self.day.clone();
        let Some(c) = self.children.iter_mut().find(|c| c.user == user) else { return Err(format!("No child called {user} on this PC.")) };
        let m = minutes.min(240);
        c.bonus += Duration::from_secs(m as u64 * 60);
        if let Err(e) = self.store.save_bonus(&day, c.uid, c.bonus.as_secs()) {
            error!(user, "{e:#}: extra time applied but not saved");
        }
        info!(user, minutes = m, via, "parent gave time");
        c.answer = (c.answer.0 + 1, format!("Your parent gave you {m} more minutes."));
        self.enf.announce = true;
        self.tick().await; // free the session now, not at the next tick
        Ok(m)
    }

    /// Lock a child for the rest of today, or lift that lock, applied on the spot.
    pub async fn set_lock(&mut self, user: &str, on: bool, via: &str) -> Result<(), String> {
        let day = self.day.clone();
        let Some(c) = self.children.iter_mut().find(|c| c.user == user) else { return Err(format!("No child called {user} on this PC.")) };
        if c.parent_lock != on {
            c.parent_lock = on;
            if let Err(e) = self.store.set_parent_lock(&day, c.uid, on) {
                error!(user, "{e:#}: lock applied but not saved");
            }
            info!(user, on, via, "parent lock");
            let text = if on { "Your parent locked the PC for today." } else { "Your parent unlocked the PC." };
            c.answer = (c.answer.0 + 1, text.into());
        }
        self.enf.announce = true;
        self.tick().await; // lock (or free) the session now, not at the next tick
        Ok(())
    }

    /// The parent PIN typed in a child's session. Every use and every lockout is reported to
    /// the phones, so a child who learned the PIN shows up.
    async fn use_pin(&mut self, uid: u32, pin: &str, minutes: u32) -> String {
        let Some(user) = self.children.iter().find(|c| c.uid == uid).map(|c| c.user.clone()) else {
            return "Hearth doesn't limit this account.".into();
        };
        let stored = match self.store.setting("pin") {
            Ok(Some(s)) => s,
            Ok(None) => return "No parent PIN is set on this PC. A parent can set one with: sudo hearthd pin".into(),
            Err(e) => {
                error!("{e:#}: PIN not read");
                return "Couldn't check the PIN.".into();
            }
        };
        let now = Instant::now();
        if !self.enf.pin_fails.open(uid, now) {
            return "Too many wrong PINs. Try again in 15 minutes.".into();
        }
        let alert = |kind: &str, app: String| hearth_core::Body::Alert { user: user.clone(), kind: kind.into(), app };
        if !crate::pin::check(&stored, pin) {
            warn!(user, "wrong parent PIN");
            if self.enf.pin_fails.fail(uid, now) {
                self.audit("PIN", "", "pinfail", &user, 0, false); // the alert already tells them
                if let Some(r) = self.relay.as_mut() {
                    r.broadcast_where(alert("pinfail", String::new()), |h| h.proto >= 5);
                }
                return "Too many wrong PINs. Try again in 15 minutes.".into();
            }
            return "That's not the PIN.".into();
        }
        self.enf.pin_fails.ok(uid);
        match self.give_time(&user, minutes.clamp(5, 120), "with the parent PIN").await {
            Ok(m) => {
                self.audit("PIN", "", "pin", &user, m, false); // the alert already tells them
                if let Some(r) = self.relay.as_mut() {
                    r.broadcast_where(alert("pin", m.to_string()), |h| h.proto >= 5);
                }
                format!("PIN accepted: {m} more minutes.")
            }
            Err(e) => e,
        }
    }
}

/// `teen_from` ("YYYY-MM", "" = none) has come in `month` ("YYYY-MM").
fn teen_due(teen_from: Option<&str>, month: &str) -> bool {
    teen_from.is_some_and(|f| !f.is_empty() && month >= f)
}

#[cfg(test)]
mod tests {
    #[test]
    fn teen_by_date() {
        assert!(super::teen_due(Some("2027-03"), "2027-03"));
        assert!(super::teen_due(Some("2027-03"), "2028-01"));
        assert!(!super::teen_due(Some("2027-03"), "2027-02"));
        assert!(!super::teen_due(Some(""), "2027-03"));
        assert!(!super::teen_due(None, "2027-03"));
    }
}

/// Whether to alert the parents that app limits are off on a child's phone: once, and again
/// only after they were back on. Teen mode has nothing to enforce there.
fn limits_alert(alerted: &mut std::collections::HashSet<String>, teen: bool, off: bool) -> bool {
    const KEY: &str = "phone_limits:";
    if !off {
        alerted.remove(KEY);
        return false;
    }
    !teen && alerted.insert(KEY.into())
}

/// A child's phone's report, checked: today or yesterday only (a late report after
/// midnight), at most 300 apps, names cleaned and capped, at most a day per app.
fn device_usage(today: chrono::NaiveDate, day: &str, apps: Vec<hearth_core::AppUse>) -> anyhow::Result<Vec<(String, u64)>> {
    let d = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")?;
    anyhow::ensure!(d == today || Some(d) == today.pred_opt(), "not today or yesterday");
    anyhow::ensure!(apps.len() <= 300, "too many apps");
    Ok(apps
        .into_iter()
        .map(|a| (a.app.chars().filter(|c| !c.is_control()).take(60).collect::<String>().trim().to_string(), a.seconds.clamp(0, 86_400) as u64))
        .filter(|(a, s)| !a.is_empty() && *s > 0)
        .collect())
}

#[cfg(test)]
mod device_usage_tests {
    use hearth_core::AppUse;

    #[test]
    fn phone_limits_alert_once() {
        let mut a = Default::default();
        assert!(!super::limits_alert(&mut a, false, false));
        assert!(super::limits_alert(&mut a, false, true), "switched off: alert");
        assert!(!super::limits_alert(&mut a, false, true), "still off: no repeat");
        assert!(!super::limits_alert(&mut a, false, false));
        assert!(super::limits_alert(&mut a, false, true), "off again after on: alert");
        let mut t = Default::default();
        assert!(!super::limits_alert(&mut t, true, true), "teen mode: no alert");
    }

    #[test]
    fn phone_reports_checked() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap();
        let apps = vec![
            AppUse { app: "YouTube".into(), seconds: 600 },
            AppUse { app: "\u{1b}[31mBad".into(), seconds: 999_999 },
            AppUse { app: "Idle".into(), seconds: 0 },
        ];
        let ok = super::device_usage(today, "2026-12-19", apps.clone()).unwrap();
        assert_eq!(ok, vec![("YouTube".to_string(), 600), ("[31mBad".to_string(), 86_400)]);
        assert!(super::device_usage(today, "2026-12-18", apps.clone()).is_ok(), "yesterday, sent after midnight");
        assert!(super::device_usage(today, "2026-12-01", apps.clone()).is_err());
        assert!(super::device_usage(today, "tomorrow", apps).is_err());
    }
}
