//! Portable video extraction and transfer, owned by the Rust queue (no legacy HTTP server).
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::engine::{EngineError, Job, Outcome, Progress};
use crate::naming::{http_url, safe_filename};

const FILE_MARKER: &str = "__OPENIDM_FILE__";
const PROGRESS_MARKER: &str = "__OPENIDM_PROGRESS__";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

static COOKIE_SEQ: AtomicU64 = AtomicU64::new(1);

fn host_matches(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|s| host == *s || host.ends_with(&format!(".{s}")))
}

pub fn needs_extractor(input: &str) -> bool {
    let Some(url) = http_url(input) else { return false };
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let sites = ["youtube.com", "youtu.be", "youtube-nocookie.com", "tiktok.com", "instagram.com",
        "twitter.com", "x.com", "dailymotion.com", "vimeo.com", "facebook.com", "ok.ru", "odnoklassniki.ru", "bilibili.tv"];
    host_matches(&host, &sites) ||
        url.path().to_ascii_lowercase().ends_with(".m3u8") || url.path().to_ascii_lowercase().ends_with(".mpd")
}

fn is_youtube_url(url: &url::Url) -> bool {
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    host_matches(&host, &["youtube.com", "youtu.be", "youtube-nocookie.com"])
}

struct TempCookieFile(PathBuf);

impl Drop for TempCookieFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn write_netscape_cookies(dir: &Path, id_hint: &str, url: &url::Url, cookie_header: &str) -> Option<TempCookieFile> {
    if !is_youtube_url(url) {
        return None;
    }
    let mut lines = Vec::new();
    for pair in cookie_header.split(';') {
        let Some((raw_name, raw_value)) = pair.split_once('=') else { continue };
        let name = raw_name.trim();
        let value = raw_value.trim();
        if name.is_empty() || name.contains(['\r', '\n', '\t']) || value.contains(['\r', '\n', '\t']) {
            continue;
        }
        lines.push(format!(".youtube.com\tTRUE\t/\tTRUE\t2147483647\t{name}\t{value}"));
    }
    if lines.is_empty() {
        return None;
    }
    let seq = COOKIE_SEQ.fetch_add(1, Ordering::Relaxed);
    let hint = safe_filename(id_hint);
    let hint = if hint.is_empty() { "task".to_string() } else { hint };
    let path = dir.join(format!("openidm-cookies-{hint}-{}-{seq}.txt", std::process::id()));
    let content = format!("# Netscape HTTP Cookie File\n{}\n", lines.join("\n"));
    std::fs::write(&path, content).ok()?;
    Some(TempCookieFile(path))
}

#[derive(Clone)]
pub struct Tools { pub bin: PathBuf }

impl Tools {
    pub fn at(data_dir: &Path) -> Self { Self { bin: data_dir.join("bin") } }

