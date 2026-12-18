use anyhow::{Result, bail};
use roxmltree::{Document, Node};
use serde::Deserialize;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use zip::ZipArchive;

use crate::hidden;

const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_XML: u64 = 4 * 1024 * 1024;
const MAX_PASSAGES: usize = 600;
const AUDIO_MS: u64 = 12_000;
const AUDIO_STEP: u64 = 6_000;
const VIDEO_STEP: u64 = 3_000;

pub fn extension(path: &Path) -> String {
    path.extension()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn category(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "opus" | "aac" | "mp4" | "mkv" | "mov"
        | "webm" | "avi" => "Media",
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff" | "heic" | "heif"
        | "avif" => "Image",
        "xlsx" | "csv" | "tsv" => "Spreadsheet",
        "txt" | "md" | "rst" | "log" | "json" | "yaml" | "yml" | "toml" | "ini" | "xml"
        | "html" | "htm" | "rtf" | "pdf" | "docx" | "pptx" => "Document",
        "py" | "js" | "jsx" | "ts" | "tsx" | "cs" | "java" | "kt" | "kts" | "swift" | "go"
        | "rs" | "rb" | "php" | "sql" | "css" | "scss" | "sh" | "ps1" | "c" | "cpp" | "h"
        | "hpp" | "vue" | "svelte" => "Code",
        _ => return None,
    })
}

pub struct Sample {
    pub kind: &'static str,
    pub start: u64,
    pub end: u64,
    pub location: String,
    pub bytes: Vec<u8>,
}

#[derive(Default, Deserialize)]
struct Probe {
    #[serde(default)]
    streams: Vec<Stream>,
    #[serde(default)]
    format: Format,
}

#[derive(Deserialize)]
struct Stream {
    codec_type: String,
    #[serde(default)]
    disposition: Disposition,
    duration: Option<String>,
}

#[derive(Default, Deserialize)]
struct Format {
    duration: Option<String>,
}

#[derive(Default, Deserialize)]
struct Disposition {
    #[serde(default)]
    attached_pic: u8,
}

fn bundled_decoder(name: &str) -> Option<PathBuf> {
    let base = std::env::current_exe().ok()?.parent()?.join("tools");
    let group = match name {
        "ffmpeg" | "ffprobe" => "ffmpeg",
        "pdfimages" | "pdftotext" | "pdftoppm" => "poppler/bin",
        "tesseract" => "ocr",
        _ => return None,
    };
    let file = base.join(group).join(format!("{name}.exe"));
    file.is_file().then_some(file)
}

fn process(closed: &AtomicBool, program: impl AsRef<OsStr>, args: &[&OsStr]) -> Result<Vec<u8>> {
    let program = program.as_ref();
    let tool = program.to_str().and_then(bundled_decoder);
    let mut command = hidden(tool.as_deref().map(Path::as_os_str).unwrap_or(program));
    if program == "tesseract"
        && let Some(dir) = tool.as_deref().and_then(Path::parent)
    {
        command.env("TESSDATA_PREFIX", dir.join("tessdata"));
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    #[cfg(windows)]
    let _job = crate::model::runtime_job(&child).inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let output = std::thread::scope(|scope| -> Result<std::process::Output> {
        let read = scope.spawn(move || {
            let mut buf = Vec::new();
            stdout
                .by_ref()
                .take(128 * 1024 * 1024 + 1)
                .read_to_end(&mut buf)?;
            Ok::<_, std::io::Error>(buf)
        });
        let errors = scope.spawn(move || {
            let mut buf = Vec::new();
            stderr.by_ref().take(4096).read_to_end(&mut buf)?;
            std::io::copy(&mut stderr, &mut std::io::sink())?;
            Ok::<_, std::io::Error>(buf)
        });
        let started = std::time::Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None)
                    if !closed.load(Ordering::Relaxed) && started.elapsed().as_secs() < 120 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(30))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!("Decoder cancelled or timed out")
                }
            }
        };
        let stdout = read.join().unwrap()?;
        if stdout.len() > 128 * 1024 * 1024 {
            bail!("Decoder output too large")
        }
        Ok(std::process::Output {
            status,
            stdout,
            stderr: errors.join().unwrap()?,
        })
    })?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        bail!(
            "Decoder returned {}: {}",
            output.status,
            detail.chars().take(300).collect::<String>()
        );
    }
    Ok(output.stdout)
}

