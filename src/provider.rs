use super::*;
pub(super) const AC: &str = "https://ambientcg.com/api/v3/assets";
pub(super) const PH: &str = "https://api.polyhaven.com";
pub(super) fn card(source: &str, id: &str, r: &V) -> Result<V> {
    let k = format!("{source}:{id}");
    key(&k)?;
    let ph = source == "polyhaven";
    let d = &r["dimensions"];
    let (width, height, unit, scale) = if ph {
        (&d[0], &d[1], "mm", 1000.)
    } else {
        (&d["width"], &d["height"], "cm", 100.)
    };
    let meters = |v: &V| v.as_f64().filter(|x| *x > 0.).map(|x| x / scale);
    let title = s(&r[if ph { "name" } else { "title" }]);
    Ok(
        json!({"asset_key":k,"kind":if ph&&r["type"]==0{"hdri"}else{"material"},"source":source,"provider":if ph{"Poly Haven"}else{"ambientCG"},"title":if title.is_empty(){id}else{title},"tags":r["tags"],"categories":r["categories"],"author":r["authors"],"page_url":if ph{format!("https://polyhaven.com/a/{id}")}else{s(&r["url"]).to_owned()},"license":"CC0-1.0","license_url":if ph{"https://polyhaven.com/license"}else{"https://docs.ambientcg.com/license/"},"coverage":{"original":d,"unit":if d.is_null(){None}else{Some(unit)},"confidence":if d.is_null(){"unknown"}else if ph{"declared"}else{"inferred"},"width_m":meters(width),"height_m":meters(height)},"thumbnail_url":if ph{&r["thumbnail_url"]}else{&r["thumbnails"]["256-PNG"]},"preview_url":if ph{&r["thumbnail_url"]}else{&r["thumbnails"]["1024-PNG"]},"files_hash":r["files_hash"]}),
    )
}
fn rank(res: &str) -> u32 {
    res.trim_end_matches('k').parse().unwrap_or(0)
}
fn fields(v: &V) -> impl Iterator<Item = (&String, &V)> {
    v.as_object().into_iter().flatten()
}
fn variant(semantic: &str, res: &str, fmt: &str, raw: &V, roles: Vec<&str>) -> V {
    let url = s(&raw["url"]);
    let name = url
        .split("?file=")
        .last()
        .unwrap_or("")
        .split(['?', '&'])
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("");
    json!({"semantic":semantic,"resolution":res,"format":fmt,"name":name,"size":raw["size"],"md5":raw["md5"],"roles":roles,"axis":match semantic{"nor_gl"=>"gl","nor_dx"=>"dx","zip"=>"both",_=>""}})
}
pub(super) fn required(sel: &Select) -> Vec<String> {
    if sel.kind == "hdri" {
        vec!["hdri".into()]
    } else if sel.maps.is_empty() {
        vec!["base_color".into(), "normal".into(), "roughness".into()]
    } else {
        sel.maps.clone()
    }
}
fn choose(info: &V, sel: &Select) -> Result<V> {
    ensure!(
        info["kind"] == sel.kind,
        "NO_VARIANT use --kind {}",
        info["kind"]
    );
    ensure!(
        sel.kind != "hdri" || (sel.maps.is_empty() && sel.optional.is_empty()),
        "BAD_ARGUMENT HDRI has no material selectors"
    );
    let requested = sel.resolution.to_ascii_lowercase();
    let max = rank(&requested);
    ensure!(
        max > 0
            && requested == format!("{max}k")
            && matches!(sel.normal.as_str(), "gl" | "dx" | "native")
            && matches!(sel.format.as_str(), "auto" | "jpg" | "png" | "exr" | "hdr"),
        "BAD_ARGUMENT selectors"
    );
    let req = required(sel);
    let mut opt = sel.optional.clone();
    if sel.kind == "material" && sel.maps.is_empty() {
        opt.extend(["ao", "height", "metallic", "opacity", "emissive"].map(String::from))
    }
    let mut resolutions: Set<_> = list(&info["variants"])
        .iter()
        .map(|f| rank(s(&f["resolution"])))
        .collect();
    resolutions.insert(max);
    let mut missing = vec![];
    for n in resolutions
        .into_iter()
        .rev()
        .filter(|n| *n == max || (sel.allow_fallback && *n < max && *n > 0))
    {
        let res = format!("{n}k");
        let mut files: Vec<V> = vec![];
        missing.clear();
        for r in req.iter().chain(&opt) {
            if files
                .iter()
                .any(|f| list(&f["selected"]).iter().any(|v| v == r))
            {
                continue;
            }
            let mut choices: Vec<_> = list(&info["variants"])
                .iter()
                .filter(|f| {
                    f["resolution"] == res
                        && list(&f["roles"]).iter().any(|v| v == r)
                        && (r != "normal"
                            || f["axis"] == "both"
                            || f["axis"] == sel.normal
                            || (sel.normal == "native" && matches!(s(&f["axis"]), "gl" | "dx")))
                        && (sel.format == "auto" || sel.allow_fallback || f["format"] == sel.format)
                })
                .collect();
            choices.sort_by_key(|f| {
                (
                    f["format"] != sel.format,
                    match s(&f["format"]) {
                        "exr" if r == "height" => 0,
                        "png" => 1,
                        "exr" => 2,
                        _ => 3,
                    },
                    f["axis"] == "dx",
                )
            });
            let Some(&best) = choices.first() else {
                missing.push(r.clone());
                continue;
            };
            if best["semantic"] == "zip" && !files.is_empty() {
                let mut roles = list(&files[0]["selected"]).to_vec();
                roles.push(json!(r));
                files[0]["selected"] = json!(roles);
                continue;
            }
            let mut f = best.clone();
            f["selected"] = json!([r]);
            files.push(f)
        }
        if req.iter().any(|r| missing.contains(r)) {
            continue;
        }
        let mut warnings = vec![];
        if res != requested {
            warnings.push("Requested resolution unavailable, using smaller images")
        }
        if sel.format != "auto" && files.iter().any(|f| f["format"] != sel.format) {
            warnings.push("Requested format unavailable, using an alternative")
        }
        if files.iter().any(|f| f["format"] == "jpg") {
            warnings.push("JPEG is lossy")
        }
        let zip = files[0]["semantic"] == "zip";
        let mut c = info.clone();
        for k in [
            "variants",
            "thumbnail_url",
            "preview_url",
            "saved",
            "cached",
            "versions",
        ] {
            c.as_object_mut().context("PROTOCOL")?.remove(k);
        }
        let mut p = json!({"schema_version":1,"document":"plan","asset_key":info["asset_key"],"card":c,"requested":sel,"resolution":res,"files":files,"missing_optional":missing,"warnings":warnings,"confidence":if zip{"verify archive members after download"}else{"declared"},"unpack_estimate":if zip{Some((n as u64*1024).saturating_pow(2).saturating_mul(48))}else{None}});
        p["variant_id"] = json!(identity(&p));
        return Ok(p);
    }
    bail!(
        "NO_VARIANT missing {missing:?} at {} {} {}. Check info for alternatives",
        requested,
        sel.format,
        sel.normal
    )
}
pub(super) fn identity(p: &V) -> String {
    sha(json!([
        p["asset_key"],
        p["files"],
        p["card"]["files_hash"],
        p["card"]["coverage"],
        p["requested"]["normal"],
        p["requested"]["choose"]
    ])
    .to_string())
}
impl App {
    pub fn details(&mut self, k: &str, refresh: bool) -> Result<(V, Tree<String, String>)> {
        let (source, id) = key(k)?;
        let mut files = vec![];
        let mut urls = Tree::new();
        let mut add = |f: V, raw: &V| {
            if safe(s(&f["name"])) && !s(&raw["url"]).is_empty() {
                urls.insert(s(&f["name"]).to_owned(), s(&raw["url"]).to_owned());
                files.push(f)
            }
        };
        let mut c = if source == "ambientcg" {
            let v=self.meta(&format!("{AC}?id={id}&include=title,type,url,tags,dimensions,thumbnails,maps,downloads,previews"),refresh)?;
            let a = v["assets"]
                .as_array()
                .context("PROTOCOL assets")?
                .iter()
                .find(|a| a["id"] == id && a["type"] == "material")
                .context("NO_VARIANT public material")?;
            let roles: Vec<_> = list(&a["maps"]).iter().filter_map(|m| role(s(m))).collect();
            for d in list(&a["downloads"]) {
                if d["extension"] != "zip" || d["restricted"] == true {
                    continue;
                }
                let attr = s(&d["attributes"]).to_lowercase();
                if let Some((res, fmt)) = attr.split_once('-')
                    && matches!(fmt, "png" | "jpg")
                {
                    add(variant("zip", res, fmt, d, roles.clone()), d)
                }
            }
            card(source, id, a)?
        } else {
            #[cfg(test)]
            let api = self.test_api.clone().unwrap_or(PH.to_owned());
            #[cfg(not(test))]
            let api = PH;
            let data = self.meta(&format!("{api}/info/{id}"), refresh)?;
            ensure!(
                data["type"] == 1 || data["type"] == 0,
                "NO_VARIANT expected texture or HDRI"
            );
            let raw = self.meta(&format!("{api}/files/{id}"), refresh)?;
            for (token, variants) in fields(&raw) {
                if let Some(r) = role(token) {
                    for (res, fmts) in fields(variants) {
                        for (fmt, d) in fields(fmts) {
                            if matches!(fmt.as_str(), "png" | "jpg" | "exr" | "hdr") {
                                add(variant(token, res, fmt, d, vec![r]), d)
                            }
                        }
                    }
                }
            }
            card(source, id, &data)?
        };
        ensure!(
            !files.is_empty(),
            "NO_VARIANT no supported public downloads for {k}"
        );
        c["variants"] = json!(files);
        Ok((c, urls))
    }
    pub fn info(&mut self, k: &str, refresh: bool) -> Result<V> {
        match self.details(k, refresh) {
            Ok((v, _)) => Ok(v),
            Err(e) if self.offline => {
                let (_, v) = self
                    .local()
                    .into_iter()
                    .find(|(_, v)| v["asset_key"] == k)
                    .ok_or(e)?;
                let mut c = v["plan"]["card"].clone();
                let mut variants = Tree::new();
                for (_, m) in self.local() {
                    if m["asset_key"] == k && m["files_hash"] == v["files_hash"] {
                        for f in list(&m["plan"]["files"]) {
                            variants.insert(s(&f["name"]).to_owned(), f.clone());
                        }
                    }
                }
                c["variants"] = json!(variants.into_values().collect::<Vec<_>>());
                c["stale"] = json!(true);
                Ok(c)
            }
            Err(e) => Err(e),
        }
    }
    pub fn plan(&mut self, k: &str, sel: &Select, refresh: bool) -> Result<V> {
        let info = self.info(k, refresh)?;
        self.cost(choose(&info, sel)?)
    }
    pub fn resolved_urls(&mut self, p: &V, refresh: bool) -> Result<Tree<String, String>> {
        let (i, u) = self.details(s(&p["asset_key"]), refresh)?;
        let sel = serde_json::from_value(p["requested"].clone()).context("BAD_SCHEMA")?;
        let new = choose(&i, &sel).context("PLAN_CHANGED variant no longer available")?;
        ensure!(
            new["variant_id"] == p["variant_id"],
            "PLAN_CHANGED expected {} got {} with files {}",
            p["variant_id"],
            new["variant_id"],
            new["files"]
        );
        Ok(u)
    }
}
