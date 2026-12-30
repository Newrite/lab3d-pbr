#requires -Version 7.0
<#
.SYNOPSIS
Run live and offline checks in a new disposable Lab3D test directory.
.DESCRIPTION
PowerShell 7, Windows x64, installed pbr.exe. Each run writes an English
report, exact argument arrays, exit codes, and original JSON responses.
The isolated cache is deleted once, after checking ownership and location.
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$lab = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$exe = Join-Path $lab 'Tools/bin/pbr.exe'
$run = Join-Path $lab ('Build/pbr/qa-' + [guid]::NewGuid().ToString('N'))
$cwd = Join-Path $run 'foreign cwd'
$cache = Join-Path $run 'cache'
$library = Join-Path $run 'library'
$report = Join-Path $run 'REPORT.md'
$evidence = Join-Path $run 'commands.jsonl'
$config = Join-Path $run 'policy.toml'
$policy = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'pbr.example.toml')
$policy = $policy.Replace('auto_prune = true', 'auto_prune = false')
$policy = $policy.Replace('max_size_gib = 20', 'max_size_gib = 1')
$policy = $policy.Replace('trim_to_percent = 80', 'trim_to_percent = 50')
$policy = $policy.Replace('candidate_idle_days = 7', 'candidate_idle_days = 1')
$leather = 'ambientcg:Leather031'
$wood = 'polyhaven:brown_planks_03'
$lock = Join-Path $run 'leather.lock.json'
$second = Join-Path $run 'second.lock.json'
$raw = Join-Path $run 'Portable'
$settings = @('--root', $run, '--cache-dir', $cache, '--library-dir', $library, '--config', $config)
$script:step = 0
$script:case = 'Setup'
$script:offline = $false

function Assert-Check([bool]$Condition, [string]$Message) {
    if (!$Condition) { throw $Message }
}