fn probe(closed: &AtomicBool, path: &Path) -> Result<Probe> {
    let data = process(
        closed,
        "ffprobe",
        &[
            OsStr::new("-v"),
            OsStr::new("error"),
            OsStr::new("-protocol_whitelist"),
            OsStr::new("file,pipe"),
            OsStr::new("-show_format"),
            OsStr::new("-show_streams"),
            OsStr::new("-of"),
            OsStr::new("json"),
            path.as_os_str(),
        ],
    )?;
    Ok(serde_json::from_slice(&data)?)
}

fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

fn input<'a>(path: &'a Path, at: &'a str) -> Vec<&'a OsStr> {
    let mut args: Vec<_> = [
        "-nostdin",
        "-v",
        "error",
        "-threads",
        "1",
        "-protocol_whitelist",
        "file,pipe",
    ]
    .into_iter()
    .map(OsStr::new)
    .collect();
    if !at.is_empty() {
        args.extend(["-ss", at].into_iter().map(OsStr::new));
    }
    args.extend([OsStr::new("-i"), path.as_os_str()]);
    args
}

fn jpeg(closed: &AtomicBool, path: &Path, at: &str, stream: &str) -> Result<Vec<u8>> {
    let mut args = input(path, at);
    args.extend(
        [
            "-map",
            stream,
            "-frames:v",
            "1",
            "-threads",
            "1",
            "-filter_threads",
            "1",
            "-vf",
            "scale=768:768:force_original_aspect_ratio=decrease:out_range=full,format=yuvj420p",
            "-q:v",
            "3",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "pipe:1",
        ]
        .into_iter()
        .map(OsStr::new),
    );
    process(closed, "ffmpeg", &args)
}

fn wav(pcm: Vec<u8>) -> Vec<u8> {
    let len = pcm.len() as u32;
    let mut out = Vec::with_capacity(pcm.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(len + 36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&[
        16, 0, 0, 0, 1, 0, 1, 0, 0x80, 0x3e, 0, 0, 0x00, 0x7d, 0, 0, 2, 0, 16, 0,
    ]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&pcm);
    out
}

fn duration(value: Option<&str>) -> u64 {
    value
        .and_then(|x| x.parse::<f64>().ok())
        .filter(|x| x.is_finite() && *x > 0.0)
        .map_or(0, |x| (x * 1000.0).round() as u64)
}

// A container can omit both duration fields. In that case let the
// decoder signal EOF. Bound broken inputs whose seeks never reach EOF.
fn sample_pending(start: u64, extent: u64) -> Result<bool> {
    if extent == 0 && start >= 86_400_000 {
        bail!("Unknown recording duration exceeded 24 hours");
    }
    Ok(extent == 0 || start < extent)
}

#[test]
fn unknown_duration_continues_until_decoder_eof() {
    assert!(sample_pending(AUDIO_STEP, 0).unwrap());
    assert!(sample_pending(VIDEO_STEP, 0).unwrap());
    assert!(!sample_pending(VIDEO_STEP, VIDEO_STEP).unwrap());
    assert!(sample_pending(86_400_000, 0).is_err());
}

pub fn recording(
    path: &Path,
    closed: &AtomicBool,
    after_audio: Option<u64>,
    after_video: Option<u64>,
    audio_done: bool,
    video_done: bool,
    mut output: impl FnMut(Sample) -> Result<()>,
) -> Result<()> {
    let info = probe(closed, path)?;
    let total = duration(info.format.duration.as_deref());
    if !audio_done && let Some(stream) = info.streams.iter().find(|s| s.codec_type == "audio") {
        let extent = total.max(duration(stream.duration.as_deref()));
        let mut start = after_audio.map_or(0, |at| at.saturating_add(AUDIO_STEP));
        while !closed.load(Ordering::Relaxed) && sample_pending(start, extent)? {
            let at = seconds(start);
            let period = seconds(AUDIO_MS);
            let mut args = input(path, &at);
            args.extend(
                [
                    "-map",
                    "0:a:0",
                    "-t",
                    &period,
                    "-vn",
                    "-ac",
                    "1",
                    "-ar",
                    "16000",
                    "-c:a",
                    "pcm_s16le",
                    "-f",
                    "s16le",
                    "pipe:1",
                ]
                .into_iter()
                .map(OsStr::new),
            );
            let pcm = process(closed, "ffmpeg", &args)?;
            if pcm.is_empty() {
                break;
            }
            let end = start + pcm.len() as u64 / 32;
            if pcm
                .chunks_exact(2)
                .any(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs() >= 64)
            {
                output(Sample {
                    kind: "audio",
                    start,
                    end,
                    bytes: wav(pcm),
                    location: String::new(),
                })?;
            }
            if extent > 0 && end >= extent {
                break;
            }
            start = start.saturating_add(AUDIO_STEP);
        }
    }
    let video = info
        .streams
        .iter()
        .enumerate()
        .find(|(_, s)| s.codec_type == "video" && s.disposition.attached_pic == 0);
    if !video_done && let Some((index, stream)) = video {
        let extent = total.max(duration(stream.duration.as_deref()));
        let stream = format!("0:{index}");
        let mut start = after_video.map_or(0, |at| at.saturating_add(VIDEO_STEP));
        while !closed.load(Ordering::Relaxed) && sample_pending(start, extent)? {
            let data = jpeg(closed, path, &seconds(start), &stream)?;
            if data.is_empty() {
                break;
            }
            output(Sample {
                kind: "video",
                start,
                end: start,
                bytes: data,
                location: String::new(),
            })?;
            start = start.saturating_add(VIDEO_STEP);
        }
    }
    Ok(())
}

fn read_member<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let part = zip.by_name(name)?;
    if part.size() > limit {
        bail!("Office part exceeds content limit");
    }
    let mut raw = Vec::new();
    part.take(limit + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > limit {
        bail!("Office part exceeds content limit");
    }
    Ok(raw)
}

fn xml<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str) -> Result<String> {
    Ok(String::from_utf8(read_member(zip, name, MAX_XML)?)?)
}

