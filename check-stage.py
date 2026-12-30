"""Exercise lossless conversion and conflict detection against a pinned PNG normal."""
import argparse
from array import array
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


def samples(path, bits):
    # WIC preserves 16-bit RGB PNG samples, including the low byte.
    script = """
    $ErrorActionPreference = 'Stop'
    Add-Type -AssemblyName PresentationCore
    $decoder = [Windows.Media.Imaging.PngBitmapDecoder]::new(
        [uri]$env:PBR_TEST_IMAGE, [Windows.Media.Imaging.BitmapCreateOptions]::PreservePixelFormat,
        [Windows.Media.Imaging.BitmapCacheOption]::OnLoad)
    $image = $decoder.Frames[0]
    if ($image.Format.BitsPerPixel -ne 3 * [int]$env:PBR_TEST_DEPTH) { throw 'RGB depth mismatch' }
    $stride = [int]($image.PixelWidth * $image.Format.BitsPerPixel / 8)
    $data = [byte[]]::new($stride * $image.PixelHeight)
    $image.CopyPixels($data, $stride, 0)
    [Console]::OpenStandardOutput().Write($data, 0, $data.Length)
    """
    data = subprocess.check_output(["pwsh", "-NoProfile", "-Command", script],
                                   env=dict(os.environ, PBR_TEST_IMAGE=str(path), PBR_TEST_DEPTH=str(bits)))
    return array("H" if bits == 16 else "B", data)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", type=Path, default=Path(r"F:\Lab3D\Tools\bin\pbr.exe"))
    parser.add_argument("--lock", type=Path, required=True)
    parser.add_argument("--library", type=Path, default=Path(r"F:\Lab3D\Textures\PBR"))
    options = parser.parse_args()
    base = Path(__file__).resolve().parents[2] / "Build" / "pbr"
    with tempfile.TemporaryDirectory(dir=base) as temp:
        root = Path(temp)
        args = [options.exe, "--root", root, "--library-dir", options.library,
                "--offline", "--json", "stage", "--lock", options.lock]
        gl, dx = root / "GL", root / "DX"
        common = args + ["--target", "texturecraft", "--convert-normal", "dx", "--out", dx]
        raw = json.loads(subprocess.check_output(args + ["--target", "raw", "--out", gl]))
        first = json.loads(subprocess.check_output(common))
        second = json.loads(subprocess.check_output(common))
        assert second["data"]["reused"]
        src = next(m for m in raw["data"]["bindings"] if m["role"] == "normal")
        dst = next(m for m in first["data"]["bindings"] if m["role"] == "normal")
        assert src["normal_y"] == "gl" and dst["normal_y"] == "dx"
        original, derivative = gl / src["path"], dx / dst["path"]
        bits = src["bits_per_channel"]
        assert bits in (8, 16) and src["channels"] == "RGB"
        a, b = samples(original, bits), samples(derivative, bits)
        pixels = src["width"] * src["height"]
        assert len(a) == len(b) == pixels * 3
        assert a[0::3] == b[0::3] and a[2::3] == b[2::3]
        assert all(x + y == (1 << bits) - 1 for x, y in zip(a[1::3], b[1::3]))
        assert hashlib.sha256(derivative.read_bytes()).hexdigest() == dst["sha256"]
        batch = json.loads((dx / "batch.json").read_text(encoding="utf-8"))
        assert all(step["params"]["normalFormat"] == "directX" for step in batch["steps"])
        derivative.write_bytes(b"edited")
        failure = subprocess.run(common, capture_output=True)
        assert failure.returncode == 5 and json.loads(failure.stdout)["errors"][0]["code"] == "CONFLICT"
        assert derivative.read_bytes() == b"edited"
        assert hashlib.sha256(original.read_bytes()).hexdigest() == src["sha256"]
        print(json.dumps({"status": "PASS", "pixels": pixels, "conversion": dst,
                          "reused": True, "conflict_preserved": True}, indent=2))


if __name__ == "__main__":
    main()