    /// Finds a helper next to the app data, inside the macOS .app bundle
    /// (Contents/Resources/bin), or on PATH (e.g. Homebrew on a Mac).
    fn resolve(&self, stem: &str) -> Option<PathBuf> {
        let file = crate::platform::exe_name(stem);
        let mut candidates = vec![self.bin.join(&file)];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("bin").join(&file));
                candidates.push(dir.join("../Resources/bin").join(&file));
            }
        }
        if let Some(found) = candidates.into_iter().find(|c| c.is_file()) {
            return Some(found);
        }
        if let Some(found) = std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path).map(|d| d.join(&file)).find(|c| c.is_file())
        }) {
            return Some(found);
        }
        #[cfg(target_os = "macos")]
        {
            for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
                let candidate = Path::new(dir).join(&file);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn command(&self) -> Result<Command, String> {
        let mut resolved = Vec::new();
        for stem in ["yt-dlp", "ffmpeg", "node"] {
            match self.resolve(stem) {
                Some(path) => resolved.push(path),
                None => return Err(format!(
                    "Helper video {stem} tidak ditemukan. Salin seluruh paket OpenIDM termasuk folder bin, atau pasang {stem} (mis. brew install {stem})."
                )),
            }
        }
        let (yt_dlp, ffmpeg, node) = (&resolved[0], &resolved[1], &resolved[2]);
        let mut command = Command::new(yt_dlp);
        command.args(["--ignore-config", "--no-plugin-dirs", "--no-cache-dir", "--no-playlist", "--encoding", "utf-8",
            "--socket-timeout", "20", "--retries", "3"])
            .arg("--ffmpeg-location").arg(ffmpeg.parent().unwrap_or(&self.bin))
            .arg("--js-runtimes").arg(format!("node:{}", node.display()))
            .stdin(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        command.args(["--windows-filenames"]).creation_flags(CREATE_NO_WINDOW);
        Ok(command)
    }

    pub async fn info(&self, input: &str) -> Result<VideoInfo, String> {
        self.info_with_headers(input, &BTreeMap::new()).await
    }

    pub async fn info_with_headers(&self, input: &str, headers: &BTreeMap<String, String>) -> Result<VideoInfo, String> {
        let url = http_url(input).ok_or("Tautan video tidak valid.")?;
        let mut command = self.command()?;
        let filtered = crate::protocol::filter_headers(headers);
        let cookie_guard = filtered
            .get("Cookie")
            .and_then(|cookie| write_netscape_cookies(&std::env::temp_dir(), "info", &url, cookie));
        if let Some(ref cookie_file) = cookie_guard {
            command.arg("--cookies").arg(&cookie_file.0);
        }
        command.args(["--dump-single-json", "--skip-download", "--no-warnings", "--"]).arg(url.as_str())
            .stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|_| "Helper video tidak bisa dijalankan.".to_string())?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let read_out = tokio::spawn(async move { let mut bytes = Vec::new(); stdout.take(16 * 1024 * 1024).read_to_end(&mut bytes).await.map(|_| bytes) });
        let read_err = tokio::spawn(async move { let mut bytes = Vec::new(); stderr.take(65536).read_to_end(&mut bytes).await.map(|_| bytes) });
        let status = match tokio::time::timeout(Duration::from_secs(120), child.wait()).await {
            Ok(Ok(status)) => status,
            _ => { terminate(&mut child).await; return Err("Analisis video melewati batas waktu. Coba lagi.".into()); }
        };
        drop(cookie_guard);
        let output = read_out.await.map_err(|_| "Analisis video gagal.")?.map_err(|_| "Analisis video gagal.")?;
        let errors = read_err.await.ok().and_then(Result::ok).unwrap_or_default();
        if !status.success() { return Err(helper_error(&String::from_utf8_lossy(&errors))); }
        let value: Value = serde_json::from_slice(&output).map_err(|_| "Informasi video tidak valid.".to_string())?;
        parse_info(&value, url.as_str())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn download(&self, job: &Job, format: &str, connections: usize, progress: &Progress, stop: CancellationToken,
        mut first: Option<oneshot::Sender<()>>) -> Result<Outcome, EngineError> {
        let (base, clip) = parse_format_spec(format).map_err(EngineError::Video)?;
        let selector = selector(format).map_err(EngineError::Video)?;
        let work = work_dir(&job.final_path, &job.id).ok_or_else(|| EngineError::DirUnavailable(job.final_path.clone()))?;
        tokio::fs::create_dir_all(&work).await.map_err(|e| EngineError::Io(e.to_string()))?;
        let mut command = self.command().map_err(EngineError::Video)?;
        command.args(["--newline", "--progress", "--progress-delta", "0.25", "--no-simulate", "--format"])
            .arg(selector).arg("--output").arg(work.join("media.%(ext)s"))
            .args(["--progress-template", "download:__OPENIDM_PROGRESS__%(info.format_id)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s",
                "--print", "after_move:__OPENIDM_FILE__%(filepath)s"])
            .args(parallel_args(connections));
        if let Some((start, end)) = clip {
            command.args([
                "--download-sections",
                &format!("*{}-{}", fmt_section_ts(start), fmt_section_ts(end)),
                "--force-keyframes-at-cuts",
                "--downloader-args",
                "ffmpeg_i:-reconnect 1 -reconnect_streamed 1 -reconnect_delay_max 5",
            ]);
        }
        if base == "audio" { command.args(["--extract-audio", "--audio-format", "m4a"]); }
        else { command.args(["--merge-output-format", "mp4", "--remux-video", "mp4"]); }
        // A Referer from the embedding page (e.g. anichin) makes Dailymotion return no formats; yt-dlp's extractor sets its own.
        let extractor = needs_extractor(job.url.as_str());
        let filtered = crate::protocol::filter_headers(&job.headers);
        let cookie_guard = filtered
            .get("Cookie")
            .and_then(|cookie| write_netscape_cookies(&work, &job.id, &job.url, cookie));
        if let Some(ref cookie_file) = cookie_guard {
            command.arg("--cookies").arg(&cookie_file.0);
        }
        for (name, value) in filtered {
            if name == "Cookie" || (extractor && name == "Referer") { continue; }
            command.arg("--add-header").arg(format!("{name}:{value}"));
        }
        command.arg("--").arg(job.url.as_str()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|_| EngineError::Video("Helper video tidak bisa dijalankan.".into()))?;
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let stderr = child.stderr.take().unwrap();
        let errors = tokio::spawn(async move { let mut bytes = Vec::new(); stderr.take(65536).read_to_end(&mut bytes).await.map(|_| bytes) });
        let mut output = None;
        let mut tracks = BTreeMap::new();
        progress.set_can_resume(true);
        loop {
            tokio::select! {
                _ = stop.cancelled() => { terminate(&mut child).await; return Ok(Outcome::Paused); }
                line = lines.next_line() => match line {
                    Ok(Some(line)) => {
                        if let Some(path) = line.strip_prefix(FILE_MARKER) { output = Some(PathBuf::from(path)); }
                        if let Some((id, done, total)) = parse_progress(&line) {
                            tracks.insert(id, (done, total));
                            let (done, total) = tracks.values().fold((0, 0), |(a,b),(d,t)| (a+d, b+t));
                            progress.set_downloaded(done); progress.set_total(total);
                            if done > 0 { if let Some(tx) = first.take() { let _ = tx.send(()); } }
                        }
                    }
                    Ok(None) => break,
                    Err(error) => { terminate(&mut child).await; return Err(EngineError::Io(error.to_string())); }
                }
            }
        }
        let status = tokio::select! {
            _ = stop.cancelled() => { terminate(&mut child).await; drop(cookie_guard); return Ok(Outcome::Paused); }
            result = child.wait() => result.map_err(|e| EngineError::Io(e.to_string()))?,
        };
        drop(cookie_guard);
        let error = errors.await.ok().and_then(Result::ok).unwrap_or_default();
        if !status.success() { return Err(EngineError::Video(helper_error(&String::from_utf8_lossy(&error)))); }
        let output = output.ok_or_else(|| EngineError::Video("Helper video tidak menghasilkan berkas akhir.".into()))?;
        let canonical = tokio::fs::canonicalize(&output).await.map_err(|e| EngineError::Io(e.to_string()))?;
        let allowed = tokio::fs::canonicalize(&work).await.map_err(|e| EngineError::Io(e.to_string()))?;
        if !canonical.starts_with(&allowed) { return Err(EngineError::Video("Lokasi hasil video tidak valid.".into())); }
        let metadata = tokio::fs::metadata(&canonical).await.map_err(|e| EngineError::Io(e.to_string()))?;
        if !metadata.is_file() { return Err(EngineError::Video("Hasil video bukan berkas.".into())); }
        let size = metadata.len();
        if size == 0 { return Err(EngineError::Video("Berkas video kosong.".into())); }
        let mut attempt = 0;
        loop {
            match tokio::fs::rename(&canonical, &job.final_path).await {
                Ok(()) => break,
                Err(error) if attempt < 8 && error.kind() == std::io::ErrorKind::PermissionDenied => {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(error) => return Err(EngineError::Io(error.to_string())),
            }
        }
        let _ = tokio::fs::remove_file(&job.part_path).await;
        let _ = tokio::fs::remove_dir(&work).await;
        progress.set_downloaded(size); progress.set_total(size);
        Ok(Outcome::Completed { path: job.final_path.clone(), size })
    }
}

/// HLS/DASH streams are many small fragments; fetching several at once is what makes them fast.
fn parallel_args(connections: usize) -> [String; 2] {
    ["--concurrent-fragments".into(), connections.clamp(1, 16).to_string()]
}

fn work_dir(final_path: &Path, id: &str) -> Option<PathBuf> {
    Some(final_path.parent()?.join(format!(".openidm-video-{}", safe_filename(id))))
}

pub fn remove_partials(final_path: &Path, id: &str) {
    let Some(work) = work_dir(final_path, id) else { return };
    let (Ok(actual), Some(parent)) = (work.canonicalize(), final_path.parent()) else { return };
    let Ok(parent) = parent.canonicalize() else { return };
    // Only this task's immediate work folder may be removed; never follow an outside junction.
    if actual.parent() == Some(parent.as_path()) { let _ = std::fs::remove_dir_all(work); }
}

async fn terminate(child: &mut Child) {
    if child.try_wait().ok().flatten().is_some() { return; }
    #[cfg(windows)]
    if let Some(id) = child.id() {
        let tool = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32/taskkill.exe");
        let _ = Command::new(tool).args(["/PID", &id.to_string(), "/T", "/F"]).creation_flags(CREATE_NO_WINDOW).output().await;
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

#[derive(Serialize, Debug, Clone)]
pub struct VideoFormat {
    pub format_id: String, pub quality: String, pub resolution: String, pub ext: String,
    pub filesize: u64, pub filesize_formatted: String, pub has_video: bool, pub has_audio: bool,
}

#[derive(Serialize, Debug, Clone)]
pub struct VideoInfo {
    pub url: String, pub title: String, pub filename: String, pub category: String, pub thumbnail: String,
    pub duration: u64, pub duration_formatted: String, pub filesize: u64, pub filesize_formatted: String,
    pub is_stream: bool, pub is_folder: bool, pub direct: bool, pub formats: Vec<VideoFormat>,
}

fn estimate_entry_bytes(fmt: &Value, duration: f64) -> u64 {
    let as_u64 = |v: &Value| -> Option<u64> {
        v.as_u64()
            .or_else(|| v.as_f64().filter(|n| n.is_finite() && *n > 0.0).map(|n| n as u64))
            .filter(|n| *n > 0)
    };
    if let Some(size) = as_u64(&fmt["filesize"]).or_else(|| as_u64(&fmt["filesize_approx"])) {
        return size;
    }
    if duration > 0.0 {
        if let Some(kbps) = fmt["tbr"]
            .as_f64()
            .or_else(|| fmt["vbr"].as_f64())
            .or_else(|| fmt["abr"].as_f64())
            .filter(|n| n.is_finite() && *n > 0.0)
        {
            return ((kbps * 1000.0 / 8.0) * duration) as u64;
        }
    }
    0
}

fn format_size_label(bytes: u64) -> String {
    if bytes == 0 {
        return "Adaptive".into();
    }
    if bytes < 1024 * 1024 {
        format!("~{:.0} KB", (bytes as f64 / 1024.0).max(1.0))
    } else if bytes < 1024 * 1024 * 1024 {
        format!("~{:.1} MB", bytes as f64 / 1_048_576.0)
    } else {
        format!("~{:.2} GB", bytes as f64 / 1_073_741_824.0)
    }
}

fn pick_best_rep<'a>(candidates: &[&'a Value], duration: f64) -> Option<&'a Value> {
    candidates.iter().copied().max_by(|a, b| {
        let rate_a = a["tbr"].as_f64().or_else(|| a["vbr"].as_f64()).or_else(|| a["abr"].as_f64()).unwrap_or(0.0);
        let rate_b = b["tbr"].as_f64().or_else(|| b["vbr"].as_f64()).or_else(|| b["abr"].as_f64()).unwrap_or(0.0);
        let size_a = estimate_entry_bytes(a, duration);
        let size_b = estimate_entry_bytes(b, duration);
        rate_a.partial_cmp(&rate_b)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| size_a.cmp(&size_b))
    })
}

