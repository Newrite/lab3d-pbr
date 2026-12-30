param([string]$Pbr='F:\Lab3D\Tools\bin\pbr.exe')
$ErrorActionPreference='Stop'
$root="F:\Lab3D\Build\pbr\extended-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $root | Out-Null
Write-Output $root
Push-Location $root
try {
function Invoke-ExtendedCheck($label,$exitCode) {
    $reply=& $Pbr --root $root --json @args
    $code=$LASTEXITCODE
    Set-Content "$label.response.json" $reply
    $v=$reply | ConvertFrom-Json
    if ($code -ne $exitCode){ throw "$label $reply" }
    $v.data
}
$hits=Invoke-ExtendedCheck search 0 search studio --kind hdri --limit 3
if ($hits.items.Count -ne 3 -or $hits.items[0].kind -ne 'hdri'){throw 'HDRI search failed'}
foreach ($f in 'hdr','exr') {
    $r=Invoke-ExtendedCheck "$f-download" 0 fetch polyhaven:studio_small_03 --kind hdri --format $f --max-mib 8 --lock "$f.lock.json"
    if ($r.maps.Count -ne 1 -or $r.maps[0].width -ne 1024 -or $r.maps[0].height -ne 512 -or $r.maps[0].format -ne $f){throw 'HDRI format'}
    $v=Invoke-ExtendedCheck "$f-verify" 0 verify --lock "$f.lock.json" --offline
    $b=Invoke-ExtendedCheck "$f-stage" 0 stage --lock "$f.lock.json" --offline --target blender --out "light-$f"
    if ($v.snapshot -ne $r.snapshot -or $b.bindings[0].node -ne 'Environment Texture'){throw 'HDRI verification'}
    "PASS $f $($r.downloaded_bytes) $($r.snapshot)"
}
@'
[
 {"request_id":"trial","asset_key":"polyhaven:brown_planks_03","maps":["normal","roughness"]},
 {"request_id":"chosen","asset_key":"polyhaven:brown_planks_03","maps":["normal","roughness"],"lock":"wood.lock.json"},
 {"request_id":"over-budget","asset_key":"ambientcg:Leather031","maps":["base_color"]},
 {"request_id":"reuse","asset_key":"polyhaven:brown_planks_03","maps":["roughness"]}
]
'@ | Set-Content requests.json
$b=Invoke-ExtendedCheck batch 1 batch --input requests.json --max-mib 4
if ($b.items[2].error.code -ne 'BUDGET' -or $b.items[0].data.downloaded_bytes -le 0 -or $b.items[1].data.downloaded_bytes -ne 0 -or $b.items[3].data.downloaded_bytes -ne 0 -or $b.downloaded_bytes -ne $b.items[0].data.downloaded_bytes){throw 'Batch behavior'}
$v=Invoke-ExtendedCheck pinned 0 verify --lock wood.lock.json --offline
if($v.snapshot -ne $b.items[0].data.snapshot){throw 'Batch snapshot mismatch'}
"PASS batch $($b.downloaded_bytes) $($v.snapshot)"
} finally { Pop-Location }
