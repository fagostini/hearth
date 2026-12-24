# Hearth: to do

State on 2026-12-24: v0.3.0 is released on GitHub (.deb and .rpm for the core and the three modules, signed APK). On `master` since, not released: per-weekday rules, a name per child, the installed-app picker, the relay topic change on unpair, Flatpak browser policies, desktop lock-down in setup, device owner for Hearth Kid (protocol 12). What still needs real hardware: [docs/testing-todo.md](docs/testing-todo.md); the plan: [docs/extensions-plan.md](docs/extensions-plan.md).

## Fix first

- [x] **Web filtering card shows made-up numbers.** Now a summary of the real rules (who is filtered, SafeSearch, blocked sites); hearth-dns now counts blocked lookups too ("Blocked today: tiktok.com, roblox.com"). The Today screen says "SafeSearch on · 4 sites blocked today" from demo data (`app/lib/screens.dart:320`). Either have `hearthd` count blocked lookups per child and send them with the status, or hide the card until it does.

- [x] **Watching video counts as idle.** Now counted through logind's `IdleHint` on GNOME-based desktops, and on any desktop once it has been seen idle. The hint only adds time (a child can set it).
- [ ] Check which other desktops set `IdleHint` (KDE, Cinnamon, XFCE) and add them to the list in `crates/hearthd/src/main.rs`. Needs a real session of each: trusting one that never sets it would count an idle PC as used. Until then they're trusted once seen idle.
- [x] **Child can squat their resolver port.** Resolver ports are now 960-988 (privileged), handed to hearth-dns in web.json; hearthd warns if `net.ipv4.ip_unprivileged_port_start` is lowered.
- [x] **DoH via browser settings.** Setup (or `sudo hearthd browser-policies`) installs locked DoH-off policies for Firefox and Chrome-family browsers; uninstall removes them.
- [x] Flatpak browsers: setup writes the DoH-off policy for Flathub's Firefox (systemconfig extension) and Chromium (its extension point) too. Not tried with the real Flatpaks yet.
- [ ] Brave's and Chrome's Flatpaks have no policy location: only the DoH host block and canary apply there.
- [x] **Per-app limits key on the systemd unit name**, which the child controls (terminal launch, copied `.desktop`, `systemd-run -u`). Also match `/proc/<pid>/exe` and `.flatpak-info`. Done: learned exe per app + Flatpak ID, across all the child's cgroups. Ceiling: a copy of a program to another path is a new exe.
- [x] **No way to unpair a phone.** `sudo hearthd phones` / `sudo hearthd unpair <key>`.
- [x] Rotate the relay topic on unpair: the PC moves, tells each remaining phone (protocol 12) and serves it on the old topic until it answers. Not tried over a real relay yet.
- [ ] A phone that never moves (app older than protocol 12) keeps its old topic alive for good; drop such topics after some weeks once old apps are gone.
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
See [docs/testing-todo.md](docs/testing-todo.md) for the full list. From this file:
- [ ] The wizard's warning when GNOME's own parental controls (Malcontent) also limit a child: needs a GNOME machine with session limits set.
- [ ] The .rpm on a real Fedora install (services starting; the container had no systemd).
- [x] Fedora's `authselect` writing `nss-resolve` back: setup now selects a copy of the profile without it (tested in a Fedora container).

## Known limits
- [ ] Home network module: a device with its own DNS server, or using IPv6 DNS, gets around it. A PC that only answers DNS can't stop that; the README says what to block on the router. Closing it in Hearth means the PC (or a Pi) becoming the network's gateway.
- [ ] Rules go one relay message per child, so the number of children no longer matters. One child with a very long block list or Steam library can still pass ntfy's 4096 bytes (`hearthd` logs a warning; the phone gets nothing). Split those lists off like `Apps` if it turns up.
- [ ] A text console (Ctrl+Alt+F3) gives a locked-down child a shell: time counts and the web filter applies there, app limits don't.

## Later (deliberate shortcuts, upgrade when needed)
- [x] Name the phone when pairing.
- [x] A display name per child, editable in the app (Rules, kept on the PC).
- [x] Per-app limits: pick from the PC's installed apps.
- [x] Per-day rules beyond school days / weekend; the TOML import keeps other days.
- [ ] Notifications without a UnifiedPush app (embedded FCM), only if parents ask (`app/lib/push.dart:19`).
- [ ] Idle timeout per child (`crates/hearthd/src/accounting.rs:4`).
- [ ] Desktop admin through polkit instead of a root check (`crates/hearthd/src/api.rs:245`).
- [ ] Count relay messages that fail to open instead of dropping them silently (`crates/relay-core/src/client.rs`).
- [ ] Filter private addresses for phone push endpoints (`crates/hearthd/src/relay.rs`).
- [ ] iOS app: no `ios/` project yet (needs a Mac).
