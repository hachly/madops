// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::json::js_number;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

#[derive(Clone, Debug, PartialEq)]
pub struct Rendition {
    pub name: String,
    pub height: i64,
    pub width: i64,
    pub bandwidth: i64,
}

impl Rendition {
    pub fn to_json(&self) -> Value {
        json!({ "name": self.name, "height": self.height, "width": self.width, "bandwidth": self.bandwidth })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TranscodeResult {
    pub duration_seconds: f64,
    pub renditions: Vec<Rendition>,
    pub master: String,
    pub thumbnail: Option<String>,
}

#[async_trait]
pub trait TranscodeUploads: Send + Sync {
    async fn stream(&self, path: &str, content: &[u8], content_type: &str) -> Result<(), Error>;
    async fn audio(&self, content: &[u8], content_type: &str) -> Result<(), Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TranscodeLimits {
    pub timeout_ms: u64,
    pub memory_bytes: u64,
    pub output_bytes: u64,
}

const EMPTY_SOUND_BYTES: usize = 1_500;

pub const DEFAULT_LIMITS: TranscodeLimits = TranscodeLimits { timeout_ms: 30 * 60_000, memory_bytes: 2 * 1024 * 1024 * 1024, output_bytes: 20 * 1024 * 1024 * 1024 };

#[derive(Debug)]
pub enum TranscodeError {
    Failure(String),
    Other(Error),
}

impl From<Error> for TranscodeError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

fn failure(message: &str) -> TranscodeError {
    TranscodeError::Failure(message.to_owned())
}

fn io(error: std::io::Error) -> TranscodeError {
    TranscodeError::Other(Error::other(error.to_string()))
}

#[async_trait]
pub trait Transcoder: Send + Sync {
    async fn transcode(&self, source: &[u8], limits: TranscodeLimits, uploads: &dyn TranscodeUploads) -> Result<TranscodeResult, TranscodeError>;
    async fn cut(&self, sound: &[u8], from: f64, seconds: f64) -> Result<Vec<u8>, Error>;
}

struct Rung {
    height: i64,
    bandwidth: i64,
    audio: i64,
}

const LADDER: [Rung; 4] = [
    Rung { height: 1080, bandwidth: 5_000_000, audio: 128_000 },
    Rung { height: 720, bandwidth: 2_800_000, audio: 128_000 },
    Rung { height: 480, bandwidth: 1_400_000, audio: 96_000 },
    Rung { height: 360, bandwidth: 800_000, audio: 96_000 },
];

struct Run {
    code: Option<i32>,
    stdout: String,
    timed_out: bool,
}

async fn run(command: &str, args: &[String], cwd: &Path, limits: TranscodeLimits) -> Run {
    let prlimit = Path::new("/usr/bin/prlimit").exists().then_some("/usr/bin/prlimit");
    let (bin, argv): (String, Vec<String>) = match prlimit {
        Some(p) => (p.to_owned(), [format!("--as={}", limits.memory_bytes), "--".to_owned(), command.to_owned()].into_iter().chain(args.iter().cloned()).collect()),
        None => (command.to_owned(), args.to_vec()),
    };
    let nice = Path::new("/usr/bin/nice").exists().then_some("/usr/bin/nice");
    let (program, list): (String, Vec<String>) = match nice {
        Some(n) => (n.to_owned(), ["-n".to_owned(), "19".to_owned(), bin].into_iter().chain(argv).collect()),
        None => (bin, argv),
    };
    let child = tokio::process::Command::new(&program).args(&list).current_dir(cwd).env_clear().stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(_) => return Run { code: Some(-1), stdout: String::new(), timed_out: false },
    };
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let read_out = async move {
        let mut out = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let mut buf = [0u8; 65_536];
            loop {
                match s.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out.len() < 1_000_000 {
                            out.extend_from_slice(&buf[..n]);
                        }
                    }
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    let read_err = async move {
        if let Some(s) = stderr.as_mut() {
            let mut sink = Vec::new();
            let _ = s.read_to_end(&mut sink).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_millis(limits.timeout_ms), async {
        let (out, (), status) = tokio::join!(read_out, read_err, child.wait());
        (out, status)
    })
    .await;
    match waited {
        Ok((stdout, status)) => Run { code: status.ok().and_then(|s| s.code()), stdout, timed_out: false },
        Err(_) => {
            let _ = child.kill().await;
            Run { code: None, stdout: String::new(), timed_out: true }
        }
    }
}

fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|e| e.to_str()) {
        Some("m3u8") => "application/vnd.apple.mpegurl",
        Some("ts") => "video/mp2t",
        Some("m4s") => "video/iso.segment",
        Some("mp4") => "video/mp4",
        Some("jpg") => "image/jpeg",
        Some("vtt") => "text/vtt",
        _ => "application/octet-stream",
    }
}

fn on_path(name: &str) -> String {
    if name.contains('/') {
        return name.to_owned();
    }
    for dir in std::env::var("PATH").unwrap_or_default().split(':') {
        let full = Path::new(dir).join(name);
        if !dir.is_empty() && full.exists() {
            return full.to_string_lossy().into_owned();
        }
    }
    name.to_owned()
}

fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files_under(&entry.path(), out)?;
        } else if kind.is_file() {
            out.push(entry.path());
        }
    }
    Ok(())
}

