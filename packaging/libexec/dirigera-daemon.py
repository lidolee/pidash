#!/usr/bin/env python3
"""Lights daemon for PiDash: IKEA DIRIGERA and Philips Hue, both optional.

Listens on a Unix socket for commands from PiDash and handles the communication with the
hubs. It also starts without a hub and then waits silently; hubs are paired in the web
interface with "Add device" (command `pair`). Standard library only, no venv.

Protocol: one command line in, one answer line out:
  group <id> <on|off|toggle|dim|dim-by> [level|delta]  -> ON | OFF | ERR:...
  status                                               -> JSON {id: "ON"|"OFF"}
  motion                                               -> JSON {sensors:{…}, last_motion}
  devices                                              -> JSON [{id,name,room,kind,on,level,…}]
  device <id> <on|off|toggle>                          -> ON | OFF | ERR:...
  device <id> level <1-100>                            -> OK | ERR:...
  device <id> temp <kelvin>                            -> OK | ERR:...
  device <id> color <hue 0-360> <sat 0-1>              -> OK | ERR:...
  setup                                                -> JSON {ikea:bool, hue:bool}
  pair <ikea|hue> [IPv4]                               -> OK | ERR:...  (runs in the background)
  pair-status                                          -> JSON {hub,state,error,left,address}
  pair-cancel                                          -> OK
  forget <ikea|hue>                                    -> OK | ERR:...
  hubs <ikea,hue> <command …>                          -> answer of the command

`hubs` names the hubs that are switched on in PiDash; the service talks to no other, and to none
before the first command. PiDash puts it in front of every command, so it does not matter which of
the two was restarted last. A command without it comes from a PiDash from before the switches,
where every hub is on.

The device commands use the device ID of the hub: names are NOT unique there (several spots
in a room often share a name).

Files in ~/.config, written when pairing, never printed:
  dirigera/{token,ip}, hue/{ip,app.json}  key and address of the hub
  dirigera/groups.json                    light groups of this household (see load_groups)

Hue devices appear in `devices` with the ID prefix "hue_" (CLIP v2 API).

Both hubs have certificates by their manufacturers that no trust store knows. So the daemon
remembers the certificate when pairing (or on first contact) in cert.sha256 next to the IP
address, and from then on sends its key only to exactly that device. If the certificate
changes, remove the hub in the web interface and add it again.
"""

import base64
import hashlib
import ipaddress
import json
import os
import pathlib
import secrets
import shlex
import socket
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from threading import Lock

import math
import ssl
import urllib.error
import urllib.parse
import urllib.request

# Group ID -> device names (lights and outlets may be mixed), and ID -> name of the motion
# sensors. Both come from groups.json, see load_groups.
GROUPS = {}
MOTION_SENSORS = {}

# Capabilities the hub reports INCORRECTLY (verified on the devices): it accepts color commands
# (colorHue/colorSaturation), but the lights do not change; the TRADFRI driver can only dim.
# So offer only on/off and brightness.
LEVEL_ONLY = {"STOFTMOLN ceiling/wall lamp WW37", "TRADFRI Driver 10W"}

# The hub only provides isDetected (the current value), so we record the time of the last
# motion ourselves. The same request keeps the state of the lights up to date.
POLL_SEC = 5
motion_lock = Lock()
last_motion = {}   # ID -> epoch (float)
motion_now = {}    # ID -> bool (current)


class WrongCertificate(ssl.SSLError):
    """A different device than on first contact."""


class Pinned(ssl.SSLContext):
    """TLS only with the device whose certificate was seen on first contact. Checked before the
    first byte is sent, so the key never reaches another device."""

    def __new__(cls, _file):
        return super().__new__(cls, ssl.PROTOCOL_TLS_CLIENT)

    def __init__(self, file):
        self.file = file
        self.check_hostname = False
        self.verify_mode = ssl.CERT_NONE

    def wrap_socket(self, *args, **kw):
        sock = super().wrap_socket(*args, **kw)
        try:
            self._check(sock.getpeercert(True))
        except BaseException:
            sock.close()
            raise
        return sock

    def _check(self, cert):
        got = hashlib.sha256(cert or b"").hexdigest()
        try:
            want = self.file.read_text().strip()
        except FileNotFoundError:
            want = ""
        if cert and not want:
            tmp = self.file.with_suffix(f".{os.getpid()}.{threading.get_ident()}")
            tmp.write_text(got + "\n")
            tmp.chmod(0o600)
            tmp.replace(self.file)
            print(f"[tls] certificate remembered: {self.file}", flush=True)
        elif not cert or got != want:
            print(f"[tls] UNKNOWN certificate, connection aborted ({self.file})", flush=True)
            raise WrongCertificate("certificate does not match the remembered one")


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *_):
        return None   # the key does not follow redirects


MAX_ANSWER = 16 << 20   # an unknown device must not fill up the memory


def fetch(ctx, method, url, body=None, headers=None, timeout=10):
    """JSON request only to the device behind `ctx`, without a proxy."""
    opener = urllib.request.build_opener(
        urllib.request.ProxyHandler({}), _NoRedirect, urllib.request.HTTPSHandler(context=ctx))
    data, headers = None, dict(headers or {})
    if isinstance(body, str):
        data = body.encode()   # form
    elif body is not None:
        data, headers["Content-Type"] = json.dumps(body).encode(), "application/json"
    with opener.open(urllib.request.Request(url, data, headers, method=method), timeout=timeout) as r:
        raw = r.read(MAX_ANSWER)
    return json.loads(raw) if raw and method != "PATCH" else None


