# 官方 WorkBuddy 智能体设置 → FerriOcto 设置界面 迁移映射设计

- 日期：2026-12-16
- 目标版本：FerriOcto 个人版 1.17.0（Rust + Electron + 原生 personal-ui）
- 权威输入：研究员 asar 解包实测的官方 17 项智能体设置（去重）
- 文档性质：仅设计，不含代码改动。落地由前端工程师 / 后端工程师按下文文件集分工执行。

## 0. 已拍板决策（不可重开）

1. **全部迁移**：17 项全部出现在设置界面，保留官方名称、配置项、默认值、启用状态、排序、交互类型。
2. **云端/原生项给本地替代**：依赖云端/原生运行时/账号绑定的项不做"假开关"，给心智最接近的本地实现；无替代的明确标注"不可用"。
3. **复用现有项、不新增重复控件**：已有等价能力映射到现有控件/状态；"一套数据、按官方形态组织"，只补真正缺失项，避免两套控件/两份数据不一致。

工程抓手：本地离线优先（替代方案零网络/零账号）；沿用 personal-ui 既有控件样式与 `ferriocto.settings.v1` 持久化；不引入新框架/新 localStorage 键。

---

## 1. 十七项逐项映射表（最关键）

### 1.1 图例

- **复用**：指向既有控件/状态/API，官方名称作为 label，底层仍写既有 key。
- **本地替代**：官方原项不可用，给真实可落地的本地实现（新字段或既有能力），不是假开关。
- **不可用**：无本地替代，明确文案，控件置灰不可操作。
- **权威数据源**：每项唯一数据源，其他位置只做镜像/视图，禁止第二份存储。

### 1.2 映射表

`{name}` 一律渲染为产品名 **FerriOcto**。

