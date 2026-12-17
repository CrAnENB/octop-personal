// FerriOcto desktop client (Electron shell over the Rust `octop-api` sidecar).
//
// The shell owns the local backend lifecycle: it spawns `octop-api.exe` on an
// OS-assigned loopback port, waits for `/api/health`, shows the bundled
// dashboard in a native window and tears the sidecar down on quit.

const {
  app,
  BrowserWindow,
  Menu,
  Tray,
  dialog,
  nativeImage,
  shell,
} = require("electron");
const { spawn, spawnSync } = require("node:child_process");
const { existsSync, mkdirSync, appendFileSync, statSync, readFileSync, writeFileSync, renameSync } = require("node:fs");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const updater = require("./updater");

const APP_NAME = "FerriOcto";
const IS_SMOKE = process.argv.includes("--smoke-test");
const NO_TRAY = process.argv.includes("--no-tray");

/** Resources root: `<app>/resources` when packaged, repo dir in development. */
function resolveResourcesDir() {
  if (process.env.OCTOP_CLIENT_RESOURCES) {
    return path.resolve(process.env.OCTOP_CLIENT_RESOURCES);
  }
  const packaged = path.resolve(__dirname, "..", "..");
  if (existsSync(path.join(packaged, "bin", "octop-api.exe"))) {
    return packaged;
  }
  const dev = path.resolve(__dirname, "..", "resources");
  if (existsSync(path.join(dev, "bin", "octop-api.exe"))) {
    return dev;
  }
  return packaged;
}

const resourcesDir = resolveResourcesDir();
const apiExe = process.env.OCTOP_CLIENT_API || path.join(resourcesDir, "bin", "octop-api.exe");
const dashboardDir =
  process.env.OCTOP_CLIENT_DASHBOARD || path.join(resourcesDir, "dashboard");
const iconPath = path.join(resourcesDir, "icon.ico");

// Non-empty explicit home overrides only. Empty strings count as "not set" so
// the backend still runs its legacy migration when nothing was configured.
const EXPLICIT_FERRIOCTO_HOME = (process.env.FERRIOCTO_HOME || "").trim();
const EXPLICIT_OCTOP_HOME = (process.env.OCTOP_HOME || "").trim();

/**
 * Resolve the shell's personal-data home.
 * Priority: FERRIOCTO_HOME > OCTOP_HOME (legacy alias) > ~/.ferriocto.
 * `env`/`homedir`/`homePath` are injectable for unit tests that cannot require
 * this Electron module; with no args they use the real process/os/path.
 */
function resolveFerriOctoHome(env, homedir, homePath) {
  const e = env || process.env;
  const hd = homedir || os.homedir;
  const hp = homePath || path;
  const ferri = (e.FERRIOCTO_HOME || "").trim();
  if (ferri) return ferri;
  const legacy = (e.OCTOP_HOME || "").trim();
  if (legacy) return legacy;
  const home = e.USERPROFILE || e.HOME || hd();
  return hp.join(home, ".ferriocto");
}

// Backward-compatible alias for any existing caller of resolveOctopHome().
const resolveOctopHome = resolveFerriOctoHome;

const octopHome = resolveFerriOctoHome();
const logDir = path.join(octopHome, "logs");
const logFile = path.join(logDir, "desktop-client.log");

function log(message) {
  const line = `${new Date().toISOString()} [desktop] ${message}`;
  if (IS_SMOKE || process.env.OCTOP_CLIENT_VERBOSE) {
    process.stdout.write(`${line}\n`);
  }
  try {
    mkdirSync(logDir, { recursive: true });
    appendFileSync(logFile, `${line}\n`, "utf8");
  } catch {
    // Logging must never stop the client from starting.
  }
}

let supervisor = null;
let mainWindow = null;
let splashWindow = null;
let tray = null;
let quitting = false;
let backendUrl = "";
let backendTail = "";
let startupFailed = false;
let lastExitSummary = "";
let lastStartupDetail = "";
let backendReady = false;
let recovering = false;
let runtimeRestarts = 0;
let backendStartedAt = 0;

// Option C (self-healing): retry the sidecar on startup and auto-restart it
// if it exits while the UI is running. Transient spawn failures (Windows
// ERROR_ACCESS_DENIED / code 5) recover without user action.
const STARTUP_ATTEMPTS = 8;
const STARTUP_RETRY_DELAY_MS = 1500;
const STARTUP_RETRY_MAX_DELAY_MS = 5000;
const RUNTIME_RESTART_BUDGET = 10;
const RUNTIME_RESTART_DELAY_MS = 1500;

function randomFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => (port ? resolve(port) : reject(new Error("no free port"))));
    });
  });
}

// The dashboard origin is `http://127.0.0.1:<port>`, and Chromium scopes
// localStorage by origin. A fresh random port on every launch therefore reads
// an empty chat store ("conversations disappear after restart"). Keep one
// stable port in `<home>/client-port.json`; only fall back to a temporary
// random port when the saved one is busy (and never overwrite the saved
// value in that case, so the next launch lands back on the chat history).
const PORT_FILE = path.join(octopHome, "client-port.json");
const LEGACY_LOG_PORT_RE = /backend (?:ready|recovered) at http:\/\/127\.0\.0\.1:(\d+)/g;
// First-launch port, below the Windows ephemeral range (49152-65535) so an
// outbound connection cannot grab it between launches.
const DEFAULT_PORT = 39147;

function validPort(port) {
  return Number.isInteger(port) && port >= 1024 && port <= 65535;
}

function isPortFree(port) {
  return new Promise((resolve) => {
    const server = net.createServer();
    server.unref();
    server.once("error", () => resolve(false));
    server.listen(port, "127.0.0.1", () => server.close(() => resolve(true)));
  });
}

function readSavedPort() {
  try {
    const data = JSON.parse(readFileSync(PORT_FILE, "utf8"));
    const port = Number(data && data.port);
    return validPort(port) ? port : 0;
  } catch {
    return 0;
  }
}

function savePort(port) {
  try {
    // Never replace an existing valid port: that would move the origin a
    // second time and strand the chats saved under it.
    if (readSavedPort()) return;
    mkdirSync(octopHome, { recursive: true });
    const tmp = `${PORT_FILE}.tmp`;
    writeFileSync(tmp, JSON.stringify({ port }), "utf8");
    renameSync(tmp, PORT_FILE);
  } catch (err) {
    log(`save client port failed: ${err && err.message ? err.message : err}`);
  }
}

// Versions before client-port.json picked a new port on every launch, so each
// past port is a separate browser origin. The newest "backend ready" entry in
// the log is the origin that owns the most recently saved chats; adopt it once
// so upgrading users get their history back.
function legacyLogPort() {
  try {
    const text = readFileSync(logFile, "utf8");
    let port = 0;
    for (const m of text.matchAll(LEGACY_LOG_PORT_RE)) {
      const n = Number(m[1]);
      if (validPort(n)) port = n;
    }
    return port;
  } catch {
    return 0;
  }
}

// After a sidecar crash the old process may take a moment to release its
// socket. A short wait avoids a needless switch to a temporary port (which
// would load a different origin and look like lost history for a moment).
async function waitPortFree(port, attempts = 6, delayMs = 150) {
  for (let i = 0; i < attempts; i += 1) {
    if (await isPortFree(port)) return true;
    if (i < attempts - 1) await sleep(delayMs);
  }
  return false;
}

async function pickPreferredPort() {
  const saved = readSavedPort();
  if (saved) {
    if (await waitPortFree(saved)) return { port: saved, persist: false };
    // Busy: run on a temporary port, but keep the saved value intact so the
    // next launch returns to the origin that owns the chat history.
    return { port: await randomFreePort(), persist: false };
  }
  const legacy = legacyLogPort();
  if (legacy) {
    if (await waitPortFree(legacy)) return { port: legacy, persist: true };
    // Legacy port busy: do NOT persist the temporary fallback, otherwise the
    // legacy origin (which holds the old chats) could never be reclaimed.
    return { port: await randomFreePort(), persist: false };
  }
  if (await waitPortFree(DEFAULT_PORT, 2, 150)) return { port: DEFAULT_PORT, persist: true };
  return { port: await randomFreePort(), persist: true };
}

function noteOutput(chunk) {
  backendTail = (backendTail + chunk.toString("utf8")).slice(-64 * 1024);
}

/**
 * Build the sidecar environment. Only an explicitly configured home is
 * forwarded. If neither FERRIOCTO_HOME nor OCTOP_HOME was set we must NOT
 * inject a computed default: the Rust backend would then see a pinned home
 * and skip migrate_legacy_home() (the copy of legacy ~/.octop into
 * ~/.ferriocto). Custom installs and smoke-test isolation rely on the
 * explicit values being passed through unchanged.
 */
