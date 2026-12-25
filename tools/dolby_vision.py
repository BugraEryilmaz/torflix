"""Generate the player's Dolby Vision fixtures with NumPy, FFmpeg and libx265.

Usage: python tools/dolby_vision.py crates/player/tests/fixtures

The clips are profile 5: their picture is in Dolby's IPT colours and has no
other version in it, so a player that ignores the metadata shows it in wrong
colours. The patches and what they should look like are PATCHES below, and
dolby-vision-hdr10.mkv has the same ones as ordinary HDR10.
"""
import struct
import sys
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory

import numpy as np

# Each patch's light in cd/m2, as linear BT.709 red, green and blue. In rows
# of four.
PATCHES = [
    (60, 0, 0), (0, 60, 0), (0, 0, 60), (0, 50, 50),
    (50, 0, 50), (50, 50, 0), (60, 20, 2), (45, 25, 17),
    (12, 25, 55), (8, 20, 4), (18, 18, 18), (70, 70, 70),
    (6, 0.5, 0.5), (0.5, 0.5, 6), (600, 200, 20), (900, 900, 900),
]

# One frame's metadata, as the dolby_vision crate 3.5.0 (MIT) wrote it from
# its profile 5 defaults with the curves of `reshape` below. `ffprobe
# -show_frames` prints what is in it.
RPU = bytes.fromhex(
    "190809004061b6506ec00401805fe007ff003ffea051ebb66666b3333369ffae14eccccd99999aa84ae14f4c"
    "ccd8000004c28f5c433333766666c147ae43d70a4000003f5c291051eb90000010ccccd000001000001051eb"
    "900000100000087f0a3d9fae14883d70a419999a0000030219999a000003020000030344000063e0d224001f"
    "8b6088640000217d4ae0000003000100000300010000030008573fd47fd47fd468573fd47fd47fd468573fff"
    "e0000003000003000003000c8401f01c2a60100a0000030000030000030024180fa000040fa00190a0301c00"
    "4004000209007fc000450b010000030018b1229b80"
)
# Its two matrices.
IPT_TO_LMS = np.array([[8192, 799, 1681], [8192, -933, 1091], [8192, 267, -5545]]) / 8192
CROSSTALK = np.array([[17081, -349, -349], [-349, 17081, -349], [-349, -349, 17081]]) / 16384

BT709_TO_BT2020 = np.array([[0.6274039, 0.3292830, 0.0433131],
                            [0.0690973, 0.9195404, 0.0113623],
                            [0.0163914, 0.0880133, 0.8955953]])
BT2020_TO_XYZ = np.array([[0.6369580, 0.1446169, 0.1688810],
                          [0.2627002, 0.6779981, 0.0593017],
                          [0, 0.0280727, 1.0609851]])
# Hunt, Pointer and Estevez, for D65.
XYZ_TO_LMS = np.array([[0.40024, 0.7076, -0.08081], [-0.2263, 1.16532, 0.0457], [0, 0, 0.91822]])


def pq(light):
    """PQ codes from 0 to 1 of light in cd/m2."""
    power = np.clip(np.asarray(light) / 10000, 0, None) ** (2610 / 16384)
    return ((3424 / 4096 + 2413 / 128 * power) / (1 + 2392 / 128 * power)) ** (2523 / 32)


def reshape(signal):
    """What the metadata's curves make of a stored colour. They are bent far
    more than an encoder would, so that ignoring one of them shows."""
    i, p, t = signal
    if i < 256 / 1024:
        intensity = 0.01 + 0.7 * i + 0.6 * i * i
    elif i < 640 / 1024:
        intensity = -0.0025 + 0.85 * i + 0.2 * i * i
    else:
        intensity = 0.0365625 + 0.9125 * i
    terms = np.array([i, p, t, i * p, i * t, p * t, i * p * t])
    return np.array([
        intensity,
        0.04 + terms @ [0.05, 0.85, 0.02, 0.06, 0, -0.04, 0.02]
        + terms**2 @ [0, 0.05, 0, 0, 0.02, 0, 0],
        -0.03 + terms @ [-0.04, 0.03, 1.05, 0, 0.05, 0, 0],
    ])


def stored(bt2020):
    """The 10-bit code that shows this light: every step undone in turn."""
    lms = np.linalg.solve(CROSSTALK, XYZ_TO_LMS @ BT2020_TO_XYZ @ bt2020)
    wanted = np.linalg.solve(IPT_TO_LMS, pq(lms)) + [0, 0.5, 0.5]
    signal = wanted.copy()
    for _ in range(40):
        slope = [(reshape(signal + d) - reshape(signal - d)) / 2e-5 for d in np.eye(3) * 1e-5]
        signal = signal - np.linalg.solve(np.array(slope).T, reshape(signal) - wanted)
    return np.clip(np.round(signal * 1023), 0, 1023)


