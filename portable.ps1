#Requires -Version 7.0
param([string]$Output = (Join-Path $PSScriptRoot 'target\portable'))
$ErrorActionPreference = 'Stop'
$Output = [IO.Path]::GetFullPath($Output)
$target = 'x86_64-pc-windows-msvc'
$oldTarget = $env:CARGO_TARGET_DIR
$oldFlags = $env:RUSTFLAGS
Push-Location $PSScriptRoot
try {
    $env:CARGO_TARGET_DIR = $Output
    $env:RUSTFLAGS = "-C target-feature=+crt-static -C strip=symbols --remap-path-prefix=$HOME=/home/build --remap-path-prefix=$PWD=/source"
    cargo build --release --locked --target $target -j 8
    if ($LASTEXITCODE) {throw 'Build failed'}
    $meta = cargo metadata --format-version 1 --locked --filter-platform $target | ConvertFrom-Json -Depth 100
    if ($LASTEXITCODE) {throw 'Metadata failed'}
    $exe = Join-Path $Output "$target\release\pbr.exe"
    $version = ($meta.packages | Where-Object id -eq $meta.resolve.root).version
    if ((& $exe --version) -ne "pbr $version") {throw 'Unexpected version'}
    $name = "lab3d-pbr-$version-windows-x64"
    $stage = Join-Path $Output ([guid]::NewGuid().ToString('N'))
    $bin = New-Item -ItemType Directory -Path "$stage\Tools\bin"
    Copy-Item -LiteralPath $exe -Destination $bin.FullName
    Copy-Item -LiteralPath pbr.example.toml -Destination "$stage\Tools\pbr.toml"
    Copy-Item -LiteralPath LICENSE,PORTABLE.md -Destination $stage
    $notices = foreach ($package in $meta.packages | Sort-Object name,version) {
        if ($package.id -eq $meta.resolve.root) {continue}
        $dir = Split-Path $package.manifest_path
        $files = @(Get-ChildItem -LiteralPath $dir -File | Where-Object Name -Match '^(license|licence|copying|notice)' | Sort-Object Name)
        if (!$files) {throw "Missing notices for $($package.name)"}
        "===== $($package.name) $($package.version) ($($package.license)) ====="
        foreach ($file in $files) {
            $file.Name
            Get-Content -LiteralPath $file.FullName -Raw
        }
    }
    Set-Content -LiteralPath "$stage\THIRD-PARTY-NOTICES.txt" -Value $notices -Encoding utf8NoBOM
    $zip = Join-Path $Output "$name.zip"
    Compress-Archive -Path "$stage\*" -DestinationPath $zip -CompressionLevel Optimal -Force
    $checksums = foreach ($path in $zip,$exe) {
        "$((Get-FileHash $path).Hash.ToLowerInvariant())  $(Split-Path $path -Leaf)"
    }
    Set-Content -LiteralPath "$Output\SHA256SUMS.txt" -Value $checksums -Encoding ascii
    $checksums
} finally {
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:RUSTFLAGS = $oldFlags
    Pop-Location
}