function buildBackendEnv(env, port) {
  const base = env || process.env;
  const out = { ...base };
  const ferri = (base.FERRIOCTO_HOME || "").trim();
  const legacy = (base.OCTOP_HOME || "").trim();
  if (!ferri && !legacy) {
    // No explicit custom home: leave the backend to default to ~/.ferriocto
    // and run its copy-only legacy migration. Never hand it a shell-computed
    // default home here.
    delete out.FERRIOCTO_HOME;
    delete out.OCTOP_HOME;
  }
  // A terminal that is itself Electron/Node-aware (for example the WorkBuddy
  // CLI) can inject these into every child process. They change how Node and
  // Electron boot, and are meaningless for the Rust sidecar; leaking them also
  // makes the spawn brittle on Windows. Keep the sidecar environment explicit.
  for (const key of ["ELECTRON_RUN_AS_NODE", "ELECTRON_NO_ATTACH_CONSOLE", "NODE_OPTIONS"]) {
    delete out[key];
  }
  out.OCTOP_BIND_HOST = "127.0.0.1";
  out.OCTOP_PORT = String(port);
  return out;
}

function startBackend(port) {
  const env = buildBackendEnv(process.env, port);
  const args = [
    "--host",
    "127.0.0.1",
    "--port",
    String(port),
    "--dashboard-dir",
    dashboardDir,
  ];
  const homeEnvDesc = EXPLICIT_FERRIOCTO_HOME
    ? `FERRIOCTO_HOME=${EXPLICIT_FERRIOCTO_HOME} (explicit, passed through)`
    : EXPLICIT_OCTOP_HOME
      ? `OCTOP_HOME=${EXPLICIT_OCTOP_HOME} (explicit, passed through)`
      : "home=<unset: backend defaults to ~/.ferriocto and migrates legacy ~/.octop>";
  log(`spawning ${apiExe} ${args.join(" ")} (${homeEnvDesc})`);
  const child = spawn(apiExe, args, {
    cwd: resourcesDir,
    env,
    windowsHide: true,
    stdio: ["ignore", "pipe", "pipe"],
  });
  child.__octopGone = false;
  child.stdout.on("data", noteOutput);
  child.stderr.on("data", noteOutput);
  const onGone = (code, signal, errName) => {
    if (child.__octopGone) return;
    child.__octopGone = true;
    handleBackendExit(child, code, signal, errName);
  };
  child.on("error", (err) => {
    const bits = [err.name, err.message];
    if (err.code) bits.push(`code=${err.code}`);
    if (err.errno) bits.push(`errno=${err.errno}`);
    if (err.syscall) bits.push(`syscall=${err.syscall}`);
    backendTail = (backendTail + `\nspawn failed: ${bits.join(" · ")}\n${apiExe}\n`).slice(-64 * 1024);
    onGone(null, "error", err.name);
  });
  child.on("exit", (code, signal) => onGone(code, signal));
  return child;
}

function killChild(child) {
  if (!child || child.exitCode !== null) return;
  try {
    if (process.platform === "win32") {
      spawnSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], {
        windowsHide: true,
        stdio: "ignore",
      });
    } else {
      child.kill("SIGTERM");
    }
  } catch (err) {
    log(`kill backend error: ${err}`);
  }
}

function handleBackendExit(child, code, signal, errName) {
  if (quitting) return;
  if (supervisor && child && supervisor !== child) return;
  if (supervisor === child) supervisor = null;
  // Exit code 5 is Windows ERROR_ACCESS_DENIED from CreateProcess: the sidecar
  // never ran, so there is no stderr to show. Give the user an actionable hint
  // instead of an empty "did not become healthy".
  if (code === 5 && !backendTail.trim()) {
    backendTail = "Windows ERROR_ACCESS_DENIED (5)：服务程序被系统拒绝启动。常见原因：安装或升级正在替换文件、安全软件拦截、或安装目录位于临时/受限目录。请稍后重试，或重新安装到默认目录。\n";
  }
  const detail = `backend exited (code=${code}, signal=${signal}${errName ? `, error=${errName}` : ""}${child && child.pid ? `, pid=${child.pid}` : ""})\n${backendTail}`;
  lastExitSummary = detail.split("\n")[0];
  log(detail);
  if (!backendReady) {
    startupFailed = true;
    return;
  }
  if (recovering) return;
  void recoverBackend(detail);
}

