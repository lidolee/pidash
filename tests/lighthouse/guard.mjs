// Lighthouse check of every page in every language, without a Rust build: a small server delivers
// web/ and recorded API answers (api.json), and Lighthouse measures with the installed Chrome.
//
// It fails on accessibility, best practices, SEO, layout shifts, amount of data, number of requests,
// and on a performance score below 100. Performance is the only value that depends on how busy the
// machine is, so a page below 100 is measured again at the end, alone (TRIES in all), and the last run counts.
//
// The network is the one PiDash is used in: a device at home, reached over the home network, never
// over a mobile network. Lighthouse's own figures for a wired or wireless home connection are used
// (NETWORK, the same as its desktop preset) instead of its default, a slow mobile connection. The
// phone pages keep the phone screen and the four times slower processor.
//
// api.json is made up (no real devices, places or addresses) and fills every list, the long ones with
// more than ten rows. tests/web/recorded-api.test.ts compares its fields with those of the server.
//
// Locally: npm ci --prefix tests/lighthouse && node tests/lighthouse/guard.mjs [page … | --serve]
//
// Looking for a layout shift that depends on timing:
//   LH_DELAY="/api/v1/devices=300 /api/=50"  answers whose address starts like this wait that many ms
//                                            (the first match counts)
//   LH_RUNS=20                               every page that often
//   LH_FLAGS="--throttling-method=devtools"  further switches for Lighthouse
import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";

const STATIC = path.resolve(import.meta.dirname, "../../web");
const API = JSON.parse(fs.readFileSync(path.join(import.meta.dirname, "api.json"), "utf8"));
const CLI = path.join(import.meta.dirname, "node_modules/lighthouse/cli/index.js");

// cls = allowed layout shift, kb = transfer (gzip) without /media, req = requests.
// kb about 10 % above the current state, req exactly the current state: a page that loads one more
// file shows up here. Raise a value deliberately and say what the page needs it for.
// The files are small on purpose (no build step); what only one page, step or rare state needs is
// loaded there with import(). cls: the wall display on a phone moves when a warning appears at the top,
// and /settings/screens (0.018) when the devices are known later than the screens.
// Measured like on a phone, or on a screen of the size that follows the address: the wall display
// has a layout of its own for each of the three.
const PAGES = {
  "/": { file: "index.html", cls: 0.05, kb: 300, req: 45 },
  // Asks for the background video as well.
  "/ 1920x1080": { cls: 0.05, kb: 300, req: 46 },
  "/ 1080x1920": { cls: 0.05, kb: 300, req: 46 },
  // Three weights of the font: field names are medium, the rest regular and bold.
  "/login": { file: "login.html", cls: 0.03, kb: 135, req: 18 },
  // Every step is a file of its own, loaded when it is opened.
  "/start": { file: "start.html", cls: 0.03, kb: 155, req: 30 },
  // All of them load settings/js/plugins.js (which features are off).
  // And settings/js/new-version.js (0.17.2): the app reloads by itself after an update.
  ...Object.fromEntries([
    ["/home", 240, 70],
    ["/listen", 230, 71], // 0.19.0: the tab "YouTube" (settings/js/youtube.js) and what plays on the screens
    ["/devices", 200, 60],
    ["/settings", 190, 62],
    ["/settings/prayer", 205, 61],
    ["/settings/calendars", 195, 58],
    ["/settings/speakers", 185, 58], // also modal.js: removing a player asks first
    ["/settings/screens", 210, 60], // also the medium font, for field names
    ["/settings/devices", 185, 54],
    ["/settings/features", 185, 56],
    ["/settings/appearance", 385, 73], // every font shows itself
    ["/settings/account", 195, 59],
    ["/settings/system", 185, 57],
    ["/settings/help", 205, 58],
  ].map(([p, kb, req]) => [p, { file: "settings/app.html", cls: 0.03, kb, req }])),
};
const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".css": "text/css",
  ".js": "text/javascript",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".woff2": "font/woff2",
  ".webmanifest": "application/manifest+json",
};

const LANGUAGES = fs.readdirSync(path.join(STATIC, "settings/js/i18n")).map((f) => path.basename(f, ".js"));
const TEXTS = Object.fromEntries(LANGUAGES.map((lang) => {
  const file = fs.readFileSync(path.join(STATIC, `settings/js/i18n/${lang}.js`), "utf8");
  return [lang, JSON.parse(file.slice(file.indexOf("{"), file.lastIndexOf("}") + 1))];
}));
/** Page with its texts filled in like the server does (src/i18n.rs), with every plugin on; always in the browser's language. */
function filled(html, lang) {
  return html.replace(/<!--without [^]*?<!--\/plugin-->/g, "").replace(/<!--\/?plugin[^>]*-->/g, "").replace(/\{\{([\w.-]+)((?: \w+=[^ }]+)*)\}\}/g, (_, key, values) => {
    if (key === "lang") return lang;
    let text = key.split(".").reduce((o, k) => o[k], TEXTS[lang]);
    for (const [, name, value] of values.matchAll(/(\w+)=(\S+)/g)) text = text.replaceAll(`{${name}}`, value);
    return text.replaceAll("&", "&amp;").replaceAll('"', "&quot;");
  });
}

