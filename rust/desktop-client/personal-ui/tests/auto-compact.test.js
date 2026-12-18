"use strict";
// 断言自动压缩触发条件。用 node 直接跑，无需测试框架。
const fs = require("fs");
const path = require("path");
const vm = require("vm");

const SRC = path.join(__dirname, "..", "assets", "app.js");
const src = fs.readFileSync(SRC, "utf8");
const start = src.indexOf("function shouldAutoCompact(");
const end = src.indexOf("function uncompressedHistoryTokens(", start);
if (start < 0 || end < 0) { console.error("FAIL shouldAutoCompact not found"); process.exit(1); }
const block = src.slice(start, end).trim();
const sandbox = { HISTORY_COMPACT_TOKENS: 12000 };
vm.createContext(sandbox);
vm.runInContext(block + "\nthis.fn = shouldAutoCompact;", sandbox);
const fn = sandbox.fn;

let failed = 0;
function check(name, got, want) {
  if (got !== want) { failed += 1; console.error(`FAIL ${name}: got ${got}, want ${want}`); }
  else console.log(`ok   ${name}`);
}

// 小对话、占比低：不触发
check("small stays off", fn(5000, 128000, 70, 4000), false);
// 窗口占比达标：触发（沿用原逻辑）
check("window ratio triggers", fn(90000, 128000, 70, 20000), true);
// 大窗口模型：占比远没到，但历史本身超标：触发（新增条件）
check("big window history triggers", fn(20000, 128000, 70, 13000), true);
// 历史刚好在预算内：不触发
check("history at budget", fn(8000, 128000, 70, 12000), false);
// 历史超预算但窗口很小、占比已高：触发
check("both conditions", fn(30000, 32000, 70, 15000), true);
// 阈值边界：占比恰好等于阈值
check("ratio equal threshold", fn(7000, 10000, 70, 1000), true);
// max=0 防御：不除零，历史超标仍触发
check("zero max history triggers", fn(0, 0, 70, 12001), true);
// 非法 max：不触发误判
check("zero zero small", fn(0, 0, 70, 100), false);
// 负数输入：不触发
check("negative used", fn(-1, 1000, 70, 10), false);

if (failed) { console.error(`${failed} assertions failed`); process.exit(1); }
console.log("auto-compact assertions passed");
