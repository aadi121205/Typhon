//! HTTP GET with an on-disk cache that keeps working offline.

use crate::{CancelToken, Error, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_USER_AGENT: &str = "Typhon/0.1 (+https://github.com/aadi121205/Typhon)";
pub const FIRMWARE_HOST: &str = "firmware.ardupilot.org";
pub const AUTOTEST_HOST: &str = "autotest.ardupilot.org";

/// Bytes received and, when the server said so, bytes expected.
pub type DownloadProgress<'a> = &'a mut dyn FnMut(u64, Option<u64>);

/// Downloads files into a cache directory. Only the two ArduPilot hosts are contacted.
#[derive(Clone, Debug)]
pub struct Client {
    agent: ureq::Agent,
    cache_dir: PathBuf,
    #[cfg(test)]
    pub(crate) allow_loopback: bool,
}

/// How a cached file came to be returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Downloaded just now.
    Downloaded,
    /// The server confirmed the cached copy is current.
    Revalidated,
    /// Young enough that the server was not asked.
    Cached,
    /// The server could not be used, so this is an older copy.
    Offline { reason: String },
}

/// A file in the cache.
#[derive(Clone, Debug)]
pub struct Cached {
    pub path: PathBuf,
    /// When the content was last known to match the server.
    pub checked: SystemTime,
    pub freshness: Freshness,
}

impl Cached {
    pub fn age(&self) -> Duration {
        self.checked.elapsed().unwrap_or_default()
    }
    pub fn is_offline(&self) -> bool {
        matches!(self.freshness, Freshness::Offline { .. })
    }
    /// One line for the user, such as "offline, using a copy from 3 days ago".
    pub fn describe(&self) -> String {
        match &self.freshness {
            Freshness::Downloaded => "downloaded just now".into(),
            Freshness::Revalidated => "up to date".into(),
            Freshness::Cached => format!("checked {}", human_age(self.age())),
            Freshness::Offline { .. } => {
                format!("offline, using a copy from {}", human_age(self.age()))
            }
        }
    }
}