fn relation_id<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attr| attr.name() == name && attr.namespace().is_some())
        .map(|attr| attr.value())
}

fn package_path(parent: &str, target: &str) -> Option<String> {
    if target.contains([char::from(92), ':']) {
        return None;
    }
    let start = if target.starts_with('/') {
        String::new()
    } else {
        format!("{parent}/")
    };
    let path = format!("{start}{target}");
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn relations<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
) -> Result<HashMap<String, String>> {
    let (parent, file) = name.rsplit_once('/').unwrap_or(("", name));
    let rels = format!("{parent}/_rels/{file}.rels");
    if zip.index_for_name(&rels).is_none() {
        return Ok(HashMap::new());
    }
    let text = xml(zip, &rels)?;
    let document = Document::parse(&text)?;
    Ok(document
        .descendants()
        .filter(|n| n.has_tag_name("Relationship") && n.attribute("TargetMode") != Some("External"))
        .filter_map(|n| {
            Some((
                n.attribute("Id")?.into(),
                package_path(parent, n.attribute("Target")?)?,
            ))
        })
        .collect())
}

fn office_sections<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    ext: &str,
) -> Result<Vec<(String, String)>> {
    let (name, tag) = match ext {
        "docx" => return Ok(vec![("Document".into(), "word/document.xml".into())]),
        "pptx" => ("ppt/presentation.xml", "sldId"),
        _ => ("xl/workbook.xml", "sheet"),
    };
    let text = xml(zip, name)?;
    let document = Document::parse(&text)?;
    let rels = relations(zip, name)?;
    Ok(document
        .descendants()
        .filter(|n| n.has_tag_name(tag))
        .enumerate()
        .filter_map(|(i, n)| {
            Some((
                if ext == "pptx" {
                    format!("Slide {}", i + 1)
                } else {
                    n.attribute("name").unwrap_or("Sheet").into()
                },
                rels.get(relation_id(n, "id")?)?.into(),
            ))
        })
        .collect())
}

fn image_refs<R: Read + Seek>(zip: &mut ZipArchive<R>, part: &str) -> Result<Vec<String>> {
    let text = xml(zip, part)?;
    let doc = Document::parse(&text)?;
    let rels = relations(zip, part)?;
    Ok(doc
        .descendants()
        .filter(|n| n.has_tag_name("blip"))
        .filter_map(|n| rels.get(relation_id(n, "embed")?).cloned())
        .collect())
}

