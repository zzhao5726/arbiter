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

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(scanlines, level=9)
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


def encode_png(size: int, asset_icon: pathlib.Path | None = None) -> bytes:
    if asset_icon is not None and asset_icon.is_file():
        raw_bytes = asset_icon.read_bytes()
        sw, sh, srgba = decode_png_rgba(raw_bytes)
        if sw == size and sh == size:
            return raw_bytes
        scanlines = resample_rgba(sw, sh, srgba, size)
    else:
        scanlines = render_fallback_rgba(size)
    return encode_rgba_to_png(size, scanlines)


def encode_ico(asset_icon: pathlib.Path | None = None, sizes=(16, 32, 48, 64, 256)) -> bytes:
    pngs = [(s, encode_png(s, asset_icon)) for s in sizes]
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


def main() -> None:
    if len(sys.argv) < 2:
        print("用法: gen_icon.py <output.png|output.ico> [size] | --import-raw <raw.png> <dest.png> [size]", file=sys.stderr)
        sys.exit(1)

    if sys.argv[1] == "--import-raw":
        src = pathlib.Path(sys.argv[2])
        dst = pathlib.Path(sys.argv[3])
        size = int(sys.argv[4]) if len(sys.argv) >= 5 else 1024
        sw, sh, srgba = decode_png_rgba(src.read_bytes())
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_bytes(encode_rgba_to_png(size, apply_squircle_mask(sw, sh, srgba, size)))
        return

    out = pathlib.Path(sys.argv[1])
    out.parent.mkdir(parents=True, exist_ok=True)
    default_asset = pathlib.Path(__file__).resolve().parent.parent / "assets" / "icon.png"
    asset_icon = default_asset if default_asset.is_file() else None
    if out.suffix.lower() == ".ico":
        out.write_bytes(encode_ico(asset_icon))
    else:
        size = int(sys.argv[2]) if len(sys.argv) >= 3 else 512
        out.write_bytes(encode_png(size, asset_icon))


if __name__ == "__main__":
    main()
