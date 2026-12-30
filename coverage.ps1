#Requires -Version 7.0
<#
.SYNOPSIS
Test public asset downloads and offline recovery in a fresh workspace.
.DESCRIPTION
Each case validates a named example, transfer size, pinned bytes, original
layout, archive contents and recovery. No downloaded programs are executed.
#>
[CmdletBinding()]
param(
    [string]$Pbr = (Join-Path $PSScriptRoot '..\bin\pbr.exe'),
    [string]$Output = (Join-Path $PSScriptRoot '..\..\Build\pbr\qa11'),
    [string[]]$Only
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$Pbr = (Resolve-Path -LiteralPath $Pbr).Path
$run = [IO.Path]::GetFullPath((Join-Path $Output ([guid]::NewGuid().ToString('N'))))
[void][IO.Directory]::CreateDirectory($run)
$report = Join-Path $run 'REPORT.md'
$log = Join-Path $run 'commands.jsonl'
$cases = @(
    @{ source='ambientcg'; kind='material';    query='facade';      name='Facade021A_1K-PNG.zip' }
    @{ source='ambientcg'; kind='hdri';        query='night';       name='NightEnvironmentHDRI013_1K.zip' }
    @{ source='ambientcg'; kind='model';       query='apple';       name='3DApple002_LQ-1K-JPG.zip' }
    @{ source='ambientcg'; kind='atlas';       query='graffiti';    name='GraffitiSet001_1K-JPG.zip' }
    @{ source='ambientcg'; kind='decal';       query='leaking';     name='Leaking012A_1K-JPG.zip' }
    @{ source='ambientcg'; kind='brush';       query='wrinkles';    name='WrinklesBrush003_1K-JPG.zip' }
    @{ source='ambientcg'; kind='plain-image'; query='backdrop';    name='Backdrop009_1K-JPG.zip' }
    @{ source='ambientcg'; kind='substance';   query='sign';        name='SignSubstance002_COMPILED.sbsar' }
    @{ source='ambientcg'; kind='terrain';     query='terrain';     name='Terrain005_1K-JPG.zip' }
    @{ source='ambientcg'; kind='hdri-element';query='element';     name='HDRIElement004_1K.zip' }
    @{ source='polyhaven'; kind='material';    query='brown planks';name='brown_planks_03_1k.mtlx' }
    @{ source='polyhaven'; kind='hdri';        query='studio small';name='studio_small_03_1k.hdr' }
    @{ source='polyhaven'; kind='model';       query='cheese box';  name='CheeseBox_01_1k.gltf' }
)
function Write-Note([string]$Text) {
    Add-Content -LiteralPath $report -Value $Text -Encoding utf8NoBOM
    Write-Host $Text
}
function Require([bool]$Condition, [string]$Message) {
    if (!$Condition) {throw $Message}
}
function Invoke-Check([string]$Label, [string[]]$Arguments, [string]$Root = $run) {
    $cmd = @('--json','--root',$Root) + $Arguments
    $raw = & $Pbr @cmd
    $code = $LASTEXITCODE
    $file = "$Label.response.json"
    Set-Content -LiteralPath $file -Value $raw -Encoding utf8NoBOM
    $entry = @{exe=$Pbr; cwd=$PWD.Path; arguments=$cmd; exit=$code; response=$file}
    Add-Content -LiteralPath $log -Value ($entry | ConvertTo-Json -Compress)
    $reply = $raw | ConvertFrom-Json
    if ($code -ne 0 -or $reply.status -ne 'ok') {throw "$Label failed ($code) $raw"}
    $reply.data
}
function Confirm-Bytes([string]$Path, $Map) {
    $item = Get-Item -LiteralPath $Path
    Require ($item.Length -eq $Map.bytes) "Size mismatch in $Path"
    Require ((Get-FileHash -LiteralPath $Path).Hash -eq $Map.sha256) "SHA-256 mismatch in $Path"
}
function Confirm-Model([string]$Path) {
    $model = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    $base = Split-Path $Path
    $references = @($model.buffers) + @($model.images)
    Require ($references.Count -gt 1) 'Missing glTF buffer or textures'
    foreach ($reference in $references) {
        $uri = [Uri]::UnescapeDataString($reference.uri)
        $file = Join-Path $base $uri
        Require (Test-Path -LiteralPath $file -PathType Leaf) "Missing glTF dependency $uri"
    }
}
function Confirm-MaterialX([string]$Path) {
    $reader = [IO.File]::OpenRead($Path)
    try {
        $document = [Xml.XmlDocument]::new()
        $document.XmlResolver = $null
        $document.Load($reader)
    } finally { $reader.Dispose() }
    $references = @($document.SelectNodes("//input[@type='filename']"))
    Require ($references.Count -eq 4) 'Expected all four MaterialX textures'
    foreach ($reference in $references) {
        $relative = $reference.GetAttribute('value')
        $file = Join-Path (Split-Path $Path) $relative
        Require (Test-Path -LiteralPath $file -PathType Leaf) "Missing MaterialX dependency $relative"
    }
}
function Confirm-Archive([string]$Path, [string]$Destination) {
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    try {
        $entries = @($archive.Entries | Where-Object Name)
        Require ($entries.Count -gt 0) "Empty archive $Path"
        $files = @(Get-ChildItem -LiteralPath $Destination -Recurse -File)
        foreach ($entry in $entries) {
            $part = $entry.Open()
            try { $hash = (Get-FileHash -InputStream $part).Hash }
            finally { $part.Dispose() }
            $suffix = $entry.FullName.Replace('/','\')
            $extracted = @($files | Where-Object { $_.FullName.EndsWith("\$suffix",[StringComparison]::OrdinalIgnoreCase) })
            Require ($extracted.Count -eq 1) "Missing or duplicate extracted member $suffix"
            Require ((Get-FileHash -LiteralPath $extracted[0].FullName).Hash -eq $hash) "Corrupt member $suffix"
        }
    } finally { $archive.Dispose() }
}

function Test-Asset($Case) {
    $provider = $Case.source
    $kind = $Case.kind
    $name = $Case.name
    $id = $Case.name.Split('_')[0]
    if ($provider -eq 'polyhaven') { $id = $name -replace '_1k\.[^.]+$','' }
    $key = "${provider}:$id"
    $search = Invoke-Check search @('search',$Case.query,'--kind',$kind,'--source',$provider,'--limit','24')
    $hit = @($search.items | Where-Object asset_key -CEQ $key)
    Require ($hit.Count -eq 1 -and $hit[0].kind -eq $kind) "Search did not return $key as $kind"
    $info = Invoke-Check info @('info',$key)
    Require ($info.kind -eq $kind) "Wrong type for $key"
    $file = @($info.downloads | Where-Object name -CEQ $name)
    Require ($file.Count -eq 1) "Expected one download named $name"
    $file = $file[0]
    Require ($file.size -gt 0 -and $file.size -le 64MB) "Unexpected file size for $name"
    $plan = Invoke-Check plan @('plan',$key,'--file',$file.file_id,'--out','plan.json')
    Require ($plan.bytes_to_download -gt 0 -and $plan.bytes_to_download -le 64MB) "Unexpected estimate for $key"
    $result = Invoke-Check fetch @('fetch','--plan','plan.json','--max-mib','64','--lock','asset.lock.json')
    Require ($result.downloaded_bytes -eq $plan.bytes_to_download) "Transfer mismatch for $key"
    $pin = Get-Content -LiteralPath asset.lock.json -Raw | ConvertFrom-Json
    Require ($pin.snapshot -eq $result.snapshot) 'Lock mismatch'
    $expected = @($file.file_id) + @($file.dependencies)
    $actual = @($pin.maps.file_id)
    Require ($actual.Count -eq $expected.Count) "Incorrect file count for $name"
    foreach ($fileId in $expected) {
        Require ($actual -ccontains $fileId) "Missing file $fileId"
    }
    $verified = Invoke-Check verify @('verify','--lock','asset.lock.json','--offline')
    Require ($verified.snapshot -eq $pin.snapshot) 'Offline verification mismatch'
    $again = Invoke-Check repeat @('fetch','--plan','plan.json','--offline','--max-mib','0')
    Require ($again.downloaded_bytes -eq 0 -and $again.snapshot -eq $pin.snapshot) 'Repeat transfer mismatch'
    $raw = Invoke-Check raw @('stage','--target','raw','--lock','asset.lock.json','--out','raw','--offline')
    $source = Invoke-Check source @('stage','--target','source','--lock','asset.lock.json','--out','source','--offline')
    foreach ($map in $pin.maps) {
        Confirm-Bytes (Join-Path $raw.output_dir $map.path) $map
        $staged = Join-Path "$($source.output_dir)\files" $map.relative_path
        Confirm-Bytes $staged $map
        $published = @($info.downloads | Where-Object file_id -CEQ $map.file_id)
        Require ($published.Count -eq 1 -and $published[0].size -eq $map.bytes) "Inventory mismatch $staged"
        if ($published[0].md5) {
            Require ((Get-FileHash -LiteralPath $staged -Algorithm MD5).Hash -eq $published[0].md5) "Provider checksum mismatch $staged"
        }
    }
    $original = Join-Path "$($source.output_dir)\files" $name
    if ($name.EndsWith('.gltf')) {Confirm-Model $original}
    if ($name.EndsWith('.mtlx')) {Confirm-MaterialX $original}
    if ($name.EndsWith('.zip')) {
        $unpacked = Invoke-Check unpack @('stage','--target','source','--lock','asset.lock.json','--out','unpacked','--offline','--unpack')
        Confirm-Archive $original $unpacked.output_dir
    }
    $fresh = Join-Path $PWD.Path 'restored workspace'
    $restored = Invoke-Check restore @('restore','--lock','asset.lock.json','--from','raw','--offline') $fresh
    Require ($restored.snapshot -eq $pin.snapshot -and $restored.downloaded_bytes -eq 0) 'Offline restore mismatch'
    $check = Invoke-Check restored @('verify','--lock','asset.lock.json','--offline') $fresh
    Require ($check.snapshot -eq $pin.snapshot) 'Restored verification mismatch'
    foreach ($map in $check.maps) {Confirm-Bytes $map.path $map}
    $local = Invoke-Check local @('search','*','--kind',$kind,'--source','local','--offline') $fresh
    Require (@($local.items.asset_key) -ccontains $key) "Missing offline search result $key"
    Write-Note "| $provider | $kind | $name | $($actual.Count) | $($result.downloaded_bytes) | PASS |"
}

Write-Note '# Public asset coverage'
Write-Note ""
Write-Note "Run $([DateTime]::UtcNow.ToString('o')) with $(& $Pbr --version) and SHA-256 $((Get-FileHash $Pbr).Hash)."
Write-Note "Evidence is in $run. Commands and exit codes are recorded in commands.jsonl."
Write-Note ""
Write-Note '| Provider | Kind | File | Count | Bytes | Result |'
Write-Note '| --- | --- | --- | ---: | ---: | --- |'
$failed = 0
$count = 0
foreach ($case in $cases) {
    $label = "$($case.source)-$($case.kind)"
    if ($Only -and $Only -notcontains $label) {continue}
    $count++
    $folder = Join-Path $run $label
    [void][IO.Directory]::CreateDirectory($folder)
    Push-Location $folder
    try { Test-Asset $case }
    catch {
        $failed++
        Write-Note "| $($case.source) | $($case.kind) | $($case.name) | - | - | FAIL |"
        Set-Content -LiteralPath failure.txt -Value "$($_.Exception.Message)`n$($_.ScriptStackTrace)"
        Write-Warning $_.Exception.Message
    } finally { Pop-Location }
}
Require ($count -gt 0) 'No matching cases'
Write-Note ""
Write-Note "$($count-$failed) of $count cases passed."
if ($failed) {exit 1}
