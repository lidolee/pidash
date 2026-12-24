#!/usr/bin/env python3
"""Regenerate the Live TV station directory: src/livetv/stations.json.

Only source: https://github.com/iptv-org/iptv (API iptv-org.github.io).
A station is listed only if it really plays right now from where this script runs: https,
H.264 in Full HD (1920x1080), no copy protection, live. Left out: addresses without a
domain name or with their own port, known relays of other people's stations, blocked
(blocklist) and adult stations. `epg` is the station's ID at blue TV (from iptv-org/epg),
used to show the current program.

Exception: from the countries in ANY_HEIGHT every station that plays is listed, even below
Full HD and with its own port; all other rules still apply.

Usage: scripts/update-stations.py         (takes about a minute, then check `git diff`)
       scripts/update-stations.py DZ LB   (only these countries, the rest stays)
"""
import concurrent.futures as cf
import hashlib
import json
import pathlib
import re
import subprocess
import sys
import threading
import unicodedata
import urllib.request
from urllib.parse import urljoin, urlsplit

API = "https://iptv-org.github.io/api/"
OUT = pathlib.Path(__file__).resolve().parent.parent / "src/livetv/stations.json"
# These countries first, then all others by name.
COUNTRIES = "DE CH AT LB QA AE SA EG JO KW IQ PS SY MA TN DZ UK FR IT ES TR US".split()
ANY_HEIGHT = {"LB", "DZ"}
# iptv-org only lists the lowest variant here; the master playlist sits next to it.
_AL24 = "https://cdn.live.easybroadcast.io/abr_corp/66_al24_u4yga6h/"
BETTER = {_AL24 + "corp/66_al24_u4yga6h_240p/chunks.m3u8": _AL24 + "playlist.m3u8"}
RELAYS = re.compile(
    r"cdn-redge\.media|antik\.sk|tangotv|pishow|freem3u|aynaott|smartplaytv|tv360|"
    r"alwaysdata\.net|iptv-24\.net|raw\.githubusercontent|tinyurl|ghaasiflu|"
    r"d3k8wzt41aflvx|sunduk|omxx\.net|s\.gy$|hopslan|netplus\.ch|dens\.tv|bozztv|ektv|pbs\.org")
# Definitely not Full HD according to the source; 720p and unspecified ones are measured.
LOW = {"240p", "270p", "360p", "396p", "406p", "432p", "480p", "504p", "540p", "576p", "576i"}
UA = {"User-Agent": "pidash"}
# Main stations with a fixed id and a plain name (always in the directory). The ids of the
# first five are those of their YouTube live streams, so entries saved with such an id play
# directly. Euronews only broadcasts 720p: playable, but not listed.
FIXED = [
    ("gCNeDWCI0vo", "Al Jazeera English", "https://live-hls-apps-aje-fa.getaj.net/AJE/index.m3u8", "15"),
    ("n7eQejkXbnM", "Al Arabiya", "https://live.alarabiya.net/alarabiapublish/alarabiya.smil/playlist.m3u8", "13"),
    ("CQ3KsEbsYHs", "Euronews Deutsch", "https://cdn-euronews.akamaized.net/live/eds/euronews-de/25027/index.m3u8", "163"),
    ("HvZt-nh9sGg", "France 24 English", "https://live.france24.com/hls/live/2037218/F24_EN_HI_HLS/master_5000.m3u8", "1639"),
    ("LuKwFajn37U", "DW English", "https://dwamdstream102.akamaized.net/hls/live/2015525/dwstream102/master.m3u8", "142"),
    ("tv-daserste", "Das Erste", "https://daserste-live.ard-mcdn.de/daserste/live/hls/de/master.m3u8", "25"),
    ("tv-brfernse", "BR Fernsehen", "https://mcdn.br.de/br/fs/bfs_sued/hls/de/master.m3u8", "55"),
    ("tv-hrfernse", "hr-fernsehen", "https://hrhls.akamaized.net/hls/live/2024525/hrhls/index.m3u8", "205"),
    ("tv-ndrferns", "NDR Fernsehen", "https://mcdn.ndr.de/ndr/hls/ndr_fs/ndr_hh/master.m3u8", "286"),
    ("tv-wdrferns", "WDR Fernsehen", "https://wdr-live.ard-mcdn.de/wdr/live/hls/de/master.m3u8", "654"),
    ("tv-ardalpha", "ARD-alpha", "https://mcdn.br.de/br/fs/ard_alpha/hls/de/master.m3u8", "26"),
    # Only 720p, but the only official ZDF partner station that is not blocked in Switzerland.
    ("tv-dreisat0", "3sat", "https://zdf-hls-18.akamaized.net/hls/live/2016501/dach/high/master.m3u8", "6"),
    ("tv-onetvlib", "One TV", "https://hms.pfs.gdn/v1/broadcast/one/playlist.m3u8", None),
]
UNLISTED = {"CQ3KsEbsYHs"}