/**
 * The wall display of a device without the commercial font Rleud, which is not in the repository:
 * the server names a free one instead (page_html in src/appearance.rs).
 */
function withFreeFont(html) {
  const fonts = ["Latin", "Arabic"].map((part) => `<link rel="preload" href="/fonts/GoogleSans-${part}.woff2" as="font" type="font/woff2" crossorigin>\n`);
  return html.replace(/<link rel="preload" href="\/fonts\/.*\n/g, "")
    .replace(/(<link rel="stylesheet" href="\/pages\/dashboard\/dashboard.css">\n)/, '<link data-font rel="stylesheet" href="/fonts/google-sans.css">\n$1')
    .replace("</head>", `${fonts.join("")}</head>`);
}

// Round trip 40 ms, 10 Mbit/s: lighthouse/core/config/constants.js, throttling.desktopDense4G.
const NETWORK = ["--throttling.rttMs=40", "--throttling.throughputKbps=10240"];
const TRIES = 3;

const DELAYS = (process.env.LH_DELAY ?? "").split(" ").filter(Boolean).map((d) => d.split("="));
const RUNS = Number(process.env.LH_RUNS) || 1;
const FLAGS = (process.env.LH_FLAGS ?? "").split(" ").filter(Boolean);

const unknown = new Set();

function serve(req, res) {
  const url = req.url.split("?")[0];
  const send = (status, type, body, head = {}) => res.writeHead(status, { "content-type": type, ...head }).end(body);
  const answer = API[req.url] ?? API[url];
  if (answer !== undefined) {
    const wait = Number(DELAYS.find(([start]) => req.url.startsWith(start))?.[1]) || 0;
    return void setTimeout(() => send(200, "application/json", JSON.stringify(answer)), wait);
  }
  if (url.endsWith("/events")) {
    res.writeHead(200, { "content-type": "text/event-stream" }).write(":\n\n"); // keep open
    return;
  }
  if (url.startsWith("/livetv/poster/")) return send(200, "image/svg+xml", '<svg xmlns="http://www.w3.org/2000/svg"/>');
  if (url.startsWith("/media/")) return res.writeHead(204).end(); // the video is not in the repository
  const file = path.join(STATIC, PAGES[url]?.file ?? path.normalize(url));
  if (!file.startsWith(STATIC + path.sep) || !fs.statSync(file, { throwIfNoEntry: false })?.isFile()) {
    unknown.add(url);
    return send(404, "text/plain", "");
  }
  let body = fs.readFileSync(file);
  if (/\.(html|webmanifest)$/.test(file)) body = filled(body.toString(), LANGUAGES.find((l) => req.headers["accept-language"]?.startsWith(l)) ?? "en");
  if (url === "/") body = withFreeFont(body);
  const type = TYPES[path.extname(file)] ?? "application/octet-stream";
  if (/html|css|javascript|svg|json/.test(type)) return send(200, type, zlib.gzipSync(body), { "content-encoding": "gzip" });
  send(200, type, body);
}

function lighthouse(url, lang, screen) {
  const [width, height] = screen?.split("x") ?? [];
  const form = screen
    ? ["--form-factor=desktop", "--screenEmulation.mobile=false", `--screenEmulation.width=${width}`, `--screenEmulation.height=${height}`, "--screenEmulation.deviceScaleFactor=1", "--throttling.cpuSlowdownMultiplier=1"]
    : [];
  return new Promise((done) => {
    const profile = fs.mkdtempSync(path.join(os.tmpdir(), "lighthouse-"));
    const p = spawn(process.execPath, [
      CLI,
      url,
      "--quiet",
      "--output=json",
      "--only-categories=performance,accessibility,best-practices,seo",
      "--skip-audits=screenshot-thumbnails,final-screenshot,bf-cache",
      ...[...NETWORK, ...form].filter((flag) => !FLAGS.some((own) => own.split("=")[0] === flag.split("=")[0])), // LH_FLAGS wins
      ...FLAGS,
      `--chrome-flags=--headless=new --no-sandbox --user-data-dir=${profile} --accept-lang=${lang}`,
    ], { stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, LIGHTHOUSE_ERROR_REPORTING: "false" } });
    let out = "", err = "";
    p.stdout.on("data", (d) => out += d);
    p.stderr.on("data", (d) => err += d);
    p.on("close", () => {
      fs.rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
      try {
        done(JSON.parse(out));
      } catch {
        done({ runtimeError: { code: "no report", message: err.slice(-800) } });
      }
    });
  });
}

