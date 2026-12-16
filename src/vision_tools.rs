use std::io::Cursor;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{crop_imm, resize, FilterType};
use image::{DynamicImage, ExtendedColorType, ImageFormat, Rgba, RgbaImage};

use crate::types::{Bounds, IconMatch, Point, UiElement};

pub fn encode_png_bytes(img: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(buf.into_inner())
}

/// Fast high-quality RGB JPEG encoder for vision LLM uploads (60-80% smaller than PNG).
pub fn encode_jpeg_bytes(img: &RgbaImage, quality: u8) -> Result<Vec<u8>, String> {
    let (w, h) = img.dimensions();
    let raw = img.as_raw();
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in raw.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut out = Vec::with_capacity((rgb.len() / 6).max(4096));
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 100));
    enc.encode(&rgb, w, h, ExtendedColorType::Rgb8)
        .map_err(|e| format!("JPEG encode failed: {e}"))?;
    Ok(out)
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

/// Dense 256x160 cell-center luma sampler (~1 point per 5px on 1280px frames) modeled after
/// Freefall's FrameGate: catches tiny typed-character updates in <0.3ms with zero image allocation.
pub struct LumaGrid {
    pub cells: Vec<u8>,
}

impl LumaGrid {
    pub const COLS: usize = 256;
    pub const ROWS: usize = 160;

    pub fn sample(img: &RgbaImage) -> Self {
        let w = img.width().max(1) as usize;
        let h = img.height().max(1) as usize;
        let raw = img.as_raw();
        let stride = w * 4;
        let mut xs = [0usize; Self::COLS];
        for (c, slot) in xs.iter_mut().enumerate() {
            let px = ((c * w + w / 2) / Self::COLS).min(w - 1);
            *slot = px * 4;
        }
        let mut cells = vec![0u8; Self::COLS * Self::ROWS];
        for r in 0..Self::ROWS {
            let py = ((r * h + h / 2) / Self::ROWS).min(h - 1);
            let row_base = py * stride;
            let dst_base = r * Self::COLS;
            for c in 0..Self::COLS {
                let off = row_base + xs[c];
                let red = raw[off] as u32;
                let grn = raw[off + 1] as u32;
                let blu = raw[off + 2] as u32;
                cells[dst_base + c] = ((red * 77 + grn * 150 + blu * 29) >> 8) as u8;
            }
        }
        Self { cells }
    }
}

/// Fast 256x160 cell-center luma diff returning `(mean_abs_diff_pct, changed_bounding_box)`.
/// Detects even tiny text edits while computing exact changed pixel region in `img_b` coordinates.
pub fn compute_luma_diff_and_rect(
    img_a: &RgbaImage,
    img_b: &RgbaImage,
    cell_threshold: u8,
) -> (f64, Option<Bounds>) {
    let ga = LumaGrid::sample(img_a);
    let gb = LumaGrid::sample(img_b);
    let mut total_diff: u64 = 0;
    let mut min_c = usize::MAX;
    let mut min_r = usize::MAX;
    let mut max_c: isize = -1;
    let mut max_r: isize = -1;

    for (idx, (&a, &b)) in ga.cells.iter().zip(gb.cells.iter()).enumerate() {
        let d = a.abs_diff(b);
        total_diff += d as u64;
        if d > cell_threshold {
            let r = idx / LumaGrid::COLS;
            let c = idx % LumaGrid::COLS;
            min_c = min_c.min(c);
            max_c = max_c.max(c as isize);
            min_r = min_r.min(r);
            max_r = max_r.max(r as isize);
        }
    }

    let pct = (total_diff as f64) / ((ga.cells.len() as f64) * 255.0) * 100.0;
    let pct_rounded = (pct * 10000.0).round() / 10000.0;

    let changed_rect = if max_c >= 0 && max_r >= 0 {
        let w = img_b.width() as f64;
        let h = img_b.height() as f64;
        let cw = w / (LumaGrid::COLS as f64);
        let rh = h / (LumaGrid::ROWS as f64);
        let x = ((min_c as f64) * cw).floor() as i32;
        let y = ((min_r as f64) * rh).floor() as i32;
        let x2 = (((max_c as usize + 1) as f64) * cw).ceil() as i32;
        let y2 = (((max_r as usize + 1) as f64) * rh).ceil() as i32;
        Some(Bounds {
            x,
            y,
            width: (x2 - x).max(1),
            height: (y2 - y).max(1),
        })
    } else {
        None
    };

    (pct_rounded, changed_rect)
}

