//! Running desktop apps per user, from the systemd cgroup tree.
//! Units follow systemd's Desktop Environment Integration naming:
//! app[-<launcher>]-<AppID>[-<RANDOM>|@<RANDOM>].scope/.service, plus D-Bus
//! activated apps as dbus-:<bus>-<AppID>@<n>.service. "-" inside IDs is escaped as \x2d.
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

/// Desktop-file app ID (without ".desktop") from a unit name, or None if it isn't an app unit.
pub fn app_id(unit: &str) -> Option<String> {
    let base = unit.strip_suffix(".scope").or_else(|| unit.strip_suffix(".service"))?;
    let base = base.split('@').next()?; // drop @RANDOM / @n
    let id = if let Some(rest) = base.strip_prefix("snap.") {
        // snap.<snap>.<app>-<UUID>: desktop ID is <snap>_<app>
        let name = rest.get(..rest.len().checked_sub(37)?)?;
        return name.split_once('.').map(|(snap, app)| format!("{snap}_{app}"));
    } else if let Some(rest) = base.strip_prefix("dbus-") {
        rest.rsplit('-').next()? // dbus-:1.2-<AppID>
    } else {
        let mut parts: Vec<&str> = base.strip_prefix("app-")?.split('-').collect();
        if parts.len() > 1 && parts.last()?.chars().all(|c| c.is_ascii_hexdigit()) {
            parts.pop(); // -<RANDOM>: a PID or hex string
        }
        if parts.len() > 1 && !parts[0].contains('.') {
            parts.remove(0); // launcher: gnome, KDE, flatpak, cinnamon...
        }
        if parts.len() != 1 {
            return None;
        }
        parts[0]
    };
    let id = id.replace("\\x2d", "-");
    (!id.is_empty() && !id.starts_with(':')).then_some(id)
}

/// Something to close: an app's own unit (the whole cgroup), or one process that runs a
/// limited app's program from somewhere else (a terminal, a renamed unit).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Cgroup(PathBuf),
    Pid(i32),
}

impl Target {
    pub fn alive(&self) -> bool {
        match self {
            Target::Cgroup(cg) => cg.exists(),
            Target::Pid(pid) => PathBuf::from(format!("/proc/{pid}")).exists(),
        }
    }
}

/// Programs seen running as each app: canonical exe path -> app IDs. Learned from app units
/// (named by the desktop) and kept in the database, so the same program started any other way
/// still counts. An exe may belong to several apps: a unit the child names after an unlimited
/// app adds that app, it can't take the program away from the limited one.
pub type Learned = HashMap<String, HashSet<String>>;

/// App ID -> what to close.
pub type Running = HashMap<String, Vec<Target>>;

/// Interpreters and helpers run many different apps: never learned, or every Python app
/// would count as the first one seen.
/// Never closed by allowlist mode: Hearth's own windows (the child asks for time from
/// them) and what the session starts for every user (notification helpers), which has
/// an entry in the root-owned autostart folder a child can't add to. Another program run
/// under one of these unit names is still closed by its learned exe.
pub fn desktop_part(app: &str) -> bool {
    app.starts_with("org.hearth.") || Path::new("/etc/xdg/autostart").join(format!("{app}.desktop")).exists()
}

fn generic(exe: &str) -> bool {
    let base = exe.rsplit('/').next().unwrap_or(exe);
    let stem = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    ["sh", "bash", "dash", "zsh", "fish", "env", "python", "perl", "ruby", "node", "java", "gjs", "bwrap", "xdg-dbus-proxy", "wine", "wine64", "wineserver"]
        .contains(&stem)
        || base.starts_with("python")
        || base.starts_with("flatpak")
        || base.starts_with("systemd")
}

/// The Flatpak app a process belongs to, from the sandbox's own .flatpak-info (the child
/// can't change it without leaving the sandbox).
fn flatpak_id(pid: i32) -> Option<String> {
    let info = fs::read_to_string(format!("/proc/{pid}/root/.flatpak-info")).ok()?;
    let mut in_app = false;
    for line in info.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_app = line == "[Application]";
        } else if in_app && let Some(name) = line.strip_prefix("name=") {
            return Some(name.trim().to_string());
        }
    }
    None
}