function check(report, budget) {
  if (report.runtimeError?.code) return { errors: [`${report.runtimeError.code}: ${report.runtimeError.message}`], slow: false, info: "" };
  const { audits, categories } = report;
  const errors = [];
  for (const id of ["accessibility", "best-practices", "seo"]) {
    if (categories[id].score === 1) continue;
    const failed = categories[id].auditRefs
      .filter((r) => r.weight > 0 && audits[r.id].score !== null && audits[r.id].score < 1)
      .map((r) => `${r.id} (${audits[r.id].title})`);
    errors.push(`${id} ${Math.round(categories[id].score * 100)}: ${failed.join(", ")}`);
  }
  const cls = audits["cumulative-layout-shift"].numericValue;
  const net = audits["network-requests"].details.items
    .filter((r) => !r.url.startsWith("data:") && !new URL(r.url).pathname.startsWith("/media/"));
  const kb = Math.round(net.reduce((sum, r) => sum + (r.transferSize || 0), 0) / 1024);
  if (cls > budget.cls) {
    const moved = (audits["layout-shifts"]?.details?.items ?? [])
      .map((i) => `${i.score.toFixed(3)} ${i.node?.selector} ${JSON.stringify(i.node?.boundingRect)}`);
    errors.push(`layout shift ${cls.toFixed(3)} > ${budget.cls}: ${moved.join(" | ")}`);
  }
  if (kb > budget.kb) errors.push(`transfer ${kb} KiB > ${budget.kb}`);
  if (net.length > budget.req) errors.push(`requests ${net.length} > ${budget.req}`);
  const perf = Math.round(categories.performance.score * 100);
  const foreign = net.filter((r) => new URL(r.url).hostname !== "localhost").map((r) => r.url);
  if (foreign.length) errors.push(`external requests: ${foreign.join(" ")}`);
  const slow = perf < 100;
  if (slow) {
    const times = ["first-contentful-paint", "largest-contentful-paint", "total-blocking-time", "speed-index"]
      .map((id) => `${id} ${audits[id].displayValue}`);
    errors.push(`performance ${perf}: ${times.join(", ")}`);
  }
  // A run on a busy machine says nothing about the rest either: on the wall display, how much moves depends
  // on when things arrive. So it is measured again, and every value counts from the last run.
  return { errors, slow, info: `cls ${cls.toFixed(3)} · ${kb} KiB · ${net.length} requests · performance ${perf}` };
}

const server = http.createServer(serve);
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));
const base = `http://localhost:${server.address().port}`;
// The audio server (Snapweb), which the wall display probes before loading it. If the port is taken, one is already running.
const snapweb = http.createServer((_req, res) => res.writeHead(200, { "content-type": "text/html" }).end("<!doctype html><title>Snapweb</title>"));
await new Promise((ready) => snapweb.once("error", ready).listen(1780, "127.0.0.1", ready));
const wanted = process.argv.slice(2);
if (wanted[0] === "--serve") { // only the server, for viewing in a browser
  console.log(base);
  await new Promise(() => {});
}
const queue = Object.keys(PAGES).filter((p) => !wanted.length || wanted.includes(p.split(" ")[0]))
  .flatMap((p) => LANGUAGES.flatMap((lang) => Array(RUNS).fill([p, lang])));
let failed = queue.length === 0;

/** Measures a page and says what came out; `false` = the machine was too busy, and `again` allows another run. */
async function measure([page, lang], again) {
  const [address, screen] = page.split(" ");
  const { errors, slow, info } = check(await lighthouse(base + address, lang, screen), PAGES[page]);
  if (slow && again) return false;
  console.log(`${errors.length ? "FAILED" : "ok    "} ${page} ${lang}  ${info}`);
  for (const e of errors) console.log(process.env.GITHUB_ACTIONS ? `::error title=Lighthouse ${page} ${lang}::${e}` : `       ${e}`);
  failed ||= errors.length > 0;
  return true;
}

// Two pages at a time; what was slow then is measured again at the end, one by one.
const slow = [];
await Promise.all([0, 1].map(async () => {
  while (queue.length) {
    const job = queue.shift();
    if (!(await measure(job, true))) slow.push(job);
  }
}));
for (const job of slow) {
  for (let run = 2; run <= TRIES && !(await measure(job, run < TRIES)); run++);
}
if (unknown.size) console.log("404 (missing in api.json or web/):", [...unknown].join(" "));
server.close();
snapweb.close();
process.exit(failed ? 1 : 0);