pub fn parse_info(value: &Value, url: &str) -> Result<VideoInfo, String> {
    if matches!(value["_type"].as_str(), Some("playlist" | "multi_video")) { return Err("Masukkan tautan satu video, bukan playlist.".into()); }
    let title = value["title"].as_str().filter(|s| !s.is_empty()).ok_or("Judul video tidak ditemukan.")?.to_string();
    let duration = value["duration"].as_f64().unwrap_or(0.0).max(0.0);
    let raw_formats: Vec<&Value> = value["formats"].as_array().into_iter().flatten()
        .filter(|f| f["has_drm"].as_bool() != Some(true))
        .collect();

    let mut heights = Vec::new();
    let mut audio_only_all = Vec::new();
    let mut audio = false;
    for format in &raw_formats {
        // OK.ru and plain HLS manifests report no codec at all; only an explicit "none" means audio-only.
        if format["vcodec"].as_str() != Some("none") {
            if let Some(height) = format["height"].as_u64() { if height > 0 && height <= 4320 { heights.push(height); } }
        } else if format["acodec"].as_str().is_some_and(|s| s != "none") {
            audio_only_all.push(*format);
        }
        if format["acodec"].as_str().is_some_and(|s| s != "none") { audio = true; }
    }

    let m4a_audio: Vec<&Value> = audio_only_all.iter().copied().filter(|f| f["ext"].as_str() == Some("m4a")).collect();
    let best_audio_rep = pick_best_rep(if m4a_audio.is_empty() { &audio_only_all } else { &m4a_audio }, duration);
    let mut best_audio_bytes = best_audio_rep.map(|f| estimate_entry_bytes(f, duration)).unwrap_or(0);
    if best_audio_bytes == 0 && audio && duration > 0.0 {
        best_audio_bytes = ((128.0 * 1000.0 / 8.0) * duration) as u64;
    }

    heights.sort_unstable(); heights.dedup(); heights.reverse();
    let mut resolution_formats = Vec::with_capacity(heights.len());
    for height in heights {
        let at_height: Vec<&Value> = raw_formats.iter().copied()
            .filter(|f| f["vcodec"].as_str() != Some("none") && f["height"].as_u64() == Some(height))
            .collect();
        let mp4_at_height: Vec<&Value> = at_height.iter().copied().filter(|f| f["ext"].as_str() == Some("mp4")).collect();
        let pool = if mp4_at_height.is_empty() { &at_height } else { &mp4_at_height };
        let total_bytes = if let Some(rep) = pick_best_rep(pool, duration) {
            let v_bytes = estimate_entry_bytes(rep, duration);
            if rep["acodec"].as_str() == Some("none") && v_bytes > 0 {
                v_bytes.saturating_add(best_audio_bytes)
            } else {
                v_bytes
            }
        } else {
            0
        };
        resolution_formats.push(make_format(
            &format!("video:{height}"),
            &format!("{height}p + audio"),
            &format!("{height}p"),
            "mp4",
            true,
            total_bytes,
        ));
    }

    let best_bytes = resolution_formats.first().map(|f| f.filesize).unwrap_or(0);
    let mut formats = vec![make_format("best", "Kualitas terbaik + audio", "Terbaik", "mp4", true, best_bytes)];
    formats.extend(resolution_formats);
    if audio { formats.push(make_format("audio", "Audio saja (M4A)", "Audio", "m4a", false, best_audio_bytes)); }
    let duration_secs = duration as u64;
    let filename = format!("{}.mp4", safe_filename(&title.replace(['/', '\\'], "")));
    Ok(VideoInfo { url: url.into(), filename, title, category: "Video".into(),
        thumbnail: value["thumbnail"].as_str().unwrap_or("").into(), duration: duration_secs,
        duration_formatted: format!("{}:{:02}:{:02}", duration_secs / 3600, duration_secs / 60 % 60, duration_secs % 60),
        filesize: best_bytes,
        filesize_formatted: if best_bytes > 0 { format_size_label(best_bytes) } else { "Ukuran mengikuti kualitas".into() },
        is_stream: true, is_folder: false, direct: false, formats })
}

