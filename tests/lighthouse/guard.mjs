// Lighthouse check of every page in German and English, without a Rust build: a small server delivers
// web/ and recorded API answers (api.json), and Lighthouse measures with the installed Chrome.
//
// It only fails on values that do not depend on the speed of the machine: accessibility, best
// practices, SEO, layout shifts, amount of data, number of requests. The performance score is
// informational.
//
// api.json is made up (no real devices, places or addresses) and fills every list with more than ten rows.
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
const PAGES = {
  "/": { file: "index.html", cls: 0.05, kb: 300, req: 42 },
  // Three weights of the font: field names are medium, the rest regular and bold.
  "/login": { file: "login.html", cls: 0.05, kb: 140, req: 16 },
  // Loads settings/js/plugins.js too: the steps follow what is switched on.
  "/start": { file: "start.html", cls: 0.05, kb: 162, req: 43 },
  // All of them load settings/js/plugins.js (which features are off).
  ...Object.fromEntries([
    ["/home", 270, 64],
    ["/listen", 260, 67],
    ["/devices", 245, 57],
    ["/settings", 238, 72],
    ["/settings/prayer", 238, 65],
    ["/settings/calendars", 238, 65],
    ["/settings/speakers", 238, 65],
    ["/settings/screens", 238, 67], // also the medium font, for field names
    ["/settings/devices", 238, 65],
    ["/settings/features", 238, 65],
    ["/settings/appearance", 385, 78], // every font shows itself
    ["/settings/account", 238, 66],
    ["/settings/system", 255, 65],
    ["/settings/help", 238, 65],
  ].map(([p, kb, req]) => [p, { file: "settings/app.html", cls: 0.05, kb, req }])),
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

const LANGUAGES = ["en", "de"];
const TEXTS = Object.fromEntries(LANGUAGES.map((lang) => {
  const file = fs.readFileSync(path.join(STATIC, `settings/js/i18n/${lang}.js`), "utf8");
  return [lang, JSON.parse(file.slice(file.indexOf("{"), file.lastIndexOf("}") + 1))];
}));
/** Page with its texts filled in like the server does (src/i18n.rs); always in the browser's language. */
function filled(html, lang) {
  return html.replace(/\{\{([\w.-]+)((?: \w+=[^ }]+)*)\}\}/g, (_, key, values) => {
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
    .replace(/(<link rel="stylesheet" href="\/pages\/dashboard\/dashboard.css">\n)/, '$1<link data-font rel="stylesheet" href="/fonts/google-sans.css">\n')
    .replace("</head>", `${fonts.join("")}</head>`);
}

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
  if (/\.(html|webmanifest)$/.test(file)) body = filled(body.toString(), /^de/.test(req.headers["accept-language"]) ? "de" : "en");
  if (url === "/") body = withFreeFont(body);
  const type = TYPES[path.extname(file)] ?? "application/octet-stream";
  if (/html|css|javascript|svg|json/.test(type)) return send(200, type, zlib.gzipSync(body), { "content-encoding": "gzip" });
  send(200, type, body);
}

function lighthouse(url, lang) {
  return new Promise((done) => {
    const profile = fs.mkdtempSync(path.join(os.tmpdir(), "lighthouse-"));
    const p = spawn(process.execPath, [
      CLI,
      url,
      "--quiet",
      "--output=json",
      "--only-categories=performance,accessibility,best-practices,seo",
      "--skip-audits=screenshot-thumbnails,final-screenshot,bf-cache",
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
  if (report.runtimeError?.code) return { errors: [`${report.runtimeError.code}: ${report.runtimeError.message}`], info: "" };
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
  return { errors, info: `cls ${cls.toFixed(3)} · ${kb} KiB · ${net.length} requests · performance ${perf} (info)` };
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
const queue = Object.keys(PAGES).filter((p) => !wanted.length || wanted.includes(p))
  .flatMap((p) => LANGUAGES.flatMap((lang) => Array(RUNS).fill([p, lang])));
let failed = queue.length === 0;

// Two pages at a time: the checked values do not depend on the load.
await Promise.all([0, 1].map(async () => {
  while (queue.length) {
    const [page, lang] = queue.shift();
    const { errors, info } = check(await lighthouse(base + page, lang), PAGES[page]);
    console.log(`${errors.length ? "FAILED" : "ok    "} ${page} ${lang}  ${info}`);
    for (const e of errors) console.log(process.env.GITHUB_ACTIONS ? `::error title=Lighthouse ${page} ${lang}::${e}` : `       ${e}`);
    failed ||= errors.length > 0;
  }
}));
if (unknown.size) console.log("404 (missing in api.json or web/):", [...unknown].join(" "));
server.close();
snapweb.close();
process.exit(failed ? 1 : 0);