async function recoverBackend(firstDetail) {
  if (recovering || quitting) return;
  recovering = true;
  let detail = firstDetail;
  try {
    while (!quitting && backendReady) {
      if (Date.now() - backendStartedAt > 60000) runtimeRestarts = 0;
      if (runtimeRestarts >= RUNTIME_RESTART_BUDGET) {
        failBackend(`backend exited repeatedly (${runtimeRestarts} auto-restarts)\n${detail}`);
        return;
      }
      runtimeRestarts += 1;
      log(`runtime auto-restart ${runtimeRestarts}/${RUNTIME_RESTART_BUDGET} after: ${detail.split("\n")[0]}`);
      await sleep(RUNTIME_RESTART_DELAY_MS);
      if (quitting) return;
      let port = 0;
      let persistPort = false;
      try {
        const picked = await pickPreferredPort();
        port = picked.port;
        persistPort = picked.persist;
      } catch (err) {
        detail = `failed to reserve loopback port: ${err}`;
        log(detail);
        continue;
      }
      backendTail = "";
      startupFailed = false;
      let child;
      try {
        child = startBackend(port);
      } catch (err) {
        detail = `recovery spawn failed: ${err.name}: ${err.message}`;
        log(detail);
        await sleep(300);
        continue;
      }
      supervisor = child;
      const ok = await waitForHealth(port, 30000, child);
      if (quitting) return;
      if (ok && !startupFailed && child.exitCode === null) {
        if (persistPort) savePort(port);
        backendUrl = `http://127.0.0.1:${port}`;
        backendStartedAt = Date.now();
        log(`backend recovered at ${backendUrl}`);
        if (mainWindow && !mainWindow.isDestroyed()) {
          mainWindow.loadURL(`${backendUrl}/`);
        }
        return;
      }
      detail = `recovery attempt ${runtimeRestarts}/${RUNTIME_RESTART_BUDGET} failed: ${backendTail.trim() || "did not become healthy"}`;
      log(detail);
      if (supervisor === child) supervisor = null;
      killChild(child);
      await sleep(300);
    }
  } finally {
    recovering = false;
  }
}

function failBackend(message) {
  log(`startup failed: ${message}`);
  if (IS_SMOKE) {
    process.stdout.write(`SMOKE_FAIL ${message}\n`);
    quitting = true;
    app.exit(1);
    return;
  }
  dialog.showErrorBox(`${APP_NAME} 启动失败`, startupFailureMessage(message));
  quitting = true;
  app.quit();
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitForHealth(port, timeoutMs = 45000, child = null) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (startupFailed) return false;
    if (child && child.exitCode !== null) return false;
    try {
      const res = await fetch(`http://127.0.0.1:${port}/api/health`, { cache: "no-store" });
      if (res.ok) {
        const body = await res.json();
        if (body && body.ok === true) return true;
      }
    } catch {
      // not listening yet
    }
    await sleep(300);
  }
  return false;
}

function splashHtml() {
  return `<!doctype html><html><head><meta charset="utf-8"><title>${APP_NAME}</title>
<style>
html,body{margin:0;height:100%;background:#0f1115;color:#e6e8ee;font-family:"Segoe UI",system-ui,sans-serif;overflow:hidden}
.wrap{height:100%;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:14px}
.logo{width:56px;height:56px;border-radius:14px;background:linear-gradient(135deg,#4f7cff,#7c5cff);display:flex;align-items:center;justify-content:center;font-weight:700;font-size:26px}
.title{font-size:18px;font-weight:600;letter-spacing:.3px}
.hint{font-size:12px;color:#8b93a7}
.bar{width:180px;height:3px;border-radius:2px;background:#232838;overflow:hidden;position:relative}
.bar::after{content:"";position:absolute;width:40%;height:100%;background:#6f8cff;border-radius:2px;animation:slide 1.1s ease-in-out infinite}
@keyframes slide{0%{left:-40%}100%{left:100%}}
</style></head><body><div class="wrap">
<div class="logo">O</div><div class="title">${APP_NAME}</div>
<div class="bar"></div><div class="hint">正在启动本地服务…</div>
</div></body></html>`;
}

