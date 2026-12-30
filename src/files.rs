//! Public download variants and companion files supplied by the providers.
//! Download URLs stay in memory. Plans only need the stable file identifiers.
use super::*;
use reqwest::Url;

#[derive(Default)]
struct Inventory {
    entries: Tree<String, V>,
    urls: Tree<String, String>,
}

fn public_file(raw: &V) -> bool {
    ![
        "restricted",
        "private",
        "premium",
        "requiresAuth",
        "supporterOnly",
    ]
    .iter()
    .any(|key| raw[*key] == true)
        && raw["public"] != false
        && raw["available"] != false
}

fn filename(source: &str, raw: &V) -> Result<String> {
    let mut url = Url::parse(s(&raw["url"])).context("PROTOCOL invalid download URL")?;
    if source == "ambientcg"
        && let Some((_, name)) = url.query_pairs().find(|(key, _)| key == "file")
    {
        return Ok(name.into_owned());
    }
    let leaf = url
        .path_segments()
        .and_then(Iterator::last)
        .filter(|part| !part.is_empty())
        .context("PROTOCOL missing filename")?;
    // URL path components use percent escapes. A plus sign is literal in a path.
    let escaped = leaf.replace('+', "%2B").replace('&', "%26");
    url.set_query(Some(&format!("name={escaped}")));
    let (_, name) = url
        .query_pairs()
        .next()
        .context("PROTOCOL empty filename")?;
    Ok(name.into_owned())
}

fn safe_path(path: &str) -> bool {
    path.split('/').all(safe)
}

fn resolution(label: &str) -> Option<String> {
    let label = label.to_ascii_lowercase();
    let digits = label.strip_suffix('k')?;
    (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())).then_some(label)
}

impl Inventory {
    fn add(
        &mut self,
        source: &str,
        raw: &V,
        semantic: &str,
        resolution: &str,
        path: &str,
        dependencies: Vec<String>,
    ) -> Result<String> {
        ensure!(safe_path(path), "PROTOCOL unsafe download path");
        let name = path
            .rsplit('/')
            .next()
            .context("PROTOCOL missing filename")?;
        let format = name
            .rsplit_once('.')
            .map_or("", |(_, extension)| extension)
            .to_ascii_lowercase();
        let id = sha(json!([source, semantic, resolution, format, path]).to_string());
        let item = json!({
            "file_id": id,
            "name": name,
            "format": format,
            "resolution": resolution,
            "semantic": semantic,
            "size": raw["size"],
            "md5": raw["md5"],
            "relative_path": path,
            "dependencies": dependencies
        });
        if let Some(previous) = self.entries.get(&id) {
            ensure!(
                *previous == item,
                "PROTOCOL conflicting metadata for {path}"
            );
        } else {
            self.urls.insert(id.clone(), s(&raw["url"]).to_owned());
            self.entries.insert(id.clone(), item);
        }
        Ok(id)
    }

    fn ambientcg(&mut self, asset: &V) -> Result<()> {
        if !public_file(asset) {
            return Ok(());
        }
        for raw in list(&asset["downloads"]) {
            if !public_file(raw) || s(&raw["url"]).is_empty() {
                continue;
            }
            let label = s(&raw["attributes"]);
            let res = label.split('-').find_map(resolution);
            let name = filename("ambientcg", raw)?;
            ensure!(!name.contains('/'), "PROTOCOL unsafe ambientCG filename");
            self.add(
                "ambientcg",
                raw,
                label,
                res.as_deref().unwrap_or("original"),
                &name,
                vec![],
            )?;
        }
        Ok(())
    }

    // Some Poly Haven MaterialX files reference the EXR roughness map even
    // when the include list declares only JPEG. Keep both published maps.
    fn materialx_companions(&mut self) -> Result<()> {
        for (root_id, root) in self.entries.clone() {
            if root["format"] != "mtlx" {
                continue;
            }
            for dep in list(&root["dependencies"]) {
                let relative = s(&self.entries[s(dep)]["relative_path"]);
                if !relative.contains("_rough_") || !relative.ends_with(".jpg") {
                    continue;
                }
                let path = format!("{}.exr", relative.trim_end_matches(".jpg"));
                let name = path.rsplit('/').next().unwrap_or_default();
                let Some((id, item)) = self
                    .entries
                    .iter()
                    .find(|(_, f)| f["name"] == name && f["semantic"] != "include")
                else {
                    continue;
                };
                let raw = json!({"url":self.urls[id],"size":item["size"],"md5":item["md5"]});
                let id = self.add("polyhaven", &raw, "include", "original", &path, vec![])?;
                if !list(&root["dependencies"]).contains(&json!(id)) {
                    let entry = self
                        .entries
                        .get_mut(&root_id)
                        .context("PROTOCOL missing MaterialX")?;
                    entry["dependencies"]
                        .as_array_mut()
                        .context("PROTOCOL missing dependency list")?
                        .push(json!(id));
                    entry["supplemental_dependencies"] = json!([id]);
                }
            }
        }
        Ok(())
    }

