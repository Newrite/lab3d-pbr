//! Bounded HTTP transfers and conditional caching. Never persist redirect targets:
//! ambientCG can issue short-lived signed URLs.
use super::*;
use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    header::{self, HeaderMap, HeaderName},
};
use std::io::Seek;

const MAX_META: u64 = 64 * M;
const MAX_PREVIEW: u64 = 12 * M;
const ATTEMPTS: u32 = 3;

pub(super) fn client() -> Result<Client> {
    let builder = Client::builder()
        .user_agent(format!("Lab3D-PBR/{VER}"))
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .https_only(!cfg!(test));
    #[cfg(test)]
    let builder = builder.no_proxy();
    builder.build().context("NETWORK client initialization")
}

#[derive(Clone, Copy, PartialEq)]
enum Resource {
    Meta,
    Preview,
    File,
}

fn trusted(url: &Url, resource: Resource) -> Result<&'static str> {
    #[cfg(test)]
    if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
        return Ok("test");
    }
    ensure!(
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none(),
        "PROTOCOL rejected URL"
    );
    match (resource, url.host_str()) {
        (Resource::Meta, Some("api.polyhaven.com"))
        | (Resource::Preview, Some("cdn.polyhaven.com"))
        | (Resource::File, Some("dl.polyhaven.org")) => Ok("polyhaven"),
        (Resource::Meta, Some("ambientcg.com"))
        | (Resource::Preview, Some("acg-media.struffelproductions.com"))
        | (Resource::File, Some("ambientcg.com" | "acg-download.struffelproductions.com")) => {
            Ok("ambientcg")
        }
        _ => bail!("PROTOCOL untrusted provider endpoint"),
    }
}

fn header_value(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

fn retry_delay(headers: &HeaderMap, attempt: u32) -> Result<Duration> {
    let delay = header_value(headers, header::RETRY_AFTER).and_then(|value| {
        value.parse::<u64>().ok().or_else(|| {
            let time = chrono::DateTime::parse_from_rfc2822(value).ok()?;
            Some((time.timestamp() - chrono::Utc::now().timestamp()).max(0) as u64)
        })
    });
    let delay = delay
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_millis(250 << attempt));
    ensure!(
        delay <= Duration::from_secs(60),
        "HTTP Retry-After exceeds 60 seconds"
    );
    Ok(delay)
}

#[derive(Serialize, Deserialize)]
struct Validators {
    received: u64,
    ttl: u64,
    etag: Option<String>,
    modified: Option<String>,
    no_store: bool,
    must_validate: bool,
}

fn seconds() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Validators {
    fn new(headers: &HeaderMap, previous: Option<&Self>, ttl: u64) -> Self {
        let mut policy = Self {
            received: seconds(),
            ttl: previous
                .filter(|_| !headers.contains_key(header::CACHE_CONTROL))
                .map_or(ttl, |value| value.ttl.min(ttl)),
            etag: header_value(headers, header::ETAG)
                .map(str::to_owned)
                .or_else(|| previous.and_then(|value| value.etag.clone())),
            modified: header_value(headers, header::LAST_MODIFIED)
                .map(str::to_owned)
                .or_else(|| previous.and_then(|value| value.modified.clone())),
            no_store: false,
            must_validate: previous.is_some_and(|value| value.must_validate),
        };
        if headers.contains_key(header::CACHE_CONTROL) {
            policy.must_validate = false;
            for value in headers.get_all(header::CACHE_CONTROL) {
                for directive in value.to_str().unwrap_or("").split(',') {
                    let directive = directive.trim().to_ascii_lowercase();
                    match directive.as_str() {
                        "no-store" => policy.no_store = true,
                        "no-cache" => {
                            policy.must_validate = true;
                            policy.ttl = 0;
                        }
                        "must-revalidate" => policy.must_validate = true,
                        _ => {
                            if let Some(age) = directive
                                .strip_prefix("max-age=")
                                .and_then(|v| v.trim_matches('"').parse::<u64>().ok())
                            {
                                policy.ttl = policy.ttl.min(age);
                            }
                        }
                    }
                }
            }
        }
        let age = header_value(headers, header::AGE)
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        policy.ttl = policy.ttl.saturating_sub(age);
        policy
    }

    fn fresh(&self, ttl: u64) -> bool {
        seconds().saturating_sub(self.received) < self.ttl.min(ttl)
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    policy: Validators,
    payload: V,
}

struct Transfer<'a> {
    resource: Resource,
    expected: Option<u64>,
    limit: u64,
    previous: Option<&'a Validators>,
}

