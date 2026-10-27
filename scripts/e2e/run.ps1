# Recorrido de punta a punta de la app real (docs/03-verificacion-manual.md, sección 1).
# Arma una unidad virtual `subst` sobre una carpeta temporal con archivos de prueba, corre
# e2e.mjs contra el exe indicado y desmonta la unidad. No toca carpetas reales del usuario.
#
# Uso: powershell -File scripts\e2e\run.ps1 -Exe target\release\Acervo.exe [-Drive X:]
param([Parameter(Mandatory = $true)][string]$Exe, [string]$Drive = "X:")

$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$repo = Resolve-Path "$here\..\.."
$exePath = (Resolve-Path $Exe).Path
if (Test-Path "$Drive\") { throw "La unidad $Drive ya existe; elige otra con -Drive." }
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("acervo-e2e-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
$vol = "$work\vol"
New-Item -ItemType Directory $vol | Out-Null
$portrait = "$repo\crates\acervo-win\tests\fixtures\portrait.jpg"
& "$here\make-fixtures.ps1" -Root "$vol\run1" -Portrait $portrait | Out-Null
& "$here\make-fixtures.ps1" -Root "$vol\run2" -Portrait $portrait | Out-Null
subst $Drive $vol
try {
    & node "$here\e2e.mjs" $exePath $Drive "$work\capturas"
    $code = $LASTEXITCODE
} finally {
    subst $Drive /D
}
Write-Host "Capturas y resultado en $work\capturas"
exit $code
