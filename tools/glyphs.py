#!/usr/bin/env python3
"""Writes nori's Iconoir glyphs: Iconoir.kt, the XML drawables the widgets, shortcuts and car use, and the
desktop's icons.slint.

    python3 tools/glyphs.py <iconoir>/icons

<iconoir>/icons is the icons folder of the Iconoir package (MIT; `npm pack iconoir`), with regular/ and solid/.
Add a glyph to GLYPHS and run this again; nothing else lists them.
"""
import math
import re
import sys
from pathlib import Path
from xml.etree import ElementTree as ET

ROOT = Path(__file__).resolve().parent.parent
KOTLIN = ROOT / "android/app/src/main/kotlin/dev/nori/music/app/ui/Iconoir.kt"
CORE = ROOT / "android/core/src/main/res/drawable"
APP = ROOT / "android/app/src/main/res/drawable"

# Kotlin name: (Iconoir icon, style, flips in right-to-left layouts)
GLYPHS = {
    "HomeSimple": ("home-simple", "regular", False),
    "AlbumList": ("album-list", "regular", False),
    "Settings": ("settings", "regular", False),
    "Search": ("search", "regular", False),
    "ArrowLeft": ("arrow-left", "regular", True),
    "NavArrowRight": ("nav-arrow-right", "regular", True),
    "NavArrowDown": ("nav-arrow-down", "regular", False),
    "NavArrowUp": ("nav-arrow-up", "regular", False),
    "MoreHoriz": ("more-horiz", "regular", False),
    "Xmark": ("xmark", "regular", False),
    "FilterList": ("filter-list", "regular", False),
    "ScanQrCode": ("scan-qr-code", "regular", False),
    "Plus": ("plus", "regular", False),
    "Minus": ("minus", "regular", False),
    "Check": ("check", "regular", False),
    "Menu": ("menu", "regular", False),
    "PlaySolid": ("play", "solid", False),
    "PauseSolid": ("pause", "solid", False),
    "RewindSolid": ("rewind", "solid", False),
    "ForwardSolid": ("forward", "solid", False),
    "Shuffle": ("shuffle", "regular", False),
    "Repeat": ("repeat", "regular", False),
    "RepeatOnce": ("repeat-once", "regular", False),
    "QuoteMessage": ("quote-message", "regular", False),
    "Playlist": ("playlist", "regular", True),
    "PlaylistPlay": ("playlist-play", "regular", True),
    "PlusCircle": ("plus-circle", "regular", False),
    "MinusCircle": ("minus-circle", "regular", False),
    "CompactDisc": ("compact-disc", "regular", False),
    "User": ("user", "regular", False),
    "FolderPlus": ("folder-plus", "regular", False),
    "HalfMoon": ("half-moon", "regular", False),
    "AntennaSignal": ("antenna-signal", "regular", False),
    "Sparks": ("sparks", "regular", False),
    "MagicWand": ("magic-wand", "regular", False),
    "ArrowUp": ("arrow-up", "regular", False),
    "ArrowDown": ("arrow-down", "regular", False),
    "Prohibition": ("prohibition", "regular", False),
    "ShareIos": ("share-ios", "regular", False),
    "InfoCircle": ("info-circle", "regular", False),
    "Community": ("community", "regular", False),
    "Trash": ("trash", "regular", False),
    "EditPencil": ("edit-pencil", "regular", False),
    "Refresh": ("refresh", "regular", False),
    "RefreshDouble": ("refresh-double", "regular", False),
    "Copy": ("copy", "regular", False),
    "Key": ("key", "regular", False),
    "UserPlus": ("user-plus", "regular", False),
    "LogOut": ("log-out", "regular", True),
    "ShareAndroid": ("share-android", "regular", False),
    "Download": ("download", "regular", False),
    "CheckCircle": ("check-circle", "regular", False),
    "DataTransferDown": ("data-transfer-down", "regular", False),
    "CloudDownload": ("cloud-download", "regular", False),
    "WarningCircle": ("warning-circle", "regular", False),
    "MusicNote": ("music-note", "regular", False),
    "MusicDoubleNote": ("music-double-note", "regular", False),
    "ClockRotateRight": ("clock-rotate-right", "regular", False),
    "ViewGrid": ("view-grid", "regular", False),
    "Calendar": ("calendar", "regular", False),
    "CreditCard": ("credit-card", "regular", False),
    "Folder": ("folder", "regular", False),
    "Server": ("server", "regular", False),
    "Subsonic": ("subsonic", "brand", False),
    "Jellyfin": ("jellyfin", "brand", False),
    "YouTubeMusic": ("youtube-music", "brand", False),
    "SoundCloud": ("soundcloud", "brand", False),
    "Play": ("play", "regular", False),
    "ControlSlider": ("control-slider", "regular", False),
    "Palette": ("palette", "regular", False),
    "DashboardSpeed": ("dashboard-speed", "regular", False),
    "MediaImage": ("media-image", "regular", False),
    "MediaImagePlus": ("media-image-plus", "regular", False),
    "SmartphoneDevice": ("smartphone-device", "regular", False),
    "Headset": ("headset", "regular", False),
    "Bluetooth": ("bluetooth", "regular", False),
    "Battery": ("battery-75", "regular", False),
    "Tap": ("single-tap-gesture", "regular", False),
    "Globe": ("globe", "regular", False),
    "Timer": ("timer", "regular", False),
    "SineWave": ("sine-wave", "regular", False),
    "Airplay": ("airplay", "regular", False),
    "Computer": ("computer", "regular", False),
    "Terminal": ("terminal", "regular", False),
    "StatsUpSquare": ("stats-up-square", "regular", False),
    "SoundHigh": ("sound-high", "regular", False),
    "SoundHighSolid": ("sound-high", "solid", False),
    "SoundLow": ("sound-low", "regular", False),
    "SoundOff": ("sound-off", "regular", False),
    "NavArrowLeft": ("nav-arrow-left", "regular", True),
    "EmojiSingRight": ("emoji-sing-right", "regular", False),
    "EmojiSurpriseAlt": ("emoji-surprise-alt", "regular", False),
    "EmojiTalkingHappy": ("emoji-talking-happy", "regular", False),
    "EmojiLookUp": ("emoji-look-up", "regular", False),
    "EmojiSatisfied": ("emoji-satisfied", "regular", False),
    "EmojiThinkRight": ("emoji-think-right", "regular", False),
    "Star": ("star", "regular", False),
    "StarSolid": ("star", "solid", False),
    "Link": ("link", "regular", False),
    "LinkSlash": ("link-slash", "regular", False),
}

