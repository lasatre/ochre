# Builds and packages Ochre for Windows (x64).
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File packaging/package.ps1 [-SkipBuild] [-Msi] [-NoWeb] [-Web <folder>]
#
# Stages both exes, the browser client (dev/web-build.sh, into web/ beside them), the bundled
# skill, a README and the license into dist/ochre-<version>-windows-x64/ and zips it.
# The browser client needs Git Bash, Python 3.11+, the wasm32-unknown-unknown target and the
# wasm-bindgen CLI of Cargo.lock's version; -Web takes a release build of it made elsewhere, and
# -NoWeb packages without it. With -Msi it also builds
# a per-user MSI (needs the WiX v5 CLI: dotnet tool install -g wix --version 5.0.2) and writes
# dist/SHA256SUMS for the zip and the MSI. Honours CARGO_TARGET_DIR.
param(
    # Reuse the existing release builds instead of running cargo.
    [switch]$SkipBuild,
    # Also build dist/ochre-<version>-windows-x64.msi and dist/SHA256SUMS.
    [switch]$Msi,
    # Package without the browser client.
    [switch]$NoWeb,
    # A finished dev/web-build.sh folder to package instead of building one.
    [string]$Web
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
# cargo's own answer: CARGO_TARGET_DIR or a config file may move it.
$targetDir = $meta.target_directory
$webOut = if ($Web) { (Resolve-Path $Web).Path } else { Join-Path $targetDir "ochre-web-release" }

# What the browser build lacks is said before the long native build, not after it.
function Stop-Web([string]$what) {
    Write-Error "cannot build the browser client: $what (or pass -NoWeb to package without it)"
}

if (-not $NoWeb -and -not $SkipBuild -and -not $Web) {
    # Git's own bash: a bare `bash` may be WSL's.
    $git = Get-Command git -ErrorAction SilentlyContinue
    if (-not $git) { Stop-Web "git is not on PATH" }
    $gitRoot = (& git --exec-path) -replace '/[^/]+/libexec/git-core$', ''
    $bash = Join-Path $gitRoot "bin/bash.exe"
    if (-not (Test-Path $bash)) { Stop-Web "Git Bash not found at $bash (install Git for Windows)" }
    # No double quotes: Windows PowerShell drops them on the way to a program.
    & $bash -c 'p=$(command -v python3 || command -v python) && echo import tomllib | $p -'
    if ($LASTEXITCODE -ne 0) { Stop-Web "Python 3.11 or newer is not on PATH" }
    if ((& rustup target list --installed) -notcontains "wasm32-unknown-unknown") {
        Stop-Web "the wasm target is missing (rustup target add wasm32-unknown-unknown)"
    }
    $lock = Get-Content -Raw (Join-Path $rustRoot "Cargo.lock")
    if ($lock -notmatch 'name = "wasm-bindgen"\r?\nversion = "([^"]+)"') { Stop-Web "wasm-bindgen is not in Cargo.lock" }
    $bindgen = $Matches[1]
    $have = if (Get-Command wasm-bindgen -ErrorAction SilentlyContinue) { & wasm-bindgen --version }
    if ($have -ne "wasm-bindgen $bindgen") {
        Stop-Web "the wasm-bindgen CLI $bindgen is needed (cargo install wasm-bindgen-cli --version $bindgen --locked)"
    }
    if (Test-Path $webOut) { Remove-Item -Recurse -Force $webOut }
    & $bash dev/web-build.sh --out ($webOut -replace '\\', '/')
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
if (-not $NoWeb) {
    $stamp = Join-Path $webOut "version.txt"
    if (-not (Test-Path $stamp) -or (Get-Content -Raw $stamp).Trim() -ne $version) {
        Stop-Web "$webOut does not hold a build of version $version (run without -SkipBuild or -Web)"
    }
}

if (-not $SkipBuild) {
    # The speech library would use every instruction this machine has and crash on an older one;
    # without this it asks for AVX2.
    $env:GGML_NATIVE = "OFF"
    cargo build --release -p ochre
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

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
Copy-Item (Join-Path $repoRoot "NOTICE") $stage
if (-not $NoWeb) { Copy-Item -Recurse $webOut (Join-Path $stage "web") }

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

Browser and phone
-----------------
The web folder beside ochre.exe is the browser client; keep them together.
Turn on remote access in Settings > Sharing & access and open a pairing link. When you
update by unzipping, replace the whole folder.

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
    $sources = @(Join-Path $PSScriptRoot "ochre.wxs")
    if (-not $NoWeb) {
        # The web files are harvested by ochre.wxs; their folders (whose names change with
        # each build) are listed here, so that uninstall removes each of them.
        $web = Join-Path $stage "web"
        $folders = @("") + @(Get-ChildItem -Recurse -Directory $web |
            ForEach-Object { $_.FullName.Substring($web.Length + 1) })
        $parts = for ($i = 0; $i -lt $folders.Count; $i++) {
            $sub = if ($folders[$i]) { " Subdirectory=`"$($folders[$i])`"" }
            "<Component Id=`"WebFolder$i`" Directory=`"WebDir`"$sub Guid=`"*`">" +
            "<RemoveFolder Id=`"RemoveWebFolder$i`" On=`"uninstall`" />" +
            "<RegistryValue Root=`"HKCU`" Key=`"Software\lasatre\Ochre\WebFolders`" Name=`"f$i`" Type=`"integer`" Value=`"1`" KeyPath=`"yes`" />" +
            "</Component>"
        }
        $fragment = Join-Path $dist "web-folders.wxs"
        Set-Content -Path $fragment -Encoding utf8 -Value (
            @('<Wix xmlns="http://wixtoolset.org/schemas/v4/wxs"><Fragment><ComponentGroup Id="WebFolders">') +
            $parts + @('</ComponentGroup></Fragment></Wix>'))
        $sources += $fragment
    }
    & $wix build $sources `
        -arch x64 `
        -d "Version=$msiVersion" -d "StageDir=$stage" `
        -d "Web=$(if ($NoWeb) { 'no' } else { 'yes' })" `
        -d "IconFile=$(Join-Path $rustRoot 'crates/ochre/assets/ochre.ico')" `
        -o $msiPath
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Host "MSI: $msiPath ($((Get-Item $msiPath).Length) bytes)"

    $sums = foreach ($f in @($zip, $msiPath)) {
        "$((Get-FileHash -Algorithm SHA256 $f).Hash.ToLower())  $(Split-Path -Leaf $f)"
    }
    # `sha256sum -c` takes a carriage return for part of the file's name.
    [IO.File]::WriteAllText((Join-Path $dist "SHA256SUMS"), (($sums -join "`n") + "`n"), [Text.Encoding]::ASCII)
    Write-Host "Wrote $(Join-Path $dist 'SHA256SUMS')"
}