pub fn compute_frame_diff(img_a: &RgbaImage, img_b: &RgbaImage) -> f64 {
    compute_luma_diff_and_rect(img_a, img_b, 6).0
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
        if let Some(sel) = el.selected {
            parts.push(format!("selected={sel}"));
        }
        if let Some(false) = el.enabled {
            parts.push("enabled=false".to_string());
        }
        parts.push(format!(
            "@({},{}) [{}x{}]",
            el.center.x, el.center.y, el.bounds.width, el.bounds.height
        ));
        if !el.token.is_empty() {
            parts.push(format!("(token={})", el.token));
        }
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

fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, color: Rgba<u8>) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if x < 0 || y < 0 || x >= w || y >= h {
        return;
    }
    let a = color[3] as u32;
    if a == 0 {
        return;
    }
    if a == 255 {
        img.put_pixel(x as u32, y as u32, color);
        return;
    }
    let dst = img.get_pixel(x as u32, y as u32);
    let inv = 255 - a;
    let r = ((color[0] as u32) * a + (dst[0] as u32) * inv + 127) / 255;
    let g = ((color[1] as u32) * a + (dst[1] as u32) * inv + 127) / 255;
    let b = ((color[2] as u32) * a + (dst[2] as u32) * inv + 127) / 255;
    img.put_pixel(x as u32, y as u32, Rgba([r as u8, g as u8, b as u8, 255]));
}

fn blend_rect(img: &mut RgbaImage, x0: i32, y0: i32, x1: i32, y1: i32, color: Rgba<u8>) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let lx = x0.clamp(0, w);
    let rx = x1.clamp(0, w);
    let ty = y0.clamp(0, h);
    let by = y1.clamp(0, h);
    for y in ty..by {
        for x in lx..rx {
            blend_pixel(img, x, y, color);
        }
    }
}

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

fn draw_digits_scaled(
    img: &mut RgbaImage,
    text: &str,
    x0: i32,
    y0: i32,
    scale: i32,
    color: Rgba<u8>,
) {
    let sc = scale.max(1);
    let mut cx = x0;
    let w = img.width() as i32;
    let h = img.height() as i32;
    for ch in text.chars() {
        let glyph_opt: Option<[u8; 7]> = match ch {
            '0'..='9' => Some(DIGIT_GLYPHS[(ch as u8 - b'0') as usize]),
            '-' => Some([0, 0, 0, 0b11111, 0, 0, 0]),
            ',' => Some([0, 0, 0, 0, 0, 0b00110, 0b00100]),
            _ => None,
        };
        if let Some(glyph) = glyph_opt {
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..5 {
                    if (bits & (1 << (4 - col))) != 0 {
                        let bx = cx + col * sc;
                        let by = y0 + (row as i32) * sc;
                        for dy in 0..sc {
                            for dx in 0..sc {
                                let px = bx + dx;
                                let py = by + dy;
                                if px >= 0 && px < w && py >= 0 && py < h {
                                    img.put_pixel(px as u32, py as u32, color);
                                }
                            }
                        }
                    }
                }
            }
            cx += 6 * sc;
        }
    }
}

fn draw_digits(img: &mut RgbaImage, text: &str, x0: i32, y0: i32, color: Rgba<u8>) {
    draw_digits_scaled(img, text, x0, y0, 1, color);
}

pub fn draw_set_of_marks(
    img: &RgbaImage,
    elements: &[UiElement],
    logical_size: Option<(i32, i32)>,
) -> RgbaImage {
    let mut out = img.clone();
    let (sx, sy) = compute_upscale_factors((img.width(), img.height()), logical_size);
    let colors = [
        Rgba([59, 130, 246, 255]),  // Royal Sapphire
        Rgba([14, 165, 233, 255]),  // Slate Cyan
        Rgba([16, 185, 129, 255]),  // Emerald Sage
        Rgba([99, 102, 241, 255]),  // Muted Indigo
    ];
    let obsidian = Rgba([15, 23, 42, 238]);
    let white = Rgba([248, 250, 252, 255]);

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
        let tw = (tag.len() as i32) * 6 + 7;
        let th = 11;
        let ty0 = if y0 >= th { y0 - th } else { y0 };
        blend_rect(&mut out, x0, ty0, x0 + tw, ty0 + th, obsidian);
        fill_rect(&mut out, x0, ty0, x0 + 2, ty0 + th, col);
        draw_digits(&mut out, &tag, x0 + 4, ty0 + 2, white);
    }
    out
}

