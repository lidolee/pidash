#!/usr/bin/env python3
"""Build web/fonts/ for the font picker: scripts/build-fonts.py <directory with the sources>

Sources (all SIL OFL 1.1 except pui; the license text sits next to each font as <file>-OFL.txt):
  github.com/google/fonts, commit 8eef4a78eb0ff75c3a214ad254948c8150c5f42e, ofl/<font>/
  github.com/IBM/plex, commit 73100777cf169aeaf7a71a2648dbc936d1defbaf,
    packages/plex-sans-arabic/fonts/complete/woff2/
  pui, the system default: supplied by the project owner, unmodified. The files name neither an
    author nor a license.
Onest, Geist, Figtree and pui have no Arabic letters: these, and the arrows, come from Alexandria.
Only IBM reserves its font name ("Plex"): a subset could not keep it, so IBM's own WOFF2 files
are shipped unmodified. None of the others declares a reserved name.

File names in the directory carry no axes (Rubik.ttf, not Rubik[wght].ttf); checksums are
verified. Needs fonttools, brotli and Liberation Sans (metric-compatible with Arial).
"""
import hashlib
import io
import shutil
import subprocess
import logging
import sys
from pathlib import Path

from fontTools import subset
from fontTools.feaLib.builder import addOpenTypeFeaturesFromString
from fontTools.ttLib import TTFont
from fontTools.ttLib.tables._g_l_y_f import Glyph, GlyphComponent
from fontTools.varLib.instancer import instantiateVariableFont

OUT = Path(__file__).resolve().parent.parent / "web/fonts"
LATIN = ("U+20-24F,U+259,U+2BB-2DD,U+300-338,U+1E00-1EFF,U+2007-200A,U+2010-2044,U+2070-20BF,"
         "U+2100-25FF,U+FB01-FB02")
ARABIC = "U+600-6FF,U+750-77F,U+200C-200F,U+FB50-FDFF,U+FE70-FEFC"
ARROWS = "U+2190-2194"
FEATURES = "kern,liga,rlig,calt,locl,ccmp,mark,mkmk,isol,init,medi,fina,tnum,rvrn"
# Everything a preview card can show (js/appearance.js), in both languages.
PREVIEW = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789ÄÖÜäöü«»:.,& مساء الخير"
SAMPLE = ("The quick brown fox plays a fairly long title. Prayer times, volume and lights in the living "
          "room; Übersicht für heute, Beleuchtung und Gebetszeiten 21.5 °C, 44 % humidity")

# Family: size-adjust in %, so that x-height and text width match across fonts (line breaks,
# buttons, long titles), then the cuts: source, weights, checksum.
FONTS = {
    "pui": (100, [
        ("pui-400.woff2", "400", "aa390106ff91d1c9c74748515576a57393dc1c2fc240b08ec3a89258797e8eb9"),
        ("pui-500.woff2", "500", "fc657e2241d7db82986a35394504bd7dcc1dd5879993c07aabb900edc746d608"),
        ("pui-700.woff2", "600 700", "b7beb57abb8a43efb8a1fe61a8bd449e3a7f6fc88fb7e7bae833fca112ea6bdd")]),
    "Alexandria": (93, [("Alexandria.ttf", "400 700", "db8ae03b62d55a65aa4e04307878df8c00d6e5388e4800635cbe0e22b6411b64")]),
    "Estedad": (98, [("Estedad.ttf", "400 700", "6e745beeeb0cae5eea7f38d3132597089548a622d87997b58944e5b1edfec5a1")]),
    "Google Sans": (98, [("GoogleSans.ttf", "400 700", "d0a87d835a944b8b40d0e82a5651bb59ab97b936a2aeed5946eb57e7b2a3a90a")]),
    "Rubik": (95, [("Rubik.ttf", "400 700", "1b3a7437ba2af80e465e773ed60c5036d1ba6ace492d89046dbcf18fb31e4e88")]),
    "IBM Plex Sans Arabic": (97, [
        ("IBMPlexSansArabic-Regular.woff2", "400", "74112e1b7bf2e2c547989a4e947a60cba6cd1f9156e0065670134636e717199d"),
        ("IBMPlexSansArabic-Medium.woff2", "500", "c72f6986f50ded745d06e71e508096209c52a55a6b3a81029954e33c52ba1dd2"),
        ("IBMPlexSansArabic-Bold.woff2", "600 700", "db6650a05969c144ab5ab9bb6c3beca6ca4dbb3537bb5f2311c878dd293875b4")]),
    "Almarai": (100, [
        ("Almarai-Regular.ttf", "400 500", "5b5cad33c8e5922083728d271cdcda91f96ba291f1307eccc4f4ef732dc19622"),
        ("Almarai-Bold.ttf", "600 700", "06401391b5b39fbcf2bc0c6a6e03faf992435e7b011183a1861737e913af8613")]),
    "Fustat": (100, [("Fustat.ttf", "400 700", "ba09d90e6180e79334aadd42ea1ed0e97a405fadcd34412c1d02a6b8f679d402")]),
    "Onest": (95, [("Onest.ttf", "400 700", "966c5c29b4755da84b6854d5c21dd4eaa2420225d0e9874de602de176d4a9f31")]),
    "Geist": (95, [("Geist.ttf", "400 700", "73894e0448cae90a92b6c2f8732b7bb9acb7b94c418bff559dad4a18e1de9659")]),
    "Figtree": (100, [("Figtree.ttf", "400 700", "26ad3db9b31ff7dde67a91ff515d022d2f495cd506590699cf264f0bfe6fb714")]),
}


