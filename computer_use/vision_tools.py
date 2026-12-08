"""Zero-dependency pure-Pillow visual utilities: frame-diff, Set-of-Marks & ZNCC icon matching."""

from __future__ import annotations

import math
from typing import Any

from PIL import Image, ImageDraw


def compute_frame_diff(img_a: Image.Image, img_b: Image.Image) -> float:
    """Compute normalized visual difference percentage (0.0..100.0) in <1ms using 64x64 grayscale."""
    a = img_a.convert("L").resize((64, 64), Image.Resampling.BILINEAR)
    b = img_b.convert("L").resize((64, 64), Image.Resampling.BILINEAR)
    pa = a.tobytes()
    pb = b.tobytes()
    total_diff = sum(abs(x - y) for x, y in zip(pa, pb))
    return round((total_diff / (len(pa) * 255.0)) * 100.0, 4)


def format_elements_table(elements: list[dict[str, Any]], *, limit: int = 100) -> str:
    """Format accessibility UI elements into an ultra-compact token-efficient text table."""
    if not elements:
        return "(no accessible UI controls found)"
    lines: list[str] = []
    for el in elements[:limit]:
        eid = el.get("id", 0)
        role = el.get("role", "Control")
        label = str(el.get("label") or "").replace("\n", " ").strip()
        val = str(el.get("value") or "").replace("\n", " ").strip()
        c = el.get("center") or {}
        b = el.get("bounds") or {}
        cx, cy = c.get("x", 0), c.get("y", 0)
        bw, bh = b.get("width", 0), b.get("height", 0)
        parts = [f"[{eid}] {role}"]
        if label:
            parts.append(f'"{label}"')
        if val and val != label:
            parts.append(f'val="{val[:40]}"')
        parts.append(f"@({cx},{cy}) [{bw}x{bh}]")
        lines.append(" ".join(parts))
    if len(elements) > limit:
        lines.append(f"... (+{len(elements) - limit} more controls)")
    return "\n".join(lines)


def draw_set_of_marks(
    img: Image.Image,
    elements: list[dict[str, Any]],
    *,
    logical_size: tuple[int, int] | None = None,
) -> Image.Image:
    """Overlay crisp numbered Set-of-Marks `[id]` tags onto a copy of `img`."""
    annotated = img.convert("RGB").copy()
    draw = ImageDraw.Draw(annotated)

    sx, sy = 1.0, 1.0
    if logical_size is not None and logical_size[0] > 0 and logical_size[1] > 0:
        rx = annotated.width / logical_size[0]
        ry = annotated.height / logical_size[1]
        if rx > 1.25 and abs(rx - ry) < 0.08:
            sx, sy = rx, ry

    colors = [
        (255, 110, 48),
        (38, 178, 255),
        (42, 204, 134),
        (168, 128, 255),
    ]
    for el in elements:
        eid = int(el.get("id", 0))
        b = el.get("bounds") or {}
        x0 = int(round(b.get("x", 0) * sx))
        y0 = int(round(b.get("y", 0) * sy))
        x1 = int(round((b.get("x", 0) + b.get("width", 0)) * sx))
        y1 = int(round((b.get("y", 0) + b.get("height", 0)) * sy))
        if x1 <= x0 or y1 <= y0:
            continue
        col = colors[(eid - 1) % len(colors)]
        draw.rectangle([x0, y0, x1, y1], outline=col, width=2)
        tag = str(eid)
        tw = max(14, len(tag) * 7 + 6)
        th = 14
        ty0 = max(0, y0 - th) if y0 >= th else y0
        draw.rectangle([x0, ty0, min(annotated.width - 1, x0 + tw), min(annotated.height - 1, ty0 + th)], fill=col)
        draw.text((x0 + 3, ty0 + 1), tag, fill=(255, 255, 255))

    return annotated


def _zncc_patch(
    hay_bytes: bytes,
    hay_w: int,
    x0: int,
    y0: int,
    tpl_centered: list[float],
    tpl_norm: float,
    tw: int,
    th: int,
) -> float:
    if tpl_norm <= 1e-6:
        return 0.0
    vals: list[int] = []
    for row in range(th):
        off = (y0 + row) * hay_w + x0
        vals.extend(hay_bytes[off : off + tw])
    n = len(vals)
    mean_h = sum(vals) / n
    dot = 0.0
    var_h = 0.0
    for h_val, t_val in zip(vals, tpl_centered):
        dh = h_val - mean_h
        dot += dh * t_val
        var_h += dh * dh
    denom = math.sqrt(var_h) * tpl_norm
    return (dot / denom) if denom > 1e-6 else 0.0


