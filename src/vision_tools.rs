use std::io::Cursor;
use std::path::Path;

use image::imageops::{resize, FilterType};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};

use crate::types::{Bounds, IconMatch, Point, UiElement};

pub fn encode_png_bytes(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(buf.into_inner())
}

#[allow(dead_code)]
pub fn load_rgba_from_bytes(bytes: &[u8]) -> Result<RgbaImage, String> {
    let dyn_img = image::load_from_memory(bytes).map_err(|e| format!("Image decode failed: {e}"))?;
    Ok(dyn_img.to_rgba8())
}

pub fn load_rgba_from_path(path: &Path) -> Result<RgbaImage, String> {
    let dyn_img = image::open(path).map_err(|e| format!("Image open failed ({}): {e}", path.display()))?;
    Ok(dyn_img.to_rgba8())
}

pub fn autocontrast_rgb(img: &RgbaImage) -> RgbaImage {
    let mut min_v = 255u8;
    let mut max_v = 0u8;
    for p in img.pixels() {
        for c in 0..3 {
            if p[c] < min_v {
                min_v = p[c];
            }
            if p[c] > max_v {
                max_v = p[c];
            }
        }
    }
    if max_v <= min_v + 4 {
        return img.clone();
    }
    let scale = 255.0 / ((max_v - min_v) as f64);
    let mut out = img.clone();
    for p in out.pixels_mut() {
        for c in 0..3 {
            let v = (((p[c].saturating_sub(min_v)) as f64) * scale).round().clamp(0.0, 255.0) as u8;
            p[c] = v;
        }
    }
    out
}

pub fn compute_frame_diff(img_a: &RgbaImage, img_b: &RgbaImage) -> f64 {
    let a = DynamicImage::ImageRgba8(img_a.clone())
        .grayscale()
        .resize_exact(64, 64, FilterType::Triangle)
        .to_luma8();
    let b = DynamicImage::ImageRgba8(img_b.clone())
        .grayscale()
        .resize_exact(64, 64, FilterType::Triangle)
        .to_luma8();
    let pa = a.as_raw();
    let pb = b.as_raw();
    let total: u64 = pa
        .iter()
        .zip(pb.iter())
        .map(|(&x, &y)| x.abs_diff(y) as u64)
        .sum();
    let pct = (total as f64) / ((pa.len() as f64) * 255.0) * 100.0;
    (pct * 10000.0).round() / 10000.0
}

pub fn format_elements_table(elements: &[UiElement], limit: usize) -> String {
    if elements.is_empty() {
        return "(no accessible UI controls found)".to_string();
    }
    let mut lines = Vec::new();
    for el in elements.iter().take(limit) {
        let label = el.label.replace('\n', " ").trim().to_string();
        let val = el.value.replace('\n', " ").trim().to_string();
        let mut parts = vec![format!("[{}] {}", el.id, el.role)];
        if !label.is_empty() {
            parts.push(format!("\"{label}\""));
        }
        if !val.is_empty() && val != label {
            let short_val: String = val.chars().take(40).collect();
            parts.push(format!("val=\"{short_val}\""));
        }
        parts.push(format!(
            "@({},{}) [{}x{}]",
            el.center.x, el.center.y, el.bounds.width, el.bounds.height
        ));
        lines.push(parts.join(" "));
    }
    if elements.len() > limit {
        lines.push(format!("... (+{} more controls)", elements.len() - limit));
    }
    lines.join("\n")
}

/// Built-in crisp 5x7 pixel bitmap font for digits '0'..='9' (zero external font dependency).
const DIGIT_GLYPHS: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110], // 0
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110], // 1
    [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111], // 2
    [0b01110, 0b10001, 0b00001, 0b00110, 0b00001, 0b10001, 0b01110], // 3
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010], // 4
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110], // 5
    [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110], // 6
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000], // 7
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110], // 8
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100], // 9
];

fn fill_rect(img: &mut RgbaImage, x0: i32, y0: i32, x1: i32, y1: i32, color: Rgba<u8>) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let lx = x0.clamp(0, w);
    let rx = x1.clamp(0, w);
    let ty = y0.clamp(0, h);
    let by = y1.clamp(0, h);
    for y in ty..by {
        for x in lx..rx {
            img.put_pixel(x as u32, y as u32, color);
        }
    }
}

