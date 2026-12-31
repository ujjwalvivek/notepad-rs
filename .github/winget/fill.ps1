# Fills the winget manifest templates in this folder for one release.
#   .github/winget/fill.ps1 -Version 1.2.0 -Sha256 <hash of the exe> -Date 2026-12-31 -Out manifest
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$Sha256,
    [Parameter(Mandatory)][ValidatePattern('^\d{4}-\d\d-\d\d$')][string]$Date,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null
foreach ($f in Get-ChildItem $PSScriptRoot -Filter *.yaml) {
    $text = (Get-Content $f.FullName -Raw).Replace("'{version}'", $Version).Replace('{version}', $Version).Replace('{sha256}', $Sha256.ToUpper()).Replace('{date}', $Date)
    Set-Content (Join-Path $Out $f.Name) $text -NoNewline
}
