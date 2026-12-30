use super::*;
use font8x8::{BASIC_FONTS, UnicodeFonts};
use image::{DynamicImage, ImageReader, Rgb, RgbImage, imageops};
use std::io::Cursor;

const PH_ALL: &str = "https://api.polyhaven.com/assets?type=all";
const PH_KINDS: [&str; 3] = ["material", "hdri", "model"];
const PAGE_SIZE: usize = 500;
const TILE: u32 = 256;
const CAPTION: u32 = 48;
const MAX_PAGE: usize = 100;

fn ph_type(kind: &str) -> Option<&'static str> {
    match kind {
        "material" => Some("textures"),
        "hdri" => Some("hdris"),
        "model" => Some("models"),
        "all" => Some("all"),
        _ => None,
    }
}

fn matches_kind(item: &V, kind: &str) -> bool {
    kind == "all" || item["kind"] == kind
}

fn ac_url(query: &str, kind: &str, limit: usize, offset: usize) -> Result<String> {
    let mut url = reqwest::Url::parse(AC)?;
    let mut params = url.query_pairs_mut();
    if kind != "all" {
        params.append_pair("type", if kind == "model" { "3d-model" } else { kind });
    }
    if !query.is_empty() {
        params.append_pair("q", query);
    }
    params
        .append_pair("limit", &limit.to_string())
        .append_pair("offset", &offset.to_string())
        .append_pair("include", "title,type,url,tags,dimensions,thumbnails");
    drop(params);
    Ok(url.into())
}

fn ph_url(query: &str, limit: usize, asset_type: &str) -> Result<String> {
    let mut url = reqwest::Url::parse(&format!("{PH}/search"))?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("t", asset_type)
        .append_pair("limit", &limit.to_string());
    Ok(url.into())
}

fn compact_card(raw: &V) -> V {
    let mut item = json!({});
    for field in [
        "asset_key",
        "title",
        "kind",
        "source",
        "provider",
        "page_url",
        "license",
        "license_url",
        "tags",
        "categories",
        "dimensions",
        "coverage",
        "coverage_m",
        "thumbnail_url",
        "author",
        "authors",
        "files_hash",
        "stale",
    ] {
        if let Some(value) = raw.get(field) {
            item[field] = value.clone();
        }
    }
    item
}

fn matches_query(item: &V, query: &str) -> bool {
    let mut text = format!("{} {}", s(&item["asset_key"]), s(&item["title"]));
    for field in ["tags", "categories"] {
        for tag in list(&item[field]) {
            text.push(' ');
            text.push_str(s(tag));
        }
    }
    let text = text.to_lowercase().replace(['_', '-'], " ");
    query.split_whitespace().all(|word| text.contains(word))
}

fn checked_card(source: &str, id: &str, raw: &V) -> Result<V> {
    let asset_key = format!("{source}:{id}");
    key(&asset_key).context("PROTOCOL invalid asset ID")?;
    let mut item = card(source, id, raw)?;
    item["asset_key"] = json!(asset_key);
    item["source"] = json!(source);

    item["provider"] = json!(if source == "polyhaven" {
        "Poly Haven"
    } else {
        "ambientCG"
    });
    if let Some(categories) = raw.get("categories") {
        item["categories"] = categories.clone();
    }
    Ok(compact_card(&item))
}

fn ph_catalog(raw: &V) -> Result<Vec<V>> {
    let entries = raw
        .as_object()
        .context("PROTOCOL expected Poly Haven catalog")?;
    entries
        .iter()
        .filter(|(_, row)| matches!(row["type"].as_u64(), Some(0..=2)))
        .map(|(id, row)| checked_card("polyhaven", id, row))
        .collect()
}