    fn polyhaven(&mut self, tree: &V, semantic: &str, res: &str) -> Result<()> {
        if !public_file(tree) {
            return Ok(());
        }
        if !s(&tree["url"]).is_empty() {
            let name = filename("polyhaven", tree)?;
            ensure!(!name.contains('/'), "PROTOCOL unsafe Poly Haven filename");
            self.poly_file(tree, semantic, res, &name)?;
        } else if let Some(children) = tree.as_object() {
            for (key, value) in children {
                if value.is_object() {
                    let group = if semantic.is_empty() { key } else { semantic };
                    let next = resolution(key);
                    self.polyhaven(value, group, next.as_deref().unwrap_or(res))?;
                }
            }
        }
        Ok(())
    }

    fn poly_file(&mut self, raw: &V, semantic: &str, res: &str, path: &str) -> Result<String> {
        let mut deps = Vec::new();
        if let Some(include) = raw.get("include").filter(|v| !v.is_null()) {
            let files = include
                .as_object()
                .context("PROTOCOL invalid Poly Haven include")?;
            for (relative, file) in files {
                ensure!(
                    public_file(file) && !s(&file["url"]).is_empty(),
                    "PROTOCOL missing dependency for {path}"
                );
                deps.push(self.poly_file(file, "include", "original", relative)?);
            }
        }
        self.add("polyhaven", raw, semantic, res, path, deps)
    }
}

pub(super) fn inventory(source: &str, raw: &V) -> Result<(Vec<V>, Tree<String, String>)> {
    let mut result = Inventory::default();
    match source {
        "ambientcg" => result.ambientcg(raw)?,
        "polyhaven" => {
            result.polyhaven(raw, "", "original")?;
            result.materialx_companions()?;
        }
        _ => bail!("BAD_KEY unknown provider"),
    }
    let mut files: Vec<_> = result.entries.into_values().collect();
    files.sort_by(|a, b| {
        let order = |v: &V| {
            (
                v["semantic"] == "include",
                s(&v["semantic"]).to_owned(),
                s(&v["resolution"]).to_owned(),
                s(&v["relative_path"]).to_owned(),
            )
        };
        order(a).cmp(&order(b))
    });
    Ok((files, result.urls))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_preserves_relative_paths_and_shared_dependencies() -> Result<()> {
        let texture = json!({"url":"https://dl.polyhaven.org/model/color.jpg?signature=test",
            "size": 20, "md5":"00000000000000000000000000000000"});
        let raw = json!({
            "gltf":{"1k":{"gltf":{"url":"https://dl.polyhaven.org/model/chair.gltf",
                "include":{"chair.bin":{"url":"https://dl.polyhaven.org/data.bin"},
                "textures/color.jpg":texture}}}},
            "blend":{"1k":{"blend":{"url":"https://dl.polyhaven.org/model/chair.blend",
                "include":{"textures/color.jpg":texture}}}},
            "tonemapped":{"url":"https://dl.polyhaven.org/preview.jpg"}
        });
        let (files, urls) = inventory("polyhaven", &raw)?;
        assert_eq!(files.len(), 5);
        assert_eq!(urls.len(), files.len());
        let find = |name: &str| files.iter().find(|v| v["name"] == name).unwrap();
        let shared = find("color.jpg");
        assert_eq!(shared["relative_path"], "textures/color.jpg");
        assert_eq!(
            find("chair.gltf")["dependencies"],
            json!([find("chair.bin")["file_id"], shared["file_id"]])
        );
        assert_eq!(
            find("chair.blend")["dependencies"],
            json!([shared["file_id"]])
        );
        assert_eq!(find("preview.jpg")["resolution"], "original");
        assert!(!json!(files).to_string().contains("signature"));
        let changed = raw
            .to_string()
            .replace("signature=test", "signature=renewed");
        let (other, _) = inventory("polyhaven", &serde_json::from_str(&changed)?)?;
        assert_eq!(other, files);
        Ok(())
    }

    #[test]
    fn ambientcg_variants_distinguish_formats_and_skip_restricted() -> Result<()> {
        let raw = json!({"downloads":[
            {"attributes":"2K","url":"https://ambientcg.com/get?file=Terrain005_2K.exr"},
            {"attributes":"2K","url":"https://ambientcg.com/get?file=Terrain005_2K.obj"},
            {"attributes":"LQ-1K-JPG","url":"https://ambientcg.com/get?file=Apple_LQ-1K-JPG.zip"},
            {"attributes":"COMPILED","url":"https://ambientcg.com/get?file=Wood_COMPILED.sbsar&token=restricted"},
            {"restricted":true,"url":"https://ambientcg.com/get?file=hidden.zip"}
        ]});
        let (files, urls) = inventory("ambientcg", &raw)?;
        assert_eq!(files.len(), 4);
        assert_eq!(urls.len(), 4);
        assert_eq!(files[0]["resolution"], "2k");
        assert_eq!(files[1]["resolution"], "2k");
        assert_ne!(files[0]["file_id"], files[1]["file_id"]);
        assert_eq!(files[2]["format"], "sbsar");
        assert_eq!(files[2]["resolution"], "original");
        assert_eq!(files[3]["resolution"], "1k");
        assert!(!json!(files).to_string().contains("token"));
        Ok(())
    }

    #[test]
    fn rejects_unsafe_includes() {
        for path in [
            "../bad.png",
            "C:/bad.png",
            "textures/CON.png",
            "textures\\bad.png",
            "/bad",
        ] {
            let tree = json!({"gltf":{"url":"https://dl.polyhaven.org/a.gltf",
                "include":{(path):{"url":"https://dl.polyhaven.org/tex.png"}}}});
            assert!(inventory("polyhaven", &tree).is_err());
        }
    }
}