/// "just now", "5 minutes ago", "3 days ago".
pub fn human_age(age: Duration) -> String {
    let s = age.as_secs();
    let (n, unit) = match s {
        0..=59 => return "just now".into(),
        60..=3599 => (s / 60, "minute"),
        3600..=86_399 => (s / 3600, "hour"),
        _ => (s / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

#[derive(Serialize, Deserialize)]
struct Meta {
    url: String,
    etag: Option<String>,
    last_modified: Option<String>,
    checked: u64,
    size: u64,
    crc32: u32,
}

impl Client {
    /// Client with the default User-Agent and `~/.cache/typhon` (or `$XDG_CACHE_HOME/typhon`).
    pub fn new() -> Result<Self> {
        Ok(Self::with(DEFAULT_USER_AGENT, default_cache_dir()?))
    }

    pub fn with(user_agent: &str, cache_dir: impl Into<PathBuf>) -> Self {
        let agent = ureq::Agent::config_builder()
            .user_agent(user_agent)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(Duration::from_secs(20)))
            .max_redirects(3)
            .https_only(!cfg!(test))
            .build()
            .new_agent();
        Self {
            agent,
            cache_dir: cache_dir.into(),
            #[cfg(test)]
            allow_loopback: false,
        }
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    fn check_url(&self, url: &str) -> Result<()> {
        #[cfg(test)]
        if self.allow_loopback && url.starts_with("http://127.0.0.1:") {
            return Ok(());
        }
        let refuse = |reason| {
            Err(Error::UrlRefused {
                url: url.to_string(),
                reason,
            })
        };
        let Some(rest) = url.strip_prefix("https://") else {
            return refuse("only https is allowed");
        };
        let host = rest.split('/').next().unwrap_or_default();
        if host != FIRMWARE_HOST && host != AUTOTEST_HOST {
            return refuse("not an ArduPilot server");
        }
        Ok(())
    }

    /// Return `url` from the cache, asking the server first when the copy is older than `max_age`.
    /// If the server cannot be used and a copy exists, that copy is returned as [`Freshness::Offline`].
    pub fn fetch(
        &self,
        url: &str,
        max_age: Duration,
        limit: u64,
        progress: DownloadProgress,
        cancel: &CancelToken,
    ) -> Result<Cached> {
        self.check_url(url)?;
        let path = self.cache_dir.join(cache_name(url));
        let meta = self.load_meta(url, &path);
        if let Some(meta) = &meta {
            let checked = UNIX_EPOCH + Duration::from_secs(meta.checked);
            if checked.elapsed().is_ok_and(|age| age < max_age) {
                return Ok(Cached {
                    path,
                    checked,
                    freshness: Freshness::Cached,
                });
            }
        }
        match self.download(url, &path, meta.as_ref(), limit, progress, cancel) {
            Ok(freshness) => Ok(Cached {
                path,
                checked: SystemTime::now(),
                freshness,
            }),
            Err(Error::Cancelled) => Err(Error::Cancelled),
            // A definite "no such file" is an answer, not an outage.
            Err(
                e @ Error::Status {
                    code: 404 | 410, ..
                },
            ) => Err(e),
            Err(e) => match meta {
                Some(meta) => Ok(Cached {
                    path,
                    checked: UNIX_EPOCH + Duration::from_secs(meta.checked),
                    freshness: Freshness::Offline {
                        reason: e.to_string(),
                    },
                }),
                None => Err(e),
            },
        }
    }

    /// Drop a cached file, for example because it turned out to be unreadable.
    pub fn forget(&self, url: &str) {
        let path = self.cache_dir.join(cache_name(url));
        let _ = fs::remove_file(meta_path(&path));
        let _ = fs::remove_file(path);
    }

    /// Metadata of the cached copy, if the copy is intact.
    fn load_meta(&self, url: &str, path: &Path) -> Option<Meta> {
        let meta: Meta = serde_json::from_slice(&fs::read(meta_path(path)).ok()?).ok()?;
        if meta.url != url {
            return None;
        }
        let mut file = fs::File::open(path).ok()?;
        if file.metadata().ok()?.len() != meta.size {
            return None;
        }
        let mut crc = crc32fast::Hasher::new();
        let mut buf = vec![0; 64 * 1024];
        loop {
            match file.read(&mut buf).ok()? {
                0 => break,
                n => crc.update(&buf[..n]),
            }
        }
        (crc.finalize() == meta.crc32).then_some(meta)
    }

    fn download(
        &self,
        url: &str,
        path: &Path,
        old: Option<&Meta>,
        limit: u64,
        progress: DownloadProgress,
        cancel: &CancelToken,
    ) -> Result<Freshness> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let network = |reason: String| Error::Network {
            url: url.to_string(),
            reason,
        };
        let mut request = self.agent.get(url);
        if let Some(old) = old {
            if let Some(etag) = &old.etag {
                request = request.header("If-None-Match", etag);
            } else if let Some(date) = &old.last_modified {
                request = request.header("If-Modified-Since", date);
            }
        }
        let response = request.call().map_err(|e| network(e.to_string()))?;
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        let status = response.status().as_u16();
        if let (304, Some(old)) = (status, old) {
            let meta = Meta {
                url: url.to_string(),
                etag: old.etag.clone(),
                last_modified: old.last_modified.clone(),
                checked: unix_now(),
                size: old.size,
                crc32: old.crc32,
            };
            self.write_atomic(&meta_path(path), |f| {
                Ok(serde_json::to_writer(f, &meta).map_err(std::io::Error::from)?)
            })?;
            return Ok(Freshness::Revalidated);
        }
        if status != 200 {
            return Err(Error::Status {
                url: url.to_string(),
                code: status,
            });
        }
        let etag = header("etag");
        let last_modified = header("last-modified");
        // `content_length` is None for compressed or chunked transfers.
        let expected = response.body().content_length();
        let too_large = || Error::TooLarge {
            what: url.to_string(),
            limit,
        };
        if expected.is_some_and(|n| n > limit) {
            return Err(too_large());
        }
        let mut reader = response
            .into_body()
            .into_with_config()
            .limit(u64::MAX)
            .reader();
        let mut size = 0u64;
        let mut crc = crc32fast::Hasher::new();
        self.write_atomic(path, |file| {
            let mut buf = vec![0; 32 * 1024];
            progress(0, expected);
            loop {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let n = reader.read(&mut buf).map_err(|e| network(e.to_string()))?;
                if n == 0 {
                    break;
                }
                size += n as u64;
                if size > limit {
                    return Err(too_large());
                }
                crc.update(&buf[..n]);
                file.write_all(&buf[..n])?;
                progress(size, expected);
            }
            match expected {
                Some(expected) if expected != size => Err(Error::SizeMismatch {
                    what: url.to_string(),
                    expected,
                    actual: size,
                }),
                _ => Ok(()),
            }
        })?;
        let meta = Meta {
            url: url.to_string(),
            etag,
            last_modified,
            checked: unix_now(),
            size,
            crc32: crc.finalize(),
        };
        self.write_atomic(&meta_path(path), |f| {
            Ok(serde_json::to_writer(f, &meta).map_err(std::io::Error::from)?)
        })?;
        Ok(Freshness::Downloaded)
    }

    fn write_atomic(
        &self,
        path: &Path,
        write: impl FnOnce(&mut fs::File) -> Result<()>,
    ) -> Result<()> {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        fs::create_dir_all(&self.cache_dir)?;
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = self
            .cache_dir
            .join(format!(".tmp-{}-{n}", std::process::id()));
        let result = fs::File::create(&tmp)
            .map_err(Error::from)
            .and_then(|mut file| write(&mut file));
        let result = result.and_then(|()| fs::rename(&tmp, path).map_err(Error::from));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn meta_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".meta");
    name.into()
}

/// Readable file name for a URL, made unique by a checksum of the whole URL.
fn cache_name(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let safe: Vec<char> = rest
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_".contains(c) {
                c
            } else {
                '.'
            }
        })
        .collect();
    let tail: String = safe[safe.len().saturating_sub(120)..].iter().collect();
    format!("{:08x}-{tail}", crc32fast::hash(url.as_bytes()))
}

