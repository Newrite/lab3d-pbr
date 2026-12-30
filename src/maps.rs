use super::*;
use image::{ColorType, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::{Cursor, Seek, SeekFrom};
use zip::{CompressionMethod, ZipArchive};

const MAX_FILES: usize = 256;
const MAX_MEMBER: u64 = 512 * M;
const MAX_EXPANDED: u64 = 3 * 1024 * M;
const MAX_EDGE: u32 = 16384;
const MAX_PIXELS: u64 = 8192 * 8192;

/// A single Windows path component, including the device-name restrictions
/// that also apply when a filename has an extension.
pub(super) fn safe(name: &str) -> bool {
    if name.is_empty()
        || name.encode_utf16().count() > 255
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return false;
    }
    !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

/// Match complete provider tokens. A bump map cannot stand in for a normal,
/// and packed maps keep their own identity alongside single-channel maps.
pub(super) fn role(token: &str) -> Option<&'static str> {
    Some(match token.to_ascii_lowercase().as_str() {
        "base_color" | "basecolor" | "albedo" | "color" | "diffuse" | "diff" => "base_color",
        "normal" | "normalgl" | "normaldx" | "normal_gl" | "normal_dx" | "nor_gl" | "nor_dx" => {
            "normal"
        }
        "roughness" | "rough" => "roughness",
        "metalness" | "metallic" | "metal" => "metallic",
        "ao" | "ambientocclusion" | "ambient_occlusion" | "ambient-occlusion" | "occlusion" => "ao",
        "height" | "displacement" | "disp" => "height",
        "bump" => "bump",
        "opacity" => "opacity",
        "emissive" | "emission" | "emit" => "emissive",
        "hdri" => "hdri",
        "arm" => "arm",
        "orm" => "orm",
        "glossiness" | "gloss" => "glossiness",
        "specular" | "spec" => "specular",
        _ => return None,
    })
}

fn channel_info(
    bytes: &[u8],
    format: ImageFormat,
    color: ColorType,
) -> Result<(u16, &'static str)> {
    if format == ImageFormat::Hdr {
        return Ok((8, "RGBE"));
    }
    if format == ImageFormat::OpenExr {
        use exr::meta::{MetaData, attribute::SampleType};
        let metadata = MetaData::read_from_buffered(Cursor::new(bytes), false)?;
        ensure!(
            metadata.headers.len() == 1,
            "Multiple EXR layers require explicit selection"
        );
        let sample = metadata.headers[0].channels.uniform_sample_type;
        return match sample {
            Some(SampleType::F16) => Ok((16, "float")),
            Some(SampleType::F32) => Ok((32, "float")),
            _ => bail!("Unsupported or mixed EXR sample types"),
        };
    }
    let depth = match format {
        // IHDR stores the source depth. Decoders expand low-bit grayscale
        // and indexed images to 8-bit samples.
        ImageFormat::Png => u16::from(*bytes.get(24).context("Truncated PNG IHDR")?),
        _ => color.bits_per_pixel() / u16::from(color.channel_count()),
    };
    Ok((depth, "uint"))
}

pub(super) fn inspect(path: &Path, role: &str, axis: &str, coverage: &V) -> Result<V> {
    inspect_image(path, role, axis, coverage).map_err(|e| {
        if e.is::<std::io::Error>() {
            e.context(format!("IO {}", path.display()))
        } else {
            e.context(format!("IMAGE {}", path.display()))
        }
    })
}

