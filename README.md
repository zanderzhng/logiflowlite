# LogiFlowLite

LogiFlowLite is a small native Logitech Flow replacement for macOS and Windows.
It detects a configured screen edge, moves compatible Logitech devices with
HID++ `CHANGE_HOST` (`0x1814`), places the pointer on the adjacent computer, and
transfers the clipboard. It does not require Logitech Options+, .NET, a cloud
account, or an Internet connection.

One mesh supports one, two, or three computers. Routes can use the left, right,
top, or bottom virtual-desktop edge. Normalized edge ranges, priorities, and
reversed orientation support straight, L-shaped, T-shaped, and partial-edge
layouts.

## Clients

| Platform | Client files | Build and package |
| --- | --- | --- |
| macOS (Apple silicon) | `logiflowlite` | `./scripts/package-macos.sh` |
| Windows (x64) | `logiflowlite.exe` and `logiflowlite-agent.exe` | `.\scripts\package-windows.ps1` |

Keep both Windows executables together. Run commands from the installed
directory using `./logiflowlite` on macOS or `.\logiflowlite.exe` in PowerShell
if the directory is outside your PATH. Start with [installation](#install-and-autostart)
and [configuration](#configure). Grant Accessibility access on macOS for cursor movement.

Both clients share the Rust core in `src/`. The Windows background agent lives
in `src/bin/` and the native macOS clipboard code lives in `native/macos/`.

## Device Compatibility

Compatibility is capability-based, not a model whitelist. `scan` probes
Logitech HID devices for `CHANGE_HOST`:

- receiver slots `1..6` using HID++ short reports;
- directly connected devices at `0xFF` using HID++ long reports.

A device must report at least two hosts. Multiple devices on one receiver are
supported. If multiple physical receivers with the same PID cannot be
distinguished safely, LogiFlowLite refuses the ambiguous mapping. Ordinary
Bluetooth multi-host devices without Logitech HID++ are not supported.

Every logical device has a binding per supported node. A binding records the
receiver, HID++ device/feature indexes, and that node's host slot. Missing
bindings are allowed: that device is reported as unsupported for the route and
stays behind while compatible devices continue switching.

## Reliability

The target node reads each device's HID++ current-host value before confirming
the handoff. Missing devices retry after 100, 250, and 500 ms, then 1 and 2
seconds, with continued backoff capped at 30 seconds. This lets a keyboard or
mouse converge after the other device has already moved.

Authenticated heartbeats carry a monotonic ownership token. After the configured
timeout (3 seconds by default), the most recently used online node is preferred;
otherwise node priority and ID provide a deterministic candidate. A recovered
node adopts the newer token and does not reclaim ownership. A normal process
shutdown attempts a handoff for up to 2 seconds.

Availability is preferred during a partition: a lone survivor may claim
ownership. Concurrent equal-counter claims converge to the lexicographically
higher token once connectivity returns. A sudden power loss cannot move a device
that is reachable only through the failed computer's receiver.

Only an explicit edge handoff moves the pointer. It appears eight logical units
inside the configured target edge while preserving its normalized position
along that edge. Automatic failover does not move the pointer.

## Configure

Default configuration paths:

- macOS: `~/Library/Application Support/LogiFlowLite/config.json`
- Windows: `%APPDATA%\LogiFlowLite\config.json`

Create a schema 2 skeleton and inspect locally visible devices:

```sh
logiflowlite init --node-id mac
logiflowlite scan
logiflowlite validate
```

Use [config.example.json](config.example.json) and
[config.schema.json](config.schema.json) as the complete contract. All nodes
must use the same `network.sharedKey`, `nodes`, `devices`, and `routes`; only
`nodeId`, log paths, and platform-specific received-file paths normally differ.
Replace the example key placeholder with the output of `logiflowlite keygen` before validation. Share the key privately across your own machines. Keep generated configs, logs, and scan output private.

`nodes[].priority` selects the initial owner on a new mesh. Higher values win;
ID breaks ties. Route `range` values run from 0 to 1 along the edge: top to
bottom for left/right edges and left to right for top/bottom edges. Routes are
directed, so configure the return route explicitly. `reverseAlongEdge` mirrors
the mapped position.

`refresh` updates or adds the current node's bindings without deleting other
nodes' bindings. Configuration writes are atomic, keep a `.bak`, and restrict
the file to the current user. Put `--config <path>` before the subcommand to use
a non-default file.

## Install And Autostart

### Homebrew on Apple silicon

Install the single executable from this repository's tap.

```sh
brew tap zanderzhng/logiflowlite https://github.com/zanderzhng/logiflowlite.git
brew install zanderzhng/logiflowlite/logiflowlite
```

For a new installation, [configure the client](#configure) first. When migrating
from a manual user installation, run `logiflowlite autostart uninstall` once to
remove the old LaunchAgent. This preserves your configuration.

```sh
logiflowlite validate
brew services start logiflowlite
brew services info logiflowlite
```

Run the service as the logged-in user without sudo so it can access the clipboard.
Use only one startup method. After upgrading, use `brew services restart logiflowlite`.
Stop it with `brew services stop logiflowlite`.

### Manual installation

Build and copy the binary with the platform script.

```sh
cargo build --release --locked
./scripts/install-macos-user.sh
```

```powershell
cargo build --release --locked
.\scripts\install-windows-user.ps1
```

Install the default per-user autostart after the configuration validates:

```sh
logiflowlite autostart install
```

User scope is a macOS `~/Library/LaunchAgents` agent or a Windows current-user
interactive logon task. `--scope system` installs a macOS
`/Library/LaunchAgents` definition or a Windows `HKLM` Run entry and requires
administrator privileges:

```sh
sudo logiflowlite --config /path/to/config.json autostart --scope system install
```

System scope still launches an interactive user process. A macOS LaunchDaemon
or Windows Session 0 service cannot access the logged-in pointer and clipboard.
The executable and configured JSON path must remain readable by the target
login. User scope is recommended for normal installations.

## Commands

```text
logiflowlite list
logiflowlite scan
logiflowlite init --node-id <id> [--force]
logiflowlite migrate-v1 --node-id <id> --local-address <host> --local-host <n> --peer-node <id>
logiflowlite validate
logiflowlite refresh
logiflowlite doctor
logiflowlite status
logiflowlite list-displays
logiflowlite keygen
logiflowlite run
logiflowlite switch <target-node>
logiflowlite clipboard-listen
logiflowlite clipboard-send <target-node>
logiflowlite send-files <target-node>  (macOS only)
logiflowlite clipboard-selftest
logiflowlite autostart [--scope user|system] install|uninstall|start|stop|status
```

`doctor` compares configured local bindings with currently visible HID++
devices. `status` shows persisted ownership and devices confirmed on this node.
`list-displays` currently exposes the one supported display ID, `virtual`, and
its bounds.

## Build And Test

Current stable Rust and the native platform SDK are required. On macOS the build
links AppKit clipboard support directly into the CLI.

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
./scripts/package-macos.sh
```

```powershell
cargo test --locked
.\scripts\package-windows.ps1
```

Windows image clipboard support
uses native clipboard formats and DIBV5 conversion; it does not invoke .NET,
WinForms, or System.Drawing.

## macOS file access

The client keeps native file URLs open while preparing a transfer. If macOS
denies source access during a handoff, a separate invocation of the same CLI
opens a file picker on the Mac. Check the destination shown there. Only the
files or folders you select are sent. Cancel sends nothing. You can also run
`logiflowlite send-files <target-node>` from a logged-in desktop session.
If a private app attachment is inaccessible, export it to an ordinary folder
first. Full Disk Access is optional and broadens what clipboard sharing can read.

The macOS install and package scripts use the signing identifier
`com.zanderzhng.logiflowlite`. Set `MACOS_SIGN_IDENTITY` to a valid signing
identity for consistent signed builds. The default is ad-hoc signing, so
updates can require you to grant privacy permissions again. The self-test
uses a separate pasteboard and temporary files, leaving your clipboard intact.

## Security And Limits

Mesh control and clipboard frames use AES-256-GCM with a shared 32-byte key,
authenticated node IDs, a five-minute freshness window, replay protection,
bounded frames, and socket deadlines. Clipboard text, PNG images, files, and
directories are supported. Received archives reject traversal paths and links.
Transfers are buffered in memory; the default limit is 256 MB and the accepted
range is 1 to 1024 MB.

Do not commit real configurations or run Options+ Flow and LogiFlowLite at the
same time. Linux, GUI configuration, ordinary non-Logitech Bluetooth switching,
stable per-monitor IDs, and ambiguous same-PID receivers are not supported yet.

Licensed under the MIT License.
