# Lab3D PBR 1.1 for Windows x64

Extract the entire ZIP into a writable folder. Open PowerShell in that folder. This is a command-line tool. Double-clicking the executable will not open a graphical interface.

```powershell
$Pbr = (Resolve-Path .\Tools\bin\pbr.exe).Path
& $Pbr --version
& $Pbr doctor --offline
& $Pbr search 'black leather' --limit 8 --sheet leather.png
& $Pbr plan ambientcg:Leather031 --maps base_color,normal,roughness --out leather.plan.json
& $Pbr fetch --plan leather.plan.json --max-mib 64 --lock leather.lock.json
& $Pbr verify --lock leather.lock.json --offline
& $Pbr stage --lock leather.lock.json --target blender --out Leather --offline
```

Only Windows system components are needed. Internet access is required for live catalog searches and new downloads. The examples use fixed IDs. For your own selection, read the numbered PNG and adjacent JSON. The file budget excludes metadata and thumbnails. Add `--json` to any command for machine-readable output.

## Models, atlases and other files

Browse all types with `search '*' --kind all`. Both providers offer materials, HDRIs and models. ambientCG also offers `decal`, `atlas`, `brush`, `substance`, `terrain`, `plain-image` and `hdri-element`. Search the local collection with `--source local --offline`.

```powershell
& $Pbr search '*' --kind atlas --source ambientcg --sheet atlases.png
& $Pbr info ambientcg:GraffitiSet001 --json
& $Pbr fetch ambientcg:GraffitiSet001 --file GraffitiSet001_1K-JPG.zip --max-mib 16 --lock graffiti.lock.json
& $Pbr stage --lock graffiti.lock.json --target source --out Graffiti --unpack --offline
& $Pbr plan polyhaven:CheeseBox_01 --format gltf --resolution 1k
& $Pbr fetch polyhaven:CheeseBox_01 --format gltf --resolution 1k --max-mib 16 --lock model.lock.json
& $Pbr stage --lock model.lock.json --target source --out Model --offline
```

`info` lists the available file IDs and exact filenames. Repeat `--file` to combine downloads. `--all-files` includes every public variant of that asset. Check the estimated total with `plan` first. Models include their declared companion files by default. `--no-dependencies` requests only the chosen files. `--target source` preserves relative paths under `files/`. The optional `--unpack` places validated ZIP contents in a separate `unpacked/` directory. See `stage.json` for member paths and hashes.

## Storage and configuration

- Keep `Tools\bin\pbr.exe` in place to use the extracted directory as the workspace. If you move the EXE alone, specify a writable folder with `--root` or `LAB3D_ROOT`. Explicit options take precedence over environment variables.
- The library is under `Textures\PBR`. Unpinned trials go to `Textures\.pbr-cache`. Configure cache limits and the free-space reserve in `Tools\pbr.toml`. By default 10 GiB must remain free.
- A lock records the selected files and checksums. Archive a `stage --target raw` copy to preserve the actual bytes. Use fresh output names for different selections.
- Blender and Craft are optional consumers. Staging writes independent files and instructions. It does not launch them.

[Documentation and source](https://github.com/Newrite/lab3d-pbr) · [Poly Haven](https://polyhaven.com) · [ambientCG](https://ambientcg.com)

The MIT license covers the CLI. Dependency notices are in THIRD-PARTY-NOTICES.txt. Downloaded assets and provider previews have separate terms.
