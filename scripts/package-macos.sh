#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/Cargo.toml" | head -1)
out="$root/artifacts/logiflowlite-$version-aarch64-apple-darwin"

cargo test --manifest-path "$root/Cargo.toml" --locked
cargo build --manifest-path "$root/Cargo.toml" --release --locked
mkdir -p "$out"
cp "$root/target/release/logiflowlite" "$out/"
/usr/bin/clang -fobjc-arc -Wall -Wextra -Werror -framework AppKit \
  "$root/native/macos/clipboard-helper.m" -o "$out/logiflowlite-clipboard"
cp "$root/LICENSE" "$root/THIRD_PARTY.md" "$root/config.example.json" "$out/"
tar -C "$root/artifacts" -czf "$out.tar.gz" "$(basename "$out")"
shasum -a 256 "$out.tar.gz"
