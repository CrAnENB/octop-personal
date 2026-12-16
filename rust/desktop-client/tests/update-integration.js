// Integration test for src/updater.js without launching Electron.
// A fake `electron` module and a local HTTP server exercise version checks,
// Gitee-line host gating, downloads, progress, retries, checksum verification,
// cancellation, notifications and skip/later decisions.

"use strict";

const Module = require("node:module");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const crypto = require("node:crypto");
const http = require("node:http");

const handlers = new Map();
const broadcasts = [];
const notifications = [];
const shownFolders = [];
const windows = [{ isDestroyed: () => false, webContents: { send: (_ch, s) => broadcasts.push(s) } }];

const fakeElectron = {
  app: { getVersion: () => "1.11.0", on: () => {} },
  BrowserWindow: { getAllWindows: () => windows },
  Notification: class {
    constructor(options) { this.options = options; }
    on() {}
    show() { notifications.push(this.options); }
    static isSupported() { return true; }
  },
  ipcMain: { handle: (channel, fn) => handlers.set(channel, fn) },
  shell: { showItemInFolder: (p) => shownFolders.push(p) },
};

const originalLoad = Module._load;
Module._load = function patched(request) {
  if (request === "electron") return fakeElectron;
  return originalLoad.apply(this, arguments);
};

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "octop-updater-test-"));
const octopHome = path.join(tmp, "home");
const resourcesDir = path.join(tmp, "resources");
fs.mkdirSync(octopHome, { recursive: true });
fs.mkdirSync(resourcesDir, { recursive: true });
fs.writeFileSync(path.join(resourcesDir, "client-version.txt"), "1.10.0");

const PAYLOAD = crypto.randomBytes(192 * 1024);
const SHA = crypto.createHash("sha256").update(PAYLOAD).digest("hex");
const UPDATES_DIR = path.join(octopHome, "updates");
const FILE = path.join(UPDATES_DIR, "OctopDesktop-Personal-Setup-1.11.0-win64.exe");
let manifest = null;
let failureMode = ""; // "" | "500" | "midstream" | "slow" | "evil"

const server = http.createServer((req, res) => {
  const url = new URL(req.url, "http://127.0.0.1");
  if (url.pathname === "/update.json") {
    res.writeHead(200, { "Content-Type": "application/json", "Cache-Control": "no-store" });
    res.end(JSON.stringify(manifest));
    return;
  }
  if (url.pathname === "/redirect.exe") {
    res.writeHead(302, { Location: failureMode === "evil" ? "http://evil.example/pkg.exe" : "/pkg.exe" });
    res.end();
    return;
  }
  if (url.pathname !== "/pkg.exe") { res.writeHead(404); res.end(); return; }
  if (failureMode === "500") {
    failureMode = ""; // only the first attempt fails
    res.writeHead(500); res.end("nope");
    return;
  }
  const range = /^bytes=(\d+)-$/.exec(req.headers.range || "");
  const offset = range ? Number(range[1]) : 0;
  if (offset >= PAYLOAD.length) { res.writeHead(416); res.end(); return; }
  const body = PAYLOAD.subarray(offset);
  const headers = { "Content-Type": "application/octet-stream", "Content-Length": String(body.length) };
  if (range) headers["Content-Range"] = `bytes ${offset}-${PAYLOAD.length - 1}/${PAYLOAD.length}`;
  res.writeHead(range ? 206 : 200, headers);
  if (failureMode === "midstream") {
    failureMode = "";
    res.write(body.subarray(0, Math.floor(body.length / 3)));
    setTimeout(() => res.destroy(), 10);
    return;
  }
  if (failureMode === "slow") {
    const step = Math.ceil(body.length / 8);
    let sent = 0;
    const timer = setInterval(() => {
      if (sent >= body.length) { clearInterval(timer); res.end(); return; }
      res.write(body.subarray(sent, sent + step));
      sent += step;
    }, 50);
    req.on("close", () => clearInterval(timer));
    return;
  }
  res.end(body);
});

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let failures = 0;
let updater;

function check(cond, label) {
  if (!cond) {
    console.log("FAIL:", label, "state:", JSON.stringify(updater.publicState()));
    failures += 1;
  } else console.log("ok:", label);
}

/** Only accept a terminal phase that this scene actually broadcast. */
async function waitPhase(phases, mark, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const s = updater.publicState();
    if (phases.includes(s.phase) && broadcasts.slice(mark).some((b) => phases.includes(b.phase))) return s;
    await sleep(50);
  }
  return updater.publicState();
}

async function downloadScene(expect = "done") {
  await sleep(120); // let the previous download release its in-flight lock
  const mark = broadcasts.length;
  await handlers.get("octop:update-download")();
  const s = await waitPhase([expect, "error"], mark);
  return { s, trace: broadcasts.slice(mark) };
}

function resetPart() {
  if (fs.existsSync(UPDATES_DIR)) {
    for (const f of fs.readdirSync(UPDATES_DIR)) fs.rmSync(path.join(UPDATES_DIR, f), { force: true });
  }
}

