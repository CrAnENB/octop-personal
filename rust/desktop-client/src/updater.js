// Octop personal desktop client — non-intrusive in-app update checker.
//
// The shell owns update detection because it needs Node networking, file IO,
// timers and native notifications; the dashboard stays a plain local web UI
// and talks to the shell through the `octopUpdater` bridge in preload.js.
//
// Release metadata is a small JSON manifest served from the public GitHub repo
// (raw.githubusercontent.com). The installer itself is fetched from a GitHub
// Release asset when the user explicitly clicks "update"; redirects to the
// exact set of official GitHub/Gitee hosts are allowed, anything else is
// rejected so a tampered manifest cannot redirect downloads.

"use strict";

const { app, BrowserWindow, Notification, ipcMain, shell } = require("electron");
const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");
const http = require("node:http");
const https = require("node:https");

const STARTUP_CHECK_DELAY_MS = 8000;
const CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;
const RESUME_CHECK_AFTER_SHOW_MS = 2 * 60 * 60 * 1000;
const MANIFEST_TIMEOUT_MS = 8000;
const DOWNLOAD_TIMEOUT_MS = 30000;
const MAX_REDIRECTS = 5;
const MAX_RETRIES = 3;
const REMIND_LATER_MS = 24 * 60 * 60 * 1000;
const EMIT_INTERVAL_MS = 180;
const USER_AGENT = "Octop-Desktop-Updater";
// Hard ceiling for a single installer download, independent of the (untrusted)
// manifest. Prevents an allowlisted-but-compromised host from filling the disk.
const MAX_DOWNLOAD_BYTES = 512 * 1024 * 1024;

// Default release source is the real public GitHub repository. The manifest is
// served from the `personal` branch root of CrAnENB/octop-personal, and installers
// are published as GitHub Release assets. OCTOP_UPDATE_MANIFEST still overrides
// the manifest URL in full; the Gitee env vars below remain as a custom-source
// option but are no longer the default.
const GITHUB_RAW_ORIGIN = (process.env.OCTOP_UPDATE_GITHUB_RAW_ORIGIN || "https://raw.githubusercontent.com").replace(/\/+$/, "");
const GITHUB_OWNER = "CrAnENB";
const GITHUB_REPO = "octop-personal";
const GITHUB_BRANCH = "personal";
const DEFAULT_MANIFEST = `${GITHUB_RAW_ORIGIN}/${GITHUB_OWNER}/${GITHUB_REPO}/${GITHUB_BRANCH}/update.json`;

// Legacy placeholder repo, kept only to detect an explicitly unconfigured source.
const PLACEHOLDER_OWNER = "octop-personal";
const PLACEHOLDER_REPO = "octop-personal-releases";
const GITEE_ORIGIN = (process.env.OCTOP_UPDATE_GITEE_ORIGIN || "https://gitee.com").replace(/\/+$/, "");
const GITEE_OWNER = process.env.OCTOP_UPDATE_GITEE_OWNER || PLACEHOLDER_OWNER;
const GITEE_REPO = process.env.OCTOP_UPDATE_GITEE_REPO || PLACEHOLDER_REPO;
const GITEE_BRANCH = process.env.OCTOP_UPDATE_GITEE_BRANCH || "main";

function allowedExtraHosts() {
  return new Set(
    (process.env.OCTOP_UPDATE_ALLOW_HOSTS || "")
      .split(/[,\s]+/)
      .map((h) => h.trim().toLowerCase())
      .filter(Boolean),
  );
}

// Official download hosts, matched by exact equality only (no wildcard suffix
// matching, so a look-alike domain can never pass the whitelist).
const GITHUB_HOSTS = new Set([
  "github.com",
  "raw.githubusercontent.com",
  "objects.githubusercontent.com",
  "release-assets.githubusercontent.com",
  "api.github.com",
]);

/** Gitee subdomains plus the exact set of official GitHub download hosts. */
function isAllowedHost(host) {
  const h = String(host || "").toLowerCase();
  if (h === "gitee.com" || h.endsWith(".gitee.com")) return true;
  if (GITHUB_HOSTS.has(h)) return true;
  return allowedExtraHosts().has(h);
}