fn office_photo_refs<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    ext: &str,
) -> Result<Vec<(String, String)>> {
    let mut images = Vec::new();
    for (label, part) in office_sections(zip, ext)? {
        let refs = if ext == "xlsx" {
            let text = xml(zip, &part)?;
            let doc = Document::parse(&text)?;
            let rels = relations(zip, &part)?;
            let mut images = Vec::new();
            for draw in doc.descendants().filter(|n| n.has_tag_name("drawing")) {
                if let Some(target) = relation_id(draw, "id").and_then(|id| rels.get(id)) {
                    images.extend(image_refs(zip, target)?);
                }
            }
            images
        } else {
            image_refs(zip, &part)?
        };
        for image in refs {
            let label = if ext == "docx" {
                format!("Picture {}", images.len() + 1)
            } else {
                label.clone()
            };
            if !images.contains(&(label.clone(), image.clone())) {
                images.push((label, image));
            }
        }
    }
    Ok(images)
}

pub fn photos(
    path: &Path,
    after: Option<u64>,
    closed: &AtomicBool,
    skipped: impl Fn(usize, anyhow::Error),
    mut emit: impl FnMut(Sample) -> Result<()>,
) -> Result<()> {
    let ext = extension(path);
    let start = after.map_or(0, |n| n.saturating_add(1)) as usize;
    let mut send = |i: usize, location: String, path: &Path| -> Result<()> {
        if i >= start && !closed.load(Ordering::Relaxed) {
            let bytes = match jpeg(closed, path, "", "0:v:0") {
                Ok(bytes) => bytes,
                Err(error) if matches!(ext.as_str(), "pdf" | "docx" | "pptx" | "xlsx") => {
                    if !closed.load(Ordering::Relaxed) {
                        skipped(i, error);
                    }
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            if !bytes.is_empty() {
                emit(Sample {
                    kind: "photo",
                    start: i as u64,
                    end: i as u64,
                    location,
                    bytes,
                })?;
            }
        }
        Ok(())
    };
    if ext == "pdf" {
        let raw = process(
            closed,
            "pdfimages",
            &[OsStr::new("-list"), path.as_os_str()],
        )?;
        let pages = String::from_utf8_lossy(&raw);
        let mut image_pages: Vec<u32> = Vec::new();
        for line in pages.lines().skip(2) {
            let row: Vec<_> = line.split_whitespace().collect();
            if row.len() > 4
                && row[2] == "image"
                && let (Ok(page), Ok(w), Ok(h)) =
                    (row[0].parse(), row[3].parse::<u64>(), row[4].parse::<u64>())
                && w.min(h) >= 48
                && w.saturating_mul(h) <= 60_000_000
                && image_pages.last() != Some(&page)
            {
                image_pages.push(page);
            }
        }
        let temp = tempfile::tempdir()?;
        let mut i = 0;
        for page in image_pages {
            if i >= MAX_PASSAGES || closed.load(Ordering::Relaxed) {
                break;
            }
            let number = page.to_string();
            let prefix = temp.path().join(format!("page-{page}"));
            process(
                closed,
                "pdfimages",
                &[
                    OsStr::new("-f"),
                    OsStr::new(&number),
                    OsStr::new("-l"),
                    OsStr::new(&number),
                    OsStr::new("-png"),
                    path.as_os_str(),
                    prefix.as_os_str(),
                ],
            )?;
            let mut images: Vec<_> = fs::read_dir(temp.path())?
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter(|name| {
                    name.file_name()
                        .and_then(OsStr::to_str)
                        .is_some_and(|name| name.starts_with(&format!("page-{page}-")))
                })
                .collect();
            images.sort();
            for name in images {
                if i >= MAX_PASSAGES || closed.load(Ordering::Relaxed) {
                    break;
                }
                send(i, format!("Page {page}"), &name)?;
                fs::remove_file(name)?;
                i += 1;
            }
        }
    } else if matches!(ext.as_str(), "docx" | "pptx" | "xlsx") {
        let mut archive = ZipArchive::new(File::open(path)?)?;
        let refs = office_photo_refs(&mut archive, &ext)?;
        let temp = tempfile::tempdir()?;
        for (i, (label, name)) in refs
            .into_iter()
            .enumerate()
            .skip(start)
            .take(MAX_PASSAGES.saturating_sub(start))
        {
            if closed.load(Ordering::Relaxed) {
                break;
            }
            let suffix = extension(Path::new(&name));
            if category(&suffix) != Some("Image") {
                continue;
            }
            let raw = match read_member(&mut archive, &name, MAX_FILE) {
                Ok(raw) => raw,
                Err(e) => {
                    skipped(i, e);
                    continue;
                }
            };
            let file = temp.path().join(format!("image.{suffix}"));
            fs::write(&file, raw)?;
            send(i, label, &file)?;
        }
    } else if category(&ext) == Some("Image") && fs::metadata(path)?.len() <= MAX_FILE {
        send(0, String::new(), path)?;
    }
    Ok(())
}

pub fn photo_candidate(path: &Path) -> bool {
    let ext = extension(path);
    category(&ext) == Some("Image") || matches!(ext.as_str(), "pdf" | "docx" | "pptx" | "xlsx")
}

fn words(node: Node<'_, '_>, tags: &[&str]) -> String {
    let mut out = String::new();
    for n in node.descendants().filter(Node::is_element) {
        let name = n.tag_name().name();
        if tags.contains(&name) {
            out.push_str(n.text().unwrap_or_default());
        } else if matches!(name, "p" | "br" | "tab" | "cr") && !out.is_empty() {
            out.push(' ');
        }
    }
    out
}

fn chunks(target: &mut Vec<(String, String)>, content: &str, location: &str) {
    let mut current = String::new();
    let mut line_start = 1;
    for (line, text) in content.lines().enumerate() {
        for word in text.split_whitespace() {
            if !current.is_empty() && current.len() + 1 + word.len() > 900 {
                let label = if location.is_empty() {
                    format!("Line {line_start}")
                } else {
                    location.into()
                };
                target.push((label, std::mem::take(&mut current)));
                if target.len() >= MAX_PASSAGES {
                    return;
                }
            }
            if current.is_empty() {
                line_start = line + 1;
            } else {
                current.push(' ');
            }
            for c in word.chars() {
                if current.len() + c.len_utf8() > 900 {
                    let label = if location.is_empty() {
                        format!("Line {line_start}")
                    } else {
                        location.into()
                    };
                    target.push((label, std::mem::take(&mut current)));
                    if target.len() >= MAX_PASSAGES {
                        return;
                    }
                    line_start = line + 1;
                }
                current.push(c);
            }
        }
    }
    if !current.is_empty() && target.len() < MAX_PASSAGES {
        let label = if location.is_empty() {
            format!("Line {line_start}")
        } else {
            location.into()
        };
        target.push((label, current));
    }
}

fn ocr(closed: &AtomicBool, path: &Path) -> Result<Vec<u8>> {
    let configured = std::env::var_os("FIELDGLASS_TESSERACT").map(PathBuf::from);
    let installed = PathBuf::from("C:/Program Files/Tesseract-OCR/tesseract.exe");
    let executable = configured
        .filter(|p| p.is_file())
        .or_else(|| bundled_decoder("tesseract").map(|_| PathBuf::from("tesseract")))
        .or_else(|| installed.is_file().then_some(installed))
        .unwrap_or_else(|| PathBuf::from("tesseract"));
    process(
        closed,
        executable,
        &[
            path.as_os_str(),
            OsStr::new("stdout"),
            OsStr::new("-l"),
            OsStr::new("eng"),
        ],
    )
}

pub fn passages(path: &Path, size: u64, closed: &AtomicBool) -> Result<Vec<(String, String)>> {
    let ext = extension(path);
    if category(&ext) == Some("Media") || size > MAX_FILE {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    if category(&ext) == Some("Image") {
        if !matches!(ext.as_str(), "heic" | "heif" | "avif")
            && let Ok(text) = ocr(closed, path)
        {
            chunks(&mut out, &String::from_utf8_lossy(&text), "Image text");
        }
    } else if ext == "pdf" {
        let text = process(
            closed,
            "pdftotext",
            &[
                OsStr::new("-enc"),
                OsStr::new("UTF-8"),
                path.as_os_str(),
                OsStr::new("-"),
            ],
        )?;
        let doc = String::from_utf8_lossy(&text);
        let temp = tempfile::tempdir()?;
        let prefix = temp.path().join("scan");
        for (i, page) in doc.split_terminator('\x0c').enumerate().take(MAX_PASSAGES) {
            if closed.load(Ordering::Relaxed) {
                break;
            }
            let label = format!("Page {}", i + 1);
            if page.trim().is_empty() {
                let number = (i + 1).to_string();
                if process(
                    closed,
                    "pdftoppm",
                    &[
                        OsStr::new("-f"),
                        OsStr::new(&number),
                        OsStr::new("-l"),
                        OsStr::new(&number),
                        OsStr::new("-scale-to"),
                        OsStr::new("1600"),
                        OsStr::new("-singlefile"),
                        OsStr::new("-png"),
                        path.as_os_str(),
                        prefix.as_os_str(),
                    ],
                )
                .is_ok()
                    && let Ok(raw) = ocr(closed, &prefix.with_extension("png"))
                {
                    chunks(&mut out, &String::from_utf8_lossy(&raw), &label);
                }
            } else {
                chunks(&mut out, page, &label);
            }
            if out.len() >= MAX_PASSAGES {
                break;
            }
        }
    } else if matches!(ext.as_str(), "docx" | "pptx" | "xlsx") {
        let mut archive = ZipArchive::new(File::open(path)?)?;
        let shared = if ext == "xlsx" && archive.index_for_name("xl/sharedStrings.xml").is_some() {
            let raw = xml(&mut archive, "xl/sharedStrings.xml")?;
            Document::parse(&raw)?
                .descendants()
                .filter(|n| n.has_tag_name("si"))
                .map(|n| words(n, &["t"]))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for (label, part) in office_sections(&mut archive, &ext)? {
            if closed.load(Ordering::Relaxed) || out.len() >= MAX_PASSAGES {
                break;
            }
            let text = xml(&mut archive, &part)?;
            let doc = Document::parse(&text)?;
            if ext == "xlsx" {
                for row in doc.descendants().filter(|n| n.has_tag_name("row")) {
                    let body = row
                        .children()
                        .filter(|n| n.has_tag_name("c"))
                        .map(|cell| {
                            let raw = words(cell, &["t", "v"]);
                            if cell.attribute("t") == Some("s")
                                && let Ok(i) = raw.parse::<usize>()
                            {
                                return shared.get(i).cloned().unwrap_or_default();
                            }
                            raw
                        })
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    chunks(
                        &mut out,
                        &body,
                        &format!("{} · Row {}", label, row.attribute("r").unwrap_or("?")),
                    );
                    if out.len() >= MAX_PASSAGES {
                        break;
                    }
                }
            } else {
                chunks(&mut out, &words(doc.root_element(), &["t"]), &label);
            }
        }
    } else {
        let mut raw = Vec::new();
        File::open(path)?
            .take(2 * 1024 * 1024)
            .read_to_end(&mut raw)?;
        let text = if raw.starts_with(&[0xff, 0xfe]) || raw.starts_with(&[0xfe, 0xff]) {
            let little_endian = raw[0] == 0xff;
            String::from_utf16_lossy(
                &raw[2..]
                    .chunks_exact(2)
                    .map(|b| {
                        if little_endian {
                            u16::from_le_bytes([b[0], b[1]])
                        } else {
                            u16::from_be_bytes([b[0], b[1]])
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        } else if raw.contains(&0) {
            return Ok(out);
        } else {
            String::from_utf8_lossy(&raw)
                .trim_start_matches('\u{feff}')
                .to_owned()
        };
        chunks(&mut out, &text, "");
    }
    Ok(out)
}

#[test]
fn long_unspaced_runs_and_split_office_words_survive() {
    let input = "\u{65e5}".repeat(1700);
    let mut output = vec![];
    chunks(&mut output, &input, "");
    assert_eq!(
        output.into_iter().map(|(_, t)| t).collect::<String>(),
        input
    );
    let doc = Document::parse("<doc><p><t>rab</t><t>bit</t></p><p><t>art</t></p></doc>").unwrap();
    assert_eq!(words(doc.root_element(), &["t"]), "rabbit art");
}
