use super::ReleaseFileEntry;
use crate::error::{CoreError, CoreResult};
use reqwest::{
    header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE, USER_AGENT},
    Client, Response, StatusCode,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    time::{Duration, Instant},
};

pub const DOWNLOAD_ATTEMPTS: u8 = 4;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(180);

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Manifest,
    Download,
    Apply,
    Verify,
    Rollback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgress {
    pub phase: UpdatePhase,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub files_done: usize,
    pub files_total: usize,
    pub file: Option<String>,
    pub attempt: Option<u8>,
}

impl UpdateProgress {
    pub(super) fn new(phase: UpdatePhase) -> Self {
        Self {
            phase, bytes_done: 0, bytes_total: 0, files_done: 0, files_total: 0,
            file: None, attempt: None,
        }
    }
}

type Progress<'a> = &'a mut (dyn FnMut(UpdateProgress) + Send);

pub(super) async fn manifest(
    client: &Client,
    url: &str,
    agent: &str,
    progress: Progress<'_>,
) -> CoreResult<String> {
    for attempt in 1..=DOWNLOAD_ATTEMPTS {
        let mut event = UpdateProgress::new(UpdatePhase::Manifest);
        event.attempt = (attempt > 1).then_some(attempt);
        progress(event);
        let result = async {
            let response = client.get(url).header(USER_AGENT, agent)
                .timeout(Duration::from_secs(20))
                .send().await?.error_for_status()?;
            response.text().await
        }.await;
        match result {
            Ok(value) => return Ok(value),
            Err(err) if retryable(&err) && attempt < DOWNLOAD_ATTEMPTS => backoff(attempt).await,
            Err(err) => return Err(CoreError::Internal(format!(
                "无法下载更新清单：{}", err.without_url()
            ))),
        }
    }
    unreachable!("download attempts are nonzero")
}

pub(super) fn prepare_cache(root: &Path, key: &str) -> CoreResult<std::path::PathBuf> {
    let current = root.join(key);
    fs::create_dir_all(&current)?;
    // Keep only the active signed release's cache; never delete anything outside this directory.
    for dir in fs::read_dir(root)?.flatten() {
        let name = dir.file_name();
        if name.to_str().is_some_and(|s| s != key && digest_name(s))
            && dir.file_type().is_ok_and(|kind| kind.is_dir())
        {
            let _ = fs::remove_dir_all(dir.path());
        }
    }
    Ok(current)
}

fn digest_name(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) struct Transfer<'a> {
    pub client: &'a Client,
    pub agent: &'a str,
    pub cache: &'a Path,
}

