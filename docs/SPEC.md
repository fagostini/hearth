# 02 — Parental Controls (working name: **Hearth**)

> One app for Linux family computers: screen-time limits, per-app limits, web filtering and activity reports.
> **Language:** Rust

---

## 1. Summary

**Problem.** Qustodio, Norton Family, Bark and Kaspersky Safe Kids don't support Linux. Parents who move a family PC to Linux combine Timekpr-nExT (time limits), NextDNS or OpenDNS (web filtering) and GNOME's Malcontent (app restrictions; screen time since GNOME 50, GNOME only) by hand. No single app lets a parent set rules once and see what happened.

**Target user.** A non-technical parent with an Ubuntu, Fedora, Mint or Zorin PC, one admin account (the parent) and one or more standard accounts (the children).

**Why Rust.** The core is a root daemon that enforces rules. Memory safety and a small attack surface matter. `zbus` gives a clean system-bus API, and `nftables`/`netlink` crates give control of the network.

**Honest threat model.** Hearth stops ordinary bypasses by a child using a standard (non-admin) account. It does **not** stop booting another OS from USB, physical disk access, or a child who has the admin password. The UI says this plainly and walks the parent through firmware and GRUB passwords.

---

## 2. Scope

### MVP
- Daily screen-time allowance per child, with schedules per weekday and allowed hours (e.g. 07:00–20:00).
- An overlay in the child's session: time left, warnings at 10 and 2 minutes, then the session locks and logs out.
- Per-app limits ("Minecraft: 1 h/day"), plus app blocking.
- Web filtering per child: category blocklists, custom allow and block lists, forced SafeSearch and YouTube Restricted Mode.
- Local parent app: rules, today's usage, a 7-day history.
- Time-extension requests: the child asks, the parent approves on the same PC with their password.