| # | 官方名称 / 锚点 | 判定 | 复用控件 / 状态（精确）或本地替代 | 权威数据源 | 默认值 | 交互类型 |
|---|---|---|---|---|---|---|
| 1 | 智能体团队管理 `settings-agent-teams` | 本地替代 | 新增开关**镜像到既有「专家团队 / 团队任务」功能**：禁用时 `openFeature("teams"/"teamjobs")` 拦截 + 隐藏对应 feature-item。字段 `state.settings.agent.teamsEnabled`（§3 新增） | `ferriocto.settings.v1 → agent.teamsEnabled`（唯一）；团队数据仍在 `/api/personal/teams` | 官方禁用；个人版建议启用（偏差，见 §5/R3） | 下拉（启用/禁用） |
| 2 | 经济模式 `settings-economy-mode` | 本地替代 | 新增字段 `agent.economyMode`；开启时 `buildChatBody()` 把推理 effort 钳制为 `minimal`、优先 variant lite 模型（既有 `state.peVariant` / `/api/personal/prompt-enhance`）。官方 `cb-max-mode-enabled` 存**反值**，本设计存正值：`cb-max-mode-enabled === !agent.economyMode` | `ferriocto.settings.v1 → agent.economyMode` | 个人版开（官方个人版默认开） | Switch |
| 3 | Agent 全应用检索 `settings-all-app-search` | **不可用 + 本地替代** | 原项依赖服务端偏好 `agent.cross_app_search.enabled` + feature gate + 账号绑定 → 禁用下拉，文案"需云端账号与全应用索引，个人版不可用"。替代开关"本地知识库检索（替代）"绑定 `agent.localSearchEnabled`，作用=控制是否向对话注入本地知识库召回内容 | 替代源 `ferriocto.settings.v1 → agent.localSearchEnabled` | 官方 true → 替代默认开 | 官方下拉置灰 + 替代 Switch |
| 4 | 电脑操控(Beta) `settings-computer-use` | **不可用 + 本地替代** | 原生运行时（安装+特性开关），不移植。"安装/开关"置灰，文案"个人版不提供系统级电脑操控"。替代：跳转「专家工作区」（文件树/Git，`workspace-window`）+「命令护栏」（`integrations-window` → `guardrails`） | 替代源既有：workspace API + `/api/personal/integrations/guardrails` | 官方关 → 显示关 | 安装+开关置灰 + 替代入口 |
| 5 | 禁止 {name} 操作的应用 `computer-use-blocked-apps-settings` | **不可用 + 本地替代**（#4 子项，缩进展示） | 原项依赖 `wb.computerUse.getBlockedApps` → 应用选择器置灰，文案"依赖电脑操控，不可用"。替代：①每专家内置工具开关 `#af-tools`（`disabled_builtin`，7 项）②命令护栏 `command_denylist`（`guardrails` 域） | 既有 `/api/personal/agents/{id}/tools` + `personal_integrations.rs:66` guardrails | 官方空 → 替代默认空 | 应用选择器置灰 + 既有开关入口 |
| 6 | 云端记忆 `settings-generate-memory` | **复用** | 官方 `profile.generateMemoryEnabled`（云端生成）不可用；映射到**本地长期记忆注入**开关：`#memory-enabled` 的镜像 `#as-generate-memory`，change 调用同一 `toggleMemoryEnabled(enabled)` → `POST /api/personal/memory/settings {enabled}` | `state.memory.enabled`（后端 `memory/settings`，`routes_personal.rs:1400`） | 官方开 → 本地默认开（`d.enabled !== false`） | Switch |
| 7 | 本地记忆与技能 `settings-local-skills-memory` | 本地替代 | 新增 `agent.localSkillsMemory`；开启时 `buildApiMessages()` 注入已启用技能的提示片段 + 当前专家 USER.md/heartbeat 上下文 | `ferriocto.settings.v1 → agent.localSkillsMemory` | 官方开 | Switch |
| 8 | 本地记忆 `settings-local-memory-switch` | 本地替代 | 新增 `agent.localMemoryEnabled`；开启时把当前专家 MEMORY.md（`af-memory` / `/api/personal/agents/{id}/memory`）注入该专家系统提示词。与 #6 数据源不同（#6=全局 memory.json 条目，本项=单专家文件） | `ferriocto.settings.v1 → agent.localMemoryEnabled` + 专家文档 API | 官方关 | Switch |
| 9 | 人设设定 Persona `settings-local-memory-soul` | **复用** | 官方 MEMORY.md soul → 全局系统提示词 `#set-system`（`state.settings.systemPrompt`），镜像文本域 `#as-persona`，共用 input handler 写 `systemPrompt` + `saveSettings()` | `state.settings.systemPrompt`（`ferriocto.settings.v1`） | 官方空 | 文本编辑框 |
| 10 | 长期记忆 `settings-local-memory-body` | **复用** | 官方 MEMORY.md body → 本地长期记忆库 `#view-memory`（`#memory-text` + 记忆列表），`#as-memory-summary` 显示条数 +「编辑长期记忆」跳 `showView("memory")` | `/api/personal/memory`（`state.memory.items`） | 官方空 | 文本编辑框（跳权威编辑器） |
| 11 | {name} 对你的称呼 `settings-local-memory-user-call-name` | 本地替代 | 新增 `agent.userCallName`；`buildApiMessages()` 注入"用户希望你称呼其为 X" | `ferriocto.settings.v1 → agent.userCallName` | 官方空 | 编辑框 |
| 12 | {name} 的名字 `settings-local-memory-ai-name` | 本地替代 | 新增 `agent.agentName`（默认 FerriOcto）；用于界面显示 + 注入"你是 X" | `ferriocto.settings.v1 → agent.agentName` | 官方空 → 个人版 FerriOcto | 编辑框 |
| 13 | 回复风格 toneStyle `settings-tone-style` | 本地替代 | 新增 `agent.toneStyle`；选项对齐官方风格枚举；`buildApiMessages()` 注入风格指令。初值从 `/api/personal/personalization → tone_style` 播种一次 | `ferriocto.settings.v1 → agent.toneStyle` | 官方默认（播种值或空） | 下拉 |
| 14 | 给 {name} 的指令 customPrompt `settings-custom-prompt` | 本地替代 | 新增 `agent.customPrompt`；`buildApiMessages()` 追加到系统提示词。初值从 `personalization → custom_prompt` 播种一次；修改 `app.js:7634-7643` 迁移逻辑改为写本字段（不再 append 到 systemPrompt，避免重复） | `ferriocto.settings.v1 → agent.customPrompt` | 官方空 | 多行输入 |
| 15 | 智能体工具管控 `settings.securityCenter.toolControl.title` | **复用** | 安全中心 Tool/MCP 勾选 → ①每专家内置工具开关 `#af-tools`（7 项）②连接器启停（`/api/personal/connectors`）③命令护栏 `require_approval`。统一勾选列表镜像既有状态 | 既有 `/api/personal/agents/{id}/tools` + connectors + guardrails | 官方默认（工具默认开） | Tool/MCP 勾选列表 |
| 16 | 让 {name} 控制浏览器 `settings-browser-control` | **不可用 + 本地替代** | 原生运行时安装+开关，不移植。置灰，文案"个人版不提供原生浏览器控制"。替代：浏览器类 MCP 连接器配置信封（`/api/personal/connectors`），需自提供运行时/凭据 | 无（不可用）；替代走既有连接器配置 | 官方关 → 显示关 | 安装+开关置灰 + 替代入口 |
| 17 | 允许模型调用智能体运行时工具 `settings.models.capability.toolsDescription` | 本地替代 | 新增 `agent.runtimeToolsEnabled`；关闭时 `buildChatBody()` 不附带工具定义/MCP tools 列表，模型无法发起工具调用 | `ferriocto.settings.v1 → agent.runtimeToolsEnabled` | 官方静态不可确认 → 个人版开 | Switch |

