// Default GitHub source behaviour: it is configured out of the box, manual and
// automatic checks run against it, and only an explicit legacy placeholder
// owner/repo is treated as "not configured" (kept for custom-source safety).
"use strict";

const Module = require("node:module");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const http = require("node:http");

const fakeElectron = {
  app: { getVersion: () => "1.13.0", on: () => {} },
  BrowserWindow: { getAllWindows: () => [] },
  Notification: { isSupported: () => false },
  ipcMain: { handle: () => {} },
  shell: { showItemInFolder: () => {} },
};
const originalLoad = Module._load;
Module._load = function patched(request) {
  if (request === "electron") return fakeElectron;
  return originalLoad.apply(this, arguments);
};

const ENV_KEYS = [
  "OCTOP_UPDATE_MANIFEST",
  "OCTOP_UPDATE_GITEE_OWNER",
  "OCTOP_UPDATE_GITEE_REPO",
  "OCTOP_UPDATE_GITEE_BRANCH",
  "OCTOP_UPDATE_GITEE_ORIGIN",
  "OCTOP_UPDATE_ALLOW_HOSTS",
];
for (const key of ENV_KEYS) delete process.env[key];
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "octop-update-unconfigured-"));
fs.writeFileSync(path.join(tmp, "client-version.txt"), "1.12.0");

const updater = require("../src/updater.js");
updater.start({ octopHome: tmp, resourcesDir: tmp, isSmoke: false, isQuitting: () => false });

let failures = 0;
function check(cond, label) {
  if (cond) console.log("ok:", label);
  else { console.log("FAIL:", label); failures += 1; }
}

(async () => {
  // (a) Default (no env at all) points at the real GitHub raw manifest and is
  //     considered configured.
  const initial = updater.publicState();
  check(initial.sourceConfigured === true, "default GitHub source is configured");
  check(
    initial.manifest === "https://raw.githubusercontent.com/CrAnENB/octop-personal/personal/update.json",
    "default manifest is GitHub raw URL",
  );

  // (b) Explicitly selecting the OLD placeholder owner/repo (without a manifest
  //     override) is still reported as unconfigured.
  process.env.OCTOP_UPDATE_GITEE_OWNER = "octop-personal";
  process.env.OCTOP_UPDATE_GITEE_REPO = "octop-personal-releases";
  const placeholder = updater.publicState();
  check(placeholder.sourceConfigured === false, "explicit placeholder source stays unconfigured");
  const blocked = await updater.check(true);
  check(blocked.phase === "error" && /更新源尚未配置/.test(blocked.error || ""), "placeholder manual check explains configuration");

  // (c) With the default source, a manual check proceeds to the real manifest
  //     fetch and does NOT fail with the "unconfigured" message. Use a local
  //     mock manifest to keep the test offline and deterministic.
  delete process.env.OCTOP_UPDATE_GITEE_OWNER;
  delete process.env.OCTOP_UPDATE_GITEE_REPO;
  const server = http.createServer((_req, res) => {
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end(JSON.stringify({ version: "9.9.9", notes: "- test", name: "x.exe", size: 0, sha256: "" }));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${server.address().port}`;
  process.env.OCTOP_UPDATE_MANIFEST = `${base}/update.json`;
  process.env.OCTOP_UPDATE_ALLOW_HOSTS = "127.0.0.1";
  const manual = await updater.check(true);
  check(manual.sourceConfigured === true, "default source keeps manual check configured");
  check(!/更新源尚未配置/.test(manual.error || ""), "manual check no longer blocked by unconfigured source");
  check(manual.phase === "available" && !manual.error, "manual check reaches the manifest and finds the update");

  // Host allowlist: exact official GitHub/Gitee hosts accepted, look-alikes and
  // unrelated hosts rejected (no wildcard suffix bypass).
  for (const host of [
    "github.com", "raw.githubusercontent.com", "objects.githubusercontent.com",
    "release-assets.githubusercontent.com", "api.github.com", "gitee.com", "raw.gitee.com",
  ]) {
    check(updater.isAllowedHost(host) === true, `host allowed: ${host}`);
  }
  for (const host of ["evil.example", "github.com.evil.test", "notgithub.com", "gitee.com.evil.test"]) {
    check(updater.isAllowedHost(host) === false, `host rejected: ${host}`);
  }

  server.close();
  updater.dispose();
  console.log(failures ? `FAILURES=${failures}` : "UNCONFIGURED_TEST_OK");
  process.exitCode = failures ? 1 : 0;
})().catch((e) => {
  console.error("UNCONFIGURED_TEST_ERROR", e);
  process.exitCode = 1;
});
