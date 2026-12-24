"""Render the README loop offline from reviewed, already anonymized Desktop captures."""

import argparse
from io import BytesIO
from math import cos, pi, sin
from pathlib import Path
from zipfile import BadZipFile, ZipFile, is_zipfile

try:
    from PIL import Image, ImageDraw, ImageFilter
except ModuleNotFoundError:
    raise SystemExit("The README tour needs Python with Pillow. See docs/CONTRIBUTING.md#readme-tour.")


OUTPUT = Path(__file__).resolve().parents[2] / "docs/screenshots/relay-tour.gif"
WINDOW = (1648, 1144)
SIZE = (1360, 944)
FRAME_MS = 40
# Magnification and pointer rest position in the unscaled scene.
CLOSEUPS = {"accounts": (1.76, (136, 128)), "connect": (2.0, (1137, 465))}

# Destination, pointer target in the unscaled window, travel time (frames),
# vertical arc (px), reading time (ms). End on the opening frame.
STEPS = [
    ("week",     (599, 37),    15, -22,  600),
    ("point",    (764, 306),   13, -45, 1300),
    ("overview", (528, 37),    14, -55,  460),
    ("accounts", (136, 128),   14, -16, 1360),
    ("members",  (90, 174),     9,   8, 1280),
    ("rules",    (426, 36),    14, -30, 1260),
    ("connect",  (1575, 37),   22,  66, 1140),
    ("rules",    (1029, 502),  13, -20,  280),
    ("usage",    (102, 261),   20, -66, 1280),
    ("refresh",  (102, 261),    0,   0, 1450),
    ("overview", (121, 86),    12, -10, 1500),
]


def load_scenes(open_image):
    scenes = {}
    for name in sorted({step[0] for step in STEPS}):
        with open_image(f"{name}.png") as stream, Image.open(stream, formats=["PNG"]) as image:
            if image.size != WINDOW:
                raise ValueError(f"{name}.png: expected {WINDOW}, got {image.size}")
            if image.has_transparency_data:
                raise ValueError(f"{name}.png: flatten the image before rendering")
            # Do not carry capture metadata through to the GIF.
            scenes[name] = image.convert("RGB")
            scenes[name].info.clear()

    # Balance the large neutral surfaces with less frequent chart and icon colors.
    samples = Image.new("RGB", (412, 286 * len(scenes)))
    for i, scene in enumerate(scenes.values()):
        samples.paste(scene.resize((412, 286), Image.Resampling.NEAREST), (0, i * 286))
    palette = samples.quantize(112)
    accents = samples.quantize(139, method=Image.Quantize.MAXCOVERAGE, kmeans=2)
    cursor = [12, 33, 31, 255, 255, 255, 19, 107, 87, 28, 166, 130, 92, 208, 180]
    palette.putpalette(palette.getpalette()[:112 * 3] + accents.getpalette()[:139 * 3] + cursor)
    return scenes, palette


def pointer(pressed):
    # Supersample just the pointer, not the text in the captured window.
    shape = [(0, 0), (3, 27), (10, 20), (16, 32), (22, 29), (16, 17), (26, 16)]
    points = [(4 * (42 + x), 4 * (42 + y)) for x, y in shape]
    layer = Image.new("RGBA", (336, 336))
    pen = ImageDraw.Draw(layer)
    pen.line(points + points[:2], "white", width=16, joint="curve")
    pen.polygon(points, "#0c211f")
    shadow = Image.new("RGBA", layer.size)
    shadow.paste((0, 26, 18, 135), (0, 10, 336, 346), layer.getchannel("A"))
    result = Image.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(7)), layer)
    side = 74 if pressed else 84
    return result.resize((side, side), Image.Resampling.LANCZOS)


def viewport(scene, zoom):
    w, h = (n / zoom for n in WINDOW)
    x, y = (0, 0) if scene == "accounts" else ((WINDOW[0] - w) / 2, (WINDOW[1] - h) / 2)
    return x, y, x + w, y + h


def project(scene, pos, zoom):
    x, y, right, bottom = viewport(scene, zoom)
    return (round((pos[0] - x) * SIZE[0] / (right - x)),
            round((pos[1] - y) * SIZE[1] / (bottom - y)))


