//! # Image Tools (LAC-4206)
//!
//! Agent-facing tools for generating and editing images. The pair LAC-4204
//! extends this file with a Nano Banana 2.1 edit path and ImageCard polish;
//! this ticket lands the shared provider trait, the Gemini image provider,
//! the OpenAI GPT Image 2 provider, and the `generate_image` / `edit_image`
//! tool surface. Only one tool-registration site exists per CEO coordination
//! note on LAC-4206: see tools/mod.rs and factory.rs.
//!
//! Entitlements (LAC-4134): both tools declare `requires = ENTITLEMENT`.
//! Until LAC-4134 ships, the gate is open — a Gemini or OpenAI key present
//! means the person pays their own provider. The gateway (LAC-4131) is a
//! future third `ImageProvider`.
//!
//! No local diffusion (mflux / Apple Image Playground); keep that as a
//! future "advanced, free" option.

use crate::agent::core::ToolDefinition;
use crate::agent::implementations::tool_provider::LocalToolProvider;
use crate::agent::providers::types::Provider;
use crate::agent::tools::attached_image::read_source;
use crate::constants::agent;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use chrono::Local;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::AppHandle;
use tracing::{error, info, warn};

/// Entitlement name the LAC-4134 hook will match on. The hook is not landed
/// yet; default is allowed. TODO(LAC-4134): wire the hook here.
pub const ENTITLEMENT: &str = "image_edits";

/// Default Pictures dir for generated images.
fn pictures_dir() -> PathBuf {
    dirs::picture_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Pictures"))
        .join("Juno")
}