### 1.3 "一套数据"保证原则

- 每个 # 号项在 §1.2「权威数据源」列只有一个写源；镜像控件只通过共享 render/handler 读写该源。
- 复用的 6/9/10/15 项：官方名称做 label，底层仍写 `memory/settings`、`systemPrompt`、`memory`、`agents/{id}/tools` 等既有 key/API，**不新建字段**。
- 替代的 1/2/3/7/8/11/12/13/14/17 项：新字段全部收进**既有** `ferriocto.settings.v1` 的 `agent` 子对象（§3），**不新增 localStorage 键**。
- 不可用的 3(原)/4/5(原)/16：无写源、无假开关，仅文案 + 替代入口。

---

## 2. 范围与分组呈现

### 2.1 决策：独立窗口「智能体设置」

在 `#settings-modal` 的「功能中心」`feature-grid` 新增一张卡片 `data-feature="agentsettings"`（label「智能体设置」，small「17 项官方智能体选项」），点击后按既有机制打开独立窗口 `#agentsettings-window`。

**理由**：
1. 17 项跨 4 组，含 3 个文本编辑域、多个下拉/开关与勾选列表，塞进已拥挤的 `#settings-modal` 会破坏其"入口面板"定位；独立窗口与 `agentfiles-window`/`integrations-window` 等既有复杂设置窗口同构。
2. 独立窗口可完整保留官方 4 组顺序与名称（§2.2），且互不打断既有设置项。
3. 完全复用既有窗口基建（`FEATURE_MODALS`、`openFeatureWindow()`、`closeFeatureWindow()`、`data-sq-close`、`applySquircle()`、`moveFeatureCard()/restoreFeatureCards()`），零新框架。
4. "全部出现在设置界面"通过"设置 → 功能中心 → 智能体设置"一键可达满足；17 项在该窗口内按官方分组全部可见。

### 2.2 窗口内分组（严格按官方组 1-4 顺序）

`#agentsettings-window`（`modal squircle wide`）`modal-body` 内四个 `<div class="setting-group">`，`setting-title` 沿用官方面板名（附官方锚点注释）：

1. **智能体**（ExtensionsSettingsPanel）：#1 → #5（#5 作为 #4 子项，缩进 + `class="hint"` 标注"电脑操控子项"）。
2. **记忆与进化**（MemorySettingsPanel）：#6 → #8。
3. **个性化**（PersonalizationPanel）：#9 → #14。
4. **跨页 · 工具与运行时**：#15 → #17。

