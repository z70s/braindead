//! Pure in-memory visual analysis, similarity scoring, and PNG thumbnail preview.
//!
//! Supports auto-detected PNG, JPEG, and WebP byte slices only. Performs no
//! filesystem, path, or network I/O and enforces strict input, dimension,
//! pixel-count, and decoder allocation limits before pixel processing.

use anyhow::{Context, Result, bail, ensure};
use image::{
    DynamicImage, ExtendedColorType, GenericImageView, ImageEncoder, ImageFormat, ImageReader,
    Limits, RgbaImage, codecs::png::PngEncoder, imageops::FilterType,
};
use serde_json::{Value, json};
use std::io::Cursor;

/// Maximum accepted compressed input size in bytes (16 MiB).
const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum accepted image width or height in pixels.
const MAX_DIMENSION: u32 = 8_192;
/// Maximum accepted pixel count (`width * height`, 16 megapixels).
const MAX_PIXELS: u64 = 16_777_216;
/// Maximum decoder memory allocation budget in bytes (128 MiB).
const MAX_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum width or height of generated PNG thumbnails.
const PREVIEW_MAX_SIDE: u32 = 256;
/// Maximum number of dominant colors included in the palette.
const MAX_PALETTE_COLORS: usize = 5;
/// Euclidean RGB distance threshold used to merge visually close palette buckets.
const PALETTE_MERGE_DISTANCE: f64 = 36.0;
/// Intermediate exact-area grid resolution (`lcm(4, 8, 9) = 72`).
const WORK_GRID_SIDE: usize = 72;
/// Spatial RGBA fingerprint grid resolution (`4x4 = 16` cells).
const SPATIAL_GRID_SIDE: usize = 4;
/// Number of histogram bins (`3x3x3` trilinear RGB bins + 1 transparent bin).
const COLOR_HIST_BINS: usize = 28;
/// Fixed-point scale for encoded histogram bins.
const COLOR_HIST_SCALE: f64 = 10_000.0;
/// Flat-region tolerance for luminance hash comparisons.
const LUMA_EPSILON: f64 = 1e-6;
/// Fingerprint schema version.
const FINGERPRINT_VERSION: u64 = 1;

struct DecodedImage {
    format: ImageFormat,
    image: DynamicImage,
}

#[derive(Clone, Copy)]
struct PaletteEntry {
    r: f64,
    g: f64,
    b: f64,
    share: f64,
}

struct ParsedFeatures {
    width: Option<u32>,
    height: Option<u32>,
    opaque_ratio: Option<f64>,
    palette: Option<Vec<PaletteEntry>>,
    ahash: Option<u64>,
    dhash: Option<u64>,
    alpha_mask: Option<u64>,
    grid: Option<[[f64; 4]; SPATIAL_GRID_SIDE * SPATIAL_GRID_SIDE]>,
    color_hist: Option<[f64; COLOR_HIST_BINS]>,
}

/// Analyzes an in-memory PNG, JPEG, or WebP image and returns compact metadata,
/// dominant color palette, and a visual fingerprint suitable for [`similarity`].
pub(crate) fn analyze(bytes: &[u8]) -> Result<Value> {
    let decoded = decode_image(bytes)?;
    let (width, height) = decoded.image.dimensions();
    let rgba = decoded.image.to_rgba8();

    let (palette, has_transparency, opaque_ratio, color_hist) = extract_color_stats(&rgba);
    let work_grid = downsample_premultiplied_grid(&rgba, WORK_GRID_SIDE, WORK_GRID_SIDE);
    let spatial_grid = reduce_work_grid(&work_grid, SPATIAL_GRID_SIDE, SPATIAL_GRID_SIDE);
    let grid_8x8 = reduce_work_grid(&work_grid, 8, 8);
    let grid_9x4 = reduce_work_grid(&work_grid, 9, 4);
    let grid_4x9 = reduce_work_grid(&work_grid, 4, 9);

    let ahash = compute_ahash(&grid_8x8);
    let dhash = compute_dhash(&grid_9x4, &grid_4x9);
    let alpha_mask = compute_alpha_mask(&grid_8x8);

    let palette_json: Vec<Value> = palette
        .iter()
        .map(|entry| {
            json!({
                "hex": format!(
                    "#{:02x}{:02x}{:02x}",
                    round_u8(entry.r),
                    round_u8(entry.g),
                    round_u8(entry.b),
                ),
                "share": round_4(entry.share),
            })
        })
        .collect();

    Ok(json!({
        "width": width,
        "height": height,
        "format": format_name(decoded.format),
        "has_transparency": has_transparency,
        "palette": palette_json,
        "fingerprint": {
            "version": FINGERPRINT_VERSION,
            "opaque_ratio": round_4(opaque_ratio),
            "ahash": format!("{ahash:016x}"),
            "dhash": format!("{dhash:016x}"),
            "alpha_mask": format!("{alpha_mask:016x}"),
            "grid": encode_spatial_grid(&spatial_grid),
            "color_hist": encode_color_hist(&color_hist),
        }
    }))
}