impl Transfer<'_> {
    pub(super) async fn download(
        &self,
        url: &str,
        entry: &ReleaseFileEntry,
        destination: &Path,
        event: &mut UpdateProgress,
        progress: Progress<'_>,
    ) -> CoreResult<()> {
        if !digest_name(&entry.sha256) {
            return Err(CoreError::Denied("无效的更新文件 SHA-256".into()));
        }
        let part = self.cache.join(format!("{}.part", entry.sha256));
        let base_bytes = event.bytes_done;
        let file_label = event.file.clone().unwrap_or_default();
        let mut failures = 0;
        if entry.size == 0 && !part.exists() {
            File::create(&part)?;
        }
        loop {
            let offset = partial_len(&part, entry.size)?;
            event.bytes_done = base_bytes + offset;
            event.attempt = (failures > 0).then_some(failures + 1);
            progress(event.clone());
            if offset == entry.size {
                if let Some(parent) = destination.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(&part, destination)?;
                // Recheck the exact staged file that the atomic installer will read.
                match verify(destination, entry) {
                    Ok(()) => break,
                    Err(err) => {
                        remove_partial(&part)?;
                        if failures + 1 >= DOWNLOAD_ATTEMPTS {
                            return Err(err);
                        }
                        failures += 1;
                        continue;
                    }
                }
            }
            let result = self.segment(url, &part, offset, entry.size, |n| {
                event.bytes_done = base_bytes + n;
                event.attempt = None;
                progress(event.clone());
            }).await;
            match result {
                Ok(()) => {}
                Err(SegmentError::Restart) => {
                    remove_partial(&part)?;
                    failures += 1;
                    if failures >= DOWNLOAD_ATTEMPTS {
                        return Err(CoreError::Internal(format!("服务器无法继续下载 {file_label}，请重试")));
                    }
                }
                Err(SegmentError::Retry(reason)) => {
                    failures += 1;
                    if failures >= DOWNLOAD_ATTEMPTS {
                        return Err(CoreError::Internal(format!(
                            "{file_label} 下载中断：{reason}。已保留已下载部分，可继续下载。"
                        )));
                    }
                    event.bytes_done = base_bytes + partial_len(&part, entry.size)?;
                    event.attempt = Some(failures + 1);
                    progress(event.clone());
                    backoff(failures).await;
                }
                Err(SegmentError::Stop(err)) => return Err(err),
            }
        }

        #[cfg(unix)]
        if entry.executable {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(destination, fs::Permissions::from_mode(0o755))?;
        }
        event.bytes_done = base_bytes + entry.size;
        event.files_done += 1;
        event.attempt = None;
        progress(event.clone());
        Ok(())
    }

    async fn segment(
        &self,
        url: &str,
        part: &Path,
        offset: u64,
        size: u64,
        mut received: impl FnMut(u64),
    ) -> Result<(), SegmentError> {
        let mut req = self.client.get(url).header(USER_AGENT, self.agent).header(ACCEPT_ENCODING, "identity");
        if offset > 0 {
            req = req.header(RANGE, format!("bytes={offset}-"));
        }
        let response = req.send().await.map_err(network_error)?;
        let (start, exclusive_end) = target_range(&response, offset, size)?;
        let mut response = response;
        let mut file = OpenOptions::new().create(true).write(true)
            .append(start > 0).truncate(start == 0).open(part).map_err(disk_error)?;
        let mut pos = start;
        let mut emitted_at = Instant::now();
        received(pos);
        while let Some(chunk) = response.chunk().await.map_err(network_error)? {
            let next = pos.checked_add(chunk.len() as u64).filter(|n| *n <= exclusive_end);
            let Some(next) = next else {
                return Err(SegmentError::Stop(CoreError::Denied("更新响应超出清单声明的文件大小".into())));
            };
            file.write_all(&chunk).map_err(disk_error)?;
            pos = next;
            if emitted_at.elapsed() >= PROGRESS_INTERVAL {
                received(pos);
                emitted_at = Instant::now();
            }
        }
        received(pos);
        if pos != exclusive_end {
            return Err(SegmentError::Retry("服务器提前结束了下载".into()));
        }
        file.flush().map_err(disk_error)
    }
}

fn target_range(response: &Response, offset: u64, size: u64) -> Result<(u64, u64), SegmentError> {
    let status = response.status();
    if status == StatusCode::OK {
        // Servers may ignore Range. Discard the prefix, never append a full response.
        return Ok((0, size));
    }
    if status == StatusCode::PARTIAL_CONTENT && offset > 0 {
        let range = response.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok());
        return range.and_then(|v| content_range(v, offset, size)).map(|end| (offset, end))
            .ok_or(SegmentError::Restart);
    }
    if status == StatusCode::RANGE_NOT_SATISFIABLE && offset > 0 {
        return Err(SegmentError::Restart);
    }
    if retry_status(status) {
        Err(SegmentError::Retry(format!("HTTP {status}")))
    } else {
        Err(SegmentError::Stop(CoreError::Internal(format!("服务器返回 HTTP {status}"))))
    }
}

fn content_range(header: &str, offset: u64, size: u64) -> Option<u64> {
    let (range, total) = header.strip_prefix("bytes ")?.split_once('/')?;
    let (first, last) = range.split_once('-')?;
    let (first, last, total) = (first.parse::<u64>().ok()?, last.parse::<u64>().ok()?, total.parse::<u64>().ok()?);
    (first == offset && total == size && first <= last && last < size).then(|| last + 1)
}