fn ppid(pid: i32) -> Option<i32> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status.lines().find_map(|l| l.strip_prefix("PPid:")).and_then(|v| v.trim().parse().ok())
}

/// The Steam game a process belongs to, as "steam:<AppId>": Steam starts every game (native,
/// Proton, Flatpak Steam) with SteamAppId in its environment, and its helpers inherit it.
/// Non-Steam shortcuts have SteamAppId=0 and their own SteamGameId.
fn steam_game(pid: i32) -> Option<String> {
    let env = fs::read(format!("/proc/{pid}/environ")).ok()?;
    let var = |k: &[u8]| env.split(|&b| b == 0).find_map(|kv| kv.strip_prefix(k)).map(|v| String::from_utf8_lossy(v).into_owned());
    let id = var(b"SteamAppId=").filter(|v| v != "0").or_else(|| var(b"SteamGameId=")).filter(|v| !v.is_empty() && v != "0")?;
    id.bytes().all(|b| b.is_ascii_digit()).then(|| format!("steam:{id}"))
}

/// Installed Steam games under `home` (native and Flatpak Steam, every library folder),
/// sorted by name. Tools (Proton, runtimes, redistributables) left out.
pub fn steam_games(home: &Path) -> Vec<hearth_core::Game> {
    let roots = [".local/share/Steam", ".steam/steam", ".var/app/com.valvesoftware.Steam/.local/share/Steam"];
    let mut libs: Vec<PathBuf> = Vec::new();
    for r in roots {
        let root = home.join(r);
        libs.push(root.join("steamapps"));
        let vdf = fs::read_to_string(root.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
        libs.extend(vdf_values(&vdf, "path").map(|p| PathBuf::from(p).join("steamapps")));
    }
    let mut games: Vec<hearth_core::Game> = Vec::new();
    for lib in libs {
        let Ok(entries) = fs::read_dir(&lib) else { continue };
        for e in entries.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if !(n.starts_with("appmanifest_") && n.ends_with(".acf")) {
                continue;
            }
            let acf = fs::read_to_string(e.path()).unwrap_or_default();
            let (Some(id), Some(name)) = (vdf_values(&acf, "appid").next(), vdf_values(&acf, "name").next()) else { continue };
            let tool = name.starts_with("Proton") || name.starts_with("Steam Linux Runtime") || name.starts_with("Steamworks");
            if !tool && !games.iter().any(|g| g.id == format!("steam:{id}")) {
                games.push(hearth_core::Game { id: format!("steam:{id}"), name });
            }
        }
    }
    games.sort_by(|a, b| a.name.cmp(&b.name));
    games
}

/// `"key"  "value"` lines of Valve's KeyValues text (.acf, .vdf).
fn vdf_values<'a>(text: &'a str, key: &'a str) -> impl Iterator<Item = String> + 'a {
    text.lines().filter_map(move |l| {
        let mut parts = l.split('"').filter(|p| !p.trim().is_empty());
        (parts.next()? == key).then(|| parts.next().map(|v| v.replace("\\\\", "\\")))?
    })
}

fn exe(pid: i32) -> Option<String> {
    fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned())
}

