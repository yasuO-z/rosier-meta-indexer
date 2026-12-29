//! AI generation metadata embedded in images and videos.
//!
//! Supports AUTOMATIC1111 / Forge / SD.Next, ComfyUI (API graph and UI
//! workflow / Animated WebP), NovelAI (including alpha/RGB stealth PNG),
//! InvokeAI (Dream, sd-metadata, invokeai_metadata), Fooocus / FooocusMRE /
//! RuinedFooocus, EasyDiffusion, SwarmUI, generic Stable Diffusion, and video
//! container tags via libmpv with optional `ffprobe` fallback. `.txt` sidecar
//! files are intentionally excluded. Files are never written.

use std::path::Path;

mod comfy;
mod formats;
mod stealth;
mod video;

/// A parsed ComfyUI node and its scalar input properties.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComfyNode {
    pub node_id: String,
    pub name: String,
    pub properties: Vec<(String, String)>,
}

/// Structured generation metadata extracted from an image or video.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Generation {
    pub tool: String,
    pub prompt: String,
    pub negative: Option<String>,
    /// Steps, sampler, seed and the like, on one line.
    pub settings: Option<String>,
    pub steps: Option<i64>,
    pub sampler: Option<String>,
    pub cfg_scale: Option<f64>,
    pub seed: Option<i64>,
    pub model: Option<String>,
    pub model_hash: Option<String>,
    pub aesthetic: Option<f64>,
    pub hypernet: Option<String>,
    pub hypernet_str: Option<f64>,
    pub clip_skip: Option<i64>,
    pub ensd: Option<i64>,
    pub batch_size: Option<i64>,
    pub batch_pos: Option<i64>,
    pub workflow_json: Option<String>,
    pub nodes: Vec<ComfyNode>,
}

/// Converts an optional parsed `Generation` into the lightweight in-memory
/// representation kept by `Library` for instant structured filtering.
pub fn to_item_meta(g: Option<&Generation>) -> crate::query::ItemMeta {
    let Some(g) = g else {
        return crate::query::ItemMeta { no_metadata: true, ..Default::default() };
    };
    crate::query::ItemMeta {
        tool: g.tool.clone().into_boxed_str(),
        prompt_fold: crate::query::fold(&g.prompt).into_boxed_str(),
        negative_fold: g.negative.as_deref().map_or_default(|n| crate::query::fold(n).into_boxed_str()),
        steps: g.steps,
        sampler: g.sampler.as_deref().map(Into::into),
        cfg_scale: g.cfg_scale,
        seed: g.seed,
        model: g.model.as_deref().map(Into::into),
        model_hash: g.model_hash.as_deref().map(Into::into),
        aesthetic: g.aesthetic,
        hypernet: g.hypernet.as_deref().map(Into::into),
        hypernet_str: g.hypernet_str,
        no_metadata: false,
    }
}

/// Reads generation metadata from `path` with `ffprobe` fallback enabled.
#[cfg(test)]
pub fn read(path: &Path) -> Option<Generation> {
    read_with_options(path, true)
}

/// Input container category inspected by `read_with_options_timed`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadKind {
    #[default]
    Other,
    Png,
    Exif,
    Video,
}

impl ReadKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Other => "other",
            Self::Png => "png",
            Self::Exif => "exif",
            Self::Video => "video",
        }
    }
}

/// Which metadata source produced a `Generation` result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadSource {
    #[default]
    None,
    PngText,
    PngExif,
    PngStealth,
    Exif,
    VideoMpv,
    VideoFfprobe,
}

impl ReadSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PngText => "png_text",
            Self::PngExif => "png_exif",
            Self::PngStealth => "png_stealth",
            Self::Exif => "exif",
            Self::VideoMpv => "video_mpv",
            Self::VideoFfprobe => "video_ffprobe",
        }
    }
}

/// Per-stage timing breakdown (in microseconds) for a single metadata read.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadTiming {
    pub kind: ReadKind,
    pub source: ReadSource,
    pub total_us: u64,
    pub png_info_us: u64,
    pub png_finish_us: u64,
    pub exif_us: u64,
    pub stealth_us: u64,
    pub video_mpv_us: u64,
    pub video_ffprobe_us: u64,
    pub parse_us: u64,
}

pub(super) fn elapsed_us(start: std::time::Instant) -> u64 {
    start.elapsed().as_micros().try_into().unwrap_or(u64::MAX)
}

/// Reads generation metadata from `path`, controlling whether `ffprobe` may be
/// invoked as a fallback for videos when `libmpv` yields no metadata.
pub fn read_with_options(path: &Path, ffprobe_fallback: bool) -> Option<Generation> {
    read_up_to_timed(path, PngPart::Whole, ffprobe_fallback, None)
}

/// Same as `read_with_options`, but also records per-stage timings.
pub fn read_with_options_timed(path: &Path, ffprobe_fallback: bool) -> (Option<Generation>, ReadTiming) {
    let start = std::time::Instant::now();
    let mut timing = ReadTiming::default();
    let g = read_up_to_timed(path, PngPart::Whole, ffprobe_fallback, Some(&mut timing));
    timing.total_us = elapsed_us(start);
    (g, timing)
}

/// The prompt of the picture at `path` as the search compares it
/// (`query::fold`), empty without one. None when the file cannot be opened now.
///
/// It is read for every picture of a library, so a PNG is read only up to its
/// pixels, where every generator known here writes the prompt.
pub fn searched(path: &Path) -> Option<String> {
    let Some(g) = read_up_to_timed(path, PngPart::BeforePixels, false, None) else {
        return std::fs::File::open(path).is_ok().then(String::new);
    };
    let mut at = g.prompt.len().min(SEARCHED_MAX);
    while !g.prompt.is_char_boundary(at) {
        at -= 1;
    }
    Some(crate::query::fold(&g.prompt[..at]))
}

const VIDEO_EXTS: [&str; 5] = ["mp4", "webm", "mov", "mkv", "m4v"];

/// Whether a file with the name of `path` can hold AI generation metadata.
pub fn may_have(path: &Path) -> bool {
    is_png(path) || reads_exif_comment(path) || is_video(path)
}

