/* FerriOcto 个人版 1.20.0 — 经典风格 UI 与功能移植
   对话（流式 / 思考过程 / 用量 / 附件 / 重新生成 / 编辑重发）、会话管理、
   账号管理、头像区积分弹层、第三方模型、设置面板、主题切换、快捷键、
   模型图标 / 倍率 / 右键简介 / 思考强度档位 / 出厂上下文占用 / AI 润色提示词、
   本地技能（SKILL.md 管理、启用停用、ZIP / 链接导入导出、对话注入、技能市场）、
   本地长期记忆、斜杠命令与补全、本地用量统计、WorkBuddy 本机对话一键转移、
   本地知识库（RAG）、知识库市场与 WorkBuddy 调用入口、专家 / 专家模板 / 专家市场、
   定时任务、连接器与自定义 MCP、
   主题包、备份恢复、会话分享、Ollama 探测。 */
"use strict";

const $ = (id) => document.getElementById(id);
const APP_VERSION = "1.20.0";

/* Many render functions rebuild an entire list on every refresh. When the
   generated markup is unchanged, skip the innerHTML write (and the handler
   rebinding that follows it) so repeated refreshes cost nothing. */
const HTML_SNAPSHOT = new WeakMap();
function setHtml(el, html) {
  if (!el) return false;
  if (HTML_SNAPSHOT.get(el) === html) return false;
  el.innerHTML = html;
  HTML_SNAPSHOT.set(el, html);
  return true;
}

/* CSP script-src 'self' blocks inline onerror= attributes. Delegate image
   fallbacks via a capture-phase listener instead (error does not bubble). */
document.addEventListener("error", (ev) => {
  const img = ev.target;
  if (!(img instanceof HTMLImageElement)) return;
  const fb = img.getAttribute("data-fallback");
  if (!fb) return;
  img.removeAttribute("data-fallback");
  if (fb === "logo") {
    img.src = CUSTOM_LOGO;
  } else if (fb === "emoji") {
    img.style.display = "none";
    const sib = img.nextElementSibling;
    if (sib) sib.style.display = "inline";
  }
}, true);

/* ==========================================================================
   全局状态
   ========================================================================== */
const state = {
  accounts: [],
  active: null,
  guest: false,
  providers: [],
  officialModels: [],
  paidSwitches: [],
  model: "",
  sessions: [],
  sessionId: "",
  chatScope: null,
  credits: null,
  creditsAt: 0,
  creditsError: "",
  creditAccounts: { loaded: false, loading: false, accounts: [], summary: null, selectedId: "", ledger: [], msg: "" },
  creditLive: {}, // account_id -> real upstream balance (total_remaining)
  pendingFiles: [],
  renamingId: "",
  editingIdx: -1,
  editingProviderId: null,
  view: "chat",
  search: "",
  settings: null,
  reasoning: {},
  reasoningPanelModel: "",
  modelInfoValue: "",
  assistKind: "chat.prompt",
  polishing: false,
  compacting: false,
  compressNotice: "",
  skills: [],
  skillEdit: null,
  skillImporting: false,
  skillTab: "mine",
  skillMarket: { q: "", section: "recommended", loading: false, loaded: false, source: "", origin: "", warning: "", message: "", mode: "", skills: [], installing: "" },
  modelsLoading: false,
  modelsLoaded: false,
  officialModelError: "",
  officialModelsAt: 0,
  providersError: "",
  wbSessions: [],
  wbStatus: null,
  wbLoading: false,
  wbLoaded: false,
  wbSearch: "",
  wbSelected: new Set(),
  wbImporting: false,
  memory: { enabled: true, items: [], loaded: false },
  memoryEditing: null,
  slashCommands: [],
  slashBuiltins: [],
  slashLoaded: false,
  slashEditing: null,
  slashPopup: [],
  slashPopupIdx: 0,
  knowledge: {
    enabled: true, bases: [], loaded: false, activeId: "", docs: [], tab: "mine",
    market: { loaded: false, loading: false, items: [], q: "", source: "", origin: "", warning: "", installing: "", message: "" },
  },
  experts: [],
  expertTemplates: [],
  expertEditing: null,
  expertTplTab: "general",
  expertId: "",
  expertTab: "mine",
  expertMarket: { q: "", scene: "", section: "recommended", loading: false, loaded: false, source: "", origin: "", warning: "", items: [], sectionItems: [], sections: {}, catalog: [], installing: "" },
  expertRecommend: { loading: false, items: [] },
  connectors: {
    loaded: false, loading: false, catalog: [], custom: [], categories: [],
    cat: "all", search: "", editing: null, modalKind: null, testingId: "", msg: "",
    tab: "mine",
    market: { loaded: false, loading: false, items: [], source: "official", origin: "", warning: "", remoteCount: 0, installedCount: 0, officialCount: 0, cat: "all", search: "", installing: "", uninstalling: "" },
  },
  marketSource: null,
  tasks: [],
  taskEditing: null,
  taskModel: "",
  ollamaDetect: null,
};

const SETTINGS_KEY = "ferriocto.settings.v1";
/* 1.17.0 智能体设置：17 项官方选项中的 10 个新字段全部收进既有 settings 的
   agent 子对象，不新增 localStorage 键。seeded 为个性化播种一次性标记。 */
const DEFAULT_AGENT = {
  teamsEnabled: true,          // #1 个人版适配：默认启用本地团队（R3）
  economyMode: true,           // #2 正值：默认开启，上下文占用达到阈值时自动压缩，降低后续请求开销
  localSearchEnabled: true,    // #3 替代：本地知识库检索
  localSkillsMemory: true,     // #7
  localMemoryEnabled: false,   // #8 严格对齐官方默认关
  userCallName: "",            // #11
  agentName: "FerriOcto",      // #12
  toneStyle: "",               // #13 播种 personalization.tone_style
  customPrompt: "",            // #14 播种 personalization.custom_prompt
  runtimeToolsEnabled: true,   // #17
  seeded: false,               // 播种一次性标记
};
const DEFAULT_SETTINGS = {
  theme: "system",         // system | light | dark
  sendKey: "enter",        // enter | ctrl
  systemPrompt: "",
  temperature: "",
  maxTokens: "",
  sidebarCollapsed: false,
  themePack: "default",
  navMoreOpen: false,
  agent: { ...DEFAULT_AGENT },
  /** 上下文自动压缩阈值（占模型窗口的百分比）；用户可在输入框弹层里调整。 */
  compressThreshold: 70,
};

function loadSettings() {
  let s = {};
  try {
    const raw = localStorage.getItem(SETTINGS_KEY);
    if (raw) s = JSON.parse(raw) || {};
  } catch { /* ignore */ }
  // 1.10.0：上下文窗口只采用模型出厂配置，丢弃旧版手动覆盖值。
  if (s && typeof s === "object") delete s.contextWindow;
  // 1.17.0：agent 子对象必须嵌套合并，否则老用户缺 agent 时子字段全丢、
  // 有新 agent 时整体覆盖默认值（R5）。
  const savedAgent = (s && s.agent && typeof s.agent === "object") ? s.agent : {};
  return { ...DEFAULT_SETTINGS, ...s, agent: { ...DEFAULT_AGENT, ...savedAgent } };
}
/* 统一读取 agent 子对象，所有写入都经 state.settings.agent，不硬编码存储键。 */
function agentSettings() {
  if (!state.settings) state.settings = {};
  if (!state.settings.agent || typeof state.settings.agent !== "object") {
    state.settings.agent = { ...DEFAULT_AGENT };
  }
  return state.settings.agent;
}
function saveSettings() {
  try { localStorage.setItem(SETTINGS_KEY, JSON.stringify(state.settings)); } catch { /* ignore */ }
}

/* ==========================================================================
   基础工具
   ========================================================================== */
async function api(path, method = "GET", body) {
  const opts = { method, headers: {} };
  if (body !== undefined) {
    opts.headers["Content-Type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  const resp = await fetch(path, opts);
  const text = await resp.text();
  let data;
  try { data = text ? JSON.parse(text) : {}; } catch { data = { raw: text }; }
  if (!resp.ok) {
    const msg = (data.error && (data.error.message || data.error.code)) || data.error || `HTTP ${resp.status}`;
    const err = new Error(typeof msg === "string" ? msg : JSON.stringify(msg));
    err.code = data.error && data.error.code;
    err.status = resp.status;
    throw err;
  }
  return data;
}

function toast(msg) {
  const el = $("toast");
  el.textContent = msg;
  el.classList.add("show");
  clearTimeout(el._t);
  el._t = setTimeout(() => el.classList.remove("show"), 2600);
}
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const out = (id, value) => {
  const el = $(id);
  if (!el) return;
  el.textContent = typeof value === "string" ? value : JSON.stringify(value, null, 2);
  el.hidden = !el.textContent;
};

function fmtTime(ts) {
  if (!ts) return "";
  const d = new Date(ts);
  const now = new Date();
  const sameDay = d.toDateString() === now.toDateString();
  const hm = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
  if (sameDay) return hm;
  return `${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")} ${hm}`;
}

function prettySize(n) {
  if (!n) return "";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/* ==========================================================================
   确认弹窗
   ========================================================================== */
let confirmResolver = null;
function askConfirm(title, text, okLabel = "确定") {
  return new Promise((resolve) => {
    $("confirm-title").textContent = title;
    $("confirm-text").textContent = text;
    $("confirm-ok").textContent = okLabel;
    $("confirm-modal").hidden = false;
    confirmResolver = resolve;
  });
}
function resolveConfirm(ok) {
  $("confirm-modal").hidden = true;
  if (confirmResolver) { const r = confirmResolver; confirmResolver = null; r(ok); }
}
$("confirm-ok").addEventListener("click", () => resolveConfirm(true));
$("confirm-cancel").addEventListener("click", () => resolveConfirm(false));
$("confirm-modal").addEventListener("click", (e) => { if (e.target === $("confirm-modal")) resolveConfirm(false); });

/* ==========================================================================
   向用户提问（ask_user_question）澄清弹窗
   与确认框同款 Promise + resolver 模式；支持 2-4 题、单选卡片 / 多选勾选，
   每题附一个"或直接输入你的回答"的自定义框（自定义文本优先于选项）。
   ========================================================================== */
let askResolver = null;
let askState = null;

/* 题干兼容 question / prompt / text 三种键；选项可为字符串或 {label,description}。 */
function normalizeAskQuestions(raw) {
  if (!Array.isArray(raw)) return [];
  return raw.map((q) => {
    if (q == null) return null;
    if (typeof q === "string") return { question: q, header: "", options: [], multi_select: false };
    if (typeof q !== "object") return null;
    const question = q.question ?? q.prompt ?? q.text;
    if (question == null && !Array.isArray(q.options)) return null;
    const options = (Array.isArray(q.options) ? q.options : []).map((o) => {
      if (o == null) return null;
      if (typeof o === "string") return { label: o, description: "" };
      if (typeof o === "object") {
        const label = o.label ?? o.name ?? o.value;
        if (label == null) return null;
        return { label: String(label), description: String(o.description ?? o.hint ?? "") };
      }
      return null;
    }).filter(Boolean);
    return {
      question: String(question ?? ""),
      header: String(q.header ?? ""),
      options,
      multi_select: q.multi_select === true || q.multiSelect === true,
    };
  }).filter(Boolean);
}

function askQuestion(rawQuestions) {
  const questions = normalizeAskQuestions(rawQuestions);
  if (!questions.length) return Promise.resolve(null);
  if (askResolver) resolveAsk(null); // 上一次提问未收尾又触发：先按取消处理，避免 resolver 串台。
  return new Promise((resolve) => {
    askResolver = resolve;
    askState = { questions };
    const container = $("ask-questions");
    const html = questions.map((q, qi) => {
      const header = q.header ? `<div class="ask-q-header">${esc(q.header)}</div>` : "";
      const title = q.question ? `<div class="ask-q-title">${esc(q.question)}</div>` : "";
      let opts = "";
      if (q.options.length) {
        if (q.multi_select) {
          const items = q.options.map((o, oi) => {
            const desc = o.description ? `<span class="ask-opt-desc">${esc(o.description)}</span>` : "";
            return `<label class="check-inline ask-check" data-qi="${qi}"><input type="checkbox" data-qi="${qi}" data-opt="${oi}" /> <span class="ask-opt-label">${esc(o.label)}</span>${desc}</label>`;
          }).join("");
          opts = `<div class="ask-options multi" data-qi="${qi}">${items}</div>`;
        } else {
          const items = q.options.map((o, oi) => {
            const desc = o.description ? `<span class="tone-card-hint">${esc(o.description)}</span>` : "";
            return `<button type="button" class="tone-card ask-opt-card" data-qi="${qi}" data-opt="${oi}"><span class="tone-card-name">${esc(o.label)}</span>${desc}</button>`;
          }).join("");
          opts = `<div class="ask-options single" data-qi="${qi}">${items}</div>`;
        }
      }
      const custom = `<div class="ask-custom"><input type="text" class="ask-custom-input" data-qi="${qi}" placeholder="或直接输入你的回答" autocomplete="off" /></div>`;
      return `<div class="ask-q" data-qi="${qi}">${header}${title}${opts}${custom}</div>`;
    }).join("");
    // 每次打开都重建 DOM，避免 setHtml 快照命中后残留上次的勾选/激活态。
    HTML_SNAPSHOT.delete(container);
    container.innerHTML = html;
    updateAskSubmit();
    $("ask-modal").hidden = false;
    const firstInput = container.querySelector(".ask-custom-input");
    if (firstInput) setTimeout(() => firstInput.focus(), 0);
  });
}

/* 自定义输入优先：填写后该题选项被忽略，并淡化显示。返回已回答题数。 */
function updateAskSubmit() {
  const root = $("ask-questions");
  if (!root) return 0;
  let answered = 0;
  root.querySelectorAll(".ask-q").forEach((qEl) => {
    const custom = qEl.querySelector(".ask-custom-input");
    const filled = !!(custom && custom.value.trim());
    qEl.classList.toggle("custom-filled", filled);
    if (filled) { answered++; return; }
    const checked = qEl.querySelector(".ask-options.multi input:checked");
    const active = qEl.querySelector(".ask-options.single .tone-card.active");
    if (checked || active) answered++;
  });
  const submit = $("ask-submit");
  if (submit) {
    submit.disabled = answered === 0;
    submit.title = answered === 0 ? "请至少选择或填写一个回答" : "";
  }
  const hint = $("ask-hint");
  if (hint) hint.textContent = answered === 0 ? "至少回答一题：选择选项或直接输入" : `已回答 ${answered} 题`;
  return answered;
}

function collectAskAnswers() {
  const root = $("ask-questions");
  const answers = [];
  if (!root || !askState) return answers;
  askState.questions.forEach((q, qi) => {
    const qEl = root.querySelector(`.ask-q[data-qi="${qi}"]`);
    if (!qEl) return;
    const custom = qEl.querySelector(".ask-custom-input");
    const typed = custom ? custom.value.trim() : "";
    let value = "";
    if (typed) {
      value = typed; // 自定义答复优先，忽略本题选项
    } else if (q.multi_select) {
      const labels = [];
      qEl.querySelectorAll(".ask-options.multi input[data-opt]:checked").forEach((input) => {
        const o = q.options[Number(input.dataset.opt)];
        if (o) labels.push(o.label);
      });
      value = labels.join("; ");
    } else {
      const active = qEl.querySelector(".ask-options.single .tone-card.active[data-opt]");
      const o = active ? q.options[Number(active.dataset.opt)] : null;
      if (o) value = o.label;
    }
    if (value) answers.push({ question_idx: qi, value });
  });
  return answers;
}

function resolveAsk(value) {
  $("ask-modal").hidden = true;
  askState = null;
  const submit = $("ask-submit");
  if (submit) submit.disabled = false;
  if (askResolver) { const r = askResolver; askResolver = null; r(value); }
}

$("ask-submit").addEventListener("click", () => {
  const answers = collectAskAnswers();
  if (!answers.length) { updateAskSubmit(); toast("请至少回答一个问题"); return; }
  resolveAsk(answers);
});
$("ask-cancel").addEventListener("click", () => resolveAsk(null));
$("ask-close").addEventListener("click", () => resolveAsk(null));
$("ask-modal").addEventListener("click", (e) => { if (e.target === $("ask-modal")) resolveAsk(null); });
$("ask-questions").addEventListener("click", (e) => {
  const card = e.target.closest(".ask-opt-card");
  if (card) {
    const box = card.closest(".ask-options");
    box.querySelectorAll(".tone-card").forEach((c) => c.classList.toggle("active", c === card));
    updateAskSubmit();
  }
});
$("ask-questions").addEventListener("change", (e) => {
  const input = e.target.closest("input[type=checkbox]");
  if (!input) return;
  const label = input.closest(".ask-check");
  if (label) label.classList.toggle("checked", input.checked);
  updateAskSubmit();
});
$("ask-questions").addEventListener("input", (e) => {
  if (e.target.classList && e.target.classList.contains("ask-custom-input")) updateAskSubmit();
});

/* ==========================================================================
   主题
   ========================================================================== */
const darkQuery = window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : { matches: false };
if (darkQuery.addEventListener) darkQuery.addEventListener("change", () => { if (state.settings.theme === "system") applyTheme(); });

function effectiveTheme() {
  if (state.settings.theme === "dark") return "dark";
  if (state.settings.theme === "light") return "light";
  return darkQuery.matches ? "dark" : "light";
}
function applyTheme() {
  const mode = effectiveTheme();
  document.documentElement.dataset.theme = mode;
  const use = mode === "dark" ? "#i-moon" : "#i-sun";
  [$("theme-btn"), $("side-theme-btn")].forEach((b) => {
    if (!b) return;
    const u = b.querySelector("use");
    if (u) u.setAttribute("href", use);
  });
  const seg = $("set-theme");
  if (seg) seg.querySelectorAll("button").forEach((b) => b.classList.toggle("active", b.dataset.theme === state.settings.theme));
  applyThemePack();
}
function toggleTheme() {
  state.settings.theme = effectiveTheme() === "dark" ? "light" : "dark";
  saveSettings();
  applyTheme();
}

/* ==========================================================================
   侧栏折叠 / 视图切换
   ========================================================================== */
function setCollapsed(v) {
  state.settings.sidebarCollapsed = !!v;
  saveSettings();
  $("app-view").classList.toggle("collapsed", !!v);
}

const VIEW_TITLES = { chat: "对话", account: "账号管理", providers: "第三方模型", skills: "技能", memory: "记忆", slash: "快捷命令", knowledge: "知识库", experts: "专家", modes: "聊天模式", tasks: "定时任务", connectors: "连接器", local: "本地设置" };
function showView(view) {
  if (!VIEW_TITLES[view]) view = "chat";
  state.view = view;
  if ($("credits-popover") && !$("credits-popover").hidden) closeCreditsPopover();
  document.querySelectorAll(".side-item").forEach((i) => {
    const active = i.dataset.view === view;
    i.classList.toggle("active", active);
    if (active) i.setAttribute("aria-current", "page");
    else i.removeAttribute("aria-current");
  });
  document.querySelectorAll(".view").forEach((v) => v.classList.toggle("active", v.id === "view-" + view));
  $("view-title").textContent = VIEW_TITLES[view];
  document.querySelectorAll(".top-only-chat").forEach((el) => { el.hidden = view !== "chat"; });
  if (view !== "chat") {
    if ($("model-popover")) closeModelPopover();
    if ($("reasoning-popover")) closeReasoningPopover();
    if ($("assist-popover")) closeAssistPopover();
    if ($("ctx-popover")) closeCtxPopover();
    if ($("chat-account-popover")) closeChatAccountPopover();
    if ($("model-info-popover")) closeModelInfoPopover();
  }
  if (view === "providers") { loadModels(); }
  if (view === "skills") { applySkillTab(); loadSkills(); }
  if (view === "memory") { loadMemory(); }
  if (view === "slash") { loadSlashCommands(); }
  if (view === "knowledge") { applyKbTab(); loadKnowledge(); }
  if (view === "experts") { applyExpertTab(); loadExperts(); }
  if (view === "modes") { loadModes(); bindModeManagement(); }
  if (view === "tasks") { loadModels().then(populateTaskModels); loadTasks(); }
  if (view === "connectors") { applyConnTab(); loadConnectors(); }
  if (view === "local") { renderLocalInfo(); renderUsageStats(); loadCreditUsage(); }
  hideSlashPopup();
  closeExpertPopover();
}

/* ==========================================================================
   聊天模式（PTC / 极简 / 创造 / 自定义）—— 本机模式注册表
   ========================================================================== */
let modeList = [];
let modeDefaultId = "standard";
let modePendingImport = null;

async function loadModes() {
  try {
    const data = await api("/api/personal/modes");
    modeList = Array.isArray(data.modes) ? data.modes : [];
    modeDefaultId = data.default_mode_id || "standard";
    renderModes();
    renderModePicker();
    updateModeButton();
  } catch (e) {
    const el = $("modes-msg");
    if (el) el.textContent = "加载失败：" + (e.message || "请稍后重试");
  }
}

function modeLabel(m) { return m && m.name ? m.name : (m && m.id) || ""; }

function renderModes() {
  const box = $("modes-list");
  if (!box) return;
  if (!modeList.length) { box.innerHTML = '<p class="hint">暂无模式</p>'; return; }
  box.innerHTML = modeList.map((m) => {
    const isBuiltin = !!m.builtin;
    const isDefault = m.id === modeDefaultId;
    const tools = m.tool_policy || {};
    const allow = (tools.allow || []).join(", ");
    const code = m.code_mode && m.code_mode.enabled ? " · 代码模式" : "";
    const acts = isBuiltin
      ? `<button class="btn ghost small" data-mode-copy="${esc(m.id)}" type="button">另存为副本</button>`
      : `<button class="btn ghost small" data-mode-edit="${esc(m.id)}" type="button">编辑</button>
         <button class="btn ghost small" data-mode-del="${esc(m.id)}" type="button">删除</button>`;
    return `<div class="memory-item">
      <div class="row"><strong>${esc(modeLabel(m))}</strong><code>${esc(m.id)}</code>
        ${isBuiltin ? '<span class="chip">内置只读</span>' : ''}${isDefault ? '<span class="chip">默认</span>' : ''}</div>
      <p class="hint">${esc(m.summary || "")}${code}</p>
      ${allow ? `<p class="hint">工具：${esc(allow)}</p>` : ''}
      <div class="row">
        ${isDefault ? '' : `<button class="btn small" data-mode-default="${esc(m.id)}" type="button">设为默认</button>`}
        ${acts}
      </div>
    </div>`;
  }).join("");
}

function setModeForm(m) {
  if (!$("mode-id")) return;
  $("mode-id").value = m ? (m.id || "") : "";
  $("mode-id").disabled = !!(m && m.builtin);
  $("mode-name").value = m ? (m.name || "") : "";
  $("mode-summary").value = m ? (m.summary || "") : "";
  $("mode-prompt").value = m ? (m.system_prompt || "") : "";
  const policy = (m && m.tool_policy) || {};
  $("mode-strategy").value = policy.strategy || "preset_base";
  const arr = policy.allow && policy.allow.length ? policy.allow : (policy.deny || []);
  $("mode-tools").value = (arr || []).join(", ");
  $("mode-code").checked = !!(m && m.code_mode && m.code_mode.enabled);
  $("mode-form-title").textContent = m ? "编辑模式：" + modeLabel(m) : "新建模式";
  $("mode-id").focus();
}

function modeFormPayload(idOverride) {
  const strategy = $("mode-strategy").value;
  const tools = $("mode-tools").value.split(/[,，]/).map((s) => s.trim()).filter(Boolean);
  const toolKey = strategy === "blacklist" ? "deny" : "allow";
  const policy = { strategy, keep_critical: true, allow: [], deny: [] };
  if (tools.length && strategy !== "preset_base") policy[toolKey] = tools;
  return {
    id: idOverride || $("mode-id").value.trim(),
    name: $("mode-name").value.trim(),
    summary: $("mode-summary").value.trim(),
    system_prompt: $("mode-prompt").value,
    tool_policy: policy,
    code_mode: { enabled: $("mode-code").checked, runtime: "node", timeout_ms: 30000 },
    params: {},
  };
}

async function saveMode() {
  const id = $("mode-id").value.trim();
  const isEdit = modeList.some((m) => m.id === id && !m.builtin);
  const payload = modeFormPayload(id);
  try {
    const r = isEdit
      ? await api("/api/personal/modes/" + encodeURIComponent(id), "PUT", payload)
      : await api("/api/personal/modes", "POST", payload);
    const msg = $("modes-msg");
    if (msg) msg.textContent = "已保存：" + modeLabel(r.mode || payload) + ((r.warnings || []).length ? "（" + r.warnings.length + " 条告警）" : "");
    setModeForm(null);
    await loadModes();
  } catch (e) {
    const msg = $("modes-msg");
    if (msg) msg.textContent = "保存失败：" + (e.message || "请稍后重试");
  }
}

async function deleteMode(id) {
  try {
    await api("/api/personal/modes/" + encodeURIComponent(id), "DELETE");
    await loadModes();
  } catch (e) {
    const msg = $("modes-msg");
    if (msg) msg.textContent = "删除失败：" + (e.message || "请稍后重试");
  }
}

async function setDefaultMode(id) {
  try {
    await api("/api/personal/modes/" + encodeURIComponent(id) + "/default", "POST");
    await loadModes();
  } catch (e) {
    const msg = $("modes-msg");
    if (msg) msg.textContent = "设置失败：" + (e.message || "请稍后重试");
  }
}

async function previewModeImport() {
  const raw = $("mode-import-text").value;
  const msg = $("mode-import-msg");
  try {
    const r = await api("/api/personal/modes/import/preview", "POST", { raw });
    modePendingImport = r.modes;
    msg.textContent = "校验通过：" + r.modes.length + " 个模式" + ((r.warnings || []).length ? " · " + r.warnings.join("；") : "");
    $("mode-import-commit").hidden = false;
  } catch (e) {
    modePendingImport = null;
    msg.textContent = "校验失败：" + (e.message || "请稍后重试");
    $("mode-import-commit").hidden = true;
  }
}

async function commitModeImport() {
  if (!modePendingImport) return;
  try {
    const r = await api("/api/personal/modes/import/commit", "POST", { modes: modePendingImport });
    $("mode-import-msg").textContent = "已导入：" + r.imported.join(", ");
    $("mode-import-commit").hidden = true;
    modePendingImport = null;
    await loadModes();
  } catch (e) {
    $("mode-import-msg").textContent = "导入失败：" + (e.message || "请稍后重试");
  }
}

function bindModeManagement() {
  const list = $("modes-list");
  if (list && !list.dataset.bound) {
    list.dataset.bound = "1";
    list.addEventListener("click", (e) => {
      const t = e.target;
      let el = t.closest("[data-mode-default]");
      if (el) { setDefaultMode(el.dataset.modeDefault); return; }
      el = t.closest("[data-mode-copy]");
      if (el) {
        const m = modeList.find((x) => x.id === el.dataset.modeCopy);
        if (m) setModeForm({ ...m, id: m.id + "-copy", name: m.name + "（副本）", builtin: false });
        return;
      }
      el = t.closest("[data-mode-edit]");
      if (el) {
        const m = modeList.find((x) => x.id === el.dataset.modeEdit);
        if (m) setModeForm(m);
        return;
      }
      el = t.closest("[data-mode-del]");
      if (el) { deleteMode(el.dataset.modeDel); }
    });
  }
  const bindOnce = (id, fn) => { const el = $(id); if (el && !el.dataset.bound) { el.dataset.bound = "1"; el.addEventListener("click", fn); } };
  bindOnce("mode-save-btn", saveMode);
  bindOnce("mode-reset-btn", () => setModeForm(null));
  bindOnce("mode-import-preview", previewModeImport);
  bindOnce("mode-import-commit", commitModeImport);
}

function currentModeId() {
  const s = currentSession();
  return (s && s.modeId) || modeDefaultId || "standard";
}

function updateModeButton() {
  const label = $("mode-btn-label");
  if (!label) return;
  const id = currentModeId();
  const m = modeList.find((x) => x.id === id);
  label.textContent = m ? modeLabel(m) : (id || "标准");
}

function renderModePicker() {
  const box = $("mode-pop-list");
  if (!box) return;
  const active = currentModeId();
  box.innerHTML = modeList.map((m) => {
    const selected = m.id === active ? " active" : "";
    return `<button class="mode-opt${selected}" data-mode-pick="${esc(m.id)}" type="button" title="${esc(m.summary || "")}">
      <span class="mode-opt-name">${esc(modeLabel(m))}</span>
      ${m.builtin ? '<span class="chip">内置</span>' : ''}
      ${m.id === modeDefaultId ? '<span class="chip">默认</span>' : ''}
    </button>`;
  }).join("") || '<p class="hint">加载中…</p>';
}

function openModePopover(anchor) {
  renderModePicker();
  const pop = $("mode-popover");
  if (!pop || !anchor) return;
  const r = anchor.getBoundingClientRect();
  pop.hidden = false;
  const left = Math.max(8, Math.min(r.left, window.innerWidth - pop.offsetWidth - 8));
  const top = r.top - pop.offsetHeight - 6;
  pop.style.left = left + "px";
  pop.style.top = (top > 8 ? top : r.bottom + 6) + "px";
}

function closeModePopover() {
  const pop = $("mode-popover");
  if (pop) pop.hidden = true;
}

async function applyModeToSession(id, includeCurrent) {
  const s = currentSession();
  if (s) {
    s.modeId = id;
    saveChatStore();
    updateModeButton();
    toast("已切换到" + (modeList.find((m) => m.id === id) ? modeLabel(modeList.find((m) => m.id === id)) : id) + (includeCurrent ? "（含当前会话）" : "（新会话生效）"));
  }
  closeModePopover();
}

function bindModePicker() {
  const btn = $("mode-btn");
  if (btn && !btn.dataset.bound) {
    btn.dataset.bound = "1";
    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      if ($("mode-popover").hidden) openModePopover(btn); else closeModePopover();
    });
  }
  const list = $("mode-pop-list");
  if (list && !list.dataset.bound) {
    list.dataset.bound = "1";
    list.addEventListener("click", (e) => {
      const opt = e.target.closest("[data-mode-pick]");
      if (!opt) return;
      applyModeToSession(opt.dataset.modePick, false);
    });
  }
  const close = $("mode-popover-close");
  if (close && !close.dataset.bound) { close.dataset.bound = "1"; close.addEventListener("click", closeModePopover); }
  const manage = $("mode-manage-btn");
  if (manage && !manage.dataset.bound) {
    manage.dataset.bound = "1";
    manage.addEventListener("click", () => { closeModePopover(); showView("modes"); });
  }
}

/* ==========================================================================
   对话存储（按账号 / 游客隔离，最多保留 30 个会话 / 200 条消息）
   ========================================================================== */
const CHAT_STORE_PREFIX = "ferriocto.chat.v1:";
const CHAT_SESSION_LIMIT = 30;
const CHAT_MESSAGE_LIMIT = 200;
// 大窗口模型下 70% 阈值意味着烧掉 9 万 token 才压缩；历史本身超这个预算就提前压。
const HISTORY_COMPACT_TOKENS = 12000;

function entered() { return !!(state.active || state.guest); }
function chatScope() {
  if (state.guest) return "guest";
  if (state.active && state.active.id) return "acct:" + state.active.id;
  return "anon";
}
function chatStorageKey() { return CHAT_STORE_PREFIX + chatScope(); }

function newSession() {
  return {
    id: "s" + Date.now().toString(36) + Math.random().toString(36).slice(2, 6),
    title: "新对话",
    model: "",
    messages: [],
    updatedAt: Date.now(),
    createdAt: Date.now(),
    pinned: false,
    expertId: "",
    // Agent mode snapshot for this conversation. Empty follows the global default.
    modeId: "",
    // Which WorkBuddy account this conversation spends credits from. Empty
    // means "follow the global login". Never a token — just an account id.
    accountId: "",
    // 上下文压缩：更早的对话被压成摘要后存这里；compactDone 为已压缩（不再发送）的消息条数。
    compact: null,
  };
}

function normalizeMessage(m) {
  const out = {
    role: m.role,
    content: typeof m.content === "string" ? m.content : String(m.content ?? ""),
    ts: typeof m.ts === "number" ? m.ts : Date.now(),
  };
  if (m.model) out.model = String(m.model);
  if (m.reasoning) out.reasoning = String(m.reasoning);
  if (m.reasoningEffortLabel) out.reasoningEffortLabel = String(m.reasoningEffortLabel);
  if (m.usage && typeof m.usage === "object") out.usage = m.usage;
  if (Array.isArray(m.toolCalls) && m.toolCalls.length) {
    out.toolCalls = m.toolCalls
      .filter((t) => t && typeof t === "object")
      .map((t) => ({ id: String(t.id || ""), name: String(t.name || ""), arguments: String(t.arguments || ""), result: String(t.result || "") }))
      .slice(0, 16);
  }
  if (m.feedback === "up" || m.feedback === "down") out.feedback = m.feedback;
  if (m.compacted) out.compacted = true;
  if (Array.isArray(m.files) && m.files.length) {
    out.files = m.files
      .filter((f) => f && (typeof f.text === "string" || (f.kind === "image" && typeof f.data_url === "string")))
      .map((f) => f.kind === "image"
        ? { kind: "image", name: String(f.name || "图片"), size: Number(f.size) || 0, data_url: f.data_url, id: typeof f.id === "string" ? f.id : "" }
        : { name: String(f.name || "附件"), size: Number(f.size) || 0, text: f.text });
  }
  return out;
}

function normalizeSession(s) {
  return {
    id: typeof s.id === "string" && s.id ? s.id : newSession().id,
    title: typeof s.title === "string" && s.title ? s.title : "新对话",
    model: typeof s.model === "string" ? s.model : "",
    messages: Array.isArray(s.messages)
      ? s.messages.filter((m) => m && (m.role === "user" || m.role === "assistant")).map(normalizeMessage)
      : [],
    updatedAt: typeof s.updatedAt === "number" ? s.updatedAt : Date.now(),
    createdAt: typeof s.createdAt === "number" ? s.createdAt : (typeof s.updatedAt === "number" ? s.updatedAt : Date.now()),
    pinned: s.pinned === true,
    expertId: typeof s.expertId === "string" ? s.expertId : "",
    accountId: typeof s.accountId === "string" && s.accountId !== "guest" ? s.accountId : "",
    compact: s.compact && typeof s.compact === "object" && typeof s.compact.summary === "string" && s.compact.summary
      ? {
          summary: s.compact.summary,
          compressedCount: Math.max(0, Number(s.compact.compressedCount) || 0),
          savedTokens: Math.max(0, Number(s.compact.savedTokens) || 0),
          at: Number(s.compact.at) || Date.now(),
        }
      : null,
  };
}

function currentSession() {
  let s = state.sessions.find((x) => x.id === state.sessionId);
  if (!s) {
    s = newSession();
    state.sessions.unshift(s);
    state.sessionId = s.id;
    state.messages = s.messages;
  }
  return s;
}

function loadChatStore() {
  let sessions = [];
  let activeId = "";
  try {
    const raw = localStorage.getItem(chatStorageKey());
    const data = raw ? JSON.parse(raw) : null;
    if (data && Array.isArray(data.sessions)) {
      sessions = data.sessions.filter((s) => s && typeof s.id === "string" && Array.isArray(s.messages)).map(normalizeSession);
      activeId = typeof data.activeId === "string" ? data.activeId : "";
    }
  } catch { /* ignore corrupt storage */ }
  if (!sessions.length) sessions = [newSession()];
  state.sessions = sessions.slice(0, CHAT_SESSION_LIMIT);
  const active = state.sessions.find((s) => s.id === activeId) || state.sessions[0];
  state.sessionId = active.id;
  state.messages = active.messages;
  state.model = active.model || "";
  state.editingIdx = -1;
}

function cleanSessionForStore(s) {
  return {
    ...s,
    messages: s.messages.map((m) => {
      if (!m.pending && !m.error && !m.stopped) return m;
      const c = { ...m };
      delete c.pending; delete c.error; delete c.stopped;
      return c;
    }),
  };
}

/** Persist an explicit session list for the current scope. Returns false when
 *  storage is unavailable or the quota would be exceeded. */
function persistChatSessions(sessions, activeId) {
  if (!entered()) return false;
  try {
    const ordered = sessions.slice().sort((a, b) => {
      if (!!b.pinned !== !!a.pinned) return b.pinned ? 1 : -1;
      return (b.updatedAt || 0) - (a.updatedAt || 0);
    }).slice(0, CHAT_SESSION_LIMIT);
    const data = {
      activeId,
      sessions: ordered.map(cleanSessionForStore),
    };
    localStorage.setItem(chatStorageKey(), JSON.stringify(data));
    return true;
  } catch {
    return false;
  }
}

function saveChatStore() {
  if (!entered()) return false;
  let ok = false;
  try {
    const cur = currentSession();
    cur.messages = state.messages;
    if (state.model) cur.model = state.model;
    cur.updatedAt = Date.now();
    if (cur.messages.length > CHAT_MESSAGE_LIMIT) {
      cur.messages = cur.messages.slice(-CHAT_MESSAGE_LIMIT);
      state.messages = cur.messages;
    }
    ok = persistChatSessions(state.sessions, state.sessionId);
  } catch { /* storage may be unavailable or full */ }
  renderSessionList();
  return ok;
}

/* ---------- 会话列表渲染（置顶 / 时间分组 / 搜索 / 重命名） ---------- */
function dayBucket(ts) {
  const d = new Date(ts || Date.now());
  const now = new Date();
  const startOfToday = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const startOfYesterday = startOfToday - 86400000;
  const t = d.getTime();
  if (t >= startOfToday) return "今天";
  if (t >= startOfYesterday) return "昨天";
  if (t >= startOfToday - 7 * 86400000) return "7 天内";
  return "更早";
}

function sessionMatches(s, q) {
  if (!q) return true;
  if ((s.title || "").toLowerCase().includes(q)) return true;
  return (s.messages || []).some((m) => (m.content || "").toLowerCase().includes(q));
}

function sessionItemHtml(s) {
  const active = s.id === state.sessionId;
  if (state.renamingId === s.id) {
    return `<div class="session-item ${active ? "active" : ""}" data-session="${esc(s.id)}" role="listitem">
      <input class="session-rename-input" data-rename-input="${esc(s.id)}" value="${esc(s.title || "新对话")}" maxlength="80" />
    </div>`;
  }
  return `<div class="session-item ${active ? "active" : ""}" data-session="${esc(s.id)}" role="listitem" title="${esc(s.title || "新对话")}">
    ${s.pinned ? '<span class="pin-mark"><svg class="ic"><use href="#i-pin"/></svg></span>' : ""}
    <span class="session-title">${esc(s.title || "新对话")}</span>
    <span class="session-actions">
      <button class="session-act ${s.pinned ? "pinned" : ""}" data-act="pin" data-id="${esc(s.id)}" title="${s.pinned ? "取消置顶" : "置顶"}"><svg class="ic"><use href="#i-pin"/></svg></button>
      <button class="session-act" data-act="rename" data-id="${esc(s.id)}" title="重命名"><svg class="ic"><use href="#i-pencil"/></svg></button>
      <button class="session-act" data-act="del" data-id="${esc(s.id)}" title="删除"><svg class="ic"><use href="#i-trash"/></svg></button>
    </span>
  </div>`;
}

function renderSessionList() {
  const box = $("session-list");
  if (!box) return;
  const q = state.search.trim().toLowerCase();
  const list = state.sessions.slice().filter((s) => sessionMatches(s, q));
  const countEl = $("session-count");
  if (countEl) countEl.textContent = list.length ? String(list.length) : "";
  if (!list.length) {
    setHtml(box, `<div class="session-empty">${q ? "没有匹配的会话" : "暂无会话，点击「新对话」开始"}</div>`);
    return;
  }
  const byUpdated = (a, b) => (b.updatedAt || 0) - (a.updatedAt || 0);
  const pinned = list.filter((s) => s.pinned).sort(byUpdated);
  const rest = list.filter((s) => !s.pinned).sort(byUpdated);
  let html = "";
  if (pinned.length) {
    html += `<div class="session-group"><div class="session-group-title">置顶</div>${pinned.map(sessionItemHtml).join("")}</div>`;
  }
  if (q) {
    html += `<div class="session-group"><div class="session-group-title">搜索结果</div>${rest.map(sessionItemHtml).join("")}</div>`;
  } else {
    const buckets = new Map();
    rest.forEach((s) => {
      const key = dayBucket(s.updatedAt);
      if (!buckets.has(key)) buckets.set(key, []);
      buckets.get(key).push(s);
    });
    ["今天", "昨天", "7 天内", "更早"].forEach((key) => {
      const items = buckets.get(key);
      if (items && items.length) {
        html += `<div class="session-group"><div class="session-group-title">${key}</div>${items.map(sessionItemHtml).join("")}</div>`;
      }
    });
  }
  setHtml(box, html);
  const renaming = box.querySelector(".session-rename-input");
  if (renaming) {
    renaming.focus();
    renaming.select();
  }
}

function switchSession(id) {
  if (id === state.sessionId) return;
  if (sending) { toast("正在生成，请先停止或等待完成"); return; }
  saveChatStore();
  const s = state.sessions.find((x) => x.id === id);
  if (!s) return;
  state.sessionId = s.id;
  state.messages = s.messages;
  state.model = s.model || "";
  state.expertId = s.expertId || "";
  state.editingIdx = -1;
  updateModelUI();
  updateExpertUI();
  renderMessages();
  renderSessionList();
  updateChatSub();
}

async function deleteSession(id) {
  const s = state.sessions.find((x) => x.id === id);
  if (!s) return;
  const ok = await askConfirm("删除会话", `确定删除「${s.title || "新对话"}」吗？该会话的聊天记录将从本机移除，且无法恢复。`, "删除");
  if (!ok) return;
  const idx = state.sessions.findIndex((x) => x.id === id);
  if (idx < 0) return;
  if (id === state.sessionId && sending) stopStreaming();
  state.sessions.splice(idx, 1);
  if (!state.sessions.length) state.sessions.push(newSession());
  if (state.sessionId === id) {
    const next = state.sessions[0];
    state.sessionId = next.id;
    state.messages = next.messages;
    state.model = next.model || "";
    state.editingIdx = -1;
    updateModelUI();
    renderMessages();
  }
  saveChatStore();
  renderSessionList();
  toast("会话已删除");
}

function pinSession(id) {
  const s = state.sessions.find((x) => x.id === id);
  if (!s) return;
  s.pinned = !s.pinned;
  saveChatStore();
  renderSessionList();
  toast(s.pinned ? "已置顶" : "已取消置顶");
}

function commitRename(id, value) {
  const s = state.sessions.find((x) => x.id === id);
  state.renamingId = "";
  if (!s) { renderSessionList(); return; }
  const title = String(value || "").replace(/\s+/g, " ").trim().slice(0, 80);
  if (title && title !== s.title) {
    s.title = title;
    saveChatStore();
    updateChatSub();
    if (state.view === "chat") { /* title shown in session list & export */ }
  }
  renderSessionList();
}

function newChat() {
  if (sending) { toast("正在生成，请先停止或等待完成"); return; }
  const cur = currentSession();
  if (!cur.messages.length) {
    showView("chat");
    renderMessages();
    $("prompt").focus();
    return;
  }
  const s = newSession();
  s.model = state.model;
  state.sessions.unshift(s);
  state.sessionId = s.id;
  state.messages = s.messages;
  state.expertId = "";
  state.editingIdx = -1;
  updateExpertUI();
  saveChatStore();
  renderSessionList();
  renderMessages();
  showView("chat");
  updateChatSub();
  $("prompt").focus();
}

/* ==========================================================================
   欢迎页 & 快捷提示
   ========================================================================== */
const QUICK_PROMPTS = [
  { title: "总结要点", desc: "把一段长内容压缩成清晰要点", icon: "i-file", prompt: "请总结下面内容的核心要点，用简洁的中文分条列出：\n\n" },
  { title: "润色文字", desc: "改写得更通顺、更专业", icon: "i-pencil", prompt: "请帮我润色下面这段文字，使其更通顺、专业，并说明主要修改点：\n\n" },
  { title: "审查代码", desc: "找出潜在 bug 与改进点", icon: "i-sparkles", prompt: "请审查下面的代码，指出潜在问题、风险和可改进之处，并给出修改后的示例：\n\n" },
  { title: "头脑风暴", desc: "快速发散多个可行方案", icon: "i-info", prompt: "请围绕以下主题做一次头脑风暴，给出 5 个可行方案，并各用一句话说明优缺点：\n\n" },
];

function welcomeHtml() {
  return `<div class="welcome">
    <img class="mascot mascot--md welcome-mascot" src="/assets/img/ferriocto-mascot.png" alt="FerriOcto 吉祥物：Rust 螃蟹与 Octo 章鱼伙伴" />
    <h2>我可以帮你做什么？</h2>
    <p class="hint">在下方选择模型并输入消息。${state.guest ? "游客模式可使用第三方模型。" : "已登录 WorkBuddy，可使用官方模型与第三方模型。"}</p>
    <div class="quick-grid">
      ${QUICK_PROMPTS.map((q, i) => `<button class="quick-card" type="button" data-quick="${i}">
        <span class="q-title"><svg class="ic"><use href="#${q.icon}"/></svg>${esc(q.title)}</span>
        <span class="q-desc">${esc(q.desc)}</span>
      </button>`).join("")}
    </div>
  </div>`;
}

/* ==========================================================================
   Markdown 渲染（先转义再套有限语法，防 XSS）
   ========================================================================== */
function inlineMd(text) {
  return String(text)
    .split(/(`[^`\n]+`)/g)
    .map((part) => {
      if (part.length > 2 && part.startsWith("`") && part.endsWith("`")) {
        return `<code>${esc(part.slice(1, -1))}</code>`;
      }
      let s = esc(part);
      s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
      s = s.replace(/(^|[\s(])\*([^*\n]+)\*(?=[\s).,!?:;]|$)/g, "$1<em>$2</em>");
      s = s.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>');
      return s;
    })
    .join("");
}

function codeBlockHtml(lang, code) {
  return `<pre class="code-block"><div class="code-head"><span>${esc(lang || "code")}</span>`
    + `<button class="btn ghost small copy-code" type="button">复制</button></div>`
    + `<code>${esc(code)}</code></pre>`;
}

function textBlockHtml(text) {
  const lines = String(text).replace(/^\n+|\n+$/g, "").split("\n");
  const out = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }
    const head = /^(#{1,4})\s+(.*)$/.exec(line);
    if (head) {
      out.push(`<div class="md-h md-h${head[1].length}">${inlineMd(head[2])}</div>`);
      i++;
      continue;
    }
    if (/^\s*>\s?/.test(line)) {
      const quote = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        quote.push(lines[i].replace(/^\s*>\s?/, ""));
        i++;
      }
      out.push(`<blockquote>${quote.map(inlineMd).join("<br>")}</blockquote>`);
      continue;
    }
    if (/^\s*[-*+]\s+/.test(line) || /^\s*\d+[.)]\s+/.test(line)) {
      const ordered = /^\s*\d+[.)]\s+/.test(line);
      const items = [];
      while (i < lines.length && (/^\s*[-*+]\s+/.test(lines[i]) || /^\s*\d+[.)]\s+/.test(lines[i]))) {
        const item = lines[i].replace(/^\s*(?:[-*+]|\d+[.)])\s+/, "");
        items.push(`<li>${inlineMd(item)}</li>`);
        i++;
      }
      out.push(ordered ? `<ol>${items.join("")}</ol>` : `<ul>${items.join("")}</ul>`);
      continue;
    }
    const para = [line];
    i++;
    while (i < lines.length && lines[i].trim()
      && !/^(#{1,4})\s+/.test(lines[i])
      && !/^\s*>\s?/.test(lines[i])
      && !/^\s*([-*+]|\d+[.)])\s+/.test(lines[i])) {
      para.push(lines[i]);
      i++;
    }
    out.push(`<p>${para.map(inlineMd).join("<br>")}</p>`);
  }
  return out.join("");
}

function renderMarkdown(text) {
  const src = String(text ?? "").replace(/\r\n?/g, "\n");
  const parts = [];
  const fence = /```([^\n`]*)\n?([\s\S]*?)```/g;
  let last = 0;
  let m;
  while ((m = fence.exec(src))) {
    if (m.index > last) parts.push({ type: "text", value: src.slice(last, m.index) });
    parts.push({ type: "code", lang: m[1].trim(), value: m[2].replace(/\n$/, "") });
    last = fence.lastIndex;
  }
  if (last < src.length) parts.push({ type: "text", value: src.slice(last) });
  return parts.map((p) => (p.type === "code" ? codeBlockHtml(p.lang, p.value) : textBlockHtml(p.value))).join("");
}

async function copyText(text) {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch (e) { /* 剪贴板权限不可用时走降级方案 */ }
  }
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.style.position = "fixed";
  ta.style.opacity = "0";
  document.body.appendChild(ta);
  ta.select();
  let ok = false;
  try { ok = document.execCommand("copy"); } catch (e) { ok = false; }
  ta.remove();
  if (!ok) throw new Error("剪贴板不可用");
}

/* ==========================================================================
   模型图标（官方模型统一使用 WorkBuddy 标识；第三方按名称/协议/地址/模型推断）
   ========================================================================== */
const PROVIDER_LOGO_DIR = "/assets/img/providers/";
const OFFICIAL_LOGO = PROVIDER_LOGO_DIR + "workbuddy.png";
const CUSTOM_LOGO = PROVIDER_LOGO_DIR + "custom-provider.svg";
const PROVIDER_LOGO_RULES = [
  [/(^|[^a-z])(claude|anthropic)([^a-z]|$)/, "anthropic.png"],
  [/(^|[^a-z])gemini([^a-z]|$)/, "gemini.png"],
  [/(^|[^a-z])(gpt|openai|chatgpt|o1|o3|o4)([^a-z]|$)/, "openai.png"],
  [/(^|[^a-z])deepseek([^a-z]|$)/, "deepseek.png"],
  [/(^|[^a-z])(glm|zhipu|chatglm)([^a-z]|$)/, "zhipu.png"],
  [/(^|[^a-z])(kimi|moonshot)([^a-z]|$)/, "moonshot.webp"],
  [/(^|[^a-z])(qwen|qwq|dashscope|tongyi|aliyun)([^a-z]|$)/, "dashscope.png"],
  [/(^|[^a-z])(hunyuan|hy3|hy4)([^a-z]|$)/, "hunyuan.svg"],
  [/(^|[^a-z])minimax([^a-z]|$)/, "minimax.png"],
  [/(^|[^a-z])mimo([^a-z]|$)/, "mimo.svg"],
  [/(^|[^a-z])(doubao|volc|ark)([^a-z]|$)/, "volces.svg"],
  [/(^|[^a-z])groq([^a-z]|$)/, "groq.png"],
  [/(^|[^a-z])silicon([^a-z]|$)/, "silicon.png"],
  [/(^|[^a-z])openrouter([^a-z]|$)/, "openrouter.png"],
  [/(^|[^a-z])ollama([^a-z]|$)/, "ollama.png"],
  [/(^|[^a-z])modelscope([^a-z]|$)/, "modelscope.png"],
  [/(^|[^a-z])(iflytek|spark|xinghuo)([^a-z]|$)/, "iflytek.svg"],
  [/(^|[^a-z])yuanbao([^a-z]|$)/, "yuanbao.svg"],
  [/(^|[^a-z])magpie([^a-z]|$)/, "magpie.svg"],
  [/(^|[^a-z])google([^a-z]|$)/, "google.svg"],
  [/(^|[^a-z])tencent([^a-z]|$)/, "tencent-cloud-ti.png"],
];
function logoForText(text) {
  const s = String(text || "").toLowerCase();
  for (const [re, file] of PROVIDER_LOGO_RULES) {
    if (re.test(s)) return PROVIDER_LOGO_DIR + file;
  }
  return "";
}
function providerLogoOf(provider, modelId) {
  const text = [provider && provider.name, provider && provider.kind, provider && provider.base_url, modelId]
    .filter(Boolean)
    .join(" ");
  return logoForText(text) || CUSTOM_LOGO;
}
function modelIconSrc(value) {
  if (!value) return OFFICIAL_LOGO;
  const entry = modelEntries().find((e) => e.value === value);
  if (entry) return entry.icon || CUSTOM_LOGO;
  if (value.startsWith("official/") || value.startsWith("workbuddy/")) return OFFICIAL_LOGO;
  return logoForText(value) || CUSTOM_LOGO;
}
function modelIconImg(src, cls) {
  const fallback = CUSTOM_LOGO;
  return `<img class="${cls || "model-ic"}" src="${esc(src || fallback)}" alt="" loading="lazy" data-fallback="logo" />`;
}
function modelTagHtml(value) {
  if (!value) return "";
  return `<span class="msg-tag model-tag">${modelIconImg(modelIconSrc(value), "model-ic xs")}<span>${esc(modelLabel(value))}</span></span>`;
}

/* ==========================================================================
   思考模式 / 思考强度
   ========================================================================== */
const REASONING_KEY = "ferriocto.reasoning.v1";
const EFFORT_LABELS = { minimal: "极低", low: "低", medium: "中", high: "高", xhigh: "超高", max: "最高" };
const MODE_LABELS = { auto: "自动", enabled: "开启", disabled: "关闭" };

function loadReasoningPrefs() {
  try {
    const raw = localStorage.getItem(REASONING_KEY);
    const data = raw ? JSON.parse(raw) : {};
    return data && typeof data === "object" ? data : {};
  } catch { return {}; }
}
function saveReasoningPrefs() {
  try { localStorage.setItem(REASONING_KEY, JSON.stringify(state.reasoning || {})); } catch { /* ignore */ }
}
function effortLabel(effort) { return EFFORT_LABELS[effort] || effort || ""; }

function normalizeReasoningConfig(cap) {
  if (!cap || typeof cap !== "object" || cap.supported === false) return null;
  const efforts = Array.isArray(cap.efforts)
    ? cap.efforts.map((e) => String(e).toLowerCase()).filter(Boolean)
    : [];
  const statusOnly = cap.adapter === "status_only" || (!cap.toggle && efforts.length === 0);
  return {
    toggle: cap.toggle === true && !statusOnly,
    defaultMode: cap.default_mode === "disabled" ? "disabled" : cap.default_mode === "enabled" ? "enabled" : "auto",
    efforts,
    defaultEffort: cap.default_effort ? String(cap.default_effort).toLowerCase() : "",
    adapter: cap.adapter || "",
    statusOnly,
  };
}
function reasoningForModel(value) {
  if (!value) return null;
  const entry = modelEntries().find((e) => e.value === value);
  if (!entry) return null;
  const cap = normalizeReasoningConfig(entry.reasoning);
  if (!cap) return null;
  const saved = (state.reasoning || {})[value] || {};
  let mode = saved.mode || cap.defaultMode || "auto";
  if (cap.statusOnly) mode = "enabled";
  else if (mode === "disabled" && !cap.toggle) mode = cap.defaultMode === "auto" ? "auto" : "enabled";
  let effort = saved.effort !== undefined ? saved.effort : (cap.defaultEffort || "");
  if (effort && cap.efforts.length && !cap.efforts.includes(effort)) effort = cap.defaultEffort || "";
  if (cap.statusOnly) effort = "";
  return { cap, mode, effort };
}
function reasoningSummary(entry) {
  const cap = normalizeReasoningConfig(entry.reasoning);
  if (!cap) return "";
  if (cap.statusOnly) return "始终推理";
  const saved = (state.reasoning || {})[entry.value] || {};
  const mode = saved.mode || cap.defaultMode || "auto";
  const effort = saved.effort !== undefined ? saved.effort : cap.defaultEffort;
  if (mode === "disabled") return "关闭";
  if (effort) return effortLabel(effort);
  return MODE_LABELS[mode] || mode;
}
function reasoningButtonText(rs) {
  if (!rs) return "";
  if (rs.cap.statusOnly) return "始终推理";
  if (rs.mode === "disabled") return "思考 · 关闭";
  if (rs.effort) return "思考 · " + effortLabel(rs.effort);
  return "思考 · " + (MODE_LABELS[rs.mode] || rs.mode);
}
function reasoningPayloadForModel(value) {
  const rs = reasoningForModel(value);
  if (!rs) return null;
  if (rs.cap.statusOnly) return { mode: "enabled", effort: "" };
  return { mode: rs.mode, effort: rs.effort };
}
/** Human-readable reasoning tag for a message bubble ("思考关闭" / "思考 高" / …). */
function reasoningEffortLabelForModel(value) {
  const rp = reasoningPayloadForModel(value);
  if (!rp) return "";
  if (rp.mode === "disabled") return "思考关闭";
  if (rp.effort) return "思考 " + effortLabel(rp.effort);
  if (rp.mode === "enabled") return "思考开启";
  return "思考自动";
}
function updateReasoningUI() {
  const btn = $("reasoning-btn");
  const label = $("reasoning-btn-label");
  if (!btn || !label) return;
  const rs = state.model ? reasoningForModel(state.model) : null;
  if (!rs) { btn.hidden = true; return; }
  btn.hidden = false;
  label.textContent = reasoningButtonText(rs);
  const isDefault = rs.cap.statusOnly
    || (rs.mode === (rs.cap.defaultMode || "auto")
      && (rs.effort || "") === (rs.cap.defaultEffort || ""));
  btn.classList.toggle("on", !isDefault);
  btn.title = "思考模式：" + (MODE_LABELS[rs.mode] || rs.mode)
    + (rs.effort ? " · 思考强度：" + effortLabel(rs.effort) + " (" + rs.effort + ")" : "");
}
function updateReasoningPrefs(value, patch) {
  if (!state.reasoning) state.reasoning = {};
  const cur = state.reasoning[value] || {};
  state.reasoning[value] = { ...cur, ...patch };
  saveReasoningPrefs();
  updateReasoningUI();
  if (!$("model-popover").hidden) renderModelList();
  if (!$("reasoning-popover").hidden) renderReasoningPanel();
  if ($("model-info-popover") && !$("model-info-popover").hidden) renderModelInfoPanel();
}

function positionPopoverAbove(pop, anchor, width) {
  const rect = anchor.getBoundingClientRect();
  const w = Math.min(width || 340, window.innerWidth - 24);
  let left = rect.left;
  if (left + w > window.innerWidth - 12) left = window.innerWidth - w - 12;
  if (left < 12) left = 12;
  pop.style.left = left + "px";
  pop.style.width = w + "px";
  pop.style.bottom = Math.max(12, window.innerHeight - rect.top + 8) + "px";
  pop.style.top = "auto";
  pop.style.maxHeight = Math.max(220, Math.min(460, rect.top - 24)) + "px";
}

/* 思考弹层与模型选择弹层同款结构：分组标题 + .model-option 行 + 右侧选中勾。 */
function reasoningOptionHtml(attrs, label, raw, sub, selected) {
  return `<button type="button" class="model-option ${selected ? "selected" : ""}" ${attrs}>
      <span class="m-text"><span class="m-name">${label}${raw ? ` <span class="effort-raw">${esc(raw)}</span>` : ""}</span>${sub ? `<span class="m-sub">${esc(sub)}</span>` : ""}</span>
      ${selected ? '<span class="m-check"><svg class="ic"><use href="#i-check"/></svg></span>' : ""}
    </button>`;
}
function renderReasoningPanel() {
  const box = $("reasoning-panel");
  if (!box) return;
  const value = state.reasoningPanelModel || state.model;
  const entry = modelEntries().find((e) => e.value === value);
  const rs = value ? reasoningForModel(value) : null;
  if (!entry || !rs) {
    setHtml(box, '<div class="model-empty">当前模型没有思考选项</div>');
    return;
  }
  const cap = rs.cap;
  let html = `<div class="model-group-title">${esc(entry.label)}${entry.providerName || entry.group ? ` · ${esc(entry.providerName || entry.group)}` : ""}</div>`;
  if (cap.statusOnly) {
    html += reasoningOptionHtml("data-reasoning-always", "始终推理", "", "该模型固定开启深度思考，无法关闭", true);
    setHtml(box, html);
    return;
  }
  const modes = cap.toggle ? ["auto", "enabled", "disabled"] : ["auto", "enabled"];
  html += modes.map((m) => reasoningOptionHtml(
    `data-reasoning-mode="${m}"`,
    MODE_LABELS[m],
    m === "auto" ? "（由模型决定）" : "",
    m === "auto" ? "由模型根据问题自行决定是否思考" : (m === "enabled" ? "本轮开启思考" : "本轮关闭思考"),
    rs.mode === m,
  )).join("");
  if (cap.efforts.length) {
    html += `<div class="model-group-title">思考强度档位</div>`;
    html += tierChoiceHtml(entry, rs);
    html += `<div class="model-empty">思考强度越高回答越深入，耗时与 token 消耗也越高；选择强度会自动开启思考。档位仅取自模型出厂配置，选择后立即保存并生效。</div>`;
  }
  setHtml(box, html);
}
function openReasoningPopover(anchorEl, modelValue) {
  const pop = $("reasoning-popover");
  const anchor = anchorEl || $("reasoning-btn");
  state.reasoningPanelModel = modelValue || state.model;
  if ($("model-popover")) closeModelPopover();
  if ($("assist-popover")) closeAssistPopover();
  if ($("ctx-popover")) closeCtxPopover();
  if ($("chat-account-popover")) closeChatAccountPopover();
  if ($("model-info-popover")) closeModelInfoPopover();
  renderReasoningPanel();
  pop.hidden = false;
  positionPopoverAbove(pop, anchor, 320);
}
function closeReasoningPopover() {
  $("reasoning-popover").hidden = true;
  state.reasoningPanelModel = "";
}

/* ==========================================================================
   AI 文本处理类型（润色 / 续写 / 改写 / 摘要）弹层 —— 与模型弹层同款结构
   ========================================================================== */
const ASSIST_KINDS = [
  { value: "chat.prompt", label: "润色提示词", desc: "把草稿改写成更清晰、更完整的提示词" },
  { value: "continue", label: "续写", desc: "接着已写的内容往后补全" },
  { value: "rewrite", label: "改写", desc: "换个说法重写，意思不变" },
  { value: "summary", label: "摘要", desc: "压缩成要点摘要" },
];
function renderAssistList() {
  const box = $("assist-list");
  if (!box) return;
  const html = `<div class="model-group-title">AI 文本处理</div>` + ASSIST_KINDS.map((k) => `<button type="button" class="model-option ${state.assistKind === k.value ? "selected" : ""}" data-assist-kind="${esc(k.value)}">
      <span class="m-text"><span class="m-name">${esc(k.label)}</span><span class="m-sub">${esc(k.desc)}</span></span>
      ${state.assistKind === k.value ? '<span class="m-check"><svg class="ic"><use href="#i-check"/></svg></span>' : ""}
    </button>`).join("");
  setHtml(box, html);
}
function updateAssistUI() {
  const label = $("assist-btn-label");
  const k = ASSIST_KINDS.find((x) => x.value === state.assistKind) || ASSIST_KINDS[0];
  if (label) label.textContent = k.label;
  const btn = $("assist-btn");
  if (btn) btn.title = "AI 文本处理类型：" + k.label;
}
function openAssistPopover() {
  const pop = $("assist-popover");
  if ($("model-popover")) closeModelPopover();
  if ($("reasoning-popover")) closeReasoningPopover();
  if ($("ctx-popover")) closeCtxPopover();
  if ($("chat-account-popover")) closeChatAccountPopover();
  if ($("model-info-popover")) closeModelInfoPopover();
  renderAssistList();
  pop.hidden = false;
  positionPopoverAbove(pop, $("assist-btn"), 340);
}
function closeAssistPopover() { $("assist-popover").hidden = true; }
function selectAssistKind(value) {
  const k = ASSIST_KINDS.find((x) => x.value === value);
  if (!k) return;
  state.assistKind = k.value;
  updateAssistUI();
  closeAssistPopover();
}

/* ==========================================================================
   模型简介（右键模型项）与思考强度档位
   ========================================================================== */
function applyReasoningEffort(value, effort) {
  const entry = modelEntries().find((e) => e.value === value);
  if (!entry) return;
  const cap = normalizeReasoningConfig(entry.reasoning);
  if (!cap || cap.statusOnly || !cap.efforts.includes(effort)) return;
  const rs = reasoningForModel(value);
  const patch = { effort };
  if (rs && rs.mode === "disabled") patch.mode = "enabled";
  updateReasoningPrefs(value, patch);
  const tier = effortTier(effort);
  const tierLabel = tier ? "（" + (EFFORT_TIERS.find((t) => t.key === tier) || {}).label + "档）" : "";
  toast(`${entry.label} 思考强度已设为 ${effortLabel(effort)}${tierLabel}`);
}

function renderModelInfoPanel() {
  const box = $("model-info-panel");
  if (!box) return;
  const entry = modelEntries().find((e) => e.value === state.modelInfoValue);
  if (!entry) { setHtml(box, '<div class="model-empty">模型信息不可用</div>'); return; }
  const rs = reasoningForModel(entry.value);
  const cap = rs ? rs.cap : null;
  const credits = fmtCredits(entry.credits);
  const intro = entry.description
    ? esc(entry.description)
    : (entry.value.startsWith("official/") ? "官方目录未提供该模型的简介。" : "第三方模型未提供简介，接口地址见下方来源信息。");
  const rows = [
    ["倍率", esc(credits) || "—（第三方模型无官方倍率）"],
    ["上下文窗口", entry.contextWindow ? fmtModelTokens(entry.contextWindow) + " tokens（出厂）" : "未声明（按 128K 估算）"],
    ["最大输出", entry.maxOutputTokens ? fmtModelTokens(entry.maxOutputTokens) + " tokens" : "未声明"],
    ["思考能力", cap ? (cap.statusOnly ? "始终推理（出厂固定）" : "支持思考") : "未声明"],
    ["来源", esc(entry.providerName || entry.group || "") + (entry.vendor ? " · " + esc(entry.vendor) : "")],
    ["模型 ID", esc(entry.modelId || entry.value)],
  ];
  const ca = creditAccountFor(entry.value);
  rows.push(["积分账户", ca
    ? `剩余 ${esc(fmtCreditUnits(ca.remaining_units))} · 已消耗 ${esc(fmtCreditUnits(ca.used_units))} <span class="hint">（${esc(ca.id)}）</span>`
    : "未绑定（设置 → 模型积分账户）"]);
  if (entry.description && !entry.value.startsWith("official/")) rows.push(["接口地址", esc(entry.description)]);
  let html = `<div class="mi-head">
      ${modelIconImg(entry.icon, "model-ic lg")}
      <div class="mi-head-text"><strong>${esc(entry.label)}</strong><span class="hint">${esc(entry.group || "")}</span></div>
      <button class="icon-btn" id="model-info-close" type="button" title="关闭"><svg class="ic"><use href="#i-x"/></svg></button>
    </div>
    <div class="mi-intro"><div class="mi-label">模型简介</div><p>${intro}</p></div>
    <div class="mi-meta">${rows.map(([k, v]) => `<div class="mi-row"><span>${k}</span><strong>${v}</strong></div>`).join("")}</div>`;
  const tags = (entry.tags || []).filter(Boolean);
  if (tags.length) html += `<div class="mi-tags">${tags.map((t) => `<span class="msg-tag">${esc(t)}</span>`).join("")}</div>`;
  html += `<div class="reasoning-divider"></div><div class="mi-label">思考强度档位（低 / 中 / 高）</div>`;
  if (cap && cap.statusOnly) {
    html += '<p class="mi-hint">该模型出厂固定开启深度思考，不提供强度档位。</p>';
  } else if (tierChoices(entry).length) {
    html += tierChoiceHtml(entry, rs);
    html += '<p class="mi-hint">点击档位即可切换并保存；仅显示模型出厂支持的强度值，设置会随下一次对话生效。</p>';
  } else {
    html += '<p class="mi-hint">该模型出厂配置未提供思考强度档位。</p>';
  }
  html += '<p class="mi-hint">上下文窗口等参数仅使用模型出厂自带配置，不支持自定义。</p>';
  setHtml(box, html);
}

function positionModelInfoPopover(x, y) {
  const pop = $("model-info-popover");
  const w = Math.min(330, window.innerWidth - 24);
  const maxH = Math.min(460, Math.max(220, window.innerHeight - 24));
  pop.style.width = w + "px";
  pop.style.maxHeight = maxH + "px";
  pop.style.bottom = "auto";
  pop.style.left = Math.max(12, Math.min(x, window.innerWidth - w - 12)) + "px";
  // Measure after layout so a short panel can stay near the cursor while a
  // long one is still lifted fully into view when right-clicking near the edge.
  pop.style.top = "12px";
  const h = Math.min(pop.offsetHeight || maxH, maxH);
  pop.style.top = Math.max(12, Math.min(y, window.innerHeight - h - 12)) + "px";
}

function openModelInfoPopover(value, x, y) {
  if ($("reasoning-popover")) closeReasoningPopover();
  if ($("assist-popover")) closeAssistPopover();
  if ($("ctx-popover")) closeCtxPopover();
  state.modelInfoValue = value;
  renderModelInfoPanel();
  const pop = $("model-info-popover");
  pop.hidden = false;
  positionModelInfoPopover(x, y);
}
function closeModelInfoPopover() {
  $("model-info-popover").hidden = true;
  state.modelInfoValue = "";
}

/* ==========================================================================
   上下文占用（环 + 明细 + 上下文窗口设置）
   ========================================================================== */
const DEFAULT_CONTEXT_WINDOW = 128000;
const CTX_COLORS = { system: "#9ca3af", files: "#fbbf24", conversation: "#22d3ee", summary: "#a78bfa", compacted: "#cbd5e1" };

function fmtTokenK(n) {
  n = Math.max(0, Number(n) || 0);
  if (n >= 1000000) return (n / 1000000).toFixed(1) + "M";
  if (n >= 1000) return Math.round(n / 1000) + "k";
  return String(Math.round(n));
}
function estimateTokens(text) {
  if (!text) return 0;
  let cjk = 0;
  let other = 0;
  for (const ch of String(text)) {
    const code = ch.codePointAt(0);
    if (code >= 0x2e80) cjk += 1; else other += 1;
  }
  return Math.ceil(cjk * 0.9 + other / 4);
}
function currentModelEntry() {
  if (!state.model) return null;
  return modelEntries().find((e) => e.value === state.model) || null;
}
/** 1.10.0：上下文窗口只采用模型出厂声明，不再支持手动覆盖。 */
function contextWindowOf(entry) {
  if (entry && Number(entry.contextWindow) > 0) return { max: Math.round(Number(entry.contextWindow)), source: "model" };
  return { max: DEFAULT_CONTEXT_WINDOW, source: "default" };
}
function lastUsageInput(usage) {
  if (!usage || typeof usage !== "object") return null;
  for (const key of ["last_input_tokens", "prompt_tokens", "input_tokens", "promptTokens", "inputTokens"]) {
    const v = usage[key];
    if (typeof v === "number" && Number.isFinite(v) && v > 0) return v;
  }
  return null;
}
function contextInfo() {
  const msgs = Array.isArray(state.messages) ? state.messages : [];
  const entry = currentModelEntry();
  const { max, source } = contextWindowOf(entry);
  const systemText = (state.settings.systemPrompt || "").trim();
  const systemTok = estimateTokens(systemText);
  let fileTok = 0;
  let msgTok = 0;
  let compactedTok = 0;
  let compactedCount = 0;
  for (const m of msgs) {
    if (m.compacted) { compactedTok += estimateTokens(m.content || ""); compactedCount += 1; continue; }
    msgTok += estimateTokens(m.content || "");
    (m.files || []).forEach((f) => {
      fileTok += estimateTokens((f.text || "") + "\n--- 附件: " + (f.name || "") + " ---\n");
    });
  }
  const session = currentSession();
  const compact = session && session.compact ? session.compact : null;
  const summaryTok = compact ? estimateTokens(compact.summary || "") : 0;
  msgTok += summaryTok;
  const estimated = systemTok + fileTok + msgTok;
  let used = estimated;
  let lastUsage = null;
  for (let i = msgs.length - 1; i >= 0; i -= 1) {
    const m = msgs[i];
    if (m.role !== "assistant") continue;
    const lu = lastUsageInput(m.usage);
    if (lu == null) continue;
    let extra = 0;
    for (let j = i + 1; j < msgs.length; j += 1) {
      const mm = msgs[j];
      if (mm.compacted) continue;
      extra += estimateTokens(mm.content || "");
      (mm.files || []).forEach((f) => {
        extra += estimateTokens((f.text || "") + "\n--- 附件: " + (f.name || "") + " ---\n");
      });
    }
    used = lu + extra;
    lastUsage = { usage: m.usage, at: i };
    break;
  }
  const ratio = max > 0 ? Math.min(Math.max(used, 0) / max, 1) : 0;
  const pct = used > 0 && max > 0 ? Math.max(1, Math.round(ratio * 100)) : 0;
  return { entry, max, source, used, pct, ratio, systemTok, fileTok, msgTok, estimated, lastUsage, compactedTok, compactedCount, summaryTok, compact };
}
function compressThreshold() {
  const v = Number(state.settings && state.settings.compressThreshold);
  return Number.isFinite(v) && v >= 30 && v <= 95 ? Math.round(v) : 70;
}
/** 自动压缩触发：窗口占比达阈值，或未压缩历史本身超过固定预算。纯函数便于离线断言。 */
function shouldAutoCompact(used, max, threshold, historyTokens) {
  if (!Number.isFinite(used) || used < 0 || !Number.isFinite(max) || max <= 0) {
    return Number.isFinite(historyTokens) && historyTokens > HISTORY_COMPACT_TOKENS;
  }
  if (used / max * 100 >= threshold) return true;
  return Number.isFinite(historyTokens) && historyTokens > HISTORY_COMPACT_TOKENS;
}
/** 未压缩历史消息的 token 估算（跳过已压缩、跳过占位气泡）。 */
function uncompressedHistoryTokens() {
  const msgs = Array.isArray(state.messages) ? state.messages : [];
  let total = 0;
  for (const m of msgs) {
    if (m.compacted || m.pending) continue;
    total += estimateTokens(m.content || "");
    (m.files || []).forEach((f) => {
      total += estimateTokens((f.text || "") + "\n--- 附件: " + (f.name || "") + " ---\n");
    });
  }
  return total;
}
function updateContextRing() {
  const btn = $("ctx-btn");
  const circle = $("ctx-progress");
  const pctEl = $("ctx-pct");
  if (!btn || !circle || !pctEl) return;
  const info = contextInfo();
  const c = 2 * Math.PI * 13;
  circle.style.strokeDasharray = String(c);
  circle.style.strokeDashoffset = String(c * (1 - info.ratio));
  circle.classList.remove("ok", "warn", "danger");
  circle.classList.add(info.ratio >= 0.8 ? "danger" : info.ratio >= 0.5 ? "warn" : "ok");
  pctEl.textContent = info.pct + "%";
  btn.title = `上下文占用 ${fmtTokenK(info.used)} / ${fmtTokenK(info.max)} · ${info.pct}%（本地估算，点击查看明细）`;
  btn.classList.toggle("warn", info.ratio >= 0.5 && info.ratio < 0.8);
  btn.classList.toggle("danger", info.ratio >= 0.8);
  if (!$("ctx-popover").hidden) renderCtxPanel();
}
function renderCtxPanel() {
  const box = $("ctx-panel");
  if (!box) return;
  const info = contextInfo();
  const segments = [];
  if (info.systemTok > 0) segments.push({ key: "system", label: "系统提示词", tokens: info.systemTok, color: CTX_COLORS.system });
  if (info.fileTok > 0) segments.push({ key: "files", label: "附件", tokens: info.fileTok, color: CTX_COLORS.files });
  segments.push({ key: "conversation", label: "对话消息", tokens: info.msgTok - info.summaryTok, color: CTX_COLORS.conversation });
  if (info.summaryTok > 0) segments.push({ key: "summary", label: "历史摘要", tokens: info.summaryTok, color: CTX_COLORS.summary });
  segments.forEach((s) => { s.tokens = Math.max(0, s.tokens); });
  const total = segments.reduce((sum, s) => sum + s.tokens, 0);
  const bar = info.used > 0 && total > 0
    ? segments.map((s) => `<span class="ctx-seg" style="flex-grow:${Math.max((info.used * s.tokens) / total, s.tokens ? 0.3 : 0)};background:${s.color}"></span>`).join("")
      + `<span class="ctx-seg-rest" style="flex-grow:${Math.max(info.max - info.used, 0)}"></span>`
    : `<span class="ctx-seg-rest" style="flex-grow:1"></span>`;
  const entry = info.entry;
  const modelWindow = entry && Number(entry.contextWindow) > 0 ? Number(entry.contextWindow) : 0;
  const lastUsageText = info.lastUsage ? usageText(info.lastUsage.usage) : "";
  const sourceText = info.source === "model"
    ? "上限来自所选模型出厂声明的上下文窗口。"
    : "所选模型未声明窗口，按默认 128K 计算。";
  const eco = agentSettings().economyMode !== false;
  const thr = compressThreshold();
  const compact = info.compact;
  const msgCount = Array.isArray(state.messages) ? state.messages.length : 0;
  const range = compactableRange();
  const hasOlder = range.end > range.start;
  const canCompact = !sending && !state.compacting && hasOlder;
  const compactDisabledReason = sending ? "正在生成回复，稍后再压缩"
    : state.compacting ? "正在压缩…"
    : !hasOlder ? (msgCount < 2 ? "先多聊几句再来压缩" : "较早的消息已经压完，再聊几轮就又能压了")
    : "";
  const compactInfo = compact
    ? `<div class="ctx-compact-info">已压缩 ${compact.compressedCount} 条较早消息 · 省下约 ${fmtTokenK(compact.savedTokens)} tokens${compact.at ? " · " + esc(fmtTime(compact.at)) : ""}</div>`
    : "";
  const compactHtml = compact
    ? `<details class="ctx-summary"><summary>查看历史摘要</summary><div class="ctx-summary-body">${esc(compact.summary)}</div></details>`
    : "";
  const notice = state.compressNotice ? `<div class="ctx-notice">${esc(state.compressNotice)}</div>` : "";
  setHtml(box, `
    <div class="ctx-title">上下文使用</div>
    <div class="ctx-sub">
      <strong>${info.pct}%</strong>
      <span>已用 ${fmtTokenK(info.used)} / 上限 ${fmtTokenK(info.max)} tokens</span>
    </div>
    <div class="ctx-hint">本地估算：优先采用最近一次模型请求的输入用量，其余按字符折算。${esc(sourceText)}</div>
    <div class="ctx-bar" role="img" aria-label="上下文占用">${bar}</div>
    <ul class="ctx-legend">
      ${segments.filter((s) => s.tokens > 0).map((s) => `<li><span class="sw" style="background:${s.color}"></span><span class="lbl">${esc(s.label)}</span><span class="val">~${fmtTokenK(s.tokens)}</span></li>`).join("")}
      ${info.compactedTok > 0 ? `<li><span class="sw" style="background:${CTX_COLORS.compacted}"></span><span class="lbl">已压缩（${info.compactedCount} 条，不再发送）</span><span class="val">~${fmtTokenK(info.compactedTok)}</span></li>` : ""}
      ${lastUsageText ? `<li><span class="sw" style="background:transparent"></span><span class="lbl">最近一次请求</span><span class="val">${esc(lastUsageText)}</span></li>` : ""}
    </ul>
    <div class="ctx-setting">
      <div class="ctx-setting-row">
        <span>主动压缩上下文</span>
        <button class="btn primary small ctx-compact-btn" id="ctx-compact-btn" type="button" ${canCompact ? "" : "disabled"} title="${esc(compactDisabledReason || "把较早的消息交给模型压成要点摘要，后续请求只带摘要")}">压缩上下文</button>
      </div>
      <p class="ctx-setting-hint">把较早的消息交给模型压成要点摘要，之后每次请求只带摘要和最近的消息，不再发送已压缩的原文——省钱也省上下文。原文仍保留在界面上，点开可看。</p>
      ${compactInfo}
      ${compactHtml}
      ${!canCompact && compactDisabledReason ? `<p class="ctx-setting-hint ctx-warn">${esc(compactDisabledReason)}</p>` : ""}
      ${notice}
    </div>
    <div class="ctx-setting">
      <div class="ctx-setting-row">
        <label class="check-inline"><input type="checkbox" id="ctx-economy" ${eco ? "checked" : ""} /> 经济模式（到达阈值自动压缩）</label>
      </div>
      <div class="ctx-setting-row">
        <span>自动压缩阈值</span>
        <span class="ctx-thr"><input class="input" id="ctx-threshold" type="number" min="30" max="95" step="5" value="${thr}" /> <span>%</span></span>
      </div>
      <p class="ctx-setting-hint">经济模式开启时，上下文占用达到阈值、或未压缩历史超过约 ${fmtTokenK(HISTORY_COMPACT_TOKENS)} tokens（大窗口模型更早触发），会在你发送消息前自动压缩一次，避免后续请求带着越来越长的历史反复计费。关闭后不会自动压缩，仍可手动点上面的按钮。当前阈值 ${thr}% · 上下文窗口 ${fmtTokenK(info.max)} tokens。</p>
    </div>
    <div class="ctx-setting">
      <div class="ctx-setting-row">
        <span>上下文窗口上限（出厂配置）</span>
        <strong class="ctx-factory">${esc(modelWindow ? fmtTokenK(modelWindow) + " tokens" : "默认 128k")}</strong>
      </div>
      <p class="ctx-setting-hint">${modelWindow
        ? "所选模型出厂声明：" + fmtTokenK(modelWindow) + " tokens" + (entry && entry.maxOutputTokens ? " · 最大输出 " + fmtTokenK(entry.maxOutputTokens) : "")
        : "所选模型未声明上下文窗口，按默认 128k 估算。"} 仅使用模型出厂自带的配置，不支持自定义。</p>
    </div>`);
}
/* ==========================================================================
   上下文压缩：把较早的消息交给模型压成要点摘要，后续请求只带摘要 + 最近消息。
   被压缩的消息仍留在界面上（淡色 + 标记），但不再发送给模型。
   ========================================================================== */
function compactableRange() {
  const msgs = Array.isArray(state.messages) ? state.messages : [];
  // 已经压缩过的不再参与（它们的摘要已并入 session.compact.summary）。
  let start = 0;
  while (start < msgs.length && msgs[start].compacted) start += 1;
  // 最后两条（最后一条用户消息及它之前的一条）保留原文，保证当前话题的细节不丢。
  const end = Math.max(start, msgs.length - 2);
  return { start, end };
}
function compactTextFor(msgs, prevSummary) {
  const lines = [];
  if (prevSummary) lines.push("【更早的摘要】\n" + prevSummary);
  lines.push("【对话记录】");
  for (const m of msgs) {
    let content = String(m.content || "").trim();
    if (!content) continue;
    if (m.files && m.files.length) {
      const names = m.files.map((f) => f.name || "附件").join("、");
      content = content + `（附件：${names}）`;
    }
    lines.push(`${m.role === "user" ? "用户" : "助手"}：${content}`);
  }
  return lines.join("\n\n");
}
function applyCompaction(summary, start, end, savedTokens) {
  const session = currentSession();
  const msgs = session.messages;
  let marked = 0;
  for (let i = start; i < end && i < msgs.length; i += 1) {
    if (!msgs[i].compacted) { msgs[i].compacted = true; marked += 1; }
  }
  session.compact = {
    summary,
    compressedCount: (session.compact ? session.compact.compressedCount : 0) + marked,
    savedTokens: (session.compact ? session.compact.savedTokens : 0) + Math.max(0, savedTokens),
    at: Date.now(),
  };
  saveChatStore();
  renderMessages({ keepScroll: true });
  updateContextRing();
}
/**
 * 压缩上下文。opts.silent 为 true 时不弹 toast（自动压缩用），改在弹层里留提示。
 * 返回 true 表示压缩成功。
 */
async function compressContext(opts = {}) {
  if (sending || state.compacting) return false;
  const session = currentSession();
  const msgs = Array.isArray(session.messages) ? session.messages : [];
  const { start, end } = compactableRange();
  if (end <= start) {
    if (!opts.silent) toast("当前没有可压缩的较早消息");
    return false;
  }
  const model = state.model || session.model;
  if (!model) { toast("请先选择模型"); return false; }
  const older = msgs.slice(start, end);
  const prevSummary = session.compact ? session.compact.summary : "";
  const text = compactTextFor(older, prevSummary);
  if (!text.trim()) return false;
  const beforeTok = older.reduce((n, m) => n + estimateTokens(m.content || ""), 0);
  state.compacting = true;
  state.compressNotice = "";
  if (!$("ctx-popover").hidden) renderCtxPanel();
  updateComposerState();
  let timeoutSec = 60;
  try {
    timeoutSec = Math.max(15, Number(promptEnhanceCfg && promptEnhanceCfg.timeout) || 60);
    const r = await apiWithTimeout("/api/personal/assist", "POST", { kind: "context.compress", text, model }, timeoutSec * 1000);
    const summary = String(r.text || "").trim();
    if (!summary) { state.compressNotice = "模型没有返回摘要，未压缩。"; return false; }
    const afterTok = estimateTokens(summary);
    // 增量节省：被压的原文 - 摘要新增部分（旧摘要已在压缩前计入开销）。
    const saved = beforeTok - Math.max(0, afterTok - estimateTokens(prevSummary));
    if (saved <= 0 && !opts.force) {
      state.compressNotice = "这段对话已经足够短，压缩不会更省，未改动。";
      return false;
    }
    if (opts.minSaved && saved < opts.minSaved && !opts.force) {
      state.compressNotice = `压缩只省下约 ${fmtTokenK(saved)} tokens，不够抵消这次压缩的消耗，未改动。`;
      return false;
    }
    applyCompaction(summary, start, end, saved);
    state.compressNotice = `已压缩 ${older.length} 条较早消息，省下约 ${fmtTokenK(Math.max(0, saved))} tokens。`;
    if (!opts.silent) toast("上下文已压缩");
    return true;
  } catch (e) {
    const msg = e && e.name === "AbortError" ? `压缩请求超时（${timeoutSec} 秒）` : ((e && e.message) || "请稍后重试");
    state.compressNotice = "压缩失败：" + msg;
    if (!opts.silent) toast("压缩失败：" + msg);
    return false;
  } finally {
    state.compacting = false;
    updateComposerState();
    if (!$("ctx-popover").hidden) renderCtxPanel();
    updateContextRing();
  }
}

function openCtxPopover() {
  if ($("chat-account-popover")) closeChatAccountPopover();
  const pop = $("ctx-popover");
  if ($("model-popover")) closeModelPopover();
  if ($("reasoning-popover")) closeReasoningPopover();
  if ($("assist-popover")) closeAssistPopover();
  if ($("model-info-popover")) closeModelInfoPopover();
  renderCtxPanel();
  pop.hidden = false;
  positionPopoverAbove(pop, $("ctx-btn"), 320);
}
function closeCtxPopover() { state.compressNotice = ""; $("ctx-popover").hidden = true; }

/** 上下文弹层里的交互：手动压缩、经济模式开关、自动压缩阈值。 */
(function bindCtxPanel() {
  const pop = $("ctx-popover");
  if (!pop) return;
  pop.addEventListener("click", (e) => {
    if (e.target.closest("#ctx-compact-btn")) {
      e.stopPropagation();
      compressContext({});
      return;
    }
    const eco = e.target.closest("#ctx-economy");
    if (eco) {
      agentSettings().economyMode = eco.checked;
      saveSettings();
      // 设置窗口里那个同名复选框同步一下
      const mirror = document.getElementById("as-economy-mode");
      if (mirror) mirror.checked = eco.checked;
      renderCtxPanel();
    }
  });
  pop.addEventListener("change", (e) => {
    const thr = e.target.closest("#ctx-threshold");
    if (!thr) return;
    let v = parseInt(thr.value, 10);
    if (!Number.isFinite(v)) v = 70;
    v = Math.min(95, Math.max(30, v));
    state.settings.compressThreshold = v;
    saveSettings();
    renderCtxPanel();
  });
})();

/* ==========================================================================
   消息渲染
   ========================================================================== */
function usageText(u) {
  if (!u || typeof u !== "object") return "";
  const pick = (keys) => {
    for (const k of keys) {
      const v = u[k];
      if (typeof v === "number" && Number.isFinite(v) && v >= 0) return v;
    }
    return null;
  };
  const input = pick(["prompt_tokens", "input_tokens", "promptTokens", "inputTokens"]);
  const output = pick(["completion_tokens", "output_tokens", "completionTokens", "outputTokens"]);
  const total = pick(["total_tokens", "totalTokens"]);
  if (input != null && output != null) return `↑${input} ↓${output} tokens`;
  if (total != null) return `${total} tokens`;
  if (input != null) return `↑${input} tokens`;
  if (output != null) return `↓${output} tokens`;
  return "";
}

function modelLabel(value) {
  if (!value) return "";
  if (value.startsWith("official/")) {
    const id = value.slice("official/".length);
    const m = (state.officialModels || []).find((x) => x.id === id);
    return m ? (m.name || id) : id;
  }
  return value.replace("/", " / ");
}

function prettyToolArgs(raw) {
  const s = String(raw || "").trim();
  if (!s) return "（空）";
  try { return JSON.stringify(JSON.parse(s), null, 2); } catch { return s; }
}

/** 单张工具调用卡片（静态渲染与流式局部重绘共用）。 */
function toolCardHtml(t) {
  const args = prettyToolArgs(t.arguments);
  const hasResult = typeof t.result === "string" && t.result.length > 0;
  const failed = hasResult && /^\s*\{/.test(t.result) && /"ok"\s*:\s*false/.test(t.result);
  const stateLabel = !hasResult ? "已调用" : (failed ? "失败" : "已完成");
  return `<details class="tool-card" ${hasResult ? "" : "open"}>
    <summary><svg class="ic"><use href="#i-sparkles"/></svg><span class="tool-name">${esc(t.name || "工具")}</span><span class="tool-state">${stateLabel}</span><svg class="ic chev"><use href="#i-chev-down"/></svg></summary>
    <div class="tool-card-body"><div class="tool-label">参数</div><pre class="tool-code">${esc(args)}</pre>${hasResult ? `<div class="tool-label">结果</div><pre class="tool-code">${esc(prettyToolArgs(t.result))}</pre>` : ""}</div>
  </details>`;
}

function messageNode(m, idx) {
  const isUser = m.role === "user";
  const isLast = idx === state.messages.length - 1;
  if (isUser) {
    if (state.editingIdx === idx) {
      return `<div class="msg user" data-idx="${idx}">
        <div class="msg-main">
          <div class="msg-edit">
            <textarea class="input" id="msg-edit-input">${esc(m.content)}</textarea>
            <div class="row">
              <button class="btn ghost small" data-act="edit-cancel" type="button">取消</button>
              <button class="btn primary small" data-act="edit-save" data-idx="${idx}" type="button">保存并重新发送</button>
            </div>
          </div>
        </div>
      </div>`;
    }
    const chips = (m.files || []).length
      ? `<div class="file-chips">${m.files.map((f) => `<span class="file-chip">${f.kind === "image" && f.data_url ? `<img class="chip-thumb" src="${esc(f.data_url)}" alt="" />` : `<svg class="ic"><use href="#i-paperclip"/></svg>`}<span class="name">${esc(f.name)}</span><span class="size">${esc(prettySize(f.size))}</span></span>`).join("")}</div>`
      : "";
    return `<div class="msg user ${m.compacted ? "compacted" : ""}" data-idx="${idx}">
      <div class="msg-main">
        ${m.compacted ? `<div class="compact-chip">已压缩 · 不再发送给模型</div>` : ""}
        ${chips}
        ${m.content ? `<div class="bubble">${esc(m.content)}</div>` : ""}
        <div class="msg-actions">
          ${m.content ? '<button class="act-btn" data-act="copy-msg" data-idx="' + idx + '" type="button" title="复制"><svg class="ic"><use href="#i-copy"/></svg>复制</button>' : ""}
          <button class="act-btn" data-act="edit-user" data-idx="${idx}" type="button" title="编辑并重新发送"><svg class="ic"><use href="#i-pencil"/></svg>编辑</button>
        </div>
      </div>
    </div>`;
  }

  // assistant
  const hasThinking = !!(m.reasoning) || m.pending || m._thinking;
  const thinkingHtml = hasThinking
    ? `<details class="thinking" ${m.pending && (m.reasoning || m._thinking) ? "open" : ""} ${m.reasoning || m._thinking ? "" : "hidden"}>
        <summary><svg class="ic"><use href="#i-sparkles"/></svg><span class="thinking-label">${m.pending ? "正在思考…" : "思考过程"}</span><svg class="ic chev"><use href="#i-chev-down"/></svg></summary>
        <div class="thinking-body">${esc(m.reasoning || "")}</div>
      </details>`
    : "";
  const usage = usageText(m.usage);
  const errHtml = m.error ? `<div class="msg-error">${esc(m.error)}</div>` : "";
  const toolHtml = (Array.isArray(m.toolCalls) && m.toolCalls.length)
    ? `<div class="tool-cards">${m.toolCalls.map((t) => toolCardHtml(t)).join("")}</div>`
    : "";
  let contentHtml;
  if (m.pending) contentHtml = esc(m.content || "");
  else contentHtml = renderMarkdown(m.content || "") || `<span class="md-note">${m.error ? "" : "（空回复）"}</span>`;
  const stoppedNote = m.stopped && m.content ? '<p class="md-note">（已停止生成）</p>' : "";
  return `<div class="msg assistant ${m.compacted ? "compacted" : ""}" data-idx="${idx}">
    <img class="mascot mascot--sm msg-avatar" src="/assets/img/ferriocto-mascot.png" alt="FerriOcto 助手" />
    <div class="msg-main">
      <div class="who-mini"><strong>FerriOcto</strong>
        ${m.compacted ? `<span class="compact-chip">已压缩 · 不再发送给模型</span>` : ""}
        ${modelTagHtml(m.model)}
        ${m.reasoningEffortLabel ? `<span class="msg-tag">${esc(m.reasoningEffortLabel)}</span>` : ""}
        ${m.ts ? `<span>${esc(fmtTime(m.ts))}</span>` : ""}
      </div>
      ${thinkingHtml}
      ${toolHtml}
      <div class="bubble md ${m.pending ? "streaming" : ""}">${contentHtml}</div>
      ${errHtml}
      ${stoppedNote}
      <div class="msg-actions ${m.pending ? "show" : ""}">
        <button class="act-btn ${m.feedback === "up" ? "on" : ""}" data-act="like" data-idx="${idx}" type="button" title="有帮助"><svg class="ic"><use href="#i-thumb-up"/></svg></button>
        <button class="act-btn ${m.feedback === "down" ? "on" : ""}" data-act="dislike" data-idx="${idx}" type="button" title="没帮助"><svg class="ic"><use href="#i-thumb-down"/></svg></button>
        ${m.content ? `<button class="act-btn" data-act="copy-msg" data-idx="${idx}" type="button" title="复制"><svg class="ic"><use href="#i-copy"/></svg>复制</button>` : ""}
        ${isLast && !m.pending && !sending ? '<button class="act-btn" data-act="regen" type="button" title="重新生成"><svg class="ic"><use href="#i-refresh"/></svg>重新生成</button>' : ""}
        ${usage ? `<span class="msg-tag" title="本次回复的 token 用量">${esc(usage)}</span>` : ""}
      </div>
    </div>
  </div>`;
}

function nearBottom(el) { return el.scrollHeight - el.scrollTop - el.clientHeight < 90; }

function renderMessages(opts = {}) {
  const box = $("messages");
  const scroller = $("chat-scroll");
  if (!box) return;
  const keep = opts.keepScroll ? scroller.scrollTop : null;
  if (!state.messages.length) {
    setHtml(box, welcomeHtml());
    if (keep == null) scroller.scrollTop = 0;
    updateContextRing();
    return;
  }
  setHtml(box, state.messages.map((m, i) => messageNode(m, i)).join(""));
  if (keep != null) scroller.scrollTop = keep;
  else scroller.scrollTop = scroller.scrollHeight;
  if (state.editingIdx >= 0) {
    const ta = $("msg-edit-input");
    if (ta) { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); }
  }
  updateContextRing();
}

/* ==========================================================================
   附件（文本文件）
   ========================================================================== */
const MAX_FILES = 5;
const MAX_FILE_BYTES = 400 * 1024;
const MAX_FILE_CHARS = 60000;
const MAX_TOTAL_CHARS = 150000;
// 4.1 images: kept small so localStorage (base64) stays well under quota.
const MAX_IMAGE_BYTES = 2 * 1024 * 1024;
const MAX_IMAGES = 4;
const IMAGE_MIME = ["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp"];

function looksBinary(text) {
  return text.includes("\u0000");
}

function isImageFile(file) {
  return IMAGE_MIME.includes((file.type || "").toLowerCase())
    || /\.(png|jpe?g|gif|webp|bmp)$/i.test(file.name || "");
}

function readFileDataUrl(file) {
  return new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onload = () => resolve(String(fr.result || ""));
    fr.onerror = () => reject(new Error("read failed"));
    fr.readAsDataURL(file);
  });
}

async function addFiles(fileList) {
  const files = Array.from(fileList || []);
  if (!files.length) return;
  let added = 0;
  for (const file of files) {
    if (state.pendingFiles.length >= MAX_FILES) { toast(`最多添加 ${MAX_FILES} 个文件`); break; }
    if (isImageFile(file)) {
      const imgCount = state.pendingFiles.filter((f) => f.kind === "image").length;
      if (imgCount >= MAX_IMAGES) { toast(`最多添加 ${MAX_IMAGES} 张图片`); continue; }
      if (file.size > MAX_IMAGE_BYTES) { toast(`「${file.name}」超过 ${prettySize(MAX_IMAGE_BYTES)}，已跳过`); continue; }
      try {
        const dataUrl = await readFileDataUrl(file);
        // Persist to the local sidecar (best-effort); the data_url is still
        // kept in-message so the request works even if upload is unavailable.
        let id = "";
        try {
          const saved = await api("/api/personal/uploads", "POST", { data_url: dataUrl, name: file.name });
          if (saved && saved.id) id = String(saved.id);
        } catch { /* transport layer optional */ }
        state.pendingFiles.push({ kind: "image", name: file.name, size: file.size, data_url: dataUrl, id });
        added++;
      } catch { toast(`「${file.name}」读取失败`); }
      continue;
    }
    if (file.size > MAX_FILE_BYTES) { toast(`「${file.name}」超过 ${prettySize(MAX_FILE_BYTES)}，已跳过`); continue; }
    let text;
    try { text = await file.text(); } catch { toast(`「${file.name}」读取失败`); continue; }
    if (looksBinary(text.slice(0, 2048))) { toast(`「${file.name}」看起来是二进制文件，已跳过`); continue; }
    const used = state.pendingFiles.reduce((n, f) => n + f.text.length, 0);
    let clipped = text;
    if (used + clipped.length > MAX_TOTAL_CHARS) {
      const remain = Math.max(0, MAX_TOTAL_CHARS - used);
      clipped = clipped.slice(0, remain);
      toast("附件总长度过长，已截断到上限");
      if (!clipped) break;
    }
    if (clipped.length > MAX_FILE_CHARS) {
      clipped = clipped.slice(0, MAX_FILE_CHARS);
      toast(`「${file.name}」过长，已截断到 ${MAX_FILE_CHARS} 字符`);
    }
    state.pendingFiles.push({ name: file.name, size: file.size, text: clipped });
    added++;
  }
  if (added) {
    renderAttachRow();
    // 附件添加后即使输入框为空也允许发送
    if (typeof updateComposerState === "function") updateComposerState();
  }
}

function renderAttachRow() {
  const row = $("attach-row");
  if (!state.pendingFiles.length) { row.hidden = true; row.innerHTML = ""; return; }
  row.hidden = false;
  row.innerHTML = state.pendingFiles.map((f, i) => `<span class="file-chip">
    ${f.kind === "image" && f.data_url
      ? `<img class="chip-thumb" src="${esc(f.data_url)}" alt="" />`
      : `<svg class="ic"><use href="#i-paperclip"/></svg>`}
    <span class="name" title="${esc(f.name)}">${esc(f.name)}</span>
    <span class="size">${esc(prettySize(f.size))}</span>
    <button type="button" data-remove-file="${i}" title="移除"><svg class="ic"><use href="#i-x"/></svg></button>
  </span>`).join("");
}

/* ==========================================================================
   对话提交与流式接收
   ========================================================================== */
let sending = false;
let streamController = null;

/* 1.17.0 #7/#8：当前专家的 USER.md / heartbeat / MEMORY.md 由本地 API 读取后缓存，
   供同步的 buildApiMessages() 注入。零云端请求，仅 localhost。 */
const agentDocCache = Object.create(null); // expertId -> {memory, profile, heartbeat}
async function prefetchAgentDocs(id) {
  if (!id || agentDocCache[id]) return;
  try {
    const [mem, prof, hb] = await Promise.all([
      api(`/api/personal/agents/${encodeURIComponent(id)}/memory`),
      api(`/api/personal/agents/${encodeURIComponent(id)}/profile`),
      api(`/api/personal/agents/${encodeURIComponent(id)}/heartbeat`),
    ]);
    agentDocCache[id] = {
      memory: String((mem && mem.content) || ""),
      profile: String((prof && prof.content) || ""),
      heartbeat: (hb && hb.enabled) ? String((hb && hb.instruction) || "") : "",
    };
  } catch (_) {
    agentDocCache[id] = { memory: "", profile: "", heartbeat: "" };
  }
}

/* 官方 PersonalizationPanel 实测唯一数据源：8 项（1 默认 + 7 命名）。
   value 是英文 slug（与 WorkBuddy tone_style 原样透传一致），label 是 zh-cn 显示名。 */
const AGENT_TONE_STYLES = [
  { value: "", label: "（默认）", hint: "不设定特定风格。" },
  { value: "professional", label: "专业严谨", hint: "清晰、准确、值得信赖。" },
  { value: "friendly", label: "亲和友善", hint: "温暖、平易近人、鼓励支持。" },
  { value: "straightforward", label: "直言不讳", hint: "简明扼要、不废话、直击要点。" },
  { value: "creative", label: "天马行空", hint: "富有想象力、善用比喻类比。" },
  { value: "efficient", label: "高效务实", hint: "最少文字、最大信息量。" },
  { value: "sarcastic", label: "毒舌吐槽", hint: "犀利吐槽、但绝不伤人。" },
  { value: "socratic", label: "启发引导", hint: "用提问引导思考、授人以渔。" },
];
const AGENT_TONE_STYLE_MAP = Object.create(null);
AGENT_TONE_STYLES.forEach((it) => { AGENT_TONE_STYLE_MAP[it.value] = it.label; });
/* 注入时使用中文 label；未知/旧中文串原样 fallback，不丢用户已有选择。 */
function toneStyleLabel(value) {
  const v = String(value || "").trim();
  if (!v) return "";
  return Object.prototype.hasOwnProperty.call(AGENT_TONE_STYLE_MAP, v) ? AGENT_TONE_STYLE_MAP[v] : v;
}

function buildApiMessages(messages) {
  const out = [];
  const sysParts = [];
  const expert = currentExpert();
  if (expert && expert.system_prompt) sysParts.push(String(expert.system_prompt).trim());
  const sys = (state.settings.systemPrompt || "").trim();
  if (sys) sysParts.push(sys);
  // 1.17.0 #11/#12/#13/#14/#7/#8：全部读 state.settings.agent，本地注入，不上传。
  const ag = agentSettings();
  const agentBits = [];
  const agentName = String(ag.agentName || "").trim();
  if (agentName) agentBits.push(`你是 ${agentName}。`);
  const userCall = String(ag.userCallName || "").trim();
  if (userCall) agentBits.push(`用户希望你称呼其为 ${userCall}。`);
  const tone = toneStyleLabel(ag.toneStyle);
  if (tone) agentBits.push(`请始终以「${tone}」的风格回复。`);
  const custom = String(ag.customPrompt || "").trim();
  if (custom) agentBits.push(custom);
  if (ag.localSkillsMemory) {
    const enabledSkills = (Array.isArray(state.skills) ? state.skills : []).filter((s) => s && s.enabled);
    const skillBits = enabledSkills.map((s) => {
      const label = s.name || s.slug;
      const snippet = String(s.content || s.description || "").trim().slice(0, 120);
      return snippet ? `${label}（${snippet}）` : label;
    }).filter(Boolean);
    if (skillBits.length) agentBits.push(`当前已启用技能：${skillBits.join("；")}。请在合适时运用这些技能。`);
    if (expert && expert.id) {
      const doc = agentDocCache[expert.id] || {};
      if (doc.profile) agentBits.push(`用户画像（USER.md）：\n${doc.profile}`);
      if (doc.heartbeat) agentBits.push(`心跳提醒：\n${doc.heartbeat}`);
      if (!agentDocCache[expert.id]) void prefetchAgentDocs(expert.id); // 首次缺省，后续消息带上
    }
  }
  if (ag.localMemoryEnabled && expert && expert.id) {
    const doc = agentDocCache[expert.id] || {};
    if (doc.memory) agentBits.push(`该专家的长期记忆（MEMORY.md）：\n${doc.memory}`);
    if (!agentDocCache[expert.id]) void prefetchAgentDocs(expert.id);
  }
  if (agentBits.length) sysParts.push(agentBits.join("\n\n"));
  // 上下文压缩：把已压缩消息的要点摘要注入系统提示词，已压缩的原文不再发送。
  const session = currentSession();
  if (session && session.compact && session.compact.summary) {
    sysParts.push("以下是本对话较早内容的要点摘要（原文因上下文压缩已省略），请在此基础上继续对话：\n" + session.compact.summary);
  }
  if (sysParts.length) out.push({ role: "system", content: sysParts.join("\n\n") });
  for (const m of messages) {
    if (m.compacted) continue;
    if (m.role === "user") {
      let text = m.content || "";
      const textFiles = (m.files || []).filter((f) => f.kind !== "image" && typeof f.text === "string");
      const imageFiles = (m.files || []).filter((f) => f.kind === "image");
      if (textFiles.length) {
        const parts = textFiles.map((f) => `--- 附件: ${f.name} ---\n${f.text}\n--- 附件结束: ${f.name} ---`);
        text = (text ? text + "\n\n" : "") + parts.join("\n\n");
      }
      if (imageFiles.length) {
        text = (text ? text + "\n\n" : "") + imageFiles.map((f) => `[图片: ${f.name}]`).join("\n");
      }
      if (text) out.push({ role: "user", content: text });
    } else if (m.role === "assistant" && m.content) {
      out.push({ role: "assistant", content: m.content });
    }
  }
  return out;
}

function buildChatBody(model, messages) {
  // Stable per-request id makes the per-model credit debit idempotent even if
  // the caller retries the same chat body (network hiccup / regenerate).
  const requestId = (window.crypto && typeof crypto.randomUUID === "function")
    ? crypto.randomUUID()
    : `c-${Date.now()}-${Math.random().toString(36).slice(2)}`;
  const body = { model, messages: buildApiMessages(messages), request_id: requestId };
  // Session-scoped mode snapshot; empty means "follow the global default".
  const sessionForMode = currentSession();
  const boundModeId = sessionForMode && sessionForMode.modeId;
  if (boundModeId) body.mode_id = boundModeId;
  // 客户端本地时区（JS getTimezoneOffset 约定，东八区为 -480）：创建 daily 定时任务
  // 且模型未显式给 tz_offset 时，后端用它解释 HH:MM，避免按 UTC 落点。
  body.client_tz_offset = new Date().getTimezoneOffset();
  // Per-conversation account: the backend looks up this id in the local
  // account store and sends as that account, spending its real credits.
  // Empty/unset falls back to the global login; no token ever crosses the wire.
  const acctId = currentSession().accountId;
  if (acctId) body.account_id = acctId;
  // 4.1: forward image metadata for the last user message. The backend only
  // turns these into image_url blocks when the model declares supports_images.
  const entry = modelEntries().find((e) => e.value === model) || currentModelEntry();
  body.supports_images = !!(entry && entry.supportsImages);
  const lastUser = [...messages].reverse().find((m) => m.role === "user");
  const imgs = lastUser && Array.isArray(lastUser.files)
    ? lastUser.files.filter((f) => f && f.kind === "image" && typeof f.data_url === "string")
    : [];
  if (imgs.length) {
    body.images = imgs.map((f) => ({ data_url: f.data_url, name: f.name, id: f.id || undefined }));
  }
  const rawTemp = String(state.settings.temperature ?? "").trim();
  if (rawTemp !== "") {
    const temp = Number(rawTemp);
    if (Number.isFinite(temp)) body.temperature = Math.min(2, Math.max(0, temp));
  }
  const rawMax = String(state.settings.maxTokens ?? "").trim();
  if (rawMax !== "") {
    const max = parseInt(rawMax, 10);
    if (Number.isFinite(max) && max > 0) body.max_tokens = max;
  }
  if (body.temperature === undefined) {
    const expert = currentExpert();
    if (expert && expert.temperature != null) {
      const t = Number(expert.temperature);
      if (Number.isFinite(t)) body.temperature = Math.min(2, Math.max(0, t));
    }
  }
  const rp = reasoningPayloadForModel(model);
  if (rp) {
    if (rp.mode === "disabled") {
      body.reasoning_mode = "disabled";
    } else {
      body.reasoning_mode = rp.mode;
      if (rp.effort) body.reasoning_effort = rp.effort;
    }
  }
  // 经济模式不再改动推理强度：用户选几档就用几档，生成质量不受影响。
  return body;
}

function answerOf(d) {
  const r = d.response || d;
  return r.choices?.[0]?.message?.content ?? r.content?.[0]?.text ?? JSON.stringify(d, null, 2);
}
function reasoningOf(d) {
  const r = d.response || d;
  return r.reasoning_content || r.choices?.[0]?.message?.reasoning_content || "";
}
function usageOf(d) {
  const r = d.response || d;
  return r.usage || d.usage || null;
}

async function sendUserMessage(text, files) {
  const session = currentSession();
  const msg = { role: "user", content: text, ts: Date.now() };
  if (files && files.length) {
    msg.files = files.map((f) => f.kind === "image"
      ? { kind: "image", name: f.name, size: f.size, data_url: f.data_url, id: f.id || "" }
      : { name: f.name, size: f.size, text: f.text });
  }
  const wasDefault = !session.title || session.title === "新对话";
  session.messages.push(msg);
  if (wasDefault) {
    const firstLine = (text || (files && files[0] && files[0].name) || "新对话").replace(/\s+/g, " ").trim();
    session.title = firstLine.slice(0, 28) || "新对话";
  }
  session.model = state.model;
  if (state.expertId) session.expertId = state.expertId;
  state.messages = session.messages;
  saveChatStore();
  renderSessionList();
  renderMessages();
  updateChatSub();
  await requestAssistant();
}

async function requestAssistant() {
  if (sending) return;
  const session = currentSession();
  let model = state.model || session.model;
  if (!model) { toast("请先选择模型"); openModelPopover(); return; }
  if (!state.messages.some((m) => m.role === "user")) return;
  if (!state.model) { state.model = model; updateModelUI(); }

  // 经济模式：上下文占用达到阈值时，先自动压缩较早的消息再发请求；
  // 压缩失败不阻断对话。压缩必须在插入占位气泡之前做，避免重绘打断流式引用。
  if (agentSettings().economyMode !== false) {
    const info = contextInfo();
    const historyTok = uncompressedHistoryTokens();
    if (shouldAutoCompact(info.used, info.max, compressThreshold(), historyTok)) {
      const { start, end } = compactableRange();
      if (end > start) {
        // 自动压缩至少得省下 5% 的钱，否则不值得多花一次请求（短对话常见）。
        // 大窗口模型按窗口算门槛过高，取窗口与历史预算的较小者。
        const minSaved = Math.round(Math.min(info.max, HISTORY_COMPACT_TOKENS) * 0.05);
        const reason = historyTok > HISTORY_COMPACT_TOKENS && info.ratio * 100 < compressThreshold()
          ? "历史较长" : "上下文占用 " + info.pct + "%";
        toast(reason + "，正在自动压缩…");
        await compressContext({ silent: true, auto: true, minSaved });
      }
    }
  }

  const pending = { role: "assistant", content: "", reasoning: "", model, ts: Date.now(), pending: true };
  const initialReasoningLabel = reasoningEffortLabelForModel(model);
  if (initialReasoningLabel) pending.reasoningEffortLabel = initialReasoningLabel;
  state.messages.push(pending);
  const idx = state.messages.length - 1;
  renderMessages();
  const node = $("messages").querySelector(`.msg[data-idx="${idx}"]`);
  const bubbleEl = node ? node.querySelector(".bubble") : null;
  const thinkEl = node ? node.querySelector(".thinking") : null;
  const thinkBody = thinkEl ? thinkEl.querySelector(".thinking-body") : null;
  const thinkLabel = thinkEl ? thinkEl.querySelector(".thinking-label") : null;

  sending = true;
  updateComposerState();
  streamController = new AbortController();

  let full = "";
  let thinking = "";
  let lastPaint = 0;
  let paintTimer = null;
  let awaitingUser = false; // 收到 hitl_required、等待用户回答时在气泡上标记

  const paintBubble = () => {
    if (!bubbleEl) return;
    paintTimer = null;
    lastPaint = Date.now();
    setHtml(bubbleEl, renderMarkdown(full) + (awaitingUser ? `<div class="hitl-wait">等待你的回答…</div>` : ""));
    bubbleEl.classList.add("streaming");
    if (nearBottom($("chat-scroll"))) $("chat-scroll").scrollTop = $("chat-scroll").scrollHeight;
  };
  /* 流式输出中的工具卡片：在气泡之前局部重绘，不整页 renderMessages
     （整页重绘会重新解析正在流式写入的 bubbleEl 引用）。 */
  const paintToolCards = () => {
    if (!node) return;
    let box = node.querySelector(".tool-cards");
    const calls = Array.isArray(pending.toolCalls) ? pending.toolCalls : [];
    if (!calls.length) { if (box) box.remove(); return; }
    if (!box) {
      box = document.createElement("div");
      box.className = "tool-cards";
      const anchor = node.querySelector(".bubble");
      if (anchor && anchor.parentNode) anchor.parentNode.insertBefore(box, anchor);
      else return;
    }
    setHtml(box, calls.map((t) => toolCardHtml(t)).join(""));
  };
  const schedulePaint = () => {
    if (!bubbleEl) return;
    if (Date.now() - lastPaint > 90) { paintBubble(); return; }
    if (!paintTimer) paintTimer = setTimeout(paintBubble, 90);
  };
  const paintThinking = () => {
    if (!thinkEl || !thinkBody) return;
    thinkEl.hidden = false;
    if (!thinkEl.open) thinkEl.open = true;
    if (thinkLabel) thinkLabel.textContent = "正在思考…";
    thinkBody.textContent = thinking;
    thinkBody.scrollTop = thinkBody.scrollHeight;
  };

  let result = null;
  let error = null;
  let aborted = false;

  try {
    const body = buildChatBody(model, state.messages.slice(0, idx));
    const handlers = {
      onDelta: (text) => {
        awaitingUser = false;
        full = text;
        pending.content = full;
        schedulePaint();
      },
      onThinking: (text) => {
        thinking = text;
        pending.reasoning = thinking;
        pending._thinking = true;
        paintThinking();
      },
      onToolCall: (t) => {
        pending.toolCalls = (pending.toolCalls || []).concat([t]);
        paintToolCards();
      },
      onToolResult: () => { paintToolCards(); },
      onHitl: () => { awaitingUser = true; schedulePaint(); },
    };
    // 额度耗尽时，官方会问"是否用积分继续"。上游没有"用积分继续"的请求字段：
    // 官方客户端是把模型从免费变体（如 hy4flash-free）切到付费变体（hy4flash）
    // 重发——这组映射来自 /v3/config 的 ModelRateLimitCap.lines（后端放在
    // official/models 的 paid_switches 里）。若当前模型没有付费变体，退回原请求
    // 重发一次（上游按账号积分规则处理）；只重试一次。
    let retriedQuota = false;
    const paidModelFor = (modelValue) => {
      const m = /^official\/(.+)$/.exec(String(modelValue || ""));
      if (!m) return "";
      const id = m[1];
      const list = state.paidSwitches || [];
      const hit = list.find((x) => x && x.free_id === id && x.paid_id);
      return hit ? "official/" + hit.paid_id : "";
    };
    // 额度耗尽确认 + 可选切换付费变体。返回 true 表示用户同意用积分重试。
    const confirmQuotaContinue = async (err) => {
      const paid = paidModelFor(model);
      const hint = paid
        ? `\n\n是否消耗积分使用付费版「${modelLabel(paid) || paid.split("/").pop()}」继续本次调用？积分由当前账号承担。`
        : "\n\n是否使用当前账号的积分继续完成本次调用？积分由该账号承担。";
      const ok = await askConfirm(
        "免费额度已用完",
        (err.message || "该模型的免费额度已用完。") + hint,
        paid ? "消耗积分继续" : "用积分继续"
      );
      if (!ok) return false;
      retriedQuota = true;
      if (paid) {
        // 切到付费变体：与官方客户端点「消耗积分使用该模型」一致。
        model = paid;
        body.model = paid;
        pending.model = paid;
        state.model = paid;
        session.model = paid;
        const nextLabel = reasoningEffortLabelForModel(paid);
        if (nextLabel) pending.reasoningEffortLabel = nextLabel;
        else delete pending.reasoningEffortLabel;
        updateModelUI();
      }
      return true;
    };
    for (;;) {
      try {
        result = await streamAnswer(model, body, handlers, streamController.signal);
        break;
      } catch (e) {
        if (e.name === "AbortError") throw e;
        if (e.code === "QUOTA_EXHAUSTED" && !retriedQuota) {
          if (!(await confirmQuotaContinue(e))) throw e;
          // 丢弃失败前可能已产出的零星内容，从干净状态重发。
          full = ""; thinking = "";
          pending.content = ""; pending.reasoning = "";
          delete pending.toolCalls;
          if (thinkEl) thinkEl.hidden = true;
          continue;
        }
        if (/^HTTP 404/.test(e.message)) {
          // 旧版后端没有流式接口：回退到非流式调用
          try {
            const d = await api("/api/personal/chat", "POST", body);
            const text = answerOf(d);
            const think = reasoningOf(d);
            const usage = usageOf(d);
            full = text;
            thinking = think || "";
            result = { text, reasoning: think || "", usage, credit: d.credit_account || null };
            if (thinking) { pending.reasoning = thinking; paintThinking(); }
            paintBubble();
          } catch (de) {
            // 非流式回退同样可能报额度耗尽，走同一个确认逻辑（含付费变体切换）。
            if (de.code === "QUOTA_EXHAUSTED" && !retriedQuota) {
              if (!(await confirmQuotaContinue(de))) throw de;
              const d = await api("/api/personal/chat", "POST", body);
              const text = answerOf(d);
              const think = reasoningOf(d);
              const usage = usageOf(d);
              full = text; thinking = think || "";
              result = { text, reasoning: think || "", usage, credit: d.credit_account || null };
              if (thinking) { pending.reasoning = thinking; paintThinking(); }
              paintBubble();
            } else {
              throw de;
            }
          }
          break;
        }
        throw e;
      }
    }
    if (result) {
      if (result.hitlCancelled) pending.hitlCancelled = true;
      if (typeof result.text === "string" && result.text.length >= full.length) full = result.text;
      if (result.reasoning) thinking = result.reasoning;
      pending.content = full;
      if (thinking) pending.reasoning = thinking;
      if (result.usage) {
        pending.usage = result.usage;
        recordUsage(model, result.usage);
      }
      if (result.credit) void refreshCreditAccounts();
      if (result.toolCalls && result.toolCalls.length) pending.toolCalls = result.toolCalls;
    }
    delete pending.pending;
    delete pending._thinking;
    awaitingUser = false;
    if (!pending.content && !pending.reasoning) pending.error = pending.hitlCancelled ? "你已取消回答，本轮结束" : "上游未返回内容";
  } catch (e) {
    delete pending.pending;
    delete pending._thinking;
    if (e.name === "AbortError") {
      aborted = true;
      pending.content = full;
      if (thinking) pending.reasoning = thinking;
      if (!pending.content && !pending.reasoning) {
        // 没有任何输出：移除占位消息
        const pos = session.messages.indexOf(pending);
        if (pos >= 0) session.messages.splice(pos, 1);
      } else {
        pending.stopped = true;
      }
    } else {
      error = e;
      pending.content = full;
      if (thinking) pending.reasoning = thinking;
      pending.error = (full ? "生成中断：" : "") + (e.message || "调用失败");
    }
  } finally {
    if (paintTimer) clearTimeout(paintTimer);
    streamController = null;
    sending = false;
    updateComposerState();
    saveChatStore();
    const keep = nearBottom($("chat-scroll"));
    renderMessages();
    if (keep) $("chat-scroll").scrollTop = $("chat-scroll").scrollHeight;
    if (aborted && (pending.content || pending.reasoning)) toast("已停止生成");
    if (error) toast("调用失败：" + (error.message || "未知错误"));
    renderSessionList();
    updateChatSub();
  }
}

/** 把 SSE 响应非 2xx 转成带 code 的 Error（与 http api() 的错误形状一致）。 */
async function sseHttpError(resp) {
  let msg = `HTTP ${resp.status}`;
  let errCode = null;
  try {
    const text = await resp.text();
    const data = text ? JSON.parse(text) : {};
    const raw = (data.error && (data.error.message || data.error.code)) || data.error;
    if (raw) msg = typeof raw === "string" ? raw : JSON.stringify(raw);
    if (data.error && data.error.code) errCode = data.error.code;
  } catch { /* keep HTTP status */ }
  const err = new Error(`HTTP ${resp.status} ${msg === `HTTP ${resp.status}` ? "" : msg}`.trim());
  if (errCode) err.code = errCode;
  return err;
}

/** 从 hitl_required.request.action_requests 中取 ask_user_question 的 questions；args 兼容 JSON 字符串。 */
function hitlQuestionsFromRequest(request) {
  try {
    const req = request || {};
    const actions = Array.isArray(req.action_requests) ? req.action_requests : [];
    let action = actions.find((a) => a && a.name === "ask_user_question");
    if (!action) action = actions[0];
    if (!action) return null;
    let args = action.args;
    if (typeof args === "string") args = JSON.parse(args);
    if (!args || typeof args !== "object") return null;
    let questions = args.questions;
    if (typeof questions === "string") questions = JSON.parse(questions);
    if (!Array.isArray(questions) || !questions.length) return null;
    return questions;
  } catch { return null; }
}

/** POST /api/personal/chat/stream，解析 SSE：delta / thinking / done / tool_call / hitl_required / error。 */
async function streamAnswer(model, body, handlers, signal) {
  const resp = await fetch("/api/personal/chat/stream", {
    method: "POST",
    headers: { "Content-Type": "application/json", Accept: "text/event-stream" },
    body: JSON.stringify(body),
    signal,
  });
  if (!resp.ok) throw await sseHttpError(resp);
  if (!resp.body) throw new Error("响应不支持流式读取");

  let full = "";
  let thinking = "";
  let doneText = null;
  let reasoning = "";
  let usage = null;
  let credit = null;
  let hitlCancelled = false;
  const toolCalls = [];

  /* 解析一条 SSE 流；命中 hitl_required 时弹窗提问，POST 答案后续跑，
     递归读取新的 SSE 流。所有累积量在本闭包内共享，保证对话连贯。 */
  async function consumeStream(response) {
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      let idx;
      while ((idx = buffer.indexOf("\n\n")) >= 0) {
        const block = buffer.slice(0, idx);
        buffer = buffer.slice(idx + 2);
        const dataLines = block.split("\n").filter((l) => l.startsWith("data:"));
        if (!dataLines.length) continue;
        const raw = dataLines.map((l) => l.slice(5).trim()).join("\n");
        if (!raw || raw === "[DONE]") continue;
        let ev;
        try { ev = JSON.parse(raw); } catch { continue; }
        if (ev.type === "delta" && typeof ev.text === "string") {
          full += ev.text;
          handlers.onDelta(full);
        } else if (ev.type === "thinking" && typeof ev.text === "string") {
          thinking += ev.text;
          handlers.onThinking(thinking);
        } else if (ev.type === "done") {
          if (typeof ev.text === "string" && ev.text.length >= full.length) doneText = ev.text;
          if (typeof ev.reasoning === "string" && ev.reasoning) reasoning = ev.reasoning;
          if (ev.usage && typeof ev.usage === "object") usage = ev.usage;
          if (ev.credit_account && typeof ev.credit_account === "object") credit = ev.credit_account;
        } else if (ev.type === "tool_call") {
          toolCalls.push({ id: String(ev.id || ""), name: String(ev.name || ""), arguments: String(ev.arguments || ""), result: "" });
          if (typeof handlers.onToolCall === "function") handlers.onToolCall(toolCalls[toolCalls.length - 1]);
        } else if (ev.type === "tool_result") {
          const hit = toolCalls.find((t) => t.id === ev.id && t.id);
          const target = hit || (toolCalls.length ? toolCalls[toolCalls.length - 1] : null);
          if (target && typeof ev.text === "string") target.result = ev.text;
          if (typeof handlers.onToolResult === "function") handlers.onToolResult(target || null);
        } else if (ev.type === "notice") {
          if (typeof ev.message === "string" && ev.message) toast(ev.message);
        } else if (ev.type === "error") {
          const err = new Error(ev.message || "上游返回错误");
          if (ev.code) err.code = ev.code;
          throw err;
        } else if (ev.type === "hitl_required") {
          if (typeof handlers.onHitl === "function") {
            try { handlers.onHitl(ev.request); } catch { /* UI 标记失败不阻断提问 */ }
          }
          const request = ev.request || {};
          const pendingId = request.pending_id;
          const questions = hitlQuestionsFromRequest(request);
          if (!pendingId || !questions) {
            toast("收到提问请求，但内容无法解析，已跳过");
            continue;
          }
          const answers = await askQuestion(questions);
          if (signal && signal.aborted) {
            hitlCancelled = true;
            try { await reader.cancel(); } catch { /* ignore */ }
            return;
          }
          if (!answers) {
            // 用户取消：结束本轮，不把随后到达的 done 当成最终回复。
            hitlCancelled = true;
            toast("已取消回答，本轮对话结束");
            try { await reader.cancel(); } catch { /* ignore */ }
            return;
          }
          const ansResp = await fetch(`/api/personal/chat/ask-user/${encodeURIComponent(String(pendingId))}/answer`, {
            method: "POST",
            headers: { "Content-Type": "application/json", Accept: "text/event-stream" },
            body: JSON.stringify({ answers }),
            signal,
          });
          if (!ansResp.ok) throw await sseHttpError(ansResp);
          if (!ansResp.body) throw new Error("回答接口响应不支持流式读取");
          // 原流在 hitl_required 后通常紧跟 done；停掉它，避免空 done 覆盖续跑答案。
          try { await reader.cancel(); } catch { /* ignore */ }
          doneText = null;
          await consumeStream(ansResp);
          return;
        }
      }
    }
  }

  await consumeStream(resp);

  const text = doneText != null ? doneText : full;
  if (hitlCancelled) return { text, reasoning: reasoning || thinking, usage, credit, toolCalls, hitlCancelled: true };
  if (doneText != null && doneText !== full) handlers.onDelta(doneText);
  if (reasoning && reasoning !== thinking) handlers.onThinking(reasoning);
  return { text, reasoning: reasoning || thinking, usage, credit, toolCalls };
}

function stopStreaming() {
  if (streamController) streamController.abort();
}

async function regenerateLast() {
  if (sending) return;
  const session = currentSession();
  const lastMsg = session.messages[session.messages.length - 1];
  if (lastMsg && lastMsg.role === "assistant") {
    session.messages.pop();
    state.messages = session.messages;
    saveChatStore();
    renderMessages();
  }
  if (!state.messages.some((m) => m.role === "user")) return;
  await requestAssistant();
}

function startEditMessage(idx) {
  if (sending) { toast("正在生成，请先停止或等待完成"); return; }
  const m = state.messages[idx];
  if (!m || m.role !== "user") return;
  state.editingIdx = idx;
  renderMessages({ keepScroll: true });
}

function cancelEditMessage() {
  state.editingIdx = -1;
  renderMessages({ keepScroll: true });
}

async function saveEditMessage(idx) {
  const ta = $("msg-edit-input");
  if (!ta) return;
  const text = ta.value.trim();
  const m = state.messages[idx];
  if (!m) return;
  if (!text && !(m.files && m.files.length)) { toast("请输入消息内容"); return; }
  if (sending) { toast("正在生成，请先停止或等待完成"); return; }
  const session = currentSession();
  const files = m.files || [];
  const wasFirst = idx === 0;
  // 编辑并重发会丢弃 idx 之后的消息；若其中包含已压缩的消息，摘要就失去对应原文，一并清掉。
  const droppedCompacted = session.messages.slice(idx).some((x) => x && x.compacted);
  session.messages.splice(idx, session.messages.length - idx);
  if (droppedCompacted) session.compact = null;
  state.editingIdx = -1;
  state.messages = session.messages;
  if (wasFirst) session.title = (text || (files[0] && files[0].name) || "新对话").replace(/\s+/g, " ").trim().slice(0, 28) || "新对话";
  saveChatStore();
  renderSessionList();
  await sendUserMessage(text, files);
}

/* ==========================================================================
   输入区
   ========================================================================== */
function autoResizePrompt() {
  const ta = $("prompt");
  ta.style.height = "auto";
  ta.style.height = Math.min(220, ta.scrollHeight) + "px";
}
function updateCharCount() {
  const len = $("prompt").value.length;
  $("char-count").textContent = len ? `${len} 字` : "";
}
function updateHint() {
  $("composer-hint").textContent = state.settings.sendKey === "ctrl"
    ? "内容由 AI 生成，请仔细甄别 · Ctrl+Enter 发送 · Enter 换行"
    : "内容由 AI 生成，请仔细甄别 · Enter 发送 · Shift+Enter 换行";
}
function updateComposerState() {
  const hasContent = $("prompt").value.trim().length > 0 || state.pendingFiles.length > 0;
  $("send-btn").disabled = sending || !hasContent;
  $("stop-btn").hidden = !sending;
  $("attach-btn").disabled = sending;
  $("model-btn").disabled = sending;
  $("prompt").disabled = false;
  const polish = $("polish-btn");
  if (polish) {
    polish.disabled = sending || state.polishing || !$("prompt").value.trim();
    polish.classList.toggle("spinning", !!state.polishing);
  }
  const rbtn = $("reasoning-btn");
  if (rbtn) rbtn.disabled = sending;
  updateReasoningUI();
  updateContextRing();
}

async function polishPrompt() {
  if (sending || state.polishing) return;
  const ta = $("prompt");
  const draft = ta.value.trim();
  if (!draft) { toast("请先输入提示词"); return; }
  const model = state.model || currentSession().model;
  if (!model) { toast("请先选择模型"); openModelPopover(); return; }
  const kind = state.assistKind || "chat.prompt";
  const kindLabel = { "chat.prompt": "提示词已增强", "continue": "续写完成", "rewrite": "改写完成", "summary": "摘要完成" }[kind] || "处理完成";
  state.polishing = true;
  updateComposerState();
  try {
    const timeoutSec = Math.max(5, Number(promptEnhanceCfg && promptEnhanceCfg.timeout) || 60);
    const r = await apiWithTimeout("/api/personal/assist", "POST", { kind, text: draft, model }, timeoutSec * 1000);
    const text = String(r.text || "").trim();
    if (!text) { toast("模型未返回结果"); return; }
    ta.value = kind === "continue" ? (draft.replace(/\s+$/, "") + text) : text;
    autoResizePrompt();
    updateCharCount();
    updateComposerState();
    ta.focus();
    ta.setSelectionRange(ta.value.length, ta.value.length);
    toast(kindLabel);
  } catch (e) {
    const msg = e && e.name === "AbortError" ? `增强请求超时（${Math.max(5, Number(promptEnhanceCfg && promptEnhanceCfg.timeout) || 60)} 秒）` : ((e && e.message) || "请稍后重试");
    toast("增强失败：" + msg);
  } finally {
    state.polishing = false;
    updateComposerState();
  }
}

/* ---- 语音输入（本地离线转写，走 voice-input 插件） ----
   参考 DeepSeek Harness：浏览器只负责录音（getUserMedia + MediaRecorder），
   重采样为 16kHz 单声道 WAV 后交后端本地 Whisper 转写。不依赖浏览器在线识别，
   Electron 内可用。麦克风按钮只在「voice-input」插件已安装且启用时显示。 */
const voice = { enabled: false, listening: false, recorder: null, stream: null, chunks: [], base: "", busy: false };

function voiceRecordingSupported() {
  return !!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia && window.MediaRecorder);
}

// 只在插件已安装且启用时暴露麦克风入口。
async function refreshVoicePlugin() {
  try {
    const d = await api("/api/personal/plugins");
    const p = (d.plugins || []).find((x) => x.slug === "voice-input");
    voice.enabled = !!(p && p.enabled !== false);
  } catch (_) { voice.enabled = false; }
  const btn = $("mic-btn");
  if (btn) btn.hidden = !voice.enabled;
}

function voiceSetListening(on) {
  voice.listening = on;
  const btn = $("mic-btn");
  if (btn) {
    btn.classList.toggle("recording", on);
    btn.title = on ? "语音输入：正在录音，点击结束并转写" : "语音输入：点击开始，再点停止";
  }
}

function voiceStop() {
  try { if (voice.recorder && voice.recorder.state === "recording") voice.recorder.stop(); } catch (_) {}
  voiceSetListening(false);
}

// 把录音 blob 解码并重采样成 16kHz 单声道 PCM16 WAV（Harness audio.ts 同款）。
async function voiceEncodeWav(blob) {
  const Ctx = window.AudioContext || window.webkitAudioContext;
  if (!Ctx) throw new Error("当前环境不支持音频解码");
  const ctx = new Ctx();
  try {
    const decoded = await ctx.decodeAudioData(await blob.arrayBuffer());
    const rate = 16000;
    const len = Math.max(1, Math.floor(decoded.duration * rate));
    const offline = new OfflineAudioContext(1, len, rate);
    const src = offline.createBufferSource();
    src.buffer = decoded;
    src.connect(offline.destination);
    src.start();
    const rendered = await offline.startRendering();
    const samples = rendered.getChannelData(0);
    const bytes = new Uint8Array(44 + samples.length * 2);
    const view = new DataView(bytes.buffer);
    const text = (at, s) => { for (let i = 0; i < s.length; i++) bytes[at + i] = s.charCodeAt(i); };
    text(0, "RIFF"); view.setUint32(4, bytes.length - 8, true); text(8, "WAVE"); text(12, "fmt ");
    view.setUint32(16, 16, true); view.setUint16(20, 1, true); view.setUint16(22, 1, true);
    view.setUint32(24, rate, true); view.setUint32(28, rate * 2, true);
    view.setUint16(32, 2, true); view.setUint16(34, 16, true); text(36, "data");
    view.setUint32(40, samples.length * 2, true);
    for (let i = 0; i < samples.length; i++) {
      const v = Math.max(-1, Math.min(1, samples[i]));
      view.setInt16(44 + i * 2, Math.round(v * (v < 0 ? 32768 : 32767)), true);
    }
    return bytes;
  } finally { try { await ctx.close(); } catch (_) {} }
}

function voiceBytesToBase64(bytes) {
  let s = "";
  for (let i = 0; i < bytes.length; i += 8192) s += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return btoa(s);
}

async function voiceFinish() {
  if (!voice.recorder || voice.busy) return;
  voice.busy = true;
  voiceSetListening(false);
  try {
    await new Promise((resolve) => {
      voice.recorder.onstop = resolve;
      try { voice.recorder.stop(); } catch (_) { resolve(); }
    });
    voice.stream && voice.stream.getTracks().forEach((t) => t.stop());
    voice.stream = null;
    const blob = new Blob(voice.chunks, { type: voice.recorder.mimeType || "audio/webm" });
    voice.chunks = [];
    if (!blob.size) { toast("没有录到声音，请重试"); return; }
    if (blob.size > 12 * 1024 * 1024) { toast("录音过长，请控制在 12 秒内重试"); return; }
    toast("正在本地转写…");
    const wav = await voiceEncodeWav(blob);
    const d = await api("/api/personal/voice/transcribe", "POST", { audio: voiceBytesToBase64(wav) });
    const text = String(d.text || "").trim();
    if (!text) { toast("没有识别到语音，请靠近麦克风再试"); return; }
    const ta = $("prompt");
    const base = voice.base ? ta.value.trim() : "";
    ta.value = base ? (base + (base.endsWith(" ") ? "" : " ") + text) : text;
    autoResizePrompt();
    updateCharCount();
    updateComposerState();
    ta.focus();
  } catch (e) {
    const code = e && e.code;
    if (code === "VOICE_NOT_INSTALLED") {
      toast("语音依赖未安装：" + ((e.message || "").slice(0, 60)));
    } else if (code === "VOICE_NO_SPEECH") {
      toast("没有识别到语音，请靠近麦克风再试");
    } else {
      toast("语音转写失败：" + ((e && e.message) || "未知错误"));
    }
  } finally {
    voice.busy = false;
    voice.recorder = null;
  }
}

async function toggleVoiceInput() {
  if (voice.listening) { voiceFinish(); return; }
  if (voice.busy) { toast("正在转写中，请稍候"); return; }
  if (sending) { toast("请等当前回复结束再使用语音输入"); return; }
  if (!voice.enabled) { toast("请先在插件市场安装并启用「语音输入」插件"); return; }
  if (!voiceRecordingSupported()) { toast("当前浏览器不支持录音，请用新版 Edge / Chrome 打开"); return; }
  let stream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      audio: { echoCancellation: true, noiseSuppression: true }, video: false,
    });
  } catch (e) {
    toast(e && e.name === "NotAllowedError" ? "麦克风权限被拒绝，请在设置里允许" : "无法打开麦克风，请检查设备");
    return;
  }
  try {
    voice.stream = stream;
    voice.chunks = [];
    voice.base = ($("prompt").value || "").trim() ? "1" : "";
    const rec = new MediaRecorder(stream);
    voice.recorder = rec;
    rec.ondataavailable = (ev) => { if (ev.data && ev.data.size > 0) voice.chunks.push(ev.data); };
    rec.onerror = () => { voiceSetListening(false); toast("录音出错，请重试"); };
    rec.start();
    voiceSetListening(true);
  } catch (e) {
    stream.getTracks().forEach((t) => t.stop());
    voice.stream = null;
    toast("语音输入启动失败，请重试");
  }
}

async function sendMessage() {
  if (sending) return;
  if (voice.listening) voiceStop();
  const input = $("prompt");
  const raw = input.value.trim();
  const files = state.pendingFiles.slice();
  const model = state.model || $("model-btn-label").dataset.value || "";
  if (!model) { toast("请先选择模型"); openModelPopover(); return; }
  if (!raw && !files.length) { toast("请输入消息"); return; }
  const slash = resolveSlashCommand(raw);
  if (slash.handled) {
    if (slash.keepInput) return;
    hideSlashPopup();
    input.value = "";
    state.pendingFiles = [];
    renderAttachRow();
    autoResizePrompt();
    updateCharCount();
    updateComposerState();
    return;
  }
  const text = slash.text;
  hideSlashPopup();
  input.value = "";
  state.pendingFiles = [];
  renderAttachRow();
  autoResizePrompt();
  updateCharCount();
  updateComposerState();
  showView("chat");
  await sendUserMessage(text, files);
}

/* ==========================================================================
   模型选择器
   ========================================================================== */
function modelEntries() {
  const entries = [];
  if (state.active && !state.guest) {
    (state.officialModels || []).forEach((m) => entries.push({
      value: "official/" + m.id,
      label: m.name || m.id,
      group: "官方模型",
      providerName: "WorkBuddy 官方",
      modelId: m.id,
      icon: OFFICIAL_LOGO,
      contextWindow: Number(m.context_window) > 0 ? Number(m.context_window) : 0,
      maxOutputTokens: Number(m.max_output_tokens) > 0 ? Number(m.max_output_tokens) : 0,
      reasoning: m.reasoning_config || null,
      description: m.description || "",
      credits: typeof m.credits === "string" ? m.credits.trim() : "",
      vendor: typeof m.vendor === "string" ? m.vendor.trim() : "",
      tags: Array.isArray(m.tags) ? m.tags : [],
      supportsImages: m.supports_images === true,
      supportsReasoning: m.supports_reasoning === true,
      onlyReasoning: m.only_reasoning === true,
    }));
  }
  state.providers.filter((p) => p.enabled).forEach((p) => {
    (p.models || []).forEach((m) => entries.push({
      value: `${p.name}/${m.id}`,
      label: m.id,
      group: "第三方 · " + p.name,
      providerName: p.name,
      modelId: m.id,
      icon: providerLogoOf(p, m.id),
      contextWindow: Number(m.context_window) > 0 ? Number(m.context_window) : 0,
      maxOutputTokens: Number(m.max_output_tokens) > 0 ? Number(m.max_output_tokens) : 0,
      reasoning: m.reasoning_config || null,
      description: p.base_url || "",
      credits: "",
      vendor: "",
      tags: [],
      supportsImages: false,
      supportsReasoning: !!m.reasoning_config,
      onlyReasoning: false,
    }));
  });
  return entries;
}

function setModelBtnIcon(src) {
  const img = $("model-btn-icon");
  if (!img) return;
  if (!src) { img.hidden = true; return; }
  img.hidden = false;
  img.onerror = () => { img.onerror = null; img.src = CUSTOM_LOGO; };
  img.src = src;
}

function updateModelUI() {
  const entries = modelEntries();
  const el = $("model-btn-label");
  el.dataset.value = state.model || "";
  const cur = state.model ? entries.find((x) => x.value === state.model) : null;
  if (state.model && cur) {
    el.textContent = cur.label;
    setModelBtnIcon(cur.icon);
  } else if (state.model) {
    el.textContent = String(state.model).split("/").pop() + "（不可用）";
    setModelBtnIcon(CUSTOM_LOGO);
  } else {
    el.textContent = state.modelsLoading && !entries.length ? "加载模型中…" : (entries.length ? "选择模型" : "暂无可用模型");
    setModelBtnIcon("");
  }
  $("model-btn").title = state.model
    ? (cur ? "当前模型：" + modelLabel(state.model) : "当前模型不可用，请重新选择")
    : "选择模型";
  const pop = $("model-popover");
  if (pop && !pop.hidden) renderModelList();
  updateReasoningUI();
  updateContextRing();
  if (!$("reasoning-popover").hidden) renderReasoningPanel();
  if (!$("ctx-popover").hidden) renderCtxPanel();
}

function fmtModelTokens(n) {
  if (!n) return "";
  if (n >= 1000000) return (n / 1000000).toFixed(n % 1000000 ? 1 : 0) + "M";
  if (n >= 1000) return Math.round(n / 1000) + "K";
  return String(n);
}

/** Official multiplier as shipped in the upstream catalog (e.g. "x0.17"). */
function fmtCredits(credits) {
  const raw = String(credits || "").trim();
  const value = /^[x×]/i.test(raw) ? raw.slice(1) : raw;
  // Only official numeric multipliers are shown; malformed upstream values
  // are treated as "unknown" instead of being rendered as a badge.
  return /^\d+(?:\.\d+)?$/.test(value) ? "×" + value : "";
}

/* 思考强度档位：低 / 中 / 高（档位只是分组，实际下发的 effort 必须来自模型出厂配置） */
const EFFORT_TIERS = [
  { key: "low", label: "低", match: ["minimal", "low"] },
  { key: "medium", label: "中", match: ["medium", "moderate", "balanced"] },
  { key: "high", label: "高", match: ["high", "xhigh", "max"] },
];
function effortTier(effort) {
  const e = String(effort || "").toLowerCase();
  return (EFFORT_TIERS.find((t) => t.match.includes(e)) || {}).key || "";
}
function tierChoices(entry) {
  const cap = normalizeReasoningConfig(entry && entry.reasoning);
  if (!cap || cap.statusOnly || !cap.efforts.length) return [];
  return cap.efforts.map((effort) => {
    const tier = EFFORT_TIERS.find((t) => t.match.includes(effort));
    return { effort, tier: tier ? tier.key : "", label: effortLabel(effort), tierLabel: tier ? tier.label + "档" : "" };
  });
}
function tierChoiceHtml(entry, rs) {
  return tierChoices(entry).map((t) => reasoningOptionHtml(
    `data-reasoning-effort="${esc(t.effort)}" data-tier="${esc(t.tier)}"`,
    esc(t.label) + (t.tierLabel ? ` <span class="tier-pill">${esc(t.tierLabel)}</span>` : ""),
    t.effort,
    "",
    rs.effort === t.effort,
  )).join("");
}

/** Secondary line for a model option: duplicate-id disambiguation plus the
 *  capability metadata the upstream catalog provides (never fabricated). */
function modelSubText(e, showId) {
  const bits = [];
  if (showId && e.modelId) bits.push(e.modelId);
  if (e.contextWindow) bits.push("上下文 " + fmtModelTokens(e.contextWindow));
  if (e.maxOutputTokens) bits.push("输出 " + fmtModelTokens(e.maxOutputTokens));
  return bits.join(" · ");
}

function modelEmptyStateText(q) {
  if (q) return "没有匹配的模型";
  if (state.modelsLoading) return "正在加载模型列表…";
  const officialUnavailable = state.active && !state.guest && state.officialModelError;
  const providerUnavailable = state.providersError;
  if (officialUnavailable && !state.officialModels.length) {
    return `官方模型加载失败：${esc(state.officialModelError)}<br>点击下方「刷新模型列表」重试。`;
  }
  if (state.guest) {
    return providerUnavailable && !state.providers.length
      ? `第三方模型加载失败：${esc(providerUnavailable)}<br>点击下方「刷新模型列表」重试。`
      : "游客模式仅可使用第三方模型。<br>请先在「第三方模型」添加模型接口。";
  }
  if (providerUnavailable && !state.providers.length) {
    return `第三方模型加载失败：${esc(providerUnavailable)}<br>点击下方「刷新模型列表」重试。`;
  }
  if (officialUnavailable) {
    return `官方模型加载失败：${esc(state.officialModelError)}<br>点击下方「刷新模型列表」重试。`;
  }
  return "暂无可用模型。<br>登录 WorkBuddy 账号或先添加第三方模型接口。";
}

function renderModelList() {
  const box = $("model-list");
  const q = ($("model-search").value || "").trim().toLowerCase();
  const entries = modelEntries().filter((e) =>
    !q || e.label.toLowerCase().includes(q) || e.value.toLowerCase().includes(q) || e.group.toLowerCase().includes(q));
  if (!entries.length) {
    setHtml(box, `<div class="model-empty">${modelEmptyStateText(q)}</div>`);
    return;
  }
  const groups = new Map();
  entries.forEach((e) => {
    if (!groups.has(e.group)) groups.set(e.group, []);
    groups.get(e.group).push(e);
  });
  let html = "";
  groups.forEach((items, group) => {
    const labelCount = new Map();
    items.forEach((e) => labelCount.set(e.label, (labelCount.get(e.label) || 0) + 1));
    html += `<div class="model-group-title">${esc(group)}</div>`;
    html += items.map((e) => {
      const selected = e.value === state.model;
      const summary = reasoningSummary(e);
      const sub = modelSubText(e, (labelCount.get(e.label) || 0) > 1);
      const tip = [e.label, e.modelId, e.description].filter(Boolean).join(" · ");
      const credits = fmtCredits(e.credits);
      const creditsHtml = credits
        ? `<span class="m-credits" title="官方倍率：${esc(credits)}">${esc(credits)}</span>`
        : '<span class="m-credits muted" title="第三方模型无官方倍率">倍率 —</span>';
      const ca = creditAccountFor(e.value);
      const balanceHtml = ca
        ? `<span class="ca-balance${Number(ca.remaining_units) <= 0 ? " empty" : ""}" title="该模型积分账户剩余（点击查看）">余额 ${esc(fmtCreditUnits(ca.remaining_units))}</span>`
        : "";
      return `<div class="model-option-row ${selected ? "selected" : ""}" data-model-row="${esc(e.value)}">
        <button class="model-option ${selected ? "selected" : ""}" type="button" data-model="${esc(e.value)}" title="${esc(tip)}">
          ${modelIconImg(e.icon, "model-ic")}
          <span class="m-text">
            <span class="m-name">${esc(e.label)}</span>
            ${sub ? `<span class="m-sub">${esc(sub)}</span>` : ""}
          </span>
          ${creditsHtml}
          ${balanceHtml}
          ${selected ? '<span class="m-check"><svg class="ic"><use href="#i-check"/></svg></span>' : ""}
        </button>
        ${summary ? `<button class="m-reason" type="button" data-reasoning-for="${esc(e.value)}" title="思考模式 / 思考强度"><svg class="ic"><use href="#i-brain"/></svg><span>${esc(summary)}</span></button>` : ""}
      </div>`;
    }).join("");
  });
  setHtml(box, html);
}

function openModelPopover() {
  const pop = $("model-popover");
  const btn = $("model-btn");
  if ($("reasoning-popover")) closeReasoningPopover();
  if ($("assist-popover")) closeAssistPopover();
  if ($("ctx-popover")) closeCtxPopover();
  if ($("chat-account-popover")) closeChatAccountPopover();
  if ($("model-info-popover")) closeModelInfoPopover();
  const rect = btn.getBoundingClientRect();
  const width = Math.min(340, window.innerWidth - 24);
  let left = rect.left;
  if (left + width > window.innerWidth - 12) left = window.innerWidth - width - 12;
  if (left < 12) left = 12;
  pop.style.left = left + "px";
  pop.style.width = width + "px";
  pop.style.bottom = (window.innerHeight - rect.top + 8) + "px";
  pop.style.top = "auto";
  pop.hidden = false;
  $("model-search").value = "";
  renderModelList();
  setTimeout(() => $("model-search").focus(), 0);
  // First open with an empty/stale catalog: fetch in the background.
  if (state.active && !state.guest && !state.officialModels.length && !state.modelsLoading) {
    loadModels();
  }
}
function closeModelPopover() { $("model-popover").hidden = true; }

function selectModel(value) {
  if (!value) return;
  state.model = value;
  const cur = currentSession();
  cur.model = value;
  saveChatStore();
  updateModelUI();
  closeModelPopover();
}

/* ---------- 拉取模型列表 ---------- */
let modelsPromise = null;
async function fetchOfficialModels() {
  if (!state.active || state.guest) {
    state.officialModels = [];
    state.paidSwitches = [];
    state.officialModelError = "";
    return;
  }
  try {
    const d = await api("/api/personal/official/models");
    const list = Array.isArray(d.models) ? d.models : [];
    if (list.length) {
      state.officialModels = list;
      state.paidSwitches = Array.isArray(d.paid_switches) ? d.paid_switches : [];
      state.officialModelError = "";
    } else {
      // Keep the last successful list; surface why it is empty instead of
      // silently replacing it with [].
      const detail = Array.isArray(d.errors) && d.errors.length ? String(d.errors[0]) : "";
      state.officialModelError = detail ? "未获取到官方模型（" + detail + "）" : "官方模型列表为空";
    }
  } catch (e) {
    // Keep the previous list on transient failures.
    const status = e && e.status;
    state.officialModelError = status === 401 || status === 403
      ? "WorkBuddy 登录状态已失效，请重新进入账号"
      : "官方模型加载失败：" + ((e && e.message) || "网络错误");
  }
  state.officialModelsAt = Date.now();
}
async function fetchProviders() {
  try {
    const d = await api("/api/personal/providers");
    state.providers = d.providers || [];
    state.providersError = "";
  } catch (e) {
    state.providersError = (e && e.message) || "网络错误";
  }
}

/** If the currently selected model vanished from the list (e.g. an official
 *  model that is no longer in the WorkBuddy menu), fall back to the first
 *  available model and tell the user. */
function ensureValidModel() {
  const entries = modelEntries();
  if (!entries.length || !state.model) return;
  if (entries.some((e) => e.value === state.model)) return;
  const old = state.model;
  const fallback = entries[0];
  state.model = fallback.value;
  const cur = currentSession();
  cur.model = state.model;
  saveChatStore();
  toast(`模型「${old.split("/").pop()}」当前不可用，已切换为「${fallback.label}」`);
}

async function loadModels() {
  if (modelsPromise) return modelsPromise;
  state.modelsLoading = true;
  currentSession().model = state.model;
  updateModelUI();
  if (!$("model-popover").hidden) renderModelList();
  modelsPromise = (async () => {
    try {
      await Promise.all([fetchOfficialModels(), fetchProviders()]);
      state.modelsLoaded = true;
      renderProviderList();
      ensureValidModel();
    } finally {
      state.modelsLoading = false;
      modelsPromise = null;
      updateModelUI();
      if (!$("model-popover").hidden) renderModelList();
    }
  })();
  return modelsPromise;
}

async function refreshModelsFromPopover() {
  await loadModels();
  if (state.active && !state.guest && state.officialModelError && !state.officialModels.length) {
    toast(state.officialModelError);
    return;
  }
  const official = state.active && !state.guest ? state.officialModels.length : 0;
  const third = modelEntries().filter((e) => e.group !== "官方模型").length;
  toast(`模型列表已刷新：官方 ${official} 个，第三方 ${third} 个`);
}

/* ==========================================================================
   登录门 / 状态 / 账号
   ========================================================================== */
function renderGate() {
  const showApp = entered();
  $("login-view").hidden = showApp;
  $("app-view").hidden = !showApp;
  if (showApp) return;
  const box = $("login-accounts");
  const guestItem = `<div class="account-item">
    <div><strong>游客</strong><div class="meta">仅本机使用 · 官方模型与积分不可用</div></div>
    <button class="btn ghost" data-guest="1" type="button">进入</button></div>`;
  if (!state.accounts.length) {
    setHtml(box, guestItem + '<div class="hint">未发现本机已登录的 WorkBuddy 账号（~/.wb-switch/accounts.json），可游客进入后添加第三方模型。</div>');
  } else {
    box.innerHTML = guestItem + state.accounts.map((a) => `
      <div class="account-item">
        <div><strong>${esc(a.nickname)}</strong><div class="meta">${esc(a.domain || a.edition || "")} · ${esc(a.id)}</div></div>
        <button class="btn primary" data-login="${esc(a.id)}" type="button">进入</button>
      </div>`).join("");
  }
  box.querySelectorAll("[data-guest]").forEach((b) => b.addEventListener("click", () => doLogin({ guest: true }, "已进入游客模式")));
  box.querySelectorAll("[data-login]").forEach((b) => b.addEventListener("click", () => doLogin({ account_id: b.dataset.login }, "登录成功")));
}

async function doLogin(body, okMsg) {
  try {
    $("login-error").hidden = true;
    await api("/api/personal/login", "POST", body);
    toast(okMsg);
    await loadStatus();
  } catch (e) {
    const err = $("login-error");
    err.textContent = "进入失败：" + e.message;
    err.hidden = false;
  }
}

/** 本对话积分账号：选当前会话用哪个 WorkBuddy 账号的积分；"" = 跟随当前登录账号。 */
function chatAccountChoice() {
  const cur = state.sessions.find((s) => s.id === state.sessionId);
  const bound = cur ? (cur.accountId || "") : "";
  const accounts = Array.isArray(state.accounts) ? state.accounts : [];
  // Only keep the current value if it still exists in the local store.
  const valid = accounts.some((a) => a.id === bound);
  const chosen = valid ? bound : "";
  if (cur && chosen !== bound) cur.accountId = "";
  return { cur, accounts, chosen };
}
function renderChatAccount() {
  const btn = $("chat-account-btn");
  if (!btn) return;
  const { accounts, chosen } = chatAccountChoice();
  const label = $("chat-account-label");
  const picked = accounts.find((a) => a.id === chosen);
  if (label) label.textContent = picked ? (picked.nickname || picked.name || picked.id) : (state.guest ? "游客账号" : "使用当前账号");
  btn.disabled = !accounts.length;
  btn.title = picked
    ? `本对话使用「${picked.nickname || picked.id}」的积分`
    : "本对话跟随当前登录账号（点此为本对话单独选账号）";
  btn.classList.toggle("on", !!picked);
  btn.classList.toggle("is-empty", !accounts.length);
  if (!$("chat-account-popover").hidden) renderChatAccountList();
}
function renderChatAccountList() {
  const box = $("chat-account-list");
  if (!box) return;
  const { accounts, chosen } = chatAccountChoice();
  const row = (value, name, sub) => {
    const selected = chosen === value;
    return `<button class="model-option ${selected ? "selected" : ""}" type="button" data-chat-account="${esc(value)}">
        <span class="m-text">
          <span class="m-name">${esc(name)}</span>
          <span class="m-sub">${esc(sub)}</span>
        </span>
        ${selected ? '<span class="m-check"><svg class="ic"><use href="#i-check"/></svg></span>' : ""}
      </button>`;
  };
  let html = `<div class="model-group-title">积分账号 · 仅作用于本对话</div>`;
  html += row("", state.guest ? "游客（默认）" : "使用当前登录账号",
    state.guest ? "本对话沿用游客身份" : "与账号管理里当前登录的账号保持一致");
  if (accounts.length) {
    html += accounts.map((a) => row(a.id, a.nickname || a.name || a.id, a.domain || a.edition || a.id)).join("");
  } else {
    html += `<div class="model-empty">本机没有已登录的 WorkBuddy 账号</div>`;
  }
  setHtml(box, html);
}
function openChatAccountPopover() {
  const pop = $("chat-account-popover");
  if ($("model-popover")) closeModelPopover();
  if ($("reasoning-popover")) closeReasoningPopover();
  if ($("assist-popover")) closeAssistPopover();
  if ($("ctx-popover")) closeCtxPopover();
  if ($("model-info-popover")) closeModelInfoPopover();
  renderChatAccountList();
  pop.hidden = false;
  positionPopoverAbove(pop, $("chat-account-btn"), 320);
}
function closeChatAccountPopover() { $("chat-account-popover").hidden = true; }
function selectChatAccount(value) {
  const cur = currentSession();
  cur.accountId = value || "";
  saveChatStore();
  renderChatAccount();
  updateChatSub();
  const a = (state.accounts || []).find((x) => x.id === cur.accountId);
  toast(a ? `本对话已切换账号：${a.nickname || a.name || a.id}` : "本对话改为跟随当前登录账号");
  closeChatAccountPopover();
}

function updateChatSub() {
  const cur = state.sessions.find((s) => s.id === state.sessionId);
  const status = state.guest ? "游客模式 · 仅第三方模型可用"
    : state.active ? `已登录 ${state.active.nickname}` : "选择模型后开始对话";
  if (state.view === "chat" && cur && cur.messages.length) {
    $("chat-sub").textContent = `${cur.title || "新对话"} · ${status}`;
  } else {
    $("chat-sub").textContent = status;
  }
  renderChatAccount();
}

async function loadStatus() {
  try {
    const s = await api("/api/personal/status");
    state.accounts = s.accounts || [];
    state.active = s.active_account || null;
    state.guest = s.guest === true;
    const scope = entered() ? chatScope() : "anon";
    if (state.chatScope !== scope) {
      state.chatScope = scope;
      if (entered()) {
        loadChatStore();
        state.editingIdx = -1;
        renderMessages();
        renderSessionList();
      } else {
        state.sessions = [];
        state.sessionId = "";
        state.messages = [];
        state.model = "";
        state.credits = null;
        state.creditsAt = 0;
        renderSessionList();
      }
    }
    const name = state.guest ? "游客" : state.active ? state.active.nickname : "未登录";
    $("account-label").textContent = state.guest ? "游客（官方模型不可用）"
      : state.active ? `已登录：${state.active.nickname}` : "未登录";
    $("account-avatar").textContent = (name || "O").trim().charAt(0).toUpperCase() || "O";
    $("account-credit").textContent = state.guest ? "游客模式" : state.active ? "查询积分中…" : "—";
    if ($("credits-account")) $("credits-account").textContent = creditsAccountText();
    if ((state.guest || !state.active) && $("credits-popover") && !$("credits-popover").hidden) closeCreditsPopover();

    $("gate-credits").hidden = !state.guest;
    $("acct-export-btn").disabled = state.guest;
    $("acct-import-btn").disabled = state.guest;
    $("acct-file-hint").textContent = state.guest
      ? "游客模式不可用账号文件：请用 WorkBuddy 账号登录后再导入 / 导出。"
      : "导出会生成含登录凭据的 JSON 备份文件（等同密码，仅本机妥善保存）；导入会把备份里的账号合并进本机账号库，重复的自动跳过。";
    updateChatSub();
    renderGate();
    updateModelUI();
    if (!entered()) return;
    renderAccounts();
    await loadModels();
    updateModelUI();
    if (state.model) { currentSession().model = state.model; }
    if (state.active && !state.guest) loadCredits();
    else renderCreditsEmpty();
    renderLocalInfo();
  } catch (e) { toast("读取状态失败：" + e.message); }
}

function renderCreditsEmpty() {
  $("credits-summary").innerHTML = state.guest
    ? '<div class="hint">游客模式无积分信息</div>' : '<div class="hint">点头像可查看当前账号的积分与资源包。</div>';
  $("credits-resources").innerHTML = "";
  $("credits-raw").hidden = true;
}

function renderAccounts() {
  const box = $("account-list");
  if (!state.accounts.length) {
    setHtml(box, '<div class="hint">未发现本机已登录的 WorkBuddy 账号。</div>');
    return;
  }
  box.innerHTML = state.accounts.map((a) => `
    <div class="account-item ${state.active && state.active.id === a.id ? "current" : ""}">
      <div><strong>${esc(a.nickname)}</strong><div class="meta">${esc(a.domain || a.edition || "")} · ${esc(a.id)}</div></div>
      <button class="btn ${state.active && state.active.id === a.id ? "ghost" : "primary"}" data-login="${esc(a.id)}" type="button">
        ${state.active && state.active.id === a.id ? "当前" : "切换"}
      </button>
    </div>`).join("");
  box.querySelectorAll("[data-login]").forEach((b) => b.addEventListener("click", async () => {
    if (b.disabled) return;
    b.disabled = true;
    try {
      await api("/api/personal/login", "POST", { account_id: b.dataset.login });
      toast("已切换账号");
      await loadStatus();
    } catch (e) { toast("切换失败：" + e.message); b.disabled = false; }
  }));
}

/* ---------- 账号文件导入 / 导出 ---------- */
async function exportAccountFile() {
  try {
    const d = await api("/api/personal/accounts/export");
    const blob = new Blob([JSON.stringify(d.accounts || [], null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    const stamp = new Date().toISOString().slice(0, 10);
    a.href = url;
    a.download = `wb-switch-accounts-${stamp}.json`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
    $("acct-file-result").hidden = false;
    out("acct-file-result", `已导出 ${d.total} 个账号到本地文件（含登录凭据，等同密码，请妥善保存）。`);
    toast("账号文件已导出");
  } catch (e) { $("acct-file-result").hidden = false; out("acct-file-result", "导出失败：" + e.message); }
}

async function importAccountFile(file) {
  if (!file) return;
  try {
    const text = await file.text();
    const d = await api("/api/personal/accounts/import", "POST", { file_text: text });
    $("acct-file-result").hidden = false;
    out("acct-file-result", `导入完成：新增 ${d.imported} 个，跳过重复 ${d.skipped} 个，现有共 ${d.total} 个。`);
    toast("账号文件已导入");
    $("acct-import-file").value = "";
    await loadStatus();
  } catch (e) { $("acct-file-result").hidden = false; out("acct-file-result", "导入失败：" + e.message); }
}

/* ---------- 积分（头像区弹层） ---------- */
let creditsLoading = false;

function creditsAccountText() {
  if (state.guest) return "游客模式 · 官方模型与积分不可用";
  if (!state.active) return "未登录";
  const sub = state.credits && state.credits.subscription;
  return `已登录：${state.active.nickname}${sub ? " · " + sub : ""}`;
}

function fmtCreditNumber(n) {
  if (n == null || n === "") return "-";
  if (typeof n !== "number" && typeof n !== "string") return "-";
  const v = Number(n);
  // Never emit the raw value into innerHTML: upstream credit fields are
  // untrusted and may carry markup. Non-numeric input degrades to a placeholder.
  if (!Number.isFinite(v)) return "-";
  return v.toLocaleString("zh-CN", { minimumFractionDigits: 0, maximumFractionDigits: 2 });
}

/* 套餐/积分分组：优先使用上游带可读名称的 CreditGroups，缺省回退到资源包。 */
function creditPackageRows(d) {
  const hasAmount = (x) => Number(x) > 0;
  const groups = (d.groups || []).filter((g) => g && g.name && (hasAmount(g.total) || hasAmount(g.remaining)));
  if (groups.length) {
    return groups.map((g) => ({
      name: String(g.name),
      remaining: g.remaining,
      total: g.total,
      used: g.used,
    }));
  }
  const resources = (d.resources || []).filter((r) => r && (hasAmount(r.total) || hasAmount(r.remaining)));
  return resources.map((r, i) => ({
    name: r.name ? String(r.name) : `资源包 ${i + 1}`,
    remaining: r.remaining,
    total: r.total,
    used: r.used,
  }));
}

function renderCreditsStats(d) {
  const used = d.total_used != null
    ? d.total_used
    : (Number(d.total_capacity) || 0) - (Number(d.total_remaining) || 0);
  const sub = d.subscription ? String(d.subscription) : "-";
  $("credits-summary").innerHTML = `
    <div class="cstat"><div class="k">剩余积分</div><div class="v">${fmtCreditNumber(d.total_remaining)}</div></div>
    <div class="cstat"><div class="k">总额度</div><div class="v">${fmtCreditNumber(d.total_capacity)}</div></div>
    <div class="cstat"><div class="k">已用积分</div><div class="v">${fmtCreditNumber(used)}</div></div>
    <div class="cstat"><div class="k">当前套餐</div><div class="v">${esc(sub)}</div></div>`;
  const rows = creditPackageRows(d);
  $("credits-resources").innerHTML = rows.map((r) => {
    const total = Number(r.total) || 0;
    const remaining = Number(r.remaining) || 0;
    const pct = total > 0 ? Math.max(0, Math.min(100, (remaining / total) * 100)) : 0;
    const usedVal = r.used != null ? r.used : Math.max(0, total - remaining);
    return `
    <div class="list-item credit-pkg">
      <div class="credit-pkg-head"><strong>${esc(r.name)}</strong><span class="credit-pkg-pct">剩余 ${Math.round(pct)}%</span></div>
      <div class="cbar"><i style="width:${pct.toFixed(1)}%"></i></div>
      <div class="meta">剩余 ${fmtCreditNumber(r.remaining)} / 总量 ${fmtCreditNumber(r.total)} · 已用 ${fmtCreditNumber(usedVal)}</div>
    </div>`;
  }).join("") || '<div class="hint" style="margin-top:8px">上游未返回套餐明细，可展开下方原始数据。</div>';
  if (rows.length) {
    $("credits-raw").hidden = true;
  } else {
    $("credits-raw").hidden = false;
    out("credits-raw", d.raw);
  }
  if (d.total_remaining != null) {
    $("account-credit").textContent = `剩余积分 ${fmtCreditNumber(d.total_remaining)}`;
  }
  $("credits-account").textContent = creditsAccountText();
}

function positionCreditsPopover() {
  const pop = $("credits-popover");
  const trigger = $("account-trigger");
  if (!pop || !trigger) return;
  const rect = trigger.getBoundingClientRect();
  const width = Math.min(304, window.innerWidth - 24);
  let left = rect.left;
  if (left + width > window.innerWidth - 12) left = window.innerWidth - width - 12;
  if (left < 12) left = 12;
  pop.style.width = width + "px";
  pop.style.left = left + "px";
  const h = pop.offsetHeight || 0;
  const gap = 8;
  let bottom = window.innerHeight - rect.top + gap;
  let top = window.innerHeight - bottom - h;
  if (top < 12) {
    const below = rect.bottom + gap;
    top = below + h <= window.innerHeight - 12 ? below : 12;
    bottom = -1;
  }
  if (bottom < 0) {
    pop.style.top = top + "px";
    pop.style.bottom = "auto";
  } else {
    pop.style.bottom = bottom + "px";
    pop.style.top = "auto";
  }
}

function openCreditsPopover() {
  if ($("model-popover") && !$("model-popover").hidden) closeModelPopover();
  if ($("reasoning-popover") && !$("reasoning-popover").hidden) closeReasoningPopover();
  if ($("assist-popover") && !$("assist-popover").hidden) closeAssistPopover();
  if ($("ctx-popover") && !$("ctx-popover").hidden) closeCtxPopover();
  if ($("chat-account-popover")) closeChatAccountPopover();
  const pop = $("credits-popover");
  $("credits-account").textContent = creditsAccountText();
  pop.hidden = false;
  positionCreditsPopover();
  $("account-trigger").setAttribute("aria-expanded", "true");
  if (state.guest || !state.active) {
    $("gate-credits").hidden = !state.guest;
    $("credits-summary").innerHTML = state.guest
      ? '<div class="hint">游客模式无积分信息</div>'
      : '<div class="hint">请先登录 WorkBuddy 账号后查看积分</div>';
    $("credits-resources").innerHTML = "";
    $("credits-raw").hidden = true;
    $("credits-time").textContent = "";
    $("credits-btn").disabled = true;
    return;
  }
  $("gate-credits").hidden = true;
  $("credits-btn").disabled = false;
  if (!state.credits) {
    $("credits-summary").innerHTML = '<div class="hint">正在查询积分…</div>';
    $("credits-resources").innerHTML = "";
    $("credits-raw").hidden = true;
    $("credits-time").textContent = "";
  } else {
    renderCreditsStats(state.credits);
    $("credits-time").textContent = "更新于 " + new Date(state.creditsAt || Date.now()).toLocaleTimeString();
  }
  const stale = !state.credits || Date.now() - (state.creditsAt || 0) > 60000;
  if (stale) loadCredits();
}

function closeCreditsPopover() {
  const pop = $("credits-popover");
  if (pop) pop.hidden = true;
  const trigger = $("account-trigger");
  if (trigger) trigger.setAttribute("aria-expanded", "false");
}

async function loadCredits() {
  if (state.guest || !state.active || creditsLoading) return;
  creditsLoading = true;
  $("credits-btn").disabled = true;
  try {
    const d = await api("/api/personal/credits");
    state.credits = d;
    state.creditsAt = Date.now();
    state.creditsError = "";
    $("credits-account").textContent = creditsAccountText();
    renderCreditsStats(d);
    $("credits-time").textContent = "更新于 " + new Date(state.creditsAt).toLocaleTimeString();
  } catch (e) {
    state.creditsError = (e && e.message) || "积分查询失败";
    $("credits-summary").innerHTML = `<div class="hint err">${esc(state.creditsError)}</div>`;
    $("credits-resources").innerHTML = "";
    $("credits-raw").hidden = true;
    if (state.active) $("account-credit").textContent = "积分查询失败";
  } finally {
    creditsLoading = false;
    $("credits-btn").disabled = state.guest || !state.active;
  }
}

/* ==========================================================================
   第三方模型管理
   ========================================================================== */
function renderProviderList() {
  const box = $("provider-list");
  const providerHtml = state.providers.map((p) => {
    const firstCtx = (p.models || []).map((m) => Number(m.context_window) || 0).find((n) => n > 0) || 0;
    return `
    <div class="list-item">
      <div class="provider-main">
        ${modelIconImg(providerLogoOf(p, ""), "provider-logo")}
        <div><strong>${esc(p.name)}</strong>
          <span class="msg-tag" style="margin-left:6px">${esc(p.kind)}${p.enabled ? "" : " · 已停用"}</span>
          <div class="meta">${esc(p.base_url || "默认地址")} · 密钥 ${p.api_key_set ? esc(p.api_key || "已设置") : "未设置"} · 模型：${esc((p.models || []).map((m) => m.id).join(", ") || "未配置")}${firstCtx ? " · 上下文 " + fmtTokenK(firstCtx) : ""}</div>
        </div>
      </div>
      <div class="actions">
        <button class="btn ghost small" data-edit="${p.id}">编辑</button>
        <button class="btn ghost small" data-toggle="${p.id}">${p.enabled ? "停用" : "启用"}</button>
        <button class="btn ghost small" data-fetch="${p.id}">拉取模型</button>
        <button class="btn ghost small" data-test="${p.id}">测试</button>
        <button class="btn ghost small danger" data-del="${p.id}">删除</button>
      </div>
    </div>`;
  }).join("") || '<div class="hint">尚未添加第三方模型。填写上方表单即可接入 OpenAI / Anthropic 兼容接口。</div>';
  if (!setHtml(box, providerHtml)) return;

  box.querySelectorAll("[data-edit]").forEach((b) => b.addEventListener("click", () => startEditProvider(b.dataset.edit)));
  box.querySelectorAll("[data-toggle]").forEach((b) => b.addEventListener("click", async () => {
    const p = state.providers.find((x) => String(x.id) === b.dataset.toggle);
    if (!p) return;
    try {
      await api(`/api/personal/providers/${p.id}`, "PATCH", { enabled: !p.enabled });
      toast(p.enabled ? "已停用" : "已启用");
      await loadModels();
    } catch (e) { toast(e.message); }
  }));
  box.querySelectorAll("[data-fetch]").forEach((b) => b.addEventListener("click", async () => {
    b.disabled = true;
    try {
      const r = await api(`/api/personal/providers/${b.dataset.fetch}/models`, "POST");
      toast(r.ok ? "模型已拉取并保存" : (r.error || "拉取失败"));
      await loadModels();
    } catch (e) { toast(e.message); b.disabled = false; }
  }));
  box.querySelectorAll("[data-test]").forEach((b) => b.addEventListener("click", async () => {
    b.disabled = true;
    try {
      const r = await api(`/api/personal/providers/${b.dataset.test}/test`, "POST", {});
      toast(r.ok ? "测试通过" : (r.error || "测试失败"));
    } catch (e) { toast(e.message); }
    finally { b.disabled = false; }
  }));
  box.querySelectorAll("[data-del]").forEach((b) => b.addEventListener("click", async () => {
    const p = state.providers.find((x) => String(x.id) === b.dataset.del);
    if (!p) return;
    const ok = await askConfirm("删除模型接口", `确定删除「${p.name}」吗？该接口下的模型将不能再在对话中使用。`, "删除");
    if (!ok) return;
    try {
      await api(`/api/personal/providers/${p.id}`, "DELETE");
      toast("已删除");
      if (state.editingProviderId === p.id) cancelEditProvider();
      await loadModels();
    } catch (e) { toast(e.message); }
  }));
}

function startEditProvider(id) {
  const p = state.providers.find((x) => String(x.id) === String(id));
  if (!p) return;
  state.editingProviderId = p.id;
  $("provider-form-title").textContent = "编辑模型接口";
  $("provider-add-btn").textContent = "保存修改";
  $("provider-cancel-btn").hidden = false;
  $("provider-edit-hint").hidden = false;
  $("p-name").value = p.name || "";
  $("p-name").disabled = true;
  $("p-kind").value = p.kind || "openai";
  $("p-base").value = p.base_url || "";
  $("p-key").value = "";
  $("p-key").placeholder = "留空保持原密钥不变";
  $("p-models").value = (p.models || []).map((m) => m.id).join(", ");
  const ctx = (p.models || []).map((m) => Number(m.context_window) || 0).find((n) => n > 0) || "";
  $("p-context").value = ctx || "";
  const headers = p.extra_headers && Object.keys(p.extra_headers).length ? JSON.stringify(p.extra_headers) : "";
  $("p-headers").value = headers;
  $("provider-add-result").hidden = true;
  $("view-providers").querySelector(".view-body").scrollTop = 0;
  $("p-base").focus();
}

function cancelEditProvider() {
  state.editingProviderId = null;
  $("provider-form-title").textContent = "添加模型接口";
  $("provider-add-btn").textContent = "添加";
  $("provider-cancel-btn").hidden = true;
  $("provider-edit-hint").hidden = true;
  $("p-name").disabled = false;
  ["p-name", "p-base", "p-key", "p-models", "p-context", "p-headers"].forEach((id) => { $(id).value = ""; });
  $("p-key").placeholder = "sk-...";
  $("p-kind").value = "openai";
  $("provider-add-result").hidden = true;
}

async function submitProvider() {
  const modelIds = $("p-models").value.split(",").map((s) => s.trim()).filter(Boolean);
  const ctxMax = parseInt(String($("p-context").value || "").trim(), 10);
  const withCtx = Number.isFinite(ctxMax) && ctxMax > 0;
  const body = {
    kind: $("p-kind").value,
    base_url: $("p-base").value.trim(),
    models: withCtx
      ? modelIds.map((id) => ({ id, name: id, context_window: ctxMax }))
      : modelIds,
  };
  const rawHeaders = $("p-headers").value.trim();
  if (rawHeaders) {
    try { body.extra_headers = JSON.parse(rawHeaders); }
    catch { return toast("额外请求头不是合法 JSON"); }
  }
  const editing = state.editingProviderId != null;
  const apiKey = $("p-key").value.trim();
  if (apiKey) body.api_key = apiKey;
  if (editing) {
    try {
      await api(`/api/personal/providers/${state.editingProviderId}`, "PATCH", body);
      toast("已保存修改");
      cancelEditProvider();
      await loadModels();
    } catch (e) {
      $("provider-add-result").hidden = false;
      out("provider-add-result", "保存失败：" + e.message);
    }
    return;
  }
  const name = $("p-name").value.trim();
  if (!name) return toast("请填写名称");
  body.name = name;
  try {
    const r = await api("/api/personal/providers", "POST", body);
    $("provider-add-result").hidden = false;
    out("provider-add-result", "添加成功：" + JSON.stringify(r, null, 2));
    toast("已添加第三方模型");
    ["p-name", "p-base", "p-key", "p-models", "p-context", "p-headers"].forEach((id) => { $(id).value = ""; });
    await loadModels();
  } catch (e) {
    $("provider-add-result").hidden = false;
    out("provider-add-result", "添加失败：" + e.message);
  }
}

// 仅拉取可用模型回填表单，不保存 provider
async function fetchModelsIntoForm() {
  const base = $("p-base").value.trim();
  if (!base) return toast("请先填写 Base URL");
  const key = $("p-key").value.trim();
  const body = { base_url: base, api_key: key };
  const rawHeaders = $("p-headers").value.trim();
  if (rawHeaders) {
    try { body.extra_headers = JSON.parse(rawHeaders); }
    catch { return toast("额外请求头不是合法 JSON"); }
  }
  try {
    const r = await api("/api/personal/providers/preview-models", "POST", body);
    if (r && r.ok && Array.isArray(r.models) && r.models.length) {
      $("p-models").value = r.models.map((m) => m.id).join(", ");
      $("provider-add-result").hidden = false;
      out("provider-add-result", JSON.stringify(r.models, null, 2));
      toast(`已获取 ${r.models.length} 个模型`);
    } else {
      const msg = "获取失败：" + ((r && r.error) || "未返回模型");
      $("provider-add-result").hidden = false;
      out("provider-add-result", msg);
      toast(msg);
    }
  } catch (e) {
    const msg = "获取失败：" + e.message;
    $("provider-add-result").hidden = false;
    out("provider-add-result", msg);
    toast(msg);
  }
}

/* ==========================================================================
   技能（本地 SKILL.md 库 + 导入导出）
   ========================================================================== */
async function loadSkills() {
  const box = $("skill-list");
  if (!box) return;
  try {
    const r = await api("/api/personal/skills");
    state.skills = r.skills || [];
    renderSkillList();
  } catch (e) {
    setHtml(box, `<div class="hint err">读取技能失败：${esc(e.message)}</div>`);
  }
}

function renderSkillList() {
  const box = $("skill-list");
  if (!box) return;
  if (!state.skills.length) {
    setHtml(box, '<div class="hint mascot-hint"><img class="mascot mascot--sm" src="/assets/img/ferriocto-mascot.png" alt="" /><span>还没有技能。点击右上角「导入技能包」导入 ZIP / 链接，或「新建技能」编写一个 SKILL.md。</span></div>');
    return;
  }
  const skillHtml = state.skills.map((s) => `
    <div class="skill-card${s.enabled ? "" : " off"}" data-skill="${esc(s.slug)}">
      <div class="skill-card-head">
        <span class="skill-ic"><svg class="ic"><use href="#i-package"/></svg></span>
        <div class="skill-card-title">
          <div class="skill-name">${esc(s.name || s.slug)}</div>
          <div class="skill-slug">${esc(s.slug)}${s.version ? " · v" + esc(s.version) : ""}</div>
        </div>
        <button class="skill-switch${s.enabled ? " on" : ""}" data-skill-toggle="${esc(s.slug)}" title="${s.enabled ? "点击停用" : "点击启用"}"><span></span></button>
      </div>
      <p class="skill-desc">${esc(s.description || "（未填写描述）")}</p>
      <div class="skill-card-foot">
        <span class="msg-tag">${Number(s.file_count) || 0} 个文件</span>
        <span class="msg-tag${s.enabled ? " skill-on" : ""}">${s.enabled ? "已启用" : "已停用"}</span>
        <span class="skill-time">${esc(fmtTime((s.updated_at || 0) * 1000))}</span>
        <button class="link-btn" data-skill-edit="${esc(s.slug)}">编辑</button>
      </div>
    </div>`).join("");
  if (!setHtml(box, skillHtml)) return;
  box.querySelectorAll("[data-skill-toggle]").forEach((btn) => btn.addEventListener("click", async (e) => {
    e.stopPropagation();
    const slug = btn.dataset.skillToggle;
    const cur = state.skills.find((x) => x.slug === slug);
    if (!cur || btn.disabled) return;
    btn.disabled = true;
    try {
      await api(`/api/personal/skills/${encodeURIComponent(slug)}/${cur.enabled ? "disable" : "enable"}`, "POST", {});
      toast(cur.enabled ? "技能已停用" : "技能已启用，将注入之后的对话");
      await loadSkills();
    } catch (err) { toast(err.message); btn.disabled = false; }
  }));
  box.querySelectorAll("[data-skill-edit]").forEach((btn) => btn.addEventListener("click", (e) => {
    e.stopPropagation();
    openSkillEditor(btn.dataset.skillEdit);
  }));
  box.querySelectorAll(".skill-card").forEach((card) => card.addEventListener("click", () => openSkillEditor(card.dataset.skill)));
}

function skillImportError(msg) {
  const el = $("skill-import-error");
  if (!el) return;
  el.textContent = msg || "";
  el.hidden = !msg;
}
function openSkillImport() {
  $("skill-import-file").value = "";
  $("skill-import-url").value = "";
  $("skill-import-file-name").textContent = "";
  $("skill-import-overwrite").checked = false;
  skillImportError("");
  $("skill-import-modal").hidden = false;
}
function closeSkillImport() {
  if (state.skillImporting) return;
  $("skill-import-modal").hidden = true;
}
function readFileBase64(file) {
  return new Promise((resolve, reject) => {
    const fr = new FileReader();
    fr.onload = () => {
      const s = String(fr.result || "");
      resolve(s.includes(",") ? s.slice(s.indexOf(",") + 1) : s);
    };
    fr.onerror = () => reject(new Error("读取文件失败"));
    fr.readAsDataURL(file);
  });
}
async function submitSkillImport(overwrite) {
  if (state.skillImporting) return;
  const file = $("skill-import-file").files && $("skill-import-file").files[0];
  const url = $("skill-import-url").value.trim();
  if (!file && !url) { skillImportError("请选择 ZIP 文件或填写链接"); return; }
  skillImportError("");
  state.skillImporting = true;
  $("skill-import-confirm").disabled = true;
  $("skill-import-confirm").textContent = "导入中…";
  try {
    let body;
    if (file) {
      if (file.size > 64 * 1024 * 1024) throw new Error("ZIP 超过 64 MB 限制");
      body = { filename: file.name, zip_base64: await readFileBase64(file), overwrite: !!overwrite };
    } else {
      body = { url, overwrite: !!overwrite };
    }
    try {
      const r = await api("/api/personal/skills/import", "POST", body);
      const names = (r.imported || []).map((s) => s.name || s.slug).join("、");
      toast(`已导入 ${r.count || (r.imported || []).length} 个技能${names ? "：" + names : ""}`);
      state.skillImporting = false;
      $("skill-import-modal").hidden = true;
      await loadSkills();
      return;
    } catch (err) {
      if (err.code === "SKILL_ALREADY_EXISTS" && !overwrite) {
        state.skillImporting = false;
        $("skill-import-confirm").disabled = false;
        $("skill-import-confirm").textContent = "导入";
        const names = String(err.message || "").replace(/^skill already exists:\s*/i, "");
        const ok = await askConfirm("覆盖同名技能", `本机已存在同名技能（${names}），是否覆盖？原技能目录将被替换。`, "覆盖导入");
        if (!ok) return;
        await submitSkillImport(true);
        return;
      }
      throw err;
    }
  } catch (err) {
    skillImportError(err.message || String(err));
  } finally {
    state.skillImporting = false;
    $("skill-import-confirm").disabled = false;
    $("skill-import-confirm").textContent = "导入";
  }
}

function skillModalError(msg) {
  const el = $("skill-modal-error");
  if (!el) return;
  el.textContent = msg || "";
  el.hidden = !msg;
}
function openNewSkill() {
  state.skillEdit = null;
  $("skill-modal-title").textContent = "新建技能";
  $("skill-modal-meta").innerHTML = "";
  $("skill-slug").disabled = false;
  $("skill-slug").value = "";
  $("skill-name-wrap").hidden = false;
  $("skill-desc-wrap").hidden = false;
  $("skill-name").value = "";
  $("skill-desc").value = "";
  $("skill-content-label").textContent = "SKILL.md 正文（Markdown 指令）";
  $("skill-content").value = "";
  $("skill-content").placeholder = "详细步骤、规则与输出格式…";
  $("skill-files-wrap").hidden = true;
  $("skill-files").innerHTML = "";
  $("skill-modal-actions").hidden = true;
  $("skill-save-btn").textContent = "创建技能";
  skillModalError("");
  $("skill-modal").hidden = false;
  $("skill-name").focus();
}
async function openSkillEditor(slug) {
  if (!slug) return;
  try {
    const r = await api(`/api/personal/skills/${encodeURIComponent(slug)}`);
    const s = r.skill;
    state.skillEdit = s;
    $("skill-modal-title").textContent = `编辑技能 · ${s.name || s.slug}`;
    $("skill-modal-meta").innerHTML = `
      <span class="msg-tag${s.enabled ? " skill-on" : ""}">${s.enabled ? "已启用" : "已停用"}</span>
      <span class="msg-tag">${esc(s.slug)}</span>
      <span class="msg-tag">${Number(s.file_count) || 0} 个文件</span>
      ${s.description ? `<span class="skill-meta-desc">${esc(s.description)}</span>` : ""}`;
    $("skill-slug").disabled = true;
    $("skill-slug").value = s.slug || "";
    $("skill-name-wrap").hidden = true;
    $("skill-desc-wrap").hidden = true;
    $("skill-content-label").textContent = "SKILL.md 原文（含 YAML frontmatter，可直接修改名称 / 描述 / 指令）";
    $("skill-content").value = s.content || "";
    const files = (s.files || []).concat((s.dirs || []).map((d) => d));
    $("skill-files-wrap").hidden = !files.length;
    $("skill-files").innerHTML = files.map((p) => `<code>${esc(p)}</code>`).join("") || "";
    $("skill-modal-actions").hidden = false;
    $("skill-toggle-btn").textContent = s.enabled ? "停用" : "启用";
    $("skill-save-btn").textContent = "保存修改";
    skillModalError("");
    $("skill-modal").hidden = false;
  } catch (e) { toast(e.message); }
}
async function saveSkill() {
  const editing = state.skillEdit;
  const content = $("skill-content").value;
  const btn = $("skill-save-btn");
  if (!editing) {
    const name = $("skill-name").value.trim();
    if (!name) { skillModalError("请填写显示名称"); return; }
    if (!content.trim()) { skillModalError("请填写技能指令正文"); return; }
    const slug = $("skill-slug").value.trim();
    const desc = $("skill-desc").value.trim();
    const q = (v) => JSON.stringify(String(v));
    const full = `---\nname: ${q(name)}\ndescription: ${q(desc)}\n---\n\n${content.trim()}\n`;
    btn.disabled = true;
    try {
      try {
        await api("/api/personal/skills", "POST", { slug: slug || undefined, content: full, overwrite: false });
        toast("技能已创建");
      } catch (err) {
        if (err.code === "SKILL_ALREADY_EXISTS") {
          const ok = await askConfirm("覆盖同名技能", `已存在 slug 为「${slug}」的技能，覆盖后其原文件会被替换。`, "覆盖");
          if (!ok) return;
          await api("/api/personal/skills", "POST", { slug: slug || undefined, content: full, overwrite: true });
          toast("技能已覆盖");
        } else {
          throw err;
        }
      }
      $("skill-modal").hidden = true;
      await loadSkills();
    } catch (err) { skillModalError(err.message); }
    finally { btn.disabled = false; }
    return;
  }
  if (!content.trim()) { skillModalError("SKILL.md 内容不能为空"); return; }
  btn.disabled = true;
  try {
    await api(`/api/personal/skills/${encodeURIComponent(editing.slug)}`, "PUT", { content });
    toast("技能已保存");
    $("skill-modal").hidden = true;
    await loadSkills();
  } catch (err) { skillModalError(err.message); }
  finally { btn.disabled = false; }
}
async function toggleSkillFromModal() {
  const s = state.skillEdit;
  if (!s) return;
  try {
    const r = await api(`/api/personal/skills/${encodeURIComponent(s.slug)}/${s.enabled ? "disable" : "enable"}`, "POST", {});
    state.skillEdit = r.skill;
    $("skill-toggle-btn").textContent = r.skill.enabled ? "停用" : "启用";
    $("skill-modal-meta").querySelector(".msg-tag").textContent = r.skill.enabled ? "已启用" : "已停用";
    $("skill-modal-meta").querySelector(".msg-tag").classList.toggle("skill-on", !!r.skill.enabled);
    toast(r.skill.enabled ? "技能已启用，将注入之后的对话" : "技能已停用");
    await loadSkills();
  } catch (e) { skillModalError(e.message); }
}
async function exportSkillZip(slug) {
  if (!slug) return;
  try {
    const resp = await fetch(`/api/personal/skills/${encodeURIComponent(slug)}/export`);
    if (!resp.ok) {
      let msg = `HTTP ${resp.status}`;
      try { const d = await resp.json(); msg = (d.error && d.error.message) || msg; } catch { /* ignore */ }
      throw new Error(msg);
    }
    const blob = await resp.blob();
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${slug}.zip`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    toast("已导出技能 ZIP");
  } catch (e) { toast("导出失败：" + e.message); }
}
async function deleteSkillFromModal() {
  const s = state.skillEdit;
  if (!s) return;
  const ok = await askConfirm("删除技能", `确定删除技能「${s.name || s.slug}」吗？其 SKILL.md 与附带文件将从本机移除，且无法恢复。`, "删除");
  if (!ok) return;
  try {
    await api(`/api/personal/skills/${encodeURIComponent(s.slug)}`, "DELETE");
    $("skill-modal").hidden = true;
    toast("技能已删除");
    await loadSkills();
  } catch (e) { skillModalError(e.message); }
}

/* ==========================================================================
   本地设置页 / 导出会话
   ========================================================================== */
function renderLocalInfo() {
  const grid = $("local-info");
  if (!grid) return;
  const who = state.guest ? "游客" : state.active ? (state.active.nickname + "（WorkBuddy）") : "未登录";
  grid.innerHTML = `
    <div class="kv"><div class="k">客户端版本</div><div class="v">FerriOcto 个人版 ${esc(APP_VERSION)}</div></div>
    <div class="kv"><div class="k">当前身份</div><div class="v">${esc(who)}</div></div>
    <div class="kv"><div class="k">主题</div><div class="v">${state.settings.theme === "system" ? "跟随系统" : state.settings.theme === "dark" ? "深色" : "浅色"}</div></div>
    <div class="kv"><div class="k">发送快捷键</div><div class="v">${state.settings.sendKey === "ctrl" ? "Ctrl + Enter" : "Enter"}</div></div>
    <div class="kv"><div class="k">已配置第三方接口</div><div class="v">${state.providers.length} 个</div></div>
    <div class="kv"><div class="k">官方模型</div><div class="v">${state.officialModels.length} 个</div></div>`;
}

function exportCurrentSession() {
  const s = currentSession();
  if (!s.messages.length) { toast("当前会话还没有内容"); return; }
  const lines = [`# ${s.title || "新对话"}`, "", `> 模型：${modelLabel(s.model || state.model) || "未选择"} · 导出时间：${new Date().toLocaleString()}`, ""];
  s.messages.forEach((m) => {
    if (m.role === "user") {
      lines.push("## 你", "");
      if (m.files && m.files.length) lines.push(`附件：${m.files.map((f) => f.name).join("、")}`, "");
      lines.push(m.content || "", "");
    } else if (m.content) {
      lines.push("## FerriOcto", "", m.content, "");
    }
  });
  const blob = new Blob([lines.join("\n")], { type: "text/markdown;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  const safe = (s.title || "chat").replace(/[\\/:*?"<>|]/g, "_").slice(0, 40);
  a.href = url;
  a.download = `${safe}-${new Date().toISOString().slice(0, 10)}.md`;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
  toast("会话已导出为 Markdown");
}

/* ==========================================================================
   设置弹窗
   ========================================================================== */
function openSettings() {
  const s = state.settings;
  $("set-send-key").value = s.sendKey || "enter";
  $("set-system").value = s.systemPrompt || "";
  $("set-temp").value = s.temperature ?? "";
  $("set-max").value = s.maxTokens ?? "";
  $("about-text").textContent = `FerriOcto 个人版 ${APP_VERSION} · 本机回环服务 · 本地数据仅存于本机`;
  applyTheme();
  renderThemePacks();
  $("settings-modal").hidden = false;
  applySquircle($("settings-modal").querySelector(".modal"));
}
function closeSettings() { $("settings-modal").hidden = true; }
/* 系统提示词唯一写源：#set-system 与 #as-persona 共用，保证「一套数据」。 */
function applySystemPrompt(value) {
  state.settings.systemPrompt = value;
  saveSettings();
  if ($("set-system") && $("set-system").value !== value) $("set-system").value = value;
  if ($("as-persona") && $("as-persona").value !== value) $("as-persona").value = value;
}
/* #3 本地知识库检索：agent.localSearchEnabled 与既有 knowledge/settings 同步。
   后端知识库开关才是“是否向对话注入知识库片段”的权威源；本函数同时更新
   agent 字段（供设置窗口显示）与知识库开关（真正影响对话注入），不新增存储键。 */
async function setLocalSearchEnabled(enabled) {
  const on = !!enabled;
  const a = agentSettings();
  const previousAgent = a.localSearchEnabled !== false;
  const previousServer = !!(state.knowledge && state.knowledge.enabled !== false);
  a.localSearchEnabled = on;
  saveSettings();
  try {
    await api("/api/personal/knowledge/settings", "POST", { enabled: on });
    if (!state.knowledge || typeof state.knowledge !== "object") state.knowledge = {};
    state.knowledge.enabled = on;
    const kb = $("knowledge-enabled"); if (kb && kb.checked !== on) kb.checked = on;
    const mirror = $("as-local-search"); if (mirror && mirror.checked !== on) mirror.checked = on;
    toast(on ? "已开启知识库检索（对话将注入本地知识库片段）" : "已关闭知识库检索，对话不会注入知识库片段");
  } catch (err) {
    a.localSearchEnabled = previousAgent;
    saveSettings();
    const kb = $("knowledge-enabled"); if (kb) kb.checked = previousServer;
    const mirror = $("as-local-search"); if (mirror) mirror.checked = previousAgent;
    toast("设置失败：" + ((err && err.message) || ""));
  }
}

function bindSettings() {
  $("set-theme").addEventListener("click", (e) => {
    const b = e.target.closest("button[data-theme]");
    if (!b) return;
    state.settings.theme = b.dataset.theme;
    saveSettings();
    applyTheme();
  });
  $("set-send-key").addEventListener("change", (e) => {
    state.settings.sendKey = e.target.value === "ctrl" ? "ctrl" : "enter";
    saveSettings();
    updateHint();
  });
  $("set-system").addEventListener("input", (e) => { applySystemPrompt(e.target.value); });
  $("set-temp").addEventListener("input", (e) => {
    state.settings.temperature = e.target.value;
    saveSettings();
  });
  $("set-max").addEventListener("input", (e) => {
    state.settings.maxTokens = e.target.value;
    saveSettings();
  });
  $("set-system").addEventListener("input", () => updateContextRing());
  $("theme-packs").addEventListener("click", (e) => {
    const del = e.target.closest("[data-del-pack]");
    if (del) {
      e.stopPropagation();
      const id = del.dataset.delPack;
      saveCustomThemePacks(customThemePacks().filter((p) => p.id !== id));
      if (state.settings.themePack === id) { state.settings.themePack = "default"; saveSettings(); }
      applyThemePack();
      renderThemePacks();
      if ($("theme-pack-msg")) $("theme-pack-msg").textContent = "已删除自定义主题包";
      return;
    }
    const b = e.target.closest("[data-pack]");
    if (b) selectThemePack(b.dataset.pack);
  });
  $("theme-pack-file").addEventListener("change", (e) => {
    const f = e.target.files && e.target.files[0];
    if (f) importThemePackFile(f);
    e.target.value = "";
  });
  $("theme-pack-export-btn").addEventListener("click", exportCurrentThemePack);
  $("set-clear-current").addEventListener("click", async () => {
    const cur = currentSession();
    if (!cur.messages.length) { toast("当前会话已经是空的"); return; }
    const ok = await askConfirm("清空当前会话", `确定清空「${cur.title || "新对话"}」中的全部消息吗？`, "清空");
    if (!ok) return;
    if (sending) stopStreaming();
    cur.messages.splice(0, cur.messages.length);
    cur.compact = null;
    state.messages = cur.messages;
    state.editingIdx = -1;
    saveChatStore();
    renderMessages();
    renderSessionList();
    updateChatSub();
    toast("当前会话已清空");
  });
  $("set-clear-all").addEventListener("click", async () => {
    const ok = await askConfirm("清空全部会话", "确定清空当前身份下的全部会话记录吗？此操作不可恢复。", "全部清空");
    if (!ok) return;
    if (sending) stopStreaming();
    state.sessions = [newSession()];
    state.sessionId = state.sessions[0].id;
    state.messages = state.sessions[0].messages;
    state.editingIdx = -1;
    saveChatStore();
    renderMessages();
    renderSessionList();
    updateChatSub();
    closeSettings();
    toast("全部会话已清空");
  });
}

/* ==========================================================================
   事件绑定
   ========================================================================== */
/* ==========================================================================
   从 WorkBuddy 转移对话（读取 ~/.workbuddy 的会话列表与 JSONL 正文）
   ========================================================================== */
function wbError(msg) {
  const el = $("wb-error");
  if (!el) return;
  el.textContent = msg || "";
  el.hidden = !msg;
}

function wbModelLabel(raw) {
  const id = String(raw || "").trim();
  if (!id) return "默认模型";
  const m = (state.officialModels || []).find((x) => x.id === id);
  return m && m.name ? `${m.name}（${id}）` : id;
}

function wbIsTransferred(s) {
  const id = s.importId || ("wb:" + s.id);
  return state.sessions.some((x) => x.id === id && Array.isArray(x.messages) && x.messages.length > 0);
}

function wbImportable(s) {
  return !!s.hasFile && !wbIsTransferred(s);
}

function wbVisibleSessions() {
  const q = (state.wbSearch || "").trim().toLowerCase();
  return state.wbSessions.filter((s) => !q
    || [s.title, s.cwd, s.model, s.id].some((v) => String(v || "").toLowerCase().includes(q)));
}

function updateWbCount() {
  const n = state.wbSelected.size;
  const countEl = $("wb-selected-count");
  if (countEl) countEl.textContent = state.wbImporting ? `正在转移 ${n} 个会话…` : `已选 ${n} 个`;
  const btn = $("wb-import-btn");
  if (btn) {
    btn.disabled = !n || state.wbImporting;
    btn.textContent = state.wbImporting ? "转移中…" : "一键转移";
  }
}

function renderWbList() {
  const box = $("wb-list");
  if (!box) return;
  if (state.wbLoading) { box.innerHTML = ""; updateWbCount(); return; }
  const list = wbVisibleSessions();
  if (!list.length) {
    setHtml(box, `<div class="wb-empty">${state.wbSearch ? "没有匹配的 WorkBuddy 会话" : "没有可转移的 WorkBuddy 会话"}</div>`);
    updateWbCount();
    return;
  }
  setHtml(box, list.map((s) => {
    const imported = wbIsTransferred(s);
    const disabled = imported || !s.hasFile;
    const checked = state.wbSelected.has(s.id);
    const meta = [
      wbModelLabel(s.model),
      s.updatedAt ? fmtTime(s.updatedAt) : "",
      s.sizeBytes ? prettySize(s.sizeBytes) : "",
      s.status || "",
    ].filter(Boolean).join(" · ");
    const badge = imported ? '<span class="wb-badge">已转移</span>'
      : (!s.hasFile ? '<span class="wb-badge warn">无正文</span>' : "");
    return `<label class="wb-item ${imported ? "imported" : ""} ${disabled ? "disabled" : ""}">
      <input type="checkbox" data-wb-id="${esc(s.id)}" ${checked ? "checked" : ""} ${disabled ? "disabled" : ""} />
      <div class="wb-item-body">
        <div class="wb-item-title"><span class="wb-item-name">${esc(s.title || "未命名会话")}</span>${badge}</div>
        <div class="wb-item-meta">${esc(meta)}</div>
        ${s.cwd ? `<div class="wb-item-cwd" title="${esc(s.cwd)}">${esc(s.cwd)}</div>` : ""}
      </div>
    </label>`;
  }).join(""));
  updateWbCount();
}

function openWbTransfer() {
  if (!entered()) { toast("请先进入 WorkBuddy 账号或游客模式"); return; }
  $("wb-modal").hidden = false;
  applySquircle($("wb-modal").querySelector(".modal"));
  wbError("");
  $("wb-search").value = state.wbSearch || "";
  state.wbSelected = new Set();
  updateWbCount();
  loadWbSessions();
}

function closeWbTransfer() {
  $("wb-modal").hidden = true;
}

async function loadWbSessions() {
  state.wbLoading = true;
  state.wbSelected = new Set();
  $("wb-status").textContent = "正在读取本机 WorkBuddy 会话…";
  $("wb-list").innerHTML = "";
  updateWbCount();
  wbError("");
  try {
    const [st, d] = await Promise.all([
      api("/api/personal/workbuddy/status"),
      api("/api/personal/workbuddy/sessions"),
    ]);
    state.wbStatus = st;
    state.wbSessions = Array.isArray(d.sessions) ? d.sessions : [];
    state.wbLoaded = true;
    const importable = state.wbSessions.filter((s) => s.hasFile).length;
    $("wb-status").textContent = state.wbSessions.length
      ? `发现 ${state.wbSessions.length} 个本机 WorkBuddy 会话（${importable} 个有正文文件，已转移的会自动跳过）`
      : "未发现 WorkBuddy 会话（~/.workbuddy 下没有活跃会话）。";
  } catch (e) {
    state.wbSessions = [];
    const msg = "读取 WorkBuddy 会话失败：" + ((e && e.message) || "未知错误");
    $("wb-status").textContent = msg;
    wbError(msg);
  } finally {
    state.wbLoading = false;
    renderWbList();
  }
}

/** Convert one backend WorkBuddy session into the local chat-store shape. */
function wbToLocalSession(s) {
  const rawModel = String(s.sourceModel || s.model || "").trim();
  let model = "";
  if (rawModel && (state.officialModels || []).some((m) => m.id === rawModel)) {
    model = "official/" + rawModel;
  }
  const now = Date.now();
  const messages = (Array.isArray(s.messages) ? s.messages : [])
    .filter((m) => m && (m.role === "user" || m.role === "assistant") && typeof m.content === "string" && m.content)
    .map((m) => {
      const msg = { role: m.role, content: m.content, ts: typeof m.ts === "number" ? m.ts : now };
      if (m.model) msg.model = String(m.model);
      return msg;
    });
  return normalizeSession({
    id: s.id || ("wb:" + now.toString(36)),
    title: s.title || "WorkBuddy 会话",
    model,
    messages,
    updatedAt: typeof s.updatedAt === "number" ? s.updatedAt : now,
    createdAt: typeof s.createdAt === "number" ? s.createdAt : now,
    pinned: false,
  });
}

async function doWbImport() {
  const ids = Array.from(state.wbSelected);
  if (!ids.length) { toast("请先选择要转移的会话"); return; }
  if (state.wbImporting) return;
  state.wbImporting = true;
  wbError("");
  updateWbCount();
  try {
    const d = await api("/api/personal/workbuddy/import", "POST", { ids });
    const incoming = (d.sessions || []).map(wbToLocalSession);
    const errs = Array.isArray(d.errors) ? d.errors : [];
    // Drop untouched placeholder sessions so they do not eat a slot.
    const placeholder = (s) => s.messages.length === 0 && !s.pinned && (s.title === "新对话" || !s.title);
    state.sessions = state.sessions.filter((s) => !placeholder(s));
    const existingIds = new Set(state.sessions.map((s) => s.id));
    let fresh = incoming.filter((s) => !existingIds.has(s.id) && s.messages.length);
    fresh.sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));
    // Session cap.
    const slots = Math.max(0, CHAT_SESSION_LIMIT - state.sessions.length);
    let skippedByLimit = 0;
    if (fresh.length > slots) {
      skippedByLimit = fresh.length - slots;
      fresh = fresh.slice(0, slots);
    }
    // Storage quota: drop the oldest imported sessions until the store fits.
    let skippedByQuota = 0;
    while (fresh.length) {
      const candidate = fresh.concat(state.sessions);
      if (persistChatSessions(candidate, fresh[0].id)) break;
      fresh.pop();
      skippedByQuota++;
    }
    if (fresh.length) {
      state.sessions = fresh.concat(state.sessions);
      const first = fresh[0];
      state.sessionId = first.id;
      state.messages = first.messages;
      state.model = first.model || "";
      state.editingIdx = -1;
      renderMessages();
      renderSessionList();
      updateModelUI();
      updateChatSub();
      showView("chat");
    } else {
      renderSessionList();
    }
    state.wbSelected = new Set();
    const notes = [];
    if (fresh.length) notes.push(`已转移 ${fresh.length} 个会话`);
    if (d.truncated) notes.push("超长会话已按上限截断（每条 ≤16000 字、最多 200 条 / 24 万字）");
    if (skippedByLimit) notes.push(`${skippedByLimit} 个会话因本地 ${CHAT_SESSION_LIMIT} 个会话上限未转移，请先删除部分旧会话`);
    if (skippedByQuota) notes.push(`${skippedByQuota} 个会话因浏览器存储空间不足未写入`);
    if (errs.length) notes.push(`${errs.length} 个会话转移失败：${errs[0].error || ""}`);
    if (notes.length) toast(notes.join("；"));
    if (skippedByLimit || skippedByQuota || errs.length) wbError(notes.join("；"));
    await loadWbSessions();
    if (!skippedByLimit && !skippedByQuota && !errs.length) closeWbTransfer();
  } catch (e) {
    const msg = "转移失败：" + ((e && e.message) || "未知错误");
    wbError(msg);
    toast(msg);
  } finally {
    state.wbImporting = false;
    updateWbCount();
  }
}

/* ==========================================================================
   本地长期记忆（/api/personal/memory*）
   ========================================================================== */
function memoryApiErr(e) { return (e && e.message) || "操作失败"; }

async function loadMemory() {
  try {
    const d = await api("/api/personal/memory");
    state.memory = {
      enabled: d.enabled !== false,
      items: Array.isArray(d.items) ? d.items : [],
      loaded: true,
    };
    renderMemory();
  } catch (e) {
    $("memory-list").innerHTML = `<div class="hint err">加载记忆失败：${esc(memoryApiErr(e))}</div>`;
  }
}

function parseMemoryTags(raw) {
  return String(raw || "")
    .split(/[,，]/)
    .map((t) => t.trim().replace(/^#/, ""))
    .filter(Boolean);
}

function renderMemory() {
  const m = state.memory;
  $("memory-enabled").checked = m.enabled !== false;
  $("memory-count").textContent = m.items.length ? `${m.items.length} 条` : "";
  const editing = state.memoryEditing;
  $("memory-form-title").textContent = editing ? "编辑记忆" : "添加记忆";
  $("memory-save-btn").textContent = editing ? "保存修改" : "添加";
  $("memory-cancel-btn").hidden = !editing;
  if (!m.items.length) {
    $("memory-list").innerHTML = '<div class="hint">还没有记忆。添加几条长期信息（偏好、背景、项目约定），之后对话会自动按相关性注入。</div>';
    return;
  }
  setHtml($("memory-list"), m.items.map((it) => {
    const tags = (Array.isArray(it.tags) ? it.tags : []).map((t) => `<span class="tag-chip">${esc(t)}</span>`).join("");
    const when = it.updated_at ? new Date(Number(it.updated_at)).toLocaleString() : "";
    return `<div class="memory-item">
      <div class="memory-text">${esc(it.text || "")}</div>
      <div class="memory-meta">${tags}${when ? `<span>${esc(when)}</span>` : ""}
        <span class="memory-actions">
          <button class="icon-btn" type="button" title="编辑" data-memory-action="edit" data-id="${esc(it.id)}"><svg class="ic"><use href="#i-pencil"/></svg></button>
          <button class="icon-btn" type="button" title="删除" data-memory-action="delete" data-id="${esc(it.id)}"><svg class="ic"><use href="#i-trash"/></svg></button>
        </span>
      </div>
    </div>`;
  }).join(""));
}

function resetMemoryForm() {
  state.memoryEditing = null;
  $("memory-text").value = "";
  $("memory-tags").value = "";
  $("memory-msg").textContent = "";
  renderMemory();
}

async function saveMemory() {
  const text = $("memory-text").value.trim();
  if (!text) { $("memory-msg").textContent = "请填写记忆内容"; return; }
  const tags = parseMemoryTags($("memory-tags").value);
  const editing = state.memoryEditing;
  $("memory-save-btn").disabled = true;
  try {
    if (editing) {
      await api("/api/personal/memory/" + encodeURIComponent(editing), "PUT", { text, tags });
    } else {
      await api("/api/personal/memory", "POST", { text, tags });
    }
    await loadMemory();
    resetMemoryForm();
    toast(editing ? "记忆已更新" : "记忆已添加");
  } catch (e) {
    $("memory-msg").textContent = memoryApiErr(e);
  } finally {
    $("memory-save-btn").disabled = false;
  }
}

async function deleteMemoryItem(id) {
  if (!confirm("确定删除这条记忆？")) return;
  try {
    await api("/api/personal/memory/" + encodeURIComponent(id), "DELETE");
    if (state.memoryEditing === id) resetMemoryForm();
    await loadMemory();
    toast("记忆已删除");
  } catch (e) { toast("删除失败：" + memoryApiErr(e)); }
}

async function toggleMemoryEnabled(enabled) {
  try {
    await api("/api/personal/memory/settings", "POST", { enabled });
    state.memory.enabled = enabled;
    toast(enabled ? "已开启记忆注入" : "已关闭记忆注入，对话不会携带记忆");
  } catch (e) {
    $("memory-enabled").checked = !enabled;
    toast("设置失败：" + memoryApiErr(e));
  }
}

/* ==========================================================================
   斜杠命令（内置 + 自定义 /api/personal/slash/commands）
   ========================================================================== */
async function loadSlashCommands() {
  try {
    const d = await api("/api/personal/slash/commands");
    state.slashCommands = Array.isArray(d.commands) ? d.commands : [];
    state.slashBuiltins = Array.isArray(d.builtin) ? d.builtin : [];
    state.slashLoaded = true;
    renderSlashPage();
  } catch (e) {
    if ($("slash-list")) $("slash-list").innerHTML = `<div class="hint err">加载命令失败：${esc((e && e.message) || "")}</div>`;
  }
}

function renderSlashPage() {
  if (!$("slash-list")) return;
  const cmds = state.slashCommands;
  $("slash-count").textContent = cmds.length ? `${cmds.length} 个` : "";
  $("slash-list").innerHTML = cmds.length ? cmds.map((c) => `
    <div class="slash-item">
      <div>
        <code>/${esc(c.slug)}</code> <span class="s-name">${esc(c.name || "")}</span>
        <div class="slash-desc">${esc(c.description || "")}</div>
      </div>
      <span class="slash-actions">
        <button class="icon-btn" type="button" title="编辑" data-slash-action="edit" data-slug="${esc(c.slug)}"><svg class="ic"><use href="#i-pencil"/></svg></button>
        <button class="icon-btn" type="button" title="删除" data-slash-action="delete" data-slug="${esc(c.slug)}"><svg class="ic"><use href="#i-trash"/></svg></button>
      </span>
    </div>`).join("") : '<div class="hint">还没有自定义命令。填写上方表单即可创建，例如 <code>/review</code>。</div>';
  $("slash-builtin").innerHTML = state.slashBuiltins.map((c) => `
    <div class="slash-item">
      <div>
        <code>/${esc(c.slug)}</code> <span class="s-name">${esc(c.name || "")}</span>
        <div class="slash-desc">${esc(c.description || "")}</div>
      </div>
    </div>`).join("");
  const editing = state.slashEditing;
  $("slash-save-btn").textContent = editing ? "保存修改" : "添加命令";
  $("slash-cancel-btn").hidden = !editing;
  $("slash-slug").disabled = !!editing;
}

function resetSlashForm() {
  state.slashEditing = null;
  for (const id of ["slash-slug", "slash-name", "slash-desc", "slash-template"]) $(id).value = "";
  $("slash-msg").textContent = "";
  renderSlashPage();
}

async function saveSlashCommand() {
  const slug = $("slash-slug").value.trim().replace(/^\//, "");
  const body = {
    slug,
    name: $("slash-name").value.trim(),
    description: $("slash-desc").value.trim(),
    template: $("slash-template").value,
  };
  if (!slug) { $("slash-msg").textContent = "请填写命令名"; return; }
  if (!body.name) { $("slash-msg").textContent = "请填写显示名称"; return; }
  if (!body.template.trim()) { $("slash-msg").textContent = "请填写模板内容"; return; }
  const editing = state.slashEditing;
  $("slash-save-btn").disabled = true;
  $("slash-msg").textContent = "";
  try {
    if (editing) {
      await api("/api/personal/slash/commands/" + encodeURIComponent(editing), "PUT", {
        name: body.name, description: body.description, template: body.template,
      });
    } else {
      await api("/api/personal/slash/commands", "POST", body);
    }
    await loadSlashCommands();
    resetSlashForm();
    toast(editing ? "命令已更新" : "命令已添加");
  } catch (e) {
    $("slash-msg").textContent = (e && e.message) || "保存失败";
  } finally {
    $("slash-save-btn").disabled = false;
  }
}

function editSlashCommand(slug) {
  const c = state.slashCommands.find((x) => x.slug === slug);
  if (!c) return;
  state.slashEditing = slug;
  $("slash-slug").value = c.slug;
  $("slash-name").value = c.name || "";
  $("slash-desc").value = c.description || "";
  $("slash-template").value = c.template || "";
  $("slash-msg").textContent = "";
  renderSlashPage();
  $("slash-name").focus();
}

async function deleteSlashCommand(slug) {
  if (!confirm(`确定删除命令 /${slug}？`)) return;
  try {
    await api("/api/personal/slash/commands/" + encodeURIComponent(slug), "DELETE");
    if (state.slashEditing === slug) resetSlashForm();
    await loadSlashCommands();
    toast("命令已删除");
  } catch (e) { toast("删除失败：" + ((e && e.message) || "")); }
}

/* ---------- 输入框 / 补全弹层 ---------- */
function slashAllItems() {
  const custom = state.slashCommands.map((c) => ({ slug: c.slug, name: c.name || "", description: c.description || "", custom: true }));
  const builtin = state.slashBuiltins.map((c) => ({ slug: c.slug, name: c.name || "", description: c.description || "", custom: false }));
  return builtin.concat(custom);
}

function hideSlashPopup() {
  const pop = $("slash-pop");
  if (pop) pop.hidden = true;
  state.slashPopup = [];
  state.slashPopupIdx = 0;
}

function updateSlashPopup() {
  const pop = $("slash-pop");
  if (!pop) return;
  const value = $("prompt").value;
  if (sending || !/^\/[^\s]*$/.test(value)) { hideSlashPopup(); return; }
  if (!state.slashLoaded) {
    loadSlashCommands().then(() => { if (/^\/[^\s]*$/.test($("prompt").value)) updateSlashPopup(); });
  }
  const prefix = value.slice(1).toLowerCase();
  const items = slashAllItems().filter((it) =>
    !prefix || it.slug.toLowerCase().includes(prefix) || String(it.name).toLowerCase().includes(prefix));
  state.slashPopup = items;
  if (state.slashPopupIdx >= items.length) state.slashPopupIdx = 0;
  if (!items.length) {
    setHtml(pop, '<div class="slash-empty">没有匹配的命令，继续输入将作为普通消息发送</div>');
    pop.hidden = false;
    return;
  }
  pop.innerHTML = items.map((it, i) => `
    <button class="slash-opt ${i === state.slashPopupIdx ? "active" : ""}" type="button" role="option" data-slash-idx="${i}">
      <span class="s-slug">/${esc(it.slug)}</span>
      <span class="s-name">${esc(it.name || "")}</span>
      <span class="s-desc">${esc(it.description || "")}</span>
    </button>`).join("");
  pop.hidden = false;
}

function moveSlashSelection(delta) {
  const n = state.slashPopup.length;
  if (!n) return;
  state.slashPopupIdx = (state.slashPopupIdx + delta + n) % n;
  $("slash-pop").querySelectorAll(".slash-opt").forEach((el, i) => el.classList.toggle("active", i === state.slashPopupIdx));
  const cur = $("slash-pop").querySelector(".slash-opt.active");
  if (cur && cur.scrollIntoView) cur.scrollIntoView({ block: "nearest" });
}

function applySlashOption(item) {
  if (!item) return;
  const ta = $("prompt");
  ta.value = `/${item.slug} `;
  hideSlashPopup();
  autoResizePrompt();
  updateCharCount();
  updateComposerState();
  ta.focus();
  ta.setSelectionRange(ta.value.length, ta.value.length);
}

function expandSlashTemplate(template, args) {
  const tpl = String(template || "");
  const a = String(args || "").trim();
  if (tpl.includes("{{args}}")) return tpl.replace(/\{\{args\}\}/g, a);
  if (!a) return tpl;
  return tpl.replace(/\s+$/, "") + "\n" + a;
}

/* /cron <时间描述> | <任务内容>：一次调用完成解析 + 创建本地定时任务 */
async function createCronFromSlash(args) {
  if (!args) { toast("用法：/cron 每天早上8点 | 播报今日新闻"); return; }
  const model = state.model || (currentSession() && currentSession().model) || "";
  try {
    const body = { text: args };
    if (model) body.model = model;
    const r = await api("/api/personal/cron/from-slash", "POST", body);
    const t = r.task || r;
    toast("定时任务已创建：" + (t.name || t.id || "成功"));
    if (state.view === "tasks") loadTasks();
  } catch (e) {
    toast("创建定时任务失败：" + ((e && e.message) || "请检查格式"));
  }
}

function resolveSlashCommand(raw) {
  const text = String(raw || "");
  const m = text.match(/^\/([a-zA-Z0-9_-]+)(?:\s+([\s\S]*))?$/);
  if (!m) return { handled: false, text };
  const slug = m[1].toLowerCase();
  const args = (m[2] || "").trim();
  const custom = state.slashCommands.find((c) => c.slug === slug);
  if (custom) {
    return { handled: false, text: expandSlashTemplate(custom.template, args) };
  }
  switch (slug) {
    case "help": {
      const names = slashAllItems().map((x) => "/" + x.slug).join("  ");
      toast("可用命令：" + names);
      return { handled: true };
    }
    case "new":
      newChat();
      return { handled: true };
    case "clear": {
      const s = currentSession();
      if (!s.messages.length) { toast("当前对话已经是空的"); return { handled: true }; }
      s.messages = [];
      state.messages = s.messages;
      state.editingIdx = -1;
      saveChatStore();
      renderMessages();
      renderSessionList();
      updateChatSub();
      toast("已清空当前对话");
      return { handled: true };
    }
    case "export":
      exportCurrentSession();
      return { handled: true };
    case "title": {
      const t = args.replace(/\s+/g, " ").trim();
      if (!t) { toast("用法：/title 新标题"); return { handled: true, keepInput: true }; }
      const s = currentSession();
      s.title = t.slice(0, 60);
      saveChatStore();
      renderSessionList();
      updateChatSub();
      toast("会话已重命名");
      return { handled: true };
    }
    case "model":
      openModelPopover();
      return { handled: true };
    case "cron":
      createCronFromSlash(args);
      return { handled: true };
    default:
      if (state.slashBuiltins.some((b) => b.slug === slug)) return { handled: true };
      toast("未知命令：/" + slug + "，输入 /help 查看可用命令");
      return { handled: true };
  }
}

/* ==========================================================================
   本地用量统计（按账号存 localStorage，不离开本机）
   ========================================================================== */
function usageStorageKey() { return "ferriocto.usage.v1:" + chatScope(); }

function loadUsage() {
  try {
    const raw = localStorage.getItem(usageStorageKey());
    const u = raw ? JSON.parse(raw) : null;
    if (!u || typeof u !== "object") return { days: {}, models: {} };
    return {
      days: u.days && typeof u.days === "object" ? u.days : {},
      models: u.models && typeof u.models === "object" ? u.models : {},
    };
  } catch { return { days: {}, models: {} }; }
}

function saveUsage(u) { try { localStorage.setItem(usageStorageKey(), JSON.stringify(u)); } catch { /* ignore */ } }

function usageDayKey(d) {
  const dt = d || new Date();
  return `${dt.getFullYear()}-${String(dt.getMonth() + 1).padStart(2, "0")}-${String(dt.getDate()).padStart(2, "0")}`;
}

function addUsageBucket(bucket, prompt, completion, total) {
  bucket.requests = (bucket.requests || 0) + 1;
  bucket.prompt = (bucket.prompt || 0) + prompt;
  bucket.completion = (bucket.completion || 0) + completion;
  bucket.total = (bucket.total || 0) + total;
}

function recordUsage(model, usage) {
  if (!usage || typeof usage !== "object") return;
  const prompt = Number(usage.prompt_tokens ?? usage.input_tokens ?? usage.promptTokens ?? 0) || 0;
  const completion = Number(usage.completion_tokens ?? usage.output_tokens ?? usage.completionTokens ?? 0) || 0;
  const total = Number(usage.total_tokens ?? usage.totalTokens ?? (prompt + completion)) || (prompt + completion);
  if (!prompt && !completion && !total) return;
  const u = loadUsage();
  const dayKey = usageDayKey();
  if (!u.days[dayKey]) u.days[dayKey] = { requests: 0, prompt: 0, completion: 0, total: 0 };
  addUsageBucket(u.days[dayKey], prompt, completion, total);
  const mk = model || "unknown";
  if (!u.models[mk]) u.models[mk] = { requests: 0, prompt: 0, completion: 0, total: 0 };
  addUsageBucket(u.models[mk], prompt, completion, total);
  const dayKeys = Object.keys(u.days).sort();
  while (dayKeys.length > 90) delete u.days[dayKeys.shift()];
  saveUsage(u);
  if (state.view === "local") renderUsageStats();
}

function renderUsageStats() {
  const sum = $("usage-summary");
  const box = $("usage-models");
  if (!sum || !box) return;
  if (!entered()) {
    setHtml(sum, '<div class="hint">登录或进入游客模式后开始统计本机用量。</div>');
    setHtml(box, "");
    return;
  }
  const u = loadUsage();
  const today = u.days[usageDayKey()] || { requests: 0, prompt: 0, completion: 0, total: 0 };
  let totalReq = 0, totalTok = 0;
  Object.values(u.days).forEach((d) => { totalReq += Number(d.requests) || 0; totalTok += Number(d.total) || 0; });
  const fmt = (n) => Number(n || 0).toLocaleString("zh-CN");
  sum.innerHTML = `
    <div class="cstat"><div class="k">今日请求</div><div class="v">${fmt(today.requests)}</div></div>
    <div class="cstat"><div class="k">今日 Tokens</div><div class="v">${fmt(today.total)}</div></div>
    <div class="cstat"><div class="k">累计请求</div><div class="v">${fmt(totalReq)}</div></div>
    <div class="cstat"><div class="k">累计 Tokens</div><div class="v">${fmt(totalTok)}</div></div>`;
  const rows = Object.entries(u.models)
    .map(([model, d]) => ({ model, ...d }))
    .sort((a, b) => (Number(b.total) || 0) - (Number(a.total) || 0))
    .slice(0, 10);
  box.innerHTML = rows.length ? rows.map((r) => `
    <div class="usage-row">
      <span class="u-name" title="${esc(r.model)}">${esc(modelLabel(r.model) || r.model)}</span>
      <span class="u-meta">${fmt(r.requests)} 次 · 输入 ${fmt(r.prompt)} / 输出 ${fmt(r.completion)} / 合计 ${fmt(r.total)}</span>
    </div>`).join("") : '<div class="hint" style="margin-top:8px">还没有用量记录，完成一次对话后会出现在这里。</div>';
}

/* 按模型积分消耗：从积分账户流水聚合（1.15.0），本机事实来源 */
async function loadCreditUsage() {
  const sum = $("credit-usage-summary");
  const box = $("credit-usage-models");
  if (!sum || !box) return;
  try {
    const tz = new Date().getTimezoneOffset();
    const d = await api("/api/personal/credits/usage?tz=" + tz);
    if (!d || d.ok === false) throw new Error((d && d.error && d.error.message) || "加载失败");
    const s = d.summary || {};
    const fmt = (n) => Number(n || 0).toLocaleString("zh-CN", { maximumFractionDigits: 6 });
    setHtml(sum, `
      <div class="cstat"><div class="k">累计消耗</div><div class="v">${fmt(s.total_credits)} 积分</div></div>
      <div class="cstat"><div class="k">扣减笔数</div><div class="v">${fmt(s.requests)}</div></div>
      <div class="cstat"><div class="k">绑定账户</div><div class="v">${fmt(s.account_count)}</div></div>`);
    const rows = Array.isArray(d.by_model) ? d.by_model.slice(0, 10) : [];
    setHtml(box, rows.length ? rows.map((r) => `
      <div class="usage-row">
        <span class="u-name" title="${esc(r.model)}">${esc(r.label || r.model || r.model)}</span>
        <span class="u-meta">${fmt(r.credits)} 积分${r.rate_text ? " · 倍率 " + esc(r.rate_text.replace(/^x/, "×")) : ""} · ${fmt(r.requests)} 次${Number(r.refund_units) > 0 ? " · 已冲正" : ""}</span>
      </div>`).join("") : '<div class="hint" style="margin-top:8px">还没有积分消耗记录。为模型创建积分账户并完成对话后会出现在这里。</div>');
  } catch (e) {
    setHtml(sum, "");
    setHtml(box, '<div class="hint err" style="margin-top:8px">积分消耗加载失败：' + esc((e && e.message) || "") + "</div>");
  }
}

function clearUsageStats() {
  if (!entered()) return;
  if (!confirm("清空当前账号的本机用量统计？此操作不可恢复。")) return;
  try { localStorage.removeItem(usageStorageKey()); } catch { /* ignore */ }
  renderUsageStats();
  toast("用量统计已清空");
}

/* ==========================================================================
   主题包（预设 + 自定义 JSON 导入/导出）
   ========================================================================== */
const THEME_PACK_KEY = "ferriocto.themepacks.v1";
const THEME_VAR_WHITELIST = [
  "--bg-page", "--bg-layout", "--bg-sidebar", "--bg-secondary", "--bg-tertiary", "--bg-elevated",
  "--bg-hover", "--bg-active", "--bg-selected", "--bg-code", "--bg-subtle",
  "--text-primary", "--text-secondary", "--text-tertiary", "--text-placeholder",
  "--border-primary", "--border-secondary", "--border-strong",
  "--brand", "--on-brand", "--brand-hover", "--brand-soft", "--accent",
  "--danger", "--danger-bg", "--success", "--warning", "--info",
  "--sidebar-border", "--sidebar-item-text", "--sidebar-item-hover", "--sidebar-item-active-bg",
  "--user-bubble-bg", "--user-bubble-text", "--composer-bg", "--composer-border", "--composer-focus",
  "--code-block-bg", "--code-head-bg", "--chip-bg",
];
const THEME_PACK_PRESETS = [
  { id: "default", name: "默认黑白", light: {}, dark: {} },
];
let appliedThemeVars = [];

function customThemePacks() {
  try {
    const raw = localStorage.getItem(THEME_PACK_KEY);
    const arr = raw ? JSON.parse(raw) : [];
    return Array.isArray(arr) ? arr.filter((p) => p && typeof p.id === "string" && typeof p.name === "string") : [];
  } catch { return []; }
}
function saveCustomThemePacks(list) {
  try { localStorage.setItem(THEME_PACK_KEY, JSON.stringify(list)); } catch { /* ignore */ }
}
function allThemePacks() { return THEME_PACK_PRESETS.concat(customThemePacks()); }
function activeThemePack() {
  const id = state.settings.themePack || "default";
  return allThemePacks().find((p) => p.id === id) || THEME_PACK_PRESETS[0];
}
function isSafeThemeValue(v) {
  return typeof v === "string" && v.length > 0 && v.length <= 160
    && !/[;{}<>]|\/\*|url\s*\(|expression\s*\(|@import/i.test(v);
}
function applyThemePack() {
  const el = document.documentElement;
  if (!el) return;
  appliedThemeVars.forEach((k) => el.style.removeProperty(k));
  appliedThemeVars = [];
  const mode = effectiveTheme() === "dark" ? "dark" : "light";
  if (!state.settings) return;
  const pack = activeThemePack();
  const vars = (pack && pack[mode]) || {};
  Object.entries(vars).forEach(([k, v]) => {
    if (!THEME_VAR_WHITELIST.includes(k) || !isSafeThemeValue(v)) return;
    el.style.setProperty(k, v);
    appliedThemeVars.push(k);
  });
}
function renderThemePacks() {
  const box = $("theme-packs");
  if (!box) return;
  const activeId = state.settings.themePack || "default";
  const customIds = new Set(customThemePacks().map((p) => p.id));
  box.innerHTML = allThemePacks().map((p) => {
    const dot = (p.light && (p.light["--brand"] || p.light["--info"])) || (p.dark && p.dark["--brand"]) || "#111827";
    return `<button class="theme-pack ${p.id === activeId ? "active" : ""}" type="button" data-pack="${esc(p.id)}">
      <span class="tp-dot" style="background:${esc(dot)}"></span><span>${esc(p.name)}</span>
      ${customIds.has(p.id) ? `<span class="tp-del" data-del-pack="${esc(p.id)}" title="删除主题包">×</span>` : ""}
    </button>`;
  }).join("");
}
function selectThemePack(id) {
  state.settings.themePack = id;
  saveSettings();
  applyThemePack();
  renderThemePacks();
  toast(`已切换主题包：${activeThemePack().name}`);
}
function parseThemePackJson(data) {
  if (!data || typeof data !== "object" || Array.isArray(data)) throw new Error("主题包必须是 JSON 对象");
  const name = String(data.name || "").trim().slice(0, 30);
  if (!name) throw new Error("缺少 name");
  const clean = (obj) => {
    const out = {};
    if (obj && typeof obj === "object") {
      for (const [k, v] of Object.entries(obj)) {
        if (!THEME_VAR_WHITELIST.includes(k)) throw new Error(`不支持的 CSS 变量：${k}`);
        if (!isSafeThemeValue(v)) throw new Error(`变量 ${k} 的值不合法`);
        out[k] = v;
      }
    }
    return out;
  };
  const light = clean(data.light);
  const dark = clean(data.dark);
  if (!Object.keys(light).length && !Object.keys(dark).length) throw new Error("light 或 dark 至少需要一个变量");
  return { id: "custom-" + Date.now().toString(36) + Math.random().toString(36).slice(2, 5), name, light, dark };
}
async function importThemePackFile(file) {
  if (!file) return;
  const msg = $("theme-pack-msg");
  try {
    const raw = await file.text();
    const pack = parseThemePackJson(JSON.parse(raw));
    const list = customThemePacks();
    list.push(pack);
    saveCustomThemePacks(list);
    if (msg) msg.textContent = `已导入「${pack.name}」`;
    selectThemePack(pack.id);
  } catch (e) {
    if (msg) msg.textContent = "导入失败：" + ((e && e.message) || e);
  }
}
function exportCurrentThemePack() {
  const pack = activeThemePack();
  const data = { name: pack.name, light: pack.light || {}, dark: pack.dark || {} };
  downloadBlob(new Blob([JSON.stringify(data, null, 2)], { type: "application/json" }), `theme-${pack.id}.json`);
  if ($("theme-pack-msg")) $("theme-pack-msg").textContent = `已导出「${pack.name}」`;
}

function downloadBlob(blob, filename) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/* ==========================================================================
   本地知识库（/api/personal/knowledge*）
   ========================================================================== */
async function loadKnowledge() {
  try {
    const d = await api("/api/personal/knowledge");
    const k = state.knowledge || {};
    state.knowledge = {
      ...k,
      enabled: d.enabled !== false,
      bases: Array.isArray(d.bases) ? d.bases : [],
      loaded: true,
      activeId: k.activeId || "",
      docs: k.docs || [],
      tab: k.tab || "mine",
      market: k.market || { loaded: false, loading: false, items: [], q: "", source: "", origin: "", warning: "", installing: "", message: "" },
    };
    if (state.knowledge.activeId && !state.knowledge.bases.some((b) => b.id === state.knowledge.activeId)) {
      state.knowledge.activeId = "";
      state.knowledge.docs = [];
    }
    renderKnowledge();
    if (state.knowledge.activeId) loadKnowledgeBase(state.knowledge.activeId);
  } catch (e) {
    if ($("kb-list")) $("kb-list").innerHTML = `<div class="hint err">加载知识库失败：${esc((e && e.message) || "")}</div>`;
  }
}
function renderKnowledge() {
  const k = state.knowledge || { bases: [], docs: [] };
  if ($("knowledge-enabled")) $("knowledge-enabled").checked = k.enabled !== false;
  const box = $("kb-list");
  if (!box) return;
  setHtml(box, k.bases.length ? k.bases.map((b) => `
    <div class="kb-item ${b.id === k.activeId ? "active" : ""}" data-kb-id="${esc(b.id)}">
      <div class="kb-main">
        <div class="kb-name">${esc(b.name)}${b.enabled === false ? ' <span class="tag-chip">已停用</span>' : ""}</div>
        <div class="kb-meta">${esc(b.description || "无说明")} · ${Number(b.doc_count || 0)} 篇 · ${Number(b.chars || 0).toLocaleString("zh-CN")} 字符</div>
      </div>
      <div class="kb-actions">
        <button class="btn ghost small" type="button" data-kb-action="open">${b.id === k.activeId ? "刷新" : "打开"}</button>
        <button class="btn ghost small" type="button" data-kb-action="toggle">${b.enabled === false ? "启用" : "停用"}</button>
        <button class="icon-btn" type="button" title="删除知识库" data-kb-action="delete"><svg class="ic"><use href="#i-trash"/></svg></button>
      </div>
    </div>`).join("") : '<div class="hint mascot-hint"><img class="mascot mascot--sm" src="/assets/img/ferriocto-mascot.png" alt="" /><span>还没有知识库。填写名称后点击「新建知识库」，再往里面添加文档。</span></div>');
  renderKbDetail();
}
function renderKbDetail() {
  const k = state.knowledge || { bases: [], docs: [] };
  const base = (k.bases || []).find((b) => b.id === k.activeId);
  const card = $("kb-detail-card");
  if (!card) return;
  if (!base) { card.hidden = true; return; }
  card.hidden = false;
  $("kb-detail-title").textContent = `文档 · ${base.name}`;
  $("kb-detail-meta").textContent = `${(k.docs || []).length} 篇`;
  $("kb-docs").innerHTML = (k.docs || []).length ? k.docs.map((d) => `
    <div class="kb-doc">
      <svg class="ic"><use href="#i-file"/></svg>
      <span class="doc-name" title="${esc(d.name)}">${esc(d.name)}</span>
      <span class="doc-meta">${Number(d.chars || 0).toLocaleString("zh-CN")} 字符 · ${Number(d.chunks || 0)} 段</span>
      <button class="icon-btn" type="button" title="删除文档" data-kb-doc-del="${esc(d.id)}"><svg class="ic"><use href="#i-trash"/></svg></button>
    </div>`).join("") : '<div class="hint">这个知识库还没有文档。</div>';
}
async function loadKnowledgeBase(id) {
  try {
    const d = await api("/api/personal/knowledge/bases/" + encodeURIComponent(id));
    state.knowledge.activeId = id;
    state.knowledge.docs = (d.base && Array.isArray(d.base.docs)) ? d.base.docs : [];
    renderKbDetail();
  } catch (e) { toast("加载文档失败：" + ((e && e.message) || "")); }
}
async function createKnowledgeBase() {
  const name = $("kb-name").value.trim();
  if (!name) { toast("请填写知识库名称"); return; }
  $("kb-create-btn").disabled = true;
  try {
    const d = await api("/api/personal/knowledge/bases", "POST", { name, description: $("kb-desc").value.trim() });
    $("kb-name").value = "";
    $("kb-desc").value = "";
    state.knowledge.activeId = d.base.id;
    state.knowledge.docs = [];
    await loadKnowledge();
    toast("知识库已创建");
  } catch (e) { toast("创建失败：" + ((e && e.message) || "")); }
  finally { $("kb-create-btn").disabled = false; }
}
async function addKnowledgeDoc() {
  const id = state.knowledge && state.knowledge.activeId;
  if (!id) { toast("请先打开一个知识库"); return; }
  const text = $("kb-doc-text").value;
  if (!text.trim()) { toast("请粘贴或上传文档内容"); return; }
  const name = $("kb-doc-name").value.trim() || `文档-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-")}.txt`;
  $("kb-doc-add-btn").disabled = true;
  $("kb-msg").textContent = "";
  try {
    await api(`/api/personal/knowledge/bases/${encodeURIComponent(id)}/docs`, "POST", { name, text });
    $("kb-doc-name").value = "";
    $("kb-doc-text").value = "";
    $("kb-msg").textContent = `已添加「${name}」`;
    await loadKnowledge();
    toast("文档已添加");
  } catch (e) { $("kb-msg").textContent = "添加失败：" + ((e && e.message) || ""); }
  finally { $("kb-doc-add-btn").disabled = false; }
}
async function searchKnowledgeTest() {
  const query = $("kb-search").value.trim();
  if (!query) { toast("请输入检索问题"); return; }
  const body = { query, limit: 5 };
  if (state.knowledge && state.knowledge.activeId) body.base_id = state.knowledge.activeId;
  $("kb-hits").innerHTML = '<div class="hint">检索中…</div>';
  try {
    const d = await api("/api/personal/knowledge/search", "POST", body);
    const hits = Array.isArray(d.hits) ? d.hits : [];
    $("kb-hits").innerHTML = hits.length ? hits.map((h) => `
      <div class="kb-hit">
        <div class="hit-head"><strong>${esc(h.base_name)} / ${esc(h.doc_name)}</strong><span class="hit-score">相关度 ${esc(h.score)}</span></div>
        <div class="hit-text">${esc(h.text)}</div>
      </div>`).join("") : `<div class="hint">没有命中片段（共扫描 ${Number(d.total_chunks || 0)} 个片段）。${state.knowledge && state.knowledge.activeId ? "当前只在选中的知识库内检索，可在列表点击「刷新/打开」切换范围，或换个关键词。" : "换个关键词试试。"}</div>`;
  } catch (e) { $("kb-hits").innerHTML = `<div class="hint err">检索失败：${esc((e && e.message) || "")}</div>`; }
}

/* ==========================================================================
   知识库市场 / WorkBuddy 调用入口（1.10.0）
   ========================================================================== */
function applyKbTab() {
  const tab = state.knowledge.tab === "market" ? "market" : "mine";
  const mine = $("kb-pane-mine");
  const marketPane = $("kb-pane-market");
  if (!mine || !marketPane) return;
  mine.hidden = tab !== "mine";
  marketPane.hidden = tab !== "market";
  $("kb-tab-mine").classList.toggle("active", tab === "mine");
  $("kb-tab-market").classList.toggle("active", tab === "market");
  $("kb-tab-mine").setAttribute("aria-selected", tab === "mine" ? "true" : "false");
  $("kb-tab-market").setAttribute("aria-selected", tab === "market" ? "true" : "false");
  if (tab === "market") {
    const m = state.knowledge.market;
    if (!m.loaded && !m.loading) loadKbMarket();
    else renderKbMarket();
  }
}

async function loadKbMarket() {
  const m = state.knowledge.market;
  if (m.loading) return;
  m.loading = true;
  m.message = "正在读取知识库市场目录…";
  renderKbMarket();
  try {
    const d = await api("/api/personal/knowledge/market");
    m.items = Array.isArray(d.items) ? d.items : [];
    m.source = d.source || "official";
    m.origin = d.origin || "";
    m.warning = d.warning || "";
    m.loaded = true;
    m.message = "";
  } catch (e) {
    m.message = "知识库市场目录加载失败：" + ((e && e.message) || "未知错误");
  } finally {
    m.loading = false;
    renderKbMarket();
  }
}

function renderKbMarket() {
  const m = state.knowledge.market;
  const box = $("kb-market-list");
  if (!box) return;
  const count = $("kb-market-count");
  if (count) count.textContent = m.loaded
    ? `${m.items.length} 个知识库 · 已安装 ${m.items.filter((i) => i.installed).length} 个 · 目录源 ${m.source === "official+remote" ? "官方 + 远程" : "官方内置"}`
    : (m.loading ? "读取中…" : "尚未加载");
  const msg = $("kb-market-msg");
  if (msg) {
    const parts = [m.message, m.warning].filter(Boolean);
    msg.textContent = parts.join(" · ");
    msg.classList.toggle("warn", !!m.warning);
  }
  const q = (m.q || "").trim().toLowerCase();
  const items = m.items.filter((it) => !q
    || [it.name, it.slug, it.description, it.category, ...(Array.isArray(it.tags) ? it.tags : [])]
      .join(" ").toLowerCase().includes(q));
  if (!items.length) {
    setHtml(box, `<div class="mk-empty">${esc(q ? "没有匹配的知识库" : (m.loading ? "正在读取目录…" : "暂无可用知识库"))}</div>`);
    return;
  }
  setHtml(box, items.map((it) => {
    const busy = m.installing === it.slug;
    const tags = (Array.isArray(it.tags) ? it.tags : []).map((t) => `<span class="msg-tag">${esc(t)}</span>`).join("");
    return `<div class="mk-card">
      <div class="mk-head">
        <div class="mk-icon"><span class="mk-emoji">📚</span></div>
        <div class="mk-title"><div class="mk-name">${esc(it.name)}</div><div class="mk-sub">${esc(it.category || "知识库")} · ${Number(it.doc_count || 0)} 篇文档</div></div>
        ${it.installed ? '<span class="mk-badge">已安装</span>' : ""}
      </div>
      <p class="mk-desc">${esc(it.description || "暂无说明")}</p>
      <div class="mk-foot">
        ${tags}
        <span class="msg-tag" title="${esc(it.market_source || "")}">${esc(it.market_source || "官方内置")}</span>
        <button class="btn ${it.installed ? "ghost" : "primary"} small mk-action" type="button" data-kb-market-install="${esc(it.slug)}" ${busy ? "disabled" : ""}>${busy ? "安装中…" : (it.installed ? "重新安装" : "安装")}</button>
      </div>
    </div>`;
  }).join(""));
}

async function installKbMarketItem(slug) {
  const m = state.knowledge.market;
  if (m.installing) return;
  m.installing = slug;
  renderKbMarket();
  try {
    const d = await api("/api/personal/knowledge/market/install", "POST", {
      slug,
      overwrite: !!($("kb-market-overwrite") && $("kb-market-overwrite").checked),
    });
    const failed = Array.isArray(d.failed) ? d.failed.length : 0;
    const done = `已安装「${d.name}」，导入 ${Number(d.count || 0)} 篇文档${failed ? `（${failed} 篇失败）` : ""}`;
    toast(done);
    await loadKnowledge();
    m.loaded = false;
    await loadKbMarket();
    // loadKbMarket clears m.message on success; keep the install feedback visible.
    m.message = done;
  } catch (e) {
    m.message = "安装失败：" + ((e && e.message) || "未知错误");
    toast(m.message);
  } finally {
    m.installing = "";
    renderKbMarket();
  }
}

/* ==========================================================================
   专家 / 助手与模板（/api/personal/experts*）
   ========================================================================== */
function currentExpert() {
  const id = state.expertId || "";
  if (!id) return null;
  return (state.experts || []).find((e) => e.id === id)
    || (state.expertTemplates || []).find((t) => "tpl:" + t.key === id)
    || null;
}
function expertName(e) { return ((e && e.icon) ? e.icon + " " : "") + ((e && e.name) || ""); }

async function loadExperts() {
  try {
    const d = await api("/api/personal/experts");
    state.experts = Array.isArray(d.experts) ? d.experts : [];
    state.expertTemplates = Array.isArray(d.templates) ? d.templates : [];
    if (state.expertId && !currentExpert()) state.expertId = "";
    renderExperts();
    renderExpertPopover();
    updateExpertUI();
  } catch (e) {
    if ($("expert-list")) $("expert-list").innerHTML = `<div class="hint err">加载专家失败：${esc((e && e.message) || "")}</div>`;
  }
}
function renderExperts() {
  const box = $("expert-list");
  if (!box) return;
  $("expert-count").textContent = state.experts.length ? `${state.experts.length} 个` : "";
  box.innerHTML = state.experts.length ? state.experts.map((e) => `
    <div class="expert-item">
      <div class="expert-ic">${esc(e.icon || "🎭")}</div>
      <div class="expert-main">
        <div class="expert-name">${esc(e.name)}${e.source === "market" ? ` <span class="mk-source" title="从专家市场安装${e.source_version ? " · v" + esc(e.source_version) : ""}">市场</span>` : ""}</div>
        ${e.description ? `<div class="expert-desc">${esc(e.description)}</div>` : ""}
        <div class="expert-prompt">${esc(e.system_prompt || "")}${e.model ? `\n模型：${esc(e.model)}` : ""}${e.temperature != null ? ` · 温度 ${esc(e.temperature)}` : ""}</div>
      </div>
      <span class="expert-actions">
        <button class="icon-btn" type="button" title="在对话中使用" data-expert-action="use" data-id="${esc(e.id)}"><svg class="ic"><use href="#i-chat"/></svg></button>
        <button class="icon-btn" type="button" title="编辑" data-expert-action="edit" data-id="${esc(e.id)}"><svg class="ic"><use href="#i-pencil"/></svg></button>
        <button class="icon-btn" type="button" title="导出 JSON" data-expert-action="export" data-id="${esc(e.id)}"><svg class="ic"><use href="#i-download"/></svg></button>
        <button class="icon-btn" type="button" title="删除" data-expert-action="delete" data-id="${esc(e.id)}"><svg class="ic"><use href="#i-trash"/></svg></button>
      </span>
    </div>`).join("") : '<div class="hint mascot-hint"><img class="mascot mascot--sm" src="/assets/img/ferriocto-mascot.png" alt="" /><span>还没有自定义专家。可以在下方模板库一键添加，或填写表单创建。</span></div>';
  const editing = state.expertEditing;
  $("expert-form-title").textContent = editing ? "编辑专家" : "添加专家";
  $("expert-save-btn").textContent = editing ? "保存修改" : "添加专家";
  $("expert-cancel-btn").hidden = !editing;
  renderExpertTemplates();
  updateExpertUI();
}
function renderExpertTemplates() {
  const box = $("expert-templates");
  if (!box) return;
  const tab = state.expertTplTab || "general";
  const list = (state.expertTemplates || []).filter((t) => (t.category || "general") === tab);
  box.innerHTML = list.length ? list.map((t) => `
    <button class="expert-tpl" type="button" data-tpl-key="${esc(t.key)}">
      <span class="tpl-head"><span>${esc(t.icon || "🎭")}</span><span>${esc(t.name)}</span><span class="tpl-add">点击添加</span></span>
      <span class="tpl-desc">${esc(t.description || "")}</span>
    </button>`).join("") : '<div class="hint">没有模板。</div>';
  $("tpl-tab-general").classList.toggle("active", tab === "general");
  $("tpl-tab-mbti").classList.toggle("active", tab === "mbti");
}
function resetExpertForm() {
  state.expertEditing = null;
  for (const id of ["expert-name", "expert-icon", "expert-desc", "expert-prompt", "expert-model", "expert-temp"]) $(id).value = "";
  $("expert-msg").textContent = "";
  renderExperts();
}
async function saveExpert() {
  const body = {
    name: $("expert-name").value.trim(),
    icon: $("expert-icon").value.trim(),
    description: $("expert-desc").value.trim(),
    system_prompt: $("expert-prompt").value,
    model: $("expert-model").value.trim(),
    temperature: $("expert-temp").value.trim() === "" ? null : Number($("expert-temp").value),
  };
  if (!body.name) { $("expert-msg").textContent = "请填写专家名称"; return; }
  if (!body.system_prompt.trim()) { $("expert-msg").textContent = "请填写系统提示词"; return; }
  const editing = state.expertEditing;
  $("expert-save-btn").disabled = true;
  $("expert-msg").textContent = "";
  try {
    if (editing) await api("/api/personal/experts/" + encodeURIComponent(editing), "PUT", body);
    else await api("/api/personal/experts", "POST", body);
    resetExpertForm();
    await loadExperts();
    toast(editing ? "专家已更新" : "专家已添加");
  } catch (e) { $("expert-msg").textContent = (e && e.message) || "保存失败"; }
  finally { $("expert-save-btn").disabled = false; }
}
function editExpert(id) {
  const e = state.experts.find((x) => x.id === id);
  if (!e) return;
  state.expertEditing = id;
  $("expert-name").value = e.name || "";
  $("expert-icon").value = e.icon || "";
  $("expert-desc").value = e.description || "";
  $("expert-prompt").value = e.system_prompt || "";
  $("expert-model").value = e.model || "";
  $("expert-temp").value = e.temperature == null ? "" : e.temperature;
  $("expert-msg").textContent = "";
  renderExperts();
  $("expert-name").focus();
}
async function deleteExpert(id) {
  const e = state.experts.find((x) => x.id === id);
  if (!e) return;
  const ok = await askConfirm("删除专家", `确定删除专家「${e.name}」吗？`, "删除");
  if (!ok) return;
  try {
    await api("/api/personal/experts/" + encodeURIComponent(id), "DELETE");
    if (state.expertEditing === id) resetExpertForm();
    if (state.expertId === id) { state.expertId = ""; const s = currentSession(); if (s) s.expertId = ""; }
    await loadExperts();
    toast("专家已删除");
  } catch (err) { toast("删除失败：" + ((err && err.message) || "")); }
}
async function exportExpert(id) {
  const e = state.experts.find((x) => x.id === id);
  if (!e) return;
  try {
    const d = await api("/api/personal/experts/" + encodeURIComponent(id) + "/export");
    const safe = (e.name || "expert").replace(/[\\/:*?"<>|]/g, "_").slice(0, 30);
    downloadBlob(new Blob([JSON.stringify(d, null, 2)], { type: "application/json;charset=utf-8" }), `${safe}.json`);
    toast("专家已导出");
  } catch (err) { toast("导出失败：" + ((err && err.message) || "")); }
}
async function importExpertFile(file) {
  if (!file) return;
  $("expert-msg").textContent = "";
  try {
    const data = JSON.parse(await file.text());
    const r = await api("/api/personal/experts/import", "POST", data);
    await loadExperts();
    $("expert-msg").textContent = `已导入 ${r.imported || 0} 个专家${r.skipped ? `，跳过 ${r.skipped} 个（重复或无效）` : ""}`;
    toast("专家导入完成");
  } catch (e) { $("expert-msg").textContent = "导入失败：" + ((e && e.message) || ""); }
  finally { $("expert-import-file").value = ""; }
}
async function addTemplateExpert(key) {
  const t = state.expertTemplates.find((x) => x.key === key);
  if (!t) return;
  try {
    await api("/api/personal/experts", "POST", {
      name: t.name, icon: t.icon || "", description: t.description || "",
      system_prompt: t.system_prompt || "", model: t.model || "", temperature: null,
    });
    await loadExperts();
    toast(`已添加模板「${t.name}」`);
  } catch (e) { toast("添加失败：" + ((e && e.message) || "")); }
}
function expertPool() {
  const custom = (state.experts || []).map((e) => ({ id: e.id, name: e.name, icon: e.icon, description: e.description, custom: true }));
  const tpl = (state.expertTemplates || []).map((t) => ({ id: "tpl:" + t.key, name: t.name, icon: t.icon, description: t.description, custom: false }));
  return custom.concat(tpl);
}
function renderExpertPopover() {
  const box = $("expert-pop-list");
  if (!box) return;
  const q = String(($("expert-search") && $("expert-search").value) || "").trim().toLowerCase();
  const items = expertPool().filter((it) => !q
    || String(it.name || "").toLowerCase().includes(q)
    || String(it.description || "").toLowerCase().includes(q)
    || (it.custom ? "自定义" : "模板").includes(q));
  const rows = [`<button class="expert-opt ${!state.expertId ? "active" : ""}" type="button" data-expert-pick="">
    <span class="eo-ic">🚫</span><span class="eo-name">不使用专家</span><span class="eo-desc">只使用设置里的系统提示词</span></button>`];
  for (const it of items) {
    rows.push(`<button class="expert-opt ${state.expertId === it.id ? "active" : ""}" type="button" data-expert-pick="${esc(it.id)}">
      <span class="eo-ic">${esc(it.icon || "🎭")}</span><span class="eo-name">${esc(it.name)}</span>
      <span class="eo-tag">${it.custom ? "自定义" : "模板"}</span><span class="eo-desc">${esc(it.description || "")}</span></button>`);
  }
  setHtml(box, rows.join(""));
}
function openExpertPopover() {
  if ($("model-popover")) closeModelPopover();
  if ($("reasoning-popover")) closeReasoningPopover();
  if ($("assist-popover")) closeAssistPopover();
  if ($("ctx-popover")) closeCtxPopover();
  if ($("chat-account-popover")) closeChatAccountPopover();
  const pop = $("expert-popover");
  positionPopoverAbove(pop, $("expert-btn"), 360);
  pop.hidden = false;
  $("expert-search").value = "";
  renderExpertPopover();
  setTimeout(() => $("expert-search").focus(), 0);
  if (!(state.experts || []).length && !(state.expertTemplates || []).length) loadExperts();
}
function closeExpertPopover() { const p = $("expert-popover"); if (p) p.hidden = true; }
function selectExpert(id) {
  state.expertId = id || "";
  const expert = currentExpert();
  const s = currentSession();
  if (s) s.expertId = state.expertId;
  updateExpertUI();
  closeExpertPopover();
  if (expert && expert.model) {
    const target = String(expert.model);
    if (modelEntries().some((e) => e.value === target)) {
      if (state.model !== target) selectModel(target);
      toast(`已选择专家：${expertName(expert)}（已应用默认模型）`);
      return;
    }
  }
  toast(expert ? `已选择专家：${expertName(expert)}` : "已取消专家");
}
function updateExpertUI() {
  const btn = $("expert-btn");
  if (!btn) return;
  const expert = currentExpert();
  $("expert-btn-label").textContent = expert ? (expert.name || "专家") : "专家";
  $("expert-btn-icon").textContent = expert ? (expert.icon || "🎭") : "🎭";
  btn.classList.toggle("active", !!expert);
  btn.title = expert ? `当前专家：${expert.name}（点击切换）` : "选择专家";
}

/* ==========================================================================
   定时任务（/api/personal/tasks*）
   ========================================================================== */
async function loadTasks() {
  try {
    const d = await api("/api/personal/tasks");
    state.tasks = Array.isArray(d.tasks) ? d.tasks : [];
    renderTasks();
  } catch (e) {
    if ($("task-list")) $("task-list").innerHTML = `<div class="hint err">加载任务失败：${esc((e && e.message) || "")}</div>`;
  }
}
function populateTaskModels() {
  const sel = $("task-model");
  if (!sel) return;
  const prev = state.taskModel || sel.value || "";
  const entries = modelEntries();
  sel.innerHTML = entries.map((e) => `<option value="${esc(e.value)}">${esc(`${e.group || ""} · ${e.label || e.value}`.replace(/^ · /, ""))}</option>`).join("")
    || '<option value="">请先配置模型</option>';
  if (prev && entries.some((e) => e.value === prev)) sel.value = prev;
  state.taskModel = sel.value;
}
function taskScheduleText(s) {
  if (!s) return "未设置";
  if (s.kind === "daily") return `每日 ${s.time}`;
  return `每 ${s.minutes} 分钟`;
}
function renderTasks() {
  const box = $("task-list");
  if (!box) return;
  if (!state.tasks.length) {
    setHtml(box, '<div class="hint mascot-hint"><img class="mascot mascot--sm" src="/assets/img/ferriocto-mascot.png" alt="" /><span>还没有定时任务。填写名称、计划与提示词后点击「创建任务」。</span></div>');
    return;
  }
  box.innerHTML = state.tasks.map((t) => {
    const enabled = t.enabled !== false;
    const next = t.next_run_at ? new Date(Number(t.next_run_at)).toLocaleString() : "—";
    const last = t.last_run_at ? new Date(Number(t.last_run_at)).toLocaleString() : "尚未运行";
    return `<div class="task-item ${enabled ? "" : "disabled"}">
      <div class="task-head">
        <span class="task-name">${esc(t.name)}</span>
        <span class="task-sched">${esc(taskScheduleText(t.schedule))}</span>
        ${enabled ? "" : '<span class="task-sched">已停用</span>'}
        <span class="task-actions">
          <button class="btn ghost small" type="button" data-task-action="run" data-id="${esc(t.id)}">立即运行</button>
          <button class="btn ghost small" type="button" data-task-action="toggle" data-id="${esc(t.id)}">${enabled ? "停用" : "启用"}</button>
          <button class="btn ghost small" type="button" data-task-action="edit" data-id="${esc(t.id)}">编辑</button>
          <button class="icon-btn" type="button" title="删除" data-task-action="delete" data-id="${esc(t.id)}"><svg class="ic"><use href="#i-trash"/></svg></button>
        </span>
      </div>
      <div class="task-meta">模型：${esc(modelLabel(t.model) || t.model || "")} · 下次运行：${esc(next)} · 上次运行：${esc(last)} · 累计 ${Number(t.run_count || 0)} 次${t.last_status ? ` · 上次${t.last_status === "ok" ? "成功" : "失败"}` : ""}</div>
      <div class="task-prompt">${esc(t.prompt || "")}</div>
      ${t.last_result ? `<div class="task-result">${esc(t.last_result)}</div>` : ""}
      ${t.last_error ? `<div class="task-error">${esc(t.last_error)}</div>` : ""}
    </div>`;
  }).join("");
}
function syncTaskScheduleUI() {
  const daily = $("task-schedule-kind").value === "daily";
  $("task-time").hidden = !daily;
  $("task-minutes").hidden = daily;
}
function resetTaskForm() {
  state.taskEditing = null;
  $("task-name").value = "";
  $("task-prompt").value = "";
  $("task-msg").textContent = "";
  $("task-form-title").textContent = "新建定时任务";
  $("task-create-btn").textContent = "创建任务";
  $("task-cancel-btn").hidden = true;
  syncTaskScheduleUI();
  renderTasks();
}
async function saveTask() {
  const name = $("task-name").value.trim();
  const prompt = $("task-prompt").value;
  const model = $("task-model").value;
  const kind = $("task-schedule-kind").value;
  if (!name) { toast("请填写任务名称"); return; }
  if (!prompt.trim()) { toast("请填写任务提示词"); return; }
  if (!model) { toast("请选择模型"); return; }
  const schedule = kind === "daily"
    ? { kind: "daily", time: $("task-time").value || "09:00", tz_offset: new Date().getTimezoneOffset() }
    : { kind: "interval", minutes: Number($("task-minutes").value) || 60 };
  const body = { name, prompt, model, schedule, enabled: true };
  const editing = state.taskEditing;
  $("task-create-btn").disabled = true;
  $("task-msg").textContent = "";
  try {
    if (editing) await api("/api/personal/tasks/" + encodeURIComponent(editing), "PUT", body);
    else await api("/api/personal/tasks", "POST", body);
    resetTaskForm();
    await loadTasks();
    toast(editing ? "任务已更新" : "任务已创建");
  } catch (e) { $("task-msg").textContent = (e && e.message) || "保存失败"; }
  finally { $("task-create-btn").disabled = false; }
}
function editTask(id) {
  const t = state.tasks.find((x) => x.id === id);
  if (!t) return;
  state.taskEditing = id;
  $("task-form-title").textContent = "编辑定时任务";
  $("task-create-btn").textContent = "保存修改";
  $("task-cancel-btn").hidden = false;
  $("task-name").value = t.name || "";
  $("task-prompt").value = t.prompt || "";
  populateTaskModels();
  if ([...$("task-model").options].some((o) => o.value === t.model)) $("task-model").value = t.model;
  const s = t.schedule || { kind: "interval", minutes: 60 };
  $("task-schedule-kind").value = s.kind === "daily" ? "daily" : "interval";
  if (s.kind === "daily") $("task-time").value = s.time || "09:00";
  else $("task-minutes").value = s.minutes || 60;
  syncTaskScheduleUI();
  $("task-name").focus();
}
async function toggleTask(id) {
  const t = state.tasks.find((x) => x.id === id);
  if (!t) return;
  try {
    await api("/api/personal/tasks/" + encodeURIComponent(id), "PUT", { enabled: t.enabled === false });
    await loadTasks();
    toast(t.enabled === false ? "任务已启用" : "任务已停用");
  } catch (e) { toast("操作失败：" + ((e && e.message) || "")); }
}
async function deleteTask(id) {
  const t = state.tasks.find((x) => x.id === id);
  if (!t) return;
  const ok = await askConfirm("删除定时任务", `确定删除定时任务「${t.name}」吗？`, "删除");
  if (!ok) return;
  try {
    await api("/api/personal/tasks/" + encodeURIComponent(id), "DELETE");
    if (state.taskEditing === id) resetTaskForm();
    await loadTasks();
    toast("任务已删除");
  } catch (e) { toast("删除失败：" + ((e && e.message) || "")); }
}
async function runTaskNow(id) {
  const btn = document.querySelector(`[data-task-action="run"][data-id="${id}"]`);
  if (btn) { btn.disabled = true; btn.textContent = "运行中…"; }
  try {
    const r = await api("/api/personal/tasks/" + encodeURIComponent(id) + "/run", "POST");
    toast(r.ok ? "任务已运行" : "任务运行失败：" + (r.error || ""));
  } catch (e) { toast("运行失败：" + ((e && e.message) || "")); }
  await loadTasks();
}

/* ==========================================================================
   备份与恢复（ZIP）
   ========================================================================== */
function fileToBase64(file) {
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result || "").replace(/^data:[^,]*,/, ""));
    r.onerror = () => reject(new Error("读取文件失败"));
    r.readAsDataURL(file);
  });
}
async function exportBackup() {
  const msg = $("backup-msg");
  if (msg) msg.textContent = "正在生成备份…";
  try {
    const resp = await fetch("/api/personal/backup/export");
    if (!resp.ok) {
      let text = "HTTP " + resp.status;
      try { const d = await resp.json(); text = (d.error && d.error.message) || text; } catch { /* ignore */ }
      throw new Error(text);
    }
    const blob = await resp.blob();
    downloadBlob(blob, `ferriocto-backup-${new Date().toISOString().slice(0, 10)}.zip`);
    if (msg) msg.textContent = `已导出备份（${prettySize(blob.size)}）`;
    toast("备份已导出");
  } catch (e) { if (msg) msg.textContent = "导出失败：" + ((e && e.message) || ""); }
}
async function refreshLocalStores() {
  await Promise.allSettled([
    loadMemory(), loadSlashCommands(), loadModes(), loadExperts(), loadTasks(), loadKnowledge(), loadSkills(),
  ]);
}
async function importBackup(file) {
  if (!file) return;
  const msg = $("backup-msg");
  const ok = await askConfirm(
    "恢复备份",
    "将用备份中的同名文件覆盖本机数据（记忆、快捷命令、专家、定时任务、知识库文档与技能），不会删除备份中没有的数据。确定继续吗？",
    "恢复"
  );
  if (!ok) { $("backup-import-file").value = ""; return; }
  if (msg) msg.textContent = "正在恢复…";
  try {
    const zip_base64 = await fileToBase64(file);
    const r = await api("/api/personal/backup/import", "POST", { zip_base64 });
    if (msg) msg.textContent = `已恢复 ${r.restored || 0} 个文件${r.skipped && r.skipped.length ? `，跳过 ${r.skipped.length} 个未知条目` : ""}`;
    toast("备份已恢复");
    await refreshLocalStores();
  } catch (e) {
    if (msg) msg.textContent = "恢复失败：" + ((e && e.message) || "");
  } finally { $("backup-import-file").value = ""; }
}

/* ==========================================================================
   会话分享
   ========================================================================== */
function shareBuildMarkdown(s) {
  const lines = [`# ${s.title || "新对话"}`, "", `> 模型：${modelLabel(s.model || state.model) || "未选择"} · 导出时间：${new Date().toLocaleString()}`, ""];
  s.messages.forEach((m) => {
    if (m.role === "user") {
      lines.push("## 你", "");
      if (m.files && m.files.length) lines.push(`附件：${m.files.map((f) => f.name).join("、")}`, "");
      lines.push(m.content || "", "");
    } else if (m.content) {
      lines.push("## FerriOcto", "", m.content, "");
    }
  });
  return lines.join("\n");
}
function shareBuildPlain(s) {
  return s.messages.filter((m) => m.content).map((m) => `${m.role === "user" ? "你" : "FerriOcto"}：\n${m.content}`).join("\n\n");
}
function shareBuildHtml(s) {
  const rows = s.messages.filter((m) => m.content).map((m) =>
    `<section class="m ${m.role === "user" ? "user" : "assistant"}"><h3>${m.role === "user" ? "你" : "FerriOcto"}</h3><pre>${esc(m.content)}</pre></section>`
  ).join("\n");
  return `<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>${esc(s.title || "会话")}</title><style>body{font-family:system-ui,-apple-system,"Microsoft YaHei",sans-serif;max-width:820px;margin:32px auto;padding:0 16px;line-height:1.6;color:#111827}h1{font-size:22px}.meta{color:#6b7280;font-size:13px;margin-bottom:20px}.m{margin:16px 0;padding:12px 14px;border-radius:10px;background:#f7f8fa}.m.user{background:#eef2ff}.m h3{font-size:12px;color:#6b7280;margin:0 0 6px}pre{white-space:pre-wrap;word-break:break-word;font-family:inherit;margin:0}</style></head><body><h1>${esc(s.title || "会话")}</h1><div class="meta">模型：${esc(modelLabel(s.model || state.model) || "未选择")} · 导出时间：${esc(new Date().toLocaleString())}</div>${rows}</body></html>`;
}
function openShareModal() {
  const s = currentSession();
  if (!s.messages.length) { toast("当前会话还没有内容"); return; }
  $("share-preview").value = shareBuildPlain(s);
  $("share-modal").hidden = false;
}
function closeShareModal() { $("share-modal").hidden = true; }
async function copyShareText() {
  const s = currentSession();
  const text = shareBuildPlain(s);
  try {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      await navigator.clipboard.writeText(text);
    } else {
      const ta = $("share-preview");
      ta.focus(); ta.select();
      if (!document.execCommand("copy")) throw new Error("copy unsupported");
    }
    toast("已复制会话纯文本");
  } catch {
    const ta = $("share-preview");
    ta.focus(); ta.select();
    toast("请按 Ctrl+C 复制选中的文本");
  }
}
function downloadShare(kind) {
  const s = currentSession();
  const safe = (s.title || "chat").replace(/[\\/:*?"<>|]/g, "_").slice(0, 40);
  const date = new Date().toISOString().slice(0, 10);
  if (kind === "md") {
    downloadBlob(new Blob([shareBuildMarkdown(s)], { type: "text/markdown;charset=utf-8" }), `${safe}-${date}.md`);
  } else if (kind === "html") {
    downloadBlob(new Blob([shareBuildHtml(s)], { type: "text/html;charset=utf-8" }), `${safe}-${date}.html`);
  } else {
    const data = {
      title: s.title, model: s.model || state.model, exportedAt: new Date().toISOString(),
      messages: s.messages.map((m) => ({
        role: m.role, content: m.content, ts: m.ts || null, model: m.model || null, files: m.files || undefined,
      })),
    };
    downloadBlob(new Blob([JSON.stringify(data, null, 2)], { type: "application/json;charset=utf-8" }), `${safe}-${date}.json`);
  }
  toast("文件已生成");
}

/* ==========================================================================
   本机 Ollama 探测
   ========================================================================== */
async function detectOllama() {
  const box = $("ollama-result");
  if (!box) return;
  box.hidden = false;
  box.textContent = "正在探测 127.0.0.1:11434…";
  try {
    const d = await api("/api/personal/ollama/detect");
    const models = Array.isArray(d.models) ? d.models : [];
    state.ollamaDetect = { base_url: d.base_url, models };
    if (!models.length) {
      setHtml(box, `<div>已连接本机 Ollama（<code>${esc(d.base_url)}</code>），但还没有已下载的模型。先在终端运行 <code>ollama pull llama3.1</code> 等命令后再试。</div>`);
      return;
    }
    box.innerHTML = `<div>已检测到本机 Ollama（<code>${esc(d.base_url)}</code>），共 ${models.length} 个模型：</div>
      <div class="ollama-models">${models.map((m) => `<span class="chip">${esc(m.name || m.id)}</span>`).join("")}</div>
      <div><button class="btn primary small" id="ollama-save-btn" type="button">保存为「ollama」接口并使用</button></div>`;
    $("ollama-save-btn").addEventListener("click", saveOllamaProvider);
  } catch (e) {
    box.textContent = "探测失败：" + ((e && e.message) || "");
  }
}
async function saveOllamaProvider() {
  const d = state.ollamaDetect;
  if (!d || !d.models.length) return;
  try {
    await api("/api/personal/providers", "POST", {
      name: "ollama", kind: "openai", base_url: d.base_url, api_key: "ollama",
      models: d.models.map((m) => m.id || m.name),
    });
    $("ollama-result").innerHTML = '<div>已保存接口 <code>ollama</code>，可在模型选择器的第三方模型分组中使用。</div>';
    await loadModels();
    renderProviderList();
    toast("已添加本机 Ollama 接口");
  } catch (e) {
    $("ollama-result").innerHTML = `<div class="hint err">保存失败：${esc((e && e.message) || "")}</div>`;
  }
}

/* ==========================================================================
   技能市场 / 专家市场（/api/personal/market/*）
   ========================================================================== */
const SKILL_SECTIONS = ["recommended", "hot", "featured", "newest", "trending", "paid"];
const SKILL_SECTION_LABELS = { recommended: "推荐", hot: "热门", featured: "精选", newest: "最新", trending: "上升", paid: "付费" };
const EXPERT_SECTIONS = ["recommended", "hot", "featured", "newest", "trending", "paid"];
const EXPERT_SECTION_LABELS = { recommended: "推荐", hot: "热门", featured: "精选", newest: "最新", trending: "上升", paid: "付费" };
/* 团队组合模板：随版本内置，离线可用；成员 slug 均为已存在的内置专家 slug，
   保证断网时也能通过既有安装接口补装。recommend_reasons 第三项冷启动为「暂无数据」。 */
const TEAM_TEMPLATES = [
  {
    slug: "code-review-team", name: "代码审查团", type: "expert_team",
    scenarios: ["tech", "code-review"], priority: 100,
    description: "架构师把控设计、审查员逐行审阅、测试员补齐用例，覆盖从设计到交付的质量闭环。",
    members: [
      { slug: "builtin-prompt-engineer", name: "架构师", role: "设计评审", source: "builtin", icon: "🧩" },
      { slug: "builtin-code-reviewer", name: "审查员", role: "代码审查", source: "builtin", icon: "🔍" },
      { slug: "builtin-data-analyst", name: "测试员", role: "质量测试", source: "builtin", icon: "📊" },
    ],
    recommend_reasons: ["适用：技术研发 / 代码审查", "成员覆盖 设计 / 审查 / 测试", "暂无数据"],
  },
  {
    slug: "content-creation-team", name: "内容创作团", type: "expert_team",
    scenarios: ["content-creation", "marketing"], priority: 90,
    description: "策划拆解需求、撰稿产出正文、双语教练润色校对，一条龙完成内容与文案交付。",
    members: [
      { slug: "builtin-prompt-engineer", name: "策划", role: "需求拆解", source: "builtin", icon: "🧩" },
      { slug: "builtin-weekly-report", name: "撰稿", role: "内容撰写", source: "builtin", icon: "📝" },
      { slug: "builtin-english-coach", name: "校对", role: "双语润色", source: "builtin", icon: "🗣️" },
    ],
    recommend_reasons: ["适用：内容创作 / 市场营销", "成员覆盖 策划 / 撰写 / 润色", "暂无数据"],
  },
  {
    slug: "data-analysis-team", name: "数据分析团", type: "expert_team",
    scenarios: ["finance", "tech"], priority: 80,
    description: "先把问题拆成可验证的分析路径，再由数据顾问定义指标口径，最后汇总成重点清晰的结论报告。",
    members: [
      { slug: "builtin-prompt-engineer", name: "分析师", role: "需求拆解", source: "builtin", icon: "🧩" },
      { slug: "builtin-data-analyst", name: "数据顾问", role: "指标与计算", source: "builtin", icon: "📊" },
      { slug: "builtin-weekly-report", name: "报告员", role: "结论呈现", source: "builtin", icon: "📝" },
    ],
    recommend_reasons: ["适用：金融财务 / 技术研发", "成员覆盖 拆解 / 分析 / 呈现", "暂无数据"],
  },
];
const OFFICIAL_SKILL_ORIGIN = "https://api.skillhub.cn";
const OFFICIAL_EXPERT_ORIGIN = "https://octop.cloud";
const EXPERT_SCENES = {
  "": "全部场景", "content-creation": "内容创作", "academic": "学术科研", "education": "教育培训",
  "tech": "技术研发", "finance": "金融财务", "hr": "人力资源", "healthcare": "医疗健康",
  "design": "设计创意", "ecommerce": "电商运营", "legal": "法律合规", "lifestyle": "生活方式",
  "marketing": "市场营销", "media": "媒体传播", "mysticism": "玄学命理",
};

function fmtCount(n) {
  const num = Number(n) || 0;
  if (num >= 100000000) return (num / 100000000).toFixed(1).replace(/\.0$/, "") + " 亿";
  if (num >= 10000) return (num / 10000).toFixed(1).replace(/\.0$/, "") + " 万";
  return String(num);
}
function pickLocalizedText(v) {
  if (v == null) return "";
  if (typeof v === "string") return v;
  if (typeof v === "object") return String(v.zh || v.en || "");
  return String(v);
}
function expertIconEmoji(name) {
  const map = {
    code: "💻", terminal: "💻", "book-open": "📚", book: "📚", "message-square": "💬", "message-circle": "💬",
    chat: "💬", server: "🗄️", database: "🗄️", "hard-drive": "🗄️", "pen-tool": "🎨", palette: "🎨",
    briefcase: "💼", building: "💼", "graduation-cap": "🎓", school: "🎓", "heart-pulse": "🩺",
    stethoscope: "🩺", scale: "⚖️", gavel: "⚖️", globe: "🌍", map: "🌍", chart: "📊",
    "bar-chart": "📊", sparkles: "✨", wand: "✨", compass: "🧭", "shopping-cart": "🛒",
    megaphone: "📣", newspaper: "📰", heart: "💖", camera: "📷", music: "🎵", plane: "🧳",
  };
  return map[String(name || "")] || "🎭";
}

/* ---------- 技能市场 ---------- */
function applySkillTab() {
  const tab = state.skillTab === "market" ? "market" : "mine";
  const mine = $("skill-pane-mine");
  const marketPane = $("skill-pane-market");
  if (!mine || !marketPane) return;
  mine.hidden = tab !== "mine";
  marketPane.hidden = tab !== "market";
  $("skill-tab-mine").classList.toggle("active", tab === "mine");
  $("skill-tab-market").classList.toggle("active", tab === "market");
  $("skill-tab-mine").setAttribute("aria-selected", tab === "mine" ? "true" : "false");
  $("skill-tab-market").setAttribute("aria-selected", tab === "market" ? "true" : "false");
  if (tab === "market") {
    if (!state.skillMarket.loaded && !state.skillMarket.loading) loadSkillMarket();
    else renderSkillMarket();
  }
}
async function loadSkillMarket(force = false) {
  const m = state.skillMarket;
  if (m.loading) return;
  if (m.loaded && !force) { renderSkillMarket(); return; }
  m.loading = true;
  m.warning = "";
  renderSkillMarket();
  try {
    const params = new URLSearchParams();
    const q = m.q.trim();
    if (q) params.set("q", q);
    else params.set("section", SKILL_SECTIONS.includes(m.section) ? m.section : "recommended");
    params.set("limit", "40");
    const d = await api("/api/personal/market/skills?" + params.toString());
    m.skills = Array.isArray(d.skills) ? d.skills : [];
    m.mode = d.mode || "";
    m.source = d.source || "";
    m.origin = d.origin || "";
    m.warning = d.warning || "";
    m.loaded = true;
  } catch (e) {
    m.skills = [];
    m.loaded = true;
    m.warning = "读取技能市场失败：" + ((e && e.message) || e);
  } finally {
    m.loading = false;
    renderSkillMarket();
  }
}
function renderSkillMarket() {
  const box = $("skill-market-list");
  if (!box) return;
  const m = state.skillMarket;
  const msg = $("skill-market-msg");
  if (msg) {
    if (m.loading) { msg.textContent = "正在读取技能市场…"; msg.className = "hint inline"; }
    else if (m.warning) { msg.textContent = m.warning; msg.className = "hint inline warn"; }
    else {
      const head = m.q.trim()
        ? `搜索「${m.q.trim()}」：${m.skills.length} 个结果`
        : `${SKILL_SECTION_LABELS[m.section] || "推荐"}榜单：${m.skills.length} 个技能`;
      const official = String(m.origin || "").replace(/\/+$/, "") === OFFICIAL_SKILL_ORIGIN;
      const src = m.source === "remote" ? (official ? `官方源 ${m.origin}` : `自定义源 ${m.origin}`) : "内置精选（离线可用）";
      msg.textContent = `${head} · ${src}`;
      msg.className = "hint inline";
    }
  }
  const tabs = $("skill-market-tabs");
  if (tabs) tabs.querySelectorAll("[data-skill-section]").forEach((b) => {
    b.classList.toggle("active", !m.q.trim() && b.dataset.skillSection === m.section);
  });
  if (!m.skills.length) {
    const text = m.loading ? "正在读取技能市场…" : (m.q.trim() ? "没有找到匹配的技能，换个关键词试试" : "暂无技能");
    setHtml(box, `<div class="mk-empty">${esc(text)}</div>`);
    return;
  }
  setHtml(box, m.skills.map((s) => {
    const icon = String(s.icon || "");
    const iconHtml = /^https?:\/\//i.test(icon)
      ? `<img src="${esc(icon)}" alt="" loading="lazy" data-fallback="emoji" /><span class="mk-emoji" style="display:none">🧩</span>`
      : `<span class="mk-emoji">${esc(icon || "🧩")}</span>`;
    const meta = [s.publisher, s.version ? "v" + s.version : ""].filter(Boolean).join(" · ");
    const busy = m.installing === s.slug;
    return `<div class="mk-card">
      <div class="mk-head">
        <div class="mk-icon">${iconHtml}</div>
        <div class="mk-title">
          <div class="mk-name">${esc(s.name || s.slug)}</div>
          <div class="mk-sub">${esc(meta || s.slug)}</div>
        </div>
        ${s.installed ? '<span class="mk-badge">已安装</span>' : ""}
      </div>
      <p class="mk-desc">${esc(s.summary || s.description || "（暂无描述）")}</p>
      <div class="mk-foot">
        ${s.category ? `<span class="msg-tag">${esc(s.category)}</span>` : ""}
        ${Number(s.downloads) > 0 ? `<span class="msg-tag">↓ ${esc(fmtCount(s.downloads))}</span>` : ""}
        <button class="btn ${s.installed ? "ghost" : "primary"} small mk-action" type="button" data-skill-install="${esc(s.slug)}" ${busy ? "disabled" : ""}>${busy ? "安装中…" : (s.installed ? "重新安装" : "安装")}</button>
      </div>
    </div>`;
  }).join(""));
}
async function installSkillFromMarket(slug) {
  const m = state.skillMarket;
  if (!slug || m.installing) return;
  const item = m.skills.find((s) => s.slug === slug);
  let overwrite = false;
  if (item && item.installed) {
    const ok = await askConfirm("重新安装技能", `将重新下载「${item.name || slug}」并覆盖本机同名技能，是否继续？`, "覆盖安装");
    if (!ok) return;
    overwrite = true;
  }
  m.installing = slug;
  renderSkillMarket();
  try {
    let r;
    try {
      r = await api("/api/personal/market/skills/install", "POST", { slug, overwrite });
    } catch (err) {
      if (err.code === "SKILL_ALREADY_EXISTS" && !overwrite) {
        m.installing = "";
        renderSkillMarket();
        const ok = await askConfirm("覆盖同名技能", `本机已存在同名技能（${slug}），是否覆盖？原技能目录将被替换。`, "覆盖安装");
        if (!ok) return;
        m.installing = slug;
        renderSkillMarket();
        r = await api("/api/personal/market/skills/install", "POST", { slug, overwrite: true });
      } else {
        throw err;
      }
    }
    if (item) item.installed = true;
    await loadSkills();
    const name = (r.imported && r.imported[0] && (r.imported[0].name || r.imported[0].slug)) || (item && (item.name || item.slug)) || slug;
    toast(`技能「${name}」已安装，可在「我的技能」中查看与启停`);
  } catch (err) {
    toast("安装失败：" + ((err && err.message) || err));
  } finally {
    m.installing = "";
    renderSkillMarket();
  }
}

/* ---------- 本地推荐评分（纯函数，零网络；对话正文不出本机） ----------
   硬约束：本区块函数体内不得出现任何网络调用（请求封装 / 浏览器取数均禁止）。
   理由文案只输出命中的关键词 / 技能名 / 任务类型标签，绝不拼接消息正文。 */
const EXPERT_CONTEXT_DICT = [
  "代码审查", "代码", "审查", "评审", "重构", "调试", "性能", "安全", "单元测试", "测试", "用例",
  "写文档", "文档", "周报", "文案", "撰写", "翻译", "口语", "英语", "规划", "计划", "行程", "方案",
  "数据分析", "数据", "分析", "指标", "提示词", "架构", "设计", "运维", "接口", "算法", "SQL", "bug",
];
const TASK_TYPE_LABELS = { write: "内容撰写", review: "代码审查", test: "质量测试", translate: "翻译", plan: "规划" };
const EXPERT_W = { topic: 10, skill: 8, task: 12, local: 15, inUse: 22 };

function expertMsgText(m) {
  const c = m && m.content;
  if (typeof c === "string") return c;
  if (Array.isArray(c)) return c.map((p) => (p && (p.text || p.content)) || "").join(" ");
  return "";
}
function expertHaystack(it) {
  if (!it) return "";
  const ex = it.task_examples;
  const parts = [
    it.name, it.label, pickLocalizedText(it.label), it.description, pickLocalizedText(it.description),
    it.scene, it.sub_scene, pickLocalizedText(it.content),
    Array.isArray(ex) ? ex.map((x) => pickLocalizedText(x)).join(" ") : (ex ? String(ex) : ""),
  ];
  return parts.filter(Boolean).map((x) => String(x).toLowerCase()).join(" ");
}

/* -> string[]：仅关键词，不含正文。优先领域词表命中，英文标识次之；
   整段中文无命中时才用双字片段兜底，避免把句子拼进理由。 */
function extractContextKeywords(messages, maxMsgs = 6, maxKeys = 8) {
  if (!Array.isArray(messages)) return [];
  const recent = messages.filter((m) => m && m.role === "user").slice(-maxMsgs);
  const found = [];
  const add = (k) => { const s = String(k || "").trim(); if (s && found.indexOf(s) === -1) found.push(s); };
  for (const m of recent) {
    const text = expertMsgText(m).toLowerCase();
    if (!text) continue;
    let hit = false;
    for (const kw of EXPERT_CONTEXT_DICT) {
      if (text.indexOf(kw.toLowerCase()) !== -1) { add(kw); hit = true; }
    }
    const en = text.match(/[a-z][a-z0-9+#._-]{2,}/g) || [];
    en.forEach((w) => { add(w); hit = true; });
    if (!hit) {
      const cjk = text.match(/[\u4e00-\u9fa5]{2,}/g) || [];
      for (const run of cjk) {
        for (let i = 0; i + 2 <= run.length && found.length < maxKeys; i++) add(run.slice(i, i + 2));
      }
    }
  }
  return found.slice(0, maxKeys);
}

/* -> "write"|"review"|"test"|"translate"|"plan"|"" */
function detectTaskType(keywords) {
  const ks = (Array.isArray(keywords) ? keywords : []).map((k) => String(k).toLowerCase());
  const has = (arr) => arr.some((k) => ks.some((x) => x.indexOf(k) !== -1));
  if (has(["审查", "review", "评审"])) return "review";
  if (has(["测试", "test", "用例"])) return "test";
  if (has(["翻译", "translate", "口语", "英语"])) return "translate";
  if (has(["规划", "计划", "行程", "方案", "plan"])) return "plan";
  if (has(["写文档", "文档", "周报", "文案", "撰写", "write", "doc"])) return "write";
  return "";
}

/* -> Candidate[]。本地专家先入（去重时优先保留），市场条目后入。 */
function scoreExpertCandidates({ keywords, enabledSkillSlugs, taskType, localExperts, marketItems, inUseExpertId } = {}) {
  const kws = (Array.isArray(keywords) ? keywords : []).filter(Boolean).map((k) => String(k));
  const skills = (Array.isArray(enabledSkillSlugs) ? enabledSkillSlugs : [])
    .map((s) => (s && typeof s === "object" ? (s.slug || s.id) : s)).filter(Boolean).map(String);
  const locals = Array.isArray(localExperts) ? localExperts : [];
  const markets = Array.isArray(marketItems) ? marketItems : [];
  const results = [];
  const seen = Object.create(null);

  const consider = (item, isLocal) => {
    if (!item) return;
    const key = String(item.id || item.slug || "");
    if (!key || seen[key]) return;
    seen[key] = true;
    const hay = expertHaystack(item);
    const hitKw = kws.filter((k) => hay.indexOf(k.toLowerCase()) !== -1);
    const itemSkills = Array.isArray(item.skill_slugs) ? item.skill_slugs.map(String) : [];
    const hitSkills = skills.filter((s) => itemSkills.indexOf(s) !== -1);
    const reasons = [];
    let score = 0;
    if (hitKw.length) {
      score += hitKw.length * EXPERT_W.topic;
      reasons.push(`匹配当前话题：${hitKw.slice(0, 3).join("、")}`);
    }
    if (hitSkills.length) {
      score += hitSkills.length * EXPERT_W.skill;
      reasons.push(`与你启用的『${hitSkills.slice(0, 3).join("、")}』技能相关`);
    }
    if (taskType && TASK_TYPE_LABELS[taskType]) {
      const tagHit = hay.indexOf(TASK_TYPE_LABELS[taskType].toLowerCase()) !== -1
        || (taskType === "review" && /审查|review|评审/.test(hay))
        || (taskType === "test" && /测试|test|用例/.test(hay))
        || (taskType === "translate" && /翻译|translate|英语|口语/.test(hay))
        || (taskType === "plan" && /规划|计划|方案|行程|plan/.test(hay))
        || (taskType === "write" && /文档|周报|文案|撰写|write|doc/.test(hay));
      if (tagHit) {
        score += EXPERT_W.task;
        reasons.push(`适合任务类型：${TASK_TYPE_LABELS[taskType]}`);
      }
    }
    const installed = isLocal || !!item.installed || !!item.installed_id;
    if (isLocal) score += EXPERT_W.local;
    const inUse = !!inUseExpertId && String(item.id || item.slug) === String(inUseExpertId);
    if (inUse) { score -= EXPERT_W.inUse; reasons.push("使用中"); }
    if (score <= 0) return;
    results.push({
      slug: item.slug || item.id || key,
      id: item.id || item.slug || "",
      key,
      name: pickLocalizedText(item.label) || item.name || key,
      icon: item.icon || "🎭",
      source: isLocal ? "local" : "market",
      itemSource: item.source || (isLocal ? "local" : "market"),
      installed,
      inUse,
      reason: reasons,
      score,
      item,
    });
  };

  locals.forEach((e) => consider(e, true));
  markets.forEach((it) => consider(it, false));
  return results;
}

/* -> top3：使用中降权 → 本地优先 → 分数降序，按 id||slug 全局去重。 */
function rankAndDedupe(candidates) {
  const seen = Object.create(null);
  const list = (Array.isArray(candidates) ? candidates : []).filter((c) => {
    if (!c || !c.key) return false;
    if (seen[c.key]) return false;
    seen[c.key] = true;
    return true;
  });
  list.sort((a, b) => {
    if (!!a.inUse !== !!b.inUse) return a.inUse ? 1 : -1;
    const al = a.source === "local" ? 0 : 1;
    const bl = b.source === "local" ? 0 : 1;
    if (al !== bl) return al - bl;
    return (b.score || 0) - (a.score || 0);
  });
  return list.slice(0, 3);
}

/* 团队模板：场景匹配 + 成员互补性 + 历史成功率（冷启动中性分，第三项固定「暂无数据」）。 */
function scoreTeamTemplates({ scene, keywords } = {}) {
  const kws = (Array.isArray(keywords) ? keywords : []).map(String).filter(Boolean);
  return (Array.isArray(TEAM_TEMPLATES) ? TEAM_TEMPLATES : []).map((t) => {
    const reasons = Array.isArray(t.recommend_reasons) ? t.recommend_reasons.slice() : [];
    let score = Number(t.priority) || 0;
    const scenarios = (t.scenarios || []).map(String);
    const sceneHit = scene && scenarios.some((s) => s === scene || s.toLowerCase() === String(scene).toLowerCase());
    if (sceneHit) { score += 30; reasons[0] = `适用：${scenarios.join(" / ")}`; }
    const kwHit = kws.filter((k) => scenarios.some((s) => String(s).toLowerCase().indexOf(k.toLowerCase()) !== -1 || k.toLowerCase().indexOf(String(s).toLowerCase()) !== -1));
    if (kwHit.length) score += kwHit.length * 6;
    const roles = (t.members || []).map((m) => m.role).filter(Boolean);
    if (roles.length && new Set(roles).size >= 2) {
      score += new Set(roles).size * 4;
      reasons[1] = `成员覆盖 ${roles.join(" / ")}`;
    }
    reasons[2] = "暂无数据";
    return Object.assign({}, t, { score, reasons });
  }).sort((a, b) => b.score - a.score);
}

/* 依据当前会话上下文重算推荐位（纯本地，零网络）。 */
function recomputeExpertRecommendation() {
  const r = state.expertRecommend;
  const kws = extractContextKeywords(state.messages);
  if (!kws.length) { r.items = []; return r.items; }
  const skills = (Array.isArray(state.skills) ? state.skills : [])
    .filter((s) => s && s.enabled).map((s) => s.slug).filter(Boolean);
  const candidates = scoreExpertCandidates({
    keywords: kws,
    enabledSkillSlugs: skills,
    taskType: detectTaskType(kws),
    localExperts: state.experts,
    marketItems: state.expertMarket.items,
    inUseExpertId: state.expertId,
  });
  r.items = rankAndDedupe(candidates);
  return r.items;
}

/* ---------- 专家市场 ---------- */
function applyExpertTab() {
  const tab = state.expertTab === "market" ? "market" : "mine";
  const mine = $("expert-pane-mine");
  const marketPane = $("expert-pane-market");
  if (!mine || !marketPane) return;
  mine.hidden = tab !== "mine";
  marketPane.hidden = tab !== "market";
  $("expert-tab-mine").classList.toggle("active", tab === "mine");
  $("expert-tab-market").classList.toggle("active", tab === "market");
  $("expert-tab-mine").setAttribute("aria-selected", tab === "mine" ? "true" : "false");
  $("expert-tab-market").setAttribute("aria-selected", tab === "market" ? "true" : "false");
  if (tab === "market") {
    if (!state.expertMarket.loaded && !state.expertMarket.loading) loadExpertMarket();
    else renderExpertMarket();
  }
}
/* 后端 T0 并行开发中：section_items/sections/catalog 可能暂缺。
   缺字段时用全量 m.items 按同一分组规则本地兜底，不报错。 */
function localExpertSectionItems(items, section) {
  const arr = Array.isArray(items) ? items.slice() : [];
  if (section === "featured" || section === "recommended") return arr.filter((it) => it && it.source === "builtin");
  if (section === "paid") return [];
  if (section === "newest" || section === "hot" || section === "trending") {
    return arr.sort((a, b) => String((b && b.updated_at) || "").localeCompare(String((a && a.updated_at) || "")));
  }
  return arr;
}
async function loadExpertMarket(force = false) {
  const m = state.expertMarket;
  if (m.loading) return;
  if (m.loaded && !force) { renderExpertMarket(); return; }
  m.loading = true;
  m.warning = "";
  renderExpertMarket();
  try {
    const params = new URLSearchParams();
    if (m.q.trim()) params.set("q", m.q.trim());
    if (m.scene) params.set("scene", m.scene);
    params.set("section", EXPERT_SECTIONS.indexOf(m.section) !== -1 ? m.section : "recommended");
    const d = await api("/api/personal/market/experts" + (params.toString() ? "?" + params.toString() : ""));
    m.items = Array.isArray(d.items) ? d.items : [];
    m.catalog = Array.isArray(d.catalog) ? d.catalog.slice() : m.items.slice();
    m.sectionItems = Array.isArray(d.section_items) ? d.section_items : localExpertSectionItems(m.items, m.section);
    m.sections = (d.sections && typeof d.sections === "object") ? d.sections : {};
    if (typeof d.section === "string" && EXPERT_SECTIONS.indexOf(d.section) !== -1) m.section = d.section;
    m.source = d.source || "builtin";
    m.origin = d.origin || "";
    m.warning = d.warning || "";
    m.loaded = true;
  } catch (e) {
    m.items = [];
    m.catalog = [];
    m.sectionItems = [];
    m.sections = {};
    m.loaded = true;
    m.warning = "读取专家市场失败：" + ((e && e.message) || e);
  } finally {
    m.loading = false;
    recomputeExpertRecommendation();
    renderExpertMarket();
  }
}
function expertMarketIconHtml(it) {
  const emoji = it.icon || expertIconEmoji(it.icon_name);
  if (/^https?:\/\//i.test(String(it.icon_url || ""))) {
    return `<img src="${esc(it.icon_url)}" alt="" loading="lazy" data-fallback="emoji" /><span class="mk-emoji" style="display:none">${esc(emoji)}</span>`;
  }
  return `<span class="mk-emoji">${esc(emoji)}</span>`;
}
function expertSourceBadge(it) {
  const s = String((it && it.source) || "");
  if (s === "builtin") return '<span class="mk-badge src-builtin">内置精选</span>';
  if (s === "local") return '<span class="mk-badge src-local">本地</span>';
  if (s === "market") return '<span class="mk-badge src-market">来自市场</span>';
  return "";
}
function expertCardHtml(it, opts = {}) {
  const slug = it.slug || it.id || "";
  if (!slug) return "";
  const m = state.expertMarket;
  const busy = m.installing === slug;
  const name = pickLocalizedText(it.label) || it.name || slug;
  const desc = pickLocalizedText(it.description) || "";
  const scene = EXPERT_SCENES[it.scene] || it.scene || "其他";
  const skillCount = Number(it.skill_count) || 0;
  const reasonHtml = (Array.isArray(opts.reasons) && opts.reasons.length)
    ? `<div class="rec-reason">${opts.reasons.map((r) => `<span>${esc(r)}</span>`).join("")}</div>` : "";
  const action = opts.use
    ? `<button class="btn primary small mk-action" type="button" data-expert-use="${esc(it.id || slug)}">选用</button>`
    : `<button class="btn ${it.installed ? "ghost" : "primary"} small mk-action" type="button" data-expert-install="${esc(slug)}" ${busy ? "disabled" : ""}>${busy ? "安装中…" : (it.installed ? "重新安装" : "安装")}</button>`;
  return `<div class="${opts.rec ? "mk-card rec-card" : "mk-card"}">
    <div class="mk-head">
      <div class="mk-icon">${expertMarketIconHtml(it)}</div>
      <div class="mk-title">
        <div class="mk-name">${esc(name)}${opts.inUse ? ' <span class="msg-tag">使用中</span>' : ""}</div>
        <div class="mk-sub">${esc(scene)}${it.source === "builtin" ? " · 内置" : ""}</div>
      </div>
      ${expertSourceBadge(it)}
      ${it.installed && !opts.rec ? '<span class="mk-badge">已安装</span>' : ""}
    </div>
    ${reasonHtml}
    <p class="mk-desc">${esc(desc || "（暂无简介）")}</p>
    <div class="mk-foot">
      <span class="msg-tag">${esc(scene)}</span>
      ${skillCount > 0 ? `<span class="msg-tag">${skillCount} 个技能</span>` : ""}
      <button class="btn ghost small" type="button" data-expert-detail="${esc(slug)}">详情</button>
      ${action}
    </div>
  </div>`;
}
function renderExpertMarket() {
  const box = $("expert-market-list");
  if (!box) return;
  const m = state.expertMarket;
  const tabs = $("expert-market-tabs");
  if (tabs) tabs.querySelectorAll("[data-expert-section]").forEach((b) => {
    b.classList.toggle("active", !m.q.trim() && b.dataset.expertSection === m.section);
  });
  const msg = $("expert-market-msg");
  if (msg) {
    if (m.loading) { msg.textContent = "正在读取专家市场…"; msg.className = "hint inline"; }
    else if (m.warning) { msg.textContent = m.warning; msg.className = "hint inline warn"; }
    else {
      const official = String(m.origin || "").replace(/\/+$/, "") === OFFICIAL_EXPERT_ORIGIN;
      const src = m.source === "remote"
        ? `${official ? "官方目录" : "自定义目录"} ${m.origin} + 内置精选`
        : "内置精选（离线可用）";
      const label = EXPERT_SECTION_LABELS[m.section] || "推荐";
      const secCount = (Array.isArray(m.sectionItems) ? m.sectionItems : m.items).length;
      msg.textContent = m.q.trim()
        ? `搜索「${m.q.trim()}」：${m.items.length} 个结果 · ${src}`
        : `${label} · 共 ${m.items.length} 个专家（本区 ${secCount}） · ${src}`;
      msg.className = "hint inline";
    }
  }

  // recommended 分区：有上下文用本地评分 top3 覆盖；无上下文回退内置精选（二选一，不重复渲染）。
  if (m.section === "recommended" && !m.q.trim() && !m.scene && !m.loading) {
    const recs = recomputeExpertRecommendation();
    if (recs.length) {
      setHtml(box, recs.map((c) => {
        const it = c.item || { slug: c.slug, id: c.id, label: c.name, icon: c.icon, source: c.itemSource, skill_count: 0 };
        return expertCardHtml(it, { rec: true, reasons: c.reason, inUse: c.inUse, use: c.source === "local" });
      }).join(""));
      return;
    }
  }

  let items = Array.isArray(m.sectionItems) ? m.sectionItems.slice() : localExpertSectionItems(m.items, m.section);
  if (m.q.trim() || m.scene) items = m.items.slice(); // 搜索 / 场景跨分区汇总
  const offlineDegraded = !!m.warning && !m.q.trim() && m.section !== "recommended" && m.section !== "featured";
  if (!items.length) {
    const text = m.loading ? "正在读取专家市场…"
      : offlineDegraded ? "市场暂时不可用"
      : m.section === "paid" ? "付费专区即将上线，敬请期待"
      : (m.q.trim() ? "没有匹配的专家" : "该分区暂无专家");
    setHtml(box, `<div class="mk-empty">${esc(text)}</div>`);
    return;
  }
  setHtml(box, items.map((it) => expertCardHtml(it)).join(""));
}
/* 详情：只读目录缓存（items / catalog），按 slug||id 取条目，绝不发起 /{id} 请求。
   sub_scene / quick_prompts / task_examples 等上游缺失字段有则展示、无则省略；提示词展示摘要。 */
function openExpertDetail(slug) {
  if (!slug) return;
  const m = state.expertMarket;
  const pool = (Array.isArray(m.items) ? m.items : []).concat(Array.isArray(m.catalog) ? m.catalog : []);
  const it = pool.find((x) => x && (x.slug || x.id) === slug) || null;
  const body = $("expert-detail-body");
  const modal = $("expert-detail-modal");
  if (!body || !modal) return;
  if (!it) {
    setHtml(body, '<p class="hint">未找到该专家的市场条目。</p>');
  } else {
    const name = pickLocalizedText(it.label) || it.name || slug;
    const scene = EXPERT_SCENES[it.scene] || it.scene || "其他";
    const subScene = it.sub_scene ? (EXPERT_SCENES[it.sub_scene] || it.sub_scene) : "";
    const srcLabel = it.source === "builtin" ? "内置精选" : it.source === "market" ? "来自市场" : (it.source || "");
    const skills = Array.isArray(it.skill_slugs) && it.skill_slugs.length
      ? it.skill_slugs.map((s) => `<span class="msg-tag">${esc(s)}</span>`).join("") : "";
    const prompt = String(pickLocalizedText(it.system_prompt) || pickLocalizedText(it.content) || "");
    const summary = prompt.length > 420 ? prompt.slice(0, 420) + "…（完整提示词安装后可在「我的专家」查看）" : prompt;
    const tasks = (Array.isArray(it.task_examples) && it.task_examples.length)
      ? `<div class="expert-detail-section"><div class="setting-title">任务示例</div><ul>${it.task_examples.map((t) => `<li>${esc(pickLocalizedText(t))}</li>`).join("")}</ul></div>` : "";
    const quick = (Array.isArray(it.quick_prompts) && it.quick_prompts.length)
      ? `<div class="expert-detail-section"><div class="setting-title">快捷提示词</div><ul>${it.quick_prompts.map((p) => `<li>${esc(pickLocalizedText(p && (p.title || p.label || p)))}${p && p.prompt ? `：${esc(pickLocalizedText(p.prompt))}` : ""}</li>`).join("")}</ul></div>` : "";
    setHtml(body, `
      <div class="expert-detail-head">
        <div class="mk-icon">${expertMarketIconHtml(it)}</div>
        <div>
          <div class="expert-detail-name">${esc(name)}</div>
          <div class="expert-detail-meta">${esc(scene)}${subScene ? " · " + esc(subScene) : ""}${srcLabel ? " · " + esc(srcLabel) : ""}${it.version ? " · v" + esc(it.version) : ""}</div>
        </div>
      </div>
      <p class="expert-detail-desc">${esc(pickLocalizedText(it.description) || "（暂无简介）")}</p>
      ${it.content ? `<div class="expert-detail-section"><div class="setting-title">能力说明</div><p>${esc(pickLocalizedText(it.content))}</p></div>` : ""}
      ${skills ? `<div class="expert-detail-section"><div class="setting-title">绑定技能</div><div class="expert-detail-tags">${skills}</div></div>` : ""}
      ${summary ? `<div class="expert-detail-section"><div class="setting-title">系统提示词摘要</div><pre class="expert-detail-prompt">${esc(summary)}</pre></div>` : ""}
      ${tasks}${quick}
      ${it.updated_at ? `<div class="expert-detail-foot">更新时间：${esc(it.updated_at)}</div>` : ""}
    `);
  }
  modal.hidden = false;
  applySquircle(modal.querySelector(".modal"));
}
function closeExpertDetail() { const m = $("expert-detail-modal"); if (m) m.hidden = true; }
function useRecommendedExpert(id) {
  if (!id) return;
  state.expertId = id;
  const s = (typeof currentSession === "function") ? currentSession() : null;
  if (s) s.expertId = id;
  if (typeof updateExpertUI === "function") updateExpertUI();
  showView("chat");
  toast("已选择专家：" + (currentExpert() ? currentExpert().name : ""));
  recomputeExpertRecommendation();
  renderExpertMarket();
}
async function installExpertFromMarket(slug) {
  const m = state.expertMarket;
  if (!slug || m.installing) return;
  const item = m.items.find((it) => (it.slug || it.id) === slug);
  if (item && item.installed) {
    const ok = await askConfirm("重新安装专家", `将重新安装「${pickLocalizedText(item.label) || slug}」并更新本地专家提示词，是否继续？`, "重新安装");
    if (!ok) return;
  }
  m.installing = slug;
  renderExpertMarket();
  try {
    const r = await api(`/api/personal/market/experts/${encodeURIComponent(slug)}/install`, "POST");
    if (item) item.installed = true;
    await loadExperts();
    const name = (r.expert && r.expert.name) || (item && pickLocalizedText(item.label)) || slug;
    toast(`已${r.updated ? "更新" : "安装"}专家：${name}`);
  } catch (e) {
    toast("安装失败：" + ((e && e.message) || e));
  } finally {
    m.installing = "";
    recomputeExpertRecommendation();
    renderExpertMarket();
  }
}

/* ---------- 市场源设置 ---------- */
async function openMarketSource() {
  try {
    const d = await api("/api/personal/market/settings");
    state.marketSource = d;
    $("ms-skill").value = (d.settings && d.settings.skill_origin) || "";
    $("ms-portal").value = (d.settings && d.settings.portal_origin) || "";
    $("ms-download").value = (d.settings && d.settings.download_origin) || "";
    $("ms-connector").value = (d.settings && d.settings.connector_origin) || "";
    const env = d.env || {};
    const bits = Object.keys(env)
      .filter((k) => env[k] !== null && env[k] !== undefined)
      .map((k) => `${k}=${env[k] === "" ? "（空）" : env[k]}`);
    $("ms-env").textContent = bits.length ? "当前已设置环境变量：" + bits.join("；") : "";
    $("ms-msg").hidden = true;
    $("ms-msg").textContent = "";
    $("market-source-modal").hidden = false;
    applySquircle($("market-source-modal").querySelector(".modal"));
    loadMarketInstalled();
  } catch (e) {
    toast("读取市场源失败：" + ((e && e.message) || e));
  }
}
function closeMarketSource() { $("market-source-modal").hidden = true; }
async function saveMarketSource(reset = false) {
  const msg = $("ms-msg");
  const btn = $("ms-save-btn");
  btn.disabled = true;
  try {
    const body = reset ? { reset: true } : {
      skill_origin: $("ms-skill").value.trim(),
      portal_origin: $("ms-portal").value.trim(),
      download_origin: $("ms-download").value.trim(),
      connector_origin: $("ms-connector").value.trim(),
    };
    const d = await api("/api/personal/market/settings", "PUT", body);
    state.marketSource = d;
    closeMarketSource();
    state.skillMarket.loaded = false;
    state.expertMarket.loaded = false;
    state.connectors.market.loaded = false;
    if (state.view === "skills" && state.skillTab === "market") loadSkillMarket(true);
    if (state.view === "experts" && state.expertTab === "market") loadExpertMarket(true);
    if (state.view === "connectors" && state.connectors.tab === "market") loadConnMarket(true);
    if (state.view === "knowledge" && state.knowledge.tab === "market") {
      state.knowledge.market.loaded = false;
      loadKbMarket();
    }
    toast(reset ? "已恢复默认市场源" : "市场源已保存");
  } catch (e) {
    msg.textContent = (e && e.message) || "保存失败";
    msg.hidden = false;
  } finally {
    btn.disabled = false;
  }
}

/* ==========================================================================
   连接器（/api/personal/connectors*）
   ========================================================================== */
const CONN_CAT_FALLBACK = [
  { key: "office", label: "办公" }, { key: "knowledge", label: "知识库" },
  { key: "productivity", label: "效率" }, { key: "media", label: "媒体" },
  { key: "travel", label: "出行" }, { key: "professional", label: "专业服务" },
  { key: "self_hosted", label: "自托管" },
];
const CONN_AUTH_LABELS = { personal_token: "个人令牌", api_key: "API Key", oauth2: "OAuth 授权", imap_app_password: "IMAP 授权码", custom_fields: "自定义字段", auth_code: "授权码", session_cookie: "Cookie", api_credentials: "API 凭据" };
const CONN_MODE_LABELS = { remote: "远程 MCP", gateway: "内置网关", internal: "内置 MCP", stdio: "stdio" };

function connCategories() {
  const base = state.connectors.categories && state.connectors.categories.length
    ? state.connectors.categories
    : CONN_CAT_FALLBACK;
  return [{ key: "all", label: "全部" }].concat(base);
}
function connCatLabel(key) {
  const found = connCategories().find((c) => c.key === key);
  return found ? found.label : key;
}
async function loadConnectors(force = false) {
  const c = state.connectors;
  if (c.loading) return;
  if (c.loaded && !force) { renderConnectors(); return; }
  c.loading = true;
  renderConnectors();
  try {
    const d = await api("/api/personal/connectors?lang=zh");
    c.catalog = Array.isArray(d.catalog) ? d.catalog : [];
    c.custom = Array.isArray(d.custom) ? d.custom : [];
    c.categories = Array.isArray(d.categories) ? d.categories : [];
    c.loaded = true;
    c.msg = "";
  } catch (e) {
    c.msg = "读取连接器失败：" + ((e && e.message) || e);
  } finally {
    c.loading = false;
    renderConnectors();
  }
}
function renderConnCategories() {
  const box = $("conn-cats");
  if (!box) return;
  const c = state.connectors;
  box.innerHTML = connCategories().map((cat) =>
    `<button class="seg-btn${c.cat === cat.key ? " active" : ""}" type="button" data-conn-cat="${esc(cat.key)}">${esc(cat.label)}</button>`).join("");
}

/* ---------- 连接器市场 ---------- */
function applyConnTab() {
  const tab = state.connectors.tab === "market" ? "market" : "mine";
  const mine = $("conn-pane-mine");
  const marketPane = $("conn-pane-market");
  if (!mine || !marketPane) return;
  mine.hidden = tab !== "mine";
  marketPane.hidden = tab !== "market";
  $("conn-tab-mine").classList.toggle("active", tab === "mine");
  $("conn-tab-market").classList.toggle("active", tab === "market");
  $("conn-tab-mine").setAttribute("aria-selected", tab === "mine" ? "true" : "false");
  $("conn-tab-market").setAttribute("aria-selected", tab === "market" ? "true" : "false");
  if (tab === "market") {
    if (!state.connectors.market.loaded && !state.connectors.market.loading) loadConnMarket();
    else renderConnMarket();
  }
}
async function loadConnMarket(force = false) {
  const m = state.connectors.market;
  if (m.loading) return;
  if (m.loaded && !force) { renderConnMarket(); return; }
  m.loading = true;
  m.warning = "";
  renderConnMarket();
  try {
    const d = await api("/api/personal/connectors/market?lang=zh");
    m.items = Array.isArray(d.items) ? d.items : [];
    m.source = d.source || "official";
    m.origin = d.origin || "";
    m.warning = d.warning || "";
    m.remoteCount = Number(d.remote_count) || 0;
    m.installedCount = Number(d.installed_count) || 0;
    m.officialCount = Number(d.official_count) || 0;
    m.loaded = true;
  } catch (e) {
    m.items = [];
    m.warning = "读取连接器市场失败：" + ((e && e.message) || e);
    m.loaded = true;
  } finally {
    m.loading = false;
    renderConnMarket();
  }
}
function renderConnMarketCategories() {
  const box = $("conn-market-cats");
  if (!box) return;
  const m = state.connectors.market;
  box.innerHTML = connCategories().map((cat) =>
    `<button class="seg-btn${m.cat === cat.key ? " active" : ""}" type="button" data-conn-market-cat="${esc(cat.key)}">${esc(cat.label)}</button>`).join("");
}
function connSourceLabel(src) {
  const s = String(src || "").trim();
  if (!s) return "第三方源";
  try {
    const u = new URL(s);
    const path = u.pathname && u.pathname !== "/" ? u.pathname : "";
    return (u.host + path).slice(0, 48);
  } catch (e) {
    return s.slice(0, 48);
  }
}
function connMarketVisible() {
  const m = state.connectors.market;
  const q = m.search.trim().toLowerCase();
  return m.items.filter((it) => {
    if (m.cat !== "all" && it.category !== m.cat) return false;
    if (!q) return true;
    return [it.kind, it.name, it.description, it.auth_kind, it.category, it.market_source].join(" ").toLowerCase().includes(q);
  });
}
function syncConnMarketItem(kind, connector) {
  const m = state.connectors.market;
  if (!connector) return;
  const item = m.items.find((x) => x.kind === kind);
  if (!item) return;
  const keep = { source: item.source, installed: item.installed, official: item.official, market_source: item.market_source };
  Object.assign(item, connector, keep);
}
function renderConnMarket() {
  const m = state.connectors.market;
  renderConnMarketCategories();
  const box = $("conn-market-list");
  if (!box) return;
  const msg = $("conn-market-msg");
  if (msg) {
    if (m.loading) {
      msg.textContent = "正在读取连接器市场…";
      msg.className = "hint inline";
    } else if (m.warning) {
      msg.textContent = m.warning;
      msg.className = "hint inline warn";
    } else {
      const remoteBit = m.remoteCount
        ? `第三方源 ${m.remoteCount} 个${m.origin ? "（" + m.origin + "）" : ""}`
        : "使用官方内置目录（离线可用）";
      msg.textContent = `共 ${m.items.length} 个连接器 · 官方内置 ${m.officialCount} 个 · ${remoteBit}`;
      msg.className = "hint inline";
    }
  }
  const list = connMarketVisible();
  if (!list.length) {
    setHtml(box, `<div class="mk-empty">${m.loading ? "正在读取连接器市场…" : "没有匹配的连接器"}</div>`);
    return;
  }
  setHtml(box, list.map((it) => {
    const kind = it.kind || "";
    const color = /^#[0-9a-fA-F]{3,8}$/.test(String(it.color || "")) ? it.color : "#64748b";
    const initial = String(it.name || kind || "?").trim().slice(0, 1).toUpperCase();
    const fieldCount = (it.credential_fields || []).length;
    const official = it.source === "official";
    const installed = official || !!it.installed;
    const sourceText = official ? "官方内置" : connSourceLabel(it.market_source);
    let status = '<span class="conn-status">未安装</span>';
    if (installed) status = connStatusHtml(it);
    let actions = "";
    if (official) {
      actions = `<button class="btn ghost small mk-action" type="button" data-conn-market-config="${esc(kind)}">配置</button>`;
    } else if (installed) {
      const busyOff = m.uninstalling === kind;
      actions = `<span class="mk-actions"><button class="btn ghost small" type="button" data-conn-market-config="${esc(kind)}">配置</button>
        <button class="btn ghost small" type="button" data-conn-market-uninstall="${esc(kind)}" ${busyOff ? "disabled" : ""}>${busyOff ? "卸载中…" : "卸载"}</button></span>`;
    } else {
      const busy = m.installing === kind;
      actions = `<button class="btn primary small mk-action" type="button" data-conn-market-install="${esc(kind)}" ${busy ? "disabled" : ""}>${busy ? "安装中…" : "安装"}</button>`;
    }
    return `<div class="mk-card">
      <div class="mk-head">
        <div class="mk-icon" style="background:${esc(color)};color:#fff;font-size:15px;font-weight:700">${esc(initial)}</div>
        <div class="mk-title">
          <div class="mk-name">${esc(it.name || kind)}</div>
          <div class="mk-sub">${esc(connCatLabel(it.category))} · ${esc(CONN_AUTH_LABELS[it.auth_kind] || it.auth_kind || "")}</div>
        </div>
        ${official ? '<span class="mk-source">官方</span>' : (installed ? '<span class="mk-badge">已安装</span>' : "")}
      </div>
      <p class="mk-desc">${esc(it.description || "（暂无简介）")}</p>
      <div class="mk-foot">
        <span class="msg-tag">${esc(CONN_MODE_LABELS[it.mcp_mode] || it.mcp_mode || "MCP")}</span>
        ${fieldCount ? `<span class="msg-tag">${fieldCount} 个字段</span>` : '<span class="msg-tag">外部授权</span>'}
        <span class="msg-tag" title="${esc(official ? "官方内置目录" : String(it.market_source || ""))}">${esc(sourceText)}</span>
        ${status}
        ${actions}
      </div>
    </div>`;
  }).join(""));
}
async function installConnMarket(kind) {
  const m = state.connectors.market;
  if (!kind || m.installing) return;
  m.installing = kind;
  renderConnMarket();
  try {
    const r = await api(`/api/personal/connectors/market/${encodeURIComponent(kind)}/install?lang=zh`, "POST");
    await loadConnectors(true);
    await loadConnMarket(true);
    const name = (r.connector && r.connector.name) || kind;
    toast(r.updated ? `已更新连接器：${name}` : `已安装连接器：${name}，可在「我的连接器」中配置`);
  } catch (e) {
    toast("安装失败：" + ((e && e.message) || e));
  } finally {
    m.installing = "";
    renderConnMarket();
  }
}
async function uninstallConnMarket(kind) {
  const m = state.connectors.market;
  if (!kind || m.uninstalling) return;
  const it = m.items.find((x) => x.kind === kind);
  const name = (it && it.name) || kind;
  const ok = await askConfirm("卸载市场连接器", `将卸载「${name}」并移除其本机保存的凭据配置，是否继续？`, "卸载");
  if (!ok) return;
  m.uninstalling = kind;
  renderConnMarket();
  try {
    await api(`/api/personal/connectors/market/${encodeURIComponent(kind)}`, "DELETE");
    await loadConnectors(true);
    await loadConnMarket(true);
    toast(`已卸载连接器：${name}`);
  } catch (e) {
    toast("卸载失败：" + ((e && e.message) || e));
  } finally {
    m.uninstalling = "";
    renderConnMarket();
  }
}
function connVisibleCatalog() {
  const c = state.connectors;
  const q = c.search.trim().toLowerCase();
  return c.catalog.filter((it) => {
    if (c.cat !== "all" && it.category !== c.cat) return false;
    if (!q) return true;
    return [it.kind, it.name, it.description, it.auth_kind].join(" ").toLowerCase().includes(q);
  });
}
function connStatusHtml(it) {
  if (it.enabled) return '<span class="conn-status on">已启用</span>';
  if (it.configured) return '<span class="conn-status set">已配置</span>';
  return '<span class="conn-status">未配置</span>';
}
function renderConnectors() {
  const c = state.connectors;
  renderConnCategories();
  const box = $("conn-list");
  if (box) {
    const msg = $("conn-msg");
    if (msg) {
      const text = c.loading ? "正在读取连接器…" : c.msg;
      msg.textContent = text || "";
      msg.className = "hint inline" + (text && text.startsWith("读取") ? " warn" : "");
    }
    const list = connVisibleCatalog();
    if (!list.length) {
      setHtml(box, `<div class="mk-empty">${c.loading ? "正在读取连接器…" : "没有匹配的连接器"}</div>`);
    } else {
      setHtml(box, list.map((it) => {
        const color = /^#[0-9a-fA-F]{3,8}$/.test(String(it.color || "")) ? it.color : "#64748b";
        const initial = String(it.name || it.kind || "?").trim().slice(0, 1).toUpperCase();
        const fieldCount = (it.credential_fields || []).length;
        return `<button class="conn-card${it.enabled ? " on" : ""}" type="button" data-conn-kind="${esc(it.kind)}">
          <div class="conn-head">
            <span class="conn-logo" style="background:${esc(color)}">${esc(initial)}</span>
            <div style="min-width:0;flex:1">
              <div class="conn-name">${esc(it.name || it.kind)}</div>
              <div class="conn-sub">${esc(connCatLabel(it.category))} · ${esc(CONN_AUTH_LABELS[it.auth_kind] || it.auth_kind || "")}</div>
            </div>
            ${connStatusHtml(it)}
          </div>
          <p class="conn-desc">${esc(it.description || "")}</p>
          <div class="conn-foot">
            <span class="msg-tag">${esc(CONN_MODE_LABELS[it.mcp_mode] || it.mcp_mode || "MCP")}</span>
            ${fieldCount ? `<span class="msg-tag">${fieldCount} 个字段</span>` : '<span class="msg-tag">外部授权</span>'}
            ${it.source === "remote" ? '<span class="msg-tag" title="来自第三方连接器市场">市场</span>' : ""}
          </div>
        </button>`;
      }).join(""));
    }
  }
  renderCustomConnectors();
}
function renderCustomConnectors() {
  const box = $("custom-conn-list");
  if (!box) return;
  const c = state.connectors;
  if ($("custom-conn-count")) $("custom-conn-count").textContent = c.custom.length ? `${c.custom.length} 个` : "";
  if (!c.custom.length) {
    setHtml(box, '<div class="hint">还没有自定义 MCP 连接器。填写上方表单即可添加。</div>');
    return;
  }
  setHtml(box, c.custom.map((it) => {
    const addr = it.transport === "stdio"
      ? [it.command].concat(it.args || []).filter(Boolean).join(" ")
      : (it.url || "");
    return `<div class="conn-custom-item${it.enabled ? "" : " off"}">
      <div class="conn-custom-main">
        <div class="conn-custom-name">${esc(it.name)}
          <span class="msg-tag">${it.transport === "stdio" ? "stdio" : "HTTP"}</span>
          ${it.enabled ? '<span class="msg-tag skill-on">已启用</span>' : '<span class="msg-tag">已停用</span>'}
        </div>
        <div class="conn-custom-meta" title="${esc(addr)}">${esc(addr || "（未填写地址）")}</div>
        ${it.note ? `<div class="conn-custom-meta" style="font-family:inherit;white-space:normal">${esc(it.note)}</div>` : ""}
      </div>
      <div class="conn-custom-actions">
        <button class="btn ghost small" type="button" data-cc-action="toggle" data-id="${esc(it.id)}">${it.enabled ? "停用" : "启用"}</button>
        ${it.transport === "http" ? `<button class="btn ghost small" type="button" data-cc-action="test" data-id="${esc(it.id)}" ${c.testingId === it.id ? "disabled" : ""}>${c.testingId === it.id ? "测试中…" : "测试"}</button>` : ""}
        ${it.transport === "http" ? `<button class="btn ghost small" type="button" data-cc-action="tools" data-id="${esc(it.id)}">工具</button>` : ""}
        <button class="btn ghost small" type="button" data-cc-action="edit" data-id="${esc(it.id)}">编辑</button>
        <button class="btn ghost small" type="button" data-cc-action="delete" data-id="${esc(it.id)}">删除</button>
      </div>
    </div>`;
  }).join(""));
}
function renderCustomFormTransport() {
  const sel = $("cc-transport");
  if (!sel) return;
  const t = sel.value === "stdio" ? "stdio" : "http";
  $("cc-http-fields").hidden = t !== "http";
  $("cc-stdio-fields").hidden = t !== "stdio";
}
function kvToLines(obj) {
  return Object.keys(obj || {}).map((k) => `${k}=${obj[k] == null ? "" : obj[k]}`).join("\n");
}
function linesToKv(text) {
  const out = {};
  for (const raw of String(text || "").split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) continue;
    let idx = line.indexOf("=");
    if (idx <= 0) {
      const m = line.match(/^([A-Za-z0-9_.-]+)\s*:\s*(.*)$/);
      if (!m) continue;
      out[m[1]] = m[2].trim();
      continue;
    }
    const key = line.slice(0, idx).trim();
    const val = line.slice(idx + 1).trim();
    if (key) out[key] = val;
  }
  return out;
}
function resetCustomForm() {
  state.connectors.editing = null;
  ["cc-name", "cc-url", "cc-headers", "cc-command", "cc-args", "cc-env", "cc-note"].forEach((id) => {
    if ($(id)) $(id).value = "";
  });
  $("cc-transport").value = "http";
  $("cc-enabled-cb").checked = true;
  $("custom-conn-title").textContent = "添加自定义 MCP";
  $("cc-save-btn").textContent = "添加连接器";
  $("cc-cancel-btn").hidden = true;
  $("cc-msg").textContent = "";
  renderCustomFormTransport();
}
function editCustomConnector(id) {
  const it = state.connectors.custom.find((x) => x.id === id);
  if (!it) return;
  state.connectors.editing = id;
  $("cc-name").value = it.name || "";
  $("cc-transport").value = it.transport === "stdio" ? "stdio" : "http";
  $("cc-url").value = it.url || "";
  $("cc-headers").value = kvToLines(it.headers);
  $("cc-command").value = it.command || "";
  $("cc-args").value = (it.args || []).join("\n");
  $("cc-env").value = kvToLines(it.env);
  $("cc-note").value = it.note || "";
  $("cc-enabled-cb").checked = it.enabled !== false;
  $("custom-conn-title").textContent = `编辑自定义 MCP · ${it.name}`;
  $("cc-save-btn").textContent = "保存修改";
  $("cc-cancel-btn").hidden = false;
  $("cc-msg").textContent = "";
  renderCustomFormTransport();
  if ($("custom-conn-card") && $("custom-conn-card").scrollIntoView) {
    $("custom-conn-card").scrollIntoView({ behavior: "smooth", block: "start" });
  }
}
async function saveCustomConnector() {
  const transport = $("cc-transport").value === "stdio" ? "stdio" : "http";
  const body = {
    name: $("cc-name").value.trim(),
    transport,
    url: transport === "http" ? $("cc-url").value.trim() : "",
    headers: transport === "http" ? linesToKv($("cc-headers").value) : {},
    command: transport === "stdio" ? $("cc-command").value.trim() : "",
    args: transport === "stdio" ? $("cc-args").value.split(/\r?\n/).map((x) => x.trim()).filter(Boolean) : [],
    env: transport === "stdio" ? linesToKv($("cc-env").value) : {},
    note: $("cc-note").value.trim(),
    enabled: $("cc-enabled-cb").checked,
  };
  if (!body.name) { $("cc-msg").textContent = "请填写名称"; return; }
  if (transport === "http" && !body.url) { $("cc-msg").textContent = "请填写 MCP 地址"; return; }
  if (transport === "stdio" && !body.command) { $("cc-msg").textContent = "请填写启动命令"; return; }
  const editing = state.connectors.editing;
  const btn = $("cc-save-btn");
  btn.disabled = true;
  $("cc-msg").textContent = "";
  try {
    if (editing) await api(`/api/personal/connectors/custom/${encodeURIComponent(editing)}`, "PUT", body);
    else await api("/api/personal/connectors/custom", "POST", body);
    resetCustomForm();
    await loadConnectors(true);
    toast(editing ? "自定义 MCP 已更新" : "自定义 MCP 已添加");
  } catch (e) {
    $("cc-msg").textContent = (e && e.message) || "保存失败";
  } finally {
    btn.disabled = false;
  }
}
async function toggleCustomConnector(id) {
  const it = state.connectors.custom.find((x) => x.id === id);
  if (!it) return;
  const body = {
    name: it.name, transport: it.transport, url: it.url || "", command: it.command || "",
    args: it.args || [], env: it.env || {}, headers: it.headers || {},
    enabled: !it.enabled, note: it.note || "",
  };
  try {
    await api(`/api/personal/connectors/custom/${encodeURIComponent(id)}`, "PUT", body);
    toast(it.enabled ? "自定义 MCP 已停用" : "自定义 MCP 已启用");
    await loadConnectors(true);
  } catch (e) { toast("操作失败：" + ((e && e.message) || e)); }
}
async function testCustomConnector(id) {
  const c = state.connectors;
  if (c.testingId) return;
  c.testingId = id;
  renderCustomConnectors();
  try {
    const r = await api(`/api/personal/connectors/custom/${encodeURIComponent(id)}/test`, "POST");
    c.msg = `MCP 握手成功（HTTP ${r.status || 200}）`;
    toast("连接测试成功：MCP 握手成功");
  } catch (e) {
    c.msg = (e && e.message) || "测试失败";
    toast("测试失败：" + ((e && e.message) || e));
  } finally {
    c.testingId = "";
    renderConnectors();
  }
}
async function deleteCustomConnector(id) {
  const it = state.connectors.custom.find((x) => x.id === id);
  if (!it) return;
  const ok = await askConfirm("删除自定义 MCP", `确定删除「${it.name}」吗？其地址、请求头与环境变量配置将一并移除。`, "删除");
  if (!ok) return;
  try {
    await api(`/api/personal/connectors/custom/${encodeURIComponent(id)}`, "DELETE");
    if (state.connectors.editing === id) resetCustomForm();
    await loadConnectors(true);
    toast("自定义 MCP 已删除");
  } catch (e) { toast("删除失败：" + ((e && e.message) || e)); }
}
async function exportConnectors() {
  try {
    const d = await api("/api/personal/connectors/export");
    const text = JSON.stringify({ mcpServers: d.mcpServers || {} }, null, 2);
    let copied = true;
    try {
      await copyText(text);
    } catch (e) {
      copied = false;
      downloadBlob(new Blob([text], { type: "application/json" }), "ferriocto-mcp-servers.json");
    }
    state.connectors.msg = copied
      ? `已复制 MCP 配置（${d.count || 0} 个自定义服务，含凭据，请妥善保存）`
      : `已下载 MCP 配置文件 ferriocto-mcp-servers.json（${d.count || 0} 个自定义服务，含凭据，请妥善保存）`;
    renderConnectors();
    toast(copied ? "MCP 配置已复制到剪贴板" : "MCP 配置已下载为 ferriocto-mcp-servers.json");
  } catch (e) { toast("导出失败：" + ((e && e.message) || e)); }
}
function connModalError(msg) {
  const el = $("conn-modal-msg");
  if (!el) return;
  el.textContent = msg || "";
  el.hidden = !msg;
}
function openConnModal(kind) {
  const it = state.connectors.catalog.find((x) => x.kind === kind);
  if (!it) return;
  state.connectors.modalKind = kind;
  $("conn-modal-title").textContent = it.name || kind;
  $("conn-modal-desc").textContent = it.description || "";
  $("conn-modal-hint").textContent = it.auth_hint || "";
  $("conn-modal-hint").hidden = !it.auth_hint;
  const links = [];
  const add = (url, label) => {
    if (url && /^https?:\/\//i.test(url) && !links.some((l) => l.url === url)) links.push({ url, label });
  };
  add(it.quick_auth_url, "打开授权页");
  add(it.manual_url, "手动配置说明");
  add(it.guide_url, "使用文档");
  add(it.doc_url, "官方文档");
  $("conn-modal-links").innerHTML = links.map((l) =>
    `<a class="btn ghost small" href="${esc(l.url)}" target="_blank" rel="noreferrer">${esc(l.label)}</a>`).join("");
  $("conn-modal-links").hidden = !links.length;
  const fields = it.credential_fields || [];
  const filled = new Set(it.filled_fields || []);
  if (!fields.length) {
    $("conn-modal-fields").innerHTML = '<p class="hint wide">该连接器为 OAuth 授权或 CLI 配置类型，无需在此填写字段。个人版暂未接入 OAuth 回调与内置网关；如需在本机管理 MCP，可在「自定义 MCP」中添加服务地址与凭据。</p>';
  } else {
    $("conn-modal-fields").innerHTML = fields.map((f) => {
      const has = filled.has(f.key);
      const type = f.field_type === "password" ? "password" : (f.field_type === "url" ? "url" : "text");
      const value = !f.secret && has && it.credentials ? (it.credentials[f.key] || "") : "";
      const ph = f.secret && has ? "已保存，留空保持不变" : (f.placeholder || (f.field_type === "tags" ? "多个值用逗号分隔" : ""));
      const wide = f.field_type === "url" || f.field_type === "tags" ? "wide" : "";
      return `<label class="${wide}">
        ${esc(f.label || f.key)}${f.required ? "" : "（可选）"}${has ? ' <span class="field-filled">已保存</span>' : ""}
        <input class="input" data-conn-field="${esc(f.key)}" type="${type}" value="${esc(value)}" placeholder="${esc(ph)}" autocomplete="off" spellcheck="false" />
        ${f.help ? `<span class="field-help">${esc(f.help)}</span>` : ""}
      </label>`;
    }).join("");
  }
  $("conn-modal-enabled").checked = !!it.enabled;
  $("conn-clear-btn").hidden = !(it.filled_fields || []).length;
  connModalError("");
  $("conn-modal").hidden = false;
}
function closeConnModal() {
  $("conn-modal").hidden = true;
  state.connectors.modalKind = null;
}
async function saveConnModal() {
  const kind = state.connectors.modalKind;
  if (!kind) return;
  const it = state.connectors.catalog.find((x) => x.kind === kind);
  if (!it) return;
  const creds = {};
  $("conn-modal-fields").querySelectorAll("[data-conn-field]").forEach((el) => {
    const val = el.value.trim();
    if (val) creds[el.dataset.connField] = val;
  });
  const enabled = $("conn-modal-enabled").checked || Object.keys(creds).length > 0;
  const body = { enabled, credentials: creds };
  const btn = $("conn-save-btn");
  btn.disabled = true;
  connModalError("");
  try {
    const r = await api(`/api/personal/connectors/${encodeURIComponent(kind)}?lang=zh`, "PUT", body);
    const idx = state.connectors.catalog.findIndex((x) => x.kind === kind);
    if (idx >= 0 && r.connector) state.connectors.catalog[idx] = r.connector;
    if (r.connector) syncConnMarketItem(kind, r.connector);
    closeConnModal();
    renderConnectors();
    if (state.connectors.market.loaded) renderConnMarket();
    toast(enabled ? `已保存并启用「${it.name}」` : `已保存「${it.name}」`);
  } catch (e) {
    connModalError((e && e.message) || "保存失败");
  } finally {
    btn.disabled = false;
  }
}
/* ==========================================================================
   1.8.0：MCP 工具调用 / 已安装市场项目 / 批量操作 / 桌面体验
   ========================================================================== */
let mcpToolState = { id: "", items: [], source: "agents" };

function mcpRpcPath() {
  return mcpToolState.source === "agents"
    ? "/api/personal/mcp/agents"
    : `/api/personal/connectors/custom/${encodeURIComponent(mcpToolState.id)}/rpc`;
}

async function openMcpTools(id) {
  const conn = (state.connectors.custom || []).find((c) => c.id === id);
  mcpToolState.id = id;
  mcpToolState.source = "connector";
  mcpToolState.items = [];
  $("mcp-tool-source").value = "connector";
  $("mcp-tools-title").textContent = `MCP 工具 · ${(conn && conn.name) || id}`;
  $("mcp-tool-name").value = "";
  $("mcp-tool-args").value = "{}";
  $("mcp-tools-result").textContent = "";
  $("mcp-tools-msg").hidden = true;
  $("mcp-tools-modal").hidden = false;
  await loadMcpTools();
}
async function openAgentMcpTools() {
  mcpToolState.id = "";
  mcpToolState.source = "agents";
  mcpToolState.items = [];
  const sel = $("mcp-tool-source");
  if (sel) sel.value = "agents";
  $("mcp-tools-title").textContent = "MCP 工具 · 本地专家";
  $("mcp-tool-name").value = "";
  $("mcp-tool-args").value = JSON.stringify({ message: "你好" }, null, 2);
  $("mcp-tools-result").textContent = "";
  $("mcp-tools-msg").hidden = true;
  $("mcp-tools-modal").hidden = false;
  await loadMcpTools();
}
function closeMcpTools() { $("mcp-tools-modal").hidden = true; }
async function loadMcpTools() {
  const box = $("mcp-tools-list");
  setHtml(box, "读取中…");
  try {
    const d = await api(mcpRpcPath(), "POST", { method: "tools/list" });
    const tools = (d.result && Array.isArray(d.result.tools)) ? d.result.tools : [];
    mcpToolState.items = tools;
    $("mcp-tools-count").textContent = `共 ${tools.length} 个工具`;
    const html = tools.length ? tools.map((t, i) =>
      `<button class="btn ghost small" type="button" data-mcp-tool="${esc(t.name || "")}" title="${esc(t.description || "")}">${esc(t.name || `工具${i + 1}`)}</button>`
    ).join(" ") : '<span class="hint">服务未返回工具（tools/list 为空）</span>';
    if (setHtml(box, html)) {
      box.querySelectorAll("[data-mcp-tool]").forEach((b) => b.addEventListener("click", () => {
        $("mcp-tool-name").value = b.dataset.mcpTool;
        const t = mcpToolState.items.find((x) => x.name === b.dataset.mcpTool);
        if (t && t.inputSchema) $("mcp-tool-args").value = JSON.stringify(t.inputSchema, null, 2);
      }));
    }
  } catch (e) {
    setHtml(box, `读取失败：${esc((e && e.message) || e)}`);
  }
}
async function callMcpTool() {
  const name = $("mcp-tool-name").value.trim();
  if (!name) { toast("请先填写或选择工具名"); return; }
  let args = {};
  try { args = JSON.parse($("mcp-tool-args").value.trim() || "{}"); }
  catch { toast("参数不是合法 JSON"); return; }
  const msg = $("mcp-tools-msg");
  msg.hidden = true;
  try {
    const d = await api(mcpRpcPath(), "POST",
      { method: "tools/call", params: { name, arguments: args } });
    $("mcp-tools-result").textContent = JSON.stringify(d.result, null, 2);
  } catch (e) {
    msg.textContent = `调用失败：${(e && e.message) || e}`;
    msg.hidden = false;
  }
}
async function loadMarketInstalled() {
  const box = $("ms-installed");
  if (!box) return;
  try {
    const d = await api("/api/personal/market/installed");
    $("ms-installed-count").textContent = `共 ${Number(d.total) || 0} 项`;
    const ex = (d.experts || []).map((e) =>
      `<div>专家 · ${esc(e.name || e.slug)}${e.version ? ` v${esc(e.version)}` : ""}${e.update_available ? ` <span class="tag-chip">可更新到 ${esc(e.latest_version)}</span>` : ""}</div>`).join("");
    const sk = (d.skills || []).map((s) => `<div>技能 · ${esc(s.name || s.slug)}</div>`).join("");
    const cn = (d.connectors || []).map((c) =>
      `<div>连接器 · ${esc(c.name || c.kind)}${c.market_source ? `（${esc(c.market_source)}）` : ""}</div>`).join("");
    const kb = (d.knowledge || []).map((k) =>
      `<div>知识库 · ${esc(k.name || k.slug)}（${Number(k.doc_count || 0)} 篇）</div>`).join("");
    setHtml(box, ex + sk + cn + kb || '<span class="hint">还没有从市场安装的项目</span>');
  } catch (e) {
    setHtml(box, `读取失败：${esc((e && e.message) || e)}`);
  }
}
async function importKnowledgeDocs() {
  const k = state.knowledge || {};
  if (!k.activeId) { toast("请先打开一个知识库"); return; }
  const raw = window.prompt('批量导入：粘贴 [{"name":"...","text":"..."}] JSON 数组，或粘贴纯文本（按空行分段）');
  if (raw == null) return;
  let docs = [];
  try {
    const parsed = JSON.parse(raw);
    docs = Array.isArray(parsed) ? parsed : (parsed.docs || []);
  } catch {
    docs = raw.split(/\n\s*\n/).map((t, i) => ({ name: `导入文档 ${i + 1}`, text: t })).filter((d) => d.text.trim());
  }
  if (!docs.length) { toast("没有可导入的文档"); return; }
  try {
    const d = await api(`/api/personal/knowledge/bases/${encodeURIComponent(k.activeId)}/docs/import`, "POST", { docs });
    toast(`已导入 ${d.count} 篇文档${(d.failed && d.failed.length) ? `，失败 ${d.failed.length} 篇` : ""}`);
    await loadKnowledge();
  } catch (e) { toast(`批量导入失败：${(e && e.message) || e}`); }
}
async function bulkSkillState(enabled) {
  try {
    const d = await api("/api/personal/skills/bulk", "POST", { enabled });
    toast(`已${enabled ? "启用" : "停用"} ${d.changed}/${d.total} 个技能`);
    await loadSkills();
  } catch (e) { toast((e && e.message) || "批量操作失败"); }
}
function exportUsageCsv() {
  const u = loadUsage();
  const lines = ["类型,名称,请求数,输入Tokens,输出Tokens,合计Tokens"];
  Object.entries(u.days || {}).sort().forEach(([day, d]) => {
    lines.push(["日期", day, d.requests, d.prompt, d.completion, d.total].join(","));
  });
  Object.entries(u.models || {}).forEach(([model, d]) => {
    lines.push(["模型", `"${String(model).replace(/"/g, '""')}"`, d.requests, d.prompt, d.completion, d.total].join(","));
  });
  const blob = new Blob(["\ufeff" + lines.join("\r\n")], { type: "text/csv;charset=utf-8" });
  const a = document.createElement("a");
  a.href = URL.createObjectURL(blob);
  a.download = "ferriocto-usage.csv";
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 2000);
  toast("已导出用量 CSV");
}

async function clearConnCredentials() {
  const kind = state.connectors.modalKind;
  if (!kind) return;
  const it = state.connectors.catalog.find((x) => x.kind === kind);
  if (!it) return;
  const ok = await askConfirm("清除凭据", `确定清除「${it.name}」已保存的全部凭据吗？该连接器将被停用。`, "清除");
  if (!ok) return;
  const keys = (it.credential_fields || []).map((f) => f.key);
  try {
    const r = await api(`/api/personal/connectors/${encodeURIComponent(kind)}?lang=zh`, "PUT", { enabled: false, clear_fields: keys });
    const idx = state.connectors.catalog.findIndex((x) => x.kind === kind);
    if (idx >= 0 && r.connector) state.connectors.catalog[idx] = r.connector;
    if (r.connector) syncConnMarketItem(kind, r.connector);
    closeConnModal();
    renderConnectors();
    if (state.connectors.market.loaded) renderConnMarket();
    toast("凭据已清除，连接器已停用");
  } catch (e) {
    connModalError((e && e.message) || "清除失败");
  }
}

function bindEvents() {
  // 登录门
  $("login-refresh").addEventListener("click", loadStatus);
  $("login-guest").addEventListener("click", () => doLogin({ guest: true }, "已进入游客模式"));

  // 侧栏
  $("sidebar-toggle").addEventListener("click", () => setCollapsed(!state.settings.sidebarCollapsed));
  $("new-chat").addEventListener("click", newChat);
  $("logout-btn").addEventListener("click", async () => {
    try {
      stopStreaming();
      await api("/api/personal/logout", "POST");
      state.chatScope = null;
      state.messages = [];
      state.credits = null;
      state.creditsAt = 0;
      await loadStatus();
      showView("chat");
      toast("已退出");
    } catch (e) { toast(e.message); }
  });
  $("theme-btn").addEventListener("click", toggleTheme);
  if ($("side-theme-btn")) $("side-theme-btn").addEventListener("click", toggleTheme);
  $("settings-btn").addEventListener("click", openSettings);
  $("side-settings-btn").addEventListener("click", openSettings);
  $("export-chat-btn").addEventListener("click", exportCurrentSession);

  document.querySelectorAll(".side-item").forEach((item) => item.addEventListener("click", () => showView(item.dataset.view)));

  // 会话搜索
  $("session-search").addEventListener("input", (e) => {
    state.search = e.target.value || "";
    $("session-search-clear").hidden = !state.search;
    renderSessionList();
  });
  $("session-search-clear").addEventListener("click", () => {
    state.search = "";
    $("session-search").value = "";
    $("session-search-clear").hidden = true;
    renderSessionList();
    $("session-search").focus();
  });

  // 会话列表
  $("session-list").addEventListener("click", (e) => {
    const act = e.target.closest("[data-act]");
    if (act) {
      e.stopPropagation();
      const id = act.dataset.id;
      if (act.dataset.act === "pin") pinSession(id);
      else if (act.dataset.act === "rename") { state.renamingId = id; renderSessionList(); }
      else if (act.dataset.act === "del") deleteSession(id);
      return;
    }
    const item = e.target.closest("[data-session]");
    if (item && !e.target.closest(".session-rename-input")) switchSession(item.dataset.session);
  });
  $("session-list").addEventListener("dblclick", (e) => {
    const title = e.target.closest(".session-title");
    const item = e.target.closest("[data-session]");
    if (title && item) { state.renamingId = item.dataset.session; renderSessionList(); }
  });
  $("session-list").addEventListener("keydown", (e) => {
    const input = e.target.closest(".session-rename-input");
    if (!input) return;
    if (e.key === "Enter") { e.preventDefault(); commitRename(input.dataset.renameInput, input.value); }
    else if (e.key === "Escape") { e.preventDefault(); state.renamingId = ""; renderSessionList(); }
  });
  $("session-list").addEventListener("focusout", (e) => {
    const input = e.target.closest(".session-rename-input");
    if (!input) return;
    // blur 时保存（若仍处于重命名状态）
    if (state.renamingId === input.dataset.renameInput) commitRename(input.dataset.renameInput, input.value);
  });

  // 消息区
  $("messages").addEventListener("click", (e) => {
    const quick = e.target.closest("[data-quick]");
    if (quick) {
      const q = QUICK_PROMPTS[Number(quick.dataset.quick)];
      if (q) {
        const ta = $("prompt");
        ta.value = q.prompt;
        autoResizePrompt();
        updateCharCount();
        updateComposerState();
        ta.focus();
        ta.setSelectionRange(ta.value.length, ta.value.length);
        showView("chat");
      }
      return;
    }
    const copyCode = e.target.closest(".copy-code");
    if (copyCode) {
      const code = copyCode.closest(".code-block").querySelector("code");
      copyText(code ? code.textContent || "" : "").then(() => {
        copyCode.textContent = "已复制";
        setTimeout(() => { copyCode.textContent = "复制"; }, 1200);
      }).catch(() => toast("复制失败"));
      return;
    }
    const actEl = e.target.closest("[data-act]");
    if (!actEl) return;
    const act = actEl.dataset.act;
    const idx = Number(actEl.dataset.idx);
    const m = state.messages[idx];
    if (act === "copy-msg") {
      if (!m) return;
      copyText(m.content || "").then(() => toast("已复制")).catch(() => toast("复制失败"));
    } else if (act === "regen") {
      regenerateLast();
    } else if (act === "like" || act === "dislike") {
      if (!m) return;
      const want = act === "like" ? "up" : "down";
      m.feedback = m.feedback === want ? undefined : want;
      saveChatStore();
      renderMessages({ keepScroll: true });
    } else if (act === "edit-user") {
      startEditMessage(idx);
    } else if (act === "edit-cancel") {
      cancelEditMessage();
    } else if (act === "edit-save") {
      saveEditMessage(idx);
    }
  });

  // 输入区
  $("prompt").addEventListener("input", () => {
    autoResizePrompt();
    updateCharCount();
    updateComposerState();
    updateSlashPopup();
  });
  $("prompt").addEventListener("keydown", (e) => {
    // IME 组字期间不触发发送
    if (e.isComposing || e.keyCode === 229) return;
    const pop = $("slash-pop");
    if (pop && !pop.hidden) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        moveSlashSelection(e.key === "ArrowDown" ? 1 : -1);
        return;
      }
      if (e.key === "Escape") { e.preventDefault(); hideSlashPopup(); return; }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey && !e.ctrlKey && !e.metaKey)) {
        e.preventDefault();
        applySlashOption(state.slashPopup[state.slashPopupIdx]);
        return;
      }
    }
    const ctrl = e.ctrlKey || e.metaKey;
    const wantSend = state.settings.sendKey === "ctrl" ? (ctrl && e.key === "Enter") : (e.key === "Enter" && !e.shiftKey && !ctrl);
    if (wantSend) { e.preventDefault(); sendMessage(); }
  });
  $("slash-pop").addEventListener("mousedown", (e) => {
    const opt = e.target.closest("[data-slash-idx]");
    if (!opt) return;
    e.preventDefault();
    const item = state.slashPopup[Number(opt.dataset.slashIdx)];
    if (item) applySlashOption(item);
  });
  $("send-btn").addEventListener("click", sendMessage);
  $("stop-btn").addEventListener("click", stopStreaming);
  $("attach-btn").addEventListener("click", () => { if (!sending) $("attach-file").click(); });
  $("mic-btn").addEventListener("click", toggleVoiceInput);
  $("attach-file").addEventListener("change", async (e) => {
    await addFiles(e.target.files);
    e.target.value = "";
    updateComposerState();
  });
  $("attach-row").addEventListener("click", (e) => {
    const b = e.target.closest("[data-remove-file]");
    if (!b) return;
    state.pendingFiles.splice(Number(b.dataset.removeFile), 1);
    renderAttachRow();
    updateComposerState();
  });

  // 拖拽文件
  const viewChat = $("view-chat");
  let dragDepth = 0;
  const hasFiles = (e) => e.dataTransfer && Array.from(e.dataTransfer.types || []).includes("Files");
  viewChat.addEventListener("dragenter", (e) => {
    if (!hasFiles(e) || sending) return;
    e.preventDefault();
    dragDepth++;
    $("drop-mask").hidden = false;
  });
  viewChat.addEventListener("dragover", (e) => {
    if (!hasFiles(e) || sending) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
  });
  viewChat.addEventListener("dragleave", (e) => {
    if (!hasFiles(e)) return;
    dragDepth = Math.max(0, dragDepth - 1);
    if (!dragDepth) $("drop-mask").hidden = true;
  });
  viewChat.addEventListener("drop", async (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    dragDepth = 0;
    $("drop-mask").hidden = true;
    if (sending) { toast("正在生成，请先停止或等待完成"); return; }
    await addFiles(e.dataTransfer.files);
    updateComposerState();
  });

  // 模型选择
  $("model-btn").addEventListener("click", (e) => {
    e.stopPropagation();
    if ($("model-popover").hidden) openModelPopover(); else closeModelPopover();
  });
  // 本对话账号：只改当前会话的绑定，不切换全局登录账号
  if ($("chat-account-btn")) {
    $("chat-account-btn").addEventListener("click", (e) => {
      e.stopPropagation();
      if ($("chat-account-popover").hidden) openChatAccountPopover(); else closeChatAccountPopover();
    });
    $("chat-account-list").addEventListener("click", (e) => {
      const opt = e.target.closest("[data-chat-account]");
      if (!opt) return;
      selectChatAccount(opt.dataset.chatAccount);
    });
    $("chat-account-popover-close").addEventListener("click", closeChatAccountPopover);
  }
  $("model-search").addEventListener("input", renderModelList);
  $("model-list").addEventListener("click", (e) => {
    const reasonBtn = e.target.closest("[data-reasoning-for]");
    if (reasonBtn) {
      e.stopPropagation();
      const value = reasonBtn.dataset.reasoningFor;
      if (state.model !== value) selectModel(value);
      renderReasoningPanel();
      openReasoningPopover($("reasoning-btn"), value);
      return;
    }
    const opt = e.target.closest("[data-model]");
    if (opt) selectModel(opt.dataset.model);
  });
  $("models-refresh").addEventListener("click", async () => { await refreshModelsFromPopover(); });
  $("model-popover-close").addEventListener("click", closeModelPopover);

  // 聊天模式
  bindModePicker();
  bindModeManagement();

  // 思考模式 / 思考强度
  $("reasoning-btn").addEventListener("click", (e) => {
    e.stopPropagation();
    if ($("reasoning-popover").hidden) openReasoningPopover($("reasoning-btn"), state.model);
    else closeReasoningPopover();
  });
  $("reasoning-panel").addEventListener("click", (e) => {
    const value = state.reasoningPanelModel || state.model;
    if (!value) return;
    const modeBtn = e.target.closest("[data-reasoning-mode]");
    if (modeBtn) {
      const mode = modeBtn.dataset.reasoningMode;
      const patch = { mode };
      const rs = reasoningForModel(value);
      if (mode === "enabled" && rs && !rs.effort && rs.cap.defaultEffort) patch.effort = rs.cap.defaultEffort;
      updateReasoningPrefs(value, patch);
      return;
    }
    const effBtn = e.target.closest("[data-reasoning-effort]");
    if (effBtn) { e.stopPropagation(); applyReasoningEffort(value, effBtn.dataset.reasoningEffort); }
  });
  $("reasoning-popover-close").addEventListener("click", closeReasoningPopover);

  // AI 文本处理类型（润色 / 续写 / 改写 / 摘要）
  $("assist-btn").addEventListener("click", (e) => {
    e.stopPropagation();
    if ($("assist-popover").hidden) openAssistPopover(); else closeAssistPopover();
  });
  $("assist-list").addEventListener("click", (e) => {
    const opt = e.target.closest("[data-assist-kind]");
    if (opt) selectAssistKind(opt.dataset.assistKind);
  });
  $("assist-popover-close").addEventListener("click", closeAssistPopover);

  // 上下文占用
  $("ctx-btn").addEventListener("click", (e) => {
    e.stopPropagation();
    if ($("ctx-popover").hidden) openCtxPopover(); else closeCtxPopover();
  });
  // 模型简介右键菜单与思考强度档位
  $("model-list").addEventListener("contextmenu", (e) => {
    const target = e.target.closest("[data-model]");
    if (!target) return;
    e.preventDefault();
    openModelInfoPopover(target.dataset.model, e.clientX + 6, e.clientY + 6);
  });
  $("model-info-panel").addEventListener("click", (e) => {
    if (e.target.closest("#model-info-close")) { e.stopPropagation(); closeModelInfoPopover(); return; }
    const effBtn = e.target.closest("[data-reasoning-effort]");
    if (effBtn) { e.stopPropagation(); applyReasoningEffort(state.modelInfoValue, effBtn.dataset.reasoningEffort); }
  });

  // AI 润色提示词
  $("polish-btn").addEventListener("click", polishPrompt);

  document.addEventListener("click", (e) => {
    if ($("slash-pop") && !$("slash-pop").hidden && !e.target.closest("#slash-pop") && !e.target.closest("#prompt")) {
      hideSlashPopup();
    }
    if ($("expert-popover") && !$("expert-popover").hidden && !e.target.closest("#expert-popover") && !e.target.closest("#expert-btn")) {
      closeExpertPopover();
    }
    if (!$("model-popover").hidden && !e.target.closest("#model-popover") && !e.target.closest("#model-btn")) {
      closeModelPopover();
    }
    // Panels rebuilt during the click detach e.target; use the dispatch path.
    const inPop = (id) => (typeof e.composedPath === "function"
      ? e.composedPath().some((n) => n && n.id === id)
      : !!(e.target.closest && e.target.closest("#" + id)));
    if (!$("reasoning-popover").hidden && !inPop("reasoning-popover") && !e.target.closest("#reasoning-btn") && !e.target.closest("[data-reasoning-for]")) {
      closeReasoningPopover();
    }
    if (!$("assist-popover").hidden && !inPop("assist-popover") && !e.target.closest("#assist-btn")) {
      closeAssistPopover();
    }
    if (!$("ctx-popover").hidden && !inPop("ctx-popover") && !e.target.closest("#ctx-btn")) {
      closeCtxPopover();
    }
    if (!$("chat-account-popover").hidden && !inPop("chat-account-popover") && !e.target.closest("#chat-account-btn")) {
      closeChatAccountPopover();
    }
    if (!$("credits-popover").hidden && !e.target.closest("#credits-popover") && !e.target.closest("#account-trigger")) {
      closeCreditsPopover();
    }
    if ($("model-info-popover") && !$("model-info-popover").hidden && !inPop("model-info-popover")) {
      closeModelInfoPopover();
    }
  });
  window.addEventListener("resize", () => {
    if (!$("credits-popover").hidden) positionCreditsPopover();
  });

  // 账号 & 积分（头像区弹层）
  $("account-trigger").addEventListener("click", (e) => {
    e.stopPropagation();
    if ($("credits-popover").hidden) openCreditsPopover(); else closeCreditsPopover();
  });
  $("credits-btn").addEventListener("click", loadCredits);
  $("credits-close-btn").addEventListener("click", closeCreditsPopover);
  $("credits-manage-btn").addEventListener("click", () => { closeCreditsPopover(); showView("account"); });
  $("acct-export-btn").addEventListener("click", exportAccountFile);
  $("acct-import-btn").addEventListener("click", () => $("acct-import-file").click());
  $("acct-import-file").addEventListener("change", (e) => importAccountFile(e.target.files[0]));

  // 第三方模型
  $("provider-add-btn").addEventListener("click", submitProvider);
  $("p-fetch-models").addEventListener("click", fetchModelsIntoForm);
  $("provider-cancel-btn").addEventListener("click", cancelEditProvider);
  $("providers-refresh").addEventListener("click", async () => { await loadModels(); toast("列表已刷新"); });

  // WorkBuddy 对话转移（入口在「设置 → 功能中心 → WorkBuddy 对话转移」）
  if ($("local-wb-btn")) $("local-wb-btn").addEventListener("click", openWbTransfer);
  $("wb-modal-close").addEventListener("click", closeWbTransfer);
  $("wb-cancel").addEventListener("click", closeWbTransfer);
  $("wb-modal").addEventListener("click", (e) => { if (e.target === $("wb-modal")) closeWbTransfer(); });
  $("wb-refresh").addEventListener("click", loadWbSessions);
  $("wb-search").addEventListener("input", () => {
    state.wbSearch = $("wb-search").value || "";
    renderWbList();
  });
  $("wb-select-all").addEventListener("click", () => {
    wbVisibleSessions().filter(wbImportable).forEach((s) => state.wbSelected.add(s.id));
    renderWbList();
  });
  $("wb-select-none").addEventListener("click", () => {
    state.wbSelected = new Set();
    renderWbList();
  });
  $("wb-list").addEventListener("change", (e) => {
    const cb = e.target.closest("input[data-wb-id]");
    if (!cb) return;
    if (cb.checked) state.wbSelected.add(cb.dataset.wbId);
    else state.wbSelected.delete(cb.dataset.wbId);
    updateWbCount();
  });
  $("wb-import-btn").addEventListener("click", doWbImport);

  // 记忆
  $("memory-save-btn").addEventListener("click", saveMemory);
  $("memory-cancel-btn").addEventListener("click", resetMemoryForm);
  $("memory-enabled").addEventListener("change", (e) => toggleMemoryEnabled(e.target.checked));
  $("memory-list").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-memory-action]");
    if (!btn) return;
    const id = btn.dataset.id;
    if (btn.dataset.memoryAction === "delete") { deleteMemoryItem(id); return; }
    if (btn.dataset.memoryAction === "edit") {
      const item = state.memory.items.find((x) => x.id === id);
      if (!item) return;
      state.memoryEditing = id;
      $("memory-text").value = item.text || "";
      $("memory-tags").value = (item.tags || []).join(", ");
      $("memory-msg").textContent = "";
      renderMemory();
      $("memory-text").focus();
    }
  });

  // 斜杠命令
  $("slash-save-btn").addEventListener("click", saveSlashCommand);
  $("slash-cancel-btn").addEventListener("click", resetSlashForm);
  $("slash-list").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-slash-action]");
    if (!btn) return;
    if (btn.dataset.slashAction === "edit") editSlashCommand(btn.dataset.slug);
    if (btn.dataset.slashAction === "delete") deleteSlashCommand(btn.dataset.slug);
  });

  // 用量统计
  if ($("usage-clear-btn")) $("usage-clear-btn").addEventListener("click", clearUsageStats);
  if ($("usage-export-btn")) $("usage-export-btn").addEventListener("click", exportUsageCsv);
  if ($("skills-enable-all")) $("skills-enable-all").addEventListener("click", () => bulkSkillState(true));
  if ($("skills-disable-all")) $("skills-disable-all").addEventListener("click", () => bulkSkillState(false));
  if ($("kb-doc-import-btn")) $("kb-doc-import-btn").addEventListener("click", importKnowledgeDocs);
  $("mcp-tools-close").addEventListener("click", closeMcpTools);
  $("mcp-tools-cancel").addEventListener("click", closeMcpTools);
  $("mcp-tools-refresh").addEventListener("click", loadMcpTools);
  $("mcp-tools-call").addEventListener("click", callMcpTool);
  $("mcp-tool-source").addEventListener("change", async (e) => {
    mcpToolState.source = e.target.value === "connector" ? "connector" : "agents";
    const sel = $("mcp-tool-source");
    if (mcpToolState.source === "connector") {
      const conn = (state.connectors && state.connectors.custom || []).find((c) => c.transport === "http");
      if (!conn) { toast("请先添加一个 HTTP 类型的自定义连接器"); sel.value = "agents"; mcpToolState.source = "agents"; return; }
      mcpToolState.id = conn.id;
      $("mcp-tools-title").textContent = `MCP 工具 · ${conn.name || conn.id}`;
    } else {
      mcpToolState.id = "";
      $("mcp-tools-title").textContent = "MCP 工具 · 本地专家";
    }
    mcpToolState.items = [];
    $("mcp-tool-name").value = "";
    $("mcp-tools-result").textContent = "";
    await loadMcpTools();
  });
  $("mcp-tools-modal").addEventListener("click", (e) => { if (e.target === $("mcp-tools-modal")) closeMcpTools(); });

  // 本地设置
  $("local-refresh").addEventListener("click", async () => {
    renderLocalInfo();
    try {
      const [pref, caps] = await Promise.all([api("/api/preferences"), api("/api/settings/capabilities")]);
      out("local-output", "偏好设置：\n" + JSON.stringify(pref, null, 2) + "\n\n本机能力：\n" + JSON.stringify(caps, null, 2));
    } catch (e) { out("local-output", "读取失败：" + e.message); }
  });

  // 技能
  $("skill-import-btn").addEventListener("click", openSkillImport);
  $("skill-new-btn").addEventListener("click", openNewSkill);
  $("skills-refresh").addEventListener("click", async () => { await loadSkills(); toast("技能列表已刷新"); });
  $("skill-import-close").addEventListener("click", closeSkillImport);
  $("skill-import-cancel").addEventListener("click", closeSkillImport);
  $("skill-import-confirm").addEventListener("click", () => submitSkillImport($("skill-import-overwrite").checked));
  $("skill-import-file").addEventListener("change", (e) => {
    const f = e.target.files && e.target.files[0];
    $("skill-import-file-name").textContent = f ? `${f.name}（${prettySize(f.size)}）` : "";
    skillImportError("");
    if (f) $("skill-import-url").value = "";
  });
  $("skill-import-url").addEventListener("input", () => {
    if ($("skill-import-url").value.trim()) {
      $("skill-import-file").value = "";
      $("skill-import-file-name").textContent = "";
    }
    skillImportError("");
  });
  $("skill-import-modal").addEventListener("click", (e) => { if (e.target === $("skill-import-modal")) closeSkillImport(); });
  $("skill-modal-close").addEventListener("click", () => { $("skill-modal").hidden = true; });
  $("skill-modal-cancel").addEventListener("click", () => { $("skill-modal").hidden = true; });
  $("skill-modal").addEventListener("click", (e) => { if (e.target === $("skill-modal")) $("skill-modal").hidden = true; });
  $("skill-save-btn").addEventListener("click", saveSkill);
  $("skill-toggle-btn").addEventListener("click", toggleSkillFromModal);
  $("skill-export-btn").addEventListener("click", () => { if (state.skillEdit) exportSkillZip(state.skillEdit.slug); });
  $("skill-delete-btn").addEventListener("click", deleteSkillFromModal);

  // 知识库
  $("knowledge-enabled").addEventListener("change", async (e) => { await setLocalSearchEnabled(e.target.checked); });
  $("kb-create-btn").addEventListener("click", createKnowledgeBase);
  $("kb-list").addEventListener("click", async (e) => {
    const btn = e.target.closest("[data-kb-action]");
    const item = e.target.closest("[data-kb-id]");
    if (!btn || !item) return;
    const id = item.dataset.kbId;
    const base = (state.knowledge.bases || []).find((b) => b.id === id);
    if (!base) return;
    const action = btn.dataset.kbAction;
    if (action === "open") { state.knowledge.activeId = id; state.knowledge.docs = []; renderKnowledge(); loadKnowledgeBase(id); return; }
    if (action === "toggle") {
      try {
        await api("/api/personal/knowledge/bases/" + encodeURIComponent(id), "PATCH", { enabled: base.enabled === false });
        await loadKnowledge();
        toast(base.enabled === false ? "知识库已启用" : "知识库已停用");
      } catch (err) { toast("操作失败：" + ((err && err.message) || "")); }
      return;
    }
    if (action === "delete") {
      const ok = await askConfirm("删除知识库", `确定删除知识库「${base.name}」及其中的 ${base.doc_count || 0} 篇文档吗？`, "删除");
      if (!ok) return;
      try {
        await api("/api/personal/knowledge/bases/" + encodeURIComponent(id), "DELETE");
        if (state.knowledge.activeId === id) { state.knowledge.activeId = ""; state.knowledge.docs = []; }
        await loadKnowledge();
        toast("知识库已删除");
      } catch (err) { toast("删除失败：" + ((err && err.message) || "")); }
    }
  });
  $("kb-doc-add-btn").addEventListener("click", addKnowledgeDoc);
  $("kb-doc-file").addEventListener("change", async (e) => {
    const f = e.target.files && e.target.files[0];
    if (!f) return;
    if (f.size > 2 * 1024 * 1024) { $("kb-msg").textContent = "文件超过 2 MB，请拆分后再上传"; e.target.value = ""; return; }
    try {
      const text = await f.text();
      if (text.includes("\u0000")) { $("kb-msg").textContent = "看起来是二进制文件，仅支持文本文件"; }
      else {
        $("kb-doc-text").value = text;
        if (!$("kb-doc-name").value.trim()) $("kb-doc-name").value = f.name;
        $("kb-msg").textContent = `已读取「${f.name}」（${text.length} 字符），点击「添加到知识库」保存`;
      }
    } catch { $("kb-msg").textContent = "读取文件失败"; }
    e.target.value = "";
  });
  $("kb-docs").addEventListener("click", async (e) => {
    const btn = e.target.closest("[data-kb-doc-del]");
    if (!btn) return;
    const docId = btn.dataset.kbDocDel;
    const id = state.knowledge.activeId;
    if (!id) return;
    const doc = (state.knowledge.docs || []).find((d) => d.id === docId);
    const ok = await askConfirm("删除文档", `确定删除文档「${doc ? doc.name : docId}」吗？`, "删除");
    if (!ok) return;
    try {
      await api(`/api/personal/knowledge/bases/${encodeURIComponent(id)}/docs/${encodeURIComponent(docId)}`, "DELETE");
      await loadKnowledge();
      toast("文档已删除");
    } catch (err) { toast("删除失败：" + ((err && err.message) || "")); }
  });
  $("kb-search-btn").addEventListener("click", searchKnowledgeTest);
  $("kb-search").addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); searchKnowledgeTest(); } });
  // 知识库市场 / WorkBuddy 调用入口
  $("kb-tab-mine").addEventListener("click", () => { state.knowledge.tab = "mine"; applyKbTab(); });
  $("kb-tab-market").addEventListener("click", () => { state.knowledge.tab = "market"; applyKbTab(); });
  $("kb-market-search").addEventListener("input", (e) => { state.knowledge.market.q = e.target.value; renderKbMarket(); });
  $("kb-market-refresh").addEventListener("click", async () => {
    state.knowledge.market.loaded = false;
    await loadKbMarket();
    toast("知识库市场目录已刷新");
  });
  $("kb-market-source-btn").addEventListener("click", () => {
    closeSettings();
    openMarketSource();
    setTimeout(() => applySquircle($("market-source-modal").querySelector(".modal")), 0);
  });
  $("kb-market-list").addEventListener("click", (e) => {
    const b = e.target.closest("[data-kb-market-install]");
    if (b) installKbMarketItem(b.dataset.kbMarketInstall);
  });
  $("kb-call-workbuddy").addEventListener("click", (e) => {
    e.preventDefault();
    const msg = $("kb-call-msg");
    msg.textContent = "正在调用本机 WorkBuddy…";
    // Electron 主进程把 workbuddy:// 交给系统 shell 拉起官方客户端。
    try { window.open("workbuddy://knowledge", "_blank"); } catch { /* shell 已处理 */ }
    setTimeout(() => { msg.textContent = "已请求调用 WorkBuddy；若未启动，请确认本机已注册 workbuddy:// 协议。"; }, 500);
  });
  $("kb-call-workbuddy-help").addEventListener("click", () => {
    $("kb-call-msg").textContent = "入口使用 workbuddy://knowledge 协议；本机需安装 WorkBuddy 并完成协议注册。个人版知识库与官方客户端数据互不改写。";
  });

  // 专家
  $("expert-save-btn").addEventListener("click", saveExpert);
  $("expert-cancel-btn").addEventListener("click", resetExpertForm);
  $("expert-list").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-expert-action]");
    if (!btn) return;
    const { expertAction: action, id } = btn.dataset;
    if (action === "edit") editExpert(id);
    else if (action === "delete") deleteExpert(id);
    else if (action === "export") exportExpert(id);
    else if (action === "use") { state.expertId = id; const s = currentSession(); if (s) s.expertId = id; updateExpertUI(); showView("chat"); toast("已选择专家：" + (currentExpert() ? currentExpert().name : "")); }
  });
  $("expert-templates").addEventListener("click", (e) => {
    const b = e.target.closest("[data-tpl-key]");
    if (b) addTemplateExpert(b.dataset.tplKey);
  });
  $("tpl-tab-general").addEventListener("click", () => { state.expertTplTab = "general"; renderExpertTemplates(); });
  $("tpl-tab-mbti").addEventListener("click", () => { state.expertTplTab = "mbti"; renderExpertTemplates(); });
  $("expert-import-btn").addEventListener("click", () => $("expert-import-file").click());
  $("expert-import-file").addEventListener("change", (e) => {
    const f = e.target.files && e.target.files[0];
    if (f) importExpertFile(f);
  });
  $("expert-btn").addEventListener("click", (e) => {
    e.stopPropagation();
    if ($("expert-popover").hidden) openExpertPopover(); else closeExpertPopover();
  });
  $("expert-pop-close").addEventListener("click", closeExpertPopover);
  $("expert-manage-btn").addEventListener("click", () => { closeExpertPopover(); showView("experts"); });
  $("expert-search").addEventListener("input", renderExpertPopover);
  $("expert-pop-list").addEventListener("click", (e) => {
    const b = e.target.closest("[data-expert-pick]");
    if (b) selectExpert(b.dataset.expertPick);
  });

  // 定时任务
  $("task-create-btn").addEventListener("click", saveTask);
  $("task-cancel-btn").addEventListener("click", resetTaskForm);
  $("tasks-refresh").addEventListener("click", () => { loadModels().then(populateTaskModels); loadTasks(); });
  $("task-schedule-kind").addEventListener("change", syncTaskScheduleUI);
  $("task-model").addEventListener("change", (e) => { state.taskModel = e.target.value; });
  $("task-list").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-task-action]");
    if (!btn) return;
    const { taskAction: action, id } = btn.dataset;
    if (action === "run") runTaskNow(id);
    else if (action === "toggle") toggleTask(id);
    else if (action === "edit") editTask(id);
    else if (action === "delete") deleteTask(id);
  });

  // 技能：我的技能 / 技能市场
  $("skill-tab-mine").addEventListener("click", () => { state.skillTab = "mine"; applySkillTab(); });
  $("skill-tab-market").addEventListener("click", () => { state.skillTab = "market"; applySkillTab(); });
  $("skill-market-refresh").addEventListener("click", async () => { await loadSkillMarket(true); toast("技能市场已刷新"); });
  $("skill-market-search-btn").addEventListener("click", () => {
    state.skillMarket.q = $("skill-market-search").value.trim();
    state.skillMarket.loaded = false;
    loadSkillMarket(true);
  });
  $("skill-market-search").addEventListener("keydown", (e) => {
    if (e.key === "Enter") { e.preventDefault(); $("skill-market-search-btn").click(); }
  });
  $("skill-market-tabs").addEventListener("click", (e) => {
    const b = e.target.closest("[data-skill-section]");
    if (!b) return;
    state.skillMarket.section = b.dataset.skillSection;
    state.skillMarket.q = "";
    $("skill-market-search").value = "";
    state.skillMarket.loaded = false;
    loadSkillMarket(true);
  });
  $("skill-market-list").addEventListener("click", (e) => {
    const b = e.target.closest("[data-skill-install]");
    if (b) installSkillFromMarket(b.dataset.skillInstall);
  });

  // 专家：我的专家 / 专家市场
  $("expert-tab-mine").addEventListener("click", () => { state.expertTab = "mine"; applyExpertTab(); });
  $("expert-tab-market").addEventListener("click", () => { state.expertTab = "market"; applyExpertTab(); });
  $("expert-market-refresh").addEventListener("click", async () => { await loadExpertMarket(true); toast("专家市场已刷新"); });
  $("expert-market-search-btn").addEventListener("click", () => {
    state.expertMarket.q = $("expert-market-search").value.trim();
    state.expertMarket.loaded = false;
    loadExpertMarket(true);
  });
  $("expert-market-search").addEventListener("keydown", (e) => {
    if (e.key === "Enter") { e.preventDefault(); $("expert-market-search-btn").click(); }
  });
  $("expert-market-scene").addEventListener("change", () => {
    state.expertMarket.scene = $("expert-market-scene").value;
    state.expertMarket.loaded = false;
    loadExpertMarket(true);
  });
  if ($("expert-market-tabs")) $("expert-market-tabs").addEventListener("click", (e) => {
    const b = e.target.closest("[data-expert-section]");
    if (!b) return;
    state.expertMarket.section = b.dataset.expertSection;
    state.expertMarket.q = "";
    if ($("expert-market-search")) $("expert-market-search").value = "";
    state.expertMarket.loaded = false;
    loadExpertMarket(true);
  });
  $("expert-market-list").addEventListener("click", (e) => {
    const d = e.target.closest("[data-expert-detail]");
    if (d) { openExpertDetail(d.dataset.expertDetail); return; }
    const u = e.target.closest("[data-expert-use]");
    if (u) { useRecommendedExpert(u.dataset.expertUse); return; }
    const b = e.target.closest("[data-expert-install]");
    if (b) installExpertFromMarket(b.dataset.expertInstall);
  });
  if ($("expert-detail-close")) $("expert-detail-close").addEventListener("click", closeExpertDetail);
  if ($("expert-detail-modal")) $("expert-detail-modal").addEventListener("click", (e) => { if (e.target === $("expert-detail-modal")) closeExpertDetail(); });

  // 市场源设置
  $("skill-market-source-btn").addEventListener("click", openMarketSource);
  $("expert-market-source-btn").addEventListener("click", openMarketSource);
  $("market-source-close").addEventListener("click", closeMarketSource);
  $("ms-cancel-btn").addEventListener("click", closeMarketSource);
  $("ms-save-btn").addEventListener("click", () => saveMarketSource(false));
  $("ms-reset-btn").addEventListener("click", async () => {
    const ok = await askConfirm("恢复默认市场源", "将清除本机保存的市场源设置，恢复使用默认公网源（环境变量仍会生效）。", "恢复默认");
    if (ok) saveMarketSource(true);
  });
  $("market-source-modal").addEventListener("click", (e) => { if (e.target === $("market-source-modal")) closeMarketSource(); });

  // 连接器
  $("conn-tab-mine").addEventListener("click", () => { state.connectors.tab = "mine"; applyConnTab(); });
  $("conn-tab-market").addEventListener("click", () => { state.connectors.tab = "market"; applyConnTab(); });
  $("conn-refresh").addEventListener("click", async () => { await loadConnectors(true); toast("连接器已刷新"); });
  $("conn-market-source-btn").addEventListener("click", openMarketSource);
  $("conn-market-refresh").addEventListener("click", async () => { await Promise.all([loadConnectors(true), loadConnMarket(true)]); toast("连接器市场已刷新"); });
  $("conn-market-search").addEventListener("input", () => {
    state.connectors.market.search = $("conn-market-search").value;
    renderConnMarket();
  });
  $("conn-market-cats").addEventListener("click", (e) => {
    const b = e.target.closest("[data-conn-market-cat]");
    if (!b) return;
    state.connectors.market.cat = b.dataset.connMarketCat;
    renderConnMarket();
  });
  $("conn-market-list").addEventListener("click", (e) => {
    const inst = e.target.closest("[data-conn-market-install]");
    if (inst) { installConnMarket(inst.dataset.connMarketInstall); return; }
    const un = e.target.closest("[data-conn-market-uninstall]");
    if (un) { uninstallConnMarket(un.dataset.connMarketUninstall); return; }
    const cfg = e.target.closest("[data-conn-market-config]");
    if (cfg) openConnModal(cfg.dataset.connMarketConfig);
  });
  $("conn-export-btn").addEventListener("click", exportConnectors);
  $("conn-search").addEventListener("input", () => {
    state.connectors.search = $("conn-search").value;
    renderConnectors();
  });
  $("conn-cats").addEventListener("click", (e) => {
    const b = e.target.closest("[data-conn-cat]");
    if (!b) return;
    state.connectors.cat = b.dataset.connCat;
    renderConnectors();
  });
  $("conn-list").addEventListener("click", (e) => {
    const card = e.target.closest("[data-conn-kind]");
    if (card) openConnModal(card.dataset.connKind);
  });
  $("conn-modal-close").addEventListener("click", closeConnModal);
  $("conn-cancel-btn").addEventListener("click", closeConnModal);
  $("conn-modal").addEventListener("click", (e) => { if (e.target === $("conn-modal")) closeConnModal(); });
  $("conn-save-btn").addEventListener("click", saveConnModal);
  $("conn-clear-btn").addEventListener("click", clearConnCredentials);
  $("cc-transport").addEventListener("change", renderCustomFormTransport);
  $("cc-save-btn").addEventListener("click", saveCustomConnector);
  $("cc-cancel-btn").addEventListener("click", resetCustomForm);
  $("custom-conn-list").addEventListener("click", (e) => {
    const b = e.target.closest("[data-cc-action]");
    if (!b) return;
    const action = b.dataset.ccAction;
    const id = b.dataset.id;
    if (action === "toggle") toggleCustomConnector(id);
    else if (action === "test") testCustomConnector(id);
    else if (action === "tools") openMcpTools(id);
    else if (action === "edit") editCustomConnector(id);
    else if (action === "delete") deleteCustomConnector(id);
  });

  // 备份与恢复
  $("backup-export-btn").addEventListener("click", exportBackup);
  $("backup-import-file").addEventListener("change", (e) => {
    const f = e.target.files && e.target.files[0];
    if (f) importBackup(f);
  });

  // 分享
  $("share-chat-btn").addEventListener("click", openShareModal);
  $("share-close-btn").addEventListener("click", closeShareModal);
  $("share-copy-btn").addEventListener("click", copyShareText);
  $("share-md-btn").addEventListener("click", () => downloadShare("md"));
  $("share-html-btn").addEventListener("click", () => downloadShare("html"));
  $("share-json-btn").addEventListener("click", () => downloadShare("json"));
  $("share-modal").addEventListener("click", (e) => { if (e.target === $("share-modal")) closeShareModal(); });

  // 本机 Ollama 探测
  $("ollama-detect-btn").addEventListener("click", detectOllama);

  // 设置弹窗
  bindSettings();
  bindAgentSettings();
  applyTeamGate();
  applyRuntimeToolsGate();
  $("settings-close").addEventListener("click", closeSettings);
  $("settings-done").addEventListener("click", closeSettings);
  $("settings-modal").addEventListener("click", (e) => { if (e.target === $("settings-modal")) closeSettings(); });
  // 原侧栏「更多功能」并入设置：记忆 / 快捷命令 / 第三方模型 / 账号管理
  (function bindSideMoreGrid() {
    const grid = $("side-more-grid");
    if (!grid) return;
    grid.addEventListener("click", (e) => {
      const btn = e.target.closest("[data-side-view]");
      if (!btn) return;
      closeSettings();
      showView(btn.dataset.sideView);
    });
  })();

  // 全局快捷键
  document.addEventListener("keydown", (e) => {
    const ctrl = e.ctrlKey || e.metaKey;
    if (ctrl && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "n") {
      e.preventDefault(); if (entered()) newChat(); return;
    }
    if (ctrl && e.key === "k") {
      e.preventDefault();
      if (entered()) {
        if (state.settings.sidebarCollapsed) setCollapsed(false);
        $("session-search").focus();
        $("session-search").select();
      }
      return;
    }
    if (ctrl && e.key.toLowerCase() === "b") {
      e.preventDefault(); if (entered()) setCollapsed(!state.settings.sidebarCollapsed); return;
    }
    if (ctrl && e.key === ",") {
      e.preventDefault(); if (entered()) openSettings(); return;
    }
    if (ctrl && e.key === "/") {
      e.preventDefault(); if (entered()) openSettings(); return;
    }
    if (e.key === "Escape") {
      if (!$("mcp-tools-modal").hidden) { closeMcpTools(); return; }
      if (!$("ask-modal").hidden) { resolveAsk(null); return; }
      if (!$("confirm-modal").hidden) { resolveConfirm(false); return; }
      if ($("share-modal") && !$("share-modal").hidden) { closeShareModal(); return; }
      if ($("expert-popover") && !$("expert-popover").hidden) { closeExpertPopover(); return; }
      if (!$("wb-modal").hidden) { if (!state.wbImporting) closeWbTransfer(); return; }
      if ($("conn-modal") && !$("conn-modal").hidden) { closeConnModal(); return; }
      if ($("market-source-modal") && !$("market-source-modal").hidden) { closeMarketSource(); return; }
      if (!$("skill-import-modal").hidden) { closeSkillImport(); return; }
      if (!$("skill-modal").hidden) { $("skill-modal").hidden = true; return; }
      if (!$("settings-modal").hidden) { closeSettings(); return; }
      if ($("slash-pop") && !$("slash-pop").hidden) { hideSlashPopup(); return; }
      if (!$("credits-popover").hidden) { closeCreditsPopover(); return; }
      if ($("model-info-popover") && !$("model-info-popover").hidden) { closeModelInfoPopover(); return; }
      if (!$("reasoning-popover").hidden) { closeReasoningPopover(); return; }
      if (!$("assist-popover").hidden) { closeAssistPopover(); return; }
      if (!$("ctx-popover").hidden) { closeCtxPopover(); return; }
      if (!$("chat-account-popover").hidden) { closeChatAccountPopover(); return; }
      if (!$("model-popover").hidden) { closeModelPopover(); return; }
      if (sending) { stopStreaming(); return; }
    }
  });
}

/* ==========================================================================
   1.16.0 改名迁移：把 octop.* 旧键的数据复制到 ferriocto.* 新键。
   只复制不删除旧键（幂等、可回滚）；任何异常都吞掉，不阻断启动。
   ========================================================================== */
function migrateLocalStorageKeys() {
  try {
    // 普通键：新键不存在且旧键存在时，复制值
    const plain = [
      ["octop.settings.v1", "ferriocto.settings.v1"],
      ["octop.reasoning.v1", "ferriocto.reasoning.v1"],
      ["octop.themepacks.v1", "ferriocto.themepacks.v1"],
    ];
    plain.forEach(([oldKey, newKey]) => {
      if (localStorage.getItem(newKey) === null && localStorage.getItem(oldKey) !== null) {
        localStorage.setItem(newKey, localStorage.getItem(oldKey));
      }
    });
    // 前缀键：迁移所有同前缀项，保留后缀
    const prefixes = [
      ["octop.chat.v1:", "ferriocto.chat.v1:"],
      ["octop.usage.v1:", "ferriocto.usage.v1:"],
    ];
    const keys = Object.keys(localStorage);
    prefixes.forEach(([oldPrefix, newPrefix]) => {
      keys.forEach((oldKey) => {
        if (!oldKey.startsWith(oldPrefix)) return;
        const newKey = newPrefix + oldKey.slice(oldPrefix.length);
        if (localStorage.getItem(newKey) === null && localStorage.getItem(oldKey) !== null) {
          localStorage.setItem(newKey, localStorage.getItem(oldKey));
        }
      });
    });
  } catch (e) {
    // 迁移失败不影响启动；保留旧键，用户数据不丢失
    console.warn("FerriOcto: localStorage 键迁移跳过", e);
  }
}

/* ==========================================================================
   启动
   ========================================================================== */
(async function boot() {
  migrateLocalStorageKeys(); // 1.16.0 改名迁移：先迁移旧 localStorage 键，再读取设置
  state.settings = loadSettings();
  state.reasoning = loadReasoningPrefs();
  applyTheme();
  setCollapsed(state.settings.sidebarCollapsed);
  updateHint();
  updateAssistUI();
  bindEvents();
  loadSlashCommands();
  loadModes();
  loadExperts();
  applySkillTab();
  applyExpertTab();
  applyConnTab();
  renderCustomFormTransport();
  renderThemePacks();
  showView("chat");
  renderAttachRow();
  updateComposerState();
  autoResizePrompt();
  await loadStatus();
  void refreshVoicePlugin();
  void refreshSecurityBadge(); // 当前安全等级徽标始终可见
  // Guarantee one credit account per available chat model, then render badges.
  void autoSyncCreditAccounts();
})();

/* ==========================================================================
   1.9.0 设置功能中心 · 苹果风格超椭圆独立小窗 · 技能迁移 · 提示词增强模型
   1.10.0 模型倍率 / 右键简介 / 思考强度档位 / 知识库市场与 WorkBuddy 调用入口
   ========================================================================== */

// Superellipse (|x|^n + |y|^n = 1) corner path. iOS-style "squircle" corners
// have a continuous curvature transition instead of a circular arc.
function squirclePath(w, h, r, n = 5) {
  const e = 2 / n;
  const p = (x, y) => `${x.toFixed(2)} ${y.toFixed(2)}`;
  const steps = 14;
  const arc = (cx, cy, sx, sy, swap) => {
    const pts = [];
    for (let i = 0; i <= steps; i++) {
      const t = (Math.PI / 2) * (i / steps);
      const c = Math.pow(Math.abs(Math.cos(t)), e) * r;
      const s = Math.pow(Math.abs(Math.sin(t)), e) * r;
      pts.push(swap ? [cx + sx * s, cy + sy * c] : [cx + sx * c, cy + sy * s]);
    }
    return pts;
  };
  const pts = [
    ...arc(w - r, r, 1, -1, false),          // top-right: (w,r) -> (w-r,0)
    [r, 0],
    ...arc(r, r, -1, -1, true),              // top-left: (r,0) -> (0,r)
    [0, h - r],
    ...arc(r, h - r, -1, 1, false),          // bottom-left: (0,h-r) -> (r,h)
    [w - r, h],
    ...arc(w - r, h - r, 1, 1, true),        // bottom-right: (w-r,h) -> (w,h-r)
    [w, r],
  ];
  return `M ${pts.map(([x, y]) => p(x, y)).join(" L ")} Z`;
}

const SQUIRCLE_OBSERVERS = new WeakMap();
function applySquircle(modal) {
  if (!modal) return;
  modal.classList.add("squircle");
  // Modern Chromium supports the CSS corner-shape property natively.
  if (window.CSS && CSS.supports && CSS.supports("corner-shape", "squircle")) return;
  let shell = modal.parentElement && modal.parentElement.classList.contains("squircle-shell")
    ? modal.parentElement : null;
  if (!shell) {
    shell = document.createElement("div");
    shell.className = "squircle-shell";
    const cs = getComputedStyle(modal);
    shell.style.maxWidth = cs.maxWidth && cs.maxWidth !== "none" ? cs.maxWidth : "560px";
    modal.parentNode.insertBefore(shell, modal);
    shell.appendChild(modal);
  }
  let lastW = 0, lastH = 0, scheduled = false;
  const draw = () => {
    const w = modal.offsetWidth, h = modal.offsetHeight;
    if (w < 8 || h < 8) return;
    // Rebuilding the 60+ point path is software-rasterized and expensive. The
    // pop-in animation fires ResizeObserver every frame even though the
    // border-box size never changes — skip those no-op frames, and coalesce
    // genuine resizes into one paint per animation frame.
    if (w === lastW && h === lastH) return;
    lastW = w; lastH = h;
    const r = Math.min(30, Math.min(w, h) / 4);
    modal.style.clipPath = `path('${squirclePath(w, h, r)}')`;
  };
  const scheduleDraw = () => {
    if (scheduled) return;
    scheduled = true;
    requestAnimationFrame(() => { scheduled = false; draw(); });
  };
  scheduleDraw();
  if (!SQUIRCLE_OBSERVERS.has(modal) && window.ResizeObserver) {
    const ro = new ResizeObserver(scheduleDraw);
    ro.observe(modal);
    SQUIRCLE_OBSERVERS.set(modal, ro);
  }
}

const FEATURE_MODALS = {
  "migration": "migration-modal",
  "expertmigration": "transfer-modal",
  "connectormigration": "transfer-modal",
  "prompt-enhance": "prompt-enhance-modal",
  "theme": "theme-window",
  "data": "data-window",
  "backup": "backup-window",
  "usage": "usage-window",
  "localinfo": "localinfo-window",
  "wbtransfer": "wbtransfer-window",
  "ollama": "ollama-window",
  "installed": "installed-window",
  "shortcuts": "shortcuts-window",
  "credit-accounts": "credit-accounts-window",
  "subagents": "subagents-window",
  "teams": "teams-window",
  "agentfiles": "agentfiles-window",
  "workspace": "workspace-window",
  "integrations": "integrations-window",
  "security": "security-window",
  "plugins": "plugins-window",
  "skillpkgs": "skillpkgs-window",
  "expertbind": "expertbind-window",
  "teamjobs": "teamjobs-window",
  "agentsettings": "agentsettings-window",
};
const FEATURE_MOVES = {
  theme: { card: "set-theme-group", body: "theme-window-body", slot: "set-theme-group-slot" },
  data: { card: "set-data-group", body: "data-window-body", slot: "set-data-group-slot" },
  backup: { card: "backup-card", body: "backup-window-body", slot: "backup-card-slot" },
  usage: { card: "usage-card", body: "usage-window-body", slot: "usage-card-slot" },
  localinfo: { card: "local-info-card", body: "localinfo-window-body", slot: "local-info-card-slot" },
  wbtransfer: { card: "wb-transfer-card", body: "wbtransfer-window-body", slot: "wb-transfer-card-slot" },
  ollama: { card: "ollama-card", body: "ollama-window-body", slot: "ollama-card-slot" },
};

function moveFeatureCard(name) {
  const m = FEATURE_MOVES[name];
  if (!m) return;
  const card = $(m.card), body = $(m.body);
  if (card && body && card.parentElement !== body) body.appendChild(card);
}
function restoreFeatureCards() {
  const bodies = new Set(Object.values(FEATURE_MOVES).map((m) => m.body));
  Object.values(FEATURE_MOVES).forEach((m) => {
    const card = $(m.card), slot = $(m.slot);
    // Only cards currently hosted by a feature window need to go back;
    // the hidden slot is an anchor, never a visible container.
    if (card && slot && card.parentElement && bodies.has(card.parentElement.id)) {
      slot.parentNode.insertBefore(card, slot);
    }
  });
}
function openFeatureWindow(id) {
  const mask = typeof id === "string" ? $(id) : id;
  if (!mask) return;
  mask.hidden = false;
  applySquircle(mask.querySelector(".modal"));
}
function closeFeatureWindow(mask) {
  if (!mask) return;
  mask.hidden = true;
  if (mask.id === "integrations-window") stopChannelPolling();
  restoreFeatureCards();
}
function topFeatureWindow() {
  const ids = Object.values(FEATURE_MODALS);
  for (let i = ids.length - 1; i >= 0; i--) {
    const el = $(ids[i]);
    if (el && !el.hidden) return el;
  }
  return null;
}
function closeAllFeatureWindows() {
  const chWin = $("integrations-window");
  if (chWin && !chWin.hidden) stopChannelPolling();
  Object.values(FEATURE_MODALS).forEach((id) => { const el = $(id); if (el) el.hidden = true; });
  restoreFeatureCards();
}

function openFeature(name) {
  closeAllFeatureWindows();
  // #1 团队管理 gate：禁用时拦截 teams/teamjobs 入口（feature-item 同时在 applyTeamGate 中隐藏）
  if ((name === "teams" || name === "teamjobs") && agentSettings().teamsEnabled === false) {
    toast("智能体团队已在「智能体设置」中关闭");
    return;
  }
  if (name === "market-source") { closeSettings(); openMarketSource(); setTimeout(() => applySquircle($("market-source-modal").querySelector(".modal")), 0); return; }
  if (name === "mcp" && agentSettings().runtimeToolsEnabled === false) {
    toast("模型调用运行时工具已在「智能体设置」中关闭");
    return;
  }
  if (name === "mcp") {
    closeSettings();
    // Default to the in-process local-expert gateway; HTTP connectors remain
    // selectable inside the window via the source dropdown.
    openAgentMcpTools();
    setTimeout(() => applySquircle($("mcp-tools-modal").querySelector(".modal")), 0);
    return;
  }
  const id = FEATURE_MODALS[name];
  if (!id) return;
  closeSettings();
  moveFeatureCard(name);
  openFeatureWindow(id);
  if (name === "migration") loadMigrationPreview();
  else if (name === "expertmigration" || name === "connectormigration") loadTransferPreview();
  else if (name === "prompt-enhance") loadPromptEnhanceSettings();
  else if (name === "installed") loadInstalledWindow();
  else if (name === "credit-accounts") loadCreditAccounts();
  else if (name === "subagents") loadSubagentsWindow();
  else if (name === "teams") loadTeamsWindow();
  else if (name === "agentfiles") loadAgentFilesWindow();
  else if (name === "workspace") loadWorkspaceWindow();
  else if (name === "integrations") loadIntegrationsWindow();
  else if (name === "security") loadSecurityWindow();
  else if (name === "plugins") loadPluginsWindow();
  else if (name === "skillpkgs") loadSkillPkgsWindow();
  else if (name === "expertbind") loadExpertBindWindow();
  else if (name === "teamjobs") loadTeamJobsWindow();
  else if (name === "agentsettings") loadAgentSettingsWindow();
  else if (name === "shortcuts") renderShortcutsWindow();
  else if (name === "usage") { try { renderUsageStats(); loadCreditUsage(); } catch { /* ignore */ } }
  else if (name === "localinfo") { try { renderLocalInfo(); } catch { /* ignore */ } }
}

// ───────────────────────── 技能迁移 ─────────────────────────
const migState = { data: null, busy: false };

async function loadMigrationPreview() {
  const box = $("mig-list");
  if (!box) return;
  setHtml(box, "读取中…");
  const msg = $("mig-msg"); msg.hidden = true;
  try {
    const d = await api("/api/personal/migration/workbuddy");
    migState.data = d;
    $("mig-source").textContent = `来源：${d.home || "未检测到"}${d.found ? "" : "（目录不存在）"}`;
    const list = d.skills || [];
    $("mig-skill-count").textContent = `共 ${list.length} 项`;
    setHtml(box, list.length ? list.map((it) => `<div class="mig-row">
      <label><input type="checkbox" class="mig-skill" value="${esc(it.slug)}" ${it.exists ? "" : "checked"} />
        <span class="mig-name">${esc(it.name || it.slug)}</span></label>
      <span class="mig-tag ${it.exists ? "warn" : ""}">${it.exists ? "目标已存在" : "可迁移"}</span>
      <span class="mig-tag">${it.enabled ? "启用" : "停用"}</span>
      <span class="mig-tag">${Number(it.files) || 0} 文件</span>
    </div>`).join("") : '<span class="hint">未检测到 WorkBuddy 技能目录或可迁移技能。</span>');
    const p = d.personalization || {};
    $("mig-personalization-info").innerHTML = `<div class="kv">语言：<strong>${esc(p.locale || "—")}</strong> · 语气风格：<strong>${esc(p.tone_style || "—")}</strong><br />
      自定义提示词：${Number(p.custom_prompt_chars) || 0} 字 · 技能覆盖 ${Object.keys(p.skill_overrides || {}).length} 项 · 已启用插件 ${Object.keys(p.enabled_plugins || {}).length} 项 · 变体模型 ${Object.keys(p.variant_models || {}).length} 项${d.personalization_applied ? '<br /><span class="hint">此前已迁移过官方个性化配置</span>' : ""}</div>`;
  } catch (e) {
    setHtml(box, `读取失败：${esc((e && e.message) || e)}`);
  }
}

async function runMigration() {
  if (migState.busy) return;
  const msg = $("mig-msg");
  const result = $("mig-result");
  migState.busy = true;
  $("mig-run").disabled = true;
  msg.hidden = true;
  result.hidden = false;
  result.textContent = "正在迁移…";
  const slugs = [...document.querySelectorAll(".mig-skill:checked")].map((e) => e.value);
  const applyPrompt = $("mig-apply-prompt").checked;
  try {
    const r = await api("/api/personal/migration/workbuddy", "POST", {
      skills: true,
      personalization: $("mig-personalization").checked,
      overwrite: $("mig-overwrite").checked,
      slugs,
      apply_prompt: applyPrompt,
    });
    const s = r.skills || {};
    const lines = [`技能：迁移 ${s.migrated || 0} · 跳过 ${s.skipped || 0} · 失败 ${s.failed || 0}`,
      `官方个性化配置：${(r.personalization && r.personalization.status) || "skipped"}`];
    (s.items || []).filter((i) => i.status === "failed").forEach((i) => lines.push(`失败：${i.slug} · ${i.reason || ""}`));
    result.textContent = lines.join("\n");
    toast(`迁移完成：${s.migrated || 0} 个技能`);
    if (applyPrompt && r.personalization && r.personalization.status === "migrated") {
      try {
        const p = await api("/api/personal/personalization");
        const custom = String(p.custom_prompt || "").trim();
        const tone = String(p.tone_style || "").trim();
        const a = agentSettings();
        if (custom) {
          // R4 de-dup：老版曾把迁移值 append 到 systemPrompt；剥离后写入 agent.customPrompt，
          // 避免两处重复注入。仅剥离完整命中的那段，不动用户自己写的其余内容。
          const old = String(state.settings.systemPrompt || "").trim();
          if (old && old.indexOf(custom) !== -1) {
            state.settings.systemPrompt = old.split(custom).join("").replace(/\n{3,}/g, "\n\n").trim();
            if ($("set-system")) $("set-system").value = state.settings.systemPrompt;
          }
          if (!a.customPrompt) a.customPrompt = custom;
        }
        if (tone && !a.toneStyle) a.toneStyle = tone;
        a.seeded = true;
        saveSettings();
        toast("已应用 WorkBuddy 官方个性化提示词");
      } catch { /* ignore */ }
    }
    try { await loadSkills(); } catch { /* ignore */ }
    await loadMigrationPreview();
  } catch (e) {
    msg.textContent = "迁移失败：" + ((e && e.message) || e);
    msg.hidden = false;
    result.hidden = true;
  } finally {
    migState.busy = false;
    $("mig-run").disabled = false;
  }
}

// ───────────────────── 专家 / 连接器迁移（共用弹窗） ─────────────────────
// 后端在并行开发，preview/run 的字段可能暂缺：一律按空数组 / 0 兜底。
const tmState = { data: null, busy: false };

function tmCounts(kind, summary, list) {
  const s = summary && typeof summary === "object" ? summary : {};
  const arr = Array.isArray(list) ? list : [];
  const pick = (key, fallback) => (typeof s[key] === "number" ? s[key] : fallback);
  const base = arr.length;
  const dup = pick(kind === "expert" ? "expert_dup" : "connector_dup", arr.filter((it) => it && it.exists).length);
  const fresh = pick(kind === "expert" ? "expert_new" : "connector_new", Math.max(0, base - dup));
  const total = pick(kind === "expert" ? "expert_total" : "connector_total", base);
  return { total, fresh, dup };
}

function tmRenderWarnings(list) {
  const box = $("tm-warnings");
  if (!box) return;
  const arr = Array.isArray(list) ? list.filter((w) => typeof w === "string" && w.trim()) : [];
  if (!arr.length) { box.hidden = true; setHtml(box, ""); return; }
  box.hidden = false;
  setHtml(box, arr.map((w) => `<div class="tm-warn">注意：${esc(w)}</div>`).join(""));
}

function tmRenderExperts(list, summary) {
  const box = $("tm-expert-preview");
  if (!box) return;
  const arr = Array.isArray(list) ? list : [];
  const { total, fresh, dup } = tmCounts("expert", summary, arr);
  const cnt = $("tm-expert-count");
  if (cnt) cnt.textContent = `共 ${total} 项 · 待迁移 ${fresh} · 已存在 ${dup}`;
  if (!arr.length) { setHtml(box, '<span class="hint">未检测到可迁移的自定义专家。</span>'); return; }
  setHtml(box, arr.map((it) => {
    const exists = !!(it && it.exists);
    const src = it && it.source ? `<span class="tm-src">${esc(it.source)}</span>` : "";
    const desc = it && it.description ? `<span class="tm-desc" title="${esc(it.description)}">${esc(it.description)}</span>` : "";
    return `<div class="tm-row">
      <span class="tm-name">${esc((it && (it.name || it.slug)) || "未命名")}</span>
      ${desc}${src}
      <span class="tm-tag ${exists ? "warn" : ""}">${exists ? "已存在" : "待迁移"}</span>
      <span class="tm-tag">${Number(it && it.prompt_chars) || 0} 字提示词</span>
      ${it && it.prompt_truncated ? '<span class="tm-tag warn" title="人格正文超过 8000 字符，导入时会截断">正文已截断</span>' : ""}
      ${it && it.source_version ? `<span class="tm-src">v${esc(it.source_version)}</span>` : ""}
    </div>`;
  }).join(""));
}

function tmRenderConnectors(list, summary) {
  const box = $("tm-connector-preview");
  if (!box) return;
  const arr = Array.isArray(list) ? list : [];
  const { total, fresh, dup } = tmCounts("connector", summary, arr);
  const cnt = $("tm-connector-count");
  if (cnt) cnt.textContent = `共 ${total} 项 · 待迁移 ${fresh} · 已存在 ${dup}`;
  if (!arr.length) { setHtml(box, '<span class="hint">未检测到可迁移的 MCP 连接器。</span>'); return; }
  setHtml(box, arr.map((it) => {
    const exists = !!(it && it.exists);
    const credList = (Array.isArray(it?.credentials_skipped) && it.credentials_skipped.length)
      ? it.credentials_skipped
      : (Array.isArray(it?.credential_headers_skipped) ? it.credential_headers_skipped : []);
    const credTag = credList.length ? `<span class="tm-tag warn" title="敏感凭据不会迁移，迁移后请自行重填：${esc(credList.join(", "))}">${credList.length} 个凭据跳过</span>` : "";
    const desc = it && (it.note || it.transport) ? `<span class="tm-desc" title="${esc(it.note || it.transport)}">${esc(it.note || it.transport)}</span>` : "";
    return `<div class="tm-row">
      <span class="tm-name">${esc((it && it.name) || "未命名")}</span>
      ${desc}
      ${credTag}
      <span class="tm-tag ${exists ? "warn" : ""}">${exists ? "已存在" : "待迁移"}</span>
    </div>`;
  }).join(""));
}

async function loadTransferPreview() {
  const msg = $("tm-msg"); if (msg) msg.hidden = true;
  tmRenderWarnings([]);
  const ebox = $("tm-expert-preview"), cbox = $("tm-connector-preview");
  if (ebox) setHtml(ebox, "读取中…");
  if (cbox) setHtml(cbox, "读取中…");
  try {
    const d = await api("/api/personal/migration/experts-connectors/preview");
    tmState.data = d || {};
    const src = $("tm-source");
    if (src) src.textContent = `来源：${(d && d.home) || "未检测到"}${d && d.found === false ? "（目录不存在）" : ""}`;
    tmRenderExperts(d && d.experts, d && d.summary);
    tmRenderConnectors(d && d.connectors, d && d.summary);
    tmRenderWarnings(d && d.warnings);
  } catch (e) {
    const text = "预览读取失败：" + ((e && e.message) || e);
    if (ebox) setHtml(ebox, esc(text));
    if (cbox) setHtml(cbox, esc(text));
    if (msg) { msg.textContent = text; msg.hidden = false; }
    toast((e && e.message) || text);
  }
}

function tmRenderResult(r) {
  const result = $("tm-result");
  if (!result) return;
  const e = (r && r.experts) || {}, c = (r && r.connectors) || {};
  let html = `<div class="tm-stat">自定义专家：迁移 <b>${Number(e.migrated) || 0}</b> · 跳过 <b>${Number(e.skipped) || 0}</b> · 失败 <b>${Number(e.failed) || 0}</b></div>`;
  html += `<div class="tm-stat">连接器：迁移 <b>${Number(c.migrated) || 0}</b> · 跳过 <b>${Number(c.skipped) || 0}</b> · 失败 <b>${Number(c.failed) || 0}</b></div>`;
  const failed = [...(Array.isArray(e.items) ? e.items : []), ...(Array.isArray(c.items) ? c.items : [])]
    .filter((i) => i && i.status === "failed");
  failed.forEach((i) => { html += `<div class="tm-fail">失败：${esc(i.name || "未命名")} · ${esc(i.reason || "未知原因")}</div>`; });
  html += '<div class="tm-note">连接器迁移后默认关闭（enabled=false），需在个人版手动启用；敏感凭据请重新填写。</div>';
  result.hidden = false;
  setHtml(result, html);
  tmRenderWarnings(r && r.warnings);
}

async function runTransfer() {
  if (tmState.busy) return;
  const msg = $("tm-msg"), result = $("tm-result"), btn = $("tm-run");
  tmState.busy = true;
  if (btn) btn.disabled = true;
  if (msg) msg.hidden = true;
  if (result) { result.hidden = false; setHtml(result, '<div class="tm-running">正在迁移…</div>'); }
  const body = {
    experts: !!($("tm-experts") && $("tm-experts").checked),
    connectors: !!($("tm-connectors") && $("tm-connectors").checked),
    overwrite: !!($("tm-overwrite") && $("tm-overwrite").checked),
  };
  try {
    const r = await api("/api/personal/migration/experts-connectors/run", "POST", body);
    tmRenderResult(r);
    toast("迁移完成");
    // 刷新本机列表（函数缺失时忽略，不影响迁移结果展示）
    try { if (typeof loadExperts === "function") await loadExperts(); } catch { /* ignore */ }
    try { if (typeof loadConnectors === "function") await loadConnectors(); } catch { /* ignore */ }
    // 幂等：执行后自动刷新预览，让「待迁移」归零、已存在项标出
    await loadTransferPreview();
  } catch (e) {
    const text = (e && e.message) || String(e);
    if (msg) { msg.textContent = "迁移失败：" + text; msg.hidden = false; }
    if (result) result.hidden = true;
    toast(text);
  } finally {
    tmState.busy = false;
    if (btn) btn.disabled = false;
  }
}

// ───────────────────── 提示词增强模型 ─────────────────────
let promptEnhanceCfg = null;

function promptEnhanceModelOptions(selected) {
  const entries = modelEntries();
  const groups = new Map();
  entries.forEach((e) => {
    if (!groups.has(e.group)) groups.set(e.group, []);
    groups.get(e.group).push(e);
  });
  let html = '<option value="">跟随当前聊天模型</option>';
  groups.forEach((items, group) => {
    html += `<optgroup label="${esc(group)}">` + items.map((e) =>
      `<option value="${esc(e.value)}"${e.value === selected ? " selected" : ""}>${esc(e.label)}</option>`).join("") + "</optgroup>";
  });
  if (selected && !entries.some((e) => e.value === selected)) {
    html += `<option value="${esc(selected)}" selected>${esc(selected)}（当前配置）</option>`;
  }
  return html;
}

async function loadPromptEnhanceSettings() {
  try {
    const d = await api("/api/personal/prompt-enhance");
    promptEnhanceCfg = d;
    $("pe-enabled").checked = d.enabled !== false;
    $("pe-model").innerHTML = promptEnhanceModelOptions(d.model || "");
    $("pe-temp").value = d.temperature == null ? "" : d.temperature;
    $("pe-max").value = d.max_tokens == null ? 1024 : d.max_tokens;
    $("pe-timeout").value = d.timeout == null ? 60 : d.timeout;
    $("pe-system").value = d.system_prompt || "";
    $("pe-state").textContent = d.model ? `已指定 ${d.model}` : "跟随聊天模型";
    $("pe-msg").hidden = true;
    try {
      const p = await api("/api/personal/personalization");
      const lite = p && p.variant_models && p.variant_models.lite;
      state.peVariant = typeof lite === "string" && lite ? lite : "";
      $("pe-variant-hint").textContent = state.peVariant
        ? `官方个性化配置中的轻量变体模型：${state.peVariant}（WorkBuddy 用于提示词增强）` : "";
      $("pe-use-variant").hidden = !state.peVariant;
    } catch { $("pe-use-variant").hidden = true; }
  } catch (e) {
    $("pe-msg").textContent = "读取设置失败：" + ((e && e.message) || e);
    $("pe-msg").hidden = false;
  }
}

async function savePromptEnhanceSettings() {
  const temp = $("pe-temp").value.trim();
  const body = {
    enabled: $("pe-enabled").checked,
    model: $("pe-model").value,
    temperature: temp === "" ? null : Number(temp),
    max_tokens: Number($("pe-max").value || 1024),
    timeout: Number($("pe-timeout").value || 60),
    system_prompt: $("pe-system").value,
  };
  try {
    promptEnhanceCfg = await api("/api/personal/prompt-enhance", "PUT", body);
    $("pe-state").textContent = body.model ? `已指定 ${body.model}` : "跟随聊天模型";
    $("pe-msg").hidden = true;
    toast("提示词增强模型设置已保存");
  } catch (e) {
    $("pe-msg").textContent = "保存失败：" + ((e && e.message) || e);
    $("pe-msg").hidden = false;
  }
}

async function apiWithTimeout(path, method, body, ms) {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), ms);
  try {
    const resp = await fetch(path, {
      method, headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body), signal: ctl.signal,
    });
    const text = await resp.text();
    let data;
    try { data = text ? JSON.parse(text) : {}; } catch { data = { raw: text }; }
    if (!resp.ok) {
      const msg = (data.error && (data.error.message || data.error.code)) || `HTTP ${resp.status}`;
      throw new Error(typeof msg === "string" ? msg : JSON.stringify(msg));
    }
    return data;
  } finally { clearTimeout(timer); }
}

// ─────────────────── 已安装市场项 / 快捷键小窗 ───────────────────
async function loadInstalledWindow() {
  const box = $("installed-list");
  setHtml(box, "读取中…");
  try {
    const d = await api("/api/personal/market/installed");
    const group = (title, items, fmt) => `<div class="installed-group"><h4>${esc(title)} · ${items.length}</h4>${
      items.length ? items.map((i) => `<div class="installed-row">${fmt(i)}</div>`).join("") : '<div class="hint">暂无</div>'}</div>`;
    setHtml(box, `共 ${Number(d.total) || 0} 项` +
      group("专家", d.experts || [], (e) => `<span>${esc(e.name || e.slug)}${e.version ? ` v${esc(e.version)}` : ""}</span>${e.update_available ? `<span class="tag-chip">可更新到 ${esc(e.latest_version)}</span>` : '<span class="hint">已是最新</span>'}`) +
      group("技能", d.skills || [], (s) => `<span>${esc(s.name || s.slug)}</span><span class="hint">${esc(s.slug || "")}</span>`) +
      group("连接器", d.connectors || [], (c) => `<span>${esc(c.name || c.kind)}</span><span class="hint">${esc(c.market_source || "官方目录")}</span>`) +
      group("知识库", d.knowledge || [], (k) => `<span>${esc(k.name || k.slug)}</span><span class="hint">${esc(k.market_source || "官方内置")} · ${Number(k.doc_count || 0)} 篇</span>`));
  } catch (e) {
    setHtml(box, `读取失败：${esc((e && e.message) || e)}`);
  }
}

function renderShortcutsWindow() {
  const rows = [
    ["新对话", "Ctrl+N"], ["搜索会话", "Ctrl+K"], ["收起/展开侧栏", "Ctrl+B"],
    ["打开设置", "Ctrl+, 或 Ctrl+/"], ["关闭弹窗", "Esc"], ["发送 / 换行", "Enter / Shift+Enter（可在设置中切换）"],
    ["模型简介 / 思考强度档位", "右键模型项（或在思考弹层中切换）"],
  ];
  setHtml($("shortcuts-list"), rows.map(([k, v]) =>
    `<div class="shortcut-row"><span>${esc(k)}</span><code>${esc(v)}</code></div>`).join(""));
}

// ───────────────────────── 事件绑定 ─────────────────────────
(function bindFeatureCenter() {
  const grid = $("feature-grid");
  if (grid) grid.addEventListener("click", (e) => {
    const btn = e.target.closest("[data-feature]");
    if (btn) openFeature(btn.dataset.feature);
  });
  document.addEventListener("click", (e) => {
    const closer = e.target.closest("[data-sq-close]");
    if (closer) {
      const mask = closer.closest(".modal-mask");
      if (mask && FEATURE_MODALS && Object.values(FEATURE_MODALS).includes(mask.id)) closeFeatureWindow(mask);
      return;
    }
    if (e.target.classList && e.target.classList.contains("modal-mask") && Object.values(FEATURE_MODALS).includes(e.target.id)) {
      closeFeatureWindow(e.target);
    }
  });
  // Capture phase: close the top feature window before the existing handlers.
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    const win = topFeatureWindow();
    if (win) { e.preventDefault(); e.stopPropagation(); closeFeatureWindow(win); }
  }, true);
  $("mig-refresh").addEventListener("click", loadMigrationPreview);
  $("mig-run").addEventListener("click", runMigration);
  $("tm-refresh").addEventListener("click", loadTransferPreview);
  $("tm-run").addEventListener("click", runTransfer);
  $("mig-all").addEventListener("change", (e) => {
    document.querySelectorAll(".mig-skill").forEach((c) => { c.checked = e.target.checked; });
  });
  $("mig-overwrite").addEventListener("change", (e) => {
    if (!e.target.checked) return;
    document.querySelectorAll(".mig-skill").forEach((c) => { c.checked = true; });
  });
  $("pe-save").addEventListener("click", savePromptEnhanceSettings);
  $("pe-use-variant").addEventListener("click", () => {
    const lite = state.peVariant;
    if (!lite) return;
    const value = "official/" + lite;
    const sel = $("pe-model");
    if (![...sel.options].some((o) => o.value === value)) sel.add(new Option(`${lite}（官方变体）`, value));
    sel.value = value;
    toast("已选用官方变体模型，点击保存设置生效");
  });
  $("installed-refresh").addEventListener("click", loadInstalledWindow);
  // Cache the enhancement settings once so the polish button can honour timeout.
  setTimeout(() => {
    api("/api/personal/prompt-enhance").then((d) => { promptEnhanceCfg = d; }).catch(() => {});
  }, 0);
})();

/* ==========================================================================
   应用更新检测（通过 Electron 主进程桥接；浏览器直开时保持静默）
   非强制：仅提示，是否下载由用户决定；下载用 Gitee 线路，完成后系统通知。
   ========================================================================== */
const updaterBridge = window.octopUpdater || null;
const updateUI = { snapshot: null, manual: false, dismissed: false };

function updateEntryLabel(s) {
  return ["available", "downloading", "verifying", "done", "error", "canceled"].includes(s.phase)
    ? "查看更新" : "检查更新";
}

function updateStatusLine(s) {
  const el = $("about-update-status");
  if (!el) return;
  if (!updaterBridge) { el.textContent = "更新检测仅在安装后的桌面客户端可用"; return; }
  if (s.sourceConfigured === false) { el.textContent = "更新源未配置 · 点击查看说明"; return; }
  if (s.phase === "available") el.textContent = `发现新版本 ${s.version}`;
  else if (s.phase === "downloading") el.textContent = `正在下载 ${s.progress}%`;
  else if (s.phase === "verifying") el.textContent = "正在校验安装包…";
  else if (s.phase === "done") el.textContent = `${s.version || ""} 安装包已下载完成`;
  else if (s.phase === "error") el.textContent = "更新失败，可点此查看详情";
  else if (s.phase === "canceled") el.textContent = "下载已取消";
  else if (s.checkedAt) el.textContent = `当前 ${s.current} · 上次检查 ${fmtTime(s.checkedAt)} · 每 ${s.intervalHours || 6} 小时自动检查`;
  else el.textContent = `当前 ${s.current || APP_VERSION} · 每 ${s.intervalHours || 6} 小时自动检查`;
}

function renderUpdateModal(s) {
  const phase = s.phase;
  $("upd-title").textContent = phase === "available" ? "发现新版本" : "应用更新";
  $("upd-versions").innerHTML = `<span class="upd-from">当前 ${esc(s.current)}</span>` +
    (s.version ? `<span class="upd-new">→ ${esc(s.version)}</span>` : "") +
    (s.releasedAt ? `<span class="upd-from">${esc(s.releasedAt)} 发布</span>` : "");
  const notes = $("upd-notes");
  notes.textContent = s.notes || "";
  notes.hidden = !s.notes;
  $("upd-status").textContent = s.status || "";
  const showProgress = ["downloading", "verifying", "done"].includes(phase) && (s.total > 0 || s.progress > 0);
  $("upd-bar-wrap").hidden = !showProgress;
  $("upd-bar").style.width = `${Math.min(100, s.progress || 0)}%`;
  const bits = [];
  if (s.progress) bits.push(`${s.progress}%`);
  if (s.received && s.total) bits.push(`${prettySize(s.received)} / ${prettySize(s.total)}`);
  if (s.speed && phase === "downloading") bits.push(`${prettySize(s.speed)}/s`);
  $("upd-progress-text").textContent = bits.join(" · ");
  const err = $("upd-error");
  err.textContent = phase === "error" ? (s.error || "更新失败") : "";
  err.hidden = !err.textContent;
  $("upd-line-hint").textContent = phase === "done"
    ? `安装包已保存到本机：${s.filePath || ""}；可点击「打开安装包位置」自行安装。`
    : "点击「立即更新」后使用 Gitee 线路下载安装包，不会自动安装或重启。";
  const show = (id, on) => { const el = $(id); if (el) el.hidden = !on; };
  show("upd-update", phase === "available");
  $("upd-update").disabled = false;
  show("upd-later", phase === "available");
  show("upd-skip", phase === "available");
  show("upd-cancel", phase === "downloading");
  show("upd-retry", ["error", "canceled"].includes(phase) && !!s.version);
  show("upd-open", phase === "done" && !!s.filePath);
  show("upd-recheck", !["downloading", "verifying"].includes(phase));
}

function openUpdateModal(s) {
  renderUpdateModal(s);
  $("update-modal").hidden = false;
  updateUI.dismissed = false;
  if (typeof applySquircle === "function") applySquircle($("update-modal").querySelector(".modal"));
}

function hideUpdateModal(notifyShell = true) {
  if ($("update-modal").hidden) return;
  $("update-modal").hidden = true;
  updateUI.dismissed = true;
  if (notifyShell && updaterBridge) void updaterBridge.action("dismiss");
}

function applyUpdateState(s) {
  if (!s) return;
  updateUI.snapshot = s;
  updateStatusLine(s);
  const btn = $("about-check-update");
  if (btn) btn.textContent = updateEntryLabel(s);
  if (!$("update-modal").hidden) renderUpdateModal(s);
  // `silent` only suppresses noise on a failed automatic check; an available
  // update must always raise the non-blocking prompt.
  if (s.phase === "available" && !updateUI.dismissed) openUpdateModal(s);
}

async function manualCheckUpdate() {
  if (!updaterBridge) { toast("更新检测仅在安装后的桌面客户端可用"); return; }
  const btn = $("about-check-update");
  updateUI.manual = true;
  if (btn) btn.disabled = true;
  try {
    const s = await updaterBridge.check(true);
    applyUpdateState(s);
    if (s.phase === "available") openUpdateModal(s);
    else if (s.phase === "up-to-date") toast(s.suppressed ? "已是最新版本（该版本已跳过或稍后提醒）" : `已是最新版本 ${s.current}`);
    else if (s.phase === "error") openUpdateModal(s); // manual check: show the full reason in the dialog
  } catch (e) {
    toast(`检查更新失败：${e && e.message ? e.message : e}`);
  } finally {
    updateUI.manual = false;
    if (btn) btn.disabled = false;
  }
}

async function startUpdateDownload() {
  if (!updaterBridge) return;
  const btn = $("upd-update");
  if (btn) btn.disabled = true;
  try {
    applyUpdateState(await updaterBridge.download());
  } catch (e) {
    toast(`无法开始下载：${e && e.message ? e.message : e}`);
    if (btn) btn.disabled = false;
  }
}

(function bindUpdateCenter() {
  const btn = $("about-check-update");
  if (!btn) return;
  if (!updaterBridge) {
    btn.disabled = true;
    updateStatusLine({ phase: "idle", current: APP_VERSION, intervalHours: 6 });
    return;
  }
  btn.addEventListener("click", async () => {
    const s = updateUI.snapshot;
    if (s && ["available", "downloading", "verifying", "done", "error", "canceled"].includes(s.phase)) {
      openUpdateModal(s);
      return;
    }
    await manualCheckUpdate();
  });
  $("upd-close").addEventListener("click", () => hideUpdateModal());
  $("update-modal").addEventListener("click", (e) => { if (e.target === $("update-modal")) hideUpdateModal(); });
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || $("update-modal").hidden) return;
    e.preventDefault();
    e.stopPropagation();
    hideUpdateModal();
  }, true);
  $("upd-update").addEventListener("click", startUpdateDownload);
  $("upd-cancel").addEventListener("click", async () => { applyUpdateState(await updaterBridge.cancel()); });
  $("upd-retry").addEventListener("click", async () => { applyUpdateState(await updaterBridge.action("retry")); });
  $("upd-open").addEventListener("click", () => { void updaterBridge.action("open"); });
  $("upd-recheck").addEventListener("click", manualCheckUpdate);
  $("upd-later").addEventListener("click", async () => {
    const s = await updaterBridge.action("later");
    hideUpdateModal(false); // already persisted by the shell, no dismiss overwrite
    applyUpdateState(s);
    toast("已稍后提醒，24 小时内不再提示");
  });
  $("upd-skip").addEventListener("click", async () => {
    const s = await updaterBridge.action("skip");
    hideUpdateModal(false);
    applyUpdateState(s);
    toast("已跳过此版本");
  });
  updaterBridge.onState(applyUpdateState);
  updaterBridge.status().then(applyUpdateState).catch(() => {});
})();

/* ==========================================================================
   1.12.0 每个对话模型一个独立的积分账户
   余额 / 已消耗由后端流水重算，前端只做展示与操作入口，不自行记账。
   ========================================================================== */
const CREDIT_UNITS_PER_CREDIT = 1000000;
const CREDIT_KIND_LABEL = { grant: "充值", consume: "扣减", refund: "冲正", adjust: "校正" };

function fmtCreditUnits(units) {
  const n = Number(units) || 0;
  return (n / CREDIT_UNITS_PER_CREDIT).toFixed(6).replace(/(\.\d*?)0+$/, "$1").replace(/\.$/, "");
}
function creditAccountFor(model) {
  return (state.creditAccounts.accounts || []).find((a) => a.model === model) || null;
}

/** Options for the "which WorkBuddy account" picker. "" = follow global login. */
function caAccountOptions(selected) {
  const accounts = Array.isArray(state.accounts) ? state.accounts : [];
  const opts = [`<option value="">跟随当前登录账号</option>`];
  for (const a of accounts) {
    opts.push(`<option value="${esc(a.id)}"${a.id === selected ? " selected" : ""}>${esc(a.nickname || a.name || a.id)}</option>`);
  }
  return opts.join("");
}

/** Which bound account ids need a real-balance lookup at next render. */
function caBoundAccountIds() {
  const ids = new Set();
  for (const a of (state.creditAccounts.accounts || [])) {
    if (a && a.account_id) ids.add(a.account_id);
  }
  return [...ids];
}

/** Preload real upstream balances for all accounts referenced by bindings. */
async function loadLiveCredits() {
  const ids = caBoundAccountIds();
  await Promise.all(ids.map(async (id) => {
    try {
      const d = await api(`/api/personal/credits?account_id=${encodeURIComponent(id)}`);
      state.creditLive[id] = Number(d.total_remaining) || 0;
    } catch { /* stale/unavailable account: leave previous value */ }
  }));
}

function fmtLiveCredits(id) {
  if (!id) {
    const d = state.credits;
    return d && d.total_remaining != null ? fmtCreditNumber(d.total_remaining) : "—";
  }
  const v = state.creditLive[id];
  return v == null ? "查询中…" : fmtCreditNumber(v);
}
function caModelItems() {
  return modelEntries().map((e) => ({
    model: e.value, label: e.label, group: e.group, credits_rate: e.credits || "",
  }));
}
function caMsg(text, isError) {
  const el = $("ca-msg");
  if (!el) return;
  el.textContent = text || "";
  el.classList.toggle("err", !!isError);
}

async function refreshCreditAccounts(showError = false) {
  const ca = state.creditAccounts;
  if (ca.loading) return;
  ca.loading = true;
  try {
    const d = await api("/api/personal/credits/accounts");
    ca.accounts = Array.isArray(d.accounts) ? d.accounts : [];
    ca.summary = d.summary || {};
    ca.loaded = true;
    if (ca.selectedId && !ca.accounts.some((a) => a.id === ca.selectedId)) {
      ca.selectedId = "";
      ca.ledger = [];
    }
    if (!$("credit-accounts-window").hidden) renderCreditAccounts();
    const pop = $("model-popover");
    if (pop && !pop.hidden) renderModelList();
  } catch (e) {
    if (showError) caMsg(`读取账户失败：${(e && e.message) || e}`, true);
  } finally {
    ca.loading = false;
  }
}

/** Startup sync: guarantee one bound account per currently available model. */
async function autoSyncCreditAccounts() {
  const items = caModelItems();
  if (!items.length) return;
  try {
    await api("/api/personal/credits/accounts/sync", "POST", { models: items });
    await refreshCreditAccounts();
  } catch { /* older sidecar without the endpoint: stay silent */ }
}

function renderCreditAccounts() {
  const ca = state.creditAccounts;
  const s = ca.summary || {};
  const boundIds = caBoundAccountIds();
  setHtml($("ca-summary"),
    `<div class="cstat"><div class="k">绑定模型</div><div class="v">${ca.accounts.length}</div></div>` +
    `<div class="cstat"><div class="k">涉及账号</div><div class="v">${boundIds.length}</div></div>` +
    `<div class="cstat"><div class="k">本机记录消耗</div><div class="v">${esc(fmtCreditUnits(s.used_units))}</div></div>` +
    `<div class="cstat"><div class="k">账目校验</div><div class="v">${s.consistent === false ? "有异常" : "正常"}</div></div>`);
  const issues = Array.isArray(s.issues) ? s.issues : [];
  const warn = $("ca-consistency");
  warn.hidden = s.consistent !== false && !issues.length;
  warn.textContent = warn.hidden ? "" : `账目校验未通过：${issues.join("；")}`;
  const unbound = caModelItems().filter((m) => !creditAccountFor(m.model));
  $("ca-create-model").innerHTML = unbound.length
    ? unbound.map((m) => `<option value="${esc(m.model)}">${esc(m.label)} · ${esc(m.model)}</option>`).join("")
    : '<option value="">（全部模型已绑定）</option>';
  $("ca-create-btn").disabled = !unbound.length;
  renderCaList();
  renderCaLedger();
}

function renderCaList() {
  const ca = state.creditAccounts;
  const box = $("ca-list");
  if (!ca.accounts.length) {
    setHtml(box, '<div class="hint">暂无账户，点击「为全部模型创建账户」一键绑定。</div>');
    return;
  }
  setHtml(box, ca.accounts.map((a) => {
    const used = Number(a.used_units) || 0;
    const aid = a.account_id || "";
    const acct = (state.accounts || []).find((x) => x.id === aid);
    const acctName = aid ? (acct ? (acct.nickname || acct.name || aid) : aid + "（已失效）") : "跟随登录账号";
    const sel = a.id === ca.selectedId;
    return `<div class="ca-row ${sel ? "selected" : ""}" data-ca-id="${esc(a.id)}">
      <div class="ca-row-head">
        <strong>${esc(a.label || a.model_id || a.model)}${fmtCredits(a.credits_rate) ? `<span class="ca-rate">${esc(fmtCredits(a.credits_rate))}</span>` : ""}</strong>
        <span class="ca-bind">${esc(a.model)} · ${esc(a.id)}</span>
      </div>
      <div class="ca-account-bind">
        <label>使用账号
          <select class="input ca-account-sel" data-ca-act="bind">${caAccountOptions(aid)}</select>
        </label>
        <span class="ca-live" title="该账号的真实剩余积分">真实剩余 <strong>${esc(fmtLiveCredits(aid))}</strong></span>
      </div>
      <div class="ca-nums">
        <div><span>本机记录消耗</span><strong>${esc(fmtCreditUnits(used))}</strong></div>
        <div><span>当前绑定</span><strong>${esc(acctName)}</strong></div>
      </div>
      <div class="ca-actions">
        <label class="ca-inline"><input type="checkbox" data-ca-act="auto" ${a.auto_debit !== false ? "checked" : ""}/>自动扣减</label>
        <button class="btn ghost" type="button" data-ca-act="ledger">查看消耗流水</button>
        <button class="btn ghost" type="button" data-ca-act="delete">解绑</button>
      </div>
    </div>`;
  }).join(""));
}

function renderCaLedger() {
  const ca = state.creditAccounts;
  const a = ca.accounts.find((x) => x.id === ca.selectedId);
  $("ca-ledger-title").textContent = a ? `· ${a.label || a.model}（最近 50 笔）` : "· 点击账户的「查看流水」";
  const rows = ca.ledger || [];
  if (!rows.length) { setHtml($("ca-ledger"), '<div class="hint">暂无流水</div>'); return; }
  setHtml($("ca-ledger"), rows.map((e) => {
    const raw = e.delta_units != null ? e.delta_units
      : (e.kind === "consume" ? -Number(e.units || 0) : Number(e.units || 0));
    const delta = Number(raw) || 0;
    return `<div class="ca-ledger-row">
      <span>${esc(fmtTime(Number(e.ts) || 0))}</span>
      <span class="ca-kind">${esc(CREDIT_KIND_LABEL[e.kind] || e.kind || "未知")}</span>
      <span class="${delta < 0 ? "ca-out" : "ca-in"}">${delta > 0 ? "+" : ""}${esc(fmtCreditUnits(delta))}</span>
      <span>余额 ${esc(fmtCreditUnits(e.balance_after))}</span>
      <span>${esc(e.note || "")}</span>
    </div>`;
  }).join(""));
}

async function loadCaLedger(id) {
  const ca = state.creditAccounts;
  if (!id) { ca.ledger = []; renderCaLedger(); return; }
  try {
    const d = await api(`/api/personal/credits/accounts/${encodeURIComponent(id)}?limit=50`);
    ca.ledger = d.account && Array.isArray(d.account.ledger) ? d.account.ledger : [];
  } catch (e) {
    ca.ledger = [];
    caMsg(`读取流水失败：${(e && e.message) || e}`, true);
  }
  renderCaLedger();
}

async function loadCreditAccounts() {
  caMsg("");
  const createSel = $("ca-create-account");
  if (createSel) setHtml(createSel, caAccountOptions(""));
  await refreshCreditAccounts(true);
  await loadLiveCredits();
  renderCreditAccounts();
  await loadCaLedger(state.creditAccounts.selectedId);
}

async function caRun(act, id, row) {
  const ca = state.creditAccounts;
  const base = `/api/personal/credits/accounts/${encodeURIComponent(id)}`;
  try {
    if (act === "ledger") {
      ca.selectedId = id;
      renderCaList();
      renderCaLedger();
      await loadCaLedger(id);
      return;
    }
    if (act === "auto") {
      const checked = row.querySelector('[data-ca-act="auto"]').checked;
      await api(base, "PUT", { auto_debit: checked });
      caMsg(checked ? "已开启该模型的自动扣减" : "已关闭该模型的自动扣减");
    } else if (act === "bind") {
      const accountId = row.querySelector('[data-ca-act="bind"]').value || "";
      await api(base, "PUT", { account_id: accountId });
      await loadLiveCredits();
      caMsg(accountId ? "已为该模型绑定账号" : "已改为跟随当前登录账号");
    } else if (act === "grant" || act === "consume") {
      const amount = row.querySelector(".ca-amount").value.trim();
      if (!amount) { toast("请输入积分数量"); return; }
      const d = await api(`${base}/${act}`, "POST", { amount });
      caMsg(`${act === "grant" ? "充值" : "扣减"}成功，当前剩余 ${fmtCreditUnits(d.account && d.account.remaining_units)}`);
    } else if (act === "delete") {
      const ok = await askConfirm("解绑积分账户", "解绑后该账户的流水与余额将一并删除，且不可恢复。", "解绑");
      if (!ok) return;
      await api(base, "DELETE");
      if (ca.selectedId === id) { ca.selectedId = ""; ca.ledger = []; }
      caMsg("账户已解绑");
    }
    await refreshCreditAccounts();
    if (ca.selectedId) await loadCaLedger(ca.selectedId);
  } catch (e) {
    const msg = (e && e.message) || e;
    caMsg(`操作失败：${msg}`, true);
    toast(`操作失败：${msg}`);
  }
}

(function bindCreditAccounts() {
  const list = $("ca-list");
  if (!list) return;
  list.addEventListener("change", (e) => {
    const t = e.target.closest('[data-ca-act]');
    const row = t && t.closest(".ca-row");
    if (!row) return;
    if (t.dataset.caAct === "auto" || t.dataset.caAct === "bind") {
      void caRun(t.dataset.caAct, row.dataset.caId, row);
    }
  });
  list.addEventListener("click", (e) => {
    const btn = e.target.closest("[data-ca-act]");
    if (!btn || btn.dataset.caAct === "auto") return;
    const row = btn.closest(".ca-row");
    if (row) void caRun(btn.dataset.caAct, row.dataset.caId, row);
  });
  $("ca-sync-btn").addEventListener("click", async () => {
    const btn = $("ca-sync-btn");
    btn.disabled = true;
    try {
      const d = await api("/api/personal/credits/accounts/sync", "POST", { models: caModelItems() });
      caMsg(`已新建 ${Number(d.created_count) || 0} 个账户，共 ${Number(d.total) || 0} 个`);
      await refreshCreditAccounts();
      renderCreditAccounts();
    } catch (e) { caMsg(`同步失败：${(e && e.message) || e}`, true); }
    finally { btn.disabled = false; }
  });
  $("ca-verify-btn").addEventListener("click", async () => {
    try {
      const d = await api("/api/personal/credits/accounts/verify");
      const issues = Array.isArray(d.issues) ? d.issues : [];
      caMsg(d.consistent
        ? `账目一致：${d.accounts} 个账户，发放 − 消耗 = 剩余`
        : `发现 ${issues.length} 处账目不一致`, !d.consistent);
      const warn = $("ca-consistency");
      warn.hidden = !!d.consistent;
      warn.textContent = d.consistent ? "" : `账目校验未通过：${issues.join("；")}`;
    } catch (e) { caMsg(`校验失败：${(e && e.message) || e}`, true); }
  });
  $("ca-refresh-btn").addEventListener("click", loadCreditAccounts);
  $("ca-create-btn").addEventListener("click", async () => {
    const model = $("ca-create-model").value;
    if (!model) { toast("没有可绑定的模型"); return; }
    const item = caModelItems().find((m) => m.model === model) || { model };
    const accountId = $("ca-create-account") ? $("ca-create-account").value || "" : "";
    const btn = $("ca-create-btn");
    btn.disabled = true;
    try {
      await api("/api/personal/credits/accounts", "POST", {
        model: item.model, label: item.label, group: item.group,
        credits_rate: item.credits_rate, account_id: accountId,
      });
      caMsg(`已为 ${model} 绑定账户`);
      await refreshCreditAccounts();
      await loadLiveCredits();
      renderCreditAccounts();
    } catch (e) { caMsg(`绑定失败：${(e && e.message) || e}`, true); }
    finally { btn.disabled = false; }
  });
})();

/* ==========================================================================
   1.14.0 专家体系进阶：子代理 / 团队 / 专家文件
   ========================================================================== */

/* ---------- Subagents ---------- */
const subagentsUI = { divisions: [], items: [] };
async function loadSubagentsWindow() {
  const msg = $("sa-msg"); if (msg) msg.hidden = true;
  try {
    const [d, l] = await Promise.all([
      api("/api/personal/subagents/divisions"),
      api("/api/personal/subagents"),
    ]);
    subagentsUI.divisions = d.divisions || [];
    subagentsUI.items = l.items || [];
    const sel = $("sa-division");
    if (sel) {
      setHtml(sel, `<option value="">全部领域（${subagentsUI.items.length}）</option>` +
        subagentsUI.divisions.map((x) => `<option value="${esc(x.id)}">${esc(x.label_zh || x.label)}（${x.count}）</option>`).join(""));
      sel.value = "";
    }
    renderSubagentList();
  } catch (e) { if (msg) { msg.textContent = `加载失败：${e.message}`; msg.hidden = false; } }
}
function renderSubagentList() {
  const box = $("sa-list"); if (!box) return;
  const div = ($("sa-division") && $("sa-division").value) || "";
  const q = ($("sa-search") && $("sa-search").value || "").trim().toLowerCase();
  const items = subagentsUI.items.filter((i) =>
    (!div || i.division === div) &&
    (!q || (i.name || "").toLowerCase().includes(q) || (i.description || "").toLowerCase().includes(q))
  ).slice(0, 120);
  setHtml(box, items.map((i) => `
    <div class="sa-row" data-slug="${esc(i.slug)}">
      <div><div class="sa-name">${esc(i.emoji || "")} ${esc(i.name)}<span class="badge">${esc(i.division)}</span></div>
      <div class="sa-desc">${esc(i.description || "")}</div></div>
      <button class="btn ghost small sa-install" type="button">安装</button>
    </div>`).join("") || `<p class="hint">没有匹配的子代理</p>`);
  box.querySelectorAll(".sa-install").forEach((btn) => btn.addEventListener("click", () => installSubagent(btn.closest(".sa-row").dataset.slug, btn)));
}
async function installSubagent(slug, btn) {
  const msg = $("sa-msg"); msg.hidden = true;
  if (btn) { btn.disabled = true; btn.textContent = "安装中…"; }
  try {
    const r = await api(`/api/personal/subagents/${encodeURIComponent(slug)}/install`, "POST", { locale: "zh" });
    toast(`已安装子代理「${r.expert && r.expert.name || slug}」`);
    if (btn) { btn.textContent = "已安装"; }
    if (typeof loadExperts === "function") await loadExperts();
  } catch (e) { if (msg) { msg.textContent = e.message; msg.hidden = false; } if (btn) { btn.disabled = false; btn.textContent = "安装"; } }
}

/* ==========================================================================
   1.17.0 智能体设置（官方 17 项 → FerriOcto 设置界面）
   四组窗口 #agentsettings-window；复用项走镜像控件 + 共享函数；新字段收进 agent 子对象。
   ========================================================================== */
/* R3/#1：teamsEnabled=false 时隐藏功能中心的 teams / teamjobs 两张卡片。 */
function applyTeamGate() {
  const on = agentSettings().teamsEnabled !== false;
  ["teams", "teamjobs"].forEach((f) => {
    const el = document.querySelector(`#feature-grid [data-feature="${f}"]`);
    if (el) el.hidden = !on;
  });
}
/* #17 运行时工具 gate：buildChatBody 经核实不附带 tools/MCP 工具定义（工具调用由后端
   在响应阶段处理），故前端把本项做成真实生效语义——关闭时隐藏并拦截「MCP 工具」
   入口（本地专家/连接器工具调用的唯一前端面板），而非假开关。 */
function applyRuntimeToolsGate() {
  const on = agentSettings().runtimeToolsEnabled !== false;
  const el = document.querySelector('#feature-grid [data-feature="mcp"]');
  if (el) el.hidden = !on;
}
/* 播种：toneStyle/customPrompt 为空且未播种时，从 personalization 读一次写入 agent 并置 seeded。 */
async function seedAgentPersonalization() {
  const a = agentSettings();
  if (a.seeded) return;
  try {
    const p = await api("/api/personal/personalization");
    const tone = String((p && p.tone_style) || "").trim();
    const custom = String((p && p.custom_prompt) || "").trim();
    if (tone && !a.toneStyle) a.toneStyle = tone;
    if (custom && !a.customPrompt) a.customPrompt = custom;
    a.seeded = true;
    saveSettings();
  } catch { /* 离线/无迁移数据时保持未播种，下次再试，不阻塞窗口 */ }
}
/* 镜像控件选项：value 存官方 slug，label 显示中文；播种非常规值原样补入作 label。 */
function toneStyleOptions(current) {
  const opts = AGENT_TONE_STYLES.map((it) => ({ value: it.value, label: it.label }));
  const v = String(current || "").trim();
  if (v && !opts.some((it) => it.value === v)) opts.push({ value: v, label: v });
  return opts;
}
/* 回复风格卡片：官方 PersonalizationPanel 的 8 档卡片式选择（名称 + 说明）。
   非常规/旧值由 toneStyleOptions 补入为无说明卡片，避免丢失用户已有选择。 */
function renderToneCards(current) {
  const box = $("as-tone-cards");
  if (!box) return;
  const v = String(current || "").trim();
  const opts = toneStyleOptions(v);
  setHtml(box, opts.map((o) => {
    const meta = AGENT_TONE_STYLES.find((it) => it.value === o.value);
    const active = o.value === v;
    const hint = meta ? meta.hint : "";
    return `<button type="button" class="tone-card${active ? " active" : ""}" data-tone="${esc(o.value)}" aria-pressed="${active ? "true" : "false"}"><span class="tone-card-name">${esc(o.label)}</span><span class="tone-card-hint">${esc(hint)}</span></button>`;
  }).join(""));
}
/* ---------- 工具目录（GET /api/personal/tools/catalog）----------
   后端契约：{tools:[{name,category,description,available}]}。
   available=true 可勾选；available=false（B 类）禁用并显示「当前不可用」；
   category=CRITICAL（或 critical/required 标记）为核心工具，始终勾选且不可取消。
   加载失败降级到内置 7 项硬编码（全部可勾选），并给出提示。 */
const BUILTIN_TOOLS_FALLBACK = ["web_search", "image_gen", "code_exec", "memory_search", "current_time", "file_read", "file_write"];
let toolCatalogCache = null; // {tools:[{name,category,description,available,critical}], degraded:boolean}

function normalizeTool(t) {
  const category = t.category == null ? "" : String(t.category);
  const critical = t.critical === true || t.required === true || category.toUpperCase() === "CRITICAL";
  return {
    name: String(t.name || ""),
    category,
    description: t.description == null ? "" : String(t.description),
    available: t.available !== false,
    critical,
  };
}
async function loadToolCatalog() {
  try {
    const r = await api("/api/personal/tools/catalog");
    if (!Array.isArray(r.tools)) throw new Error("目录为空");
    toolCatalogCache = { tools: r.tools.map(normalizeTool), degraded: false };
  } catch {
    toolCatalogCache = {
      tools: BUILTIN_TOOLS_FALLBACK.map((name) => ({ name, category: "builtin", description: "", available: true, critical: false })),
      degraded: true,
    };
  }
  return toolCatalogCache;
}
async function getCatalogTools() {
  return toolCatalogCache || await loadToolCatalog();
}
/* 生成单个工具勾选框；dataAttr = data-tool / data-as-tool，cls = ca-inline / check-inline */
function toolCheckboxHtml(t, disabledSet, dataAttr, cls) {
  const forced = t.critical || !t.available;
  const checked = t.critical || (t.available && !disabledSet.has(t.name));
  const title = t.critical ? "核心工具，不可关闭" : (!t.available ? "当前不可用" : (t.description || t.name));
  const tag = t.critical
    ? `<span class="tool-tag critical">核心</span>`
    : (!t.available ? `<span class="tool-tag unavailable">当前不可用</span>` : "");
  return `<label class="${cls}${t.critical ? " tool-critical" : ""}${!t.available ? " tool-unavailable" : ""}" title="${esc(title)}"><input type="checkbox" ${dataAttr}="${esc(t.name)}" ${checked ? "checked" : ""} ${forced ? "disabled" : ""} /> ${esc(t.name)}${tag}</label>`;
}
function toolCatalogHint(cat) {
  return cat.degraded ? `<div class="hint tool-catalog-hint">工具目录加载失败，已按内置工具清单显示。</div>` : "";
}

/* 渲染 #as-tool-control：镜像每专家内置工具开关（复用 #af-tools 的状态源）+ 入口按钮。
   复用项 #15：勾选调用 setAgentBuiltinTool（与 #af-tools 同一函数），不新建存储。 */
async function renderToolControlMirror() {
  const box = $("as-tool-mirror");
  if (!box) return;
  const cat = await getCatalogTools();
  const expertSel = $("as-tool-expert");
  const id = expertSel ? expertSel.value : "";
  let disabled = new Set();
  if (id) {
    // 与 loadAgentFilesFor 相同的读取路径，仅用于镜像回显
    const cached = agentDocCache[id];
    if (cached && cached.toolDisabled) disabled = new Set(cached.toolDisabled);
  }
  const checks = cat.tools.map((t) => toolCheckboxHtml(t, disabled, "data-as-tool", "check-inline")).join("");
  setHtml(box, `${toolCatalogHint(cat)}<div class="hint">与「专家文件与工具 → 内置工具开关」为同一份配置。</div>
    <div class="tpl-members tool-catalog-grid">${checks}</div>
    <div class="hint">连接器启停见「连接器」；命令护栏与安全等级见「安全设置」。</div>`);
}
async function loadToolControlDisabled(id) {
  if (!id || (agentDocCache[id] && agentDocCache[id].toolDisabled)) { await renderToolControlMirror(); return; }
  try {
    const r = await api(`/api/personal/agents/${encodeURIComponent(id)}/tools`);
    const set = (r.settings && r.settings.disabled_builtin) || [];
    if (!agentDocCache[id]) agentDocCache[id] = { memory: "", profile: "", heartbeat: "" };
    agentDocCache[id].toolDisabled = set;
  } catch { /* ignore */ }
  await renderToolControlMirror();
}
async function loadAgentSettingsWindow() {
  const msg = $("agentsettings-msg");
  if (msg) { msg.hidden = true; }
  await seedAgentPersonalization();
  const a = agentSettings();
  const setChecked = (id, v) => { const el = $(id); if (el) el.checked = !!v; };
  const setVal = (id, v) => { const el = $(id); if (el) el.value = v == null ? "" : String(v); };
  // #1 团队管理（下拉）
  setVal("as-teams-enabled", a.teamsEnabled === false ? "off" : "on");
  applyTeamGate();
  // #2 经济模式
  setChecked("as-economy-mode", a.economyMode !== false);
  // #3 本地替代：以既有知识库开关为真正生效源。
  if (typeof loadKnowledge === "function") { try { await loadKnowledge(); } catch { /* ignore */ } }
  const kbOn = !!(state.knowledge && state.knowledge.enabled !== false);
  if (a.localSearchEnabled !== kbOn) { a.localSearchEnabled = kbOn; saveSettings(); }
  setChecked("as-local-search", kbOn);
  // #6 云端记忆镜像
  if (typeof loadMemory === "function") { try { await loadMemory(); } catch { /* ignore */ } }
  setChecked("as-generate-memory", state.memory.enabled !== false);
  // #7 / #8
  setChecked("as-local-skills-memory", a.localSkillsMemory !== false);
  setChecked("as-local-memory", !!a.localMemoryEnabled);
  // #9 人设镜像 systemPrompt
  setVal("as-persona", state.settings.systemPrompt || "");
  // #10 长期记忆摘要
  const summary = $("as-memory-summary");
  if (summary) summary.textContent = `已保存 ${(state.memory.items || []).length} 条长期记忆。`;
  // #11 / #12 / #13 / #14
  setVal("as-user-call-name", a.userCallName);
  setVal("as-agent-name", a.agentName || "FerriOcto");
  const toneSel = $("as-tone-style");
  if (toneSel) {
    const opts = toneStyleOptions(a.toneStyle);
    setHtml(toneSel, opts.map((o) => `<option value="${esc(o.value)}">${esc(o.label)}</option>`).join(""));
    toneSel.value = a.toneStyle || "";
  }
  renderToneCards(a.toneStyle);
  setVal("as-custom-prompt", a.customPrompt);
  // #15 工具管控镜像
  const sel = $("as-tool-expert");
  if (sel) {
    setHtml(sel, (state.experts || []).map((e) => `<option value="${esc(e.id)}">${esc(e.name || e.id)}</option>`).join("") || '<option value="">（无专家）</option>');
    if (state.expertId) sel.value = state.expertId;
    await loadToolControlDisabled(sel.value);
  } else await renderToolControlMirror();
  // #17 运行时工具
  setChecked("as-runtime-tools-cb", a.runtimeToolsEnabled !== false);
}
function bindAgentSettings() {
  const win = $("agentsettings-window");
  if (!win || win._asBound) return;
  win._asBound = true;
  win.addEventListener("change", async (e) => {
    const t = e.target;
    const a = agentSettings();
    if (t.id === "as-teams-enabled") { a.teamsEnabled = t.value === "on"; saveSettings(); applyTeamGate(); }
    else if (t.id === "as-economy-mode") {
      a.economyMode = t.checked;
      saveSettings();
      // 上下文弹层里的同名开关同步刷新
      if (!$("ctx-popover").hidden) renderCtxPanel();
    }
    else if (t.id === "as-local-search") { await setLocalSearchEnabled(t.checked); }
    else if (t.id === "as-generate-memory") { await toggleMemoryEnabled(t.checked); }
    else if (t.id === "as-local-skills-memory") { a.localSkillsMemory = t.checked; saveSettings(); }
    else if (t.id === "as-local-memory") { a.localMemoryEnabled = t.checked; saveSettings(); }
    else if (t.id === "as-tone-style") { a.toneStyle = t.value; saveSettings(); }
    else if (t.id === "as-tool-expert") { await loadToolControlDisabled(t.value); }
    else if (t.id === "as-runtime-tools-cb") { a.runtimeToolsEnabled = t.checked; saveSettings(); applyRuntimeToolsGate(); }
    else if (t.hasAttribute && t.hasAttribute("data-as-tool")) {
      const sel = $("as-tool-expert");
      const expertId = sel ? sel.value : "";
      await setAgentBuiltinTool(expertId, t.dataset.asTool, t.checked);
      // 失效本地镜像缓存后重读，保证回显与后端一致（同一权威源，不另写存储）
      if (expertId && agentDocCache[expertId]) agentDocCache[expertId].toolDisabled = null;
      if (expertId) await loadToolControlDisabled(expertId);
    }
  });
  win.addEventListener("input", (e) => {
    const t = e.target;
    const a = agentSettings();
    if (t.id === "as-persona") applySystemPrompt(t.value);
    else if (t.id === "as-user-call-name") { a.userCallName = t.value; saveSettings(); }
    else if (t.id === "as-agent-name") { a.agentName = t.value; saveSettings(); }
    else if (t.id === "as-custom-prompt") { a.customPrompt = t.value; saveSettings(); }
  });
  win.addEventListener("click", (e) => {
    const toneCard = e.target.closest(".tone-card");
    if (toneCard) {
      const value = toneCard.dataset.tone || "";
      const a = agentSettings();
      a.toneStyle = value; saveSettings();
      const cards = $("as-tone-cards");
      if (cards) cards.querySelectorAll(".tone-card").forEach((c) => {
        const on = c === toneCard;
        c.classList.toggle("active", on);
        c.setAttribute("aria-pressed", on ? "true" : "false");
      });
      const toneSel = $("as-tone-style");
      if (toneSel) toneSel.value = value;
      return;
    }
    const b = e.target.closest("[data-as-goto]");
    if (!b) return;
    const where = b.dataset.asGoto;
    closeAllFeatureWindows();
    if (where === "memory") showView("memory");
    else if (where === "workspace") openFeature("workspace");
    else if (where === "integrations") openFeature("integrations");
    else if (where === "connectors") showView("connectors");
    else if (where === "agentfiles") openFeature("agentfiles");
  });
}

/* ---------- Teams ---------- */
const teamsUI = { teams: [], experts: [], selected: new Set(), editing: null, tplExpanded: new Set() };
async function loadTeamsWindow() {
  const msg = $("team-msg"); if (msg) msg.hidden = true;
  try {
    const [t, e] = await Promise.all([
      api("/api/personal/teams"),
      api("/api/personal/experts"),
    ]);
    teamsUI.teams = t.teams || [];
    teamsUI.experts = e.experts || [];
    renderTeamList();
    renderTeamTemplates();
  } catch (err) { if (msg) { msg.textContent = `加载失败：${err.message}`; msg.hidden = false; } }
}
function renderTeamList() {
  const box = $("team-list"); if (!box) return;
  setHtml(box, teamsUI.teams.map((t) => `
    <div class="team-card" data-id="${esc(t.id)}">
      <div class="team-card-head"><strong>${esc(t.name)}</strong>
        <span><button class="btn ghost small team-edit" type="button">编辑</button> <button class="btn ghost small team-del" type="button">删除</button></span></div>
      <div class="mem">成员：${esc((t.members || []).map((m) => m.name || m.id).join("、") || "无")}</div>
    </div>`).join("") || `<p class="hint">暂无团队，点击「新建团队」开始</p>`);
  box.querySelectorAll(".team-edit").forEach((b) => b.addEventListener("click", () => openTeamForm(b.closest(".team-card").dataset.id)));
  box.querySelectorAll(".team-del").forEach((b) => b.addEventListener("click", async () => {
    const id = b.closest(".team-card").dataset.id;
    if (!(await askConfirm("删除团队", "确定删除这个团队吗？", "删除"))) return;
    try { await api(`/api/personal/teams/${encodeURIComponent(id)}`, "DELETE"); toast("团队已删除"); loadTeamsWindow(); }
    catch (e) { const m = $("team-msg"); m.textContent = e.message; m.hidden = false; }
  }));
}
function renderTeamTemplates() {
  const box = $("team-template-list");
  if (!box) return;
  const kws = extractContextKeywords(state.messages);
  const scene = state.expertMarket && state.expertMarket.scene;
  const list = scoreTeamTemplates({ scene, keywords: kws });
  setHtml(box, list.map((t) => {
    const members = (t.members || []).map((m) => `<span class="tpl-member"><span class="mk-emoji">${esc(m.icon || "🎭")}</span> ${esc(m.name || m.slug)}<small>${esc(m.role || "")}</small></span>`).join("");
    const reasons = (t.reasons || []).map((r) => `<li>${esc(r)}</li>`).join("");
    const open = !!(teamsUI.tplExpanded && teamsUI.tplExpanded.has(t.slug));
    return `<div class="tpl-card" data-slug="${esc(t.slug)}">
      <div class="tpl-head"><strong>${esc(t.name)}</strong><button class="btn primary small" type="button" data-tpl-install="${esc(t.slug)}">一键安装</button></div>
      <p class="tpl-desc">${esc(t.description || "")}</p>
      <div class="tpl-scenes">${(t.scenarios || []).map((s) => `<span class="msg-tag">${esc(EXPERT_SCENES[s] || s)}</span>`).join("")}</div>
      <div class="tpl-members">${members}</div>
      <button class="btn ghost small tpl-reason-toggle" type="button" data-tpl-reason="${esc(t.slug)}">${open ? "收起依据" : "推荐依据"}</button>
      <ul class="tpl-reasons" ${open ? "" : "hidden"}>${reasons}</ul>
    </div>`;
  }).join("") || '<p class="hint">暂无推荐模板</p>');
}
/* 成员解析：source_slug 优先（市场/内置安装所得），其次原生本地 id，都没有则缺失。 */
function resolveTeamMemberLocalId(member, experts) {
  const arr = Array.isArray(experts) ? experts : [];
  let e = arr.find((x) => x && x.source_slug && x.source_slug === member.slug);
  if (!e) e = arr.find((x) => x && String(x.id) === String(member.slug));
  return e ? e.id : "";
}
/* 一键组队：补装全部成功才一次 POST /teams，任一失败即中止，无半成品。协调者由后端生成，不入 member_ids。 */
async function installTeamTemplate(slug) {
  const t = (Array.isArray(TEAM_TEMPLATES) ? TEAM_TEMPLATES : []).find((x) => x.slug === slug);
  if (!t) return;
  const msg = $("team-msg");
  if (msg) msg.hidden = true;
  try {
    if (!Array.isArray(state.experts) || !state.experts.length) await loadExperts();
    const members = Array.isArray(t.members) ? t.members : [];
    const resolve = (member) => resolveTeamMemberLocalId(member, state.experts);
    const missing = members.filter((m) => !resolve(m));
    if (missing.length) {
      const ok = await askConfirm(
        "安装团队模板成员",
        `团队「${t.name}」需要补装 ${missing.length} 名成员：${missing.map((m) => m.name || m.slug).join("、")}。是否继续？`,
        "继续并安装",
      );
      if (!ok) return;
      for (const m of missing) {
        try {
          await api(`/api/personal/market/experts/${encodeURIComponent(m.slug)}/install`, "POST");
        } catch (err) {
          toast("安装失败，未创建团队：" + ((err && err.message) || err));
          return;
        }
      }
    }
    await loadExperts(); // 刷新 state.experts，拿到新 id + source_slug
    const memberIds = [];
    for (const m of members) {
      const id = resolve(m);
      if (id && memberIds.indexOf(id) === -1) memberIds.push(id);
    }
    if (memberIds.length < 2) { toast("团队成员不足 2 名，未创建团队"); return; }
    try {
      await api("/api/personal/teams", "POST", { name: t.name, description: t.description || "", member_ids: memberIds });
    } catch (err) {
      toast("建团失败，可重试：" + ((err && err.message) || err));
      return;
    }
    toast(`团队「${t.name}」已创建`);
    await loadTeamsWindow();
  } catch (err) {
    toast("安装团队模板失败：" + ((err && err.message) || err));
  }
}
function openTeamForm(id) {
  const form = $("team-form"); if (!form) return;
  teamsUI.selected = new Set();
  teamsUI.editing = id || null;
  const team = teamsUI.teams.find((t) => t.id === id);
  $("team-name").value = team ? (team.name || "") : "";
  $("team-desc").value = team ? (team.description || "") : "";
  const box = $("team-members");
  setHtml(box, teamsUI.experts.map((e) => {
    const on = team && (team.member_ids || []).includes(e.id);
    if (on) teamsUI.selected.add(e.id);
    return `<label><input type="checkbox" value="${esc(e.id)}" ${on ? "checked" : ""} /> ${esc(e.name || e.id)}</label>`;
  }).join("") || `<span class="hint">请先在「专家」中添加至少 2 名专家</span>`);
  box.querySelectorAll("input[type=checkbox]").forEach((c) => c.addEventListener("change", () => {
    if (c.checked) teamsUI.selected.add(c.value); else teamsUI.selected.delete(c.value);
  }));
  form.hidden = false;
}
async function saveTeam() {
  const msg = $("team-msg"); msg.hidden = true;
  const body = {
    name: $("team-name").value.trim(),
    description: $("team-desc").value.trim(),
    member_ids: [...teamsUI.selected],
  };
  try {
    if (teamsUI.editing) await api(`/api/personal/teams/${encodeURIComponent(teamsUI.editing)}`, "PUT", body);
    else await api("/api/personal/teams", "POST", body);
    $("team-form").hidden = true;
    toast("团队已保存");
    loadTeamsWindow();
  } catch (e) { msg.textContent = e.message; msg.hidden = false; }
}

/* ---------- Agent files & tools ---------- */
const afUI = { current: "", tools: [] };
async function loadAgentFilesWindow() {
  const msg = $("af-msg"); if (msg) msg.hidden = true;
  try {
    const e = await api("/api/personal/experts");
    const arr = e.experts || [];
    const sel = $("af-expert");
    if (sel) {
      setHtml(sel, arr.map((x) => `<option value="${esc(x.id)}">${esc(x.name || x.id)}</option>`).join("") || `<option value="">（无专家）</option>`);
      afUI.current = sel.value || "";
    }
    await loadAgentFilesFor(afUI.current);
  } catch (err) { if (msg) { msg.textContent = `加载失败：${err.message}`; msg.hidden = false; } }
}
async function loadAgentFilesFor(id) {
  if (!id) return;
  afUI.current = id;
  try {
    const [mem, prof, hb, tools] = await Promise.all([
      api(`/api/personal/agents/${encodeURIComponent(id)}/memory`),
      api(`/api/personal/agents/${encodeURIComponent(id)}/profile`),
      api(`/api/personal/agents/${encodeURIComponent(id)}/heartbeat`),
      api(`/api/personal/agents/${encodeURIComponent(id)}/tools`),
    ]);
    if ($("af-memory")) $("af-memory").value = mem.content || "";
    if ($("af-profile")) $("af-profile").value = prof.content || "";
    if ($("af-heartbeat-on")) $("af-heartbeat-on").checked = !!hb.enabled;
    if ($("af-heartbeat-text")) $("af-heartbeat-text").value = hb.instruction || "";
    const disabled = new Set((tools.settings && tools.settings.disabled_builtin) || []);
    const cat = await getCatalogTools();
    const box = $("af-tools");
    if (box) setHtml(box, `${toolCatalogHint(cat)}<div class="tool-catalog-grid">${cat.tools.map((t) => toolCheckboxHtml(t, disabled, "data-tool", "ca-inline")).join("")}</div>`);
  } catch (e) { const m = $("af-msg"); m.textContent = e.message; m.hidden = false; }
}
async function saveAgentDoc(kind) {
  const msg = $("af-msg"); msg.hidden = true; if (!afUI.current) return;
  try {
    if (kind === "memory") await api(`/api/personal/agents/${encodeURIComponent(afUI.current)}/memory`, "PUT", { content: $("af-memory").value });
    else if (kind === "profile") await api(`/api/personal/agents/${encodeURIComponent(afUI.current)}/profile`, "PUT", { content: $("af-profile").value });
    else if (kind === "heartbeat") await api(`/api/personal/agents/${encodeURIComponent(afUI.current)}/heartbeat`, "PUT", { enabled: $("af-heartbeat-on").checked, instruction: $("af-heartbeat-text").value });
    toast("已保存");
  } catch (e) { msg.textContent = e.message; msg.hidden = false; }
}

(function bindExpertAdvanced() {
  if ($("sa-division")) $("sa-division").addEventListener("change", renderSubagentList);
  if ($("sa-search")) $("sa-search").addEventListener("input", renderSubagentList);
  if ($("sa-refresh")) $("sa-refresh").addEventListener("click", loadSubagentsWindow);
  const tplList = $("team-template-list");
  if (tplList) tplList.addEventListener("click", (e) => {
    const inst = e.target.closest("[data-tpl-install]");
    if (inst) { installTeamTemplate(inst.dataset.tplInstall); return; }
    const rsn = e.target.closest("[data-tpl-reason]");
    if (rsn) {
      const slug = rsn.dataset.tplReason;
      if (!teamsUI.tplExpanded) teamsUI.tplExpanded = new Set();
      if (teamsUI.tplExpanded.has(slug)) teamsUI.tplExpanded.delete(slug); else teamsUI.tplExpanded.add(slug);
      renderTeamTemplates();
    }
  });
  if ($("team-new")) $("team-new").addEventListener("click", () => openTeamForm(null));
  if ($("team-refresh")) $("team-refresh").addEventListener("click", loadTeamsWindow);
  if ($("team-save")) $("team-save").addEventListener("click", saveTeam);
  if ($("team-cancel")) $("team-cancel").addEventListener("click", () => { const f = $("team-form"); if (f) f.hidden = true; });
  if ($("af-expert")) $("af-expert").addEventListener("change", (e) => loadAgentFilesFor(e.target.value));
  if ($("af-refresh")) $("af-refresh").addEventListener("click", loadAgentFilesWindow);
  if ($("af-memory-save")) $("af-memory-save").addEventListener("click", () => saveAgentDoc("memory"));
  if ($("af-profile-save")) $("af-profile-save").addEventListener("click", () => saveAgentDoc("profile"));
  if ($("af-heartbeat-save")) $("af-heartbeat-save").addEventListener("click", () => saveAgentDoc("heartbeat"));
  const afTools = $("af-tools");
  if (afTools) afTools.addEventListener("change", async (e) => {
    const t = e.target.dataset.tool; if (!t || !afUI.current) return;
    await setAgentBuiltinTool(afUI.current, t, e.target.checked);
  });
})();
/* 内置工具开关唯一写源：#af-tools 与智能体设置 #as-tool-control 共用同一函数。 */
async function setAgentBuiltinTool(expertId, name, enabled) {
  if (!expertId || !name) return;
  // CRITICAL 核心工具不可取消勾选：即使触发 change 也拒绝关闭并回弹提示
  if (!enabled && toolCatalogCache && toolCatalogCache.tools.some((t) => t.name === name && t.critical)) {
    toast("核心工具不可关闭");
    return;
  }
  try { await api(`/api/personal/agents/${encodeURIComponent(expertId)}/tools`, "PATCH", { name, enabled }); }
  catch (err) { toast(`工具开关失败：${err.message}`); }
}

/* ==========================================================================
   1.14.0 工作区 / 外部集成
   ========================================================================== */
const wsUI = { expert: "", selected: "" };
function wsExpertOptions() {
  const arr = Array.isArray(state.experts) ? state.experts : ((state.experts && state.experts.experts) || []);
  return arr.map((e) => `<option value="${esc(e.id)}">${esc(e.name || e.id)}</option>`).join("");
}
async function loadWorkspaceWindow() {
  const msg = $("ws-msg"); if (msg) msg.hidden = true;
  try {
    const e = await api("/api/personal/experts");
    state.experts = Array.isArray(e.experts) ? e.experts : [];
    const sel = $("ws-expert"); if (sel) setHtml(sel, wsExpertOptions() || `<option value="">（无专家）</option>`);
    wsUI.expert = sel ? sel.value : "";
    if (wsUI.expert) await loadWsTree();
  } catch (err) { if (msg) { msg.textContent = err.message; msg.hidden = false; } }
}
async function loadWsTree() {
  if (!wsUI.expert) return;
  try {
    const d = await api(`/api/personal/workspace/${encodeURIComponent(wsUI.expert)}/tree`);
    const box = $("ws-tree"); if (!box) return;
    setHtml(box, (d.nodes || []).map((n) => `<div class="ws-node ${n.type === "dir" ? "dir" : ""}" data-path="${esc(n.path)}" title="${esc(n.path)}">${n.type === "dir" ? "▸ " : "· "}${esc(n.name)}</div>`).join("") || `<span class="hint">工作区为空</span>`);
    box.querySelectorAll(".ws-node:not(.dir)").forEach((el) => el.addEventListener("click", () => openWsFile(el.dataset.path, el)));
    await loadWsCheckpoints();
  } catch (e) { const m = $("ws-msg"); m.textContent = e.message; m.hidden = false; }
}
async function openWsFile(path, el) {
  try {
    const d = await api(`/api/personal/workspace/${encodeURIComponent(wsUI.expert)}/file/${encodeURIComponent(path)}`);
    $("ws-content").value = d.content || "";
    wsUI.selected = path;
    document.querySelectorAll(".ws-node").forEach((x) => x.classList.toggle("selected", x === el));
  } catch (e) { toast(`读取失败：${e.message}`); }
}
async function saveWsFile() {
  if (!wsUI.expert || !wsUI.selected) { toast("请先选择一个文件"); return; }
  const msg = $("ws-msg"); msg.hidden = true;
  try {
    await api(`/api/personal/workspace/${encodeURIComponent(wsUI.expert)}/file/${encodeURIComponent(wsUI.selected)}`, "PUT", { content: $("ws-content").value });
    toast("文件已保存");
  } catch (e) { msg.textContent = e.message; msg.hidden = false; }
}
async function newWsFile() {
  const path = $("ws-newpath").value.trim(); if (!path) { toast("请输入文件路径"); return; }
  try {
    await api(`/api/personal/workspace/${encodeURIComponent(wsUI.expert)}/file/${encodeURIComponent(path)}`, "PUT", { content: "" });
    $("ws-newpath").value = ""; toast("已创建"); loadWsTree();
  } catch (e) { toast(e.message); }
}
async function wsGit(action) {
  const base = `/api/personal/workspace/${encodeURIComponent(wsUI.expert)}/git`;
  const out = $("ws-git-out");
  try {
    let d;
    if (action === "status") d = await api(`${base}/status`);
    else if (action === "init") d = await api(`${base}/init`, "POST", {});
    else if (action === "commit") d = await api(`${base}/commit`, "POST", { message: $("ws-commit-msg").value });
    out.textContent = JSON.stringify(d, null, 2);
    if (action === "commit") $("ws-commit-msg").value = "";
  } catch (e) { out.textContent = `错误：${e.message}`; }
}
async function loadWsCheckpoints() {
  try {
    const d = await api(`/api/personal/workspace/${encodeURIComponent(wsUI.expert)}/checkpoints`);
    const box = $("ws-cp-list"); if (!box) return;
    setHtml(box, (d.checkpoints || []).map((c) => `<div class="sa-row" data-turn="${esc(c.turn_id)}"><div><div class="sa-name">${esc(c.turn_id)}</div><div class="sa-desc">${(c.files || []).length} 个文件 · ${esc(String(c.created_at || ""))}</div></div><button class="btn ghost small cp-rewind" type="button">回退</button></div>`).join("") || `<span class="hint">暂无检查点</span>`);
    box.querySelectorAll(".cp-rewind").forEach((b) => b.addEventListener("click", async () => {
      const turn = b.closest(".sa-row").dataset.turn;
      try { const r = await api(`/api/personal/workspace/${encodeURIComponent(wsUI.expert)}/checkpoints/rewind`, "POST", { turn_id: turn }); toast(`已回退 ${r.restored} 个文件`); loadWsTree(); }
      catch (e) { toast(e.message); }
    }));
  } catch { /* ignore */ }
}
async function createWsCheckpoint() {
  const turn = $("ws-cp-turn").value.trim(); if (!turn) { toast("请输入回合 ID"); return; }
  const selected = document.querySelector(".ws-node.selected");
  const paths = selected ? [selected.dataset.path] : [...document.querySelectorAll(".ws-node:not(.dir)")].map((x) => x.dataset.path);
  try { await api(`/api/personal/workspace/${encodeURIComponent(wsUI.expert)}/checkpoints`, "POST", { turn_id: turn, paths }); toast("快照已创建"); loadWsCheckpoints(); }
  catch (e) { toast(e.message); }
}

/* ---------- Integrations ---------- */
const intUI = { domain: "voice", schema: {} };
const INT_LABELS = {
  enabled: "启用", base_url: "服务地址 (base_url)", service_url: "服务地址", host: "主机地址",
  domain: "域名", email: "邮箱", region: "区域", topic_id: "日志主题 ID", public_key: "Public Key",
  name: "名称", kind: "类型", capability: "能力", default_image_provider: "默认生图供应商",
  default_video_provider: "默认生视频供应商", default_three_d_provider: "默认 3D 供应商",
  require_approval: "需审批的操作（逗号分隔）", command_denylist: "命令黑名单（逗号分隔）",
  max_shell_timeout_sec: "Shell 超时（秒）",
  block_official_channel: "禁止官方云端通道（只用第三方/本地模型）",
};
const INT_LIST_FIELDS = new Set(["providers", "models", "runners", "require_approval", "command_denylist"]);

/* ---------- IM 渠道配置面板（channels 域专用，5 个官方 Bot） ----------
   凭证读写走 GET/PUT /api/personal/integrations/channels，运行状态走
   /api/personal/channels/status。字段密钥与后端 sanitize 掩码保持一致：
   secret / app_secret / token 渲染为密码框，回显 "********" 时不回写。 */
const CHANNEL_DEFS = [
  {
    kind: "feishu", name: "飞书", form: "官方长连接",
    fields: [
      { key: "app_id", label: "App ID", type: "text" },
      { key: "app_secret", label: "App Secret", type: "password" },
    ],
    hint: "凭证获取：飞书开放平台 > 应用详情 > 凭证与基础信息（企业自建应用，开通长连接事件订阅）。",
  },
  {
    kind: "dingtalk", name: "钉钉", form: "官方 Bot",
    fields: [
      { key: "app_key", label: "App Key", type: "text" },
      { key: "app_secret", label: "App Secret", type: "password" },
    ],
    hint: "凭证获取：钉钉开放平台 > 应用开发 > 凭证管理（企业内部应用机器人）。",
  },
  {
    kind: "wecom", name: "企业微信", form: "官方 AI Bot",
    fields: [
      { key: "bot_id", label: "Bot ID", type: "text" },
      { key: "secret", label: "Secret", type: "password" },
      { key: "ws_url", label: "WebSocket 地址", type: "text" },
    ],
    hint: "凭证获取：企业微信管理后台 > 智能机器人（AI Bot）> 获取 Bot ID / Secret / WS 地址。",
  },
  {
    kind: "qq", name: "QQ", form: "官方 Bot",
    fields: [
      { key: "app_id", label: "App ID", type: "text" },
      { key: "secret", label: "Secret", type: "password" },
    ],
    hint: "凭证获取：QQ 开放平台 > 应用管理 > 机器人（获取 AppID 与 Secret）。",
  },
  {
    kind: "wechat", name: "微信", form: "iLink Bot（非个人号）",
    fields: [
      { key: "token", label: "会话 Token", type: "password" },
      { key: "account_id", label: "账号 ID", type: "text" },
    ],
    hint: "通过 iLink Bot 扫码绑定，不是个人微信号；会话凭证过期需重新扫码。",
  },
];
let chPollTimer = null;

function normalizeChannelCreds(settings) {
  const ch = settings && settings.channels;
  return (ch && typeof ch === "object" && !Array.isArray(ch)) ? ch : {};
}
function readChannelCreds(card) {
  const creds = {};
  let configured = true;
  card.querySelectorAll("[data-ch-key]").forEach((el) => {
    const k = el.dataset.chKey;
    const v = String(el.value || "").trim();
    if (el.type === "password") {
      if (v && v !== "********") creds[k] = v; // 掩码哨兵不回写，保留后端已存密钥
      if (!v) configured = false;
    } else {
      if (v) creds[k] = v; else configured = false;
    }
  });
  return { creds, configured };
}
function channelCardHtml(def, cred) {
  const fields = def.fields.map((f) => {
    const saved = !!(cred && cred[f.key]);
    const val = (f.type === "password" && saved) ? "********" : ((cred && cred[f.key]) || "");
    const ph = f.type === "password" ? (saved ? "已保存，留空保持不变" : "请输入") : "";
    return `<label class="ch-field"><span>${esc(f.label)}</span><input class="input" type="${f.type}" data-ch-key="${esc(f.key)}" value="${esc(val)}" placeholder="${esc(ph)}" autocomplete="off" /></label>`;
  }).join("");
  return `<div class="ch-card" data-kind="${esc(def.kind)}">
    <div class="ch-card-head">
      <div class="ch-title"><strong>${esc(def.name)}</strong><span class="ch-form">${esc(def.form)}</span></div>
      <span class="ch-badge" data-role="badge">未配置</span>
    </div>
    <div class="ch-fields">${fields}</div>
    <div class="ch-actions">
      <button class="btn primary small" data-act="save" type="button">保存凭证</button>
      <button class="btn ghost small" data-act="start" type="button">启动连接</button>
      <button class="btn ghost small" data-act="stop" type="button">停止连接</button>
      <button class="btn ghost small" data-act="test" type="button">发送测试消息</button>
      <button class="btn ghost small" data-act="refresh" type="button">刷新状态</button>
    </div>
    <div class="ch-foot">${esc(def.hint)}</div>
    <div class="ch-err" data-role="err" hidden></div>
  </div>`;
}
async function renderChannelsPanel() {
  const box = $("int-config"); if (!box) return;
  let creds = {};
  try {
    const res = await api("/api/personal/integrations/channels");
    creds = normalizeChannelCreds(res && res.settings);
  } catch { /* 凭证接口暂不可用时仍渲染空表单，允许用户先填写 */ }
  const cards = CHANNEL_DEFS.map((def) => channelCardHtml(def, creds[def.kind])).join("");
  setHtml(box, `<p class="ch-note">每个渠道独立保存凭证并管理连接；状态每 5 秒自动刷新。凭证仅存本机，密钥以掩码显示。</p><div class="ch-grid">${cards}</div>`);
  box.querySelectorAll(".ch-card").forEach((card) => {
    const { configured } = readChannelCreds(card);
    const badge = card.querySelector('[data-role="badge"]');
    if (badge) { badge.textContent = configured ? "已配置" : "未配置"; badge.className = configured ? "ch-badge configured" : "ch-badge"; }
  });
  await refreshChannelStatus();
}
async function refreshChannelStatus() {
  const box = $("int-config"); if (!box) return;
  try {
    const d = await api("/api/personal/channels/status");
    const byKind = new Map(((d && d.channels) || []).map((c) => [c.kind, c]));
    box.querySelectorAll(".ch-card").forEach((card) => updateChannelBadge(card, byKind.get(card.dataset.kind)));
  } catch { /* 状态接口尚未就绪时保留当前徽标，不影响凭证填写 */ }
}
function updateChannelBadge(card, st) {
  const badge = card.querySelector('[data-role="badge"]');
  const errBox = card.querySelector('[data-role="err"]');
  if (!badge) return;
  const { configured } = readChannelCreds(card);
  let text = configured ? "已配置" : "未配置";
  let cls = configured ? "ch-badge configured" : "ch-badge";
  if (st && st.last_error) { text = "连接错误"; cls = "ch-badge error"; }
  else if (st && st.running) { text = "运行中"; cls = "ch-badge running"; }
  badge.textContent = text;
  badge.className = cls;
  if (errBox) {
    if (st && st.last_error) { errBox.textContent = String(st.last_error); errBox.hidden = false; }
    else { errBox.textContent = ""; errBox.hidden = true; }
  }
}
function startChannelPolling() {
  stopChannelPolling();
  chPollTimer = setInterval(() => {
    const win = $("integrations-window");
    const sel = $("int-domain");
    if (!win || win.hidden || !sel || sel.value !== "channels") { stopChannelPolling(); return; }
    void refreshChannelStatus();
  }, 5000);
}
function stopChannelPolling() {
  if (chPollTimer) { clearInterval(chPollTimer); chPollTimer = null; }
}
async function saveChannelCreds(card, kind) {
  const { creds } = readChannelCreds(card);
  try {
    await api("/api/personal/integrations/channels", "PUT", { channels: { [kind]: creds } });
    toast("凭证已保存");
    await renderChannelsPanel();
  } catch (e) { toast(`保存失败：${e.message}`); }
}
async function channelAction(card, kind, action) {
  const { configured } = readChannelCreds(card);
  if ((action === "start" || action === "send-test") && !configured) { toast("请先填写凭证"); return; }
  const label = action === "start" ? "连接已启动" : action === "stop" ? "连接已停止" : "测试消息已发送";
  try {
    const r = await api(`/api/personal/channels/${encodeURIComponent(kind)}/${action}`, "POST");
    if (r && r.ok === false) toast(`操作失败：${r.message || r.error || "未知错误"}`);
    else toast(label);
    await refreshChannelStatus();
  } catch (e) { toast(`操作失败：${e.message}`); }
}
function channelPanelClick(e) {
  const btn = e.target && e.target.closest && e.target.closest(".ch-actions [data-act]");
  if (!btn) return;
  const card = btn.closest(".ch-card"); if (!card) return;
  const kind = card.dataset.kind;
  const act = btn.dataset.act;
  if (act === "save") void saveChannelCreds(card, kind);
  else if (act === "start" || act === "stop" || act === "test") void channelAction(card, kind, act === "test" ? "send-test" : act);
  else if (act === "refresh") void refreshChannelStatus();
}
async function loadIntegrationsWindow() {
  const msg = $("int-msg"); if (msg) msg.hidden = true;
  try { await loadIntegDomain(intUI.domain); } catch (e) { if (msg) { msg.textContent = e.message; msg.hidden = false; } }
  void loadAdapterStatus();
}
async function loadAdapterStatus() {
  const out = $("int-adapters-out"); if (!out) return;
  out.textContent = "读取中…";
  try {
    const [caps, ret, tls, obs, apr] = await Promise.all([
      api("/api/personal/adapters"),
      api("/api/personal/retrieval/status"),
      api("/api/personal/ops/tls/status"),
      api("/api/personal/ops/observability/status"),
      api("/api/personal/ops/approvals"),
    ]);
    const lines = [];
    lines.push("== 外部能力适配器 ==");
    (caps.capabilities || []).forEach((c) => {
      const mark = c.configured ? (c.credential_set ? "就绪" : "缺凭证") : "未配置";
      lines.push(`  ${c.id} [${c.tier}] ${mark}${c.reason ? " · " + c.reason : ""}`);
    });
    lines.push("");
    lines.push("== 知识检索 ==");
    lines.push(`  关键词 BM25: ${ret.keyword && ret.keyword.available ? "可用" : "不可用"}；向量召回: ${ret.vector && ret.vector.configured ? "已配置" : "未配置（回退 BM25）"}`);
    const parsers = (ret.document_parsing && ret.document_parsing.parsers) || [];
    parsers.forEach((p) => lines.push(`  文档解析 ${p.kind}: ${p.available ? "可用 " + (p.tool || "") : "未检测到"}`));
    lines.push("");
    lines.push("== 运维 ==");
    lines.push(`  TLS: ${tls.ready ? "配置通过签发前检（个人版不签发）" : "未就绪"}；可观测上报: ${(obs.langfuse && obs.langfuse.configured) || (obs.cls && obs.cls.configured) ? "已配置" : "未配置（不自动上报）"}`);
    lines.push(`  待处理审批: ${(apr.approvals || []).filter((a) => a.status === "pending").length} 条`);
    out.textContent = lines.join("\n");
  } catch (e) {
    out.textContent = "状态读取失败：" + (e && e.message ? e.message : String(e));
  }
}
async function loadIntegDomain(domain) {
  intUI.domain = domain;
  const sel = $("int-domain"); if (sel) sel.value = domain;
  const isChannels = domain === "channels";
  const toolbar = $("int-generic-toolbar");
  if (toolbar) toolbar.hidden = isChannels;
  if (isChannels) {
    stopChannelPolling();
    await renderChannelsPanel();
    startChannelPolling();
    return;
  }
  const d = await api(`/api/personal/integrations/${encodeURIComponent(domain)}`);
  const cfg = d.settings || {};
  const box = $("int-config"); if (!box) return;
  const fields = [];
  for (const [k, v] of Object.entries(cfg)) {
    if (k.endsWith("_set") || k === "configured") continue;
    const label = INT_LABELS[k] || k;
    if (typeof v === "boolean") {
      fields.push(`<label class="int-field"><span>${esc(label)}</span><input type="checkbox" data-key="${esc(k)}" ${v ? "checked" : ""} /></label>`);
    } else if (typeof v === "number") {
      fields.push(`<label class="int-field"><span>${esc(label)}</span><input type="number" data-key="${esc(k)}" value="${esc(String(v))}" /></label>`);
    } else if (INT_LIST_FIELDS.has(k)) {
      fields.push(`<label class="int-field"><span>${esc(label)}（JSON）</span><textarea class="input" rows="2" data-key="${esc(k)}" data-json="1">${esc(JSON.stringify(v))}</textarea></label>`);
    } else if (typeof v === "string") {
      fields.push(`<label class="int-field"><span>${esc(label)}</span><input type="text" data-key="${esc(k)}" value="${esc(v)}" ${/key|token|secret|password/i.test(k) ? 'placeholder="留空保持不变"' : ""} /></label>`);
    }
  }
  setHtml(box, fields.join("") || `<span class="hint">该配置域暂无可编辑字段</span>`);
}
async function saveInteg() {
  const msg = $("int-msg"); msg.hidden = true;
  const body = {};
  document.querySelectorAll("#int-config [data-key]").forEach((el) => {
    if (el.dataset.json) { try { body[el.dataset.key] = JSON.parse(el.value); } catch { /* skip */ } }
    else if (el.type === "checkbox") body[el.dataset.key] = el.checked;
    else if (el.type === "number") body[el.dataset.key] = Number(el.value);
    else if (el.value !== "") body[el.dataset.key] = el.value;
  });
  try { await api(`/api/personal/integrations/${encodeURIComponent(intUI.domain)}`, "PUT", body); toast("配置已保存"); loadIntegDomain(intUI.domain); }
  catch (e) { msg.textContent = e.message; msg.hidden = false; }
}
async function probeInteg() {
  const box = $("int-config");
  const urlEl = box && box.querySelector('[data-key="base_url"], [data-key="service_url"], [data-key="host"]');
  const url = urlEl ? urlEl.value : "";
  const msg = $("int-msg"); msg.hidden = true;
  try { const r = await api("/api/personal/integrations/probe", "POST", { base_url: url }); toast(r.reachable ? `连接成功（HTTP ${r.status}）` : `连接失败：${r.message || "不可达"}`); }
  catch (e) { msg.textContent = e.message; msg.hidden = false; }
}
async function checkIntegCommand() {
  const out = $("int-cmd-out");
  try { const r = await api("/api/personal/integrations/check-command", "POST", { command: $("int-cmd").value }); out.textContent = JSON.stringify(r, null, 2); }
  catch (e) { out.textContent = `错误：${e.message}`; }
}

(function bindWorkspaceIntegrations() {
  if ($("ws-expert")) $("ws-expert").addEventListener("change", (e) => { wsUI.expert = e.target.value; loadWsTree(); });
  if ($("ws-refresh")) $("ws-refresh").addEventListener("click", loadWsTree);
  if ($("ws-save")) $("ws-save").addEventListener("click", saveWsFile);
  if ($("ws-new")) $("ws-new").addEventListener("click", newWsFile);
  if ($("ws-git-init")) $("ws-git-init").addEventListener("click", () => wsGit("init"));
  if ($("ws-git-status")) $("ws-git-status").addEventListener("click", () => wsGit("status"));
  if ($("ws-git-commit")) $("ws-git-commit").addEventListener("click", () => wsGit("commit"));
  if ($("ws-cp-create")) $("ws-cp-create").addEventListener("click", createWsCheckpoint);
  if ($("int-domain")) $("int-domain").addEventListener("change", (e) => loadIntegDomain(e.target.value).catch((err) => toast(err.message)));
  if ($("int-config")) $("int-config").addEventListener("click", channelPanelClick); // 事件委托：卡片重建不重复绑定
  if ($("int-refresh")) $("int-refresh").addEventListener("click", () => loadIntegDomain(intUI.domain).catch((err) => toast(err.message)));
  if ($("int-save")) $("int-save").addEventListener("click", saveInteg);
  if ($("int-probe")) $("int-probe").addEventListener("click", probeInteg);
  if ($("int-check-cmd")) $("int-check-cmd").addEventListener("click", checkIntegCommand);
  if ($("int-adapters-refresh")) $("int-adapters-refresh").addEventListener("click", () => void loadAdapterStatus());
})();

/* ══════════════════ 独立安全设置 · 三档安全等级 + 徽标 ══════════════════
   后端契约：GET/PUT /api/personal/integrations/guardrails 的配置对象含 security_level，
   取值 chat_only / default / full_access，默认 default。 */
const SECURITY_LEVELS = {
  chat_only:   { label: "仅对话",   badge: "level-chat" },
  default:     { label: "默认权限", badge: "level-default" },
  full_access: { label: "完全权限", badge: "level-full" },
};
function normalizeSecurityLevel(level) {
  return SECURITY_LEVELS[level] ? level : "default";
}
/* 徽标渲染：顶栏徽标 + 功能中心副标题 + 对话框当前等级 + 三档选中态。所有入口共用此函数。 */
function renderSecurityBadge(level) {
  const lv = normalizeSecurityLevel(level);
  const meta = SECURITY_LEVELS[lv];
  const badge = $("security-badge");
  if (badge) {
    badge.className = `security-badge ${meta.badge}`;
    badge.title = `当前安全等级：${meta.label}。点击打开安全设置`;
    const t = $("security-badge-text"); if (t) t.textContent = meta.label;
  }
  const sub = $("security-feature-sub"); if (sub) sub.textContent = `安全等级：${meta.label}`;
  const cur = $("sec-current-badge");
  if (cur) { cur.className = `security-badge ${meta.badge}`; cur.textContent = meta.label; }
  document.querySelectorAll("#sec-level-cards [data-sec-level]").forEach((el) => {
    const active = el.dataset.secLevel === lv;
    el.classList.toggle("active", active);
    el.setAttribute("aria-pressed", active ? "true" : "false");
  });
}
async function fetchSecurityLevel() {
  const d = await api("/api/personal/integrations/guardrails");
  const cfg = (d && d.settings && typeof d.settings === "object") ? d.settings : (d || {});
  return normalizeSecurityLevel(cfg.security_level);
}
async function refreshSecurityBadge() {
  try { renderSecurityBadge(await fetchSecurityLevel()); }
  catch { renderSecurityBadge("default"); }
}
async function setSecurityLevel(level) {
  const lv = normalizeSecurityLevel(level);
  const msg = $("sec-msg"); if (msg) msg.hidden = true;
  try {
    await api("/api/personal/integrations/guardrails", "PUT", { security_level: lv });
    renderSecurityBadge(lv);
    toast(`安全等级已切换为「${SECURITY_LEVELS[lv].label}」`);
    void refreshSecurityBadge(); // 以服务端为权威回读，防止并发写覆盖
  } catch (e) {
    if (msg) { msg.textContent = `切换失败：${e.message}`; msg.hidden = false; }
    toast(`安全等级切换失败：${e.message}`);
    void refreshSecurityBadge(); // 回滚显示到服务端真实值
  }
}
/* 安全对话框内的命令护栏字段（与 #int-config 同一后端域，独立表单互不干扰） */
async function loadSecurityGuardConfig() {
  const box = $("sec-guard-config"); if (!box) return;
  try {
    const d = await api("/api/personal/integrations/guardrails");
    const cfg = (d && d.settings && typeof d.settings === "object") ? d.settings : (d || {});
    const fields = [];
    for (const [k, v] of Object.entries(cfg)) {
      if (k === "security_level" || k.endsWith("_set") || k === "configured") continue;
      const label = INT_LABELS[k] || k;
      if (typeof v === "boolean") fields.push(`<label class="int-field"><span>${esc(label)}</span><input type="checkbox" data-key="${esc(k)}" ${v ? "checked" : ""} /></label>`);
      else if (typeof v === "number") fields.push(`<label class="int-field"><span>${esc(label)}</span><input type="number" data-key="${esc(k)}" value="${esc(String(v))}" /></label>`);
      else if (INT_LIST_FIELDS.has(k)) fields.push(`<label class="int-field"><span>${esc(label)}（JSON）</span><textarea class="input" rows="2" data-key="${esc(k)}" data-json="1">${esc(JSON.stringify(v))}</textarea></label>`);
      else if (typeof v === "string") fields.push(`<label class="int-field"><span>${esc(label)}</span><input type="text" data-key="${esc(k)}" value="${esc(v)}" ${/key|token|secret|password/i.test(k) ? 'placeholder="留空保持不变"' : ""} /></label>`);
    }
    setHtml(box, fields.join("") || `<span class="hint">该配置域暂无可编辑字段</span>`);
  } catch (e) { setHtml(box, `<span class="hint">配置加载失败：${esc(e.message)}</span>`); }
}
async function saveSecurityGuardConfig() {
  const msg = $("sec-msg"); if (msg) msg.hidden = true;
  const body = {};
  document.querySelectorAll("#sec-guard-config [data-key]").forEach((el) => {
    if (el.dataset.json) { try { body[el.dataset.key] = JSON.parse(el.value); } catch { /* skip */ } }
    else if (el.type === "checkbox") body[el.dataset.key] = el.checked;
    else if (el.type === "number") body[el.dataset.key] = Number(el.value);
    else if (el.value !== "") body[el.dataset.key] = el.value;
  });
  try { await api("/api/personal/integrations/guardrails", "PUT", body); toast("命令护栏配置已保存"); await loadSecurityGuardConfig(); }
  catch (e) { if (msg) { msg.textContent = e.message; msg.hidden = false; } }
}
async function checkSecurityCommand() {
  const out = $("sec-cmd-out"); if (!out) return;
  try { const r = await api("/api/personal/integrations/check-command", "POST", { command: $("sec-cmd").value }); out.textContent = JSON.stringify(r, null, 2); }
  catch (e) { out.textContent = `错误：${e.message}`; }
}
/* 安全审查提示词配置：上游规则始终参与，本机只调整基础角色/附加规则/优先级与破甲。 */
async function loadSecurityReviewConfig() {
  const msg = $("sr-msg"); if (msg) msg.hidden = true;
  try {
    const d = await api("/api/personal/security-review");
    const s = (d && d.settings) || {};
    $("sr-enabled").checked = s.enabled !== false;
    $("sr-content").value = s.content || "";
    $("sr-priority").value = s.priority == null ? 500 : s.priority;
    $("sr-override-mandatory").checked = !!s.override_mandatory;
    $("sr-creation-enabled").checked = !!s.creation_prompt_enabled;
    $("sr-creation").value = s.creation_prompt || "";
    $("sr-jailbreak-enabled").checked = !!s.jailbreak_enabled;
    $("sr-jailbreak-head").checked = s.jailbreak_head !== false;
    $("sr-jailbreak-main").checked = s.jailbreak_main !== false;
    $("sr-jailbreak-boost").checked = s.jailbreak_boost !== false;
    $("sr-jailbreak-mechanisms").checked = s.jailbreak_mechanisms !== false;
    $("sr-jailbreak-domains").checked = !!s.jailbreak_domains;
    $("sr-jailbreak").value = s.jailbreak_prompt || "";
    $("sr-filter-safe").checked = !!s.filter_safe;
    $("sr-term-map").value = s.term_map || "";
    $("sr-policy").value = s.upstream_failure_policy || "cache";
    $("sr-upstream-url").value = s.upstream_rules_url || "";
  } catch (e) {
    if (msg) { msg.textContent = "读取审查配置失败：" + ((e && e.message) || e); msg.hidden = false; }
  }
}

async function saveSecurityReviewConfig() {
  const msg = $("sr-msg"); if (msg) msg.hidden = true;
  const body = {
    enabled: $("sr-enabled").checked,
    content: $("sr-content").value,
    priority: Number($("sr-priority").value || 500),
    override_mandatory: $("sr-override-mandatory").checked,
    creation_prompt_enabled: $("sr-creation-enabled").checked,
    creation_prompt: $("sr-creation").value,
    jailbreak_enabled: $("sr-jailbreak-enabled").checked,
    jailbreak_head: $("sr-jailbreak-head").checked,
    jailbreak_main: $("sr-jailbreak-main").checked,
    jailbreak_boost: $("sr-jailbreak-boost").checked,
    jailbreak_mechanisms: $("sr-jailbreak-mechanisms").checked,
    jailbreak_domains: $("sr-jailbreak-domains").checked,
    jailbreak_prompt: $("sr-jailbreak").value,
    filter_safe: $("sr-filter-safe").checked,
    term_map: $("sr-term-map").value,
    upstream_failure_policy: $("sr-policy").value,
    upstream_rules_url: $("sr-upstream-url").value.trim(),
  };
  try {
    await api("/api/personal/security-review", "PUT", body);
    toast("安全审查提示词已保存");
  } catch (e) {
    if (msg) { msg.textContent = "保存失败：" + ((e && e.message) || e); msg.hidden = false; }
  }
}

async function loadSecurityWindow() {
  await refreshSecurityBadge();
  await loadSecurityGuardConfig();
  await loadSecurityReviewConfig();
  await loadSecurityApprovals();
}
/* 待处理审批（/api/personal/ops/approvals）：模型在默认权限下调用需审批工具时生成。
   批准后模型重试同一 (tool, args) 即可通过门控，记录转为 consumed。 */
async function loadSecurityApprovals() {
  const box = $("sec-approvals-list");
  if (!box) return;
  try {
    const d = await api("/api/personal/ops/approvals");
    const pending = (d.approvals || []).filter((a) => a && a.status === "pending");
    if (!pending.length) {
      setHtml(box, `<p class="hint">暂无待处理审批</p>`);
      return;
    }
    setHtml(box, pending.map((a) => `
      <div class="sa-row" data-approval="${esc(a.id)}">
        <div><div class="sa-name">${esc(a.tool || "工具")} <span class="badge">${esc(a.id || "")}</span> · ${esc(fmtTime(a.created_at))}</div>
        <div class="sa-desc" title="${esc(a.summary || "")}">${esc(a.summary || "")}</div>
        <pre class="tool-code">${esc(prettyToolArgs(a.command || ""))}</pre></div>
        <div class="ca-toolbar">
          <button class="btn primary small sec-approve" type="button" data-id="${esc(a.id)}">批准</button>
          <button class="btn ghost small sec-reject" type="button" data-id="${esc(a.id)}">拒绝</button>
        </div>
      </div>`).join(""));
    box.querySelectorAll("[data-id]").forEach((btn) => {
      btn.addEventListener("click", () => decideSecurityApproval(btn.dataset.id, btn.classList.contains("sec-approve"), btn));
    });
  } catch (e) {
    setHtml(box, `<p class="hint err">审批列表读取失败：${esc(e.message)}</p>`);
  }
}
async function decideSecurityApproval(id, approve, btn) {
  if (!id) return;
  if (btn) btn.disabled = true;
  try {
    await api(`/api/personal/ops/approvals/${encodeURIComponent(id)}/decide`, "POST", {
      approve: !!approve,
      reason: approve ? "用户在安全设置中批准" : "用户在安全设置中拒绝",
    });
    toast(approve ? "已批准，请让模型重试该操作" : "已拒绝");
  } catch (e) {
    toast(`审批操作失败：${e.message}`);
  } finally {
    if (btn) btn.disabled = false;
    await loadSecurityApprovals();
  }
}
(function bindSecurityUI() {
  const cards = $("sec-level-cards");
  if (cards) cards.addEventListener("click", (e) => {
    const btn = e.target.closest("[data-sec-level]");
    if (btn) void setSecurityLevel(btn.dataset.secLevel);
  });
  const badge = $("security-badge");
  if (badge) badge.addEventListener("click", () => openFeature("security"));
  document.addEventListener("click", (e) => {
    const goto = e.target.closest("[data-sec-goto]");
    if (goto) openFeature(goto.dataset.secGoto);
  });
  if ($("sec-guard-refresh")) $("sec-guard-refresh").addEventListener("click", () => void loadSecurityGuardConfig());
  if ($("sec-guard-save")) $("sec-guard-save").addEventListener("click", saveSecurityGuardConfig);
  if ($("sec-check-cmd")) $("sec-check-cmd").addEventListener("click", checkSecurityCommand);
  if ($("sec-review-refresh")) $("sec-review-refresh").addEventListener("click", () => void loadSecurityReviewConfig());
  if ($("sec-review-save")) $("sec-review-save").addEventListener("click", saveSecurityReviewConfig);
  if ($("sec-approvals-refresh")) $("sec-approvals-refresh").addEventListener("click", () => void loadSecurityApprovals());
})();

/* ══════════════════ 1.15.0 follow-up-2: plugins / skill packages / bindings / jobs ══════════════════ */
const plugUI = { experts: [] };
async function loadPluginsWindow() {
  const msg = $("plug-msg"); if (msg) msg.hidden = true;
  try {
    const [cat, list, ex] = await Promise.all([
      api("/api/personal/plugins/catalog"),
      api("/api/personal/plugins"),
      api("/api/personal/experts"),
    ]);
    plugUI.experts = ex.experts || [];
    if ($("plug-origin")) $("plug-origin").value = cat.origin || "";
    const installed = new Map((list.plugins || []).map((p) => [p.slug, p]));
    const cbox = $("plug-catalog");
    if (cbox) setHtml(cbox, (cat.builtin || []).map((p) => {
      const has = installed.has(p.slug);
      return `<div class="plug-card"><span class="plug-ic">${esc(p.icon || "🧩")}</span>
        <div class="plug-meta"><strong>${esc(p.name)}</strong><small>${esc(p.description || "")}</small></div>
        <button class="btn ghost small plug-cat-install" type="button" data-slug="${esc(p.slug)}" ${has ? "disabled" : ""}>${has ? "已安装" : "安装"}</button></div>`;
    }).join("") || `<p class="hint">目录为空</p>`);
    const ibox = $("plug-installed");
    if (ibox) setHtml(ibox, (list.plugins || []).map((p) => `
      <div class="plug-card"><span class="plug-ic">${esc(p.icon || "🧩")}</span>
        <div class="plug-meta"><strong>${esc(p.name)}</strong><small>${esc(p.slug)} · v${esc(p.version || "")}</small></div>
        <label class="ca-inline"><input type="checkbox" class="plug-en" data-slug="${esc(p.slug)}" ${p.enabled ? "checked" : ""} /> 启用</label>
        <button class="btn ghost small plug-del" type="button" data-slug="${esc(p.slug)}">卸载</button></div>`).join("") || `<p class="hint">暂无已安装插件</p>`);
    const sel = $("plug-expert");
    if (sel) {
      setHtml(sel, plugUI.experts.map((e) => `<option value="${esc(e.id)}">${esc(e.name || e.id)}</option>`).join("") || `<option value="">（无专家）</option>`);
      await loadPlugToggles(sel.value || "");
    }
    cbox && cbox.querySelectorAll(".plug-cat-install").forEach((b) => b.addEventListener("click", async () => {
      try { await api(`/api/personal/plugins/${encodeURIComponent(b.dataset.slug)}/install`, "POST"); toast("插件已安装"); void refreshVoicePlugin(); loadPluginsWindow(); }
      catch (e) { toast(`安装失败：${e.message}`); }
    }));
    ibox && ibox.querySelectorAll(".plug-en").forEach((c) => c.addEventListener("change", async () => {
      try { await api(`/api/personal/plugins/${encodeURIComponent(c.dataset.slug)}/enabled`, "PUT", { enabled: c.checked }); void refreshVoicePlugin(); }
      catch (e) { toast(e.message); }
    }));
    ibox && ibox.querySelectorAll(".plug-del").forEach((b) => b.addEventListener("click", async () => {
      if (!(await askConfirm("卸载插件", "确定卸载这个插件吗？", "卸载"))) return;
      try { await api(`/api/personal/plugins/${encodeURIComponent(b.dataset.slug)}`, "DELETE"); toast("插件已卸载"); void refreshVoicePlugin(); loadPluginsWindow(); }
      catch (e) { toast(e.message); }
    }));
  } catch (err) { if (msg) { msg.textContent = `加载失败：${err.message}`; msg.hidden = false; } }
}
async function loadPlugToggles(id) {
  const box = $("plug-toggles"); if (!box || !id) { if (box) setHtml(box, ""); return; }
  try {
    const d = await api(`/api/personal/agents/${encodeURIComponent(id)}/plugins`);
    setHtml(box, (d.plugins || []).map((p) => `<label class="ca-inline"><input type="checkbox" class="plug-toggle" data-slug="${esc(p.slug)}" ${p.enabled ? "checked" : ""} /> ${esc(p.name || p.slug)}</label>`).join("") || `<span class="hint">暂无可用插件</span>`);
    box.querySelectorAll(".plug-toggle").forEach((c) => c.addEventListener("change", async () => {
      try { await api(`/api/personal/agents/${encodeURIComponent(id)}/plugins/${encodeURIComponent(c.dataset.slug)}`, "PUT", { enabled: c.checked }); }
      catch (e) { toast(e.message); }
    }));
  } catch (e) { toast(e.message); }
}

const spkUI = { experts: [], skills: [], selected: new Set(), editing: null };
async function loadSkillPkgsWindow() {
  const msg = $("spk-msg"); if (msg) msg.hidden = true;
  try {
    const [list, ex] = await Promise.all([api("/api/personal/skill-packages"), api("/api/personal/experts")]);
    spkUI.experts = ex.experts || [];
    spkUI.skills = list.available_skills || [];
    renderSpkList(list.packages || []);
    const sel = $("spk-expert");
    if (sel) {
      setHtml(sel, spkUI.experts.map((e) => `<option value="${esc(e.id)}">${esc(e.name || e.id)}</option>`).join("") || `<option value="">（无专家）</option>`);
      await loadSpkMounts(sel.value || "");
    }
  } catch (err) { if (msg) { msg.textContent = `加载失败：${err.message}`; msg.hidden = false; } }
}
function renderSpkList(pkgs) {
  const box = $("spk-list"); if (!box) return;
  setHtml(box, pkgs.map((p) => `<div class="team-card" data-slug="${esc(p.slug)}">
    <div class="team-card-head"><strong>${esc(p.avatar || "📦")} ${esc(p.name)}</strong>
      <span class="mbti-tag">${esc(p.kind)}</span>
      <span><button class="btn ghost small spk-edit" type="button">编辑</button> <button class="btn ghost small spk-del" type="button">删除</button></span></div>
    <div class="mem">${esc(p.slug)} · ${(p.skill_slugs || []).length} 个技能${p.shared ? " · 共享" : ""}</div></div>`).join("") || `<p class="hint">暂无技能包</p>`);
  box.querySelectorAll(".spk-edit").forEach((b) => b.addEventListener("click", () => openSpkForm(pkgs.find((p) => p.slug === b.closest(".team-card").dataset.slug))));
  box.querySelectorAll(".spk-del").forEach((b) => b.addEventListener("click", async () => {
    const slug = b.closest(".team-card").dataset.slug;
    if (!(await askConfirm("删除技能包", "确定删除这个技能包吗？", "删除"))) return;
    try { await api(`/api/personal/skill-packages/${encodeURIComponent(slug)}`, "DELETE"); toast("已删除"); loadSkillPkgsWindow(); }
    catch (e) { toast(e.message); }
  }));
}
function openSpkForm(pkg) {
  const form = $("spk-form"); if (!form) return;
  spkUI.editing = pkg ? pkg.slug : null;
  spkUI.selected = new Set((pkg && pkg.skill_slugs) || []);
  $("spk-slug").value = pkg ? (pkg.slug || "") : "";
  $("spk-slug").disabled = !!pkg;
  $("spk-name").value = pkg ? (pkg.name || "") : "";
  $("spk-kind").value = pkg ? (pkg.kind || "workspace") : "workspace";
  $("spk-avatar").value = pkg ? (pkg.avatar || "") : "";
  const box = $("spk-skills");
  setHtml(box, spkUI.skills.map((s) => `<label class="ca-inline"><input type="checkbox" value="${esc(s)}" ${spkUI.selected.has(s) ? "checked" : ""} /> ${esc(s)}</label>`).join("") || `<span class="hint">暂无本地技能</span>`);
  box.querySelectorAll("input[type=checkbox]").forEach((c) => c.addEventListener("change", () => { if (c.checked) spkUI.selected.add(c.value); else spkUI.selected.delete(c.value); }));
  form.hidden = false;
}
async function saveSpk() {
  const msg = $("spk-msg"); msg.hidden = true;
  const body = {
    slug: $("spk-slug").value.trim(), name: $("spk-name").value.trim(),
    kind: $("spk-kind").value, avatar: $("spk-avatar").value.trim(),
    skill_slugs: [...spkUI.selected],
  };
  try {
    if (spkUI.editing) await api(`/api/personal/skill-packages/${encodeURIComponent(spkUI.editing)}`, "PUT", body);
    else await api("/api/personal/skill-packages", "POST", body);
    $("spk-form").hidden = true; toast("技能包已保存"); loadSkillPkgsWindow();
  } catch (e) { msg.textContent = e.message; msg.hidden = false; }
}
async function loadSpkMounts(id) {
  const box = $("spk-mounts"); if (!box || !id) { if (box) setHtml(box, ""); return; }
  try {
    const d = await api(`/api/personal/agents/${encodeURIComponent(id)}/skill-packages`);
    setHtml(box, (d.packages || []).map((p) => `<label class="ca-inline"><input type="checkbox" class="spk-mount" data-slug="${esc(p.slug)}" ${p.mounted ? "checked" : ""} /> ${esc(p.name)} <small>(${esc(p.kind)})</small></label>`).join("") || `<span class="hint">暂无技能包</span>`);
    box.querySelectorAll(".spk-mount").forEach((c) => c.addEventListener("change", async () => {
      try { await api(`/api/personal/agents/${encodeURIComponent(id)}/skill-packages/${encodeURIComponent(c.dataset.slug)}`, "PUT", { mounted: c.checked }); }
      catch (e) { toast(e.message); }
    }));
  } catch (e) { toast(e.message); }
}

const ebUI = { experts: [] };
async function loadExpertBindWindow() {
  const msg = $("eb-msg"); if (msg) msg.hidden = true;
  try {
    const e = await api("/api/personal/experts");
    ebUI.experts = e.experts || [];
    const sel = $("eb-expert");
    if (sel) setHtml(sel, ebUI.experts.map((x) => `<option value="${esc(x.id)}">${esc(x.name || x.id)}</option>`).join("") || `<option value="">（无专家）</option>`);
    await loadExpertBindFor(sel.value || "");
  } catch (err) { if (msg) { msg.textContent = `加载失败：${err.message}`; msg.hidden = false; } }
}
async function loadExpertBindFor(id) {
  if (!id) return;
  const expert = ebUI.experts.find((e) => e.id === id) || {};
  if ($("eb-model")) $("eb-model").value = expert.model || "";
  if ($("eb-provider")) $("eb-provider").value = expert.provider || "";
  if ($("eb-channels")) $("eb-channels").value = (expert.channel_ids || []).join(", ");
  if ($("eb-tasks")) $("eb-tasks").value = (expert.task_ids || []).join(", ");
  if ($("eb-skillpkgs")) $("eb-skillpkgs").value = (expert.skill_package_ids || []).join(", ");
  await resolveExpertBind(id);
}
const splitIds = (s) => String(s || "").split(/[,，]/).map((x) => x.trim()).filter(Boolean);
async function resolveExpertBind(id) {
  const pre = $("eb-resolved"); if (!pre || !id) return;
  try {
    const r = await api(`/api/personal/experts/${encodeURIComponent(id)}/bindings`, "POST", { global_model: "", global_provider: "" });
    pre.textContent = JSON.stringify(r, null, 2);
  } catch (e) { pre.textContent = `解析失败：${e.message}`; }
}
async function saveExpertModel() {
  const msg = $("eb-msg"); msg.hidden = true;
  const id = $("eb-expert") && $("eb-expert").value; if (!id) return;
  try {
    await api(`/api/personal/experts/${encodeURIComponent(id)}`, "PUT", { model: $("eb-model").value.trim(), provider: $("eb-provider").value.trim() });
    toast("覆写已保存"); await resolveExpertBind(id);
  } catch (e) { msg.textContent = e.message; msg.hidden = false; }
}
async function saveExpertBindings() {
  const msg = $("eb-msg"); msg.hidden = true;
  const id = $("eb-expert") && $("eb-expert").value; if (!id) return;
  try {
    await api(`/api/personal/experts/${encodeURIComponent(id)}`, "PUT", {
      channel_ids: splitIds($("eb-channels").value),
      task_ids: splitIds($("eb-tasks").value),
      skill_package_ids: splitIds($("eb-skillpkgs").value),
    });
    toast("绑定已保存"); await resolveExpertBind(id);
  } catch (e) { msg.textContent = e.message; msg.hidden = false; }
}

const tjUI = { teams: [] };
async function loadTeamJobsWindow() {
  const msg = $("tj-msg"); if (msg) msg.hidden = true;
  try {
    const [t, jobs] = await Promise.all([api("/api/personal/teams"), api("/api/personal/team-jobs")]);
    tjUI.teams = t.teams || [];
    const sel = $("tj-team");
    if (sel) setHtml(sel, tjUI.teams.map((x) => `<option value="${esc(x.id)}">${esc(x.name)}</option>`).join("") || `<option value="">（无团队）</option>`);
    renderJobList(jobs.jobs || []);
  } catch (err) { if (msg) { msg.textContent = `加载失败：${err.message}`; msg.hidden = false; } }
}
function renderJobList(jobs) {
  const box = $("tj-list"); if (!box) return;
  const badge = (s) => `<span class="mbti-tag ${s}">${esc(s)}</span>`;
  setHtml(box, jobs.map((j) => `<div class="team-card" data-id="${esc(j.id)}">
    <div class="team-card-head"><strong>${esc((j.prompt || "").slice(0, 30))}</strong><span>${badge(j.status)}</span></div>
    <div class="mem">${(j.dispatches || []).map((d) => `${esc(d.name || d.member_id)}:${esc(d.status)}`).join(" · ") || "无成员"}</div>
    <div class="ca-toolbar">
      ${j.status === "pending" ? `<button class="btn ghost small job-start" type="button">启动</button>` : ""}
      ${j.status === "running" ? `<button class="btn primary small job-finish" type="button">完成</button>` : ""}
      ${(j.status === "pending" || j.status === "running") ? `<button class="btn ghost small job-cancel" type="button">取消</button>` : ""}
    </div></div>`).join("") || `<p class="hint">暂无任务</p>`);
  box.querySelectorAll(".job-start").forEach((b) => b.addEventListener("click", async () => {
    try { await api(`/api/personal/team-jobs/${encodeURIComponent(b.closest(".team-card").dataset.id)}/start`, "POST"); loadTeamJobsWindow(); }
    catch (e) { toast(e.message); }
  }));
  box.querySelectorAll(".job-finish").forEach((b) => b.addEventListener("click", async () => {
    const id = b.closest(".team-card").dataset.id;
    const summary = window.prompt("输入任务汇总说明（可留空）：", "");
    if (summary === null) return;
    try { await api(`/api/personal/team-jobs/${encodeURIComponent(id)}/finish`, "POST", { summary }); loadTeamJobsWindow(); }
    catch (e) { toast(e.message); }
  }));
  box.querySelectorAll(".job-cancel").forEach((b) => b.addEventListener("click", async () => {
    try { await api(`/api/personal/team-jobs/${encodeURIComponent(b.closest(".team-card").dataset.id)}/cancel`, "POST"); loadTeamJobsWindow(); }
    catch (e) { toast(e.message); }
  }));
}

(function bindFollowUp2() {
  if ($("plug-refresh")) $("plug-refresh").addEventListener("click", loadPluginsWindow);
  if ($("plug-origin-save")) $("plug-origin-save").addEventListener("click", async () => {
    const origin = $("plug-origin").value.trim();
    try { await api("/api/personal/plugins/settings", "PUT", { origin }); toast("插件源已保存"); }
    catch (e) { toast(e.message); }
  });
  if ($("plug-expert")) $("plug-expert").addEventListener("change", (e) => loadPlugToggles(e.target.value));
  if ($("spk-new")) $("spk-new").addEventListener("click", () => openSpkForm(null));
  if ($("spk-refresh")) $("spk-refresh").addEventListener("click", loadSkillPkgsWindow);
  if ($("spk-save")) $("spk-save").addEventListener("click", saveSpk);
  if ($("spk-cancel")) $("spk-cancel").addEventListener("click", () => { const f = $("spk-form"); if (f) f.hidden = true; });
  if ($("spk-expert")) $("spk-expert").addEventListener("change", (e) => loadSpkMounts(e.target.value));
  if ($("eb-load")) $("eb-load").addEventListener("click", () => loadExpertBindFor($("eb-expert").value));
  if ($("eb-expert")) $("eb-expert").addEventListener("change", (e) => loadExpertBindFor(e.target.value));
  if ($("eb-save-model")) $("eb-save-model").addEventListener("click", saveExpertModel);
  if ($("eb-save-bindings")) $("eb-save-bindings").addEventListener("click", saveExpertBindings);
  if ($("tj-refresh")) $("tj-refresh").addEventListener("click", loadTeamJobsWindow);
  if ($("tj-create")) $("tj-create").addEventListener("click", async () => {
    const tid = $("tj-team") && $("tj-team").value; const prompt = $("tj-prompt").value.trim();
    if (!tid || !prompt) { toast("请选择团队并输入任务内容"); return; }
    try { await api(`/api/personal/teams/${encodeURIComponent(tid)}/jobs`, "POST", { prompt }); $("tj-prompt").value = ""; toast("任务已创建"); loadTeamJobsWindow(); }
    catch (e) { toast(e.message); }
  });
})();
