#!/usr/bin/env bash
# Both the signed installer smoke test and the tagged builds use this exact static PIE.
set -euo pipefail
triple=$1
sysroot=$(rustc --print sysroot)
export RUSTFLAGS="--remap-path-prefix=$PWD=/cataly --remap-path-prefix=$HOME/.cargo=/cargo --remap-path-prefix=$sysroot=/rustc"
# GNU ld on the ARM64 runner ignores -z pack-relative-relocs. Rust's static musl
# startup supports RELR; require the linker to actually emit the packed table.
RUSTFLAGS+=" -C link-arg=-fuse-ld=lld -C link-arg=-Wl,-z,pack-relative-relocs"
cargo build --locked --release --features voice --target "$triple" \
  --config 'profile.release.incremental=false'
readelf -d "${CARGO_TARGET_DIR:-target}/$triple/release/cataly" | grep -F '(RELR)'
