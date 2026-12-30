param([string]$Pbr='F:\Lab3D\Tools\bin\pbr.exe',
[string]$Run="F:\Lab3D\Examples\pbr\$([guid]::NewGuid().ToString('N'))",
[string]$Cache,
[switch]$Sheets)
$ErrorActionPreference='Stop'
$root='F:\Lab3D'
New-Item -ItemType Directory -Force $Run | Out-Null
$dirs=@('--root',$root)
if ($Cache) { $dirs+=@('--cache-dir',$Cache) }
function Invoke-PbrCheck($label) {
    $reply=& $Pbr @dirs --json @args
    $code=$LASTEXITCODE
    Set-Content -LiteralPath "$Run\$label.response.json" -Value $reply -Encoding utf8NoBOM
    $doc=$reply | ConvertFrom-Json
    if ($code -ne 0) {throw "$label $reply"}
    Write-Output "$label $($doc.status) $($doc.data.downloaded_bytes) $($doc.data.snapshot)"
}
if ($Sheets) {
    Invoke-PbrCheck leather-search search 'black leather' --limit 12 --sheet "$Run\leather.png"
    Invoke-PbrCheck stone-search search basalt --limit 12 --sheet "$Run\stone.png"
    return
}
Invoke-PbrCheck doctor doctor
foreach ($name in 'leather','planks') {
    $key=if($name -eq 'leather'){'ambientcg:Leather031'}else{'polyhaven:brown_planks_03'}
    $maps=if($name -eq 'leather'){'base_color,normal,roughness'}else{'normal,roughness'}
    Invoke-PbrCheck "$name-info" info $key
    $plan="$Run\$name.plan.json"
    $lock="$Run\$name.lock.json"
    if (!(Test-Path $plan)) { Invoke-PbrCheck "$name-plan" plan $key --maps $maps --resolution 1k --format png --normal gl --out $plan }
    if (!(Test-Path $lock)) { Invoke-PbrCheck "$name-first" fetch --plan $plan --max-mib 64 --lock $lock }
    Invoke-PbrCheck "$name-repeat" fetch --plan $plan --max-mib 0 --offline
    Invoke-PbrCheck "$name-verify" verify --lock $lock --offline
    if ($name -eq 'leather') {
        foreach ($target in 'texturecraft','materialcraft','blender','raw'){
            $folder=@{texturecraft='TC';materialcraft='MC';blender='Blender';raw='Portable'}[$target]
            Invoke-PbrCheck $target stage --lock $lock --target $target --out "$Run\$folder" --offline
        }
    } else {
        Invoke-PbrCheck planks-stage stage --lock $lock --target blender --out "$Run\Planks" --offline
    }
}
