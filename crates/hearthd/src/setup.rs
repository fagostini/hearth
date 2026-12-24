//! `sudo hearthd setup`: first-run wizard. Picks the child accounts (creating them if
//! needed), checks they aren't administrators, warns about Malcontent's own limits,
//! fixes the nss-resolve DNS bypass, writes /etc/hearth/hearthd.toml, starts the
//! services and offers to pair the parent's phone. `--kid-pc` adds learning apps from
//! Flathub (always allowed) and turns Malcontent's screen time limits off.
use crate::config;
use anyhow::{Context, bail};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::Path,
    process::Command,
};

const CONFIG: &str = "/etc/hearth/hearthd.toml";
const NSSWITCH: &str = "/etc/nsswitch.conf";
const FIREFOX_POLICIES: &str = "/etc/firefox/policies/policies.json";
/// Managed-policy folders of Chrome-family browsers (deb/rpm, and Ubuntu's snap Chromium).
/// We write our own `hearth.json` in each; packaging removes it on uninstall.
/// Flatpak browsers don't see /etc: see `flatpak_policies`.
pub const CHROMIUM_POLICY_DIRS: &[&str] = &[
    "/etc/opt/chrome/policies/managed",
    "/etc/chromium/policies/managed",
    "/etc/chromium-browser/policies/managed",
    "/etc/brave/policies/managed",
    "/etc/opt/edge/policies/managed",
];

/// `setup --kid-pc`: learning apps installed from Flathub for everyone and always allowed
/// for the children (they stay open when time is up).
/// ponytail: three apps; a picker by age when someone asks for more.
const KID_APPS: &[(&str, &str)] =
    &[("org.kde.gcompris", "GCompris (activities, 2-10)"), ("org.tuxpaint.Tuxpaint", "Tux Paint (drawing)"), ("org.kde.ktouch", "KTouch (typing)")];

/// Terminal emulators, by desktop app ID: blocked for a child whose desktop is locked down.
/// ponytail: hand-kept list; a terminal that isn't on it can be blocked from the parent app.
const TERMINALS: &[&str] = &[
    "org.gnome.Terminal", "org.gnome.Console", "org.gnome.Ptyxis", "org.kde.konsole", "org.kde.yakuake",
    "xfce4-terminal", "mate-terminal", "lxterminal", "qterminal", "xterm", "debian-xterm", "debian-uxterm",
    "com.gexperts.Tilix", "kitty", "Alacritty", "org.wezfurlong.wezterm", "com.mitchellh.ghostty", "foot",
];

struct Child {
    /// Desktop app IDs blocked from the start (the terminals, with a locked-down desktop).
    blocked: Vec<String>,
    always_allowed: Vec<String>,
    user: String,
    school: u32,
    weekend: u32,
    allowed: Option<String>,
    safesearch: bool,
}

