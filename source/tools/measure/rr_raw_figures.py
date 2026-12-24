"""Figures of a frame saved with LARP_RR_RAW_SAVE (crates/larp-gpu/src/rrrays.rs).

    python rr_raw_figures.py <data folder>/rr-raw/frame-1234

Prints how many blocks of pixels have a live reflection ray, how the rays'
light compares with the title's finished reflection by roughness and by
brightness, what the brightness cap takes, how often the title shows less of
its reflection than the guide says, how roughness is spread, whether the
exposure pair are inverses and the mean of the picture before and after;
writes colour.png and swapped.png beside the files. Standard library only: a
picture of 2000x832 takes a minute or so.

The sizes are the saved pictures' own (rays.bin, clean.bin). b17.bin, the
title's constants, must name the same. Builds before 1.3.58's fix saved the
title's memory there, which does not have them: that is said, and the figures
are made by the pictures. Constants that name another sound pair of sizes are
refused.

What the swap itself read (used-rays.bin, used-clean.bin) goes before the
title's textures where it was saved: the title can record a picture's upscaler
before its reflections, and the colour, the guides and the swapped picture are
then the next picture's.
"""
import argparse
import math
from pathlib import Path
import struct
import sys
import zlib

MAGIC = b"RRRAW\0\0\x01"
HEADER = 24
HALVES, FLOATS, INTEGERS, BYTES, WORDS = range(5)
LUMA = (0.2126, 0.7152, 0.0722)
CAP = 256.0  # rrrays.rs CAP
SMOOTH = 0.05  # rrrays.rs SMOOTH
CANCELLED, NO_RAY = 0x20000000, 0xFFFFFFFF
ROUGHNESS = (0.05, 0.1, 0.15, 0.2, 0.3, 0.4, 0.6, 1.01)
BRIGHTNESS = (0.01, 0.05, 0.25, 1.0, 4.0, 16.0, math.inf)


class Saved:
    """A saved texture: `size` and `at(x, y)`, its texel's values."""

    LAYOUT = {HALVES: "<4e", FLOATS: "<2f", INTEGERS: "<2I", BYTES: "<2f", WORDS: "<I"}

    def __init__(self, data, name=""):
        if data[:8] != MAGIC:
            raise ValueError(f"{name}: not a file of LARP_RR_RAW_SAVE")
        width, height, self.kind, self.format = struct.unpack_from("<4I", data, 8)
        self.size = (width, height)
        self.data = data
        layout = struct.Struct(self.LAYOUT[self.kind])
        if len(data) != HEADER + width * height * layout.size:
            raise ValueError(f"{name}: {len(data)} bytes for {width}x{height}")
        self.unpack, self.step = layout.unpack_from, layout.size

    def at(self, x, y):
        return self.unpack(self.data, HEADER + (y * self.size[0] + x) * self.step)


class Made:
    """As Saved, worked out from another's texels."""

    def __init__(self, size, at):
        self.size, self.at = size, at


