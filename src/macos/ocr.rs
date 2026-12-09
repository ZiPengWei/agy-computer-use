use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr;

use image::imageops::{resize, FilterType};
use image::RgbaImage;
use objc::runtime::{Object, BOOL, NO};
use objc::{class, msg_send, sel, sel_impl};

use crate::macos::ax::{
    nsstring_from_str, nsstring_to_string, AutoReleasePool, CGRect, NSRange,
};
use crate::types::{Bounds, OcrLine, Point, TextMatch};
use crate::vision_tools::{
    autocontrast_rgb, compute_downscale_factors, fuzzy_similarity, normalize_text,
    normalize_with_spans,
};

#[link(name = "Vision", kind = "framework")]
extern "C" {}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGDataProviderCreateWithData(
        info: *mut c_void,
        data: *const c_void,
        size: usize,
        release_data: *const c_void,
    ) -> *mut c_void;
    fn CGDataProviderRelease(provider: *mut c_void);
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
        provider: *mut c_void,
        decode: *const f64,
        should_interpolate: bool,
        intent: i32,
    ) -> *mut c_void;
    fn CGImageRelease(image: *mut c_void);
}

fn vision_box_to_px(bb: CGRect, img_w: u32, img_h: u32) -> Bounds {
    let w_f = img_w as f64;
    let h_f = img_h as f64;
    let x = (bb.origin.x * w_f).round().max(0.0) as i32;
    let y = ((1.0 - (bb.origin.y + bb.size.height)) * h_f).round().max(0.0) as i32;
    let w = (bb.size.width * w_f).round().max(1.0) as i32;
    let h = (bb.size.height * h_f).round().max(1.0) as i32;
    Bounds {
        x,
        y,
        width: w.min((img_w as i32 - x).max(1)),
        height: h.min((img_h as i32 - y).max(1)),
    }
}

fn scale_bounds(b: Bounds, sx: f64, sy: f64) -> Bounds {
    if (sx - 1.0).abs() < 1e-6 && (sy - 1.0).abs() < 1e-6 {
        return b;
    }
    Bounds {
        x: ((b.x as f64) * sx).round() as i32,
        y: ((b.y as f64) * sy).round() as i32,
        width: (((b.width as f64) * sx).round() as i32).max(1),
        height: (((b.height as f64) * sy).round() as i32).max(1),
    }
}

struct VisionRawLine {
    text: String,
    confidence: f64,
    bounds: Bounds,
    cand: *mut Object, // valid while parent AutoReleasePool is alive
}

