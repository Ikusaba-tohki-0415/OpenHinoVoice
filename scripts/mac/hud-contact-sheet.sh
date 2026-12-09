#!/bin/bash
# HUD の全ての見た目を overlay_preview で BMP に描き、確かめてから 1 枚の一覧画像（PNG）にまとめる。
# 確かめること: どの BMP も単色でない。文字と記号の濃い画素が、HUD の枠の 1 画素以上内側にある。
# 一覧の行は テーマ → 見た目 → 状態 の順、列は 動き（system, reduced）→ 倍率（100〜200%）の順。
# 使い方: scripts/mac/hud-contact-sheet.sh <出力先のディレクトリ>
set -euo pipefail

out=${1:?出力先のディレクトリを指定してください}
cd "$(dirname "$0")/../.."
mise exec -- cargo build --release --example overlay_preview
target/release/examples/overlay_preview "$out/bmp" --all-dpi

/usr/bin/python3 - "$out" <<'PY'
import json, math, struct, sys, zlib
from collections import Counter

out = sys.argv[1]
frames = json.load(open(f"{out}/bmp/index.json"))["frames"]
# 枠の外の影は背景より最大 63 ほど暗くなるだけなので、それより大きく離れた色だけを文字と記号とみなす
INK = 96


def read_bmp(path):
    data = open(path, "rb").read()
    assert data[:2] == b"BM", path
    offset, = struct.unpack_from("<I", data, 10)
    w, h, _, bits = struct.unpack_from("<iiHH", data, 18)
    assert bits == 24 and h > 0, path
    stride = (w * 3 + 3) & ~3
    rows = []
    for y in range(h):
        start = offset + (h - 1 - y) * stride
        row = data[start:start + w * 3]
        rows.append([(row[i + 2], row[i + 1], row[i]) for i in range(0, w * 3, 3)])
    return w, h, rows


def pill_sdf(px, py, x, y, w, h, r):
    qx = abs(px - (x + w / 2)) - (w / 2 - r)
    qy = abs(py - (y + h / 2)) - (h / 2 - r)
    return math.hypot(max(qx, 0), max(qy, 0)) + min(max(qx, qy), 0) - r


def far(a, b):
    return max(abs(a[0] - b[0]), abs(a[1] - b[1]), abs(a[2] - b[2])) > INK


failures, images, worst = [], {}, None
for frame in frames:
    name = frame["file"]
    w, h, rows = read_bmp(f"{out}/bmp/{name}")
    assert (w, h) == (frame["width"], frame["height"]), name
    images[name] = rows
    if len({pixel for row in rows for pixel in row}) < 2:
        failures.append(f"{name}: 単色")
        continue
    # render_frame と同じ影の幅。字幕帯はないので、枠は影の幅だけ内側にある
    shadow = math.floor((8 if frame["style"] == "minimal" else 12) * frame["scale"] + 0.5)
    x0, y0, pw, ph = shadow, shadow, w - 2 * shadow, h - 2 * shadow
    sdf = lambda x, y: pill_sdf(x + 0.5, y + 0.5, x0, y0, pw, ph, ph / 2)
    background = rows[0][0]
    pill = Counter(
        rows[y][x] for y in range(y0, y0 + ph) for x in range(x0, x0 + pw) if sdf(x, y) <= -2
    ).most_common(1)[0][0]
    margin, count = math.inf, 0
    for y in range(h):
        for x, pixel in enumerate(rows[y]):
            if far(pixel, background) and far(pixel, pill):
                count += 1
                margin = min(margin, -sdf(x, y))
    if count == 0:
        failures.append(f"{name}: 文字と記号がない")
    elif margin < 1:
        failures.append(f"{name}: 枠からはみ出している（内側の余白 {margin:.1f} 画素）")
    if worst is None or margin < worst[0]:
        worst = (margin, name)

themes, styles = ["dark", "hinomaru"], ["standard", "soft", "minimal", "rich"]
states = list(dict.fromkeys(f["state"] for f in frames))
columns = [(m, s) for m in ["system", "reduced"] for s in sorted({f["scale"] for f in frames})]
by_key = {(f["theme"], f["style"], f["state"], f["motion"], f["scale"]): f["file"] for f in frames}
grid = [[by_key[(t, st, s, m, sc)] for m, sc in columns] for t in themes for st in styles for s in states]
pad = 6
col_w = [max(len(images[row[c]][0]) for row in grid) for c in range(len(columns))]
row_h = [max(len(images[n]) for n in row) for row in grid]
sheet_w, sheet_h = sum(col_w) + pad * (len(columns) + 1), sum(row_h) + pad * (len(grid) + 1)
sheet = [bytearray(b"\x80" * (sheet_w * 3)) for _ in range(sheet_h)]
top = pad
for r, row in enumerate(grid):
    left = pad
    for c, name in enumerate(row):
        for y, pixels in enumerate(images[name]):
            sheet[top + y][left * 3:(left + len(pixels)) * 3] = bytes(v for p in pixels for v in p)
        left += col_w[c] + pad
    top += row_h[r] + pad


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


raw = b"".join(b"\x00" + bytes(line) for line in sheet)
with open(f"{out}/hud-contact-sheet.png", "wb") as f:
    f.write(b"\x89PNG\r\n\x1a\n")
    f.write(chunk(b"IHDR", struct.pack(">IIBBBBB", sheet_w, sheet_h, 8, 2, 0, 0, 0)))
    f.write(chunk(b"IDAT", zlib.compress(raw, 9)))
    f.write(chunk(b"IEND", b""))

print(f"{len(frames)} 枚を確かめた。枠の内側の余白の最小は {worst[0]:.1f} 画素（{worst[1]}）")
print(f"一覧画像: {out}/hud-contact-sheet.png（{sheet_w}x{sheet_h}）")
if failures:
    print("\n".join(failures), file=sys.stderr)
    sys.exit(1)
PY
