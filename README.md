# Lab3D PBR

Search Poly Haven and ambientCG, compare contact sheets, download original assets or selected PBR maps and pin exact file hashes for offline reuse. Lab3D PBR 1.1 prepares independent working copies for Blender, TextureCraft and MaterialCraft. It also handles model dependencies, optional ZIP extraction and JSON batch requests.

## Windows download

Download the Windows x64 ZIP from [Releases](https://github.com/Newrite/lab3d-pbr/releases/latest), extract it to a writable folder and run `.\Tools\bin\pbr.exe --help` in PowerShell. This is a CLI. The portable build links the C runtime statically. See [portable usage](PORTABLE.md). To package it yourself run `pwsh -NoProfile -File .\portable.ps1`.

## Standalone quick start

Use Windows x64, PowerShell 7, stable Rust with the MSVC toolchain, Visual Studio C++ Build Tools and a Windows SDK. Run these commands in the cloned repository. The CLI itself needs no Python, Blender or Craft installation.

```powershell
cargo test --locked
cargo build --release --locked
$Pbr = (Resolve-Path .\target\release\pbr.exe).Path
$env:LAB3D_ROOT = Join-Path $HOME 'Lab3D'
& $Pbr doctor --json
& $Pbr search 'black leather' --limit 8 --sheet leather.png
& $Pbr plan ambientcg:Leather031 --maps "base_color,normal,roughness" --out leather.plan.json
& $Pbr fetch --plan leather.plan.json --max-mib 64 --lock leather.lock.json
& $Pbr verify --lock leather.lock.json --offline
& $Pbr stage --lock leather.lock.json --target blender --out Leather --offline
```

Set `LAB3D_ROOT` again in a new shell or pass `--root`. Use `fetch` without `--lock` or `--save` for temporary trials. Keep the lock in your project and archive a raw stage to preserve the original bytes. The sample ID is a fixed example. Choose a key from the sheet JSON for your own material.

## Browse the full catalogs

The default search covers materials. Use the quoted wildcard to browse without keywords. Pass a kind to narrow the results or use `--kind all` for a mixed page. `--source local --offline` searches saved sets and trials. Add `--saved-only` for the permanent library.

| Provider | Search kinds |
|---|---|
| [Poly Haven](https://polyhaven.com/llms.txt) | `material`, `hdri`, `model` |
| [ambientCG](https://docs.ambientcg.com/api/v3/assets/) | `material`, `hdri`, `model` (also `3d-model`), `decal`, `atlas`, `brush`, `plain-image`, `substance`, `terrain`, `hdri-element` |

```powershell
& $Pbr search '*' --kind all --limit 12 --sheet browse.png
& $Pbr search 'ornament' --kind all --source ambientcg --json
& $Pbr search '*' --kind brush --source ambientcg --limit 8
& $Pbr search 'chair' --kind model --source polyhaven --sheet chairs.png
& $Pbr search '*' --kind all --source local --offline --json
```

Use the `asset_key` from a result or its sheet JSON. `info` shows all public downloads for that asset. In JSON, `data.downloads` lists the original filename, file ID, resolution, format, size, relative path and companion IDs. `data.variants` describes the options for extracting individual maps when available.

## Select original files

`plan` and `fetch` infer the asset kind. Materials default to PBR map selection. Poly Haven HDRIs default to an environment image. Other kinds default to a provider file or package. Select a specific file with `--file` and its ID or exact filename. Use the ID for ambiguous names. Repeat `--file` to combine selections. Use `--all-files` to include every public download of a single asset, including all resolutions. Review `bytes_to_download` before fetching large collections.

```powershell
& $Pbr info ambientcg:GraffitiSet001 --json
& $Pbr plan ambientcg:GraffitiSet001 --file GraffitiSet001_1K-JPG.zip --out graffiti.plan.json
& $Pbr fetch --plan graffiti.plan.json --max-mib 16 --lock graffiti.lock.json
& $Pbr stage --lock graffiti.lock.json --target source --out Graffiti --unpack --offline
& $Pbr plan ambientcg:ChristmasTreeOrnamentSubstance008 --format sbsar
& $Pbr plan ambientcg:Terrain005 --resolution 2k --format exr
& $Pbr plan polyhaven:CheeseBox_01 --all-files --json
```

`--target source` restores the original names under `files/`. With `--unpack`, each ZIP remains there and its extracted files go under `unpacked/<role>/`. Read `stage.json` for the paths and hashes of the extracted members. Extraction checks CRC, names, collisions, file types and size limits. Use `--target raw` for a portable backup with the manifest and lock. The CLI treats native formats as data and leaves execution to the calling application.

## Models and dependencies

The model plan includes the companion files listed by the provider. Some Poly Haven MaterialX documents reference EXR roughness while their API lists JPEG. When a matching EXR is available, the inventory adds it to `dependencies` and identifies it in `supplemental_dependencies`. Both originals are preserved. The example restores a glTF document, its binary buffer and textures in their original relative locations. Choose a single model variant for a ready-to-open directory. A multi-variant selection may place duplicate paths under `alternatives/`. Use `--no-dependencies` when you only need the selected file. This can leave external references unresolved.

```powershell
& $Pbr info polyhaven:CheeseBox_01
& $Pbr plan polyhaven:CheeseBox_01 --resolution 1k --format gltf --out model.plan.json
& $Pbr fetch --plan model.plan.json --max-mib 16 --lock model.lock.json
& $Pbr verify --lock model.lock.json --offline
& $Pbr stage --lock model.lock.json --target source --out Model --offline
& $Pbr stage --lock model.lock.json --target raw --out Backup --offline
& $Pbr restore --lock model.lock.json --from Backup --root 'New workspace' --offline
```

For native files, `--target blender` also preserves the source tree. Use the Craft targets for normalized PBR maps. For a batch request, use `"file": ["CheeseBox_01_1k.gltf"]` or `"all_files": true` on the individual item. A shared `--max-mib` limits the total file transfers.

## Lab3D installation

The remaining examples and integration scripts assume the original workspace layout. For the optional installer, clone into `<root>\Tools\lab3d-pbr` and run `.\build.ps1 -Install` there. It writes the binary to the sibling `bin` folder. Adjust the example drive and paths to your installation.

Use the installed Windows x64 CLI from any directory. The default library is `F:\Lab3D\Textures\PBR` and the disposable cache is `F:\Lab3D\Textures\.pbr-cache`. Local agents can also read _AGENT-USAGE.md_ in the original workspace.

## PowerShell 7

Run this setup inside the job. The helper accepts partial searches and reports provider errors. It stops on failed operations.

```powershell
$Pbr = 'F:\Lab3D\Tools\bin\pbr.exe'
$Run = (New-Item -ItemType Directory -Path "PBR-$([guid]::NewGuid().ToString('N'))").FullName
function Invoke-Pbr {
    $reply = & $Pbr @args --json | ConvertFrom-Json
    if ($LASTEXITCODE -gt 1 -or $reply.status -eq 'error') {
        throw ($reply.errors | ConvertTo-Json -Depth 8)
    }
    foreach ($issue in $reply.errors) { Write-Warning $issue.reason }
    foreach ($warning in $reply.warnings) { Write-Warning $warning }
    $reply.data
}
Invoke-Pbr doctor
Invoke-Pbr search leather --source local --saved-only --offline
Invoke-Pbr search 'black leather' --sheet "$Run\leather.png" --limit 16
Invoke-Pbr search basalt --sheet "$Run\stone.png" --limit 12
```

Use the numbered entries in the adjacent JSON to select an asset key. For an empty result try a single search term. The examples below use fixed IDs.

## Armor trial

Compare leather and matte fabric under the same light. For gloves, keep the painted color and request only normal and roughness. The ambientCG estimate includes the full ZIP.

```powershell
Invoke-Pbr info ambientcg:Leather031
Invoke-Pbr plan ambientcg:Leather031 --resolution 1k --format png --normal gl --maps "normal,roughness" --out "$Run\gloves.plan.json"
$trial = Invoke-Pbr fetch --plan "$Run\gloves.plan.json" --max-mib 64
Invoke-Pbr stage --snapshot $trial.snapshot --target blender --out "$Run\Trial" --offline
```

After selection, pin the exact trial and stage the editable copy.

```powershell
Invoke-Pbr save --snapshot $trial.snapshot --lock "$Run\gloves.lock.json" --offline
Invoke-Pbr verify --lock "$Run\gloves.lock.json" --offline
Invoke-Pbr stage --lock "$Run\gloves.lock.json" --target texturecraft --out "$Run\TC" --offline
```

## Environment and repeat use

Use the chosen stone or wood key. Poly Haven supplies individual files. Review the estimate before committing.

```powershell
Invoke-Pbr info polyhaven:brown_planks_03
Invoke-Pbr fetch polyhaven:brown_planks_03 --resolution 1k --normal gl --dry-run
Invoke-Pbr fetch polyhaven:brown_planks_03 --resolution 1k --normal gl --max-mib 64 --lock "$Run\wood.lock.json"
Invoke-Pbr stage --lock "$Run\wood.lock.json" --target blender --out "$Run\Blender" --offline
Invoke-Pbr stage --lock "$Run\wood.lock.json" --target raw --out "$Run\Portable" --offline
```

Use the reported repeat dimensions in meters to set UV scale when known. Keep AO separate from base color. Use sRGB for declared color and Non-Color for masks and tangent normals. For MaterialCraft select `--target materialcraft` and use the resource table. For TextureCraft check the imported channels and normal convention. Read `stage.json` for actual bindings and conversions. Use `--convert-normal gl` or `--convert-normal dx` for lossless PNG conversion when needed.

From another directory set `$Run` to the original absolute job path. To restore into a clean root, point `--from` at the transferred raw directory.

```powershell
& 'F:\Lab3D\Tools\bin\pbr.exe' verify --lock "$Run\wood.lock.json" --offline --json
& 'F:\Lab3D\Tools\bin\pbr.exe' restore --lock "$Run\wood.lock.json" --from "$Run\Portable" --offline --json
```

## Configuration and build

Use `config show`, `config check`, `cache stats` and `cache prune --dry-run` before applying cleanup with `cache prune --apply`. See the [example TOML](pbr.example.toml) for `Tools\pbr.toml`. Use `--root`, `--cache-dir` and `--library-dir` for isolated tests. Explicit relative input and output paths resolve from the calling directory.

Run `pwsh -NoProfile -File F:\Lab3D\Tools\lab3d-pbr\build.ps1` to check and rebuild. Add `-Offline` for cached dependencies and `-Install` to install the verified release. Logs and the build record go to `Build\pbr`. The source ID hashes sorted lines of uppercase file SHA-256, two spaces, relative path with forward slashes and LF, encoded as UTF-8. The local installation writes _Tools/bin/pbr-build.json_.

## Automation and limits

The [response](schemas/response.v1.json), [plan](schemas/plan.v1.json), [manifest](schemas/material.v1.json) and [lock](schemas/lock.v1.json) use schema version 1. Outputs are single UTF-8 JSON objects. Exit 0 means success, 1 means partial results, 2 invalid arguments or schema, 3 missing variant or offline data, 4 network or protocol failure, 5 storage, conflict or budget failure, and 6 integrity failure. Inspect `errors`, `warnings` and `data.storage`. Never reconstruct a version from a title. Use a fresh path for a different lock, sheet, plan or stage.

```powershell
& $Pbr catalog update --json
& $Pbr catalog rebuild --offline --json
& $Pbr search studio --kind hdri --limit 4 --json
& $Pbr fetch polyhaven:studio_small_03 --kind hdri --format hdr --max-mib 8 --json
& $Pbr batch --input F:\Lab3D\Tools\lab3d-pbr\requests.json --max-mib 64 --json
```

Batch requests use unique string IDs, arrays of roles and one shared file budget. The [example](requests.json) pins wood in the caller's directory. HDRI supports Poly Haven HDR and EXR, raw transfer and Blender world environment bindings. The equirectangular projection is inferred. Check EXR color management before use. Material normal conversion requires RGB or RGBA PNG at 8 or 16 bits. Use `--convert-normal gl` explicitly for DX maps in Blender. For ambiguous ZIP normals use `--choose normal=Leather031_1K-PNG_NormalGL.png`. For physical coverage, Poly Haven reports millimeters. The ambientCG centimeter interpretation is inferred. Confirm physical scale against the reference.

The file budget excludes metadata and search previews. Interrupted downloads restart within the remaining budget. A ZIP variant without a provider checksum can only be distinguished before download by its declared metadata. Locks verify the actual SHA-256 of every selected file. Preserve a raw stage for long-term retrieval. Image decoding allows up to 16,384 pixels per edge and 64 Mi pixels overall. ZIP extraction allows up to 256 entries per archive and 3 GiB expanded. Individual decoded images and extracted members are limited to 512 MiB. Large originals can be stored intact with `--file`, subject to the transfer budget and available space. Search returns up to 100 entries per page. Use `--offset` for another page. The default configuration is _Tools/pbr.toml_.

See [API samples](fixtures/README.md), [live example](live.ps1), [automated acceptance](acceptance.ps1), [catalog coverage](coverage.ps1) and [extension checks](extensions.ps1). Only the integration checks require external programs.

## Component licenses

The local build record lists Cargo's Windows dependency graph, including build tools. Review the `licenses` array for the exact versions. The cached manifests declare MIT for `font8x8`, BSD-3-Clause for `exr` and `lebe`, Unicode-3.0 for ICU data and Zlib for `zlib-rs`. Preserve the applicable license texts and attribution with any redistribution. Provider asset terms are separate from program licenses.