fn make_format(id: &str, name: &str, resolution: &str, ext: &str, video: bool, filesize: u64) -> VideoFormat {
    VideoFormat { format_id: id.into(), quality: name.into(), resolution: resolution.into(), ext: ext.into(),
        filesize, filesize_formatted: format_size_label(filesize), has_video: video, has_audio: true }
}

pub fn parse_format_spec(format: &str) -> Result<(&str, Option<(u32, u32)>), String> {
    let Some((base, range)) = format.split_once('@') else {
        return Ok((format, None));
    };
    let Some((start_s, end_s)) = range.split_once('-') else {
        return Err("Rentang waktu potongan video tidak valid. Pastikan waktu selesai lebih besar dari mulai.".into());
    };
    let start = start_s.parse::<u32>().map_err(|_| {
        "Rentang waktu potongan video tidak valid. Pastikan waktu selesai lebih besar dari mulai.".to_string()
    })?;
    let end = end_s.parse::<u32>().map_err(|_| {
        "Rentang waktu potongan video tidak valid. Pastikan waktu selesai lebih besar dari mulai.".to_string()
    })?;
    if end <= start || end > 86400 {
        return Err("Rentang waktu potongan video tidak valid. Pastikan waktu selesai lebih besar dari mulai.".into());
    }
    Ok((base, Some((start, end))))
}