SOCKET_PATH = f"/run/user/{os.getuid()}/dirigera.sock"
CONFIG = pathlib.Path("~/.config").expanduser()
_cfg = CONFIG / "dirigera"
IKEA_PORT = 8443


enabled = frozenset()        # hubs that are switched on in PiDash
enabled_lock = Lock()
woken = threading.Event()    # ends the pause in poll_loop
polled = threading.Event()   # the state of the IKEA devices is known, or the hub does not answer
polled.set()
FIRST_POLL_SEC = 1.5         # PiDash waits only 3 s for an answer


def enable(kinds):
    """Exactly these hubs are switched on. Unknown names belong to a newer PiDash."""
    global enabled
    kinds = frozenset(kinds) & frozenset(_hubs())
    with enabled_lock:
        if kinds == enabled:
            return
        ikea_is_new = "ikea" in kinds - enabled
        if ikea_is_new:
            polled.clear()
        enabled = kinds
    if pairing and pairing.kind not in kinds:
        pairing.cancel()
    if "ikea" not in kinds:
        forget_state()
        polled.set()
    elif ikea_is_new:
        woken.set()


def _ikea_conf():
    """Address and key, if the hub is paired and switched on."""
    return _ikea_files() if "ikea" in enabled else None


def _ikea_files():
    try:
        conf = tuple((_cfg / f).read_text().strip() for f in ("ip", "token"))
    except OSError:
        return None
    return conf if all(conf) else None


class Hub:
    """The DIRIGERA hub; address and key are read from the files on every call."""

    def _call(self, method, route, data=None):
        conf = _ikea_conf()
        if not conf:
            raise RuntimeError("no IKEA hub set up")
        return fetch(Pinned(_cfg / "cert.sha256"), method, f"https://{conf[0]}:{IKEA_PORT}/v1{route}", data,
                     {"Authorization": f"Bearer {conf[1]}"})

    def get(self, route):
        return self._call("GET", route)

    def patch(self, route, data):
        return self._call("PATCH", route, data)


hub = Hub()


def load_groups():
    """~/.config/dirigera/groups.json: {"groups": {ID: [device name, …]},
    "motion": {ID: name of the sensor}}. The ID is part of /api/v1/lights/<ID>/…, which a
    Stream Deck can use, for example. Without the file there are no groups."""
    file = _cfg / "groups.json"
    try:
        conf = json.loads(file.read_text())
        groups, motion = dict(conf.get("groups") or {}), dict(conf.get("motion") or {})
    except FileNotFoundError:
        if _ikea_files():
            print(f"[init] no light groups, {file} not found", flush=True)
        groups, motion = {}, {}
    except Exception as e:
        print(f"[init] {file}: {e}", flush=True)
        return
    GROUPS.clear()
    GROUPS.update(groups)
    MOTION_SENSORS.clear()
    MOTION_SENSORS.update(motion)


def write_private(file, text):
    """Readable only by our own user, written completely or not at all."""
    file.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=file.parent)   # 0600
    with os.fdopen(fd, "w") as f:
        f.write(text)
    os.replace(tmp, file)


pool = ThreadPoolExecutor(max_workers=16)

known = {}              # hub-device-id -> (name, "light"|"outlet")
offline = set()         # hub-device-ids the hub cannot reach
device_on = {}          # hub-device-id -> bool
device_level = {}       # hub-device-id -> brightness 1-100
commanded = {}          # hub-device-id -> time of our last command
# For this long after a command the hub may still report the old state (measured: > 2 s).
SETTLE_SEC = 10
fetched = -math.inf     # time of the last device list


def refresh(max_age=0.0):
    """Fetch the state again if it is older than this (someone may have used a switch)."""
    if _ikea_conf() and time.monotonic() - fetched > max_age:
        remember(hub.get("/devices"))


def remember(raw):
    """Remember the lights and outlets of a device list (/devices)."""
    global known, offline, fetched
    found, gone = {}, set()
    for d in raw:
        if d.get("deviceType") not in ("light", "outlet"):
            continue
        did, a = d["id"], d.get("attributes") or {}
        found[did] = ((a.get("customName") or "").strip(), d["deviceType"])
        if d.get("isReachable") is False:
            gone.add(did)
        if time.monotonic() - commanded.get(did, -SETTLE_SEC) >= SETTLE_SEC:
            note(did, a)
    known, offline, fetched = found, gone, time.monotonic()


def note(did, attrs):
    if "isOn" in attrs:
        device_on[did] = bool(attrs["isOn"])
    if attrs.get("lightLevel") is not None:
        device_level[did] = attrs["lightLevel"]


def members(gid):
    return [did for did, (name, _) in known.items() if name in GROUPS[gid]]


def group_is_on(gid):
    """A group counts as ON if at least one member is on."""
    return any(device_on.get(did) and did not in offline for did in members(gid))