fn ac_page(raw: &V, kind: &str) -> Result<Vec<V>> {
    let entries = raw["assets"]
        .as_array()
        .context("PROTOCOL expected ambientCG assets")?;
    entries
        .iter()
        .map(|row| {
            let item = checked_card("ambientcg", s(&row["id"]), row)?;
            ensure!(
                !s(&row["type"]).is_empty() && matches_kind(&item, kind),
                "PROTOCOL unexpected ambientCG asset type {}",
                row["type"]
            );
            Ok(item)
        })
        .collect()
}

#[derive(Default)]
struct Pages {
    seen: Set<String>,
    items: Vec<V>,
}

impl Pages {
    // A provider can return the same page even when the offset changes.
    fn append(&mut self, page: Vec<V>) -> bool {
        let start = self.items.len();
        for row in page {
            if self.seen.insert(s(&row["asset_key"]).to_string()) {
                self.items.push(row);
            }
        }
        self.items.len() > start
    }
}

fn merge(streams: Vec<Vec<V>>, offset: usize, limit: usize) -> Vec<V> {
    let mut streams: Vec<_> = streams.into_iter().map(Vec::into_iter).collect();
    let mut seen = Set::new();
    let mut result = Vec::new();
    loop {
        let mut progressed = false;
        for stream in &mut streams {
            if let Some(row) = stream.next() {
                progressed = true;
                if seen.insert(s(&row["asset_key"]).to_owned()) && seen.len() > offset {
                    result.push(row);
                    if result.len() == limit {
                        return result;
                    }
                }
            }
        }
        if !progressed {
            return result;
        }
    }
}

fn decorate_from(item: &mut V, local: &[(P, V)], library: &Path) {
    let mut saved = false;
    let mut cached = false;
    let mut versions = Vec::new();
    for (path, manifest) in local {
        if manifest["asset_key"] != item["asset_key"] {
            continue;
        }
        let permanent = path.starts_with(library);
        saved |= permanent;
        cached |= !permanent;
        versions.push(json!({
            "snapshot":manifest["snapshot"],
            "resolution":manifest["resolution"],
            "storage":if permanent { "library" } else { "cache" },
            "ephemeral":!permanent,
            "roles":list(&manifest["maps"]).iter().map(|m| &m["role"]).collect::<Vec<_>>(),
        }));
    }
    item["saved"] = json!(saved);
    item["cached"] = json!(cached);
    item["versions"] = json!(versions);
    item["preview_path"] = V::Null;
}

fn local_cards(local: &[(P, V)], library: &Path, saved_only: bool) -> Vec<V> {
    let mut cards = Tree::new();
    for (path, manifest) in local {
        let permanent = path.starts_with(library);
        if saved_only && !permanent {
            continue;
        }
        let k = s(&manifest["asset_key"]);
        if permanent || !cards.contains_key(k) {
            cards.insert(k, compact_card(manifest));
        }
    }
    cards.into_values().collect()
}

impl App {
    pub(super) fn decorate(&self, item: &mut V) {
        decorate_from(item, &self.local(), &self.lib);
    }

    fn ac_search(
        &mut self,
        query: &str,
        kind: &str,
        count: usize,
        refresh: bool,
    ) -> Result<Vec<V>> {
        let mut pages = Pages::default();
        let limit = count.min(PAGE_SIZE);
        let mut offset = 0;
        while pages.items.len() < count {
            let raw = self.meta(&ac_url(query, kind, limit, offset)?, refresh)?;
            let page = ac_page(&raw, kind)?;
            let size = page.len();
            if size == 0 {
                break;
            }
            if !pages.append(page) {
                self.warnings
                    .push("ambientCG repeated a page. Pagination stopped.".into());
                break;
            }
            offset += size;
            if raw.get("nextPageHttp").is_some_and(V::is_null)
                || raw["totalResults"]
                    .as_u64()
                    .is_some_and(|total| offset as u64 >= total)
                || (size < limit && raw.get("nextPageHttp").is_none())
            {
                break;
            }
        }
        Ok(pages.items)
    }