/// Computes visual similarity between two [`analyze`] outputs in `[0.0, 1.0]`.
///
/// Higher values indicate closer color, transparency, and structural agreement.
/// Empty, missing, or malformed inputs never panic and yield `0.0`.
pub(crate) fn similarity(a: &Value, b: &Value) -> f64 {
    let Some(fa) = parse_features(a) else {
        return 0.0;
    };
    let Some(fb) = parse_features(b) else {
        return 0.0;
    };

    let color_sim = compute_color_similarity(&fa, &fb);
    let grid_sim = match (&fa.grid, &fb.grid) {
        (Some(ga), Some(gb)) => Some(compare_spatial_grids(ga, gb)),
        _ => None,
    };
    let struct_sim = compute_structure_similarity(&fa, &fb);

    let mut weighted_sum = 0.0;
    let mut weight_total = 0.0;

    if let Some(score) = color_sim {
        weighted_sum += 0.45 * score;
        weight_total += 0.45;
    }
    if let Some(score) = grid_sim {
        weighted_sum += 0.35 * score;
        weight_total += 0.35;
    }
    if let Some(score) = struct_sim {
        weighted_sum += 0.20 * score;
        weight_total += 0.20;
    }

    if weight_total <= 0.0 {
        return 0.0;
    }

    let mut score = weighted_sum / weight_total;
    if let Some(aspect_sim) = compare_aspect(&fa, &fb) {
        score *= 0.90 + 0.10 * aspect_sim;
    }

    if score.is_finite() {
        score.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Decodes a PNG, JPEG, or WebP image and encodes an aspect-preserving PNG
/// thumbnail with width and height each at most `256` pixels.
pub(crate) fn preview(bytes: &[u8]) -> Result<Vec<u8>> {
    let decoded = decode_image(bytes)?;
    let (width, height) = decoded.image.dimensions();
    let (tw, th) = preview_dimensions(width, height);

    let resized = if tw == width && th == height {
        decoded.image
    } else {
        decoded.image.resize_exact(tw, th, FilterType::Triangle)
    };

    let rgba = resized.to_rgba8();
    let has_alpha = rgba.pixels().any(|p| p.0[3] < 255);

    let mut out = Vec::new();
    let encoder = PngEncoder::new(&mut out);
    if has_alpha {
        encoder
            .write_image(rgba.as_raw(), tw, th, ExtendedColorType::Rgba8)
            .context("Failed to encode RGBA PNG preview")?;
    } else {
        let mut rgb = Vec::with_capacity((tw as usize) * (th as usize) * 3);
        for px in rgba.pixels() {
            rgb.extend_from_slice(&px.0[..3]);
        }
        encoder
            .write_image(&rgb, tw, th, ExtendedColorType::Rgb8)
            .context("Failed to encode RGB PNG preview")?;
    }
    Ok(out)
}

fn decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

fn format_name(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::WebP => "webp",
        _ => "unknown",
    }
}

fn validate_dimensions(width: u32, height: u32) -> Result<()> {
    ensure!(
        width > 0 && height > 0,
        "Image dimensions must be positive (got {width}x{height})"
    );
    ensure!(
        width <= MAX_DIMENSION && height <= MAX_DIMENSION,
        "Image dimensions {width}x{height} exceed limit {MAX_DIMENSION}x{MAX_DIMENSION}"
    );
    let pixels = u64::from(width) * u64::from(height);
    ensure!(
        pixels <= MAX_PIXELS,
        "Image pixel count {pixels} ({width}x{height}) exceeds limit {MAX_PIXELS}"
    );
    Ok(())
}

fn detect_supported_format(bytes: &[u8]) -> Result<ImageFormat> {
    let format =
        image::guess_format(bytes).context("Unrecognized or malformed image header bytes")?;
    match format {
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP => Ok(format),
        other => bail!("Unsupported image format {other:?}; only PNG, JPEG, and WebP are allowed"),
    }
}

fn decode_image(bytes: &[u8]) -> Result<DecodedImage> {
    ensure!(!bytes.is_empty(), "Image input is empty");
    ensure!(
        bytes.len() <= MAX_INPUT_BYTES,
        "Image input size {} bytes exceeds limit {MAX_INPUT_BYTES} bytes",
        bytes.len()
    );

    let format = detect_supported_format(bytes)?;

    let mut header_reader = ImageReader::with_format(Cursor::new(bytes), format);
    header_reader.limits(decode_limits());
    let (header_w, header_h) = header_reader
        .into_dimensions()
        .with_context(|| format!("Failed to read {} image dimensions", format_name(format)))?;
    validate_dimensions(header_w, header_h)?;

    let mut decode_reader = ImageReader::with_format(Cursor::new(bytes), format);
    decode_reader.limits(decode_limits());
    let image = decode_reader
        .decode()
        .with_context(|| format!("Failed to decode {} image", format_name(format)))?;

    let (actual_w, actual_h) = image.dimensions();
    validate_dimensions(actual_w, actual_h)?;
    ensure!(
        actual_w == header_w && actual_h == header_h,
        "Decoded {} dimensions {actual_w}x{actual_h} do not match header {header_w}x{header_h}",
        format_name(format)
    );

    Ok(DecodedImage { format, image })
}

fn preview_dimensions(width: u32, height: u32) -> (u32, u32) {
    if width <= PREVIEW_MAX_SIDE && height <= PREVIEW_MAX_SIDE {
        return (width, height);
    }
    let max_side = f64::from(PREVIEW_MAX_SIDE);
    if width >= height {
        let scaled = ((f64::from(height) * max_side) / f64::from(width)).round() as u32;
        (PREVIEW_MAX_SIDE, scaled.clamp(1, PREVIEW_MAX_SIDE))
    } else {
        let scaled = ((f64::from(width) * max_side) / f64::from(height)).round() as u32;
        (scaled.clamp(1, PREVIEW_MAX_SIDE), PREVIEW_MAX_SIDE)
    }
}

fn extract_color_stats(rgba: &RgbaImage) -> (Vec<PaletteEntry>, bool, f64, [f64; COLOR_HIST_BINS]) {
    let total_pixels = (rgba.width() as usize * rgba.height() as usize).max(1) as f64;
    let mut has_transparency = false;
    let mut total_alpha_weight = 0.0_f64;
    let mut hist = [0.0_f64; COLOR_HIST_BINS];
    // 16x16x16 quantized RGB bins storing (weight, r*w, g*w, b*w).
    let mut bins = vec![[0.0_f64; 4]; 16 * 16 * 16];

    for px in rgba.pixels() {
        let [r, g, b, a] = px.0;
        if a < 255 {
            has_transparency = true;
        }
        let af = f64::from(a) / 255.0;
        total_alpha_weight += af;
        hist[COLOR_HIST_BINS - 1] += 1.0 - af;

        if a > 0 {
            let idx = (usize::from(r >> 4) << 8) | (usize::from(g >> 4) << 4) | usize::from(b >> 4);
            let slot = &mut bins[idx];
            slot[0] += af;
            slot[1] += af * f64::from(r);
            slot[2] += af * f64::from(g);
            slot[3] += af * f64::from(b);

            add_trilinear_rgb(&mut hist, r, g, b, af);
        }
    }

    for slot in &mut hist {
        *slot /= total_pixels;
    }

    let opaque_ratio = (total_alpha_weight / total_pixels).clamp(0.0, 1.0);
    if total_alpha_weight <= 0.0 {
        return (Vec::new(), has_transparency, 0.0, hist);
    }

    let mut clusters: Vec<(f64, f64, f64, f64)> = bins
        .into_iter()
        .filter(|slot| slot[0] > 0.0)
        .map(|slot| {
            (
                slot[0],
                slot[1] / slot[0],
                slot[2] / slot[0],
                slot[3] / slot[0],
            )
        })
        .collect();

    clusters.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| round_u8(a.1).cmp(&round_u8(b.1)))
            .then_with(|| round_u8(a.2).cmp(&round_u8(b.2)))
            .then_with(|| round_u8(a.3).cmp(&round_u8(b.3)))
    });

    let mut reps: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(MAX_PALETTE_COLORS);
    for (w, r, g, b) in clusters {
        let mut best_match: Option<(usize, f64)> = None;
        for (idx, &(_, rr, rg, rb)) in reps.iter().enumerate() {
            let dist = rgb_euclidean(r, g, b, rr, rg, rb);
            if dist <= PALETTE_MERGE_DISTANCE
                && best_match.is_none_or(|(_, best_dist)| dist < best_dist)
            {
                best_match = Some((idx, dist));
            }
        }

        if let Some((idx, _)) = best_match {
            let (rw, rr, rg, rb) = reps[idx];
            let nw = rw + w;
            reps[idx] = (
                nw,
                (rr * rw + r * w) / nw,
                (rg * rw + g * w) / nw,
                (rb * rw + b * w) / nw,
            );
        } else if reps.len() < MAX_PALETTE_COLORS {
            reps.push((w, r, g, b));
        }
    }

    reps.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| round_u8(a.1).cmp(&round_u8(b.1)))
            .then_with(|| round_u8(a.2).cmp(&round_u8(b.2)))
            .then_with(|| round_u8(a.3).cmp(&round_u8(b.3)))
    });

    let palette = reps
        .into_iter()
        .map(|(w, r, g, b)| PaletteEntry {
            r,
            g,
            b,
            share: (w / total_alpha_weight).clamp(0.0, 1.0),
        })
        .collect();

    (palette, has_transparency, opaque_ratio, hist)
}