async function main() {
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  const base = `http://127.0.0.1:${port}`;
  process.env.OCTOP_UPDATE_MANIFEST = `${base}/update.json`;
  process.env.OCTOP_UPDATE_ALLOW_HOSTS = "127.0.0.1";

  updater = require("../src/updater.js");
  updater.start({
    log: (msg) => { if (process.env.UPDATE_TEST_VERBOSE) console.log("  [log]", msg); },
    octopHome,
    resourcesDir,
    iconPath: "",
    isSmoke: false,
    isQuitting: () => false,
  });

  const setManifest = (extra = {}) => {
    manifest = {
      version: "1.11.0",
      notes: "- 新增更新检测\n- 修复若干问题",
      released_at: "2026-12-20",
      channel: "stable",
      name: "OctopDesktop-Personal-Setup-1.11.0-win64.exe",
      size: PAYLOAD.length,
      sha256: SHA,
      url: `${base}/redirect.exe`,
      ...extra,
    };
  };

  // 1. Check detects a newer version through the manifest line.
  setManifest();
  let s = await handlers.get("octop:update-check")(null, true);
  check(s.phase === "available" && s.version === "1.11.0" && s.current === "1.10.0", "check finds newer version");
  check(!s.silent && s.status.includes("新版本"), "manual check is not silent");

  // 2. Download through the allowed line with redirect, progress and notification.
  resetPart();
  notifications.length = 0;
  let scene = await downloadScene("done");
  check(scene.s.phase === "done", "download completes");
  check(scene.trace.some((b) => b.phase === "downloading" && b.progress > 0 && b.progress < 100), "progress reported mid-download");
  check(scene.trace.some((b) => b.phase === "verifying"), "checksum phase reported");
  check(scene.s.progress === 100 && scene.s.received === PAYLOAD.length, "final progress and byte count");
  check(fs.existsSync(FILE) && crypto.createHash("sha256").update(fs.readFileSync(FILE)).digest("hex") === SHA, "saved installer matches sha256");
  check(!fs.existsSync(`${FILE}.part`), ".part cleaned up");
  check(notifications.length === 1 && /1\.11\.0/.test(notifications[0].body), "completion notification sent");

  // 3. Already-downloaded installer is reused without a second notification.
  notifications.length = 0;
  scene = await downloadScene("done");
  check(scene.s.phase === "done" && notifications.length === 0, "existing valid installer reused without duplicate notice");

  // 4. Automatic retry on HTTP failure.
  fs.rmSync(FILE, { force: true });
  failureMode = "500";
  scene = await downloadScene("done");
  check(scene.s.phase === "done", "retry after HTTP 500 succeeds");
  check(scene.trace.some((b) => b.retryCount > 0), "retry status broadcast");

  // 5. Resume after a mid-stream break.
  fs.rmSync(FILE, { force: true });
  resetPart();
  failureMode = "midstream";
  scene = await downloadScene("done");
  check(scene.s.phase === "done", "resume after interrupted stream");
  check(scene.trace.some((b) => b.phase === "downloading" && b.received > 0), "resume progress reported");
  check(scene.trace.some((b) => b.retryCount > 0), "resume retried with Range");

  // 6. Bad checksum is rejected and never reported as done.
  fs.rmSync(FILE, { force: true });
  resetPart();
  setManifest({ sha256: "0".repeat(64) });
  await handlers.get("octop:update-check")(null, true);
  scene = await downloadScene("error");
  check(scene.s.phase === "error" && /校验/.test(scene.s.error), "checksum mismatch rejected");
  check(!fs.existsSync(`${FILE}.part`), "bad .part discarded");
  check(scene.s.canRetry === true, "retry available after failure");

  // 7. Redirect to a non-allowed host is blocked.
  setManifest();
  await handlers.get("octop:update-check")(null, true);
  resetPart();
  failureMode = "evil";
  scene = await downloadScene("error");
  check(scene.s.phase === "error" && /线路/.test(scene.s.error), "off-line redirect blocked");

  // 8. Cancel a slow download keeps the .part for a later resume.
  failureMode = "slow";
  resetPart();
  await sleep(120);
  await handlers.get("octop:update-download")();
  await sleep(160);
  const cancelMark = broadcasts.length;
  await handlers.get("octop:update-cancel")();
  s = await waitPhase(["canceled"], cancelMark, 4000);
  check(s.phase === "canceled", "cancel stops download");
  check(fs.existsSync(`${FILE}.part`), ".part kept for resume after cancel");

  // 9. Skip / later / manual override.
  setManifest();
  await handlers.get("octop:update-check")(null, true);
  await handlers.get("octop:update-action")(null, "skip");
  s = await handlers.get("octop:update-check")(null, false);
  check(s.phase === "up-to-date" && s.suppressed, "skipped version suppressed on automatic check");
  s = await handlers.get("octop:update-check")(null, true);
  check(s.phase === "available", "manual check overrides skip");
  await handlers.get("octop:update-action")(null, "later");
  s = await handlers.get("octop:update-check")(null, false);
  check(s.phase === "up-to-date" && s.suppressed, "later reminder suppresses prompt");

  // 10. Invalid manifest fails quietly with a friendly message.
  manifest = { version: "not-a-version" };
  s = await handlers.get("octop:update-check")(null, true);
  check(s.phase === "error" && /版本号无效/.test(s.error), "invalid manifest version rejected");

  updater.dispose();
  server.close();
  fs.rmSync(tmp, { recursive: true, force: true });
  console.log(failures ? `UPDATE_INTEGRATION_FAILURES=${failures}` : "UPDATE_INTEGRATION_OK");
  process.exit(failures ? 1 : 0);
}

main().catch((err) => {
  console.error("UPDATE_INTEGRATION_ERROR", err && err.stack ? err.stack : err);
  try { updater?.dispose(); } catch { /* ignore */ }
  try { server.close(); } catch { /* ignore */ }
  process.exit(1);
});