    fn ph_search(&mut self, query: &str, count: usize, kind: &str) -> Result<Vec<V>> {
        let asset_type = ph_type(kind).context("NO_VARIANT unsupported Poly Haven kind")?;
        let catalog_url = format!("{PH}/assets?type={asset_type}");
        if query.is_empty() {
            let catalog = self.meta(&catalog_url, false)?;
            return Ok(ph_catalog(&catalog)?
                .into_iter()
                .filter(|item| matches_kind(item, kind))
                .take(count)
                .collect());
        }
        let raw = self.meta(&ph_url(query, count, asset_type)?, false)?;
        let hits = raw["results"]
            .as_array()
            .context("PROTOCOL expected Poly Haven results")?;
        if hits.is_empty() {
            return Ok(Vec::new());
        }
        let catalog = self.meta(&catalog_url, false);
        if let Err(error) = &catalog {
            self.warnings.push(format!(
                "Poly Haven catalog unavailable, using individual metadata. {error:#}"
            ));
        }
        let mut items = Vec::new();
        for hit in hits.iter().take(count) {
            let id = s(&hit["slug"]);
            key(&format!("polyhaven:{id}")).context("PROTOCOL invalid Poly Haven slug")?;
            let metadata = catalog.as_ref().ok().and_then(|v| v.get(id));
            let row = if let Some(metadata) = metadata {
                checked_card("polyhaven", id, metadata)
            } else {
                self.meta(&format!("{PH}/info/{id}"), false)
                    .and_then(|v| checked_card("polyhaven", id, &v))
            };
            match row {
                Ok(mut card) if matches_kind(&card, kind) => {
                    card["score"] = hit["score"].clone();
                    items.push(card);
                }
                Ok(_) => self
                    .warnings
                    .push(format!("Poly Haven returned an unexpected kind for {id}")),
                Err(error) => {
                    let mut issue = issue(&format!("{error:#}")).1;
                    issue["asset_key"] = json!(format!("polyhaven:{id}"));
                    self.errors.push(issue);
                }
            }
        }
        Ok(items)
    }

    fn fallback(&self, source: &str, query: &str, kind: &str) -> Vec<V> {
        let rows = if source == "polyhaven" {
            let all = self
                .cached_meta(PH_ALL)
                .and_then(|v| ph_catalog(&v).ok())
                .unwrap_or_default();
            if all.is_empty() {
                // Older caches hold separate provider catalogs for each asset type.
                PH_KINDS
                    .iter()
                    .filter(|k| kind == "all" || kind == **k)
                    .filter_map(|k| self.cached_meta(&format!("{PH}/assets?type={}", ph_type(k)?)))
                    .filter_map(|v| ph_catalog(&v).ok())
                    .flatten()
                    .collect()
            } else {
                all
            }
        } else {
            self.cached_meta("index")
                .map(|v| list(&v["ambientcg"]).to_vec())
                .unwrap_or_default()
        };
        rows.into_iter()
            .filter(|item| matches_kind(item, kind) && matches_query(item, query))
            .collect()
    }