# XML drawable: (directory, glyph, shortcut?)
DRAWABLES = {
    "car_add_to_queue": ("core", "PlusCircle", False),
    "car_albums": ("core", "CompactDisc", False),
    "car_artists": ("core", "User", False),
    "car_download": ("core", "Download", False),
    "car_genres": ("core", "ViewGrid", False),
    "car_home": ("core", "HomeSimple", False),
    "car_library": ("core", "AlbumList", False),
    "car_most": ("core", "StatsUpSquare", False),
    "car_new": ("core", "Sparks", False),
    "car_play": ("core", "PlaySolid", False),
    "car_play_next": ("core", "PlaylistPlay", False),
    "car_playlists": ("core", "Playlist", False),
    "car_random": ("core", "Shuffle", False),
    "car_recent": ("core", "ClockRotateRight", False),
    "car_shuffle": ("core", "Shuffle", False),
    "glyph_battery": ("core", "Battery", False),
    "glyph_bluetooth": ("core", "Bluetooth", False),
    "glyph_gauge": ("core", "DashboardSpeed", False),
    "glyph_gear": ("core", "Settings", False),
    "glyph_globe": ("core", "Globe", False),
    "glyph_headphones": ("core", "Headset", False),
    "glyph_info": ("core", "InfoCircle", False),
    "glyph_key": ("core", "Key", False),
    "glyph_link": ("core", "ShareAndroid", False),
    "glyph_play": ("core", "Play", False),
    "glyph_search": ("core", "Search", False),
    "glyph_share": ("core", "ShareIos", False),
    "glyph_speaker": ("core", "SoundHigh", False),
    "glyph_timer": ("core", "Timer", False),
    "glyph_touch": ("core", "Tap", False),
    "glyph_tune": ("core", "ControlSlider", False),
    "glyph_wave": ("core", "SineWave", False),
    "widget_forward": ("app", "ForwardSolid", False),
    "widget_note": ("app", "MusicNote", False),
    "widget_pause": ("app", "PauseSolid", False),
    "widget_play": ("app", "PlaySolid", False),
    "widget_refresh": ("app", "Refresh", False),
    "widget_rewind": ("app", "RewindSolid", False),
    "widget_sparkle": ("app", "Sparks", False),
    "shortcut_album_glyph": ("app", "CompactDisc", True),
    "shortcut_search_glyph": ("app", "Search", True),
    "shortcut_shuffle_glyph": ("app", "Shuffle", True),
}

NS = "{http://www.w3.org/2000/svg}"

# Drawn to the seal's height (android/core/src/main/res/drawable/seal_outline.xml, a square frame, 3 to 21) and
# centred on it, line width unchanged, so a device glyph beside the seal is as tall and as heavy. A glyph too
# wide for that stops at [WIDEST], its line still inside the box.
FITTED = {"SmartphoneDevice", "Headset", "Bluetooth", "Airplay", "Computer", "Terminal"}
FRAME = (3.0, 3.0, 21.0, 21.0)
WIDEST = 22.5

# Drawn to this height instead, centred, line width unchanged: a glyph that fills its whole box, made as large
# as the compact ones beside it (Refresh's full circle by Download's 16 in a page's list head).
SHRUNK = {"Refresh": 16.0}

ARGS = {"M": 2, "L": 2, "T": 2, "H": 1, "V": 1, "C": 6, "S": 4, "Q": 4, "A": 7, "Z": 0}


def commands(d):
    tokens = re.findall(r"[MLHVCSQTAZmlhvcsqtaz]|-?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?", d)
    out, i = [], 0
    while i < len(tokens):
        c = tokens[i]; i += 1
        n = ARGS[c.upper()]
        if n == 0:
            out.append((c, [])); continue
        first = True
        while i < len(tokens) and not tokens[i].isalpha():
            out.append((c if first or c.upper() != "M" else ("L" if c == "M" else "l"), [float(x) for x in tokens[i:i + n]]))
            i += n; first = False
    return out


def points(cmds):
    """Every point a path passes through or pulls toward, absolute."""
    x = y = sx = sy = 0.0
    for c, a in cmds:
        rel = c.islower(); C = c.upper()
        if C == "Z":
            x, y = sx, sy; continue
        if C == "H":
            x = x + a[0] if rel else a[0]; yield x, y; continue
        if C == "V":
            y = y + a[0] if rel else a[0]; yield x, y; continue
        pairs = [(a[5], a[6])] if C == "A" else list(zip(a[0::2], a[1::2]))
        for px, py in pairs:
            yield (x + px, y + py) if rel else (px, py)
        x, y = (x + pairs[-1][0], y + pairs[-1][1]) if rel else pairs[-1]
        if C == "M":
            sx, sy = x, y


