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
}

impl State {
    pub fn new() -> Self {
        Self {
            idle_aware: HashSet::new(),
            ending: HashMap::new(),
            closing: HashMap::new(),
            last: Instant::now(),
            last_wall: chrono::Local::now(),
            last_save: Instant::now(),
            announce: false,
        }
    }
}

impl Daemon {
    pub async fn tick(&mut self) {
        let st = &mut self.enf;
        let now = Instant::now();
        let delta = capped(now - st.last, TICK);
        st.last = now;

        // Wall clock only decides the day; log jumps (time zone or clock changes).
        let wall = chrono::Local::now();
        let wall_delta = (wall - st.last_wall).num_seconds() - delta.as_secs() as i64;
        if wall_delta.abs() > 5 * 60 {
            warn!(jump_s = wall_delta, "wall clock jumped");
        }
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
        for c in &mut self.children {
            let mine: Vec<_> = sessions.iter().filter(|s| s.uid == c.uid).collect();
            let counting = mine.iter().any(|s| {
                let hint = st.idle_aware.contains(&s.id).then_some(s.idle);
                counts(s.active, s.locked, hint, input_age)
            });
            if counting {
                c.used += delta;
            }

            // Per-app "time open": only limited apps are tracked. An app with two
            // units (e.g. Flatpak + launcher scope) counts once.
            if !c.app_limits.is_empty() {
                let (running, new) = apps::running(c.uid, &self.learned);
                for (app, exe) in new {
                    if let Err(e) = self.store.learn(&app, &exe) {
                        warn!(app, exe, "{e:#}: learned program not saved");
                    }
                    self.learned.entry(exe).or_default().insert(app);
                }
                for (app, targets) in running {
                    let Some(limit) = c.app_limits.get(&app) else { continue };
                    let used = c.app_used.entry(app.clone()).or_default();
                    if counting {
                        *used += delta;
                    }
                    if *used < *limit {
                        continue;
                    }
                    for cg in targets {
                        match st.closing.get(&cg) {
                            None => {
                                info!(user = c.user, app, "app limit reached, closing");
                                apps::term(&cg);
                                st.closing.insert(cg, now);
                            }
                            // Far past the kill time: a new instance reusing the cgroup path
                            // (D-Bus activated .service), so it gets a SIGTERM first too.
                            Some(t) if now - *t >= FORCE_AFTER + 2 * TICK => {
                                info!(user = c.user, app, "app limit reached, closing");
                                apps::term(&cg);
                                st.closing.insert(cg, now);
                            }
                            Some(t) if now - *t >= FORCE_AFTER => {
                                warn!(user = c.user, app, "app still open, killing");
                                apps::kill(&cg);
                            }
                            Some(_) => {}
                        }
                    }
                }
            }
            let today = &c.days[wall.weekday().num_days_from_monday() as usize];
            let limit = Duration::from_secs(today.minutes * 60) + c.bonus;
            let over_limit = c.used >= limit;
            let over = over_limit || outside(today.window, wall.time()) || c.parent_lock;
            c.over_hours = over && !over_limit && !c.parent_lock;
            if !over {
                c.over_since = None; // back inside the window, or a new day reset `used`
            } else if c.over_since.is_none() && !mine.is_empty() {
                // Kept across logouts, so logging in again doesn't restart the grace period.
                let reason = if c.parent_lock { "locked by a parent" } else if over_limit { "daily limit" } else { "outside allowed hours" };
                info!(user = c.user, reason, "enforcing");
                c.over_since = Some(now);
                reached.push(c.user.clone());
            }
            let left = remaining(limit, c.used, today.window, wall.time());
            let state = if over { "over" } else { "ok" };
            let answer = if c.answer.0 == 0 { String::new() } else { format!("{}|{}", c.answer.0, c.answer.1) };
            self.status.lock().unwrap().insert(c.uid, (left.as_secs() as i64, state.into(), answer));
            // Over and logged out, but lingering keeps the child's apps running (they'd
            // run uncounted, outside any session). Turn linger off and close them.
            if over && mine.is_empty() {
                if session::lingers(&c.user) {
                    warn!(user = c.user, "linger on while over the limit, turning it off");
                    if let Err(e) = self.mgr.set_user_linger(c.uid, false, false).await {
                        warn!(user = c.user, %e, "linger not turned off");
                    }
                }
                if let Some(slice) = session::apps_left(c.uid) {
                    info!(user = c.user, "apps still running after logout, closing");
                    apps::kill_cgroup(&slice);
                }
            }
            for s in mine {
                let res = match action(c.over_since.map(|t| now - t), self.grace, s.locked) {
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
