$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Version = (Select-String -Path "$Root\Cargo.toml" -Pattern '^version = "([^"]+)"$').Matches[0].Groups[1].Value
$ScoopRoot = if ($env:SCOOP) { $env:SCOOP } else { Join-Path $env:USERPROFILE 'scoop' }
$RustRoot = Join-Path $ScoopRoot 'apps\rust-gnu\current'
$ScoopCargo = Join-Path $RustRoot 'bin\cargo.exe'
$Cargo = if (Test-Path $ScoopCargo) { $ScoopCargo } else { 'cargo.exe' }
$Rustc = if (Test-Path (Join-Path $RustRoot 'bin\rustc.exe')) { Join-Path $RustRoot 'bin\rustc.exe' } else { 'rustc.exe' }
$HostTriple = ((& $Rustc -vV | Select-String '^host:').Line -split ':', 2)[1].Trim()
$Out = "$Root\artifacts\logiflowlite-$Version-$HostTriple"
$MingwBin = Join-Path $ScoopRoot 'apps\mingw\current\bin'
if (-not (Test-Path $MingwBin)) { $MingwBin = Join-Path $ScoopRoot 'apps\mingw\manual\mingw64\bin' }
$env:PATH = "$MingwBin;$RustRoot\bin;$RustRoot\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:PATH"
& $Cargo test --manifest-path "$Root\Cargo.toml" --locked
if ($LASTEXITCODE -ne 0) { throw "cargo test failed with exit code $LASTEXITCODE" }
& $Cargo build --manifest-path "$Root\Cargo.toml" --release --locked
if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
New-Item -ItemType Directory -Force -Path $Out | Out-Null
Copy-Item "$Root\target\release\logiflowlite.exe", "$Root\target\release\logiflowlite-agent.exe", "$Root\LICENSE", "$Root\THIRD_PARTY.md", "$Root\config.example.json" -Destination $Out
Compress-Archive -Path "$Out\*" -DestinationPath "$Out.zip" -Force
Get-FileHash "$Out.zip" -Algorithm SHA256