/// Build a safe filename slug from a prompt or instruction.
pub fn slugify(input: &str, max_len: usize) -> String {
    let mut out = String::with_capacity(max_len);
    let mut last_dash = false;
    for ch in input.chars().take(max_len * 2) {
        let keep = ch.is_ascii_alphanumeric();
        if keep {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= max_len {
            break;
        }
    }
    let trimmed = out.trim_end_matches('-').to_string();
    if trimmed.is_empty() {
        "image".to_string()
    } else {
        trimmed
    }
}

/// Compute an output path under `~/Pictures/Juno/` with a dated, readable name.
pub fn output_path(dir: &Path, hint: &str) -> PathBuf {
    let stamp = Local::now().format("%Y%m%d-%H%M%S");
    let slug = slugify(hint, 32);
    dir.join(format!("{stamp}-{slug}.png"))
}

/// The ImageProvider trait is pluggable. One trait, N implementations
/// (Gemini, OpenAI, gateway). The tool picks by the key that exists.
#[async_trait]
pub trait ImageProvider: Send + Sync {
    /// Short name for logs and cost reports (e.g. "gemini", "openai", "gateway").
    fn name(&self) -> &'static str;

    /// Per-image cost in cents, best-effort. Zero if unknown.
    fn cost_cents_per_image(&self) -> f64;

    /// Text-to-image.
    async fn generate(&self, prompt: &str, size: Option<&str>) -> Result<Vec<u8>, String>;

    /// Edit an existing image (PNG bytes in, PNG bytes out). `instruction` is
    /// a short natural-language description of the change.
    async fn edit(&self, image_png: &[u8], instruction: &str) -> Result<Vec<u8>, String>;
}

// ============================================================================
// Gemini (Nano Banana) — default when GEMINI_API_KEY is present.
//
// `gemini-nano-banana-2.1` replaced `gemini-3.1-flash-image-preview`, which
// Google's deprecations page lists as shut down 2026-06-25 (LAC-9556). Price
// is from the pricing page, read 2026-12-01: $30 per 1M image tokens, 1120
// tokens for a 1K image = $0.0336.
// ============================================================================

const GEMINI_IMAGE_MODEL: &str = "gemini-nano-banana-2.1";
const GEMINI_IMAGE_COST_CENTS: f64 = 3.36;

pub struct GeminiImageProvider {
    api_key: String,
}

impl GeminiImageProvider {
    pub fn new(api_key: String) -> Self {
        Self { api_key }
    }

    fn endpoint(&self) -> String {
        format!(
            "{}/{}:generateContent",
            crate::constants::api::endpoints::GEMINI_API_BASE,
            GEMINI_IMAGE_MODEL
        )
    }

    async fn call(&self, parts: Value) -> Result<Vec<u8>, String> {
        let body = json!({
            "contents": [ { "role": "user", "parts": parts } ],
            "generationConfig": { "responseModalities": ["IMAGE"] }
        });
        let resp = reqwest::Client::new()
            .post(self.endpoint())
            .header("x-goog-api-key", &self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("gemini image request failed: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("gemini image read body failed: {e}"))?;
        if !status.is_success() {
            return Err(format!("gemini image {status}: {text}"));
        }
        let parsed: Value =
            serde_json::from_str(&text).map_err(|e| format!("gemini image parse failed: {e}"))?;
        extract_inline_image(&parsed)
    }
}

/// Walk the Gemini response shape and pull the first inline image blob out.
fn extract_inline_image(parsed: &Value) -> Result<Vec<u8>, String> {
    let candidates = parsed
        .get("candidates")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "gemini response missing candidates".to_string())?;
    for cand in candidates {
        let parts = cand
            .pointer("/content/parts")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for part in parts {
            if let Some(data) = part.pointer("/inlineData/data").and_then(|v| v.as_str()) {
                return B64
                    .decode(data)
                    .map_err(|e| format!("gemini image base64 decode failed: {e}"));
            }
            if let Some(data) = part.pointer("/inline_data/data").and_then(|v| v.as_str()) {
                return B64
                    .decode(data)
                    .map_err(|e| format!("gemini image base64 decode failed: {e}"));
            }
        }
    }
    Err("gemini response had no inline image".to_string())
}

#[async_trait]
impl ImageProvider for GeminiImageProvider {
    fn name(&self) -> &'static str {
        "gemini"
    }

    fn cost_cents_per_image(&self) -> f64 {
        GEMINI_IMAGE_COST_CENTS
    }

    async fn generate(&self, prompt: &str, _size: Option<&str>) -> Result<Vec<u8>, String> {
        let parts = json!([ { "text": prompt } ]);
        self.call(parts).await
    }

    async fn edit(&self, image_png: &[u8], instruction: &str) -> Result<Vec<u8>, String> {
        let b64 = B64.encode(image_png);
        let parts = json!([
            { "text": instruction },
            { "inlineData": { "mimeType": "image/png", "data": b64 } }
        ]);
        self.call(parts).await
    }
}

// ============================================================================
// OpenAI GPT Image 2 — second choice when only OPENAI_API_KEY is present.
//
// Images API: /v1/images/generations and /v1/images/edits. Medium quality by
// default per the ticket (roughly $0.01 to $0.21 per image by quality tier).
// ============================================================================

const OPENAI_IMAGE_MODEL: &str = "gpt-image-1";
const OPENAI_IMAGE_COST_CENTS_MEDIUM: f64 = 4.0;

pub struct OpenAIGptImageProvider {
    api_key: String,
}

impl OpenAIGptImageProvider {
    pub fn new(api_key: String) -> Self {
        Self { api_key }
    }
}

async fn openai_decode_first_image(resp_text: &str) -> Result<Vec<u8>, String> {
    let parsed: Value =
        serde_json::from_str(resp_text).map_err(|e| format!("openai image parse failed: {e}"))?;
    let data = parsed
        .get("data")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "openai response missing data array".to_string())?;
    let b64 = data
        .first()
        .and_then(|d| d.get("b64_json"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "openai response missing b64_json".to_string())?;
    B64.decode(b64)
        .map_err(|e| format!("openai image base64 decode failed: {e}"))
}

#[async_trait]
impl ImageProvider for OpenAIGptImageProvider {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn cost_cents_per_image(&self) -> f64 {
        OPENAI_IMAGE_COST_CENTS_MEDIUM
    }

    async fn generate(&self, prompt: &str, size: Option<&str>) -> Result<Vec<u8>, String> {
        let body = json!({
            "model": OPENAI_IMAGE_MODEL,
            "prompt": prompt,
            "size": size.unwrap_or("1024x1024"),
            "quality": "medium",
            "n": 1,
        });
        let resp = reqwest::Client::new()
            .post("https://api.openai.com/v1/images/generations")
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("openai image request failed: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("openai read body failed: {e}"))?;
        if !status.is_success() {
            return Err(format!("openai image {status}: {text}"));
        }
        openai_decode_first_image(&text).await
    }

    async fn edit(&self, image_png: &[u8], instruction: &str) -> Result<Vec<u8>, String> {
        let form = reqwest::multipart::Form::new()
            .text("model", OPENAI_IMAGE_MODEL)
            .text("prompt", instruction.to_string())
            .text("quality", "medium")
            .text("n", "1")
            .part(
                "image",
                reqwest::multipart::Part::bytes(image_png.to_vec())
                    .file_name("input.png")
                    .mime_str("image/png")
                    .map_err(|e| format!("openai edit mime: {e}"))?,
            );
        let resp = reqwest::Client::new()
            .post("https://api.openai.com/v1/images/edits")
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|e| format!("openai edit request failed: {e}"))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("openai edit read body failed: {e}"))?;
        if !status.is_success() {
            return Err(format!("openai edit {status}: {text}"));
        }
        openai_decode_first_image(&text).await
    }
}