def width(font):
    cmap, hmtx = font.getBestCmap(), font["hmtx"]
    return sum(hmtx[cmap[ord(c)]][0] for c in SAMPLE) / font["head"].unitsPerEm


def add_tnum(font):
    """Almarai has no tabular figures: add fixed-width copies with the digit centered."""
    cmap, hmtx, glyf = font.getBestCmap(), font["hmtx"], font["glyf"]
    digits = [cmap[ord(d)] for d in "0123456789"]
    wide = max(hmtx[g][0] for g in digits)
    order = font.getGlyphOrder()
    for g in digits:
        part = GlyphComponent()
        part.glyphName, part.flags = g, 0x4
        part.x, part.y = (wide - hmtx[g][0]) // 2, 0
        copy = Glyph()
        copy.numberOfContours, copy.components = -1, [part]
        order.append(g + ".tnum")
        glyf.glyphs[g + ".tnum"] = copy
        hmtx[g + ".tnum"] = (wide, hmtx[g][1] + part.x)
    glyf.glyphOrder = order
    font.setGlyphOrder(order)
    for g in digits:
        glyf[g + ".tnum"].recalcBounds(glyf)
    font["maxp"].numGlyphs = len(order)
    lookup = "".join(f"sub {g} by {g}.tnum;" for g in digits)
    # Otherwise feaLib replaces the whole table, and with it the Arabic forms.
    old = font["GSUB"].table
    del font["GSUB"]
    langs = "".join(f"languagesystem {s} dflt;" for s in ("DFLT", "latn", "arab"))
    addOpenTypeFeaturesFromString(font, langs + "feature tnum {" + lookup + "} tnum;", tables=["GSUB"])
    new = font["GSUB"].table.LookupList.Lookup[0]
    record = font["GSUB"].table.FeatureList.FeatureRecord[0]
    font["GSUB"].table = old
    record.Feature.LookupListIndex = [len(old.LookupList.Lookup)]
    old.LookupList.Lookup.append(new)
    old.FeatureList.FeatureRecord.append(record)
    for script in old.ScriptList.ScriptRecord:
        for lang in [script.Script.DefaultLangSys] + [r.LangSys for r in script.Script.LangSysRecord]:
            if lang:
                lang.FeatureIndex.append(len(old.FeatureList.FeatureRecord) - 1)


