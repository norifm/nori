#!/usr/bin/env python3
"""Canonical translation catalog validator and generator for all nori clients.

Reads i18n/<lang>.json and generates:
  - Android XML resources (values-<lang>/strings*.xml)
  - Desktop & Terminal static Rust lookup tables (i18n_gen.rs)
  - Web lazy locale JSON bundles (web/src/i18n/<lang>.json)
  - iPod .lproj Localizable.strings & Localizable.stringsdict
  - iPhone .lproj: the same, with InfoPlist.strings and AppShortcuts.strings

Usage:
  python3 tools/i18n.py extract    # refresh i18n/en.json from Android XML + tr()/t() calls
  python3 tools/i18n.py generate   # generate all client artifacts from i18n/*.json
  python3 tools/i18n.py check      # validate placeholders, plurals, every client word translated, generated files
"""

from __future__ import annotations

import argparse
import json
import os
import plistlib
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
I18N_DIR = ROOT / "i18n"

ANDROID_XMLS = [
    (
        ROOT / "android/app/src/main/res/values/strings.xml",
        lambda lang: ROOT / f"android/app/src/main/res/{android_dir(lang)}/strings.xml",
    ),
    (
        ROOT / "android/app/src/main/res/values/strings_ui.xml",
        lambda lang: ROOT / f"android/app/src/main/res/{android_dir(lang)}/strings_ui.xml",
    ),
    (
        ROOT / "android/core/src/main/res/values/strings.xml",
        lambda lang: ROOT / f"android/core/src/main/res/{android_dir(lang)}/strings.xml",
    ),
]

RUST_TR_RE = re.compile(r'\btr\(\s*"((?:[^"\\]|\\.)*)"\s*\)')
# The terminal's key help: `b!(Scope, "label", action, "help", [...])` in keys.rs, shown through `tr(b.help)`.
CLI_KEY_HELP_RE = re.compile(r'\bb!\(\s*\w+\s*,\s*"(?:[^"\\]|\\.)*"\s*,[^"]*?,\s*"((?:[^"\\]|\\.)+)"')
# `L10n.t("…")`, and `L10n.f("…", value)` for a sentence around one value.
SLINT_TR_RE = re.compile(r'\bL10n\.[tf]\(\s*"((?:[^"\\]|\\.)*)"\s*[,)]')
WEB_T_RE = re.compile(r'\btf?\(\s*"((?:[^"\\]|\\.)*)"\s*(?:,|\))')
SWIFT_L_RE = re.compile(r'\bLF?\(\s*"((?:[^"\\]|\\.)*)"\s*(?:,|\))')
# The iPhone's words the system shows itself, looked up by their English text: widgets, shortcuts and
# what VoiceOver reads in a widget.
SWIFT_SYSTEM_RE = re.compile(
    r'(?:LocalizedStringResource = |TypeDisplayRepresentation = |\b(?:IntentDescription|configurationDisplayName|accessibilityLabel)\('
    r'|\.description\(|\b(?:shortTitle|dialog): |@Parameter\(title: )"((?:[^"\\]|\\.)+)"'
)
SWIFT_PHRASES_RE = re.compile(r"phrases: \[([^\]]+)\]")
PLURAL_CALL_RE = re.compile(
    r'\b(?:tp|LP|tr_plural)\(\s*"((?:[^"\\]|\\.)*)"\s*,[^,]+,\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*\)'
)

# Match printf-style (%s, %d, %@, %1$s, %2$d, %.1f) and brace placeholders ({name}, {0})
PLACEHOLDER_RE = re.compile(r"%(?:\d+\$)?[+\-#0 ]*\d*(?:\.\d+)?[sdfxX@]|\{[A-Za-z0-9_]+\}")

REQUIRED_PLURALS = {
    "en": ("one", "other"),
    "es": ("one", "other"),
    "pl": ("one", "few", "many"),
    "zh-Hans": ("other",),
    "zh-Hant": ("other",),
}


def android_dir(lang: str) -> str:
    """The resource qualifier: `values-pl`, or BCP 47 `values-b+zh+Hans` for a tag with a script."""
    return f"values-{lang}" if "-" not in lang else "values-b+" + lang.replace("-", "+")