/// Whether `path` is an image format supported by the fast prompt search.
pub fn may_have_image(path: &Path) -> bool {
    is_png(path) || reads_exif_comment(path)
}

/// Container category used for AI metadata extraction diagnostics.
pub fn kind_of(path: &Path) -> ReadKind {
    if is_png(path) {
        ReadKind::Png
    } else if reads_exif_comment(path) {
        ReadKind::Exif
    } else if is_video(path) {
        ReadKind::Video
    } else {
        ReadKind::Other
    }
}

/// How much of a PNG is read for its text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PngPart {
    BeforePixels,
    Whole,
}

fn read_up_to_timed(
    path: &Path,
    part: PngPart,
    ffprobe_fallback: bool,
    mut timing: Option<&mut ReadTiming>,
) -> Option<Generation> {
    if is_png(path) {
        if let Some(t) = timing.as_deref_mut() {
            t.kind = ReadKind::Png;
        }
        if let Some(found) = png_text_timed(path, part, timing.as_deref_mut())
            && let Some(g) = found
        {
            if let Some(t) = timing.as_deref_mut() {
                t.source = ReadSource::PngText;
            }
            return Some(g);
        }
        if part == PngPart::Whole {
            let t0 = timing.is_some().then(std::time::Instant::now);
            let parsed = from_exif(path, false);
            if let (Some(t), Some(start)) = (timing.as_deref_mut(), t0) {
                t.exif_us += elapsed_us(start);
            }
            if let Some(g) = parsed {
                if let Some(t) = timing.as_deref_mut() {
                    t.source = ReadSource::PngExif;
                }
                return Some(g);
            }
        }
        let t0 = timing.is_some().then(std::time::Instant::now);
        let raw_stealth = stealth::read(path);
        if let (Some(t), Some(start)) = (timing.as_deref_mut(), t0) {
            t.stealth_us += elapsed_us(start);
        }
        let text = raw_stealth?;
        let t0 = timing.is_some().then(std::time::Instant::now);
        let parsed = from_png_text(&text);
        if let (Some(t), Some(start)) = (timing.as_deref_mut(), t0) {
            t.parse_us += elapsed_us(start);
        }
        if let Some(g) = parsed {
            if let Some(t) = timing.as_deref_mut() {
                t.source = ReadSource::PngStealth;
            }
            return Some(g);
        }
        return None;
    }
    if reads_exif_comment(path) {
        if let Some(t) = timing.as_deref_mut() {
            t.kind = ReadKind::Exif;
        }
        let t0 = timing.is_some().then(std::time::Instant::now);
        let parsed = from_exif(path, is_webp(path));
        if let (Some(t), Some(start)) = (timing.as_deref_mut(), t0) {
            t.exif_us += elapsed_us(start);
        }
        if let Some(g) = parsed {
            if let Some(t) = timing.as_deref_mut() {
                t.source = ReadSource::Exif;
            }
            return Some(g);
        }
        return None;
    }
    if is_video(path) && part == PngPart::Whole {
        if let Some(t) = timing.as_deref_mut() {
            t.kind = ReadKind::Video;
        }
        return video::read_timed(path, ffprobe_fallback, timing);
    }
    None
}

fn is_png(path: &Path) -> bool {
    crate::media::ext_lower(path).is_some_and(|e| e == "png")
}

fn is_webp(path: &Path) -> bool {
    crate::media::ext_lower(path).is_some_and(|e| e == "webp")
}

fn is_video(path: &Path) -> bool {
    crate::media::ext_lower(path).is_some_and(|e| VIDEO_EXTS.contains(&e.as_str()))
}

/// Whether the file at `path` can carry Exif generation metadata (JPEG or WebP).
fn reads_exif_comment(path: &Path) -> bool {
    crate::media::ext_lower(path).is_some_and(|e| e == "webp" || crate::media::JPEG.contains(&e.as_str()))
}

/// The keywords read from PNG text chunks. Other text is left compressed.
const KEYWORDS: [&str; 18] = [
    "parameters",
    "prompt",
    "workflow",
    "Description",
    "Comment",
    "Software",
    "Source",
    "Dream",
    "sd-metadata",
    "invokeai_metadata",
    "negative_prompt",
    "num_inference_steps",
    "guidance_scale",
    "seed",
    "sampler_name",
    "use_stable_diffusion_model",
    "width",
    "height",
];
/// The most a compressed text chunk or stealth payload is inflated to.
pub(super) const INFLATE_MAX: usize = 4 << 20;
/// The most bytes of a prompt that are searched.
const SEARCHED_MAX: usize = 64 << 10;
/// The most of a prompt the panel lays out. The copy button takes it all.
const SHOWN_MAX: usize = 4000;