fn default_cache_dir() -> Result<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_CACHE_HOME")
        .or_else(|| absolute("HOME").map(|h| h.join(".cache")))
        .map(|p| p.join("typhon"))
        .ok_or_else(|| Error::NotFound("home directory (HOME is not set)".into()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// Temporary directory removed on drop.
    pub(crate) struct TempDir(pub PathBuf);
    impl TempDir {
        pub(crate) fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("typhon-fw-test-{}-{n}", std::process::id()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Answers each connection with the next canned response, recording the requests.
    fn serve(responses: Vec<Vec<u8>>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file.bin", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        std::thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                while reader.read_line(&mut request).unwrap() > 2 {}
                seen.lock().unwrap().push(request);
                stream.write_all(&response).unwrap();
            }
        });
        (url, log)
    }

    fn ok(headers: &str, body: &str) -> Vec<u8> {
        format!("HTTP/1.1 200 OK\r\nConnection: close\r\n{headers}\r\n\r\n{body}").into_bytes()
    }

    fn get(client: &Client, url: &str, max_age: u64) -> Result<Cached> {
        client.fetch(
            url,
            Duration::from_secs(max_age),
            1000,
            &mut |_, _| {},
            &CancelToken::new(),
        )
    }

    fn client(dir: &TempDir) -> Client {
        let mut c = Client::with(DEFAULT_USER_AGENT, &dir.0);
        c.allow_loopback = true;
        c
    }

    #[test]
    fn caches_revalidates_and_works_offline() {
        let dir = TempDir::new();
        let c = client(&dir);
        let (url, log) = serve(vec![
            ok("ETag: \"abc\"\r\nContent-Length: 5", "hello"),
            b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n".to_vec(),
            ok("Content-Length: 50", "cut short"),
        ]);
        let first = get(&c, &url, 0).unwrap();
        assert_eq!(first.freshness, Freshness::Downloaded);
        assert_eq!(fs::read(&first.path).unwrap(), b"hello");
        assert_eq!(get(&c, &url, 100).unwrap().freshness, Freshness::Cached);
        assert_eq!(get(&c, &url, 0).unwrap().freshness, Freshness::Revalidated);
        // A truncated transfer must not replace the good copy.
        assert!(get(&c, &url, 0).unwrap().is_offline());
        // Server gone.
        let offline = get(&c, &url, 0).unwrap();
        assert!(
            offline.is_offline() && offline.describe().contains("offline"),
            "{offline:?}"
        );
        assert_eq!(fs::read(&offline.path).unwrap(), b"hello");
        let log = log.lock().unwrap();
        assert!(log[0].to_lowercase().contains("user-agent: typhon/0.1 (+https://github.com/aadi121205/typhon)"));
        assert!(log[1].to_lowercase().contains("if-none-match: \"abc\""));
        // A damaged copy is not served.
        fs::write(&offline.path, b"hellO").unwrap();
        assert!(matches!(get(&c, &url, 100), Err(Error::Network { .. })));
        assert_eq!(
            fs::read_dir(&dir.0).unwrap().count(),
            2,
            "no temporary files left"
        );
    }

    #[test]
    fn limits_and_missing_files() {
        let dir = TempDir::new();
        let c = client(&dir);
        let big = "x".repeat(2000);
        let (url, _) = serve(vec![
            ok("Content-Length: 2000", &big),
            ok("X: y", &big),
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        ]);
        assert!(matches!(get(&c, &url, 0), Err(Error::TooLarge { .. })));
        assert!(matches!(get(&c, &url, 0), Err(Error::TooLarge { .. })));
        assert!(matches!(
            get(&c, &url, 0),
            Err(Error::Status { code: 404, .. })
        ));
        let cancel = CancelToken::new();
        cancel.cancel();
        let r = c.fetch(&url, Duration::ZERO, 10, &mut |_, _| {}, &cancel);
        assert!(matches!(r, Err(Error::Cancelled)));
    }

    #[test]
    fn only_ardupilot_hosts() {
        let c = Client::with("x", "/nonexistent");
        for url in [
            "http://firmware.ardupilot.org/a",
            "https://example.com/a",
            "https://firmware.ardupilot.org.example.com/a",
            "https://firmware.ardupilot.org@example.com/a",
            "https://firmware.ardupilot.org:444/a",
        ] {
            assert!(
                matches!(get(&c, url, 0), Err(Error::UrlRefused { .. })),
                "{url}"
            );
        }
    }

    #[test]
    fn ages() {
        assert_eq!(human_age(Duration::from_secs(5)), "just now");
        assert_eq!(human_age(Duration::from_secs(3600)), "1 hour ago");
        assert_eq!(human_age(Duration::from_secs(3 * 86400)), "3 days ago");
    }
}
