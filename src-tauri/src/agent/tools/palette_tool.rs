//! # Palette tool (LAC-4184)
//!
//! `dominant_colors(image, n)` reads the real colors out of a photo so the
//! swatches Juno offers are true to the pixels. A vision model guessing a
//! wall color is usually off by a shade; this is k-means over a downscaled
//! copy, deterministic (farthest-point seeding, no randomness), local, free.
//!
//! Each color comes back with its hex, a rough name ("dark blue", "warm
//! gray"), its share of the frame, and where in the frame it mostly sits, so
//! the agent can say "the walls are this blue" and offer swatches that fit.

use crate::agent::core::ToolDefinition;
use crate::agent::implementations::tool_provider::LocalToolProvider;
use crate::agent::tools::attached_image::{read_attached, ATTACHED};
use crate::agent::tools::path_security::{canonicalize_lenient, sensitive_path_reason};
use crate::constants::agent;
use serde_json::{json, Value};
use std::path::PathBuf;
use tauri::AppHandle;
use tracing::{info, warn};

/// Longest edge of the copy we cluster. 96 px is ~9k pixels: enough to find
/// every color that covers a visible part of the frame, cheap enough to run
/// a dozen k-means passes in a few milliseconds.
const SAMPLE_EDGE: u32 = 96;
const DEFAULT_N: usize = 6;
const MAX_N: usize = 10;
const ITERATIONS: usize = 12;
const MAX_DECODE_EDGE: u32 = 16_384;
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
/// Largest file we read at all. A 48 MP HEIC-turned-PNG is ~100 MB; past
/// this the bytes are not a photo someone pasted.
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// A cluster under this share of the frame is noise (a lamp highlight, a
/// stray pixel), not a color anyone would paint with.
const MIN_SHARE_PCT: f32 = 1.0;

// Positional spread, in frame widths, past which a color is "across the frame"
// rather than in one of the nine cells. Pixels spread evenly over the frame
// sit at 0.289, a color filling one third at about 0.1.
const SPREAD_WHOLE_FRAME: f32 = 0.25;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DominantColor {
    pub hex: String,
    pub name: String,
    /// Share of the frame, 0-100, rounded.
    pub share: u32,
    /// Where in the frame its pixels mostly sit ("top left", "center", ...).
    pub region: String,
}

/// One sampled pixel: color plus its position, both normalised.
#[derive(Clone, Copy)]
struct Sample {
    rgb: [f32; 3],
    x: f32,
    y: f32,
}

fn dist2(a: &[f32; 3], b: &[f32; 3]) -> f32 {
    let (dr, dg, db) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    dr * dr + dg * dg + db * db
}