function createSplashWindow() {
  splashWindow = new BrowserWindow({
    width: 380,
    height: 260,
    frame: false,
    resizable: false,
    show: true,
    center: true,
    backgroundColor: "#0f1115",
    icon: iconPath,
    webPreferences: { contextIsolation: true, nodeIntegration: false, sandbox: true },
  });
  splashWindow.loadURL("data:text/html;charset=utf-8," + encodeURIComponent(splashHtml()));
}

function isLocalUrl(url) {
  // Structural comparison, not a string prefix: a crafted URL such as
  // `http://127.0.0.1:<port>.evil.example/` must NOT be mistaken for the
  // local dashboard. Parse both sides and compare the security-sensitive
  // components; reject anything that fails to parse.
  if (typeof url !== "string" || !backendUrl) return false;
  try {
    const parsed = new URL(url);
    const base = new URL(backendUrl);
    return (
      parsed.protocol === "http:" &&
      parsed.hostname === "127.0.0.1" &&
      parsed.port === base.port &&
      parsed.username === "" &&
      parsed.password === ""
    );
  } catch {
    return false;
  }
}

// Only hand browser-navigable URLs to the system shell. `file:` and
// `javascript:` are deliberately excluded (they can execute local code or
// script in another context). The custom protocol is limited to the single
// URL the bundled dashboard actually uses to hand off to the official client.
const SAFE_EXTERNAL_SCHEMES = new Set(["http:", "https:"]);
const SAFE_CUSTOM_URLS = new Set(["workbuddy://knowledge"]);
function isSafeExternalUrl(url) {
  if (typeof url !== "string") return false;
  try {
    const parsed = new URL(url);
    if (SAFE_EXTERNAL_SCHEMES.has(parsed.protocol)) return true;
    return SAFE_CUSTOM_URLS.has(url.trim().toLowerCase());
  } catch {
    return false;
  }
}

function createMainWindow() {
  mainWindow = new BrowserWindow({
    width: 1360,
    height: 880,
    minWidth: 1024,
    minHeight: 700,
    show: false,
    backgroundColor: "#0f1115",
    icon: iconPath,
    autoHideMenuBar: true,
    title: APP_NAME,
    webPreferences: {
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      spellcheck: false,
      preload: path.join(__dirname, "preload.js"),
    },
  });
  mainWindow.setMenuBarVisibility(false);

  // Allow microphone capture for the local UI (voice-input plugin). Deny all
  // other permission requests; the app only ever needs media for dictation.
  mainWindow.webContents.session.setPermissionRequestHandler((wc, permission, callback, details) => {
    if (permission === "media" && details && isLocalUrl(details.requestingUrl || wc.getURL())) {
      callback(true);
    } else {
      callback(false);
    }
  });

  // Keep in-app navigation local; hand external links to the system browser.
  mainWindow.webContents.setWindowOpenHandler(({ url }) => {
    if (isLocalUrl(url)) {
      return { action: "allow" };
    }
    if (isSafeExternalUrl(url)) {
      shell.openExternal(url).catch(() => {});
    }
    return { action: "deny" };
  });
  mainWindow.webContents.on("will-navigate", (event, url) => {
    if (isLocalUrl(url)) return;
    event.preventDefault();
    if (isSafeExternalUrl(url)) shell.openExternal(url).catch(() => {});
  });

  mainWindow.on("close", (event) => {
    if (quitting || IS_SMOKE || NO_TRAY) return;
    event.preventDefault();
    mainWindow.hide();
  });

  mainWindow.once("ready-to-show", () => {
    if (splashWindow && !splashWindow.isDestroyed()) splashWindow.close();
    mainWindow.show();
  });

  mainWindow.webContents.on("did-finish-load", async () => {
    log(`window loaded url=${mainWindow.webContents.getURL()}`);
    if (!IS_SMOKE) return;
    try {
      const title = await mainWindow.webContents.executeJavaScript("document.title");
      const bodyLen = await mainWindow.webContents.executeJavaScript(
        "document.body ? document.body.innerHTML.length : 0",
      );
      const health = await fetch(`${backendUrl}/api/health`).then((r) => r.status);
      const index = await fetch(`${backendUrl}/`).then((r) => r.status);
      const ok = index === 200 && health === 200 && bodyLen > 0;
      log(`smoke title=${JSON.stringify(title)} body=${bodyLen} health=${health} index=${index}`);
      process.stdout.write(
        `${ok ? "SMOKE_OK" : "SMOKE_FAIL"} url=${backendUrl} title=${JSON.stringify(title)} body=${bodyLen} health=${health} index=${index}\n`,
      );
      setTimeout(() => {
        quitting = true;
        app.quit();
      }, 400);
    } catch (err) {
      log(`smoke error: ${err && err.stack ? err.stack : err}`);
      process.stdout.write(`SMOKE_FAIL ${err}\n`);
      setTimeout(() => {
        quitting = true;
        app.exit(1);
      }, 200);
    }
  });

  mainWindow.loadURL(`${backendUrl}/`);
}

