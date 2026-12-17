#!/usr/bin/env python3
"""生成或重采样 Arbiter 应用图标（纯标准库 PNG / ICO，无第三方依赖）。"""

from __future__ import annotations

import math
import pathlib
import struct
import sys
import zlib


def clamp(v: float, lo: float = 0.0, hi: float = 1.0) -> float:
    return lo if v < lo else (hi if v > hi else v)


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = clamp((x - edge0) / (edge1 - edge0))
    return t * t * (3.0 - 2.0 * t)


def sd_superellipse(nx: float, ny: float, a: float = 824.0 / 2048.0, p: float = 4.6) -> float:
    """Apple continuous squircle 近似超椭圆有向距离（默认 a=824/2048, p=4.6）。"""
    ax, ay = abs(nx), abs(ny)
    if ax < 1e-6 and ay < 1e-6:
        return -a
    xp, yp = ax ** p, ay ** p
    s = xp + yp
    g = s ** (1.0 / p)
    grad = (s ** (1.0 / p - 1.0)) * math.hypot(ax ** (p - 1.0), ay ** (p - 1.0))
    return (g - a) / max(grad, 1e-6)


def sd_segment(px: float, py: float, ax: float, ay: float, bx: float, by: float) -> float:
    pax, pay = px - ax, py - ay
    bax, bay = bx - ax, by - ay
    denom = bax * bax + bay * bay
    h = clamp((pax * bax + pay * bay) / denom) if denom > 0 else 0.0
    return math.hypot(pax - bax * h, pay - bay * h)


def sd_rounded_box(
    px: float,
    py: float,
    cx: float,
    cy: float,
    half_w: float,
    half_h: float,
    radius: float,
) -> float:
    qx = abs(px - cx) - (half_w - radius)
    qy = abs(py - cy) - (half_h - radius)
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - radius


def sd_test_letters(nx: float, ny: float) -> float:
    """计算右下角 TEST 字样的最小有向距离。"""
    lw = 0.070
    gap = 0.032
    tx_start = 0.517
    ty0, ty1, ty_mid = 0.760, 0.890, 0.825
    sr = 0.0155
    d = 1e9

    # 第 1 个字母: T
    lx0 = tx_start
    lx1 = lx0 + lw
    lcx = 0.5 * (lx0 + lx1)
    d = min(d, sd_segment(nx, ny, lx0, ty0, lx1, ty0), sd_segment(nx, ny, lcx, ty0, lcx, ty1))

    # 第 2 个字母: E
    lx0 = tx_start + (lw + gap)
    lx1 = lx0 + lw
    d = min(
        d,
        sd_segment(nx, ny, lx0, ty0, lx0, ty1),
        sd_segment(nx, ny, lx0, ty0, lx1, ty0),
        sd_segment(nx, ny, lx0, ty_mid, lx1 - 0.008, ty_mid),
        sd_segment(nx, ny, lx0, ty1, lx1, ty1),
    )

    # 第 3 个字母: S
    lx0 = tx_start + 2 * (lw + gap)
    lx1 = lx0 + lw
    d = min(
        d,
        sd_segment(nx, ny, lx1 - 0.004, ty0 + 0.003, lx0 + 0.014, ty0),
        sd_segment(nx, ny, lx0 + 0.014, ty0, lx0, ty0 + 0.016),
        sd_segment(nx, ny, lx0, ty0 + 0.016, lx0, ty_mid - 0.014),
        sd_segment(nx, ny, lx0, ty_mid - 0.014, lx0 + 0.014, ty_mid),
        sd_segment(nx, ny, lx0 + 0.014, ty_mid, lx1 - 0.014, ty_mid),
        sd_segment(nx, ny, lx1 - 0.014, ty_mid, lx1, ty_mid + 0.014),
        sd_segment(nx, ny, lx1, ty_mid + 0.014, lx1, ty1 - 0.016),
        sd_segment(nx, ny, lx1, ty1 - 0.016, lx1 - 0.014, ty1),
        sd_segment(nx, ny, lx1 - 0.014, ty1, lx0 + 0.004, ty1 - 0.003),
    )

    # 第 4 个字母: T
    lx0 = tx_start + 3 * (lw + gap)
    lx1 = lx0 + lw
    lcx = 0.5 * (lx0 + lx1)
    d = min(d, sd_segment(nx, ny, lx0, ty0, lx1, ty0), sd_segment(nx, ny, lcx, ty0, lcx, ty1))

    return d - sr


