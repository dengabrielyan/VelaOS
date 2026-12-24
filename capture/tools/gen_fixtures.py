#!/usr/bin/env python3
"""Regenerate the recorded UVC test fixtures used by the capture crate.

The generated files are deterministic and small:

* testdata/uvc_descriptors.bin - a real USB configuration descriptor set for a
  UVC 1.1 camera: IAD, VideoControl interface (camera terminal + processing
  unit + streaming output terminal + interrupt endpoint), VideoStreaming
  interface alt 0 with two MJPEG frames (64x48 and 320x240) and one YUY2 frame
  (64x48), and alt 1 with the isochronous IN endpoint 0x81.
* testdata/frame_64x48.jpg and testdata/frame_64x48_b.jpg - baseline JPEG
  frames produced with Pillow (colour bars and a shifted palette).

No camera, microphone or host media device is touched.
"""

import os
import struct
import sys

try:
    from PIL import Image
except ImportError as exc:  # pragma: no cover - tooling only
    sys.exit("Pillow is required to regenerate the JPEG fixtures: %s" % exc)

HERE = os.path.dirname(os.path.abspath(__file__))
TESTDATA = os.path.join(os.path.dirname(HERE), "testdata")


def desc(dtype, payload):
    return bytes([2 + len(payload), dtype]) + payload


def cs(subtype, payload):
    return bytes([3 + len(payload), 0x24, subtype]) + payload


def cs_input_header(num_formats, total_len, endpoint, terminal_link, controls):
    body = struct.pack("<BHB", num_formats, total_len, endpoint)
    body += struct.pack("<BBBBBB", 0, terminal_link, 2, 0, 0, 1)
    body += bytes(controls)
    return bytes([3 + len(body), 0x24, 0x01]) + body


def mjpeg_format(index, num_frames, default_frame):
    body = struct.pack(
        "<BBBBBBBB",
        index,
        num_frames,
        0,
        default_frame,
        1,
        1,
        0,
        0,
    )
    return bytes([3 + len(body), 0x24, 0x06]) + body


def mjpeg_frame(index, width, height, default, min_i, max_i, step, max_bytes):
    body = struct.pack(
        "<BBHHIIII",
        index,
        0,
        width,
        height,
        width * height * 8,
        width * height * 8 * 30,
        max_bytes,
        default,
    )
    body += struct.pack("<BIII", 0, min_i, max_i, step)
    return bytes([3 + len(body), 0x24, 0x07]) + body


def yuy2_format(index, num_frames, default_frame):
    guid = bytes(
        [0x59, 0x55, 0x59, 0x32, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]
    )
    body = struct.pack("<BB", index, num_frames) + guid
    body += struct.pack("<BBBBBB", 16, default_frame, 1, 1, 0, 0)
    return bytes([3 + len(body), 0x24, 0x04]) + body


def uncompressed_frame(index, width, height, default, min_i, max_i, step, max_bytes):
    body = struct.pack(
        "<BBHHIIII",
        index,
        0,
        width,
        height,
        width * height * 16,
        width * height * 16 * 30,
        max_bytes,
        default,
    )
    body += struct.pack("<BIII", 0, min_i, max_i, step)
    return bytes([3 + len(body), 0x24, 0x05]) + body


def endpoint(address, attributes, max_packet, interval):
    return struct.pack("<BBBBHB", 7, 0x05, address, attributes, max_packet, interval)


