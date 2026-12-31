#!/usr/bin/env bash
# Build all redistributable outputs. No donor firmware is fetched by CI.
set -euo pipefail
cd "$(dirname "$0")/.."
export SOURCE_DATE_EPOCH="$(git show -s --format=%ct HEAD)"
revision="$(git rev-parse HEAD)"
out=target/distribution
rm -rf "$out" target/image-web
mkdir -p "$out" target/image-web
cargo build --locked --release -p fbuild -p fstart-amdfw-tools -p fstart-release
# When FSTART_BUNDLE_SHARDS points at a directory of sharded `fbuild bundle`
# outputs (nightly CI), merge them instead of rebuilding every board serially.
if [ -n "${FSTART_BUNDLE_SHARDS:-}" ]; then
  target/release/fbuild merge-bundles --out "$out" --revision "$revision" "$FSTART_BUNDLE_SHARDS"/*
else
  # The coreboot payload bundles ship SeaBIOS (fstart-romfiles branch), so
  # those builds need no file from the user.
  seabios=()
  if [ -d target/seabios-src ]; then
    ci/payloads/seabios/build.sh target/seabios-src target/seabios >/dev/null
    seabios=(--seabios target/seabios)
  fi
  # fbuild discovers every base board and named variant, and publishes the
  # payloads its platform's plan takes.
  target/release/fbuild bundle --out "$out" --revision "$revision" "${seabios[@]}"
fi
target/release/fbuild web build --node --revision "$revision" --out target/image-web
node --test tools/image-web/proxy/worker.test.mjs tools/image-web/client.test.mjs
cargo test --locked -p fstart-release
# Reuse the published Intel and AArch64 bundles; no additional firmware builds.
FSTART_TEST_BL31="${QEMU_BL31:-result/aarch64/bl31.bin}" \
  FSTART_REQUIRE_SLOT_CASES=requires-lock FSTART_REQUIRE_BANKED_CASE=1 node ci/test-web.mjs "$out" target/image-web/node/fstart_image_web.js target/release/fbuild
# Keep Pages frontend-only; release archives additionally carry versioned SDKs.
target/release/fstart-release pack-sdk --root target/image-web --out "$out/image-web.zip"
tar -C target/release -czf "$out/host-tools-linux-x86_64.tar.gz" fbuild fstart-amdfw
# Node bindings are test-only, not part of the Pages deployment.
rm -rf target/image-web/node