fn stroke_rect(img: &mut RgbaImage, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, color: Rgba<u8>) {
    fill_rect(img, x0, y0, x1, y0 + width, color);
    fill_rect(img, x0, y1 - width, x1, y1, color);
    fill_rect(img, x0, y0, x0 + width, y1, color);
    fill_rect(img, x1 - width, y0, x1, y1, color);
}

fn draw_digits(img: &mut RgbaImage, text: &str, x0: i32, y0: i32, color: Rgba<u8>) {
    let mut cx = x0;
    let w = img.width() as i32;
    let h = img.height() as i32;
    for ch in text.chars() {
        if let Some(d) = ch.to_digit(10) {
            let glyph = DIGIT_GLYPHS[d as usize];
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits & (1 << (4 - col))) != 0 {
                        let px = cx + col;
                        let py = y0 + (row as i32);
                        if px >= 0 && px < w && py >= 0 && py < h {
                            img.put_pixel(px as u32, py as u32, color);
                        }
                    }
                }
            }
            cx += 6;
        }
    }
}

pub fn draw_set_of_marks(
    img: &RgbaImage,
    elements: &[UiElement],
    logical_size: Option<(i32, i32)>,
) -> RgbaImage {
    let mut out = img.clone();
    let (sx, sy) = compute_upscale_factors((img.width(), img.height()), logical_size);
    let colors = [
        Rgba([255, 110, 48, 255]),
        Rgba([38, 178, 255, 255]),
        Rgba([42, 204, 134, 255]),
        Rgba([168, 128, 255, 255]),
    ];
    let white = Rgba([255, 255, 255, 255]);

    for el in elements {
        let x0 = ((el.bounds.x as f64) * sx).round() as i32;
        let y0 = ((el.bounds.y as f64) * sy).round() as i32;
        let x1 = (((el.bounds.x + el.bounds.width) as f64) * sx).round() as i32;
        let y1 = (((el.bounds.y + el.bounds.height) as f64) * sy).round() as i32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let col = colors[(el.id.saturating_sub(1)) % colors.len()];
        stroke_rect(&mut out, x0, y0, x1, y1, 2, col);
        let tag = el.id.to_string();
        let tw = (tag.len() as i32) * 6 + 5;
        let th = 11;
        let ty0 = if y0 >= th { y0 - th } else { y0 };
        fill_rect(&mut out, x0, ty0, x0 + tw, ty0 + th, col);
        draw_digits(&mut out, &tag, x0 + 3, ty0 + 2, white);
    }
    out
}

pub fn compute_upscale_factors(img_size: (u32, u32), logical_size: Option<(i32, i32)>) -> (f64, f64) {
    if let Some((bw, bh)) = logical_size {
        if bw > 0 && bh > 0 && img_size.0 > 0 && img_size.1 > 0 {
            let rx = (img_size.0 as f64) / (bw as f64);
            let ry = (img_size.1 as f64) / (bh as f64);
            if rx > 1.25 && (rx - ry).abs() < 0.08 {
                return (rx, ry);
            }
        }
    }
    (1.0, 1.0)
}

pub fn compute_downscale_factors(img_size: (u32, u32), logical_size: Option<(i32, i32)>) -> (f64, f64) {
    let (rx, ry) = compute_upscale_factors(img_size, logical_size);
    (1.0 / rx, 1.0 / ry)
}

fn zncc_patch(
    hay: &[u8],
    hay_w: usize,
    x0: usize,
    y0: usize,
    tpl_centered: &[f64],
    tpl_norm: f64,
    tw: usize,
    th: usize,
) -> f64 {
    if tpl_norm <= 1e-6 {
        return 0.0;
    }
    let n = tw * th;
    let mut sum = 0u64;
    for row in 0..th {
        let off = (y0 + row) * hay_w + x0;
        for col in 0..tw {
            sum += hay[off + col] as u64;
        }
    }
    let mean_h = (sum as f64) / (n as f64);
    let mut dot = 0.0f64;
    let mut var_h = 0.0f64;
    let mut idx = 0usize;
    for row in 0..th {
        let off = (y0 + row) * hay_w + x0;
        for col in 0..tw {
            let dh = (hay[off + col] as f64) - mean_h;
            dot += dh * tpl_centered[idx];
            var_h += dh * dh;
            idx += 1;
        }
    }
    let denom = var_h.sqrt() * tpl_norm;
    if denom > 1e-6 {
        dot / denom
    } else {
        0.0
    }
}