// ============================================================================
// Provider selection.
//
// Order: Gemini key -> OpenAI key -> (future) gateway for LAC-4131. The
// Anthropic/Claude-login path has no image key; the tool returns the no-key
// sentinel which the prompt teaches the model to translate into an action
// line + palette.
// ============================================================================

/// Resolve the image provider from the saved keys, then the environment.
/// Returns `None` when no supported key is configured; the caller surfaces
/// that as a settings prompt, not as a hard error.
pub fn select_provider() -> Option<Box<dyn ImageProvider>> {
    if let Some(key) = crate::secrets::provider_key(&Provider::Gemini).or_else(|| {
        std::env::var("GEMINI_API_KEY")
            .ok()
            .filter(|s| !s.is_empty())
    }) {
        return Some(Box::new(GeminiImageProvider::new(key)));
    }
    if let Some(key) = crate::secrets::provider_key(&Provider::OpenAI).or_else(|| {
        std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|s| !s.is_empty())
    }) {
        return Some(Box::new(OpenAIGptImageProvider::new(key)));
    }
    None
}

/// Sentinel error string the model is taught to translate into an action
/// line and a palette description.
pub const NO_IMAGE_KEY_SENTINEL: &str = "no_image_provider";

fn no_key_response() -> Value {
    json!({
        "ok": false,
        "reason": NO_IMAGE_KEY_SENTINEL,
        "action": "add a Gemini or OpenAI key in Settings",
    })
}

// ============================================================================
// Tool definitions.
// ============================================================================

fn generate_definition() -> ToolDefinition {
    ToolDefinition {
        name: agent::tool_names::GENERATE_IMAGE.to_string(),
        description: concat!(
            "Generates an image from a text prompt and saves it as a PNG. ",
            "Call this when the person asks you to make or draw an image from scratch. ",
            "Do NOT call this when the person is only asking you to describe something. ",
            "Returns the saved file path; never embed the image inline. Render the result ",
            "as <ImageCard path=\"...\" caption=\"...\" />."
        )
        .to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "prompt": { "type": "string", "description": "What to draw." },
                "size": {
                    "type": "string",
                    "description": "Optional pixel size such as 1024x1024.",
                    "default": "1024x1024"
                }
            },
            "required": ["prompt"]
        }),
        api_type: None,
        beta_flag: None,
    }
}

fn edit_definition() -> ToolDefinition {
    ToolDefinition {
        name: agent::tool_names::EDIT_IMAGE.to_string(),
        description: concat!(
            "Edits an image and saves the result as a new PNG. Call this when the person ",
            "wants to SEE a change to a photo or screenshot (repaint walls, swap a color, ",
            "remove an object, try a palette swatch). Do NOT call this when a description ",
            "is enough. `image` is the attached photo, a screenshot path, or a file path on ",
            "disk. Returns the saved file path; never embed the image inline. Render the ",
            "result as <ImageCard path=\"...\" caption=\"...\" />."
        )
        .to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "image": {
                    "type": "string",
                    "description": "\"attached\" for a photo the person pasted or attached (it has no path), otherwise a file path."
                },
                "instruction": {
                    "type": "string",
                    "description": "What to change, in one sentence."
                },
                "n": { "type": "integer", "minimum": 1, "maximum": 4, "default": 1 }
            },
            "required": ["image", "instruction"]
        }),
        api_type: None,
        beta_flag: None,
    }
}