def rgba_to_scanlines(size: int, rgba: bytearray) -> bytearray:
    stride = size * 4
    out = bytearray(size * (stride + 1))
    for y in range(size):
        dst = y * (stride + 1)
        out[dst] = 0
        src = y * stride
        out[dst + 1 : dst + 1 + stride] = rgba[src : src + stride]
    return out


def apply_badge(size: int, scanlines: bytes | bytearray, badge: str) -> bytes:
    """在主图右下角叠加清晰醒目的橙红色 TEST 角标。"""
    if badge != "test":
        raise ValueError(f"不支持的 --badge 值: {badge}")

    buf = bytearray(scanlines)
    stride = size * 4 + 1
    inv = 1.0 / size
    aa = max(1.25 * inv, 0.0012)

    cx, cy = 0.705, 0.825
    half_w, half_h, radius = 0.245, 0.125, 0.062
    bw = 0.011

    x0 = max(0, int((cx - half_w - bw - 0.04) * size))
    x1 = min(size, int((cx + half_w + bw + 0.04) * size) + 2)
    y0 = max(0, int((cy - half_h - bw - 0.04) * size))
    y1 = min(size, int((cy + half_h + bw + 0.05) * size) + 2)

    for y in range(y0, y1):
        ny = (y + 0.5) * inv
        row_base = y * stride + 1
        gt = clamp((ny - (cy - half_h)) / (2.0 * half_h))
        fill_r = 255.0 * (1.0 - gt) + 220.0 * gt
        fill_g = 94.0 * (1.0 - gt) + 48.0 * gt
        fill_b = 40.0 * (1.0 - gt) + 18.0 * gt

        for x in range(x0, x1):
            nx = (x + 0.5) * inv
            d_sh = sd_rounded_box(nx, ny, cx, cy + 0.014, half_w + bw + 0.006, half_h + bw + 0.006, radius + bw + 0.006)
            sh_a = (1.0 - smoothstep(-0.010, 0.028, d_sh)) * 0.42

            d_outer = sd_rounded_box(nx, ny, cx, cy, half_w + bw, half_h + bw, radius + bw)
            outer_a = 1.0 - smoothstep(-aa, aa, d_outer)

            if sh_a <= 0.001 and outer_a <= 0.001:
                continue

            d_inner = sd_rounded_box(nx, ny, cx, cy, half_w, half_h, radius)
            inner_a = 1.0 - smoothstep(-aa, aa, d_inner)

            # 先计算外圈浅色描边与橙红色内胆合成色
            br = 255.0 * (1.0 - inner_a) + fill_r * inner_a
            bg = 248.0 * (1.0 - inner_a) + fill_g * inner_a
            bb = 244.0 * (1.0 - inner_a) + fill_b * inner_a

            if inner_a > 0.01:
                text_a = (1.0 - smoothstep(-aa, aa, sd_test_letters(nx, ny))) * inner_a
                if text_a > 0.0:
                    br = br * (1.0 - text_a) + 255.0 * text_a
                    bg = bg * (1.0 - text_a) + 255.0 * text_a
                    bb = bb * (1.0 - text_a) + 255.0 * text_a

            # 与阴影合并得到角标总前景 (badge_r/g/b, badge_a)
            badge_a = outer_a + sh_a * (1.0 - outer_a)
            if badge_a <= 0.001:
                continue
            inv_ba = 1.0 / badge_a
            badge_r = (br * outer_a) * inv_ba
            badge_g = (bg * outer_a) * inv_ba
            badge_b = (bb * outer_a) * inv_ba

            # Porter-Duff Over 叠加到主图像素
            p = row_base + x * 4
            da = buf[p + 3] / 255.0
            out_a = badge_a + da * (1.0 - badge_a)
            if out_a <= 1e-4:
                continue
            inv_oa = 1.0 / out_a
            dr, dg, db = buf[p], buf[p + 1], buf[p + 2]
            keep = da * (1.0 - badge_a)
            buf[p] = int(clamp((badge_r * badge_a + dr * keep) * inv_oa / 255.0) * 255)
            buf[p + 1] = int(clamp((badge_g * badge_a + dg * keep) * inv_oa / 255.0) * 255)
            buf[p + 2] = int(clamp((badge_b * badge_a + db * keep) * inv_oa / 255.0) * 255)
            buf[p + 3] = int(clamp(out_a) * 255)

    return bytes(buf)


def paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode_png_rgba(data: bytes) -> tuple[int, int, bytearray]:
    """极简纯标准库 8-bit PNG 解码器（支持 RGB/RGBA 与全 5 种扫描行滤波器）。"""
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("不是合法 PNG 文件")
    pos = 8
    width = height = color_type = bit_depth = 0
    idat_parts: list[bytes] = []
    while pos + 8 <= len(data):
        length, tag = struct.unpack(">I4s", data[pos : pos + 8])
        pos += 8
        chunk_data = data[pos : pos + length]
        pos += length + 4
        if tag == b"IHDR":
            width, height, bit_depth, color_type, _, _, _ = struct.unpack(">IIBBBBB", chunk_data)
            if bit_depth != 8 or color_type not in (2, 6):
                raise ValueError(f"仅支持 8-bit RGB/RGBA PNG，当前 bit_depth={bit_depth}, color_type={color_type}")
        elif tag == b"IDAT":
            idat_parts.append(chunk_data)
        elif tag == b"IEND":
            break

    bpp = 4 if color_type == 6 else 3
    stride = width * bpp
    raw = zlib.decompress(b"".join(idat_parts))
    out = bytearray(width * height * 4)
    prev = bytearray(stride)

    src = 0
    for y in range(height):
        flt = raw[src]
        src += 1
        row = bytearray(raw[src : src + stride])
        src += stride
        if flt == 1:
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif flt == 2:
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif flt == 3:
            for i in range(stride):
                a = row[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + ((a + prev[i]) >> 1)) & 0xFF
        elif flt == 4:
            for i in range(stride):
                a = row[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                row[i] = (row[i] + paeth(a, b, c)) & 0xFF
        elif flt != 0:
            raise ValueError(f"不支持的 PNG filter: {flt}")

        dst_base = y * width * 4
        if bpp == 4:
            out[dst_base : dst_base + width * 4] = row
        else:
            for x in range(width):
                s = x * 3
                d = dst_base + x * 4
                out[d] = row[s]
                out[d + 1] = row[s + 1]
                out[d + 2] = row[s + 2]
                out[d + 3] = 255
        prev = row
    return width, height, out


def encode_rgba_to_png(size: int, scanlines: bytes) -> bytes:
    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    stride = size * 4
    filtered = bytearray()
    previous = bytes(stride)
    for y in range(size):
        row_start = y * (stride + 1) + 1
        row = scanlines[row_start : row_start + stride]
        best_filter = 0
        best_row = row
        best_score = None
        for filter_type in range(5):
            candidate = bytearray(stride)
            score = 0
            for i, value in enumerate(row):
                left = row[i - 4] if i >= 4 else 0
                above = previous[i]
                upper_left = previous[i - 4] if i >= 4 else 0
                if filter_type == 1:
                    predictor = left
                elif filter_type == 2:
                    predictor = above
                elif filter_type == 3:
                    predictor = (left + above) >> 1
                elif filter_type == 4:
                    p = left + above - upper_left
                    pa, pb, pc = abs(p - left), abs(p - above), abs(p - upper_left)
                    predictor = left if pa <= pb and pa <= pc else above if pb <= pc else upper_left
                else:
                    predictor = 0
                residual = (value - predictor) & 0xFF
                candidate[i] = residual
                score += abs(residual if residual < 128 else residual - 256)
            if best_score is None or score < best_score:
                best_filter, best_row, best_score = filter_type, candidate, score
        filtered.append(best_filter)
        filtered.extend(best_row)
        previous = row

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(filtered, level=9)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", idat)
        + chunk(b"IEND", b"")
    )


