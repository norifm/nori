#!/usr/bin/env python3
"""A two-finger touchpad swipe on a wlroots compositor (wlr-virtual-pointer), at the output's center.

    tools/touchpad-swipe.py swipe STEPS PIXELS [--every MS] [--rest MS]
    tools/touchpad-swipe.py stay

swipe sends STEPS vertical scroll frames of PIXELS each (positive scrolls down), one every MS milliseconds,
from the finger source, then waits REST milliseconds with the fingers still and lifts them (an axis stop), as
libinput reports a touchpad. stay keeps a pointer on the seat until killed, as a laptop's touchpad is: the
seat loses its pointer when a swipe's goes, and apps with it the frames they have not handled yet. Needs
WAYLAND_DISPLAY; nothing but the standard library.
"""
import argparse
import os
import socket
import struct
import time

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
commands = parser.add_subparsers(dest="command", required=True)
swipe = commands.add_parser("swipe")
swipe.add_argument("steps", type=int)
swipe.add_argument("pixels", type=float)
swipe.add_argument("--every", type=float, default=8.0)
swipe.add_argument("--rest", type=float, default=0.0)
commands.add_parser("stay")
args = parser.parse_args()

display = os.environ["WAYLAND_DISPLAY"]
connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
connection.connect(display if display.startswith("/") else os.path.join(os.environ["XDG_RUNTIME_DIR"], display))

DISPLAY, REGISTRY = 1, 2
ids = iter(range(3, 1 << 20))


def send(target, opcode, payload=b""):
    connection.sendall(struct.pack("<II", target, (8 + len(payload)) << 16 | opcode) + payload)


def uint(*values):
    return struct.pack(f"<{len(values)}I", *values)


def fixed(value):
    return struct.pack("<i", round(value * 256))


def string(text):
    data = text.encode() + b"\0"
    return uint(len(data)) + data + b"\0" * (-len(data) % 4)


def roundtrip():
    """Every event until the compositor has handled what was sent, as (object, opcode, payload)."""
    done = next(ids)
    send(DISPLAY, 0, uint(done))  # wl_display.sync
    buffer, events = b"", []
    while True:
        chunk = connection.recv(4096)
        if not chunk:
            raise SystemExit("the compositor closed the connection")
        buffer += chunk
        while len(buffer) >= 8:
            target, header = struct.unpack_from("<II", buffer)
            size = header >> 16
            if len(buffer) < size:
                break
            if target == DISPLAY and header & 0xFFFF == 0:  # wl_display.error
                raise SystemExit(f"protocol error: {buffer[8:size]!r}")
            if target == done:
                return events
            events.append((target, header & 0xFFFF, buffer[8:size]))
            buffer = buffer[size:]


def now():
    return int(time.monotonic() * 1000) & 0xFFFFFFFF


send(DISPLAY, 1, uint(REGISTRY))  # wl_display.get_registry
globals_ = {}
for target, opcode, payload in roundtrip():
    if target == REGISTRY and opcode == 0:  # wl_registry.global
        name, length = struct.unpack_from("<II", payload)
        interface = payload[8:8 + length - 1].decode()
        globals_[interface] = (name, struct.unpack_from("<I", payload, 8 + length + (-length % 4))[0])
if "zwlr_virtual_pointer_manager_v1" not in globals_:
    raise SystemExit("the compositor has no wlr-virtual-pointer")
name, _ = globals_["zwlr_virtual_pointer_manager_v1"]
manager, pointer = next(ids), next(ids)
send(REGISTRY, 0, uint(name) + string("zwlr_virtual_pointer_manager_v1") + uint(1, manager))  # wl_registry.bind
send(manager, 0, uint(0, pointer))  # create_virtual_pointer, the default seat

VERTICAL, FINGER = 0, 1
send(pointer, 1, uint(now(), 1, 1, 2, 2))  # motion_absolute: the middle of the outputs
send(pointer, 4)  # frame
roundtrip()
if args.command == "stay":
    while connection.recv(4096):
        pass
    raise SystemExit("the compositor closed the connection")
for _ in range(args.steps):
    time.sleep(args.every / 1000)
    send(pointer, 5, uint(FINGER))  # axis_source
    send(pointer, 3, uint(now(), VERTICAL) + fixed(args.pixels))  # axis
    send(pointer, 4)
    roundtrip()
time.sleep(args.rest / 1000)
send(pointer, 5, uint(FINGER))
send(pointer, 6, uint(now(), VERTICAL))  # axis_stop
send(pointer, 4)
send(pointer, 8)  # destroy
roundtrip()