function isHttpsAllowed(url) {
  return url.protocol === "https:" || (url.protocol === "http:" && allowedExtraHosts().has(url.hostname.toLowerCase()));
}

/* --------------------------------------------------------------------------
   Semantic version comparison (pure, exported for tests)
   -------------------------------------------------------------------------- */

function parseVersion(raw) {
  const text = String(raw ?? "").trim().replace(/^v/i, "");
  // Build metadata (+...) is ignored by SemVer; only -pre is significant.
  const m = /^(\d+)\.(\d+)(?:\.(\d+))?(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/.exec(text);
  if (!m) return null;
  return {
    nums: [Number(m[1]), Number(m[2]), Number(m[3] || 0)],
    pre: m[4] ? m[4].split(/[.-]/).filter(Boolean) : [],
  };
}

/** Returns 1 / 0 / -1, or null when either side is not a valid version. */
function compareVersions(a, b) {
  const pa = parseVersion(a);
  const pb = parseVersion(b);
  if (!pa || !pb) return null;
  for (let i = 0; i < 3; i += 1) {
    if (pa.nums[i] !== pb.nums[i]) return pa.nums[i] > pb.nums[i] ? 1 : -1;
  }
  if (!pa.pre.length && !pb.pre.length) return 0;
  if (!pa.pre.length) return 1; // 1.11.0 > 1.11.0-beta.1
  if (!pb.pre.length) return -1;
  const len = Math.max(pa.pre.length, pb.pre.length);
  for (let i = 0; i < len; i += 1) {
    const x = pa.pre[i];
    const y = pb.pre[i];
    if (x === undefined) return -1;
    if (y === undefined) return 1;
    if (x === y) continue;
    const xn = /^\d+$/.test(x);
    const yn = /^\d+$/.test(y);
    if (xn && yn) return Number(x) > Number(y) ? 1 : -1;
    if (xn !== yn) return xn ? -1 : 1; // numeric identifiers rank lower
    return x > y ? 1 : -1;
  }
  return 0;
}

/* --------------------------------------------------------------------------
   Runtime state
   -------------------------------------------------------------------------- */

let ctx = null; // { log, octopHome, resourcesDir, iconPath, isSmoke }
let timer = null;
let startupTimer = null;
let active = null; // { req, res, stream, canceled }
let downloadInFlight = false; // guard independent of phase, which check() may rewrite
let lastShowCheck = 0;
let notifiedFor = "";

const state = {
  phase: "idle", // idle | checking | up-to-date | available | downloading | verifying | done | error | canceled
  current: "",
  latest: null, // { version, notes, releasedAt, channel, artifact }
  hasUpdate: false,
  progress: 0,
  received: 0,
  total: 0,
  speed: 0,
  error: "",
  filePath: "",
  checkedAt: 0,
  silent: false,
  retryCount: 0,
  skippedVersion: "",
  reminderUntil: 0,
  suppressed: false,
};

function statePath() {
  return path.join(ctx.octopHome, "update-state.json");
}

function loadPersisted() {
  try {
    const raw = JSON.parse(fs.readFileSync(statePath(), "utf8"));
    state.skippedVersion = typeof raw.skippedVersion === "string" ? raw.skippedVersion : "";
    state.reminderUntil = Number(raw.reminderUntil) || 0;
    state.checkedAt = Number(raw.checkedAt) || 0;
    lastShowCheck = Number(raw.lastShowCheck) || 0;
  } catch {
    // First run or unreadable state: start clean.
  }
}

function persist() {
  try {
    fs.mkdirSync(ctx.octopHome, { recursive: true });
    fs.writeFileSync(
      statePath(),
      JSON.stringify({
        skippedVersion: state.skippedVersion,
        reminderUntil: state.reminderUntil,
        checkedAt: state.checkedAt,
        lastShowCheck,
      }),
      "utf8",
    );
  } catch (err) {
    ctx.log?.(`update state persist failed: ${err}`);
  }
}

function currentVersion() {
  try {
    const v = fs.readFileSync(path.join(ctx.resourcesDir, "client-version.txt"), "utf8").trim();
    if (parseVersion(v)) return v;
  } catch { /* fall through */ }
  try {
    return app.getVersion();
  } catch {
    return "0.0.0";
  }
}

function statusText() {
  switch (state.phase) {
    case "checking": return "正在检查更新…";
    case "up-to-date": return "当前已是最新版本";
    case "available": return "发现新版本，可自行选择是否更新";
    case "downloading": return state.retryCount ? `下载中断，正在重试（第 ${state.retryCount} 次）…` : "正在下载安装包…";
    case "verifying": return "正在校验安装包…";
    case "done": return "下载完成，安装包已保存到本机";
    case "canceled": return "下载已取消，可稍后继续";
    case "error": return state.error || "更新失败";
    default: return "尚未检查更新";
  }
}

function publicState() {
  return {
    phase: state.phase,
    status: statusText(),
    current: state.current,
    version: state.latest ? state.latest.version : "",
    notes: state.latest ? state.latest.notes : "",
    releasedAt: state.latest ? state.latest.releasedAt : "",
    channel: state.latest ? state.latest.channel : "stable",
    artifactName: state.latest && state.latest.artifact ? state.latest.artifact.name : "",
    hasUpdate: state.hasUpdate,
    progress: Math.round(state.progress),
    received: state.received,
    total: state.total,
    speed: Math.round(state.speed),
    error: state.error,
    filePath: state.filePath,
    checkedAt: state.checkedAt,
    silent: state.silent,
    suppressed: state.suppressed,
    retryCount: state.retryCount,
    canRetry: state.latest && ["error", "canceled"].includes(state.phase),
    intervalHours: CHECK_INTERVAL_MS / 3600000,
    manifest: manifestUrl(),
    sourceConfigured: updateSourceConfigured(),
  };
}

function broadcast() {
  const snapshot = publicState();
  for (const win of BrowserWindow.getAllWindows()) {
    if (!win.isDestroyed()) win.webContents.send("octop:update-state", snapshot);
  }
  return snapshot;
}

function setState(patch) {
  Object.assign(state, patch);
  broadcast();
}

function giteeSourceExplicit() {
  return Boolean(
    process.env.OCTOP_UPDATE_GITEE_ORIGIN ||
      process.env.OCTOP_UPDATE_GITEE_OWNER ||
      process.env.OCTOP_UPDATE_GITEE_REPO ||
      process.env.OCTOP_UPDATE_GITEE_BRANCH,
  );
}

function giteeManifestUrl() {
  const origin = String(process.env.OCTOP_UPDATE_GITEE_ORIGIN || GITEE_ORIGIN).replace(/\/+$/, "");
  const owner = process.env.OCTOP_UPDATE_GITEE_OWNER || GITEE_OWNER;
  const repo = process.env.OCTOP_UPDATE_GITEE_REPO || GITEE_REPO;
  const branch = process.env.OCTOP_UPDATE_GITEE_BRANCH || GITEE_BRANCH;
  return `${origin}/${owner}/${repo}/raw/${branch}/update.json`;
}

function manifestUrl() {
  const override = (process.env.OCTOP_UPDATE_MANIFEST || "").trim();
  if (override) return override;
  // Gitee env vars still work as an explicit custom source, but are no longer
  // the default; with no env at all we use the real GitHub raw manifest.
  if (giteeSourceExplicit()) return giteeManifestUrl();
  return DEFAULT_MANIFEST;
}

/**
 * The default GitHub source is a real, configured repository. Only an explicit
 * request to use the old placeholder owner/repo (without a manifest override)
 * is treated as "not configured" — kept for tests and custom-source safety.
 */
function updateSourceConfigured() {
  if ((process.env.OCTOP_UPDATE_MANIFEST || "").trim()) return true;
  if (!giteeSourceExplicit()) return true;
  const owner = process.env.OCTOP_UPDATE_GITEE_OWNER || PLACEHOLDER_OWNER;
  const repo = process.env.OCTOP_UPDATE_GITEE_REPO || PLACEHOLDER_REPO;
  return owner !== PLACEHOLDER_OWNER || repo !== PLACEHOLDER_REPO;
}
const UPDATE_NOT_CONFIGURED =
  "更新源尚未配置：请设置 OCTOP_UPDATE_MANIFEST 指向真实 update.json，或设置 OCTOP_UPDATE_GITEE_OWNER / OCTOP_UPDATE_GITEE_REPO 指向你的发布仓库";

/* --------------------------------------------------------------------------
   HTTP with host allowlist checks and redirect following
   -------------------------------------------------------------------------- */

function requestRaw(urlString, opts = {}, redirects = 0) {
  return new Promise((resolve, reject) => {
    let u;
    try {
      u = new URL(urlString);
    } catch {
      reject(new Error("下载地址格式无效"));
      return;
    }
    if (!isAllowedHost(u.hostname)) {
      reject(new Error(`下载线路不在允许范围：${u.hostname}`));
      return;
    }
    if (!isHttpsAllowed(u)) {
      reject(new Error(`该线路必须使用 HTTPS：${u.hostname}`));
      return;
    }
    const lib = u.protocol === "https:" ? https : http;
    const headers = { "User-Agent": USER_AGENT, Accept: "*/*", ...(opts.headers || {}) };
    let req;
    try {
      req = lib.request(u, { method: "GET", headers, timeout: opts.timeoutMs || MANIFEST_TIMEOUT_MS }, (res) => {
        const code = res.statusCode || 0;
        if ([301, 302, 303, 307, 308].includes(code) && res.headers.location) {
          res.resume();
          if (redirects >= MAX_REDIRECTS) {
            reject(new Error("下载线路重定向次数过多"));
            return;
          }
          let next;
          try {
            next = new URL(res.headers.location, u).toString();
          } catch {
            reject(new Error("下载线路重定向地址无效"));
            return;
          }
          resolve(requestRaw(next, opts, redirects + 1));
          return;
        }
        resolve({ res, url: u, status: code });
      });
    } catch (err) {
      reject(err);
      return;
    }
    opts.onRequest?.(req);
    req.setTimeout(opts.timeoutMs || MANIFEST_TIMEOUT_MS, () => req.destroy(new Error("请求超时")));
    req.on("error", reject);
    req.end();
  });
}

async function fetchManifest() {
  const { res, status } = await requestRaw(manifestUrl(), {
    headers: { Accept: "application/json", "Cache-Control": "no-cache" },
    timeoutMs: MANIFEST_TIMEOUT_MS,
  });
  try {
    if (status !== 200) throw new Error(`版本清单返回 HTTP ${status}`);
    const chunks = [];
    let size = 0;
    for await (const chunk of res) {
      size += chunk.length;
      if (size > 256 * 1024) throw new Error("版本清单过大");
      chunks.push(chunk);
    }
    const data = JSON.parse(Buffer.concat(chunks).toString("utf8"));
    if (!data || typeof data !== "object") throw new Error("版本清单格式无效");
    if (!parseVersion(data.version)) throw new Error("版本清单中的版本号无效");
    return normalizeManifest(data);
  } finally {
    res.destroy();
  }
}

/** Sanitize a manifest-supplied filename so it stays a plain file name inside
 *  the updates directory: strip path separators/reserved chars, and rewrite
 *  dot-only names and Windows reserved device names. */
function sanitizeArtifactName(raw) {
  let name = String(raw || "OctopDesktop-Personal-Setup.exe").replace(/[\\/:*?"<>|]/g, "_");
  if (!name.trim()) name = "OctopDesktop-Personal-Setup.exe";
  if (/^(\.+|CON|PRN|AUX|NUL|COM\d|LPT\d)$/i.test(name)) name = `_${name}`;
  return name;
}

/** Accepts both the detailed artifacts form and a flat manifest. */
function normalizeManifest(data) {
  const channel = String(data.channel || "stable");
  const artifact =
    (data.artifacts && (data.artifacts["win-x64"] || data.artifacts.win64)) ||
    (data.version
      ? {
          name: data.name || `OctopDesktop-Personal-Setup-${data.version}-win64.exe`,
          urls: [data.url, data.gitee_url, data.download_url].filter(Boolean),
          size: Number(data.size) || 0,
          sha256: data.sha256 || "",
        }
      : null);
  const urls = Array.isArray(artifact?.urls)
    ? artifact.urls
    : artifact?.url
      ? [artifact.url]
      : [];
  // A downloadable update must be integrity-checkable. If the manifest omits
  // sha256 (or supplies a malformed digest), verifyFile() would have nothing
  // to check and a tampered installer could be accepted. Reject such a
  // manifest up front — but only when it actually advertises a download URL.
  // A check-only manifest with no URLs cannot be downloaded anyway, so it is
  // allowed through for version discovery (download already fails with
  // "没有可用的下载线路"). verifyFile() enforces sha256 independently.
  const artifactSha = typeof artifact?.sha256 === "string" ? artifact.sha256.trim().toLowerCase() : "";
  if (urls.length > 0 && !/^[0-9a-f]{64}$/.test(artifactSha)) {
    throw new Error("版本清单缺少有效的 SHA-256 校验和");
  }
  return {
    version: String(data.version).replace(/^v/i, ""),
    notes: typeof data.notes === "string" ? data.notes.slice(0, 4000) : "",
    releasedAt: typeof data.released_at === "string" ? data.released_at : "",
    channel,
    artifact: artifact
      ? {
          name: sanitizeArtifactName(artifact.name),
          urls: urls.filter((u) => typeof u === "string").slice(0, 6),
          size: Number(artifact.size) || 0,
          sha256: artifactSha,
        }
      : null,
  };
}

/* --------------------------------------------------------------------------
   Update check
   -------------------------------------------------------------------------- */

async function check(manual = false) {
  if (!ctx || ctx.isSmoke) return publicState();
  if (downloadInFlight || ["downloading", "verifying"].includes(state.phase)) return publicState();
  state.silent = !manual;
  state.suppressed = false;
  setState({ phase: "checking", error: "" });
  if (!updateSourceConfigured()) {
    ctx.log?.("update check skipped: placeholder source configured via env (set OCTOP_UPDATE_MANIFEST)");
    if (!manual) {
      setState({ phase: "up-to-date", error: "", hasUpdate: false });
      return publicState();
    }
    setState({ phase: "error", error: UPDATE_NOT_CONFIGURED, hasUpdate: false });
    return publicState();
  }
  try {
    const info = await fetchManifest();
    const cmp = compareVersions(info.version, state.current);
    if (cmp === null) throw new Error("无法比较版本号");
    state.checkedAt = Date.now();
    persist();
    const newer = cmp > 0;
    const skip = !manual && (state.skippedVersion === info.version || state.reminderUntil > Date.now());
    setState({
      latest: info,
      hasUpdate: newer,
      phase: newer ? (skip ? "up-to-date" : "available") : "up-to-date",
      suppressed: Boolean(newer && skip),
      error: "",
      progress: 0,
      received: 0,
      total: 0,
      speed: 0,
      retryCount: 0,
    });
    ctx.log?.(`update check manual=${manual} current=${state.current} latest=${info.version} newer=${newer} suppressed=${state.suppressed}`);
    return publicState();
  } catch (err) {
    const message = friendlyError(err);
    ctx.log?.(`update check failed: ${message}`);
    setState({ phase: "error", error: message, hasUpdate: false });
    return publicState();
  }
}

function friendlyError(err) {
  const raw = err && err.message ? err.message : String(err);
  if (/超时|timeout|ETIMEDOUT/i.test(raw)) return "连接更新源超时，请检查网络后重试";
  if (/ENOTFOUND|EAI_AGAIN|ECONNREFUSED|ECONNRESET/i.test(raw)) return "无法连接更新源，请检查网络后重试";
  if (/不在允许范围|必须使用 HTTPS|重定向/.test(raw)) return `下载线路不安全，已阻止：${raw}`;
  return raw.slice(0, 200);
}

/* --------------------------------------------------------------------------
   Download through the allowlisted release line
   -------------------------------------------------------------------------- */

function updateDir() {
  const dir = path.join(ctx.octopHome, "updates");
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

function targetPath(artifact) {
  return path.join(updateDir(), artifact.name);
}

function partPath(artifact) {
  return `${targetPath(artifact)}.part`;
}

async function sha256File(file) {
  const hash = crypto.createHash("sha256");
  for await (const chunk of fs.createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

async function verifyFile(file, artifact) {
  if (artifact.size && fs.statSync(file).size !== artifact.size) {
    throw new Error("安装包大小与版本清单不一致，已丢弃");
  }
  // sha256 is mandatory: normalizeManifest() rejects manifests without one,
  // and this guard keeps direct callers safe too. Never accept an unverified
  // installer.
  if (!/^[0-9a-f]{64}$/.test(String(artifact.sha256 || ""))) {
    throw new Error("安装包校验未通过（缺少 SHA-256），已丢弃");
  }
  const digest = await sha256File(file);
  if (digest !== artifact.sha256) throw new Error("安装包校验未通过（SHA-256 不匹配），已丢弃");
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function emitProgress(received, total, samples, force = false) {
  const now = Date.now();
  samples.push({ t: now, bytes: received });
  while (samples.length > 2 && now - samples[0].t > 2000) samples.shift();
  const first = samples[0];
  const speed = samples.length > 1 && now > first.t ? ((received - first.bytes) * 1000) / (now - first.t) : 0;
  if (!force && now - (emitProgress.last || 0) < EMIT_INTERVAL_MS) return;
  emitProgress.last = now;
  setState({
    received,
    total,
    speed: Math.max(0, speed),
    progress: total > 0 ? Math.min(100, (received / total) * 100) : 0,
  });
}

async function downloadOnce(url, artifact, session) {
  const target = targetPath(artifact);
  const part = partPath(artifact);
  // Never trust an unbounded or oversized stream. The ceiling is the smaller
  // of the manifest size and the hard cap, so a hostile allowlisted host
  // cannot fill the disk even when the manifest declares size = 0.
  const capBytes = artifact.size > 0
    ? Math.min(artifact.size, MAX_DOWNLOAD_BYTES)
    : MAX_DOWNLOAD_BYTES;
  let offset = 0;
  if (fs.existsSync(part)) {
    const size = fs.statSync(part).size;
    if (size > capBytes || (artifact.size && size > artifact.size)) fs.rmSync(part, { force: true });
    else offset = size;
  }
  const headers = { Accept: "application/octet-stream", "Cache-Control": "no-cache" };
  if (offset > 0) headers.Range = `bytes=${offset}-`;
  const { res, status } = await requestRaw(url, {
    headers,
    timeoutMs: DOWNLOAD_TIMEOUT_MS,
    onRequest: (req) => { session.req = req; },
  });
  session.res = res;
  if (status === 416 || (status !== 200 && status !== 206)) {
    res.resume();
    throw new Error(`下载线路返回 HTTP ${status}`);
  }
  // A server ignoring Range must restart from zero.
  if (status === 200) offset = 0;
  const contentLength = Number(res.headers["content-length"]) || 0;
  const total = artifact.size || (status === 206 ? offset + contentLength : contentLength);
  let received = offset;
  const samples = [{ t: Date.now(), bytes: received }];
  setState({ phase: "downloading", error: "", total, received, speed: 0, progress: total ? (received / total) * 100 : 0 });
  const stream = fs.createWriteStream(part, { flags: status === 206 && offset > 0 ? "a" : "w" });
  session.stream = stream;
  await new Promise((resolve, reject) => {
    let settled = false;
    const done = (err) => {
      if (settled) return;
      settled = true;
      if (err) reject(err);
      else resolve();
    };
    let firstChunk = true;
    res.on("data", (chunk) => {
      received += chunk.length;
      if (received > capBytes) {
        // Oversized stream: abort and discard the partial file. The message
        // contains "大小" so the retry handler in runDownload() removes the
        // .part instead of leaving an unbounded file on disk.
        done(new Error("安装包大小超过限制，已丢弃"));
        res.destroy();
        stream.destroy();
        return;
      }
      if (!stream.write(chunk)) res.pause();
      // Report the first bytes immediately so short/slow downloads still show
      // a live progress state instead of only the final 100%.
      emitProgress(received, total, samples, firstChunk);
      firstChunk = false;
    });
    stream.on("drain", () => res.resume());
    res.on("end", () => { stream.end(); });
    res.on("error", done);
    stream.on("error", done);
    stream.on("finish", () => { emitProgress(received, total, samples, true); done(); });
    session.abort = (reason) => {
      res.destroy();
      stream.destroy();
      done(reason);
    };
  });
  return { part, target, received, total };
}

async function runDownload() {
  if (!ctx || !state.latest || !state.latest.artifact) {
    setState({ phase: "error", error: "暂无可用安装包信息，请先检查更新" });
    return;
  }
  if (["downloading", "verifying"].includes(state.phase)) return;
  const artifact = state.latest.artifact;
  const urls = artifact.urls.filter((u) => {
    try {
      return isAllowedHost(new URL(u).hostname);
    } catch {
      return false;
    }
  });
  if (!urls.length) {
    setState({ phase: "error", error: "版本清单中没有可用的下载线路" });
    return;
  }
  const target = targetPath(artifact);
  // Already downloaded and valid: skip straight to done.
  if (fs.existsSync(target)) {
    try {
      await verifyFile(target, artifact);
      setState({ phase: "done", filePath: target, progress: 100, error: "", total: artifact.size || fs.statSync(target).size, received: artifact.size || fs.statSync(target).size });
      notifyDone();
      return;
    } catch {
      fs.rmSync(target, { force: true });
    }
  }
  active = { canceled: false, req: null, res: null, stream: null, abort: null };
  const session = active;
  let lastError = "";
  for (let attempt = 0; attempt <= MAX_RETRIES; attempt += 1) {
    if (session.canceled || (ctx && ctx.isQuitting?.())) break;
    const url = urls[attempt % urls.length];
    if (attempt > 0) {
      setState({ phase: "downloading", retryCount: attempt, error: "" });
      await sleep(Math.min(1000 * 2 ** (attempt - 1), 8000));
      if (session.canceled) break;
    }
    try {
      const out = await downloadOnce(url, artifact, session);
      if (session.canceled) return;
      setState({ phase: "verifying", progress: 100, received: out.received, total: out.total, error: "" });
      await verifyFile(out.part, artifact);
      fs.renameSync(out.part, out.target);
      setState({ phase: "done", filePath: out.target, progress: 100, received: out.total, total: out.total, speed: 0, error: "", retryCount: 0 });
      ctx.log?.(`update downloaded: ${out.target}`);
      notifyDone();
      active = null;
      return;
    } catch (err) {
      if (session.canceled) return;
      lastError = friendlyError(err);
      ctx.log?.(`update download attempt ${attempt + 1} failed: ${lastError}`);
      // Checksum/size failure means the .part is unusable; start fresh next time.
      if (/校验|大小|丢弃/.test(lastError)) fs.rmSync(partPath(artifact), { force: true });
    }
  }
  active = null;
  if (session.canceled || ctx.isQuitting?.()) return;
  setState({ phase: "error", error: `下载失败：${lastError || "未知错误"}`, speed: 0, retryCount: 0 });
  ctx.log?.(`update download failed: ${lastError}`);
}

/** Serialises downloads: repeated clicks or a concurrent check cannot race. */
async function startDownload() {
  if (downloadInFlight) return;
  downloadInFlight = true;
  try {
    await runDownload();
  } finally {
    downloadInFlight = false;
  }
}

function cancelDownload() {
  if (!active) return;
  active.canceled = true;
  try { active.abort?.(new Error("canceled")); } catch { /* ignore */ }
  try { active.req?.destroy(); } catch { /* ignore */ }
  try { active.res?.destroy(); } catch { /* ignore */ }
  try { active.stream?.destroy(); } catch { /* ignore */ }
  setState({ phase: "canceled", error: "", speed: 0 });
}

function notifyDone() {
  if (notifiedFor === `${state.latest?.version}:${state.filePath}`) return;
  notifiedFor = `${state.latest?.version}:${state.filePath}`;
  if (!Notification.isSupported()) return;
  try {
    const options = {
      title: "更新已下载完成",
      body: `Octop 个人版 ${state.latest?.version || ""} 安装包已保存，点击打开文件所在位置。`,
    };
    if (ctx.iconPath && fs.existsSync(ctx.iconPath)) options.icon = ctx.iconPath;
    const note = new Notification(options);
    note.on("click", () => {
      if (state.filePath) shell.showItemInFolder(state.filePath);
      const win = BrowserWindow.getAllWindows().find((w) => !w.isDestroyed());
      if (win) { win.show(); win.focus(); }
    });
    note.show();
  } catch (err) {
    ctx.log?.(`update notification unavailable: ${err}`);
  }
}

/* --------------------------------------------------------------------------
   IPC + scheduling
   -------------------------------------------------------------------------- */

function handleAction(action) {
  switch (action) {
    case "later":
      state.reminderUntil = Date.now() + REMIND_LATER_MS;
      persist();
      setState({ phase: "up-to-date", suppressed: true, hasUpdate: false });
      break;
    case "skip":
      if (state.latest) state.skippedVersion = state.latest.version;
      persist();
      setState({ phase: "up-to-date", suppressed: true, hasUpdate: false });
      break;
    case "open":
      if (state.filePath && fs.existsSync(state.filePath)) shell.showItemInFolder(state.filePath);
      break;
    case "dismiss":
      // Closing the non-blocking dialog keeps the update available but avoids
      // popping it again immediately on the next launch.
      state.reminderUntil = Date.now() + 2 * 60 * 60 * 1000;
      persist();
      break;
    case "retry":
      void startDownload();
      break;
    default:
      break;
  }
  return publicState();
}

function registerIpc() {
  ipcMain.handle("octop:update-check", (_e, manual) => check(Boolean(manual)));
  ipcMain.handle("octop:update-status", () => publicState());
  ipcMain.handle("octop:update-download", () => { void startDownload(); return publicState(); });
  ipcMain.handle("octop:update-cancel", () => { cancelDownload(); return publicState(); });
  ipcMain.handle("octop:update-action", (_e, action) => handleAction(String(action || "")));
}

function shouldAutoCheck() {
  if (!ctx || ctx.isSmoke) return false;
  if (["downloading", "verifying", "checking"].includes(state.phase)) return false;
  if (state.reminderUntil > Date.now()) return false;
  if (state.phase === "available") return false; // already waiting for the user
  return true;
}

function start(options) {
  ctx = { ...options };
  state.current = currentVersion();
  loadPersisted();
  registerIpc();
  broadcast();
  if (ctx.isSmoke) {
    ctx.log?.("update checker disabled in smoke test");
    return;
  }
  startupTimer = setTimeout(() => {
    startupTimer = null;
    if (shouldAutoCheck()) void check(false);
  }, STARTUP_CHECK_DELAY_MS);
  timer = setInterval(() => {
    if (shouldAutoCheck()) void check(false);
  }, CHECK_INTERVAL_MS);
  timer.unref?.();
  // A tray-hidden window that comes back after a long pause gets a fresh check.
  app.on("browser-window-focus", () => {
    if (!shouldAutoCheck()) return;
    if (Date.now() - Math.max(state.checkedAt, lastShowCheck) < RESUME_CHECK_AFTER_SHOW_MS) return;
    lastShowCheck = Date.now();
    persist();
    void check(false);
  });
}

function dispose() {
  if (startupTimer) clearTimeout(startupTimer);
  if (timer) clearInterval(timer);
  startupTimer = null;
  timer = null;
  cancelDownload();
}

module.exports = { start, dispose, check, compareVersions, parseVersion, isAllowedHost, publicState, normalizeManifest };
