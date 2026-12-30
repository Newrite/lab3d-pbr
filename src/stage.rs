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
    let source = fs::read(input)?;
    ensure!(
        sha(&source) == s(&map["sha256"]),
        "INTEGRITY source changed during staging"
    );
    if invert {
        ensure!(
            s(&map["format"]) == "png",
            "IMAGE lossless normal conversion supports PNG only"
        );
        let mut image = image::load_from_memory_with_format(&source, image::ImageFormat::Png)?;
        invert_green(&mut image)?;
        image.save_with_format(output, image::ImageFormat::Png)?;
    } else {
        fs::write(output, &source)?;
    }
    let hash = sha(fs::read(output)?);
    ensure!(
        invert || hash == s(&map["sha256"]),
        "INTEGRITY staged map changed"
    );
    Ok(hash)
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
                || fs::read(&path)? != fs::read(entry.path())?)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

impl App {
    pub(super) fn stage(
        &mut self,
        lock: Option<P>,
        snapshot: Option<String>,
        target: &str,
        out: &Path,
        convert: Option<&str>,
    ) -> Result<V> {
        ensure!(
            target != "raw" || convert.is_none(),
            "BAD_ARGUMENT raw preserves original maps"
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
        ensure!(
            manifest["kind"] != "hdri" || matches!(target, "raw" | "blender"),
            "NO_VARIANT use raw or blender for HDRI"
        );
        let mut bytes = M;
        for map in maps {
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
        self.space(&root, bytes)?;
        let temp = tempfile::tempdir_in(&root)?;
        let work = temp.path();
        dir(&work.join("maps"))?;
        let asset = s(&manifest["asset_key"]);
        let (_, name) = key(asset)?;
        let mut bindings = Vec::new();
        let mut exclusions = Vec::new();
        let mut transformations = Vec::new();
        let mut names = Set::new();
        let mut normal_format = "auto";
        for map in maps {
            let role = s(&map["role"]);
            let format = s(&map["format"]);
            let original = s(&map["path"]);
            let axis = s(&map["normal_y"]);
            let output_axis = if role == "normal" {
                normal_axis(target, axis, convert)?
            } else {
                ""
            };
            let invert = role == "normal" && output_axis != axis;
            let suffix = match role {
                "base_color" => "basecolor",
                "normal" if output_axis == "dx" => "normal_dx",
                "normal" => "normal_gl",
                "arm" => "orm",
                _ => role,
            };
            let path = if target == "raw" {
                original.replace('\\', "/")
            } else {
                format!("maps/{name}_{suffix}.{format}")
            };
            ensure!(
                path.split('/').all(safe) && names.insert(path.to_ascii_lowercase()),
                "CONFLICT invalid or duplicate output {path}"
            );
            let output = work.join(&path);
            parent(&output)?;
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
            if role == "normal" {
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
            if target == "blender" {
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
        let report = json!({"schema_version":1,"asset_key":asset,"snapshot":id,"target":target,
            "coverage":manifest["coverage"],"bindings":bindings,"exclusions":exclusions,
            "transformations":transformations});
        write(&work.join("stage.json"), &report)?;
        match target {
            "raw" => {
                write(&work.join("material.json"), &manifest)?;
                write(&work.join("material.lock.json"), &recipe(&manifest))?;
                verify(work, &manifest, pinned.as_ref())?;
            }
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