def fitted(ds, height=FRAME[3] - FRAME[1]):
    """[ds] scaled about their middle to [height], or to [WIDEST] if that comes first, and centred on [FRAME]."""
    every = [pt for d in ds for pt in points(commands(d))]
    x0, y0 = min(p[0] for p in every), min(p[1] for p in every)
    x1, y1 = max(p[0] for p in every), max(p[1] for p in every)
    k = min(WIDEST / max(x1 - x0, 1e-6), height / max(y1 - y0, 1e-6))
    mx, my = (x0 + x1) / 2, (y0 + y1) / 2
    cx, cy = (FRAME[0] + FRAME[2]) / 2, (FRAME[1] + FRAME[3]) / 2
    X = lambda v: f"{cx + (v - mx) * k:.4g}"
    Y = lambda v: f"{cy + (v - my) * k:.4g}"
    R = lambda v: f"{v * k:.4g}"
    out = []
    for d in ds:
        parts_ = []
        for c, a in commands(d):
            rel = c.islower(); C = c.upper()
            if C == "Z":
                parts_.append(c); continue
            if C == "H":
                parts_.append(c + (R(a[0]) if rel else X(a[0]))); continue
            if C == "V":
                parts_.append(c + (R(a[0]) if rel else Y(a[0]))); continue
            if C == "A":
                end = (R(a[5]), R(a[6])) if rel else (X(a[5]), Y(a[6]))
                parts_.append(c + " ".join([R(a[0]), R(a[1]), f"{a[2]:g}", f"{a[3]:g}", f"{a[4]:g}", *end])); continue
            xy = [(R(px), R(py)) if rel else (X(px), Y(py)) for px, py in zip(a[0::2], a[1::2])]
            parts_.append(c + " ".join(v for pair in xy for v in pair))
        out.append("".join(parts_))
    return out


def parts(svg: Path):
    root = ET.parse(svg).getroot()
    inherited = float(root.get("stroke-width", 1.5))
    out = []
    for el in root.iter():
        tag = el.tag.replace(NS, "")
        if tag in ("svg", "defs", "clipPath", "g"):
            if tag in ("g", "clipPath") or el.get("transform"):
                raise SystemExit(f"{svg}: <{tag}> is not handled")
            continue
        if el.get("transform") or el.get("stroke-dasharray"):
            raise SystemExit(f"{svg}: transform and dashes are not handled")
        if tag == "path":
            d = el.get("d")
        elif tag == "circle":
            cx, cy, r = (float(el.get(k)) for k in ("cx", "cy", "r"))
            d = f"M{cx - r:g} {cy:g}a{r:g} {r:g} 0 1 0 {2 * r:g} 0a{r:g} {r:g} 0 1 0 {-2 * r:g} 0Z"
        elif tag == "rect":
            x, y, w, h = (float(el.get(k)) for k in ("x", "y", "width", "height"))
            r = float(el.get("rx", 0))
            d = (f"M{x + r:g} {y:g}H{x + w - r:g}a{r:g} {r:g} 0 0 1 {r:g} {r:g}V{y + h - r:g}a{r:g} {r:g} 0 0 1 {-r:g} {r:g}"
                 f"H{x + r:g}a{r:g} {r:g} 0 0 1 {-r:g} {-r:g}V{y + r:g}a{r:g} {r:g} 0 0 1 {r:g} {-r:g}Z")
        else:
            raise SystemExit(f"{svg}: <{tag}> is not handled")
        fill = el.get("fill", "none") != "none"
        stroke = el.get("stroke") is not None
        if {el.get("stroke-linecap", "butt"), el.get("stroke-linejoin", "miter")} - {"round", "butt", "miter"}:
            raise SystemExit(f"{svg}: only round and plain ends are handled")
        out.append(dict(d=d, fill=fill, stroke=stroke, width=float(el.get("stroke-width", inherited)),
                        cap=el.get("stroke-linecap") == "round", join=el.get("stroke-linejoin") == "round",
                        even=el.get("fill-rule") == "evenodd"))
    return out


def kotlin_part(p):
    if p["stroke"] and not p["fill"] and p["width"] == 1.5 and p["cap"] and p["join"] and not p["even"]:
        return f'"{p["d"]}"'
    args = [f'"{p["d"]}"']
    if p["fill"]:
        args.append("fill = true")
    if p["even"]:
        args.append("evenOdd = true")
    if not p["stroke"]:
        args.append("stroke = false")
    if p["width"] != 1.5:
        args.append(f'width = {p["width"]:g}f')
    if p["stroke"] and not p["cap"]:
        args.append("cap = false")
    if p["stroke"] and not p["join"]:
        args.append("join = false")
    return f'Part({", ".join(args)})'


def xml_part(p, colour):
    a = [f'android:pathData="{p["d"]}"']
    if p["fill"]:
        a.append(f'android:fillColor="{colour}"')
    if p["even"]:
        a.append('android:fillType="evenOdd"')
    if p["stroke"]:
        a += [f'android:strokeColor="{colour}"', f'android:strokeWidth="{p["width"]:g}"']
        if p["cap"]:
            a.append('android:strokeLineCap="round"')
        if p["join"]:
            a.append('android:strokeLineJoin="round"')
    return "<path " + " ".join(a) + " />"


SWIFT = ROOT / "iphone/Shared/Iconoir.swift"
SEALS = {"seal": CORE / "seal.xml", "sealOutline": CORE / "seal_outline.xml"}
KANJI = ROOT / "android/app/src/main/kotlin/dev/nori/music/app/ui/Kanji.kt"