unsafe fn run_vision_pass(
    img: &RgbaImage,
    upscale: f64,
    enhance: bool,
) -> Vec<VisionRawLine> {
    let (orig_w, orig_h) = (img.width(), img.height());
    let owned_work: Option<RgbaImage> = if enhance || upscale > 1.01 {
        let base = if enhance { autocontrast_rgb(img) } else { img.clone() };
        if upscale > 1.01 {
            let nw = ((base.width() as f64) * upscale).round().max(1.0) as u32;
            let nh = ((base.height() as f64) * upscale).round().max(1.0) as u32;
            Some(resize(&base, nw, nh, FilterType::CatmullRom))
        } else {
            Some(base)
        }
    } else if img.width() > 1920 {
        let scale = 1920.0 / (img.width() as f64);
        let nh = ((img.height() as f64) * scale).round().max(1.0) as u32;
        Some(resize(img, 1920, nh, FilterType::Triangle))
    } else {
        None
    };
    let work_ref: &RgbaImage = owned_work.as_ref().unwrap_or(img);
    let raw = work_ref.as_raw();

    let cs = CGColorSpaceCreateDeviceRGB();
    if cs.is_null() {
        return Vec::new();
    }
    let provider = CGDataProviderCreateWithData(
        ptr::null_mut(),
        raw.as_ptr() as *const c_void,
        raw.len(),
        ptr::null(),
    );
    if provider.is_null() {
        CGColorSpaceRelease(cs);
        return Vec::new();
    }
    // kCGImageAlphaNoneSkipLast (5) | kCGBitmapByteOrder32Big (16384) = 16389
    let cg_img = CGImageCreate(
        work_ref.width() as usize,
        work_ref.height() as usize,
        8,
        32,
        (work_ref.width() as usize) * 4,
        cs,
        16389,
        provider,
        ptr::null(),
        false,
        0,
    );
    CGDataProviderRelease(provider);
    CGColorSpaceRelease(cs);
    if cg_img.is_null() {
        return Vec::new();
    }

    let req_alloc: *mut Object = msg_send![class!(VNRecognizeTextRequest), alloc];
    let req: *mut Object = msg_send![req_alloc, init];
    if req.is_null() {
        CGImageRelease(cg_img);
        return Vec::new();
    }
    let _: *mut Object = msg_send![req, autorelease];

    let _: () = msg_send![req, setRecognitionLevel: 0isize]; // Accurate CRNN
    let _: () = msg_send![req, setUsesLanguageCorrection: NO]; // ~60ms warm, preserves exact UI labels

    let langs: [*mut Object; 3] = [
        nsstring_from_str("zh-Hans"),
        nsstring_from_str("zh-Hant"),
        nsstring_from_str("en-US"),
    ];
    let lang_arr: *mut Object = msg_send![
        class!(NSArray),
        arrayWithObjects: langs.as_ptr()
        count: langs.len()
    ];
    let _: () = msg_send![req, setRecognitionLanguages: lang_arr];

    let empty_dict: *mut Object = msg_send![class!(NSDictionary), dictionary];
    let handler_alloc: *mut Object = msg_send![class!(VNImageRequestHandler), alloc];
    let handler: *mut Object = msg_send![
        handler_alloc,
        initWithCGImage: cg_img
        options: empty_dict
    ];
    if handler.is_null() {
        CGImageRelease(cg_img);
        return Vec::new();
    }
    let _: *mut Object = msg_send![handler, autorelease];

    let reqs_arr: *mut Object = msg_send![class!(NSArray), arrayWithObject: req];
    let mut err: *mut Object = ptr::null_mut();
    let ok: BOOL = msg_send![handler, performRequests: reqs_arr error: &mut err];
    CGImageRelease(cg_img);
    if ok == NO {
        return Vec::new();
    }

    let results: *mut Object = msg_send![req, results];
    if results.is_null() {
        return Vec::new();
    }
    let count: usize = msg_send![results, count];
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let obs: *mut Object = msg_send![results, objectAtIndex: i];
        if obs.is_null() {
            continue;
        }
        let cands: *mut Object = msg_send![obs, topCandidates: 1usize];
        if cands.is_null() {
            continue;
        }
        let cc: usize = msg_send![cands, count];
        if cc == 0 {
            continue;
        }
        let cand: *mut Object = msg_send![cands, objectAtIndex: 0usize];
        if cand.is_null() {
            continue;
        }
        let s_obj: *mut Object = msg_send![cand, string];
        let text = nsstring_to_string(s_obj).trim().to_string();
        if text.is_empty() {
            continue;
        }
        let conf: f32 = msg_send![cand, confidence];
        let bb: CGRect = msg_send![obs, boundingBox];
        let rect = vision_box_to_px(bb, orig_w, orig_h);
        out.push(VisionRawLine {
            text,
            confidence: ((conf as f64) * 1000.0).round() / 1000.0,
            bounds: rect,
            cand,
        });
    }
    out.sort_by_key(|ln| (ln.bounds.y / 14, ln.bounds.x));
    out
}

