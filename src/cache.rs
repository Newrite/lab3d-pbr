use super::*;
use std::cell::RefCell;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    directory: P,
    max_size_gib: u64,
    trim_to_percent: u64,
    min_free_gib: u64,
    pub metadata_ttl_hours: u64,
    preview_idle_days: u64,
    candidate_idle_days: u64,
    partial_idle_hours: u64,
    pub keep_archives: bool,
    auto_prune: bool,
}
pub(super) struct App {
    pub lib: P,
    pub cache: P,
    pub config: V,
    pub offline: bool,
    pub policy: Policy,
    pub warnings: Vec<String>,
    pub errors: Vec<V>,
    pub error_context: V,
    pub bytes: u64,
    pub batch_remaining: Option<u64>,
    #[cfg(test)]
    pub test_api: Option<String>,
    pub client: reqwest::blocking::Client,
    pub ephemeral: Vec<tempfile::NamedTempFile>,
    guards: RefCell<Tree<P, File>>,
    root: P,
}
fn resolved(p: &Path) -> Result<P> {
    let p = abs(p)?;
    let mut q = p.as_path();
    while !q.try_exists()? {
        q = q.parent().context("BAD_PATH")?;
    }
    Ok(q.canonicalize()?
        .join(p.strip_prefix(q)?)
        .to_string_lossy()
        .to_lowercase()
        .into())
}
pub(super) fn paths_overlap(a: &Path, b: &Path) -> Result<bool> {
    let (a, b) = (resolved(a)?, resolved(b)?);
    Ok(a.starts_with(&b) || b.starts_with(a))
}
pub(super) fn lock_file(p: &Path) -> Result<File> {
    parent(p)?;
    let f = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(p)?;
    f.lock()?;
    Ok(f)
}
fn markers(p: &Path) -> impl Iterator<Item = P> {
    walkdir::WalkDir::new(p)
        .max_depth(6)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && e.file_name() == ".pbr-owned")
        .map(|e| e.into_path())
}
fn total(p: &Path) -> u64 {
    walkdir::WalkDir::new(p)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}
