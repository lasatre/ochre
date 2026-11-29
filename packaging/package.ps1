# Builds and packages Ochre for Windows (x64).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File packaging/package.ps1 [-SkipBuild]
#
# Stages both exes, the bundled skill, a README and the license into
# dist/ochre-<version>-windows-x64/ and zips it.
param(
    # Reuse an existing release build instead of running cargo.
    [switch]$SkipBuild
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

$releaseBin = Join-Path $rustRoot "target/release"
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
application data directory (for example
%LOCALAPPDATA%\ochre on Windows).

License: MIT. See LICENSE.
"@
Set-Content -Path (Join-Path $stage "README.txt") -Value $readme -Encoding utf8

$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
Write-Host "Packaged $stage"
Write-Host "Zip: $zip ($((Get-Item $zip).Length) bytes)"