/// Running apps of `uid` (app ID -> what to close) and newly learned (app, exe) pairs.
/// Walks every cgroup of the user, sessions included, so a program launched from a
/// terminal or under a made-up unit name is still found: by its Flatpak ID, or by an exe
/// learned from its real app unit. Empty cgroups (unit exiting) are skipped.
/// ponytail: rescanned every tick; inotify on the tree if 15 s ever feels slow. A copy of
/// a program to another path is a new exe; match by content hash if that turns up.
pub fn running(uid: u32, learned: &Learned) -> (Running, Vec<(String, String)>) {
    let user = PathBuf::from(format!("/sys/fs/cgroup/user.slice/user-{uid}.slice"));
    let app_slice = user.join(format!("user@{uid}.service/app.slice"));
    let mut out = Running::new();
    let mut new = Vec::new();
    let mut stack = vec![user];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            }
        }
        let Ok(procs) = fs::read_to_string(dir.join("cgroup.procs")) else { continue };
        let pids: Vec<i32> = procs.lines().filter_map(|l| l.parse().ok()).collect();
        if pids.is_empty() {
            continue;
        }
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let unit = dir.starts_with(&app_slice).then(|| app_id(&name)).flatten();
        if let Some(id) = &unit {
            out.entry(id.clone()).or_default().push(Target::Cgroup(dir.clone()));
        }
        for &pid in &pids {
            let fp = flatpak_id(pid);
            let exe = exe(pid);
            // Learn only from the unit's own top process: a terminal's unit also holds
            // whatever was started in it, which isn't the terminal.
            let top = ppid(pid).is_none_or(|pp| !pids.contains(&pp));
            if let (true, Some(id), None, Some(exe)) = (top, &unit, &fp, &exe)
                && !generic(exe)
                && !learned.get(exe).is_some_and(|ids| ids.contains(id))
            {
                new.push((id.clone(), exe.clone()));
            }
            let mut ids: HashSet<String> = exe.as_ref().and_then(|e| learned.get(e)).into_iter().flatten().cloned().collect();
            ids.extend(fp);
            // A Steam game counts as itself and towards "games" (all games together).
            if let Some(g) = steam_game(pid) {
                ids.insert(g);
                ids.insert("games".into());
            }
            for id in ids {
                if Some(&id) != unit.as_ref() {
                    out.entry(id).or_default().push(Target::Pid(pid));
                }
            }
        }
    }
    new.sort();
    new.dedup();
    (out, new)
}