pub struct FfmpegTranscoder {
    ffmpeg: String,
    ffprobe: String,
}

impl FfmpegTranscoder {
    pub fn new() -> Self {
        Self {
            ffmpeg: on_path(&std::env::var("MADOS_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_owned())),
            ffprobe: on_path(&std::env::var("MADOS_FFPROBE").unwrap_or_else(|_| "ffprobe".to_owned())),
        }
    }

    async fn work(&self, dir: &Path, source: &[u8], limits: TranscodeLimits, uploads: &dyn TranscodeUploads) -> Result<TranscodeResult, TranscodeError> {
        tokio::fs::write(dir.join("source"), source).await.map_err(io)?;
        let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let probe = run(&self.ffprobe, &args(&["-v", "error", "-protocol_whitelist", "file", "-print_format", "json", "-show_format", "-show_streams", "file:source"]), dir, limits).await;
        if probe.timed_out {
            return Err(failure("The file took too long to read; it may be damaged."));
        }
        if probe.code != Some(0) {
            return Err(failure("This file is not a video we can read. Upload an MP4, MOV or WebM file."));
        }
        let info: Value = serde_json::from_str(if probe.stdout.is_empty() { "{}" } else { &probe.stdout }).map_err(|e| TranscodeError::Other(Error::other(e.to_string())))?;
        let streams = info.get("streams").and_then(Value::as_array).cloned().unwrap_or_default();
        let video = streams.iter().find(|s| s.get("codec_type").and_then(Value::as_str) == Some("video")).cloned();
        let audio = streams.iter().any(|s| s.get("codec_type").and_then(Value::as_str) == Some("audio"));
        let duration = match info.get("format").and_then(|f| f.get("duration")) {
            Some(Value::String(d)) => madops_base::shared::js::number(d),
            Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
            _ => 0.0,
        };
        let height = video.as_ref().and_then(|v| v.get("height")).and_then(Value::as_f64).unwrap_or(0.0);
        let width = video.as_ref().and_then(|v| v.get("width")).and_then(Value::as_f64).unwrap_or(0.0);
        if video.is_none() || height == 0.0 || width == 0.0 || !duration.is_finite() || duration <= 0.0 {
            return Err(failure("This file holds no video picture we can play. Upload an MP4, MOV or WebM file."));
        }
        let rungs: Vec<&Rung> = LADDER.iter().filter(|r| (r.height as f64) <= height.max(360.0)).take(3).collect();
        let split: String = (0..rungs.len()).map(|i| format!("[v{i}]")).collect();
        let scales: Vec<String> = rungs.iter().enumerate().map(|(i, r)| format!("[v{i}]scale=-2:{}[v{i}o]", r.height)).collect();
        let filter = format!("[0:v]split={}{split};{}", rungs.len(), scales.join(";"));
        let input_args = args(&["-nostdin", "-hide_banner", "-loglevel", "error", "-protocol_whitelist", "file", "-threads", "1"]);
        let mut encode_args = input_args.clone();
        encode_args.extend(args(&["-i", "file:source", "-filter_complex_threads", "1", "-filter_complex"]));
        encode_args.push(filter);
        for (i, r) in rungs.iter().enumerate() {
            encode_args.extend([
                "-map".to_owned(),
                format!("[v{i}o]"),
                format!("-c:v:{i}"),
                "libx264".to_owned(),
                format!("-b:v:{i}"),
                r.bandwidth.to_string(),
                "-preset".to_owned(),
                "veryfast".to_owned(),
                "-g".to_owned(),
                "48".to_owned(),
                "-sc_threshold".to_owned(),
                "0".to_owned(),
            ]);
            if audio {
                encode_args.extend(["-map".to_owned(), "0:a:0".to_owned(), format!("-c:a:{i}"), "aac".to_owned(), format!("-b:a:{i}"), r.audio.to_string(), "-ac".to_owned(), "2".to_owned()]);
            }
        }
        let stream_map: Vec<String> = (0..rungs.len()).map(|i| if audio { format!("v:{i},a:{i}") } else { format!("v:{i}") }).collect();
        encode_args.extend(args(&[
            "-threads",
            "1",
            "-f",
            "hls",
            "-hls_time",
            "6",
            "-hls_playlist_type",
            "vod",
            "-hls_segment_filename",
            "out/r%v/seg%04d.ts",
            "-master_pl_name",
            "master.m3u8",
            "-var_stream_map",
        ]));
        encode_args.push(stream_map.join(" "));
        encode_args.push("out/r%v/index.m3u8".to_owned());
        let out = dir.join("out");
        tokio::fs::create_dir_all(&out).await.map_err(io)?;
        let encode = run(&self.ffmpeg, &encode_args, dir, limits).await;
        if encode.timed_out {
            return Err(failure("Processing took longer than its limit; try a shorter or smaller file."));
        }
        if encode.code != Some(0) {
            return Err(failure("The video could not be processed: the file may be damaged or in a format we cannot read."));
        }
        let mut thumb_args = input_args.clone();
        thumb_args.extend(args(&["-filter_threads", "1", "-ss"]));
        thumb_args.push(js_number(5f64.min(duration / 10.0)));
        thumb_args.extend(args(&["-i", "file:source", "-frames:v", "1", "-vf", "scale=-2:360", "-threads", "1", "out/thumb.jpg"]));
        let thumb = run(&self.ffmpeg, &thumb_args, dir, limits).await;
        let sound = if audio {
            let mut sound_args = input_args.clone();
            sound_args.extend(args(&["-filter_threads", "1", "-i", "file:source", "-map", "0:a:0", "-vn", "-ac", "1", "-ar", "16000", "-c:a", "aac", "-b:a", "32k", "-threads", "1", "audio.m4a"]));
            Some(run(&self.ffmpeg, &sound_args, dir, limits).await)
        } else {
            None
        };
        let sound_file = dir.join("audio.m4a");
        let with_sound = sound.as_ref().is_some_and(|s| s.code == Some(0));
        let (files, sound_bytes, output_bytes, out, sound_file) = tokio::task::spawn_blocking(move || {
            let sound_bytes = if with_sound && sound_file.exists() { std::fs::metadata(&sound_file)?.len() } else { 0 };
            let mut files = Vec::new();
            files_under(&out, &mut files)?;
            let mut output_bytes = sound_bytes;
            for file in &files {
                output_bytes += std::fs::metadata(file)?.len();
            }
            Ok::<_, std::io::Error>((files, sound_bytes, output_bytes, out, sound_file))
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|result| result)
        .map_err(io)?;
        if output_bytes > limits.output_bytes {
            return Err(failure("The processed video is larger than its limit."));
        }
        if !files.contains(&out.join("master.m3u8")) {
            return Err(failure("The video could not be processed."));
        }
        for file in &files {
            let relative = file.strip_prefix(&out).unwrap_or(file).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            let bytes = tokio::fs::read(file).await.map_err(io)?;
            uploads.stream(&relative, &bytes, content_type(file)).await?;
        }
        if sound_bytes > 0 {
            let bytes = tokio::fs::read(&sound_file).await.map_err(io)?;
            uploads.audio(&bytes, "audio/mp4").await?;
        }
        let aspect = width / height;
        Ok(TranscodeResult {
            duration_seconds: js_round(duration * 1000.0) / 1000.0,
            renditions: rungs
                .iter()
                .enumerate()
                .map(|(i, r)| Rendition { name: format!("r{i}"), height: r.height, width: (js_round((r.height as f64 * aspect) / 2.0) * 2.0) as i64, bandwidth: r.bandwidth + if audio { r.audio } else { 0 } })
                .collect(),
            master: "master.m3u8".to_owned(),
            thumbnail: (thumb.code == Some(0) && files.contains(&out.join("thumb.jpg"))).then(|| "thumb.jpg".to_owned()),
        })
    }
}

impl Default for FfmpegTranscoder {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Transcoder for FfmpegTranscoder {
    async fn transcode(&self, source: &[u8], limits: TranscodeLimits, uploads: &dyn TranscodeUploads) -> Result<TranscodeResult, TranscodeError> {
        let dir = std::env::temp_dir().join(format!("madops-video-{}", madops_base::ids::new_id()));
        tokio::fs::create_dir_all(&dir).await.map_err(io)?;
        let result = self.work(&dir, source, limits, uploads).await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
        result
    }

    async fn cut(&self, sound: &[u8], from: f64, seconds: f64) -> Result<Vec<u8>, Error> {
        let failed = |error: std::io::Error| Error::other(error.to_string());
        let dir = std::env::temp_dir().join(format!("madops-sound-{}", madops_base::ids::new_id()));
        tokio::fs::create_dir_all(&dir).await.map_err(failed)?;
        let work = async {
            tokio::fs::write(dir.join("sound.m4a"), sound).await.map_err(failed)?;
            let args = ["-v", "error", "-protocol_whitelist", "file", "-ss", &js_number(from), "-i", "file:sound.m4a", "-t", &js_number(seconds), "-c", "copy", "part.m4a"].map(str::to_owned);
            if run(&self.ffmpeg, &args, &dir, TranscodeLimits { timeout_ms: 60_000, ..DEFAULT_LIMITS }).await.code != Some(0) {
                return Err(Error::other("ffmpeg could not cut a video's sound"));
            }
            tokio::fs::read(dir.join("part.m4a")).await.map_err(failed)
        };
        let part = work.await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
        part.map(|part| if part.len() < EMPTY_SOUND_BYTES { Vec::new() } else { part })
    }
}

pub fn video_container(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some("mp4");
    }
    if bytes.len() >= 4 && bytes[0..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        return Some("webm");
    }
    None
}

pub struct StubTranscoder;

#[async_trait]
impl Transcoder for StubTranscoder {
    async fn transcode(&self, source: &[u8], _limits: TranscodeLimits, uploads: &dyn TranscodeUploads) -> Result<TranscodeResult, TranscodeError> {
        if video_container(source).is_none() {
            return Err(failure("This file is not a video we can read. Upload an MP4, MOV or WebM file."));
        }
        let rungs = vec![
            Rendition { name: "r0".to_owned(), height: 720, width: 1280, bandwidth: 2_928_000 },
            Rendition { name: "r1".to_owned(), height: 480, width: 854, bandwidth: 1_496_000 },
            Rendition { name: "r2".to_owned(), height: 360, width: 640, bandwidth: 896_000 },
        ];
        let duration = (js_round(source.len() as f64 / 50_000.0) as i64).max(1);
        let mut master = vec!["#EXTM3U".to_owned(), "#EXT-X-VERSION:3".to_owned()];
        for r in &rungs {
            master.push(format!("#EXT-X-STREAM-INF:BANDWIDTH={},RESOLUTION={}x{}", r.bandwidth, r.width, r.height));
            master.push(format!("{}/index.m3u8", r.name));
        }
        master.push(String::new());
        uploads.stream("master.m3u8", master.join("\n").as_bytes(), "application/vnd.apple.mpegurl").await?;
        for r in &rungs {
            let playlist = ["#EXTM3U".to_owned(), "#EXT-X-VERSION:3".to_owned(), format!("#EXT-X-TARGETDURATION:{duration}"), "#EXT-X-PLAYLIST-TYPE:VOD".to_owned(), format!("#EXTINF:{duration}.0,"), "seg0000.ts".to_owned(), "#EXT-X-ENDLIST".to_owned(), String::new()].join("\n");
            uploads.stream(&format!("{}/index.m3u8", r.name), playlist.as_bytes(), "application/vnd.apple.mpegurl").await?;
            uploads.stream(&format!("{}/seg0000.ts", r.name), source, "video/mp2t").await?;
        }
        uploads.stream("thumb.jpg", &[0xff, 0xd8, 0xff, 0xd9], "image/jpeg").await?;
        let mut audio = vec![0u8, 0, 0, 0x18];
        audio.extend_from_slice(b"ftypM4A ");
        audio.extend_from_slice(&[0u8; 16]);
        uploads.audio(&audio, "audio/mp4").await?;
        Ok(TranscodeResult { duration_seconds: duration as f64, renditions: rungs, master: "master.m3u8".to_owned(), thumbnail: Some("thumb.jpg".to_owned()) })
    }

    async fn cut(&self, sound: &[u8], _from: f64, _seconds: f64) -> Result<Vec<u8>, Error> {
        Ok(sound.to_vec())
    }
}