fn nearest(centers: &[[f32; 3]], rgb: &[f32; 3]) -> usize {
    let mut best = 0;
    let mut best_d = f32::MAX;
    for (i, c) in centers.iter().enumerate() {
        let d = dist2(c, rgb);
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    best
}

/// Cluster the samples into at most `n` colors, largest share first.
fn cluster(samples: &[Sample], n: usize) -> Vec<DominantColor> {
    if samples.is_empty() || n == 0 {
        return Vec::new();
    }

    // Farthest-point seeding from the pixel nearest the mean. Deterministic,
    // so the same photo always gives the same palette.
    //
    // Distances are plain sRGB, not OKLab, so grouping and names are a little
    // off perceptually for dark or muted tones. That is the deal this tool
    // makes: the hex is exact, the name is rough.
    let count = samples.len() as f32;
    let mean = samples.iter().fold([0.0f32; 3], |acc, s| {
        [acc[0] + s.rgb[0], acc[1] + s.rgb[1], acc[2] + s.rgb[2]]
    });
    let mean = [mean[0] / count, mean[1] / count, mean[2] / count];
    let first = samples
        .iter()
        .min_by(|a, b| dist2(&a.rgb, &mean).total_cmp(&dist2(&b.rgb, &mean)))
        .map(|s| s.rgb)
        .unwrap_or(mean);
    let mut centers = vec![first];
    let mut min_d: Vec<f32> = samples.iter().map(|s| dist2(&s.rgb, &first)).collect();
    while centers.len() < n {
        let (idx, d) = min_d
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, d)| (i, *d))
            .unwrap_or((0, 0.0));
        // Every pixel already sits on a center: the photo has fewer colors.
        if d < 1.0 {
            break;
        }
        let c = samples[idx].rgb;
        centers.push(c);
        for (m, s) in min_d.iter_mut().zip(samples) {
            *m = m.min(dist2(&s.rgb, &c));
        }
    }

    let k = centers.len();
    let mut assign = vec![0usize; samples.len()];
    for _ in 0..ITERATIONS {
        let mut sums = vec![[0.0f32; 3]; k];
        let mut counts = vec![0u32; k];
        for (a, s) in assign.iter_mut().zip(samples) {
            *a = nearest(&centers, &s.rgb);
            for (sum, v) in sums[*a].iter_mut().zip(s.rgb) {
                *sum += v;
            }
            counts[*a] += 1;
        }
        let mut moved = false;
        for ((center, sum), members) in centers.iter_mut().zip(&sums).zip(&counts) {
            if *members == 0 {
                continue;
            }
            let c = *members as f32;
            let next = [sum[0] / c, sum[1] / c, sum[2] / c];
            if dist2(&next, center) > 0.25 {
                moved = true;
            }
            *center = next;
        }
        if !moved {
            break;
        }
    }

    // The loop assigns, then moves the centers. If it stopped at the iteration
    // cap instead of settling, `assign` still belongs to the centers from
    // before that last move, so the shares and regions below would describe a
    // palette we are not returning. One more pass puts them on the final
    // centers.
    for (a, s) in assign.iter_mut().zip(samples) {
        *a = nearest(&centers, &s.rgb);
    }

    let mut counts = vec![0u32; k];
    let mut pos = vec![(0.0f32, 0.0f32); k];
    // Sum of squares too: a color spread over the whole frame should say so
    // rather than be called "center" by its centroid.
    let mut spread = vec![(0.0f32, 0.0f32); k];
    for (a, s) in assign.iter().zip(samples) {
        counts[*a] += 1;
        pos[*a].0 += s.x;
        pos[*a].1 += s.y;
        spread[*a].0 += s.x * s.x;
        spread[*a].1 += s.y * s.y;
    }

    let mut out: Vec<(u32, DominantColor)> = (0..k)
        .filter(|i| counts[*i] > 0)
        // Keep noise out, but never return nothing for a real image.
        .filter(|i| k == 1 || (counts[*i] as f32 / count) * 100.0 >= MIN_SHARE_PCT)
        .map(|i| {
            let c = counts[i] as f32;
            let rgb = [
                centers[i][0].round().clamp(0.0, 255.0) as u8,
                centers[i][1].round().clamp(0.0, 255.0) as u8,
                centers[i][2].round().clamp(0.0, 255.0) as u8,
            ];
            let (mx, my) = (pos[i].0 / c, pos[i].1 / c);
            let sx = (spread[i].0 / c - mx * mx).max(0.0).sqrt();
            let sy = (spread[i].1 / c - my * my).max(0.0).sqrt();
            (
                counts[i],
                DominantColor {
                    hex: format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
                    name: color_name(rgb),
                    share: ((c / count) * 100.0).round() as u32,
                    region: if sx >= SPREAD_WHOLE_FRAME && sy >= SPREAD_WHOLE_FRAME {
                        "across the frame".to_string()
                    } else {
                        region_name(mx, my)
                    },
                },
            )
        })
        .collect();
    out.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
    out.into_iter().map(|(_, c)| c).collect()
}