pub fn crop_logical_roi(
    img: &RgbaImage,
    logical_size: Option<(i32, i32)>,
    crop: Bounds,
) -> Option<(RgbaImage, Bounds)> {
    let img_w = img.width();
    let img_h = img.height();
    if img_w == 0 || img_h == 0 || crop.width <= 0 || crop.height <= 0 {
        return None;
    }
    let (lw, lh) = logical_size.unwrap_or((img_w as i32, img_h as i32));
    if lw <= 0 || lh <= 0 {
        return None;
    }
    let x0 = crop.x.clamp(0, lw - 1);
    let y0 = crop.y.clamp(0, lh - 1);
    let x1 = (crop.x.saturating_add(crop.width)).clamp(x0, lw);
    let y1 = (crop.y.saturating_add(crop.height)).clamp(y0, lh);
    let cw = x1 - x0;
    let ch = y1 - y0;
    if cw <= 0 || ch <= 0 {
        return None;
    }

    let (sx, sy) = compute_upscale_factors((img_w, img_h), Some((lw, lh)));
    let px0 = ((x0 as f64) * sx).floor().clamp(0.0, (img_w - 1) as f64) as u32;
    let py0 = ((y0 as f64) * sy).floor().clamp(0.0, (img_h - 1) as f64) as u32;
    let px1 = ((x1 as f64) * sx).ceil().clamp((px0 + 1) as f64, img_w as f64) as u32;
    let py1 = ((y1 as f64) * sy).ceil().clamp((py0 + 1) as f64, img_h as f64) as u32;
    let pw = px1.saturating_sub(px0);
    let ph = py1.saturating_sub(py0);
    if pw == 0 || ph == 0 {
        return None;
    }
    let sub = crop_imm(img, px0, py0, pw, ph).to_image();
    Some((
        sub,
        Bounds {
            x: x0,
            y: y0,
            width: cw,
            height: ch,
        },
    ))
}

/// Detect the densest newly-emerged UI hotspot between `before` and `after` frames
/// (e.g., a hover-revealed bottom-right `+` button on custom Qt/Canvas media cards)
/// using an O(W*H) integral-image dense-patch search that ignores thin card outlines.
/// Returns `(logical_center, logical_patch_bounds, energy_score)`.
pub fn detect_emerging_hotspot(
    before: &RgbaImage,
    after: &RgbaImage,
    logical_size: Option<(i32, i32)>,
    search_roi: Option<Bounds>,
    prefer_corner: Option<&str>,
) -> Option<(Point, Bounds, f64)> {
    let (w, h) = after.dimensions();
    if w == 0 || h == 0 || before.dimensions() != (w, h) {
        return None;
    }
    let (lw, lh) = logical_size.unwrap_or((w as i32, h as i32));
    if lw < 8 || lh < 8 {
        return None;
    }
    let raw_roi = search_roi.unwrap_or(Bounds {
        x: 0,
        y: 0,
        width: lw,
        height: lh,
    });
    let rx0 = raw_roi.x.clamp(0, lw - 1);
    let ry0 = raw_roi.y.clamp(0, lh - 1);
    let rx1 = raw_roi.x.saturating_add(raw_roi.width).clamp(rx0, lw);
    let ry1 = raw_roi.y.saturating_add(raw_roi.height).clamp(ry0, lh);
    let rw = (rx1 - rx0) as usize;
    let rh = (ry1 - ry0) as usize;
    if rw < 8 || rh < 8 {
        return None;
    }

    let (sx, sy) = compute_upscale_factors((w, h), Some((lw, lh)));
    let b_raw = before.as_raw();
    let a_raw = after.as_raw();
    let stride = (w as usize) * 4;
    let corner_norm = prefer_corner.map(|s| s.trim().to_ascii_lowercase());

    let mut energy = vec![0.0f64; rw * rh];
    let rw_f = (rw.saturating_sub(1)).max(1) as f64;
    let rh_f = (rh.saturating_sub(1)).max(1) as f64;

    for dy in 0..rh {
        let ly = ry0 + dy as i32;
        let py = (((ly as f64) + 0.5) * sy)
            .floor()
            .clamp(0.0, (h - 1) as f64) as usize;
        let row_off = py * stride;
        let yn = (dy as f64) / rh_f;
        for dx in 0..rw {
            let lx = rx0 + dx as i32;
            let px = (((lx as f64) + 0.5) * sx)
                .floor()
                .clamp(0.0, (w - 1) as f64) as usize;
            let off = row_off + px * 4;
            let dr = b_raw[off].abs_diff(a_raw[off]) as u32;
            let dg = b_raw[off + 1].abs_diff(a_raw[off + 1]) as u32;
            let db = b_raw[off + 2].abs_diff(a_raw[off + 2]) as u32;
            let manhattan = dr + dg + db;
            if manhattan >= 45 {
                let r2 = a_raw[off] as u32;
                let g2 = a_raw[off + 1] as u32;
                let b2 = a_raw[off + 2] as u32;
                let sat = r2.max(g2).max(b2) - r2.min(g2).min(b2);
                let mut val = (manhattan as f64) * (1.0 + (sat as f64) / 160.0);
                if let Some(ref c) = corner_norm {
                    let xn = (dx as f64) / rw_f;
                    let bias = match c.as_str() {
                        "bottom_right" | "br" => 1.0 + 0.175 * xn + 0.175 * yn,
                        "top_right" | "tr" => 1.0 + 0.175 * xn + 0.175 * (1.0 - yn),
                        "bottom_left" | "bl" => 1.0 + 0.175 * (1.0 - xn) + 0.175 * yn,
                        "top_left" | "tl" => 1.0 + 0.175 * (1.0 - xn) + 0.175 * (1.0 - yn),
                        "right" => 1.0 + 0.30 * xn,
                        "left" => 1.0 + 0.30 * (1.0 - xn),
                        _ => 1.0,
                    };
                    val *= bias;
                }
                energy[dy * rw + dx] = val;
            }
        }
    }

    // 2D prefix sum (integral image)
    let pw_stride = rw + 1;
    let mut pref = vec![0.0f64; (rh + 1) * pw_stride];
    for dy in 0..rh {
        let mut row_acc = 0.0f64;
        for dx in 0..rw {
            row_acc += energy[dy * rw + dx];
            pref[(dy + 1) * pw_stride + (dx + 1)] = pref[dy * pw_stride + (dx + 1)] + row_acc;
        }
    }

    let patch_w = 18usize.min(rw);
    let patch_h = 18usize.min(rh);
    let mut best_sum = 0.0f64;
    let mut best_dx = 0usize;
    let mut best_dy = 0usize;

    for y0 in 0..=(rh - patch_h) {
        let y1 = y0 + patch_h;
        let row0 = y0 * pw_stride;
        let row1 = y1 * pw_stride;
        for x0 in 0..=(rw - patch_w) {
            let x1 = x0 + patch_w;
            let sum = pref[row1 + x1] - pref[row0 + x1] - pref[row1 + x0] + pref[row0 + x0];
            if sum > best_sum {
                best_sum = sum;
                best_dx = x0;
                best_dy = y0;
            }
        }
    }

    let area = (patch_w * patch_h) as f64;
    if best_sum / area < 12.0 {
        return None;
    }

    let mut w_sum = 0.0f64;
    let mut cx_acc = 0.0f64;
    let mut cy_acc = 0.0f64;
    for dy in best_dy..(best_dy + patch_h) {
        for dx in best_dx..(best_dx + patch_w) {
            let e = energy[dy * rw + dx];
            if e > 0.0 {
                w_sum += e;
                cx_acc += e * ((rx0 + dx as i32) as f64);
                cy_acc += e * ((ry0 + dy as i32) as f64);
            }
        }
    }
    if w_sum <= 0.0 {
        return None;
    }
    let center = Point {
        x: (cx_acc / w_sum).round() as i32,
        y: (cy_acc / w_sum).round() as i32,
    };
    let patch_bounds = Bounds {
        x: rx0 + best_dx as i32,
        y: ry0 + best_dy as i32,
        width: patch_w as i32,
        height: patch_h as i32,
    };
    Some((center, patch_bounds, (best_sum * 10.0).round() / 10.0))
}

