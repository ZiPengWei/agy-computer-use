"""Cross-platform zero-dependency native offline OCR & substring grounding engine.

- macOS: Dynamically loads Apple's built-in `/System/Library/Frameworks/Vision.framework`
  via PyObjC `objc.loadBundle` (`VNRecognizeTextRequest`, Accurate + `UsesLanguageCorrection=False`,
  ~80ms warm for mixed Chinese/English UI labels) with character-span tight `boundingBoxForRange`.
- Windows: Uses built-in Windows 10/11 WinRT `Windows.Media.Ocr.OcrEngine` (with optional `winocr`
  in-process fast path when installed) — zero mandatory C++ wheels required.
"""

from __future__ import annotations

import difflib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
from typing import Any

from PIL import Image, ImageOps

_COMPACT_SPACE_RE = re.compile(r"\s+")
_PUNCT_TRANS = str.maketrans("", "", ".,:;!?()[]{}<>\"'`~@#$%^&*-_+=|/\\，。：；！？（）【】《》“”‘’、·")

_VISION_STATE: dict[str, Any] = {"loaded": False}


def _normalize_text(text: str) -> str:
    compact = _COMPACT_SPACE_RE.sub("", text).lower()
    stripped = compact.translate(_PUNCT_TRANS)
    return stripped if stripped else compact


def _ensure_macos_vision() -> tuple[Any, Any]:
    if not _VISION_STATE["loaded"]:
        import objc

        vision_ns: dict[str, Any] = {}
        objc.loadBundle(
            "Vision",
            vision_ns,
            bundle_path="/System/Library/Frameworks/Vision.framework",
        )
        objc.registerMetaDataForSelector(
            b"VNImageRequestHandler",
            b"performRequests:error:",
            {"arguments": {3: {"type_modifier": objc._C_OUT}}},
        )
        objc.registerMetaDataForSelector(
            b"VNRecognizedText",
            b"boundingBoxForRange:error:",
            {"arguments": {3: {"type_modifier": objc._C_OUT}}},
        )
        _VISION_STATE["handler_cls"] = vision_ns["VNImageRequestHandler"]
        _VISION_STATE["req_cls"] = vision_ns["VNRecognizeTextRequest"]
        _VISION_STATE["loaded"] = True
    return _VISION_STATE["handler_cls"], _VISION_STATE["req_cls"]


def _vision_box_to_px(
    bb: Any, img_w: int, img_h: int
) -> dict[str, int]:
    """Convert Apple Vision bottom-left normalized CGRect to top-left pixel rect."""
    ox = float(bb.origin.x)
    oy = float(bb.origin.y)
    ow = float(bb.size.width)
    oh = float(bb.size.height)
    x = max(0, int(round(ox * img_w)))
    y = max(0, int(round((1.0 - (oy + oh)) * img_h)))
    w = max(1, int(round(ow * img_w)))
    h = max(1, int(round(oh * img_h)))
    return {"x": x, "y": y, "width": min(w, max(1, img_w - x)), "height": min(h, max(1, img_h - y))}


def _prepare_ocr_image(img: Image.Image, upscale: float, enhance: bool) -> Image.Image:
    out = img.convert("RGB")
    if enhance:
        out = ImageOps.autocontrast(out, cutoff=1)
    if upscale > 1.01:
        nw = max(1, int(round(out.width * upscale)))
        nh = max(1, int(round(out.height * upscale)))
        out = out.resize((nw, nh), Image.Resampling.BICUBIC)
    return out


