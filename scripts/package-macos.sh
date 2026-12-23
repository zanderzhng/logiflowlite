#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/Cargo.toml" | head -1)
out="$root/artifacts/logiflowlite-$version-aarch64-apple-darwin"

cargo test --manifest-path "$root/Cargo.toml" --locked
cargo build --manifest-path "$root/Cargo.toml" --release --locked
mkdir -p "$root/artifacts"
stage=$(mktemp -d "$root/artifacts/build.XXXXXXXX")
name=$(basename "$out")
mkdir "$stage/$name"
cp "$root/target/release/logiflowlite" "$stage/$name/"
"$root/scripts/sign-macos.sh" "$stage/$name/logiflowlite"
cp "$root/LICENSE" "$root/THIRD_PARTY.md" "$root/config.example.json" "$stage/$name/"
COPYFILE_DISABLE=1 tar -C "$stage" -czf "$out.tar.gz" "$name"
shasum -a 256 "$out.tar.gz"