impl Transfer<'_> {
    fn remaining(&self, bytes: u64) -> Result<u64> {
        let available = self.limit.saturating_sub(bytes);
        ensure!(
            available > 0 && self.expected.is_none_or(|size| size <= available),
            "BUDGET expected {:?} bytes, remaining {available}",
            self.expected
        );
        Ok(available)
    }
}

enum Reply {
    Body(Box<Response>),
    Unchanged(HeaderMap),
    Retry(Duration),
}

fn stream(
    response: &mut Response,
    output: &mut File,
    expected: Option<u64>,
    available: u64,
    bytes: &mut u64,
) -> Result<bool> {
    let announced = response.content_length();
    if let (Some(size), Some(length)) = (expected, announced) {
        ensure!(
            size == length,
            "INTEGRITY expected {size} bytes, Content-Length {length}"
        );
    }
    let size = announced.or(expected);
    ensure!(
        size.is_none_or(|length| length <= available),
        "BUDGET received Content-Length {size:?}, remaining {available}"
    );
    let mut buffer = [0; 64 * 1024];
    let mut total = 0;
    loop {
        if announced == Some(total) {
            break;
        }
        let left = available - total;
        ensure!(
            left > 0,
            "BUDGET stream reached {available} bytes without known end"
        );
        let read_limit = left.min(buffer.len() as u64) as usize;
        let count = match response.read(&mut buffer[..read_limit]) {
            Ok(0) => break,
            Ok(count) => count,
            Err(_) => return Ok(false),
        };
        total += count as u64;
        *bytes += count as u64;
        ensure!(
            expected.is_none_or(|length| total <= length),
            "INTEGRITY oversized body"
        );
        output.write_all(&buffer[..count])?;
    }
    ensure!(
        size.is_none_or(|length| length == total),
        "INTEGRITY expected {size:?} bytes, received {total}"
    );
    Ok(true)
}