    pub(super) fn catalog(&mut self, update: bool) -> Result<V> {
        let local = self.local();
        let mut index = self.cached_meta("index").unwrap_or_else(|| json!({}));
        index["local"] = json!(local_cards(&local, &self.lib, false));
        index["rebuilt_at"] = json!(now());
        let mut counts = json!({"local":list(&index["local"]).len()});
        if update {
            ensure!(
                !self.offline,
                "OFFLINE_MISS catalog update requires network access"
            );
            let ph = self.meta(PH_ALL, true).and_then(|v| ph_catalog(&v));
            let ac = self.ac_search("", "all", 50000, true);
            for (provider, result) in [("polyhaven", ph), ("ambientcg", ac)] {
                match result {
                    Ok(rows) => {
                        counts[provider] = json!(rows.len());
                        if provider == "ambientcg" {
                            index["ambientcg"] = json!(rows);
                            index["ambientcg_updated_at"] = json!(now());
                        }
                    }
                    Err(error) => {
                        let mut problem = issue(&format!("{error:#}")).1;
                        problem["source"] = json!(provider);
                        self.errors.push(problem);
                    }
                }
            }
        }
        self.put_meta("index", &index)?;
        Ok(
            json!({"counts":counts,"updated":update,"snapshots":local.len(),"rebuilt_at":index["rebuilt_at"]}),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn search(
        &mut self,
        query: &str,
        sources: Vec<String>,
        saved_only: bool,
        limit: usize,
        offset: usize,
        sheet: Option<P>,
        kind: &str,
    ) -> Result<V> {
        let q = query.trim().to_lowercase();
        let kind = if kind == "3d-model" { "model" } else { kind };
        ensure!(
            !q.is_empty() && q.chars().count() <= 100,
            "BAD_ARGUMENT query must contain 1 to 100 characters"
        );
        ensure!(
            (1..=MAX_PAGE).contains(&limit) && offset <= 10000,
            "BAD_ARGUMENT use limit 1..100 and offset 0..10000"
        );
        if let Some(path) = &sheet {
            check_png(path)?;
        }
        let q = if q == "*" { "" } else { q.as_str() };
        let local: Vec<_> = self
            .local()
            .into_iter()
            .filter(|(_, v)| matches_kind(v, kind))
            .collect();
        let cards = local_cards(&local, &self.lib, saved_only);
        let mut streams = Vec::new();
        let mut coverage = json!({"local":{"assets":cards.len(),"snapshots":local.len()}});
        let include_local = saved_only || sources.iter().any(|source| source == "local");
        if include_local {
            streams.push(
                cards
                    .iter()
                    .filter(|item| matches_query(item, q))
                    .cloned()
                    .collect(),
            );
        }
        let count = offset + limit;
        let mut failures = Vec::new();
        // A completed local search is a valid result even when its page is empty.
        let mut success = include_local;
        let first_warning = self.warnings.len();
        let mut seen = Set::new();
        for source in sources
            .iter()
            .filter(|name| !saved_only && *name != "local")
        {
            if source == "polyhaven" && ph_type(kind).is_none() {
                ensure!(
                    sources.iter().any(|name| name != "polyhaven"),
                    "NO_VARIANT Poly Haven has no {kind} catalog"
                );
                continue;
            }
            if !seen.insert(source) {
                continue;
            }
            let response = match source.as_str() {
                "polyhaven" => self.ph_search(q, count, kind),
                "ambientcg" => self.ac_search(q, kind, count, false),
                _ => bail!("BAD_ARGUMENT unknown source"),
            };
            let (mut rows, mode) = match response {
                Ok(rows) => {
                    success = true;
                    (
                        rows,
                        if self.offline {
                            "cached_search"
                        } else {
                            "provider_search"
                        },
                    )
                }
                Err(error) => {
                    let fallback = self.fallback(source, q, kind);
                    if self.offline && format!("{error:#}").contains("OFFLINE_MISS") {
                        self.warnings.push(format!("{source} has no cached search for this query. Using available local metadata."));
                        if !fallback.is_empty() {
                            success = true;
                        }
                    } else {
                        failures.push((source, error));
                    }
                    (fallback, "local_fallback")
                }
            };
            if mode == "local_fallback" && !include_local {
                rows.extend(
                    cards
                        .iter()
                        .filter(|item| item["source"] == *source && matches_query(item, q))
                        .cloned(),
                );
            }
            coverage[source] = json!({"mode":mode,"matches":rows.len()});
            streams.push(rows);
        }
        success |= streams.iter().any(|rows| !rows.is_empty());
        if !success && !failures.is_empty() {
            return Err(failures.remove(0).1);
        }
        if !success && self.offline {
            bail!("OFFLINE_MISS no cached search or local catalog for {query}");
        }
        for (source, error) in failures {
            let mut problem = issue(&format!("{error:#}")).1;
            problem["source"] = json!(source);
            self.errors.push(problem);
        }
        let mut items = merge(streams, offset, limit);
        for (i, item) in items.iter_mut().enumerate() {
            decorate_from(item, &local, &self.lib);
            item["index"] = json!(i + 1);
        }
        if items.is_empty() && q.contains(' ') {
            self.warnings
                .push("No results. Try a broader query with fewer words.".into());
        }
        let stale = self.warnings[first_warning..]
            .iter()
            .any(|warning| warning.contains("stale=true"));
        let mut result = json!({
            "query":query,"kind":kind,"time_utc":now(),"limit":limit,"offset":offset,
            "sources":sources,"saved_only":saved_only,"coverage":coverage,"items":items,"stale":stale,
        });
        if let Some(path) = sheet {
            self.sheet(&mut result, &path, &local, saved_only || seen.is_empty())?;
        }
        Ok(result)
    }
}
fn check_png(path: &Path) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png")),
        "BAD_ARGUMENT preview and sheet filenames must end in .png"
    );
    Ok(())
}