pub fn is_audio_format(format: &str) -> bool {
    parse_format_spec(format).map(|(base, _)| base == "audio").unwrap_or(false)
}

fn fmt_section_ts(sec: u32) -> String {
    format!("{:02}:{:02}:{:02}", sec / 3600, (sec % 3600) / 60, sec % 60)
}

pub fn selector(format: &str) -> Result<String, String> {
    let (base, clip) = parse_format_spec(format)?;
    if matches!(base, "best" | "video:best") {
        return Ok(if clip.is_some() {
            "bv*[ext=mp4][protocol=https][vcodec^=avc1]+ba[ext=m4a][protocol=https]/bv*[ext=mp4][protocol=https]+ba[ext=m4a][protocol=https]/bv*[ext=mp4]+ba[ext=m4a]/b[ext=mp4]/bv*+ba/b".into()
        } else {
            "bv*[ext=mp4]+ba[ext=m4a]/b[ext=mp4]/bv*+ba/b".into()
        });
    }
    if base == "audio" {
        return Ok(if clip.is_some() {
            "bestaudio[ext=m4a][protocol=https]/bestaudio[protocol=https]/bestaudio/best".into()
        } else {
            "bestaudio/best".into()
        });
    }
    let height = base.strip_prefix("video:").and_then(|s| s.parse::<u32>().ok()).filter(|h| (1..=4320).contains(h))
        .ok_or_else(|| "Pilihan kualitas video tidak valid. Analisis URL kembali.".to_string())?;
    Ok(if clip.is_some() {
        format!("bv*[height<={height}][ext=mp4][protocol=https][vcodec^=avc1]+ba[ext=m4a][protocol=https]/bv*[height<={height}][ext=mp4][protocol=https]+ba[ext=m4a][protocol=https]/bv*[height<={height}][ext=mp4]+ba[ext=m4a]/b[height<={height}][ext=mp4]/bv*[height<={height}]+ba/b[height<={height}]")
    } else {
        format!("bv*[height<={height}][ext=mp4]+ba[ext=m4a]/b[height<={height}][ext=mp4]/bv*[height<={height}]+ba/b[height<={height}]")
    })
}