def get(url, limit=1 << 19, timeout=8):
    with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=timeout) as r:
        return r.geturl(), r.read(limit).decode("utf-8", "replace")


def attr(line, key):
    m = re.search(rf'[:,]{key}=(?:"([^"]*)"|([^,]*))', line)
    return (m[1] if m[1] is not None else m[2]) if m else None


def pick(base, text, any_height):
    """Video and audio address, like `station::choose` in PiDash; None = nothing suitable."""
    lines = [l.strip() for l in text.splitlines()]
    best = None
    for i, line in enumerate(lines):
        if not line.startswith("#EXT-X-STREAM-INF:"):
            continue
        height = int((attr(line, "RESOLUTION") or "0x0").split("x")[1])
        uri = next((l for l in lines[i + 1:] if l and not l.startswith("#")), None)
        if uri and height <= 1088 and "avc1" in (attr(line, "CODECS") or "avc1"):
            rank = (height, int(attr(line, "BANDWIDTH") or 0))
            if best is None or rank > best[0]:
                best = (rank, uri, attr(line, "AUDIO"))
    if best is None:
        return None if "#EXT-X-STREAM-INF" in text else (base, None)
    if best[0][0] not in (0, 1080) and not any_height:
        return None
    tracks = [l for l in lines if l.startswith("#EXT-X-MEDIA:") and attr(l, "TYPE") == "AUDIO"
              and attr(l, "GROUP-ID") == best[2] and attr(l, "URI")] if best[2] else []
    track = next((l for l in tracks if attr(l, "DEFAULT") == "YES"), tracks[0] if tracks else None)
    return urljoin(base, best[1]), track and urljoin(base, attr(track, "URI"))


def runs_live(url, any_height):
    """Does an unencrypted H.264 stream in 1080p with audio play here? The resolution is
    measured on the picture, because many stations do not declare it."""
    base, text = get(url)
    if not text.lstrip().startswith("#EXTM3U") or "SESSION-KEY" in text:
        return False
    choice = pick(base, text, any_height)
    if not choice or not choice[0].startswith("https://"):
        return False
    # Pluto TV gives the height only in the address; without this every channel would hold a slot for long.
    named = re.search(r"h\((\d+)\)", choice[0])
    if named and named[1] != "1080" and not any_height:
        return False
    _, media = (base, text) if choice[0] == base else get(choice[0])
    return ("#EXTINF" in media and "#EXT-X-ENDLIST" not in media and "METHOD=SAMPLE" not in media
            and plays(*choice, any_height))


FFMPEG = threading.Semaphore(12)


def plays(video, audio, any_height):
    """Does ffmpeg play video and audio? Some servers deliver playlists but no pictures, or
    disguise segments in a way ffmpeg rejects for security reasons."""
    inputs = ["-i", video] + (["-i", audio] if audio else [])
    with FFMPEG:
        r = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-t", "3", *inputs, "-map", "0:v:0",
                            "-map", "1:a:0" if audio else "0:a:0", "-c", "copy", "-t", "3", "-f", "mpegts", "-"],
                           capture_output=True, timeout=25)
    if r.returncode or len(r.stdout) < (30_000 if any_height else 100_000):
        return False
    height = h264_height(r.stdout)
    return height is not None and height <= 1088 if any_height else height == 1080


def h264_height(ts):
    """Picture height from the SPS of the first frame: needs no H.264 decoder. Some ffmpeg
    packages lack it, and then ffmpeg reports no size."""
    r = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-f", "mpegts", "-i", "-", "-map", "0:v:0", "-c", "copy",
                        "-bsf:v", "trace_headers", "-frames:v", "1", "-f", "null", "-"],
                       input=ts, capture_output=True, timeout=25)
    v = {}
    for k, n in re.findall(r"\b(pic_height_in_map_units_minus1|frame_mbs_only_flag|chroma_format_idc|"
                           r"frame_crop_top_offset|frame_crop_bottom_offset)\b.* = (\d+)", r.stderr.decode("utf-8", "replace")):
        v.setdefault(k, int(n))
    if "pic_height_in_map_units_minus1" not in v:
        return None
    fields = 2 - v["frame_mbs_only_flag"]
    unit = fields * (2 if v.get("chroma_format_idc", 1) == 1 else 1)
    crop = v.get("frame_crop_top_offset", 0) + v.get("frame_crop_bottom_offset", 0)
    return fields * 16 * (v["pic_height_in_map_units_minus1"] + 1) - unit * crop


def usable(url, any_port=False):
    u = urlsplit(url)
    return (u.scheme == "https" and (u.port is None or any_port) and u.hostname
            and not re.fullmatch(r"[\d.]+", u.hostname) and not RELAYS.search(u.hostname))