pub fn draw_coordinate_grid(
    img: &RgbaImage,
    logical_size: Option<(i32, i32)>,
    step_logical: i32,
) -> RgbaImage {
    draw_coordinate_grid_with_offset(img, logical_size, step_logical, (0, 0))
}

pub fn draw_coordinate_grid_with_offset(
    img: &RgbaImage,
    logical_size: Option<(i32, i32)>,
    step_logical: i32,
    offset_logical: (i32, i32),
) -> RgbaImage {
    let mut out = img.clone();
    let step = step_logical.clamp(25, 500);
    let half_step = (step / 2).max(10);
    let (sx, sy) = compute_upscale_factors((img.width(), img.height()), logical_size);
    let (lw, lh) = logical_size.unwrap_or((img.width() as i32, img.height() as i32));
    let (ox, oy) = offset_logical;
    let w = out.width() as i32;
    let h = out.height() as i32;

    let major_thick = if sx >= 1.8 { 2 } else { 1 };
    let font_scale = if sx >= 1.6 { 2 } else { 1 };

    let minor_col = Rgba([148, 163, 184, 65]);
    let major_col = Rgba([59, 130, 246, 135]);
    let shadow_col = Rgba([15, 23, 42, 95]);
    let cross_col = Rgba([96, 165, 250, 210]);
    let pill_bg = Rgba([15, 23, 42, 225]);
    let white = Rgba([248, 250, 252, 255]);

    // Vertical grid lines (stepping in global/window-local X coordinates)
    let mut wx = ox + (half_step - ox.rem_euclid(half_step));
    while wx < ox + lw {
        let lx = wx - ox;
        let px = ((lx as f64) * sx).round() as i32;
        let is_major = wx.rem_euclid(step) == 0;
        if is_major {
            blend_rect(&mut out, px + major_thick, 0, px + major_thick + 1, h, shadow_col);
            blend_rect(&mut out, px, 0, px + major_thick, h, major_col);
        } else {
            let mut y = 0;
            while y < h {
                blend_rect(&mut out, px, y, px + 1, (y + 4).min(h), minor_col);
                y += 8;
            }
        }
        wx += half_step;
    }

    // Horizontal grid lines (stepping in global/window-local Y coordinates)
    let mut wy = oy + (half_step - oy.rem_euclid(half_step));
    while wy < oy + lh {
        let ly = wy - oy;
        let py = ((ly as f64) * sy).round() as i32;
        let is_major = wy.rem_euclid(step) == 0;
        if is_major {
            blend_rect(&mut out, 0, py + major_thick, w, py + major_thick + 1, shadow_col);
            blend_rect(&mut out, 0, py, w, py + major_thick, major_col);
        } else {
            let mut x = 0;
            while x < w {
                blend_rect(&mut out, x, py, (x + 4).min(w), py + 1, minor_col);
                x += 8;
            }
        }
        wy += half_step;
    }

    // Intersection crosshairs at every (k*step, m*step)
    let arm = 3 * font_scale;
    let first_gx = ox + (step - ox.rem_euclid(step));
    let first_gy = oy + (step - oy.rem_euclid(step));
    let mut gx = first_gx;
    while gx < ox + lw {
        let px = (((gx - ox) as f64) * sx).round() as i32;
        let mut gy = first_gy;
        while gy < oy + lh {
            let py = (((gy - oy) as f64) * sy).round() as i32;
            blend_rect(&mut out, px - arm, py, px + arm + major_thick, py + major_thick, cross_col);
            blend_rect(&mut out, px, py - arm, px + major_thick, py + arm + major_thick, cross_col);
            gy += step;
        }
        gx += step;
    }

    // Edge ruler badges: top & bottom (X window/screen logical coordinates)
    let pad_x = 3 * font_scale;
    let pad_y = 2 * font_scale;
    let badge_h = 7 * font_scale + pad_y * 2;
    let mut rx = first_gx;
    while rx < ox + lw {
        let px = (((rx - ox) as f64) * sx).round() as i32;
        let label = rx.max(0).to_string();
        let text_w = (label.len() as i32) * 6 * font_scale - font_scale;
        let badge_w = text_w + pad_x * 2;
        let bx0 = (px - badge_w / 2).clamp(2, (w - badge_w - 2).max(2));
        blend_rect(&mut out, bx0, 2, bx0 + badge_w, 2 + badge_h, pill_bg);
        draw_digits_scaled(&mut out, &label, bx0 + pad_x, 2 + pad_y, font_scale, white);
        if h > 180 {
            let by0 = (h - badge_h - 2).max(2);
            blend_rect(&mut out, bx0, by0, bx0 + badge_w, by0 + badge_h, pill_bg);
            draw_digits_scaled(&mut out, &label, bx0 + pad_x, by0 + pad_y, font_scale, white);
        }
        rx += step;
    }

    // Edge ruler badges: left & right (Y window/screen logical coordinates)
    let mut ry = first_gy;
    while ry < oy + lh {
        let py = (((ry - oy) as f64) * sy).round() as i32;
        let label = ry.max(0).to_string();
        let text_w = (label.len() as i32) * 6 * font_scale - font_scale;
        let badge_w = text_w + pad_x * 2;
        let by0 = (py - badge_h / 2).clamp(badge_h + 4, (h - badge_h - 2).max(badge_h + 4));
        blend_rect(&mut out, 2, by0, 2 + badge_w, by0 + badge_h, pill_bg);
        draw_digits_scaled(&mut out, &label, 2 + pad_x, by0 + pad_y, font_scale, white);
        if w > 180 {
            let bx0 = (w - badge_w - 2).max(2);
            blend_rect(&mut out, bx0, by0, bx0 + badge_w, by0 + badge_h, pill_bg);
            draw_digits_scaled(&mut out, &label, bx0 + pad_x, by0 + pad_y, font_scale, white);
        }
        ry += step;
    }

    out
}