每一行 DOM 带官方锚点 id（`settings-agent-teams`、`settings-economy-mode`、`settings-all-app-search`、`settings-computer-use`、`computer-use-blocked-apps-settings`、`settings-generate-memory`、`settings-local-skills-memory`、`settings-local-memory-switch`、`settings-local-memory-soul`、`settings-local-memory-body`、`settings-local-memory-user-call-name`、`settings-local-memory-ai-name`、`settings-tone-style`、`settings-custom-prompt`、`as-tool-control`、`settings-browser-control`、`as-runtime-tools`），`label` 文本用官方名称（`{name}`→FerriOcto）。不可用项附加 `<p class="hint">` 说明与替代入口按钮。

### 2.3 "官方名称作 label、底层写既有 key"的做法

- 复用项在窗口内渲染**镜像控件**（id 前缀 `as-`），`value/checked` 由共享 render 从权威状态读取；
- 用户操作时，镜像控件调用**与权威控件相同的函数**（如 `toggleMemoryEnabled`、`saveSettings`），写同一个 key/API；
- 打开窗口时统一 `loadAgentSettingsWindow()` 调各共享 load（`loadMemory()`、读取 `state.settings`），保证镜像与权威控件同步；
- 在镜像行下加一行小字"与「设置/记忆」中的 X 为同一项"，避免用户误以为是两份配置。

---

## 3. 新增项清单（真正本地可落地且个人版没有的）

全部作为**既有** `SETTINGS_KEY = "ferriocto.settings.v1"`（`app.js:106`）内 `agent` 子对象字段；**不新增 localStorage 键**。

| 字段 | 类型 | 默认 | 对应 # | 落点/效果 |
|---|---|---|---|---|
| `agent.teamsEnabled` | bool | `true`（个人版适配） | 1 | gate teams/teamjobs feature-item 与 `openFeature` |
| `agent.economyMode` | bool | `true` | 2 | `buildChatBody()` 钳制推理 effort、优先 lite 模型；官方反值 `cb-max-mode-enabled = !economyMode` |
| `agent.localSearchEnabled` | bool | `true` | 3 替代 | 本地知识库召回注入开关 |
| `agent.localSkillsMemory` | bool | `true` | 7 | 技能片段 + USER.md/heartbeat 注入 |
| `agent.localMemoryEnabled` | bool | `false` | 8 | 当前专家 MEMORY.md 注入 |
| `agent.userCallName` | string | `""` | 11 | 注入称呼指令 |
| `agent.agentName` | string | `"FerriOcto"` | 12 | 显示名 + 注入身份指令 |
| `agent.toneStyle` | string | 播种 `personalization.tone_style` 或 `""` | 13 | 注入风格指令 |
| `agent.customPrompt` | string | 播种 `personalization.custom_prompt` 或 `""` | 14 | 追加系统提示词（迁移逻辑改写入此） |
| `agent.runtimeToolsEnabled` | bool | `true` | 17 | 控制是否附带工具定义 |

**实现要点**：`DEFAULT_SETTINGS`（`app.js:107-116`）增加 `agent: {…}`；`loadSettings()`（`app.js:118-127`）当前为浅合并 `{...DEFAULT_SETTINGS, ...s}`，必须改为对 `agent` 做**嵌套合并**：`agent: {...DEFAULT_AGENT, ...(s.agent || {})}`，否则老用户 settings 无 `agent` 时子字段缺失、有 `agent` 时又整体覆盖默认。

**播种一次性逻辑**：`loadAgentSettingsWindow()` 中 `GET /api/personal/personalization`（`routes_personal.rs:2131`，只读快照），若 `agent.toneStyle`/`agent.customPrompt` 为空且未标记 `agent.seeded`，写入播种值并 `saveSettings()`，置 `agent.seeded = true`（同一对象内的种子标记字段）。

---

## 4. 云端/原生项的本地替代决策