def proper(c):
    """iptv-org lists "Munchen TV" with "München TV" as an alternative name."""
    plain = lambda t: unicodedata.normalize("NFKD", t).encode("ascii", "ignore").decode()
    return next((a for a in c["alt_names"] if a != c["name"] and plain(a) == c["name"]), c["name"])


def main(only):
    load = lambda n: json.loads(get(API + n + ".json", 1 << 26, 60)[1])
    with cf.ThreadPoolExecutor(6) as ex:
        streams, channels, feeds, countries, blocked, guides = ex.map(
            load, ["streams", "channels", "feeds", "countries", "blocklist", "guides"])
    channels = {c["id"]: c for c in channels}
    names = {c["code"]: c["name"] for c in countries}
    order = {c: (0, i, "") for i, c in enumerate(COUNTRIES)}
    order = {c: order.get(c, (1, 0, n)) for c, n in names.items()}
    main_feed = {f["channel"]: f["id"] for f in feeds if f["is_main"]}
    feed_name = {(f["channel"], f["id"]): f["name"] for f in feeds}
    blocked = {b["channel"] for b in blocked}
    langs = {(f["channel"], f["id"]): set(f["languages"]) for f in feeds}
    blue = {}
    for g in guides:
        if g["site"] == "tv.blue.ch" and g["channel"]:
            blue.setdefault(g["channel"], []).append((g["feed"], g["site_id"]))

    def epg(cid, feed, title):
        """blue TV ID: the same feed, otherwise one in the same language."""
        if re.search(r"\+\d", title):
            return None  # time-shifted
        found = blue.get(cid, [])
        same = [i for f, i in found if f == feed]
        lang = langs.get((cid, feed))
        return next(iter(same + [i for f, i in found if lang and langs.get((cid, f)) == lang]), None)

    key_of = {s["url"]: (s["channel"], s["feed"] or main_feed.get(s["channel"])) for s in streams}
    out, taken = [], set()
    for sid, title, url, guide in FIXED:
        key = key_of.get(url)
        if not key:
            sys.exit(f"{title}: address no longer in iptv-org, update FIXED")
        taken.add(key)
        country = channels[key[0]]["country"]
        s = {"id": sid, "title": title, "group": names[country], "url": url, "epg": guide,
             "_o": (order[country], title.lower())}
        if sid in UNLISTED:
            s["listed"] = False
        out.append(s)

    jobs = {}
    for s in streams:
        c = channels.get(s["channel"])
        if (not c or c["id"] in blocked or c["is_nsfw"] or c["closed"]
                or c["country"] not in names or s["user_agent"] or s["referrer"]
                or (only and c["country"] not in only)):
            continue
        any_height = c["country"] in ANY_HEIGHT
        if (s["quality"] in LOW and not any_height) or not usable(s["url"], any_height):
            continue
        key = (c["id"], s["feed"] or main_feed.get(c["id"]))
        if key not in taken:
            jobs.setdefault(key, []).append(BETTER.get(s["url"], s["url"]))

    def first(item):
        key, urls = item
        for url in dict.fromkeys(urls):
            try:
                if runs_live(url, channels[key[0]]["country"] in ANY_HEIGHT):
                    return key, url
            except Exception:
                pass
        return key, None

    seen = set()
    titles = {(channels[k[0]]["country"], f[1]) for k, f in ((key_of[f[2]], f) for f in FIXED)}
    with cf.ThreadPoolExecutor(96) as ex:
        for (cid, feed), url in ex.map(first, jobs.items()):
            if not url or url in seen:
                continue
            seen.add(url)
            c = channels[cid]
            title = proper(c)
            if feed and feed != main_feed.get(cid):
                title += " " + feed_name.get((cid, feed), feed)
            if (c["country"], title) in titles:
                title += " " + feed_name.get((cid, feed), "")
            titles.add((c["country"], title))
            # Stable id in the form of a video id (11 characters).
            h = hashlib.sha256(f"{cid}@{feed}".encode()).hexdigest()[:8]
            out.append({"id": "tv-" + h, "title": title, "group": names[c["country"]], "url": url,
                        "epg": epg(cid, feed, title), "_o": (order[c["country"]], title.lower())})
    if only:   # keep the other countries unchanged
        groups = {names[c]: order[c] for c in names}
        fresh = {names[c] for c in only}
        out = [s for s in out if s["group"] in fresh]
        out += [s | {"_o": (groups[s["group"]], "")} for s in json.loads(OUT.read_text()) if s["group"] not in fresh]
    out.sort(key=lambda s: s.pop("_o"))
    out = [{k: v for k, v in s.items() if v is not None} for s in out]
    print(f"{len(jobs)} stations checked, {len(out)} listed", file=sys.stderr)
    if len(out) < 100:
        sys.exit("too few results (network?), file left unchanged")
    OUT.write_text("[\n" + ",\n".join(json.dumps(s, ensure_ascii=False) for s in out) + "\n]\n")


if __name__ == "__main__":
    main(set(sys.argv[1:]))
