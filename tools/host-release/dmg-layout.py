#!/usr/bin/env python3
"""Draw the installation guide and store its Finder window layout."""
import subprocess
import sys
import tempfile
import datetime
import hashlib
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont
from PIL.TiffImagePlugin import AppendingTiffWriter
from ds_store import DSStore


# Finder includes the title and optional path bars in its saved window bounds.
WINDOW_SIZE = (600, 392)
WINDOW_BOUNDS = "{{200, 160}, {%d, %d}}" % WINDOW_SIZE
ICON_SIZE = 120
ICON_LOCATIONS = {"nori.app": (152, 163), "Applications": (448, 163)}
WORDMARK = Path(__file__).resolve().parents[2] / "crates/desktop-ui/ui/assets/logo.png"


def background(path):
    width, height = WINDOW_SIZE
    # Draw at double resolution for Retina and downsample for standard displays.
    ramp = Image.linear_gradient("L")
    diagonal = Image.blend(ramp, ramp.transpose(Image.Transpose.TRANSPOSE), 0.5)
    image = diagonal.resize((width * 2, height * 2)).point(lambda shade: 40 - 22 * shade / 255).convert("RGB")
    with Image.open(WORDMARK) as logo:
        alpha = logo.getchannel("A")
        alpha = alpha.crop(alpha.getbbox())
        alpha.thumbnail((220, 102), Image.Resampling.LANCZOS)
        image.paste("#f4f4f4", (width - alpha.width // 2, 60), alpha)
    draw = ImageDraw.Draw(image)
    # Finder draws black filenames on custom image backgrounds even in dark mode.
    for x, y in ICON_LOCATIONS.values():
        top = 2 * y + ICON_SIZE + 6
        draw.rounded_rectangle((2 * x - 146, top, 2 * x + 146, top + 64), radius=12, fill="#aaaaaa")
    font = "/System/Library/Fonts/Supplemental/Arial.ttf"
    if not Path(font).exists():
        font = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
    draw.text((width, 572), "Drag nori to Applications", font=ImageFont.truetype(font, 28), fill="#d2d2d2", anchor="mm")
    arrow_y = 2 * ICON_LOCATIONS["nori.app"][1]
    draw.line([(width - 72, arrow_y), (width + 72, arrow_y)], fill="#eeeeee", width=5)
    draw.line([(width + 50, arrow_y - 22), (width + 72, arrow_y), (width + 50, arrow_y + 22)],
              fill="#eeeeee", width=5, joint="curve")
    # Finder reads both scales from one TIFF, including on Linux-built images.
    with AppendingTiffWriter(str(path), new=True) as tiff:
        for frame, dpi in ((image.resize(WINDOW_SIZE, Image.Resampling.LANCZOS), 72), (image, 144)):
            frame.save(tiff, format="TIFF", compression="tiff_lzw", dpi=(dpi, dpi))
            tiff.newFrame()


def build(stage, artifact):
    import dmgbuild

    backdrop = stage.parent / "background.tiff"
    background(backdrop)
    dmgbuild.build_dmg(str(artifact), "nori", settings={
        # LZMA, which macOS 10.15 and later open: a third smaller than zlib.
        "format": "ULMO",
        "files": [str(stage / "nori.app")],
        "symlinks": {"Applications": "/Applications"},
        "icon": str(stage / "nori.app/Contents/Resources/nori.icns"),
        "background": str(backdrop),
        "window_rect": ((200, 160), WINDOW_SIZE),
        "default_view": "icon-view",
        "icon_size": ICON_SIZE,
        "text_size": 16,
        "icon_locations": ICON_LOCATIONS,
        "show_toolbar": False,
        "show_sidebar": False,
        "show_status_bar": False,
        "show_tab_view": False,
        "show_pathbar": False,
    })


def verify(artifact):
    with tempfile.TemporaryDirectory(prefix="nori-layout-check-") as mount:
        subprocess.run(["hdiutil", "attach", "-nobrowse", "-readonly", "-mountpoint", mount, str(artifact)], check=True)
        try:
            root = Path(mount)
            with DSStore.open(str(root / ".DS_Store"), "r") as store:
                options = store["."]["icvp"]
                assert options["iconSize"] == ICON_SIZE
                assert options["backgroundType"] == 2
                assert all("backgroundColor" + channel in options for channel in ("Red", "Green", "Blue"))
                for name, position in ICON_LOCATIONS.items():
                    assert store[name]["Iloc"] == position
                assert store["."]["bwsp"]["WindowBounds"] == WINDOW_BOUNDS
                assert not store["."]["bwsp"]["ShowSidebar"]
            assert {p.name for p in root.iterdir() if not p.name.startswith(".")} == {"nori.app", "Applications"}
        finally:
            subprocess.run(["hdiutil", "detach", mount], check=True)


def build_linux(stage, artifact):
    from mac_alias import Alias, VolumeInfo, TargetInfo

    backdrop = stage / ".background/background.tiff"
    backdrop.parent.mkdir()
    background(backdrop)
    now = datetime.datetime.now(datetime.timezone.utc)
    alias = Alias(volume=VolumeInfo("nori", now, b"H+", 5, 0, b"\0\0", posix_path="/Volumes/nori"),
                  target=TargetInfo(0, "background.tiff", 0, 0, now, b"\0" * 4, b"\0" * 4,
                                    folder_name=".background", posix_path="/.background/background.tiff"))
    with DSStore.open(str(stage / ".DS_Store"), "w+") as store:
        store["."]["vSrn"] = ("long", 1)
        store["."]["icvl"] = ("type", b"icnv")
        store["."]["bwsp"] = {"WindowBounds": WINDOW_BOUNDS, "ShowSidebar": False,
                               "ShowToolbar": False, "ShowStatusBar": False, "ShowPathbar": False,
                               "ShowTabView": False}
        # Without the RGB fields Finder ignores the entire icon view, including the image.
        store["."]["icvp"] = {"viewOptionsVersion": 1, "backgroundType": 2,
                               "backgroundColorRed": 1.0, "backgroundColorGreen": 1.0, "backgroundColorBlue": 1.0,
                               "backgroundImageAlias": alias.to_bytes(), "iconSize": float(ICON_SIZE),
                               "textSize": 16.0, "arrangeBy": "none", "gridSpacing": 100.0,
                               "gridOffsetX": 0.0, "gridOffsetY": 0.0, "labelOnBottom": True,
                               "showIconPreview": True, "showItemInfo": False,
                               "scrollPositionX": 0.0, "scrollPositionY": 0.0}
        for name, position in ICON_LOCATIONS.items():
            store[name]["Iloc"] = position
    image = stage.parent / "volume.hfs"
    size = sum(path.stat().st_size for path in stage.rglob("*") if path.is_file())
    with image.open("wb") as disk:
        disk.truncate(max(64 * 1024 * 1024, size * 2))
    subprocess.run(["mkfs.hfsplus", "-v", "nori", str(image)], check=True)
    subprocess.run(["hfsplus", str(image), "addall", str(stage)], check=True)
    for path in stage.rglob("*"):
        mode = format(path.stat().st_mode & 0o777, "o")
        subprocess.run(["hfsplus", str(image), "chmod", mode, "/" + str(path.relative_to(stage))], check=True)
    subprocess.run(["hfsplus", str(image), "symlink", "/Applications", "/Applications"], check=True)
    listing = subprocess.check_output(["hfsplus", str(image), "ls", "/nori.app/Contents/MacOS"], text=True)
    executable = next(line for line in listing.splitlines() if line.endswith(" nori"))
    assert int(executable.split()[0], 8) & 0o111 == 0o111, "DMG executable permissions"
    subprocess.run(["dmg", "build", str(image), str(artifact)], check=True, stdout=subprocess.DEVNULL)
    extracted = stage.parent / "verified.hfs"
    subprocess.run(["dmg", "extract", str(artifact), str(extracted)], check=True, stdout=subprocess.DEVNULL)
    roundtrip = stage.parent / "roundtrip"
    roundtrip.mkdir()
    subprocess.run(["hfsplus", str(extracted), "extractall", "/", str(roundtrip)], check=True, stdout=subprocess.DEVNULL)
    for path in stage.rglob("*"):
        if path.is_file():
            contents = (roundtrip / path.relative_to(stage)).read_bytes()
            assert hashlib.sha256(contents).digest() == hashlib.sha256(path.read_bytes()).digest(), path
    result = (roundtrip / "Applications").read_bytes()
    assert result == b"/Applications", "DMG Applications shortcut"
    print(f"Verified DMG contents: {artifact.name}; macOS execution checks skipped")


if __name__ == "__main__":
    if sys.argv[1] == "build":
        build(Path(sys.argv[2]), Path(sys.argv[3]))
    elif sys.argv[1] == "verify":
        verify(Path(sys.argv[2]))
    elif sys.argv[1] == "build-linux":
        build_linux(Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        raise SystemExit("usage: dmg-layout.py build STAGE DMG | verify DMG")