| 官方项 | 为何原项不可用 | 替代方案 | 为何心智最接近 | 默认状态如何保留官方语义 |
|---|---|---|---|---|
| #3 全应用检索 | 服务端偏好 + feature gate + 账号绑定，需系统级全应用索引 | 本地知识库检索 + 会话搜索（`Ctrl+K`） | 都是"跨内容找信息"，用户意图一致；只是范围从"全应用"收缩到"本机知识库/会话" | 官方默认开 → 替代开关默认开；原下拉置灰显示"不可用" |
| #4 电脑操控 | 原生运行时 + 安装 + 特性开关，个人版明确不移植 | 专家工作区（文件树/Git/检查点）+ 命令护栏 | 都是"让 AI 操作本机"，工作区把范围收敛到受保护目录，护栏限制危险命令 | 官方默认关 → 显示关、置灰 |
| #5 禁止操作的应用（#4 子项） | 依赖 `wb.computerUse.getBlockedApps` | 每专家内置工具开关 + 命令护栏 `command_denylist` | "限制 AI 能碰什么"的本地等价：禁工具/禁命令 ≈ 禁应用 | 官方默认空 → 替代默认空（工具全开、denylist 用默认 3 条） |
| #6 云端记忆 | `profile.generateMemoryEnabled` 为云端生成 | 本地长期记忆注入（`memory/settings`） | "让 AI 记住并注入记忆"的本地实现，数据留在本机 | 官方默认开 → 本地默认开 |
| #16 浏览器控制 | 原生运行时安装+开关，不移植 | 浏览器类 MCP 连接器配置信封（凭据/运行时自提供） | "让 AI 操作浏览器"的本地入口，走既有连接器体系 | 官方默认关 → 显示关、置灰 |
| #1 团队管理 | 官方为云端团队管理；个人版是本地团队编排 | 本地专家团队启停（gate 既有功能） | "是否启用智能体团队"语义一致 | 官方默认禁用 → 个人版建议启用（见 §5/R3） |

**无替代项的 UI 文案（必须逐字落地）**：
- #3："Agent 全应用检索需云端账号与全应用索引，个人版不可用。可使用下方「本地知识库检索」或 `Ctrl+K` 会话搜索替代。"
- #4："电脑操控依赖原生运行时，个人版不提供。可改用「专家工作区」进行本机文件操作，并用「命令护栏」限制危险命令。"
- #5："「禁止操作的应用」依赖电脑操控，个人版不可用。可在「专家文件与工具」中关闭内置工具，或在「命令护栏」中配置命令黑名单。"
- #16："浏览器控制依赖原生运行时，个人版不提供。可在「连接器」中配置浏览器类 MCP 服务（需自行提供运行时与凭据）。"

---

## 5. 默认值 / 排序 / 交互一致性

### 5.1 默认值映射表

| # | 官方默认 | 个人版表达 | 说明 |
|---|---|---|---|
| 1 | 禁用（`disableAgentTeams` 未设→true） | `agent.teamsEnabled` 默认 `true`（启用） | **偏差**：本地团队为已交付安全能力，默认禁用会隐藏既有入口；列为 R3 待确认。若要严格对齐，改为 `false` 即可 |
| 2 | 个人版开 / 企业版关；存反值 `cb-max-mode-enabled` | `agent.economyMode=true`（正值） | 读官方值时取反；本设计只存正值 |
| 3 | `true` | 替代 `localSearchEnabled=true`，原项显示不可用 | 默认开语义保留在替代开关 |
| 4 | 关（需安装+特性开关） | 显示关 + 置灰 | — |
| 5 | 空 | 替代默认空（工具全开 / denylist 默认 3 条） | — |
| 6 | 开 | `state.memory.enabled` 默认开（`d.enabled !== false`） | 既有行为，无需改 |
| 7 | 开 | `agent.localSkillsMemory=true` | — |
| 8 | 关 | `agent.localMemoryEnabled=false` | 严格对齐 |
| 9 | 空 | `state.settings.systemPrompt` 默认 `""` | 既有 |
| 10 | 空 | 记忆列表默认空 | 既有 |
| 11 | 空 | `agent.userCallName=""` | — |
| 12 | 空 | `agent.agentName="FerriOcto"` | 产品名占位，官方空 |
| 13 | 官方默认 | 播种 `personalization.tone_style`，无则 `""` | — |
| 14 | 空 | 播种 `personalization.custom_prompt`，无则 `""` | 迁移写本字段，不 append systemPrompt |
| 15 | 工具默认可用 | 既有工具默认开、`disabled_builtin` 空 | 既有 |
| 16 | 关 | 显示关 + 置灰 | — |
| 17 | 静态不可确认 | `agent.runtimeToolsEnabled=true` | 个人版工具调用已默认可用，取开 |