def used(read):
    """`read` with the rays, records, mask and reflection the swap read, if they were saved; and whether they were.

    A block without a ray says no more why (cancelled or never traced)."""
    rays, clean = read("used-rays"), read("used-clean")
    if rays is None or clean is None:
        return read, False
    scale = 2 if rays.size[0] < clean.size[0] else 1

    def light(x, y):  # rrrays.hlsl take_rays
        a, b = rays.at(x, y)
        return struct.unpack("<4e", struct.pack("<4H", a & 0xFFFF, a >> 16, b & 0xFFFF, 0))

    def record(x, y):
        b = rays.at(x, y)[1]
        return (b >> 16 & 3) << 24 if b >> 22 & 1 else NO_RAY, 0

    def mask(x, y):
        return 0, rays.at(x // scale, y // scale)[1] >> 18 >> (x % scale + y % scale * 2) & 1

    have = {"rays": Made(rays.size, light), "records": Made(rays.size, record), "mask": Made(clean.size, mask),
            "clean": clean}
    return lambda name: have[name] if name in have else read(name), True


def rgb9e5(v):
    scale = 2.0 ** ((v >> 27) - 24)
    return ((v & 511) * scale, (v >> 9 & 511) * scale, (v >> 18 & 511) * scale)


def luma(c):
    return sum(a * b for a, b in zip(LUMA, c))


def ceil(v):
    return int(math.ceil(v))


def named(b17):
    """The sizes the title's constants name, the grid's and the picture's; None if they are none."""
    if len(b17) < 0x38:
        return None
    both = [struct.unpack_from("<2f", b17, at) for at in (0, 0x30)]
    if not all(1 <= v <= 8192 for size in both for v in size):
        return None
    return tuple(tuple(ceil(v) for v in size) for size in both)


def sizes(rays, clean, b17):
    """The grid, the picture, the blocks' width, and a word about b17.

    By the pictures' headers: the title fills b17 from these textures' sizes."""
    traced, full = rays.size, clean.size
    scale = 2 if traced[0] < full[0] else 1
    if any(abs(t * scale - f) >= 2 for t, f in zip(traced, full)):
        raise ValueError(f"a grid of {traced} is not one or half of the picture's {full}")
    told = named(b17)
    if told is None:
        first = struct.unpack_from("<2f", b17) if len(b17) >= 8 else ()
        return traced, full, scale, ("sizes from the pictures' headers; b17.bin is not what the card had (it names a "
                                     "grid of " + "x".join(f"{v:g}" for v in first) + ")")
    if told != (traced, full):
        raise ValueError(f"b17.bin names a grid of {told[0]} and a picture of {told[1]}, the pictures are {traced} and {full}")
    return traced, full, scale, "sizes from the pictures' headers; b17.bin names the same"


def step(edges, v):
    return next(i for i, edge in enumerate(edges) if v < edge)


class Sum:
    """Blocks of one kind: their number, and the light by three measures."""

    def __init__(self):
        self.blocks = self.ray = self.capped = self.clean = 0

    def add(self, ray, capped, clean):
        self.blocks += 1
        self.ray += ray
        self.capped += capped
        self.clean += clean

    def row(self, name):
        if not self.blocks:
            return f"  {name:<18}{0:>9}"
        n = self.blocks
        change = lambda v: f"{100 * (v / self.clean - 1):+8.1f}%" if self.clean else "       -"
        return (f"  {name:<18}{n:>9}{self.clean / n:>10.4f}{self.ray / n:>10.4f}{change(self.ray)}"
                f"{change(self.capped)}")


def kept_share(colour, specular, clean):
    """How much of the change the swap puts in (`kept` of rrrays.hlsl, at strength 1)."""
    worth = [s * c for s, c in zip(specular, clean)]
    return min([1.0] + [max(there, 0.0) / w for there, w in zip(colour, worth) if w > there])


def figures(read, b17):
    """The figures; `read(name)` gives a Saved or None."""
    read, by_swap = used(read)
    light, records, mask, clean, normals = map(read, ("rays", "records", "mask", "clean", "normals"))
    colour, specular = map(read, ("colour", "specular"))
    kept = [0, 0, 0.0]  # pixels judged, dimmed ones, the sum of their shares
    missing = [n for n, s in zip(("rays", "records", "mask", "clean"), (light, records, mask, clean)) if s is None]
    if missing:
        raise ValueError("not saved: " + ", ".join(missing))
    traced, full, scale, word = sizes(light, clean, b17)
    if by_swap:
        word += "; rays and reflection as the swap read them, cancelled rays among those with none"
    elif colour or normals:
        word += "; the colour and the guides may be the next picture's"
    for name, saved in (("records", records), ("mask", mask), ("normals", normals), ("colour", colour), ("specular", specular)):
        if saved and any(have < need for have, need in zip(saved.size, traced if saved is records else full)):
            raise ValueError(f"{name}: {saved.size} does not cover the picture")
    total = dict.fromkeys(("blocks", "reflecting", "live", "cancelled", "no ray", "aside", "pixels",
                           "whole", "whole live"), 0)
    by_roughness = [Sum() for _ in ROUGHNESS]
    by_light = [Sum() for _ in BRIGHTNESS]
    spread = [0] * len(ROUGHNESS)
    of_all = Sum()
    for by in range(traced[1]):
        for bx in range(traced[0]):
            total["blocks"] += 1
            pixels = []
            for i in range(scale * scale):
                x, y = bx * scale + (i & 1), by * scale + (i >> 1)
                if x < full[0] and y < full[1]:
                    green = mask.at(x, y)[1]
                    if green and not green & 4:
                        pixels.append((i, x, y))
            if not pixels:
                continue
            total["reflecting"] += 1
            total["pixels"] += len(pixels)
            whole = len(pixels) == scale * scale
            total["whole"] += whole
            rough = {i: normals.at(x, y)[3] if normals else 0.5 for i, x, y in pixels}
            for r in rough.values():
                spread[step(ROUGHNESS, min(max(r, 0.0), 1.0))] += 1
            record = records.at(bx, by)[0]
            if record == NO_RAY:
                total["no ray"] += 1
                continue
            if record & CANCELLED:
                total["cancelled"] += 1
                continue
            own = record >> 24 & 3 if scale == 2 else 0
            if own not in rough:
                # The ray went to a pixel without a reflection.
                total["aside"] += 1
                continue
            total["live"] += 1
            total["whole live"] += whole
            # The block's mean of each, as the swap has them.
            ray = light.at(bx, by)[:3]
            most = max(ray) * len(pixels)
            capped = [v * min(1.0, CAP / most) if most > 0 else v for v in ray]
            of_clean = sum(luma(rgb9e5(clean.at(x, y)[0])) for _, x, y in pixels) / len(pixels)
            if colour and specular:
                for _, x, y in pixels:
                    share = kept_share(colour.at(x, y), specular.at(x, y), rgb9e5(clean.at(x, y)[0]))
                    kept = [kept[0] + 1, kept[1] + (share < 0.99), kept[2] + share]
            of_all.add(luma(ray), luma(capped), of_clean)
            for kinds, edges, v in ((by_roughness, ROUGHNESS, min(max(rough[own], 0.0), 1.0)),
                                    (by_light, BRIGHTNESS, of_clean)):
                kinds[step(edges, v)].add(luma(ray), luma(capped), of_clean)
    return {"sizes": (traced, full, scale), "word": word, "total": total, "all": of_all, "light": by_light,
            "roughness": by_roughness if normals else None, "spread": spread, "kept": kept}


def names(edges, text):
    low = [0.0, *edges[:-1]]
    return [f"{text} {a:g} to {min(b, 1):g}" if text == "roughness" else f"{text} {a:g} to {b:g}"
            for a, b in zip(low, edges)]


def report(f, exposure=None):
    traced, full, scale = f["sizes"]
    t = f["total"]
    share = lambda v, of: f"{v} ({100 * v / of:.1f}%)" if of else str(v)
    lines = [
        f"rays {traced[0]}x{traced[1]}, picture {full[0]}x{full[1]}, blocks of {scale}x{scale}",
        f"  ({f['word']})",
        f"blocks with a reflecting pixel: {share(t['reflecting'], t['blocks'])}",
        f"  a live ray: {share(t['live'], t['reflecting'])}, cancelled: {share(t['cancelled'], t['reflecting'])}, "
        f"no ray: {share(t['no ray'], t['reflecting'])}, for a pixel without a reflection: "
        f"{share(t['aside'], t['reflecting'])}",
        # The title picks one of the four pixels first and gives it a ray if it reflects: a block of which two do
        # has a ray in every second picture, so only whole blocks tell whether rays are missing.
        f"  of the blocks that reflect in every pixel: {share(t['whole live'], t['whole'])} have a live ray",
        f"  live rays for each reflecting pixel: {t['live'] / t['pixels']:.3f}" if t["pixels"] else "  no reflecting pixel",
        "",
        "mean light of blocks with a live ray (luminance)",
        f"  {'':<18}{'blocks':>9}{'finished':>10}{'ray':>10}{'ray':>9}{'capped':>9}",
    ]
    lines += [f["all"].row("all")]
    if f["roughness"]:
        lines += [s.row(n) for s, n in zip(f["roughness"], names(ROUGHNESS, "roughness"))]
    lines += [s.row(n) for s, n in zip(f["light"], names(BRIGHTNESS, "finished"))]
    if f["roughness"]:
        lines += ["", "reflecting pixels by roughness"]
        lines += [f"  {n:<18}{share(c, t['pixels']):>20}" for n, c in zip(names(ROUGHNESS, "roughness"), f["spread"])]
    else:
        lines += ["", "by roughness: unknown, the normals were not saved"]
    judged, dimmed, sums = f["kept"]
    if judged:
        lines += ["", f"pixels showing less of the reflection than the guide says: {share(dimmed, judged)}; "
                  f"the rays count for {sums / judged:.3f} on average"]
    if exposure:
        a, b = exposure
        lines += ["", f"exposure: t90[0] {a:g}, t90[1] {b:g}, product {a * b:.6f} (1: ray and colour have one scale)"]
    return "\n".join(lines)


def png(saved, size):
    """The picture as a PNG's bytes: v / (1 + v), gamma 2.2."""
    width, height = (min(a, b) for a, b in zip(saved.size, size))
    rows = bytearray()
    for y in range(height):
        rows.append(0)
        for x in range(width):
            for v in saved.at(x, y)[:3]:
                v = max(v, 0.0) if math.isfinite(v) else 0.0
                rows.append(int((v / (1 + v)) ** (1 / 2.2) * 255 + 0.5))
    chunk = lambda kind, data: (struct.pack(">I", len(data)) + kind + data
                                + struct.pack(">I", zlib.crc32(kind + data)))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">2I5B", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(bytes(rows), 6)) + chunk(b"IEND", b""))


