//! Live Drive regression: metadata and first file bytes only, isolated from the user's queue.
use std::collections::BTreeMap;
use std::path::PathBuf;

use openidm_core::{drive, engine::{self, EngineConfig, Job, Outcome, Progress}};
use tokio_util::sync::CancellationToken;
use tokio::io::AsyncReadExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 { return Err("usage: drive_check <test-output-directory> <Drive URL>".into()); }
    let client = engine::build_client();
    let info = drive::info(&client, &args[2], &BTreeMap::new()).await?;
    assert!(info.direct && info.formats[0].format_id == "direct");
    println!("INFO: {} ({} bytes)", info.filename, info.filesize);
    let output = PathBuf::from(&args[1]);
    tokio::fs::create_dir_all(&output).await?;
    let output = tempfile::tempdir_in(output)?;
    let job = Job { id: "live-drive-check".into(), url: args[2].parse()?, headers: BTreeMap::new(),
        final_path: output.path().join(&info.filename), part_path: output.path().join(format!("{}.part", info.filename)), expected_size: info.filesize };
    let progress = Progress::default();
    let stop = CancellationToken::new();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let cancel = stop.clone();
    let pause = tokio::spawn(async move { if rx.await.is_ok() { cancel.cancel(); } });
    let cfg = EngineConfig { segments: 1, min_segmented: u64::MAX, ..Default::default() };
    let outcome = drive::download(&client, &job, &cfg, &progress, stop, Some(tx)).await?;
    pause.await?;
    assert_eq!(outcome, Outcome::Paused);
    assert!(progress.downloaded() > 0 && progress.downloaded() < info.filesize);
    let mut bytes = Vec::new();
    tokio::fs::File::open(&job.part_path).await?.take(12).read_to_end(&mut bytes).await?;
    assert!(bytes.len() >= 8);
    if info.filename.to_ascii_lowercase().ends_with(".mp4") { assert_eq!(&bytes[4..8], b"ftyp", "must be MP4, not HTML"); }
    println!("PASS: Rust Drive download received {} actual file bytes and paused; user's queue untouched", progress.downloaded());
    Ok(())
}