function createTray() {
  if (NO_TRAY || IS_SMOKE) return;
  if (!existsSync(iconPath)) return;
  const image = nativeImage.createFromPath(iconPath);
  if (image.isEmpty()) return;
  try {
    tray = new Tray(image.resize({ width: 16, height: 16 }));
    tray.setToolTip(APP_NAME);
    tray.setContextMenu(
      Menu.buildFromTemplate([
        {
          label: "打开 FerriOcto",
          click: () => {
            if (!mainWindow || mainWindow.isDestroyed()) return;
            mainWindow.show();
            mainWindow.focus();
          },
        },
        { type: "separator" },
        {
          label: "退出",
          click: () => {
            quitting = true;
            app.quit();
          },
        },
      ]),
    );
    tray.on("double-click", () => {
      if (!mainWindow || mainWindow.isDestroyed()) return;
      mainWindow.show();
      mainWindow.focus();
    });
  } catch (err) {
    log(`tray unavailable: ${err}`);
  }
}

function stopBackend() {
  const child = supervisor;
  if (!child || child.exitCode !== null) return;
  supervisor = null;
  try {
    if (process.platform === "win32") {
      spawnSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], {
        windowsHide: true,
        stdio: "ignore",
      });
    } else {
      child.kill("SIGTERM");
    }
  } catch (err) {
    log(`stop backend error: ${err}`);
  }
}

async function boot() {
  if (!existsSync(apiExe)) {
    throw new Error(`octop-api sidecar missing: ${apiExe}`);
  }
  if (!existsSync(dashboardDir)) {
    throw new Error(`dashboard assets missing: ${dashboardDir}`);
  }
  log(`resources=${resourcesDir} api=${apiExe} dashboard=${dashboardDir}`);
  createSplashWindow();

  let lastDetail = "";
  for (let attempt = 1; attempt <= STARTUP_ATTEMPTS; attempt += 1) {
    backendTail = "";
    startupFailed = false;
    let port;
    let persistPort = false;
    try {
      const picked = await pickPreferredPort();
      port = picked.port;
      persistPort = picked.persist;
    } catch (err) {
      lastDetail = `failed to reserve loopback port: ${err}`;
      log(`startup attempt ${attempt}/${STARTUP_ATTEMPTS} failed: ${lastDetail}`);
      if (attempt < STARTUP_ATTEMPTS) await sleep(Math.min(STARTUP_RETRY_DELAY_MS * attempt, STARTUP_RETRY_MAX_DELAY_MS));
      continue;
    }
    let child;
    try {
      child = startBackend(port);
    } catch (err) {
      // On Windows an invalid image can make spawn() throw synchronously.
      lastDetail = `failed to spawn sidecar: ${err.name}: ${err.message}`;
      log(`startup attempt ${attempt}/${STARTUP_ATTEMPTS} failed: ${lastDetail}`);
      if (attempt < STARTUP_ATTEMPTS) await sleep(Math.min(STARTUP_RETRY_DELAY_MS * attempt, STARTUP_RETRY_MAX_DELAY_MS));
      continue;
    }
    supervisor = child;
    log(`startup attempt ${attempt}/${STARTUP_ATTEMPTS} port=${port}`);
    const ready = await waitForHealth(port, 45000, child);
    if (ready && !startupFailed && child.exitCode === null) {
      if (persistPort) savePort(port);
      backendUrl = `http://127.0.0.1:${port}`;
      backendReady = true;
      backendStartedAt = Date.now();
      log(`backend ready at ${backendUrl} (attempt ${attempt}/${STARTUP_ATTEMPTS})`);
      createMainWindow();
      createTray();
      updater.start({
        log,
        octopHome,
        resourcesDir,
        iconPath,
        isSmoke: IS_SMOKE,
        isQuitting: () => quitting,
      });
      return;
    }
    lastDetail = backendTail.trim() || lastExitSummary || "backend did not become healthy";
    lastStartupDetail = lastDetail;
    log(`startup attempt ${attempt}/${STARTUP_ATTEMPTS} failed: ${lastDetail}`);
    if (supervisor === child) supervisor = null;
    killChild(child);
    if (attempt < STARTUP_ATTEMPTS) await sleep(Math.min(STARTUP_RETRY_DELAY_MS * attempt, STARTUP_RETRY_MAX_DELAY_MS));
  }
  throw new Error(
    `本机服务未能在 ${STARTUP_ATTEMPTS} 次尝试后就绪；最后原因：${lastDetail.split("\n")[0]}\n${lastDetail.slice(0, 1200)}`,
  );
}