impl App {
    fn request(&self, url: &Url, transfer: &Transfer, attempt: u32) -> Result<Reply> {
        let provider = trusted(url, transfer.resource)?;
        let mut target = url.clone();
        for hop in 0..=4 {
            ensure!(
                trusted(&target, transfer.resource)? == provider,
                "PROTOCOL cross-provider redirect"
            );
            let mut request = self
                .client
                .get(target.clone())
                .timeout(Duration::from_secs(
                    if transfer.resource == Resource::File {
                        3600
                    } else {
                        120
                    },
                ))
                .header(header::ACCEPT_ENCODING, "identity");
            if let Some(old) = transfer.previous {
                if let Some(etag) = &old.etag {
                    request = request.header(header::IF_NONE_MATCH, etag);
                }
                if let Some(modified) = &old.modified {
                    request = request.header(header::IF_MODIFIED_SINCE, modified);
                }
            }
            let response = match request.send() {
                Ok(response) => response,
                Err(_) if attempt + 1 < ATTEMPTS => {
                    return Ok(Reply::Retry(retry_delay(&HeaderMap::new(), attempt)?));
                }
                Err(error) => bail!("NETWORK {provider} {}", error.without_url()),
            };
            let status = response.status();
            if status == StatusCode::NOT_MODIFIED {
                ensure!(transfer.previous.is_some(), "PROTOCOL unexpected HTTP 304");
                return Ok(Reply::Unchanged(response.headers().clone()));
            }
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
                ensure!(hop < 4, "PROTOCOL too many redirects");
                let location = header_value(response.headers(), header::LOCATION)
                    .context("PROTOCOL no redirect location")?;
                target = target.join(location).context("PROTOCOL invalid redirect")?;
                continue;
            }
            if matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504)
                && attempt + 1 < ATTEMPTS
            {
                return Ok(Reply::Retry(retry_delay(response.headers(), attempt)?));
            }
            ensure!(
                status == StatusCode::OK,
                "HTTP {} {provider}",
                status.as_u16()
            );
            return Ok(Reply::Body(Box::new(response)));
        }
        bail!("PROTOCOL redirect limit")
    }

    fn transfer(
        &mut self,
        url: &str,
        transfer: Transfer,
        output: &mut File,
    ) -> Result<(HeaderMap, bool)> {
        ensure!(!self.offline, "OFFLINE_MISS cached response unavailable");
        let url = Url::parse(url).context("PROTOCOL invalid URL")?;
        let provider = trusted(&url, transfer.resource)?;
        let lock_dir = dir(&self.cache.join(".http-locks"))?;
        let mut lease = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_dir.join(format!("{provider}.lock")))?;
        for attempt in 0..ATTEMPTS {
            let mut used = if transfer.resource == Resource::File {
                self.bytes
            } else {
                0
            };
            let available = transfer.remaining(used)?;
            fs2::FileExt::lock_exclusive(&lease)?;
            let delay = lease.metadata()?.modified()?.elapsed().unwrap_or_default();
            std::thread::sleep(Duration::from_millis(150).saturating_sub(delay));
            lease.rewind()?;
            lease.write_all(&[1])?;
            let reply = self.request(&url, &transfer, attempt)?;
            let delay = match reply {
                Reply::Unchanged(headers) => return Ok((headers, true)),
                Reply::Retry(delay) => delay,
                Reply::Body(mut response) => {
                    output.set_len(0)?;
                    output.rewind()?;
                    let result = stream(
                        &mut response,
                        output,
                        transfer.expected,
                        available,
                        &mut used,
                    );
                    if transfer.resource == Resource::File {
                        self.bytes = used;
                    }
                    if result? {
                        return Ok((response.headers().clone(), false));
                    }
                    ensure!(
                        attempt + 1 < ATTEMPTS,
                        "NETWORK interrupted transfer for {provider}"
                    );
                    retry_delay(&HeaderMap::new(), attempt)?
                }
            };
            fs2::FileExt::unlock(&lease)?;
            std::thread::sleep(delay);
        }
        bail!("NETWORK attempts exhausted")
    }

    pub(super) fn download(
        &mut self,
        url: &str,
        path: &Path,
        expected: Option<u64>,
        budget: u64,
    ) -> Result<()> {
        ensure!(!self.offline, "OFFLINE_MISS requested file");
        parent(path)?;
        let mut file = File::create_new(path)?;
        let transfer = Transfer {
            resource: Resource::File,
            expected,
            limit: budget,
            previous: None,
        };
        if let Err(e) = self.transfer(url, transfer, &mut file) {
            drop(file);
            fs::remove_file(path)?;
            return Err(e);
        }
        file.sync_all()?;
        Ok(())
    }

    fn entry(&self, category: &str, id: &str) -> Option<Entry> {
        let path = self.cached(category, id).ok()?;
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    }

    pub(super) fn cached_meta(&self, url: &str) -> Option<V> {
        if url == "index" {
            return read(self.cached("index", &sha(url)).ok()?).ok();
        }
        let entry = self.entry("metadata", &sha(url))?;
        let ttl = self.policy.metadata_ttl_hours.saturating_mul(3600);
        if entry.policy.must_validate && !entry.policy.fresh(ttl) {
            return None;
        }
        Some(entry.payload)
    }

    fn check_fresh(&mut self, policy: &Validators, ttl: u64, refresh: bool) -> Result<bool> {
        if policy.fresh(ttl) && !refresh {
            return Ok(true);
        }
        if self.offline {
            ensure!(!policy.must_validate, "OFFLINE_MISS validation required");
            self.warnings
                .push("Using expired response offline (stale=true)".into());
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn meta(&mut self, url: &str, refresh: bool) -> Result<V> {
        let id = sha(url);
        let ttl = self.policy.metadata_ttl_hours.saturating_mul(3600);
        let old = self.entry("metadata", &id);
        if let Some(entry) = &old
            && self.check_fresh(&entry.policy, ttl, refresh)?
        {
            self.touch(&self.cached("metadata", &id)?);
            return Ok(entry.payload.clone());
        }
        let previous = old.as_ref().map(|entry| &entry.policy);
        let mut temp = tempfile::NamedTempFile::new_in(&self.cache)?;
        let transfer = Transfer {
            resource: Resource::Meta,
            expected: None,
            limit: MAX_META,
            previous,
        };
        let (headers, unchanged) = self.transfer(url, transfer, temp.as_file_mut())?;
        let policy = Validators::new(&headers, previous.filter(|_| unchanged), ttl);
        if policy.no_store && old.is_some() {
            // Invalidate a previously cacheable response after a policy change.
            fs::remove_file(self.cached("metadata", &id)?)?;
        }
        let payload = if unchanged {
            old.context("PROTOCOL empty metadata")?.payload
        } else {
            temp.rewind()?;
            serde_json::from_reader(&mut temp).context("PROTOCOL invalid metadata")?
        };
        ensure!(payload.is_object(), "PROTOCOL expected metadata object");
        if !policy.no_store {
            let entry = Entry { policy, payload };
            self.put("metadata", &id, &serde_json::to_vec(&entry)?)?;
            return Ok(entry.payload);
        }
        Ok(payload)
    }

    pub(super) fn thumb(&mut self, url: &str) -> Result<P> {
        let id = sha(url);
        let sidecar = sha(format!("preview:{url}"));
        let ttl = self.policy.metadata_ttl_hours.saturating_mul(3600);
        let path = self.cached("preview", &id)?;
        let old = self
            .entry("preview", &sidecar)
            .filter(|entry| fs::read(&path).is_ok_and(|bytes| entry.payload == sha(bytes)));
        if let Some(entry) = &old
            && self.check_fresh(&entry.policy, ttl, false)?
        {
            self.touch(&path);
            self.touch(&self.cached("preview", &sidecar)?);
            return Ok(path);
        }
        let previous = old.as_ref().map(|entry| &entry.policy);
        let transfer = Transfer {
            resource: Resource::Preview,
            expected: None,
            limit: MAX_PREVIEW,
            previous,
        };
        let mut temp = tempfile::NamedTempFile::new_in(&self.cache)?;
        let (headers, unchanged) = self.transfer(url, transfer, temp.as_file_mut())?;

        let policy = Validators::new(&headers, previous.filter(|_| unchanged), ttl);
        if unchanged {
            ensure!(old.is_some(), "PROTOCOL empty preview");
            self.touch(&path);
        }
        if policy.no_store {
            if old.is_some() {
                fs::remove_file(self.cached("preview", &sidecar)?)?;
            }
            if unchanged {
                temp.write_all(&fs::read(&path)?)?;
            }
            if old.is_some() {
                fs::remove_file(&path)?;
            }
            let path = temp.path().to_owned();
            self.ephemeral.push(temp);
            return Ok(path);
        }
        let bytes = fs::read(if unchanged { &path } else { temp.path() })?;
        if !unchanged {
            self.put("preview", &id, &bytes)?;
        }
        let record = Entry {
            policy,
            payload: json!(sha(&bytes)),
        };
        self.put("preview", &sidecar, &serde_json::to_vec(&record)?)?;
        Ok(path)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread, time::Instant};

    // Each response closes its connection, including deliberately truncated bodies.
    fn serve(replies: Vec<&'static str>) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/material", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let deadline = Instant::now() + Duration::from_secs(8);
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "missing request");
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(err) => panic!("{err}"),
                    }
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    let count = socket.read(&mut buffer).unwrap();
                    assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                }
                requests.push(String::from_utf8(request).unwrap().to_ascii_lowercase());
                socket.write_all(reply.as_bytes()).unwrap();
            }
            requests
        });
        (url, handle)
    }

    const BUSY: &str =
        "HTTP/1.1 503 Busy\r\nRetry-After: 0\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
    const RATE: &str = "HTTP/1.1 429 Rate limit\r\nRetry-After: 0\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
    const COMPLETE: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nabcde";
    const TRUNCATED: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nab";

    #[test]
    fn bounded_retries_and_expired_url() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::test(root.path());
        let target = root.path().join("map");
        let (url, server) = serve(vec![RATE, BUSY, COMPLETE]);
        app.download(&url, &target, Some(5), 5).unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].contains("user-agent: lab3d-pbr/"));
        assert_eq!(fs::read(&target).unwrap(), b"abcde");
        let target = root.path().join("unavailable");
        let (url, server) = serve(vec![BUSY; 3]);
        let error = app.download(&url, &target, Some(5), 10).unwrap_err();
        assert!(error.to_string().contains("HTTP 503"));
        assert_eq!(server.join().unwrap().len(), 3);
        let (url, server) = serve(vec![
            "HTTP/1.1 403 Expired\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ]);
        let error = app
            .download(&format!("{url}?signature=secret"), &target, Some(5), 10)
            .unwrap_err();
        assert!(error.to_string().contains("HTTP 403"));
        assert!(!error.to_string().contains("secret"));
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn restart_after_interruption_and_charge_every_byte() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::test(root.path());
        let target = root.path().join("map");
        let (url, server) = serve(vec![TRUNCATED, COMPLETE]);
        app.download(&url, &target, Some(5), 7).unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(!requests[1].contains("range:"));
        assert_eq!(fs::read(&target).unwrap(), b"abcde");
        assert_eq!(app.bytes, 7);
        let (url, server) = serve(vec![TRUNCATED]);
        let other = root.path().join("other");
        let error = app.download(&url, &other, Some(5), 12).unwrap_err();
        assert!(error.to_string().contains("BUDGET"));
        assert_eq!(app.bytes, 9);
        assert!(!other.exists());
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn rejects_wrong_size_and_over_budget_stream() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::test(root.path());
        let target = root.path().join("map");
        let (url, server) = serve(vec![COMPLETE]);
        let error = app.download(&url, &target, Some(4), 5).unwrap_err();
        assert!(error.to_string().contains("INTEGRITY"));
        server.join().unwrap();
        let (url, server) = serve(vec!["HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nabcde"]);
        let error = app.download(&url, &target, None, 4).unwrap_err();
        assert!(error.to_string().contains("BUDGET"));
        assert_eq!(app.bytes, 4);
        assert!(!target.exists());
        server.join().unwrap();
    }

    #[test]
    fn cached_metadata_revalidates_and_offline_never_connects() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::test(root.path());
        let (url, server) = serve(vec![
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nETag: \"abc\"\r\nCache-Control: max-age=60\r\nConnection: close\r\n\r\n{}",
            "HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=0\r\nConnection: close\r\n\r\n",
        ]);
        assert_eq!(app.meta(&url, false).unwrap(), json!({}));
        assert_eq!(app.meta(&url, false).unwrap(), json!({}));
        assert_eq!(app.meta(&url, true).unwrap(), json!({}));
        let requests = server.join().unwrap();
        assert!(requests[1].contains("if-none-match: \"abc\""));
        app.offline = true;
        assert_eq!(app.meta(&url, false).unwrap(), json!({}));
        assert!(app.warnings.iter().any(|w| w.contains("stale=true")));
        let error = app.meta(&format!("{url}/miss"), false).unwrap_err();
        assert!(error.to_string().contains("OFFLINE_MISS"));
        assert_eq!(app.bytes, 0);
    }

    #[test]
    fn forbidden_redirect_and_no_store() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::test(root.path());
        let (url, server) = serve(vec![
            "HTTP/1.1 302 Found\r\nLocation: https://dl.polyhaven.org.invalid/file\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{}",
        ]);
        assert!(
            app.meta(&url, false)
                .unwrap_err()
                .to_string()
                .contains("PROTOCOL")
        );
        assert_eq!(app.meta(&url, false).unwrap(), json!({}));
        server.join().unwrap();
        app.offline = true;
        assert!(
            app.meta(&url, false)
                .unwrap_err()
                .to_string()
                .contains("OFFLINE_MISS")
        );
    }
}
