# Lab3D PBR for Windows x64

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

Only Windows system components are needed. Internet access is required for live catalog searches and new downloads. The examples use a fixed ID. For your own selection, read the numbered PNG and adjacent JSON. The file budget excludes metadata and thumbnails. Add `--json` to any command for machine-readable output.

- Keep `Tools\bin\pbr.exe` in place to use the extracted directory as the workspace. If you move the EXE alone, specify a writable folder with `--root` or `LAB3D_ROOT`. Explicit options take precedence over environment variables.
- The library is under `Textures\PBR`. Unpinned trials go to `Textures\.pbr-cache`. Configure cache limits and the free-space reserve in `Tools\pbr.toml`. By default 10 GiB must remain free.
- A lock records the selected maps and checksums. Archive a `stage --target raw` copy to preserve the actual bytes. Use fresh output names for different selections.
- Blender and Craft are optional consumers. Staging writes independent files and instructions. It does not launch them.

[Documentation and source](https://github.com/Newrite/lab3d-pbr) · [Poly Haven](https://polyhaven.com) · [ambientCG](https://ambientcg.com)

The MIT license covers the CLI. Dependency notices are in THIRD-PARTY-NOTICES.txt. Downloaded assets and provider previews have separate terms.
