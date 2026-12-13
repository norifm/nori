"""Check one recorded drag between two distinct titles for a return to the old order."""

import argparse
import subprocess
import sys


def check(clip, left, top, width, height):
    if min(left, top) < 0 or min(width, height) <= 0:
        sys.exit("The title rectangle must have a positive width and height and fit in the video")
    # Keep every recorded frame, including a single bad frame between two good ones.
    frames = subprocess.check_output([
        "ffmpeg", "-v", "error", "-i", clip, "-vf",
        f"format=gray,crop={width}:{height}:{left}:{top},setpts=N/TB",
        "-fps_mode", "passthrough", "-f", "rawvideo", "-",
    ])
    size = width * height
    if len(frames) < 3 * size:
        sys.exit(f"{clip} needs frames before, during and after a drop")

    # Only pixels that distinguish the two titles count. Ignore the press tint and compression noise.
    pixels = [(i, old, new) for i, (old, new) in enumerate(zip(frames[:size], frames[-size:]))
              if abs(old - new) > 80]
    if len(pixels) < 20:
        sys.exit(f"{clip} has no clear change of titles in the selected area")
    landed = None
    for frame in range(len(frames) // size):
        offset = frame * size
        before = sum(abs(frames[offset + i] - old) for i, old, _ in pixels)
        after = sum(abs(frames[offset + i] - new) for i, _, new in pixels)
        # During motion neither arrangement matches. Require a clear match in each direction.
        if landed is None and after * 3 < before:
            landed = frame
        elif landed is not None and before * 3 < after:
            sys.exit(f"{clip} reached the new order at frame {landed}, then jumped back at frame {frame}")
    if landed == len(frames) // size - 1:
        sys.exit(f"{clip} ended before the drop could be checked")
    print(f"{clip} held the new order from frame {landed}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("clip")
    parser.add_argument("titles", type=int, nargs=4, help="left top width height of both titles in pixels")
    args = parser.parse_args()
    check(args.clip, *args.titles)