// ============================================================================
// Execution.
// ============================================================================

async fn ensure_dir(dir: &Path) -> Result<(), String> {
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| format!("create {dir:?}: {e}"))
}

async fn write_png(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent).await?;
    }
    tokio::fs::write(path, bytes)
        .await
        .map_err(|e| format!("write {path:?}: {e}"))
}

/// Longest edge we upload. Both edit models work from a 1K input; a 12 MP
/// phone photo spends upload seconds and provider tokens on detail the model
/// resamples away.
pub const MAX_UPLOAD_EDGE: u32 = 1024;

/// Decode ceiling. Well past any camera roll, far short of a decompression
/// bomb. A source over this fails to decode and is not uploaded.
const MAX_DECODE_EDGE: u32 = 16_384;
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;

/// Normalise a source image for upload: at most [`MAX_UPLOAD_EDGE`] on its
/// longest edge, upright, and encoded as PNG.
///
/// All three matter.
///
/// *Size*: the providers resample to about 1K anyway, so a full-resolution
/// photo buys nothing and costs upload time and tokens.
///
/// *Orientation*: a portrait phone photo is stored landscape with an EXIF tag
/// saying which way is up. Decoding drops the tag, so without applying it
/// first the model is asked to repaint a sideways room.
///
/// *Format*: [`GeminiImageProvider::edit`] labels whatever bytes it is handed
/// `image/png`. Re-encoding every non-PNG source makes that label true.
///
/// An unrotated PNG already inside the budget is the one case that comes
/// back byte-identical.
///
/// Bytes we cannot decode are an error and never leave the Mac: the source is
/// named by the model, so "not an image" may be any file on disk.
pub fn downscale_for_upload(bytes: &[u8]) -> Result<Vec<u8>, String> {
    match prepare_for_upload(bytes) {
        Ok(Some(out)) => Ok(out),
        Ok(None) => Ok(bytes.to_vec()),
        Err(e) => {
            warn!(error = %e, "image could not be prepared; not uploading it");
            Err(
                "that is not a PNG, JPEG, GIF or WebP image Juno can read, so it was not uploaded"
                    .to_string(),
            )
        }
    }
}

/// `Ok(None)` means "the source is already what we would send".
fn prepare_for_upload(bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    use image::ImageDecoder as _;

    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("guess image format: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let source_format = reader.format();

    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("open image decoder: {e}"))?;
    let orientation = decoder
        .orientation()
        .map_err(|e| format!("read image orientation: {e}"))?;
    let mut decoded =
        image::DynamicImage::from_decoder(decoder).map_err(|e| format!("decode image: {e}"))?;
    decoded.apply_orientation(orientation);

    let (w, h) = (decoded.width(), decoded.height());
    let oversized = w.max(h) > MAX_UPLOAD_EDGE;
    // Only an in-budget PNG that `apply_orientation` left alone is already
    // what we would send. A PNG carrying an `eXIf` orientation tag is rare,
    // but returning its original bytes would ship the tag unapplied and make
    // the "upright" promise above false.
    if !oversized
        && source_format == Some(image::ImageFormat::Png)
        && orientation == image::metadata::Orientation::NoTransforms
    {
        return Ok(None);
    }

    let prepared = if oversized {
        // `resize` fits inside the box and keeps the aspect ratio.
        decoded.resize(
            MAX_UPLOAD_EDGE,
            MAX_UPLOAD_EDGE,
            image::imageops::FilterType::Lanczos3,
        )
    } else {
        decoded
    };

    let mut out = Vec::new();
    prepared
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|e| format!("re-encode as png: {e}"))?;

    info!(
        from = format!("{w}x{h}"),
        to = format!("{}x{}", prepared.width(), prepared.height()),
        source_format = ?source_format,
        bytes_before = bytes.len(),
        bytes_after = out.len(),
        "prepared image for upload"
    );
    Ok(Some(out))
}