fn add_trilinear_rgb(hist: &mut [f64; COLOR_HIST_BINS], r: u8, g: u8, b: u8, weight: f64) {
    let (ri, rf) = channel_split_3(r);
    let (gi, gf) = channel_split_3(g);
    let (bi, bf) = channel_split_3(b);

    let rw = [1.0 - rf, rf];
    let gw = [1.0 - gf, gf];
    let bw = [1.0 - bf, bf];

    for (dr, &wr) in rw.iter().enumerate() {
        for (dg, &wg) in gw.iter().enumerate() {
            for (db, &wb) in bw.iter().enumerate() {
                let bin = (ri + dr) * 9 + (gi + dg) * 3 + (bi + db);
                hist[bin] += weight * wr * wg * wb;
            }
        }
    }
}

fn channel_split_3(value: u8) -> (usize, f64) {
    let scaled = (f64::from(value) / 255.0) * 2.0;
    if scaled >= 2.0 {
        (1, 1.0)
    } else if scaled >= 1.0 {
        (1, scaled - 1.0)
    } else {
        (0, scaled)
    }
}

/// Exact area-box downsampling into a `cols x rows` premultiplied RGBA grid.
fn downsample_premultiplied_grid(rgba: &RgbaImage, cols: usize, rows: usize) -> Vec<[f64; 4]> {
    let w = rgba.width() as usize;
    let h = rgba.height() as usize;
    let wf = w as f64;
    let hf = h as f64;
    let colsf = cols as f64;
    let rowsf = rows as f64;

    let mut x_spans: Vec<(usize, usize, Vec<f64>)> = Vec::with_capacity(cols);
    for cx in 0..cols {
        let left = (cx as f64) * wf / colsf;
        let right = ((cx + 1) as f64) * wf / colsf;
        let start = (left.floor() as usize).min(w - 1);
        let end = (right.ceil() as usize).clamp(start + 1, w);
        let mut weights = Vec::with_capacity(end - start);
        for x in start..end {
            let overlap = (right.min((x + 1) as f64) - left.max(x as f64)).max(0.0);
            weights.push(overlap);
        }
        x_spans.push((start, end, weights));
    }

    let raw = rgba.as_raw();
    let stride = w * 4;
    let mut out = vec![[0.0_f64; 4]; cols * rows];

    for cy in 0..rows {
        let top = (cy as f64) * hf / rowsf;
        let bottom = ((cy + 1) as f64) * hf / rowsf;
        let y_start = (top.floor() as usize).min(h - 1);
        let y_end = (bottom.ceil() as usize).clamp(y_start + 1, h);

        for (cx, (x_start, x_end, x_weights)) in x_spans.iter().enumerate() {
            let mut sum_r = 0.0_f64;
            let mut sum_g = 0.0_f64;
            let mut sum_b = 0.0_f64;
            let mut sum_a = 0.0_f64;
            let mut sum_w = 0.0_f64;

            for y in y_start..y_end {
                let wy = (bottom.min((y + 1) as f64) - top.max(y as f64)).max(0.0);
                if wy <= 0.0 {
                    continue;
                }
                let row_off = y * stride;
                for (i, x) in (*x_start..*x_end).enumerate() {
                    let area = wy * x_weights[i];
                    if area <= 0.0 {
                        continue;
                    }
                    let off = row_off + x * 4;
                    let r = f64::from(raw[off]);
                    let g = f64::from(raw[off + 1]);
                    let b = f64::from(raw[off + 2]);
                    let a = f64::from(raw[off + 3]);
                    let af = a / 255.0;

                    sum_r += area * r * af;
                    sum_g += area * g * af;
                    sum_b += area * b * af;
                    sum_a += area * a;
                    sum_w += area;
                }
            }

            if sum_w > 0.0 {
                out[cy * cols + cx] = [sum_r / sum_w, sum_g / sum_w, sum_b / sum_w, sum_a / sum_w];
            }
        }
    }

    out
}

/// Exact integer-factor block average from the `WORK_GRID_SIDE x WORK_GRID_SIDE` grid.
fn reduce_work_grid(work: &[[f64; 4]], cols: usize, rows: usize) -> Vec<[f64; 4]> {
    let bx = WORK_GRID_SIDE / cols;
    let by = WORK_GRID_SIDE / rows;
    let inv = 1.0 / ((bx * by) as f64);
    let mut out = vec![[0.0_f64; 4]; cols * rows];

    for cy in 0..rows {
        for cx in 0..cols {
            let mut acc = [0.0_f64; 4];
            for dy in 0..by {
                let row_base = (cy * by + dy) * WORK_GRID_SIDE + cx * bx;
                for dx in 0..bx {
                    let cell = work[row_base + dx];
                    acc[0] += cell[0];
                    acc[1] += cell[1];
                    acc[2] += cell[2];
                    acc[3] += cell[3];
                }
            }
            out[cy * cols + cx] = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
        }
    }

    out
}

