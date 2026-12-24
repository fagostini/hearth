# Hearth: what still needs testing

State as of 19 December 2026. Pick up from here.

- **Release:** Hearth 0.2.3 (`master` at `b72a776`, tag `v0.2.3`), on the [GitHub release](https://github.com/fagostini/hearth/releases/tag/v0.2.3): APK, `.deb` and `.rpm` for the core and the three modules, `SHA256SUMS`.
- **Phone:** the Fairphone runs app 0.2.3.
- **Plan:** [extensions-plan.md](extensions-plan.md) (Phases 0–9, gaps, schedule).
- **Test setup:** removed (VM, containers, scratch files). Rebuilding it is described at the end.

---

## 1. Tests that need you or real hardware

### 1.1 Home network module with a real router
Tested so far: a second VM on a private network, with DNS set by hand. Filtering, bedtime and Forget worked.

What to check:
- [ ] Install `hearth-network` on the real PC, turn on **Home network** in the app (Settings → Modules).
- [ ] Set the router's DHCP DNS server to the PC's address shown in the app ("set your router's DNS to …").
- [ ] A phone or console on Wi-Fi shows up in the app's Home network list within a minute.
- [ ] The phone gets a notification when a new device appears.
- [ ] Name the device and give it a child's rules: SafeSearch and that child's blocked sites and categories apply on it.
- [ ] Bedtime (e.g. 21:00–07:00): lookups fail during it, and **come back on their own at the end time** without touching anything.
- [ ] The PC itself and unassigned devices are not affected.

### 1.2 A PC running a VPN
Risk: the module takes the PC's home-network address from its default route. With a VPN holding the default route it may advertise the VPN address instead.

- [ ] Connect a VPN on the Hearth PC, open Home network in the app: is the address shown the LAN address (e.g. `192.168.x.x`) or the VPN one?
- [ ] If wrong: note which VPN and the output of `ip route` and `ip -4 addr`, and report it as a bug.

### 1.3 A real child's PC for a few days
Every desktop test so far ran in a VM with Ubuntu 24.04 GNOME and GDM auto-login.

- [ ] Install `hearth` (plus any modules) on the child's PC, run `sudo hearthd setup` (or `setup --kid-pc`), pair from the phone.
- [ ] Normal use for a few days: time counted only when the child is active, warnings before the end, screen locks at the limit, allowed hours respected.
- [ ] **Real Steam client:** a game with a 30 or 60-minute limit closes when it runs out (only stand-in games were tested). Check the game shows in the app's "+ Add an app" list.
- [ ] Always-allowed apps stay open after time is up; everything else closes.
- [ ] Wind-down and the child status window ("My screen time", "Ask for more time") behave as expected.
- [ ] Desktop notifications appear in the notification list (see known issues).
- [ ] If the PC does not use GDM auto-login or GNOME (KDE, Wayland, another login manager): note it. Idle detection there has not been tried.
- [ ] Look at `journalctl -u hearthd` and the child's `journalctl --user -u hearth-agent` now and then for errors.

### 1.4 Kid phone trial (Phase 7 spike)
- [ ] Use the kid spike APK on a phone for two days of real use.
- [ ] Send the log it writes, so the Phase 7 design can be decided.

### 1.5 New on `master` after 0.3.0 (protocol 12), none of it tried outside unit tests
- [ ] Rules, "Different each day": set a short Wednesday, check the PC locks by it and the child's "My screen time" shows that day's hours. With an app older than this, change school-day minutes: the per-day rules go and the change applies.
- [ ] Rules, "Change the name shown": the name appears on Today, Week and in notifications, on a second phone too.
- [ ] Rules, "+ Add an app": the PC's apps arrive in the list within a few seconds; a limit on one picked there closes it.
- [ ] `sudo hearthd unpair <key>` with two phones paired: the other phone keeps working (it moved to the new topic; `journalctl -u hearthd` says "phone moved"), and still does after an app restart and after a `hearthd` restart.
- [ ] Flatpak Firefox and Chromium after `sudo hearthd browser-policies`: secure DNS is off and greyed out (`about:policies`, `chrome://policy`).
- [ ] Setup's desktop lock-down: GNOME Terminal, Console and Konsole close when opened; `flatpak --user install` is refused for the child.
- [ ] Hearth Kid as device owner on a factory-reset phone (`kid/README.md`): can't be uninstalled; with app limits switched off a blocked app is greyed out; "Remove the device lock" appears in teen mode and works.

### 1.6 F-Droid build server
Local `fdroid build` from `v0.2.3` passed (see `hearth/packaging/fdroid/README.md`). Not covered locally: the recipe's `sudo:` lines, which only run on F-Droid's build server.

- [ ] Fork gitlab.com/fdroid/fdroiddata, add `metadata/org.hearth.hearth.yml`, run `fdroid lint org.hearth.hearth` and `fdroid rewritemeta org.hearth.hearth`.
- [ ] Check the fork's CI build passes; fix anything it reports, then open the merge request.

---

## 2. Known issues to watch for

- **Mia's agent quit once without a log line** (VM, 19 Dec). It never happened again, including across hearthd restarts. If the child's status window or tray stops responding, check `systemctl --user status hearth-agent` as the child and save the journal.
- **GNOME notifications:** one came up empty and one did not show in the notification list. Watch for this on the real PC (1.3).
- **ntfy.sh daily limit:** it applies per internet connection, so a whole household shares it. The app now says so plainly; if it happens often, consider running your own ntfy relay.
- **Old pairings on the phone:** "Test PC", "PC 3", "PC 4" and "Family PC" point at PCs that no longer exist. Remove them in the app's PC list.

---

## 3. Still to do with your accounts

- [ ] **F-Droid:** the fdroiddata merge request (see 1.6).
- [ ] **AUR:** publish the package from `hearth/packaging/aur/PKGBUILD` (it builds from the GitHub tag; tested in an Arch container).

---

## 4. Not built yet

These need building before they can be tested:

- Phase 7: the kid phone app and the school route.
- Daily time shared across PCs, and one view of all PCs.
- AI chat browser extension.
- A drill made from a photo of a word list; FSRS scheduling for drills.
- Family learning goal.
- Dimming the screen as time runs out.

---

## 5. Already tested (for reference)

- **Packages:**
  - Ubuntu `.deb`, Fedora `.rpm` (including the authselect fix) and the AUR package from the GitHub tag
  - install, setup and removal in each
  - local F-Droid build from `v0.2.3`
- **Desktop VM** (Ubuntu GNOME, child auto-login):
  - time counting, idle time, allowed hours
  - warnings and lock, lock and add time from the phone
  - PIN
  - status window, asking for time, homework
  - game limits with stand-in games
  - always-allowed apps, allowlist mode, teen mode
  - tutor window (Ollama, qwen2.5:7b)
- **Web filtering:** SafeSearch, blocked sites, category lists, AI chat category, blocked counts, settings kept while filtering is off.
- **Home network:** a second VM: filtering, bedtime cut-off, Forget.
- **Phone:**
  - push notifications with the app closed (ntfy)
  - several PCs, copying rules between them
  - activity list
  - daily-limit message
  - no "offline" flash on reopen
- **Older versions:**
  - app 0.2.x with a 0.1.3 PC
  - app 0.1.3 with a 0.2.x PC (emulator)
- **Automated:** Rust and Flutter tests pass, `flutter analyze` clean, clippy has only 4 old warnings.

---

## 6. Rebuilding the local test setup

If you want to test again on this machine instead of real hardware:

- **Desktop VM:**
  - Ubuntu 24.04 cloud image from cloud-images.ubuntu.com (check `SHA256SUMS`).
  - A qcow2 overlay, and a cloud-init seed made with `genisoimage` (volume id `cidata`) that creates a `parent` user with sudo and a `mia` child with GDM auto-login into GNOME.
  - QEMU with KVM, about 12 GB RAM and 4 CPUs, with SSH forwarded to `127.0.0.1:2222`.
  - Install the release `.deb` files inside, then run `sudo hearthd setup`.
- **Local relay:** the `binwiederhier/ntfy` container on port 8090.
  - The VM reaches it at `10.0.2.2:8090`.
  - The phone reaches it after `adb reverse tcp:8090 tcp:8090`. The tunnel goes when the cable is unplugged or adb restarts.
- **Home network:** a second VM with a second network card on a private QEMU socket network. Give the Hearth VM a fixed address on it and point the second VM's DNS at it.
- **Tutor:** Ollama with `qwen2.5:7b` (about 5 GB of memory), reachable from the VM.