def mean(saved, size):
    total = [0.0] * 3
    count = 0
    for y in range(min(size[1], saved.size[1])):
        for x in range(min(size[0], saved.size[0])):
            texel = saved.at(x, y)[:3]
            if all(map(math.isfinite, texel)):
                count += 1
                for c in range(3):
                    total[c] += texel[c]
    return [v / max(count, 1) for v in total]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--no-pictures", action="store_true", help="figures only")
    args = parser.parse_args()

    def read(name):
        path = args.folder / f"{name}.bin"
        return Saved(path.read_bytes(), path.name) if path.exists() else None

    try:
        found = figures(read, (args.folder / "b17.bin").read_bytes())
        exposure = read("exposure")
    except (OSError, ValueError) as e:
        sys.exit(f"{args.folder}: {e}")
    print(report(found, exposure and exposure.at(0, 0)))
    pictures = {name: read(name) for name in ("colour", "swapped")}
    for name, saved in pictures.items():
        if saved is None:
            print(f"{name}: not saved")
            continue
        print(f"{name}: mean " + " ".join(f"{v:.5f}" for v in mean(saved, found["sizes"][1])))
        if not args.no_pictures:
            (args.folder / f"{name}.png").write_bytes(png(saved, found["sizes"][1]))


if __name__ == "__main__":
    main()