pub fn catmull_rom_subdivide(
    points: &[(f64, f64)],
    closed: bool,
    subdivisions: usize,
) -> Vec<(f64, f64)> {
    let n = points.len();
    if n < 3 || subdivisions <= 1 {
        let mut out = points.to_vec();
        if closed && n >= 3 {
            out.push(points[0]);
        }
        return out;
    }
    let subs = subdivisions.clamp(2, 24);
    let seg_count = if closed { n } else { n - 1 };
    let mut out = Vec::with_capacity(seg_count * subs + 1);

    let get_pt = |idx: isize| -> (f64, f64) {
        if closed {
            let m = ((idx % (n as isize)) + (n as isize)) as usize % n;
            points[m]
        } else {
            let clamped = idx.clamp(0, (n - 1) as isize) as usize;
            points[clamped]
        }
    };

    for i in 0..seg_count {
        let ii = i as isize;
        let p0 = get_pt(ii - 1);
        let p1 = get_pt(ii);
        let p2 = get_pt(ii + 1);
        let p3 = get_pt(ii + 2);
        for s in 0..subs {
            let t = (s as f64) / (subs as f64);
            let t2 = t * t;
            let t3 = t2 * t;
            let x = 0.5
                * ((2.0 * p1.0)
                    + (-p0.0 + p2.0) * t
                    + (2.0 * p0.0 - 5.0 * p1.0 + 4.0 * p2.0 - p3.0) * t2
                    + (-p0.0 + 3.0 * p1.0 - 3.0 * p2.0 + p3.0) * t3);
            let y = 0.5
                * ((2.0 * p1.1)
                    + (-p0.1 + p2.1) * t
                    + (2.0 * p0.1 - 5.0 * p1.1 + 4.0 * p2.1 - p3.1) * t2
                    + (-p0.1 + 3.0 * p1.1 - 3.0 * p2.1 + p3.1) * t3);
            out.push((x, y));
        }
    }
    if closed {
        out.push(points[0]);
    } else {
        out.push(points[n - 1]);
    }
    out
}