def hdr10(bt2020):
    """The same light as BT.2020 PQ in limited range."""
    r, g, b = pq(bt2020)
    y = 0.2627 * r + 0.6780 * g + 0.0593 * b
    return np.round([64 + 876 * y, 512 + 896 * (b - y) / 1.8814, 512 + 896 * (r - y) / 1.4746])


def picture(codes, width, height, bar=0):
    """One 4:2:0 frame of patches in rows of four, over and under black."""
    planes = []
    for plane, half in enumerate((1, 2, 2)):
        w, h, edge = width // half, height // half, bar // half
        rows = h - 2 * edge
        lines = [np.repeat([c[plane] for c in codes[r * 4 : r * 4 + 4]], w // 4) for r in range(4)]
        black = np.full(w, 0 if plane == 0 else 512)
        stack = [black] * edge + [lines[y * 4 // rows] for y in range(rows)] + [black] * edge
        planes.append(np.array(stack, "<u2").tobytes())
    return b"".join(planes)


def ffmpeg(*args):
    run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", *map(str, args)], check=True)


def encode(folder, frames, size, rate, keyint, options):
    raw, stream = folder / "clip.yuv", folder / "clip.hevc"
    raw.write_bytes(b"".join(frames))
    ffmpeg("-f", "rawvideo", "-pix_fmt", "yuv420p10le", "-s", size, "-r", rate, "-i", raw,
           "-c:v", "libx265", "-preset", "medium", "-crf", "4", "-x265-params",
           f"log-level=error:pools=4:keyint={keyint}:scenecut=0:repeat-headers=1:aud=1:{options}",
           stream)
    return stream.read_bytes()


def with_metadata(stream, damaged_from=None):
    """Put the RPU at the end of each frame. From frame `damaged_from` on it
    does not begin as one."""
    start = b"\0\0\0\1" + bytes([35 << 1, 1])  # An access unit delimiter.
    frames = stream.split(start)[1:]
    out = b""
    for n, frame in enumerate(frames):
        broken = damaged_from is not None and n >= damaged_from
        rpu = b"\x18" + RPU[1:] if broken else RPU
        out += start + frame + b"\0\0\0\1" + bytes([62 << 1, 1]) + rpu
    return out


def mux(folder, stream, rate, target):
    """An MKV that says it is profile 5, with only a base layer and an RPU."""
    source, mp4 = folder / "clip.hevc", folder / "clip.mp4"
    source.write_bytes(stream)
    ffmpeg("-r", rate, "-i", source, "-c", "copy", "-tag:v", "hev1", mp4)
    data = bytearray(mp4.read_bytes())
    record = struct.pack(">I4sBBHI16x", 32, b"dvcC", 1, 0, 5 << 9 | 1 << 3 | 0b101, 0)
    # The boxes around the video's sample entry, which grow by the record.
    at, end, path = 0, len(data), []
    for name, header in [(b"moov", 8), (b"trak", 8), (b"mdia", 8), (b"minf", 8), (b"stbl", 8),
                         (b"stsd", 16), (b"hev1", 0)]:
        while data[at + 4 : at + 8] != name:
            at += struct.unpack_from(">I", data, at)[0]
            assert at < end, name
        path.append(at)
        end = at + struct.unpack_from(">I", data, at)[0]
        at += header
    for box in path:
        struct.pack_into(">I", data, box, struct.unpack_from(">I", data, box)[0] + len(record))
    data[end:end] = record
    mp4.write_bytes(data)
    ffmpeg("-i", mp4, "-c", "copy", "-strict", "unofficial", target)


def main(out):
    light = [BT709_TO_BT2020 @ np.array(p, float) for p in PATCHES]
    dolby = [stored(l) for l in light]
    with TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        still = encode(tmp, [picture(dolby, 960, 540)] * 48, "960x540", 24, 24, "range=full")
        mux(tmp, with_metadata(still), 24, out / "dolby-vision.mkv")
        mux(tmp, with_metadata(still, damaged_from=24), 24, out / "dolby-vision-damaged.mkv")
        mux(tmp, still, 24, out / "dolby-vision-stripped.mkv")

        copy = encode(tmp, [picture([hdr10(l) for l in light], 960, 540)] * 48, "960x540", 24, 24,
                      "range=limited:hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc"
                      ":master-display=G(8500,39850)B(6550,2300)R(35400,14600)WP(15635,16450)"
                      "L(10000000,1):max-cll=1000,100")
        (tmp / "copy.hevc").write_bytes(copy)
        ffmpeg("-r", 24, "-i", tmp / "copy.hevc", "-c", "copy", tmp / "copy.mp4")
        ffmpeg("-i", tmp / "copy.mp4", "-c", "copy", out / "dolby-vision-hdr10.mkv")

        # A minute at a picture a second, the patches in another order in each.
        turns = [dolby[n % 16 :] + dolby[: n % 16] for n in range(60)]
        frames = [picture(turn, 320, 180, bar=22) for turn in turns]
        bars = encode(tmp, frames, "320x180", 1, 1, "range=full")
        mux(tmp, with_metadata(bars), 1, out / "bars-dolby-vision.mkv")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