def rust_ident(lang: str) -> str:
    """The generated table's name for a tag: `PL`, `ZH_HANS`."""
    return lang.upper().replace("-", "_")


def unescape_android(text: str) -> str:
    """Convert Android strings.xml text into plain UTF-8 string."""
    s = text.strip()
    if len(s) >= 2 and s[0] == '"' and s[-1] == '"':
        s = s[1:-1]
    s = re.sub(r"\\u([0-9a-fA-F]{4})", lambda m: chr(int(m.group(1), 16)), s)
    s = s.replace("\\'", "'").replace('\\"', '"').replace("\\n", "\n").replace("\\t", "\t")
    return s


def escape_android(text: str) -> str:
    """Escape a plain UTF-8 string for Android strings.xml."""
    s = (
        text.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace("\\", "\\\\")
        .replace("\n", "\\n")
        .replace("\t", "\\t")
        .replace("'", "\\'")
        .replace('"', '\\"')
    )
    if s.startswith("?") or s.startswith("@"):
        s = "\\" + s
    return s


def unescape_code_literal(lit: str) -> str:
    """Decode a double-quoted Rust/TS/Swift string literal body."""
    return (
        lit.replace('\\"', '"')
        .replace("\\n", "\n")
        .replace("\\t", "\t")
        .replace("\\\\", "\\")
    )


def rust_literal(s: str) -> str:
    """Format a Python string as a Rust string literal."""
    return json.dumps(s, ensure_ascii=False)


def strings_escape(s: str) -> str:
    """Escape a string for Apple Localizable.strings."""
    return (
        s.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\n", "\\n")
        .replace("\t", "\\t")
    )


def plist_escape(s: str) -> str:
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def scan_code_keys(paths: list[Path], pattern: re.Pattern[str]) -> set[str]:
    found: set[str] = set()
    for p in paths:
        if not p.exists():
            continue
        text = p.read_text(encoding="utf-8")
        for m in pattern.finditer(text):
            found.add(unescape_code_literal(m.group(1)))
    return found


def parse_android_sources():
    strings: dict[str, str] = {}
    plurals: dict[str, dict[str, str]] = {}
    arrays: dict[str, list[str]] = {}
    per_file: list[tuple[Path, list[dict]]] = []

    for src, _ in ANDROID_XMLS:
        tree = ET.parse(src)
        entries: list[dict] = []
        for el in tree.getroot():
            if el.attrib.get("translatable") == "false":
                continue
            name = el.attrib.get("name", "")
            if el.tag == "string":
                raw = "".join(el.itertext())
                val = unescape_android(raw)
                if val:
                    strings[val] = val
                    entries.append({"tag": "string", "name": name, "en": val})
            elif el.tag == "plurals":
                items = {
                    c.attrib["quantity"]: unescape_android("".join(c.itertext()))
                    for c in el
                    if c.tag == "item"
                }
                if items:
                    plurals[name] = items
                    entries.append({"tag": "plurals", "name": name, "items": items})
            elif el.tag == "string-array":
                items = [unescape_android("".join(c.itertext())) for c in el if c.tag == "item"]
                if items:
                    arrays[name] = items
                    entries.append({"tag": "string-array", "name": name, "items": items})
        per_file.append((src, entries))
    return strings, plurals, arrays, per_file


def desktop_sources() -> list[Path]:
    return sorted((ROOT / "crates/desktop/src").glob("*.rs"))


def cli_sources() -> list[Path]:
    return sorted((ROOT / "crates/cli/src").glob("*.rs"))