/// SIGTERM (polite close): every process in the cgroup, or the one process.
pub fn term(t: &Target) {
    let pids = match t {
        Target::Cgroup(cg) => fs::read_to_string(cg.join("cgroup.procs")).unwrap_or_default().lines().filter_map(|l| l.parse().ok()).collect(),
        Target::Pid(pid) => vec![*pid],
    };
    for pid in pids {
        // SAFETY: plain syscall; an exited PID just returns ESRCH.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
}

/// SIGKILL: the whole cgroup, including children forked meanwhile (cgroup v2, kernel
/// 5.14+), or the one process.
pub fn kill(t: &Target) {
    match t {
        Target::Cgroup(cg) => kill_cgroup(cg),
        // SAFETY: plain syscall; an exited PID just returns ESRCH.
        Target::Pid(pid) => unsafe {
            libc::kill(*pid, libc::SIGKILL);
        },
    }
}

fn app_slice(uid: u32) -> PathBuf {
    PathBuf::from(format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice"))
}

/// Is the user's app.slice frozen (cgroup v2 freezer)? Read from the kernel, not remembered,
/// so a restart of hearthd never leaves a child's apps frozen.
pub fn frozen(uid: u32) -> bool {
    fs::read_to_string(app_slice(uid).join("cgroup.freeze")).is_ok_and(|s| s.trim() == "1")
}

/// Freeze (or thaw) every app of the user, apps started meanwhile included: they keep their
/// state and simply wait. The desktop itself (session.slice) keeps running, so the lock
/// screen works.
pub fn freeze(uid: u32, on: bool) -> std::io::Result<()> {
    fs::write(app_slice(uid).join("cgroup.freeze"), if on { "1" } else { "0" })
}

pub fn kill_cgroup(cg: &Path) {
    let _ = fs::write(cg.join("cgroup.kill"), "1");
}

#[cfg(test)]
mod tests {
    use super::app_id;

    #[test]
    fn generic_programs_are_not_learned() {
        for e in ["/usr/bin/python3.12", "/usr/bin/bash", "/bin/sh", "/usr/bin/node", "/usr/bin/flatpak-spawn", "/usr/lib/jvm/bin/java"] {
            assert!(super::generic(e), "{e}");
        }
        for e in ["/usr/lib/firefox/firefox", "/usr/bin/konsole", "/opt/minecraft-launcher/minecraft-launcher"] {
            assert!(!super::generic(e), "{e}");
        }
    }

    #[test]
    fn finds_own_processes_by_exe() {
        // This test process isn't in an app unit, but once its exe is learned as an app it
        // counts as that app, wherever it runs.
        let me = std::process::id() as i32;
        let exe = super::exe(me).unwrap();
        let uid = unsafe { libc::getuid() };
        let learned = super::Learned::from([(exe, ["org.example.Game".to_string()].into())]);
        let (found, _) = super::running(uid, &learned);
        // Only where the cgroup tree is readable and we're inside user-<uid>.slice (not CI containers).
        if std::path::Path::new(&format!("/sys/fs/cgroup/user.slice/user-{uid}.slice")).exists() {
            assert!(found.get("org.example.Game").is_some_and(|t| t.contains(&super::Target::Pid(me))));
        }
    }

    #[test]
    fn steam_games_by_environment_and_manifest() {
        let mut child = std::process::Command::new("sleep").arg("5").env("SteamAppId", "4242").spawn().unwrap();
        let pid = child.id() as i32;
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(super::steam_game(pid).as_deref(), Some("steam:4242"));
        assert_eq!(super::steam_game(std::process::id() as i32), None);
        let uid = unsafe { libc::getuid() };
        if std::path::Path::new(&format!("/sys/fs/cgroup/user.slice/user-{uid}.slice")).exists() {
            let (found, _) = super::running(uid, &Default::default());
            assert!(found.get("steam:4242").is_some_and(|t| t.contains(&super::Target::Pid(pid))));
            assert!(found.get("games").is_some_and(|t| t.contains(&super::Target::Pid(pid))));
        }
        child.kill().unwrap();
        let _ = child.wait();

        let home = std::env::temp_dir().join(format!("hearth-steam-{}", std::process::id()));
        let lib = home.join(".local/share/Steam/steamapps");
        let other = home.join("games/SteamLibrary/steamapps");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let acf = |id, name| format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"{id}\"\n\t\"name\"\t\t\"{name}\"\n}}\n");
        std::fs::write(lib.join("libraryfolders.vdf"), format!("\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n", other.parent().unwrap().display())).unwrap();
        std::fs::write(lib.join("appmanifest_570.acf"), acf(570, "Dota 2")).unwrap();
        std::fs::write(lib.join("appmanifest_1493710.acf"), acf(1493710, "Proton Experimental")).unwrap();
        std::fs::write(other.join("appmanifest_105600.acf"), acf(105600, "Terraria")).unwrap();
        let g = super::steam_games(&home);
        assert_eq!(g.iter().map(|g| (g.id.as_str(), g.name.as_str())).collect::<Vec<_>>(), [("steam:570", "Dota 2"), ("steam:105600", "Terraria")]);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn names() {
        let a = |u| app_id(u).as_deref().map(str::to_owned);
        assert_eq!(a("app-gnome-org.gnome.Evince-12345.scope").as_deref(), Some("org.gnome.Evince"));
        assert_eq!(a("app-flatpak-org.telegram.desktop-4321.scope").as_deref(), Some("org.telegram.desktop"));
        assert_eq!(a("app-KDE-org.kde.okular@0f3a9c.service").as_deref(), Some("org.kde.okular"));
        assert_eq!(a("app-org.kde.konsole-1234.scope").as_deref(), Some("org.kde.konsole"));
        assert_eq!(a("app-gnome-firefox-999.scope").as_deref(), Some("firefox"));
        assert_eq!(a("app-cinnamon-google\\x2dchrome-77.scope").as_deref(), Some("google-chrome"));
        assert_eq!(a("dbus-:1.2-org.gnome.Nautilus@0.service").as_deref(), Some("org.gnome.Nautilus"));
        assert_eq!(a("app-gnome-firefox_firefox-5.scope").as_deref(), Some("firefox_firefox"));
        assert_eq!(a("snap.firefox.firefox-392a5b7d-2e45-43b6-82d8-cacddce9bb18.scope").as_deref(), Some("firefox_firefox"));
        assert_eq!(a("snap.code-insiders.code-insiders-392a5b7d-2e45-43b6-82d8-cacddce9bb18.scope").as_deref(), Some("code-insiders_code-insiders"));
        assert_eq!(a("snap.x.scope"), None);
        assert_eq!(a("pipewire.service"), None);
        assert_eq!(a("app.slice"), None);
        assert_eq!(a("dbus-:1.2-org.freedesktop.portal.Desktop@0.service").as_deref(), Some("org.freedesktop.portal.Desktop"));
    }
}
