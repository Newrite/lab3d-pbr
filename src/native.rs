//! Byte-preserving downloads. Provider paths are restored only during staging.
use super::*;

pub(super) fn key_for(f: &V) -> &str {
    f["file_id"].as_str().unwrap_or_else(|| s(&f["name"]))
}
pub(super) fn valid(f: &V, role: &str) -> bool {
    let id = s(&f["file_id"]);
    let ext = s(&f["format"]);
    id.len() == 64
        && id.bytes().all(|c| c.is_ascii_hexdigit())
        && role == format!("file_{id}")
        && !ext.is_empty()
        && ext.bytes().all(|c| c.is_ascii_alphanumeric())
        && s(&f["relative_path"]).split('/').all(safe)
}
pub(super) fn required_for(p: &V, sel: &Select) -> Vec<String> {
    if p["files"][0]["file_id"].is_string() {
        list(&p["files"])
            .iter()
            .map(|f| format!("file_{}", s(&f["file_id"])))
            .collect()
    } else {
        required(sel)
    }
}
fn default_file<'a>(items: &'a [V], sel: &Select) -> Result<&'a V> {
    let fmt = sel.format.to_ascii_lowercase();
    let res = sel.resolution.to_ascii_lowercase();
    let rank = |r: &str| r.trim_end_matches('k').parse::<u32>().unwrap_or_default();
    items
        .iter()
        .filter(|f| {
            f["semantic"] != "include"
                && (fmt == "auto"
                    || f["format"] == fmt
                    || s(&f["semantic"]).eq_ignore_ascii_case(&fmt))
        })
        .filter(|f| {
            f["resolution"] == res
                || f["resolution"] == "original"
                || (sel.allow_fallback && rank(s(&f["resolution"])) < rank(&res))
        })
        .min_by_key(|f| {
            let kind = match s(&f["format"]) {
                "gltf" | "sbsar" => 0,
                "zip" | "blend" => 1,
                _ => 2,
            };
            (
                kind,
                f["resolution"] != res,
                std::cmp::Reverse(rank(s(&f["resolution"]))),
                f["size"].as_u64().unwrap_or(u64::MAX),
            )
        })
        .context("NO_VARIANT see info and select a published --file")
}
pub(super) fn plan(info: &V, sel: &Select, card: V) -> Result<V> {
    ensure!(
        sel.maps.is_empty()
            && sel.optional.is_empty()
            && sel.choose.is_empty()
            && !(sel.all_files && (!sel.file.is_empty() || sel.no_dependencies)),
        "BAD_ARGUMENT conflicting original file selectors"
    );
    let items = list(&info["downloads"]);
    let index: Tree<_, _> = items.iter().map(|f| (key_for(f), f)).collect();
    let mut pending = vec![];
    if sel.all_files {
        pending.extend(index.keys().copied())
    } else if sel.file.is_empty() {
        pending.push(key_for(default_file(items, sel)?))
    } else {
        for name in &sel.file {
            let mut matches = items
                .iter()
                .filter(|f| f["file_id"] == *name || f["name"] == *name);
            let f = matches
                .next()
                .with_context(|| format!("NO_VARIANT unknown file {name}"))?;
            ensure!(
                matches.next().is_none(),
                "BAD_ARGUMENT ambiguous filename {name}, use file_id"
            );
            pending.push(key_for(f));
        }
    }
    let mut chosen = Tree::new();
    while let Some(id) = pending.pop() {
        let f = *index.get(id).context("NO_VARIANT missing companion")?;
        if chosen.insert(id, f).is_none() && !sel.no_dependencies {
            pending.extend(list(&f["dependencies"]).iter().map(s))
        }
    }
    ensure!(!chosen.is_empty(), "NO_VARIANT no public files");
    let mut paths = Set::new();
    let chosen_ids: Set<_> = chosen.keys().copied().collect();
    let mut resolutions = Set::new();
    let mut files = vec![];
    for (id, item) in chosen {
        let mut f = item.clone();
        if f["semantic"] != "include" {
            resolutions.insert(s(&item["resolution"]));
        }
        let path = s(&item["relative_path"]);
        if (f["semantic"] != "include"
            && items.iter().any(|other| {
                other["semantic"] == "include"
                    && other["relative_path"] == path
                    && chosen_ids.contains(key_for(other))
            }))
            || !paths.insert(path.to_lowercase())
        {
            f["relative_path"] = json!(format!("alternatives/{id}/{path}"));
        }
        if s(&f["format"]).is_empty() {
            f["format"] = json!("bin");
        }
        f["selected"] = json!([format!("file_{id}")]);
        files.push(f);
    }
    let res = match resolutions.len() {
        0 => "original",
        1 => resolutions.first().unwrap(),
        _ => "mixed",
    };
    let warnings = if sel.no_dependencies {
        vec!["Companions omitted by request"]
    } else {
        vec![]
    };
    let mut p = json!({"schema_version":1,"document":"plan","asset_key":info["asset_key"],"card":card,"requested":sel,"resolution":res,"files":files,"missing_optional":[],"warnings":warnings,"confidence":"declared","unpack_estimate":null});
    p["variant_id"] = json!(identity(&p));
    Ok(p)
}
pub(super) fn record(file: &Path, f: &V, r: &str) -> Result<V> {
    let bytes = file.metadata()?.len();
    ensure!(bytes > 0, "INTEGRITY empty file");
    Ok(
        json!({"role":r,"file_id":f["file_id"],"relative_path":f["relative_path"],"variant":f["name"],"original_name":f["name"],"semantic":f["semantic"],"format":f["format"],"bytes":bytes,"sha256":file_sha(file)?,"transfer_size":f["size"],"provider_md5":f["md5"],"path":format!("maps/{r}.{}",s(&f["format"]))}),
    )
}
