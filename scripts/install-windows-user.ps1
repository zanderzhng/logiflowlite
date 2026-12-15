$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$InstallDir = Join-Path $env:LOCALAPPDATA 'LogiFlowLite\bin'
$ConfigDir = Join-Path $env:APPDATA 'LogiFlowLite'
New-Item -ItemType Directory -Force -Path $InstallDir, $ConfigDir | Out-Null
Copy-Item "$Root\target\release\logiflowlite.exe" "$InstallDir\logiflowlite.exe" -Force
Copy-Item "$Root\target\release\logiflowlite-agent.exe" "$InstallDir\logiflowlite-agent.exe" -Force
icacls $ConfigDir /inheritance:r /grant:r "$env:USERDOMAIN\$env:USERNAME`:(OI)(CI)(F)" 'SYSTEM:(OI)(CI)(F)' | Out-Null
if (Test-Path "$ConfigDir\config.json") { icacls "$ConfigDir\config.json" /inheritance:r /grant:r "$env:USERDOMAIN\$env:USERNAME`:(F)" 'SYSTEM:(F)' | Out-Null }
