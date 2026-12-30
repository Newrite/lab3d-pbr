#Requires -Version 7.0
[CmdletBinding()]
param([switch]$Offline, [switch]$Install)

$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
$tools = Split-Path -Parent $PSScriptRoot
$build = Join-Path (Split-Path -Parent $tools) 'Build\pbr'
$bin = Join-Path $tools 'bin'
$oldTarget = $env:CARGO_TARGET_DIR
$oldOffline = $env:CARGO_NET_OFFLINE
$oldColor = $env:CARGO_TERM_COLOR
$oldNative = $PSNativeCommandUseErrorActionPreference
$PSNativeCommandUseErrorActionPreference = $false

function Get-SourceHash([string]$sourceDir) {
    $paths = [Collections.Generic.List[string]]::new()
    $paths.Add('Cargo.toml')
    $paths.Add('pbr.example.toml')
    $paths.Add('Cargo.lock')
    foreach ($subdir in 'src','tests','benches','examples','.cargo') {
        if (Test-Path -LiteralPath $subdir) {
            foreach ($file in Get-ChildItem -LiteralPath $subdir -File -Recurse) {
                $paths.Add([IO.Path]::GetRelativePath($sourceDir, $file.FullName).Replace('\','/'))
            }
        }
    }
    foreach ($name in 'build.rs','rust-toolchain.toml','rust-toolchain') {
        if (Test-Path -LiteralPath $name) { $paths.Add($name) }
    }
    $paths.Sort([StringComparer]::Ordinal)
    $lines = foreach ($path in $paths) {
        "$((Get-FileHash -LiteralPath $path).Hash)  $path"
    }
    $bytes = [Text.Encoding]::UTF8.GetBytes(($lines -join [char]10) + [char]10)
    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
}

function Invoke-CargoCheck([string]$name, [string[]]$arguments) {
    $log = Join-Path $build "$name.log"
    Write-Host "cargo $($arguments -join ' ') -> $log"
    & cargo @arguments *> $log
    if ($LASTEXITCODE -ne 0) {
        Get-Content -LiteralPath $log -Tail 40
        throw "Failed $name"
    }
}

function Write-Record([string]$path, $value) {
    $tempPath = "$path.$([guid]::NewGuid().ToString('N')).tmp"
    [IO.File]::WriteAllText($tempPath, ($value | ConvertTo-Json -Depth 12) + [char]10)
    [IO.File]::Move($tempPath, $path, $true)
}

Push-Location -LiteralPath $PSScriptRoot
try {
    [void][IO.Directory]::CreateDirectory($build)
    $env:CARGO_TARGET_DIR = $build
    $env:CARGO_TERM_COLOR = 'never'
    if ($Offline) { $env:CARGO_NET_OFFLINE = 'true' }
    $rust = & rustc -V
    if ($LASTEXITCODE) { throw 'rustc unavailable' }
    $cargo = & cargo -V
    if ($LASTEXITCODE) { throw 'cargo unavailable' }
    $hostLine = & rustc -vV | Where-Object { $_ -like 'host:*' }
    if ($hostLine -ne "host: $target") { throw "Expected $target, got $hostLine" }
    $sourceHash = Get-SourceHash $PSScriptRoot
    $lockHash = (Get-FileHash -LiteralPath Cargo.lock).Hash

    Invoke-CargoCheck fmt @('fmt','--check')
    Invoke-CargoCheck clippy @('clippy','--locked','--all-targets','--','-D','warnings')
    Invoke-CargoCheck test @('test','--locked')
    Invoke-CargoCheck release @('build','--release','--locked')
    $metadata = & cargo metadata --format-version 1 --locked --filter-platform $target
    if ($LASTEXITCODE) { throw 'Cargo metadata failed' }
    $graph = $metadata | ConvertFrom-Json -Depth 100
    $root = $graph.packages | Where-Object id -eq $graph.resolve.root
    $inventory = @(
        foreach ($package in $graph.packages | Sort-Object name,version) {
            if ($package.id -notin $graph.resolve.nodes.id) { continue }
            if (!$package.license -and !$package.license_file) {
                throw "Missing license for $($package.name)"
            }
            [ordered]@{
                name = $package.name
                version = $package.version
                license = $package.license
                license_file = $package.license_file
                source = $package.source
            }
        }
    )
    if ($sourceHash -ne (Get-SourceHash $PSScriptRoot)) { throw 'Source tree changed during build' }
    $exe = Join-Path $build 'release\pbr.exe'
    $hash = (Get-FileHash -LiteralPath $exe).Hash
    $version = & $exe --version
    if ($LASTEXITCODE -or $version -ne "pbr $($root.version)") { throw 'Executable version mismatch' }
    $record = [ordered]@{
        app = 'pbr'
        version = $root.version
        target = $target
        rust = $rust
        cargo = $cargo
        source_sha256 = $sourceHash
        lock_sha256 = $lockHash
        exe_sha256 = $hash
        bytes = (Get-Item -LiteralPath $exe).Length
        built_utc = [DateTime]::UtcNow.ToString('o')
        licenses = $inventory
    }
    Write-Record (Join-Path $build 'pbr-build.json') $record
    if ($Install) {
        [void][IO.Directory]::CreateDirectory($bin)
        $dest = Join-Path $bin 'pbr.exe'
        $proof = Join-Path $bin 'pbr-build.json'
        $existing = Test-Path -LiteralPath $dest
        if ($existing) {
            $oldHash = (Get-FileHash -LiteralPath $dest).Hash
            if ($oldHash -ne $hash) {
                $prior = Get-Content -LiteralPath $proof -Raw | ConvertFrom-Json
                if ($prior.app -ne 'pbr' -or $prior.exe_sha256 -ne $oldHash) {
                    throw "Unrecognized executable at $dest"
                }
            }
        }
        if (!$existing -or $oldHash -ne $hash) {
            $tempExe = Join-Path $bin "pbr-$([guid]::NewGuid().ToString('N')).tmp"
            [IO.File]::Copy($exe, $tempExe, $false)
            if ((Get-FileHash -LiteralPath $tempExe).Hash -ne $hash) { throw 'Copy mismatch' }
            [IO.File]::Move($tempExe, $dest, $existing)
        }
        if ((Get-FileHash -LiteralPath $dest).Hash -ne $hash) { throw 'Installation mismatch' }
        Write-Record $proof $record
        Write-Host "Installed $dest"
    }
    Write-Host "$version SHA-256 $hash"
} finally {
    Pop-Location
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:CARGO_NET_OFFLINE = $oldOffline
    $env:CARGO_TERM_COLOR = $oldColor
    $PSNativeCommandUseErrorActionPreference = $oldNative
}
