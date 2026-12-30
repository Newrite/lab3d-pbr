use super::*;
use image::DynamicImage;

fn invert_green(image: &mut DynamicImage) -> Result<()> {
    macro_rules! flip {
        ($pixels:expr) => {
            for pixel in $pixels.pixels_mut() {
                pixel[1] = !pixel[1];
            }
        };
    }
    match image {
        DynamicImage::ImageRgb8(pixels) => flip!(pixels),
        DynamicImage::ImageRgba8(pixels) => flip!(pixels),
        DynamicImage::ImageRgb16(pixels) => flip!(pixels),
        DynamicImage::ImageRgba16(pixels) => flip!(pixels),
        _ => bail!("IMAGE normal conversion requires RGB or RGBA with 8 or 16 bits"),
    }
    Ok(())
}

fn normal_axis<'a>(target: &str, source: &'a str, requested: Option<&'a str>) -> Result<&'a str> {
    if target == "raw" {
        return Ok(source);
    }
    ensure!(
        matches!(source, "gl" | "dx"),
        "NO_VARIANT unknown normal Y axis"
    );
    if target == "blender" {
        ensure!(
            requested != Some("dx"),
            "BAD_ARGUMENT Blender requires GL normals"
        );
        ensure!(
            source == "gl" || requested == Some("gl"),
            "NO_VARIANT use --convert-normal gl to stage DirectX normals in Blender"
        );
        return Ok("gl");
    }
    Ok(requested.unwrap_or(source))
}

fn socket(role: &str) -> Option<&'static str> {
    match role {
        "base_color" => Some("Base Color"),
        "roughness" => Some("Roughness"),
        "metallic" => Some("Metallic"),
        "normal" => Some("Normal"),
        "opacity" => Some("Alpha"),
        "emissive" => Some("Emission Color"),
        _ => None,
    }
}

fn copy_map(input: &Path, output: &Path, map: &V, invert: bool) -> Result<String> {
    if invert {
        ensure!(
            s(&map["format"]) == "png",
            "IMAGE lossless normal conversion supports PNG only"
        );
        let source = fs::read(input)?;
        ensure!(
            sha(&source) == s(&map["sha256"]),
            "INTEGRITY source changed during staging"
        );
        let mut image = image::load_from_memory_with_format(&source, image::ImageFormat::Png)?;
        invert_green(&mut image)?;
        image.save_with_format(output, image::ImageFormat::Png)?;
    } else {
        fs::copy(input, output)?;
    }
    let hash = file_sha(output)?;
    ensure!(
        invert || hash == s(&map["sha256"]),
        "INTEGRITY staged map changed"
    );
    Ok(hash)
}

/// Validate the whole tree, including implicit parent directories, before writing it.
/// A model can have several textures under a shared directory, but a directory
/// cannot be a file or have two spellings on a case-insensitive filesystem.
#[derive(Default)]
struct Layout {
    directories: Tree<String, String>,
    files: Set<String>,
}

impl Layout {
    fn add(&mut self, path: &str, directory: bool) -> Result<()> {
        ensure!(
            path.split('/').all(safe),
            "BAD_PATH unsafe component in {path:?}"
        );
        let mut current = String::new();
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            if !current.is_empty() {
                current.push('/');
            }
            current.push_str(part);
            let folded = current.to_lowercase();
            if parts.peek().is_some() || directory {
                ensure!(
                    !self.files.contains(&folded),
                    "CONFLICT file used as directory {current}"
                );
                let spelling = self
                    .directories
                    .entry(folded)
                    .or_insert_with(|| current.clone());
                ensure!(
                    spelling == &current,
                    "CONFLICT inconsistent directory case {current}"
                );
            } else {
                ensure!(
                    !self.directories.contains_key(&folded) && self.files.insert(folded),
                    "CONFLICT invalid or duplicate output {path}"
                );
            }
        }
        Ok(())
    }
}

fn source_path(map: &V) -> Result<String> {
    let relative = if s(&map["role"]).starts_with("file_") {
        s(&map["relative_path"])
    } else {
        s(&map["original_name"])
    };
    ensure!(
        relative.split('/').all(safe),
        "BAD_PATH invalid source path {relative:?}"
    );
    Ok(format!("files/{relative}"))
}