def requests_for(attrs):
    """One request per value; the hub only takes the hue and the saturation together."""
    color = {k: v for k, v in attrs.items() if k in ("colorHue", "colorSaturation")}
    return ([color] if color else []) + [{k: v} for k, v in attrs.items() if k not in color]


def patch(did, **attrs):
    """Sends the values; raises on an error."""
    for part in requests_for(attrs):
        hub.patch(route=f"/devices/{did}", data=[{"attributes": part}])
    commanded[did] = time.monotonic()
    note(did, attrs)


def patch_all(changes):
    """Switch [(id, values)] at the same time -> for each device whether it worked."""
    def one(c):
        try:
            patch(c[0], **c[1])
            return c[0] not in offline
        except Exception as e:
            print(f"[hub] {c[0]}: {e}", flush=True)
            return False
    return list(pool.map(one, changes))


def cmd_group(argv):
    if len(argv) < 2:
        return "ERR: group <id> <action> [arg]"
    gid, action = argv[0], argv[1]
    if gid not in GROUPS:
        return f"ERR: unknown group {gid}"
    polled.wait(FIRST_POLL_SEC)
    if action in ("toggle", "dim-by"):
        refresh(2)
    ids = members(gid)
    on = action != "off"
    if action in ("on", "off", "toggle"):
        if action == "toggle":
            on = not group_is_on(gid)
        changes = [(i, {"isOn": on}) for i in ids]
    elif action in ("dim", "dim-by"):
        level = int(argv[2])
        lamps = [i for i in ids if known[i][1] == "light"]
        if action == "dim-by" and lamps:
            # Same starting value as in the web interface: the first light that is on.
            ref = next((i for i in lamps if device_on.get(i) and i not in offline), lamps[0])
            level += device_level.get(ref, 50)
        level = max(1, min(100, level))
        changes = [(i, {"lightLevel": level, "isOn": True} if i in lamps else {"isOn": True}) for i in ids]
    else:
        return f"ERR: unknown action {action}"
    # PiDash relies on this (warning lights before the desk moves).
    if not any(patch_all(changes)):
        return f"ERR: {gid} did not switch"
    return "ON" if on else "OFF"


def cmd_status(_):
    polled.wait(FIRST_POLL_SEC)
    return json.dumps({gid: ("ON" if group_is_on(gid) else "OFF") for gid in GROUPS})