fn inspect_image(path: &Path, role: &str, axis: &str, coverage: &V) -> Result<V> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_MEMBER + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_MEMBER,
        "Source file exceeds the image limit"
    );
    let format = image::guess_format(&bytes)?;
    let encoding = match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Hdr if role == "hdri" => "hdr",
        ImageFormat::OpenExr => "exr",
        _ => bail!("Unsupported map encoding {format:?}"),
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(1024 * M);
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    ensure!(
        width > 0 && height > 0 && u64::from(width) * u64::from(height) <= MAX_PIXELS,
        "Invalid or oversized image {width} x {height}"
    );
    let color = decoder.color_type();
    let channels = match color.channel_count() {
        1 => "L",
        2 => "LA",
        3 => "RGB",
        4 => "RGBA",
        _ => bail!("Unsupported channel layout"),
    };
    if matches!(role, "normal" | "arm" | "orm") {
        ensure!(color.channel_count() >= 3, "{role} requires RGB channels");
    }
    let (bits, sample_type) = channel_info(&bytes, format, color)?;
    // Decode the entire image to catch truncated or corrupt pixel data.
    let image = DynamicImage::from_decoder(decoder)?;
    ensure!(
        image.width() == width && image.height() == height,
        "Inconsistent dimensions"
    );
    let normal_y = match (role, axis) {
        ("normal", "gl" | "dx") => Some(axis),
        _ => None,
    };
    let color_space = match role {
        "base_color" | "emissive" if format == ImageFormat::OpenExr => "unknown",
        "base_color" | "emissive" => "sRGB",
        "specular" | "hdri" => "unknown",
        _ => "data",
    };
    let density = |pixels: u32, side: &str| {
        coverage[side]
            .as_f64()
            .filter(|v| *v > 0.0)
            .map(|v| f64::from(pixels) / v)
    };
    let packing = match role {
        "arm" | "orm" => json!({"R":"ao","G":"roughness","B":"metallic"}),
        _ => V::Null,
    };
    Ok(json!({
        "role": role, "bytes": bytes.len(), "sha256": sha(&bytes), "width": width, "height": height,
        "format": encoding, "channels": channels, "packing": packing,
        "bits_per_channel": bits, "bit_depth": bits, "sample_type": sample_type,
        "color_space": color_space, "normal_y": normal_y,
        "normal_space": (role == "normal" && normal_y.is_some()).then_some("tangent"),
        "pixels_per_meter": {"x":density(width,"width_m"), "y":density(height,"height_m")}
    }))
}

/// ZipArchive indexes by name and can collapse identical directory records.
/// Check the physical directory as well, before trusting that index.
fn check_directory(path: &Path, archive: &ZipArchive<File>) -> Result<()> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(archive.central_directory_start()))?;
    let mut count = 0;
    loop {
        let mut signature = [0; 4];
        file.read_exact(&mut signature)?;
        match &signature {
            b"PK\x01\x02" => {
                count += 1;
                ensure!(
                    count <= archive.len(),
                    "Duplicate or hidden central directory record"
                );
                let mut header = [0; 42];
                file.read_exact(&mut header)?;
                let len = |offset: usize| {
                    i64::from(u16::from_le_bytes([header[offset], header[offset + 1]]))
                };
                file.seek(SeekFrom::Current(len(24) + len(26) + len(28)))?;
            }
            b"PK\x05\x06" | b"PK\x06\x06" => break,
            _ => bail!("Invalid central directory signature"),
        }
    }
    ensure!(count == archive.len(), "Incorrect ZIP entry count");
    Ok(())
}

pub(super) fn checked_archive(path: &Path) -> Result<(ZipArchive<File>, u64)> {
    let mut archive = ZipArchive::new(File::open(path)?)?;
    ensure!(
        !archive.is_empty() && archive.len() <= MAX_FILES,
        "Invalid archive entry count"
    );
    check_directory(path, &archive)?;
    ensure!(
        !archive.has_overlapping_files()?,
        "Overlapping archive members"
    );
    let mut names = Set::new();
    let mut total = 0;
    for i in 0..archive.len() {
        let member = archive.by_index_raw(i)?;
        let name = member.name();
        let components = name.strip_suffix('/').unwrap_or(name);
        ensure!(
            name.is_ascii()
                && member.name_raw() == name.as_bytes()
                && components.split('/').all(safe),
            "Invalid member name {name:?}"
        );
        ensure!(
            names.insert(components.to_ascii_lowercase()),
            "Duplicate member {name:?}"
        );
        ensure!(
            !member.encrypted()
                && !member.is_symlink()
                && matches!(
                    member.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                ),
            "Unsupported member {name:?}"
        );
        let mode = member.unix_mode().unwrap_or(0) & 0o170000;
        if member.is_dir() {
            ensure!(mode == 0 || mode == 0o040000, "Invalid directory {name:?}");
            ensure!(member.size() == 0, "Directory with data");
            continue;
        }
        ensure!(mode == 0 || mode == 0o100000, "Non-regular file {name:?}");
        ensure!(member.size() <= MAX_MEMBER, "Oversized member {name:?}");
        total += member.size();
        ensure!(total <= MAX_EXPANDED, "Expansion limit exceeded");
    }
    Ok((archive, total))
}

