# Hearth: to do

State on 2026-11-26: v0.1.2 is released on GitHub (.deb, .rpm, signed APK). Linux packages and the setup wizard are tested on Ubuntu 24.04, Fedora 43 (container) and Arch.

## Fix first

- [x] **Web filtering card shows made-up numbers.** Now a summary of the real rules (who is filtered, SafeSearch, blocked sites); hearth-dns now counts blocked lookups too ("Blocked today: tiktok.com, roblox.com"). The Today screen says "SafeSearch on · 4 sites blocked today" from demo data (`app/lib/screens.dart:320`). Either have `hearthd` count blocked lookups per child and send them with the status, or hide the card until it does.

- [x] **Watching video counts as idle.** Now counted through logind's `IdleHint` on GNOME-based desktops, and on any desktop once it has been seen idle. The hint only adds time (a child can set it).
- [ ] Check which other desktops set `IdleHint` (KDE, Cinnamon, XFCE) and add them to the list in `crates/hearthd/src/main.rs`. Needs a real session of each: trusting one that never sets it would count an idle PC as used. Until then they're trusted once seen idle.
- [x] **Child can squat their resolver port.** Resolver ports are now 960-988 (privileged), handed to hearth-dns in web.json; hearthd warns if `net.ipv4.ip_unprivileged_port_start` is lowered.
- [x] **DoH via browser settings.** Setup (or `sudo hearthd browser-policies`) installs locked DoH-off policies for Firefox and Chrome-family browsers; uninstall removes them.
- [ ] Flatpak browsers: policies live inside the Flatpak (`/var/lib/flatpak/extension/...` or `--filesystem` overrides); not covered. Lower risk: they share the host network, so the DoH host block and canary still apply.
- [x] **Per-app limits key on the systemd unit name**, which the child controls (terminal launch, copied `.desktop`, `systemd-run -u`). Also match `/proc/<pid>/exe` and `.flatpak-info`. Done: learned exe per app + Flatpak ID, across all the child's cgroups. Ceiling: a copy of a program to another path is a new exe.
- [x] **No way to unpair a phone.** `sudo hearthd phones` / `sudo hearthd unpair <key>`.
- [ ] Rotate the relay topic on unpair (stops a removed phone posting junk to the relay; remaining phones must be told the new topic, so it needs app support).
- [x] Name phones at pairing: they're all "Parent's phone" now, so `hearthd phones` can only tell them apart by key.
- [x] **Linger survives logout.** TerminateSession leaves a lingering child's `app.slice` running; also kill it (or `SetUserLinger(uid, false)`).

## Smaller fixes

Daemon:
- [x] Time requests: no cooldown (`hearth-agent --ask` loop spams the parent and eats the relay rate limit); an answer to an expired request is dropped silently (reply with a Notice).
- [x] `relay.rs`: save the message counter before publishing; `sync_all` before rename (also `hearth-core/src/client.rs`); only `save()` after a message decrypts.
- [x] DNS: cap in-flight queries (128 per child).
- [x] hearth-dns re-reads `/etc/resolv.conf` every 3 s, so roaming laptops follow the new nameserver.
- [x] App reopened within 30 s of being closed is SIGKILLed with no SIGTERM: prune `closing` when the cgroup leaves `running()`.
- [x] Pairing is saved before the PC confirms; wait for its first Status.

App:
- [x] Turning "Filter websites" off discards the block list (`app/lib/screens.dart`, `web: null`). Keep it, or confirm/Undo.
- [x] Requests: never expire, only the first is shown, a request before any status shows "USED 0 min" (refreshed on the next status).
- [x] "Limit reached" pill also shows when outside allowed hours (now "Locked").
- [x] Say why a child is locked (limit vs. hours): send the reason in `Kid`.
- [x] Pairing: clear `tried` after a failed scan; busy guard on the type-code "Pair" button; "Pair again" must clear children/rules/history/requests.
- [x] `Hub.open()` failure before `runApp` gives a blank screen; `int.parse` on a malformed window crashes Rules.
- [x] Today colours children by status order, Week/Rules by rules order: use `paletteFor` everywhere.
- [x] Push: `_registered = true` before `register()` succeeds.
- [ ] Push: the background poll can steal a request from the visible app (needs a phone to check).