/// `text` cut to what the panel shows, with "…" where it was cut.
pub fn shown(text: &str) -> String {
    match text.char_indices().nth(SHOWN_MAX) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// The most of a text chunk that is read; a longer one is skipped.
const TEXT_CHUNK_MAX: u64 = 64 << 20;
/// The longest keyword of a text chunk is 79 bytes, and its NUL follows.
const KEYWORD_PEEK: usize = 80;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextKind {
    Text,
    Ztxt,
    Itxt,
}

/// The generation in a PNG's text chunks (tEXt, zTXt and iTXt).
///
/// The file is walked chunk by chunk and the picture's own chunks (IDAT) are
/// stepped over without being read or inflated, so the cost is a few small
/// reads however large the picture is. Only the keywords in `KEYWORDS` are
/// read; a ComfyUI `workflow`, often the largest of them, only when nothing
/// else says what the picture is.
///
/// A whole read stops at the pixels once the text before them holds a
/// generation, where every generator known here writes it, and goes on to the
/// end of the file only when not. A read of the part before the pixels stops
/// there in any case.
///
/// None when the file is no PNG. Some(None) when it has no generation.
fn png_text_timed(path: &Path, part: PngPart, timing: Option<&mut ReadTiming>) -> Option<Option<Generation>> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let start = timing.is_some().then(std::time::Instant::now);
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let mut signature = [0u8; 8];
    file.read_exact(&mut signature).ok()?;
    if signature != PNG_SIGNATURE {
        return None;
    }

    let mut text: Vec<(String, String)> = Vec::new();
    let mut parsed: Option<Generation> = None;
    let mut parsed_from = usize::MAX;
    let mut parse_us = 0u64;
    let mut workflow: Option<(u64, u64, TextKind)> = None;
    let mut before_pixels_us = None;
    fn parse(text: &[(String, String)], parse_us: &mut u64) -> Option<Generation> {
        let t0 = std::time::Instant::now();
        let g = from_png_text(text);
        *parse_us += elapsed_us(t0);
        g
    }
    let mut at = 8u64;
    loop {
        if file.seek(SeekFrom::Start(at)).is_err() {
            break;
        }
        let mut head = [0u8; 8];
        if file.read_exact(&mut head).is_err() {
            break;
        }
        let length = u64::from(u32::from_be_bytes([head[0], head[1], head[2], head[3]]));
        let body = at + 8;
        let next = body + length + 4;
        match &head[4..8] {
            b"IEND" => break,
            b"IDAT" => {
                if before_pixels_us.is_none() {
                    before_pixels_us = start.map(elapsed_us);
                    if part == PngPart::BeforePixels {
                        break;
                    }
                    if !text.is_empty() {
                        parsed = parse(&text, &mut parse_us);
                        parsed_from = text.len();
                        if parsed.is_some() {
                            break;
                        }
                    }
                }
            }
            kind @ (b"tEXt" | b"zTXt" | b"iTXt") if (2..=TEXT_CHUNK_MAX).contains(&length) && next <= size => {
                let kind = match kind {
                    b"tEXt" => TextKind::Text,
                    b"zTXt" => TextKind::Ztxt,
                    _ => TextKind::Itxt,
                };
                // usize::try_from cannot fail: `length` is at most TEXT_CHUNK_MAX.
                let length_bytes = usize::try_from(length).unwrap_or(0);
                let peek = length_bytes.min(KEYWORD_PEEK);
                let mut data = vec![0u8; length_bytes];
                if file.read_exact(&mut data[..peek]).is_err() {
                    break;
                }
                let Some(nul) = data[..peek].iter().position(|&b| b == 0) else {
                    at = next;
                    continue;
                };
                let keyword: String = data[..nul].iter().map(|&b| char::from(b)).collect();
                if !KEYWORDS.contains(&keyword.as_str()) {
                    at = next;
                    continue;
                }
                if keyword == "workflow" {
                    workflow.get_or_insert((body, length, kind));
                    at = next;
                    continue;
                }
                if file.read_exact(&mut data[peek..]).is_err() {
                    break;
                }
                if let Some(value) = decode_text_chunk(&data, nul, kind) {
                    text.push((keyword, value));
                }
            }
            _ => {}
        }
        at = next;
    }

    if parsed_from != text.len() && !text.is_empty() {
        parsed = parse(&text, &mut parse_us);
    }
    if parsed.is_none()
        && let Some((body, length, kind)) = workflow
        && file.seek(SeekFrom::Start(body)).is_ok()
        && let Ok(length_bytes) = usize::try_from(length)
    {
        let mut data = vec![0u8; length_bytes];
        if file.read_exact(&mut data).is_ok()
            && let Some(nul) = data.iter().position(|&b| b == 0)
            && let Some(value) = decode_text_chunk(&data, nul, kind)
        {
            text.push(("workflow".to_string(), value));
            parsed = parse(&text, &mut parse_us);
        }
    }
    if let (Some(t), Some(start)) = (timing, start) {
        let total = elapsed_us(start);
        let head = before_pixels_us.unwrap_or(total);
        t.png_info_us += head.saturating_sub(parse_us.min(head));
        t.png_finish_us += total.saturating_sub(head);
        t.parse_us += parse_us;
    }
    Some(parsed)
}

/// The text of a tEXt, zTXt or iTXt chunk's `data`, whose keyword ends at `nul`.
/// UTF-8 when it is, as the tools that write it raw do, else Latin-1 as the
/// PNG standard says. None for a method unknown here or text inflating past
/// `INFLATE_MAX`.
fn decode_text_chunk(data: &[u8], nul: usize, kind: TextKind) -> Option<String> {
    match kind {
        TextKind::Text => Some(utf8_or_latin1(data.get(nul + 1..)?)),
        TextKind::Ztxt => {
            if *data.get(nul + 1)? != 0 {
                return None;
            }
            inflate_text(data.get(nul + 2..)?)
        }
        TextKind::Itxt => {
            let compressed = *data.get(nul + 1)? != 0;
            let method = *data.get(nul + 2)?;
            let rest = data.get(nul + 3..)?;
            let language_end = rest.iter().position(|&b| b == 0)?;
            let rest = &rest[language_end + 1..];
            let translated_end = rest.iter().position(|&b| b == 0)?;
            let body = &rest[translated_end + 1..];
            if !compressed {
                Some(utf8_or_latin1(body))
            } else if method == 0 {
                inflate_text(body)
            } else {
                None
            }
        }
    }
}

fn inflate_text(packed: &[u8]) -> Option<String> {
    use std::io::Read as _;
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(packed).take(INFLATE_MAX as u64 + 1).read_to_end(&mut out).ok()?;
    (out.len() <= INFLATE_MAX).then(|| utf8_or_latin1(&out))
}

