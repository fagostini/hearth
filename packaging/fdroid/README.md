# F-Droid

`org.hearth.hearth.yml` is the draft recipe for [fdroiddata](https://gitlab.com/fdroid/fdroiddata);
the store listing (title, descriptions, icon, screenshots, changelogs) lives in the app at
`app/fastlane/metadata/android/en-US/`, which F-Droid reads because the recipe sets `subdir: app`.

## Before opening the merge request

1. **Release 0.2.0 first.** The recipe builds tag `v0.2.0` with `versionCode` 5: bump
   `app/pubspec.yaml` to `version: 0.2.0+5`, tag, push. Add `changelogs/<versionCode>.txt`
   (max 500 characters) for every later release.
2. **Local build: done (17 Dec 2026).** fdroidserver 2.4.6, `fdroid lint` clean,
   `fdroid build -v -l org.hearth.hearth` succeeded from commit e507f88 (as 0.1.3 / code 4): the
   scanner found nothing, the unsigned APK is 67 MB. Both srclibs exist in fdroiddata
   (`flutter`, `rustup`). Not covered: the `sudo:` block (only runs in the buildserver VM);
   it installs a C toolchain, which Rust needs to link its build scripts.
   To repeat it outside the buildserver: `Repo: file:///…` for a local checkout, and clone the
   source into `build/org.hearth.hearth` first (2.4.6 reads the commit date before cloning).
3. **The fdroiddata CI on your fork** runs the build in the real buildserver. Things that may
   need adjusting there:
   - cargokit downloads Dart packages for its build tool and compiles the Rust crate with the
     NDK through Gradle; precompiled binaries are already off (the build log says
     "Precompiled binaries are disabled"), which F-Droid needs.
   - The scanner may flag the Gradle wrapper or cargokit's files: use `scanignore` only for
     false positives, never to hide a binary.
   - One universal APK (about 70 MB, arm64 + armv7 + x86_64). Splitting per ABI
     (`--split-per-abi`, one Builds entry each, distinct version codes) can come later.
4. **Signing.** Let F-Droid sign at first. Reproducible builds (F-Droid ships the APK we sign)
   need the build to be bit-identical; add `Binaries:` and `AllowedAPKSigningKeys:` (SHA-256 of
   the upload certificate) only once a local reproduction matches.
5. **Anti-features:** none expected. ntfy and UnifiedPush are free software, the relay is
   configurable, and there are no Google services (the scanner is ZXing, not ML Kit).
6. Fork gitlab.com/fdroid/fdroiddata, add `metadata/org.hearth.hearth.yml`, run
   `fdroid lint org.hearth.hearth` and `fdroid rewritemeta org.hearth.hearth`, open the MR.