fn log_cost(action: &str, provider: &dyn ImageProvider) {
    // Per-turn cost report (PR #595 telemetry hook). LAC-4124 reads these
    // lines to price Pro usage.
    info!(
        target: "juno.cost",
        action = action,
        provider = provider.name(),
        cents = provider.cost_cents_per_image(),
        "image call"
    );
}

async fn generate_exec(input: Value) -> Result<Value, String> {
    let prompt = input
        .get("prompt")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing prompt".to_string())?;
    let size = input.get("size").and_then(|v| v.as_str());

    let Some(provider) = select_provider() else {
        warn!("generate_image called with no image provider configured");
        return Ok(no_key_response());
    };
    log_cost("generate", provider.as_ref());

    let bytes = provider.generate(prompt, size).await.map_err(|e| {
        error!(provider = provider.name(), error = %e, "image generate failed");
        e
    })?;
    let dir = pictures_dir();
    let out = output_path(&dir, prompt);
    write_png(&out, &bytes).await?;
    Ok(json!({
        "ok": true,
        "path": out.to_string_lossy(),
        "caption": prompt,
        "provider": provider.name(),
    }))
}

/// The one way source bytes reach a provider.
async fn upload_edit(
    provider: &dyn ImageProvider,
    raw: Vec<u8>,
    instruction: &str,
) -> Result<Vec<u8>, String> {
    // Decode, rotate, resize and re-encode of a 12 MP photo is hundreds of
    // milliseconds of CPU; it does not belong on an async worker.
    let source = tokio::task::spawn_blocking(move || downscale_for_upload(&raw))
        .await
        .map_err(|e| format!("prepare image for upload: {e}"))??;
    log_cost("edit", provider);
    provider.edit(&source, instruction).await.map_err(|e| {
        error!(provider = provider.name(), error = %e, "image edit failed");
        e
    })
}

async fn edit_exec(app: AppHandle, input: Value) -> Result<Value, String> {
    let image_arg = input
        .get("image")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing image".to_string())?;
    let instruction = input
        .get("instruction")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing instruction".to_string())?;

    let Some(provider) = select_provider() else {
        warn!("edit_image called with no image provider configured");
        return Ok(no_key_response());
    };

    let raw = read_source(&app, image_arg).await?;
    let bytes = upload_edit(provider.as_ref(), raw, instruction).await?;
    let dir = pictures_dir();
    let out = output_path(&dir, instruction);
    write_png(&out, &bytes).await?;
    Ok(json!({
        "ok": true,
        "path": out.to_string_lossy(),
        "caption": instruction,
        "provider": provider.name(),
    }))
}

/// Every tool this module registers, as definitions alone.
///
/// Registration needs an `AppHandle`; the names do not. The risk gate's
/// completeness test walks catalogs shaped like this one
/// (`risk_classifier::gate_name_truth::enumerable_tool_names`), and while this
/// function did not exist both names were invisible to it, so the test went on
/// passing while `edit_image` and `generate_image` classified as
/// `RiskLevel::Low` and ran unprompted in "Ask me first" (LAC-10336). Derived
/// from the same definition functions the registration below calls, so the two
/// cannot drift.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![generate_definition(), edit_definition()]
}

/// Register `generate_image` and `edit_image` with the given tool provider.
///
/// Both tools carry the `image_edits` entitlement. The hook from LAC-4134 is
/// not landed yet; while it's absent, the gate is open (the person pays their
/// own provider).
pub async fn register_image_tools(provider: &mut LocalToolProvider, app: AppHandle) {
    provider
        .register_async_tool(generate_definition(), generate_exec)
        .await;
    provider
        .register_async_tool(edit_definition(), move |input| {
            edit_exec(app.clone(), input)
        })
        .await;

    info!(
        requires = ENTITLEMENT,
        "Registered image tools: generate_image, edit_image (entitlement default-allowed until LAC-4134)"
    );
}

// ============================================================================
// Tests.
// ============================================================================

