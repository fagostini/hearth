//! Modules on the PC: separate packages (hearth-learning, ...) running as their own system
//! user, never as root. They reach hearthd through org.hearth.Modules1 and get messages
//! back as signals sent only to their own bus name.
//!
//! A module package installs:
//! - `/usr/share/hearth/modules.d/<id>`: one line, its cap (e.g. `learning.v1`), which the
//!   PC's Hello lists so the app shows the module;
//! - a systemd unit with `User=hearth-<id>` (DynamicUser is fine): hearthd accepts calls
//!   for module `<id>` only from that user (or root);
//! - a D-Bus policy that lets only `hearth-<id>` own `org.hearth.Module.<id>` and lets root
//!   send to it. hearthd sends that name `org.hearth.Module1` signals:
//!   `Received(v: q, payload: s)` (a parent's phone sent the module a message, JSON) and
//!   `Event(user: s, app: s, kind: s, minutes: u, detail: s)` (a child's app reported
//!   practice through org.hearth.Events1).
use crate::{Daemon, child::status_body};
use std::{path::PathBuf, time::Duration};
use tracing::{info, warn};

/// Largest module payload accepted from a module (relay messages should stay small).
pub const MAX_PAYLOAD: usize = 32 * 1024;
/// Most time one Credit call may add.
pub const MAX_CREDIT: Duration = Duration::from_secs(60 * 60);

fn dir() -> PathBuf {
    PathBuf::from(std::env::var("HEARTH_MODULES").unwrap_or("/usr/share/hearth/modules.d".into()))
}

/// Module ids are bus-name and user-name parts: lowercase letters, digits, '-'.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Installed modules as (id, cap). Read on every use, so installing or removing a module
/// package needs no restart.
pub fn installed() -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir()) else { return Vec::new() };
    let mut out: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().into_string().ok()?;
            let cap = std::fs::read_to_string(e.path()).ok()?.trim().to_string();
            (valid_id(&id) && cap.starts_with(&format!("{id}.v"))).then_some((id, cap))
        })
        .collect();
    out.sort();
    out
}

pub fn caps() -> Vec<String> {
    installed().into_iter().map(|(_, cap)| cap).collect()
}

/// The user name of `uid`, through NSS (so systemd's dynamic users resolve too).
fn user_name(uid: u32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: buffers are ours and sized as passed; `out` is only read when set.
    let rc = unsafe { libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr().cast(), buf.len(), &mut out) };
    if rc != 0 || out.is_null() {
        return None;
    }
    // SAFETY: getpwuid_r succeeded, so pw_name points into `buf`, NUL-terminated.
    Some(unsafe { std::ffi::CStr::from_ptr(pw.pw_name) }.to_string_lossy().into_owned())
}

/// May this caller act for module `id`? Root, or the module's own user `hearth-<id>`.
pub fn may_act_for(uid: u32, id: &str) -> bool {
    valid_id(id) && (uid == 0 || user_name(uid).is_some_and(|n| n == format!("hearth-{id}")))
}

impl Daemon {
    /// A module's message to the parents' phones; only phones whose app has the module.
    /// Returns how many phones it went to.
    pub fn module_send(&mut self, id: &str, payload: &str) -> Result<u32, String> {
        if !installed().iter().any(|(i, _)| i == id) {
            return Err(format!("module {id} isn't installed"));
        }
        let payload: serde_json::Value = serde_json::from_str(payload).map_err(|e| format!("payload isn't JSON: {e}"))?;
        let r = self.relay.as_mut().ok_or("no relay configured")?;
        let prefix = format!("{id}.v");
        let v = installed().into_iter().find(|(i, _)| i == id).and_then(|(_, c)| c[prefix.len()..].parse().ok()).unwrap_or(1);
        Ok(r.broadcast_where(hearth_core::Body::Module { id: id.into(), v, payload }, |caps| caps.iter().any(|c| c.starts_with(&prefix))))
    }

    /// Extra time for a child from a module (e.g. earned by practice). Shown to the child
    /// like a parent's answer; phones get a fresh status.
    /// ponytail: per-call cap only; add a daily cap per module if one ever over-credits.
    pub fn credit(&mut self, id: &str, user: &str, seconds: u32, reason: &str) -> Result<(), String> {
        let c = self.children.iter_mut().find(|c| c.user == user).ok_or(format!("no child called {user}"))?;
        let add = Duration::from_secs(seconds as u64).min(MAX_CREDIT);
        c.bonus += add;
        if let Err(e) = self.store.save_bonus(&self.day, c.uid, c.bonus.as_secs()) {
            warn!(user, "{e:#}: module credit applied but not saved");
        }
        let m = add.as_secs() / 60;
        info!(module = id, user, minutes = m, reason, "module added time");
        c.answer = (c.answer.0 + 1, if reason.is_empty() { format!("You earned {m} more minutes.") } else { format!("{reason}: {m} more minutes.") });
        if let Some(r) = self.relay.as_mut().filter(|r| r.paired() > 0) {
            r.broadcast(status_body(&self.children, &self.status));
        }
        Ok(())
    }

    /// Hand a signal to one installed module (if it's running; otherwise it's dropped).
    async fn to_module<B: serde::Serialize + zbus::zvariant::DynamicType>(&self, id: &str, signal: &str, body: &B) {
        let dest = format!("org.hearth.Module.{id}");
        if let Err(e) = self.conn.emit_signal(Some(dest.as_str()), "/org/hearth/Daemon1", "org.hearth.Module1", signal, body).await {
            warn!(module = id, %e, "signal to module failed");
        }
    }

    /// A phone's message for module `id`.
    pub async fn module_received(&self, id: &str, v: u16, payload: &serde_json::Value) {
        if installed().iter().any(|(i, _)| i == id) {
            self.to_module(id, "Received", &(v, payload.to_string())).await;
        } else {
            warn!(module = id, "message for a module this PC doesn't have");
        }
    }

    /// A child's app reported practice: every installed module hears it, with the child
    /// named by hearthd (from the caller's UID), not by the app.
    pub async fn report(&self, uid: u32, app: &str, kind: &str, minutes: u32, detail: &str) {
        let Some(c) = self.children.iter().find(|c| c.uid == uid) else { return };
        for (id, _) in installed() {
            self.to_module(&id, "Event", &(c.user.as_str(), app, kind, minutes, detail)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn installed_modules_and_callers() {
        let dir = std::env::temp_dir().join(format!("hearth-modules-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("learning"), "learning.v1\n").unwrap();
        std::fs::write(dir.join("Bad.Name"), "Bad.Name.v1").unwrap(); // not a valid id
        std::fs::write(dir.join("route"), "other.v1").unwrap(); // cap for another id
        // SAFETY: tests in this binary that read HEARTH_MODULES are only this one.
        unsafe { std::env::set_var("HEARTH_MODULES", &dir) };
        assert_eq!(super::installed(), vec![("learning".into(), "learning.v1".into())]);
        assert_eq!(super::caps(), vec!["learning.v1".to_string()]);
        assert!(super::may_act_for(0, "learning"));
        assert!(!super::may_act_for(0, "../etc"));
        // The test runs as an ordinary user, not hearth-learning.
        let me = unsafe { libc::getuid() };
        assert!(me == 0 || !super::may_act_for(me, "learning"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
