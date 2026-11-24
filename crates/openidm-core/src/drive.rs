//! Google Drive shared files use the original-file endpoint, never the HTML preview.
use std::collections::BTreeMap;
use std::sync::LazyLock;

use futures_util::StreamExt;
use regex::Regex;
use reqwest::header::{CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use reqwest::Client;
use url::Url;

use crate::engine::{self, EngineError, Job, Outcome, Progress};
use crate::naming::{category_for, http_url, resolve_filename};
use crate::video::{VideoFormat, VideoInfo};

pub fn file_id(input: &str) -> Option<String> {
    let url = http_url(input)?;
    if !matches!(url.host_str()?, "drive.google.com" | "docs.google.com" | "drive.usercontent.google.com") { return None; }
    let id = if let Some(path) = url.path().strip_prefix("/file/d/") {
        path.split('/').next()?.to_string()
    } else if matches!(url.path(), "/open" | "/uc" | "/download") {
        url.query_pairs().find(|(key, _)| key == "id")?.1.into_owned()
    } else { return None };
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')).then_some(id)
}

pub fn download_url(input: &str) -> Option<Url> {
    let id = file_id(input)?;
    let source = http_url(input)?;
    let mut url = Url::parse("https://drive.usercontent.google.com/download").ok()?;
    url.query_pairs_mut().append_pair("id", &id).append_pair("export", "download").append_pair("confirm", "t");
    for (key, value) in source.query_pairs() {
        if matches!(key.as_ref(), "resourcekey" | "authuser" | "uuid" | "at") {
            url.query_pairs_mut().append_pair(&key, &value);
        }
    }
    Some(url)
}

fn decode(value: &str) -> String {
    value.replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&amp;", "&")
}

fn attributes(tag: &str) -> BTreeMap<String, String> {
    static ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)([\w-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#).unwrap());
    ATTR.captures_iter(tag).map(|m| (m[1].to_ascii_lowercase(), decode(m.get(2).or_else(|| m.get(3)).or_else(|| m.get(4)).unwrap().as_str()))).collect()
}

/// Only replay Google's download form for this same file. Never follow arbitrary links in HTML.
fn confirmation(html: &str, base: &Url, id: &str) -> Option<Url> {
    static FORM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<form\b([^>]*)>(.*?)</form\s*>").unwrap());
    static INPUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<input\b[^>]*>").unwrap());
    for form in FORM.captures_iter(html) {
        let attrs = attributes(&form[1]);
        if attrs.get("id").map(String::as_str) != Some("download-form") { continue; }
        let mut url = base.join(attrs.get("action")?).ok()?;
        if url.origin() != base.origin() || !url.username().is_empty() || url.password().is_some() || url.path() != base.path() { return None; }
        let mut values: BTreeMap<String, String> = url.query_pairs().map(|(k,v)| (k.into_owned(), v.into_owned())).collect();
        for tag in INPUT.find_iter(&form[2]) {
            let attrs = attributes(tag.as_str());
            if let (Some(name), Some(value)) = (attrs.get("name"), attrs.get("value")) { values.insert(name.clone(), value.clone()); }
        }
        if values.get("id").map(String::as_str) != Some(id) { return None; }
        url.set_query(None);
        url.query_pairs_mut().extend_pairs(values);
        return Some(url);
    }
    None
}

struct Resolved { url: Url, filename: String, size: u64 }

async fn resolve(client: &Client, input: &str, headers: &BTreeMap<String, String>) -> Result<Resolved, EngineError> {
    let id = file_id(input).ok_or_else(|| EngineError::Video("Gunakan tautan satu berkas Google Drive, bukan folder.".into()))?;
    tokio::time::timeout(std::time::Duration::from_secs(120), resolve_url(client, download_url(input).unwrap(), &id, headers)).await
        .map_err(|_| EngineError::Video("Analisis Google Drive melewati batas waktu. Coba lagi.".into()))?
}

async fn resolve_url(client: &Client, endpoint: Url, id: &str, headers: &BTreeMap<String, String>) -> Result<Resolved, EngineError> {
    let mut url = endpoint.clone();
    for _ in 0..3 {
        let mut request = client.get(url.clone()).header(RANGE, "bytes=0-0");
        for (name, value) in crate::protocol::filter_headers(headers) { request = request.header(name, value); }
        let response = request.send().await.map_err(|e| EngineError::Network(e.to_string()))?;
        if response.url().host_str() == Some("accounts.google.com") { return Err(EngineError::LoginRequired); }
        if !response.status().is_success() { return Err(EngineError::Rejected(response.status().as_u16())); }
        let disposition = response.headers().get(CONTENT_DISPOSITION).and_then(|h| h.to_str().ok()).filter(|h| !h.is_empty());
        let html = response.headers().get(CONTENT_TYPE).and_then(|h| h.to_str().ok()).is_some_and(|s| s.to_ascii_lowercase().contains("text/html"));
        if disposition.is_some() || !html {
            let filename = resolve_filename(None, disposition, &Url::parse(&format!("https://drive.google.com/drive-{id}")).unwrap());
            let size = response.headers().get(CONTENT_RANGE).and_then(|h| h.to_str().ok()).and_then(|h| h.rsplit('/').next()).and_then(|s| s.parse().ok())
                .or_else(|| response.content_length().filter(|_| response.status() != reqwest::StatusCode::PARTIAL_CONTENT)).unwrap_or(0);
            // Keep this endpoint, so session cookies are not reused at a different host after redirect.
            return Ok(Resolved { url, filename, size });
        }
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| EngineError::Network(e.to_string()))?;
            if bytes.len() + chunk.len() > 1024 * 1024 { break; }
            bytes.extend_from_slice(&chunk);
        }
        let page = String::from_utf8_lossy(&bytes);
        let Some(next) = confirmation(&page, &endpoint, id) else {
            return Err(EngineError::Video("Google Drive belum memberikan berkas. Periksa izin akses atau kuota unduhan; untuk berkas privat, gunakan tombol unduh di browser agar sesi login ikut terbawa.".into()));
        };
        if next == url { break; }
        url = next;
    }
    Err(EngineError::Video("Konfirmasi unduhan Google Drive gagal. Coba unduh melalui browser.".into()))
}