def interpolate(start, end, t, arc=0):
    return (round(start[0] + (end[0] - start[0]) * t),
            round(start[1] + (end[1] - start[1]) * t + arc * sin(pi * t)))


def animate(scenes, palette, durations):
    arrow, press = pointer(False), pointer(True)

    def view(scene, zoom=1):
        source = scenes[scene].resize(SIZE, Image.Resampling.LANCZOS, box=viewport(scene, zoom))
        return source.quantize(palette=palette, dither=Image.Dither.NONE)

    def frame(base, pos, ms=FRAME_MS, ripple=0, pressed=False):
        x, y = pos
        region = (x - 42, y - 42, x + 42, y + 42)
        tile = base.crop(region).convert("RGB")
        if ripple:
            pen = ImageDraw.Draw(tile, "RGBA")
            r = 10 + 4 * ripple
            pen.ellipse((42 - r, 42 - r, 42 + r, 42 + r), (23, 163, 125, 55 - 7 * ripple),
                        (13, 142, 112, 196 - 25 * ripple), width=3)
        icon = press if pressed else arrow
        offset = 42 - icon.width // 2
        tile.paste(icon, (offset, offset), icon)
        out = base.copy()
        out.paste(tile.quantize(palette=palette, dither=Image.Dither.NONE), region)
        durations.append(ms)
        return out

    scene, pos, _, _, hold = STEPS[-1]
    current = view(scene)
    start = project(scene, pos, 1)
    yield frame(current, start, hold)
    for index, (target, pos, steps, arc, pause) in enumerate(STEPS):
        end = project(scene, pos, CLOSEUPS[scene][0] if scene in CLOSEUPS else 1)
        for i in range(1, steps + 1):
            t = (1 - cos(pi * i / steps)) / 2
            x, y = interpolate(start, end, t, arc)
            if scene == "point" and y < project(scene, (0, 260), 1)[1]:
                scene = "week"
                current = view(scene)
            yield frame(current, (x, y))
        clicked = target not in ("point", "refresh")
        if clicked:
            yield frame(current, end, 80, pressed=True)
            # Signal the actual control, not whatever appears under it after navigation.
            for pulse in range(1, 8 if scene in CLOSEUPS else 3):
                yield frame(current, end, ripple=pulse)
        end = project(target, pos, 1)
        current = view(target)
        if clicked and scene not in CLOSEUPS:
            for pulse in range(3, 8):
                yield frame(current, end, ripple=pulse)

        if target in CLOSEUPS:
            scale, rest = CLOSEUPS[target]
            final = project(target, rest, scale)
            for i in range(1, 8):
                t = (1 - cos(pi * i / 7)) / 2
                current = view(target, 1 + (scale - 1) * t)
                yield frame(current, interpolate(end, final, t))
            end = final
        if index != len(STEPS) - 1:
            yield frame(current, end, pause)
        scene, start = target, end


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("captures", type=Path, help="Folder or ZIP of sanitized PNGs; see docs/CONTRIBUTING.md")
    parser.add_argument("--output", type=Path, default=OUTPUT, help="Output GIF (default: README tour)")
    args = parser.parse_args()
    if args.output.suffix.lower() != ".gif":
        parser.error("Output must be a .gif file")
    try:
        if args.captures.is_dir():
            scenes, palette = load_scenes(lambda name: (args.captures / name).open("rb"))
        elif is_zipfile(args.captures):
            with ZipFile(args.captures) as archive:
                scenes, palette = load_scenes(archive.open)
        else:
            parser.error("Expected a capture directory or ZIP file")
    except (BadZipFile, OSError, ValueError, KeyError) as error:
        parser.error(str(error))
    durations = []
    frames = animate(scenes, palette, durations)
    first = next(frames)
    gif = BytesIO()
    first.save(gif, "GIF", save_all=True, append_images=frames, duration=durations,
               loop=0, disposal=1, optimize=True)
    try:
        args.output.write_bytes(gif.getvalue())
    except OSError as error:
        parser.error(str(error))
    print(f"{args.output}: {sum(durations) / 1000:.2f}s, {args.output.stat().st_size:,} bytes")


if __name__ == "__main__":
    main()
