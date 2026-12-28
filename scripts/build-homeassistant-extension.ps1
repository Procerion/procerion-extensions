# Builds the extension org.procerion.homeassistant: its setup tool for Studio's computer
# (bin/setup/<target>/), its service for this computer (the runtime
# Studio starts with "Simulate") and, with Zig and cargo-zigbuild as for the runtime, for the
# WAGO PFC200 (linux-arm). Puts them in packages/org.procerion.homeassistant/bin/service/<target>/,
# where Studio finds them when it installs the extension on a PLC over the control port.
# -NoArm builds only for this computer.
param([switch]$NoArm)
$ErrorActionPreference = 'Stop'
# This computer as the packages name it: windows-x86_64, linux-x86_64, macos-aarch64 or macos-x86_64.
$hostTarget = if ($IsMacOS) {
    if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq 'Arm64') { 'macos-aarch64' } else { 'macos-x86_64' }
} else { 'linux-x86_64' }
$projectRoot = Split-Path -Parent $PSScriptRoot
$target = 'armv7-unknown-linux-gnueabihf'
$glibc = '2.28'
Push-Location $projectRoot
try {
    $package = Join-Path $projectRoot 'packages/org.procerion.homeassistant'
    $bin = Join-Path $package 'bin'
    cargo build --release --locked -p procerion-homeassistant
    if ($LASTEXITCODE -ne 0) { throw 'Building the Home Assistant service failed.' }
    if ([System.Environment]::OSVersion.Platform -eq 'Win32NT') {
        $here = Join-Path $bin 'service/windows-x86_64'
        $name = 'procerion-homeassistant.exe'
    } else {
        $here = Join-Path $bin "service/$hostTarget"
        $name = 'procerion-homeassistant'
    }
    New-Item -ItemType Directory -Path $here -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot "target/release/$name") -Destination (Join-Path $here $name) -Force
    # The setup tool Studio starts on this computer (its own workspace, with a window).
    cargo build --release --locked --manifest-path extensions/homeassistant-setup/Cargo.toml
    if ($LASTEXITCODE -ne 0) { throw 'Building the Home Assistant setup tool failed.' }
    if ([System.Environment]::OSVersion.Platform -eq 'Win32NT') {
        $setup = Join-Path $bin 'setup/windows-x86_64'
        $tool = 'procerion-homeassistant-setup.exe'
    } else {
        $setup = Join-Path $bin "setup/$hostTarget"
        $tool = 'procerion-homeassistant-setup'
    }
    New-Item -ItemType Directory -Path $setup -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot "extensions/homeassistant-setup/target/release/$tool") -Destination (Join-Path $setup $tool) -Force
    if (-not $NoArm) {
        $zig = (& (Join-Path $PSScriptRoot 'install-zig.ps1') -ToolRoot (Join-Path $projectRoot '.studio/toolchains') | Select-Object -Last 1)
        $env:PATH = (Split-Path -Parent (Resolve-Path $zig)) + [IO.Path]::PathSeparator + $env:PATH
        if (-not ((rustup target list --installed) -contains $target)) {
            rustup target add $target
            if ($LASTEXITCODE -ne 0) { throw "Could not install the Rust target $target." }
        }
        if (-not (Get-Command cargo-zigbuild -ErrorAction SilentlyContinue)) {
            cargo install cargo-zigbuild --version 0.24.1 --locked
            if ($LASTEXITCODE -ne 0) { throw 'Could not install cargo-zigbuild.' }
        }
        # The short 8.3 path: cargo-zigbuild's wrappers cannot start from a path with spaces.
        $cache = Join-Path $env:LOCALAPPDATA 'cargo-zigbuild'
        New-Item -ItemType Directory -Path $cache -Force | Out-Null
        $env:CARGO_ZIGBUILD_CACHE_DIR = (New-Object -ComObject Scripting.FileSystemObject).GetFolder($cache).ShortPath
        cargo zigbuild --release --locked -p procerion-homeassistant --target "$target.$glibc"
        if ($LASTEXITCODE -ne 0) { throw 'Cross-compiling the Home Assistant service failed.' }
        $arm = Join-Path $bin 'service/linux-arm'
        New-Item -ItemType Directory -Path $arm -Force | Out-Null
        Copy-Item -LiteralPath (Join-Path $projectRoot "target/$target/release/procerion-homeassistant") -Destination (Join-Path $arm 'procerion-homeassistant') -Force
    }
    # Procerion's licences and the notices of the third-party parts go with the package.
    foreach ($file in 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'THIRD-PARTY-NOTICES.md') {
        Copy-Item -LiteralPath (Join-Path $projectRoot $file) -Destination (Join-Path $bin $file) -Force
    }
    Write-Output "The Home Assistant extension is built: $bin"
} finally { Pop-Location }
