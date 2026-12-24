# Hearth Kid

The child's phone (Phase 7). It pairs with the family PC as one child's phone, reports time per
app every 30 minutes (the parent sees it in the Hearth app's week view as "YouTube (phone)"), and
enforces that child's phone rules: app limits and allowed hours. It can't change anything on the
PC and receives nothing meant for parents.

Kotlin with framework APIs only (no dependencies, no Google Play services). The crypto and relay
client are the Rust core in `rust/` (hearth-core over JNI), built by `build-rust.sh`, which
Gradle runs before every build.

## Build

Needs the Android NDK and `rustup target add aarch64-linux-android x86_64-linux-android`.

```bash
./gradlew assembleDebug
```

The APK is `app/build/outputs/apk/debug/app-debug.apk` (`org.hearth.kid`, debug-signed).

## Set up a child's phone

1. On the PC: `sudo hearthd pair --child mia` (works once, for 10 minutes).
2. Scan the QR with the phone's camera and share the text to Hearth Kid (or copy and paste it;
   `--text` prints it to type).
3. In Hearth Kid: **Allow usage access**, **Turn on app limits** (Hearth Kid in Accessibility),
   **No battery limits**, then **Pair with the family PC**. The first report goes at once, then
   every 30 minutes when online.
4. `sudo hearthd phones` lists it as "… (mia's phone)"; `sudo hearthd unpair <key>` removes it.

## Lock it down (optional)

Without this, a child can switch app limits off in Accessibility or uninstall Hearth Kid; the
parents get an alert, but nothing stops it. On a phone set up for the child, make Hearth Kid
the device owner. Android only allows this before any account is added, so do it right after
a factory reset: skip the Google sign-in, turn on USB debugging, install the APK, then

```bash
adb shell dpm set-device-owner org.hearth.kid/.Admin
```

From then on Hearth Kid can't be uninstalled, the phone can't boot into safe mode or get a
second user, and with app limits switched off the apps that are blocked or out of time are
suspended (greyed out) instead, re-checked at every report. Add accounts afterwards as usual.

To undo it: turn on teen mode for the child in the parent app, wait for the next report, and
press **Remove the device lock** in Hearth Kid. A factory reset also removes it (and the
parents hear that the phone stopped reporting). Not tried on a real phone yet.

## Rules on the phone

Set in the parent app, Rules, for that child:
- **App limits:** "+ Add an app" offers the apps the phone has reported ("YouTube (phone)").
  Minutes a day, or blocked.
- **Allowed hours:** the child's allowed hours apply on the phone too. Outside them only the
  child's always-allowed phone apps work.
- **Teen mode:** nothing is blocked on the phone.

When an app's time is up, it's blocked, or it's outside the allowed hours, Hearth Kid sends the
child to the home screen with a short message: when the app opens, and every minute while it
stays open. The phone, messages, the home screen and Hearth Kid always work.

The PC sends the phone's rules when they change, and again whenever a report shows the phone
has an older version (a change it missed while offline), so they're at most 30 minutes late.

Counted: apps with a launcher icon, by name, from midnight. Not counted: the home screen,
Hearth Kid itself, background services. The phone's time doesn't count against the PC's daily
limit (shared time across devices is a later feature).

If app limits are switched off in Accessibility, Hearth Kid reports at once and the parents get
an alert (once, and again if they go back on and off). If the phone sends no report for 6
hours (switched off, offline, or Hearth Kid removed), the parents get an alert too, once per
silence; a phone switched off every night will alert every morning.

Not yet: the school route
(waits for the spike below).

# Location spike (in the same app: **Location test**)

A test that answers the plan's go/no-go question before the kid phone agent and the
school route are built: **on the phones families use (Android 16, GrapheneOS), does
background location work without Google Play services, and does usage access?**

It uses framework APIs only (no dependencies, no Play services).

## Test (about two days per phone)

1. Install, open **Location test**, press **1** to **4** in order and allow each (location "all the time" is
   a separate page on Android 11+; usage access and battery are settings pages).
2. At home, press **Start test here**: it sets a 150 m circle around the phone and a job
   that asks for a location every 15 minutes.
3. Close the app (swipe it away). Use the phone normally; leave home and come back a few
   times (the school run is ideal); leave it overnight.
4. Open the app, press **Usage today**, then **Share log** and send the log.

## Go / no-go

| Question | Go if the log shows |
|---|---|
| Route events | `proximity: LEFT home` and `ARRIVED home` within ~5 minutes of each real crossing, with the app closed |
| Background fixes | `job: fix` lines most hours, including with the screen off |
| Usage stats | `usage:` lines with plausible minutes per app |

No-go on route events: the school route falls back to a foreground service with a
notification while a trip window is open (or Travel 05's OwnTracks-format client).