def find_icon_template(
    haystack: Image.Image,
    needle: Image.Image,
    *,
    threshold: float = 0.82,
    max_matches: int = 5,
) -> list[dict[str, Any]]:
    """Pure-Pillow coarse-to-fine grayscale ZNCC template matching (zero OpenCV/NumPy)."""
    hay_l = haystack.convert("L")
    ndl_l = needle.convert("L")
    hw, hh = hay_l.size
    tw, th = ndl_l.size
    if tw < 4 or th < 4 or tw > hw or th > hh:
        return []

    # Step 1: Coarse search (2x downsample when large for speed)
    use_coarse = hw >= 160 and hh >= 160 and tw >= 12 and th >= 12
    coarse_candidates: list[tuple[float, int, int]] = []

    if use_coarse:
        chw, chh = max(1, hw // 2), max(1, hh // 2)
        ctw, cth = max(4, tw // 2), max(4, th // 2)
        chay = hay_l.resize((chw, chh), Image.Resampling.BILINEAR)
        cndl = ndl_l.resize((ctw, cth), Image.Resampling.BILINEAR)
        c_hay_b = chay.tobytes()
        c_tpl_raw = list(cndl.tobytes())
        c_mean = sum(c_tpl_raw) / len(c_tpl_raw)
        c_centered = [v - c_mean for v in c_tpl_raw]
        c_norm = math.sqrt(sum(v * v for v in c_centered))
        stride = 2 if (chw * chh > 120_000) else 1
        coarse_thresh = max(0.55, threshold - 0.16)
        for y in range(0, chh - cth + 1, stride):
            for x in range(0, chw - ctw + 1, stride):
                sc = _zncc_patch(c_hay_b, chw, x, y, c_centered, c_norm, ctw, cth)
                if sc >= coarse_thresh:
                    coarse_candidates.append((sc, x * 2, y * 2))
        coarse_candidates.sort(key=lambda item: -item[0])
        coarse_candidates = coarse_candidates[:40]
    else:
        for y in range(0, hh - th + 1, 2):
            for x in range(0, hw - tw + 1, 2):
                coarse_candidates.append((1.0, x, y))

    # Step 2: Full-resolution ZNCC refinement around top coarse candidates
    hay_b = hay_l.tobytes()
    tpl_raw = list(ndl_l.tobytes())
    t_mean = sum(tpl_raw) / len(tpl_raw)
    t_centered = [v - t_mean for v in tpl_raw]
    t_norm = math.sqrt(sum(v * v for v in t_centered))

    refined: list[tuple[float, int, int]] = []
    tested: set[tuple[int, int]] = set()
    rad = 3 if use_coarse else 1

    for _, cx0, cy0 in coarse_candidates:
        best_sc = -1.0
        best_xy = (cx0, cy0)
        for dy in range(-rad, rad + 1):
            yy = cy0 + dy
            if yy < 0 or yy > hh - th:
                continue
            for dx in range(-rad, rad + 1):
                xx = cx0 + dx
                if xx < 0 or xx > hw - tw or (xx, yy) in tested:
                    continue
                tested.add((xx, yy))
                sc = _zncc_patch(hay_b, hw, xx, yy, t_centered, t_norm, tw, th)
                if sc > best_sc:
                    best_sc = sc
                    best_xy = (xx, yy)
        if best_sc >= threshold:
            refined.append((best_sc, best_xy[0], best_xy[1]))

    # Step 3: Non-maximum suppression
    refined.sort(key=lambda item: -item[0])
    out: list[dict[str, Any]] = []
    for sc, rx, ry in refined:
        if any(abs(rx - m["bounds"]["x"]) < tw * 0.6 and abs(ry - m["bounds"]["y"]) < th * 0.6 for m in out):
            continue
        out.append(
            {
                "score": round(sc, 4),
                "bounds": {"x": rx, "y": ry, "width": tw, "height": th},
                "center": {"x": rx + tw // 2, "y": ry + th // 2},
            }
        )
        if len(out) >= max_matches:
            break
    return out