fn utf8_or_latin1(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

fn from_png_text(text: &[(String, String)]) -> Option<Generation> {
    let get = |k: &str| text.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    if let Some(p) = get("parameters") {
        let trimmed = p.trim();
        if trimmed.contains("sui_image_params") {
            return formats::swarmui(trimmed);
        }
        if trimmed.starts_with('{') {
            return formats::ruined_fooocus(trimmed);
        }
        if formats::is_stable_diffusion(trimmed) {
            return formats::stable_diffusion(trimmed);
        }
        return formats::a1111(p);
    }
    if get("Software") == Some("NovelAI")
        || (get("Description").is_some() && get("Comment").is_some_and(|c| c.trim_start().starts_with('{')))
    {
        return formats::novelai(get("Description")?, get("Comment"), get("Source"));
    }
    if let Some(dream) = get("Dream") {
        return formats::invokeai_dream(dream);
    }
    if let Some(sd) = get("sd-metadata") {
        return formats::invokeai_sd_metadata(sd);
    }
    if let Some(inv2) = get("invokeai_metadata") {
        return formats::invokeai_v2(inv2);
    }
    if let Some(prompt) = get("prompt") {
        let trimmed = prompt.trim();
        if trimmed.starts_with('{') {
            return comfy::parse(trimmed);
        }
        return formats::easy_diffusion(text);
    }
    if let Some(wf) = get("workflow") {
        return comfy::parse(wf);
    }
    if let Some(comment) = get("Comment") {
        let trimmed = comment.trim();
        if trimmed.starts_with('{') {
            return formats::fooocus_mre(trimmed);
        }
        return formats::a1111(trimmed).filter(|g| g.settings.is_some());
    }
    None
}

fn exif_ascii(exif: &exif::Exif, tag: exif::Tag) -> Option<String> {
    let field = exif.get_field(tag, exif::In::PRIMARY)?;
    let exif::Value::Ascii(values) = &field.value else { return None };
    let first = values.first()?;
    let s = String::from_utf8_lossy(first).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
    (!s.is_empty()).then_some(s)
}

fn from_exif(path: &Path, is_webp: bool) -> Option<Generation> {
    let exif = crate::exif_block::read_lenient(path)?;
    let software = exif_ascii(&exif, exif::Tag::Software);
    let is_fooocus = software.as_deref().is_some_and(|s| s.starts_with("Fooocus"));
    let comment = exif
        .get_field(exif::Tag::UserComment, exif::In::PRIMARY)
        .and_then(|f| match &f.value {
            exif::Value::Undefined(bytes, _) => decode_comment(bytes),
            _ => None,
        })
        .or_else(|| {
            // Fooocus puts it in the first directory and not in the Exif one,
            // as plain text.
            let field = exif.get_field(exif::Tag(exif::Context::Tiff, 0x9286), exif::In::PRIMARY)?;
            let exif::Value::Ascii(parts) = &field.value else { return None };
            let text = String::from_utf8_lossy(parts.first()?).trim_end_matches('\0').trim().to_string();
            (!text.is_empty()).then_some(text)
        });

    if is_webp {
        let model_tag = exif_ascii(&exif, exif::Tag::Model);
        let make_tag = exif_ascii(&exif, exif::Tag::Make);
        let mut from_model = model_tag
            .as_deref()
            .and_then(|m| m.trim().strip_prefix("prompt:"))
            .map(str::trim_start)
            .filter(|s| s.starts_with('{'))
            .and_then(comfy::parse);
        let from_make = make_tag
            .as_deref()
            .and_then(|m| m.trim().strip_prefix("workflow:"))
            .map(str::trim_start)
            .filter(|s| s.starts_with('{'))
            .and_then(comfy::parse);
        if let Some(wf) = from_make {
            if let Some(ref mut g) = from_model {
                if g.nodes.is_empty() {
                    g.nodes = wf.nodes;
                }
                if g.workflow_json.is_none() {
                    g.workflow_json = wf.workflow_json;
                }
            } else {
                from_model = Some(wf);
            }
        }
        if let Some(g) = from_model {
            return Some(g);
        }
    }

    let comment = comment?;
    if is_fooocus {
        let marker = exif.get_field(exif::Tag::MakerNote, exif::In::PRIMARY).and_then(|f| match &f.value {
            exif::Value::Undefined(b, _) => Some(String::from_utf8_lossy(b).trim_matches('\0').to_string()),
            _ => None,
        });
        if marker.as_deref() == Some("fooocus") || comment.trim_start().starts_with('{') {
            return formats::fooocus(&comment);
        }
        return from_comment(&comment);
    }
    let trimmed = comment.trim_start();
    if trimmed.contains("sui_image_params") {
        return formats::swarmui(trimmed);
    }
    if trimmed.starts_with("{\"prompt\":") || trimmed.starts_with("{\"nodes\":") {
        return comfy::parse(trimmed);
    }
    if trimmed.starts_with('{') && trimmed.contains("\"full_prompt\"") && trimmed.contains("\"base_model\"") {
        return formats::fooocus(trimmed);
    }
    from_comment(&comment)
}

/// The parameters in an Exif comment. Cameras and editors write captions there
/// too, so only a comment with AUTOMATIC1111's settings line counts.
fn from_comment(text: &str) -> Option<Generation> {
    formats::a1111(text).filter(|g| g.settings.is_some())
}

fn decode_comment(bytes: &[u8]) -> Option<String> {
    let (code, body) = bytes.split_at_checked(8)?;
    let text = match code {
        b"UNICODE\0" => {
            let zeros = |odd: usize| body.iter().skip(odd).step_by(2).filter(|&&b| b == 0).count();
            let be = zeros(0) >= zeros(1);
            let units =
                body.as_chunks::<2>().0.iter().map(|&c| if be { u16::from_be_bytes(c) } else { u16::from_le_bytes(c) });
            String::from_utf16_lossy(&units.collect::<Vec<_>>())
        }
        b"ASCII\0\0\0" | b"\0\0\0\0\0\0\0\0" => String::from_utf8_lossy(body).into_owned(),
        _ => return None,
    };
    let text = text.trim_end_matches('\0').trim().to_string();
    (!text.is_empty()).then_some(text)
}


/// A JSON value as text, a string without its quotes.
pub(super) fn plain(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.trim().to_string(),
        v => v.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hide_alpha(rgba: &mut [u8], (w, h): (usize, usize), data: &[u8]) {
        for (k, bit) in data.iter().flat_map(|b| (0..8).map(move |i| b >> (7 - i) & 1)).enumerate() {
            let a = &mut rgba[((k % h) * w + k / h) * 4 + 3];
            *a = *a & 254 | bit;
        }
    }

    fn hide_rgb(rgb: &mut [u8], (w, h): (usize, usize), data: &[u8]) {
        for (k, bit) in data.iter().flat_map(|b| (0..8).map(move |i| b >> (7 - i) & 1)).enumerate() {
            let pixel = k / 3;
            let ch = k % 3;
            let x = pixel / h;
            let y = pixel % h;
            let idx = (y * w + x) * 3 + ch;
            rgb[idx] = rgb[idx] & 254 | bit;
        }
    }

    fn write_png(path: &Path, data: &[u8], (w, h): (usize, usize), color: png::ColorType) {
        let mut e = png::Encoder::new(std::fs::File::create(path).unwrap(), w as u32, h as u32);
        e.set_color(color);
        e.set_compression(png::Compression::Fast);
        e.write_header().unwrap().write_image_data(data).unwrap();
    }

    fn gzip_bytes(src: &[u8]) -> Vec<u8> {
        let mut packed = Vec::new();
        let mut gz = flate2::write::GzEncoder::new(&mut packed, flate2::Compression::default());
        std::io::Write::write_all(&mut gz, src).unwrap();
        gz.finish().unwrap();
        packed
    }

    #[test]
    fn stealth_png_supports_alpha_and_rgb_compressed_and_uncompressed() {
        let dir = crate::test_dir::TempDir::new("stealth-all");
        let payload =
            serde_json::json!({"Description": "an owl, night", "Comment": "{\"steps\": 28, \"uc\": \"blurry\"}"})
                .to_string();
        let size = (130, 150);

        for (sig, compressed) in [
            (stealth::SIG_ALPHA_INFO, false),
            (stealth::SIG_ALPHA_COMP, true),
            (stealth::SIG_RGB_INFO, false),
            (stealth::SIG_RGB_COMP, true),
        ] {
            let body = if compressed { gzip_bytes(payload.as_bytes()) } else { payload.as_bytes().to_vec() };
            let mut blob = sig.to_vec();
            blob.extend((body.len() as u32 * 8).to_be_bytes());
            blob.extend(&body);
            let path = dir.join(format!("{}.png", String::from_utf8_lossy(sig)));
            if sig.starts_with(b"stealth_rgb") {
                let mut rgb = vec![100u8; size.0 * size.1 * 3];
                hide_rgb(&mut rgb, size, &blob);
                write_png(&path, &rgb, size, png::ColorType::Rgb);
            } else {
                let mut rgba = vec![255u8; size.0 * size.1 * 4];
                hide_alpha(&mut rgba, size, &blob);
                write_png(&path, &rgba, size, png::ColorType::Rgba);
            }
            let g = from_png_text(&stealth::read(&path).unwrap()).unwrap();
            assert_eq!(
                (g.tool.as_str(), g.prompt.as_str(), g.negative.as_deref()),
                ("NovelAI", "an owl, night", Some("blurry"))
            );
            assert_eq!(g.steps, Some(28));
        }

        // Corrupted length fails cleanly.
        let mut bad = stealth::SIG_ALPHA_COMP.to_vec();
        bad.extend(u32::MAX.to_be_bytes());
        let mut rgba = vec![255u8; size.0 * size.1 * 4];
        hide_alpha(&mut rgba, size, &bad);
        let bad_path = dir.join("bad.png");
        write_png(&bad_path, &rgba, size, png::ColorType::Rgba);
        assert!(stealth::read(&bad_path).is_none());
    }

    #[test]
    fn automatic1111_parameters_split_into_prompt_negative_and_structured_fields() {
        let g = formats::a1111(
            "photo of a duck\nNegative prompt: monochrome\nSteps: 15, Sampler: UniPC, CFG scale: 5.5, Seed: 235284042, \
             Size: 512x400, Model: realistic, Model hash: a1b2c3d4, Batch size: 4, Hypernet: hn1, \
             Hypernet strength: 0.75, aesthetic_score: 6.5, Clip skip: 2, ENSD: 31337",
        )
        .unwrap();
        assert_eq!(g.tool, "AUTOMATIC1111");
        assert_eq!(g.prompt, "photo of a duck");
        assert_eq!(g.negative.as_deref(), Some("monochrome"));
        assert_eq!(g.steps, Some(15));
        assert_eq!(g.sampler.as_deref(), Some("UniPC"));
        assert_eq!(g.cfg_scale, Some(5.5));
        assert_eq!(g.seed, Some(235284042));
        assert_eq!(g.model.as_deref(), Some("realistic"));
        assert_eq!(g.model_hash.as_deref(), Some("a1b2c3d4"));
        assert_eq!(g.batch_size, Some(4));
        assert_eq!(g.hypernet.as_deref(), Some("hn1"));
        assert_eq!(g.hypernet_str, Some(0.75));
        assert_eq!(g.aesthetic, Some(6.5));
        assert_eq!(g.clip_skip, Some(2));
        assert_eq!(g.ensd, Some(31337));
        assert!(g.settings.unwrap().starts_with("Steps: 15, Sampler: UniPC"));
        assert_eq!(formats::a1111(""), None);
    }

    #[test]
    fn invokeai_fooocus_swarmui_easydiffusion_and_sd_parse() {
        let dream = formats::invokeai_dream("Dream: \"a forest\" -s 25 -S 99 -C 7.5 -A k_euler").unwrap();
        assert_eq!(
            (
                dream.tool.as_str(),
                dream.prompt.as_str(),
                dream.steps,
                dream.seed,
                dream.cfg_scale,
                dream.sampler.as_deref()
            ),
            ("InvokeAI", "a forest", Some(25), Some(99), Some(7.5), Some("k_euler"))
        );

        let sd_meta = formats::invokeai_sd_metadata(
            r#"{"model_hash":"deadbeef","image":{"prompt":[{"prompt":"a mountain","weight":1.0}],"steps":30,"cfg_scale":6.0,"seed":7,"sampler":"ddim"}}"#,
        ).unwrap();
        assert_eq!(
            (sd_meta.prompt.as_str(), sd_meta.model_hash.as_deref(), sd_meta.steps),
            ("a mountain", Some("deadbeef"), Some(30))
        );

        let inv2 = formats::invokeai_v2(
            r#"{"positive_prompt":"sunset","negative_prompt":"fog","steps":18,"cfg_scale":5.0,"seed":11,"scheduler":"euler"}"#,
        ).unwrap();
        assert_eq!(
            (inv2.prompt.as_str(), inv2.negative.as_deref(), inv2.sampler.as_deref()),
            ("sunset", Some("fog"), Some("euler"))
        );

        let fooocus = formats::fooocus(
            r#"{"full_prompt":["hero"],"full_negative_prompt":["bad"],"steps":40,"guidance_scale":4.0,"seed":5,"sampler":"dpmpp","base_model":"juggernaut","base_model_hash":"12345678"}"#,
        ).unwrap();
        assert_eq!(
            (fooocus.tool.as_str(), fooocus.prompt.as_str(), fooocus.model.as_deref()),
            ("Fooocus", "hero", Some("juggernaut"))
        );

        let mre = formats::fooocus_mre(
            r#"{"prompt":"cat","real_prompt":["fluffy"],"negative_prompt":"blur","steps":22,"cfg":6.5,"seed":3,"sampler":"euler","base_model":"base"}"#,
        ).unwrap();
        assert_eq!((mre.tool.as_str(), mre.prompt.as_str()), ("FooocusMRE", "cat, fluffy"));

        let rf = formats::ruined_fooocus(
            r#"{"software":"RuinedFooocus","Prompt":"fox","Negative":"dog","steps":12,"cfg":3.5,"seed":8,"sampler_name":"uni_pc","base_model_name":"rf_model","base_model_hash":"abcdef01"}"#,
        ).unwrap();
        assert_eq!(
            (rf.tool.as_str(), rf.prompt.as_str(), rf.model.as_deref()),
            ("RuinedFooocus", "fox", Some("rf_model"))
        );

        let swarm = formats::swarmui(
            r#"{"sui_image_params":{"prompt":"ocean","negativeprompt":"rain","steps":20,"cfgscale":7.0,"seed":44,"sampler":"euler","model":"sdxl"}}"#,
        ).unwrap();
        assert_eq!(
            (swarm.tool.as_str(), swarm.prompt.as_str(), swarm.model.as_deref()),
            ("SwarmUI", "ocean", Some("sdxl"))
        );

        let easy = from_png_text(&[
            ("prompt".into(), "starry sky".into()),
            ("negative_prompt".into(), "clouds".into()),
            ("num_inference_steps".into(), "25".into()),
            ("guidance_scale".into(), "7.5".into()),
            ("seed".into(), "123".into()),
            ("sampler_name".into(), "euler".into()),
            ("use_stable_diffusion_model".into(), "sd15".into()),
        ])
        .unwrap();
        assert_eq!(
            (easy.tool.as_str(), easy.prompt.as_str(), easy.steps, easy.model.as_deref()),
            ("EasyDiffusion", "starry sky", Some(25), Some("sd15"))
        );

        let sd = formats::stable_diffusion("a bird\nNegative prompt: cage\nWidth: 512\nHeight: 512\nSeed: 77\nSteps: 16, Sampler: PLMS, Guidance Scale: 7.0").unwrap();
        assert_eq!(
            (sd.tool.as_str(), sd.prompt.as_str(), sd.negative.as_deref(), sd.seed, sd.steps),
            ("Stable Diffusion", "a bird", Some("cage"), Some(77), Some(16))
        );
    }

    #[test]
    fn comfyui_api_and_ui_workflows_extract_nodes_and_sanitize_nan() {
        let graph = r#"{
            "3": {"class_type": "KSampler", "inputs": {"seed": 280823642470253, "steps": 20, "cfg": 8.0,
                  "sampler_name": "dpmpp_2m", "model": ["4", 0], "positive": ["10", 0], "negative": ["7", 0]}},
            "4": {"class_type": "CheckpointLoaderSimple", "inputs": {"ckpt_name": "v1-5.safetensors"}},
            "6": {"class_type": "CLIPTextEncode", "inputs": {"text": "a castle at night", "clip": ["4", 1]}},
            "9": {"class_type": "CLIPTextEncode", "inputs": {"text": "stars", "clip": ["4", 1]}},
            "10": {"class_type": "ConditioningCombine", "inputs": {"conditioning_1": ["6", 0], "conditioning_2": ["9", 0]}},
            "7": {"class_type": "CLIPTextEncode", "inputs": {"text": "watermark, text", "clip": ["4", 1]}},
            "11": {"class_type": "Custom", "inputs": {"val": NaN}}
        }"#;
        let g = comfy::parse(graph).unwrap();
        assert_eq!(g.tool, "ComfyUI");
        assert_eq!(g.prompt, "a castle at night\nstars");
        assert_eq!(g.negative.as_deref(), Some("watermark, text"));
        assert_eq!(g.steps, Some(20));
        assert_eq!(g.model.as_deref(), Some("v1-5.safetensors"));
        assert!(g.nodes.iter().any(|n| n.name == "KSampler"));
        assert!(g.workflow_json.is_some());

        let ui_wf = r#"{"nodes":[
            {"id":1,"type":"CLIPTextEncode","widgets_values":["ui prompt"]},
            {"id":2,"type":"KSampler","widgets_values":[42,24,6.5,"euler","normal",1.0]}
        ]}"#;
        let g = comfy::parse(ui_wf).unwrap();
        assert_eq!(g.prompt, "ui prompt");
        assert_eq!(g.steps, Some(24));
        assert_eq!(g.seed, Some(42));
        assert_eq!(g.sampler.as_deref(), Some("euler"));
        assert_eq!(g.nodes.len(), 2);
    }

    #[test]
    fn video_text_parses_multiple_formats() {
        assert_eq!(
            video::parse_video_text(r#"{"sui_image_params":{"prompt":"vid","steps":10}}"#).unwrap().tool,
            "SwarmUI"
        );
        assert_eq!(
            video::parse_video_text(r#"prompt: {"1":{"class_type":"CLIPTextEncode","inputs":{"text":"hi"}}}"#)
                .unwrap()
                .tool,
            "ComfyUI"
        );
        assert_eq!(video::parse_video_text("parameters: a fox\nSteps: 12").unwrap().tool, "AUTOMATIC1111");
        assert!(video::parse_video_text("just a random encoder note").is_none());
    }

    #[test]
    fn png_text_after_the_image_data_is_read() {
        let mut png = Vec::new();
        image::RgbImage::new(2, 2).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let body = b"tEXtparameters\0a fox\nSteps: 20".to_vec();
        let mut chunk = ((body.len() - 4) as u32).to_be_bytes().to_vec();
        chunk.extend(&body);
        chunk.extend(crc32(&body).to_be_bytes());
        let at = png.len() - 12;
        png.splice(at..at, chunk);
        let temp = crate::test_dir::TempDir::new("late-text");
        let path = temp.join("file.png");
        std::fs::write(&path, &png).unwrap();
        assert_eq!(read(&path).unwrap().prompt, "a fox");
    }


    fn crc32(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in bytes {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }

    #[test]
    fn a_whole_read_does_not_inflate_the_pixels() {
        let temp = crate::test_dir::TempDir::new("no-inflate");
        let path = temp.join("file.png");
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, 64, 64);
        enc.set_color(png::ColorType::Rgb);
        enc.add_text_chunk("parameters".into(), "a fox\nSteps: 20".into()).unwrap();
        enc.write_header().unwrap().write_image_data(&[7; 64 * 64 * 3]).unwrap();
        // Spoil the pixels: a reader that inflates them fails on it.
        let at = png.windows(4).position(|w| w == b"IDAT").unwrap() + 8;
        for b in &mut png[at..at + 16] {
            *b = 0xFF;
        }
        std::fs::write(&path, &png).unwrap();
        assert_eq!(read(&path).unwrap().prompt, "a fox");
    }

    #[test]
    fn a_workflow_alone_is_read_after_the_other_text_and_after_the_pixels() {
        let temp = crate::test_dir::TempDir::new("workflow-only");
        let workflow = r#"{"nodes":[{"id":1,"type":"KSampler","widgets_values":[1,"fixed",20,7,"euler","normal",1]}]}"#;
        let path = temp.join("file.png");
        let mut enc = png::Encoder::new(std::fs::File::create(&path).unwrap(), 1, 1);
        enc.set_color(png::ColorType::Grayscale);
        enc.add_ztxt_chunk("workflow".into(), workflow.into()).unwrap();
        enc.write_header().unwrap().write_image_data(&[0]).unwrap();
        let g = read(&path).unwrap();
        assert_eq!(g.tool, "ComfyUI");

        // The same text, but the prompt is the one that counts when both exist.
        let both = temp.join("both.png");
        let mut enc = png::Encoder::new(std::fs::File::create(&both).unwrap(), 1, 1);
        enc.set_color(png::ColorType::Grayscale);
        enc.add_text_chunk("workflow".into(), workflow.into()).unwrap();
        enc.add_text_chunk("parameters".into(), "a fox\nSteps: 20".into()).unwrap();
        enc.write_header().unwrap().write_image_data(&[0]).unwrap();
        assert_eq!(read(&both).unwrap().prompt, "a fox");
    }

    #[test]
    fn text_chunks_of_each_kind_are_decoded() {
        let temp = crate::test_dir::TempDir::new("text-kinds");
        let path = temp.join("file.png");
        let mut enc = png::Encoder::new(std::fs::File::create(&path).unwrap(), 1, 1);
        enc.set_color(png::ColorType::Grayscale);
        enc.add_itxt_chunk("parameters".into(), "きつね\nSteps: 20".into()).unwrap();
        enc.write_header().unwrap().write_image_data(&[0]).unwrap();
        assert_eq!(read(&path).unwrap().prompt, "きつね");

        let path = temp.join("raw.png");
        let mut png = Vec::new();
        image::RgbImage::new(2, 2).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let body = [b"tEXtparameters\0".as_slice(), "狐\nSteps: 20".as_bytes()].concat();
        let mut chunk = ((body.len() - 4) as u32).to_be_bytes().to_vec();
        chunk.extend(&body);
        chunk.extend(crc32(&body).to_be_bytes());
        let at = png.windows(4).position(|w| w == b"IDAT").unwrap() - 4;
        png.splice(at..at, chunk);
        std::fs::write(&path, &png).unwrap();
        assert_eq!(read(&path).unwrap().prompt, "狐", "UTF-8 written raw in a tEXt");
    }

    #[test]
    fn the_search_reads_no_pixels() {
        let temp = crate::test_dir::TempDir::new("searched-prompt");
        let path = temp.join("file.png");
        let mut png = Vec::new();
        let mut enc = png::Encoder::new(&mut png, 64, 64);
        enc.set_color(png::ColorType::Rgb);
        enc.add_text_chunk("parameters".into(), "A Red Fox\nNegative prompt: bear\nSteps: 20".into()).unwrap();
        enc.write_header().unwrap().write_image_data(&[7; 64 * 64 * 3]).unwrap();
        let pixels = png.windows(4).position(|w| w == b"IDAT").unwrap() + 4;
        std::fs::write(&path, &png[..pixels]).unwrap();
        assert_eq!(searched(&path).as_deref(), Some("aredfox"));

        image::RgbImage::new(2, 2).save(&path).unwrap();
        assert_eq!(searched(&path).as_deref(), Some(""), "no prompt");
        assert_eq!(searched(&temp.join("gone.png")), None);
        assert!(
            may_have(Path::new("a.PNG"))
                && may_have(Path::new("a.jpeg"))
                && may_have(Path::new("a.webp"))
                && may_have(Path::new("a.mp4"))
        );
        assert!(!may_have(Path::new("a.cr3")) && !may_have(Path::new("a")));
    }

    #[test]
    fn a_huge_prompt_is_searched_up_to_a_limit() {
        let temp = crate::test_dir::TempDir::new("huge-prompt");
        let path = temp.join("file.png");
        let mut enc = png::Encoder::new(std::fs::File::create(&path).unwrap(), 1, 1);
        enc.add_itxt_chunk("parameters".into(), format!("{}\nSteps: 20", "あ".repeat(SEARCHED_MAX))).unwrap();
        enc.write_header().unwrap().write_image_data(&[0]).unwrap();
        let text = searched(&path).unwrap();
        assert!(text.len() <= SEARCHED_MAX && text.len() > SEARCHED_MAX - 3, "{}", text.len());
    }

    #[test]
    fn the_exif_comment_is_read_in_either_byte_order() {
        let utf16 = |s: &str, be: bool| -> Vec<u8> {
            let mut out = b"UNICODE\0".to_vec();
            for u in s.encode_utf16() {
                out.extend(if be { u.to_be_bytes() } else { u.to_le_bytes() });
            }
            out
        };
        for be in [true, false] {
            assert_eq!(decode_comment(&utf16("a duck\nSteps: 15", be)).as_deref(), Some("a duck\nSteps: 15"));
        }
        assert_eq!(decode_comment(b"ASCII\0\0\0a fox").as_deref(), Some("a fox"));
        assert_eq!(decode_comment(b"JIS\0\0\0\0\0x"), None);
        assert_eq!(decode_comment(b"short"), None);
    }

    #[test]
    fn novelai_keeps_its_prompt_in_the_description_and_source_hash() {
        let text = vec![
            ("Description".to_string(), "masterpiece, cat, space".to_string()),
            ("Software".to_string(), "NovelAI".to_string()),
            ("Source".to_string(), "NovelAI Diffusion V4 AB12CD34".to_string()),
            (
                "Comment".to_string(),
                r#"{"steps": 50, "sampler": "k_euler_ancestral", "seed": 2253955223, "scale": 10.0, "uc": "lowres, text"}"#
                    .to_string(),
            ),
        ];
        let g = from_png_text(&text).unwrap();
        assert_eq!((g.tool.as_str(), g.prompt.as_str()), ("NovelAI", "masterpiece, cat, space"));
        assert_eq!(g.negative.as_deref(), Some("lowres, text"));
        assert_eq!(g.model_hash.as_deref(), Some("AB12CD34"));
    }

    #[test]
    fn a_graph_of_shared_nodes_is_walked_once_each() {
        let mut nodes = vec![r#""0": {"inputs": {"positive": ["1", 0], "negative": ["1", 0]}}"#.to_string()];
        for k in 1..40 {
            nodes.push(format!(r#""{k}": {{"inputs": {{"a": ["{n}", 0], "b": ["{n}", 0]}}}}"#, n = k + 1));
        }
        nodes.push(r#""40": {"inputs": {"text": "deep"}}"#.to_string());
        let graph = format!("{{{}}}", nodes.join(","));
        comfy::WALKED.set(0);
        let _ = comfy::parse(&graph);
        assert!((40..1000).contains(&comfy::WALKED.get()), "{} nodes looked at", comfy::WALKED.get());
    }

    #[test]
    fn shown_text_is_cut_and_jpeg_names_all_count() {
        let long = "x".repeat(SHOWN_MAX * 3);
        assert_eq!(shown(&long).chars().count(), SHOWN_MAX + 1);
        assert_eq!(shown("short"), "short");
        for e in ["jfif", "jpe", "JPG"] {
            assert!(reads_exif_comment(&std::path::PathBuf::from(format!("a.{e}"))), "{e}");
        }
    }

    #[test]
    fn a_huge_compressed_text_is_not_inflated() {
        let dir = crate::test_dir::TempDir::new("ai-meta");
        let path = dir.join("bomb.png");
        {
            let file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
            let mut enc = png::Encoder::new(file, 1, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.add_ztxt_chunk("Comment".into(), "a".repeat(64 << 20)).unwrap();
            enc.add_ztxt_chunk("parameters".into(), "a cat\nSteps: 20".into()).unwrap();
            enc.write_header().unwrap().write_image_data(&[0]).unwrap();
        }
        let g = read(&path).unwrap();
        assert_eq!(g.prompt, "a cat");
    }

    #[test]
    fn read_with_options_timed_records_kind_source_and_stage_timings() {
        let dir = crate::test_dir::TempDir::new("ai-meta-timed");
        let with_meta = dir.join("meta.png");
        {
            let file = std::io::BufWriter::new(std::fs::File::create(&with_meta).unwrap());
            let mut enc = png::Encoder::new(file, 1, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.add_text_chunk("parameters".into(), "a fox\nSteps: 20".into()).unwrap();
            enc.write_header().unwrap().write_image_data(&[0]).unwrap();
        }
        let plain = dir.join("plain.png");
        {
            let file = std::io::BufWriter::new(std::fs::File::create(&plain).unwrap());
            let mut enc = png::Encoder::new(file, 1, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.write_header().unwrap().write_image_data(&[0]).unwrap();
        }
        let (g, t) = read_with_options_timed(&with_meta, false);
        assert!(g.is_some());
        assert_eq!(t.kind, ReadKind::Png);
        assert_eq!(t.source, ReadSource::PngText);
        assert!(t.total_us >= t.png_info_us);

        let (g, t) = read_with_options_timed(&plain, false);
        assert!(g.is_none());
        assert_eq!(t.kind, ReadKind::Png);
        assert_eq!(t.source, ReadSource::None);
    }

    #[test]
    #[ignore = "requires ROSIER_AI_META_ROOT (scripts/corpus)"]
    fn reads_the_corpus_pictures_of_each_generator() {
        let root = std::path::PathBuf::from(std::env::var_os("ROSIER_AI_META_ROOT").expect("ROSIER_AI_META_ROOT"));
        for (file, tool, start) in [
            ("AUTOMATIC1111/automatic1111_cropped.png", "AUTOMATIC1111", "photo of a duck"),
            ("AUTOMATIC1111/automatic1111_cropped.jpg", "AUTOMATIC1111", "photo of a duck"),
            ("NovelAI/novelai1_cropped.png", "NovelAI", "masterpiece"),
            ("Fooocus/fooocus1_cropped.png", "Fooocus", ""),
            ("InvokeAI/invokeai_imeta1.png", "InvokeAI", "digital artwork"),
            ("ComfyUI/img2img_cropped.png", "ComfyUI", ""),
            ("ComfyUI/night_evening_day_morning_cropped.png", "ComfyUI", ""),
            ("ComfyUI/noisy_latents_3_subjects_cropped.png", "ComfyUI", ""),
            ("ComfyUI/unclip_2pass_cropped.png", "ComfyUI", ""),
        ] {
            let g = read(&root.join(file)).unwrap_or_else(|| panic!("{file}: nothing read"));
            assert_eq!(g.tool, tool, "{file}");
            assert!(!g.prompt.is_empty() && g.prompt.starts_with(start), "{file}: {:?}", g.prompt);
            assert!(g.settings.is_some(), "{file}");
        }
    }
}