fn partial_len(path: &Path, size: u64) -> CoreResult<u64> {
    match fs::metadata(path) {
        Ok(meta) if meta.len() <= size => Ok(meta.len()),
        Ok(_) => { remove_partial(path)?; Ok(0) }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(err) => Err(err.into()),
    }
}

fn remove_partial(path: &Path) -> CoreResult<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn verify(path: &Path, entry: &ReleaseFileEntry) -> CoreResult<()> {
    let mut input = File::open(path)?;
    let mut sha = Sha256::new();
    let mut size = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let used = input.read(&mut buffer)?;
        if used == 0 { break; }
        sha.update(&buffer[..used]);
        size += used as u64;
    }
    if size != entry.size || hex::encode(sha.finalize()) != entry.sha256 {
        return Err(CoreError::Denied("更新文件大小或 SHA-256 校验不符，未安装".into()));
    }
    Ok(())
}

enum SegmentError {
    Restart,
    Retry(String),
    Stop(CoreError),
}

fn retry_status(status: StatusCode) -> bool {
    status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429)
}

fn retryable(err: &reqwest::Error) -> bool {
    err.status().map_or_else(|| err.is_connect() || err.is_timeout() || err.is_body() || err.is_request(), retry_status)
}

fn network_error(err: reqwest::Error) -> SegmentError {
    SegmentError::Retry(err.without_url().to_string())
}

fn disk_error(err: std::io::Error) -> SegmentError {
    SegmentError::Stop(err.into())
}

async fn backoff(attempt: u8) {
    tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::State, http::HeaderMap, response::IntoResponse, routing::get, Router,
    };
    use std::sync::{Arc, Mutex};

    #[test]
    fn content_range_must_match_signed_size_and_local_offset() {
        assert_eq!(content_range("bytes 5-9/10", 5, 10), Some(10));
        assert_eq!(content_range("bytes 5-7/10", 5, 10), Some(8));
        assert_eq!(content_range("bytes 4-9/10", 5, 10), None);
        assert_eq!(content_range("bytes 5-10/10", 5, 10), None);
        assert_eq!(content_range("bytes 5-9/11", 5, 10), None);
    }

    #[tokio::test]
    async fn existing_partial_is_resumed_or_safely_restarted() {
        let payload = b"one complete release asset";
        for use_range in [true, false] {
            let requests = Arc::new(Mutex::new(Vec::new()));
            let app = Router::new().route("/asset", get(move |State(seen): State<Arc<Mutex<Vec<String>>>>, headers: HeaderMap| async move {
                let range = headers.get(RANGE).unwrap().to_str().unwrap().to_string();
                seen.lock().unwrap().push(range);
                if use_range {
                    (StatusCode::PARTIAL_CONTENT, [(CONTENT_RANGE, format!("bytes 5-{}/{}", payload.len() - 1, payload.len()))], payload[5..].to_vec()).into_response()
                } else {
                    (StatusCode::OK, payload.to_vec()).into_response()
                }
            })).with_state(requests.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/asset", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let cache = tempfile::tempdir().unwrap();
            let entry = ReleaseFileEntry {
                sha256: hex::encode(Sha256::digest(payload)),
                size: payload.len() as u64,
                asset: None, platform: None, executable: false,
            };
            fs::write(cache.path().join(format!("{}.part", entry.sha256)), &payload[..5]).unwrap();
            let target = cache.path().join("staged");
            let mut snapshot = UpdateProgress::new(UpdatePhase::Download);
            let client = Client::new();
            let mut seen = Vec::new();
            Transfer { client: &client, agent: "fixture", cache: cache.path() }
                .download(&url, &entry, &target, &mut snapshot, &mut |p| seen.push(p.bytes_done)).await.unwrap();
            assert_eq!(requests.lock().unwrap().as_slice(), ["bytes=5-"]);
            assert!(seen.contains(&5));
            assert_eq!(seen.contains(&0), !use_range);
            assert_eq!(fs::read(&target).unwrap(), payload);
            server.abort();
        }
    }
}