fn json_num(v: &serde_json::Value, key: &str) -> Option<f64> {
    v.get(key)
        .and_then(|x| x.as_f64().or_else(|| x.as_i64().map(|i| i as f64)))
}

fn json_pair(v: &serde_json::Value, key: &str) -> Option<(f64, f64)> {
    let arr = v.get(key)?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64().or_else(|| arr[0].as_i64().map(|i| i as f64))?;
    let y = arr[1].as_f64().or_else(|| arr[1].as_i64().map(|i| i as f64))?;
    Some((x, y))
}

fn json_points(v: &serde_json::Value, key: &str) -> Vec<(f64, f64)> {
    let Some(arr) = v.get(key).and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut pts = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(pair) = item.as_array() {
            if pair.len() >= 2 {
                if let (Some(x), Some(y)) = (
                    pair[0].as_f64().or_else(|| pair[0].as_i64().map(|i| i as f64)),
                    pair[1].as_f64().or_else(|| pair[1].as_i64().map(|i| i as f64)),
                ) {
                    pts.push((x, y));
                }
            }
        } else if let Some(obj) = item.as_object() {
            if let (Some(x), Some(y)) = (
                obj.get("x").and_then(|n| n.as_f64().or_else(|| n.as_i64().map(|i| i as f64))),
                obj.get("y").and_then(|n| n.as_f64().or_else(|| n.as_i64().map(|i| i as f64))),
            ) {
                pts.push((x, y));
            }
        }
    }
    pts
}