fn cell_composited_luma(cell: [f64; 4]) -> f64 {
    let bg = 128.0 * (1.0 - (cell[3] / 255.0).clamp(0.0, 1.0));
    let r = cell[0] + bg;
    let g = cell[1] + bg;
    let b = cell[2] + bg;
    0.299 * r + 0.587 * g + 0.114 * b
}

fn compute_ahash(grid_8x8: &[[f64; 4]]) -> u64 {
    let mut lumas = [0.0_f64; 64];
    let mut sum = 0.0_f64;
    for (i, &cell) in grid_8x8.iter().take(64).enumerate() {
        let luma = cell_composited_luma(cell);
        lumas[i] = luma;
        sum += luma;
    }
    let mean = sum / 64.0;
    let mut bits = 0_u64;
    for (i, &luma) in lumas.iter().enumerate() {
        if luma > mean + LUMA_EPSILON {
            bits |= 1_u64 << i;
        }
    }
    bits
}

fn compute_dhash(grid_9x4: &[[f64; 4]], grid_4x9: &[[f64; 4]]) -> u64 {
    let mut bits = 0_u64;
    let mut bit = 0_u32;

    // 8x4 horizontal gradients (bits 0..32)
    for y in 0..4 {
        for x in 0..8 {
            let left = cell_composited_luma(grid_9x4[y * 9 + x]);
            let right = cell_composited_luma(grid_9x4[y * 9 + x + 1]);
            if left > right + LUMA_EPSILON {
                bits |= 1_u64 << bit;
            }
            bit += 1;
        }
    }

    // 4x8 vertical gradients (bits 32..64)
    for y in 0..8 {
        for x in 0..4 {
            let top = cell_composited_luma(grid_4x9[y * 4 + x]);
            let bottom = cell_composited_luma(grid_4x9[(y + 1) * 4 + x]);
            if top > bottom + LUMA_EPSILON {
                bits |= 1_u64 << bit;
            }
            bit += 1;
        }
    }

    bits
}

fn compute_alpha_mask(grid_8x8: &[[f64; 4]]) -> u64 {
    let mut bits = 0_u64;
    for (i, &cell) in grid_8x8.iter().take(64).enumerate() {
        if cell[3] >= 127.5 {
            bits |= 1_u64 << i;
        }
    }
    bits
}

fn encode_spatial_grid(grid: &[[f64; 4]]) -> String {
    let mut bytes = Vec::with_capacity(SPATIAL_GRID_SIDE * SPATIAL_GRID_SIDE * 4);
    for &cell in grid.iter().take(SPATIAL_GRID_SIDE * SPATIAL_GRID_SIDE) {
        bytes.push(round_u8(cell[0]));
        bytes.push(round_u8(cell[1]));
        bytes.push(round_u8(cell[2]));
        bytes.push(round_u8(cell[3]));
    }
    encode_hex(&bytes)
}

fn encode_color_hist(hist: &[f64; COLOR_HIST_BINS]) -> String {
    let mut bytes = Vec::with_capacity(COLOR_HIST_BINS * 2);
    for &v in hist {
        let q = (v * COLOR_HIST_SCALE).round().clamp(0.0, COLOR_HIST_SCALE) as u16;
        bytes.extend_from_slice(&q.to_be_bytes());
    }
    encode_hex(&bytes)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn decode_hex_fixed(s: &str, expected_bytes: usize) -> Option<Vec<u8>> {
    if s.len() != expected_bytes * 2 || !s.is_ascii() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(expected_bytes);
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_u64_hex(value: Option<&Value>) -> Option<u64> {
    let s = value?.as_str()?;
    if s.len() != 16 || !s.is_ascii() {
        return None;
    }
    u64::from_str_radix(s, 16).ok()
}

fn parse_hex_color(s: &str) -> Option<(f64, f64, f64)> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    let bytes = decode_hex_fixed(hex, 3)?;
    Some((
        f64::from(bytes[0]),
        f64::from(bytes[1]),
        f64::from(bytes[2]),
    ))
}

fn parse_palette(value: Option<&Value>) -> Option<Vec<PaletteEntry>> {
    let arr = value?.as_array()?;
    if arr.is_empty() {
        return Some(Vec::new());
    }
    let mut entries = Vec::with_capacity(arr.len().min(MAX_PALETTE_COLORS * 2));
    for item in arr.iter().take(MAX_PALETTE_COLORS * 2) {
        if let Some(hex) = item.as_str() {
            let (r, g, b) = parse_hex_color(hex)?;
            entries.push(PaletteEntry {
                r,
                g,
                b,
                share: 1.0,
            });
        } else {
            let obj = item.as_object()?;
            let hex = obj.get("hex")?.as_str()?;
            let (r, g, b) = parse_hex_color(hex)?;
            let share = obj
                .get("share")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(1.0);
            entries.push(PaletteEntry { r, g, b, share });
        }
    }

    let total: f64 = entries.iter().map(|e| e.share).sum();
    if total > 0.0 {
        for entry in &mut entries {
            entry.share /= total;
        }
    } else {
        let eq = 1.0 / (entries.len() as f64);
        for entry in &mut entries {
            entry.share = eq;
        }
    }
    Some(entries)
}

fn parse_spatial_grid(
    value: Option<&Value>,
) -> Option<[[f64; 4]; SPATIAL_GRID_SIDE * SPATIAL_GRID_SIDE]> {
    let s = value?.as_str()?;
    let bytes = decode_hex_fixed(s, SPATIAL_GRID_SIDE * SPATIAL_GRID_SIDE * 4)?;
    let mut grid = [[0.0_f64; 4]; SPATIAL_GRID_SIDE * SPATIAL_GRID_SIDE];
    for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        grid[i] = [
            f64::from(chunk[0]) / 255.0,
            f64::from(chunk[1]) / 255.0,
            f64::from(chunk[2]) / 255.0,
            f64::from(chunk[3]) / 255.0,
        ];
    }
    Some(grid)
}

