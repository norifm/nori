#!/usr/bin/env python3
"""Measure flicker inside a fixed player while the page scrolls at a steady speed.

Use the same crop and scroll speed for each recording. Exclude cuts, taps, the
scroll reversal and moving controls. Example for a 720 px wide Android recording:
    python3 tools/check-tint.py scroll.mp4 --crop 660:80:30:1090 --start 55 --frames 200
Requires ffmpeg. Values are 8-bit brightness levels averaged over small regions.
"""

import argparse
import collections
import subprocess


def measure(frames):
    window = collections.deque(maxlen=9)
    peak = step = swing = 0
    count = 0
    for count, frame in enumerate(frames, 1):
        if count == 1:
            first = frame
        swing = max(swing, max(abs(x - y) for x, y in zip(first, frame)))
        if window:
            step = max(step, max(abs(x - y) for x, y in zip(window[-1], frame)))
        window.append(frame)
        # A steady color change stays between its neighbors. Check both a
        # single-frame flash and a slower pulse spanning up to eight frames.
        for gap in (1, 2, 4):
            if len(window) > 2 * gap:
                samples = zip(window[-1 - 2 * gap], window[-1 - gap], frame)
                peak = max(peak, max(max(b - max(a, c), min(a, c) - b) for a, b, c in samples))
    return count, step, peak, swing


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("video")
    parser.add_argument("--crop", required=True, metavar="WIDTH:HEIGHT:X:Y")
    parser.add_argument("--start", type=int, default=0, help="first decoded frame, counting from zero")
    parser.add_argument("--frames", type=int, default=200)
    parser.add_argument("--max-step", type=int, default=5, help="largest allowed change between consecutive frames")
    parser.add_argument("--max-pulse", type=int, default=4, help="fail above this many brightness levels")
    args = parser.parse_args()
    if args.start < 0 or args.frames < 9 or min(args.max_step, args.max_pulse) < 0:
        parser.error("need at least nine frames and nonnegative start and limits")
    try:
        w, h, x, y = map(int, args.crop.split(":"))
    except ValueError:
        parser.error("expected a crop of WIDTH:HEIGHT:X:Y")
    if min(w, h) < 8 or min(x, y) < 0:
        parser.error("crop must be at least 8 by 8 with nonnegative coordinates")
    filters = (f"trim=start_frame={args.start}:end_frame={args.start + args.frames},"
               f"crop={w}:{h}:{x}:{y}:exact=1,scale={w // 8}:{h // 8}:flags=area,format=gray,setpts=N/(FRAME_RATE*TB)")
    cmd = ["ffmpeg", "-v", "error", "-i", args.video, "-vf", filters, "-fps_mode", "passthrough",
           "-c:v", "rawvideo", "-f", "image2pipe", "-"]
    size = (w // 8) * (h // 8)
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as process:
        count, step, peak, swing = measure(iter(lambda: process.stdout.read(size), b""))
    if process.returncode or count != args.frames:
        parser.error(f"decoded {count} of {args.frames} requested frames")
    print(f"{count} frames, largest step {step} (limit {args.max_step}), largest pulse {peak} (limit {args.max_pulse})")
    if swing <= 2:
        parser.error("too little motion to check, choose a crop with changing artwork")
    return int(step > args.max_step or peak > args.max_pulse)


if __name__ == "__main__":
    raise SystemExit(main())
