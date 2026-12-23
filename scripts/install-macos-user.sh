#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
config_dir="$HOME/Library/Application Support/LogiFlowLite"
install_dir="$config_dir/bin"
mkdir -p "$install_dir"
chmod 700 "$config_dir" "$install_dir"
stage=$(mktemp "$install_dir/logiflowlite.XXXXXXXX")
install -m 755 "$root/target/release/logiflowlite" "$stage"
"$root/scripts/sign-macos.sh" "$stage"
mv -f "$stage" "$install_dir/logiflowlite"
if [ -f "$config_dir/config.json" ]; then chmod 600 "$config_dir/config.json"; fi