def apply_squircle_mask(src_w: int, src_h: int, src_rgba: bytearray, out_size: int) -> bytes:
    """套用 Apple HIG 连续曲率超椭圆遮罩、顶部 1.5px 内缘高光与底部柔和阴影。"""
    a = 824.0 / 2048.0  # 0.40234375
    p = 4.6
    raw = bytearray()
    inv = 1.0 / out_size
    aa = 1.5 * inv
    rim_width = 2.2 * inv

    for y in range(out_size):
        raw.append(0)
        ny = (y + 0.5) * inv - 0.5
        ny_body = ny + 0.006

        for x in range(out_size):
            nx = (x + 0.5) * inv - 0.5
            d_body = sd_superellipse(nx, ny_body, a=a, p=p)
            body_a = 1.0 - smoothstep(-aa, aa, d_body)

            d_sh = sd_superellipse(nx, ny_body - 0.016, a=0.400, p=p)
            sh_a = (1.0 - smoothstep(-0.015, 0.032, d_sh)) * 0.28

            if body_a <= 0.001 and sh_a <= 0.001:
                raw.extend((0, 0, 0, 0))
                continue

            br = bg = bb = 0.0
            if body_a > 0.001:
                u = clamp(0.5 + (nx / a) * 0.43, 0.0, 1.0)
                v = clamp(0.5 + (ny_body / a) * 0.43, 0.0, 1.0)
                sx = clamp(u * src_w - 0.5, 0.0, src_w - 1.0)
                sy = clamp(v * src_h - 0.5, 0.0, src_h - 1.0)
                x0, y0 = int(sx), int(sy)
                x1, y1 = min(x0 + 1, src_w - 1), min(y0 + 1, src_h - 1)
                fx, fy = sx - x0, sy - y0

                i00 = (y0 * src_w + x0) * 4
                i10 = (y0 * src_w + x1) * 4
                i01 = (y1 * src_w + x0) * 4
                i11 = (y1 * src_w + x1) * 4

                w00 = (1.0 - fx) * (1.0 - fy)
                w10 = fx * (1.0 - fy)
                w01 = (1.0 - fx) * fy
                w11 = fx * fy

                br = src_rgba[i00] * w00 + src_rgba[i10] * w10 + src_rgba[i01] * w01 + src_rgba[i11] * w11
                bg = src_rgba[i00 + 1] * w00 + src_rgba[i10 + 1] * w10 + src_rgba[i01 + 1] * w01 + src_rgba[i11 + 1] * w11
                bb = src_rgba[i00 + 2] * w00 + src_rgba[i10 + 2] * w10 + src_rgba[i01 + 2] * w01 + src_rgba[i11 + 2] * w11

                if -d_body >= 0.0 and -d_body <= rim_width:
                    rim_t = 1.0 - smoothstep(0.0, rim_width, -d_body)
                    top_weight = clamp(0.65 - ny_body * 1.4, 0.12, 1.0)
                    hl = rim_t * top_weight * 0.22
                    br = br * (1.0 - hl) + 225.0 * hl
                    bg = bg * (1.0 - hl) + 240.0 * hl
                    bb = bb * (1.0 - hl) + 255.0 * hl

            out_a = body_a + sh_a * (1.0 - body_a)
            if out_a > 0.001:
                inv_a = 1.0 / out_a
                r = (br * body_a) * inv_a
                g = (bg * body_a) * inv_a
                b = (bb * body_a) * inv_a
            else:
                r = g = b = 0.0

            raw.extend((
                int(clamp(r / 255.0) * 255),
                int(clamp(g / 255.0) * 255),
                int(clamp(b / 255.0) * 255),
                int(clamp(out_a) * 255),
            ))
    return bytes(raw)