fn unpack_zip(input: &Path, work: &Path, role: &str) -> Result<V> {
    ensure!(safe(role), "ARCHIVE invalid package identifier");
    let (mut archive, _) = checked_archive(input).context("ARCHIVE")?;
    let root = format!("unpacked/{role}");
    let mut layout = Layout::default();
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        let name = entry.name().strip_suffix('/').unwrap_or(entry.name());
        layout.add(name, entry.is_dir()).context("ARCHIVE")?;
        if !entry.is_dir() {
            let extension = name
                .rsplit_once('.')
                .map(|(_, ext)| ext.to_ascii_lowercase());
            ensure!(
                !matches!(
                    extension.as_deref(),
                    Some(
                        "exe"
                            | "com"
                            | "dll"
                            | "bat"
                            | "cmd"
                            | "ps1"
                            | "msi"
                            | "scr"
                            | "lnk"
                            | "url"
                            | "vbs"
                            | "js"
                            | "hta"
                            | "jar"
                            | "py"
                            | "pyw"
                            | "sh"
                    )
                ),
                "ARCHIVE executable or script {name:?}"
            );
        }
    }
    let mut members = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).context("ARCHIVE")?;
        let relative = format!("{root}/{}", entry.name());
        let path = work.join(&relative);
        if entry.is_dir() {
            dir(&path)?;
            continue;
        }
        parent(&path)?;
        let mut output = File::create_new(&path)?;
        let expected = entry.size();
        // Reading through EOF triggers the ZIP decoder's CRC check.
        let length = std::io::copy(&mut entry.by_ref().take(expected + 1), &mut output)
            .with_context(|| format!("ARCHIVE {}", entry.name()))?;
        ensure!(
            length == expected,
            "ARCHIVE length mismatch for {}",
            entry.name()
        );
        drop(output);
        members.push(json!({"path":relative,"bytes":length,"sha256":file_sha(&path)?}));
    }
    Ok(json!({"role":role,"directory":root,"members":members}))
}

