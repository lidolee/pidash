// Tests for host.js: `deno test extensions/youtube/`. No imports needed.
import "./host.js";

const { normalizeHost } = globalThis.PidashHost;

function assert(cond, msg) {
  if (!cond) throw new Error(msg);
}

Deno.test("accepts IPv4, host names and ports", () => {
  for (const [input, want] of [
    ["192.168.1.20", "192.168.1.20"],
    ["  192.168.1.20/ ", "192.168.1.20"],
    ["PiDash.Home.LAN", "pidash.home.lan"],
    ["pidash", "pidash"],
    ["192.168.0.5:8080", "192.168.0.5:8080"],
  ]) {
    const r = normalizeHost(input);
    assert(r.ok && r.host === want, `${input} -> ${JSON.stringify(r)}`);
  }
});

Deno.test("rejects scheme, path, credentials and garbage", () => {
  for (const input of [
    "",
    "   ",
    "http://192.168.1.20",
    "192.168.1.20/api",
    "user@evil.com",
    "evil.com?x=1",
    "evil.com#x",
    "a b",
    "999.1.1.1",
    "1.2.3",
    "192.168.1.20:0",
    "192.168.1.20:70000",
    "192.168.1.20:abc",
    "-bad.example",
    "bad-.example",
    "a..b",
    "host_name",
    "[::1]",
  ]) {
    const r = normalizeHost(input);
    assert(!r.ok && typeof r.error === "string" && r.error.length > 0, `${input} should be rejected`);
  }
});