pub async fn run(kid_pc: bool) -> anyhow::Result<()> {
    anyhow::ensure!(nix_is_root(), "run it as root: sudo hearthd setup");
    println!("Hearth setup\n============\n");
    if Path::new(CONFIG).exists() && !yes(&format!("{CONFIG} exists. Replace it?"), false)? {
        println!("Nothing changed. Edit {CONFIG} by hand, or change rules from the parent app.");
        return Ok(());
    }

    println!("Each child needs their own Linux account, without administrator rights.");
    println!("Hearth tells children apart by account: siblings sharing one account share one set of rules.\n");
    let mut users = pick_children()?;
    while users.is_empty() || yes("Create another account for a child?", users.is_empty())? {
        match create_account()? {
            Some(u) => users.push(u),
            None if users.is_empty() => bail!("no child accounts, nothing to set up"),
            None => break,
        }
    }

    let mut children = Vec::new();
    for user in users {
        println!("\nRules for {user} (the parent app can change them later):");
        let school = number("  Minutes per day, Monday to Friday", 120)?;
        let weekend = number("  Minutes per day, Saturday and Sunday", 180)?;
        let allowed = loop {
            let w = ask("  Allowed hours (HH:MM-HH:MM, or \"any\")", "07:00-20:00")?;
            if w == "any" {
                break None;
            }
            match config::parse_window(&w) {
                Ok(_) => break Some(w),
                Err(e) => println!("  {e}"),
            }
        };
        let safesearch = yes("  Turn on web filtering (SafeSearch on Google, Bing, DuckDuckGo, YouTube)?", true)?;
        // With --kid-pc the profile offers to turn them off instead.
        if !kid_pc && malcontent_limits(config::uid_of(&fs::read_to_string("/etc/passwd")?, &user).unwrap_or(0)).await {
            println!(
                "  Warning: GNOME Parental Controls (Malcontent) also limits {user}'s screen time. Two tools\n  \
                 would lock the same session. Turn its screen time limits off in Settings > Parental Controls."
            );
        }
        let mut child = Child { user, school, weekend, allowed, safesearch, always_allowed: vec![], blocked: vec![] };
        lock_down(&mut child, kid_pc).await?;
        children.push(child);
    }

    if kid_pc {
        kid_pc_setup(&mut children).await?;
    }

    println!("\nThe parent app talks to this PC through an ntfy relay. Messages are end to end");
    println!("encrypted: the relay can't read them. Use the public one, or your own ntfy server.");
    let relay = ask("Relay", "https://ntfy.sh")?;

    if children.iter().any(|c| c.safesearch) {
        fix_nss_resolve()?;
        browser_policies()?;
    }

    fs::create_dir_all("/etc/hearth")?;
    // Readable by hearth-dns (a DynamicUser); it holds no secrets.
    fs::write(CONFIG, config_toml(&children, &relay)).with_context(|| CONFIG)?;
    println!("\nWrote {CONFIG}.");
    if Path::new("/var/lib/hearth/hearth.db").exists() {
        println!("Children Hearth already knew keep the rules they had; the ones above apply to new children.");
    }

    for args in [&["enable", "hearth-dns.service", "hearthd.service"][..], &["restart", "hearth-dns.service", "hearthd.service"]] {
        let ok = Command::new("systemctl").args(args).status().is_ok_and(|s| s.success());
        anyhow::ensure!(ok, "systemctl {} failed; see: journalctl -u hearthd", args[0]);
    }
    println!("Hearth is running. Children see it the next time they log in.\n");

    if yes("Pair the parent's phone now? (install the Hearth app first)", true)? {
        // The daemon needs a moment to start and reach the relay.
        for i in 0.. {
            match crate::show_pairing_code(false, None).await {
                Ok(()) => break,
                Err(_) if i < 10 => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
                Err(e) => {
                    println!("Couldn't get a pairing code ({e}). Try later: sudo hearthd pair");
                    break;
                }
            }
        }
    } else {
        println!("Pair later with: sudo hearthd pair");
    }
    Ok(())
}

/// The kid-PC profile: learning apps from Flathub, always allowed for the children, and
/// Malcontent's own screen time limits off (two tools locking one session fight).
async fn kid_pc_setup(children: &mut [Child]) -> anyhow::Result<()> {
    println!("\nKid-ready PC");
    let run = |args: &[&str]| Command::new(args[0]).args(&args[1..]).status().is_ok_and(|s| s.success());
    if !run(&["flatpak", "--version"]) {
        println!("  Flatpak isn't installed, so no apps were added. Install it (e.g. sudo apt install flatpak) and run setup again.");
    } else {
        for (_, name) in KID_APPS {
            println!("  {name}");
        }
        if yes("  Install these from Flathub, for everyone on this PC?", true)? {
            let ok = run(&["flatpak", "remote-add", "--system", "--if-not-exists", "flathub", "https://dl.flathub.org/repo/flathub.flatpakrepo"])
                && run(&[&["flatpak", "install", "--system", "--noninteractive", "flathub"][..], &KID_APPS.iter().map(|(id, _)| *id).collect::<Vec<_>>()].concat());
            if ok {
                for c in children.iter_mut() {
                    c.always_allowed = KID_APPS.iter().map(|(id, _)| id.to_string()).collect();
                }
                println!("  Installed. They stay open for the children when time is up (the parent app can change that).");
            } else {
                println!("  Installing failed (network?). Nothing else changed; run setup again later.");
            }
        }
    }
    let passwd = fs::read_to_string("/etc/passwd")?;
    for c in children.iter() {
        let uid = config::uid_of(&passwd, &c.user).unwrap_or(0);
        if malcontent_limits(uid).await && yes(&format!("  Turn off GNOME Parental Controls' screen time limits for {}? Hearth takes over.", c.user), true)? {
            match malcontent_off(uid).await {
                Ok(()) => println!("  Done."),
                Err(e) => println!("  Couldn't ({e}). Turn them off in Settings > Parental Controls."),
            }
        }
    }
    Ok(())
}