/// "top left", "center", "bottom", ... from a normalised centroid.
fn region_name(x: f32, y: f32) -> String {
    let v = if y < 1.0 / 3.0 {
        "top"
    } else if y < 2.0 / 3.0 {
        "middle"
    } else {
        "bottom"
    };
    let h = if x < 1.0 / 3.0 {
        "left"
    } else if x < 2.0 / 3.0 {
        "center"
    } else {
        "right"
    };
    match (v, h) {
        ("middle", "center") => "center".to_string(),
        ("middle", h) => h.to_string(),
        (v, "center") => v.to_string(),
        (v, h) => format!("{v} {h}"),
    }
}

/// A rough, human name for a color: good enough to say out loud, never a
/// paint brand. The hex is the truth; this is the label.
pub fn color_name(rgb: [u8; 3]) -> String {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    let s = if d == 0.0 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs())
    };

    if l < 0.1 {
        return "black".to_string();
    }
    if l > 0.94 {
        return "white".to_string();
    }
    if s < 0.12 || d < 0.06 {
        return match l {
            l if l < 0.3 => "charcoal",
            l if l < 0.55 => "gray",
            l if l < 0.8 => "light gray",
            _ => "off-white",
        }
        .to_string();
    }

    let mut hue = if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    if hue < 0.0 {
        hue += 360.0;
    }

    let base = match hue {
        h if h < 15.0 => "red",
        h if h < 40.0 => {
            if l < 0.45 {
                "brown"
            } else if l > 0.75 {
                "beige"
            } else {
                "orange"
            }
        }
        h if h < 65.0 => {
            if l < 0.4 {
                "olive"
            } else if l > 0.8 {
                "cream"
            } else {
                "yellow"
            }
        }
        h if h < 165.0 => "green",
        h if h < 195.0 => "teal",
        h if h < 255.0 => "blue",
        h if h < 290.0 => "purple",
        h if h < 340.0 => "pink",
        _ => "red",
    };
    // Muted colors read as "soft"/"dusty" in a room more than as the hue.
    let base = if s < 0.3 && matches!(base, "green" | "blue" | "teal" | "purple" | "pink") {
        format!("muted {base}")
    } else {
        base.to_string()
    };
    if matches!(base.as_str(), "brown" | "beige" | "cream" | "olive") {
        return base;
    }
    match l {
        l if l < 0.3 => format!("dark {base}"),
        l if l > 0.72 => format!("light {base}"),
        _ => base,
    }
}

/// Decode, apply EXIF orientation, shrink, and sample every pixel.
fn sample_image(bytes: &[u8]) -> Result<Vec<Sample>, String> {
    use image::ImageDecoder as _;

    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("guess image format: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("open image decoder: {e}"))?;
    // An unreadable EXIF block must not cost the whole palette: the colors are
    // still there, only the rotation is unknown (regions may read rotated, which
    // the log says). `edit_image` fails here on purpose instead, because it
    // writes the image back and a guessed rotation is a wrong file.
    let orientation = decoder.orientation().unwrap_or_else(|e| {
        warn!("dominant_colors: unreadable EXIF orientation, sampling unrotated: {e}");
        image::metadata::Orientation::NoTransforms
    });
    let mut decoded =
        image::DynamicImage::from_decoder(decoder).map_err(|e| format!("decode image: {e}"))?;
    decoded.apply_orientation(orientation);

    // Shrink only: `thumbnail` also enlarges, and interpolating a small image
    // invents colors between its pixels.
    let small = if decoded.width().max(decoded.height()) > SAMPLE_EDGE {
        decoded.thumbnail(SAMPLE_EDGE, SAMPLE_EDGE)
    } else {
        decoded
    }
    .to_rgba8();
    let (w, h) = (small.width().max(1) as f32, small.height().max(1) as f32);
    Ok(small
        .enumerate_pixels()
        // Transparent pixels are not part of the room.
        .filter(|(_, _, p)| p[3] >= 128)
        .map(|(x, y, p)| Sample {
            rgb: [p[0] as f32, p[1] as f32, p[2] as f32],
            x: (x as f32 + 0.5) / w,
            y: (y as f32 + 0.5) / h,
        })
        .collect())
}

/// The dominant colors of an encoded image, largest share first.
pub fn dominant_colors(bytes: &[u8], n: usize) -> Result<Vec<DominantColor>, String> {
    let samples = sample_image(bytes)?;
    if samples.is_empty() {
        return Err("image has no opaque pixels".to_string());
    }
    Ok(cluster(&samples, n.clamp(1, MAX_N)))
}

fn definition() -> ToolDefinition {
    ToolDefinition {
        name: agent::tool_names::DOMINANT_COLORS.to_string(),
        description: concat!(
            "Reads the real dominant colors out of a photo or screenshot, locally and free. ",
            "Call this before naming or offering colors for something in an image (the walls ",
            "of a pasted room, a logo, an outfit): your own read of a photo is usually off by ",
            "a shade, this is measured from the pixels. Returns hex, a rough name, the share ",
            "of the frame, and where in the frame each color sits. Shares are rounded and ",
            "leave out colors under 1% of the frame, so they do not add up to 100. Use the ",
            "result to build a <SwatchPicker>."
        )
        .to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "image": {
                    "type": "string",
                    "description": "\"attached\" for a photo the person pasted or attached (it has no path), otherwise a file path."
                },
                "n": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_N,
                    "default": DEFAULT_N,
                    "description": "How many colors to return."
                }
            },
            "required": ["image"]
        }),
        api_type: None,
        beta_flag: None,
    }
}