UI/UX:
- [x] Request and Pair screens don't scroll: buttons unreachable at large text sizes.
- [x] "Saved on the family PC" means "sent"; switch to "Saved" on the PC's `Rules` echo.
- [x] Undo for unblocking a site, removing an app limit, clearing a window (now a hidden long-press).
- [x] Request screen: the child's asked amount as the first chip.
- [x] Accessibility: chart labels 11 pt, chart semantics label with limits and extra time. (The 36 dp child switch already gets a 48 dp touch target from Material's padded tap size.)
- [x] Pull-to-refresh on Week and Rules; "Waiting for the PC" with a Retry after ~10 s.

## Ideas

- Lock now / +15 min per child without a request (new `Body` variants).
- Tamper alerts to the phone: clock jump, nft table gone, hearth-dns down, linger on.
- Today-only override that resets at midnight.
- Always-allowed (homework) apps that don't count and work outside hours.
- Cache last status/rules/history on the phone (encrypted with `stateKey`) so the app opens instantly, marked stale.
- Weekly summary push; "10 min left" and bedtime heads-up to the parent.
- Several PCs per phone.

## Publishing

### AUR (on hold)
- [ ] Upload `packaging/aur/PKGBUILD` and `hearth.install`. Needs an AUR account with an SSH key; then `makepkg --printsrcinfo > .SRCINFO`, commit and push to `ssh://aur@aur.archlinux.org/hearth.git`.
- [ ] Bump `pkgver` with each release (the source is the `v$pkgver` git tag).

### F-Droid
- [x] Scanner without Google ML Kit (`flutter_zxing`, since 0.1.1).
- [x] Build recipe for `fdroiddata` (draft: `packaging/fdroid/org.hearth.hearth.yml`, checklist in its README; not yet built with fdroidserver) (`metadata/org.hearth.hearth.yml`): Flutter from source, the Rust toolchain for `app/rust` (built through `rust_builder`), Android NDK version, `flutter build apk --split-per-abi` or a universal APK.
- [ ] Check the build is reproducible, or let F-Droid sign it.
- [x] Store listing in the repo (`app/fastlane/metadata/android/en-US/`) (`fastlane/metadata/android/en-US/`): title, short and full description, changelogs, screenshots, the 512 px icon (generated from `app/assets/icon/icon.svg`).
- [ ] Anti-features: none expected. The default relay is ntfy.sh (a free service) and the relay can be changed. Confirm with the F-Droid reviewers.
- [ ] Open the merge request on gitlab.com/fdroid/fdroiddata.

### Google Play
- [ ] Developer account (one-off fee; new personal accounts need a closed test with 12 testers for 14 days before production).
- [ ] Build an app bundle: `flutter build appbundle` (signs with the upload key in `~/.config/hearth-signing/`, never committed).
- [ ] Store listing, privacy policy page, Data safety form (no data collected; messages end to end encrypted through the relay), content rating.

## Not tested yet
- [ ] The wizard's warning when GNOME's own parental controls (Malcontent) also limit a child: needs a GNOME machine with session limits set.
- [ ] The .rpm on a real Fedora install (services starting; the container had no systemd).
- [ ] Fedora's `authselect` may write `nss-resolve` back into `/etc/nsswitch.conf`, reopening the web-filter bypass. `hearthd` could check this at start (`crates/hearthd/src/setup.rs:196`).

## Later (deliberate shortcuts, upgrade when needed)
- [ ] Name the phone when pairing; it's always "Parent's phone" (`app/lib/hub.dart:188`).
- [ ] A display name per child, editable in the app (`app/lib/hub.dart:251`).
- [ ] Per-app limits: pick from the PC's installed apps instead of typing the app ID (`app/lib/screens.dart:1335`).
- [ ] Notifications without a UnifiedPush app (embedded FCM), only if parents ask (`app/lib/push.dart:19`).
- [ ] Per-day rules beyond school days / weekend; the TOML import drops other days (`crates/hearthd/src/config.rs:98`).
- [ ] Idle timeout per child (`crates/hearthd/src/accounting.rs:4`).
- [ ] Desktop admin through polkit instead of a root check (`crates/hearthd/src/api.rs:59`).
- [ ] Count relay messages that fail to open instead of dropping them silently (`crates/hearth-core/src/client.rs:138`).
- [ ] Filter private addresses for phone push endpoints (`crates/hearthd/src/relay.rs:224`).
- [ ] iOS app: no `ios/` project yet (needs a Mac).