pub fn find_icon_template(
    haystack: &RgbaImage,
    needle: &RgbaImage,
    threshold: f64,
    max_matches: usize,
) -> Vec<IconMatch> {
    let hay_l = DynamicImage::ImageRgba8(haystack.clone()).grayscale().to_luma8();
    let ndl_l = DynamicImage::ImageRgba8(needle.clone()).grayscale().to_luma8();
    let (hw, hh) = (hay_l.width() as usize, hay_l.height() as usize);
    let (tw, th) = (ndl_l.width() as usize, ndl_l.height() as usize);
    if tw < 4 || th < 4 || tw > hw || th > hh {
        return Vec::new();
    }

    let use_coarse = hw >= 160 && hh >= 160 && tw >= 12 && th >= 12;
    let mut candidates: Vec<(f64, usize, usize)> = Vec::new();

    if use_coarse {
        let chw = (hw / 2).max(1);
        let chh = (hh / 2).max(1);
        let ctw = (tw / 2).max(4);
        let cth = (th / 2).max(4);
        let chay = resize(&hay_l, chw as u32, chh as u32, FilterType::Triangle);
        let cndl = resize(&ndl_l, ctw as u32, cth as u32, FilterType::Triangle);
        let c_hay_b = chay.as_raw();
        let c_tpl_b = cndl.as_raw();
        let c_mean = (c_tpl_b.iter().map(|&v| v as f64).sum::<f64>()) / (c_tpl_b.len() as f64);
        let c_centered: Vec<f64> = c_tpl_b.iter().map(|&v| (v as f64) - c_mean).collect();
        let c_norm = c_centered.iter().map(|v| v * v).sum::<f64>().sqrt();
        let stride = if chw * chh > 120_000 { 2 } else { 1 };
        let coarse_thresh = (threshold - 0.16).max(0.55);

        let mut y = 0usize;
        while y + cth <= chh {
            let mut x = 0usize;
            while x + ctw <= chw {
                let sc = zncc_patch(c_hay_b, chw, x, y, &c_centered, c_norm, ctw, cth);
                if sc >= coarse_thresh {
                    candidates.push((sc, x * 2, y * 2));
                }
                x += stride;
            }
            y += stride;
        }
        candidates.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut dedup_cands: Vec<(f64, usize, usize)> = Vec::new();
        for c in candidates {
            let near = dedup_cands.iter().any(|d| {
                (c.1 as isize - d.1 as isize).abs() < (tw as isize / 3).max(4)
                    && (c.2 as isize - d.2 as isize).abs() < (th as isize / 3).max(4)
            });
            if !near {
                dedup_cands.push(c);
                if dedup_cands.len() >= 60 {
                    break;
                }
            }
        }
        candidates = dedup_cands;
    } else {
        let mut y = 0usize;
        while y + th <= hh {
            let mut x = 0usize;
            while x + tw <= hw {
                candidates.push((1.0, x, y));
                x += 2;
            }
            y += 2;
        }
    }

    let hay_b = hay_l.as_raw();
    let tpl_b = ndl_l.as_raw();
    let t_mean = (tpl_b.iter().map(|&v| v as f64).sum::<f64>()) / (tpl_b.len() as f64);
    let t_centered: Vec<f64> = tpl_b.iter().map(|&v| (v as f64) - t_mean).collect();
    let t_norm = t_centered.iter().map(|v| v * v).sum::<f64>().sqrt();

    let rad: isize = if use_coarse { 3 } else { 1 };
    let mut tested = std::collections::HashSet::new();
    let mut refined: Vec<(f64, usize, usize)> = Vec::new();

    for &(_, cx0, cy0) in &candidates {
        let mut best_sc = -1.0f64;
        let mut best_xy = (cx0, cy0);
        for dy in -rad..=rad {
            let yy = (cy0 as isize) + dy;
            if yy < 0 || (yy as usize) + th > hh {
                continue;
            }
            for dx in -rad..=rad {
                let xx = (cx0 as isize) + dx;
                if xx < 0 || (xx as usize) + tw > hw {
                    continue;
                }
                let (ux, uy) = (xx as usize, yy as usize);
                if !tested.insert((ux, uy)) {
                    continue;
                }
                let sc = zncc_patch(hay_b, hw, ux, uy, &t_centered, t_norm, tw, th);
                if sc > best_sc {
                    best_sc = sc;
                    best_xy = (ux, uy);
                }
            }
        }
        if best_sc >= threshold {
            refined.push((best_sc, best_xy.0, best_xy.1));
        }
    }

    refined.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<IconMatch> = Vec::new();
    for (sc, rx, ry) in refined {
        let overlaps = out.iter().any(|m| {
            ((rx as f64) - (m.bounds.x as f64)).abs() < (tw as f64) * 0.6
                && ((ry as f64) - (m.bounds.y as f64)).abs() < (th as f64) * 0.6
        });
        if overlaps {
            continue;
        }
        let b = Bounds {
            x: rx as i32,
            y: ry as i32,
            width: tw as i32,
            height: th as i32,
        };
        out.push(IconMatch {
            score: (sc * 10000.0).round() / 10000.0,
            bounds: b,
            center: Point {
                x: b.x + b.width / 2,
                y: b.y + b.height / 2,
            },
        });
        if out.len() >= max_matches {
            break;
        }
    }
    out
}

