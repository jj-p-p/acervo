# Genera las imágenes de los instaladores a partir de branding/acervo-icon-1024.png, que se
# rasteriza desde branding/acervo-icon.svg (ver branding/README.md).
#
#   powershell -NoProfile -File branding/build-installer-art.ps1
#
# Output (branding/installer/):
#   nsis-header.bmp    150x57   NSIS page header (MUI2)
#   nsis-sidebar.bmp   164x314  NSIS welcome/finish sidebar
#   wix-banner.bmp     493x58   MSI top banner (WiX draws the title over its left part)
#   wix-dialog.bmp     493x312  MSI welcome/finish background (WiX draws text right of x=164)
#
# Uses System.Drawing, which ships with Windows PowerShell 5.1: no extra dependency.

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing


$icon = Join-Path $PSScriptRoot "acervo-icon-1024.png"
$out = Join-Path $PSScriptRoot "installer"
New-Item -ItemType Directory -Force -Path $out | Out-Null

$dark1 = [System.Drawing.ColorTranslator]::FromHtml("#26374a")
$dark2 = [System.Drawing.ColorTranslator]::FromHtml("#111a24")
$ink = [System.Drawing.ColorTranslator]::FromHtml("#f1f4f7")
$muted = [System.Drawing.ColorTranslator]::FromHtml("#9fb2c4")
$accent = [System.Drawing.ColorTranslator]::FromHtml("#f2a93b")
$logo = [System.Drawing.Image]::FromFile($icon)

function New-Canvas([int]$w, [int]$h) {
    $bmp = New-Object System.Drawing.Bitmap($w, $h, [System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    return @($bmp, $g)
}

function Fill-Dark($g, [int]$x, [int]$y, [int]$w, [int]$h) {
    $rect = New-Object System.Drawing.Rectangle($x, $y, $w, $h)
    $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush($rect, $dark1, $dark2, 90.0)
    $g.FillRectangle($brush, $rect)
    $brush.Dispose()
}

function Draw-Text($g, [string]$text, [string]$family, [float]$size, $style, $color, [float]$x, [float]$y) {
    $font = New-Object System.Drawing.Font($family, $size, $style, [System.Drawing.GraphicsUnit]::Pixel)
    $brush = New-Object System.Drawing.SolidBrush($color)
    $g.DrawString($text, $font, $brush, $x, $y)
    $brush.Dispose(); $font.Dispose()
}

function Draw-Centered($g, [string]$text, [string]$family, [float]$size, $style, $color, [float]$width, [float]$y) {
    $font = New-Object System.Drawing.Font($family, $size, $style, [System.Drawing.GraphicsUnit]::Pixel)
    $brush = New-Object System.Drawing.SolidBrush($color)
    $w = $g.MeasureString($text, $font).Width
    $g.DrawString($text, $font, $brush, [float](($width - $w) / 2), $y)
    $brush.Dispose(); $font.Dispose()
}

function Save-Bmp($pair, [string]$name) {
    $pair[1].Dispose()
    $pair[0].Save((Join-Path $out $name), [System.Drawing.Imaging.ImageFormat]::Bmp)
    $pair[0].Dispose()
    Write-Output "  $name"
}

$bold = [System.Drawing.FontStyle]::Bold
$regular = [System.Drawing.FontStyle]::Regular
$font = "Segoe UI"

Write-Output "Generando imagenes en $out"

# NSIS header: MUI2 shows it at the right of the page title; dark tile with the logo.
$c = New-Canvas 150 57; $g = $c[1]
Fill-Dark $g 0 0 150 57
$g.DrawImage($logo, 6, 6, 45, 45)
Draw-Text $g "Acervo" $font 22 $bold $ink 56 13
Save-Bmp $c "nsis-header.bmp"

# NSIS sidebar: welcome and finish pages.
$c = New-Canvas 164 314; $g = $c[1]
Fill-Dark $g 0 0 164 314
$g.DrawImage($logo, 22, 40, 120, 120)
Draw-Centered $g "Acervo" $font 30 $bold $ink 164 176
Draw-Centered $g "Tus fotos, en orden." $font 12 $regular $muted 164 222
Draw-Centered $g "Sin perder ninguna." $font 12 $regular $muted 164 240
$pen = New-Object System.Drawing.Pen($accent, 3)
$g.DrawLine($pen, 58, 272, 106, 272)
$pen.Dispose()
Save-Bmp $c "nsis-sidebar.bmp"

# WiX banner: WiX writes the dialog title in black over the left side, so that part stays
# white; the brand sits on a dark block on the right.
$c = New-Canvas 493 58; $g = $c[1]
$g.Clear([System.Drawing.Color]::White)
Fill-Dark $g 393 0 100 58
$g.DrawImage($logo, 430, 6, 46, 46)
$pen = New-Object System.Drawing.Pen($accent, 3)
$g.DrawLine($pen, 393, 0, 393, 58)
$pen.Dispose()
Save-Bmp $c "wix-banner.bmp"

# WiX dialog: left 164 px is the image panel, the rest is where WiX prints the text.
$c = New-Canvas 493 312; $g = $c[1]
$g.Clear([System.Drawing.Color]::White)
Fill-Dark $g 0 0 164 312
$g.DrawImage($logo, 22, 40, 120, 120)
Draw-Centered $g "Acervo" $font 30 $bold $ink 164 176
Draw-Centered $g "Tus fotos, en orden." $font 12 $regular $muted 164 222
Draw-Centered $g "Sin perder ninguna." $font 12 $regular $muted 164 240
$pen = New-Object System.Drawing.Pen($accent, 3)
$g.DrawLine($pen, 164, 0, 164, 312)
$pen.Dispose()
Save-Bmp $c "wix-dialog.bmp"

$logo.Dispose()
Write-Output "Listo."
