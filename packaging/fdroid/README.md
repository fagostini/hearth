# F-Droid

`org.hearth.hearth.yml` is the draft recipe for [fdroiddata](https://gitlab.com/fdroid/fdroiddata);
the store listing (title, descriptions, icon, screenshots, changelogs) lives in the app at
`app/fastlane/metadata/android/en-US/`, which F-Droid reads because the recipe sets `subdir: app`.

## Before opening the merge request

1. **Release 0.2.0 first.** The recipe builds tag `v0.2.0` with `versionCode` 5: bump
   `app/pubspec.yaml` to `version: 0.2.0+5`, tag, push. Add `changelogs/<versionCode>.txt`
   (max 500 characters) for every later release.
2. **Check the recipe against a live fdroiddata recipe.** It follows F-Droid's usual Flutter
   pattern (the `flutter` srclib, `PUB_CACHE` inside the source tree, `scandelete` for it), plus
   the `rustup` srclib for the Rust bridge. When this was drafted no Flutter + Rust recipe could
   be fetched to compare with: search fdroiddata for `rustup` and `cargokit`, and match the
   srclib versions they pin (`flutter@…`, `rustup@…`).
3. **Build it locally** with fdroidserver in its buildserver (or the fdroiddata CI on your fork):
   `fdroid build -v -l org.hearth.hearth`. Things that may need adjusting:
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