unsafe fn tight_sub_rect(
    ln: &VisionRawLine,
    byte_start: usize,
    byte_end: usize,
    orig_w: u32,
    orig_h: u32,
) -> Bounds {
    if !ln.cand.is_null() && byte_end > byte_start && byte_end <= ln.text.len() {
        let utf16_loc = ln.text[..byte_start].encode_utf16().count();
        let utf16_len = ln.text[byte_start..byte_end].encode_utf16().count();
        if utf16_len > 0 {
            let rng = NSRange {
                location: utf16_loc,
                length: utf16_len,
            };
            let mut err: *mut Object = ptr::null_mut();
            let sub_obs: *mut Object = msg_send![ln.cand, boundingBoxForRange: rng error: &mut err];
            if !sub_obs.is_null() {
                let bb: CGRect = msg_send![sub_obs, boundingBox];
                return vision_box_to_px(bb, orig_w, orig_h);
            }
        }
    }
    // Proportional slice fallback
    let total_chars = ln.text.chars().count().max(1) as f64;
    let c_start = ln.text[..byte_start.min(ln.text.len())].chars().count() as f64;
    let c_end = ln.text[..byte_end.min(ln.text.len())].chars().count() as f64;
    let x0 = ln.bounds.x + ((ln.bounds.width as f64) * (c_start / total_chars)).round() as i32;
    let x1 = ln.bounds.x + ((ln.bounds.width as f64) * (c_end / total_chars)).round() as i32;
    Bounds {
        x: x0,
        y: ln.bounds.y,
        width: (x1 - x0).max(4),
        height: ln.bounds.height,
    }
}

pub fn ocr_image(img: &RgbaImage, logical_size: Option<(i32, i32)>) -> Vec<OcrLine> {
    let _pool = AutoReleasePool::new();
    let (sx, sy) = compute_downscale_factors((img.width(), img.height()), logical_size);
    let raw = unsafe { run_vision_pass(img, 1.0, false) };
    raw.into_iter()
        .map(|ln| {
            let b = scale_bounds(ln.bounds, sx, sy);
            OcrLine {
                text: ln.text,
                confidence: ln.confidence,
                bounds: b,
                center: Point {
                    x: b.x + b.width / 2,
                    y: b.y + b.height / 2,
                },
            }
        })
        .collect()
}