def _downsample_half_premul(w: int, h: int, rgba: bytearray) -> tuple[int, int, bytearray]:
    """2×2 预乘 Alpha 面积平均折半，消除高倍缩小时的走样锯齿与暗边。"""
    nw, nh = w // 2, h // 2
    out = bytearray(nw * nh * 4)
    for y in range(nh):
        y2 = y * 2
        row0 = y2 * w * 4
        row1 = (y2 + 1) * w * 4
        for x in range(nw):
            x2 = x * 8
            p00 = row0 + x2
            p10 = p00 + 4
            p01 = row1 + x2
            p11 = p01 + 4

            a00 = rgba[p00 + 3] / 255.0
            a10 = rgba[p10 + 3] / 255.0
            a01 = rgba[p01 + 3] / 255.0
            a11 = rgba[p11 + 3] / 255.0
            sum_a = a00 + a10 + a01 + a11

            d = (y * nw + x) * 4
            if sum_a > 1e-4:
                inv_a = 1.0 / sum_a
                r = (rgba[p00] * a00 + rgba[p10] * a10 + rgba[p01] * a01 + rgba[p11] * a11) * inv_a
                g = (rgba[p00 + 1] * a00 + rgba[p10 + 1] * a10 + rgba[p01 + 1] * a01 + rgba[p11 + 1] * a11) * inv_a
                b = (rgba[p00 + 2] * a00 + rgba[p10 + 2] * a10 + rgba[p01 + 2] * a01 + rgba[p11 + 2] * a11) * inv_a
                out[d] = int(clamp(r / 255.0) * 255)
                out[d + 1] = int(clamp(g / 255.0) * 255)
                out[d + 2] = int(clamp(b / 255.0) * 255)
                out[d + 3] = int(clamp(sum_a * 0.25) * 255)
    return nw, nh, out


def resample_rgba(src_w: int, src_h: int, src_rgba: bytearray, out_size: int) -> bytes:
    w, h, rgba = src_w, src_h, src_rgba
    while w >= out_size * 2 and h >= out_size * 2 and w % 2 == 0 and h % 2 == 0:
        w, h, rgba = _downsample_half_premul(w, h, rgba)

    raw = bytearray()
    if w == out_size and h == out_size:
        stride = out_size * 4
        for y in range(out_size):
            raw.append(0)
            start = y * stride
            raw.extend(rgba[start : start + stride])
        return bytes(raw)

    inv = 1.0 / out_size
    for y in range(out_size):
        raw.append(0)
        sy = clamp(((y + 0.5) * inv) * h - 0.5, 0.0, h - 1.0)
        y0 = int(sy)
        y1 = min(y0 + 1, h - 1)
        fy = sy - y0
        for x in range(out_size):
            sx = clamp(((x + 0.5) * inv) * w - 0.5, 0.0, w - 1.0)
            x0 = int(sx)
            x1 = min(x0 + 1, w - 1)
            fx = sx - x0
            i00 = (y0 * w + x0) * 4
            i10 = (y0 * w + x1) * 4
            i01 = (y1 * w + x0) * 4
            i11 = (y1 * w + x1) * 4
            w00 = (1.0 - fx) * (1.0 - fy) * (rgba[i00 + 3] / 255.0)
            w10 = fx * (1.0 - fy) * (rgba[i10 + 3] / 255.0)
            w01 = (1.0 - fx) * fy * (rgba[i01 + 3] / 255.0)
            w11 = fx * fy * (rgba[i11 + 3] / 255.0)
            sum_a = w00 + w10 + w01 + w11
            if sum_a <= 1e-4:
                raw.extend((0, 0, 0, 0))
            else:
                inv_a = 1.0 / sum_a
                r = (rgba[i00] * w00 + rgba[i10] * w10 + rgba[i01] * w01 + rgba[i11] * w11) * inv_a
                g = (rgba[i00 + 1] * w00 + rgba[i10 + 1] * w10 + rgba[i01 + 1] * w01 + rgba[i11 + 1] * w11) * inv_a
                b = (rgba[i00 + 2] * w00 + rgba[i10 + 2] * w10 + rgba[i01 + 2] * w01 + rgba[i11 + 2] * w11) * inv_a
                raw.extend((
                    int(clamp(r / 255.0) * 255),
                    int(clamp(g / 255.0) * 255),
                    int(clamp(b / 255.0) * 255),
                    int(clamp(sum_a) * 255),
                ))
    return bytes(raw)


