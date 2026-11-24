use std::collections::BTreeMap;
use axum::{body::Body, http::{HeaderMap, Response}, routing::get, Router};
use openidm_core::engine::{self, EngineConfig, EngineError, Job, Outcome, Progress};
use tokio_util::sync::CancellationToken;

async fn server(refuse_after_probe: bool) -> (reqwest::Client, String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route("/download", get(move |headers: HeaderMap| async move {
        let range = headers.get("range").and_then(|v| v.to_str().ok()).unwrap_or("");
        if range.is_empty() || (refuse_after_probe && range != "bytes=0-0") {
            return Response::builder().header("content-type", "text/html").body(Body::from("<html>Google Drive - Quota exceeded</html>")).unwrap();
        }
        let data = b"original file content";
        let (from, to) = range.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
        let from: usize = from.parse().unwrap();
        let to: usize = to.parse().unwrap();
        Response::builder().status(206).header("content-type", "application/octet-stream")
            .header("content-range", format!("bytes {from}-{to}/{}", data.len()))
            .body(Body::from(data[from..=to].to_vec())).unwrap()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = reqwest::Client::builder().no_proxy().resolve("drive.usercontent.google.com", addr).build().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (client, format!("http://drive.usercontent.google.com:{}/download?id=abc", addr.port()), task)
}

#[tokio::test]
async fn one_connection_drive_download_retains_range_and_receives_original_file() {
    let (client, url, server) = server(false).await;
    let dir = tempfile::tempdir().unwrap();
    let job = Job { id: "range-only-drive".into(), url: url.parse().unwrap(), headers: BTreeMap::new(),
        final_path: dir.path().join("out.bin"), part_path: dir.path().join("out.bin.part"), expected_size: 0 };
    let cfg = EngineConfig { segments: 1, ..Default::default() };
    let outcome = engine::run(&client, &job, &cfg, &Progress::default(), CancellationToken::new(), None).await.unwrap();
    assert!(matches!(outcome, Outcome::Completed { .. }));
    assert_eq!(tokio::fs::read(job.final_path).await.unwrap(), b"original file content");
    server.abort();
}

#[tokio::test]
async fn drive_requests_are_capped_and_continue_until_the_entire_file_is_written() {
    const SIZE: usize = 9 * 1024 * 1024;
    let app = Router::new().route("/download", get(|headers: HeaderMap| async move {
        let range = headers.get("range").unwrap().to_str().unwrap().strip_prefix("bytes=").unwrap();
        let (from, to) = range.split_once('-').unwrap();
        let from: usize = from.parse().unwrap();
        let to: usize = to.parse().unwrap();
        assert!(to - from < 8 * 1024 * 1024, "every Drive request must stay within 8 MiB");
        Response::builder().status(206).header("content-type", "application/octet-stream")
            .header("content-range", format!("bytes {from}-{to}/{SIZE}"))
            .body(Body::from(vec![7u8; to - from + 1])).unwrap()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = reqwest::Client::builder().no_proxy().resolve("drive.usercontent.google.com", addr).build().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let job = Job { id: "chunked-drive".into(), url: format!("http://drive.usercontent.google.com:{}/download?id=abc", addr.port()).parse().unwrap(),
        headers: BTreeMap::new(), final_path: dir.path().join("out.bin"), part_path: dir.path().join("out.bin.part"), expected_size: 0 };
    let cfg = EngineConfig { segments: 1, min_segmented: u64::MAX, retries: 0, ..Default::default() };
    engine::run(&client, &job, &cfg, &Progress::default(), CancellationToken::new(), None).await.unwrap();
    assert_eq!(tokio::fs::read(job.final_path).await.unwrap(), vec![7u8; SIZE]);
    server.abort();
}

#[tokio::test]
async fn quota_html_after_a_successful_probe_is_rejected_before_the_first_byte() {
    for segmented in [false, true] {
        let (client, url, server) = server(true).await;
        let dir = tempfile::tempdir().unwrap();
        let job = Job { id: "quota-drive".into(), url: url.parse().unwrap(), headers: BTreeMap::new(),
            final_path: dir.path().join("out.mp4"), part_path: dir.path().join("out.mp4.part"), expected_size: 0 };
        let cfg = EngineConfig { min_segmented: if segmented { 0 } else { u64::MAX }, ..Default::default() };
        let progress = Progress::default();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let result = engine::run(&client, &job, &cfg, &progress, CancellationToken::new(), Some(tx)).await;
        assert!(matches!(result, Err(EngineError::Video(_))));
        assert!(rx.await.is_err(), "HTML must never acknowledge first file bytes");
        assert_eq!(progress.downloaded(), 0);
        assert!(!job.final_path.exists());
        server.abort();
    }
}
