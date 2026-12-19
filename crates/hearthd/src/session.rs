//! Child sessions from logind (org.freedesktop.login1).
use zbus::{proxy, Connection, OwnedObjectPath};

#[proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
pub trait Manager {
    fn list_sessions(&self) -> zbus::Result<Vec<(String, u32, String, String, OwnedObjectPath)>>;
    fn lock_session(&self, session_id: &str) -> zbus::Result<()>;
    fn terminate_session(&self, session_id: &str) -> zbus::Result<()>;
    fn set_user_linger(&self, uid: u32, enable: bool, interactive: bool) -> zbus::Result<()>;
}

#[proxy(interface = "org.freedesktop.login1.Session", default_service = "org.freedesktop.login1")]
pub trait Session {
    #[zbus(property)]
    fn active(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn idle_hint(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn desktop(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn class(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn leader(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn scope(&self) -> zbus::Result<String>;
}

pub struct Info {
    pub id: String,
    pub uid: u32,
    pub active: bool,
    pub locked: bool,
    pub idle: bool,
    /// XDG_SESSION_DESKTOP, lower case ("gnome", "ubuntu", "kde", ...).
    pub desktop: String,
    pub leader: u32,
    pub scope: String,
}

/// User-class sessions of the given UIDs. Sessions that vanish mid-query are skipped.
pub async fn list(conn: &Connection, mgr: &ManagerProxy<'_>, uids: &[u32]) -> zbus::Result<Vec<Info>> {
    let mut out = Vec::new();
    for (id, uid, _user, _seat, path) in mgr.list_sessions().await? {
        if !uids.contains(&uid) {
            continue;
        }
        let read = async {
            let s = SessionProxy::builder(conn)
                .path(path)
                .cache_properties(zbus::proxy::CacheProperties::No)
                .build()
                .await?;
            if s.class().await? != "user" {
                return Ok(None);
            }
            let flags = (s.active().await?, s.locked_hint().await?, s.idle_hint().await?);
            let desktop = s.desktop().await.unwrap_or_default().to_ascii_lowercase();
            zbus::Result::Ok(Some((flags, desktop, s.leader().await?, s.scope().await?)))
        };
        if let Ok(Some(((active, locked, idle), mut desktop, leader, scope))) = read.await {
            if desktop.is_empty() {
                desktop = scope_desktop(uid, &scope).unwrap_or_default();
            }
            out.push(Info { id, uid, active, locked, idle, desktop, leader, scope });
        }
    }
    Ok(out)
}

/// The desktop of a session logind has none for (GDM's automatic login doesn't pass it on):
/// XDG_SESSION_DESKTOP of the oldest process in its scope that has it. That one was started
/// by the display manager before any of the user's own code ran.
fn scope_desktop(uid: u32, scope: &str) -> Option<String> {
    let procs = std::fs::read_to_string(format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/{scope}/cgroup.procs")).ok()?;
    let mut pids: Vec<u32> = procs.lines().filter_map(|l| l.parse().ok()).collect();
    pids.sort_unstable(); // ponytail: lowest PID as oldest; wraps only after millions of processes
    pids.into_iter().find_map(|pid| desktop_var(&std::fs::read(format!("/proc/{pid}/environ")).ok()?))
}

fn desktop_var(environ: &[u8]) -> Option<String> {
    environ.split(|&b| b == 0).find_map(|kv| kv.strip_prefix(b"XDG_SESSION_DESKTOP=")).filter(|v| !v.is_empty()).map(|v| String::from_utf8_lossy(v).to_ascii_lowercase())
}

/// Lingering (`loginctl enable-linger`, which a user may turn on for themself) keeps the
/// user's systemd manager, and every app it started, running after logout.
pub fn lingers(user: &str) -> bool {
    std::path::Path::new("/var/lib/systemd/linger").join(user).exists()
}

/// The user's app.slice still has processes (apps outliving the session).
pub fn apps_left(uid: u32) -> Option<std::path::PathBuf> {
    let slice = std::path::PathBuf::from(format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice"));
    let busy = std::fs::read_to_string(slice.join("cgroup.events")).is_ok_and(|e| e.lines().any(|l| l == "populated 1"));
    busy.then_some(slice)
}

/// Ask the session to end the way a normal logout would: SIGTERM every process in
/// its scope except the leader (the display manager's PAM helper). Killing the
/// leader too (what TerminateSession does) makes SDDM 0.20 treat the session as
/// crashed and leave a black screen instead of the login screen.
/// Returns false if the scope's process list can't be read (cgroup v1, gone).
pub fn end_gracefully(s: &Info) -> bool {
    let path = format!("/sys/fs/cgroup/user.slice/user-{}.slice/{}/cgroup.procs", s.uid, s.scope);
    let Ok(procs) = std::fs::read_to_string(path) else { return false };
    for pid in procs.lines().filter_map(|l| l.parse::<i32>().ok()) {
        if pid != s.leader as i32 {
            // SAFETY: plain syscall; a PID that already exited just returns ESRCH.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_from_environ() {
        assert_eq!(super::desktop_var(b"HOME=/home/mia\0XDG_SESSION_DESKTOP=ubuntu-xorg\0LANG=C\0").as_deref(), Some("ubuntu-xorg"));
        assert_eq!(super::desktop_var(b"XDG_SESSION_DESKTOP=\0"), None);
        assert_eq!(super::desktop_var(b"XDG_CURRENT_DESKTOP=GNOME\0"), None);
    }
}