def render_fallback_rgba(size: int) -> bytes:
    """无主图资产时的兜底超椭圆渲染（与 < | > 裁决符视觉一致）。"""
    a = 824.0 / 2048.0
    p = 4.6
    raw = bytearray()
    inv = 1.0 / size
    aa = 1.5 * inv
    rim_width = 2.2 * inv

    for y in range(size):
        raw.append(0)
        ny = (y + 0.5) * inv - 0.5
        ny_body = ny + 0.006
        for x in range(size):
            nx = (x + 0.5) * inv - 0.5
            d_body = sd_superellipse(nx, ny_body, a=a, p=p)
            body_a = 1.0 - smoothstep(-aa, aa, d_body)

            d_sh = sd_superellipse(nx, ny_body - 0.016, a=0.400, p=p)
            sh_a = (1.0 - smoothstep(-0.015, 0.032, d_sh)) * 0.28

            if body_a <= 0.001 and sh_a <= 0.001:
                raw.extend((0, 0, 0, 0))
                continue

            br = bg = bb = 0.0
            if body_a > 0.001:
                glow = math.exp(-((nx * nx + ny_body * ny_body) * 5.0))
                br = 11.0 + 16.0 * glow
                bg = 14.0 + 20.0 * glow
                bb = 20.0 + 28.0 * glow

                if -d_body >= 0.0 and -d_body <= rim_width:
                    rim_t = 1.0 - smoothstep(0.0, rim_width, -d_body)
                    top_weight = clamp(0.65 - ny_body * 1.4, 0.12, 1.0)
                    hl = rim_t * top_weight * 0.22
                    br = br * (1.0 - hl) + 225.0 * hl
                    bg = bg * (1.0 - hl) + 240.0 * hl
                    bb = bb * (1.0 - hl) + 255.0 * hl

                d_left = min(
                    sd_segment(nx, ny_body, -0.10, -0.13, -0.24, 0.0),
                    sd_segment(nx, ny_body, -0.24, 0.0, -0.10, 0.13),
                ) - 0.030
                d_right = min(
                    sd_segment(nx, ny_body, 0.10, -0.13, 0.24, 0.0),
                    sd_segment(nx, ny_body, 0.24, 0.0, 0.10, 0.13),
                ) - 0.030
                brackets_a = 1.0 - smoothstep(-aa, aa, min(d_left, d_right))
                if brackets_a > 0.0:
                    shade = clamp(0.75 - ny_body * 1.2, 0.45, 1.0)
                    br = br * (1.0 - brackets_a) + (198.0 * shade) * brackets_a
                    bg = bg * (1.0 - brackets_a) + (210.0 * shade) * brackets_a
                    bb = bb * (1.0 - brackets_a) + (224.0 * shade) * brackets_a

                d_bar = sd_segment(nx, ny_body, 0.0, -0.21, 0.0, 0.21) - 0.026
                bar_a = 1.0 - smoothstep(-aa, aa, d_bar)
                if bar_a > 0.0:
                    vt = clamp((ny_body + 0.21) / 0.42)
                    vr = 235.0 * (1.0 - vt) + 56.0 * vt
                    vg = 186.0 * (1.0 - vt) + 189.0 * vt
                    vb = 110.0 * (1.0 - vt) + 248.0 * vt
                    br = br * (1.0 - bar_a) + vr * bar_a
                    bg = bg * (1.0 - bar_a) + vg * bar_a
                    bb = bb * (1.0 - bar_a) + vb * bar_a

            out_a = body_a + sh_a * (1.0 - body_a)
            if out_a > 0.001:
                inv_a = 1.0 / out_a
                r = (br * body_a) * inv_a
                g = (bg * body_a) * inv_a
                b = (bb * body_a) * inv_a
            else:
                r = g = b = 0.0

            raw.extend((
                int(clamp(r / 255.0) * 255),
                int(clamp(g / 255.0) * 255),
                int(clamp(b / 255.0) * 255),
                int(clamp(out_a) * 255),
            ))
    return bytes(raw)