### Later
- (Moved into the MVP as M5/M6, Nov 2026: the phone is the parent's main interface.) Remote dashboard and approvals through an end-to-end encrypted relay built on **ntfy** (self-hostable, or the public ntfy.sh); message format relay-agnostic; funding deferred.
- Several PCs per family with shared allowances.
- Bedtime "wind-down" mode (grayscale, notifications muted).
- Reports by email.

### Non-goals
- Reading messages, keylogging, screenshots of the child's screen. Hearth limits and reports time; it doesn't spy. (For idle detection it reads only *when* input happened, never which keys; see 6.1.)
- Protection against booting another OS or tampering with the hardware.
- Filtering inside HTTPS pages beyond domain level (no MITM certificates).

---

## 3. Architecture

```
                         system bus (D-Bus, polkit-guarded)
┌──────────────────────┐        ┌───────────────────────────────────────────┐
│ hearth-parent (Flutter)│◄──────►│ hearthd (root, systemd service)           │
│ rules, reports       │        │  ├─ RuleStore (SQLite /var/lib/hearth)    │
└──────────────────────┘        │  ├─ SessionWatcher  ← logind (login1)     │
                                │  ├─ ActivityWatcher ← evdev timestamps    │
                                │  ├─ AppWatcher      ← cgroup tree (sysfs) │
┌──────────────────────┐        │  ├─ Enforcer        → logind / systemd    │
│ hearth-agent (child  │◄──────►│  ├─ DnsFilter       (resolver :5354+/child)│
│ session, user svc)   │        │  ├─ NetGuard        → nftables rules      │
│ overlay, warnings,   │        │  └─ Accountant      (monotonic clocks)    │
│ extension requests   │        └───────────────────────────────────────────┘
└──────────────────────┘
```

### Components
- **`hearthd`** (root): the only component with privileges. It owns the rules, accounting and enforcement, and exposes `org.hearth.Daemon1` on the system bus. Parent-only methods require the polkit action `org.hearth.manage` (admin authentication).
- **`hearth-agent`** (systemd user service in each child session): the UI side only. It shows the time left, warnings and the extension-request dialog, and reports the desktop's idle-inhibitor state (e.g. video playing). It can't change anything and its reports can only *add* active time; if it's killed, `hearthd` keeps enforcing.
- **`hearth-parent`** (Flutter app for iOS, Android and Linux desktop): edits rules, shows reports and approves requests. On the family PC it talks to `hearthd` over D-Bus; on the phone, through the end-to-end encrypted relay. Decided Nov 2026: the app must be visually polished on phones, which GTK can't do (no iOS/Android); Flutter draws its own UI and covers all three platforms with one codebase. Protocol, crypto and the rules model live in a shared Rust crate (`hearth-core`) used by `hearthd` and, through `flutter_rust_bridge`, by the app.

---

## 4. Tech stack

| Crate / tool | Purpose |
|---|---|
| `zbus` | System-bus server (`hearthd`) and clients |
| `tokio` | Async runtime for the daemon |
| `rusqlite` (bundled) | Rule and usage storage |
| `hickory-server`, `hickory-resolver` | Built-in filtering DNS resolver |
| `nftables` crate (JSON API) or `rustables` | Per-UID DNS redirect and DoT/DoH blocking |
| `inotify`, `procfs` | Watching the cgroup tree, process info |
| `evdev` | Input-activity timestamps for idle detection (no grab, no key contents) |
| Flutter + `flutter_rust_bridge` | Parent app (iOS, Android, Linux desktop) |
| `chrono`, `chrono-tz` | Schedules |
| `serde`, `toml` | Blocklist manifests |
| `tracing`, `tracing-journald` | Logging to the journal |

Blocklists: well-known open category lists, downloaded and verified by checksum on a schedule.

---

## 5. Project layout

```
hearth/
├─ crates/
│  ├─ hearth-proto/      # D-Bus interface definitions, shared types
│  ├─ hearthd/           # daemon: rules, accounting, enforcement
│  │  └─ src/{main.rs, store.rs, session.rs, activity.rs, apps.rs,
│  │          unit_name.rs, enforce.rs, dns.rs, netguard.rs,
│  │          accounting.rs, polkit.rs}
│  ├─ hearth-agent/      # child-session overlay
│  └─ hearth-core/       # shared protocol, crypto, rules (also used by the app)
├─ app/                 # Flutter parent app
├─ data/
│  ├─ systemd/{hearthd.service, hearth-agent.service}
│  ├─ dbus/org.hearth.Daemon1.conf
│  ├─ polkit/org.hearth.policy
│  └─ browser-policies/{firefox-policies.json, chromium-policy.json}
└─ packaging/{deb, rpm, aur}
```

---

## 6. Key technical problems

### 6.1 Screen time across desktops (no compositor hooks)
- Use **logind** (`org.freedesktop.login1`) for sessions: list the child's sessions and watch `Active` and lock state.
- **Don't rely on logind's `IdleHint`.** logind can't detect idleness itself; it depends on the desktop to set the hint, and many don't (it stays `IdleHint=no`, `IdleSinceHint=0` on KDE Wayland and others).
- **Idle detection, primary:** `hearthd` (root) reads input-event timestamps directly from `/dev/input/event*` on the child's seat (`evdev`, no grab, it never stores key codes or contents), so a minute counts as "active" if there was input in the last 5 minutes (fixed constant for the MVP; make it a per-child setting only if parents ask). This works on every desktop and the child can't fake it. Exception: video playback without input. Count it through the agent's report of the idle inhibitor (below) or simply accept it as screen time.
- **Idle detection, secondary (agent):** the agent reads the desktop's own idle API (`ext-idle-notify-v1` on wlroots/KDE, `org.gnome.Mutter.IdleMonitor` on GNOME, KIdleTime on KDE) and inhibitor state (video playing). It's only used to *add* active time, never to subtract it, because the child can kill or fake the agent.
- Count a minute only when the session is active **and** not locked **and** (input recently **or** an idle inhibitor is active). Unknown counts as active.
- Enforce with `LockSession`, then, after a grace period, SIGTERM to every process in the session scope except the leader (a normal-looking logout), and `TerminateSession` only if it is still there 10 s later. Plain `TerminateSession` leaves SDDM 0.20 on a black screen (found in the M1 KDE test). This works on GNOME, KDE, Cinnamon, XFCE, X11 and Wayland, because logind sits below them all.

### 6.2 Per-app time without Wayland window APIs
- Desktops launch apps into systemd units under `user@UID.service/app.slice/`, named by the systemd "Desktop Environment Integration" spec: `app[-<launcher>]-<AppID>-<RANDOM>.scope` or `app[-<launcher>]-<AppID>[@<RANDOM>].service`. Examples: `app-gnome-org.gnome.Evince-12345.scope`, `app-flatpak-org.telegram.desktop-…scope`, `app-KDE-org.kde.okular@….service`, `app-cinnamon-<id>-<pid>.scope`.
- `AppWatcher` watches that cgroup tree (inotify on `/sys/fs/cgroup/user.slice/...`) and maps each unit to a desktop-file ID: strip `app-`, any launcher prefix and the random suffix, and **unescape `\x2d`** (systemd escaping of `-`).
- Parsing gotchas: the launcher field isn't consistent (GNOME may use `app-gnome-` even for Flatpaks); one app can get **two units** (e.g. both `app-flatpak-X-…` and `app-gnome-X-…` when autostarted), so group by app ID, not by unit; units may have aliases, so check all names; Flatpak's cgroup use is optional, and if systemd refuses, the app runs without its own scope, so fall back to the `/proc` match below.
- **Metric**: "app running while the session is active". It can't measure focus without compositor APIs, so the UI says "time open" instead of claiming "time in focus".
- **Block or stop**: stop the scope with systemd `StopUnit`. Block launches through Malcontent's app filter where it's available (GNOME). Elsewhere, kill the scope as soon as it appears.
- Fallback for apps without a scope (launched from a terminal): match `/proc/*/exe` against a per-rule binary list.

### 6.3 Web filtering that's hard to bypass
- **Per-UID DNS redirect**: a NAT chain on the `output` hook with `meta skuid <child>` redirects UDP/TCP 53 to `hearthd`'s resolver. `meta skuid` matches the UID of the socket that sent the packet and only works on locally generated traffic, which is exactly the case here. Other users aren't affected. Use an `inet` table so IPv6 is covered too:
  ```
  table inet hearth {
    chain dns_redirect {
      type nat hook output priority -100; policy accept;
      meta skuid 1001 meta l4proto { tcp, udp } th dport 53 redirect to :5354
      meta skuid 1002 meta l4proto { tcp, udp } th dport 53 redirect to :5355
    }
  }
  ```
  - **One listener per child:** after the redirect the resolver can't see the sender's UID, so each child gets its own port (5354, 5355, …) and the resolver applies that child's policy by port. One rule per child UID.
  - NAT rules only see the first packet of each connection; that's enough for DNS.
  - The resolver runs as root (or its own UID), so its upstream queries never match the child's UID and can't loop back.
  - **Tested (Nov 2026, nftables 1.0.9, kernel 6.8)** in an isolated user + network namespace: `nft -c` syntax check passes. UDP queries to `127.0.0.1:53` and `[::1]:53` from the matching UID reached the listener on `:5353` and the answer reached the client. With the rule set to a different UID, the same query was **not** redirected. TCP/53 tested the same way: TCP connections from the matching UID to `127.0.0.1:53` and `[::1]:53` reached the listener on `:5353`; with the rule set to another UID, both were refused (nothing listening on 53).
- **Resolver: built-in `hickory-server`** inside `hearthd` (decided). Rejected `systemd-resolved` (no per-UID config, no blocklists) and per-child `dnsmasq` (extra package and processes; `cname=` only targets local names, so SafeSearch would need hard-coded IPs; reports would mean parsing logs). Built-in gives runtime SafeSearch CNAMEs and per-query counts straight into reports. Keep the DNS parsing away from root privileges: run the resolver as its own unprivileged helper (or a task that drops privileges).
- **`nss-resolve` bypass (Fedora and others):** when `/etc/nsswitch.conf` has `resolve` on the `hosts:` line, glibc asks `systemd-resolved` over varlink instead of sending packets to port 53. Resolved makes the upstream query as its own UID, so the `meta skuid` redirect never sees it, and browsers using `getaddrinfo` (Firefox, Chromium by default) aren't filtered. Fix: the install wizard removes `resolve` from `hosts:` (on Fedora through an `authselect` profile), so lookups go to the `127.0.0.53` stub on port 53 and are redirected. Remaining hole: `resolvectl query` / the `resolve1` D-Bus API still resolve unfiltered, but that only gives the child an IP; document as a known limit. **Partly tested (Nov 2026, systemd 255, Ubuntu):** a lookup through resolved's varlink socket (`io.systemd.Resolve.ResolveHostname`, the call nss-resolve makes) needs no authentication and, under `strace`, the caller only talks to a Unix socket and sends no port-53 packet, so the redirect can't catch it. Ubuntu's default `hosts:` line uses `dns`, not `resolve` (the module isn't even installed), so Ubuntu is not affected by default. Still to test: the wizard's fix on Fedora (M4).
- **Block DoT** (TCP 853) for the child's UID, and **block known DoH endpoints** using a maintained list of IPs and domains (refreshed with the blocklists).
- **Browser policies**: install Firefox `policies.json` and Chromium managed policies that disable built-in DoH and private/incognito mode, and force SafeSearch.
- **SafeSearch** through DNS, by CNAME (plus A records as a fallback):
  - Google: `www.google.com` **and every country domain** (300+; use the list at `www.google.com/supported_domains`) → `forcesafesearch.google.com` (216.239.38.120).
  - YouTube: `www.youtube.com`, `m.youtube.com`, `youtubei.googleapis.com`, `youtube.googleapis.com`, `www.youtube-nocookie.com` → `restrict.youtube.com` (strict, 216.239.38.120) or `restrictmoderate.youtube.com` (moderate, 216.239.38.119). Don't touch other YouTube hosts (`youtube.com`, `youtu.be`, `s.ytimg.com`); Google warns it breaks YouTube.
  - Bing: `www.bing.com` → `strict.bing.com` (204.79.197.220).
  - DuckDuckGo: → `safe.duckduckgo.com`.
  - Resolve the A records at runtime instead of hard-coding the IPs; keep the IPs only as a fallback.
- VPN apps: block common VPN ports for the child's UID; flag unknown long-lived UDP flows in the report.

### 6.4 Tamper-resistant accounting
- Usage is stored per day in SQLite, owned by root (0600).
- Count with monotonic deltas (`Instant`, which on Linux excludes suspend), each capped at 2 ticks, so a suspend/resume or a stalled daemon never adds a big chunk. (Changed from `CLOCK_BOOTTIME`, which includes suspend time.) Wall-clock time is used only to decide which day it is. A child can't change the system time without admin rights anyway; log any time jump over 5 minutes.
- If `hearthd` crashes, systemd restarts it (`Restart=always`). On startup it resumes from the last checkpoint, written every 30 s.

### 6.5 Extension requests
The agent calls `RequestExtension(minutes, reason)`. The parent approves either (a) on the same PC through a polkit admin prompt, or (b) later, remotely. The daemon checks with polkit, not the agent.

---

## 7. Milestones

| # | Milestone | Exit criteria |
|---|---|---|
| M1 | Daemon + logind sessions + evdev activity accounting | Daily limit enforced on GNOME and KDE (lock → logout); idle minutes not counted on either desktop |
| M2 | Agent overlay | Child sees the countdown and warnings; killing the agent doesn't stop enforcement |
| M3 | Per-app watcher | Per-app limit works for native and Flatpak apps |
| M4 | DNS filter + nftables | Blocklists, SafeSearch, DoH/DoT bypass blocked in Firefox and Chromium |
| M5 | Relay + pairing | `hearth-core` (messages, E2E crypto); `hearthd` talks to the parent's phone through ntfy; QR pairing from the PC; remote extension approval |
| M6 | Parent app (Flutter) | Phone-first UI on iOS/Android, same app on Linux desktop: rules, today's usage, 7-day history, approvals, push notifications |
| M7 | Packaging | .deb (Ubuntu, Mint, Zorin), .rpm (Fedora), AUR; install wizard; App Store / Play Store releases |

---

## 8. Testing strategy
- **Unit:** schedule evaluation (time zones, DST, midnight rollover), accounting math (active / idle / inhibitor / unknown cases), unit name → app ID parsing (fixtures from the systemd spec examples, `\x2d` escaping, `.service` vs `.scope`, duplicate launchers), DNS rewrite rules (Google country domains, YouTube host list).
- **Integration:** run `hearthd` in a systemd-nspawn container with a test child user. Simulate sessions with `loginctl`, assert that it locks and terminates. Feed input activity through a uinput test device and assert that idle gaps aren't counted.
- **Network tests:** on Fedora with `nss-resolve` removed by the wizard, `getaddrinfo` lookups from the child UID are filtered. In the container, the child UID resolves blocked domains to sinkhole addresses. `curl --doh-url` to a known DoH server fails; another UID is unaffected.
- **Bypass checklist (manual, every release):** new browser install, Tor Browser, terminal `dig @8.8.8.8`, killing the agent, changing the time zone, a Flatpak browser, a guest session.
- **Desktops:** GNOME, KDE, Cinnamon, XFCE, on Ubuntu LTS and Fedora, in VMs.

---

## 9. Packaging and distribution
- Native packages, not Flatpak: it needs a root daemon, nftables, polkit and system D-Bus config, which a sandbox can't provide.
- `.deb` via `cargo-deb`, `.rpm` via `cargo-generate-rpm`, AUR `PKGBUILD`. Later, a PPA and a COPR repo.
- The install wizard checks: the parent account is admin, child accounts are standard, and warns if a child is in the `sudo`/`wheel` group. It also handles the `nss-resolve` fix (6.3).
- **One account per child:** Hearth keys everything on the UID, so siblings sharing one account can't be told apart. The wizard recommends separate accounts and offers to create them (fast user switching works on all target desktops). A shared account is treated as one child profile; the parent picks its rules (normally the youngest child's).
- **Malcontent coexistence (GNOME):** if Malcontent screen-time limits are enabled for a child, the wizard (and the parent app) warns that two tools would lock the same session and asks the parent to turn Malcontent's limits off. Hearth doesn't change Malcontent settings itself. It still uses Malcontent's app filter to block launches (6.2). Detect it through Malcontent's accountsservice extension (`com.endlessm.ParentalControls.SessionLimits`); confirm the interface against the GNOME 50 screen-time code at M7 (packaging).
- **License:** GPL-3.0-only.

---

## 10. Risks and mitigations

| Risk | Mitigation |
|---|---|
| Daemon bug locks out the parent | Rules never apply to admin accounts (admin = in `sudo`/`wheel`/`admin` **or** any rights in `sudo -l -U`; sudoers.d grants show in no group, found in the M1 VM test); a recovery TTY command `hearthctl pause` (needs root) |
| Root daemon becomes an attack surface | Small D-Bus API, polkit on every write, no network listener except localhost DNS, fuzz the D-Bus inputs |
| DoH/VPN bypass lists go stale | Regular list refresh; report unknown flows; be clear about limits |
| Desktop changes cgroup naming | Parser follows the systemd spec and handles known quirks; `/proc` fallback; integration tests per desktop |
| Reading `/dev/input` seen as keylogging | Store timestamps only, never key codes; small auditable `activity.rs`; documented in the UI |
| Video watched without input counted as idle | Agent reports idle inhibitors (add-only); default policy treats inhibitor time as screen time |
| Privacy/legal (children's data) | All data stays local by default; remote is opt-in and end-to-end encrypted |

---

## 11. Open questions
None open. Decided Nov 2026: stay independent of Malcontent and warn on overlap (9); ntfy for the remote relay, funding deferred (2); built-in hickory resolver, one port per child (6.3); one account per child (9); fixed 5-minute idle threshold (6.1).

---

## 12. Validation status (Nov 2026)

| Detail | Status | Source |
|---|---|---|
| logind `IdleHint` unreliable; use desktop idle APIs or own input tracking | ✅ Verified, design changed | [systemd-devel](https://lists.freedesktop.org/archives/systemd-devel/2019-May/042726.html), [KDE proposal](https://mail.kde.org/pipermail/plasma-devel/2019-May/098251.html), [KDE Wayland case](https://github.com/super-productivity/super-productivity/issues/5554) |
| App unit naming `app[-launcher]-<AppID>-<RANDOM>.scope` / `.service` | ✅ Verified | [systemd DE integration](https://systemd.io/DESKTOP_ENVIRONMENTS/), [systemd #37104](https://github.com/systemd/systemd/issues/37104), [flatpak #6676](https://github.com/flatpak/flatpak/issues/6676) |
| nftables `meta skuid` + output-hook NAT redirect | ✅ Tested locally: IPv4 + IPv6 redirected for the matching UID, other UID untouched (UDP and TCP) | [nft cheat sheet](https://kb.axx.no/nftables-cheatsheet/), [Gentoo wiki](https://wiki.gentoo.org/wiki/Nftables/en), [RHEL docs](https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/8/html/configuring_and_managing_networking/getting-started-with-nftables_configuring-and-managing-networking) |
| `nss-resolve` lookups bypass the per-UID port-53 redirect | ✅ Mechanism tested locally (varlink lookup: Unix socket only, no port 53, no auth); Ubuntu default unaffected; Fedora fix untested (M4) | [nss-resolve(8)](https://www.freedesktop.org/software/systemd/man/latest/nss-resolve.html) |
| M1 `hearthd` on real logind (Ubuntu 24.04 VM, SSH child session, keys sent via qemu monitor) | ✅ Idle not counted after 5 min; counting resumes on input; limit → logout after 30 s grace; re-login after limit ended in 13 s; usage survives restart; sudoers-only admin ignored (after fix). Not yet: desktop lock screens on GNOME/KDE | M1 VM test, Nov 2026 |
| M1 on GNOME (Ubuntu 24.04 + ubuntu-desktop-minimal, GDM autologin, Wayland) | ✅ `LockSession` locks the GNOME session (`LockedHint=yes`, screen blanks; lock screen itself not seen in screenshots); limit at exactly 3:00; logout to GDM after grace; child unlock re-locked within one 15 s tick; re-login keeps the running grace period. Known gap: restarting `hearthd` restarts the grace period (in memory only). KDE not yet tested | M1 GNOME VM test, Nov 2026 |
| M1 on KDE Plasma 5.27 X11 (SDDM 0.20, autologin and password login) | ✅ Plasma lock screen shown at the limit; logout after grace; login screen returns. Found: `TerminateSession` kills SDDM's PAM helper, SDDM treats it as a crash and leaves a black screen. Fixed: SIGTERM every process in the session scope except the leader, `TerminateSession` only after 10 s. Graceful path not re-run on GNOME; Plasma 6 / Wayland not tested | M1 KDE VM test, Nov 2026 |
| M2 agent on KDE Plasma 5.27 (notifications via `org.freedesktop.Notifications`) | ✅ Status API returns each caller's own time (admin `unlimited`, child `ok 6 minutes`); 5-min and 1-min warnings sent on time and shown. Found: a "time's up" notice lands behind the lock screen, so it was removed. Also: Plasma auto-locks after 5 idle minutes, which correctly pauses counting. Not done: GNOME run, extension requests (need the parent side, M5) | M2 KDE VM test, Nov 2026 |
| M3 per-app on KDE Plasma 5.27 (apps launched through KRunner) | ✅ Konsole runs in `app-org.kde.konsole-<hex>.scope` and was closed after its 1-minute budget (SIGTERM was enough); Firefox (snap, blocked with 0) was closed within one 15 s tick. Found: snaps use `snap.<snap>.<app>-<UUID>.scope`, not `app-*`; now parsed as `<snap>_<app>`. Apps started outside the session (e.g. over SSH) land in that session's scope and aren't seen. GNOME and Flatpak not yet run | M3 KDE VM test, Nov 2026 |\n| M4 DNS filtering in the Ubuntu 24.04 VM (child vs admin, same commands) | ✅ Child: blocked domain fails through glibc (`getent`), default `dig`, `dig @8.8.8.8` (UDP), `+tcp @1.1.1.1` and `@2001:4860:4860::8888` (IPv6); `www.google.com` → `forcesafesearch.google.com`; DoH canary NXDOMAIN; TCP to 1.1.1.1:853 refused. Admin: all unfiltered. Resolver stopped → child gets no DNS (fails closed); rules replaced cleanly on restart. Not yet: browser policies, DoH IP blocking, category blocklists, Fedora nss-resolve fix, per-query reports | M4 VM test, Nov 2026 |
| M5 relay end to end (VM `hearthd` ↔ local ntfy 2.38.1 on the host ↔ `examples/phone.rs`) | ✅ QR pairing (root only; same code reused by a second phone → not paired); child's `--ask` reached the phone, approval added 10 min twice (limit 30 → 50 min, kept in SQLite); answer shown to the child; paired phone survives restart. Relay stored 7 messages: no child name or reason in clear (pairing requests are clear but hold only public keys and the phone name). Not yet: notification button clicked in the GUI, public ntfy.sh, push to a real phone (M6) | M5 VM test, Nov 2026 |
| M6 app on a real phone (Fairphone 3, LineageOS / Android 15, debug build) ↔ local ntfy over `adb reverse` ↔ VM `hearthd` | ✅ Camera preview works; pairing by typed code; live Today (ring, used/limit); child's request arrived within 5 s; parent gave +10 instead of the +15 asked; VM applied 10 min and told the child. Found and fixed: other phones' messages on the shared topic raised a false "can't reach the PC" alarm; demo stats on the live screen; keyboard overflow on the pairing screen; raw exception text. Camera pairing tested too (QR shown on the PC screen, scanned by the parent). Later fixes: stale "can't reach" banner after reconnect; unanswered requests now resent with each status, so a restarted app still sees them. Not yet: notifications when the app is closed, release build | M6 phone test, Nov 2026 |
| Rules and history over the relay (app code on this PC ↔ local ntfy ↔ VM `hearthd`) | ✅ First start imported the TOML rules into SQLite; app received rules and 7 days of history; app change (school days 30 → 45 min, web filtering on, example.org blocked) applied at once: firewall re-pointed, `hearth-dns` reloaded within 3 s, example.org stopped resolving for the child only. Impossible limit refused with a notice, nothing changed. Not yet: per-day limits beyond school days / weekends; past limits in history use today's rules | Rules e2e test, Nov 2026 |
| Release build on the phone (signed APK, keystore-held pairing key) | ✅ Replaced the debug build (different signature, so uninstall first); camera permission prompt; paired; Today, Week and Rules show live data; +15 min twice on Weekends sent as one change, PC saved 60 min and the child's time left followed. Found and fixed: the week chart counted approved extra time as usage. Linux desktop build works with libsecret-1-dev (not launched) | Release phone test, Nov 2026 |
| Push with the app closed (UnifiedPush via the ntfy app, local test server over `adb reverse`) | ✅ With Hearth's process gone, a child's request woke it and showed "Kid wants 20 more minutes" on the lock screen, flame icon. Found and fixed: duplicate delivery (relay + push) tripped the strict replay check → 64-message sliding window; notification only from the push path → announced from the hub whichever path wins; second distributor (/e/OS ships one) → picker under the Family PC chip. Decided Nov 2026: UnifiedPush first, Firebase (embedded FCM distributor) later. Not yet: tapping the notification to open the request; iOS | Push phone test, Nov 2026 |
| Tapping a request notification with the app closed opens its answer screen; first status arrives in about 140 ms; approving reaches the PC. Fixed on the way: PC replies go only to the asking phone (broadcasts hit ntfy's 429 limit); only the visible app listens to the relay (a hidden push engine was eating messages); the pairing key can no longer be silently wiped or raced; relay calls time out | Fairphone 3 + VM, 25 Nov 2026 |
| Hourly background check (WorkManager polls the relay's 12 h cache; no PC round trip) announces a request with ntfy stopped and the app closed. Pull-to-refresh on Today gets a fresh status in ~3 s, or says the PC may be off after 10 s. Fixed: pairing file misread as plain JSON when its random nonce began with '{' (1 save in 256) | Fairphone 3 + VM, 25 Nov 2026 |
| M7 packaging: `.deb` installs, `hearthd setup` (scripted answers) refuses an admin as child, writes config, starts services; SafeSearch enforced for the child; upgrade keeps services running; removal drops the DNS redirect (child DNS works again); purge deletes config and history. `.rpm` installs/removes on Fedora 43, wizard removes `resolve` from nsswitch with backup. AUR PKGBUILD builds, tests and installs on Arch (needs `!lto` for ring) | Ubuntu 24.04 VM, Fedora 43 and Arch containers, 26 Nov 2026 |
| SafeSearch CNAME targets and host lists | ✅ Verified | [CleanBrowsing](https://cleanbrowsing.org/articles/how-to-enforce-safesearch-with-dns-filtering), [Pi-hole](https://discourse.pi-hole.net/t/cname-and-enforcing-google-safe-search/69121) |
| Malcontent (GNOME 50) has screen time, app filter, extension prompts; web filtering backend only, GNOME-only | ✅ Verified; decided: stay independent, warn on overlap | [web filtering backend](https://tecnocode.co.uk/2025/11/27/parental-controls-web-filtering-backend/), [screen time limits](https://blogs.gnome.org/ignapk/2025/11/10/digital-wellbeing-contract-screen-time-limits/), [GNOME 50](https://www.omgubuntu.co.uk/2026/03/gnome-50-released) |
| Qustodio and others have no Linux version; current DIY setup | ✅ Verified | [AlternativeTo](https://alternativeto.net/software/qustodio/?platform=linux), [parent's setup](https://giaco85.substack.com/p/how-i-setup-parental-controls-on) |