def _ocr_macos_raw(
    img: Image.Image,
    *,
    upscale: float = 1.0,
    enhance: bool = False,
    languages: list[str] | None = None,
) -> list[dict[str, Any]]:
    import Foundation

    handler_cls, req_cls = _ensure_macos_vision()
    orig_w, orig_h = img.width, img.height
    work_img = _prepare_ocr_image(img, upscale, enhance)

    buf = io.BytesIO()
    work_img.save(buf, format="PNG")
    png_bytes = buf.getvalue()
    ns_data = Foundation.NSData.dataWithBytes_length_(png_bytes, len(png_bytes))

    req = req_cls.alloc().init()
    req.setRecognitionLevel_(0)  # Accurate CRNN
    req.setRecognitionLanguages_(languages or ["zh-Hans", "zh-Hant", "en-US"])
    # CRITICAL: False skips 17s cold spellchecker load -> ~80ms warm & preserves exact UI labels!
    req.setUsesLanguageCorrection_(False)

    handler = handler_cls.alloc().initWithData_options_(
        ns_data, Foundation.NSDictionary.dictionary()
    )
    ok, _err = handler.performRequests_error_([req], None)
    if not ok:
        return []

    lines: list[dict[str, Any]] = []
    for obs in req.results() or []:
        cands = obs.topCandidates_(1) or []
        if not cands:
            continue
        cand = cands[0]
        text = str(cand.string() or "").strip()
        if not text:
            continue
        rect = _vision_box_to_px(obs.boundingBox(), orig_w, orig_h)
        lines.append(
            {
                "text": text,
                "confidence": round(float(cand.confidence()), 3),
                "bounds": rect,
                "center": {"x": rect["x"] + rect["width"] // 2, "y": rect["y"] + rect["height"] // 2},
                "_cand": cand,
                "_orig_size": (orig_w, orig_h),
            }
        )

    lines.sort(key=lambda item: (item["bounds"]["y"] // 14, item["bounds"]["x"]))
    return lines


def _ocr_windows_raw(
    img: Image.Image,
    *,
    upscale: float = 1.0,
    enhance: bool = False,
) -> list[dict[str, Any]]:
    """Native Windows 10/11 WinRT OCR via built-in PowerShell (zero mandatory pip wheels)."""
    orig_w, orig_h = img.width, img.height
    work_img = _prepare_ocr_image(img, upscale, enhance)
    scale_x = orig_w / max(1, work_img.width)
    scale_y = orig_h / max(1, work_img.height)

    fd, tmp_path = tempfile.mkstemp(prefix="cua_win_ocr_", suffix=".png")
    os.close(fd)
    try:
        work_img.save(tmp_path, format="PNG")
        ps_script = r"""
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
    $out += @{ text = $line.Text; words = $words }
}
$out | ConvertTo-Json -Depth 5 -Compress
"""
        env = dict(os.environ)
        env["CUA_OCR_IMG"] = tmp_path
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-Command", ps_script],
            capture_output=True,
            text=True,
            timeout=15.0,
            env=env,
        )
        if proc.returncode != 0 or not proc.stdout.strip():
            return []
        parsed = json.loads(proc.stdout.strip())
        if isinstance(parsed, dict):
            parsed = [parsed]
        lines: list[dict[str, Any]] = []
        for ln in parsed or []:
            words = ln.get("words") or []
            if isinstance(words, dict):
                words = [words]
            if not words:
                continue
            scaled_words: list[dict[str, Any]] = []
            for w in words:
                wx = int(round(float(w["x"]) * scale_x))
                wy = int(round(float(w["y"]) * scale_y))
                ww = max(1, int(round(float(w["width"]) * scale_x)))
                wh = max(1, int(round(float(w["height"]) * scale_y)))
                scaled_words.append(
                    {"text": str(w["text"]), "bounds": {"x": wx, "y": wy, "width": ww, "height": wh}}
                )
            lx = min(w["bounds"]["x"] for w in scaled_words)
            ly = min(w["bounds"]["y"] for w in scaled_words)
            rx = max(w["bounds"]["x"] + w["bounds"]["width"] for w in scaled_words)
            ry = max(w["bounds"]["y"] + w["bounds"]["height"] for w in scaled_words)
            rect = {"x": lx, "y": ly, "width": max(1, rx - lx), "height": max(1, ry - ly)}
            lines.append(
                {
                    "text": str(ln.get("text") or "").strip(),
                    "confidence": 1.0,
                    "bounds": rect,
                    "center": {"x": lx + rect["width"] // 2, "y": ly + rect["height"] // 2},
                    "_words": scaled_words,
                }
            )
        lines.sort(key=lambda item: (item["bounds"]["y"] // 14, item["bounds"]["x"]))
        return lines
    except Exception:
        return []
    finally:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)


def _run_raw_ocr(
    img: Image.Image,
    *,
    upscale: float = 1.0,
    enhance: bool = False,
    languages: list[str] | None = None,
) -> list[dict[str, Any]]:
    if sys.platform == "darwin":
        return _ocr_macos_raw(img, upscale=upscale, enhance=enhance, languages=languages)
    if sys.platform == "win32":
        return _ocr_windows_raw(img, upscale=upscale, enhance=enhance)
    return []


def ocr_image(
    img: Image.Image,
    *,
    upscale: float = 1.0,
    enhance: bool = False,
    languages: list[str] | None = None,
    logical_size: tuple[int, int] | None = None,
) -> list[dict[str, Any]]:
    """Run native offline OCR on a PIL.Image and return JSON-serializable line dicts."""
    raw = _run_raw_ocr(img, upscale=upscale, enhance=enhance, languages=languages)
    sx, sy = _compute_scale_factors(img.size, logical_size)
    out: list[dict[str, Any]] = []
    for item in raw:
        b = _scale_rect(item["bounds"], sx, sy)
        out.append(
            {
                "text": item["text"],
                "confidence": item["confidence"],
                "bounds": b,
                "center": {"x": b["x"] + b["width"] // 2, "y": b["y"] + b["height"] // 2},
            }
        )
    return out


def _compute_scale_factors(
    img_size: tuple[int, int], logical_size: tuple[int, int] | None
) -> tuple[float, float]:
    if logical_size is None:
        return 1.0, 1.0
    sw, sh = img_size
    bw, bh = logical_size
    if sw <= 0 or sh <= 0 or bw <= 0 or bh <= 0:
        return 1.0, 1.0
    rx = sw / bw
    ry = sh / bh
    # Only apply isotropic Retina scaling (avoids distortion if OS attached a child popover)
    if rx > 1.25 and abs(rx - ry) < 0.08:
        return 1.0 / rx, 1.0 / ry
    return 1.0, 1.0


def _scale_rect(rect: dict[str, int], sx: float, sy: float) -> dict[str, int]:
    if sx == 1.0 and sy == 1.0:
        return dict(rect)
    return {
        "x": int(round(rect["x"] * sx)),
        "y": int(round(rect["y"] * sy)),
        "width": max(1, int(round(rect["width"] * sx))),
        "height": max(1, int(round(rect["height"] * sy))),
    }


def _tight_sub_rect(
    line_item: dict[str, Any], orig_start: int, orig_end: int
) -> dict[str, int]:
    """Resolve tight bounding box for character range [orig_start, orig_end) within an OCR line."""
    # macOS Vision character-span tight box via VNRecognizedText.boundingBoxForRange:error:
    cand = line_item.get("_cand")
    orig_size = line_item.get("_orig_size")
    if cand is not None and orig_size is not None and orig_end > orig_start:
        try:
            import Foundation

            rng = Foundation.NSMakeRange(orig_start, orig_end - orig_start)
            sub_obs, _err = cand.boundingBoxForRange_error_(rng, None)
            if sub_obs is not None:
                return _vision_box_to_px(sub_obs.boundingBox(), orig_size[0], orig_size[1])
        except Exception:
            pass

    # Windows word-level tight box
    words = line_item.get("_words")
    if words:
        full_text = line_item["text"]
        cursor = 0
        matched_words: list[dict[str, Any]] = []
        for w in words:
            wt = w["text"]
            pos = full_text.find(wt, cursor)
            if pos < 0:
                pos = cursor
            w_end = pos + len(wt)
            cursor = w_end
            if w_end > orig_start and pos < orig_end:
                matched_words.append(w)
        if matched_words:
            lx = min(w["bounds"]["x"] for w in matched_words)
            ly = min(w["bounds"]["y"] for w in matched_words)
            rx = max(w["bounds"]["x"] + w["bounds"]["width"] for w in matched_words)
            ry = max(w["bounds"]["y"] + w["bounds"]["height"] for w in matched_words)
            return {"x": lx, "y": ly, "width": max(1, rx - lx), "height": max(1, ry - ly)}

    # Proportional horizontal slice fallback
    full_len = max(1, len(line_item["text"]))
    b = line_item["bounds"]
    x0 = b["x"] + int(round(b["width"] * (orig_start / full_len)))
    x1 = b["x"] + int(round(b["width"] * (orig_end / full_len)))
    return {
        "x": x0,
        "y": b["y"],
        "width": max(4, x1 - x0),
        "height": b["height"],
    }


def _build_norm_index(raw_text: str) -> tuple[str, list[int]]:
    """Map each character in normalized text back to its index in raw_text."""
    norm_chars: list[str] = []
    idx_map: list[int] = []
    for i, ch in enumerate(raw_text):
        nc = _normalize_text(ch)
        for c in nc:
            norm_chars.append(c)
            idx_map.append(i)
    return "".join(norm_chars), idx_map


def _search_lines(
    lines: list[dict[str, Any]],
    queries: list[str],
    *,
    match: str,
    fuzzy: bool,
    sx: float,
    sy: float,
) -> list[dict[str, Any]]:
    hits: list[dict[str, Any]] = []
    seen_centers: set[tuple[int, int, str]] = set()

    for q_raw in queries:
        q_norm = _normalize_text(q_raw)
        if not q_norm:
            continue

        # 1. Exact / substring match pass
        for ln in lines:
            raw_text = ln["text"]
            norm_text, idx_map = _build_norm_index(raw_text)
            if not norm_text:
                continue

            if match == "exact":
                if norm_text == q_norm:
                    b = _scale_rect(ln["bounds"], sx, sy)
                    key = (b["x"] // 6, b["y"] // 6, q_norm)
                    if key not in seen_centers:
                        seen_centers.add(key)
                        hits.append(
                            {
                                "text": raw_text,
                                "matched": raw_text,
                                "query": q_raw,
                                "source": "ocr",
                                "score": 1.0,
                                "bounds": b,
                                "center": {"x": b["x"] + b["width"] // 2, "y": b["y"] + b["height"] // 2},
                            }
                        )
                continue

            pos = 0
            while True:
                found = norm_text.find(q_norm, pos)
                if found < 0:
                    break
                end = found + len(q_norm)
                orig_s = idx_map[found]
                orig_e = idx_map[end - 1] + 1
                sub_rect = _tight_sub_rect(ln, orig_s, orig_e)
                b = _scale_rect(sub_rect, sx, sy)
                key = (b["x"] // 6, b["y"] // 6, q_norm)
                if key not in seen_centers:
                    seen_centers.add(key)
                    hits.append(
                        {
                            "text": raw_text,
                            "matched": raw_text[orig_s:orig_e],
                            "query": q_raw,
                            "source": "ocr",
                            "score": 1.0,
                            "bounds": b,
                            "center": {"x": b["x"] + b["width"] // 2, "y": b["y"] + b["height"] // 2},
                        }
                    )
                pos = end

    if hits or not fuzzy:
        return hits

    # 2. Sliding-window fuzzy fallback for queries len >= 3
    for q_raw in queries:
        q_norm = _normalize_text(q_raw)
        q_len = len(q_norm)
        if q_len < 3:
            continue
        for ln in lines:
            raw_text = ln["text"]
            norm_text, idx_map = _build_norm_index(raw_text)
            n = len(norm_text)
            if n < 2:
                continue
            best_ratio = 0.0
            best_span: tuple[int, int] | None = None
            for wl in sorted({w for w in (q_len - 1, q_len, q_len + 1) if 1 <= w <= n}):
                for start in range(0, n - wl + 1):
                    end = start + wl
                    ratio = difflib.SequenceMatcher(None, q_norm, norm_text[start:end]).ratio()
                    if ratio > best_ratio:
                        best_ratio = ratio
                        best_span = (start, end)
            if best_span is not None and best_ratio >= 0.68:
                orig_s = idx_map[best_span[0]]
                orig_e = idx_map[best_span[1] - 1] + 1
                sub_rect = _tight_sub_rect(ln, orig_s, orig_e)
                b = _scale_rect(sub_rect, sx, sy)
                hits.append(
                    {
                        "text": raw_text,
                        "matched": raw_text[orig_s:orig_e],
                        "query": q_raw,
                        "source": "ocr_fuzzy",
                        "score": round(best_ratio, 3),
                        "bounds": b,
                        "center": {"x": b["x"] + b["width"] // 2, "y": b["y"] + b["height"] // 2},
                    }
                )

    hits.sort(key=lambda h: (-h["score"], h["bounds"]["y"] // 14, h["bounds"]["x"]))
    return hits


def find_text_in_image(
    img: Image.Image,
    query: str,
    *,
    match: str = "contains",
    fuzzy: bool = True,
    logical_size: tuple[int, int] | None = None,
    languages: list[str] | None = None,
) -> list[dict[str, Any]]:
    """Locate visible text (supports '|' OR queries) via native offline OCR with auto-upscale retry."""
    queries = [q.strip() for q in str(query or "").split("|") if q.strip()]
    if not queries:
        return []

    sx, sy = _compute_scale_factors(img.size, logical_size)

    # Pass 1: native scale (~80ms warm on macOS Vision)
    lines = _run_raw_ocr(img, upscale=1.0, enhance=False, languages=languages)
    hits = _search_lines(lines, queries, match=match, fuzzy=False, sx=sx, sy=sy)
    if hits:
        return hits

    # Pass 2: high-contrast 2x upscale retry for tiny/dark UI buttons
    if max(img.width, img.height) <= 1400:
        lines_hi = _run_raw_ocr(img, upscale=2.0, enhance=True, languages=languages)
        hits = _search_lines(lines_hi, queries, match=match, fuzzy=False, sx=sx, sy=sy)
        if hits:
            return hits
        if fuzzy:
            hits = _search_lines(lines_hi, queries, match=match, fuzzy=True, sx=sx, sy=sy)
            if hits:
                return hits

    if fuzzy:
        return _search_lines(lines, queries, match=match, fuzzy=True, sx=sx, sy=sy)
    return []