fn png(image: &RgbImage) -> Result<Vec<u8>> {
    let mut buffer = Cursor::new(Vec::new());
    image.write_to(&mut buffer, image::ImageFormat::Png)?;
    Ok(buffer.into_inner())
}

fn decode_preview(bytes: &[u8], local: bool) -> Result<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    let edge = if local { 16384 } else { 4096 };
    limits.max_image_width = Some(edge);
    limits.max_image_height = Some(edge);
    limits.max_alloc = Some(if local { 512 * M } else { 64 * M });
    reader.limits(limits);
    Ok(reader.decode()?)
}

fn local_preview(item: &V, local: &[(P, V)], library: &Path) -> Result<DynamicImage> {
    let mut candidates = local
        .iter()
        .filter(|(_, manifest)| manifest["asset_key"] == item["asset_key"])
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(path, _)| !path.starts_with(library));
    for (path, manifest) in candidates {
        let maps = list(&manifest["maps"]);
        let images = maps.iter().filter(|map| {
            if map["role"] != "file" && !s(&map["role"]).starts_with("file_") {
                return true;
            }
            // Avoid reading a scene or archive into memory merely to draw its tile.
            matches!(
                image::ImageFormat::from_path(s(&map["path"])),
                Ok(image::ImageFormat::Png
                    | image::ImageFormat::Jpeg
                    | image::ImageFormat::WebP
                    | image::ImageFormat::Hdr
                    | image::ImageFormat::OpenExr)
            )
        });
        for map in images
            .clone()
            .filter(|m| m["role"] == "base_color")
            .chain(images.filter(|m| m["role"] != "base_color"))
        {
            let rel = s(&map["path"]);
            ensure!(rel.split('/').all(safe), "INTEGRITY invalid local map path");
            let file = path.join(rel);
            ensure!(
                file.canonicalize()?.starts_with(path.canonicalize()?),
                "INTEGRITY unsafe map path"
            );
            if file.metadata()?.len() > 512 * M {
                continue;
            }
            let bytes = fs::read(file)?;
            ensure!(sha(&bytes) == s(&map["sha256"]), "INTEGRITY local map hash");
            if let Ok(image) = decode_preview(&bytes, true) {
                return Ok(image);
            }
        }
    }
    bail!("No local preview or source map")
}

fn label(image: &mut RgbImage, x: u32, y: u32, text: &str, scale: u32, color: Rgb<u8>) {
    for (index, ch) in text.chars().enumerate() {
        let left = x + index as u32 * 8 * scale;
        if left + 8 * scale > image.width() {
            break;
        }
        let Some(glyph) = BASIC_FONTS.get(ch) else {
            continue;
        };
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..8 {
                if bits & (1 << column) == 0 {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        image.put_pixel(
                            left + column * scale + dx,
                            y + row as u32 * scale + dy,
                            color,
                        );
                    }
                }
            }
        }
    }
}