pub async fn info(client: &Client, input: &str, headers: &BTreeMap<String, String>) -> Result<VideoInfo, String> {
    let file = resolve(client, input, headers).await.map_err(|e| e.user_message())?;
    let category = category_for(&file.filename).to_string();
    let ext = file.filename.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("").to_string();
    Ok(VideoInfo { url: input.into(), title: file.filename.clone(), filename: file.filename, category: category.clone(), thumbnail: String::new(),
        duration: 0, duration_formatted: String::new(), filesize: file.size,
        filesize_formatted: if file.size > 0 { format!("{:.1} MB", file.size as f64 / 1048576.0) } else { "Ukuran asli".into() },
        is_stream: false, is_folder: false, direct: true,
        formats: vec![VideoFormat { format_id: "direct".into(), quality: "Berkas asli Google Drive".into(), resolution: "Original".into(), ext,
            filesize: file.size, filesize_formatted: String::new(), has_video: category == "Video", has_audio: matches!(category.as_str(), "Video" | "Music") }] })
}

pub async fn download(client: &Client, job: &Job, cfg: &engine::EngineConfig, progress: &Progress,
    stop: tokio_util::sync::CancellationToken, first: Option<tokio::sync::oneshot::Sender<()>>) -> Result<Outcome, EngineError> {
    let resolved = tokio::select! {
        _ = stop.cancelled() => return Ok(Outcome::Paused),
        result = resolve(client, job.url.as_str(), &job.headers) => result?,
    };
    let direct = Job { id: job.id.clone(), url: resolved.url, headers: job.headers.clone(), part_path: job.part_path.clone(),
        final_path: job.final_path.clone(), expected_size: resolved.size };
    engine::run(client, &direct, cfg, progress, stop, first).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_file_links_preserve_access_parameters() {
        for input in ["https://drive.google.com/file/d/abc_123/view?resourcekey=key&authuser=2", "https://docs.google.com/open?id=abc_123&resourcekey=key&authuser=2"] {
            assert_eq!(file_id(input).as_deref(), Some("abc_123"));
            let url = download_url(input).unwrap();
            let pairs: BTreeMap<_,_> = url.query_pairs().collect();
            assert_eq!(pairs.get("resourcekey").map(|s| s.as_ref()), Some("key"));
            assert_eq!(pairs.get("authuser").map(|s| s.as_ref()), Some("2"));
            assert_eq!(pairs.get("confirm").map(|s| s.as_ref()), Some("t"));
        }
        for input in ["https://drive.google.com/drive/folders/abc", "https://drive.google.com.evil.test/file/d/abc/view", "https://docs.google.com/document/d/abc/edit"] { assert!(file_id(input).is_none()); }
    }
    #[test]
    fn warning_form_keeps_uuid_and_cannot_change_the_file_or_host() {
        let base = download_url("https://drive.google.com/file/d/abc/view").unwrap();
        let form = r#"<form id="download-form" action="https://drive.usercontent.google.com/download?export=download&amp;confirm=t"><input value='abc' name='id'><input name="uuid" value="one&amp;two"></form>"#;
        let url = confirmation(form, &base, "abc").unwrap();
        assert!(url.query_pairs().any(|(k,v)| k == "uuid" && v == "one&two"));
        assert!(confirmation(form, &base, "different").is_none());
        assert!(confirmation(&form.replace("drive.usercontent.google.com", "evil.test"), &base, "abc").is_none());
        assert!(confirmation("<html>Sign in</html>", &base, "abc").is_none());
    }

    #[tokio::test]
    async fn confirmation_resolves_the_original_file_and_engine_downloads_exact_bytes() {
        use axum::{Router, routing::get, http::HeaderMap};
        let data = b"original-drive-file-content";
        let app = Router::new().route("/download", get(move |uri: axum::http::Uri, headers: HeaderMap| async move {
            assert_eq!(headers.get("cookie").unwrap(), "session=test");
            if uri.query().is_some_and(|q| q.contains("uuid=confirmed")) {
                ([("content-type", "application/zip"), ("content-disposition", "attachment; filename=archive.zip")], data.to_vec())
            } else {
                ([("content-type", "text/html"), ("content-disposition", "")], br#"<form id="download-form" action="/download"><input name="id" value="abc"><input name="uuid" value="confirmed"></form>"#.to_vec())
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Url::parse(&format!("http://{}/download", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = engine::build_client();
        let headers = BTreeMap::from([("Cookie".into(), "session=test".into())]);
        let resolved = resolve_url(&client, endpoint, "abc", &headers).await.unwrap();
        assert_eq!(resolved.filename, "archive.zip");
        let dir = tempfile::tempdir().unwrap();
        let job = Job { id: "drive-test".into(), url: resolved.url, headers, final_path: dir.path().join("archive.zip"),
            part_path: dir.path().join("archive.zip.part"), expected_size: resolved.size };
        engine::run(&client, &job, &engine::EngineConfig::default(), &Progress::default(), tokio_util::sync::CancellationToken::new(), None).await.unwrap();
        assert_eq!(tokio::fs::read(job.final_path).await.unwrap(), data);
        server.abort();
    }

    #[tokio::test]
    async fn html_refusal_is_an_error_instead_of_a_successful_download() {
        use axum::{Router, routing::get};
        let app = Router::new().route("/download", get(|| async { axum::response::Html("<html>Quota exceeded or sign in required</html>") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Url::parse(&format!("http://{}/download", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = resolve_url(&engine::build_client(), endpoint, "abc", &BTreeMap::new()).await;
        assert!(matches!(result, Err(EngineError::Video(_))));
        server.abort();
    }
}
