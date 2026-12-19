//! The tick: count time, close apps over their limit, lock and log out sessions, save.
use crate::{
    Daemon,
    accounting::{Action, action, capped, counts, outside, remaining},
    apps,
    child::{apply_web, save_usage, status_body},
    dns, session, today,
};
use chrono::Datelike;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use tracing::{error, info, warn};

pub const TICK: Duration = Duration::from_secs(15);
const CHECKPOINT: Duration = Duration::from_secs(30);
/// After a graceful logout request, how long before TerminateSession.
const FORCE_AFTER: Duration = Duration::from_secs(10);

/// What the tick remembers between runs.
pub struct State {
    /// Sessions whose desktop sets IdleHint: GNOME-based ones from the start (a film watched
    /// right after login never goes idle), others once they've been seen idle.
    /// ponytail: name list; add desktops as they're confirmed to manage IdleHint.
    idle_aware: HashSet<String>,
    ending: HashMap<String, Instant>,   // session id -> SIGTERM sent
    closing: HashMap<apps::Target, Instant>, // app cgroup or process -> SIGTERM sent
    last: Instant,
    last_wall: chrono::DateTime<chrono::Local>,
    last_save: Instant,
    /// Send the phones a status after this tick (a parent's change took effect).
    pub announce: bool,
    /// Wrong parent PIN guesses per child account.
    pub pin_fails: crate::pin::Limiter,
    /// on_limit = "pause": freeze apps instead of logging out.
    pause: bool,
}

impl State {
    pub fn new(pause: bool) -> Self {
        Self {
            idle_aware: HashSet::new(),
            ending: HashMap::new(),
            closing: HashMap::new(),
            last: Instant::now(),
            last_wall: chrono::Local::now(),
            last_save: Instant::now(),
            announce: false,
            pin_fails: Default::default(),
            pause,
        }
    }
}

/// Desktops that start each app in its own systemd unit (app-….scope/.service), so an app
/// can be closed without touching the desktop itself.
/// ponytail: name list; add desktops as they're confirmed.
fn app_units(desktop: &str) -> bool {
    ["gnome", "ubuntu", "pop", "kde", "plasma"].iter().any(|d| desktop.contains(d))
}

/// Time used up, but keep the always-allowed apps open instead of locking? Not at bedtime or
/// under a parent's lock, not logged out, and only on desktops listed in [app_units].
fn allowed_only(over_limit: bool, outside_hours: bool, parent_lock: bool, has_allowed: bool, desktops: &[&str]) -> bool {
    over_limit && !outside_hours && !parent_lock && has_allowed && !desktops.is_empty() && desktops.iter().all(|d| app_units(d))
}

/// Closing the same app this many times within REOPEN_WINDOW is an alert.
const REOPENS: usize = 3;
const REOPEN_WINDOW: Duration = Duration::from_secs(10 * 60);

/// Note one more close of an app; true once it has been reopened too often.
fn reopened(times: &mut Vec<Instant>, now: Instant) -> bool {
    times.retain(|t| now - *t < REOPEN_WINDOW);
    times.push(now);
    times.len() >= REOPENS
}

/// Queue a tamper alert for the phones, once per kind and app a day.
fn alert(alerted: &mut HashSet<String>, user: &str, out: &mut Vec<hearth_core::Body>, kind: &str, app: &str) {
    if alerted.insert(format!("{kind}:{app}")) {
        warn!(user, kind, app, "tamper alert");
        out.push(hearth_core::Body::Alert { user: user.into(), kind: kind.into(), app: app.into() });
    }
}