fn expand_tilde(input: &str) -> PathBuf {
    match (input.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ if input == "~" => dirs::home_dir().unwrap_or_else(|| PathBuf::from(input)),
        _ => PathBuf::from(input),
    }
}

/// Read an image from disk, refusing anything a photo would never be.
async fn read_file(image_arg: &str) -> Result<Vec<u8>, String> {
    let path = canonicalize_lenient(&expand_tilde(image_arg));
    // Same deny list every file tool uses: a prompt-injected path must not
    // be able to probe ~/.ssh and friends, even though only colors come back.
    if let Some(reason) = sensitive_path_reason(&path) {
        return Err(format!("refusing to read that image: {reason}"));
    }
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|e| format!("read image: {e}"))?;
    // A device or FIFO reports length 0 and then reads forever.
    if !meta.is_file() {
        return Err("the image path is not a regular file".to_string());
    }
    let size = meta.len();
    if size > MAX_FILE_BYTES {
        return Err(format!(
            "image is {size} bytes, over the {MAX_FILE_BYTES} byte limit"
        ));
    }
    // `take` also bounds a file that grew between the check and the read.
    let mut bytes = Vec::new();
    {
        use tokio::io::AsyncReadExt as _;
        tokio::fs::File::open(&path)
            .await
            .map_err(|e| format!("read image: {e}"))?
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|e| format!("read image: {e}"))?;
    }
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("image is over the {MAX_FILE_BYTES} byte limit"));
    }
    Ok(bytes)
}

async fn exec(app: AppHandle, input: Value) -> Result<Value, String> {
    let image_arg = input
        .get("image")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing image".to_string())?;
    let n = input
        .get("n")
        .and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(DEFAULT_N);

    let bytes = if image_arg == ATTACHED {
        read_attached(&app).await?
    } else {
        read_file(image_arg).await?
    };
    // Decoding a 12 MP photo is CPU work; keep it off the async workers.
    let colors = tokio::task::spawn_blocking(move || dominant_colors(&bytes, n))
        .await
        .map_err(|e| format!("palette task: {e}"))??;

    info!(count = colors.len(), "dominant_colors read a palette");
    Ok(json!({
        "ok": true,
        "colors": colors,
    }))
}

