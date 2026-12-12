<#
Make every `notepad.exe` launch open notepad-rs instead: Win+R "notepad",
right-click > Edit on .bat / .ps1 / .reg, and programs that start Notepad
themselves. Run from an elevated PowerShell.

Windows 11 already routes notepad.exe through filter subkeys of
  HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\notepad.exe
(one per notepad.exe location). This adds a `Debugger` value to each, which
is the same mechanism Notepad++ uses. Nothing in System32 is touched.

  .\redirect-notepad.ps1          # redirect to notepad-rs
  .\redirect-notepad.ps1 -Undo    # remove only the values this added
#>
param(
    [switch]$Undo,
    [string]$Exe = "$env:LOCALAPPDATA\Programs\Notepad\notepad-rs.exe"
)

$ErrorActionPreference = 'Stop'
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw 'Run this from an elevated (Administrator) PowerShell.' }
if (-not $Undo -and -not (Test-Path $Exe)) { throw "notepad-rs not found at $Exe" }

$base = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\notepad.exe'
if (-not (Test-Path $base)) { New-Item $base | Out-Null }
$filters = @(Get-ChildItem $base | Where-Object { (Get-ItemProperty $_.PSPath).FilterFullPath -match 'notepad\.exe$' })
# No filter subkeys (older Windows): the key itself is the target.
$targets = if ($filters.Count -gt 0) { $filters.PSPath } else { @($base) }

foreach ($key in $targets) {
    $name = Split-Path $key -Leaf
    if ($Undo) {
        Remove-ItemProperty -Path $key -Name Debugger -ErrorAction SilentlyContinue
        "restored  $name"
    } else {
        Set-ItemProperty -Path $key -Name Debugger -Value "`"$Exe`""
        "redirected $name -> $Exe"
    }
}