def tidy_tnum(font, narrow):
    """Only digits should be fixed-width: Fustat and Google Sans also stretch the space and the
    colon. `narrow`: reduce the width by this much, because Estedad spaces its tabular figures out."""
    cmap = font.getBestCmap()
    digits = {cmap[u] for u in (*range(0x30, 0x3A), *range(0x660, 0x66A), *range(0x6F0, 0x6FA)) if u in cmap}
    gsub, slim = font["GSUB"].table, set()
    for i in {i for r in gsub.FeatureList.FeatureRecord if r.FeatureTag == "tnum" for i in r.Feature.LookupListIndex}:
        for table in gsub.LookupList.Lookup[i].SubTable:
            table = getattr(table, "ExtSubTable", table)
            table.mapping = {a: b for a, b in table.mapping.items() if a in digits}
            slim.update(table.mapping.values())
    for g in slim if narrow else ():
        glyph = font["glyf"][g]
        if glyph.isComposite():
            for part in glyph.components:
                part.x -= narrow // 2
        else:
            glyph.coordinates.translate((-narrow // 2, 0))
        glyph.recalcBounds(font["glyf"])
        width, _ = font["hmtx"][g]
        font["hmtx"][g] = (width - narrow, glyph.xMin)


def reopen(font):
    """Write and read once: after pinning the axes, entries are missing otherwise."""
    raw = io.BytesIO()
    font.flavor = None
    font.save(raw)
    return TTFont(raw)


def reduce(font, unicodes):
    opts = subset.Options(flavor="woff2", layout_features=FEATURES.split(","), name_IDs=["*"])
    s = subset.Subsetter(opts)
    s.populate(unicodes=subset.parse_unicodes(unicodes.replace("U+", "")))
    s.subset(font)
    return opts


def cut(font, unicodes, out):
    font = reopen(font)
    subset.save_font(font, str(OUT / out), reduce(font, unicodes))


def load(path, known={}):
    """First drop what no output needs: Google Sans carries 5 MB of the world's scripts."""
    if path not in known:
        font = TTFont(path)
        tidy_tnum(font, 110 if path.stem == "Estedad" else 0)
        reduce(font, LATIN + "," + ARABIC)
        known[path] = io.BytesIO()
        font.flavor = None
        font.save(known[path])
    return TTFont(io.BytesIO(known[path].getvalue()))


def pin(path, weight):
    font = load(path)
    if "fvar" in font:
        axes = {a.axisTag: a.defaultValue for a in font["fvar"].axes}
        return instantiateVariableFont(font, {**axes, "GRAD": 0, "wght": weight} if "GRAD" in axes else {**axes, "wght": weight})
    if "Almarai" in path.name:
        add_tnum(font)
    return font


def face(family, file, weight, metrics, extra=""):
    return (f'@font-face{{font-family:"{family}";font-weight:{weight};font-display:swap;'
            f'src:url("/fonts/{file}") format("woff2");{metrics}{extra}}}\n')


def heights(cap, size):
    """Line height 1 em, capitals 0.05 em above the middle: text sits the same in every font."""
    up = 0.45 + cap * size / 2
    pct = lambda v: f"{v / size * 100:.2f}%"
    return f"size-adjust:{size * 100:.4g}%;ascent-override:{pct(up)};descent-override:{pct(1 - up)};line-gap-override:{pct(0.15)}"


def main(src):
    logging.disable(logging.WARNING)
    local = {}
    for style in ("Regular", "Bold"):
        found = subprocess.check_output(["fc-match", "-f", "%{file}", f"Liberation Sans:style={style}"], text=True)
        local[style] = width(TTFont(found))
    previews = "/* Preview cards (js/appearance.js), generated by scripts/build-fonts.py. License of the Arabic: /fonts/NotoSansArabic-OFL.txt */\n"
    for name, (percent, cuts) in FONTS.items():
        key, size = name.replace(" ", ""), percent / 100
        ident = "system" if name == "pui" else name.lower().replace(" ", "-")
        source = "system default" if name == "pui" else f"License: /fonts/{key}-OFL.txt"
        css, back = f"/* {name}, {source}. Generated by scripts/build-fonts.py */\n", ""
        borrows = 0x627 not in TTFont(src / cuts[0][0]).getBestCmap()
        for file, weight, digest in cuts:
            path = src / file
            if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
                sys.exit(f"{file}: checksum mismatch")
            first = int(weight.split()[0])
            probe = pin(path, first)
            metrics = heights(probe["OS/2"].sCapHeight / probe["head"].unitsPerEm, size)
            if file.endswith(".woff2"):
                shutil.copyfile(path, OUT / file)
                css += face(name, file, weight, metrics)
            else:
                stem = path.stem
                for part, chars in (("Latin", LATIN), ("Arabic", ARABIC))[:1 if borrows else 2]:
                    font = pin(path, first)
                    if weight == "400 700":
                        font = load(path)
                        axes = {a.axisTag: a.defaultValue for a in font["fvar"].axes if a.axisTag != "wght"}
                        font = instantiateVariableFont(font, {**axes, "wght": (400, 700)})
                    cut(font, chars, f"{stem}-{part}.woff2")
                    only = f";unicode-range:{chars}" if part == "Arabic" else ""
                    css += face(name, f"{stem}-{part}.woff2", weight, metrics, only)
            # Fallback with the same metrics, so nothing shifts while the real font loads.
            pairs = [(400, "Regular", "400 500"), (700, "Bold", "600 700")] if weight == "400 700" else \
                    [(first, "Bold" if first > 500 else "Regular", weight)]
            for at, style, span in pairs:
                real = pin(path, at)
                fit = width(real) * size / local[style]
                up = 0.45 + real["OS/2"].sCapHeight / real["head"].unitsPerEm * size / 2
                pct = lambda v: f"{v / fit * 100:.2f}%"
                names = ",".join(f'local("{n}{" Bold" if style == "Bold" else ""}")' for n in ("Arial", "Liberation Sans", "Roboto"))
                back += (f'@font-face{{font-family:"{name} Fallback";font-weight:{span};src:{names};size-adjust:{fit * 100:.2f}%;'
                         f"ascent-override:{pct(up)};descent-override:{pct(1 - up)};line-gap-override:{pct(0.15)};unicode-range:U+20-24F}}\n")
            if first <= 500:   # preview in medium weight, like the wall display
                small = file if file.endswith(".woff2") else f"{key}-Preview.woff2"
                if small != file:
                    cut(pin(path, 500), ",".join(f"{ord(c):X}" for c in PREVIEW), small)
                line = face(name + " Preview", small, "400 700", metrics)
        if borrows:
            lent = pin(src / "Alexandria.ttf", 400)
            cut(lent, ARROWS, "Alexandria-Arrows.woff2")
            metrics = heights(lent["OS/2"].sCapHeight / lent["head"].unitsPerEm, FONTS["Alexandria"][0] / 100)
            # One rule per weight range: faces with different ranges replace each other instead of adding up.
            for _, weight, _ in cuts:
                for part, chars in (("Arabic", ARABIC), ("Arrows", ARROWS)):
                    css += face(name, f"Alexandria-{part}.woff2", weight, metrics, f";unicode-range:{chars}")
            line += face(name + " Preview", "Alexandria-Preview.woff2", "400 700", metrics, ";unicode-range:U+600-6FF")
        if name != "pui":
            shutil.copyfile(src / f"{key}-OFL.txt", OUT / f"{key}-OFL.txt")
        previews += line
        css += back + f':root{{--font-family:"{name}","{name} Fallback"}}\n'
        (OUT / f"{ident}.css").write_text(css)
    # The wall display's own font (screens) with its Arabic companion.
    cut(TTFont(OUT / "NotoSansArabic.woff2"), ",".join(f"{ord(c):X}" for c in PREVIEW if ord(c) > 0x600), "NotoSansArabic-Preview.woff2")
    previews += '@font-face{font-family:"Rleud Preview";src:url("/fonts/Rleud-Medium.woff2") format("woff2")}\n'
    previews += '@font-face{font-family:"Rleud Preview";src:url("/fonts/NotoSansArabic-Preview.woff2") format("woff2");unicode-range:U+600-6FF}\n'
    (OUT / "preview.css").write_text(previews)


main(Path(sys.argv[1]))
