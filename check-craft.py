"""Verify the staged Leather031 material against the installed desktop tools."""
import argparse
import hashlib
import json
import shutil
import subprocess
import sys
from pathlib import Path
from zipfile import ZipFile

from PIL import Image, ImageChops, ImageStat

TOOLS = Path(__file__).resolve().parents[1]
BIN = TOOLS / "bin"
ROLES = {
    "baseColor": "Leather031_basecolor.png",
    "normal": "Leather031_normal_gl.png",
    "roughness": "Leather031_roughness.png",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def emit(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def call(folder, app, label, *args):
    exe = BIN / f"{app}-cli.exe"
    threads = "1" if args[0] == "render" else "6"
    options = ["--no-prefs", "--threads", threads] if app == "texturecraft" else []
    cmd = [str(exe), *options, *args]
    # Rendering can stall under concurrent desktop builds. Retry only the
    # read-only preview in a fresh process, keeping a record of the timeout.
    for attempt in range(2):
        try:
            proc = subprocess.run(cmd, cwd=folder, capture_output=True, timeout=120,
                                  creationflags=subprocess.CREATE_NO_WINDOW)
            break
        except subprocess.TimeoutExpired:
            with (folder / "commands.jsonl").open("a", encoding="utf-8") as log:
                print(json.dumps({"command": cmd, "timeout_seconds": 120}), file=log)
            if attempt or args[0] != "render" or app != "texturecraft":
                raise
    (folder / f"{label}.stdout").write_bytes(proc.stdout)
    (folder / f"{label}.stderr").write_bytes(proc.stderr)
    with (folder / "commands.jsonl").open("a", encoding="utf-8") as log:
        print(json.dumps({"command": cmd, "exit": proc.returncode}), file=log)
    require(proc.returncode == 0, f"{label}: {proc.stderr.decode('utf-8', 'replace')}")
    if args[0] == "--version":
        return proc.stdout.decode().strip()
    if args[0] in ("batch", "info"):
        return json.loads(proc.stdout)


def image(path, size):
    with Image.open(path) as source:
        source.load()
        require(source.size == size, f"{path}: unexpected resolution {source.size}")
        rgb = source.convert("RGB")
        stat = ImageStat.Stat(rgb)
        require(max(stat.stddev) > 0.1, f"{path}: constant image")
        return {"size": size, "range": rgb.getextrema(), "deviation": stat.stddev}


def prepare(source, output, target, app):
    folder = output / target
    folder.mkdir()
    version = call(folder, app, "version", "--version")
    maps = folder / "maps"
    maps.mkdir()
    stage = json.loads((source / target / "stage.json").read_text(encoding="utf-8-sig"))
    lock = json.loads((source / "leather.lock.json").read_text(encoding="utf-8-sig"))
    require(stage["asset_key"] == lock["asset_key"] == "ambientcg:Leather031"
            and stage["snapshot"] == lock["snapshot"], "Unexpected material")
    pinned = {m["role"]: m["sha256"] for m in lock["maps"]}
    bindings = {binding["role"]: binding for binding in stage["bindings"]}
    details = {}
    for role, name in ROLES.items():
        src = source / target / "maps" / name
        details[role] = image(src, (1024, 1024))
        details[role]["sha256"] = hashlib.sha256(src.read_bytes()).hexdigest()
        key = "base_color" if role == "baseColor" else role
        binding = bindings[key]
        require(binding["sha256"] == details[role]["sha256"] == binding["source_sha256"]
                == pinned[key] and binding["linear"] == (role != "baseColor"), f"Stage mismatch for {role}")
        if role == "normal":
            require(binding["normal_y"] == "gl", "Expected an OpenGL normal")
        shutil.copyfile(src, maps / name)
    return folder, {"version": version, "inputs": details, "snapshot": stage["snapshot"]}


def verify_embedded(project, result):
    with ZipFile(project) as archive:
        hashes = sorted(hashlib.sha256(archive.read(name)).hexdigest()
                        for name in archive.namelist() if name.startswith("resources/") and not name.endswith("/"))
    require(hashes == sorted(item["sha256"] for item in result["inputs"].values()),
            "Embedded resource bytes differ from the staged maps")
    result["embedded_sha256"] = hashes


def materialcraft(source, output):
    app = "materialcraft"
    folder, result = prepare(source, output, "MC", app)
    call(folder, app, "new", "new", "empty", "empty.mcraft", "--size", "1024")
    steps = []
    for node, (role, name) in enumerate(ROLES.items(), 1):
        steps.extend([
            {"id": "file.importBitmap", "params": {"path": "maps/" + name, "name": role}},
            {"id": "graph.resource.add", "params": {"resource": role, "at": [0, node * 240]}},
            {"id": "graph.node.param", "params": {
                "id": node, "param": "colour_space", "value": int(role != "baseColor")}},
        ])
    emit(folder / "batch.json", {"open": "empty.mcraft", "steps": steps, "save": "check.mcraft"})
    batch = call(folder, app, "import", "batch", "batch.json")
    require(batch["failed"] is None and batch["completed"] == len(steps), "Incomplete graph")
    verify_embedded(folder / "check.mcraft", result)
    (folder / "maps").rename(folder / "source-maps")
    info = call(folder, app, "reopen", "info", "check.mcraft")
    resources = {r["name"]: r for r in info["package"]["resources"]}
    require(not info["package"]["warnings"], str(info["package"]["warnings"]))
    nodes = {n["params"]["resource"]["v"]: n for n in info["graph"]["nodes"]}
    require(nodes.keys() == resources.keys() == ROLES.keys(), "Resource mismatch")
    result["bitmaps"] = {}
    for role, name in ROLES.items():
        res = resources[role]
        node = nodes[role]
        linear = role != "baseColor"
        require(not res["missing"] and res["bytes"] == (folder / "source-maps" / name).stat().st_size,
                f"Missing or incomplete resource {role}")
        require(node["def"] == "bitmap" and node["params"]["colour_space"]["v"] == int(linear),
                f"Incorrect color space for {role}")
        cooked = node["cooked"]
        require(not cooked["error"] and cooked["size"] == [1024, 1024], f"Cook failed for {role}")
        call(folder, app, role, "render", "check.mcraft", role + ".png", "--view", "2d",
             "--node", str(node["id"]), "--size", "512x512")
        result["bitmaps"][role] = {"linear": linear, "bytes": res["bytes"],
                                    "render": image(folder / (role + ".png"), (512, 512))}
    return result


def texturecraft(source, output):
    app = "texturecraft"
    folder, result = prepare(source, output, "TC", app)
    shutil.copyfile(source / "TC" / "batch.json", folder / "batch.json")
    script = json.loads((folder / "batch.json").read_text(encoding="utf-8-sig"))
    require(script["save"] == "check.tcraft" and script["open"] == "builtin:sphere",
            "Expected the sphere acceptance fixture")
    batch = call(folder, app, "import", "batch", "batch.json")
    require(batch["failed"] is None and batch["completed"] == 2, "Incomplete import")
    scan, imported = batch["results"]
    for reply in (scan, imported):
        require(reply["maps"] == ROLES and reply["normalFormat"] == "openGl",
                f"Map or orientation mismatch {reply}")
        require(not reply["ignored"] and not reply["candidates"], f"Unexpected candidates {reply}")
    require(not imported["warnings"] and set(imported["channels"]) == set(ROLES),
            f"Warnings or missing channels {imported}")
    require(len(imported["resources"]) == 3, "Missing resources")
    verify_embedded(folder / "check.tcraft", result)
    (folder / "maps").rename(folder / "source-maps")
    info = call(folder, app, "reopen", "info", "check.tcraft")
    layer = next(layer for layer in info["layers"] if layer["id"] == imported["layer"])
    require(layer["visible"] and layer["channels"].keys() == ROLES.keys(), "Inactive channels")
    sources = layer["fill"]["sources"]
    require({key: value["image"] for key, value in sources.items()} == ROLES, "Resource mismatch")
    require(sources["normal"].get("normalFormat", "openGl") == "openGl", "Normal orientation changed")
    call(folder, app, "render", "render", "check.tcraft", "sphere.png", "--view", "3d",
         "--size", "896x640", "--yaw", "27", "--pitch", "14")
    result["render"] = image(folder / "sphere.png", (896, 640))
    call(folder, app, "export", "export", "check.tcraft", "glTF", "--preset",
         "glTF PBR Metal Roughness", "--format", "png", "--size", "1024")
    for role, suffix in (("baseColor", "BaseColor"), ("roughness", "OcclusionRoughnessMetallic")):
        path, = (folder / "glTF").rglob(f"*{suffix}.png")
        with Image.open(folder / "source-maps" / ROLES[role]) as original, Image.open(path) as output_map:
            expected = original.convert("RGB")
            actual = output_map.convert("RGB")
            if role == "roughness":
                expected, actual = expected.getchannel("R"), actual.getchannel("G")
            require(not ImageChops.difference(expected, actual).getbbox(), f"{role} pixels changed")
        result[role + "_pixels_match"] = True
    normal, = (folder / "glTF").rglob("*Normal.png")
    result["normal"] = image(normal, (1024, 1024))
    with Image.open(folder / "source-maps" / ROLES["normal"]) as original, Image.open(normal) as exported:
        diff = ImageChops.difference(original.convert("RGB"), exported.convert("RGB"))
        result["normal"]["mean_absolute_error"] = ImageStat.Stat(diff).mean
        # A renderer can renormalize tangent vectors. Check that the exported Y axis
        # matches the input more closely than the DirectX interpretation.
        flipped = ImageChops.invert(original.convert("RGB").getchannel("G"))
        reversed_error = ImageStat.Stat(ImageChops.difference(flipped, exported.getchannel("G"))).mean[0]
        result["normal"]["inverted_green_error"] = reversed_error
        require(result["normal"]["mean_absolute_error"][1] < reversed_error,
                "Exported normal appears to have reversed Y")
    result["sources"] = sources
    result["warnings"] = imported["warnings"]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="Run directory containing MC and TC stages")
    parser.add_argument("output", type=Path, help="Fresh evidence directory")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    report = {}
    for name, run in (("MaterialCraft", materialcraft), ("TextureCraft", texturecraft)):
        if not (BIN / f"{name.lower()}-cli.exe").is_file():
            report[name] = {"status": "BLOCKED", "error": "Installed CLI missing"}
        else:
            try:
                report[name] = {"status": "PASS", **run(args.source, args.output)}
            except Exception as error:
                report[name] = {"status": "FAIL", "error": str(error)}
        emit(args.output / "craft.json", report)
        print(name, report[name]["status"], report[name].get("error", ""))
    if all(v["status"] == "PASS" for v in report.values()):
        mc, tc = report.values()
        require(mc["snapshot"] == tc["snapshot"] and mc["inputs"] == tc["inputs"],
                "The two projects do not use the same material")
    return int(any(v["status"] != "PASS" for v in report.values()))


if __name__ == "__main__":
    sys.exit(main())
