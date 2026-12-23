# 02b — Hearth: extensions plan, gaps, schedule, stack review (Dec 2026)

Companion to [SPEC.md](SPEC.md) (the original spec) and [TODO.md](../TODO.md). The Education ideas it cites are in [ideas/](ideas/): 01 learning ledger, 02 local tutor, 04 kid-ready PC.
Hearth's state on 17 Dec 2026: v0.1.3 shipped, about 4 weeks old, 50 commits. The hand-written code is about 2.6k lines of Rust (`hearthd`, `hearth-dns`, `hearth-agent`, `hearth-core`, bridge) and about 2.7k lines of Dart. `screens.dart` alone is 1,933 lines.

---

## 1. What goes where

Every idea in thinktank that touches Hearth was sorted into one of four places. The rule for sorting: **Hearth is parental controls**, following the December 2026 decision recorded in `Privacy/README.md`. Anything that is family admin rather than supervising a child stays out.

| Place | Rule | Members |
|---|---|---|
| **Core** (always on, no toggle) | Makes the existing screen-time promise stronger | Always-allowed apps, lock now / +15 min / today-only override, tamper alerts, real blocked-site counts and category lists, weekly digest, kid-PC setup profile, Steam per-game limits, several PCs per phone |
| **Module** (off by default, its own package on the PC, hidden in the app until turned on) | Supervises a child, but not every family wants it | **Learning** (Education 01 ledger + drill, the kidsuite/GCompris hook from 17, reading log), **Route** (Travel 01 school route), **Home network** (parenting #4 by MAC address, on a Pi or Zima), **Kid phone** (parenting #7, Android child agent), **Tutor guard** (Education 02), **AI-chat oversight** (parenting #2) |
| **Sibling app** on the extracted relay core | Same plumbing, different job | Trimtab (Privacy 02), Fireside (11), Jobwatch / alert core (Science 05), **Family hub** (new home for Lifestyle 01, 02, 04, 05 and "family views") |
| **Dropped / parked** | Evidence against it, or no fit | Move-to-earn screen time (research: screens as a reward increase use; at most a family goal inside Learning), co-parenting as a product (only "rule sync across two homes", folded into multi-PC), console API aggregator (parenting #1: ToS-fragile; the Home network module covers consoles at DNS level) |

Kid-ready Linux PC (Education 04) is not a module. It becomes `hearthd setup --kid-pc`: curated Flatpaks, locked session defaults and malcontent off. It is a setup profile, not runtime code.

---

## 2. How to fit them in without cluttering

### 2.1 Protocol (`hearth-core`): the one thing that must change first

Problems in today's code:
- `Body` is a closed enum. An older app that receives a new variant fails `open()`, and the message is **dropped silently** (`client.rs:131`). That makes mixed versions (a new PC with an old app, or the reverse) break invisibly. Every module would make this worse.
- There is no protocol version and no capability exchange. The app has no way to know which features the PC has.

Change (small, backwards compatible):
```rust
pub enum Body {
    // ... existing variants unchanged ...
    /// Both ways, first message after (re)connect: protocol version + what this side supports.
    Hello { proto: u16, caps: Vec<String> },          // caps: "core.v2", "learning.v1", "route.v1" ...
    /// A module's own message. hearth-core never looks inside `payload`.
    Module { id: String, v: u16, payload: serde_json::Value },
    #[serde(other)]
    Unknown,                                           // newer peer: ignore, don't drop the stream
}
```
- Each module defines its typed messages in its own small crate (`hearth-learning-proto`, etc.) and ships them as `payload`. `hearth-core` stays small and generic, which is also what Trimtab and Fireside need.
- The PC's `caps` drive the app's UI. A module that isn't installed on the PC never shows up. Its toggle says "Install `hearth-learning` on the PC" instead.

### 2.2 PC side: modules as separate processes, `hearthd` as the router

```
            relay (ntfy, E2E)
                  │
              hearthd (root)  ── enforcement: logind, cgroups, nftables, time accounting
                  │  D-Bus  org.hearth.Modules1  (narrow, caller-checked)
     ┌────────────┼──────────────┬────────────────┐
 hearth-learning  hearth-tutor   hearth-network   (each: systemd unit, DynamicUser, own SQLite)
     ▲
     │  D-Bus org.hearth.Events1.Report(app, kind, minutes, detail)   ← kidsuite, GCompris, KTouch
```
- `Modules1` has 3 methods and 1 signal: `Send(module, payload)`, `Credit(user, seconds, reason)`, `AllowApp(user, app, until)`, and the signal `Received(module, from, payload)`. A module can only send and receive its own `id` (checked against the caller's unit), and can only touch enforcement through `Credit` and `AllowApp`. The root daemon stays as small as it is today. Scrapers, LLMs and fsrs never run as root.
- `Events1` is the open practice-event schema (Education 01 milestone, 17's "Hearth hook"). Any child-session app may report; `hearth-learning` is the consumer.
- Packaging: `hearth` (core) plus optional `hearth-learning`, `hearth-tutor` and `hearth-network` .deb/.rpm files. Uninstalling one removes its UI from the app through `caps`.
- `main.rs` (569 lines, one `select!` loop) gets split before modules land: `router.rs` (relay messages → handlers), `enforce.rs` (tick) and `modules.rs` (the D-Bus side). It's a move, not a rewrite.
- `store.rs`: add `PRAGMA user_version` migrations now, before any new table.

### 2.3 App side: three tabs stay three tabs

| Surface | Rule |
|---|---|
| **Today** | The ring per child is unchanged. Under it is **one line of module chips** per child, only for enabled modules ("2 tasks due", "Arrived 08:02"). Requests from all modules (more time, unlock homework app, "late on route") go into the **one existing request card**: one inbox, one pattern. |
| **Child page** (new, tap the avatar) | The full detail for each module lives here as collapsible sections. Today stays glanceable. |
| **Rules** | Modules add collapsed sections at the bottom of a child's rules ("Learning", "Route"). |
| **Week** | A module may add one series (for example learning minutes as a stacked bar), only when enabled. |
| **Settings → Modules** (gear in the header) | A toggle and two lines of description for each module. Off means no UI, no messages, no notifications and no daemon traffic. |
| Notifications | One Android channel per module, so parents can mute "Route" without muting time requests. |

Code layout: split `screens.dart` into `screens/today.dart`, `week.dart`, `rules.dart`, `pair.dart` and `widgets.dart`. Add `lib/modules/<id>/`, each exporting one `HearthModule { id, title, todayChip, childSection, rulesSection, settings, onMessage }`. A single list in `modules.dart` registers them. No plugin loading at runtime: everything is compiled in and gated by `caps` plus the toggle.

### 2.4 Shared relay core (for the sibling apps)

The generic seal/open and client change was committed today (`44616f6`). The next step is to move `Identity`, `Channel`, `Envelope`, pairing and `client` into a `relay-core` crate (working name; it must not be branded "Hearth"). `hearth-core` then becomes `relay-core` plus Hearth's `Body`. Trimtab M4 and Fireside already plan this, so do it once, in Phase 1.

---

## 3. Gaps still open (not covered by any thinktank idea)

Sources: a fresh web check (Dec 2026) and a read of Hearth's code and TODO.

**Competition moved.** Several new FOSS Linux tools appeared in 2026: LiFE Parental Control (KDE/GNOME: limits, hours, per-app caps), BigLinux Parental Controls (nftables, ACL app blocking), Pardus Parental Control, ScreenGuard, plus Timekpr-nExT and LittleBrother (multi-host, web admin). None advertises a phone app with end-to-end encrypted remote approval. That remains Hearth's moat, so features that use the phone link matter most.

| # | Gap | Why it matters | Where |
|---|---|---|---|
| G1 | **Steam/Proton per-game limits.** Every game runs inside Steam's scope, so per-app limits see only "Steam". | Games are the main thing parents limit. Steam Families has playtime limits but only inside Steam, and Linux behaviour isn't documented. | Core. Match `AppId=` from Steam's `reaper` command line or `SteamAppId` in `/proc/<pid>/environ`. This needs the TODO fix that matches `/proc/<pid>/exe` instead of unit names. |
| G2 | **Bypass hardening as a feature** (53% of parents say controls are too easy to bypass, from a Bark-sponsored survey). Missing: VPN/Tor/proxy detection, Flatpak browsers, boot from USB or another OS, clock changes, a child-launched `systemd-run`. | It's the top complaint across the market. | Core: tamper alerts to the phone (already in TODO ideas) plus a "Hardening checklist" in setup (BIOS password, boot order, Secure Boot) |
| G3 | **The child can see their own state on the PC.** Only notifications today. | The research says kid-visible, transparent tools build trust. That differentiator appears in all 2026 surveys. | Core: a small agent window "My time today / my rules / my requests" |
| G4 | **Allowlist mode for young children** (only these sites and apps). | Blocklists don't work for 5–8-year-olds. | Core: `WebRule { mode: allow }` in hearth-dns |
| G5 | **Graduated autonomy for teens:** self-managed limits, the parent sees only summaries, rules loosen by age. | Without it, families uninstall when the child turns 13–14 (parenting #6). | Core: a "teen mode" per child |
| G6 | **Two parents:** who approved what, notification to the other parent, per-phone name (now shipped) → audit list. | Every family with two phones. | Core: an `Audit` list in the app |
| G8 | **Parent app on iOS and Linux desktop.** Android only today. | Half the parents in a family may be on iPhone. Flutter Linux desktop is nearly free. | Core: Linux desktop in Phase 2; iOS when a Mac is available |
| G9 | **Wind-down instead of a hard stop:** "save your game" warnings, grayscale/dim in the last 10 minutes, a pause that keeps the session. | Lock then logout loses work; a top cause of fights. | Core |
| G10 | **Offline robustness:** the relay is down or the phone is lost, and the child is stuck locked. | Needs a local PIN override on the PC (a parent types the PIN at the lock screen). | Core |
| G11 | **Data export / delete** (GDPR household plus F-Droid reviewers). | Cheap, and builds trust. | Core: `hearthd export` |

---

## 4. Should Hearth be rethought or rewritten in another language?

**No rewrite.** Targeted refactors, listed below.

| Part | Verdict | Why |
|---|---|---|
| `hearthd`, `hearth-dns`, `hearth-agent` in **Rust** | Keep | A root daemon on untrusted input (DNS packets, relay messages) is exactly where memory safety pays off. zbus, rusqlite, hickory-proto and tokio cover everything. It produces one static binary and is already packaged for 3 distro families. Go would also work, but rewriting about 2.6k tested lines buys nothing. |
| `hearth-core` crypto in **Rust** shared through `flutter_rust_bridge` | Keep | One audited implementation on both ends; Trimtab and Fireside reuse it. |
| Parent app in **Flutter** | Keep | One codebase for Android, iOS, Linux desktop; F-Droid-clean (zxing, UnifiedPush). Native Kotlin would lose iOS and desktop; Tauri mobile and Compose Multiplatform are less mature and would drop the Rust bridge already in place. |
| **Kid phone agent** (new) | **Kotlin, not Flutter** | It needs Android's UsageStats, Accessibility, Device Policy and foreground-service APIs, which are all platform-native. Link `relay-core` through UniFFI (or JNI) for the crypto. Keep its UI minimal. |
| Daemon structure | Refactor | Split `main.rs` into router, enforce and modules; add store migrations. |
| Protocol | Refactor | `Hello`, `Module` and `Unknown` (§2.1); without these every new feature risks silent breakage. |
| App structure | Refactor | Split `screens.dart`, add the module registry, cache the last state (encrypted with `stateKey`, already in TODO ideas). |
| Identity model | Rethink before multi-device | A child is a Linux username today. Several PCs plus a phone need a **household child id** (UUID) that maps to `{pc, username}` and `{phone, profile}`. Introduce it in Phase 1 as an optional field so later phases don't migrate data twice. |
| Topology | Rethink before multi-device | One PC is the hub. With several devices: **each device enforces locally and stays authoritative for itself; the phone merges views**. A shared daily budget across devices needs one coordinator, either the first-paired PC or the Pi from the Home network module. Defer until a family actually has 2 PCs. |
| Relay load | Watch | More modules mean more messages, and ntfy.sh rate-limits. Batch status messages; recommend self-hosted ntfy (Zima/Pi) once 2 or more modules are on; send drill photos as encrypted attachments the way Fireside does. |

---

## 5. Schedule

Assumptions: the November pace was M1–M7 in about 4 weeks (with Claude). This plan assumes **half that speed**, because every phase needs real-device validation (the VM and phone test table in [SPEC.md](SPEC.md) §12). Each phase ends with a release and a validation row. Dates start 4 Jan 2027.

| Phase | Weeks | Dates (2027) | Content | Release / gate |
|---|---|---|---|---|
| **0 — Fix first + F-Droid** | 2 | now → 15 Jan | TODO "Fix first": hide or make real the fake web card, match per-app limits on `/proc/<pid>/exe` and `.flatpak-info`, kill linger on logout, wait for the first Status before saving a pairing. F-Droid recipe + fastlane listing. | 0.1.4; F-Droid MR opened |
| **1 — Platform** | 3 | 18 Jan → 5 Feb | `Hello` / `Module` / `Unknown`; household child id; store migrations; split `main.rs` and `screens.dart`; module registry + Settings → Modules; `Modules1` + `Events1` D-Bus; extract `relay-core` (unblocks Trimtab M4). | 0.2.0; old app ↔ new PC and new app ↔ old PC both tested |
| **2 — Core features** | 4 | 8 Feb → 5 Mar | Always-allowed apps; lock now / +15 / today override; tamper alerts (G2); real blocked counts + category lists; allowlist mode (G4); child status window (G3); PIN override (G10); wind-down (G9); audit list (G6); cached state; Linux desktop parent app (G8); `setup --kid-pc` (Education 04); `export` (G11). | 0.3.0 |
| **3 — Games** | 2 | 8 → 19 Mar | Steam/Proton per-game limits (G1); "games" category limit. | 0.3.x; tested with 2 Proton + 1 native game |
| **4 — Learning module** | 6 | 22 Mar → 30 Apr | Order from Education 01: kid tasks → reading log → `Events1` reporters (kidsuite hook, a GCompris patch or wrapper) → FSRS drill (fsrs-rs, photo → word list) → learning budget + `Credit` earn-to-unlock (family goal option replaces move-to-earn) → weekly mastery digest. | 0.4.0; `hearth-learning` package |
| **5 — Teen mode** | 2 | 3 → 14 May | G5: self-managed limits, summary-only view, rules that loosen by age. | 0.4.x |
| **6 — Home network module** | 4 | 17 May → 11 Jun | `hearth-dns` on Pi or Zima for LAN devices by MAC (consoles, TV, school laptop: parenting #4); device list in the app; bedtime cut-off per device. Doubles as the self-hosted ntfy box. | 0.5.0; `hearth-network` (arm64 image) |
| *Summer slack* | 3 | 14 Jun → 2 Jul | Bugs from real use, F-Droid / Play follow-ups, iOS if a Mac is available. | — |
| **7 — Kid phone + Route** | 10 | 5 Jul → 10 Sep | Kotlin agent: pairing as a "child device", usage stats, app limits, bedtime. **Route** (Travel 01) as its first event feature: geofence + time window on the device, events only, no trail. Check GrapheneOS / Android 16 background location first (week 1 spike; go/no-go). | 0.6.0; "Hearth Kid" APK |
| **8 — Several devices** | 3 | 13 Sep → 1 Oct | Several PCs per phone; one child across PC and phone; optional shared budget through a coordinator (§4). Covers two-home rule sync. | 0.7.0 |
| **9 — Tutor guard + AI-chat oversight** | 6 | 4 Oct → 12 Nov | `hearth-tutor`: local LLM behind the agent, topics set by the parent, Socratic only, transcripts for review (Education 02; check EU AI Act scope first). AI-chat oversight: DNS categories for chatbot sites + optional browser extension that reports categories, not transcripts (parenting #2). | 0.8.0 |
| *Buffer* | 5 | 15 Nov → 17 Dec | Slippage, Play Store, iOS. | 1.0 candidate |

Total: about 44 working weeks. That is aggressive, but every phase ships something that works on its own, so cutting from the end is safe.

**Critical path:** Phase 0 → 1 (protocol, `relay-core`, child id) → everything else. Phases 3, 5 and 6 are independent of 4 and can be reordered. Phase 7 is the largest risk (Android background limits). Its week-1 spike decides whether Route ships on the phone or falls back to Travel 05's OwnTracks-format client.

**Sibling work this enables (not in Hearth's schedule):** Trimtab M4 can start after Phase 1. A Family hub (Lifestyle 01, 02, 04, 05) can start on `relay-core` any time, but only after a name is chosen (avoid "Hearth": `chrisuthe/hearth`, Hearth Display).

---

## 6. Open questions
- Is the GCompris hook upstreamable (a D-Bus event per activity), or is a wrapper needed?
- Steam: does `reaper AppId=` hold for non-Steam shortcuts and Flatpak Steam? (Phase 3 spike.)
- Kid phone: is device-owner provisioning needed for tamper resistance, or are UsageStats + Accessibility enough? (Phase 7 spike.)
- Home network: should the Pi run the full `hearthd` as coordinator (§4), or only `hearth-dns`?

## Sources (Dec 2026 web check)
- [LiFE Parental Control (KDE mailing list, Mar 2026)](https://mail.kde.org/pipermail/kde-devel/2026-March/004185.html)
- [LinuxLinks: parental controls round-up](https://www.linuxlinks.com/parental-controls-local-parental-controls-supervised-accounts/)
- [Timekpr-nExT](https://www.github.com/polesapart/timekpr-next)
- [All About Cookies / Bark survey (bypass 53%)](https://allaboutcookies.org/apple-google-parental-controls)
- [FOSI: Tools for Today's Digital Parents](https://fosi.org/wp-content/uploads/2025/03/5fb40e92e849de9782430818_FOSI-Full-Report-Tools-for-Todays-Digital-Parents.pdf)
- [Steam Families FAQ (playtime limits)](https://help.steampowered.com/faqs/view/054C-3167-DD7F-49D4)
- [Internet Matters: Steam controls apply only inside Steam](https://www.internetmatters.org/parental-controls/gaming-console/steam/)
