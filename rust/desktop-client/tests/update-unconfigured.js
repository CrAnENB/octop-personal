// Placeholder Gitee source behaviour: automatic checks stay quiet, manual
// checks explain what to configure, and a real owner/repo restores checking.
"use strict";

const Module = require("node:module");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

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

for (const key of ["OCTOP_UPDATE_MANIFEST", "OCTOP_UPDATE_GITEE_OWNER", "OCTOP_UPDATE_GITEE_REPO"]) {
  delete process.env[key];
}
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
  const manual = await updater.check(true);
  check(manual.phase === "error", "manual check reports error");
  check(/更新源尚未配置/.test(manual.error || ""), "manual error explains configuration");
  check(manual.sourceConfigured === false, "public state marks source unconfigured");
  const auto = await updater.check(false);
  check(auto.phase === "up-to-date" && !auto.error, "automatic check stays quiet");
  process.env.OCTOP_UPDATE_GITEE_OWNER = "a-real-owner";
  check(updater.publicState().sourceConfigured === true, "real owner restores configured state");
  updater.dispose();
  console.log(failures ? `FAILURES=${failures}` : "UNCONFIGURED_TEST_OK");
  process.exitCode = failures ? 1 : 0;
})().catch((e) => {
  console.error("UNCONFIGURED_TEST_ERROR", e);
  process.exitCode = 1;
});