### 5.2 排序与交互

- **排序**：§2.2 四组按 1→17 顺序渲染；DOM 顺序即官方顺序，锚点 id 见 §2.2。
- **交互类型**：逐项按 §1.2 末列实现（下拉 / Switch / 文本编辑框 / 多行输入 / 编辑框 / 勾选列表 / 安装+开关置灰 / 应用选择器置灰）。不可用项控件 `disabled` 且不可 focus。
- **一致性校验**：`loadAgentSettingsWindow()` 打开时把所有控件重置为权威状态；关闭时无隐式写入（沿用 `data-sq-close`，不做自动保存，除文本域 input 即时写既有 key 的行为与 `#set-system` 一致）。

---

## 6. 前后端文件清单与落点（两工程师互不重叠）

### 6.1 前端工程师（全部 UI + 本地状态/注入，无后端依赖）

| 文件 | 落点 | 改动 |
|---|---|---|
| `rust/desktop-client/personal-ui/index.html` | `#settings-modal` 的 `feature-grid`（约 :820-847） | 新增 `data-feature="agentsettings"` 卡片 |
| 同上 | 窗口区（照 `#agentfiles-window` :1479 之后） | 新增 `#agentsettings-window`，四个 `.setting-group`，17 行锚点 id + 镜像控件 + 文案 |
| `rust/desktop-client/personal-ui/assets/app.js` | `DEFAULT_SETTINGS` :107 / `loadSettings()` :118 | 加 `agent` 默认对象 + 嵌套合并 |
| 同上 | `FEATURE_MODALS` :7465 / `openFeature()` :7542 | 注册 `agentsettings` 与新分支 `loadAgentSettingsWindow()` |
| 同上 | 新增 `loadAgentSettingsWindow()` / `bindAgentSettings()` | 读取播种、镜像 render、事件绑定（复用 `toggleMemoryEnabled`、`saveSettings`、共享 systemPrompt handler） |
| 同上 | `buildApiMessages()` :1453 | 注入 `agentName`/`userCallName`/`toneStyle`/`customPrompt`/`localSkillsMemory`/`localMemoryEnabled`/`economyMode`；`runtimeToolsEnabled` 在 `buildChatBody()` :1481 控制工具定义 |
| 同上 | 迁移块 :7634-7643 | `custom_prompt` 改写入 `agent.customPrompt`，不再 append systemPrompt |
| 同上 | `openFeature()` gate | `teamsEnabled=false` 时拦截 teams/teamjobs 并隐藏对应 feature-item |
| `rust/desktop-client/personal-ui/assets/app.css` | 复用既有 `.setting-row/.check-inline/.btn/.hint` | 预期零新增样式；至多微调缩进类 |

### 6.2 后端工程师（必需改动为 0；以下为可选项）

| 文件 | 落点 | 改动 | 性质 |
|---|---|---|---|
| `rust/crates/octop-api/src/routes_personal.rs` | `set_memory_settings` :1400、`personalization_get` :2131、`agent_*` :2509-2544 | **无需改动**，按现有 GET/POST/PUT/PATCH 复用 | 必需=0 |
| `rust/crates/octop-core/src/personal_migration.rs` | `personalization()` :265 | **无需改动**，只读播种 | 必需=0 |
| `rust/crates/octop-api/src/routes_personal.rs` | team run 接口 | 可选：服务端校验 `teamsEnabled`（前端 gate 之外的纵深防御） | 可选 |
| `rust/crates/octop-api/src/lib.rs` / `routes_personal.rs` | 新增 `PUT /api/personal/personalization` | 可选：若改为服务端持久化 agent 设置；本设计选 localStorage，不启用 | 可选 |

