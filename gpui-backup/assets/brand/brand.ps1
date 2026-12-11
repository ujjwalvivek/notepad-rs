# Builds the notepad-rs brand set from mark.svg (PowerShell 7 on Windows, with Edge).
#   pwsh assets/brand/brand.ps1
# Writes, next to this script: icon-<size>.png, notepad-rs.ico and banner.png.
#
# mark.svg is the only source: the notepad crab, drawn on a 512 canvas. Edge
# renders it headless at each size, which gives proper anti-aliasing for the
# curves; the .ico and the banner are assembled from those renders.

Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
$edge = @(
    "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe",
    "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $edge) { throw 'Microsoft Edge is needed to render mark.svg' }

# Render in a scratch folder so the brand folder only holds the results.
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) "notepad-rs-brand-$PID"
New-Item -ItemType Directory -Force $tmp | Out-Null
Copy-Item (Join-Path $here 'mark.svg') (Join-Path $tmp 'mark.svg')

function Render-Mark([int]$size) {
    $html = Join-Path $tmp "r$size.html"
    $png = Join-Path $tmp "r$size.png"
    Set-Content $html "<html><body style=`"margin:0;background:transparent`"><img src=`"mark.svg`" style=`"width:${size}px;height:${size}px;display:block`"></body></html>"
    $url = 'file:///' + ($html -replace '\\', '/')
    Start-Process $edge -Wait -WindowStyle Hidden -ArgumentList '--headless=new', '--disable-gpu',
        '--hide-scrollbars', '--default-background-color=00000000', "--window-size=$size,$size",
        "--screenshot=$png", $url
    return $png
}

# Small sizes are rendered from a 512 master and scaled down: Edge's minimum
# window is larger than 16px, and a high-quality downscale keeps the outline.
$master = [System.Drawing.Image]::FromFile((Render-Mark 512))
$pngs = @{}
foreach ($s in 16, 20, 24, 32, 40, 48, 64, 128, 256, 512) {
    $bmp = New-Object System.Drawing.Bitmap $s, $s
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = 'HighQualityBicubic'; $g.SmoothingMode = 'HighQuality'; $g.PixelOffsetMode = 'HighQuality'
    $g.DrawImage($master, 0, 0, $s, $s)
    $g.Dispose()
    $bmp.Save((Join-Path $here "icon-$s.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $pngs[$s] = $ms.ToArray()
    $bmp.Dispose()
}

# Windows icon: PNG-compressed entries at the sizes Explorer and the taskbar use.
$icoSizes = 16, 20, 24, 32, 40, 48, 64, 256
$fs = [System.IO.File]::Create((Join-Path $here 'notepad-rs.ico'))
$bw = New-Object System.IO.BinaryWriter $fs
$bw.Write([uint16]0); $bw.Write([uint16]1); $bw.Write([uint16]$icoSizes.Count)
$offset = 6 + 16 * $icoSizes.Count
foreach ($s in $icoSizes) {
    $dim = if ($s -ge 256) { 0 } else { $s }
    $bw.Write([byte]$dim); $bw.Write([byte]$dim); $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([uint16]1); $bw.Write([uint16]32); $bw.Write([uint32]$pngs[$s].Length); $bw.Write([uint32]$offset)
    $offset += $pngs[$s].Length
}
foreach ($s in $icoSizes) { $bw.Write($pngs[$s]) }
$bw.Close()

# README banner, 1280x640: the crab, the name and one line, on the app's dark.
$bmp = New-Object System.Drawing.Bitmap 1280, 640
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.SmoothingMode = 'HighQuality'; $g.InterpolationMode = 'HighQualityBicubic'; $g.TextRenderingHint = 'AntiAliasGridFit'
$g.Clear([System.Drawing.ColorTranslator]::FromHtml('#17181A'))
$g.DrawImage($master, 96, 96, 448, 448)
$name = New-Object System.Drawing.Font 'Segoe UI Semibold', 84, ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
$tag = New-Object System.Drawing.Font 'Segoe UI', 30, ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
$g.DrawString('notepad-rs', $name, (New-Object System.Drawing.SolidBrush ([System.Drawing.ColorTranslator]::FromHtml('#DCDCDC'))), 572, 228)
$g.DrawString('A mini Notepad++ for Windows, in pure Rust.', $tag, (New-Object System.Drawing.SolidBrush ([System.Drawing.ColorTranslator]::FromHtml('#8A8D93'))), 580, 344)
$g.FillRectangle((New-Object System.Drawing.SolidBrush ([System.Drawing.ColorTranslator]::FromHtml('#F26B3A'))), 582, 404, 112, 6)
$g.Dispose()
$bmp.Save((Join-Path $here 'banner.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose(); $master.Dispose()

Remove-Item $tmp -Recurse -Force
Write-Host "notepad-rs brand set written to $here"