/// Register `dominant_colors` with the given tool provider.
pub async fn register_palette_tool(provider: &mut LocalToolProvider, app: AppHandle) {
    provider
        .register_async_tool(definition(), move |input| exec(app.clone(), input))
        .await;
    info!("Registered palette tool: dominant_colors");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encode a w x h PNG whose pixel color is `f(x, y)`.
    fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(f(x, y)));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap_or_else(|e| panic!("encode png: {e}"));
        out
    }

    #[test]
    fn a_blue_room_with_a_wood_floor_reads_both_colors_and_where_they_are() {
        // 288 px shrinks to 96 px exactly, so no row blends the two.
        // Wall blue above, floor brown below. The split is off the exact two
        // thirds line, where the wall's center sits on the region boundary.
        let bytes = png(288, 288, |_, y| {
            if y < 171 {
                [0x3B, 0x5B, 0x8C]
            } else {
                [0x7A, 0x52, 0x30]
            }
        });
        let colors = dominant_colors(&bytes, 4).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(colors.len(), 2, "two flat colors, two swatches: {colors:?}");
        assert_eq!(colors[0].hex, "#3B5B8C");
        assert_eq!(colors[0].name, "blue");
        assert_eq!(colors[0].share, 59);
        assert_eq!(colors[0].region, "top");
        assert_eq!(colors[1].hex, "#7A5230");
        assert_eq!(colors[1].name, "brown");
        assert_eq!(colors[1].region, "bottom");
    }

    #[test]
    fn the_same_photo_always_gives_the_same_palette() {
        let bytes = png(120, 80, |x, y| {
            [(x * 2) as u8, (y * 3) as u8, ((x + y) % 255) as u8]
        });
        let a = dominant_colors(&bytes, 6).unwrap_or_else(|e| panic!("{e}"));
        let b = dominant_colors(&bytes, 6).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(a, b);
        assert!((3..=6).contains(&a.len()), "{a:?}");
        // Clusters under 1% are dropped, so the kept shares can fall a little short.
        let total: u32 = a.iter().map(|c| c.share).sum();
        assert!((90..=103).contains(&total), "shares sum to ~100: {total}");
    }

    #[test]
    fn n_is_clamped_and_never_zero() {
        let bytes = png(10, 10, |x, _| if x < 5 { [255, 0, 0] } else { [0, 0, 255] });
        assert_eq!(dominant_colors(&bytes, 0).map(|c| c.len()), Ok(1));
        assert_eq!(dominant_colors(&bytes, 50).map(|c| c.len()), Ok(2));
    }

    #[test]
    fn a_single_color_image_is_one_swatch_covering_the_frame() {
        let bytes = png(40, 40, |_, _| [0x7A, 0x9E, 0x7E]);
        let colors = dominant_colors(&bytes, 6).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(colors.len(), 1, "{colors:?}");
        assert_eq!(colors[0].hex, "#7A9E7E");
        assert_eq!(colors[0].share, 100);
        assert_eq!(colors[0].region, "across the frame");
    }

    #[test]
    fn a_fully_transparent_image_is_an_error() {
        let img = image::RgbaImage::from_pixel(20, 20, image::Rgba([10, 20, 30, 0]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap_or_else(|e| panic!("encode png: {e}"));
        assert!(dominant_colors(&bytes, 4).is_err());
    }

    #[test]
    fn transparent_pixels_are_not_part_of_the_palette() {
        // Left half opaque red, right half fully transparent green.
        let img = image::RgbaImage::from_fn(96, 96, |x, _| {
            if x < 48 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 255, 0, 0])
            }
        });
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap_or_else(|e| panic!("encode png: {e}"));
        let colors = dominant_colors(&bytes, 4).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(colors.len(), 1, "{colors:?}");
        assert_eq!(colors[0].hex, "#FF0000");
        assert_eq!(colors[0].share, 100);
        assert_eq!(colors[0].region, "left");
    }

    #[test]
    fn a_speck_under_one_percent_is_noise_not_a_swatch() {
        // 96x96 = 9216 px; a 6x6 white speck is 0.4% of the frame.
        let bytes = png(96, 96, |x, y| {
            if x < 6 && y < 6 {
                [255, 255, 255]
            } else {
                [0x3B, 0x5B, 0x8C]
            }
        });
        let colors = dominant_colors(&bytes, 4).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(colors.len(), 1, "{colors:?}");
        assert_eq!(colors[0].hex, "#3B5B8C");
    }

    #[test]
    fn bytes_that_are_not_an_image_are_an_error_not_a_panic() {
        assert!(dominant_colors(b"not an image", 4).is_err());
    }

    #[test]
    fn color_names_are_plain_words() {
        assert_eq!(color_name([0x7A, 0x9E, 0x7E]), "muted green");
        assert_eq!(color_name([0x22, 0x44, 0xAA]), "blue");
        assert_eq!(color_name([0x0A, 0x0A, 0x0A]), "black");
        assert_eq!(color_name([0xF8, 0xF8, 0xF8]), "white");
        assert_eq!(color_name([0x80, 0x80, 0x80]), "gray");
        assert_eq!(color_name([0xE8, 0xD9, 0xBE]), "beige");
        assert_eq!(color_name([0x1E, 0x2A, 0x4A]), "dark blue");
    }

    #[test]
    fn a_color_that_surrounds_the_photo_says_across_the_frame_not_center() {
        // Blue everywhere, a red block in the top-left corner. Blue's centroid
        // lands near the middle, but it is not a color "in the center".
        let bytes = png(96, 96, |x, y| {
            if x < 30 && y < 30 {
                [255, 0, 0]
            } else {
                [0x3B, 0x5B, 0x8C]
            }
        });
        let colors = dominant_colors(&bytes, 4).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(colors.len(), 2, "{colors:?}");
        assert_eq!(colors[0].hex, "#3B5B8C");
        assert_eq!(colors[0].region, "across the frame");
        assert_eq!(colors[1].hex, "#FF0000");
        assert_eq!(colors[1].region, "top left");
    }

    #[tokio::test]
    async fn a_credential_path_is_refused_before_the_file_is_opened() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let ssh = dir.path().join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap_or_else(|e| panic!("mkdir: {e}"));
        let key = ssh.join("id_rsa");
        std::fs::write(&key, b"not really a key").unwrap_or_else(|e| panic!("write: {e}"));

        let err = read_file(&key.to_string_lossy())
            .await
            .expect_err("an ssh key is not a photo");
        assert!(err.contains("refusing to read that image"), "{err}");
        assert!(err.contains(".ssh"), "{err}");

        // Also refused when the name alone gives it away, outside any .ssh dir.
        let loose = dir.path().join("id_ed25519.old");
        std::fs::write(&loose, b"not really a key").unwrap_or_else(|e| panic!("write: {e}"));
        let err = read_file(&loose.to_string_lossy())
            .await
            .expect_err("an ssh key is not a photo");
        assert!(err.contains("SSH key file"), "{err}");

        let env = dir.path().join(".env");
        std::fs::write(&env, b"TOKEN=1").unwrap_or_else(|e| panic!("write: {e}"));
        assert!(read_file(&env.to_string_lossy()).await.is_err(), "dotenv");
    }

    #[tokio::test]
    async fn a_directory_is_not_a_photo() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let err = read_file(&dir.path().to_string_lossy())
            .await
            .expect_err("a directory has no pixels");
        assert!(err.contains("not a regular file"), "{err}");
    }

    #[tokio::test]
    async fn a_missing_file_is_a_plain_read_error() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("tempdir: {e}"));
        let err = read_file(&dir.path().join("nope.png").to_string_lossy())
            .await
            .expect_err("missing file");
        assert!(err.starts_with("read image:"), "{err}");
    }

    #[test]
    fn regions_name_the_nine_cells() {
        assert_eq!(region_name(0.1, 0.1), "top left");
        assert_eq!(region_name(0.5, 0.5), "center");
        assert_eq!(region_name(0.5, 0.9), "bottom");
        assert_eq!(region_name(0.9, 0.5), "right");
    }
}