const BACKGROUND: Rgb<u8> = Rgb([27, 31, 37]);

fn flatten(sample: &DynamicImage) -> RgbImage {
    if !sample.color().has_alpha() {
        return sample.to_rgb8();
    }
    let mut canvas = RgbImage::from_pixel(sample.width(), sample.height(), BACKGROUND);
    for (dst, pixel) in canvas.pixels_mut().zip(sample.to_rgba8().pixels()) {
        let alpha = u32::from(pixel[3]);
        for channel in 0..3 {
            let foreground = u32::from(pixel[channel]);
            let background = u32::from(BACKGROUND[channel]);
            dst[channel] = ((foreground * alpha + background * (255 - alpha) + 127) / 255) as u8;
        }
    }
    canvas
}

fn tile(item: &V, image: Option<&DynamicImage>) -> RgbImage {
    let mut output = RgbImage::from_pixel(TILE, TILE + CAPTION, BACKGROUND);
    let white = Rgb([242, 245, 249]);
    let muted = Rgb([183, 199, 212]);
    if let Some(image) = image {
        let sample = flatten(&image.thumbnail(TILE, TILE));
        let x = (TILE - sample.width()) / 2;
        let y = (TILE - sample.height()) / 2;
        imageops::replace(&mut output, &sample, x.into(), y.into());
    } else {
        label(&mut output, 16, 120, "No preview", 2, muted);
    }
    let provider = s(&item["provider"]);
    let title = format!("{:02} {}", item["index"].as_u64().unwrap_or(1), provider);
    label(&mut output, 8, TILE + 6, &title, 2, white);
    let id = s(&item["asset_key"])
        .split_once(':')
        .map_or("", |(_, id)| id);
    for (row, chunk) in id.as_bytes().chunks(30).take(2).enumerate() {
        label(
            &mut output,
            8,
            TILE + 26 + row as u32 * 10,
            &String::from_utf8_lossy(chunk),
            1,
            muted,
        );
    }
    output
}

impl App {
    fn load_preview(
        &mut self,
        item: &mut V,
        local: &[(P, V)],
        local_only: bool,
    ) -> Option<DynamicImage> {
        let url = s(&item["preview_url"]);
        let url = if url.is_empty() {
            s(&item["thumbnail_url"])
        } else {
            url
        };
        let primary = if (local_only && !self.offline) || url.is_empty() {
            Err(anyhow::anyhow!("No provider thumbnail"))
        } else {
            self.thumb(url)
                .and_then(|path| decode_preview(&fs::read(path)?, false))
        };
        let (image, origin) = match primary {
            Ok(image) => (image, "provider_thumbnail"),
            Err(error) => match (|| {
                for (d, v) in local {
                    if v["asset_key"] == item["asset_key"] && d.starts_with(&self.cache) {
                        self.hold(d)?;
                    }
                }
                local_preview(item, local, &self.lib)
            })() {
                Ok(image) => (image, "local_map"),
                Err(local_error) => {
                    self.warnings.push(format!(
                        "{} preview unavailable. {error:#}. {local_error:#}",
                        s(&item["asset_key"])
                    ));
                    item["preview_status"] = json!("placeholder");
                    return None;
                }
            },
        };
        item["preview_status"] = json!(origin);
        item["preview_dimensions"] = json!([image.width(), image.height()]);
        Some(image)
    }