#[cfg(test)]
mod tests {
    #[test]
    fn gemini_image_model_is_not_retired() {
        assert!(
            !crate::agent::providers::types::RETIRED_GEMINI_IDS
                .contains(&super::GEMINI_IMAGE_MODEL),
            "GEMINI_IMAGE_MODEL names a shut-down id"
        );
    }

    use super::*;

    /// The three `select_provider_*` tests set and clear the same process
    /// environment variables, and tests run in parallel: one clearing
    /// `OPENAI_API_KEY` while another relied on it failed CI at random. They
    /// take turns. A failed test poisons the lock; the next one still runs.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn slugify_handles_ascii_and_junk() {
        assert_eq!(slugify("Walls in Sage Green", 32), "walls-in-sage-green");
        assert_eq!(slugify("  !!! ???", 32), "image");
        assert_eq!(slugify("a".repeat(200).as_str(), 10), "aaaaaaaaaa");
    }

    #[test]
    fn output_path_has_png_extension_and_slug() {
        let dir = std::path::PathBuf::from("/tmp/juno-test");
        let p = output_path(&dir, "repaint walls sage");
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with(".png"));
        assert!(name.contains("repaint-walls-sage"));
    }

    #[test]
    fn select_provider_is_none_when_no_keys_set() {
        let _env = env_lock();
        // Environment may bleed from the host shell in CI. Scrub to simulate
        // a Claude-login-only user.
        let gemini = std::env::var("GEMINI_API_KEY").ok();
        let openai = std::env::var("OPENAI_API_KEY").ok();
        std::env::remove_var("GEMINI_API_KEY");
        std::env::remove_var("OPENAI_API_KEY");

        let picked = select_provider();
        assert!(picked.is_none(), "no key means no provider");

        if let Some(v) = gemini {
            std::env::set_var("GEMINI_API_KEY", v);
        }
        if let Some(v) = openai {
            std::env::set_var("OPENAI_API_KEY", v);
        }
    }

    #[test]
    fn select_provider_prefers_gemini_over_openai() {
        let _env = env_lock();
        let prior_g = std::env::var("GEMINI_API_KEY").ok();
        let prior_o = std::env::var("OPENAI_API_KEY").ok();
        std::env::set_var("GEMINI_API_KEY", "test-g");
        std::env::set_var("OPENAI_API_KEY", "test-o");

        let picked = select_provider().expect("one key is present");
        assert_eq!(picked.name(), "gemini");

        match prior_g {
            Some(v) => std::env::set_var("GEMINI_API_KEY", v),
            None => std::env::remove_var("GEMINI_API_KEY"),
        }
        match prior_o {
            Some(v) => std::env::set_var("OPENAI_API_KEY", v),
            None => std::env::remove_var("OPENAI_API_KEY"),
        }
    }

    #[test]
    fn select_provider_falls_back_to_openai() {
        let _env = env_lock();
        let prior_g = std::env::var("GEMINI_API_KEY").ok();
        let prior_o = std::env::var("OPENAI_API_KEY").ok();
        std::env::remove_var("GEMINI_API_KEY");
        std::env::set_var("OPENAI_API_KEY", "test-o");

        let picked = select_provider().expect("openai key is present");
        assert_eq!(picked.name(), "openai");

        match prior_g {
            Some(v) => std::env::set_var("GEMINI_API_KEY", v),
            None => std::env::remove_var("GEMINI_API_KEY"),
        }
        match prior_o {
            Some(v) => std::env::set_var("OPENAI_API_KEY", v),
            None => std::env::remove_var("OPENAI_API_KEY"),
        }
    }

    #[test]
    fn no_key_response_shape_is_actionable() {
        let v = no_key_response();
        assert_eq!(v["ok"], Value::Bool(false));
        assert_eq!(v["reason"], Value::String(NO_IMAGE_KEY_SENTINEL.into()));
        assert!(v["action"].as_str().unwrap().contains("Settings"));
    }

    #[test]
    fn extract_inline_image_reads_both_casings() {
        let camel = json!({
            "candidates": [ { "content": { "parts": [
                { "inlineData": { "data": B64.encode(b"hello") } }
            ]}}]
        });
        assert_eq!(extract_inline_image(&camel).unwrap(), b"hello".to_vec());
        let snake = json!({
            "candidates": [ { "content": { "parts": [
                { "inline_data": { "data": B64.encode(b"world") } }
            ]}}]
        });
        assert_eq!(extract_inline_image(&snake).unwrap(), b"world".to_vec());
    }

    /// Encode a solid test image at `w`x`h` in `format`.
    fn encoded(w: u32, h: u32, format: image::ImageFormat) -> Vec<u8> {
        let buf = image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(buf)
            .write_to(&mut std::io::Cursor::new(&mut out), format)
            .expect("encode test image");
        out
    }

    #[test]
    fn downscale_caps_the_longest_edge_and_keeps_the_aspect_ratio() {
        let src = encoded(2048, 1024, image::ImageFormat::Png);
        let out = downscale_for_upload(&src).expect("prepares");
        let got = image::load_from_memory(&out).expect("result decodes");
        assert_eq!(got.width(), MAX_UPLOAD_EDGE);
        assert_eq!(got.height(), MAX_UPLOAD_EDGE / 2);
    }

    #[test]
    fn downscale_caps_the_tall_edge_too() {
        let src = encoded(600, 3000, image::ImageFormat::Png);
        let got = image::load_from_memory(&downscale_for_upload(&src).expect("prepares"))
            .expect("result decodes");
        assert_eq!(got.height(), MAX_UPLOAD_EDGE);
        assert!(got.width() < MAX_UPLOAD_EDGE);
    }

    #[test]
    fn downscale_leaves_an_image_already_within_budget_byte_identical() {
        let src = encoded(MAX_UPLOAD_EDGE, 400, image::ImageFormat::Png);
        assert_eq!(downscale_for_upload(&src).expect("prepares"), src);
    }

    /// The Gemini edit path hardcodes `image/png`, so an oversized JPEG has to
    /// come back out as a PNG or we lie to the provider about what we sent.
    #[test]
    fn downscale_reencodes_an_oversized_jpeg_as_png() {
        let src = encoded(2000, 1500, image::ImageFormat::Jpeg);
        let out = downscale_for_upload(&src).expect("prepares");
        assert_ne!(out, src);
        assert_eq!(
            image::guess_format(&out).expect("format is known"),
            image::ImageFormat::Png
        );
    }

    /// A small JPEG is inside the size budget and still has to be re-encoded:
    /// the Gemini edit path calls everything it sends `image/png`.
    #[test]
    fn downscale_reencodes_a_small_jpeg_even_though_it_fits() {
        let src = encoded(320, 240, image::ImageFormat::Jpeg);
        let out = downscale_for_upload(&src).expect("prepares");
        assert_ne!(out, src);
        assert_eq!(
            image::guess_format(&out).expect("format is known"),
            image::ImageFormat::Png
        );
        let got = image::load_from_memory(&out).expect("result decodes");
        assert_eq!((got.width(), got.height()), (320, 240));
    }

    /// A 66-byte PNG whose IHDR claims 20000x20000 RGB (1.2 GB decoded). It
    /// carries a real IDAT so the decoder gets past `read_info` and reaches the
    /// dimension check; without one, it would fail on EOF and this test would
    /// pass whether or not the limits were applied. Generated with Python's
    /// `zlib` (CRCs included), LAC-8891.
    const PNG_CLAIMING_20000_SQUARE: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, // signature
        0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, // IHDR, 13 bytes
        0x00, 0x00, 0x4e, 0x20, 0x00, 0x00, 0x4e, 0x20, // 20000 x 20000
        0x08, 0x02, 0x00, 0x00, 0x00, 0x6c, 0x12, 0xd1, 0x6e, // 8-bit RGB, crc
        0x00, 0x00, 0x00, 0x09, 0x49, 0x44, 0x41, 0x54, // IDAT, 9 bytes
        0x78, 0x9c, 0x63, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x5e, 0xff, 0x7d, 0xf9, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82, // IEND
    ];

    /// The decompression-bomb guard: `ImageReader::limits()` must reach the
    /// decoder `into_decoder()` builds, or the guard is a no-op that reads as
    /// covered. The error text is the discriminator: an EOF or a decode
    /// failure would also be `Err`, but only a limit names the limit.
    #[test]
    fn prepare_refuses_an_image_past_the_decode_limit_before_allocating() {
        let err = prepare_for_upload(PNG_CLAIMING_20000_SQUARE)
            .expect_err("a 20000x20000 claim must be refused");
        assert!(
            err.contains("Image size exceeds limit"),
            "expected the dimension limit to fire, got: {err}"
        );
        // And the public wrapper refuses it.
        assert!(downscale_for_upload(PNG_CLAIMING_20000_SQUARE).is_err());
    }

    /// Splice an EXIF APP1 segment carrying `orientation` straight after the
    /// JPEG's SOI marker. Big-endian TIFF, one IFD entry: tag 0x0112, SHORT.
    fn with_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        assert_eq!(&jpeg[..2], &[0xff, 0xd8], "input starts with SOI");
        let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
        exif.extend_from_slice(&orientation.to_be_bytes());
        exif.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // value padding, next IFD = 0
        let seg_len = u16::try_from(exif.len() + 2).expect("segment fits");
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1];
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(&exif);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    /// A portrait phone photo is stored landscape with orientation 6 ("rotate
    /// 90 clockwise"). The prepared upload must be upright, so its width and
    /// height swap. Compare `downscale_reencodes_a_small_jpeg_even_though_it_fits`,
    /// where the same path without the tag keeps them.
    #[test]
    fn prepare_applies_exif_orientation_so_the_upload_is_upright() {
        let src = with_exif_orientation(&encoded(40, 20, image::ImageFormat::Jpeg), 6);
        let raw = image::load_from_memory(&src).expect("fixture decodes");
        assert_eq!(
            (raw.width(), raw.height()),
            (40, 20),
            "fixture is stored landscape"
        );

        let out = downscale_for_upload(&src).expect("prepares");
        let got = image::load_from_memory(&out).expect("result decodes");
        assert_eq!((got.width(), got.height()), (20, 40));
    }

    /// Counts what reaches the provider.
    #[derive(Default)]
    struct RecordingProvider {
        uploads: std::sync::Mutex<Vec<Vec<u8>>>,
    }

    #[async_trait::async_trait]
    impl ImageProvider for RecordingProvider {
        fn name(&self) -> &'static str {
            "recording"
        }
        fn cost_cents_per_image(&self) -> f64 {
            0.0
        }
        async fn generate(&self, _: &str, _: Option<&str>) -> Result<Vec<u8>, String> {
            Err("not under test".to_string())
        }
        async fn edit(&self, image_png: &[u8], _: &str) -> Result<Vec<u8>, String> {
            self.uploads
                .lock()
                .map_err(|e| e.to_string())?
                .push(image_png.to_vec());
            Ok(b"edited".to_vec())
        }
    }

    #[tokio::test]
    async fn bytes_that_are_not_an_image_never_reach_the_provider() {
        let provider = RecordingProvider::default();
        // Plain text, and a real PNG signature with nothing decodable after it.
        for raw in [
            &b"API_TOKEN=abc123"[..],
            &b"\x89PNG\r\n\x1a\nAPI_TOKEN=abc123"[..],
        ] {
            assert!(upload_edit(&provider, raw.to_vec(), "x").await.is_err());
        }
        assert!(provider.uploads.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn an_image_reaches_the_provider() {
        let provider = RecordingProvider::default();
        let src = encoded(32, 16, image::ImageFormat::Png);
        let out = upload_edit(&provider, src.clone(), "x").await;
        assert_eq!(out, Ok(b"edited".to_vec()));
        assert_eq!(*provider.uploads.lock().expect("lock"), vec![src]);
    }

    /// WebP and GIF are refused unless their decoders are compiled in.
    #[test]
    fn webp_and_gif_are_converted_to_png() {
        for format in [image::ImageFormat::WebP, image::ImageFormat::Gif] {
            let mut src = Vec::new();
            image::DynamicImage::ImageRgba8(image::RgbaImage::new(8, 8))
                .write_to(&mut std::io::Cursor::new(&mut src), format)
                .expect("encodes");
            let out = downscale_for_upload(&src).expect("decodes");
            assert_eq!(
                image::guess_format(&out).expect("format is known"),
                image::ImageFormat::Png
            );
        }
    }
}
