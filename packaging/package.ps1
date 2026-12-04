# Builds and packages Ochre for Windows (x64).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File packaging/package.ps1 [-SkipBuild] [-Msi]
#
# Stages both exes, the bundled skill, a README and the license into
# dist/ochre-<version>-windows-x64/ and zips it. With -Msi it also builds a per-user
# MSI (needs the WiX v5 CLI: dotnet tool install -g wix --version 5.0.2) and writes
# dist/SHA256SUMS for the zip and the MSI. Honours CARGO_TARGET_DIR.
param(
    # Reuse an existing release build instead of running cargo.
    [switch]$SkipBuild,
    # Also build dist/ochre-<version>-windows-x64.msi and dist/SHA256SUMS.
    [switch]$Msi
)

$ErrorActionPreference = "Stop"

$rustRoot = Split-Path -Parent $PSScriptRoot
$repoRoot = $rustRoot
Set-Location $rustRoot

$meta = cargo metadata --no-deps --format-version 1 --manifest-path (Join-Path $rustRoot "Cargo.toml") | ConvertFrom-Json
$version = ($meta.packages | Where-Object { $_.name -eq "ochre" }).version
if (-not $version) { Write-Error "could not read the ochre version from cargo metadata" }

$name = "ochre-$version-windows-x64"
$dist = Join-Path $rustRoot "dist"
$stage = Join-Path $dist $name

if (-not $SkipBuild) {
    cargo build --release -p ochre
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $rustRoot "target" }
$releaseBin = Join-Path $targetDir "release"
$ochreExe = Join-Path $releaseBin "ochre.exe"
$appExe = Join-Path $releaseBin "ochre-app.exe"
foreach ($exe in @($ochreExe, $appExe)) {
    if (-not (Test-Path $exe)) {
        Write-Error "missing $exe (build first with: cargo build --release -p ochre)"
    }
}

if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path (Join-Path $stage "skills/ochre") | Out-Null

Copy-Item $ochreExe $stage
Copy-Item $appExe $stage
Copy-Item (Join-Path $rustRoot "skills/ochre/SKILL.md") (Join-Path $stage "skills/ochre/SKILL.md")
Copy-Item (Join-Path $repoRoot "LICENSE") $stage

$readme = @"
Ochre $version
================

Ochre is a native desktop home for coding agents: a window over the agent
engine that owns projects, threads and permissions. It ships as two programs:

  - ochre-app.exe  the desktop app (GUI subsystem, opens the window)
  - ochre.exe      the CLI; running it with no arguments opens the same window

Starting
--------
Double-click ochre-app.exe, or run ochre.exe from a terminal. The first
process owns the engine; later ones talk to it over a local endpoint.

Connecting agents (OpenClaw, MCP)
---------------------------------
Ochre exposes MCP over stdio and over HTTP on 127.0.0.1. Point any MCP
client at:

  ochre mcp

for the stdio bridge, or run `ochre endpoint` to print the HTTP URL and
bearer token. `ochre --help` lists the full CLI (projects, threads,
requests).

Data
----
Ochre keeps its data under OCHRE_HOME if set, otherwise in the per-user
application data directory (%APPDATA%\ochre on Windows). Uninstalling
Ochre leaves that directory alone.

License: MIT. See LICENSE.
"@
Set-Content -Path (Join-Path $stage "README.txt") -Value $readme -Encoding utf8

$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
Write-Host "Packaged $stage"
Write-Host "Zip: $zip ($((Get-Item $zip).Length) bytes)"

if ($Msi) {
    $wix = Get-Command wix -ErrorAction SilentlyContinue
    if (-not $wix) {
        $tools = Join-Path $env:USERPROFILE ".dotnet/tools/wix.exe"
        if (Test-Path $tools) { $wix = $tools } else { Write-Error "wix CLI not found (dotnet tool install -g wix --version 5.0.2)" }
    }
    # MSI versions are numeric a.b.c; drop any pre-release suffix.
    $msiVersion = ($version -split '[-+]')[0]
    $msiPath = Join-Path $dist "$name.msi"
    if (Test-Path $msiPath) { Remove-Item -Force $msiPath }
    & $wix build (Join-Path $PSScriptRoot "ochre.wxs") `
        -arch x64 `
        -d "Version=$msiVersion" -d "StageDir=$stage" `
        -d "IconFile=$(Join-Path $rustRoot 'crates/ochre/assets/ochre.ico')" `
        -o $msiPath
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Host "MSI: $msiPath ($((Get-Item $msiPath).Length) bytes)"

    $sums = foreach ($f in @($zip, $msiPath)) {
        "$((Get-FileHash -Algorithm SHA256 $f).Hash.ToLower())  $(Split-Path -Leaf $f)"
    }
    Set-Content -Path (Join-Path $dist "SHA256SUMS") -Value $sums -Encoding ascii
    Write-Host "Wrote $(Join-Path $dist 'SHA256SUMS')"
}
