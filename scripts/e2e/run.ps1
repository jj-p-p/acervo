# End-to-end walkthrough of the real app (docs/03-verificacion-manual.md, section 1).
# Builds a virtual `subst` drive over a temporary folder with test files, runs
# e2e.mjs against the given exe and unmounts the drive. It does not touch the user's real folders.
#
# Usage: powershell -File scripts\e2e\run.ps1 -Exe target\release\Acervo.exe [-Drive X:]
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
