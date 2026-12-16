// Local stand-in for the Gitee manifest/download lines, used by CDP UI tests.
// Prints MOCK_UPDATE_BASE=... once listening, then serves until terminated.

"use strict";

const http = require("node:http");
const crypto = require("node:crypto");

const payload = crypto.randomBytes(240 * 1024);
const sha256 = crypto.createHash("sha256").update(payload).digest("hex");
const version = process.env.MOCK_UPDATE_VERSION || "1.12.0";
const name = `OctopDesktop-Personal-Setup-${version}-win64.exe`;
let failFirst = process.env.MOCK_UPDATE_FAIL === "1";

const server = http.createServer((req, res) => {
  const url = new URL(req.url, "http://127.0.0.1");
  if (url.pathname === "/update.json") {
    res.writeHead(200, { "Content-Type": "application/json", "Cache-Control": "no-store" });
    res.end(JSON.stringify({
      version,
      notes: "- 新增更新检测与 Gitee 线路下载\n- 修复若干已知问题",
      released_at: "2026-12-22",
      channel: "stable",
      name,
      size: payload.length,
      sha256,
      url: `http://127.0.0.1:${server.address().port}/releases/download/v${version}/${name}`,
    }));
    return;
  }
  if (url.pathname.startsWith("/releases/download/")) {
    // Gitee release links commonly redirect to their own CDN; emulate it.
    res.writeHead(302, { Location: `/pkg.exe` });
    res.end();
    return;
  }
  if (url.pathname !== "/pkg.exe") { res.writeHead(404); res.end(); return; }
  if (failFirst) {
    failFirst = false;
    res.writeHead(503); res.end("temporary failure");
    return;
  }
  const range = /^bytes=(\d+)-$/.exec(req.headers.range || "");
  const offset = range ? Number(range[1]) : 0;
  const body = payload.subarray(offset);
  const headers = { "Content-Type": "application/octet-stream", "Content-Length": String(body.length) };
  if (range) headers["Content-Range"] = `bytes ${offset}-${payload.length - 1}/${payload.length}`;
  res.writeHead(range ? 206 : 200, headers);
  const step = Math.ceil(body.length / 10);
  let sent = 0;
  const timer = setInterval(() => {
    if (sent >= body.length) { clearInterval(timer); res.end(); return; }
    res.write(body.subarray(sent, sent + step));
    sent += step;
  }, 70);
  req.on("close", () => clearInterval(timer));
});

server.listen(Number(process.env.MOCK_UPDATE_PORT || 0), "127.0.0.1", () => {
  process.stdout.write(`MOCK_UPDATE_BASE=http://127.0.0.1:${server.address().port}\n`);
  process.stdout.write(`MOCK_UPDATE_VERSION=${version} sha256=${sha256} size=${payload.length}\n`);
});
