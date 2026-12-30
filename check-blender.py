"""Build or reopen the staged material in a disposable background Blender process."""
import hashlib
import json
import math
from pathlib import Path
import sys

import bpy
from mathutils import Vector

mode, folder = sys.argv[sys.argv.index("--") + 1:]
root = Path(folder).resolve()
doc = json.loads((root / "bindings.json").read_text(encoding="utf-8"))
assert doc["target"] == "blender"
maps = {item["role"]: item for item in doc["bindings"] if item["socket"]}
assert {"base_color", "normal", "roughness"} <= maps.keys()
assert maps["normal"]["normal_y"] == "gl"
assert len(maps) == len([item for item in doc["bindings"] if item["socket"]])
radius = 0.11
coverage = doc["coverage"]
width, height = coverage.get("width_m"), coverage.get("height_m")
scale = (math.tau * radius / width, math.pi * radius / height, 1) if width and height else (1, 1, 1)


def point_at(obj, position):
    obj.rotation_euler = (Vector(position) - obj.location).to_track_quat("-Z", "Y").to_euler()


def build():
    bpy.ops.wm.read_factory_settings(use_empty=True)
    scene = bpy.context.scene
    scene.unit_settings.system = "METRIC"
    scene.unit_settings.scale_length = 1.0
    bpy.ops.mesh.primitive_uv_sphere_add(radius=radius, segments=96, ring_count=64)
    sphere = bpy.context.object
    sphere.name = "PBR sample"
    sphere.data.polygons.foreach_set("use_smooth", [True] * len(sphere.data.polygons))
    material = bpy.data.materials.new(doc["asset_key"])
    sphere.data.materials.append(material)
    tree = material.node_tree
    nodes = tree.nodes
    bsdf = next(node for node in nodes if node.type == "BSDF_PRINCIPLED")
    bsdf.location = (500, 300)
    uv = nodes.new("ShaderNodeTexCoord")
    uv.location = (-780, 300)
    mapping = nodes.new("ShaderNodeMapping")
    mapping.location = (-550, 300)
    mapping.inputs["Scale"].default_value = scale
    tree.links.new(uv.outputs["UV"], mapping.inputs["Vector"])
    for row, (role, item) in enumerate(maps.items()):
        image = bpy.data.images.load(str(root / item["path"]), check_existing=False)
        image.colorspace_settings.name = item["blender_color_space"]
        image.filepath = "//" + item["path"]
        node = nodes.new("ShaderNodeTexImage")
        node.name = role
        node.label = role
        node.location = (-230, 440 - row * 340)
        node.image = image
        tree.links.new(mapping.outputs["Vector"], node.inputs["Vector"])
        output = node.outputs["Color"]
        if role == "normal":
            normal = nodes.new("ShaderNodeNormalMap")
            normal.location = (130, node.location.y)
            normal.space = "TANGENT"
            tree.links.new(output, normal.inputs["Color"])
            output = normal.outputs["Normal"]
        tree.links.new(output, bsdf.inputs[item["socket"]])
    scene.world = bpy.data.worlds.new("Studio")
    background = next(n for n in scene.world.node_tree.nodes if n.type == "BACKGROUND")
    background.inputs["Color"].default_value = (0.32, 0.34, 0.37, 1)
    background.inputs["Strength"].default_value = 0.4
    for name, position, size, energy in (
        ("Key", (-0.22, -0.25, 0.28), 0.17, 7),
        ("Rim", (0.25, 0.08, 0.16), 0.14, 6),
        ("Fill", (0.05, -0.28, -0.12), 0.25, 1.2),
    ):
        bpy.ops.object.light_add(type="AREA", location=position)
        light = bpy.context.object
        light.name = name
        light.data.energy = energy
        light.data.shape = "DISK"
        light.data.size = size
        point_at(light, (0, 0, 0))
    bpy.ops.object.camera_add(location=(0, -0.62, 0.09))
    scene.camera = bpy.context.object
    point_at(scene.camera, (0, 0, 0))
    scene.camera.data.type = "ORTHO"
    scene.camera.data.ortho_scale = 0.255
    scene.render.engine = "CYCLES"
    scene.cycles.device = "CPU"
    scene.cycles.samples = 12
    scene.cycles.use_denoising = False
    scene.render.resolution_x = scene.render.resolution_y = 512
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = "PNG"
    scene.render.filepath = "//render.png"
    assert bpy.ops.wm.save_as_mainfile(filepath=str(root / "sample.blend"), relative_remap=False) == {"FINISHED"}


def inspect():
    scene = bpy.context.scene
    sphere = bpy.data.objects["PBR sample"]
    assert sphere.data.uv_layers.active and sphere.data.polygons
    tree = sphere.active_material.node_tree
    bsdf = next(node for node in tree.nodes if node.type == "BSDF_PRINCIPLED")
    evidence = {"version": bpy.app.version_string, "asset_key": doc["asset_key"],
                "snapshot": doc["snapshot"], "coverage": coverage, "uv_scale": scale,
                "triangles": len(sphere.data.loop_triangles), "images": {}}
    for role, item in maps.items():
        link = bsdf.inputs[item["socket"]].links[0]
        if role == "normal":
            assert link.from_node.type == "NORMAL_MAP" and link.from_node.space == "TANGENT"
            link = link.from_node.inputs["Color"].links[0]
        node = link.from_node
        assert node.type == "TEX_IMAGE" and node.name == role
        image = node.image
        assert image.filepath.replace(chr(92), "/") == "//" + item["path"] and not image.packed_file
        path = Path(bpy.path.abspath(image.filepath)).resolve()
        assert path.parent == root / "maps"
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        assert digest == item["sha256"]
        assert image.colorspace_settings.name == item["blender_color_space"]
        assert image.size[0] and image.size[1] and image.has_data
        mapping = node.inputs["Vector"].links[0].from_node
        assert mapping.type == "MAPPING" and mapping.inputs["Vector"].links[0].from_socket.name == "UV"
        assert all(math.isclose(a, b, rel_tol=1e-6) for a, b in zip(mapping.inputs["Scale"].default_value, scale))
        evidence["images"][role] = {"socket": item["socket"], "path": image.filepath,
                                    "size": list(image.size), "sha256": digest,
                                    "space": image.colorspace_settings.name}
    assert len(bpy.data.images) >= len(maps)
    assert not bpy.data.libraries
    if mode == "render":
        assert bpy.ops.render.render(write_still=True) == {"FINISHED"}
    result = bpy.data.images.load(str(root / "render.png"), check_existing=False)
    assert tuple(result.size) == (512, 512)
    pixels = result.pixels[:]
    center = [pixels[4 * (y * 512 + x)] for y in range(128, 384, 4) for x in range(128, 384, 4)]
    assert max(center) - min(center) > 0.01
    evidence["render_sha256"] = hashlib.sha256((root / "render.png").read_bytes()).hexdigest()
    evidence["center_red_range"] = [min(center), max(center)]
    evidence["normal_space"] = "TANGENT"
    (root / f"{mode}.json").write_text(json.dumps(evidence, indent=2), encoding="utf-8")
    print("Verified", doc["asset_key"], mode)


if mode == "build":
    build()
elif mode in ("render", "reopen"):
    inspect()
else:
    raise ValueError(mode)
