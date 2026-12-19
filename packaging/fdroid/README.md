# F-Droid

`org.hearth.hearth.yml` is the draft recipe for [fdroiddata](https://gitlab.com/fdroid/fdroiddata);
the store listing (title, descriptions, icon, screenshots, changelogs) lives in the app at
`app/fastlane/metadata/android/en-US/`, which F-Droid reads because the recipe sets `subdir: app`.

## Before opening the merge request

1. **Releases.** Each release adds a Builds entry (tag `vX.Y.Z`, next `versionCode`), updates
   `CurrentVersion`/`CurrentVersionCode`, and adds `changelogs/<versionCode>.txt` (max 500
   characters). The recipe has entries for 0.2.0 (code 5) through 0.3.0 (code 9).
2. **Local build: done (19 Dec 2026).** fdroidserver 2.4.6, `fdroid lint` clean (with
   fdroiddata's `config/categories.yml`; "Digital Wellbeing" is valid),
   `fdroid build -v -l org.hearth.hearth` succeeded from tag `v0.2.3` on GitHub (code 8) in about
   11 minutes. The scanner found no problems: it only deleted what `scandelete` covers in
   `app/.pub-cache` (Gradle wrappers, wasm files, example binaries, test archives). The unsigned
   APK is 69 MB with arm64, armv7 and x86_64; Hearth's Rust library is built from source for each.
   Both srclibs exist in fdroiddata (`flutter`, `rustup`). Not covered: the `sudo:` block (only
   runs in the buildserver VM); it installs a C toolchain, which Rust needs to link its build
   scripts. To repeat it outside the buildserver: clone the source into `build/org.hearth.hearth`
   first (2.4.6 reads the commit date before cloning), and give it its own `HOME` so rustup and
   Flutter don't touch yours (rustup then prints a harmless "$HOME differs" error).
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
