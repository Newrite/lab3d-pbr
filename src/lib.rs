use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap as Tree, BTreeSet as Set},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf as P},
    time::{Duration, SystemTime},
};
mod batch;
mod cache;
mod catalog;
mod files;
mod maps;
mod native;
mod net;
mod stage;
mod store;
#[cfg(test)]
mod tests;
use cache::*;

use maps::*;
use store::*;
const VER: &str = env!("CARGO_PKG_VERSION");
const M: u64 = 1048576;
fn file_sha(p: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    std::io::copy(&mut File::open(p)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}
fn sha(b: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn s(v: &V) -> &str {
    v.as_str().unwrap_or("")
}
fn list(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}
fn read(p: impl AsRef<Path>) -> Result<V> {
    let p = p.as_ref();
    serde_json::from_slice(&fs::read(p).with_context(|| p.display().to_string())?)
        .context("INVALID_DOCUMENT")
}
fn abs(p: &Path) -> Result<P> {
    Ok(std::path::absolute(p)?)
}
fn dir(p: &Path) -> Result<P> {
    fs::create_dir_all(p)?;
    Ok(p.to_owned())
}
fn parent(p: &Path) -> Result<P> {
    dir(abs(p)?.parent().context("BAD_PATH")?)
}
fn atomic(p: &Path, b: &[u8], replace: bool) -> Result<()> {
    let mut t = tempfile::NamedTempFile::new_in(parent(p)?)?;
    t.write_all(b)?;
    t.as_file().sync_all()?;
    if replace {
        t.persist(p)?;
    } else if let Err(e) = t.persist_noclobber(p) {
        ensure!(
            fs::read(p).ok().as_deref() == Some(b),
            "CONFLICT {} {e}",
            p.display()
        );
    }
    Ok(())
}
fn write(p: &Path, v: &V) -> Result<()> {
    atomic(p, &serde_json::to_vec_pretty(v)?, false)
}
fn key(k: &str) -> Result<(&str, &str)> {
    let (a, b) = k.split_once(':').context("BAD_KEY use source:id")?;
    ensure!(
        matches!(a, "ambientcg" | "polyhaven")
            && safe(b)
            && b.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)),
        "BAD_KEY {k}"
    );
    Ok((a, b))
}
#[derive(Parser)]
#[command(
    version,
    about = "Search and pin public CC0 assets. Example: pbr search leather --sheet leather.png"
)]
struct Cli {
    #[arg(long, global = true, env = "LAB3D_ROOT")]
    root: Option<P>,
    #[arg(long, global = true, env = "LAB3D_PBR_CONFIG")]
    config: Option<P>,
    #[arg(long, global = true)]
    library_dir: Option<P>,
    #[arg(long, global = true)]
    cache_dir: Option<P>,
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, global = true)]
    offline: bool,
    #[command(subcommand)]
    cmd: Cmd,
}
#[derive(Subcommand)]
enum Cmd {
    /// Inspect paths and tools. Add --online to probe both APIs.
    Doctor {
        #[arg(long)]
        online: bool,
    },
    /// Search assets. Use * to browse, --kind all for all types. Example: search "black leather" --sheet picks.png
    Search {
        query: String,
        #[arg(long,default_value="local,ambientcg,polyhaven",value_delimiter=',',value_parser=["local","ambientcg","polyhaven"])]
        source: Vec<String>,
        #[arg(long)]
        saved_only: bool,
        #[arg(long,default_value="material",value_parser=["material","hdri","model","3d-model","decal","atlas","substance","plain-image","brush","terrain","hdri-element","all"])]
        kind: String,
        #[arg(long, default_value_t = 16)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long)]
        sheet: Option<P>,
    },
    /// List maps and native downloads with file IDs. Example: info ambientcg:Leather031
    Info {
        key: String,
        #[arg(long)]
        preview: Option<P>,
    },
    /// Estimate file traffic without downloading maps.
    Plan {
        key: String,
        #[command(flatten)]
        select: Select,
        #[arg(long)]
        out: Option<P>,
    },
    /// Download a trial. --save or --lock makes it permanent.
    Fetch {
        #[arg(required_unless_present = "plan")]
        key: Option<String>,
        #[arg(long, conflicts_with = "key")]
        plan: Option<P>,
        #[command(flatten)]
        select: Select,
        #[arg(long)]
        save: bool,
        #[arg(long)]
        lock: Option<P>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Promote a verified trial without network access.
    Save {
        #[arg(long)]
        snapshot: String,
        #[arg(long)]
        lock: Option<P>,
    },
    /// Check pinned library files.
    Verify {
        #[arg(long)]
        lock: P,
    },
    /// Recover exact bytes from local storage, raw directory or provider.
    Restore {
        #[arg(long)]
        lock: P,
        #[arg(long)]
        from: Option<P>,
        #[arg(long)]
        max_mib: Option<u64>,
    },
    /// Create an independent working copy.
    Stage {
        #[arg(
            long,
            required_unless_present = "snapshot",
            conflicts_with = "snapshot"
        )]
        lock: Option<P>,
        #[arg(long)]
        snapshot: Option<String>,
        #[arg(long,value_parser=["blender","raw","source","texturecraft","materialcraft"])]
        target: String,
        #[arg(long)]
        out: P,
        #[arg(long,value_parser=["gl","dx"])]
        convert_normal: Option<String>,
        /// Extract verified ZIP members in a separate tree with --target source.
        #[arg(long)]
        unpack: bool,
    },
    /// Update metadata or rebuild local index.
    Catalog {
        #[arg(value_parser=["update","rebuild"])]
        action: String,
    },
    /// Inspect effective cache policy.
    Config {
        #[arg(value_parser=["show","check"])]
        action: String,
    },
    /// Fetch an ordered JSON request array under one transfer budget.
    Batch {
        #[arg(long)]
        input: P,
        #[arg(long, default_value_t = 256)]
        max_mib: u64,
    },
    /// Inspect disk usage or plan eviction. Deletion requires prune --apply.
    Cache {
        #[arg(value_parser=["stats","prune"])]
        action: String,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        apply: bool,
        #[arg(long, conflicts_with = "apply")]
        dry_run: bool,
    },
}
#[derive(Args, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Select {
    #[arg(long,default_value="auto",value_parser=["auto","material","hdri","model","3d-model","decal","atlas","substance","plain-image","brush","terrain","hdri-element"])]
    kind: String,
    #[arg(long, default_value = "1k")]
    resolution: String,
    /// Map format or original extension, e.g. gltf, blend, sbsar or zip.
    #[arg(long, default_value = "auto")]
    format: String,
    #[arg(long,default_value="gl",value_parser=["gl","dx","native"])]
    normal: String,
    #[arg(long, value_delimiter = ',')]
    maps: Vec<String>,
    #[arg(long, value_delimiter = ',')]
    optional: Vec<String>,
    #[arg(long)]
    allow_fallback: bool,
    #[arg(long)]
    max_mib: Option<u64>,
    #[arg(long)]
    choose: Vec<String>,
    /// Original provider file ID or exact filename from info. Repeat to combine.
    #[arg(long = "file", conflicts_with = "all_files")]
    #[serde(alias = "files", skip_serializing_if = "Vec::is_empty")]
    file: Vec<String>,
    /// Keep all published downloads of this asset, including all resolutions.
    #[arg(long)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    all_files: bool,
    /// Omit external companion files for native selections.
    #[arg(long)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    no_dependencies: bool,
}
impl App {
    fn execute(&mut self, c: Cmd) -> Result<V> {
        match c {
            Cmd::Doctor { online } => self.doctor(online),
            Cmd::Batch { input, max_mib } => self.batch(&input, max_mib),
            Cmd::Config { .. } => Ok(self.config.clone()),
            Cmd::Cache {
                action, all, apply, ..
            } => {
                ensure!(action == "prune" || !(apply || all), "BAD_ARGUMENT");
                self.prune(all, apply, 0)
            }
            Cmd::Search {
                query,
                source,
                saved_only,
                limit,
                offset,
                sheet,
                kind,
            } => self.search(&query, source, saved_only, limit, offset, sheet, &kind),
            Cmd::Catalog { action } => self.catalog(action == "update"),
            Cmd::Info { key, preview } => {
                let mut v = self.info(&key, false)?;
                self.decorate(&mut v);
                if let Some(p) = preview {
                    self.preview(&mut v, Some(&p))?;
                }
                Ok(v)
            }
            Cmd::Plan { key, select, out } => {
                let p = self.plan(&key, &select, false)?;
                if let Some(f) = out {
                    write(&f, &p)?
                }
                Ok(p)
            }
            Cmd::Fetch {
                key,
                select,
                plan,
                save,
                lock,
                dry_run,
            } => {
                let p = if let Some(f) = plan {
                    let p = read(f)?;
                    check_doc(&p, "plan")?;
                    p
                } else {
                    self.plan(key.as_deref().context("BAD_KEY")?, &select, false)?
                };
                if dry_run {
                    return self.cost(p);
                }
                self.fetch(
                    p,
                    save || lock.is_some(),
                    lock.as_deref(),
                    select.max_mib,
                    None,
                )
            }
            Cmd::Save { snapshot, lock } => self.save(&snapshot, lock.as_deref()),
            Cmd::Verify { lock } => {
                let l = pin(&lock)?;
                let (p, v) = self.lookup(s(&l["snapshot"]), true)?;
                verify(&p, &v, Some(&l))?;
                self.result(&p, &v, Some(&lock))
            }
            Cmd::Restore {
                lock,
                from,
                max_mib,
            } => self.restore(&lock, from, max_mib),
            Cmd::Stage {
                lock,
                snapshot,
                target,
                out,
                convert_normal,
                unpack,
            } => self.stage(
                lock,
                snapshot,
                &target,
                &out,
                convert_normal.as_deref(),
                unpack,
            ),
        }
    }
}
fn issue(reason: &str) -> (i32, V) {
    let codes = [
        (
            2,
            "BAD_ARGUMENT BAD_SCHEMA BAD_CONFIG BAD_KEY BAD_PATH INVALID_DOCUMENT",
        ),
        (3, "OFFLINE_MISS SNAPSHOT_MISSING NO_VARIANT AMBIGUOUS"),
        (4, "NETWORK PROTOCOL HTTP"),
        (5, "CACHE_LIMIT INSUFFICIENT_SPACE BUDGET CONFLICT"),
        (6, "PLAN_CHANGED PIN_UNAVAILABLE INTEGRITY ARCHIVE IMAGE"),
    ];
    let (n, code) = reason
        .split(|c: char| !c.is_ascii_uppercase() && c != '_')
        .filter(|v| !v.is_empty())
        .find_map(|token| {
            codes
                .iter()
                .find_map(|(n, l)| l.split_whitespace().find(|v| *v == token).map(|v| (*n, v)))
        })
        .unwrap_or((5, "IO"));
    (
        n,
        json!({"code":code,"reason":reason,"retryable":n==4,"hint":(["","","Check arguments and schema","Supply exact local files or check info","Retry later or use offline storage","Check space, budget and output paths","Check original bytes and compare a new plan"][n as usize])}),
    )
}
pub fn run() -> i32 {
    let machine = std::env::args_os().any(|a| a == "--json");
    let mut command = String::new();
    let mut context = json!({});
    let mut warnings = vec![];
    let mut errors = vec![];
    let mut bytes = 0;
    let r = (|| -> Result<V> {
        let cli = match Cli::try_parse() {
            Ok(c) => c,
            Err(e) => {
                if e.exit_code() == 0 {
                    return Ok(json!({"help":e.to_string()}));
                }
                bail!("BAD_ARGUMENT {e}")
            }
        };
        command = std::env::args()
            .skip(1)
            .find(|a| {
                matches!(
                    a.as_str(),
                    "doctor"
                        | "batch"
                        | "search"
                        | "info"
                        | "fetch"
                        | "plan"
                        | "stage"
                        | "verify"
                        | "restore"
                        | "save"
                        | "catalog"
                        | "cache"
                        | "config"
                )
            })
            .unwrap_or_default();
        let mut app = App::new(&cli)?;
        let v = app.execute(cli.cmd);
        warnings = app.warnings;
        errors = app.errors;
        context = app.error_context;
        bytes = app.bytes;
        v
    })();
    let (n, status, data) = match r {
        Ok(v) if errors.is_empty() => (0, "ok", v),
        Ok(v) => (1, "partial", v),
        Err(e) => {
            let (n, mut i) = issue(&format!("{e:#}"));
            i["downloaded_bytes"] = json!(bytes);
            for (k, v) in context.as_object().into_iter().flatten() {
                i[k] = v.clone();
            }
            errors.push(i);
            (n, "error", V::Null)
        }
    };
    if machine {
        println!(
            "{}",
            json!({"schema_version":1,"command":command,"status":status,"data":data,"warnings":warnings,"errors":errors})
        )
    } else {
        for x in errors {
            eprintln!("{}", s(&x["reason"]))
        }
        for w in warnings {
            eprintln!("{w}")
        }
        if data["help"].is_string() {
            print!("{}", s(&data["help"]))
        } else if data["items"].is_array() {
            println!("{} results", list(&data["items"]).len());
            for i in list(&data["items"]) {
                if command == "batch" {
                    println!(
                        "{}  {}  {}",
                        i["request_id"], i["status"], i["data"]["snapshot"]
                    );
                    continue;
                }
                println!(
                    "{}  {}  {}",
                    s(&i["asset_key"]),
                    format_args!("[{}] {}", s(&i["kind"]), s(&i["title"])),
                    s(&i["provider"])
                )
            }
        } else if n < 2 {
            for f in list(&data["downloads"]) {
                println!(
                    "{}  {}  {} bytes  {}",
                    s(&f["file_id"]),
                    s(&f["resolution"]),
                    f["size"],
                    s(&f["name"])
                );
            }
            for (k, v) in data.as_object().into_iter().flatten() {
                if !v.is_object() && !v.is_array() {
                    println!("{k}  {v}")
                } else if v.is_array() {
                    println!("{k}  {} entries", list(v).len())
                }
            }
        }
    }
    n
}
mod provider;
use provider::*;
