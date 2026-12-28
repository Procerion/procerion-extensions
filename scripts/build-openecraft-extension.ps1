# Builds the package org.procerion.openecraft for this computer: the tool that reads an
# OpenECraft project for the import of an electrical design. Puts it in
# packages/org.procerion.openecraft/bin/<target>/.
$ErrorActionPreference = 'Stop'
# This computer as the packages name it: windows-x86_64, linux-x86_64, macos-aarch64 or macos-x86_64.
$hostTarget = if ([System.Environment]::OSVersion.Platform -eq 'Win32NT') { 'windows-x86_64' }
elseif ($IsMacOS) {
    if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq 'Arm64') { 'macos-aarch64' } else { 'macos-x86_64' }
} else { 'linux-x86_64' }
$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location $projectRoot
try {
    $bin = Join-Path $projectRoot 'packages/org.procerion.openecraft/bin'
    $name = if ($hostTarget -eq 'windows-x86_64') { 'procerion-openecraft.exe' } else { 'procerion-openecraft' }
    cargo build --release --locked -p procerion-openecraft
    if ($LASTEXITCODE -ne 0) { throw 'Building the OpenECraft tool failed.' }
    $here = Join-Path $bin $hostTarget
    New-Item -ItemType Directory -Path $here -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot "target/release/$name") -Destination (Join-Path $here $name) -Force
    # Procerion's licences and the notices of the third-party parts go with the package.
    foreach ($file in 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'THIRD-PARTY-NOTICES.md') {
        Copy-Item -LiteralPath (Join-Path $projectRoot $file) -Destination (Join-Path $bin $file) -Force
    }
    Write-Output "The OpenECraft package is built: $bin"
} finally { Pop-Location }