function Get-Sha([string]$Path) {
    (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Write-Note([string]$Text) {
    Add-Content -LiteralPath $report -Value $Text -Encoding utf8
    Write-Host $Text
}

function Save-Response([string[]]$Arguments, [string]$Output, [int]$Exit, [int]$Expected) {
    $script:step++
    $file = 'response-{0:d3}.json' -f $script:step
    [IO.File]::WriteAllText((Join-Path $run $file), $Output)
    $entry = [ordered]@{
        case = $script:case
        command = $exe
        cwd = $cwd
        arguments = $Arguments
        exit = $Exit
        expected = $Expected
        response = $file
    }
    Add-Content -LiteralPath $evidence -Value ($entry | ConvertTo-Json -Compress) -Encoding utf8
    $reply = ConvertFrom-Json -InputObject $Output -Depth 100 -NoEnumerate
    Assert-Check ($reply -is [pscustomobject] -and $reply.schema_version -eq 1) "Invalid envelope in $file"
    $schema = Join-Path $PSScriptRoot 'schemas/response.v1.json'
    Assert-Check (Test-Json -LiteralPath (Join-Path $run $file) -SchemaFile $schema) "Schema mismatch in $file"
    $status = if ($Expected -eq 0) { 'ok' } elseif ($Expected -eq 1) { 'partial' } else { 'error' }
    Assert-Check ($Exit -eq $Expected -and $reply.status -eq $status) "Expected $Expected/$status in $file. Received $Exit and $Output"
    if ($Expected -gt 0) {
        Assert-Check (@($reply.errors).Count -gt 0) "Missing diagnostics in $file"
    }
    return $reply
}

function Invoke-Pbr([string[]]$Arguments, [int]$Expected = 0) {
    $argv = $script:settings + $Arguments + @('--json')
    if ($script:offline) { $argv += '--offline' }
    $output = & $exe @argv
    $code = $LASTEXITCODE
    Assert-Check ($output -is [string]) "Expected exactly one line of JSON for $Arguments"
    Save-Response $argv $output $code $Expected
}

function Start-Pbr([string[]]$Arguments) {
    $argv = $script:settings + $Arguments + @('--json')
    if ($script:offline) { $argv += '--offline' }
    $start = [Diagnostics.ProcessStartInfo]::new($exe)
    $start.WorkingDirectory = $cwd
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.StandardOutputEncoding = [Text.Encoding]::UTF8
    foreach ($arg in $argv) { $start.ArgumentList.Add($arg) }
    $process = [Diagnostics.Process]::Start($start)
    return [pscustomobject]@{
        Process = $process
        Output = $process.StandardOutput.ReadToEndAsync()
        Arguments = $argv
    }
}

function Complete-Pbr($Job, [int]$Expected = 0) {
    try {
        Assert-Check ($Job.Process.WaitForExit(120000)) "Process timeout for $($Job.Arguments)"
        Save-Response $Job.Arguments $Job.Output.GetAwaiter().GetResult() $Job.Process.ExitCode $Expected
    } finally {
        $Job.Process.Dispose()
    }
}

function Check-Maps([string]$ManifestPath, [string[]]$Roles) {
    $manifest = Get-Content -Raw -LiteralPath $ManifestPath | ConvertFrom-Json -Depth 100
    $base = Split-Path -Parent $ManifestPath
    $actual = @($manifest.maps.role | Sort-Object)
    Assert-Check (($actual -join ',') -eq (($Roles | Sort-Object) -join ',')) "Wrong roles in $ManifestPath"
    foreach ($map in $manifest.maps) {
        $path = Join-Path $base $map.path
        Assert-Check ((Get-Sha $path) -eq $map.sha256) "SHA-256 mismatch for $path"
        Assert-Check ((Get-Item -LiteralPath $path).Length -eq $map.bytes) "Size mismatch for $path"
        Assert-Check ($map.width -eq 1024 -and $map.height -eq 1024) "Wrong dimensions for $path"
        if ($map.role -eq 'normal') { Assert-Check ($map.normal_y -eq 'gl') 'Expected OpenGL normal' }
    }
    return $manifest
}

function Get-Manifests([string]$Root) {
    if (Test-Path -LiteralPath $Root) {
        Get-ChildItem -LiteralPath $Root -File -Recurse -Filter material.json
    }
}

function New-EvictionFixture([string]$Name, [int]$Hours) {
    $dir = Join-Path $cache "metadata/$Name"
    [void][IO.Directory]::CreateDirectory($dir)
    [IO.File]::WriteAllText((Join-Path $dir 'data'), 'metadata fixture')
    [IO.File]::WriteAllText((Join-Path $dir '.active'), '')
    $marker = Join-Path $dir '.pbr-owned'
    [IO.File]::WriteAllText($marker, '{"owner":"lab3d-pbr-v1","kind":"metadata","files":["data"]}')
    [IO.File]::SetLastWriteTimeUtc($marker, [DateTime]::UtcNow.AddHours(-$Hours))
    return $dir
}

function Run-Case([string]$Name, [scriptblock]$Test) {
    $script:case = $Name
    $first = $script:step + 1
    Write-Note ""
    Write-Note "## $Name"
    try {
        & $Test
        Write-Note "PASS. See commands $first through $script:step."
    } catch {
        Write-Note "FAIL. $($_.Exception.Message)"
        Write-Note $_.ScriptStackTrace
        throw
    }
}

function Clear-TestCache {
    $expected = Join-Path $run 'cache'
    Assert-Check ($cache -ceq $expected -and (Split-Path -Leaf $run) -match '^qa-[0-9a-f]{32}$') 'Unexpected cache root'
    $rootInfo = Get-Item -LiteralPath $cache -Force
    $links = @(Get-ChildItem -LiteralPath $cache -Recurse -Force -Attributes ReparsePoint)
    Assert-Check (!$rootInfo.LinkType -and !$links.Count) 'Reparse point inside test cache'
    [IO.Directory]::Delete($cache, $true)
    Assert-Check (!(Test-Path -LiteralPath $cache)) 'Test cache still exists'
}

Assert-Check (Test-Path -LiteralPath $exe -PathType Leaf) "Missing installed binary $exe"
[void][IO.Directory]::CreateDirectory($cwd)
[IO.File]::WriteAllText($config, $policy)
Push-Location -LiteralPath $cwd
try {
    Write-Note '# PBR acceptance'
    Write-Note "PowerShell $($PSVersionTable.PSVersion) on $([DateTime]::UtcNow.ToString('o'))."
    Write-Note "Executable $exe with SHA-256 $(Get-Sha $exe)."
    Write-Note "Run directory $run. Commands and responses are recorded in commands.jsonl."
    Write-Note 'Repeat with pwsh -NoProfile -File F:\Lab3D\Tools\lab3d-pbr\acceptance.ps1'
    $script:offline = $true
    Run-Case '14. PowerShell and exit codes' {
        $doctor = (Invoke-Pbr @('doctor')).data
        Assert-Check ($doctor.library -eq $library -and $doctor.cache.directory -eq $cache) 'Unexpected storage paths'
        $release = Join-Path $lab 'Build/pbr/release/pbr.exe'
        Assert-Check ((Get-Sha $release) -eq (Get-Sha $exe)) 'Installed binary differs from release'
        if (Test-Path -LiteralPath (Join-Path $lab 'Tools/bin/pbr-build.json')) {
            $record = Get-Content -LiteralPath (Join-Path $lab 'Tools/bin/pbr-build.json') -Raw | ConvertFrom-Json
            Assert-Check (($record | ConvertTo-Json -Depth 15) -match (Get-Sha $exe)) 'Installed binary differs from build record'
        }
        $empty = (Invoke-Pbr @('search', 'missing', '--source', 'local')).data
        Assert-Check ($empty.items -is [array] -and !$empty.items.Count) 'Expected an empty array'
        $bad = Invoke-Pbr @('search', 'test', '--limit', 'bad') 2
        Assert-Check ($bad.errors[0].code -eq 'BAD_ARGUMENT') 'Unexpected argument error'
        $miss = Invoke-Pbr @('fetch', $leather) 3
        Assert-Check ($miss.errors[0].code -eq 'OFFLINE_MISS') 'Expected OFFLINE_MISS in empty root'
        # A malformed response in an isolated cache exercises partial success without a network outage.
        $url = 'https://api.polyhaven.com/search?q=leather&t=textures&limit=16'
        $keyBytes = [Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($url))
        $fixture = Join-Path $cache ('metadata/' + [Convert]::ToHexString($keyBytes).ToLowerInvariant())
        [void][IO.Directory]::CreateDirectory($fixture)
        $entry = @{
            policy = @{
                received = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
                ttl = 3600
                etag = $null
                modified = $null
                no_store = $false
                must_validate = $false
            }
            payload = @{ results = 'invalid' }
        }
        [IO.File]::WriteAllText((Join-Path $fixture 'data'), ($entry | ConvertTo-Json -Depth 5))
        $partial = Invoke-Pbr @('search', 'leather', '--source', 'local,polyhaven') 1
        Assert-Check ($partial.errors[0].code -eq 'PROTOCOL') 'Missing provider error'
        Write-Note 'Partial response used a malformed Poly Haven fixture in the isolated metadata cache.'
        Write-Note 'Each response passed ConvertFrom-Json and the response.v1.json schema.'
    }

    $script:offline = $false
    Run-Case '04. Live downloads and repeat fetches' {
        $leatherArgs = @('fetch', $leather, '--resolution', '1k', '--format', 'png', '--maps', 'base_color,normal,roughness', '--max-mib', '64')
        $woodArgs = @('fetch', $wood, '--resolution', '1k', '--maps', 'normal,roughness', '--max-mib', '64')
        $plan = (Invoke-Pbr ($leatherArgs + '--dry-run')).data
        Assert-Check ($plan.bytes_to_download -gt 0) 'Missing ZIP transfer estimate'
        $budget = Invoke-Pbr @('fetch', $leather, '--format', 'png', '--max-mib', '0') 5
        Assert-Check ($budget.errors[0].code -eq 'BUDGET') 'Missing zero-budget protection'
        $script:skin = (Invoke-Pbr $leatherArgs).data
        $script:planks = (Invoke-Pbr $woodArgs).data
        foreach ($sample in @($skin, $planks)) {
            Assert-Check ($sample.storage -eq 'cache' -and $sample.ephemeral) 'Expected a disposable trial'
            Assert-Check ($sample.downloaded_bytes -gt 0) 'Missing network transfer'
        }
        Assert-Check ($skin.downloaded_bytes -eq $plan.bytes_to_download) 'Expected one ZIP transfer'
        $null = Check-Maps $skin.manifest_path @('base_color', 'normal', 'roughness')
        $null = Check-Maps $planks.manifest_path @('normal', 'roughness')
        foreach ($sample in @($skin, $planks)) {
            $argsForSample = if ($sample.asset_key -eq $leather) { $leatherArgs } else { $woodArgs }
            $again = (Invoke-Pbr $argsForSample).data
            Assert-Check ($again.snapshot -eq $sample.snapshot -and $again.cache_hit -and $again.downloaded_bytes -eq 0) 'Repeat transfer or changed snapshot'
            Write-Note "$($sample.asset_key) transferred $($sample.downloaded_bytes) bytes, then $($again.downloaded_bytes) bytes."
        }
    }

    $script:offline = $true
    Run-Case '15. Selective promotion and duplicate locks' {
        Assert-Check (@(Get-Manifests $library).Count -eq 0) 'Trials entered the library'
        $first = (Invoke-Pbr @('save', '--snapshot', $skin.snapshot, '--lock', $lock)).data
        $next = (Invoke-Pbr @('save', '--snapshot', $skin.snapshot, '--lock', $second)).data
        Assert-Check ($first.storage -eq 'library' -and $first.manifest_path -eq $next.manifest_path) 'Duplicate permanent data'
        Assert-Check (@(Get-Manifests $library).Count -eq 1) 'Expected one permanent manifest'
        Assert-Check ((Get-Sha $lock) -eq (Get-Sha $second)) 'Different lock contents'
        $script:originalHash = Get-Sha $lock
        Write-Note "Snapshot $($skin.snapshot). Lock SHA-256 $originalHash."
        $null = Invoke-Pbr @('verify', '--lock', $second)
        $partial = Invoke-Pbr @('search', 'leather', '--source', 'local,polyhaven') 1
        Assert-Check ($partial.data.items.Count -eq 1 -and $partial.data.items[0].asset_key -eq $leather) 'Partial search lost the local result'
        Write-Note 'Partial search preserved the saved leather result alongside the simulated provider failure.'
        # Exercise the same copy path used across volumes, then modify only the disposable source.
        $trialMap = $skin.maps[0].path
        $persistentMap = $first.maps[0].path
        Assert-Check ($trialMap -ne $persistentMap) 'Trial and permanent paths coincide'
        [IO.File]::AppendAllText($trialMap, 'independent copy test')
        Assert-Check ((Get-Sha $persistentMap) -eq $first.maps[0].sha256) 'Trial and library files share storage'
        $null = Invoke-Pbr @('verify', '--lock', $lock)
        Write-Note 'Copy isolation used separate test roots on one volume. Editing the trial left the saved bytes intact.'
        $null = Invoke-Pbr @('stage', '--lock', $lock, '--target', 'raw', '--out', $raw)
        $null = Check-Maps (Join-Path $raw 'material.json') @('base_color', 'normal', 'roughness')
    }

    Run-Case '16. Cache policy and protected files' {
        $effective = (Invoke-Pbr @('config', 'check')).data.cache
        Assert-Check (!$effective.auto_prune -and $effective.max_size_gib -eq 1) 'Unexpected policy'
        $marker = Join-Path (Split-Path -Parent $planks.manifest_path) '.pbr-owned'
        [IO.File]::SetLastWriteTimeUtc($marker, [DateTime]::UtcNow.AddDays(-3))
        $stats = (Invoke-Pbr @('cache', 'stats')).data
        $preview = (Invoke-Pbr @('cache', 'prune', '--dry-run')).data
        Assert-Check ($stats.used_bytes -gt 0 -and $preview.planned_bytes -gt 0 -and !$preview.applied) 'TTL plan is empty'
        Assert-Check (Test-Path -LiteralPath $planks.manifest_path) 'Dry run removed a trial'
        $null = Invoke-Pbr @('catalog', 'rebuild')
        Assert-Check (Test-Path -LiteralPath $planks.manifest_path) 'Disabled auto-prune removed a trial'
        $pressure = Join-Path $run 'pressure.toml'
        [IO.File]::WriteAllText($pressure, $policy.Replace('min_free_gib = 10', 'min_free_gib = 1000000'))
        $limit = Invoke-Pbr @('catalog', 'rebuild', '--config', $pressure) 5
        Assert-Check ($limit.errors[0].code -eq 'INSUFFICIENT_SPACE') 'Free-space reserve ignored'
        $foreign = Join-Path $cache 'other.txt'
        [IO.File]::WriteAllText($foreign, 'unmanaged')
        $active = Join-Path (Split-Path -Parent $marker) '.active'
        $guard = [IO.File]::Open($active, 'Open', 'ReadWrite', 'ReadWrite')
        try {
            $guard.Lock(0, 1)
            # Simulate another writer reserving the entire cache without allocating a large file.
            $reservation = Join-Path (Split-Path -Parent $marker) '.reserve'
            [IO.File]::WriteAllText($reservation, [string](1GB))
            $full = (Invoke-Pbr @('cache', 'stats')).data
            Assert-Check ($full.reserved_bytes -gt 0) 'Active reservation missing'
            $older = New-EvictionFixture 'older' 12
            $newer = New-EvictionFixture 'newer' 2
            $lru = (Invoke-Pbr @('cache', 'prune', '--dry-run')).data.paths
            Assert-Check ([array]::IndexOf($lru, $older) -ge 0 -and [array]::IndexOf($lru, $older) -lt [array]::IndexOf($lru, $newer)) 'Expected older metadata first under pressure'
            $limited = Invoke-Pbr @('catalog', 'rebuild') 5
            Assert-Check ($limited.errors[0].code -eq 'CACHE_LIMIT') 'Cache limit ignored'
            $null = Invoke-Pbr @('cache', 'prune', '--all', '--apply')
            Assert-Check (Test-Path -LiteralPath $planks.manifest_path) 'Active trial removed'
        } finally {
            $guard.Dispose()
        }
        $null = Invoke-Pbr @('cache', 'prune', '--all', '--apply')
        Assert-Check (!(Test-Path -LiteralPath $planks.manifest_path)) 'Expired trial survived all-prune'
        Assert-Check ([IO.File]::ReadAllText($foreign) -eq 'unmanaged') 'Unmanaged file changed'
        $null = Invoke-Pbr @('verify', '--lock', $lock)
        Write-Note "Planned TTL eviction $($preview.planned_bytes) bytes. Protected active, unmanaged and permanent data."
        Write-Note "Simulated $($full.reserved_bytes) reserved bytes and a 1000000 GiB free-space threshold."
        Write-Note 'The eviction plan placed 12-hour metadata ahead of 2-hour metadata under pressure.'
    }

    Run-Case '05. Offline recovery after removing the entire cache' {
        Clear-TestCache
        $rebuilt = (Invoke-Pbr @('catalog', 'rebuild')).data
        Assert-Check ($rebuilt.snapshots -eq 1) 'Unexpected number of local snapshots'
        $items = (Invoke-Pbr @('search', 'leather', '--source', 'local')).data.items
        Assert-Check ($items.Count -eq 1 -and $items[0].saved -and !$items[0].cached) 'Saved material missing'
        $missing = Invoke-Pbr @('save', '--snapshot', $planks.snapshot) 3
        Assert-Check ($missing.errors[0].code -eq 'SNAPSHOT_MISSING') 'Trial unexpectedly available'
        $null = Invoke-Pbr @('verify', '--lock', $lock)
        $null = Invoke-Pbr @('restore', '--lock', $lock)
        $null = Invoke-Pbr @('stage', '--lock', $lock, '--target', 'raw', '--out', $raw)
        $null = Check-Maps (Join-Path $raw 'material.json') @('base_color', 'normal', 'roughness')
        Assert-Check ((Get-Sha $lock) -eq $originalHash) 'Lock changed after offline operations'
    }

    Run-Case '06. Portable lock and raw copy' {
        $moved = Join-Path $run 'Копия карт'
        $newRoot = Join-Path $run 'Новый корень'
        Copy-Item -LiteralPath $raw -Destination $moved -Recurse
        $oldSettings = $script:settings
        $script:settings = @('--root', $newRoot)
        try {
            $miss = Invoke-Pbr @('restore', '--lock', $lock) 3
            Assert-Check ($miss.errors[0].code -eq 'OFFLINE_MISS') 'Missing OFFLINE_MISS in new root'
            $restored = (Invoke-Pbr @('restore', '--lock', $lock, '--from', $moved)).data
            $null = Invoke-Pbr @('verify', '--lock', $lock)
            $manifest = Check-Maps $restored.manifest_path @('base_color', 'normal', 'roughness')
            Assert-Check ($manifest.snapshot -eq $skin.snapshot) 'Unexpected restored version'
            Assert-Check ((Get-Sha $lock) -eq $originalHash) 'Portable lock changed'
            Assert-Check (@(Get-ChildItem -LiteralPath $cwd -Force).Count -eq 0) 'Unexpected working directory files'
            Write-Note "Restored $($manifest.snapshot) into $newRoot."
        } finally {
            $script:settings = $oldSettings
        }
    }

    $script:offline = $false
    Run-Case '08. Concurrent live clients' {
        $left = Join-Path $run 'left.lock.json'
        $right = Join-Path $run 'right.lock.json'
        $argsForWood = @('fetch', $wood, '--maps', 'normal,roughness', '--max-mib', '64', '--lock')
        $a = Start-Pbr ($argsForWood + $left)
        $b = Start-Pbr ($argsForWood + $right)
        $one = (Complete-Pbr $a).data
        $two = (Complete-Pbr $b).data
        Assert-Check ($one.snapshot -eq $two.snapshot) 'Different snapshots'
        Assert-Check (($one.downloaded_bytes + $two.downloaded_bytes) -eq $planks.downloaded_bytes) 'Expected a single transfer'
        Assert-Check (($one.downloaded_bytes -eq 0) -xor ($two.downloaded_bytes -eq 0)) 'Expected one cache hit'
        Assert-Check (@(Get-Manifests $library).Count -eq 2) 'Expected leather and one wood snapshot'
        $null = Invoke-Pbr @('verify', '--lock', $left, '--offline')
        $null = Invoke-Pbr @('verify', '--lock', $right, '--offline')
        Write-Note "Two processes transferred $($one.downloaded_bytes) and $($two.downloaded_bytes) bytes."
    }

    Run-Case '08. Interrupted writer and recovery' {
        $isolated = Join-Path $run 'interrupted'
        $partial = Join-Path $isolated 'Textures/.pbr-cache/partial'
        $pinPath = Join-Path $isolated 'interrupted.lock.json'
        $oldSettings = $script:settings
        $script:settings = @('--root', $isolated)
        try {
            $request = @('fetch', $leather, '--format', 'png', '--maps', 'base_color,normal,roughness', '--lock', $pinPath, '--max-mib', '64')
            $worker = Start-Pbr $request
            $watch = [Diagnostics.Stopwatch]::StartNew()
            $killed = $false
            try {
                while (!$worker.Process.HasExited -and $watch.Elapsed.TotalSeconds -lt 90) {
                    if ([IO.Directory]::Exists($partial) -and @([IO.Directory]::EnumerateFiles($partial, '.reserve', 'AllDirectories')).Count -gt 0) {
                        $worker.Process.Kill()
                        $worker.Process.WaitForExit()
                        $killed = $true
                        break
                    }
                    Start-Sleep -Milliseconds 5
                }
                $script:step++
                $entry = [ordered]@{
                    case = $script:case
                    command = $exe
                    cwd = $cwd
                    arguments = $worker.Arguments
                    exit = $worker.Process.ExitCode
                    interrupted = $killed
                }
                Add-Content -LiteralPath $evidence -Value ($entry | ConvertTo-Json -Compress) -Encoding utf8
            } finally {
                $worker.Process.Dispose()
            }
            Assert-Check $killed 'Writer finished before the interruption point'
            Assert-Check (!(Test-Path -LiteralPath $pinPath)) 'Interrupted writer left a lock'
            Assert-Check (@(Get-Manifests $isolated).Count -eq 0) 'Interrupted writer left a published manifest'
            $resumed = (Invoke-Pbr $request).data
            Assert-Check ($resumed.snapshot -eq $skin.snapshot) 'Recovery produced a different snapshot'
            $null = Invoke-Pbr @('verify', '--lock', $pinPath, '--offline')
            Write-Note 'Stopped the test process after staging began. A new process fetched and verified the expected snapshot.'
        } finally {
            $script:settings = $oldSettings
        }
    }

    Run-Case '17. Lock write failure and recovery' {
        $blocked = Join-Path $run 'existing directory'
        [void][IO.Directory]::CreateDirectory($blocked)
        $failure = Invoke-Pbr @('fetch', $leather, '--format', 'png', '--maps', 'base_color,normal,roughness', '--lock', $blocked) 5
        Assert-Check (Test-Path -LiteralPath $blocked -PathType Container) 'Lock conflict replaced a directory'
        $null = Invoke-Pbr @('verify', '--lock', $lock, '--offline')
        $null = Invoke-Pbr @('verify', '--lock', $second, '--offline')
        Assert-Check ((Get-Sha $lock) -eq $originalHash) 'Earlier lock was overwritten'
        Write-Note "Conflicting lock path returned $($failure.errors[0].code)."
        $script:offline = $true
        $trial = (Invoke-Pbr @('fetch', $wood, '--maps', 'normal', '--max-mib', '0')).data
        Assert-Check ($trial.ephemeral -and $trial.downloaded_bytes -eq 0) 'Expected local subset trial'
        $published = Join-Path $run 'subset.lock.json'
        $failedLock = Join-Path $run 'failed-copy.lock.json'
        $blockedLibrary = Join-Path $run 'blocked library'
        [void][IO.Directory]::CreateDirectory($blockedLibrary)
        [IO.File]::WriteAllText((Join-Path $blockedLibrary 'polyhaven'), 'blocked')
        $null = Invoke-Pbr @('save', '--snapshot', $trial.snapshot, '--lock', $failedLock, '--library-dir', $blockedLibrary) 5
        Assert-Check (!(Test-Path -LiteralPath $failedLock)) 'Failed publication produced a lock'
        Assert-Check (@(Get-Manifests $blockedLibrary).Count -eq 0) 'Failed publication produced a manifest'
        $writer = Start-Pbr @('save', '--snapshot', $trial.snapshot, '--lock', $published)
        # A prune that starts before save acquires its lease may legally evict the trial.
        # Observe the shared lease before starting the second process.
        $active = Join-Path (Split-Path -Parent $trial.manifest_path) '.active'
        $guard = [IO.File]::Open($active, 'Open', 'ReadWrite', 'ReadWrite')
        $held = $false
        try {
            while (!$writer.Process.HasExited) {
                try {
                    $guard.Lock(0, 1)
                    $guard.Unlock(0, 1)
                } catch [IO.IOException] {
                    $held = $true
                    break
                }
                Start-Sleep -Milliseconds 1
            }
        } finally {
            $guard.Dispose()
        }
        Assert-Check $held 'Save completed before its active lease was observed'
        $cleaner = Start-Pbr @('cache', 'prune', '--all', '--apply')
        $null = Complete-Pbr $writer
        $null = Complete-Pbr $cleaner
        $null = Invoke-Pbr @('verify', '--lock', $published)
        Assert-Check ((Get-Sha $lock) -eq $originalHash) 'Concurrent promotion changed the original lock'
        Write-Note "Concurrent save and prune preserved the verified subset $($trial.snapshot)."
    }
} finally {
    Pop-Location
    Write-Host "Report $report"
}
