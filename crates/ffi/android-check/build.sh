#!/usr/bin/env bash
# Builds the test app. Needs ANDROID_HOME, Gradle 9.5 or later, and an NDK (28 or
# later) in ANDROID_NDK_LATEST_HOME.
#
# Usage: build.sh [Rust toolchain, such as 1.89]
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
ndk="$ANDROID_NDK_LATEST_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
toolchain="${1:-stable}"
libraries="$here/build/rust"

# Rust's target, the prefix of the NDK's compiler, and Android's name for it.
# x86_64 is for emulators.
while read -r target compiler abi; do
  name="${target//-/_}"
  linker="$ndk/${compiler}24-clang"
  export "CC_$name=$linker" "AR_$name=$ndk/llvm-ar"
  export "CARGO_TARGET_$(echo "$name" | tr '[:lower:]' '[:upper:]')_LINKER=$linker"
  CARGO_PROFILE_RELEASE_STRIP=true cargo "+$toolchain" rustc --locked --release \
    --manifest-path "$here/../Cargo.toml" --lib --crate-type cdylib --target "$target"
  install -D "$here/../../../target/$target/release/libtela_fiscal_ffi.so" \
    "$libraries/$abi/libtela_fiscal_ffi.so"
done <<'TARGETS'
aarch64-linux-android aarch64-linux-android arm64-v8a
armv7-linux-androideabi armv7a-linux-androideabi armeabi-v7a
x86_64-linux-android x86_64-linux-android x86_64
TARGETS

gradle --project-dir "$here" --no-daemon assembleDebug