pub(super) fn expanded(path: &Path) -> Result<u64> {
    checked_archive(path)
        .map(|(_, total)| total)
        .context("ARCHIVE")
}

fn member_token<'a>(name: &'a str, id: &str, resolution: &str, format: &str) -> Option<&'a str> {
    let filename = name.rsplit('/').next()?;
    let (stem, extension) = filename.rsplit_once('.')?;
    if !matches!(
        extension.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "exr"
    ) {
        return None;
    }
    let token = stem.strip_prefix(id)?.strip_prefix('_')?;
    let (variant, token) = token.split_once('_')?;
    let (res, fmt) = variant.split_once('-')?;
    (res.eq_ignore_ascii_case(resolution) && fmt.eq_ignore_ascii_case(format)).then_some(token)
}

/// Read the orientation only from the map suffix, never from an asset ID.
pub(super) fn member_axis(name: &str) -> &'static str {
    let stem = name.rsplit('/').next().unwrap_or_default();
    let stem = stem.rsplit_once('.').map_or(stem, |(stem, _)| stem);
    let stem = stem.to_ascii_lowercase();
    if ["_normalgl", "_normal_gl", "_nor_gl"]
        .iter()
        .any(|suffix| stem.ends_with(suffix))
    {
        "gl"
    } else if ["_normaldx", "_normal_dx", "_nor_dx"]
        .iter()
        .any(|suffix| stem.ends_with(suffix))
    {
        "dx"
    } else {
        ""
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn extract(
    path: &Path,
    output_dir: &Path,
    id: &str,
    resolution: &str,
    format: &str,
    axis: &str,
    roles: &[String],
    choose: &[String],
) -> Result<Tree<String, String>> {
    let (mut archive, _) = checked_archive(path).context("ARCHIVE")?;
    let mut candidates: Tree<&str, Vec<(usize, String)>> = Tree::new();
    for i in 0..archive.len() {
        let member = archive.by_index_raw(i).context("ARCHIVE")?;
        if member.is_dir() {
            continue;
        }
        let name = member.name();
        let Some(token) = member_token(name, id, resolution, format) else {
            continue;
        };
        let Some(map_role) = role(token) else {
            continue;
        };
        if !roles.iter().any(|r| r == map_role) {
            continue;
        }
        if map_role == "normal" && axis != "native" && axis != member_axis(name) {
            continue;
        }
        candidates
            .entry(map_role)
            .or_default()
            .push((i, name.to_owned()));
    }
    let mut selected = Tree::new();
    for (map_role, mut options) in candidates {
        if let Some(name) = choose
            .iter()
            .find_map(|p| p.strip_prefix(&format!("{map_role}=")))
        {
            options.retain(|(_, candidate)| candidate == name);
        }
        ensure!(
            !options.is_empty(),
            "NO_VARIANT {map_role} selection unavailable"
        );
        ensure!(
            options.len() == 1,
            "AMBIGUOUS {map_role} candidates {:?}. Use --choose {map_role}=<filename>",
            options.iter().map(|(_, n)| n).collect::<Vec<_>>()
        );
        let (index, name) = options.pop().context("NO_VARIANT")?;
        selected.insert(map_role, (index, name));
    }
    let mut files = Tree::new();
    let mut pending = Vec::new();
    for (map_role, (index, name)) in selected {
        let mut member = archive.by_index(index).context("ARCHIVE")?;
        let expected = member.size();
        let mut output = tempfile::NamedTempFile::new_in(output_dir)?;
        // One extra byte forces a read through EOF, including ZIP CRC validation.
        let size = std::io::copy(&mut member.by_ref().take(expected + 1), &mut output)
            .with_context(|| format!("ARCHIVE {name}"))?;
        ensure!(size == expected, "ARCHIVE incorrect length for {name}");
        pending.push((output, output_dir.join(map_role)));
        files.insert(map_role.to_owned(), name);
    }
    for (output, destination) in pending {
        output.persist_noclobber(destination)?;
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Luma, Rgb};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn archive(path: &Path, entries: &[(&str, &[u8])]) {
        let mut writer = ZipWriter::new(File::create(path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }

    fn png(image: DynamicImage) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn unpack(path: &Path, out: &Path, axis: &str, roles: &[&str]) -> Result<Tree<String, String>> {
        let roles = roles.iter().map(|r| r.to_string()).collect::<Vec<_>>();
        extract(path, out, "Test", "1k", "png", axis, &roles, &[])
    }

    #[test]
    fn unsafe_windows_components_and_links_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let zip = root.path().join("bad.zip");
        for name in [
            "../escape",
            "/absolute",
            "C:/file",
            "dir\\escape",
            "a:stream",
            "dir/../escape",
            "CON.png",
            "LPT1.txt",
            "a/COM¹.png",
            "a. ",
            "dir//map",
        ] {
            archive(&zip, &[(name, b"data")]);
            assert!(expanded(&zip).is_err(), "{name}");
        }
        let mut writer = ZipWriter::new(File::create(&zip).unwrap());
        writer
            .add_symlink(
                "Test_1K-PNG_Color.png",
                "../outside",
                SimpleFileOptions::default(),
            )
            .unwrap();
        writer.finish().unwrap();
        assert!(expanded(&zip).is_err());
        assert!(!root.path().join("outside").exists());
    }

    #[test]
    fn duplicate_names_and_false_sizes_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let zip = root.path().join("bad.zip");
        archive(&zip, &[("file.png", b"a"), ("FILE.png", b"b")]);
        assert!(expanded(&zip).is_err());
        let mut bytes = fs::read(&zip).unwrap();
        for index in 0..bytes.len() - 8 {
            if &bytes[index..index + 8] == b"FILE.png" {
                bytes[index..index + 8].copy_from_slice(b"file.png");
            }
        }
        fs::write(&zip, bytes).unwrap();
        assert!(expanded(&zip).is_err());
        archive(&zip, &[("test.png", b"a")]);
        let mut bytes = fs::read(&zip).unwrap();
        let central = bytes.windows(4).position(|p| p == b"PK\x01\x02").unwrap();
        bytes[central + 24..central + 28].copy_from_slice(&((MAX_MEMBER + 1) as u32).to_le_bytes());
        fs::write(&zip, bytes).unwrap();
        assert!(expanded(&zip).is_err());
        fs::write(&zip, b"truncated").unwrap();
        assert!(expanded(&zip).is_err());
    }

    #[test]
    fn crc_failure_leaves_no_selected_files() {
        let root = tempfile::tempdir().unwrap();
        let zip = root.path().join("bad.zip");
        let out = dir(&root.path().join("out")).unwrap();
        archive(
            &zip,
            &[
                ("Test_1K-PNG_Color.png", b"first"),
                ("Test_1K-PNG_Roughness.png", b"second"),
            ],
        );
        let mut bytes = fs::read(&zip).unwrap();
        let position = bytes.windows(6).position(|p| p == b"second").unwrap();
        bytes[position] ^= 1;
        fs::write(&zip, bytes).unwrap();
        assert!(unpack(&zip, &out, "gl", &["base_color", "roughness"]).is_err());
        assert_eq!(fs::read_dir(out).unwrap().count(), 0);
    }

    #[test]
    fn selects_only_requested_maps_and_preserves_input_precision() {
        let root = tempfile::tempdir().unwrap();
        let zip = root.path().join("maps.zip");
        let height = png(ImageBuffer::from_pixel(2, 1, Luma([40001_u16])).into());
        let normal_gl = png(ImageBuffer::from_pixel(4, 2, Rgb([120_u8, 24, 240])).into());
        let normal_dx = png(ImageBuffer::from_pixel(4, 2, Rgb([120_u8, 231, 240])).into());
        let arm = png(ImageBuffer::from_pixel(4, 2, Rgb([1_u8, 2, 3])).into());
        archive(
            &zip,
            &[
                ("Test_1K-PNG_NormalGL.png", &normal_gl),
                ("Test_1K-PNG_NormalDX.png", &normal_dx),
                ("Test_1K-PNG_Displacement.png", &height),
                ("Test_1K-PNG_ARM.png", &arm),
                ("Test_1K-PNG_Roughness.png", &height),
                ("Test_1K-PNG.blend", b"ignored"),
                ("Other_1K-PNG_Color.png", b"ignored"),
                ("Test_4K-PNG_Color.png", b"ignored"),
            ],
        );
        let out = dir(&root.path().join("out")).unwrap();
        let roles = [
            "normal",
            "height",
            "roughness",
            "arm",
            "metallic",
            "base_color",
        ];
        assert!(unpack(&zip, &out, "native", &roles).is_err());
        let names = unpack(&zip, &out, "gl", &roles).unwrap();
        assert_eq!(names.len(), 4);
        assert_eq!(fs::read(out.join("normal")).unwrap(), normal_gl);
        let coverage = json!({"width_m": 2, "height_m": 1});
        let normal = inspect(&out.join("normal"), "normal", "gl", &coverage).unwrap();
        assert_eq!(normal["normal_y"], "gl");
        assert_eq!(normal["pixels_per_meter"], json!({"x":2.0,"y":2.0}));
        let map = inspect(&out.join("height"), "height", "gl", &V::Null).unwrap();
        assert_eq!(map["bit_depth"], 16);
        assert_eq!(map["width"], 2);
        assert_eq!(map["pixels_per_meter"]["x"], V::Null);
        assert_eq!(map["sha256"], sha(&height));
        assert_eq!(fs::read(out.join("height")).unwrap(), height);
        let packed = inspect(&out.join("arm"), "arm", "gl", &V::Null).unwrap();
        assert_eq!(
            packed["packing"],
            json!({"R":"ao","G":"roughness","B":"metallic"})
        );
        let dx = dir(&root.path().join("dx")).unwrap();
        unpack(&zip, &dx, "dx", &["normal"]).unwrap();
        assert_eq!(fs::read(dx.join("normal")).unwrap(), normal_dx);
        assert_eq!(
            inspect(&dx.join("normal"), "normal", "dx", &V::Null).unwrap()["normal_y"],
            "dx"
        );
    }

    #[test]
    fn malformed_or_unsupported_images_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("image.png");
        fs::write(&path, b"not pixels").unwrap();
        assert!(inspect(&path, "height", "gl", &V::Null).is_err());
        let gray = png(ImageBuffer::from_pixel(2, 1, Luma([12_u8])).into());
        fs::write(&path, &gray).unwrap();
        assert!(inspect(&path, "normal", "gl", &V::Null).is_err());
        fs::write(&path, &gray[..32]).unwrap();
        assert!(inspect(&path, "height", "gl", &V::Null).is_err());
        assert_eq!(role("Bump"), Some("bump"));
        assert_eq!(role("Glossiness"), Some("glossiness"));
        assert_eq!(role("Specular"), Some("specular"));
    }

    #[test]
    fn archive_rejects_unsupported_compression() {
        let root = tempfile::tempdir().unwrap();
        let zip = root.path().join("bad.zip");
        archive(&zip, &[("Test_1K-PNG_Color.png", b"data")]);
        let mut bytes = fs::read(&zip).unwrap();
        let central = bytes.windows(4).position(|p| p == b"PK\x01\x02").unwrap();
        bytes[8..10].copy_from_slice(&99_u16.to_le_bytes());
        bytes[central + 10..central + 12].copy_from_slice(&99_u16.to_le_bytes());
        fs::write(&zip, bytes).unwrap();
        assert!(expanded(&zip).is_err());
    }

    #[test]
    fn ambiguous_normals_require_an_explicit_member() {
        let root = tempfile::tempdir().unwrap();
        let zip = root.path().join("normals.zip");
        let gl = "Test_1K-PNG_NormalGL.png";
        let dx = "Test_1K-PNG_NormalDX.png";
        archive(&zip, &[(gl, b"gl"), (dx, b"dx")]);
        let names = extract(
            &zip,
            root.path(),
            "Test",
            "1k",
            "png",
            "native",
            &["normal".to_owned()],
            &[format!("normal={dx}")],
        )
        .unwrap();
        assert_eq!(names["normal"], dx);
        assert_eq!(member_axis(dx), "dx");
        assert_eq!(member_axis(gl), "gl");
        assert_eq!(member_axis("NormalDX_1K-PNG_Normal.png"), "");
        assert_eq!(fs::read(root.path().join("normal")).unwrap(), b"dx");
    }

    #[test]
    fn exr_float_precision_and_unknown_color_are_preserved() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("float.exr");
        let rgb = ImageBuffer::from_pixel(2, 1, Rgb([1.25_f32, 0.125, -0.5]));
        DynamicImage::ImageRgb32F(rgb).save(&path).unwrap();
        let result = inspect(&path, "base_color", "gl", &V::Null).unwrap();
        assert_eq!(result["sample_type"], "float");
        assert_eq!(result["bits_per_channel"], 32);
        assert_eq!(result["color_space"], "unknown");
    }
}
