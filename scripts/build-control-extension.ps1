# Builds the package org.procerion.control for this computer: the control loop analysis for the
# scope (step responses, tuning, loop quality). Puts it in
# packages/org.procerion.control/bin/<target>/.
$ErrorActionPreference = 'Stop'
# This computer as the packages name it: windows-x86_64, linux-x86_64, macos-aarch64 or macos-x86_64.
$hostTarget = if ([System.Environment]::OSVersion.Platform -eq 'Win32NT') { 'windows-x86_64' }
elseif ($IsMacOS) {
    if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq 'Arm64') { 'macos-aarch64' } else { 'macos-x86_64' }
} else { 'linux-x86_64' }
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    $bin = Join-Path $projectRoot 'packages/org.procerion.control/bin'
    $name = if ($hostTarget -eq 'windows-x86_64') { 'procerion-control.exe' } else { 'procerion-control' }
    cargo build --release --locked -p procerion-control
    if ($LASTEXITCODE -ne 0) { throw 'Building the control analysis failed.' }
    $here = Join-Path $bin $hostTarget
    New-Item -ItemType Directory -Path $here -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot "target/release/$name") -Destination (Join-Path $here $name) -Force
    # Procerion's licences and the notices of the third-party parts go with the package.
    foreach ($file in 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'THIRD-PARTY-NOTICES.md') {
        Copy-Item -LiteralPath (Join-Path $projectRoot $file) -Destination (Join-Path $bin $file) -Force
    }
    Write-Output "The control analysis package is built: $bin"
} finally { Pop-Location }