def _iso(ts):
    """Epoch (float) -> ISO 8601 UTC with 'Z', or None."""
    if ts is None:
        return None
    return datetime.fromtimestamp(ts, tz=timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def cmd_motion(_):
    """State of the motion sensors as JSON (detected + time of the last motion)."""
    polled.wait(FIRST_POLL_SEC)
    with motion_lock:
        sensors = {
            aid: {"detected": motion_now.get(aid, False), "last_motion": _iso(last_motion.get(aid))}
            for aid in [*MOTION_SENSORS, *(a for a in motion_now if a not in MOTION_SENSORS)]
        }
        overall = max(last_motion.values(), default=None)
    return json.dumps({"sensors": sensors, "last_motion": _iso(overall)})


def _kelvin_range(a):
    """Color temperature limits in kelvin (ascending) or None. Values < 1000 are mireds."""
    lo, hi = a.get("colorTemperatureMin"), a.get("colorTemperatureMax")
    if lo is None or hi is None:
        return None
    k = [round(1_000_000 / b) if 0 < b < 1000 else b for b in (lo, hi)]
    return [min(k), max(k)]


# Devices shown in their own way or merged below: never a climate sensor.
_NOT_CLIMATE = {"light", "outlet", "occupancySensor", "openCloseSensor", "waterSensor", "lightSensor",
                "electricalSensor", "lightController", "genericSwitch", "blindsController", "soundController"}


def _is_climate(d):
    """TIMMERFLOTTE can appear as two devices (temperature, humidity) with a deviceType we do
    not know; then the attribute decides."""
    a = d.get("attributes") or {}
    return d.get("deviceType") == "environmentSensor" or (
        d.get("deviceType") not in _NOT_CLIMATE and ("currentTemperature" in a or "currentRH" in a))


def _climate_entry(parts):
    """One entry per sensor from its endpoints. Whatever an unreachable endpoint reports is
    outdated and does not count."""
    parts = sorted(parts, key=lambda d: d["id"])
    live = [d for d in parts if d.get("isReachable") is not False]
    attr = lambda ds, k: next((v for d in ds if (v := (d.get("attributes") or {}).get(k)) is not None), None)
    seen = [d["lastSeen"] for d in live if d.get("lastSeen")]
    return {**({} if live else {"offline": True}),
            "id": parts[0]["id"], "name": (attr(parts, "customName") or "").strip(),
            "model": (attr(parts, "model") or "").strip(), "battery": attr(parts, "batteryPercentage"),
            "kind": "sensor", "sensor": "climate", "temp_c": attr(live, "currentTemperature"),
            "humidity": attr(live, "currentRH"), "last_seen": max(seen, default=None)}


def ikea_devices():
    """All devices fresh from the IKEA hub (ONE call to /devices), to be grouped by kind and room.
    Endpoints of the same device (same base ID before "_n") are merged: light sensor -> motion
    sensor, power meter -> outlet, temperature + humidity -> one climate sensor. An endpoint
    without a room gets the room of its sibling."""
    raw = hub.get("/devices") if _ikea_conf() else []
    remember(raw)
    base = lambda did: did.rsplit("_", 1)[0]
    room_of = {}
    for d in raw:
        r = ((d.get("room") or {}).get("name") or "").strip()
        if r:
            room_of.setdefault(base(d["id"]), r)
    lux, power = {}, {}
    for d in raw:
        a = d.get("attributes", {})
        if d.get("deviceType") == "lightSensor" and "illuminance" in a:
            lux[base(d["id"])] = a["illuminance"]
        if d.get("deviceType") == "electricalSensor" and "currentActivePower" in a:
            power[base(d["id"])] = a["currentActivePower"]
    unit = lambda d: d.get("relationId") or base(d["id"])
    climate = {}
    for d in raw:
        if _is_climate(d):
            climate.setdefault(unit(d), []).append(d)
    # Groups that are switched and dimmed together: sets created in the hub (deviceSet) and
    # groups of this daemon with more than one device. Name -> ID via customName (unique for
    # these groups).
    group_of = {}
    for d in raw:
        for st in d.get("deviceSet") or []:
            group_of.setdefault(d["id"], {"id": "set_" + st["id"], "name": (st.get("name") or "").strip()})
    by_name = {}
    for d in raw:
        by_name.setdefault(((d.get("attributes") or {}).get("customName") or "").strip(), []).append(d["id"])
    for gid, names in GROUPS.items():
        ids = [i for n in names for i in by_name.get(n.strip(), [])]
        if len(ids) >= 2:
            for i in ids:
                group_of.setdefault(i, {"id": "grp_" + gid, "name": gid.capitalize()})
    out, seen_remote = [], set()
    for d in raw:
        t, a, did = d.get("deviceType"), d.get("attributes", {}), d["id"]
        caps = set((d.get("capabilities") or {}).get("canReceive") or [])
        room = ((d.get("room") or {}).get("name") or "").strip() or room_of.get(base(did), "")
        j = {"id": did, "name": (a.get("customName") or "").strip(), "room": room,
             "model": (a.get("model") or "").strip(), "battery": a.get("batteryPercentage")}
        if did in group_of:
            j["group"] = group_of[did]
        # Otherwise the last state of a dead device would look like the current one.
        if d.get("isReachable") is False and t in ("light", "outlet", "occupancySensor", "openCloseSensor", "waterSensor"):
            j["offline"] = True
        if t == "light":
            level_only = j["model"] in LEVEL_ONLY
            j.update(kind="light", on=bool(a.get("isOn")), level=a.get("lightLevel"),
                     can_level="lightLevel" in caps,
                     can_temp="colorTemperature" in caps and not level_only,
                     can_color="colorHue" in caps and "colorSaturation" in caps and not level_only,
                     mode=a.get("colorMode"), temp=a.get("colorTemperature"),
                     temp_range=_kelvin_range(a), hue=a.get("colorHue"), sat=a.get("colorSaturation"))
        elif t == "outlet":
            j.update(kind="outlet", on=bool(a.get("isOn")), power_w=power.get(base(did)))
        elif t == "occupancySensor":
            j.update(kind="sensor", sensor="motion", detected=bool(a.get("isDetected")),
                     lux=lux.get(base(did)))
        elif t == "openCloseSensor":
            j.update(kind="sensor", sensor="door", open=bool(a.get("isOpen")))
        elif t == "waterSensor":
            j.update(kind="sensor", sensor="water", leak=bool(a.get("waterLeakDetected")))
        elif _is_climate(d):
            parts = climate.pop(unit(d), None)
            if not parts:
                continue   # already reported with the first endpoint
            j.update(_climate_entry(parts))
            j["room"] = room or next((r for p in parts if (r := ((p.get("room") or {}).get("name") or "").strip())), "")
        elif t in ("lightController", "genericSwitch", "blindsController", "soundController"):
            # Devices with several buttons report one endpoint per button: list them once.
            if base(did) in seen_remote:
                continue
            seen_remote.add(base(did))
            j.update(kind="remote")
        else:
            continue   # the hub itself, endpoints (merged above)
        out.append(j)
    return out


GONE_SEC = 15    # a hub that misses one or two requests is not offline yet
last_list = {}   # hub -> (time, its devices) of its last answer
_ikea_pool = ThreadPoolExecutor(max_workers=4)


def cmd_devices(_):
    """The devices of both hubs. A hub that does not answer takes nothing away from the other: its
    own devices stay in the list, after a moment as offline. No answer at all is an error."""
    end = time.monotonic() + HUE_WAIT
    paired = {"ikea": _ikea_conf(), "hue": _hue_conf()}
    asked = {"ikea": _ikea_pool.submit(ikea_devices), "hue": _hue_pool.submit(hue_devices)}
    out, answered, error = [], False, None
    for kind, answer in asked.items():
        alone = kind == "ikea" and not paired["hue"]
        try:
            found = answer.result(None if alone else max(0, end - time.monotonic()))
        except Exception as e:
            answer.cancel()
            if paired[kind]:
                error = e
                out += _last_devices(kind)
            continue
        answered = answered or bool(paired[kind])
        last_list[kind] = (time.monotonic(), found)
        out += found
    if error and not answered:
        raise error if str(error) else TimeoutError("no answer")
    return json.dumps(out)


def _last_devices(kind):
    at, found = last_list.get(kind, (0, []))
    if time.monotonic() - at < GONE_SEC:
        return found
    # Readings without a value: PiDash keeps the last ones for as long as they are of use.
    return [{**d, "offline": True, **{k: None for k in ("temp_c", "humidity") if k in d}} for d in found]


# ---------------------------------------------------------------- Philips Hue
_hue_cfg = CONFIG / "hue"
HUE_PORT = 443
HUE_PREFIX = "hue_"
HUE_WAIT = 2.0   # seconds for both hubs together; PiDash waits only 3 for the whole answer
_hue_pool = ThreadPoolExecutor(max_workers=4)


def _hue_conf():
    """Address and key, if the bridge is paired and switched on."""
    return _hue_files() if "hue" in enabled else None


def _hue_files():
    try:
        ip = (_hue_cfg / "ip").read_text().strip()
        key = json.loads((_hue_cfg / "app.json").read_text())[0]["success"]["username"]
        return ip, key
    except Exception:
        return None


def _hue(method, path, body=None):
    conf = _hue_conf()
    if not conf:
        raise RuntimeError("hue not configured")
    ip, key = conf
    host = ip if ":" in ip else f"{ip}:{HUE_PORT}"
    return fetch(Pinned(_hue_cfg / "cert.sha256"), method, f"https://{host}/clip/v2/resource/{path}", body,
                 {"hue-application-key": key}, timeout=6)


def _srgb_to_lin(c):
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def _lin_to_srgb(c):
    c = max(0.0, c)
    return 12.92 * c if c <= 0.0031308 else 1.055 * c ** (1 / 2.4) - 0.055


def hs_to_xy(h, s):
    """Hue (0-360) + saturation (0-1) at full brightness -> CIE xy (sRGB primaries, D65;
    conversion as in the Hue developer documentation)."""
    import colorsys
    r, g, b = (_srgb_to_lin(c) for c in colorsys.hsv_to_rgb((h % 360) / 360.0, max(0.0, min(1.0, s)), 1.0))
    X = r * 0.4124 + g * 0.3576 + b * 0.1805
    Y = r * 0.2126 + g * 0.7152 + b * 0.0722
    Z = r * 0.0193 + g * 0.1192 + b * 0.9505
    t = X + Y + Z
    return (0.3127, 0.3290) if t == 0 else (round(X / t, 4), round(Y / t, 4))


def xy_to_hs(x, y):
    """The reverse, for display (hue/saturation from xy, Y=1)."""
    import colorsys
    if y <= 0:
        return 0.0, 0.0
    X, Y = x / y, 1.0
    Z = (1 - x - y) / y
    r = X * 3.2406 - Y * 1.5372 - Z * 0.4986
    g = -X * 0.9689 + Y * 1.8758 + Z * 0.0415
    b = X * 0.0557 - Y * 0.2040 + Z * 1.0570
    m = max(r, g, b, 1e-9)
    r, g, b = (_lin_to_srgb(c / m) for c in (r, g, b))
    h, s, _ = colorsys.rgb_to_hsv(min(1, r), min(1, g), min(1, b))
    return round(h * 360, 1), round(s, 3)


def hue_devices():
    """Hue lights + switches in the same format as cmd_devices (empty if not set up)."""
    if not _hue_conf():
        return []
    rooms = _hue("GET", "room")["data"]
    devs = {d["id"]: d for d in _hue("GET", "device")["data"]}
    power = {p["owner"]["rid"]: p.get("power_state", {}).get("battery_level") for p in _hue("GET", "device_power")["data"]}
    room_of = {}
    for r in rooms:
        for c in r.get("children", []):
            room_of[c["rid"]] = r["metadata"]["name"].strip()
    # The bridge keeps reporting lights without power with their last state.
    lost = {z["owner"]["rid"] for z in _hue("GET", "zigbee_connectivity")["data"] if z.get("status") != "connected"}
    out = []
    for l in _hue("GET", "light")["data"]:
        owner = l["owner"]["rid"]
        dev = devs.get(owner, {})
        ct = l.get("color_temperature") or {}
        sch = ct.get("mirek_schema") or {}
        j = {"id": HUE_PREFIX + l["id"], "name": l["metadata"]["name"].strip(), "room": room_of.get(owner, ""),
             "model": (dev.get("product_data", {}).get("product_name") or "").strip(), "battery": None,
             "kind": "light", "on": bool(l["on"]["on"]), "source": "hue",
             "can_level": "dimming" in l, "can_temp": "color_temperature" in l, "can_color": "color" in l,
             "level": round(l["dimming"]["brightness"]) if "dimming" in l else None,
             "mode": "temperature" if ct.get("mirek_valid") else ("color" if "color" in l else None),
             "temp": round(1_000_000 / ct["mirek"]) if ct.get("mirek") else None,
             "temp_range": [round(1_000_000 / sch["mirek_maximum"]), round(1_000_000 / sch["mirek_minimum"])] if sch else None,
             "hue": None, "sat": None}
        if owner in lost:
            j["offline"] = True
        if "color" in l:
            j["hue"], j["sat"] = xy_to_hs(l["color"]["xy"]["x"], l["color"]["xy"]["y"])
        out.append(j)
    for dev in devs.values():
        if any(sv.get("rtype") == "button" for sv in dev.get("services", [])):
            out.append({"id": HUE_PREFIX + dev["id"], "name": dev["metadata"]["name"].strip(),
                        "room": room_of.get(dev["id"], ""), "model": (dev.get("product_data", {}).get("product_name") or "").strip(),
                        "battery": power.get(dev["id"]), "kind": "remote", "source": "hue"})
    return out


def hue_device(lid, action, argv):
    """Command for a Hue light (CLIP v2 PUT). A GET beforehand only where the current state is
    needed (toggle, color temperature limits)."""
    if action in ("on", "off"):
        _hue("PUT", f"light/{lid}", {"on": {"on": action == "on"}})
        return "ON" if action == "on" else "OFF"
    if action == "level":
        _hue("PUT", f"light/{lid}", {"on": {"on": True}, "dimming": {"brightness": max(1, min(100, int(argv[2])))}})
        return "OK"
    if action == "color":
        x, y = hs_to_xy(float(argv[2]), float(argv[3]))
        _hue("PUT", f"light/{lid}", {"on": {"on": True}, "color": {"xy": {"x": x, "y": y}}})
        return "OK"
    cur = _hue("GET", f"light/{lid}")["data"][0]
    if action == "toggle":
        new = not cur["on"]["on"]
        _hue("PUT", f"light/{lid}", {"on": {"on": new}})
        return "ON" if new else "OFF"
    if action == "temp":
        sch = cur["color_temperature"]["mirek_schema"]
        m = max(sch["mirek_minimum"], min(sch["mirek_maximum"], round(1_000_000 / int(argv[2]))))
        _hue("PUT", f"light/{lid}", {"on": {"on": True}, "color_temperature": {"mirek": m}})
        return "OK"
    return f"ERR: unknown action {action}"


def cmd_device(argv):
    if len(argv) < 2:
        return "ERR: device <id> <action> [args]"
    did, action = argv[0], argv[1]
    if did.startswith(HUE_PREFIX):
        try:
            return hue_device(did[len(HUE_PREFIX):], action, argv)
        except (IndexError, ValueError, KeyError) as e:
            return f"ERR: {e}"
        except Exception as e:
            return f"ERR: hue: {e}"
    # Measured: PATCH on the hub about 0.8 s, a GET before it about 0.2 s. So only ask where
    # the state is needed. PiDash (ranges) and the hub (capability) check the values.
    try:
        if did not in known:
            refresh()
        elif action == "toggle":
            refresh(2)
        kind = known.get(did, (None, None))[1]
        if not kind:
            return f"ERR: unknown device {did}"
        if action in ("on", "off", "toggle"):
            attrs = {"isOn": action == "on" or action == "toggle" and not device_on.get(did)}
        elif kind != "light":
            return f"ERR: {action} not supported on outlet"
        elif action == "level":
            attrs = {"lightLevel": max(1, min(100, int(argv[2])))}
        elif action == "temp":
            attrs = {"colorTemperature": int(argv[2])}
        elif action == "color":
            attrs = {"colorHue": float(argv[2]), "colorSaturation": float(argv[3])}
        else:
            return f"ERR: unknown action {action}"
        if "isOn" not in attrs and not device_on.get(did):
            attrs["isOn"] = True   # adjusting switches the light on
        patch(did, **attrs)
    except (IndexError, ValueError) as e:
        return f"ERR: {e}"
    except Exception as e:
        print(f"[hub] {did} {action}: {e}", flush=True)
        # The hub answered and does not want this: that is no outage.
        return f"ERR: refused: {e}" if getattr(e, "code", None) == 400 else f"ERR: hub: {e}"
    return "OK" if action not in ("on", "off", "toggle") else "ON" if attrs["isOn"] else "OFF"


# ------------------------------------------------------------------- Pairing
#
# DIRIGERA: IKEA does not document its API publicly. The flow follows the two common libraries
# (github.com/Leggin/dirigera hub/auth.py, github.com/lpgera/dirigera src/index.ts): OAuth with
# PKCE; the hub only hands out the key once someone has pressed the action button, until then
# the request fails. lpgera asks every second for 60 s.
#
# Hue: developers.meethue.com, "Hue API v2 – Getting started": POST https://<ip>/api
# {"devicetype": "app#instance"}; error 101 until the link button is pressed.
PAIR_SEC = 60
PAIR_EVERY = 1.0
FIND_SEC = 10     # how long the first answer may take
SCAN_SEC = 0.6


def _ikea_begin(call):
    verifier = secrets.token_urlsafe(96)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
    code = call("GET", "/v1/oauth/authorize?" + urllib.parse.urlencode({
        "audience": "homesmart.local", "response_type": "code",
        "code_challenge": challenge, "code_challenge_method": "S256"}))["code"]
    form = urllib.parse.urlencode({"code": code, "name": "PiDash", "grant_type": "authorization_code",
                                   "code_verifier": verifier})

    def ask():
        try:
            return call("POST", "/v1/oauth/token", form)["access_token"]
        except urllib.error.HTTPError:
            return None
    return ask


def _hue_begin(call):
    call("GET", "/api/config")["bridgeid"]   # otherwise it is not a bridge

    def ask():
        answer = call("POST", "/api", {"devicetype": "pidash#home"})
        if "success" in answer[0]:
            return json.dumps(answer)
        if answer[0]["error"]["type"] != 101:
            raise ValueError("the bridge refused")
        return None   # 101: button not pressed
    return ask


def _hubs():
    """Kind -> (directory, key file, port, first step)."""
    return {"ikea": (_cfg, "token", IKEA_PORT, _ikea_begin), "hue": (_hue_cfg, "app.json", HUE_PORT, _hue_begin)}


def _own_address():
    """Our own address in the home network; only connects, sends nothing."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.connect(("192.0.2.1", 9))
        return s.getsockname()[0]


def scan(port):
    """Who has this port open in our own /24? Unlike mDNS this needs no open firewall port;
    other networks can be reached by typing in the address."""
    def answers(ip):
        try:
            socket.create_connection((ip, port), SCAN_SEC).close()
            return ip
        except OSError:
            return None
    try:
        own = _own_address()
    except OSError:
        return []
    if not ipaddress.ip_address(own).is_private:
        return []
    hosts = [str(h) for h in ipaddress.ip_network(own + "/24", strict=False).hosts() if str(h) != own]
    with ThreadPoolExecutor(max_workers=64) as many:
        return [ip for ip in many.map(answers, hosts) if ip]


class PairError(Exception):
    pass


class Pairing:
    """One pairing attempt. state: searching -> press -> done | failed | cancelled.

    Every device has a thread of its own: one that interferes, hangs or answers nonsense only
    affects itself. PiDash accepts the key only from a device that has reported "button not
    pressed" before. A patient impostor can still get through, which is why the web interface
    shows the address at the end."""

    def __init__(self, kind, address=None):
        self.kind, self.typed, self.address = kind, address, None
        self.state, self.error, self.until = "searching", None, None
        self.lock, self.stop = Lock(), threading.Event()
        self.said = {}   # IP -> latest finding, see WORST

    # If pairing fails, the first finding in this list that any device has produced counts.
    WORST = ("button", "early", "unreachable", "certificate", "refused")

    def view(self):
        left = max(0, round(self.until - time.monotonic())) if self.state == "press" else None
        return {"hub": self.kind, "state": self.state, "error": self.error, "left": left, "address": self.address}

    def cancel(self):
        self._to("cancelled")
        self.stop.set()

    def _to(self, state, error=None):
        with self.lock:
            if self.state in ("searching", "press"):
                self.state, self.error = state, error

    def run(self):
        try:
            self._run()
        except PairError as e:
            self._to("failed", str(e))
        except Exception as e:
            print(f"[pair] {self.kind}: {type(e).__name__}", flush=True)   # no details: never a key
            self._to("failed", "refused")
        finally:
            self.stop.set()

    def _run(self):
        found = [self.typed] if self.typed else scan(_hubs()[self.kind][2])
        with tempfile.TemporaryDirectory(prefix="pidash-pair-", ignore_cleanup_errors=True) as tmp:
            asking = [threading.Thread(target=self._ask, args=(ip, pathlib.Path(tmp, ip)), daemon=True) for ip in found]
            for t in asking:
                t.start()
            give_up = time.monotonic() + FIND_SEC
            while not self.stop.is_set() and any(t.is_alive() for t in asking):
                if self.said and not self.until:
                    self.until = give_up = time.monotonic() + PAIR_SEC
                    self._to("press")
                if time.monotonic() >= give_up:
                    break
                self.stop.wait(0.05)
            if not self.said:
                raise PairError("unreachable" if self.typed else "not_found")
            raise PairError(min(self.said.values(), key=self.WORST.index))   # no effect after "done"

    def _ask(self, ip, cert):
        """Ask one device until it hands out the key or drops out."""
        _, _, port, begin = _hubs()[self.kind]
        try:
            ask = begin(lambda m, path, body=None: fetch(
                Pinned(cert), m, f"https://{ip}:{port}{path}", body, timeout=4))
        except Exception:
            return   # does not answer or is something else (router, printer)
        self.said[ip], waited = "button", False
        while not self.stop.is_set():
            try:
                secret = ask()
            except Exception as e:
                if _wrong_certificate(e):
                    self.said[ip] = "certificate"
                    return
                if not isinstance(e, OSError):
                    self.said[ip] = "refused"
                    return
                self.said[ip] = "unreachable"   # may come back
            else:
                if secret and not waited:
                    self.said[ip] = "early"
                    return
                if secret:
                    return self._save(ip, cert.read_text(), secret)
                self.said[ip], waited = "button", True
            self.stop.wait(PAIR_EVERY)

    def _save(self, ip, cert, secret):
        folder, name, _, _ = _hubs()[self.kind]
        with self.lock:
            if self.state not in ("searching", "press"):
                return
            if self.kind == "ikea" and not (folder / "groups.json").exists():
                write_private(folder / "groups.json", "{}\n")
            (folder / name).unlink(missing_ok=True)   # never the old key to the new address
            write_private(folder / "cert.sha256", cert)
            write_private(folder / "ip", ip + "\n")
            write_private(folder / name, secret + "\n")
            self.address, self.state = ip, "done"
        self.stop.set()
        print(f"[pair] {self.kind} connected: {ip}", flush=True)


def _wrong_certificate(e):
    return isinstance(e, WrongCertificate) or isinstance(getattr(e, "reason", None), WrongCertificate)


pairing = None


def cmd_setup(_):
    """What is paired, switched on or not."""
    return json.dumps({"ikea": bool(_ikea_files()), "hue": bool(_hue_files())})


def cmd_pair(argv):
    global pairing
    if not argv or argv[0] not in _hubs():
        return "ERR: pair <ikea|hue> [address]"
    if argv[0] not in enabled:
        return f"ERR: {argv[0]} is switched off"
    if len(argv) > 1:
        try:
            ok = ipaddress.IPv4Address(argv[1]).is_private
        except ValueError:
            ok = False
        if not ok:
            return "ERR: not an address in the home network"
    if pairing:
        pairing.cancel()
    pairing = Pairing(argv[0], argv[1] if len(argv) > 1 else None)
    threading.Thread(target=pairing.run, daemon=True).start()
    return "OK"


def cmd_pair_status(_):
    return json.dumps(pairing.view() if pairing else {"hub": None, "state": "idle", "error": None, "left": None, "address": None})


def cmd_pair_cancel(_):
    if pairing:
        pairing.cancel()
    return "OK"


def cmd_forget(argv):
    """Delete key, address and certificate. The groups stay, so that pairing the hub again does
    not mean setting up the Stream Deck again."""
    if not argv or argv[0] not in _hubs():
        return "ERR: forget <ikea|hue>"
    if pairing and pairing.kind == argv[0]:
        pairing.cancel()
    folder, name, _, _ = _hubs()[argv[0]]
    for f in (name, "ip", "cert.sha256"):
        (folder / f).unlink(missing_ok=True)
    last_list.pop(argv[0], None)
    if argv[0] == "ikea":
        forget_state()
    return "OK"


def forget_state():
    """The IKEA hub is gone: so are the lights and sensors known from it."""
    remember([])
    with motion_lock:
        motion_now.clear()
        last_motion.clear()


DISPATCH = {
    "group": cmd_group,
    "status": cmd_status,
    "motion": cmd_motion,
    "devices": cmd_devices,
    "device": cmd_device,
    "setup": cmd_setup,
    "pair": cmd_pair,
    "pair-status": cmd_pair_status,
    "pair-cancel": cmd_pair_cancel,
    "forget": cmd_forget,
}


def run(argv):
    """Run one command line for the hubs that it names."""
    if argv[:1] == ["hubs"]:
        if len(argv) < 3:
            return "ERR: hubs <ikea,hue> <command>"
        kinds, argv = argv[1].split(","), argv[2:]
    else:
        kinds = _hubs()
    if not argv:
        return "ERR: empty"
    cmd, *rest = argv
    if cmd not in DISPATCH:
        return f"ERR: unknown cmd {cmd}"
    enable(kinds)
    return DISPATCH[cmd](rest)


def handle(conn):
    try:
        data = b""
        while b"\n" not in data:
            chunk = conn.recv(4096)
            if not chunk:
                break
            data += chunk
        res = run(shlex.split(data.decode().strip()))
    except Exception as e:
        res = f"ERR: {e}"
    try:
        conn.sendall((res + "\n").encode())
    except Exception:
        pass
    finally:
        conn.close()


hub_lost = None   # last error; only changes are logged


def poll():
    """Fetch the state of lights and motion sensors. If the request fails or a sensor is
    missing, no motion counts as detected; the time of the last motion stays."""
    global hub_lost
    if not _ikea_conf():
        hub_lost = None
        return
    names, seen, error = set(), set(), None
    try:
        raw = hub.get("/devices")
        remember(raw)
        for d in raw:
            a = d.get("attributes") or {}
            if d.get("deviceType") == "occupancySensor":
                names.add((a.get("customName") or "").strip())
                if d.get("isReachable") is not False and a.get("isDetected"):
                    seen.add((a.get("customName") or "").strip())
    except Exception as e:
        error = str(e) or type(e).__name__
    if (error is None) != (hub_lost is None):
        print(f"[hub] unreachable: {error}" if error else "[hub] reachable again", flush=True)
    hub_lost = error
    with motion_lock:
        # Without IDs of our own, every sensor is named as in the hub.
        sensors = MOTION_SENSORS or {n: n for n in names | set(motion_now)}
        for aid, name in sensors.items():
            motion_now[aid] = name in seen
            if motion_now[aid]:
                last_motion[aid] = time.time()


def poll_loop():
    """MYGGSPRAY holds a detection long enough for an interval of 5 s."""
    while True:
        woken.clear()
        poll()
        if not woken.is_set():   # otherwise the hub was only switched on in the meantime
            polled.set()
        woken.wait(POLL_SEC)


def main():
    load_groups()
    if os.path.exists(SOCKET_PATH):
        os.unlink(SOCKET_PATH)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(SOCKET_PATH)
    os.chmod(SOCKET_PATH, 0o600)
    srv.listen(16)
    print(f"[init] {cmd_setup([])}, groups: {', '.join(GROUPS) or '-'}, socket {SOCKET_PATH}", flush=True)
    threading.Thread(target=poll_loop, daemon=True).start()
    while True:
        conn, _ = srv.accept()
        threading.Thread(target=handle, args=(conn,), daemon=True).start()


if __name__ == "__main__":
    main()