/// SIGTERM each target, SIGKILL what's still there FORCE_AFTER later. True if a new
/// SIGTERM went out (something was opened again since the last close).
fn close(closing: &mut HashMap<apps::Target, Instant>, now: Instant, user: &str, app: &str, targets: Vec<apps::Target>, why: &str) -> bool {
    let mut fresh = false;
    for cg in targets {
        match closing.get(&cg) {
            None => {
                info!(user, app, why, "closing");
                apps::term(&cg);
                closing.insert(cg, now);
                fresh = true;
            }
            // Far past the kill time: a new instance reusing the cgroup path
            // (D-Bus activated .service), so it gets a SIGTERM first too.
            Some(t) if now - *t >= FORCE_AFTER + 2 * TICK => {
                info!(user, app, why, "closing");
                apps::term(&cg);
                closing.insert(cg, now);
                fresh = true;
            }
            Some(t) if now - *t >= FORCE_AFTER => {
                warn!(user, app, "app still open, killing");
                apps::kill(&cg);
            }
            Some(_) => {}
        }
    }
    fresh
}

impl Daemon {
    pub async fn tick(&mut self) {
        self.teen_by_date(); // the day it switches lags midnight by one tick
        let st = &mut self.enf;
        let now = Instant::now();
        let delta = capped(now - st.last, TICK);
        st.last = now;

        // Wall clock only decides the day; log jumps (time zone or clock changes).
        let wall = chrono::Local::now();
        let wall_delta = (wall - st.last_wall).num_seconds() - delta.as_secs() as i64;
        let jumped = wall_delta.abs() > 5 * 60;
        if jumped {
            warn!(jump_s = wall_delta, "wall clock jumped");
        }
        let mut alerts = Vec::new();
        st.last_wall = wall;

        let new_day = today();
        if new_day != self.day {
            if let Err(e) = save_usage(&self.store, &self.day, &self.children) {
                error!("{e:#}: yesterday's usage not saved");
            }
            for c in &mut self.children {
                // Load, don't zero: the clock may have gone back to a day that already has
                // usage (dual-boot RTC, NTP fix, BIOS clock), and the next save would erase it.
                let store = &self.store;
                let load = || -> anyhow::Result<_> {
                    let apps = store.load_apps(&new_day, c.uid)?.into_iter().map(|(a, s)| (a, Duration::from_secs(s)));
                    Ok((store.load(&new_day, c.uid)?, apps.collect(), store.load_bonus(&new_day, c.uid)?))
                };
                let (used, apps, bonus) = load().unwrap_or_else(|e| {
                    error!(user = c.user, "{e:#}: starting the day from zero");
                    (0, Default::default(), 0)
                });
                (c.used, c.app_used, c.bonus) = (Duration::from_secs(used), apps, Duration::from_secs(bonus));
                c.parent_lock = store.parent_lock(&new_day, c.uid).unwrap_or(false);
                c.alerted.clear();
                c.goal_told = false;
                c.pending = None;
            }
            self.day = new_day;
        }

        let sessions = match session::list(&self.conn, &self.mgr, &self.uids).await {
            Ok(s) => s,
            Err(e) => {
                warn!(%e, "logind query failed");
                return;
            }
        };
        let input_age = self.activity.input_age(now);
        st.ending.retain(|id, _| sessions.iter().any(|s| &s.id == id));
        st.idle_aware.retain(|id| sessions.iter().any(|s| &s.id == id));
        let manages_idle = |s: &session::Info| s.idle || ["gnome", "ubuntu", "pop"].iter().any(|d| s.desktop.contains(d));
        st.idle_aware.extend(sessions.iter().filter(|s| manages_idle(s)).map(|s| s.id.clone()));

        let mut reached = Vec::new();
        let mut teens = HashSet::new();
        for c in &mut self.children {
            let mine: Vec<_> = sessions.iter().filter(|s| s.uid == c.uid).collect();
            let counting = mine.iter().any(|s| {
                let hint = st.idle_aware.contains(&s.id).then_some(s.idle);
                counts(s.active, s.locked, hint, input_age)
            });
            if counting {
                c.used += delta;
            }
            // Only a child at the PC can have changed the clock (dual-boot clocks fix themselves
            // at boot, before anyone logs in).
            if jumped && !mine.is_empty() {
                alert(&mut c.alerted, &c.user, &mut alerts, "clock", "");
            }

            let today = &c.days[wall.weekday().num_days_from_monday() as usize];
            let limit = Duration::from_secs(today.minutes * 60) + c.bonus;
            // Teen mode: the daily time and app limits only warn; hours and a parent's lock stay.
            let teen = c.rules.teen == Some(true);
            if teen {
                teens.insert(c.user.clone());
                let goal = Duration::from_secs(c.goal.unwrap_or(today.minutes) * 60) + c.bonus;
                if !c.goal_told && c.used >= goal {
                    c.goal_told = true;
                    c.answer = (c.answer.0 + 1, format!("You reached your goal for today ({} min). Your call: time for a break?", goal.as_secs() / 60));
                }
            }
            let over_limit = !teen && c.used >= limit;
            let outside_hours = outside(today.window, wall.time());
            let over = over_limit || outside_hours || c.parent_lock;
            c.over_hours = over && !over_limit && !c.parent_lock;
            // Daily time used up and the child has always-allowed apps: close every other app
            // instead of locking. Bedtime and a parent's lock still lock. Only on desktops that
            // start each app in its own unit, where apps can be told apart from the desktop.
            // ponytail: a program in no app unit and never learned stays open; rare there.
            let allowed = c.rules.allowed.as_deref().unwrap_or_default();
            let desktops: Vec<&str> = mine.iter().map(|s| s.desktop.as_str()).collect();
            // Allowlist mode: the same, all day.
            let apps_only = c.rules.apps_only == Some(true) && !teen;
            let only_allowed = allowed_only(over_limit || apps_only, outside_hours, c.parent_lock, !allowed.is_empty(), &desktops);
            if only_allowed && !c.only_allowed {
                info!(user = c.user, apps_only, "closing all but the allowed apps");
                let text = if over_limit { "Time's up. Only your always-allowed apps stay open." } else { "Only your allowed apps can be used now." };
                c.answer = (c.answer.0 + 1, text.into());
            }
            c.only_allowed = only_allowed;

            // Per-app "time open": only limited apps are tracked. An app with two
            // units (e.g. Flatpak + launcher scope) counts once.
            if (!c.app_limits.is_empty() && !teen) || only_allowed {
                let (running, new) = apps::running(c.uid, &self.learned);
                for (app, exe) in new {
                    if let Err(e) = self.store.learn(&app, &exe) {
                        warn!(app, exe, "{e:#}: learned program not saved");
                    }
                    self.learned.entry(exe).or_default().insert(app);
                }
                // A process that also runs as an allowed app (a shared program) stays.
                let keep: HashSet<apps::Target> =
                    running.iter().filter(|(a, _)| only_allowed && allowed.contains(a)).flat_map(|(_, t)| t.iter().cloned()).collect();
                for (app, targets) in running {
                    if only_allowed && !allowed.contains(&app) && !apps::desktop_part(&app) {
                        let targets = targets.into_iter().filter(|t| !keep.contains(t)).collect();
                        if close(&mut st.closing, now, &c.user, &app, targets, "not always-allowed")
                            && reopened(c.closes.entry(app.clone()).or_default(), now)
                        {
                            alert(&mut c.alerted, &c.user, &mut alerts, "reopen", &app);
                        }
                        continue;
                    }
                    let Some(limit) = c.app_limits.get(&app) else { continue };
                    let used = c.app_used.entry(app.clone()).or_default();
                    if counting {
                        *used += delta;
                    }
                    if *used >= *limit {
                        // A process outside the app's own unit: started from a terminal, a
                        // renamed launcher or a copy.
                        // (Steam games always run as processes of Steam's own unit.)
                        let game = app == "games" || app.starts_with("steam:");
                        let elsewhere = !game && targets.iter().any(|t| matches!(t, apps::Target::Pid(_)));
                        if close(&mut st.closing, now, &c.user, &app, targets, "app limit reached") {
                            if reopened(c.closes.entry(app.clone()).or_default(), now) {
                                alert(&mut c.alerted, &c.user, &mut alerts, "reopen", &app);
                            }
                            if elsewhere {
                                alert(&mut c.alerted, &c.user, &mut alerts, "elsewhere", &app);
                            }
                        }
                    }
                }
            }
            // Wind-down: time up on a desktop with app units -> lock and freeze the apps instead
            // of logging out; they resume with more time (or tomorrow). Always-allowed apps
            // mode keeps its apps running instead.
            let pause_here = st.pause && !desktops.is_empty() && desktops.iter().all(|d| app_units(d));
            let freeze = over && pause_here && !only_allowed;
            if freeze != apps::frozen(c.uid) {
                info!(user = c.user, freeze, "pausing or resuming the apps");
                if let Err(e) = apps::freeze(c.uid, freeze) {
                    warn!(user = c.user, %e, "apps not frozen or thawed");
                }
            }
            if !over {
                c.unlocks = 0;
                c.over_since = None; // back inside the window, or a new day reset `used`
            } else if c.over_since.is_none() && !mine.is_empty() {
                // Kept across logouts, so logging in again doesn't restart the grace period.
                let reason = if c.parent_lock {
                    "locked by a parent"
                } else if only_allowed {
                    "daily limit, always-allowed apps only"
                } else if over_limit {
                    "daily limit"
                } else {
                    "outside allowed hours"
                };
                info!(user = c.user, reason, "enforcing");
                c.over_since = Some(now);
                reached.push(c.user.clone());
            }
            if only_allowed && over {
                c.over_since = Some(now); // no lock now; a later one (bedtime) gets its full grace
            }
            // Teen mode: only the allowed hours end the day (-1 = no end at all).
            let left = match (teen, today.window) {
                (true, None) => -1,
                (true, w) => remaining(Duration::MAX, c.used, w, wall.time()).as_secs() as i64,
                (false, w) => remaining(limit, c.used, w, wall.time()).as_secs() as i64,
            };
            let state = if over { "over" } else { "ok" };
            let answer = if c.answer.0 == 0 { String::new() } else { format!("{}|{}", c.answer.0, c.answer.1) };
            self.status.lock().unwrap().insert(c.uid, (left, state.into(), answer));
            // Over and logged out, but lingering keeps the child's apps running (they'd
            // run uncounted, outside any session). Turn linger off and close them.
            if over && mine.is_empty() {
                if session::lingers(&c.user) {
                    warn!(user = c.user, "linger on while over the limit, turning it off");
                    alert(&mut c.alerted, &c.user, &mut alerts, "linger", "");
                    if let Err(e) = self.mgr.set_user_linger(c.uid, false, false).await {
                        warn!(user = c.user, %e, "linger not turned off");
                    }
                }
                if let Some(slice) = session::apps_left(c.uid) {
                    info!(user = c.user, "apps still running after logout, closing");
                    apps::kill_cgroup(&slice);
                }
            }
            let grace = if pause_here { Duration::MAX } else { self.grace }; // paused: never log out
            for s in mine.into_iter().filter(|_| !only_allowed) {
                let over_for = c.over_since.map(|t| now - t);
                // Paused sessions get re-locked; a child who keeps unlocking shows up.
                if pause_here && !s.locked && over_for.is_some_and(|t| t >= self.grace) {
                    c.unlocks += 1;
                    if c.unlocks >= 3 {
                        alert(&mut c.alerted, &c.user, &mut alerts, "unlocks", "");
                    }
                }
                let res = match action(over_for, grace, s.locked) {
                    Action::Nothing => continue,
                    Action::Lock => self.mgr.lock_session(&s.id).await,
                    Action::Terminate => match st.ending.get(&s.id) {
                        None if session::end_gracefully(s) => {
                            info!(user = c.user, session = s.id, "logging out");
                            st.ending.insert(s.id.clone(), now);
                            Ok(())
                        }
                        Some(t) if now - *t < FORCE_AFTER => Ok(()),
                        _ => {
                            info!(user = c.user, session = s.id, "terminating");
                            self.mgr.terminate_session(&s.id).await
                        }
                    },
                };
                if let Err(e) = res {
                    warn!(user = c.user, session = s.id, %e, "enforcement failed");
                }
            }
        }

        // A child's phone stopped reporting (off, offline, or Hearth Kid removed).
        if let Some(r) = self.relay.as_mut() {
            for user in r.quiet_kids(crate::relay::unix_now()) {
                warn!(child = user, "child's phone stopped reporting");
                alerts.push(hearth_core::Body::Alert { user, kind: "phone_quiet".into(), app: String::new() });
            }
        }

        // Teen mode: the phone sees totals only, no tamper alerts.
        alerts.retain(|a| !matches!(a, hearth_core::Body::Alert { user, .. } if teens.contains(user)));
        if let Some(r) = self.relay.as_mut() {
            for a in alerts {
                r.broadcast_where(a, |h| h.proto >= 5); // older phones can't open it
            }
        }
        if !reached.is_empty() || std::mem::take(&mut st.announce) {
            if let Some(r) = self.relay.as_mut().filter(|r| r.paired() > 0) {
                r.broadcast(status_body(&self.children, &self.status)); // a child just hit a limit
            }
        }

        // ponytail: no shutdown hook; a crash or stop loses at most one checkpoint (30 s).
        if now - st.last_save >= CHECKPOINT {
            // A full disk or I/O error mustn't stop enforcement: log, keep counting, retry.
            if let Err(e) = save_usage(&self.store, &self.day, &self.children) {
                error!("{e:#}: usage not saved, retrying at the next checkpoint");
            }
            // `systemctl restart nftables` (flush ruleset) silently drops our table.
            if self.children.iter().any(|c| c.rules.web.is_some()) && !dns::nft_present().await {
                warn!("firewall table gone, putting it back");
                apply_web(&self.children, &self.web_path).await;
            }
            st.closing.retain(|t, _| t.alive());
            st.last_save = now;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn allowed_apps_only_replace_the_daily_limit_lock() {
        use super::allowed_only as a;
        assert!(a(true, false, false, true, &["gnome"]));
        assert!(a(true, false, false, true, &["kde", "ubuntu:gnome"]));
        assert!(!a(false, false, false, true, &["gnome"]), "time left");
        assert!(!a(true, true, false, true, &["gnome"]), "bedtime locks");
        assert!(!a(true, false, true, true, &["gnome"]), "a parent's lock locks");
        assert!(!a(true, false, false, false, &["gnome"]), "no allowed apps");
        assert!(!a(true, false, false, true, &[]), "logged out");
        assert!(!a(true, false, false, true, &["gnome", "xfce"]), "a desktop without app units");
    }

    #[test]
    fn a_paused_session_is_relocked_never_logged_out() {
        use crate::accounting::{action, Action};
        let hours = std::time::Duration::from_secs(10 * 3600);
        assert!(matches!(action(Some(hours), std::time::Duration::MAX, false), Action::Lock));
        assert!(matches!(action(Some(hours), std::time::Duration::MAX, true), Action::Nothing));
        assert!(matches!(action(Some(hours), std::time::Duration::from_secs(60), true), Action::Terminate), "logout mode");
    }

    #[test]
    fn reopening_three_times_in_ten_minutes_alerts() {
        let t = std::time::Instant::now();
        let m = std::time::Duration::from_secs(60);
        let mut times = Vec::new();
        assert!(!super::reopened(&mut times, t));
        assert!(!super::reopened(&mut times, t + 4 * m));
        assert!(super::reopened(&mut times, t + 9 * m));
        let mut spread = Vec::new();
        for i in 0..5 {
            assert!(!super::reopened(&mut spread, t + i * 6 * m), "one close every 6 minutes is not a loop");
        }
        let mut alerted = Default::default();
        let mut out = Vec::new();
        super::alert(&mut alerted, "mia", &mut out, "reopen", "minecraft");
        super::alert(&mut alerted, "mia", &mut out, "reopen", "minecraft");
        super::alert(&mut alerted, "mia", &mut out, "reopen", "krita");
        assert_eq!(out.len(), 2, "once per kind and app");
    }
}
