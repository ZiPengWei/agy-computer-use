use std::collections::HashSet;
use std::fs;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use image::imageops::{resize, FilterType};
use image::RgbaImage;
use serde::Deserialize;

use crate::types::{Bounds, OcrLine, Point, TextMatch};
use crate::vision_tools::{
    autocontrast_rgb, compute_downscale_factors, encode_png_bytes, fuzzy_similarity,
    normalize_text, normalize_with_spans,
};
use crate::windows::CREATE_NO_WINDOW;

#[derive(Deserialize)]
struct PsWord {
    text: String,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Deserialize)]
struct PsLine {
    text: String,
    words: Vec<PsWord>,
}

struct WinOcrRawLine {
    text: String,
    bounds: Bounds,
    words: Vec<(String, Bounds)>,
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

fn run_winrt_ocr_pass(img: &RgbaImage, upscale: f64, enhance: bool) -> Vec<WinOcrRawLine> {
    let (orig_w, orig_h) = (img.width(), img.height());
    let work_img = if enhance || upscale > 1.01 {
        let base = if enhance { autocontrast_rgb(img) } else { img.clone() };
        if upscale > 1.01 {
            let nw = ((base.width() as f64) * upscale).round().max(1.0) as u32;
            let nh = ((base.height() as f64) * upscale).round().max(1.0) as u32;
            resize(&base, nw, nh, FilterType::CatmullRom)
        } else {
            base
        }
    } else {
        img.clone()
    };

    let Ok(png) = encode_png_bytes(&work_img) else {
        return Vec::new();
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("cua_win_ocr_{}_{nanos}.png", std::process::id()));
    if fs::write(&tmp, &png).is_err() {
        return Vec::new();
    }

    let ps_script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($WinRtTask, $ResultType) {
    $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
    $netTask = $asTask.Invoke($null, @($WinRtTask))
    $netTask.Wait(-1) | Out-Null
    $netTask.Result
}
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:CUA_OCR_IMG)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
$res = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
$out = @()
foreach ($line in $res.Lines) {
    $words = @()
    foreach ($w in $line.Words) {
        $r = $w.BoundingRect
        $words += @{ text = $w.Text; x = [int][math]::Round($r.X); y = [int][math]::Round($r.Y); width = [int][math]::Round($r.Width); height = [int][math]::Round($r.Height) }
    }
    $out += @{ text = $line.Text; words = @($words) }
}
ConvertTo-Json -InputObject @($out) -Depth 5 -Compress
"#;

    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", ps_script])
        .env("CUA_OCR_IMG", &tmp)
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = fs::remove_file(&tmp);

    let Ok(out) = out else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let parsed: Vec<PsLine> = serde_json::from_str(trimmed)
        .or_else(|_| serde_json::from_str::<PsLine>(trimmed).map(|one| vec![one]))
        .unwrap_or_default();

    let sx = (orig_w as f64) / (work_img.width().max(1) as f64);
    let sy = (orig_h as f64) / (work_img.height().max(1) as f64);
    let mut lines = Vec::new();
    for ln in parsed {
        if ln.words.is_empty() {
            continue;
        }
        let words: Vec<(String, Bounds)> = ln
            .words
            .into_iter()
            .map(|w| {
                (
                    w.text,
                    scale_bounds(
                        Bounds {
                            x: w.x,
                            y: w.y,
                            width: w.width.max(1),
                            height: w.height.max(1),
                        },
                        sx,
                        sy,
                    ),
                )
            })
            .collect();
        let lx = words.iter().map(|(_, b)| b.x).min().unwrap_or(0);
        let ly = words.iter().map(|(_, b)| b.y).min().unwrap_or(0);
        let rx = words.iter().map(|(_, b)| b.x + b.width).max().unwrap_or(lx + 1);
        let ry = words.iter().map(|(_, b)| b.y + b.height).max().unwrap_or(ly + 1);
        lines.push(WinOcrRawLine {
            text: ln.text.trim().to_string(),
            bounds: Bounds {
                x: lx,
                y: ly,
                width: (rx - lx).max(1),
                height: (ry - ly).max(1),
            },
            words,
        });
    }
    lines.sort_by_key(|l| (l.bounds.y / 14, l.bounds.x));
    lines
}

fn tight_word_rect(ln: &WinOcrRawLine, byte_s: usize, byte_e: usize) -> Bounds {
    let mut cursor = 0usize;
    let mut matched = Vec::new();
    for (wt, wb) in &ln.words {
        let pos = ln.text[cursor..].find(wt.as_str()).map(|p| p + cursor).unwrap_or(cursor);
        let end = pos + wt.len();
        cursor = end;
        if end > byte_s && pos < byte_e {
            matched.push(*wb);
        }
    }
    if !matched.is_empty() {
        let lx = matched.iter().map(|b| b.x).min().unwrap_or(0);
        let ly = matched.iter().map(|b| b.y).min().unwrap_or(0);
        let rx = matched.iter().map(|b| b.x + b.width).max().unwrap_or(lx + 1);
        let ry = matched.iter().map(|b| b.y + b.height).max().unwrap_or(ly + 1);
        return Bounds {
            x: lx,
            y: ly,
            width: (rx - lx).max(1),
            height: (ry - ly).max(1),
        };
    }
    ln.bounds
}

pub fn ocr_image(img: &RgbaImage, logical_size: Option<(i32, i32)>) -> Vec<OcrLine> {
    let (sx, sy) = compute_downscale_factors((img.width(), img.height()), logical_size);
    run_winrt_ocr_pass(img, 1.0, false)
        .into_iter()
        .map(|ln| {
            let b = scale_bounds(ln.bounds, sx, sy);
            OcrLine {
                text: ln.text,
                confidence: 1.0,
                bounds: b,
                center: Point { x: b.x + b.width / 2, y: b.y + b.height / 2 },
            }
        })
        .collect()
}

fn search_lines(
    lines: &[WinOcrRawLine],
    queries: &[&str],
    match_mode: &str,
    fuzzy: bool,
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
            let n_chars: Vec<char> = norm_text.chars().collect();
            if n_chars.is_empty() {
                continue;
            }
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
                        let sub = tight_word_rect(ln, byte_s, byte_e);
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
                    let sub = tight_word_rect(ln, byte_s, byte_e);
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
    hits.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    hits
}

pub fn find_text_in_image(
    img: &RgbaImage,
    query: &str,
    match_mode: &str,
    fuzzy: bool,
    logical_size: Option<(i32, i32)>,
) -> Vec<TextMatch> {
    let queries: Vec<&str> = query.split('|').map(str::trim).filter(|s| !s.is_empty()).collect();
    if queries.is_empty() {
        return Vec::new();
    }
    let (sx, sy) = compute_downscale_factors((img.width(), img.height()), logical_size);
    let lines = run_winrt_ocr_pass(img, 1.0, false);
    let hits = search_lines(&lines, &queries, match_mode, false, sx, sy);
    if !hits.is_empty() {
        return hits;
    }
    if img.width().max(img.height()) <= 1400 {
        let hi = run_winrt_ocr_pass(img, 2.0, true);
        let hits_hi = search_lines(&hi, &queries, match_mode, false, sx, sy);
        if !hits_hi.is_empty() {
            return hits_hi;
        }
        if fuzzy {
            let hits_f = search_lines(&hi, &queries, match_mode, true, sx, sy);
            if !hits_f.is_empty() {
                return hits_f;
            }
        }
    }
    if fuzzy {
        return search_lines(&lines, &queries, match_mode, true, sx, sy);
    }
    Vec::new()
}
