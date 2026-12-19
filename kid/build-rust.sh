#!/bin/sh
# Build the Rust core (rust/) for the phone ABIs into app/src/main/jniLibs. Gradle runs this
# before every build. Needs the Android NDK (ANDROID_NDK_HOME, or the one in local.properties'
# SDK) and `rustup target add aarch64-linux-android x86_64-linux-android`.
set -eu
cd "$(dirname "$0")"
sdk=$(sed -n 's/^sdk.dir=//p' local.properties 2>/dev/null || true)
ndk=${ANDROID_NDK_HOME:-$(ls -d "${sdk:-$HOME/Android/Sdk}"/ndk/* | sort -V | tail -1)}
bin="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
api=31
for pair in aarch64-linux-android:arm64-v8a x86_64-linux-android:x86_64; do
    target=${pair%%:*} abi=${pair##*:}
    upper=$(echo "$target" | tr a-z- A-Z_)
    env "CARGO_TARGET_${upper}_LINKER=$bin/$target$api-clang" "CC_${target}=$bin/$target$api-clang" "AR_${target}=$bin/llvm-ar" \
        cargo build --release --manifest-path rust/Cargo.toml --target "$target"
    mkdir -p "app/src/main/jniLibs/$abi"
    cp "../target/$target/release/libhearth_kid.so" "app/src/main/jniLibs/$abi/"
done