def arc_cubics(x0, y0, rx, ry, phi, large, sweep, x1, y1):
    """An SVG arc from (x0, y0) as cubic Béziers, each (c1x, c1y, c2x, c2y, x, y), a quarter turn at most."""
    import math
    if rx == 0 or ry == 0 or (x0, y0) == (x1, y1):
        return [(x0, y0, x1, y1, x1, y1)]
    rx, ry = abs(rx), abs(ry)
    cos, sin = math.cos(math.radians(phi)), math.sin(math.radians(phi))
    dx, dy = (x0 - x1) / 2, (y0 - y1) / 2
    x1p, y1p = cos * dx + sin * dy, -sin * dx + cos * dy
    k = x1p ** 2 / rx ** 2 + y1p ** 2 / ry ** 2
    if k > 1:
        rx, ry = rx * math.sqrt(k), ry * math.sqrt(k)
    num = rx ** 2 * ry ** 2 - rx ** 2 * y1p ** 2 - ry ** 2 * x1p ** 2
    co = math.sqrt(max(0.0, num / (rx ** 2 * y1p ** 2 + ry ** 2 * x1p ** 2))) * (-1 if large == sweep else 1)
    cxp, cyp = co * rx * y1p / ry, -co * ry * x1p / rx
    cx, cy = cos * cxp - sin * cyp + (x0 + x1) / 2, sin * cxp + cos * cyp + (y0 + y1) / 2
    angle = lambda ux, uy, vx, vy: math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
    t0 = angle(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    dt = angle((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry)
    if not sweep and dt > 0:
        dt -= 2 * math.pi
    elif sweep and dt < 0:
        dt += 2 * math.pi
    n = max(1, math.ceil(abs(dt) / (math.pi / 2) - 1e-9))
    step = dt / n
    h = 4 / 3 * math.tan(step / 4)
    point = lambda t: (cx + rx * math.cos(t) * cos - ry * math.sin(t) * sin, cy + rx * math.cos(t) * sin + ry * math.sin(t) * cos)
    slope = lambda t: (-rx * math.sin(t) * cos - ry * math.cos(t) * sin, -rx * math.sin(t) * sin + ry * math.cos(t) * cos)
    out = []
    for i in range(n):
        a, b = t0 + i * step, t0 + (i + 1) * step
        (ax, ay), (bx, by) = point(a), point(b)
        (dax, day), (dbx, dby) = slope(a), slope(b)
        out.append((ax + h * dax, ay + h * day, bx - h * dbx, by - h * dby, bx, by))
    out[-1] = out[-1][:4] + (x1, y1)
    return out


def plain_path(d, turn=None):
    """`d` as absolute M, L, C and Z alone (arcs and quadratics as cubics), turned by `turn` (degrees, about
    12 12) when given: what the Swift glyph parser reads."""
    import math
    if turn:
        co, si = math.cos(math.radians(turn)), math.sin(math.radians(turn))
        at = lambda x, y: (12 + (x - 12) * co - (y - 12) * si, 12 + (x - 12) * si + (y - 12) * co)
    else:
        at = lambda x, y: (x, y)
    num = lambda v: f"{v:.3f}".rstrip("0").rstrip(".") if abs(v) >= 0.0005 else "0"
    out = []
    put = lambda c, *xy: out.append(c + " ".join(num(v) for p in zip(xy[0::2], xy[1::2]) for v in at(*p)))
    x = y = sx = sy = 0.0
    last = None  # the previous curve's second control point, and whether it was cubic
    for c, a in commands(d):
        rel = c.islower(); C = c.upper()
        ox, oy = (x, y) if rel else (0.0, 0.0)
        if C == "Z":
            out.append("Z"); x, y = sx, sy; last = None; continue
        if C == "M":
            x, y = ox + a[0], oy + a[1]; sx, sy = x, y; put("M", x, y); last = None
        elif C in "LHV":
            if C == "H":
                x = ox + a[0]
            elif C == "V":
                y = (y if rel else 0.0) + a[0]
            else:
                x, y = ox + a[0], oy + a[1]
            put("L", x, y); last = None
        elif C in "CS":
            if C == "C":
                c1 = (ox + a[0], oy + a[1]); rest = a[2:]
            else:
                c1 = (2 * x - last[0][0], 2 * y - last[0][1]) if last and last[1] else (x, y); rest = a
            c2 = (ox + rest[0], oy + rest[1]); end = (ox + rest[2], oy + rest[3])
            put("C", *c1, *c2, *end); x, y = end; last = (c2, True)
        elif C in "QT":
            if C == "Q":
                q = (ox + a[0], oy + a[1]); end = (ox + a[2], oy + a[3])
            else:
                q = (2 * x - last[0][0], 2 * y - last[0][1]) if last and not last[1] else (x, y); end = (ox + a[0], oy + a[1])
            c1 = (x + 2 / 3 * (q[0] - x), y + 2 / 3 * (q[1] - y))
            c2 = (end[0] + 2 / 3 * (q[0] - end[0]), end[1] + 2 / 3 * (q[1] - end[1]))
            put("C", *c1, *c2, *end); x, y = end; last = (q, False)
        elif C == "A":
            end = (ox + a[5], oy + a[6])
            for cubic in arc_cubics(x, y, a[0], a[1], a[2], bool(a[3]), bool(a[4]), *end):
                put("C", *cubic)
            x, y = end; last = None
    return " ".join(out)


def drawn_parts(path: Path):
    """The paths of an Android vector drawable (the seal's), each with its group's turn baked in."""
    A = "{http://schemas.android.com/apk/res/android}"
    out = []

    def walk(el, turn):
        for child in el:
            if child.tag == "group":
                walk(child, float(child.get(A + "rotation", 0)) + turn)
            elif child.tag == "path":
                stroke = child.get(A + "strokeColor") is not None
                out.append(dict(
                    d=plain_path(child.get(A + "pathData"), turn), fill=child.get(A + "fillColor") is not None,
                    even=child.get(A + "fillType") == "evenOdd", stroke=stroke, width=float(child.get(A + "strokeWidth", 0)),
                    cap=child.get(A + "strokeLineCap") == "round", join=child.get(A + "strokeLineJoin") == "round",
                    alpha=float(child.get(A + "fillAlpha", 1)),
                ))

    walk(ET.parse(path).getroot(), 0.0)
    return out


def swift_part(p):
    args = [f'"{p["d"]}"']
    if p["fill"]:
        args.append("fill: true")
    if p["even"]:
        args.append("evenOdd: true")
    if not p["stroke"]:
        args.append("stroke: false")
    elif p["width"] != 1.5:
        args.append(f'width: {p["width"]:g}')
    if p["stroke"] and not (p["cap"] and p["join"]):
        args.append("round: false")
    if p.get("alpha", 1) != 1:
        args.append(f'alpha: {p["alpha"]:g}')
    return f'GlyphPart({", ".join(args)})'


def write_swift(shapes):
    """iphone/Shared/Iconoir.swift: every glyph as plain path data for iOS and macOS widgets, with
    the seal and the seasons' kanji carried from Android's drawables and Kanji.kt."""
    entries = []
    for name, (icon, style, _) in GLYPHS.items():
        parts = [dict(p, d=plain_path(p["d"])) for p in shapes[name]]
        entries.append((f'{icon}{" (solid)" if style == "solid" else ""}', name[0].lower() + name[1:], parts))
    for name, path in SEALS.items():
        entries.append((f"{path.stem}.xml", name, drawn_parts(path)))
    kanji = dict(re.findall(r'private const val (SPRING|SUMMER|AUTUMN|WINTER) = "([^"]+)"', KANJI.read_text()))
    for season in ("SPRING", "SUMMER", "AUTUMN", "WINTER"):
        entries.append((f"Kanji.kt {season}", season.lower(), [dict(d=plain_path(kanji[season]), fill=True, even=False, stroke=False, width=0, cap=False, join=False)]))
    lines = []
    for doc, name, parts in entries:
        body = ",\n        ".join(swift_part(p) for p in parts)
        name = f"`{name}`" if name in SWIFT_KEYWORDS else name
        lines.append(f"    /// {doc}\n    static let {name} = [\n        {body},\n    ]")
    SWIFT.write_text(SWIFT_HEAD + "\n\n".join(lines) + "\n}\n")


SWIFT_KEYWORDS = {"repeat", "import", "default", "case", "switch", "in", "is", "as", "for", "while", "return"}

SWIFT_HEAD = '''import CoreGraphics

// Generated by tools/glyphs.py from Iconoir (MIT, https://iconoir.com) and Android's seal and kanji; do not
// edit by hand.

/// One path of a glyph on a 24 x 24 grid, as absolute M, L, C and Z: a line 1.5 wide with round caps and
/// joins unless it says otherwise.
struct GlyphPart {
    let d: String
    var fill = false
    var evenOdd = false
    var stroke = true
    var width: CGFloat = 1.5
    var round = true
    var alpha: CGFloat = 1

    init(_ d: String, fill: Bool = false, evenOdd: Bool = false, stroke: Bool = true, width: CGFloat = 1.5, round: Bool = true, alpha: CGFloat = 1) {
        self.d = d
        self.fill = fill
        self.evenOdd = evenOdd
        self.stroke = stroke
        self.width = width
        self.round = round
        self.alpha = alpha
    }
}

/// nori's icons: Iconoir's line glyphs, its solid ones for the transport, the seal and the seasons.
enum Iconoir {
'''


def main(icons: Path):
    # Provider glyphs live in tools/glyphs. NOTICE credits third-party designs.
    shapes = {name: parts((ROOT / "tools/glyphs" if style == "brand" else icons / style) / f"{icon}.svg")
              for name, (icon, style, _) in GLYPHS.items()}
    heights = {name: FRAME[3] - FRAME[1] for name in FITTED} | SHRUNK
    for name, height in heights.items():
        for p, d in zip(shapes[name], fitted([p["d"] for p in shapes[name]], height)):
            p["d"] = d
    lines = []
    for name, (icon, style, flip) in GLYPHS.items():
        ps = [kotlin_part(p) for p in shapes[name]]
        make = "glyph" if all(q.startswith('"') for q in ps) else "parts"
        if make == "parts":
            ps = [f"Part({q})" if q.startswith('"') else q for q in ps]
        body = ",\n        ".join(ps)
        lines.append(f'    /** {icon}{" (solid)" if style == "solid" else ""} */\n    val {name} by {make}({"true" if flip else "false"},\n        {body},\n    )')
    KOTLIN.write_text(KOTLIN_HEAD + "\n\n".join(lines) + "\n}\n")

    for file, (folder, glyph, shortcut) in DRAWABLES.items():
        path = (CORE if folder == "core" else APP) / f"{file}.xml"
        old = path.read_text()
        comment = re.search(r"<!--(.*?)-->", old, re.S).group(1).strip()
        role = re.sub(r"^Icons\.[\w.]+\s*[:,]?\s*|^Iconoir [\w-]+:\s*", "", comment)
        icon = GLYPHS[glyph][0]
        if shortcut:
            head = f"<!-- {comment} -->"
            ps = "\n        ".join(xml_part(p, "#FF1A1A1A") for p in shapes[glyph])
            body = (f'    android:width="108dp" android:height="108dp"\n    android:viewportWidth="108" android:viewportHeight="108">\n'
                    f'    <group android:scaleX="1.5" android:scaleY="1.5" android:translateX="36" android:translateY="36">\n        {ps}\n    </group>')
        else:
            head = f"<!-- Iconoir {icon}: {role} -->" if not role.startswith("The widgets' glyphs") else f"<!-- {role.replace('Icons.Filled.PlayArrow', 'Iconoir play')} -->"
            mirror = ' android:autoMirrored="true"' if GLYPHS[glyph][2] else ""
            ps = "\n    ".join(xml_part(p, "#FFFFFFFF") for p in shapes[glyph])
            body = f'    android:width="24dp" android:height="24dp" android:viewportWidth="24" android:viewportHeight="24"{mirror}>\n    {ps}'
        path.write_text(f'<?xml version="1.0" encoding="utf-8"?>\n{head}\n<vector xmlns:android="http://schemas.android.com/apk/res/android"\n{body}\n</vector>\n')
    write_web(shapes)
    write_slint(shapes)
    write_swift(shapes)


def web_part(p):
    """A path of the sprite: a line 1.5 wide with round ends unless it says otherwise (its symbol's defaults)."""
    a = [f'd="{p["d"]}"']
    if p["fill"]:
        a.append('fill="currentColor"')
    if p["even"]:
        a.append('fill-rule="evenodd"')
    if not p["stroke"]:
        a.append('stroke="none"')
    if p["width"] != 1.5:
        a.append(f'stroke-width="{p["width"]:g}"')
    if p["stroke"] and not p["cap"]:
        a.append('stroke-linecap="butt"')
    if p["stroke"] and not p["join"]:
        a.append('stroke-linejoin="miter"')
    return "<path " + " ".join(a) + "/>"


def seal_parts(drawable: Path):
    """One of core's seal drawables (which the notification and the car show too) as sprite paths."""
    xml = drawable.read_text()
    out = []
    for path in re.findall(r"<path ([^>]*)/>", xml):
        attr = dict(re.findall(r'android:(\w+)="([^"]*)"', path))
        a = [f'd="{attr["pathData"]}"', 'fill="currentColor"' if "fillColor" in attr else 'fill="none"']
        if "fillAlpha" in attr:
            a.append(f'fill-opacity="{attr["fillAlpha"]}"')
        if attr.get("fillType") == "evenOdd":
            a.append('fill-rule="evenodd"')
        a.append(f'stroke="currentColor" stroke-width="{attr["strokeWidth"]}"' if "strokeColor" in attr else 'stroke="none"')
        out.append("<path " + " ".join(a) + "/>")
    turn = re.search(r'android:rotation="([-\d.]+)" android:pivotX="([\d.]+)" android:pivotY="([\d.]+)"', xml)
    body = "".join(out)
    return f'<g transform="rotate({turn[1]} {turn[2]} {turn[3]})">{body}</g>' if turn else body


def write_web(shapes):
    """web/index.html's sprite, between its glyph markers: each glyph a <symbol> named in kebab case
    ("PlaySolid" is #i-play-solid), the seal and its outline (#i-sealed, #i-seal) and the seasons' kanji
    (#i-kanji-spring ...), as Android draws them. Only those web/src names in quotes ("play-solid"), so
    the first paint carries no glyph the page never shows: run this again after naming a new one there."""
    page = ROOT / "web/index.html"
    named = set()
    for f in (ROOT / "web/src").rglob("*"):
        if f.suffix in (".svelte", ".ts") and "pkg" not in f.parts:
            named.update(re.findall(r'"([a-z][a-z0-9-]*)"', f.read_text()))
    kebab = lambda name: re.sub(r"(?<!^)(?=[A-Z])", "-", name).lower()
    line = ' fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"'
    symbols = {kebab(name): f'viewBox="0 0 24 24"{line}>{"".join(web_part(p) for p in ps)}' for name, ps in shapes.items()}
    for name, file in (("sealed", "seal.xml"), ("seal", "seal_outline.xml")):
        symbols[name] = f'viewBox="0 0 24 24">{seal_parts(CORE / file)}'
    kanji = dict(re.findall(r'private const val (SPRING|SUMMER|AUTUMN|WINTER) = "([^"]+)"', (KOTLIN.parent / "Kanji.kt").read_text()))
    for season in ("SPRING", "SUMMER", "AUTUMN", "WINTER"):
        symbols[f"kanji-{season.lower()}"] = f'viewBox="0 0 24 24"><path fill="currentColor" d="{kanji[season]}"/>'
    symbols = [f'<symbol id="i-{id}" {body}</symbol>' for id, body in symbols.items() if id in named]
    start, end = "<!-- glyphs -->", "<!-- /glyphs -->"
    head, rest = page.read_text().split(start)
    tail = rest.split(end)[1]
    sprite = "\n    ".join(symbols)
    page.write_text(
        f"{head}{start}\n  <!-- Generated by tools/glyphs.py from Iconoir (MIT, https://iconoir.com), and nori's seal and kanji "
        f"drawn from Shippori Mincho (OFL-1.1); do not edit by hand. -->\n"
        f'  <svg xmlns="http://www.w3.org/2000/svg" style="display:none">\n    {sprite}\n  </svg>\n  {end}{tail}'
    )


SLINT = ROOT / "crates/desktop-ui/ui/icons.slint"

# The desktop's glyph fields: a stroke group per kind of ends and corners (one Slint Path draws one kind).
SLINT_LINES = {(True, True): "lines", (False, False): "plain", (True, False): "round-ends", (False, True): "round-corners"}


def subpaths(d):
    """[d] in absolute segments, one entry per subpath: [start, [(kind, controls, end)], closed], kinds L, C, Q, A."""
    out, x, y, sx, sy, cur, last_c, last_q = [], 0.0, 0.0, 0.0, 0.0, None, None, None
    for c, a in commands(d):
        rel, C = c.islower(), c.upper()
        at = lambda px, py: (x + px, y + py) if rel else (px, py)
        if C == "M":
            x, y = at(*a)
            sx, sy = x, y
            cur = [(x, y), [], False]
            out.append(cur)
            last_c = last_q = None
            continue
        if C == "Z":
            cur[2] = True
            x, y = sx, sy
            last_c = last_q = None
            continue
        if cur[2]:
            cur = [(x, y), [], False]
            out.append(cur)
        if C == "H":
            seg = ("L", [], (x + a[0] if rel else a[0], y))
        elif C == "V":
            seg = ("L", [], (x, y + a[0] if rel else a[0]))
        elif C == "L":
            seg = ("L", [], at(*a))
        elif C == "C":
            seg = ("C", [at(a[0], a[1]), at(a[2], a[3])], at(a[4], a[5]))
        elif C == "S":
            seg = ("C", [(2 * x - last_c[0], 2 * y - last_c[1]) if last_c else (x, y), at(a[0], a[1])], at(a[2], a[3]))
        elif C == "Q":
            seg = ("Q", [at(a[0], a[1])], at(a[2], a[3]))
        elif C == "T":
            seg = ("Q", [(2 * x - last_q[0], 2 * y - last_q[1]) if last_q else (x, y)], at(*a))
        else:
            seg = ("A", a[:5], at(a[5], a[6]))
        cur[1].append(seg)
        last_c = seg[1][1] if seg[0] == "C" else None
        last_q = seg[1][0] if seg[0] == "Q" else None
        x, y = seg[2]
    return out


def outline(sub):
    """A subpath as a polygon, its curves sampled."""
    (x, y), segs, _ = sub
    pts = [(x, y)]
    for kind, ctl, end in segs:
        if kind in "CQ":
            for i in range(1, 9):
                t, qs = i / 8, [(x, y), *ctl, end]
                while len(qs) > 1:
                    qs = [(a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t) for a, b in zip(qs, qs[1:])]
                pts.append(qs[0])
        else:
            pts.append(end)
        x, y = end
    return pts


def inside(p, poly):
    hit = False
    for (x0, y0), (x1, y1) in zip(poly, poly[1:] + poly[:1]):
        if (y0 > p[1]) != (y1 > p[1]) and p[0] < x0 + (p[1] - y0) * (x1 - x0) / (y1 - y0):
            hit = not hit
    return hit


def nonzero(d):
    """[d], drawn even-odd, rewound to draw the same with the nonzero rule (the desktop's renderer ignores even-odd):
    a subpath inside an odd number of others runs against those inside an even number."""
    subs = subpaths(d)
    polys = [outline(s) for s in subs]
    n = lambda v: f"{v:.5g}"
    out = []
    for i, ((sx, sy), segs, closed) in enumerate(subs):
        poly = polys[i]
        area = sum(x0 * y1 - x1 * y0 for (x0, y0), (x1, y1) in zip(poly, poly[1:] + poly[:1]))
        depth = sum(inside((sx, sy), q) for j, q in enumerate(polys) if j != i)
        drawn = [f"M{n(sx)} {n(sy)}"]
        if (area > 0) == (depth % 2 == 0):
            for kind, ctl, end in segs:
                vs = [*ctl] if kind == "A" else [v for pt in ctl for v in pt]
                drawn.append(kind + " ".join(n(v) for v in [*vs, *end]))
        else:
            # Backwards: from the start along the closing line to the last point, then each segment back to its start.
            starts = [(sx, sy)] + [s[2] for s in segs[:-1]]
            last = segs[-1][2] if segs else (sx, sy)
            if closed and last != (sx, sy):
                drawn.append(f"L{n(last[0])} {n(last[1])}")
            for (kind, ctl, _), begin in zip(reversed(segs), reversed(starts)):
                vs = [*ctl[1], *ctl[0]] if kind == "C" else [*ctl[0]] if kind == "Q" else [*ctl[:4], 1 - ctl[4]] if kind == "A" else []
                drawn.append(kind + " ".join(n(v) for v in [*vs, *begin]))
        if closed:
            drawn.append("Z")
        out.append("".join(drawn))
    return "".join(out)


def drawable_parts(xml: Path):
    """A hand-drawn vector drawable's paths (the seal) as [parts] reads a glyph's, with any group rotation baked in."""
    A = "{http://schemas.android.com/apk/res/android}"
    out = []

    def walk(el, turn):
        for child in el:
            if child.tag == "group":
                walk(child, float(child.get(A + "rotation", 0)) + turn)
            elif child.tag == "path":
                d = child.get(A + "pathData")
                out.append(dict(
                    d=plain_path(d, turn) if turn else d,
                    fill=child.get(A + "fillColor") is not None,
                    stroke=child.get(A + "strokeColor") is not None,
                    width=float(child.get(A + "strokeWidth", 0)),
                    cap=child.get(A + "strokeLineCap") == "round",
                    join=child.get(A + "strokeLineJoin") == "round",
                    even=child.get(A + "fillType") == "evenOdd",
                    alpha=float(child.get(A + "fillAlpha", 1)),
                ))

    walk(ET.parse(xml).getroot(), 0.0)
    return out


def slint_glyph(ps):
    """A glyph as a Slint `Glyph` literal: its lines grouped by their ends and corners, its fill drawn nonzero."""
    fields, fill, alpha = {}, [], 1.0
    for p in ps:
        if p["stroke"]:
            if p["width"] != 1.5:
                raise SystemExit(f"a line {p['width']} wide is not handled on the desktop")
            fields.setdefault(SLINT_LINES[(p["cap"], p["join"])], []).append(p["d"])
        if p["fill"]:
            fill.append(nonzero(p["d"]) if p["even"] else p["d"])
            alpha = min(alpha, p.get("alpha", 1.0))
    if fill:
        fields["fill"] = fill
    body = [f'{k}: "{"".join(v)}"' for k, v in fields.items()]
    if alpha < 1:
        body.append(f"fade: {1 - alpha:g}")
    return "{ " + ", ".join(body) + " }"


def write_slint(shapes):
    kebab = lambda name: re.sub(r"(?<!^)(?=[A-Z])", "-", name).lower()
    lines = [f'    // {icon}{" (solid)" if style == "solid" else ""}\n    out property <Glyph> {kebab(name)}: {slint_glyph(shapes[name])};'
             for name, (icon, style, _) in GLYPHS.items()]
    lines.extend(noise_glyphs())
    for name, file, what in (("seal", "seal", "a favorite"), ("seal-outline", "seal_outline", "not a favorite")):
        lines.append(f"    // nori's seal, {what} (android/core/src/main/res/drawable/{file}.xml)\n"
                     f"    out property <Glyph> {name}: {slint_glyph(drawable_parts(CORE / f'{file}.xml'))};")
    lines.append(slint_seasons())
    SLINT.write_text(SLINT_HEAD + "\n".join(lines) + "\n}\n")


def noise_glyphs():
    """The headphones' noise control (android's DeviceControls.kt): a ring, dashed or with a disc or ring inside."""
    n = lambda x: f"{x:.3f}".rstrip("0").rstrip(".")
    at = lambda d: (n(12 + 9 * math.cos(math.radians(d))), n(12 + 9 * math.sin(math.radians(d))))
    ring = "M3 12A9 9 0 1 1 21 12A9 9 0 1 1 3 12Z"
    dashes = "".join("M{} {}A9 9 0 0 1 {} {}".format(*at(i * 45), *at((i + 0.5) * 45)) for i in range(8))
    inside = "M7.4 12A4.6 4.6 0 1 1 16.6 12A4.6 4.6 0 1 1 7.4 12Z"
    bodies = (("noise-off", f'lines: "{ring}"'), ("noise-canceling", f'lines: "{ring}", fill: "{inside}"'),
              ("noise-transparency", f'lines: "{dashes}"'), ("noise-adaptive", f'lines: "{ring}{inside}"'))
    return [f"    // headphones' noise control (android's DeviceControls.kt)\n    out property <Glyph> {k}: {{ {v} }};" for k, v in bodies]


def slint_seasons():
    """The seasons' kanji as Kanji.kt draws them: no desktop font is needed for them."""
    kanji = dict(re.findall(r'private const val (SPRING|SUMMER|AUTUMN|WINTER) = "([^"]+)"', KANJI.read_text()))
    glyphs = ", ".join(f'{{ fill: "{kanji[season]}" }}' for season in ("SPRING", "SUMMER", "AUTUMN", "WINTER"))
    return f"    // the seasons' kanji, 春 夏 秋 冬, spring first (Kanji.kt)\n    out property <[Glyph]> seasons: [{glyphs}];"


SLINT_HEAD = """// Generated by tools/glyphs.py from Iconoir (MIT, https://iconoir.com), nori's seal and its kanji drawn from Shippori
// Mincho (OFL-1.1); do not edit by hand.

// A glyph on a 24 unit square. Its lines are 1.5 wide: `lines` with round ends and corners, `plain` with plain
// ends and sharp corners, `round-ends` with round ends and sharp corners, `round-corners` with plain ends and
// round corners. `fill` is filled with the nonzero rule, lighter by `fade`.
export struct Glyph {
    lines: string,
    plain: string,
    round-ends: string,
    round-corners: string,
    fill: string,
    fade: float,
}

// nori's icons: Iconoir's line glyphs, its solid ones for the transport, the seal and the seasons.
export global Icons {
"""


KOTLIN_HEAD = '''package dev.nori.music.app.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathFillType
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.ui.unit.dp

// Generated by tools/glyphs.py from Iconoir (MIT, https://iconoir.com); do not edit by hand.

/** One path of a glyph: a line 1.5 wide with round caps and joins unless it says otherwise. */
private class Part(
    val d: String, val fill: Boolean = false, val evenOdd: Boolean = false,
    val stroke: Boolean = true, val width: Float = 1.5f, val cap: Boolean = true, val join: Boolean = true,
)

private fun glyph(flips: Boolean, vararg d: String) = parts(flips, *d.map { Part(it) }.toTypedArray())

private fun parts(flips: Boolean, vararg parts: Part) = lazy {
    ImageVector.Builder("glyph", 24.dp, 24.dp, 24f, 24f, autoMirror = flips).apply {
        for (part in parts) {
            addPath(
                PathParser().parsePathString(part.d).toNodes(),
                pathFillType = if (part.evenOdd) PathFillType.EvenOdd else PathFillType.NonZero,
                fill = if (part.fill) SolidColor(Color.Black) else null,
                stroke = if (part.stroke) SolidColor(Color.Black) else null,
                strokeLineWidth = part.width,
                strokeLineCap = if (part.cap) StrokeCap.Round else StrokeCap.Butt,
                strokeLineJoin = if (part.join) StrokeJoin.Round else StrokeJoin.Miter,
            )
        }
    }.build()
}

/** nori's icons: Iconoir's line glyphs, and its solid ones for the transport. */
object Iconoir {
'''

if __name__ == "__main__":
    main(Path(sys.argv[1]))
