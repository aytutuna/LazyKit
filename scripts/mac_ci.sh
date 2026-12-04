#!/bin/bash
# The Apple jobs, run on the MacBook by SharedKit's mac/run.sh (see mac/remote.sh for the environment).
#   mac_ci.sh <macos|ios-kit|ios|mac|test>
# macos:   the workspace tests, the pdf-write tests and the scanner tests on the Mac, the relay build for macOS
# ios-kit: the link core's static libraries, the XCFramework, and the relay build for iPhone
# ios:     the scanner linked with ONNX Runtime for iPhone, its tests in a Simulator
# mac:     the Swift relay client tests against a relay under wrangler dev
# test runs all four in turn.
set -euo pipefail

cd "$(dirname "$0")/.."
root=$PWD
mkdir -p .scratch
job=${1:?usage: mac_ci.sh <job>}
. "$SHAREDKIT/mac/xcode.sh" 27.2

export PATH=$HOME/tools/node/bin:$PATH
export CARGO_TERM_COLOR=never
while IFS= read -r line; do export "$line"; done < <(bash rust/scripts/build-env.sh)
target=${CARGO_TARGET_DIR:-$root/rust/target}

cd rust

macos() {
  rustup target add aarch64-apple-darwin
  cargo test --locked --workspace
  cargo test --locked -p lazy-pdf-filters -p lazy-pdf-write -p lazy-tiff -p lazy-office-zip
  bash lazy-scan-model/scripts/fetch.sh
  LAZY_SCAN_REQUIRE_MODEL=1 cargo test --locked --release -p lazy-scan --features tract,ort -- --nocapture
  cargo clippy --locked -p lazy-scan-ffi --all-targets -- -D warnings
  LAZY_SCAN_REQUIRE_MODEL=1 cargo test --locked --release -p lazy-scan-ffi -- --nocapture
  cargo build --locked -p lazy-link --features relay --target aarch64-apple-darwin
}

ios_kit() {
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin x86_64-apple-darwin
  local t
  for t in aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --locked --release -p lazy-link-ffi --target $t
  done
  local out=$root/.scratch/xcframework
  rm -rf "$out"
  mkdir -p "$out/macos" "$out/headers"
  lipo -create $target/aarch64-apple-darwin/release/liblazy_link_ffi.a $target/x86_64-apple-darwin/release/liblazy_link_ffi.a -output "$out/macos/liblazy_link_ffi.a"
  cargo run --locked -q -p uniffi-bindgen -- generate --library $target/aarch64-apple-darwin/release/liblazy_link_ffi.dylib --language swift --out-dir "$out/gen"
  cp "$out/gen/lazy_link_ffiFFI.h" "$out/headers/"
  cp "$out/gen/lazy_link_ffiFFI.modulemap" "$out/headers/module.modulemap"
  xcodebuild -create-xcframework \
    -library "$out/macos/liblazy_link_ffi.a" -headers "$out/headers" \
    -library $target/aarch64-apple-ios/release/liblazy_link_ffi.a -headers "$out/headers" \
    -library $target/aarch64-apple-ios-sim/release/liblazy_link_ffi.a -headers "$out/headers" \
    -output "$out/LazyLinkFfi.xcframework"
  ls -l "$out/macos/liblazy_link_ffi.a" $target/aarch64-apple-ios/release/liblazy_link_ffi.a $target/aarch64-apple-ios-sim/release/liblazy_link_ffi.a | awk '{print $9, $5}'
  du -sk "$out/LazyLinkFfi.xcframework" | awk '{print "xcframework", $1 " KB"}'
  for t in aarch64-apple-ios aarch64-apple-ios-sim aarch64-apple-darwin; do
    cargo build --locked -p lazy-link --features relay --target $t
  done
}

ios() {
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim
  bash lazy-scan-model/scripts/fetch.sh lazy-scan-model/models models
  bash lazy-scan-model/scripts/fetch.sh lazy-scan-model/models ios
  export ORT_IOS_XCFWK_LOCATION="$PWD/lazy-scan-model/models/ios/onnxruntime.xcframework"
  cargo clippy --locked -p lazy-scan -p lazy-scan-model --all-targets --features ort-linked --target aarch64-apple-ios -- -D warnings
  local t
  for t in aarch64-apple-ios aarch64-apple-ios-sim; do
    cargo clippy --locked -p lazy-scan-ffi --no-default-features --features ort-linked --target $t -- -D warnings
    cargo build --locked --release -p lazy-scan-ffi --no-default-features --features ort-linked --target $t
    ls -l $target/$t/release/liblazy_scan_ffi.a | awk '{print "'$t'", $5}'
    # the apps link the link core and the scanner as one static library
    cargo build --locked --release -p lazy-apple-ffi --no-default-features --features ort-linked --target $t
    ls -l $target/$t/release/liblazy_apple_ffi.a | awk '{print "'$t'", $5}'
  done
  # Rust links with -nodefaultlibs, and the runtime's @available and stack probe helpers come from clang's library
  local runtime
  runtime="$(xcrun clang --print-resource-dir)/lib/darwin"
  test -f "$runtime/libclang_rt.ios.a" -a -f "$runtime/libclang_rt.iossim.a"
  export CARGO_TARGET_AARCH64_APPLE_IOS_RUSTFLAGS="-C link-arg=$runtime/libclang_rt.ios.a"
  export CARGO_TARGET_AARCH64_APPLE_IOS_SIM_RUSTFLAGS="-C link-arg=$runtime/libclang_rt.iossim.a"
  cargo test --locked --no-run --release -p lazy-scan --features ort-linked --target aarch64-apple-ios
  cargo test --locked --no-run --release -p lazy-scan --features ort-linked --target aarch64-apple-ios-sim --test fixtures --message-format=json | jq -r 'select(.executable != null) | .executable' > "$root/.scratch/ios-sim-tests.txt"
  local udid
  udid=$(bash "$SHAREDKIT/mac/sim.sh" "LazyKit CI" "iPhone 17" 26.5)
  trap "xcrun simctl shutdown $udid 2>/dev/null || true" EXIT
  xcrun simctl boot "$udid"
  xcrun simctl bootstatus "$udid" -b
  SIMCTL_CHILD_LAZYKIT_ROOT=$root \
    SIMCTL_CHILD_LAZY_SCAN_MODELS=$PWD/lazy-scan-model/models \
    SIMCTL_CHILD_LAZY_SCAN_REQUIRE_MODEL=1 \
    xcrun simctl spawn "$udid" "$(cat "$root/.scratch/ios-sim-tests.txt")" --nocapture
}

mac() {
  local ports="8788 8790 9788"
  stop_relay() { local p; for p in $ports; do kill $(lsof -ti tcp:$p 2>/dev/null) 2>/dev/null || true; done; }
  trap stop_relay EXIT
  stop_relay
  (cd "$root/relay" && npm ci)
  bash "$root/relay/scripts/dev-tls.sh" 8788
  RELAY_CA=$root/relay/.dev-tls/ca.pem RELAY_URL=https://localhost:8788/relay/v1 bash "$root/native/link-tests/scripts/link-swift.sh"
}

case $job in
  macos) macos ;;
  ios-kit) ios_kit ;;
  ios) ios ;;
  mac) mac ;;
  test) (macos); (ios_kit); (ios); (mac) ;;
  *) echo "unknown job $job" >&2; exit 2 ;;
esac