def build_descriptors():
    iad = bytes([8, 0x0B, 0, 2, 0x0E, 0x03, 0, 0])

    vc_iface = struct.pack("<BBBBBBBBB", 9, 0x04, 0, 0, 0, 0x0E, 0x01, 0, 0)
    camera_terminal = bytes([18, 0x24, 0x02, 1]) + struct.pack("<HBBHHH", 0x0201, 0, 0, 0, 0, 0)
    camera_terminal += bytes([3, 0x0E, 0x00, 0x00])
    assert len(camera_terminal) == 18
    processing_unit = bytes(
        [11, 0x24, 0x05, 2, 1, 0, 0, 1, 0x02, 0, 0x04]
    )
    # 11 bytes: len,type,sub,unitID,sourceID,wMaxMultiplier(2),bControlSize,bmControls(1),iProcessing,bmVideoStandards
    output_terminal = bytes([9, 0x24, 0x03, 3]) + struct.pack("<HBB", 0x0101, 0, 2) + bytes([0])
    vc_interrupt = endpoint(0x83, 0x03, 16, 8)

    vc_class_len = 13 + len(camera_terminal) + len(processing_unit) + len(output_terminal)
    # VideoControl class-specific descriptor subtype 0x01 is VC_HEADER.
    vc_header = bytes([13, 0x24, 0x01]) + struct.pack("<HHI", 0x0110, vc_class_len, 48_000_000)
    vc_header += bytes([1, 1])
    assert len(vc_header) == 13

    vs_alt0_iface = struct.pack("<BBBBBBBBB", 9, 0x04, 1, 0, 0, 0x0E, 0x02, 0, 0)

    mjpeg_frames = (
        mjpeg_frame(1, 64, 48, 666666, 333333, 1_000_000, 333333, 64 * 48 * 2)
        + mjpeg_frame(2, 320, 240, 333333, 333333, 666666, 333333, 320 * 240 * 2)
    )
    mp_format = mjpeg_format(1, 2, 1) + mjpeg_frames
    yuy2_frames = uncompressed_frame(1, 64, 48, 666666, 333333, 666666, 333333, 64 * 48 * 2)
    yuy2 = yuy2_format(2, 1, 1) + yuy2_frames

    # VS input header (15 bytes) + format 1 + its frames + format 2 + its frames
    vs_body_len = 15 + len(mp_format) + len(yuy2)
    vs_header = cs_input_header(2, vs_body_len, 0x81, 3, [0, 0])
    assert len(vs_header) == 15, len(vs_header)

    vs_alt1_iface = struct.pack("<BBBBBBBBB", 9, 0x04, 1, 1, 1, 0x0E, 0x02, 0, 0)
    vs_iso_ep = endpoint(0x81, 0x05, 0x0400, 1)

    body = (
        iad
        + vc_iface
        + vc_header
        + camera_terminal
        + processing_unit
        + output_terminal
        + vc_interrupt
        + vs_alt0_iface
        + vs_header
        + mp_format
        + yuy2
        + vs_alt1_iface
        + vs_iso_ep
    )
    total = 9 + len(body)
    config = struct.pack("<BBHBBBBB", 9, 0x02, total, 2, 1, 0, 0x80, 250)
    return config + body


def make_jpeg(path, second):
    width, height = 64, 48
    img = Image.new("RGB", (width, height))
    px = img.load()
    bars = [
        (235, 235, 235),
        (235, 235, 16),
        (16, 235, 235),
        (16, 235, 16),
        (235, 16, 235),
        (235, 16, 16),
        (16, 16, 235),
        (16, 16, 16),
    ]
    if second:
        bars = [(r // 2 + 20, g // 2 + 40, b) for (r, g, b) in bars[::-1]]
    for y in range(height):
        for x in range(width):
            r, g, b = bars[(x * len(bars)) // width]
            if y >= height - 8:
                level = 40 + ((x * 3) % 120)
                r, g, b = level, level, level
            px[x, y] = (r, g, b)
    img.save(path, "JPEG", quality=80, optimize=False, progressive=False, subsampling=2)
    with open(path, "rb") as f:
        data = f.read()
    if not data.startswith(b"\xff\xd8") or not data.endswith(b"\xff\xd9"):
        sys.exit("generated JPEG has no SOI/EOI")
    # Pillow 13 may add a denser Huffman table; it is still a valid baseline
    # JPEG and the crate test asserts SOF0 64x48.


def main():
    os.makedirs(TESTDATA, exist_ok=True)
    descs = build_descriptors()
    with open(os.path.join(TESTDATA, "uvc_descriptors.bin"), "wb") as f:
        f.write(descs)
    make_jpeg(os.path.join(TESTDATA, "frame_64x48.jpg"), False)
    make_jpeg(os.path.join(TESTDATA, "frame_64x48_b.jpg"), True)
    print("uvc_descriptors.bin: %d bytes" % len(descs))
    for name in ("frame_64x48.jpg", "frame_64x48_b.jpg"):
        p = os.path.join(TESTDATA, name)
        print("%s: %d bytes" % (name, os.path.getsize(p)))


if __name__ == "__main__":
    main()
