#!/usr/bin/env python3
"""Test for packaging/libexec/dirigera-daemon.py with a fake hub.

  python3 tests/packaging/test-dirigera-daemon.py        # exit 0 = all passed
"""
import base64
import contextlib
import hashlib
import http.server
import importlib.util
import io
import json
import os
import pathlib
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.parse

SCRIPT = pathlib.Path(__file__).resolve().parents[2] / "packaging/libexec/dirigera-daemon.py"
CONF = {"groups": {"ceiling": ["Ceiling left", "Ceiling right"], "shelf": ["Shelf"]}, "motion": {"hallway": "Hallway sensor"}}


class Hub:
    raw = []

    refuse = set()
    sent = []

    def get(self, _path):
        if self.raw is None:
            raise OSError("hub offline")
        return self.raw

    def patch(self, route, data):
        did = route.rsplit("/", 1)[1]
        if did in self.refuse:
            raise OSError("refused")
        # Measured on the real hub: one of the two alone is "400 Bad Request".
        if len({"colorHue", "colorSaturation"} & set(data[0]["attributes"])) == 1:
            raise urllib.error.HTTPError(route, 400, "Bad Request", None, None)
        self.sent.append((did, data[0]["attributes"]))


def load():
    """A device that already had the IKEA hub before pairing moved into the web interface."""
    home = tempfile.TemporaryDirectory()
    cfg = pathlib.Path(home.name, ".config/dirigera")
    cfg.mkdir(parents=True)
    (cfg / "token").write_text("x")
    (cfg / "ip").write_text("192.0.2.1")
    (cfg / "groups.json").write_text(json.dumps(CONF))
    os.environ["HOME"] = home.name
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("daemon", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    mod.load_groups()
    mod.hub = Hub()
    mod.enabled = frozenset(mod._hubs())   # as if PiDash had already named both
    return mod, home


daemon, _home = load()


def dev(did, kind, room=None, **kw):
    top = {k: kw.pop(k) for k in ("relationId", "isReachable", "lastSeen") if k in kw}
    return {"id": did, "deviceType": kind, "attributes": kw, "room": {"name": room} if room else None, **top}


def devices(*raw):
    Hub.raw = list(raw)
    return json.loads(daemon.cmd_devices(None))


class Tls(unittest.TestCase):
    """Real TLS against local servers with different certificates."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def set(self, **values):
        for k, v in values.items():
            self.addCleanup(setattr, daemon, k, getattr(daemon, k))
            setattr(daemon, k, v)

    def certificate(self, name):
        pem = pathlib.Path(self.dir.name, name + ".pem")
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes",
                        "-days", "2", "-subj", "/CN=" + name, "-keyout", pem, "-out", str(pem) + ".crt"],
                       check=True, capture_output=True)
        return str(pem) + ".crt", pem

    def serve(self, name, answer):
        """`answer(method, path, body, headers) -> (status, JSON[, headers])`; returns the port and TLS context."""
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(*self.certificate(name))

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
                status, reply, *more = answer(self.command, self.path, body, self.headers)
                self.send_response(status)
                for name, value in (more[0] if more else {}).items():
                    self.send_header(name, value)
                self.end_headers()
                self.wfile.write(json.dumps(reply).encode())

            do_POST = do_GET

            def log_message(self, *_):
                pass

        srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
        srv.handle_error = lambda *_: None
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        self.addCleanup(srv.server_close)
        self.addCleanup(srv.shutdown)
        return srv.server_address[1], ctx


class Certificates(Tls):
    def test_key_is_only_sent_to_the_remembered_device(self):
        seen, stolen = [], []

        def note(where):
            return lambda _m, _p, _b, h: (where.append(h.get("hue-application-key")), (200, {"data": []}))[1]
        real, _ = self.serve("bridge", note(seen))
        fake, _ = self.serve("attacker", note(stolen))
        cfg = pathlib.Path(self.dir.name)
        self.set(_hue_cfg=cfg)
        (cfg / "app.json").write_text('[{"success": {"username": "s3cret"}}]')
        (cfg / "ip").write_text(f"127.0.0.1:{real}")
        for _ in range(2):
            self.assertEqual(daemon._hue("GET", "device"), {"data": []})
        self.assertEqual(seen, ["s3cret"] * 2)
        self.assertEqual((cfg / "cert.sha256").stat().st_mode & 0o777, 0o600)
        (cfg / "ip").write_text(f"127.0.0.1:{fake}")
        with self.assertRaises(OSError):
            daemon._hue("GET", "device")
        self.assertEqual(stolen, [], "nothing sent")

    def test_key_follows_no_redirect(self):
        asked = []

        class Elsewhere(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                asked.append(self.headers.get("Authorization"))
                self.send_response(200)
                self.end_headers()

            def log_message(self, *_):
                pass

        # Plain http: there the check of the certificate would not stop the key.
        with http.server.HTTPServer(("127.0.0.1", 0), Elsewhere) as other:
            threading.Thread(target=other.serve_forever, daemon=True).start()
            there = {"Location": f"http://127.0.0.1:{other.server_address[1]}/"}
            port, _ = self.serve("hub", lambda *_: (302, {}, there))
            ctx = daemon.Pinned(pathlib.Path(self.dir.name, "cert.sha256"))
            with self.assertRaises(urllib.error.HTTPError) as refused:
                daemon.fetch(ctx, "GET", f"https://127.0.0.1:{port}/", headers={"Authorization": "Bearer s3cret"})
            refused.exception.close()
            other.shutdown()
        self.assertEqual((refused.exception.code, asked), (302, []))


class Pair(Tls):
    """Pairing with fake hubs, in a home without devices."""

    def setUp(self):
        super().setUp()
        cfg = pathlib.Path(self.dir.name, "config")
        self.set(_cfg=cfg / "dirigera", _hue_cfg=cfg / "hue", hub=daemon.Hub(), PAIR_EVERY=0.02, pairing=None,
                 scan=lambda _port: self.found)
        self.found = ["127.0.0.1"]
        self.pressed = threading.Event()
        self.asked = threading.Event()
        self.log = io.StringIO()
        out = contextlib.redirect_stdout(self.log)
        out.__enter__()
        self.addCleanup(out.__exit__, None, None, None)

    def dirigera(self):
        def answer(method, path, body, headers):
            if path.startswith("/v1/oauth/authorize"):
                q = urllib.parse.parse_qs(urllib.parse.urlparse(path).query)
                self.challenge = q["code_challenge"][0]
                return 200, {"code": "c0de"}
            if path == "/v1/oauth/token":
                self.asked.set()
                if not self.pressed.is_set():
                    return 403, {"error": "not pressed"}
                form = {k: v[0] for k, v in urllib.parse.parse_qs(body).items()}
                digest = hashlib.sha256(form["code_verifier"].encode()).digest()
                self.assertEqual(base64.urlsafe_b64encode(digest).rstrip(b"=").decode(), self.challenge)
                self.assertEqual((form["code"], form["grant_type"]), ("c0de", "authorization_code"))
                return 200, {"access_token": "hub-s3cret"}
            if headers.get("Authorization") != "Bearer hub-s3cret":
                return 401, {}
            return 200, [{"id": "l", "deviceType": "light", "attributes": {"customName": "Lamp"}, "room": {"name": "Den"}}]
        port, ctx = self.serve("dirigera", answer)
        self.set(IKEA_PORT=port)
        return ctx

    def bridge(self):
        def answer(method, path, body, headers):
            if path == "/api/config":
                return 200, {"bridgeid": "001788FFFE000000"}
            if path == "/api":
                self.asked.set()
                if not self.pressed.is_set():
                    return 200, [{"error": {"type": 101, "description": "link button not pressed"}}]
                return 200, [{"success": {"username": "hue-s3cret"}}]
            return (200, {"data": []}) if headers.get("hue-application-key") == "hue-s3cret" else (403, {})
        port, ctx = self.serve("hue", answer)
        self.set(HUE_PORT=port)
        return ctx

    def status(self, *want):
        end = time.monotonic() + 10
        while (st := json.loads(daemon.cmd_pair_status([])))["state"] not in want:
            self.assertLess(time.monotonic(), end, st)
            time.sleep(0.01)
        return st

    def files(self):
        return sorted(str(f.relative_to(self.dir.name)) for f in pathlib.Path(self.dir.name, "config").rglob("*") if f.is_file())

    def test_quiet_without_a_hub(self):
        daemon.poll()
        self.assertEqual(daemon.cmd_devices([]), "[]")
        self.assertEqual(json.loads(daemon.cmd_setup([])), {"ikea": False, "hue": False})
        self.assertEqual(json.loads(daemon.cmd_pair_status([]))["state"], "idle")
        self.assertEqual((self.log.getvalue(), self.files()), ("", []))

    def test_pair_and_remove_ikea(self):
        self.dirigera()
        self.assertEqual(daemon.cmd_pair(["ikea"]), "OK")
        self.assertEqual(self.status("press")["error"], None)
        self.assertTrue(self.asked.wait(5))
        self.assertEqual(self.files(), [], "nothing is stored before the button is pressed")
        self.pressed.set()
        self.status("done")
        names = ["cert.sha256", "groups.json", "ip", "token"]
        self.assertEqual(self.files(), ["config/dirigera/" + n for n in names])
        for n in names:
            self.assertEqual((daemon._cfg / n).stat().st_mode & 0o777, 0o600, n)
        lamp, = json.loads(daemon.cmd_devices([]))
        self.assertEqual((lamp["name"], lamp["room"]), ("Lamp", "Den"))
        self.assertNotIn("s3cret", self.log.getvalue() + daemon.cmd_pair_status([]) + daemon.cmd_setup([]))
        daemon.GROUPS, old = {}, daemon.GROUPS
        self.addCleanup(setattr, daemon, "GROUPS", old)
        daemon.load_groups()
        self.assertEqual(daemon.GROUPS, {}, "a new home starts without groups")
        self.assertEqual(daemon.cmd_forget(["ikea"]), "OK")
        self.assertEqual(self.files(), ["config/dirigera/groups.json"])
        self.assertEqual(daemon.cmd_devices([]), "[]")

    def test_pair_hue_with_a_typed_address(self):
        self.bridge()
        self.found = []
        self.assertEqual(daemon.cmd_pair(["hue", "127.0.0.1"]), "OK")
        self.status("press")
        self.assertTrue(self.asked.wait(5))
        time.sleep(0.1)
        self.pressed.set()
        self.assertEqual(self.status("done")["address"], "127.0.0.1")
        self.assertEqual(json.loads(daemon.cmd_setup([])), {"ikea": False, "hue": True})
        self.assertEqual(daemon.cmd_devices([]), "[]")
        self.assertEqual(daemon.hue_devices(), [])
        self.assertNotIn("s3cret", self.log.getvalue())

    def test_button_not_pressed(self):
        self.set(PAIR_SEC=0.2)
        for kind, start in (("ikea", self.dirigera), ("hue", self.bridge)):
            start()
            daemon.cmd_pair([kind])
            self.assertEqual(self.status("failed")["error"], "button")
        self.assertEqual(self.files(), [])

    def test_different_certificate_aborts(self):
        for kind, start in (("ikea", self.dirigera), ("hue", self.bridge)):
            self.asked.clear()
            self.pressed.clear()
            ctx = start()
            daemon.cmd_pair([kind])
            self.assertTrue(self.asked.wait(5))
            ctx.load_cert_chain(*self.certificate("attacker"))
            self.assertEqual(self.status("failed", "done"),
                             {"hub": kind, "state": "failed", "error": "certificate", "left": None, "address": None})
        self.assertEqual(self.files(), [])

    def test_key_without_a_button_press_is_refused(self):
        self.pressed.set()   # both hand out the key right away
        for kind, start in (("ikea", self.dirigera), ("hue", self.bridge)):
            start()
            daemon.cmd_pair([kind])
            self.assertEqual(self.status("failed", "done")["error"], "early")
        self.assertEqual(self.files(), [])

    def test_rogue_devices_do_not_block_the_real_bridge(self):
        self.bridge()
        real = daemon.fetch
        bad = {"127.0.0.2": lambda: [{"success": {"username": "evil"}}], "127.0.0.3": lambda: [{"error": {"type": 7}}],
               "127.0.0.4": list, "127.0.0.5": dict, "127.0.0.6": lambda: json.loads("<html>"),
               "127.0.0.7": lambda: [[]], "127.0.0.8": lambda: time.sleep(30)}   # the last one hangs

        def fetch(ctx, method, url, body=None, headers=None, timeout=10):
            answer = bad.get(urllib.parse.urlparse(url).hostname)
            if not answer:
                return real(ctx, method, url, body, headers, timeout)
            return {"bridgeid": "X"} if method == "GET" else answer()
        self.set(fetch=fetch)
        self.found = [*bad, "127.0.0.1"]
        daemon.cmd_pair(["hue"])
        self.assertTrue(self.asked.wait(5))
        time.sleep(0.2)
        self.assertEqual(self.status("press", "failed", "done")["state"], "press")
        self.pressed.set()
        self.assertEqual(self.status("done", "failed")["address"], "127.0.0.1")
        self.assertIn("hue-s3cret", (daemon._hue_cfg / "app.json").read_text())

    def test_cancel(self):
        self.dirigera()
        daemon.cmd_pair(["ikea"])
        self.assertTrue(self.asked.wait(5))
        daemon.cmd_pair_cancel([])
        self.pressed.set()
        time.sleep(0.2)
        self.assertEqual(self.status("cancelled")["error"], None)
        self.assertEqual(self.files(), [])

    def test_nothing_found(self):
        self.found = []
        daemon.cmd_pair(["ikea"])
        self.assertEqual(self.status("failed")["error"], "not_found")
        with socket.create_server(("127.0.0.1", 0)) as s:
            self.set(HUE_PORT=s.getsockname()[1])
        daemon.cmd_pair(["hue", "127.0.0.1"])
        self.assertEqual(self.status("failed")["error"], "unreachable")

    def test_other_device_on_the_port_is_not_a_hub(self):
        port, _ = self.serve("printer", lambda *_: (200, {"hello": 1}))
        self.set(HUE_PORT=port, IKEA_PORT=port)
        for kind in ("ikea", "hue"):
            daemon.cmd_pair([kind])
            self.assertEqual(self.status("failed")["error"], "not_found")

    def test_only_addresses_in_the_home_network(self):
        for bad in ("8.8.8.8", "hub.example", "::1", "192.168.1.1/24"):
            self.assertTrue(daemon.cmd_pair(["ikea", bad]).startswith("ERR"), bad)
        self.assertTrue(daemon.cmd_pair(["zigbee"]).startswith("ERR"))
        self.assertTrue(daemon.cmd_forget([]).startswith("ERR"))



class Service(unittest.TestCase):
    """The whole service in a home without a hub."""

    def test_starts_without_a_hub_and_stays_quiet(self):
        with tempfile.TemporaryDirectory() as home:
            path = pathlib.Path(home, "s.sock")
            code = (f"import runpy, sys; sys.dont_write_bytecode = True; m = runpy.run_path({str(SCRIPT)!r}); "
                    f"g = m['main'].__globals__; g['SOCKET_PATH'] = {str(path)!r}; g['POLL_SEC'] = 0.05; m['main']()")
            p = subprocess.Popen([sys.executable, "-c", code], env={"HOME": home, "PATH": os.environ["PATH"]},
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
            try:
                end = time.monotonic() + 10
                while not path.exists() and time.monotonic() < end:
                    time.sleep(0.02)
                time.sleep(0.4)
                with socket.socket(socket.AF_UNIX) as s:
                    s.connect(str(path))
                    s.sendall(b"devices\n")
                    self.assertEqual(s.recv(100), b"[]\n")
                self.assertIsNone(p.poll(), "keeps running")
            finally:
                p.terminate()
                out = p.communicate(timeout=10)[0]
            self.assertEqual(len(out.splitlines()), 1, out)
            self.assertEqual(list(pathlib.Path(home).rglob("*.json")), [])


class Switches(unittest.TestCase):
    """Which hubs the service talks to: a real service, two paired hubs that only count calls."""

    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home, self.calls = pathlib.Path(home.name), {"ikea": 0, "hue": 0}
        ports = {kind: self.listen(kind) for kind in self.calls}
        for file, text in {"dirigera/ip": "127.0.0.1", "dirigera/token": "x", "dirigera/groups.json": json.dumps(CONF),
                           "hue/ip": "127.0.0.1", "hue/app.json": '[{"success": {"username": "x"}}]'}.items():
            path = self.home / ".config" / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.socket = self.home / "s.sock"
        code = (f"import runpy, sys; sys.dont_write_bytecode = True; m = runpy.run_path({str(SCRIPT)!r}); "
                f"g = m['main'].__globals__; g['SOCKET_PATH'] = {str(self.socket)!r}; g['POLL_SEC'] = 0.05; "
                f"g['IKEA_PORT'] = {ports['ikea']}; g['HUE_PORT'] = {ports['hue']}; m['main']()")
        p = subprocess.Popen([sys.executable, "-c", code], env={"HOME": home.name, "PATH": os.environ["PATH"]},
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.addCleanup(p.wait, 10)
        self.addCleanup(p.terminate)
        end = time.monotonic() + 10
        while not self.socket.exists() and time.monotonic() < end:
            time.sleep(0.02)

    def listen(self, kind):
        srv = socket.create_server(("127.0.0.1", 0))

        def count():
            with contextlib.suppress(OSError):
                while True:
                    srv.accept()[0].close()
                    self.calls[kind] += 1
        threading.Thread(target=count, daemon=True).start()
        self.addCleanup(srv.close)
        return srv.getsockname()[1]

    def ask(self, line):
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(str(self.socket))
            s.sendall(line.encode() + b"\n")
            return s.makefile().readline().strip()

    def called(self, line):
        """The hubs that are called because of `line` or in the background afterwards."""
        self.ask(line)
        time.sleep(0.2)   # what is still running from the command before
        self.calls.update(ikea=0, hue=0)
        self.ask(line)
        time.sleep(0.3)
        return {kind for kind, n in self.calls.items() if n}

    def test_talks_only_to_the_hubs_that_are_named(self):
        time.sleep(0.3)
        self.assertEqual(self.calls, {"ikea": 0, "hue": 0}, "nothing was named yet")
        self.assertEqual(self.ask("nonsense"), "ERR: unknown cmd nonsense")
        self.assertEqual(self.called("hubs hue devices"), {"hue"})
        self.assertEqual(self.called("hubs ikea device hue_1 on"), {"ikea"}, "only polled")
        self.assertEqual(self.called("hubs hue,later device l_1 on"), set())
        self.assertEqual(self.called("hubs hue group ceiling on"), set())
        self.assertEqual(json.loads(self.ask("hubs hue setup")), {"ikea": True, "hue": True}, "paired all the same")
        self.assertEqual(self.ask("hubs hue pair ikea"), "ERR: ikea is switched off")
        self.assertTrue(self.ask("hubs hue").startswith("ERR"))

    def test_pidash_from_before_the_switches_uses_every_hub(self):
        self.assertEqual(self.called("device hue_1 on"), {"ikea", "hue"})
        self.assertEqual(self.called("hubs hue setup"), set(), "until a newer one names them")


class Enable(unittest.TestCase):
    def test_first_command_after_switching_on_knows_the_devices(self):
        Hub.raw, Hub.sent[:], Hub.refuse = [dev("p_1", "outlet", customName="Shelf", isOn=True)], [], set()
        daemon.enable(["hue"])
        self.assertEqual(daemon.known, {})
        loop, poll = threading.Thread(target=daemon.poll_loop, daemon=True), daemon.poll
        loop.start()
        try:
            self.assertEqual(json.loads(daemon.run(["hubs", "ikea,hue", "status"]))["shelf"], "ON")
            daemon.enable(["hue"])
            self.assertEqual(daemon.run(["hubs", "ikea,hue", "group", "shelf", "off"]), "OFF")
        finally:
            daemon.poll = sys.exit   # ends the loop
            daemon.woken.set()
            loop.join(10)
            daemon.poll = poll
            daemon.enable(daemon._hubs())
            daemon.polled.set()

    def test_switching_off_ends_pairing(self):
        daemon.pairing = daemon.Pairing("ikea")
        try:
            daemon.enable(["hue"])
            self.assertEqual(daemon.pairing.state, "cancelled")
        finally:
            daemon.pairing = None
            daemon.enable(daemon._hubs())
            daemon.polled.set()


class Climate(unittest.TestCase):
    def one(self, *raw):
        out = devices(*raw)
        self.assertEqual(len(out), 1, out)
        return out[0]

    def test_single_device(self):
        self.assertEqual(
            self.one(dev("a_1", "environmentSensor", "Office", customName="Climate", model="TIMMERFLOTTE",
                         batteryPercentage=90, currentTemperature=21.5, currentRH=45, isReachable=True,
                         lastSeen="2026-12-22T10:00:00.000Z")),
            {"id": "a_1", "name": "Climate", "room": "Office", "model": "TIMMERFLOTTE", "battery": 90,
             "kind": "sensor", "sensor": "climate", "temp_c": 21.5, "humidity": 45,
             "last_seen": "2026-12-22T10:00:00.000Z"})

    def test_two_endpoints_become_one_entry(self):
        t = dev("a_1", "temperatureSensor", "Office", customName="Climate", currentTemperature=21.5,
                lastSeen="2026-12-22T10:00:00.000Z")
        h = dev("a_2", "humiditySensor", currentRH=45, batteryPercentage=80, lastSeen="2026-12-22T10:05:00.000Z")
        for order in ((t, h), (h, t)):
            d = self.one(*order)
            self.assertEqual((d["id"], d["name"], d["room"], d["temp_c"], d["humidity"], d["battery"], d["last_seen"]),
                             ("a_1", "Climate", "Office", 21.5, 45, 80, "2026-12-22T10:05:00.000Z"))

    def test_relation_id_joins_different_ids(self):
        d = self.one(dev("x_1", "environmentSensor", currentTemperature=20.0, relationId="r"),
                     dev("y_1", "environmentSensor", "Office", currentRH=50, relationId="r"))
        self.assertEqual((d["temp_c"], d["humidity"], d["room"]), (20.0, 50, "Office"))

    def test_null_hides_no_value(self):
        d = self.one(dev("a_1", "environmentSensor", currentTemperature=20.0, currentRH=None),
                     dev("a_2", "environmentSensor", currentTemperature=None, currentRH=0))
        self.assertEqual((d["temp_c"], d["humidity"]), (20.0, 0))

    def test_unreachable_has_no_values(self):
        d = self.one(dev("a_1", "environmentSensor", "Office", currentTemperature=20.0, isReachable=False,
                         lastSeen="2026-12-22T10:00:00.000Z"),
                     dev("a_2", "environmentSensor", currentRH=50, isReachable=True))
        self.assertEqual((d["temp_c"], d["humidity"], d["room"], d["last_seen"]), (None, 50, "Office", None))

    def test_two_sensors_stay_two(self):
        out = devices(dev("a_1", "environmentSensor", "A", currentTemperature=20.0),
                      dev("b_1", "environmentSensor", "B", currentTemperature=22.0))
        self.assertEqual([(d["room"], d["temp_c"]) for d in out], [("A", 20.0), ("B", 22.0)])

    def test_other_devices_stay_as_they_are(self):
        out = devices(dev("m_1", "occupancySensor", "A", isDetected=True, currentTemperature=30),
                      dev("m_3", "lightSensor", illuminance=7),
                      dev("p_1", "outlet", "A", isOn=True), dev("p_2", "electricalSensor", currentActivePower=3.5),
                      dev("g_1", "gateway"))
        self.assertEqual([(d["id"], d.get("sensor"), d.get("lux"), d.get("power_w")) for d in out],
                         [("m_1", "motion", 7, None), ("p_1", None, None, 3.5)])

    def test_light_without_color_only_offers_brightness(self):
        caps = {"canReceive": ["isOn", "lightLevel", "colorHue", "colorSaturation", "colorTemperature"]}
        lamps = [dev(i, "light", "A", customName="Ceiling light", model=m, isOn=True)
                 for i, m in (("l_1", "STOFTMOLN ceiling/wall lamp WW37"), ("l_2", "ORMANAS LED Strip"))]
        out = devices(*({**d, "capabilities": caps} for d in lamps))
        self.assertEqual([(d["can_level"], d["can_temp"], d["can_color"]) for d in out],
                         [(True, False, False), (True, True, True)])

    def test_silent_hue_bridge_does_not_delay_ikea(self):
        release = threading.Event()
        self.assertLess(daemon.HUE_WAIT, 3, "how long PiDash waits")
        real, wait = daemon.hue_devices, daemon.HUE_WAIT
        daemon.hue_devices, daemon.HUE_WAIT = lambda: release.wait(20) and [], 0.05
        try:
            for _ in range(6):   # even when all Hue requests already hang
                start = time.monotonic()
                self.assertEqual(self.one(dev("a_1", "environmentSensor", currentTemperature=20.0))["temp_c"], 20.0)
                self.assertLess(time.monotonic() - start, 1)
        finally:
            daemon.hue_devices, daemon.HUE_WAIT = real, wait
            release.set()


class OneHubGone(unittest.TestCase):
    """Both hubs are paired and one of them does not answer."""

    def setUp(self):
        for name, value in (("_hue_conf", lambda: ("192.0.2.2", "x")), ("hue_devices", self.hue), ("GONE_SEC", 0), ("last_list", {})):
            self.addCleanup(setattr, daemon, name, getattr(daemon, name))
            setattr(daemon, name, value)
        self.bridge = [{"id": "hue_1", "kind": "light", "on": True, "source": "hue"}]

    def hue(self):
        if self.bridge is None:
            raise OSError("bridge offline")
        return self.bridge

    def test_the_lamps_of_the_other_hub_stay_usable(self):
        lamp, air = dev("l_1", "light", isOn=True), dev("k_1", "environmentSensor", currentTemperature=20.0)
        self.assertEqual([d.get("offline") for d in devices(lamp, air)], [None] * 3)
        Hub.raw = None
        out = json.loads(daemon.cmd_devices([]))
        self.assertEqual([(d["id"], d.get("offline")) for d in out], [("l_1", True), ("k_1", True), ("hue_1", None)])
        self.assertIsNone(out[1]["temp_c"], "an old reading must not look like a new one")
        self.bridge = None
        out = devices(lamp)
        self.assertEqual([(d["id"], d.get("offline")) for d in out], [("l_1", None), ("hue_1", True)])

    def test_a_short_dropout_changes_nothing(self):
        daemon.GONE_SEC = 15
        before = devices(dev("l_1", "light", isOn=True))
        Hub.raw = None
        self.assertEqual(json.loads(daemon.cmd_devices([])), before)

    def test_a_hanging_ikea_hub_does_not_hold_up_hue(self):
        release = threading.Event()
        self.addCleanup(release.set)
        for name, value in (("ikea_devices", lambda: release.wait(20) and []), ("HUE_WAIT", 0.1)):
            self.addCleanup(setattr, daemon, name, getattr(daemon, name))
            setattr(daemon, name, value)
        self.assertEqual([d["id"] for d in json.loads(daemon.cmd_devices([]))], ["hue_1"])

    def test_no_answer_from_any_hub_is_an_error(self):
        Hub.raw = self.bridge = None
        with self.assertRaises(OSError):
            daemon.cmd_devices([])


class Offline(unittest.TestCase):
    def test_only_devices_without_a_connection_are_offline(self):
        out = devices(dev("l_1", "light", isOn=True, isReachable=False), dev("l_2", "light", isOn=True, isReachable=True),
                      dev("d_1", "openCloseSensor", isOpen=False, isReachable=False), dev("p_1", "outlet", isOn=True),
                      dev("k_1", "environmentSensor", currentTemperature=20.0, isReachable=False),
                      dev("r_1", "lightController", isReachable=False))
        self.assertEqual([d["id"] for d in out if d.get("offline")], ["l_1", "d_1", "k_1"])


class Commands(unittest.TestCase):
    def setUp(self):
        Hub.refuse, Hub.sent[:] = set(), []
        daemon.commanded.clear()
        daemon.device_level.clear()
        daemon.device_on.clear()

    def hub(self, *raw):
        Hub.raw = list(raw)
        daemon.remember(Hub.raw)

    def test_group_reports_only_what_was_switched(self):
        plug = lambda **kw: dev("p_1", "outlet", customName="Shelf ", isOn=False, **kw)
        self.hub(plug())
        self.assertEqual(daemon.cmd_group(["shelf", "on"]), "ON")
        self.assertEqual(Hub.sent, [("p_1", {"isOn": True})])
        Hub.refuse = {"p_1"}
        self.assertTrue(daemon.cmd_group(["shelf", "on"]).startswith("ERR"))
        Hub.refuse = set()
        self.hub(plug(isReachable=False))
        self.assertTrue(daemon.cmd_group(["shelf", "on"]).startswith("ERR"), "no power")
        self.hub()
        self.assertTrue(daemon.cmd_group(["shelf", "on"]).startswith("ERR"), "renamed")
        # One of two lights responds: the group is on.
        self.hub(dev("a", "light", customName="Ceiling left", isOn=False), dev("b", "light", customName="Ceiling right"))
        Hub.refuse = {"b"}
        self.assertEqual(daemon.cmd_group(["ceiling", "toggle"]), "ON")

    def test_dimming_starts_from_the_real_value(self):
        self.hub(dev("a", "light", customName="Ceiling left", isOn=False, lightLevel=20),
                 dev("b", "light", customName="Ceiling right", isOn=True, lightLevel=80))
        daemon.cmd_group(["ceiling", "dim-by", "10"])
        daemon.remember(Hub.raw)   # the hub still reports the old value for a moment
        daemon.cmd_group(["ceiling", "dim-by", "5"])
        self.assertEqual([a["lightLevel"] for d, a in Hub.sent if d == "b" and "lightLevel" in a], [90, 95])

    def test_a_color_is_one_request(self):
        self.hub(dev("a", "light", isOn=True), dev("b", "light", isOn=False))
        color = {"colorHue": 30.0, "colorSaturation": 0.5}
        self.assertEqual(daemon.cmd_device(["a", "color", "30", "0.5"]), "OK")
        self.assertEqual(Hub.sent, [("a", color)])
        Hub.sent.clear()
        self.assertEqual(daemon.cmd_device(["b", "color", "30", "0.5"]), "OK")
        self.assertEqual(Hub.sent, [("b", color), ("b", {"isOn": True})], "adjusting switches it on")

    def test_a_refused_value_is_no_outage(self):
        self.hub(dev("a", "light", isOn=True))
        real = daemon.requests_for
        self.addCleanup(setattr, daemon, "requests_for", real)
        daemon.requests_for = lambda attrs: [{k: v} for k, v in attrs.items()]
        self.assertTrue(daemon.cmd_device(["a", "color", "30", "0.5"]).startswith("ERR: refused: "))
        Hub.refuse = {"a"}
        self.assertTrue(daemon.cmd_device(["a", "on"]).startswith("ERR: hub: "))

    def test_motion_does_not_stick_during_an_outage(self):
        hallway = lambda: json.loads(daemon.cmd_motion([]))["sensors"]["hallway"]
        Hub.raw = [dev("m", "occupancySensor", customName="Hallway sensor ", isDetected=True)]
        daemon.poll()
        self.assertTrue(hallway()["detected"])
        Hub.raw = None
        daemon.poll()
        self.assertFalse(hallway()["detected"])
        self.assertIsNotNone(hallway()["last_motion"])


if __name__ == "__main__":
    unittest.main()
