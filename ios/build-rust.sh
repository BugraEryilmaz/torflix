#!/bin/sh
# Build the Rust side of the iPhone app and the Swift that calls it:
#
#   ios/build/TorflixRust.xcframework   for the iPhone and the Simulator
#   ios/build/Generated/torflix_mobile.swift
#
# ios/build-rust.sh [sim|device]   builds for one of them only, for a
# quicker turn; no argument builds both. Neither is committed.
#
# Cargo's own build folder is the shared one of .cargo/config.toml.
set -eu
cd "$(dirname "$0")/.."

case "${1:-both}" in
sim) targets=aarch64-apple-ios-sim ;;
device) targets=aarch64-apple-ios ;;
both) targets="aarch64-apple-ios aarch64-apple-ios-sim" ;;
*) echo "usage: ios/build-rust.sh [sim|device]" >&2 && exit 2 ;;
esac

# The oldest system the player takes. C code in the crates follows it too.
export IPHONEOS_DEPLOYMENT_TARGET=17.4
# Xcode's build phase settings would send host build scripts to the iPhone's SDK.
unset SDKROOT LIBRARY_PATH CPATH || true

rustup target add $targets
out=ios/build
generated=$out/Generated
headers=$out/headers
rm -rf "$generated" "$headers" "$out/TorflixRust.xcframework"
mkdir -p "$generated" "$headers/torflix_mobileFFI"

libraries=
for target in $targets; do
    cargo rustc --locked --release -p torflix-mobile --lib --crate-type staticlib --target "$target"
    library=target/$target/release/libtorflix_mobile.a
    libraries="$libraries -library $library -headers $headers"
done

cargo run --locked --release -p torflix-mobile --features bindgen --bin uniffi-bindgen -- \
    generate --language swift --out-dir "$generated" "$library"
# In a folder named after the module, so that it cannot meet another
# framework's module map.
mv "$generated/torflix_mobileFFI.h" "$headers/torflix_mobileFFI/"
mv "$generated/torflix_mobileFFI.modulemap" "$headers/torflix_mobileFFI/module.modulemap"

# shellcheck disable=SC2086
xcodebuild -create-xcframework $libraries -output "$out/TorflixRust.xcframework"
