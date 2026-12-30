use super::*;
impl Default for Select {
    fn default() -> Self {
        Self {
            kind: "material".into(),
            resolution: "1k".into(),
            format: "auto".into(),
            normal: "gl".into(),
            maps: vec![],
            optional: vec![],
            allow_fallback: false,
            max_mib: None,
            choose: vec![],
            file: vec![],
            all_files: false,
            no_dependencies: false,
        }
    }
}
#[derive(Deserialize)]
struct Request {
    request_id: String,
    #[serde(alias = "key")]
    asset_key: String,
    #[serde(default)]
    save: bool,
    lock: Option<P>,
    #[serde(flatten)]
    select: Select,
}
impl App {
    pub fn batch(&mut self, path: &Path, max_mib: u64) -> Result<V> {
        let requests = read(path)?;
        let rows = requests
            .as_array()
            .context("BAD_ARGUMENT expected request array")?;
        let mut ids = Set::new();
        ensure!(
            rows.iter()
                .all(|v| !s(&v["request_id"]).is_empty() && ids.insert(s(&v["request_id"]))),
            "BAD_ARGUMENT request_id must be unique nonempty strings"
        );
        let mut items = vec![];
        let limit = max_mib.saturating_mul(M);
        let mut total = 0;
        for row in rows {
            self.bytes = 0;
            self.batch_remaining = Some(limit - total);
            let result = (|| -> Result<V> {
                let mut req: Request =
                    serde_json::from_value(row.clone()).context("BAD_ARGUMENT invalid request")?;
                if row.get("kind").is_none() {
                    req.select.kind = "auto".into();
                }
                let plan = self.plan(&req.asset_key, &req.select, false)?;
                let saved = req.save || req.lock.is_some();
                let data = self.fetch(plan, saved, req.lock.as_deref(), None, None)?;
                Ok(json!({"request_id":req.request_id,"data":data,"status":"ok"}))
            })();
            total += self.bytes;
            match result {
                Ok(v) => items.push(v),
                Err(e) => {
                    let mut err = issue(&format!("{e:#}")).1;
                    err["request_id"] = row["request_id"].clone();
                    err["downloaded_bytes"] = json!(self.bytes);
                    items
                        .push(json!({"request_id":row["request_id"],"status":"error","error":err}));
                    self.errors.push(err);
                }
            }
        }
        self.bytes = total;
        Ok(json!({"items":items,"downloaded_bytes":total,"budget_bytes":limit}))
    }
}
