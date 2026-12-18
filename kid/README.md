# Hearth Kid: Phase 7 spike

A throwaway app that answers the plan's go/no-go question before the kid phone agent and the
school route are built: **on the phones families use (Android 16, GrapheneOS), does
background location work without Google Play services, and does usage access?**

It uses framework APIs only (no dependencies, no Play services).

## Build

```bash
./gradlew assembleDebug
```

The APK is `app/build/outputs/apk/debug/app-debug.apk` (debug-signed; `org.hearth.kid.spike`,
installs next to the parent app).

## Test (about two days per phone)

1. Install, open, press **1** to **4** in order and allow each (location "all the time" is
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