/// A locked-down desktop: no terminal (so no `systemd-run`, no programs started by hand) and
/// no apps installed into the child's own Flatpak folder (a browser of their own would skip
/// the browser policies). Offered to everyone, suggested for a kid's PC.
/// ponytail: a text console (Ctrl+Alt+F3) still gives a shell; its time counts and the web
/// filter applies there, but app limits don't.
async fn lock_down(c: &mut Child, kid_pc: bool) -> anyhow::Result<()> {
    if !yes(&format!("  Lock down {}'s desktop? (no terminal, no installing apps of their own)", c.user), kid_pc)? {
        return Ok(());
    }
    c.blocked = TERMINALS.iter().map(|t| t.to_string()).collect();
    let uid = config::uid_of(&fs::read_to_string("/etc/passwd")?, &c.user).unwrap_or(0);
    match no_user_flatpaks(uid).await {
        Ok(()) => println!("  Done: terminals are blocked, and Flatpak won't install apps for {} alone.", c.user),
        Err(_) => println!(
            "  Terminals are blocked. Installing Flatpak apps of their own couldn't be turned off: that needs\n  \
             GNOME Parental Controls (the malcontent package). Install it and run setup again."
        ),
    }
    Ok(())
}

/// Malcontent's app filter, which Flatpak obeys: nothing into the user's own installation.
async fn no_user_flatpaks(uid: u32) -> anyhow::Result<()> {
    let conn = zbus::Connection::system().await?;
    let path = format!("/org/freedesktop/Accounts/User{uid}");
    let p = zbus::Proxy::new(&conn, "org.freedesktop.Accounts", path, "com.endlessm.ParentalControls.AppFilter").await?;
    p.set_property("AllowUserInstallation", false).await?;
    Ok(())
}

async fn malcontent_off(uid: u32) -> anyhow::Result<()> {
    let conn = zbus::Connection::system().await?;
    let path = format!("/org/freedesktop/Accounts/User{uid}");
    let p = zbus::Proxy::new(&conn, "org.freedesktop.Accounts", path, "com.endlessm.ParentalControls.SessionLimits").await?;
    p.set_property("LimitType", 0u32).await?;
    Ok(())
}

/// Lists the people accounts and asks which belong to children. Admins are refused:
/// they could undo Hearth.
fn pick_children() -> anyhow::Result<Vec<String>> {
    let passwd = fs::read_to_string("/etc/passwd")?;
    let group = fs::read_to_string("/etc/group")?;
    let people = people(&passwd);
    if people.is_empty() {
        return Ok(vec![]);
    }
    println!("Accounts on this PC:");
    for u in &people {
        let admin = config::is_admin(&group, u) || crate::has_sudo(u);
        println!("  {u}{}", if admin { "  (administrator)" } else { "" });
    }
    loop {
        let line = ask("Which are children's accounts? (names separated by spaces, or empty for none)", "")?;
        let picked: Vec<String> = line.split_whitespace().map(String::from).collect();
        let mut ok = true;
        for u in &picked {
            if !people.contains(u) {
                println!("  There's no account called {u}.");
                ok = false;
            } else if config::is_admin(&group, u) || crate::has_sudo(u) {
                println!("  {u} is an administrator. A child's account must be a standard one:");
                println!("  remove it from the admin group first (Ubuntu: sudo deluser {u} sudo; Fedora: sudo gpasswd -d {u} wheel).");
                ok = false;
            }
        }
        if ok {
            return Ok(picked);
        }
    }
}

/// Accounts of people: normal UIDs with a login shell.
fn people(passwd: &str) -> Vec<String> {
    passwd
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            let uid: u32 = f.get(2)?.parse().ok()?;
            let shell = f.get(6).copied().unwrap_or("");
            ((1000..60000).contains(&uid) && !shell.ends_with("nologin") && !shell.ends_with("false")).then(|| f[0].to_string())
        })
        .collect()
}