unsafe fn search_vision_lines(
    lines: &[VisionRawLine],
    queries: &[&str],
    match_mode: &str,
    fuzzy: bool,
    orig_w: u32,
    orig_h: u32,
    sx: f64,
    sy: f64,
) -> Vec<TextMatch> {
    let mut hits = Vec::new();
    let mut seen: HashSet<(i32, i32, String)> = HashSet::new();

    for &q_raw in queries {
        let q_norm = normalize_text(q_raw);
        if q_norm.is_empty() {
            continue;
        }
        let q_chars: Vec<char> = q_norm.chars().collect();
        let q_len = q_chars.len();

        for ln in lines {
            let (norm_text, spans) = normalize_with_spans(&ln.text);
            if norm_text.is_empty() {
                continue;
            }
            let n_chars: Vec<char> = norm_text.chars().collect();

            if match_mode == "exact" {
                if norm_text == q_norm || ln.text.trim().eq_ignore_ascii_case(q_raw.trim()) {
                    let b = scale_bounds(ln.bounds, sx, sy);
                    if seen.insert((b.x / 6, b.y / 6, q_norm.clone())) {
                        hits.push(TextMatch {
                            index: 0,
                            text: ln.text.clone(),
                            matched: ln.text.clone(),
                            query: q_raw.to_string(),
                            source: "ocr".into(),
                            role: String::new(),
                            element_id: 0,
                            element_token: String::new(),
                            snapshot_id: String::new(),
                            score: 1.0,
                            bounds: b,
                            center: Point { x: b.x + b.width / 2, y: b.y + b.height / 2 },
                            screen_center: Point::default(),
                        });
                    }
                }
                continue;
            }

            if q_len <= n_chars.len() {
                let mut pos = 0usize;
                while pos + q_len <= n_chars.len() {
                    if n_chars[pos..pos + q_len] == q_chars[..] {
                        let byte_s = spans[pos].0;
                        let byte_e = spans[pos + q_len - 1].1;
                        let sub = tight_sub_rect(ln, byte_s, byte_e, orig_w, orig_h);
                        let b = scale_bounds(sub, sx, sy);
                        if seen.insert((b.x / 6, b.y / 6, q_norm.clone())) {
                            hits.push(TextMatch {
                                index: 0,
                                text: ln.text.clone(),
                                matched: ln.text[byte_s..byte_e].to_string(),
                                query: q_raw.to_string(),
                                source: "ocr".into(),
                                role: String::new(),
                                element_id: 0,
                                element_token: String::new(),
                                snapshot_id: String::new(),
                                score: 1.0,
                                bounds: b,
                                center: Point { x: b.x + b.width / 2, y: b.y + b.height / 2 },
                                screen_center: Point::default(),
                            });
                        }
                        pos += q_len;
                    } else {
                        pos += 1;
                    }
                }
            }
        }
    }

    if !hits.is_empty() || !fuzzy {
        return hits;
    }

    // Sliding-window fuzzy fallback for queries >= 3 chars
    for &q_raw in queries {
        let q_norm = normalize_text(q_raw);
        let q_len = q_norm.chars().count();
        if q_len < 3 {
            continue;
        }
        for ln in lines {
            let (norm_text, spans) = normalize_with_spans(&ln.text);
            let n_chars: Vec<char> = norm_text.chars().collect();
            let n = n_chars.len();
            if n < 2 {
                continue;
            }
            let mut best_ratio = 0.0f64;
            let mut best_span: Option<(usize, usize)> = None;
            for wl in [q_len.saturating_sub(1), q_len, q_len + 1] {
                if wl < 1 || wl > n {
                    continue;
                }
                for start in 0..=(n - wl) {
                    let slice: String = n_chars[start..start + wl].iter().collect();
                    let ratio = fuzzy_similarity(&q_norm, &slice);
                    if ratio > best_ratio {
                        best_ratio = ratio;
                        best_span = Some((start, start + wl));
                    }
                }
            }
            if let Some((s_idx, e_idx)) = best_span {
                if best_ratio >= 0.68 {
                    let byte_s = spans[s_idx].0;
                    let byte_e = spans[e_idx - 1].1;
                    let sub = tight_sub_rect(ln, byte_s, byte_e, orig_w, orig_h);
                    let b = scale_bounds(sub, sx, sy);
                    hits.push(TextMatch {
                        index: 0,
                        text: ln.text.clone(),
                        matched: ln.text[byte_s..byte_e].to_string(),
                        query: q_raw.to_string(),
                        source: "ocr_fuzzy".into(),
                        role: String::new(),
                        element_id: 0,
                        element_token: String::new(),
                        snapshot_id: String::new(),
                        score: (best_ratio * 1000.0).round() / 1000.0,
                        bounds: b,
                        center: Point { x: b.x + b.width / 2, y: b.y + b.height / 2 },
                        screen_center: Point::default(),
                    });
                }
            }
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| (a.bounds.y / 14).cmp(&(b.bounds.y / 14)))
            .then_with(|| a.bounds.x.cmp(&b.bounds.x))
    });
    hits
}

pub fn find_text_in_image(
    img: &RgbaImage,
    query: &str,
    match_mode: &str,
    fuzzy: bool,
    logical_size: Option<(i32, i32)>,
) -> Vec<TextMatch> {
    let queries: Vec<&str> = query
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if queries.is_empty() {
        return Vec::new();
    }

    let (sx, sy) = compute_downscale_factors((img.width(), img.height()), logical_size);
    let _pool = AutoReleasePool::new();
    unsafe {
        let lines = run_vision_pass(img, 1.0, false);
        let hits = search_vision_lines(&lines, &queries, match_mode, false, img.width(), img.height(), sx, sy);
        if !hits.is_empty() {
            return hits;
        }

        if img.width().max(img.height()) <= 1400 {
            let lines_hi = run_vision_pass(img, 2.0, true);
            let hits_hi = search_vision_lines(&lines_hi, &queries, match_mode, false, img.width(), img.height(), sx, sy);
            if !hits_hi.is_empty() {
                return hits_hi;
            }
            if fuzzy {
                let hits_f = search_vision_lines(&lines_hi, &queries, match_mode, true, img.width(), img.height(), sx, sy);
                if !hits_f.is_empty() {
                    return hits_f;
                }
            }
        }

        if fuzzy {
            return search_vision_lines(&lines, &queries, match_mode, true, img.width(), img.height(), sx, sy);
        }
    }
    Vec::new()
}