def encode_png(size: int, asset_icon: pathlib.Path | None = None, badge: str | None = None) -> bytes:
    if asset_icon is not None and asset_icon.is_file():
        raw_bytes = asset_icon.read_bytes()
        sw, sh, srgba = decode_png_rgba(raw_bytes)
        if sw == size and sh == size:
            if badge is None:
                return raw_bytes
            scanlines: bytes | bytearray = rgba_to_scanlines(size, srgba)
        else:
            scanlines = resample_rgba(sw, sh, srgba, size)
    else:
        scanlines = render_fallback_rgba(size)

    if badge is not None:
        scanlines = apply_badge(size, scanlines, badge)
    return encode_rgba_to_png(size, scanlines)


def encode_ico(
    asset_icon: pathlib.Path | None = None,
    sizes=(16, 32, 48, 64, 256),
    badge: str | None = None,
) -> bytes:
    pngs = [(s, encode_png(s, asset_icon, badge=badge)) for s in sizes]
    header = struct.pack("<HHH", 0, 1, len(pngs))
    offset = 6 + 16 * len(pngs)
    entries = bytearray()
    payload = bytearray()
    for s, data in pngs:
        dim = 0 if s >= 256 else s
        entries.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset))
        payload.extend(data)
        offset += len(data)
    return header + bytes(entries) + bytes(payload)


def parse_args(argv: list[str]) -> tuple[str | None, bool, list[str]]:
    badge: str | None = None
    import_raw = False
    positional: list[str] = []
    i = 0
    while i < len(argv):
        arg = argv[i]
        if arg == "--badge":
            if i + 1 >= len(argv):
                raise ValueError("--badge 缺少参数值")
            badge = argv[i + 1].strip().lower()
            i += 2
        elif arg.startswith("--badge="):
            badge = arg.split("=", 1)[1].strip().lower()
            i += 1
        elif arg == "--import-raw":
            import_raw = True
            i += 1
        else:
            positional.append(arg)
            i += 1

    if badge in ("", "none"):
        badge = None
    elif badge is not None and badge != "test":
        raise ValueError(f"不支持的 --badge 值: {badge}（仅支持 test）")
    return badge, import_raw, positional


def main() -> None:
    if len(sys.argv) < 2:
        print(
            "用法: gen_icon.py [--badge test] <output.png|output.ico> [size] | --import-raw <raw.png> <dest.png> [size]",
            file=sys.stderr,
        )
        sys.exit(1)

    try:
        badge, import_raw, positional = parse_args(sys.argv[1:])
    except ValueError as err:
        print(f"错误: {err}", file=sys.stderr)
        sys.exit(1)

    if import_raw:
        if len(positional) < 2:
            print("用法: gen_icon.py [--badge test] --import-raw <raw.png> <dest.png> [size]", file=sys.stderr)
            sys.exit(1)
        src = pathlib.Path(positional[0])
        dst = pathlib.Path(positional[1])
        size = int(positional[2]) if len(positional) >= 3 else 1024
        sw, sh, srgba = decode_png_rgba(src.read_bytes())
        scanlines = apply_squircle_mask(sw, sh, srgba, size)
        if badge is not None:
            scanlines = apply_badge(size, scanlines, badge)
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_bytes(encode_rgba_to_png(size, scanlines))
        return

    if not positional:
        print("用法: gen_icon.py [--badge test] <output.png|output.ico> [size]", file=sys.stderr)
        sys.exit(1)

    out = pathlib.Path(positional[0])
    out.parent.mkdir(parents=True, exist_ok=True)
    default_asset = pathlib.Path(__file__).resolve().parent.parent / "assets" / "icon.png"
    asset_icon = default_asset if default_asset.is_file() else None
    if out.suffix.lower() == ".ico":
        out.write_bytes(encode_ico(asset_icon, badge=badge))
    else:
        size = int(positional[1]) if len(positional) >= 2 else 512
        out.write_bytes(encode_png(size, asset_icon, badge=badge))


if __name__ == "__main__":
    main()
