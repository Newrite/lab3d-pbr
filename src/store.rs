use super::*;
use md5::Md5;
pub(super) fn check_doc(v: &V, t: &str) -> Result<()> {
    ensure!(
        v["schema_version"] == 1 && v["document"] == t,
        "BAD_SCHEMA expected {t} v1"
    );
    key(s(&v["asset_key"]))?;
    if t == "plan" {
        let sel: Select =
            serde_json::from_value(v["requested"].clone()).context("BAD_SCHEMA selectors")?;
        ensure!(
            v["card"]["license"] == "CC0-1.0"
                && v["card"]["kind"] == sel.kind
                && native::required_for(v, &sel)
                    .iter()
                    .all(|r| list(&v["files"])
                        .iter()
                        .any(|f| list(&f["selected"]).iter().any(|x| x == r))),
            "PLAN_CHANGED required roles"
        );
        ensure!(
            v["variant_id"] == identity(v)
                && v["card"]["asset_key"] == v["asset_key"]
                && !list(&v["files"]).is_empty(),
            "PLAN_CHANGED invalid selection"
        );
        let mut ids = Set::new();
        for f in list(&v["files"]) {
            ensure!(
                f["file_id"].is_string() == v["files"][0]["file_id"].is_string(),
                "BAD_SCHEMA mixed file modes"
            );
            if f["file_id"].is_string() {
                ensure!(
                    safe(s(&f["name"]))
                        && list(&f["selected"]).len() == 1
                        && native::valid(f, s(&f["selected"][0]))
                        && ids.insert(native::key_for(f)),
                    "BAD_SCHEMA original"
                );
                continue;
            }
            ensure!(
                safe(s(&f["name"]))
                    && !list(&f["selected"]).is_empty()
                    && list(&f["selected"])
                        .iter()
                        .all(|r| safe(s(r))
                            && s(r).bytes().all(|c| c.is_ascii_lowercase() || c == b'_')),
                "BAD_SCHEMA file"
            )
        }
    } else {
        ensure!(
            v["snapshot"] == snapshot(v)
                && !list(&v["maps"]).is_empty()
                && list(&v["maps"]).iter().all(|m| {
                    let r = s(&m["role"]);
                    if m["file_id"].is_string() {
                        return native::valid(m, r)
                            && m["path"] == format!("maps/{r}.{}", s(&m["format"]));
                    }
                    role(r) == Some(r)
                        && safe(r)
                        && m["path"] == format!("maps/{r}.{}", s(&m["format"]))
                        && matches!(s(&m["format"]), "jpg" | "png" | "exr" | "hdr")
                }),
            "INTEGRITY invalid snapshot"
        )
    }
    Ok(())
}
fn snapshot(v: &V) -> String {
    sha(json!([v["asset_key"], v["coverage"], v["resolution"], v["maps"]]).to_string())
}
pub(super) fn recipe(v: &V) -> V {
    json!({"document":"lock","schema_version":1,"asset_key":v["asset_key"],"snapshot":v["snapshot"],"coverage":v["coverage"],"resolution":v["resolution"],"maps":v["maps"],"requested":v["plan"]["requested"]})
}
pub(super) fn pin(p: &Path) -> Result<V> {
    let l = read(p)?;
    check_doc(&l, "lock")?;
    Ok(l)
}
pub(super) fn verify(p: &Path, v: &V, l: Option<&V>) -> Result<()> {
    check_doc(v, "material")?;
    check_doc(&v["plan"], "plan")?;
    ensure!(
        v["asset_key"] == v["plan"]["asset_key"]
            && v["license"] == "CC0-1.0"
            && v["coverage"] == v["plan"]["card"]["coverage"],
        "INTEGRITY manifest metadata"
    );
    if let Some(lock) = l {
        ensure!(
            lock["snapshot"] == v["snapshot"] && lock["maps"] == v["maps"],
            "PIN_UNAVAILABLE pinned maps differ"
        )
    }
    let mut seen = Set::new();
    let selection: Select =
        serde_json::from_value(v["plan"]["requested"].clone()).context("BAD_SCHEMA")?;
    for r in native::required_for(&v["plan"], &selection) {
        ensure!(
            list(&v["maps"]).iter().any(|m| m["role"] == r),
            "INTEGRITY missing required {r}"
        );
    }
    for m in list(&v["maps"]) {
        let r = s(&m["role"]);
        let path = s(&m["path"]);
        ensure!(
            safe(r)
                && seen.insert(r)
                && path == format!("maps/{r}.{}", s(&m["format"]))
                && (native::valid(m, r)
                    || matches!(s(&m["format"]), "jpg" | "png" | "exr" | "hdr")),
            "INTEGRITY map path or role"
        );
        ensure!(
            list(&v["plan"]["files"])
                .iter()
                .any(|f| same(f, m, &v["plan"])),
            "INTEGRITY {r} does not match planned variant"
        );
        let file = p.join(path);
        ensure!(
            file.is_file() && file.canonicalize()?.starts_with(p.canonicalize()?),
            "INTEGRITY missing {r}"
        );
        if m["file_id"].is_string() {
            ensure!(
                file_sha(&file)? == m["sha256"] && file.metadata()?.len() == m["bytes"],
                "INTEGRITY {r} changed"
            );
            continue;
        }
        let actual = inspect(&file, r, s(&m["normal_y"]), &v["coverage"])?;
        for (k, val) in actual.as_object().unwrap() {
            ensure!(m[k] == *val, "INTEGRITY {r} {k} mismatch")
        }
    }
    Ok(())
}
fn same(f: &V, m: &V, plan: &V) -> bool {
    let r = s(&m["role"]);
    m["file_id"] == f["file_id"]
        && m["relative_path"] == f["relative_path"]
        && (!m["file_id"].is_string()
            || (m["format"] == f["format"]
                && m["original_name"] == f["name"]
                && m["semantic"] == f["semantic"]))
        && m["variant"] == f["name"]
        && m["provider_md5"] == f["md5"]
        && m["transfer_size"] == f["size"]
        && list(&f["selected"]).iter().any(|x| x == r)
        && (r != "normal"
            || plan["requested"]["normal"] == "native"
            || plan["requested"]["normal"] == m["normal_y"])
}
fn clean(mut p: V) -> V {
    for k in [
        "bytes_total",
        "bytes_in_library",
        "bytes_cached",
        "bytes_to_download",
        "reused_roles",
    ] {
        p.as_object_mut().unwrap().remove(k);
    }
    p
}
type Hits = Tree<String, (P, V)>;
impl App {
    pub fn local(&self) -> Vec<(P, V)> {
        let mut result = vec![];
        for root in [&self.lib, &self.cache.join("candidate")] {
            for e in walkdir::WalkDir::new(root)
                .min_depth(4)
                .max_depth(4)
                .sort_by_file_name()
                .into_iter()
                .flatten()
            {
                if e.file_name() != "material.json" || !e.file_type().is_file() {
                    continue;
                }
                let d = e.path().parent().unwrap();
                if let Ok(v) = read(e.path())
                    && check_doc(&v, "material").is_ok()
                    && d.ends_with(s(&v["snapshot"]))
                    && list(&v["maps"]).iter().all(|m| {
                        d.join(s(&m["path"]))
                            .metadata()
                            .is_ok_and(|a| m["bytes"] == a.len())
                    })
                {
                    result.push((d.into(), v))
                }
            }
        }
        result
    }
    pub fn hold(&self, d: &Path) -> Result<()> {
        if d.starts_with(&self.cache) {
            let _g = lock_file(&self.cache.join(".policy.lock"))?;
            ensure!(
                d.join("material.json").exists(),
                "SNAPSHOT_MISSING {}",
                d.display()
            );
            self.protect(d)?;
            self.touch(&d.join("material.json"))
        }
        Ok(())
    }
    pub fn lookup(&self, id: &str, permanent: bool) -> Result<(P, V)> {
        if permanent && id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            for entry in walkdir::WalkDir::new(&self.lib)
                .min_depth(3)
                .max_depth(3)
                .into_iter()
                .flatten()
            {
                if entry.file_type().is_dir() && entry.file_name() == id {
                    let p = entry.into_path();
                    let v = read(p.join("material.json"))
                        .context("INTEGRITY invalid library manifest")?;
                    ensure!(v["snapshot"] == id, "INTEGRITY snapshot path");
                    return Ok((p, v));
                }
            }
        }
        let (p, v) = self
            .local()
            .into_iter()
            .find(|(d, v)| v["snapshot"] == id && (!permanent || d.starts_with(&self.lib)))
            .with_context(|| format!("SNAPSHOT_MISSING {id}"))?;
        self.hold(&p)?;
        Ok((p, v))
    }
    fn hits(&self, p: &V) -> Result<Hits> {
        let mut hits = Tree::new();
        for (d, v) in self.local() {
            if v["asset_key"] != p["asset_key"]
                || v["plan"]["card"]["files_hash"] != p["card"]["files_hash"]
                || v["plan"]["requested"]["choose"] != p["requested"]["choose"]
            {
                continue;
            }
            for m in list(&v["maps"]) {
                let r = s(&m["role"]);
                if !hits.contains_key(r) && list(&p["files"]).iter().any(|f| same(f, m, p)) {
                    self.hold(&d)?;
                    let file = d.join(s(&m["path"]));
                    ensure!(
                        file.canonicalize()?.starts_with(d.canonicalize()?)
                            && file_sha(&file)? == m["sha256"],
                        "INTEGRITY {r} {}",
                        d.display()
                    );
                    hits.insert(r.to_owned(), (file, m.clone()));
                }
            }
        }
        Ok(hits)
    }
    pub fn cost(&self, mut p: V) -> Result<V> {
        let hits = self.hits(&p)?;
        let mut sums = [Some(0u64); 3];
        for f in list(&p["files"]) {
            let group = list(&f["selected"])
                .iter()
                .map(|r| match hits.get(s(r)) {
                    Some((q, _)) if q.starts_with(&self.lib) => 0,
                    Some(_) => 1,
                    None => 2,
                })
                .max()
                .context("BAD_SCHEMA roles")?;
            sums[group] = sums[group].and_then(|n| n.checked_add(f["size"].as_u64()?))
        }
        p["bytes_total"] = json!(sums.iter().try_fold(0u64, |acc, n| acc.checked_add((*n)?)));
        p["bytes_in_library"] = json!(sums[0]);
        p["bytes_cached"] = json!(sums[1]);
        p["bytes_to_download"] = json!(sums[2]);
        p["reused_roles"] = json!(hits.keys().collect::<Vec<_>>());
        Ok(p)
    }
    pub fn result(&self, d: &Path, v: &V, lock: Option<&Path>) -> Result<V> {
        let mut maps = v["maps"].clone();
        for m in maps.as_array_mut().context("BAD_SCHEMA")? {
            m["path"] = json!(d.join(s(&m["path"])))
        }
        let temp = d.starts_with(&self.cache);
        Ok(
            json!({"asset_key":v["asset_key"],"snapshot":v["snapshot"],"kind":v["kind"],"maps":maps,"manifest_path":d.join("material.json"),"lock_path":lock.map(abs).transpose()?,"ephemeral":temp,"storage":if temp{"cache"}else{"library"},"downloaded_bytes":self.bytes,"cache_hit":self.bytes==0}),
        )
    }
    fn publish(&self, src: &Path, v: &V, save: bool, lock: Option<&Path>) -> Result<V> {
        let (a, b) = key(s(&v["asset_key"]))?;
        let id = s(&v["snapshot"]);
        ensure!(snapshot(v) == id, "INTEGRITY snapshot");
        let root = if save {
            self.lib.clone()
        } else {
            self.cache.join("candidate")
        };
        let dest = dir(&root.join(a).join(b))?.join(id);
        if !dest.exists() {
            let need = list(&v["maps"])
                .iter()
                .map(|m| m["bytes"].as_u64().unwrap_or(0))
                .sum::<u64>()
                + M;
            self.space(&root, need)?;
            let temp = tempfile::Builder::new()
                .prefix(".writing-")
                .tempdir_in(dest.parent().unwrap())?;
            let t = temp.path();
            dir(&t.join("maps"))?;
            let mut files = vec!["material.json".into()];
            for m in list(&v["maps"]) {
                let rel = s(&m["path"]);
                ensure!(
                    rel.strip_prefix("maps/").is_some_and(safe),
                    "INTEGRITY invalid map"
                );
                fs::copy(src.join(rel), t.join(rel))?;
                files.push(rel.to_owned())
            }
            write(&t.join("material.json"), v)?;
            verify(t, v, None)?;
            let _gate = if !save {
                Some(lock_file(&self.cache.join(".policy.lock"))?)
            } else {
                None
            };
            if !save {
                owned(t, "candidate", files)?;
                File::create(t.join(".active"))?;
            }
            if let Err(e) = fs::rename(t, &dest)
                && !dest.exists()
            {
                return Err(e.into());
            }
            if !save {
                self.protect(&dest)?;
            }
        }
        self.hold(&dest)?;
        let existing = read(dest.join("material.json"))?;
        verify(&dest, &existing, Some(&recipe(v)))?;
        if let Some(l) = lock {
            ensure!(save, "BAD_ARGUMENT lock requires permanent maps");
            write(l, &recipe(&existing)).with_context(|| {
                format!(
                    "CONFLICT saved {} retry save --snapshot {id} --lock <new-file>",
                    dest.display()
                )
            })?
        }
        self.result(&dest, &existing, lock)
    }
    pub fn save(&self, id: &str, lock: Option<&Path>) -> Result<V> {
        let (d, v) = self.lookup(id, false)?;
        verify(&d, &v, None)?;
        self.publish(&d, &v, true, lock)
    }
    pub fn restore(&mut self, lock: &Path, from: Option<P>, budget: Option<u64>) -> Result<V> {
        let l = pin(lock)?;
        if let Ok((d, v)) = self.lookup(s(&l["snapshot"]), false) {
            verify(&d, &v, Some(&l))?;
            return self.publish(&d, &v, true, None);
        }
        if let Some(d) = from {
            let v = read(d.join("material.json"))?;
            verify(&d, &v, Some(&l))?;
            return self.publish(&d, &v, true, None);
        }
        // Recover a pinned subset from verified supersets even after metadata eviction.
        let mut available = Tree::new();
        for (d, v) in self.local() {
            if v["asset_key"] != l["asset_key"] || v["coverage"] != l["coverage"] {
                continue;
            }
            for m in list(&v["maps"]) {
                if list(&l["maps"]).contains(m) {
                    self.hold(&d)?;
                    verify(&d, &v, None)?;
                    available.insert(s(&m["role"]).to_owned(), v.clone());
                }
            }
        }
        let missing = list(&l["maps"])
            .iter()
            .map(|m| s(&m["role"]))
            .filter(|r| !available.contains_key(*r))
            .collect::<Vec<_>>();
        if missing.is_empty() {
            let mut p = available.values().next().context("BAD_SCHEMA empty lock")?["plan"].clone();
            let mut files = Tree::new();
            for (r, v) in &available {
                let mut f = list(&v["plan"]["files"])
                    .iter()
                    .find(|f| list(&f["selected"]).iter().any(|x| x == r))
                    .context("INTEGRITY missing variant")?
                    .clone();
                f["selected"] = json!([]);
                let file = files.entry(native::key_for(&f).to_owned()).or_insert(f);
                file["selected"]
                    .as_array_mut()
                    .context("BAD_SCHEMA")?
                    .push(json!(r));
            }
            p["files"] = json!(files.into_values().collect::<Vec<_>>());
            p["resolution"] = l["resolution"].clone();
            p["requested"] = l["requested"].clone();
            p["variant_id"] = json!(identity(&p));
            return self.fetch(p, true, None, Some(0), Some(&l));
        }
        self.error_context = json!({"asset_key":l["asset_key"],"missing":missing});
        ensure!(
            !self.offline,
            "OFFLINE_MISS {} missing {missing:?}",
            l["asset_key"]
        );
        let sel = serde_json::from_value(l["requested"].clone()).context("BAD_SCHEMA")?;
        let p = self.plan(s(&l["asset_key"]), &sel, true).map_err(|e| {
            if issue(&format!("{e:#}")).0 == 3 {
                e.context("PIN_UNAVAILABLE")
            } else {
                e
            }
        })?;
        self.fetch(p, true, None, budget, Some(&l))
    }
    pub fn fetch(
        &mut self,
        p: V,
        save: bool,
        lock: Option<&Path>,
        max: Option<u64>,
        pin: Option<&V>,
    ) -> Result<V> {
        check_doc(&p, "plan")?;
        let k = s(&p["asset_key"]);
        let (_, id) = key(k)?;
        let _guard = lock_file(&self.cache.join("locks").join(sha(k)))?;
        let p = self.cost(p.clone())?;
        let sel: Select = serde_json::from_value(p["requested"].clone()).context("BAD_SCHEMA")?;
        let budget = max
            .into_iter()
            .chain(sel.max_mib)
            .min()
            .unwrap_or(4096)
            .saturating_mul(M)
            .min(self.batch_remaining.unwrap_or(u64::MAX));
        let n = p["bytes_to_download"].as_u64().unwrap_or(budget);
        ensure!(
            n <= (1_u64 << 44) && (!p["bytes_to_download"].is_null() || budget > 0),
            "BUDGET invalid or unknown size"
        );
        ensure!(n <= budget, "BUDGET need {n} bytes, allowed {budget}");
        let hits = self.hits(&p)?;
        let missing: Vec<_> = list(&p["files"])
            .iter()
            .flat_map(|f| list(&f["selected"]))
            .filter(|r| !hits.contains_key(s(r)))
            .collect();
        self.error_context = json!({"asset_key":k,"missing":missing});
        if n == 0 {
            let mut maps: Vec<_> = hits.values().map(|(_, m)| m.clone()).collect();
            maps.sort_by_key(|m| s(&m["role"]).to_owned());
            let sid = snapshot(
                &json!({"asset_key":k,"coverage":p["card"]["coverage"],"resolution":p["resolution"],"maps":maps}),
            );
            if let Ok((d, v)) = self.lookup(&sid, false) {
                verify(&d, &v, pin)?;
                if save {
                    return self.publish(&d, &v, true, lock);
                }
                return self.result(&d, &v, None);
            }
        }
        ensure!(
            !self.offline || n == 0,
            "OFFLINE_MISS {k} missing files {}",
            p["files"]
        );
        let mut urls = if n > 0 {
            self.resolved_urls(&p, false)?
        } else {
            Tree::new()
        };
        let partial = dir(&self.cache.join("partial"))?;
        let tmp = tempfile::tempdir_in(partial)?;
        let t = tmp.path();
        let out = dir(&t.join("maps"))?;
        let mut files: Vec<String> = hits
            .values()
            .map(|(_, m)| s(&m["path"]).to_owned())
            .collect();
        let mut maps = Tree::new();
        let mut need = n
            + hits
                .values()
                .map(|(_, m)| m["bytes"].as_u64().unwrap_or_default())
                .sum::<u64>()
            + M;
        owned(t, "partial", files.clone())?;
        self.reserve(t, need)?;
        for (r, (path, m)) in hits {
            fs::copy(path, t.join(s(&m["path"])))?;
            maps.insert(r, m);
        }
        for (i, f) in list(&p["files"]).iter().enumerate() {
            let roles = list(&f["selected"])
                .iter()
                .map(|v| s(v).to_owned())
                .filter(|r| !maps.contains_key(r))
                .collect::<Vec<_>>();
            if roles.is_empty() {
                continue;
            }
            let name = s(&f["name"]);
            let part = format!("part-{i}");
            let file = t.join(&part);
            files.push(part);
            files.extend(roles.iter().map(|r| format!("maps/{r}")));
            owned(t, "partial", files.clone())?;
            let size = f["size"].as_u64();
            let u = urls
                .get(native::key_for(f))
                .context("PLAN_CHANGED missing file")?;
            if let Err(e) = self.download(u, &file, size, budget) {
                let msg = format!("{e:#}");
                if !["403", "401", "404", "410"].iter().any(|x| msg.contains(x)) {
                    return Err(e);
                }
                urls = self.resolved_urls(&p, true)?;
                self.download(
                    urls.get(native::key_for(f))
                        .context("PLAN_CHANGED missing file")?,
                    &file,
                    size,
                    budget,
                )?;
            }
            if let Some(md) = f["md5"].as_str() {
                let mut digest = Md5::new();
                std::io::copy(&mut File::open(&file)?, &mut digest)?;
                ensure!(
                    format!("{:x}", digest.finalize()) == md,
                    "INTEGRITY provider MD5 {name}"
                )
            }
            if f["file_id"].is_string() {
                let m = native::record(&file, f, &roles[0])?;
                let rel = s(&m["path"]).to_owned();
                fs::rename(&file, t.join(&rel))?;
                files.push(rel);
                maps.insert(roles[0].clone(), m);
                owned(t, "partial", files.clone())?;
                continue;
            }
            let zip = f["semantic"] == "zip";
            let members = if zip {
                let extra = expanded(&file)?;
                need += extra;
                self.reserve(t, need)?;
                let x = extract(
                    &file,
                    &out,
                    id,
                    s(&f["resolution"]),
                    s(&f["format"]),
                    &sel.normal,
                    &roles,
                    &sel.choose,
                )?;
                if self.policy.keep_archives {
                    let b = fs::read(&file)?;
                    self.put("archive", &sha(&b), &b)?;
                }
                x
            } else {
                ensure!(roles.len() == 1, "PLAN_CHANGED role count");
                fs::rename(&file, out.join(&roles[0]))?;
                Tree::new()
            };
            for r in roles {
                let path = out.join(&r);
                if !path.is_file() {
                    continue;
                }
                let original = members.get(&r).map(String::as_str).unwrap_or(name);
                let axis = if zip {
                    member_axis(original)
                } else {
                    s(&f["axis"])
                };
                let mut m = inspect(&path, &r, axis, &p["card"]["coverage"])?;
                if !zip || sel.format != "auto" {
                    ensure!(m["format"] == f["format"], "INTEGRITY format {name}")
                }
                if r == "normal" {
                    ensure!(
                        sel.normal == "native" || sel.normal == axis,
                        "INTEGRITY normal orientation"
                    )
                }
                let rel = format!("maps/{r}.{}", s(&m["format"]));
                fs::rename(path, t.join(&rel))?;
                if r == "hdri" {
                    m["projection"] = json!("equirectangular");
                    m["projection_confidence"] = json!("inferred");
                }
                m["path"] = json!(rel);
                m["variant"] = json!(name);
                m["semantic"] = f["semantic"].clone();
                m["original_name"] = json!(original);
                m["member"] = json!(members.get(&r));
                m["provider_md5"] = f["md5"].clone();
                m["transfer_size"] = f["size"].clone();
                files.push(rel);
                maps.insert(r, m);
            }
            owned(t, "partial", files.clone())?;
        }
        for r in native::required_for(&p, &sel) {
            ensure!(
                maps.contains_key(&r),
                "NO_VARIANT missing {r} in actual files"
            )
        }
        let mut v = p["card"].clone();
        self.warnings
            .extend(list(&p["warnings"]).iter().map(|x| s(x).to_owned()));
        let width = p["resolution"]
            .as_str()
            .unwrap_or("")
            .trim_end_matches('k')
            .parse::<u64>()
            .unwrap_or_default()
            .saturating_mul(1024);
        for m in maps.values() {
            if m["file_id"].is_string() {
                continue;
            }
            if m["width"] != width
                || m["height"]
                    != if m["role"] == "hdri" {
                        width / 2
                    } else {
                        width
                    }
            {
                self.warnings.push(format!(
                    "Nominal size differs for {}: {} x {}",
                    m["role"], m["width"], m["height"]
                ))
            }
        }
        v["maps"] = json!(maps.into_values().collect::<Vec<_>>());
        v["document"] = json!("material");
        v["schema_version"] = json!(1);
        v["version"] = json!(VER);
        v["created_utc"] = json!(now());
        v["resolution"] = p["resolution"].clone();
        v["warnings"] = json!(self.warnings);
        v["plan"] = clean(p);
        v["snapshot"] = json!(snapshot(&v));
        verify(t, &v, pin)?;
        if !save {
            let copy_bytes = list(&v["maps"])
                .iter()
                .map(|m| m["bytes"].as_u64().unwrap_or_default())
                .sum::<u64>();
            self.reserve(t, need + copy_bytes)?
        }
        self.publish(t, &v, save, lock)
    }
}
