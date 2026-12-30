param([string]$Run="F:\Lab3D\Examples\pbr\live")
$ErrorActionPreference="Stop"
$paths=@{}
foreach($kind in "response","plan","lock","material") {
    $paths[$kind]=Join-Path $PSScriptRoot "schemas\$kind.v1.json"
}
$docs=@(Get-ChildItem -LiteralPath $Run -Recurse -File | Where-Object Name -Match '\.(response|plan|lock)\.json$|^material\.json$')
if(Test-Path "$Run/rock-save.response.json"){
    $docs+=Get-Item -LiteralPath (Get-Content "$Run/rock-save.response.json" -Raw | ConvertFrom-Json).data.manifest_path
}
foreach ($name in "planks","leather") {
    $file=(Get-Content "$Run\$name-first.response.json" -Raw | ConvertFrom-Json).data.manifest_path
    $docs+=Get-Item -LiteralPath $file
}
foreach($file in $docs) {
    $kind=$file.Name.Split('.')[-2]
    if (!(Test-Json -LiteralPath $file.FullName -SchemaFile $paths[$kind])) { throw "Invalid $file" }
    "PASS $file"
}