def cli_words() -> set[str]:
    """The terminal's words: `tr("…")` calls, plus the tables it passes to `tr` by name."""
    words = scan_code_keys(cli_sources(), RUST_TR_RE) | scan_code_keys(cli_sources(), CLI_KEY_HELP_RE)
    # Footer hints: `const NAME: Hints = &[("key", "word"), ...];`, the word shown through `tr`.
    text = (ROOT / "crates/cli/src/text.rs").read_text(encoding="utf-8")
    for table in re.finditer(r":\s*Hints\s*=\s*&\[(.*?)\];", text, re.S):
        for m in re.finditer(r'\(\s*"(?:[^"\\]|\\.)*"\s*,\s*"((?:[^"\\]|\\.)+)"\s*\)', table.group(1)):
            words.add(unescape_code_literal(m.group(1)))
    # The key help's section names: `Scope::Global => "Everywhere"`.
    keys = (ROOT / "crates/cli/src/keys.rs").read_text(encoding="utf-8")
    for m in re.finditer(r'\bScope::\w+\s*=>\s*"((?:[^"\\]|\\.)+)"', keys):
        words.add(unescape_code_literal(m.group(1)))
    return words


def web_sources() -> list[Path]:
    return [ROOT / "web/src/words.ts"] + sorted((ROOT / "web/src").rglob("*.svelte"))


# Shared Swift sources owned by iphone/ that the iPod app still compiles in PR 1.
IPHONE_SHARED = ["App/Core/Say.swift", "App/Core/Model.swift"]


def ios_sources() -> list[Path]:
    return sorted((ROOT / "ios/Sources").glob("*.swift")) + [ROOT / "iphone" / name for name in IPHONE_SHARED]


# The files whose words the system looks up.
IPHONE_SYSTEM = ["Shared/Intents.swift", "Widgets/Widgets.swift", "App/Core/Glance.swift"]
# The shared words say "iPod", in each language's own forms; longer forms first.
IPHONE_FOR_IPOD = {
    "pl": [("iPodzie", "iPhonie"), ("iPodem", "iPhone’em"), ("iPodowi", "iPhone’owi"), ("iPoda", "iPhone’a"), ("iPod", "iPhone")],
}


def on_iphone(lang: str, text: str) -> str:
    for ipod, iphone in IPHONE_FOR_IPOD.get(lang, [("iPod", "iPhone")]):
        text = text.replace(ipod, iphone)
    return text


def iphone_own_sources() -> list[Path]:
    return sorted(p for d in ("App", "Shared", "Widgets") for p in (ROOT / "iphone" / d).rglob("*.swift"))


def iphone_sources() -> list[Path]:
    return iphone_own_sources()


def iphone_phrases() -> set[str]:
    """What is said to Siri, with the app's name as AppShortcuts.strings writes it."""
    found = set()
    for name in IPHONE_SYSTEM:
        for m in SWIFT_PHRASES_RE.finditer((ROOT / "iphone" / name).read_text(encoding="utf-8")):
            found |= {p.replace("\\(.applicationName)", "${applicationName}") for p in re.findall(r'"([^"]+)"', m.group(1))}
    return found


def iphone_usage() -> dict[str, str]:
    """Why the app asks for what the system asks about, by its Info.plist key."""
    info = plistlib.loads((ROOT / "iphone/App/Info.plist").read_bytes())
    return {k: v for k, v in info.items() if k.endswith("UsageDescription")}


def iphone_words() -> set[str]:
    words = scan_code_keys(iphone_sources(), SWIFT_L_RE)
    words |= scan_code_keys([ROOT / "iphone" / name for name in IPHONE_SYSTEM], SWIFT_SYSTEM_RE)
    return {w for w in words if "\\(" not in w and any(c.isalpha() for c in w)}


