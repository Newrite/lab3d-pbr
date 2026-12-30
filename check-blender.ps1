param(
    [Parameter(Mandatory)][string]$Folder,
    [string]$Blender = 'F:\Programms\Blender\blender.exe',
    [switch]$Reopen
)
$ErrorActionPreference = 'Stop'
$Folder = (Resolve-Path -LiteralPath $Folder).Path
$Script = Join-Path $PSScriptRoot 'check-blender.py'
$Scene = Join-Path $Folder 'sample.blend'
$Common = @('--background','--factory-startup','--disable-autoexec','--python-exit-code','1')
if (!$Reopen) {
    foreach ($Name in 'sample.blend','render.png','render.json') {
        if (Test-Path -LiteralPath (Join-Path $Folder $Name)) { throw "Use a fresh stage directory or -Reopen" }
    }
    & $Blender @Common --python $Script -- build $Folder
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $Scene)) { throw 'Scene creation failed' }
}
$Mode = if ($Reopen) { 'reopen' } else { 'render' }
& $Blender @Common $Scene --python $Script -- $Mode $Folder
if ($LASTEXITCODE -ne 0) { throw "Blender $Mode failed" }
Get-Content -Raw -LiteralPath (Join-Path $Folder "$Mode.json")