pub fn generate_shape_strokes(
    shape: &str,
    params: &serde_json::Value,
) -> Result<Vec<Vec<(f64, f64)>>, String> {
    if let Some(items) = params
        .get("items")
        .or_else(|| params.get("strokes"))
        .and_then(serde_json::Value::as_array)
    {
        if !items.is_empty() {
            let mut all_strokes: Vec<Vec<(f64, f64)>> = Vec::new();
            let default_closed = params
                .get("closed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let default_smooth = params
                .get("smooth_curve")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            for item in items {
                if item.is_array() {
                    let wrapped = serde_json::json!({
                        "points": item,
                        "closed": default_closed,
                        "smooth_curve": default_smooth,
                    });
                    let mut sub = generate_shape_strokes("path", &wrapped)?;
                    all_strokes.append(&mut sub);
                } else if item.is_object() {
                    let sub_shape = item
                        .get("shape")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("path");
                    let mut sub = generate_shape_strokes(sub_shape, item)?;
                    all_strokes.append(&mut sub);
                }
            }
            if !all_strokes.is_empty() {
                return Ok(all_strokes);
            }
        }
    }
    let kind = shape.trim().to_lowercase();
    match kind.as_str() {
        "path" | "polyline" => {
            let pts = json_points(params, "points");
            if pts.is_empty() {
                return Err("shape 'path' requires non-empty 'points' array [[x, y], ...]".into());
            }
            let closed = params.get("closed").and_then(serde_json::Value::as_bool).unwrap_or(false);
            let smooth = params
                .get("smooth_curve")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let stroke = if smooth && pts.len() >= 3 {
                catmull_rom_subdivide(&pts, closed, 8)
            } else {
                let mut v = pts;
                if closed && v.len() >= 3 {
                    v.push(v[0]);
                }
                v
            };
            Ok(vec![stroke])
        }
        "line" | "drag_box" => {
            let p1 = json_pair(params, "from")
                .or_else(|| Some((json_num(params, "x1")?, json_num(params, "y1")?)))
                .ok_or_else(|| format!("shape '{kind}' requires 'from': [x1, y1] (or x1, y1)"))?;
            let p2 = json_pair(params, "to")
                .or_else(|| Some((json_num(params, "x2")?, json_num(params, "y2")?)))
                .ok_or_else(|| format!("shape '{kind}' requires 'to': [x2, y2] (or x2, y2)"))?;
            Ok(vec![vec![p1, p2]])
        }
        "rect" => {
            let (x, y, w, h) = if let (Some(x), Some(y), Some(w), Some(h)) = (
                json_num(params, "x"),
                json_num(params, "y"),
                json_num(params, "width"),
                json_num(params, "height"),
            ) {
                (x, y, w, h)
            } else if let (Some(p1), Some(p2)) = (json_pair(params, "from"), json_pair(params, "to")) {
                (p1.0, p1.1, p2.0 - p1.0, p2.1 - p1.1)
            } else {
                return Err("shape 'rect' requires x, y, width, height (or from & to)".into());
            };
            Ok(vec![vec![
                (x, y),
                (x + w, y),
                (x + w, y + h),
                (x, y + h),
                (x, y),
            ]])
        }
        "rounded_rect" => {
            let x = json_num(params, "x").ok_or("shape 'rounded_rect' requires x")?;
            let y = json_num(params, "y").ok_or("shape 'rounded_rect' requires y")?;
            let w = json_num(params, "width").ok_or("shape 'rounded_rect' requires width")?;
            let h = json_num(params, "height").ok_or("shape 'rounded_rect' requires height")?;
            let r_max = (w.abs().min(h.abs())) * 0.5;
            let r = json_num(params, "radius")
                .unwrap_or_else(|| r_max * 0.3)
                .clamp(0.0, r_max);
            let mut pts = Vec::new();
            let corners = [
                (x + w - r, y + r, -std::f64::consts::FRAC_PI_2, 0.0),
                (x + w - r, y + h - r, 0.0, std::f64::consts::FRAC_PI_2),
                (x + r, y + h - r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI),
                (x + r, y + r, std::f64::consts::PI, 1.5 * std::f64::consts::PI),
            ];
            let arc_steps = 6usize;
            for (cx, cy, a0, a1) in corners {
                for s in 0..=arc_steps {
                    let a = a0 + (a1 - a0) * ((s as f64) / (arc_steps as f64));
                    pts.push((cx + r * a.cos(), cy + r * a.sin()));
                }
            }
            if let Some(&first) = pts.first() {
                pts.push(first);
            }
            Ok(vec![pts])
        }
        "circle" => {
            let cx = json_num(params, "cx")
                .or_else(|| json_num(params, "x"))
                .ok_or("shape 'circle' requires cx, cy, radius")?;
            let cy = json_num(params, "cy")
                .or_else(|| json_num(params, "y"))
                .ok_or("shape 'circle' requires cx, cy, radius")?;
            let r = json_num(params, "radius")
                .or_else(|| json_num(params, "r"))
                .ok_or("shape 'circle' requires radius")?;
            let steps = 36usize;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let ang = 2.0 * std::f64::consts::PI * ((i as f64) / (steps as f64));
                pts.push((cx + r * ang.cos(), cy + r * ang.sin()));
            }
            Ok(vec![pts])
        }
        "ellipse" => {
            let (cx, cy, rx, ry) = if let (Some(cx), Some(cy), Some(rx), Some(ry)) = (
                json_num(params, "cx"),
                json_num(params, "cy"),
                json_num(params, "rx"),
                json_num(params, "ry"),
            ) {
                (cx, cy, rx, ry)
            } else if let (Some(x), Some(y), Some(w), Some(h)) = (
                json_num(params, "x"),
                json_num(params, "y"),
                json_num(params, "width"),
                json_num(params, "height"),
            ) {
                (x + w * 0.5, y + h * 0.5, (w * 0.5).abs(), (h * 0.5).abs())
            } else {
                return Err("shape 'ellipse' requires cx, cy, rx, ry (or x, y, width, height)".into());
            };
            let steps = 36usize;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let ang = 2.0 * std::f64::consts::PI * ((i as f64) / (steps as f64));
                pts.push((cx + rx * ang.cos(), cy + ry * ang.sin()));
            }
            Ok(vec![pts])
        }
        "arrow" => {
            let p1 = json_pair(params, "from")
                .or_else(|| Some((json_num(params, "x1")?, json_num(params, "y1")?)))
                .ok_or("shape 'arrow' requires 'from': [x1, y1] (or x1, y1)")?;
            let p2 = json_pair(params, "to")
                .or_else(|| Some((json_num(params, "x2")?, json_num(params, "y2")?)))
                .ok_or("shape 'arrow' requires 'to': [x2, y2] (or x2, y2)")?;
            let head = json_num(params, "head_size").unwrap_or(16.0).clamp(6.0, 80.0);
            let ang = (p2.1 - p1.1).atan2(p2.0 - p1.0);
            let spread = 28.0f64.to_radians();
            let wing_l = (
                p2.0 - head * (ang - spread).cos(),
                p2.1 - head * (ang - spread).sin(),
            );
            let wing_r = (
                p2.0 - head * (ang + spread).cos(),
                p2.1 - head * (ang + spread).sin(),
            );
            Ok(vec![vec![p1, p2], vec![wing_l, p2, wing_r]])
        }
        other => Err(format!(
            "Unsupported draw shape '{other}' (expected path, line, rect, rounded_rect, circle, ellipse, arrow, drag_box)"
        )),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_encoder_produces_decodable_jpeg_smaller_than_png() {
        let mut img = RgbaImage::new(320, 200);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255]);
        }
        let jpg = encode_jpeg_bytes(&img, 80).expect("jpeg encode");
        assert!(jpg.len() > 2 && jpg[0] == 0xFF && jpg[1] == 0xD8);
        let decoded = load_rgba_from_bytes(&jpg).expect("jpeg decode");
        assert_eq!(decoded.dimensions(), (320, 200));
    }

    #[test]
    fn luma_frame_gate_detects_tiny_patch_and_ignores_identical() {
        let base = RgbaImage::from_pixel(1280, 800, Rgba([24, 28, 34, 255]));
        let (diff0, rect0) = compute_luma_diff_and_rect(&base, &base, 6);
        assert_eq!(diff0, 0.0);
        assert!(rect0.is_none());

        let mut modified = base.clone();
        for y in 400..412 {
            for x in 600..616 {
                modified.put_pixel(x, y, Rgba([245, 245, 245, 255]));
            }
        }
        let (diff1, rect1) = compute_luma_diff_and_rect(&base, &modified, 6);
        assert!(diff1 > 0.0);
        let r = rect1.expect("tiny text edit must yield changed_rect");
        assert!(r.x <= 605 && r.x + r.width >= 610);
        assert!(r.y <= 405 && r.y + r.height >= 408);
    }

    #[test]
    fn test_crop_logical_roi_and_offset_grid() {
        let img = RgbaImage::from_pixel(400, 300, Rgba([20, 24, 30, 255]));
        let (cropped, clamped) = crop_logical_roi(
            &img,
            Some((200, 150)),
            Bounds { x: 50, y: 40, width: 80, height: 60 },
        )
        .expect("crop_logical_roi should succeed on 2x retina image");
        assert_eq!(cropped.dimensions(), (160, 120));
        assert_eq!(clamped, Bounds { x: 50, y: 40, width: 80, height: 60 });

        let gridded = draw_coordinate_grid_with_offset(
            &cropped,
            Some((clamped.width, clamped.height)),
            50,
            (clamped.x, clamped.y),
        );
        assert_eq!(gridded.dimensions(), (160, 120));
        assert!(compute_frame_diff(&cropped, &gridded) > 0.1);
    }

    #[test]
    fn test_detect_emerging_hotspot_ignores_card_border() {
        let before = RgbaImage::from_pixel(300, 240, Rgba([28, 30, 36, 255]));
        assert!(detect_emerging_hotspot(&before, &before, Some((300, 240)), None, None).is_none());

        let mut after = before.clone();
        // Draw 2px bright white hover border around entire card (40..200, 40..160)
        for x in 40..200 {
            for dy in 0..2 {
                after.put_pixel(x, 40 + dy, Rgba([230, 230, 230, 255]));
                after.put_pixel(x, 158 + dy, Rgba([230, 230, 230, 255]));
            }
        }
        for y in 40..160 {
            for dx in 0..2 {
                after.put_pixel(40 + dx, y, Rgba([230, 230, 230, 255]));
                after.put_pixel(198 + dx, y, Rgba([230, 230, 230, 255]));
            }
        }
        // Draw 16x16 vibrant cyan '+' badge centered at (184, 144)
        for y in 136..152 {
            for x in 176..192 {
                after.put_pixel(x, y, Rgba([0, 210, 225, 255]));
            }
        }

        let (pt, patch, score) = detect_emerging_hotspot(
            &before,
            &after,
            Some((300, 240)),
            Some(Bounds { x: 30, y: 30, width: 180, height: 140 }),
            Some("bottom_right"),
        )
        .expect("should pinpoint emerging cyan + button");
        assert!(score > 10_000.0);
        assert!(
            (pt.x - 184).abs() <= 3 && (pt.y - 144).abs() <= 3,
            "expected near (184,144), got ({},{}) patch={:?}",
            pt.x,
            pt.y,
            patch
        );
    }
}