    pub(super) fn preview(
        &mut self,
        item: &mut V,
        path: Option<&Path>,
    ) -> Result<Option<DynamicImage>> {
        if let Some(path) = path {
            check_png(path)?;
        }
        let local = self.local();
        let image = self.load_preview(item, &local, false);
        if let Some(path) = path {
            let sample = image.as_ref().map_or_else(
                || tile(item, None),
                |image| {
                    if image.width().max(image.height()) > 2048 {
                        flatten(&image.thumbnail(2048, 2048))
                    } else {
                        flatten(image)
                    }
                },
            );
            atomic(path, &png(&sample)?, false)?;
            item["preview_path"] = json!(abs(path)?);
            item["preview_output_dimensions"] = json!([sample.width(), sample.height()]);
        }
        Ok(image)
    }

    fn sheet(
        &mut self,
        result: &mut V,
        path: &Path,
        local: &[(P, V)],
        local_only: bool,
    ) -> Result<()> {
        let path = abs(path)?;
        let sidecar = path.with_extension("json");
        ensure!(
            !path.exists() && !sidecar.exists(),
            "CONFLICT choose a new sheet filename"
        );
        let preview_dir = path.with_extension("previews");
        let items = result["items"]
            .as_array_mut()
            .context("PROTOCOL missing search items")?;
        let columns = items.len().clamp(1, 4) as u32;
        let rows = items.len().max(1).div_ceil(4) as u32;
        let mut canvas =
            RgbImage::from_pixel(columns * TILE, rows * (TILE + CAPTION), Rgb([18, 22, 27]));
        if items.is_empty() {
            label(&mut canvas, 16, 120, "No results", 2, Rgb([242, 245, 249]));
        }
        for (i, item) in items.iter_mut().enumerate() {
            let image = self.load_preview(item, local, local_only);
            let tile = tile(item, image.as_ref());
            let x = i as u32 % columns * TILE;
            let y = i as u32 / columns * (TILE + CAPTION);
            imageops::replace(&mut canvas, &tile, x.into(), y.into());
            let sample = preview_dir.join(format!("{:03}.png", i + 1));
            atomic(&sample, &png(&tile)?, false)?;
            item["preview_path"] = json!(sample);
            item["sheet_bounds"] = json!([x, y, TILE, TILE + CAPTION]);
        }
        result["sheet"] = json!(path);
        result["sheet_json"] = json!(sidecar);
        let mut portable = result.clone();
        let parent = sidecar.parent().context("BAD_PATH")?;
        portable["sheet"] = json!(path.strip_prefix(parent)?);
        portable["sheet_json"] = json!(sidecar.strip_prefix(parent)?);
        for item in portable["items"]
            .as_array_mut()
            .context("PROTOCOL search items")?
        {
            let path = Path::new(s(&item["preview_path"]));
            item["preview_path"] = json!(path.strip_prefix(parent)?);
        }
        atomic(&path, &png(&canvas)?, false)?;
        write(&sidecar, &portable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_pixels_hide_rgb_and_partial_alpha_blends_with_background() {
        let sample = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(3, 1, |x, _| {
            image::Rgba([255, 0, 0, [0, 128, 255][x as usize]])
        }));
        let rendered = flatten(&sample);
        assert_eq!(*rendered.get_pixel(0, 0), BACKGROUND);
        assert_eq!(*rendered.get_pixel(1, 0), Rgb([141, 15, 18]));
        assert_eq!(*rendered.get_pixel(2, 0), Rgb([255, 0, 0]));
    }

    #[test]
    fn repeated_page_and_empty_page_stop_pagination() {
        let mut pages = Pages::default();
        let first = vec![json!({"asset_key":"ambientcg:Leather031"})];
        assert!(pages.append(first.clone()));
        assert!(!pages.append(first));
        assert!(!pages.append(Vec::new()));
        assert_eq!(pages.items.len(), 1);
    }

    #[test]
    fn mixed_page_keeps_source_order_and_deduplicates_keys() {
        let items = |keys: &[&str]| keys.iter().map(|k| json!({"asset_key":k})).collect();
        let streams = vec![
            items(&["ambientcg:Leather031"]),
            items(&["ambientcg:Leather031", "ambientcg:Leather032"]),
            items(&["polyhaven:leather", "polyhaven:cloth"]),
        ];
        let result = merge(streams, 1, 2);
        assert_eq!(result[0]["asset_key"], "polyhaven:leather");
        assert_eq!(result[1]["asset_key"], "ambientcg:Leather032");
    }

    #[test]
    fn query_encoding_and_empty_results() {
        let url = ac_url("black leather & cloth", "material", 16, 0).unwrap();
        assert!(url.contains("q=black+leather+%26+cloth"));
        assert!(ac_page(&json!({"assets":[]}), "all").unwrap().is_empty());
        assert!(ac_page(&json!({"error":"bad response"}), "all").is_err());
    }

    #[test]
    fn provider_filters_and_mixed_catalogs_preserve_asset_types() -> Result<()> {
        assert!(ac_url("", "model", 12, 0)?.contains("type=3d-model"));
        assert!(!ac_url("", "all", 12, 0)?.contains("type="));
        assert_eq!(ph_type("model"), Some("models"));
        assert_eq!(ph_type("decal"), None);
        assert!(ph_url("oak", 10, "all")?.contains("t=all"));
        let ac = json!({"assets":[{"id":"Apple","type":"3d-model"},{"id":"Paint","type":"decal"}]});
        let rows = ac_page(&ac, "all")?;
        assert_eq!(rows[0]["kind"], "model");
        assert_eq!(rows[1]["kind"], "decal");
        assert!(ac_page(&ac, "material").is_err());
        let ph = ph_catalog(&json!({"chair":{"type":2},"light":{"type":0},"wood":{"type":1}}))?;
        assert_eq!(ph.len(), 3);
        assert_eq!(ph[0]["kind"], "model");
        assert_eq!(ph[1]["kind"], "hdri");
        assert_eq!(ph[2]["kind"], "material");
        Ok(())
    }

    #[test]
    fn local_package_preview_ignores_archives_and_prefers_available_images() -> Result<()> {
        let root = tempfile::tempdir()?;
        let sample = png(&RgbImage::new(8, 4))?;
        fs::write(root.path().join("preview.png"), &sample)?;
        let manifest = json!({"asset_key":"ambientcg:Graph", "maps":[
            {"role":"file_001","path":"graph.zip"},
            {"role":"file_002","path":"preview.png","sha256":sha(&sample)}
        ]});
        let local = [(root.path().to_owned(), manifest)];
        let image = local_preview(&local[0].1, &local, root.path())?;
        assert_eq!((image.width(), image.height()), (8, 4));
        Ok(())
    }

    #[test]
    fn missing_thumbnail_keeps_number_and_key_in_sidecar() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::test(root.path());
        app.offline = true;
        let mut data = json!({"items":[
            {"index":1,"asset_key":"ambientcg:Leather031","provider":"ambientCG","thumbnail_url":"https://acg-media.struffelproductions.com/missing.png"},
            {"index":2,"asset_key":"polyhaven:brown_planks_03","provider":"Poly Haven"}
        ]});
        let path = root.path().join("sheet.png");
        app.sheet(&mut data, &path, &[], false).unwrap();
        let sidecar = read(path.with_extension("json")).unwrap();
        assert_eq!(sidecar["sheet"], "sheet.png");
        assert_eq!(sidecar["sheet_json"], "sheet.json");
        assert_eq!(sidecar["items"][0]["preview_status"], "placeholder");
        assert_eq!(sidecar["items"][0]["asset_key"], "ambientcg:Leather031");
        assert_eq!(sidecar["items"][1]["index"], 2);
        assert_eq!(
            sidecar["items"][1]["asset_key"],
            "polyhaven:brown_planks_03"
        );
        assert_eq!(image::open(path).unwrap().width(), TILE * 2);
        assert!(
            root.path()
                .join(s(&sidecar["items"][0]["preview_path"]))
                .exists()
        );
        assert_eq!(app.warnings.len(), 2);
    }
}