fn parse_progress(line: &str) -> Option<(String, u64, u64)> {
    let mut fields = line.strip_prefix(PROGRESS_MARKER)?.split('|');
    let id = fields.next()?.to_string();
    let number = |s: &str| s.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).map(|n| n as u64);
    let done = number(fields.next()?)?;
    let total = number(fields.next().unwrap_or("NA")).or_else(|| number(fields.next().unwrap_or("NA"))).unwrap_or(done);
    Some((id, done, total.max(done)))
}

fn helper_error(stderr: &str) -> String {
    if stderr.to_ascii_lowercase().contains("sign in to confirm") {
        return "YouTube meminta verifikasi anti-bot. Pastikan sudah login YouTube di Chrome dan unduh lewat tombol ekstensi OpenIDM (bukan jendela Incognito), lalu coba lagi.".into();
    }
    let message = stderr.lines().rev().find(|s| s.contains("ERROR:")).unwrap_or("Video tidak bisa diakses. Periksa tautan dan akses videonya.");
    message.trim().chars().filter(|c| !c.is_control()).take(600).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test] fn selectors_are_validated_and_keep_audio() {
        assert!(selector("video:720").unwrap().contains("+ba"));
        for bad in ["137+140", "video:99999", "--exec", "video:0", "video:1;exit"] { assert!(selector(bad).is_err()); }
        assert_eq!(selector("audio").unwrap(), "bestaudio/best");
    }
    #[test] fn metadata_has_real_quality_choices_and_no_drm_formats() {
        let info = parse_info(&json!({"title":"Demo/Video","duration":61,"formats":[
            {"height":720,"vcodec":"h264","acodec":"none"},{"height":720,"vcodec":"vp9"},
            {"height":1080,"vcodec":"h264","has_drm":true},{"vcodec":"none","acodec":"aac"}]}), "https://youtu.be/test").unwrap();
        assert_eq!(info.filename,"DemoVideo.mp4");
        assert_eq!(info.formats.iter().map(|f| f.format_id.as_str()).collect::<Vec<_>>(), vec!["best","video:720","audio"]);
        assert!(info.formats.iter().all(|f| f.has_audio));
    }
    #[test] fn formats_without_codec_info_still_offer_each_resolution() {
        let info = parse_info(&json!({"title":"Episode 200","formats":[
            {"format_id":"hd"},{"format_id":"hls-1198","height":480},{"format_id":"hls-2051","height":720},
            {"format_id":"hls-3131","height":1080}]}), "https://ok.ru/video/1").unwrap();
        assert_eq!(info.formats.iter().map(|f| f.format_id.as_str()).collect::<Vec<_>>(),
            vec!["best","video:1080","video:720","video:480"]);
    }
    #[test] fn progress_handles_unknown_totals_and_bad_lines() {
        assert_eq!(parse_progress("__OPENIDM_PROGRESS__137|100|NA|250"),Some(("137".into(),100,250)));
        assert!(parse_progress("__OPENIDM_PROGRESS__137|NA|NA|NA").is_none());
        assert!(parse_progress("random text").is_none());
    }
    #[test] fn fragments_are_fetched_in_parallel_within_safe_bounds() {
        assert_eq!(parallel_args(8), ["--concurrent-fragments", "8"]);
        assert_eq!(parallel_args(0), ["--concurrent-fragments", "1"]);
        assert_eq!(parallel_args(64), ["--concurrent-fragments", "16"]);
    }
    #[test] fn extractor_hosts_use_exact_domain_matching() {
        assert!(needs_extractor("https://www.youtube.com/watch?v=test"));
        assert!(needs_extractor("https://odnoklassniki.ru/videoembed/123"));
        assert!(needs_extractor("https://cdn.test/master.m3u8?token=x"));
        assert!(!needs_extractor("https://youtube.com.evil.test/file.zip"));
    }
    #[test] fn netscape_cookie_file_sanitizes_and_cleans_up_on_drop() {
        let d = tempfile::tempdir().unwrap();
        let yt = url::Url::parse("https://www.youtube.com/watch?v=abc").unwrap();
        let other = url::Url::parse("https://example.com/video.mp4").unwrap();
        assert!(write_netscape_cookies(d.path(), "t", &other, "a=1").is_none());

        let path = {
            let guard = write_netscape_cookies(d.path(), "t1", &yt, "SAPISID=ok; BAD\tKEY=1; INJECT=a\nb; =empty; SID=xyz=").unwrap();
            let text = std::fs::read_to_string(&guard.0).unwrap();
            assert!(text.starts_with("# Netscape HTTP Cookie File\n"));
            assert!(text.contains(".youtube.com\tTRUE\t/\tTRUE\t2147483647\tSAPISID\tok"));
            assert!(text.contains(".youtube.com\tTRUE\t/\tTRUE\t2147483647\tSID\txyz="));
            assert!(!text.contains("BAD"));
            assert!(!text.contains("INJECT"));
            guard.0.clone()
        };
        assert!(!path.exists(), "cookie file must be deleted when dropped");
    }
    #[test] fn parse_info_estimates_sizes_for_separated_and_muxed_streams() {
        let info = parse_info(&json!({
            "title": "Test Size",
            "duration": 100.0,
            "formats": [
                {"height": 720, "ext": "mp4", "vcodec": "avc1", "acodec": "none", "filesize": 10_485_760},
                {"height": 480, "ext": "mp4", "vcodec": "avc1", "acodec": "none", "filesize_approx": 5_242_880},
                {"ext": "m4a", "vcodec": "none", "acodec": "mp4a", "filesize": 2_097_152}
            ]
        }), "https://www.youtube.com/watch?v=x").unwrap();
        assert_eq!(info.filesize, 12_582_912);
        assert_eq!(info.filesize_formatted, "~12.0 MB");
        assert_eq!(info.formats[0].filesize_formatted, "~12.0 MB"); // best (720p)
        assert_eq!(info.formats[1].filesize_formatted, "~12.0 MB"); // 720p + audio
        assert_eq!(info.formats[2].filesize_formatted, "~7.0 MB");  // 480p + audio
        assert_eq!(info.formats[3].filesize_formatted, "~2.0 MB");  // audio only

        let hls = parse_info(&json!({
            "title": "Anichin Ep",
            "duration": 1000.0,
            "formats": [
                {"format_id": "hls-1000", "height": 480, "tbr": 800.0}
            ]
        }), "https://ok.ru/video/1").unwrap();
        assert_eq!(hls.formats[1].filesize, 100_000_000);
        assert_eq!(hls.formats[1].filesize_formatted, "~95.4 MB");
    }
    #[test] fn helper_error_maps_youtube_antibot_to_actionable_message() {
        let msg = helper_error("ERROR: [youtube] abc: Sign in to confirm you're not a bot.");
        assert!(msg.contains("Chrome"));
        assert!(msg.contains("Incognito"));
    }
    #[test] fn clip_format_specs_validate_and_prefer_https_dash() {
        assert_eq!(parse_format_spec("video:1080@2483-2543").unwrap(), ("video:1080", Some((2483, 2543))));
        assert_eq!(parse_format_spec("best@0-60").unwrap(), ("best", Some((0, 60))));
        assert_eq!(parse_format_spec("audio@10-45").unwrap(), ("audio", Some((10, 45))));
        for bad in [
            "video:1080@60-60",
            "video:1080@100-50",
            "video:1080@0-99999",
            "video:1080@0-10;exit",
            "video:1080@abc-def",
            "video:1080@10",
        ] {
            assert!(parse_format_spec(bad).is_err(), "expected error for {bad}");
            assert!(selector(bad).is_err(), "expected selector error for {bad}");
        }
        let sel = selector("video:1080@2483-2543").unwrap();
        assert!(sel.contains("protocol=https"));
        assert!(sel.contains("avc1"));
        assert!(is_audio_format("audio@10-45"));
        assert!(!is_audio_format("video:720@10-45"));
        assert_eq!(fmt_section_ts(2483), "00:41:23");
    }
}
