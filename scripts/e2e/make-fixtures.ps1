# Arma una carpeta temporal de prueba con orígenes y biblioteca para verificar Acervo de punta a
# punta. Nunca toca carpetas reales del usuario: todo queda bajo $Root.
param([Parameter(Mandatory = $true)][string]$Root, [Parameter(Mandatory = $true)][string]$Portrait)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$py = "python"

New-Item -ItemType Directory -Force "$Root\origen-a\viaje\copia", "$Root\origen-b" | Out-Null

function New-Picture([string]$path, [int]$seed, [int]$w = 1600, [int]$h = 1200) {
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $rnd = New-Object System.Random $seed
    $g.Clear([System.Drawing.Color]::FromArgb(255, $rnd.Next(30, 220), $rnd.Next(30, 220), $rnd.Next(30, 220)))
    for ($i = 0; $i -lt 14; $i++) {
        $c = [System.Drawing.Color]::FromArgb(255, $rnd.Next(256), $rnd.Next(256), $rnd.Next(256))
        $b = New-Object System.Drawing.SolidBrush $c
        $g.FillEllipse($b, $rnd.Next($w), $rnd.Next($h), $rnd.Next(100, 700), $rnd.Next(100, 600))
        $b.Dispose()
    }
    $g.Dispose()
    $codec = [System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() | Where-Object { $_.MimeType -eq "image/jpeg" }
    $ep = New-Object System.Drawing.Imaging.EncoderParameters 1
    $ep.Param[0] = New-Object System.Drawing.Imaging.EncoderParameter ([System.Drawing.Imaging.Encoder]::Quality), 90L
    $bmp.Save($path, $codec, $ep)
    $bmp.Dispose()
}

function Set-Exif([string]$src, [string]$dst, [string]$date, [string]$make, [string]$model, [string]$sw) {
    & $py -I "$here\exif.py" $src $dst $date $make $model $sw
    if ($LASTEXITCODE -ne 0) { throw "exif.py falló" }
}

$tmp = "$Root\tmp"
New-Item -ItemType Directory -Force $tmp | Out-Null

# 1. Foto de cámara con fecha, y una copia idéntica con otro nombre en otra carpeta.
New-Picture "$tmp\a.jpg" 1
Set-Exif "$tmp\a.jpg" "$Root\origen-a\DSC00001.JPG" "2019:03:12 18:42:07" "SONY" "ILCE-6000" "ILCE-6000 v3.20"
Copy-Item "$Root\origen-a\DSC00001.JPG" "$Root\origen-a\viaje\copia\copia de la playa.jpg"

# 2. Dos fotos distintas del mismo segundo de dos cámaras (deben quedar con _2).
New-Picture "$tmp\b.jpg" 2
Set-Exif "$tmp\b.jpg" "$Root\origen-a\viaje\DSC00002.JPG" "2019:03:13 09:00:00" "SONY" "ILCE-6000" "ILCE-6000 v3.20"
New-Picture "$tmp\c.jpg" 3
Set-Exif "$tmp\c.jpg" "$Root\origen-b\IMG_1234.JPG" "2019:03:13 09:00:00" "Apple" "iPhone 12" "16.1"

# 3. Retrato real (cara) con fecha, y su versión reducida sin EXIF (clon "reescalada").
Set-Exif $Portrait "$Root\origen-b\retrato.jpg" "2021:05:05 10:00:00" "Canon" "Canon EOS 80D" "Firmware Version 1.0.3"
$img = [System.Drawing.Image]::FromFile($Portrait)
$small = New-Object System.Drawing.Bitmap $img, ([int]($img.Width / 2)), ([int]($img.Height / 2))
$small.Save("$Root\origen-b\retrato whatsapp.jpg", [System.Drawing.Imaging.ImageFormat]::Jpeg)
$small.Dispose(); $img.Dispose()

# 4. Sin fecha (PNG sin EXIF y nombre sin fecha) y captura de pantalla con fecha en el nombre.
$bmp = New-Object System.Drawing.Bitmap 800, 600
$g = [System.Drawing.Graphics]::FromImage($bmp); $g.Clear([System.Drawing.Color]::Teal); $g.Dispose()
$bmp.Save("$Root\origen-b\dibujo.png", [System.Drawing.Imaging.ImageFormat]::Png)
$g = [System.Drawing.Graphics]::FromImage($bmp); $g.Clear([System.Drawing.Color]::Navy); $g.Dispose()
$bmp.Save("$Root\origen-b\Screenshot_2022-07-01-10-00-00.png", [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()

# 5. Un archivo que no es medio.
Set-Content -Path "$Root\origen-b\notas.txt" -Value "no es una foto" -Encoding utf8

Remove-Item -Recurse -Force $tmp
Get-ChildItem -Recurse -File $Root | Select-Object FullName, Length