fn create_account() -> anyhow::Result<Option<String>> {
    let name = ask("New account name (lower case, e.g. mia; empty to skip)", "")?;
    if name.is_empty() {
        return Ok(None);
    }
    if !valid_name(&name) {
        println!("  Use lower-case letters, digits, - or _, starting with a letter.");
        return Ok(None);
    }
    let ok = Command::new("useradd").args(["-m", "-s", "/bin/bash", &name]).status().is_ok_and(|s| s.success())
        && Command::new("passwd").arg(&name).status().is_ok_and(|s| s.success());
    if !ok {
        println!("  Couldn't create {name}.");
        return Ok(None);
    }
    println!("  Created {name}. It appears on the login screen.");
    Ok(Some(name))
}

fn valid_name(n: &str) -> bool {
    n.len() <= 32
        && n.starts_with(|c: char| c.is_ascii_lowercase())
        && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// GNOME's own screen time limits for this account, through Malcontent's AccountsService
/// extension. LimitType 0 = no limit. Absent (not GNOME, or no Malcontent) = false.
async fn malcontent_limits(uid: u32) -> bool {
    let Ok(conn) = zbus::Connection::system().await else { return false };
    let path = format!("/org/freedesktop/Accounts/User{uid}");
    let Ok(p) = zbus::Proxy::new(&conn, "org.freedesktop.Accounts", path, "com.endlessm.ParentalControls.SessionLimits").await
    else {
        return false;
    };
    p.get_property::<u32>("LimitType").await.is_ok_and(|t| t != 0)
}

/// With `resolve` in nsswitch's hosts line, programs ask systemd-resolved over D-Bus
/// instead of DNS, and the query leaves as systemd-resolve, not as the child, so the
/// per-child redirect never sees it. Without it they use DNS through resolv.conf.
/// Where authselect manages the file (Fedora), editing it isn't enough: an authselect update
/// writes `resolve` back. There setup switches to a copy of the current profile without it.
fn fix_nss_resolve() -> anyhow::Result<()> {
    let Ok(text) = fs::read_to_string(NSSWITCH) else { return Ok(()) };
    let Some(fixed) = without_nss_resolve(&text) else { return Ok(()) };
    println!("\nThis PC looks up names through systemd-resolved directly ({NSSWITCH}), which");
    println!("would let children get around web filtering. Hearth can switch it to plain DNS");
    println!("(still through systemd-resolved, so nothing else changes).");
    if yes("Change it? (a backup is kept)", true)? {
        if let Some(current) = authselect_current() {
            authselect_without_resolve(&current)?;
            println!("Changed through authselect: profile custom/hearth, a copy of {current}.");
            return Ok(());
        }
        fs::copy(NSSWITCH, format!("{NSSWITCH}.hearth-backup"))?;
        fs::write(NSSWITCH, fixed)?;
        println!("Changed. Backup: {NSSWITCH}.hearth-backup");
    } else {
        println!("Not changed: web filtering can be bypassed on this PC.");
    }
    Ok(())
}

/// Browsers' own DNS-over-HTTPS goes around Hearth's resolver. A locked policy turns it off,
/// and the child (no admin rights) can't change files in /etc.
pub fn browser_policies() -> anyhow::Result<()> {
    println!("\nBrowsers can send their own encrypted DNS (\"secure DNS\"), which skips web filtering.");
    if !yes("Turn it off in Firefox and Chrome-based browsers? (applies to everyone on this PC)", true)? {
        println!("Not changed: a child could turn on secure DNS in a browser to get around filtering.");
        return Ok(());
    }
    for dir in CHROMIUM_POLICY_DIRS {
        fs::create_dir_all(dir)?;
        fs::write(Path::new(dir).join("hearth.json"), CHROMIUM_POLICY)?;
    }
    firefox_policy(Path::new(FIREFOX_POLICIES))?;
    if Path::new(FLATPAK).exists() {
        let (firefox, chromium) = flatpak_policies(Path::new(FLATPAK), std::env::consts::ARCH);
        firefox_policy(&firefox)?;
        fs::create_dir_all(chromium.parent().unwrap())?;
        fs::write(&chromium, CHROMIUM_POLICY)?;
    }
    println!("Done. Restart any open browser for it to apply.");
    Ok(())
}

const CHROMIUM_POLICY: &str = "{\"DnsOverHttpsMode\": \"off\"}\n";
const FLATPAK: &str = "/var/lib/flatpak";

/// Where Flatpak browsers read system policies (they can't see /etc), under the system
/// installation `root`: Firefox from its systemconfig extension (Firefox 115+), Chromium from
/// an extension point of its own (version "1"). Root-owned, like /etc. Packaging removes both.
/// ponytail: Flathub's Firefox and Chromium; Brave's and Chrome's Flatpaks have no such
/// place, so there the DoH host block and canary in dns.rs are all there is.
fn flatpak_policies(root: &Path, arch: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    (
        root.join(format!("extension/org.mozilla.firefox.systemconfig/{arch}/stable/policies/policies.json")),
        root.join(format!("extension/org.chromium.Chromium.Extension.hearth/{arch}/1/policies/managed/hearth.json")),
    )
}

/// DoH off and locked in the Firefox policies file at `path`, keeping what an admin put there.
fn firefox_policy(path: &Path) -> anyhow::Result<()> {
    let existing = fs::read_to_string(path).ok();
    let merged = with_firefox_doh_off(existing.as_deref())?;
    fs::create_dir_all(path.parent().unwrap())?;
    // Uninstalling puts the backup back; an empty policy set if there was no file before.
    // Not overwritten on a second setup run, so it stays the pre-Hearth original.
    let backup = format!("{}.hearth-backup", path.display());
    if !Path::new(&backup).exists() {
        fs::write(&backup, existing.as_deref().unwrap_or("{}\n"))?;
    }
    fs::write(path, merged)?;
    Ok(())
}

/// Firefox reads one policies.json: keep whatever an admin already put there.
fn with_firefox_doh_off(existing: Option<&str>) -> anyhow::Result<String> {
    let mut v: serde_json::Value = match existing {
        Some(t) => serde_json::from_str(t).context("existing Firefox policies.json isn't valid JSON")?,
        None => serde_json::json!({}),
    };
    anyhow::ensure!(v.is_object() && v.get("policies").is_none_or(|p| p.is_object()), "unexpected Firefox policies.json layout");
    v["policies"]["DNSOverHTTPS"] = serde_json::json!({ "Enabled": false, "Locked": true });
    Ok(serde_json::to_string_pretty(&v)? + "\n")
}

/// authselect's current profile and features ("local with-silent-lastlog"), if it manages
/// this system's nsswitch.conf.
fn authselect_current() -> Option<String> {
    let out = std::process::Command::new("authselect").args(["current", "-r"]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

const AUTHSELECT_PROFILE: &str = "/etc/authselect/custom/hearth";

/// Select custom/hearth: `current`'s profile with `resolve` out of its hosts line, same
/// features. `hearth-from` keeps `current` so uninstalling can select it again.
fn authselect_without_resolve(current: &str) -> anyhow::Result<()> {
    let run = |args: &[&str]| -> anyhow::Result<()> {
        let st = std::process::Command::new("authselect").args(args).status().context("authselect")?;
        anyhow::ensure!(st.success(), "authselect {} failed", args.join(" "));
        Ok(())
    };
    let mut words = current.split_whitespace();
    let base = words.next().context("no authselect profile")?;
    let _ = fs::remove_dir_all(AUTHSELECT_PROFILE); // a half-done earlier run
    run(&["create-profile", "hearth", "-b", base, "--symlink-pam", "--symlink-dconf"])?;
    let file = format!("{AUTHSELECT_PROFILE}/nsswitch.conf");
    if let Some(fixed) = template_without_resolve(&fs::read_to_string(&file)?) {
        fs::write(&file, fixed)?;
    }
    fs::write(format!("{AUTHSELECT_PROFILE}/hearth-from"), format!("{current}\n"))?;
    let mut args = vec!["select", "custom/hearth"];
    args.extend(words);
    args.push("--force");
    run(&args)
}

/// An authselect nsswitch template without the `resolve` module (and its `[...]` action) on
/// its hosts line. Not split on spaces: the line has `{if "feature":...}` blocks.
fn template_without_resolve(text: &str) -> Option<String> {
    let mut changed = false;
    let out: Vec<String> = text
        .lines()
        .map(|l| {
            if !l.starts_with("hosts:") {
                return l.to_string();
            }
            let mut line = l.to_string();
            while let Some(i) = line.match_indices("resolve").map(|(i, _)| i).find(|&i| {
                let before = line[..i].chars().last();
                let after = line[i + 7..].chars().next();
                matches!(before, Some(' ' | '}')) && matches!(after, None | Some(' '))
            }) {
                let mut end = i + 7;
                if line[end..].starts_with(" [") {
                    end += line[end..].find(']').map_or(0, |j| j + 1);
                }
                if line[end..].starts_with(' ') {
                    end += 1;
                }
                line.replace_range(i..end, "");
                changed = true;
            }
            line
        })
        .collect();
    changed.then(|| out.join("\n") + "\n")
}

/// The file without `resolve` (and its `[...]` action) on the hosts line, with `dns`
/// present. None if there's nothing to change.
fn without_nss_resolve(text: &str) -> Option<String> {
    let mut changed = false;
    let out: Vec<String> = text
        .lines()
        .map(|l| {
            let Some(rest) = l.strip_prefix("hosts:") else { return l.to_string() };
            let words: Vec<&str> = rest.split_whitespace().collect();
            if !words.contains(&"resolve") {
                return l.to_string();
            }
            changed = true;
            let mut kept = Vec::new();
            let mut skip_action = false;
            for w in words {
                if w == "resolve" {
                    skip_action = true;
                    continue;
                }
                if skip_action && w.starts_with('[') {
                    continue;
                }
                skip_action = false;
                kept.push(w);
            }
            if !kept.contains(&"dns") {
                kept.push("dns");
            }
            format!("hosts:      {}", kept.join(" "))
        })
        .collect();
    changed.then(|| out.join("\n") + "\n")
}

fn config_toml(children: &[Child], relay: &str) -> String {
    let mut s = String::from(
        "# Written by `hearthd setup`. Each child's rules below are imported into the database\n\
         # on first start; after that the parent app edits them.\n",
    );
    s += &format!("relay = {relay:?}\ngrace_seconds = 60\n");
    for c in children {
        s += &format!("\n[[child]]\nuser = {:?}\ndaily_minutes = {}\n", c.user, c.school);
        if let Some(w) = &c.allowed {
            s += &format!("allowed = {w:?}\n");
        }
        if !c.always_allowed.is_empty() {
            s += &format!("always_allowed = {:?}\n", c.always_allowed); // before any [table]
        }
        for d in ["sat", "sun"] {
            s += &format!("[child.weekday.{d}]\ndaily_minutes = {}\n", c.weekend);
        }
        if !c.blocked.is_empty() {
            s += "[child.apps]\n";
            for a in &c.blocked {
                s += &format!("{a:?} = 0\n");
            }
        }
        if c.safesearch {
            s += "[child.web]\nsafesearch = true\n";
        }
    }
    s
}

fn nix_is_root() -> bool {
    // ponytail: /proc/self/status instead of a libc dependency for one geteuid().
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).map(|l| l.split_whitespace().nth(2) == Some("0")))
        .unwrap_or(false)
}

fn ask(prompt: &str, default: &str) -> anyhow::Result<String> {
    if default.is_empty() {
        print!("{prompt}: ");
    } else {
        print!("{prompt} [{default}]: ");
    }
    io::stdout().flush()?;
    let mut line = String::new();
    anyhow::ensure!(io::stdin().lock().read_line(&mut line)? > 0, "input ended");
    let line = line.trim();
    Ok(if line.is_empty() { default.to_string() } else { line.to_string() })
}

fn yes(prompt: &str, default: bool) -> anyhow::Result<bool> {
    loop {
        match ask(prompt, if default { "Y/n" } else { "y/N" })?.to_lowercase().as_str() {
            "y/n" => return Ok(default),
            "y" | "yes" => return Ok(true),
            "n" | "no" => return Ok(false),
            _ => println!("  Please answer y or n."),
        }
    }
}

fn number(prompt: &str, default: u32) -> anyhow::Result<u32> {
    loop {
        match ask(prompt, &default.to_string())?.parse::<u32>() {
            Ok(n) if n <= 1440 => return Ok(n),
            _ => println!("  A number of minutes from 0 to 1440."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firefox_policy_merge() {
        let fresh: serde_json::Value = serde_json::from_str(&super::with_firefox_doh_off(None).unwrap()).unwrap();
        assert_eq!(fresh["policies"]["DNSOverHTTPS"]["Locked"], true);
        let kept = super::with_firefox_doh_off(Some(r#"{"policies":{"DisableTelemetry":true}}"#)).unwrap();
        let kept: serde_json::Value = serde_json::from_str(&kept).unwrap();
        assert_eq!(kept["policies"]["DisableTelemetry"], true);
        assert_eq!(kept["policies"]["DNSOverHTTPS"]["Enabled"], false);
        assert!(super::with_firefox_doh_off(Some("[1]")).is_err());
        assert!(super::with_firefox_doh_off(Some("not json")).is_err());
    }

    #[test]
    fn flatpak_browser_policies() {
        let root = std::env::temp_dir().join(format!("hearth-flatpak-{}", std::process::id()));
        let (firefox, chromium) = flatpak_policies(&root, "x86_64");
        assert!(firefox.ends_with("extension/org.mozilla.firefox.systemconfig/x86_64/stable/policies/policies.json"));
        assert!(chromium.ends_with("extension/org.chromium.Chromium.Extension.hearth/x86_64/1/policies/managed/hearth.json"));
        firefox_policy(&firefox).unwrap();
        firefox_policy(&firefox).unwrap(); // a second setup run
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&firefox).unwrap()).unwrap();
        assert_eq!(v["policies"]["DNSOverHTTPS"]["Locked"], true);
        assert_eq!(fs::read_to_string(format!("{}.hearth-backup", firefox.display())).unwrap(), "{}\n", "the backup stays the original");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nss_resolve_removed() {
        let fedora = "passwd: files\nhosts:      files myhostname mdns4_minimal [NOTFOUND=return] resolve [!UNAVAIL=return] dns\n";
        let fixed = without_nss_resolve(fedora).unwrap();
        assert!(fixed.contains("hosts:      files myhostname mdns4_minimal [NOTFOUND=return] dns\n"));
        assert!(fixed.starts_with("passwd: files\n"));
        assert_eq!(without_nss_resolve("hosts: files resolve\n").unwrap(), "hosts:      files dns\n");
        assert!(without_nss_resolve("hosts: files mdns4_minimal [NOTFOUND=return] dns\n").is_none()); // Ubuntu

        // authselect's template (Fedora 41 "local"), {if} blocks kept whole.
        let t = "passwd: files\nhosts:      files myhostname {if \"with-mdns4\":mdns4_minimal [NOTFOUND=return] }resolve [!UNAVAIL=return] dns\n";
        assert_eq!(
            template_without_resolve(t).unwrap(),
            "passwd: files\nhosts:      files myhostname {if \"with-mdns4\":mdns4_minimal [NOTFOUND=return] }dns\n"
        );
        assert!(template_without_resolve("hosts: files dns resolver_x\n").is_none());
    }

    #[test]
    fn written_config_loads() {
        let kids = [
            Child { user: "mia".into(), school: 90, weekend: 150, allowed: Some("07:00-20:00".into()), safesearch: true, always_allowed: vec!["org.kde.gcompris".into()], blocked: TERMINALS.iter().map(|t| t.to_string()).collect() },
            Child { user: "leo".into(), school: 0, weekend: 0, allowed: None, safesearch: false, always_allowed: vec![], blocked: vec![] },
        ];
        let cfg: config::Config = toml::from_str(&config_toml(&kids, "https://ntfy.sh")).unwrap();
        assert_eq!(cfg.relay.as_deref(), Some("https://ntfy.sh"));
        let r = cfg.child[0].to_rules().unwrap();
        assert_eq!((r.school_minutes, r.weekend_minutes, r.school_window.as_deref()), (90, 150, Some("07:00-20:00")));
        assert!(cfg.child[0].web.is_some() && cfg.child[1].web.is_none());
        assert_eq!(r.allowed.as_deref(), Some(&["org.kde.gcompris".to_string()][..]), "kid-pc apps stay open");
        assert_eq!(cfg.child[1].to_rules().unwrap().allowed, None);
        // A locked-down desktop: every terminal blocked, and the rules pass the phone's checks.
        assert_eq!(r.apps.len(), TERMINALS.len());
        assert!(r.apps.iter().all(|a| a.minutes == 0) && r.apps.iter().any(|a| a.app == "org.gnome.Terminal"));
        assert!(config::days_from(&r).is_ok());
        assert!(cfg.child[1].to_rules().unwrap().apps.is_empty());
    }

    #[test]
    fn people_and_names() {
        let p = "root:x:0:0::/root:/bin/bash\nkid:x:1001:1001::/home/kid:/bin/bash\nsvc:x:1002:1002::/:/usr/sbin/nologin\n";
        assert_eq!(people(p), ["kid"]);
        assert!(valid_name("mia-2") && !valid_name("Mia") && !valid_name("2mia") && !valid_name(""));
    }
}
