# Fills the winget manifest template for a release.
#   powershell -File packaging/winget/fill.ps1 -Version 0.1.0 [-SumsFile dist/SHA256SUMS] [-OutDir dist/winget]
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$SumsFile,
    [string]$OutDir
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSCommandPath))
if (-not $SumsFile) { $SumsFile = Join-Path $root "dist/SHA256SUMS" }
if (-not $OutDir) { $OutDir = Join-Path $root "dist/winget" }
$msiName = "ochre-$Version-windows-x64.msi"
$line = Get-Content $SumsFile | Where-Object { $_ -match "\s$([regex]::Escape($msiName))$" } | Select-Object -First 1
if (-not $line) { Write-Error "no $msiName entry in $SumsFile" }
$sha = ($line -split '\s+')[0].ToUpper()
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$out = Join-Path $OutDir "lasatre.Ochre.yaml"
(Get-Content (Join-Path (Split-Path -Parent $PSCommandPath) "lasatre.Ochre.yaml") -Raw).Replace("__VERSION__", $Version).Replace("__SHA256__", $sha) |
    Set-Content -Path $out -Encoding utf8 -NoNewline
Write-Host "Wrote $out"