def load_catalog(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def save_json(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")


def web_word_literals() -> set[str]:
    """Extract all static string leaves and t()/tf() strings from web/src/words.ts."""
    path = ROOT / "web/src/words.ts"
    if not path.exists():
        return set()
    text = path.read_text(encoding="utf-8")
    found = scan_code_keys([path], WEB_T_RE)
    # Match object property string values (`key: "Value"`), skipping non-translatable technical keys.
    skip = {
        "nori", "OpenSubsonic", "ListenBrainz", "Libre.fm", "Last.fm", "AutoEQ", "Automix",
        "MP3", "Opus", "DJ", "English", "Español", "Polski", "简体中文", "繁體中文", "EUR", "USD", "GBP", "PLN",
        "CHF", "CZK", "SEK", "NOK", "DKK", "CAD", "AUD", "JPY", "https://…/jam#…",
        "user/repo or https://…/index.json",
    }
    in_w = text.find("export const W = localized({")
    body = text[in_w:] if in_w >= 0 else text
    # The proxy also translates arrays of labels, e.g. settings page titles and EQ filters.
    literal = r'"((?:[^"\\]|\\.)*)"'
    values = re.findall(r':\s*' + literal + r'\s*[,}]', body)
    for array in re.finditer(r':\s*\[(?:\s*' + literal + r'\s*,?)+\]', body):
        values.extend(re.findall(literal, array.group()))
    for value in values:
        s = unescape_code_literal(value)
        if s and s not in skip and any(c.isalpha() for c in s) and not s.startswith("#") and not s.startswith("/"):
            # Skip icon names or internal identifiers (no spaces and all lowercase-hyphenated)
            if " " not in s and "-" in s and s == s.lower():
                continue
            found.add(s)
    return found


def desktop_slint_sources() -> list[Path]:
    return [ROOT / "crates/desktop-ui/ui/app.slint"]


def scan_plural_calls(paths: list[Path]) -> dict[str, dict[str, str]]:
    found: dict[str, dict[str, str]] = {}
    for p in paths:
        if not p.exists():
            continue
        text = p.read_text(encoding="utf-8")
        for m in PLURAL_CALL_RE.finditer(text):
            key = unescape_code_literal(m.group(1))
            one = unescape_code_literal(m.group(2))
            other = unescape_code_literal(m.group(3))
            found.setdefault(key, {"one": one, "other": other})
    return found


def cmd_extract() -> int:
    strings, plurals, arrays, _ = parse_android_sources()
    for s in scan_code_keys(desktop_sources(), RUST_TR_RE):
        strings.setdefault(s, s)
    for s in scan_code_keys(desktop_slint_sources(), SLINT_TR_RE):
        strings.setdefault(s, s)
    for s in cli_words():
        strings.setdefault(s, s)
    for s in web_word_literals():
        strings.setdefault(s, s)
    for s in scan_code_keys(ios_sources(), SWIFT_L_RE):
        strings.setdefault(s, s)
    for s in iphone_words() | iphone_phrases() | set(iphone_usage().values()):
        strings.setdefault(s, s)
    for k, forms in scan_plural_calls(desktop_sources() + cli_sources() + web_sources() + ios_sources() + iphone_own_sources()).items():
        plurals.setdefault(k, forms)

    # Drop empty or pure-punctuation/format-only keys that carry no translatable words.
    strings = {k: v for k, v in strings.items() if k and any(c.isalpha() for c in k)}

    en_path = I18N_DIR / "en.json"
    catalog = {
        "strings": dict(sorted(strings.items())),
        "plurals": dict(sorted(plurals.items())),
        "arrays": dict(sorted(arrays.items())),
    }
    save_json(en_path, catalog)
    print(f"i18n/en.json: {len(catalog['strings'])} strings, {len(catalog['plurals'])} plurals, {len(catalog['arrays'])} arrays")
    return 0


def placeholders(text: str) -> list[str]:
    return sorted(PLACEHOLDER_RE.findall(text))


def validate_locale(lang: str, en: dict, loc: dict) -> list[str]:
    errors: list[str] = []
    en_strings = en.get("strings", {})
    loc_strings = loc.get("strings", {})
    for key, val in loc_strings.items():
        if not isinstance(val, str):
            errors.append(f"{lang}: string {key!r} is not a string")
            continue
        if placeholders(key) != placeholders(val):
            errors.append(f"{lang}: placeholder mismatch in {key!r}: expected {placeholders(key)}, got {placeholders(val)}")
        if key not in en_strings:
            # Allow extra client-specific strings if they are non-empty, just check placeholders above.
            pass

    req_forms = REQUIRED_PLURALS.get(lang, ("one", "other"))
    en_plurals = en.get("plurals", {})
    loc_plurals = loc.get("plurals", {})
    for name, forms in loc_plurals.items():
        if not isinstance(forms, dict):
            errors.append(f"{lang}: plural {name!r} must be an object")
            continue
        for req in req_forms:
            if req not in forms:
                errors.append(f"{lang}: plural {name!r} missing required quantity {req!r}")
        ref = en_plurals.get(name, {})
        ref_other = ref.get("other") or next(iter(ref.values()), "") if ref else None
        for qty, val in forms.items():
            if ref:
                expected_src = ref.get(qty, ref_other)
                ref_ph = placeholders(expected_src)
                if placeholders(val) != ref_ph:
                    errors.append(f"{lang}: plural {name!r}[{qty}] placeholder mismatch: expected {ref_ph}, got {placeholders(val)}")

    en_arrays = en.get("arrays", {})
    loc_arrays = loc.get("arrays", {})
    for name, items in loc_arrays.items():
        if name in en_arrays and len(items) != len(en_arrays[name]):
            errors.append(f"{lang}: array {name!r} length mismatch: expected {len(en_arrays[name])}, got {len(items)}")
    return errors


def render_android_xml(entries: list[dict], loc: dict) -> str:
    loc_strings = loc.get("strings", {})
    loc_overrides = loc.get("android_overrides", {})
    loc_plurals = loc.get("plurals", {})
    loc_arrays = loc.get("arrays", {})

    lines = [
        '<?xml version="1.0" encoding="utf-8"?>',
        "<!-- Generated by tools/i18n.py from i18n/*.json; edit the JSON catalog instead. -->",
        "<resources>",
    ]
    emitted = 0
    for e in entries:
        tag = e["tag"]
        name = e["name"]
        if tag == "string":
            translated = loc_overrides.get(name) or loc_strings.get(e["en"])
            if translated:
                lines.append(f'    <string name="{name}">{escape_android(translated)}</string>')
                emitted += 1
        elif tag == "plurals":
            forms = loc_plurals.get(name)
            if forms:
                lines.append(f'    <plurals name="{name}">')
                for qty in ("one", "few", "many", "other"):
                    if qty in forms:
                        lines.append(f'        <item quantity="{qty}">{escape_android(forms[qty])}</item>')
                lines.append("    </plurals>")
                emitted += 1
        elif tag == "string-array":
            items = loc_arrays.get(name)
            if items:
                lines.append(f'    <string-array name="{name}">')
                for item in items:
                    lines.append(f"        <item>{escape_android(item)}</item>")
                lines.append("    </string-array>")
                emitted += 1
    lines.append("</resources>")
    lines.append("")
    return "\n".join(lines) if emitted else ""


def render_rust_table(locales: dict[str, dict], filter_keys: set[str] | None) -> str:
    lines = [
        "// Generated by tools/i18n.py from i18n/*.json; do not edit by hand.",
        "#![allow(dead_code)]",
        "",
        "use std::sync::atomic::{AtomicU8, Ordering};",
        "",
        "static LANG: AtomicU8 = AtomicU8::new(0);",
        "",
        "/// Sets the active UI language tag (`\"en\"`, `\"pl\"`, `\"zh-Hans\"`, …).",
        "pub fn set_language(tag: &str) {",
        "    let code = match tag {",
    ]
    lang_names = sorted(locales.keys())
    for idx, lang in enumerate(lang_names, start=1):
        lines.append(f'        "{lang}" => {idx},')
    lines += [
        "        _ => 0,",
        "    };",
        "    LANG.store(code, Ordering::Relaxed);",
        "}",
        "",
        "/// Returns the active UI language tag.",
        "pub fn language() -> &'static str {",
        "    match LANG.load(Ordering::Relaxed) {",
    ]
    for idx, lang in enumerate(lang_names, start=1):
        lines.append(f'        {idx} => "{lang}",')
    lines += [
        '        _ => "en",',
        "    }",
        "}",
        "",
        "/// Translates a canonical English string into the given language tag without mutating global state.",
        "pub fn lookup_for(lang: &str, en: &'static str) -> &'static str {",
        "    let table: &[(&str, &str)] = match lang {",
    ]
    for lang in lang_names:
        lines.append(f'        "{lang}" => {rust_ident(lang)},')
    lines += [
        "        _ => return en,",
        "    };",
        "    table.binary_search_by_key(&en, |&(k, _)| k).map_or(en, |i| table[i].1)",
        "}",
        "",
        "/// Translates a canonical English string into the active UI language, falling back to `en`.",
        "pub fn tr(en: &'static str) -> &'static str {",
        "    lookup_for(language(), en)",
        "}",
        "",
        "/// Translates a runtime string slice into the active UI language, falling back to `en`.",
        "pub fn tr_dyn(en: &str) -> &str {",
        "    let table: &[(&str, &str)] = match LANG.load(Ordering::Relaxed) {",
    ]
    for idx, lang in enumerate(lang_names, start=1):
        lines.append(f"        {idx} => {rust_ident(lang)},")
    lines += [
        "        _ => return en,",
        "    };",
        "    table.binary_search_by_key(&en, |&(k, _)| k).map_or(en, |i| table[i].1)",
        "}",
        "",
        "/// Translates a pluralized message for a specific language tag without mutating global state.",
        "pub fn plural_for(lang: &str, key: &str, count: u64, fallback_one: &str, fallback_other: &str) -> String {",
        "    let cat = nori_core::settings::plural_category(lang, count);",
        "    let table: &[(&str, [&str; 4])] = match lang {",
    ]
    for lang in lang_names:
        lines.append(f'        "{lang}" => {rust_ident(lang)}_PLURALS,')
    lines += [
        "        _ => &[],",
        "    };",
        "    let tmpl = if let Ok(i) = table.binary_search_by_key(&key, |&(k, _)| k) {",
        "        let forms = table[i].1;",
        "        let slot = match cat {",
        "            nori_core::settings::PluralCategory::One => 0,",
        "            nori_core::settings::PluralCategory::Few => 1,",
        "            nori_core::settings::PluralCategory::Many => 2,",
        "            nori_core::settings::PluralCategory::Other => 3,",
        "        };",
        "        let chosen = forms[slot];",
        "        if !chosen.is_empty() { chosen } else if !forms[3].is_empty() { forms[3] } else { forms[0] }",
        "    } else if count == 1 {",
        "        fallback_one",
        "    } else {",
        "        fallback_other",
        "    };",
        '    tmpl.replace("%d", &count.to_string()).replace("{n}", &count.to_string())',
        "}",
        "",
        "/// Translates a pluralized message by key and count using CLDR cardinal rules.",
        "pub fn tr_plural(key: &str, count: u64, fallback_one: &str, fallback_other: &str) -> String {",
        "    plural_for(language(), key, count, fallback_one, fallback_other)",
        "}",
        "",
    ]

    for lang in lang_names:
        loc = locales[lang]
        pairs = []
        for k, v in sorted(loc.get("strings", {}).items()):
            if filter_keys is not None and k not in filter_keys:
                continue
            if v and v != k:
                pairs.append((k, v))
        lines.append(f"const {rust_ident(lang)}: &[(&str, &str)] = &[")
        for k, v in pairs:
            lines.append(f"    ({rust_literal(k)}, {rust_literal(v)}),")
        lines.append("];")
        lines.append("")

        pl_rows = []
        for name, forms in sorted(loc.get("plurals", {}).items()):
            one = forms.get("one", "")
            few = forms.get("few", "")
            many = forms.get("many", "")
            other = forms.get("other", many or one)
            pl_rows.append((name, (one, few, many, other)))
        lines.append(f"const {rust_ident(lang)}_PLURALS: &[(&str, [&str; 4])] = &[")
        for name, (one, few, many, other) in pl_rows:
            lines.append(
                f"    ({rust_literal(name)}, [{rust_literal(one)}, {rust_literal(few)}, {rust_literal(many)}, {rust_literal(other)}]),"
            )
        lines.append("];")
        lines.append("")

    return "\n".join(lines)


def render_web_json(loc: dict, web_keys: set[str] | None) -> str:
    strings = {}
    for k, v in sorted(loc.get("strings", {}).items()):
        if web_keys is not None and k not in web_keys:
            continue
        if v and v != k:
            strings[k] = v
    plurals = {}
    for name, forms in sorted(loc.get("plurals", {}).items()):
        plurals[name] = {q: forms[q] for q in ("one", "few", "many", "other") if q in forms}
    arrays = loc.get("arrays", {})
    payload = {"s": strings, "p": plurals, "a": arrays}
    return json.dumps(payload, ensure_ascii=False, separators=(",", ":"), sort_keys=True) + "\n"


def render_ios_strings(loc: dict, ios_keys: set[str] | None) -> str:
    lines = ["/* Generated by tools/i18n.py from i18n/*.json; do not edit by hand. */", ""]
    for k, v in sorted(loc.get("strings", {}).items()):
        if ios_keys is not None and k not in ios_keys:
            continue
        if v:
            lines.append(f'"{strings_escape(k)}" = "{strings_escape(v)}";')
    lines.append("")
    return "\n".join(lines)


def render_ios_stringsdict(loc: dict) -> str:
    lines = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">',
        '<plist version="1.0">',
        "<dict>",
    ]
    for name, forms in sorted(loc.get("plurals", {}).items()):
        lines += [
            f"  <key>{plist_escape(name)}</key>",
            "  <dict>",
            "    <key>NSStringLocalizedFormatKey</key>",
            "    <string>%#@n@</string>",
            "    <key>n</key>",
            "    <dict>",
            "      <key>NSStringFormatSpecTypeKey</key>",
            "      <string>NSStringPluralRuleType</string>",
            "      <key>NSStringFormatValueTypeKey</key>",
            "      <string>d</string>",
        ]
        for qty in ("one", "few", "many", "other"):
            if qty in forms:
                # The value is a number here, also where Android writes it out first.
                val = forms[qty].replace("{n}", "%d").replace("%s", "%d")
                lines.append(f"      <key>{qty}</key>")
                lines.append(f"      <string>{plist_escape(val)}</string>")
        lines += ["    </dict>", "  </dict>"]
    lines += ["</dict>", "</plist>", ""]
    return "\n".join(lines)


def client_words() -> dict[str, set[str]]:
    """Every word each client looks up in the catalog."""
    android, _, _, _ = parse_android_sources()
    return {
        "Android": set(android),
        "desktop": scan_code_keys(desktop_sources(), RUST_TR_RE) | scan_code_keys(desktop_slint_sources(), SLINT_TR_RE),
        "terminal": cli_words(),
        "web": web_word_literals(),
        "iPod": scan_code_keys(ios_sources(), SWIFT_L_RE),
        "iPhone": iphone_words() | iphone_phrases() | set(iphone_usage().values()),
    }


def untranslated(lang: str, loc: dict, words: dict[str, set[str]], plurals: set[str], arrays: set[str]) -> list[str]:
    """A word a client shows that `lang` has no entry for: the client would show it in English."""
    have = loc.get("strings", {})
    errors = []
    for word in sorted(set().union(*words.values())):
        if any(c.isalpha() for c in word) and word not in have:
            used = ", ".join(c for c, ws in words.items() if word in ws)
            errors.append(f"{lang}: no translation of {word!r} ({used}); add it to i18n/{lang}.json")
    errors += [f"{lang}: no translation of plural {n!r}" for n in sorted(plurals - set(loc.get("plurals", {})))]
    errors += [f"{lang}: no translation of array {n!r}" for n in sorted(arrays - set(loc.get("arrays", {})))]
    return errors


def build_outputs() -> tuple[dict[Path, str], list[str]]:
    en = load_catalog(I18N_DIR / "en.json")
    _, _, _, android_per_file = parse_android_sources()

    locales: dict[str, dict] = {}
    errors: list[str] = []
    for p in sorted(I18N_DIR.glob("*.json")):
        lang = p.stem
        if lang == "en":
            continue
        loc = load_catalog(p)
        errors.extend(validate_locale(lang, en, loc))
        locales[lang] = loc

    outputs: dict[Path, str] = {}

    # Android XML resources per locale
    for lang, loc in locales.items():
        for (src, dst_fn), (_, entries) in zip(ANDROID_XMLS, android_per_file):
            content = render_android_xml(entries, loc)
            if content:
                outputs[dst_fn(lang)] = content

    # Desktop & CLI generated Rust tables: the whole catalog, as words reach `tr` through constants and
    # tables too (`tr(name)`), which no scan of `tr("…")` finds.
    outputs[ROOT / "crates/desktop/src/i18n_gen.rs"] = render_rust_table(locales, None)
    outputs[ROOT / "crates/cli/src/i18n_gen.rs"] = render_rust_table(locales, None)

    # Web lazy locale JSON bundles
    web_keys = web_word_literals()
    for lang, loc in locales.items():
        outputs[ROOT / f"web/src/i18n/{lang}.json"] = render_web_json(loc, web_keys or None)

    # iPod .lproj bundles
    ios_keys = scan_code_keys(ios_sources(), SWIFT_L_RE)
    for lang, loc in locales.items():
        outputs[ROOT / f"ios/Resources/{lang}.lproj/Localizable.strings"] = render_ios_strings(loc, ios_keys or None)
        outputs[ROOT / f"ios/Resources/{lang}.lproj/Localizable.stringsdict"] = render_ios_stringsdict(loc)

    # iPhone .lproj bundles, in the app and its widgets
    words, phrases, usage = iphone_words(), iphone_phrases(), iphone_usage()
    where = lambda lang, name: ROOT / f"iphone/Resources/{lang}.lproj/{name}.strings"
    for lang, loc in locales.items():
        said = {k: on_iphone(lang, v) for k, v in loc.get("strings", {}).items()}
        outputs[where(lang, "Localizable")] = render_ios_strings({"strings": said}, words)
        outputs[where(lang, "AppShortcuts")] = render_ios_strings({"strings": said}, phrases)
        outputs[where(lang, "InfoPlist")] = render_ios_strings({"strings": {k: said[v] for k, v in usage.items() if v in said}}, None)
        outputs[ROOT / f"iphone/Resources/{lang}.lproj/Localizable.stringsdict"] = render_ios_stringsdict(
            {"plurals": {k: {q: on_iphone(lang, t) for q, t in forms.items()} for k, forms in loc.get("plurals", {}).items()}}
        )
    outputs[where("en", "Localizable")] = render_ios_strings({"strings": {w: on_iphone("en", w) for w in words if "iPod" in w}}, None)

    return outputs, errors


def cmd_generate() -> int:
    outputs, errors = build_outputs()
    if errors:
        for e in errors:
            print(f"ERROR: {e}", file=sys.stderr)
        return 1
    for path, content in sorted(outputs.items()):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    print(f"Generated {len(outputs)} translation artifacts.")
    return 0


def cmd_check() -> int:
    outputs, errors = build_outputs()
    _, plurals, arrays, _ = parse_android_sources()
    plurals = set(plurals) | set(scan_plural_calls(desktop_sources() + cli_sources() + web_sources() + ios_sources() + iphone_own_sources()))
    words = client_words()
    for p in sorted(I18N_DIR.glob("*.json")):
        if p.stem != "en":
            errors.extend(untranslated(p.stem, load_catalog(p), words, plurals, set(arrays)))
    for path, expected in sorted(outputs.items()):
        if not path.exists():
            errors.append(f"missing generated file: {path.relative_to(ROOT)}")
        elif path.read_text(encoding="utf-8") != expected:
            errors.append(f"stale generated file: {path.relative_to(ROOT)} (run: python3 tools/i18n.py generate)")
    if errors:
        for e in errors:
            print(f"ERROR: {e}", file=sys.stderr)
        return 1
    print(f"OK: {len(outputs)} translation artifacts verified.")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["extract", "generate", "check"])
    args = ap.parse_args()
    if args.cmd == "extract":
        return cmd_extract()
    if args.cmd == "generate":
        return cmd_generate()
    return cmd_check()


if __name__ == "__main__":
    raise SystemExit(main())