fn is_strip_punct(ch: char) -> bool {
    matches!(
        ch,
        '.' | ',' | ':' | ';' | '!' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'
            | '"' | '\'' | '`' | '~' | '@' | '#' | '$' | '%' | '^' | '&' | '*' | '-' | '_'
            | '+' | '=' | '|' | '/' | '\\' | '，' | '。' | '：' | '；' | '！' | '？'
            | '（' | '）' | '【' | '】' | '《' | '》' | '“' | '”' | '‘' | '’' | '、' | '·'
    )
}

/// Normalize text by removing whitespace & punctuation, returning (normalized_string, char_byte_spans).
/// If stripping punctuation yields an empty string (e.g. "=", "+", "×", "%"), preserves compact lowercase symbol.
pub fn normalize_with_spans(raw: &str) -> (String, Vec<(usize, usize)>) {
    let mut stripped = String::new();
    let mut stripped_spans: Vec<(usize, usize)> = Vec::new();
    let mut compact = String::new();
    let mut compact_spans: Vec<(usize, usize)> = Vec::new();

    for (byte_idx, ch) in raw.char_indices() {
        if ch.is_whitespace() {
            continue;
        }
        let end_byte = byte_idx + ch.len_utf8();
        for lc in ch.to_lowercase() {
            compact.push(lc);
            compact_spans.push((byte_idx, end_byte));
            if !is_strip_punct(lc) {
                stripped.push(lc);
                stripped_spans.push((byte_idx, end_byte));
            }
        }
    }

    if !stripped.is_empty() {
        (stripped, stripped_spans)
    } else {
        (compact, compact_spans)
    }
}

pub fn normalize_text(raw: &str) -> String {
    normalize_with_spans(raw).0
}

/// LCS-based SequenceMatcher-like similarity ratio in [0.0, 1.0].
pub fn fuzzy_similarity(a: &str, b: &str) -> f64 {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let total = ac.len() + bc.len();
    if total == 0 {
        return 1.0;
    }
    let m = ac.len();
    let n = bc.len();
    let mut prev = vec![0usize; n + 1];
    let mut curr = vec![0usize; n + 1];
    for i in 1..=m {
        for j in 1..=n {
            if ac[i - 1] == bc[j - 1] {
                curr[j] = prev[j - 1] + 1;
            } else {
                curr[j] = prev[j].max(curr[j - 1]);
            }
        }
        std::mem::swap(&mut prev, &mut curr);
        curr.fill(0);
    }
    (2.0 * (prev[n] as f64)) / (total as f64)
}
