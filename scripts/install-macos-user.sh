#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
install_dir="$HOME/Library/Application Support/LogiFlowLite/bin"
config_dir="$HOME/Library/Application Support/LogiFlowLite"
mkdir -p "$install_dir" "$config_dir"
chmod 700 "$config_dir" "$install_dir"
cp "$root/target/release/logiflowlite" "$install_dir/logiflowlite"
/usr/bin/clang -fobjc-arc -Wall -Wextra -Werror -framework AppKit \
  "$root/native/macos/clipboard-helper.m" -o "$install_dir/logiflowlite-clipboard"
chmod 755 "$install_dir/logiflowlite" "$install_dir/logiflowlite-clipboard"
if [ -f "$config_dir/config.json" ]; then chmod 600 "$config_dir/config.json"; fi