pub(super) fn owned(d: &Path, kind: &str, files: Vec<String>) -> Result<()> {
    atomic(
        &d.join(".pbr-owned"),
        &serde_json::to_vec(&json!({"kind":kind,"files":files,"owner":"lab3d-pbr-v1"}))?,
        true,
    )
}
impl App {
    #[cfg(test)]
    pub fn test(root: &Path) -> Self {
        Self::new(&Cli::parse_from([
            "pbr",
            "--root",
            root.to_str().unwrap(),
            "doctor",
        ]))
        .unwrap()
    }
    pub fn new(c: &Cli) -> Result<Self> {
        let root = if let Some(p) = &c.root {
            abs(p)?
        } else {
            let exe = std::env::current_exe()?;
            ensure!(
                exe.ends_with("Tools/bin/pbr.exe"),
                "BAD_PATH development builds require --root"
            );
            exe.ancestors().nth(3).context("BAD_PATH")?.to_owned()
        };
        let path = c
            .config
            .as_deref()
            .map(abs)
            .transpose()?
            .unwrap_or(root.join("Tools/pbr.toml"));
        let mut base: V = toml::from_str(include_str!("../pbr.example.toml"))?;
        let mut sources = json!({});
        for k in base["cache"].as_object().unwrap().keys() {
            sources[k] = json!("default")
        }
        if c.config.is_some() || path.exists() {
            let file: V = toml::from_str(&fs::read_to_string(&path).context("BAD_CONFIG file")?)
                .context("BAD_CONFIG")?;
            ensure!(
                file["schema_version"] == 1
                    && file.as_object().is_some_and(|o| o
                        .keys()
                        .all(|k| matches!(k.as_str(), "schema_version" | "cache"))),
                "BAD_CONFIG schema"
            );
            if let Some(o) = file.get("cache") {
                for (k, v) in o.as_object().context("BAD_CONFIG cache")? {
                    base["cache"][k] = v.clone();
                    sources[k] = json!(&path)
                }
            }
        }
        let mut policy: Policy =
            serde_json::from_value(base["cache"].clone()).context("BAD_CONFIG")?;
        ensure!(
            (1..=100).contains(&policy.trim_to_percent)
                && base["cache"]
                    .as_object()
                    .unwrap()
                    .values()
                    .filter(|v| v.is_number())
                    .all(|v| matches!(v.as_u64(), Some(1..=10000000))),
            "BAD_CONFIG limits"
        );
        let lib = c
            .library_dir
            .as_deref()
            .map(abs)
            .transpose()?
            .unwrap_or(root.join("Textures/PBR"));
        let cache = if let Some(p) = &c.cache_dir {
            sources["directory"] = json!("cli");
            abs(p)?
        } else {
            abs(&root.join(&policy.directory))?
        };
        ensure!(
            !paths_overlap(&cache, &lib)? && cache.parent().is_some() && lib.parent().is_some(),
            "BAD_CONFIG overlapping roots"
        );
        policy.directory = cache.clone();
        let config = json!({"root":root,"library":lib,"config":path,"cache":policy,"sources":sources,"schema_version":1});
        Ok(Self {
            lib,
            cache,
            config,
            policy,
            offline: c.offline,
            warnings: vec![],
            errors: vec![],
            error_context: json!({}),
            bytes: 0,
            batch_remaining: None,
            #[cfg(test)]
            test_api: None,
            client: net::client()?,
            ephemeral: vec![],
            guards: RefCell::default(),
            root,
        })
    }
    pub fn doctor(&mut self, online: bool) -> Result<V> {
        let mut v = self.config.clone();
        v["version"] = json!(VER);
        v["features"] = json!({"sources":["local","Poly Haven","ambientCG"],"formats":["png","jpg","exr","hdr"],"kind":KINDS,"hdri_provider":["Poly Haven","ambientCG"],"native_files":true,"zip_unpack":true,"batch":true,"targets":["source","raw","texturecraft","materialcraft","blender"]});
        for (k, p) in [
            ("library", &self.lib),
            ("cache", &self.cache),
            ("root", &self.root),
        ] {
            v["disk"][k] = json!({"writable":dir(p).is_ok()&&tempfile::tempfile_in(p).is_ok(),"free_bytes":fs2::available_space(p).ok()})
        }
        for name in ["texturecraft-cli", "materialcraft-cli", "blender"] {
            let path = if name == "blender" {
                std::env::var_os("BLENDER_EXE")
                    .map(P::from)
                    .unwrap_or("F:/Programms/Blender/blender.exe".into())
            } else {
                self.root.join(format!("Tools/bin/{name}.exe"))
            };
            v["tools"][name] = json!({"path":path,"version":std::process::Command::new(&path).arg("--version").output().ok().and_then(|o|String::from_utf8_lossy(&o.stdout).lines().next().map(str::to_owned))})
        }
        if online {
            ensure!(!self.offline, "BAD_ARGUMENT conflicting network flags");
            for k in ["ambientcg:Leather031", "polyhaven:brown_planks_03"] {
                match self.info(k, true) {
                    Ok(_) => v["online"][k] = json!(true),
                    Err(e) => self.errors.push(issue(&format!("{e:#}")).1),
                }
            }
        }
        Ok(v)
    }
    pub fn space(&self, p: &Path, b: u64) -> Result<()> {
        ensure!(
            fs2::available_space(p)? >= b.saturating_add(self.policy.min_free_gib * 1024 * M),
            "INSUFFICIENT_SPACE need {b} bytes plus reserve at {}",
            p.display()
        );
        Ok(())
    }
    fn gate(&self) -> Result<File> {
        lock_file(&self.cache.join(".policy.lock"))
    }
    pub fn protect(&self, d: &Path) -> Result<()> {
        let mut g = self.guards.borrow_mut();
        if !g.contains_key(d) {
            let f = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(parent(&d.join(".active"))?.join(".active"))?;
            f.lock_shared()?;
            g.insert(d.into(), f);
        }
        Ok(())
    }
    pub fn touch(&self, p: &Path) {
        if let Some(d) = p.parent() {
            let _ = File::options()
                .write(true)
                .open(d.join(".pbr-owned"))
                .and_then(|f| f.set_modified(SystemTime::now()));
        }
    }
    pub fn cached(&self, category: &str, id: &str) -> Result<P> {
        let d = self.cache.join(category).join(id);
        let _g = self.gate()?;
        self.protect(&d)?;
        Ok(d.join("data"))
    }
    pub fn put_meta(&self, id: &str, v: &V) -> Result<P> {
        self.put("index", &sha(id), &serde_json::to_vec(v)?)
    }
    pub fn put(&self, category: &str, id: &str, bytes: &[u8]) -> Result<P> {
        let p = self.cached(category, id)?;
        let _g = self.gate()?;
        self.policy_run(false, self.policy.auto_prune, bytes.len() as u64 + 256)?;
        owned(p.parent().unwrap(), category, vec!["data".into()])?;
        atomic(&p, bytes, true)?;
        Ok(p)
    }
    pub fn reserve(&self, d: &Path, b: u64) -> Result<()> {
        let _g = self.gate()?;
        self.protect(d)?;
        let already = fs::read_to_string(d.join(".reserve"))
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or_default()
            .max(total(d));
        self.policy_run(
            false,
            self.policy.auto_prune,
            b.saturating_sub(already).max(1),
        )?;
        fs::write(d.join(".reserve"), b.to_string())?;
        Ok(())
    }
    pub fn prune(&self, all: bool, apply: bool, b: u64) -> Result<V> {
        let _g = self.gate()?;
        self.policy_run(all, apply, b)
    }
    fn policy_run(&self, all: bool, apply: bool, b: u64) -> Result<V> {
        let pol = &self.policy;
        let limit = pol.max_size_gib * 1024 * M;
        let mut used = 0;
        let mut reserved = 0;
        let mut reclaim = 0;
        let mut entries = vec![];
        let mut categories = Tree::<String, u64>::new();
        for marker in markers(&self.cache) {
            let d = marker.parent().unwrap();
            let Ok(m) = read(&marker) else { continue };
            if m["owner"] != "lab3d-pbr-v1" {
                continue;
            }
            let k = s(&m["kind"]);
            if !d.strip_prefix(&self.cache)?.starts_with(k) {
                continue;
            }
            let ttl = match k {
                "candidate" | "archive" => pol.candidate_idle_days * 24,
                "partial" => pol.partial_idle_hours,
                "preview" => pol.preview_idle_days * 24,
                "metadata" | "index" => pol.metadata_ttl_hours,
                _ => continue,
            };
            let n = if k == "partial" {
                total(d)
            } else {
                list(&m["files"])
                    .iter()
                    .filter_map(|v| {
                        let rel = s(v);
                        let name = rel.strip_prefix("maps/").unwrap_or(rel);
                        if !safe(name) {
                            return None;
                        }
                        d.join(rel)
                            .symlink_metadata()
                            .ok()
                            .filter(|v| v.is_file())
                            .map(|v| v.len())
                    })
                    .sum::<u64>()
                    + marker.metadata()?.len()
            };
            used += n;
            *categories.entry(k.into()).or_default() += n;
            let Ok(f) = File::options()
                .read(true)
                .write(true)
                .open(d.join(".active"))
            else {
                continue;
            };
            if f.try_lock().is_err() {
                reserved += fs::read_to_string(d.join(".reserve"))
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0)
                    .saturating_sub(n);
                continue;
            }
            let age = marker
                .metadata()?
                .modified()?
                .elapsed()
                .unwrap_or_default()
                .as_secs();
            reclaim += n;
            entries.push((age >= ttl * 3600, age, n, d.to_owned(), m, f));
        }
        entries.sort_by_key(|e| std::cmp::Reverse((e.0, e.1)));
        let free = fs2::available_space(&self.cache)?;
        let mut freed = 0;
        let mut paths = vec![];
        let need = used + reserved + b;
        let target = if need > limit {
            limit / 100 * pol.trim_to_percent
        } else {
            limit
        };
        for (expired, _, n, d, m, f) in entries {
            if !all
                && !expired
                && need - freed <= target
                && free + freed >= pol.min_free_gib * 1024 * M + reserved + b
            {
                break;
            }
            paths.push(d.clone());
            if apply {
                for a in list(&m["files"]) {
                    let rel = s(a);
                    let name = rel.strip_prefix("maps/").unwrap_or(rel);
                    if !safe(name) {
                        continue;
                    }
                    if !(matches!(rel, "data" | "material.json")
                        || rel.starts_with("maps/")
                        || name.starts_with("part-"))
                    {
                        continue;
                    }
                    let p = d.join(rel);
                    if p.is_file() && resolved(&p)?.starts_with(resolved(&d)?) {
                        fs::remove_file(p)?
                    }
                }
                drop(f);
                for f in [".pbr-owned", ".reserve", ".active"] {
                    let _ = fs::remove_file(d.join(f));
                }
                let _ = fs::remove_dir(d.join("maps"));
                let _ = fs::remove_dir(&d);
            }
            freed += n;
        }
        if b > 0 {
            let effective = if apply { freed } else { 0 };
            ensure!(
                need - effective <= limit,
                "CACHE_LIMIT need {need} bytes, limit {limit}"
            );
            self.space(&self.cache, reserved + b)?;
        }
        Ok(
            json!({"used_bytes":used,"reserved_bytes":reserved,"categories":categories,"reclaimable_bytes":reclaim,"planned_bytes":freed,"applied":apply,"paths":paths,"free_bytes":free,"library_bytes":if b==0{total(&self.lib)}else{0},"limits":pol}),
        )
    }
}