fn parse_color_hist(value: Option<&Value>) -> Option<[f64; COLOR_HIST_BINS]> {
    let s = value?.as_str()?;
    let bytes = decode_hex_fixed(s, COLOR_HIST_BINS * 2)?;
    let mut hist = [0.0_f64; COLOR_HIST_BINS];
    let mut sum = 0.0_f64;
    for (i, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let q = u16::from_be_bytes([chunk[0], chunk[1]]);
        let v = f64::from(q);
        hist[i] = v;
        sum += v;
    }
    if sum <= 0.0 || !sum.is_finite() {
        return None;
    }
    for slot in &mut hist {
        *slot /= sum;
    }
    Some(hist)
}

fn parse_positive_u32(value: Option<&Value>) -> Option<u32> {
    let v = value?.as_u64()?;
    let v = u32::try_from(v).ok()?;
    (v > 0).then_some(v)
}

fn parse_features(value: &Value) -> Option<ParsedFeatures> {
    let obj = value.as_object()?;
    let fp = obj.get("fingerprint").and_then(Value::as_object);

    let width = parse_positive_u32(obj.get("width"));
    let height = parse_positive_u32(obj.get("height"));
    let palette = parse_palette(obj.get("palette"));
    let opaque_ratio = fp
        .and_then(|f| f.get("opaque_ratio"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && (0.0..=1.0).contains(v));
    let ahash = parse_u64_hex(fp.and_then(|f| f.get("ahash")));
    let dhash = parse_u64_hex(fp.and_then(|f| f.get("dhash")));
    let alpha_mask = parse_u64_hex(fp.and_then(|f| f.get("alpha_mask")));
    let grid = parse_spatial_grid(fp.and_then(|f| f.get("grid")));
    let color_hist = parse_color_hist(fp.and_then(|f| f.get("color_hist")));

    let has_visual_signal = color_hist.is_some()
        || grid.is_some()
        || ahash.is_some()
        || dhash.is_some()
        || palette.as_ref().is_some_and(|p| !p.is_empty());
    if !has_visual_signal {
        return None;
    }

    Some(ParsedFeatures {
        width,
        height,
        opaque_ratio,
        palette,
        ahash,
        dhash,
        alpha_mask,
        grid,
        color_hist,
    })
}

fn compute_color_similarity(a: &ParsedFeatures, b: &ParsedFeatures) -> Option<f64> {
    let hist_sim = match (&a.color_hist, &b.color_hist) {
        (Some(ha), Some(hb)) => Some(compare_color_hist(ha, hb)),
        _ => None,
    };
    let palette_sim = match (&a.palette, &b.palette) {
        (Some(pa), Some(pb)) => compare_palettes(pa, a.opaque_ratio, pb, b.opaque_ratio),
        _ => None,
    };

    match (hist_sim, palette_sim) {
        (Some(h), Some(p)) => Some(0.65 * h + 0.35 * p),
        (Some(h), None) => Some(h),
        (None, Some(p)) => Some(p),
        (None, None) => None,
    }
}

fn compare_color_hist(a: &[f64; COLOR_HIST_BINS], b: &[f64; COLOR_HIST_BINS]) -> f64 {
    let intersection: f64 = a.iter().zip(b.iter()).map(|(&x, &y)| x.min(y)).sum();
    intersection.clamp(0.0, 1.0)
}

fn compare_palettes(
    pa: &[PaletteEntry],
    opaque_a: Option<f64>,
    pb: &[PaletteEntry],
    opaque_b: Option<f64>,
) -> Option<f64> {
    let oa = opaque_a.unwrap_or(if pa.is_empty() { 0.0 } else { 1.0 });
    let ob = opaque_b.unwrap_or(if pb.is_empty() { 0.0 } else { 1.0 });

    if pa.is_empty() && pb.is_empty() {
        return (opaque_a.is_some() && opaque_b.is_some()).then_some(1.0 - (oa - ob).abs());
    }

    let vis_overlap = oa.min(ob);
    let trans_overlap = (1.0 - oa).min(1.0 - ob);

    let rgb_match = if pa.is_empty() || pb.is_empty() {
        0.0
    } else {
        let ab = directed_palette_match(pa, pb);
        let ba = directed_palette_match(pb, pa);
        0.5 * (ab + ba)
    };

    Some((vis_overlap * rgb_match + trans_overlap).clamp(0.0, 1.0))
}

fn directed_palette_match(src: &[PaletteEntry], dst: &[PaletteEntry]) -> f64 {
    src.iter()
        .map(|s| {
            let best = dst
                .iter()
                .map(|d| 1.0 - perceptual_rgb_distance(s.r, s.g, s.b, d.r, d.g, d.b))
                .fold(0.0_f64, f64::max);
            s.share * best
        })
        .sum()
}

fn compare_spatial_grids(
    a: &[[f64; 4]; SPATIAL_GRID_SIDE * SPATIAL_GRID_SIDE],
    b: &[[f64; 4]; SPATIAL_GRID_SIDE * SPATIAL_GRID_SIDE],
) -> f64 {
    let mut sim_sum = 0.0_f64;
    for (ca, cb) in a.iter().zip(b.iter()) {
        let dr = ca[0] - cb[0];
        let dg = ca[1] - cb[1];
        let db = ca[2] - cb[2];
        let d_rgb = ((2.0 * dr * dr + 4.0 * dg * dg + 3.0 * db * db) / 9.0).sqrt();
        let d_a = (ca[3] - cb[3]).abs();
        let d_cell = d_rgb.max(d_a).clamp(0.0, 1.0);
        sim_sum += 1.0 - d_cell;
    }
    (sim_sum / (a.len() as f64)).clamp(0.0, 1.0)
}

fn compute_structure_similarity(a: &ParsedFeatures, b: &ParsedFeatures) -> Option<f64> {
    let ahash_sim = match (a.ahash, b.ahash) {
        (Some(ha), Some(hb)) => Some(hash_similarity_64(ha, hb)),
        _ => None,
    };
    let dhash_sim = match (a.dhash, b.dhash) {
        (Some(ha), Some(hb)) => Some(hash_similarity_64(ha, hb)),
        _ => None,
    };

    let luma_struct = match (ahash_sim, dhash_sim) {
        (Some(ah), Some(dh)) => Some(0.5 * ah + 0.5 * dh),
        (Some(ah), None) => Some(ah),
        (None, Some(dh)) => Some(dh),
        (None, None) => None,
    };

    let alpha_mask_sim = match (a.alpha_mask, b.alpha_mask) {
        (Some(ma), Some(mb)) => Some(hash_similarity_64(ma, mb)),
        _ => None,
    };

    match (luma_struct, alpha_mask_sim) {
        (Some(ls), Some(am)) => {
            let trans_presence = (1.0 - a.opaque_ratio.unwrap_or(1.0))
                .max(1.0 - b.opaque_ratio.unwrap_or(1.0))
                .clamp(0.0, 1.0);
            let alpha_weight = 0.40 * trans_presence;
            Some(((1.0 - alpha_weight) * ls + alpha_weight * am).clamp(0.0, 1.0))
        }
        (Some(ls), None) => Some(ls),
        (None, Some(am)) => Some(am),
        (None, None) => None,
    }
}

fn compare_aspect(a: &ParsedFeatures, b: &ParsedFeatures) -> Option<f64> {
    let (wa, ha) = (a.width?, a.height?);
    let (wb, hb) = (b.width?, b.height?);
    let ra = f64::from(wa) / f64::from(ha);
    let rb = f64::from(wb) / f64::from(hb);
    let hi = ra.max(rb);
    if hi <= 0.0 {
        return None;
    }
    Some((ra.min(rb) / hi).clamp(0.0, 1.0))
}

fn hash_similarity_64(a: u64, b: u64) -> f64 {
    1.0 - (f64::from((a ^ b).count_ones()) / 64.0)
}

fn perceptual_rgb_distance(r1: f64, g1: f64, b1: f64, r2: f64, g2: f64, b2: f64) -> f64 {
    let dr = (r1 - r2) / 255.0;
    let dg = (g1 - g2) / 255.0;
    let db = (b1 - b2) / 255.0;
    ((2.0 * dr * dr + 4.0 * dg * dg + 3.0 * db * db) / 9.0)
        .sqrt()
        .clamp(0.0, 1.0)
}

fn rgb_euclidean(r1: f64, g1: f64, b1: f64, r2: f64, g2: f64, b2: f64) -> f64 {
    let dr = r1 - r2;
    let dg = g1 - g2;
    let db = b1 - b2;
    (dr * dr + dg * dg + db * db).sqrt()
}

fn round_u8(v: f64) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

fn round_4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb, Rgba};

    fn encode_png(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img.clone())
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .expect("encode PNG");
        out
    }

    fn encode_jpeg(img: &RgbaImage) -> Vec<u8> {
        let rgb = ImageBuffer::from_fn(img.width(), img.height(), |x, y| {
            let p = img.get_pixel(x, y).0;
            Rgb([p[0], p[1], p[2]])
        });
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(rgb)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
            .expect("encode JPEG");
        out
    }

    fn encode_webp(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(img.clone())
            .write_to(&mut Cursor::new(&mut out), ImageFormat::WebP)
            .expect("encode WebP");
        out
    }

    fn solid_rgba(w: u32, h: u32, color: [u8; 4]) -> RgbaImage {
        ImageBuffer::from_pixel(w, h, Rgba(color))
    }

    fn split_lr(w: u32, h: u32, left: [u8; 4], right: [u8; 4]) -> RgbaImage {
        ImageBuffer::from_fn(
            w,
            h,
            |x, _| if x < w / 2 { Rgba(left) } else { Rgba(right) },
        )
    }

    fn split_tb(w: u32, h: u32, top: [u8; 4], bottom: [u8; 4]) -> RgbaImage {
        ImageBuffer::from_fn(
            w,
            h,
            |_, y| if y < h / 2 { Rgba(top) } else { Rgba(bottom) },
        )
    }

    fn checkerboard(w: u32, h: u32, cells: u32, a: [u8; 4], b: [u8; 4]) -> RgbaImage {
        let step_x = (w / cells).max(1);
        let step_y = (h / cells).max(1);
        ImageBuffer::from_fn(w, h, |x, y| {
            if ((x / step_x) + (y / step_y)).is_multiple_of(2) {
                Rgba(a)
            } else {
                Rgba(b)
            }
        })
    }

    fn png_with_forged_ihdr_dimensions(width: u32, height: u32) -> Vec<u8> {
        // Minimal PNG signature + IHDR chunk with valid CRC claiming `width x height`.
        let mut data = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = Vec::with_capacity(17);
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.push(8); // bit depth
        ihdr.push(6); // RGBA
        ihdr.push(0); // compression
        ihdr.push(0); // filter
        ihdr.push(0); // interlace
        let crc = crc32(&ihdr);
        data.extend_from_slice(&(13_u32).to_be_bytes());
        data.extend_from_slice(&ihdr);
        data.extend_from_slice(&crc.to_be_bytes());
        data
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xedb8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }

    #[test]
    fn detects_png_jpeg_and_webp_formats_automatically() {
        let scene = split_lr(64, 48, [220, 40, 30, 255], [30, 90, 210, 255]);

        let png = analyze(&encode_png(&scene)).expect("analyze PNG");
        let jpeg = analyze(&encode_jpeg(&scene)).expect("analyze JPEG");
        let webp = analyze(&encode_webp(&scene)).expect("analyze WebP");

        assert_eq!(png["format"], "png");
        assert_eq!(jpeg["format"], "jpeg");
        assert_eq!(webp["format"], "webp");

        for report in [&png, &jpeg, &webp] {
            assert_eq!(report["width"], 64);
            assert_eq!(report["height"], 48);
            assert_eq!(report["has_transparency"], false);
            assert!(report["palette"].as_array().is_some_and(|p| p.len() == 2));
            assert!(report["fingerprint"].is_object());
        }

        // Lossless PNG and WebP must match identically; lossy JPEG must stay very close.
        assert!((similarity(&png, &webp) - 1.0).abs() < 1e-9);
        assert!(similarity(&png, &jpeg) > 0.92);
    }

    #[test]
    fn analysis_is_deterministic_across_repeated_calls() {
        let img = checkerboard(64, 64, 8, [240, 180, 20, 255], [20, 40, 120, 180]);
        let bytes = encode_png(&img);

        let first = analyze(&bytes).expect("first analyze");
        let second = analyze(&bytes).expect("second analyze");

        assert_eq!(first, second);
        assert!((similarity(&first, &second) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn distinguishes_colors_with_identical_flat_structure() {
        let red = analyze(&encode_png(&solid_rgba(64, 64, [255, 0, 0, 255]))).unwrap();
        let near_red = analyze(&encode_png(&solid_rgba(64, 64, [245, 10, 5, 255]))).unwrap();
        let orange = analyze(&encode_png(&solid_rgba(64, 64, [255, 128, 0, 255]))).unwrap();
        let blue = analyze(&encode_png(&solid_rgba(64, 64, [0, 0, 255, 255]))).unwrap();

        assert_eq!(red["palette"][0]["hex"], "#ff0000");
        assert_eq!(blue["palette"][0]["hex"], "#0000ff");

        let s_same = similarity(&red, &red);
        let s_near = similarity(&red, &near_red);
        let s_orange = similarity(&red, &orange);
        let s_blue = similarity(&red, &blue);

        assert!((s_same - 1.0).abs() < 1e-12);
        assert!(s_near > 0.90, "expected near-red > 0.90, got {s_near}");
        assert!(
            s_near > s_orange && s_orange > s_blue,
            "expected monotonic color ordering: near={s_near}, orange={s_orange}, blue={s_blue}"
        );
        assert!(s_blue < 0.40, "expected red vs blue < 0.40, got {s_blue}");
    }

    #[test]
    fn distinguishes_structure_even_with_identical_palette() {
        let lr = analyze(&encode_png(&split_lr(
            64,
            64,
            [255, 0, 0, 255],
            [0, 0, 255, 255],
        )))
        .unwrap();
        let rl = analyze(&encode_png(&split_lr(
            64,
            64,
            [0, 0, 255, 255],
            [255, 0, 0, 255],
        )))
        .unwrap();
        let tb = analyze(&encode_png(&split_tb(
            64,
            64,
            [255, 0, 0, 255],
            [0, 0, 255, 255],
        )))
        .unwrap();
        let check = analyze(&encode_png(&checkerboard(
            64,
            64,
            8,
            [255, 0, 0, 255],
            [0, 0, 255, 255],
        )))
        .unwrap();

        // All four have the exact same 50% red / 50% blue palette.
        assert_eq!(lr["palette"], rl["palette"]);
        assert_eq!(lr["palette"], tb["palette"]);

        let s_lr_tb = similarity(&lr, &tb);
        let s_lr_rl = similarity(&lr, &rl);
        let s_lr_check = similarity(&lr, &check);

        assert!(
            s_lr_tb < 0.85,
            "rotated split must drop similarity: {s_lr_tb}"
        );
        assert!(
            s_lr_rl < 0.70,
            "mirrored split must drop similarity: {s_lr_rl}"
        );
        assert!(
            s_lr_tb > s_lr_rl,
            "90-degree split ({s_lr_tb}) should be closer than inverted split ({s_lr_rl})"
        );
        assert!(
            s_lr_check < 0.85,
            "checkerboard must differ structurally from split: {s_lr_check}"
        );

        // High-frequency black/white checkerboard vs solid mid-gray.
        let bw_check = analyze(&encode_png(&checkerboard(
            64,
            64,
            8,
            [255, 255, 255, 255],
            [0, 0, 0, 255],
        )))
        .unwrap();
        let mid_gray = analyze(&encode_png(&solid_rgba(64, 64, [128, 128, 128, 255]))).unwrap();
        let s_check_gray = similarity(&bw_check, &mid_gray);
        assert!(
            s_check_gray < 0.65,
            "checkerboard vs solid mid-gray must differ: {s_check_gray}"
        );
    }

    #[test]
    fn handles_transparency_in_palette_and_similarity() {
        let opaque_black = analyze(&encode_png(&solid_rgba(64, 64, [0, 0, 0, 255]))).unwrap();
        let clear_black = analyze(&encode_png(&solid_rgba(64, 64, [0, 0, 0, 0]))).unwrap();
        let clear_red = analyze(&encode_png(&solid_rgba(64, 64, [255, 0, 0, 0]))).unwrap();

        assert_eq!(opaque_black["has_transparency"], false);
        assert_eq!(clear_black["has_transparency"], true);
        assert_eq!(clear_black["palette"], json!([]));
        assert_eq!(clear_red["palette"], json!([]));

        // Two fully transparent images are visually identical regardless of hidden RGB.
        assert!((similarity(&clear_black, &clear_red) - 1.0).abs() < 1e-12);
        // Fully transparent vs opaque black must be strongly different.
        let s_clear_vs_black = similarity(&opaque_black, &clear_black);
        assert!(
            s_clear_vs_black < 0.25,
            "opaque black vs fully transparent should be low, got {s_clear_vs_black}"
        );

        // Partial transparency vs opaque red vs fully transparent.
        let opaque_red = analyze(&encode_png(&solid_rgba(64, 64, [255, 0, 0, 255]))).unwrap();
        let half_red = analyze(&encode_png(&solid_rgba(64, 64, [255, 0, 0, 128]))).unwrap();
        assert_eq!(half_red["has_transparency"], true);
        assert_eq!(half_red["palette"][0]["hex"], "#ff0000");

        let s_opaque_half = similarity(&opaque_red, &half_red);
        let s_opaque_clear = similarity(&opaque_red, &clear_red);
        assert!(
            s_opaque_half > 0.45 && s_opaque_half < 0.75,
            "50% alpha red vs opaque red should be moderate: {s_opaque_half}"
        );
        assert!(
            s_opaque_half > s_opaque_clear,
            "50% alpha red ({s_opaque_half}) must beat clear ({s_opaque_clear})"
        );

        // Same visible red + same 50% opacity, opposite transparent silhouette positions.
        let left_red = analyze(&encode_png(&split_lr(
            64,
            64,
            [255, 0, 0, 255],
            [0, 0, 0, 0],
        )))
        .unwrap();
        let right_red = analyze(&encode_png(&split_lr(
            64,
            64,
            [0, 0, 0, 0],
            [255, 0, 0, 255],
        )))
        .unwrap();
        // Transparent pixels must not inject #000000 into the palette.
        assert_eq!(left_red["palette"].as_array().unwrap().len(), 1);
        assert_eq!(left_red["palette"][0]["hex"], "#ff0000");

        let s_silhouette = similarity(&left_red, &right_red);
        assert!(
            s_silhouette < 0.65,
            "flipped transparent silhouettes must differ clearly: {s_silhouette}"
        );

        // WebP with alpha preserves transparency end-to-end.
        let left_red_webp = analyze(&encode_webp(&split_lr(
            64,
            64,
            [255, 0, 0, 255],
            [0, 0, 0, 0],
        )))
        .unwrap();
        assert_eq!(left_red_webp["format"], "webp");
        assert_eq!(left_red_webp["has_transparency"], true);
        assert!((similarity(&left_red, &left_red_webp) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn similarity_is_symmetric_bounded_and_robust_to_empty_or_malformed_inputs() {
        let valid = analyze(&encode_png(&split_lr(
            64,
            64,
            [200, 50, 50, 255],
            [50, 200, 50, 255],
        )))
        .unwrap();
        let other = analyze(&encode_png(&solid_rgba(64, 64, [20, 40, 200, 255]))).unwrap();

        let ab = similarity(&valid, &other);
        let ba = similarity(&other, &valid);
        assert!((0.0..=1.0).contains(&ab));
        assert!((ab - ba).abs() < 1e-12);

        let broken_inputs = [
            Value::Null,
            json!({}),
            json!([]),
            json!("not-an-object"),
            json!(42),
            json!({"width": 64, "height": 64}),
            json!({"width": 0, "height": 0, "fingerprint": {}}),
            json!({
                "palette": "not-an-array",
                "fingerprint": {
                    "ahash": "zzzz",
                    "dhash": 123,
                    "alpha_mask": "",
                    "grid": "deadbeef",
                    "color_hist": "0000",
                    "opaque_ratio": -2.0
                }
            }),
            json!({
                "palette": [{"hex": "#gggggg", "share": -1.0}],
                "fingerprint": {
                    "color_hist": "0".repeat(COLOR_HIST_BINS * 4)
                }
            }),
        ];

        for broken in &broken_inputs {
            assert_eq!(similarity(broken, broken), 0.0);
            assert_eq!(similarity(&valid, broken), 0.0);
            assert_eq!(similarity(broken, &valid), 0.0);
        }
    }

    #[test]
    fn similarity_stays_high_across_resolution_scaling() {
        let hi = analyze(&encode_png(&split_lr(
            256,
            128,
            [210, 60, 40, 255],
            [40, 140, 220, 255],
        )))
        .unwrap();
        let lo = analyze(&encode_png(&split_lr(
            64,
            32,
            [210, 60, 40, 255],
            [40, 140, 220, 255],
        )))
        .unwrap();

        assert!(similarity(&hi, &lo) > 0.99);
    }

    #[test]
    fn preview_scales_down_preserving_aspect_and_does_not_upscale() {
        // Large landscape image -> 256x128 PNG.
        let wide = encode_png(&split_lr(512, 256, [255, 0, 0, 255], [0, 255, 0, 255]));
        let wide_thumb = preview(&wide).expect("wide preview");
        let wide_info = analyze(&wide_thumb).expect("analyze wide preview");
        assert_eq!(wide_info["format"], "png");
        assert_eq!(wide_info["width"], 256);
        assert_eq!(wide_info["height"], 128);

        // Large portrait JPEG -> 128x256 PNG.
        let tall = encode_jpeg(&split_tb(200, 400, [10, 20, 220, 255], [220, 200, 10, 255]));
        let tall_thumb = preview(&tall).expect("tall preview");
        let tall_info = analyze(&tall_thumb).expect("analyze tall preview");
        assert_eq!(tall_info["format"], "png");
        assert_eq!(tall_info["width"], 128);
        assert_eq!(tall_info["height"], 256);

        // Small transparent WebP -> keeps original 40x24 size and alpha as PNG.
        let small = encode_webp(&split_lr(40, 24, [255, 0, 0, 255], [0, 0, 0, 0]));
        let small_thumb = preview(&small).expect("small preview");
        let small_info = analyze(&small_thumb).expect("analyze small preview");
        assert_eq!(small_info["format"], "png");
        assert_eq!(small_info["width"], 40);
        assert_eq!(small_info["height"], 24);
        assert_eq!(small_info["has_transparency"], true);

        // Extreme aspect ratio -> never rounds down to 0px height.
        let strip = encode_png(&solid_rgba(1024, 2, [100, 150, 200, 255]));
        let strip_thumb = preview(&strip).expect("strip preview");
        let strip_info = analyze(&strip_thumb).expect("analyze strip preview");
        assert_eq!(strip_info["format"], "png");
        assert_eq!(strip_info["width"], 256);
        assert_eq!(strip_info["height"], 1);
    }

    #[test]
    fn enforces_hard_format_size_dimension_and_corruption_limits() {
        // Empty input.
        assert!(analyze(b"").is_err());
        assert!(preview(b"").is_err());

        // Oversized input (> 16 MiB).
        let huge = vec![0_u8; MAX_INPUT_BYTES + 1];
        assert!(analyze(&huge).is_err());
        assert!(preview(&huge).is_err());

        // Unsupported format (GIF89a header).
        let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
        assert!(analyze(gif).is_err());
        assert!(preview(gif).is_err());

        // Random / non-image bytes.
        assert!(analyze(b"not an image at all").is_err());

        // Truncated valid PNG.
        let valid_png = encode_png(&solid_rgba(32, 32, [10, 20, 30, 255]));
        let truncated = &valid_png[..valid_png.len() / 2];
        assert!(analyze(truncated).is_err());
        assert!(preview(truncated).is_err());

        // Forged header exceeding MAX_DIMENSION (8193 x 10).
        let too_wide = png_with_forged_ihdr_dimensions(MAX_DIMENSION + 1, 10);
        assert!(analyze(&too_wide).is_err());
        assert!(preview(&too_wide).is_err());

        // Forged header within MAX_DIMENSION on each axis, but exceeding MAX_PIXELS (5000x5000 = 25MP).
        let too_many_pixels = png_with_forged_ihdr_dimensions(5_000, 5_000);
        assert!(analyze(&too_many_pixels).is_err());
        assert!(preview(&too_many_pixels).is_err());

        // Forged zero-dimension header.
        let zero_dim = png_with_forged_ihdr_dimensions(0, 10);
        assert!(analyze(&zero_dim).is_err());
    }
}