/** Human-readable startup failure instead of a JavaScript stack trace. */
function startupFailureMessage(reason) {
  const denied = /ERROR_ACCESS_DENIED|code=5\b/.test(`${reason}\n${lastExitSummary}`);
  const hint = denied
    ? "服务程序被系统拒绝启动：请确认安装/升级已完成，检查安全软件是否拦截，并避免把程序安装在临时目录；稍后重试或重新安装到默认目录。"
    : "请检查安装目录是否完整、本机回环端口是否可用，并查看诊断日志定位具体原因。";
  return [
    "FerriOcto 未能启动本机服务（octop-api）。",
    "",
    `原因：${reason.split("\n")[0]}`,
    "",
    `排查建议：${hint}`,
    `服务程序：${apiExe}`,
    `诊断日志：${logFile}`,
    "",
    (lastStartupDetail || reason).slice(0, 1200),
  ].join("\n");
}

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  // The dashboard is a 2D local web UI; software rendering avoids GPU-process
  // crashes on VMs / remote desktops where D3D is unavailable. Keep the
  // Chromium renderer sandbox enabled: both BrowserWindows already request
  // `sandbox: true`, and a global `--no-sandbox` would silently disable that
  // containment. If a restricted session genuinely cannot start with the
  // sandbox, opt in explicitly via `FERRIOCTO_NO_SANDBOX=1` and accept the risk.
  app.disableHardwareAcceleration();
  app.commandLine.appendSwitch("disable-gpu");
  app.commandLine.appendSwitch("disable-gpu-compositing");
  app.commandLine.appendSwitch("disable-gpu-sandbox");
  app.commandLine.appendSwitch("in-process-gpu");
  if ((process.env.FERRIOCTO_NO_SANDBOX || "").trim() === "1") {
    app.commandLine.appendSwitch("no-sandbox");
  }
  app.on("second-instance", () => {
    if (mainWindow && !mainWindow.isDestroyed()) {
      if (mainWindow.isMinimized()) mainWindow.restore();
      mainWindow.show();
      mainWindow.focus();
    }
  });

  app.on("before-quit", () => {
    quitting = true;
    updater.dispose();
    stopBackend();
  });

  app.on("window-all-closed", () => {
    // Tray keeps the app alive on Windows/Linux unless explicitly quit.
    if (quitting || process.platform === "darwin") app.quit();
  });

  app.on("activate", () => {
    if (mainWindow && !mainWindow.isDestroyed()) mainWindow.show();
  });

  app.whenReady().then(async () => {
    Menu.setApplicationMenu(null);
    try {
      await boot();
    } catch (err) {
      startupFailed = true;
      const reason = err && err.message ? err.message : String(err);
      const stack = err && err.stack ? err.stack : reason;
      log(`startup failed: ${stack}`);
      if (IS_SMOKE) {
        process.stdout.write(`SMOKE_FAIL ${reason}\n`);
        quitting = true;
        app.exit(1);
        return;
      }
      dialog.showErrorBox(`${APP_NAME} 启动失败`, startupFailureMessage(reason));
      quitting = true;
      app.quit();
    }
  });
}

module.exports = {
  isLocalUrl,
  octopHome,
  resolveResourcesDir,
  resolveOctopHome, // legacy alias kept for compatibility
  resolveFerriOctoHome,
  buildBackendEnv,
};