**结论**：本迁移零后端必需改动；`personalization` / `memory` API 均按现状复用，不改字段、不改语义。

---

## 7. 验证映射（用户验收点 → 测试项）

| 验收点 | 测试项 | 方法/断言 |
|---|---|---|
| 无遗漏：17 项全在 | T1 | 打开「智能体设置」窗口，`querySelectorAll` 断言 §2.2 的 17 个锚点 id 全部存在且可见；逐行核对官方名称文案（含"不可用"4 行） |
| 无重复：每项唯一数据源 | T2 | 静态审计：对每个 # 仅一个写源；镜像控件 handler 必调共享函数（§1.3）。运行时：改 #6 后 `memory-enabled` 与 `#as-generate-memory` 同时更新；改 #9 后 `#set-system` 同步；grep 确认无第二个 localStorage 键 |
| 功能一致：默认值 | T3 | 清空 settings 后断言 §5.1 默认值表；经济模式存正值且 `cb-max-mode-enabled` 取反语义成立；#8 默认关、#6 默认开 |
| 功能一致：排序 | T4 | 读取窗口 DOM 顺序，断言 = 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17；四组 title 文案正确 |
| 功能一致：交互 | T5 | 逐项断言控件类型与 §1.2 末列一致；不可用项 `disabled=true` 且点击无效；下拉选项含官方风格枚举 |
| 不影响其他设置项 | T6 | 回归：外观/主题包/对话/数据/关于五组照常；`#view-memory`、`#agentfiles-window`、`teams-window`、`prompt-enhance-modal` 读写正常；迁移后不再 double-inject customPrompt |
| 本地离线 | T7 | 断网下打开窗口、切换全部开关、刷新后状态保持；确认无 fetch 到云端域名（仅 localhost） |

---

## 8. 风险与边界

| 编号 | 风险 | 影响 | 缓解 |
|---|---|---|---|
| R1 | 复用项改名（官方 label 覆盖既有控件文案）可能让用户以为新增了配置 | 认知混淆 | 镜像行加"与 X 为同一项"提示；保留既有窗口原控件不删除 |
| R2 | 云端项替代被误认为官方能力已实现 | 误导用户 | 4 处"不可用"文案逐字落地、控件置灰；替代项 label 明确带"（替代）" |
| R3 | #1 个人版默认启用偏离官方"默认禁用" | 默认一致性偏差 | 已在 §5.1 显式标注；如需严格对齐，把 `agent.teamsEnabled` 默认改 `false`（但会隐藏既有团队入口，需产品确认） |
| R4 | `customPrompt` 迁移改写入新字段，老用户此前已 append 到 systemPrompt | 重复注入 | 迁移逻辑加一次性 de-dup：若 `systemPrompt` 已含迁移值，剥离后写入 `agent.customPrompt`，置 `agent.seeded` |
| R5 | `loadSettings` 浅合并导致 `agent` 子字段在老用户上缺失/覆盖 | 默认值丢失 | 强制嵌套合并（§3），T3 覆盖"老 settings 无 agent"场景 |
| R6 | 可用性 gate：teams/runtimeTools 依赖既有功能开关（如用户已禁用 MCP/连接器） | 替代开关看似生效但无效果 | 镜像行显示依赖状态摘要；`runtimeToolsEnabled` 关闭时明确提示工具调用不可用 |
| R7 | localStorage 清数据后 agent 设置丢失 | 配置丢失 | 与既有 `ferriocto.settings.v1` 行为一致（本机存储），在窗口底部提示"设置仅存本机" |
| R8 | #17 官方默认值不可确认 | 默认取错 | 取个人版现状"开"；在 UI 文案注明"个人版工具调用默认可用" |

**阻塞项**：无。R3/R4 需前端工程师在实现时按下文默认值表与 de-dup 说明处理即可，不阻塞设计落地。