fn identical(expected: &Path, existing: &Path) -> Result<bool> {
    for entry in walkdir::WalkDir::new(expected).min_depth(1) {
        let entry = entry?;
        let path = existing.join(entry.path().strip_prefix(expected)?);
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            return Ok(false);
        };
        if metadata.file_type() != entry.file_type() {
            return Ok(false);
        }
        if metadata.is_file()
            && (metadata.len() != entry.metadata()?.len()
                || file_sha(&path)? != file_sha(entry.path())?)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn stage(
        &mut self,
        lock: Option<P>,
        snapshot: Option<String>,
        target: &str,
        out: &Path,
        convert: Option<&str>,
        unpack: bool,
    ) -> Result<V> {
        ensure!(
            !matches!(target, "raw" | "source") || convert.is_none(),
            "BAD_ARGUMENT raw and source preserve original files"
        );
        ensure!(
            !unpack || target == "source",
            "BAD_ARGUMENT --unpack requires --target source"
        );
        let pinned = lock.as_deref().map(pin).transpose()?;
        let id = pinned
            .as_ref()
            .map(|v| s(&v["snapshot"]))
            .or(snapshot.as_deref())
            .context("BAD_ARGUMENT specify a lock or snapshot")?;
        let (source, manifest) = self.lookup(id, pinned.is_some())?;
        verify(&source, &manifest, pinned.as_ref())?;
        let out = abs(out)?;
        ensure!(
            !paths_overlap(&out, &self.lib)? && !paths_overlap(&out, &self.cache)?,
            "BAD_PATH stage outside the library and cache"
        );
        let root = parent(&out)?;
        let maps = list(&manifest["maps"]);
        let native = maps.iter().any(|map| s(&map["role"]).starts_with("file_"));
        ensure!(
            !native || matches!(target, "raw" | "source" | "blender"),
            "NO_VARIANT use raw, source or blender for native files"
        );
        ensure!(
            !native || convert.is_none(),
            "BAD_ARGUMENT native files preserve the original bytes"
        );
        let source_layout = target == "source" || (native && target == "blender");
        ensure!(
            manifest["kind"] != "hdri" || matches!(target, "raw" | "blender" | "source"),
            "NO_VARIANT use raw, source or blender for HDRI"
        );
        let mut bytes = M;
        let mut expanded_bytes = 0u64;
        for map in maps {
            if unpack && map["format"] == "zip" {
                expanded_bytes += expanded(&source.join(s(&map["path"])))?;
                ensure!(
                    expanded_bytes <= 3 * 1024 * M,
                    "ARCHIVE combined expansion limit exceeded"
                );
            }
            if map["role"] == "normal" && convert.is_some_and(|axis| axis != s(&map["normal_y"])) {
                let pixels = map["width"].as_u64().unwrap_or_default()
                    * map["height"].as_u64().unwrap_or_default();
                // Reserve raw RGBA16 plus PNG scanline and compression overhead.
                bytes += 9 * pixels;
            }
            bytes = bytes
                .checked_add(fs::metadata(source.join(s(&map["path"])))?.len())
                .context("INSUFFICIENT_SPACE output size overflow")?;
        }
        ensure!(
            !unpack || expanded_bytes > 0,
            "NO_VARIANT no ZIP files to unpack"
        );
        self.space(
            &root,
            bytes
                .checked_add(expanded_bytes)
                .context("INSUFFICIENT_SPACE output size overflow")?,
        )?;
        let temp = tempfile::tempdir_in(&root)?;
        let work = temp.path();
        let asset = s(&manifest["asset_key"]);
        let (_, name) = key(asset)?;
        let mut bindings = Vec::new();
        let mut exclusions = Vec::new();
        let mut transformations = Vec::new();
        let mut layout = Layout::default();
        let mut packages = Vec::new();
        let mut normal_format = "auto";
        for map in maps {
            let role = s(&map["role"]);
            let format = s(&map["format"]);
            let original = s(&map["path"]);
            let axis = s(&map["normal_y"]);
            let output_axis = if role == "normal" && !source_layout {
                normal_axis(target, axis, convert)?
            } else {
                ""
            };
            let invert = !source_layout && role == "normal" && output_axis != axis;
            let suffix = match role {
                "base_color" => "basecolor",
                "normal" if output_axis == "dx" => "normal_dx",
                "normal" => "normal_gl",
                "arm" => "orm",
                _ => role,
            };
            let path = if target == "raw" {
                original.replace('\\', "/")
            } else if source_layout {
                source_path(map)?
            } else {
                format!("maps/{name}_{suffix}.{format}")
            };
            layout.add(&path, false)?;
            let output = work.join(&path);
            parent(&output)?;
            ensure!(!output.exists(), "CONFLICT duplicate output {path}");
            let hash = copy_map(&source.join(original), &output, map, invert)?;
            let color = s(&map["color_space"]);
            let mut binding = json!({
                "role": role, "path": path, "source_path": original, "format": format,
                "sha256": hash, "source_sha256": map["sha256"], "color_space": color,
                "normal_y": map["normal_y"], "normal_space":map["normal_space"], "operation": "copy",
                "width":map["width"],"height":map["height"], "packing":map["packing"],
                "bits_per_channel":map["bits_per_channel"], "channels":map["channels"],
                "linear": match color { "sRGB" => Some(false), "data" => Some(true), _ => None }
            });
            if role.starts_with("file_") {
                binding["file_id"] = map["file_id"].clone();
                binding["relative_path"] = map["relative_path"].clone();
                binding["original_name"] = map["original_name"].clone();
            }
            if unpack && format == "zip" {
                packages.push(unpack_zip(&output, work, role)?);
            }
            if role == "normal" && !source_layout {
                normal_format = if output_axis == "dx" {
                    "directX"
                } else {
                    "openGl"
                };
                if invert {
                    binding["normal_y"] = json!(output_axis);
                    binding["operation"] = json!("invert_green");
                    transformations.push(json!({"role":role, "operation":"invert_green",
                        "from":axis, "to":output_axis, "source_sha256":map["sha256"],"sha256":hash}));
                }
            }
            if target == "blender" && !native {
                binding["socket"] = json!(socket(role));
                binding["blender_color_space"] = match color {
                    "sRGB" => json!("sRGB"),
                    "data" => json!("Non-Color"),
                    _ => V::Null,
                };
                if role == "normal" {
                    binding["node"] = json!("Normal Map");
                    binding["space"] = json!("TANGENT");
                }
                if role == "hdri" {
                    binding["node"] = json!("Environment Texture");
                    binding["socket"] = json!("World Background Color");
                    binding["projection"] = map["projection"].clone();
                } else if socket(role).is_none() || binding["blender_color_space"].is_null() {
                    binding["socket"] = V::Null;
                    exclusions
                        .push(json!({"role":role,"reason":"Keep separate from Principled BSDF"}));
                }
            }
            bindings.push(binding);
        }
        let mut report = json!({"schema_version":1,"asset_key":asset,"snapshot":id,"target":target,
            "coverage":manifest["coverage"],"bindings":bindings,"exclusions":exclusions,
            "transformations":transformations});
        if !packages.is_empty() {
            report["unpacked"] = json!(packages);
        }
        write(&work.join("stage.json"), &report)?;
        match target {
            "raw" => {
                write(&work.join("material.json"), &manifest)?;
                write(&work.join("material.lock.json"), &recipe(&manifest))?;
                verify(work, &manifest, pinned.as_ref())?;
            }
            "source" => (),
            "blender" => write(&work.join("bindings.json"), &report)?,
            "materialcraft" => write(&work.join("resources.json"), &report)?,
            "texturecraft" => {
                let params = json!({"path":"maps","normalFormat":normal_format});
                write(
                    &work.join("batch.json"),
                    &json!({"open":"builtin:sphere",
                    "steps":[{"id":"file.scanPbrFolder","params":params},
                             {"id":"file.importPbrFolder","params":params}], "save":"check.tcraft"}),
                )?;
            }
            _ => bail!("BAD_ARGUMENT unknown target"),
        }
        let reused = if let Err(error) = fs::rename(work, &out) {
            ensure!(
                out.is_dir() && !out.is_symlink() && identical(work, &out)?,
                "CONFLICT {} {error}",
                out.display()
            );
            true
        } else {
            false
        };
        let mut result = report;
        result["output_dir"] = json!(out);
        result["report_path"] = json!(out.join("stage.json"));
        result["reused"] = json!(reused);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    fn archive(path: &Path, names: &[&str]) -> Result<()> {
        let mut writer = ZipWriter::new(File::create(path)?);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for name in names {
            writer.start_file(*name, options)?;
            writer.write_all(b"native sample")?;
        }
        writer.finish()?;
        Ok(())
    }

    #[test]
    fn source_layout_preserves_dependencies_and_rejects_conflicts() -> Result<()> {
        let mut layout = Layout::default();
        for relative in [
            "chair.gltf",
            "chair.bin",
            "textures/wood.jpg",
            "textures/gloss.jpg",
        ] {
            let path = source_path(&json!({"role":"file_a","relative_path":relative}))?;
            assert_eq!(path, format!("files/{relative}"));
            layout.add(&path, false)?;
        }
        for path in [
            "files/CHAIR.gltf",
            "files/chair.bin/child",
            "files/textures",
            "files/Textures/other.jpg",
        ] {
            assert!(layout.add(path, false).is_err());
        }
        for path in [
            "../other",
            "C:/file",
            "/rooted",
            "textures\\other",
            "NUL.png",
            "x:stream",
            "img//a.png",
        ] {
            assert!(source_path(&json!({"role":"file_a","relative_path":path})).is_err());
        }
        Ok(())
    }

    #[test]
    fn unpack_keeps_original_and_checks_each_entry() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let zip = temp.path().join("asset.zip");
        archive(&zip, &["scene.gltf", "textures/wood.jpg"])?;
        let original = fs::read(&zip)?;
        let work = dir(&temp.path().join("work"))?;
        let report = unpack_zip(&zip, &work, "file_a")?;
        assert_eq!(fs::read(&zip)?, original);
        assert_eq!(
            report["members"][1]["path"],
            "unpacked/file_a/textures/wood.jpg"
        );
        assert_eq!(report["members"][1]["sha256"], sha(b"native sample"));
        assert_eq!(
            fs::read(work.join("unpacked/file_a/scene.gltf"))?,
            b"native sample"
        );
        let mut damaged = original;
        let offset = damaged
            .windows(13)
            .position(|w| w == b"native sample")
            .unwrap();
        damaged[offset] ^= 1;
        fs::write(&zip, damaged)?;
        assert!(unpack_zip(&zip, &work, "file_b").is_err());
        Ok(())
    }

    #[test]
    fn unpack_rejects_unsafe_trees_before_writing() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let zip = temp.path().join("asset.zip");
        let work = dir(&temp.path().join("work"))?;
        for names in [
            ["mesh.obj", "../outside.bin"],
            ["mesh.obj", "run.CMD"],
            ["textures", "textures/map.png"],
            ["Textures/one.png", "textures/two.png"],
        ] {
            archive(&zip, &names)?;
            assert!(unpack_zip(&zip, &work, "file_a").is_err());
            assert_eq!(fs::read_dir(&work)?.count(), 0);
            assert!(!temp.path().join("outside.bin").exists());
        }
        Ok(())
    }

    #[test]
    fn green_only_preserves_precision_and_alpha() -> Result<()> {
        let original = image::Rgba([1u16, 1234, 65534, 40000]);
        let mut image = DynamicImage::ImageRgba16(image::ImageBuffer::from_pixel(1, 1, original));
        invert_green(&mut image)?;
        assert_eq!(
            image.as_rgba16().unwrap().get_pixel(0, 0).0,
            [1, 64301, 65534, 40000]
        );
        invert_green(&mut image)?;
        assert_eq!(*image.as_rgba16().unwrap().get_pixel(0, 0), original);
        let mut image =
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1, 1, image::Rgb([7, 100, 11])));
        invert_green(&mut image)?;
        assert_eq!(image.as_rgb8().unwrap().get_pixel(0, 0).0, [7, 155, 11]);
        Ok(())
    }
    #[test]
    fn explicit_axis_and_blender_convention() -> Result<()> {
        assert_eq!(normal_axis("blender", "gl", Some("gl"))?, "gl");
        assert_eq!(normal_axis("blender", "dx", Some("gl"))?, "gl");
        assert!(normal_axis("blender", "dx", None).is_err());
        assert_eq!(normal_axis("texturecraft", "dx", None)?, "dx");
        assert_eq!(normal_axis("texturecraft", "gl", Some("dx"))?, "dx");
        assert!(normal_axis("blender", "", None).is_err());
        assert!(normal_axis("blender", "gl", Some("dx")).is_err());
        Ok(())
    }
}
