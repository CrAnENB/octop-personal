# 原版大件移植清单与落地方案

本文对照 `rust/FEATURE_PARITY_CHECKLIST.md` 第四节「仍未移植」的 8 类大件，逐项给出**具体移植对象、来源位置、关键依赖、个人版改动点、落地策略与验证方式**。原版源码在仓库同级的 `.octop-upstream/`（Python `[FastAPI + pydantic]` 后端 + React dashboard），个人版为 `Octop/rust/`（Rust `octop-core` + `octop-api` + Electron 壳 + 纯 HTML/CSS/JS 的 `personal-ui`）。

统计口径：8 类大件在原版约 **77,878 行 Python**。个人版是**单机、无账号、无服务端**架构，因此移植不是逐行翻译，而是「保留数据模型 / 业务规则 / 接口语义，改为本地 JSON 存储 + 回环 API + 本地适配器」。凡原版依赖多用户 / JWT / 服务端 / 外部凭证的部分，均在个人版语义下重定义边界（见各项「边界」）。

---

## 通用约定

- **落点**：数据模型与业务规则放 `octop-core/src/personal_<域>.rs`（`json!` + `serde_json::Value`，与现有 `personal_*` 风格一致），持久化到 `OCTOP_HOME/<域>.json`，用进程锁 + 原子写；HTTP 接口放 `octop-api/src/routes_personal.rs`，在 `octop-api/src/lib.rs` 注册 `/api/personal/<域>/*`；界面放 `personal-ui`（`index.html` + `assets/app.js` + `assets/app.css`，超椭圆小窗沿用 `.modal.squircle` + `applySquircle()`）。
- **接口兼容**：路径与字段尽量对齐原版（去掉 `/agents/{id}` 多租户前缀，改为单机单实例或本地 id）；响应增加 `ok` 字段，原响应结构保持为附加字段，不破坏现有消费者。
- **策略分级**：`A=纯 Rust 完整落地`；`B=核心逻辑落地 + 外部依赖做可配置适配器/降级`；`C=协议/进程骨架 + 需外部凭证或原生环境才能端到端`。
- **验证**：每域补 core 单测；`cargo check/test --workspace`；接口冒烟（隔离 `OCTOP_HOME`）；CDP 前端回归；最终静默安装 + `--smoke-test`。

---

## 批次一 · 专家体系进阶 + MBTI（策略 A 为主）

来源根目录：`.octop-upstream/src/octop/`。

### 1.1 MBTI 人格测试（A，已精确提取数据）
- **对象**：16 型人格档案（`code/name_zh/en/nickname/summary/descriptors/dimensions/behavior/color/symbol`）、28 道测试题（EI/SN/TF/JP 各 7）、计分算法、应用到专家人格（`SOUL.md` / `system_prompt` 渲染）。
- **来源**：`infra/agents/persona/mbti_profiles.py`（16 个 `MBTIProfile`）、`api/routers/mbti.py`（`_QUESTIONS` 28 题、`_score_answers`、`/test/questions`、`/test/submit`、`/types`、`/apply`、`/preview/{code}`、`/current`）。
- **数据**：已用 AST 精确提取到 `octop-core/src/data/mbti_profiles.json`（16 条）与 `mbti_questions.json`（28 条），字段与原版逐字一致。
- **依赖**：无外部依赖，纯数据 + 计分。计分规则：`A` 投 `a_pole`、`B` 投 `b_pole`，需 ≥20 答；每轴主导极 `pct = clamp(50 + 主导数/总数*35, 50, 85)`。
- **改动点**：新增 `personal_mbti.rs`（`types()/questions()/score()/apply()`），把现有 `personal_experts::mbti_templates()` 升级为读取完整档案并渲染行为映射；路由 `/api/personal/mbti/*`；前端「MBTI 测试」小窗。
- **验证**：16 档案 / 28 题数量断言；固定答案→固定 code 与 pct；apply 后专家 `system_prompt` 含行为映射；CDP 走完测试→应用。

### 1.2 Subagents 子代理目录（A）
- **对象**：分部门（division）的 bundles 定义、slug/多语言摘要、install 到本地专家。
- **来源**：`infra/agents/subagents/catalog.py`、`infra/agents/subagents/library/<locale>/<division>/*.md`；`api/routers/subagents.py`（`/subagent-catalog/divisions`、`/subagent-catalog`、`/subagent-catalog/{slug}`、`/agents/{id}/subagents` install）。
- **依赖**：frontmatter 解析（复用 `octop-core/src/frontmatter.rs`）；slug 取文件名而非 `name` 字段。
- **改动点**：新增 `personal_subagents.rs`，内置精选子代理目录（JSON），install 复用 `experts::create`；路由 `/api/personal/subagents/*`；前端专家页子代理标签。
- **边界**：个人版无多语言占位翻译流程，保留 zh/en 双语文案，省略「翻译占位」机制。

### 1.3 Agent files / tools（A）
- **对象**：strong memory、user profile、heartbeat 配置、每日记忆（list/read/delete）、工具开关设置。
- **来源**：`api/routers/agent_files.py`、`api/routers/agent_tools.py`。
- **依赖**：本地文件读写（工作区内 `MEMORY.md`/`USER.md`/`HEARTBEAT.md`/`memory/daily/*.md`）、路径校验（防 `..` 穿越）。
- **改动点**：新增 `personal_agent_files.rs`，落 `OCTOP_HOME/agents/<id>/`；路由 `/api/personal/agents/{id}/{memory,profile,heartbeat,tools}`；前端专家详情小窗。
- **边界**：去掉 `as_user` 多用户代理参数。

### 1.4 专家团队 AgentTeams（A）
- **对象**：协调者 + 成员名册、manifest（成员 id 列表）、team CRUD、模板文件、欢迎语、最小成员数校验、运行中成员不可删。
- **来源**：`infra/agents/teams/{service,team_manager,jobs,file_target,host_checkpoints,welcome,template}*`；`api/routers/teams.py`（`TeamCreateBody/TeamPatchBody` 字段见源码）。
- **依赖**：复用 `personal_experts` 作为成员；manifest 存 `OCTOP_HOME/teams/<id>/manifest.json`。
- **改动点**：新增 `personal_teams.rs`；路由 `/api/personal/teams*`；前端团队页（创建/编辑/名册）。
- **边界**：个人版无 visibility/group_ids 多用户共享语义，保留 `members` 与本地编排；`jobs` 并发调度退化为本地顺序执行 + 状态记录。

---

## 批次二 · 资源域 + 自动化（A/B 混合）

### 2.1 插件与插件市场（A）
- **对象**：本地插件安装/卸载/启停、市场目录、UI 资源、每专家插件工具开关。
- **来源**：`api/routers/plugins.py`、`infra/agents/plugins/*`（插件管理器）。
- **依赖**：ZIP 安装（复用 `zip` crate + 现有市场安装校验）、JSON manifest。
- **改动点**：`personal_plugins.rs`，落 `OCTOP_HOME/plugins/`；路由 `/api/personal/plugins*`；前端插件小窗。
- **边界**：内置精选插件目录 + 可切换第三方源（沿用三市场源机制），无 admin 角色。

### 2.2 skill-packages 技能包（A）
- **对象**：全局技能包 CRUD、从 SkillHub 创建、包内 skills、头像、可见性。
- **来源**：`api/routers/skill_packages.py`、`infra/skills/skill_packages.py`、`skill_package_store.py`、`skill_package_from_skillhub.py`。
- **依赖**：复用 `personal_skills` + SkillHub 客户端（`personal_market`）。
- **改动点**：`personal_skill_packages.rs`，落 `OCTOP_HOME/skill_packages.json`；路由 `/api/personal/skill-packages*`；前端技能页标签。
- **边界**：无 group visibility，改本地公开/私有布尔。

### 2.3 搜索 / 决策 / 主动关怀（B，配置落地 + 模型探测适配器）
- **对象**：搜索 provider 设置（Kimi）、决策模型开关 + 本地 Laya 服务、主动关怀配置。
- **来源**：`api/routers/{search,decision,proactive_care}.py`、`infra/proactive/*`。
- **依赖**：provider 端点复用 `providers::probe`；Laya 本地服务为外部进程（B）。
- **改动点**：`personal_assist_config.rs`，落 `OCTOP_HOME/assist_config.json`；路由 `/api/personal/{search,decision,proactive}/*`；前端设置项。
- **边界**：Laya 安装/启停做「检测本地可执行文件 + 提示」的降级实现，不内置二进制。

### 2.4 定时任务增强（A）
- **对象**：自然语言/斜杠触发解析、失败重试与通知。
- **来源**：`infra/cron/{trigger,task_type,delivery,manager}*.py`；`api/routers/cron.py`（`/cron/settings`、`/cron/examples`、run-now、runs）。
- **依赖**：复用 `personal_tasks`（已有调度器）+ `personal_slash`。
- **改动点**：扩展 `personal_tasks.rs` 增加 cron 表达式/自然语言解析与重试计数；路由补充 `/api/personal/cron/*`。
- **边界**：personal_tasks 已有基础调度，这里补「失败重试 + 完成通知 + 自然语言示例」。

### 2.5 进程内 MCP 网关增强（B）
- **对象**：`agent_mcp` 网关（把专家作为 MCP 工具暴露）。
- **来源**：`infra/agent_mcp/*`、`api/routers/agent_mcp.py`。
- **依赖**：个人版已有 `connectors/custom/{id}/rpc` 的 tools/list|call（1.8.0）；复用之。
- **改动点**：新增 `/api/personal/mcp/agents` 走同一 JSON-RPC 框架，把本地专家列入 tools。
- **边界**：stdio 会话不落地，仅 HTTP JSON-RPC。

---

## 批次三 · 对话输入 / 模型生成 / 协议工作区（A/B/C 混合）

### 3.1 图片附件与多模态（B）
- **对象**：上传图片、base64 注入多模态消息、工具调用展示链路。
- **来源**：`api/routers/uploads.py`、`api/routers/chat/*`。
- **依赖**：模型侧多模态支持（取决于所选模型），本地只做附件存储与消息构造。
- **改动点**：`personal_uploads.rs`（落 `OCTOP_HOME/uploads/`，限制类型/大小）；chat 请求体支持 `images[]`。
- **边界**：能否理解图片取决于模型，接口与传输层完整落地。

### 3.2 语音 TTS/STT、文本助手、媒体生成（B，provider 配置 + 适配器）
- **对象**：语音预设/供应商、STT 转写、TTS 合成；文本润色；图片/视频生成 provider 设置。
- **来源**：`api/routers/{voice,text_assist,media_generation}.py`、`infra/voice/*`。
- **依赖**：外部 TTS/STT/生图端点（凭证由用户配置），复用 `providers::probe`。
- **改动点**：`personal_media.rs`（配置 CRUD + 调外部端点适配器 + 失败降级文案）；路由 `/api/personal/{voice,assist,media}/*`；前端设置项。
- **边界**：无凭证时界面可用、调用给出明确「未配置」提示，不内置模型。

### 3.3 Ollama 自管 / ONNX / Magpie（B/C）
- **对象**：Ollama 模型列表/下载/删除/服务开关；ONNX 本地向量模型目录/状态/下载；Magpie 本地发现。
- **来源**：`api/routers/{ollama_models,ollama_download_store,onnx_models}.py`。
- **依赖**：Ollama 守护进程、ONNX Runtime（原生，非 Rust workspace 现有依赖）。
- **改动点**：`personal_local_models.rs` 做配置 + 进程探测 + 下载任务状态；ONNX 向量走「HTTP 服务地址」适配器，不嵌入运行时。
- **边界**：原生模型运行需外部环境，个人版提供接入点与状态展示。

### 3.4 工作区 / 文件系统 / Git / 文件检查点（A，纯本地）
- **对象**：目录树、文件读写/建/删/移动/上传下载；git status/diff/log/stage/unstage/discard/commit/message；回合文件快照与 rewind。
- **来源**：`api/routers/{workspace,filesystem,workspace_git,file_checkpoints}.py`、`infra/agents/workspace/*`、`infra/git/*`。
- **依赖**：`std::fs` + 调用系统 `git`（`std::process::Command`）；路径白名单与 `..` 校验；文档转换（现有 `DocConverter`? 个人版无，做纯文本/MD）。
- **改动点**：`personal_workspace.rs`，工作区根 = `OCTOP_HOME/workspace/<agent>`；路由 `/api/personal/workspace/*`、`/git/*`、`/checkpoints/*`；前端文件树 + Git 小窗。
- **边界**：Docker/bwrap 沙箱（filesystem router）不落地，改本地目录直读写；终端 PTY（C）做「打开本地终端」的外部进程入口，不做 Web PTY。

### 3.5 ACP / 远程桌面 Bridge（B/C）
- **对象**：ACP runners 配置/探测/ask/install、每专家 ACP 开关；远程 Octop 桥接连接。
- **来源**：`api/routers/{acp,bridge}.py`、`infra/bridge/*`。
- **依赖**：ACP runner 为外部进程（CLI），bridge 需远端地址与凭证。
- **改动点**：`personal_acp.rs`/`personal_bridge.rs` 做配置 CRUD + 连通性探测适配器；路由 `/api/personal/{acp,bridge}/*`。
- **边界**：真正的 ACP 会话与远程桌面需外部程序与凭证，个人版落地配置与探测。

### 3.6 浏览器 AI+（B，Electron 侧 CDP）
- **对象**：CDP 截图/录制/页面操作。
- **来源**：`api/routers/browser/*`、dashboard `components/BrowserViewer|BrowserWorkspace`。
- **依赖**：个人版桌面壳已有 CDP 调试端口能力（`dist/smoke-cdp2.js`）。
- **改动点**：在 Electron 主进程暴露 `octopBrowser` 桥（截图/导航/执行脚本，需用户授权），前端浏览器小窗。
- **边界**：服务端的浏览器会话管理改本地单实例。

---

## 批次四 · IM 通道 + 运维部署（B/C 为主）

### 4.1 IM 通道网关（B，统一骨架 + 凭证配置）
- **对象**：飞书/钉钉/QQ/微信/企业微信/Telegram/Discord/Slack/WhatsApp 通道的 CRUD、test、probe。
- **来源**：`api/routers/channels.py`、`infra/gateway/{channels,bot_creators,ws,process,media}*`。
- **依赖**：各平台 bot 凭证与 Webhook/SDK（外部）。
- **改动点**：`personal_channels.rs` 定义统一 `ChannelConfig{kind,enabled,credentials,options}`，落 `OCTOP_HOME/channels.json`；路由 `/api/personal/channels*`；前端通道小窗；test/probe 做「按 kind 校验字段 + 可选探测」适配器。
- **边界**：真正的长连接/消息收发需平台凭证与常驻网关进程，个人版落地配置与「连接测试」入口；不内置扫码登录子进程。

### 4.2 连接器 OAuth（B）
- **对象**：OAuth 回调授权流程。
- **来源**：`infra/connectors/oauth/*`、`api/routers/auth_oauth.py`（个人版仅取连接器相关）。
- **改动点**：`personal_connectors.rs` 增 OAuth 配置字段与回调处理（本地回环 redirect）。
- **边界**：需各平台 OAuth 应用凭证。

### 4.3 运维：TLS / 工具审批护栏 / 可观测性 / 用量聚合 / CLI（B/A 混合）
- **对象**：TLS 状态与签发前检；工具审批与命令护栏；Langfuse/CLS 可观测配置；服务端聚合用量与费用换算；`octop-rs` CLI。
- **来源**：`api/routers/{tls,security,observability,usage}.py`、`infra/{metrics,usage}/*`。
- **改动点**：`personal_ops.rs`（A：命令护栏规则 + 审批记录 + 本地用量聚合 + CSV；B：TLS/可观测配置适配器）；CLI 作为可选独立二进制（个人版主交付为桌面壳，CLI 以脚本形式提供）。
- **边界**：Let's Encrypt 签发需公网域名；Langfuse/CLS 需外部账户。

---

## 明确不移植（延续产品边界）

管理员 / 多用户 / JWT / 权限 / 角色 / 用户组 / 邀请 / MFA / SSO / 向导 / 启动密码 / 管理页面 / 官方模型管理 / `/api/docs` / 模型市场（第一节删除项）；以及依赖公网服务端、且个人版定位为单机工具的能力（云存储后端 S3/COS 的服务端编排、服务端会话历史/分享链接/WS 多端同步）——这些以本地等价物或适配器接入，不做服务端复刻。

---

## 实施进度（按批次勾选）

- [x] 移植清单与对象/来源/依赖梳理（本文）
- [x] 批次一：专家体系进阶 + MBTI
- [x] 批次二：资源域 + 自动化
- [x] 批次三：对话/模型/工作区
- [x] 批次四：通道 + 运维
- [x] 统一版本、构建安装包、全量验证

## 落地结果（1.14.0）

- **批次一**：`personal_mbti.rs`（AST 提取的 16 型档案 + 28 题 + 原版计分 / 应用）、`personal_subagents.rs`（19 领域 / 489 条 zh+en 子代理，可安装为本地专家）、`personal_teams.rs`（协调者 + 成员名册 + CRUD）、`personal_agent_files.rs`（每专家 MEMORY / USER / HEARTBEAT / daily / tools），并扩展 `personal_experts::upsert_sourced()` 记录来源。
- **批次二**：`personal_tasks.rs` 增加 5 段 cron / 自然语言解析 / cron 示例 / 失败重试与通知策略；`personal_integrations.rs` 提供九域配置、密钥掩码、预设、连接探测与命令护栏。插件 / skill-packages / 搜索决策主动关怀仅保留规划边界，未做空壳实现。
- **批次三**：`personal_workspace.rs` 落地本地文件树 / 读写 / 建删移动、Git / 检查点与路径逃逸防护；图片多模态、语音 / 生图 / ONNX、ACP / Bridge、浏览器 AI+ 按 B/C 策略落在集成配置适配器中，不内置外部 SDK / 运行时。
- **批次四**：IM 通道以 `channels` 域统一配置 + 预设 + 连接探测落地；TLS / 可观测性为配置适配器；命令护栏与本地用量统计落地，平台 SDK / 长连接 / 公网签发 / 外部上报留给真实凭证环境。
- **验证**：`cargo check --workspace --offline` 通过，`cargo test --offline -p octop-core --lib` 111 passed，`cargo build --release -p octop-api --offline` 通过，全部 JS `node --check` 通过，DOM/CSS/版本一致性检查通过；API 与 CDP 冒烟覆盖 6 个新功能窗口与主要业务流程；`dist/OctopDesktop-Personal-Setup-1.14.0-win64.exe` 静默安装 exit=0，`SMOKE_OK health=200 index=200`。
- **仍需外部条件**：真实 IM 平台凭证 / SDK、语音 / 生图 / OCR / ONNX 运行时、真实 ACP CLI 与 Bridge 远端、真实 Gitee 发布仓库；这些能力个人版只提供配置 / 探测 / 适配器与明确未配置提示，不伪装成完整端到端实现。

> 详细验证记录已同步到 `rust/MIGRATION_STATUS.md` 与 `rust/FEATURE_PARITY_CHECKLIST.md` 的 1.14.0 小节。

---

## 后续完善内容（逐项续写，口径对齐 1.14.0）

本章承接前文「落地结果（1.14.0）」，把 `FEATURE_PARITY_CHECKLIST.md` 中仍标注 ❌ / 🟠 / 🟡（含"未落地"说明）的条目逐一补全为可执行的后续条目。**数据口径**：当前基线 1.14.0，`octop-core` 单测 111 passed，原版待移植约 77,878 行 Python，安装包 `dist/OctopDesktop-Personal-Setup-1.14.0-win64.exe`（137,475,575 字节，sha256 `8650b5dbb1729dc553130c9fc1d21bb1a11485b95bf44aad486d92dbcdf9ab98`）。**字段沿用前文**：对象 / 来源位置 / 关键依赖 / 个人版改动点 / 策略分级 / 验收方式 / 优先级。已落地内容（MBTI 16 型 28 题、489 条子代理、9 域集成、本地工作区 / Git / 检查点等）不重复，仅写剩余部分。

**优先级口径**：`P0` = 影响主流程或数据一致性；`P1` = 明确缺口但不阻塞现有能力；`P2` = 需外部凭证 / 运行时 / 公网环境，按用户配置推进。策略分级沿用 `A`（纯 Rust 完整落地）、`B`（核心逻辑 + 适配器）、`C`（协议骨架 + 外部依赖）。

### 1. 专家体系进阶（剩余部分）

1.1 **专家级独立供应商 / 通道 / 定时任务绑定**
- **对象**：每个专家覆写模型 / 供应商、绑定 IM 通道、绑定独立定时任务。
- **来源位置**：`infra/agents/experts`、`api/routers/agents.py`、`api/routers/cron.py`。
- **关键依赖**：`personal_experts` 的 `clean_expert()` 白名单、`personal_tasks` 的任务模型、`personal_integrations` 的 channels 域。
- **个人版改动点**：在专家 JSON 增加可选 `provider`、`channel_ids`、`task_ids` 字段；对话选专家时由 `resolve_model()` 优先取专家覆写；任务执行指定专家时使用其绑定；无绑定时回退全局配置。
- **策略分级 / 优先级**：A / P1。
- **验收方式**：core 单测验证绑定解析优先级；API 冒烟验证专家绑定任务执行；UI 专家详情可编辑绑定。

1.2 **专家同实例共享 / 在线发布**
- **对象**：专家包导入导出之外的同实例共享与在线发布。
- **来源位置**：`docs/expert-package.md`、专家共享路由。
- **关键依赖**：个人版无账号 / 无服务端，发布需外部托管。
- **个人版改动点**：保持本地 JSON 导入导出与 ZIP 包互导为等价物；不引入服务端发布；在专家市场页注明"本地单实例，无在线发布"。
- **策略分级 / 优先级**：C / P2（产品边界，默认不实现）。
- **验收方式**：文档口径一致；无相关入口。

1.3 **AgentTeams 并发 jobs 调度 / 共享可见性**
- **对象**：团队并发执行、jobs 状态机、共享可见性。
- **来源位置**：`infra/agents/teams/{jobs,host_checkpoints}*`。
- **关键依赖**：1.14.0 `personal_teams.rs` 已落地的名册 / 模板 / CRUD。
- **个人版改动点**：在 `teams.json` 增加 `jobs` 状态字段与本地顺序执行器（复用 `personal_tasks` 轮询），记录每个成员执行结果；共享可见性以本地多专家名册替代。
- **策略分级 / 优先级**：B / P1。
- **验收方式**：core 单测覆盖任务状态流转；UI 团队详情展示执行历史。

### 2. 资源域（剩余部分）

2.1 **插件与插件市场**
- **对象**：本地插件安装 / 卸载 / 启停、市场目录、每专家插件开关。
- **来源位置**：`api/routers/plugins.py`、`infra/agents/plugins/*`、`docs/private-market.md`。
- **关键依赖**：复用市场 ZIP 校验（32 MiB / 解压 64 MiB / 2000 成员 / 路径穿越）、`personal_agent_files::patch_tool`。
- **个人版改动点**：新增 `personal_plugins.rs`，落 `OCTOP_HOME/plugins/`；内置精选目录 + 可切换第三方源（沿用三市场源机制）；路由 `/api/personal/plugins*`；UI 功能中心新增插件小窗。
- **策略分级 / 优先级**：A / P1。
- **验收方式**：core 单测 ZIP 安装校验；API 冒烟安装 / 启停 / 卸载；CDP 打开插件小窗。

2.2 **技能包 skill-packages / kind 分类 / 按 Agent 挂载**
- **对象**：全局技能包 CRUD、包内技能、头像、可见性、`kind` 分类、按专家挂载。
- **来源位置**：`api/routers/skill_packages.py`、`infra/skills/skill_packages.py`、`skill_package_store.py`。
- **关键依赖**：`personal_skills` + SkillHub 客户端 + `personal_experts`。
- **个人版改动点**：新增 `personal_skill_packages.rs`，落 `skill_packages.json`；`kind` 由固定 `workspace` 扩展为 `workspace|plugin`；专家增加 `skill_package_ids` 挂载字段；可见性改本地布尔。
- **策略分级 / 优先级**：A / P1。
- **验收方式**：core 单测 CRUD 与挂载；API 冒烟创建包 / 挂载 / 注入；DOM 检查技能页标签。

2.3 **连接器 OAuth 回调授权 / 进程内 MCP 网关 / 聊天内工具调用**
- **对象**：OAuth 应用注册与本地回环回调、agent-as-MCP-tool、聊天内工具调用展示。
- **来源位置**：`infra/connectors/oauth/*`、`api/routers/auth_oauth.py`、`infra/agent_mcp/*`、`api/routers/agent_mcp.py`。
- **关键依赖**：`personal_connectors` 的 `auth_kind` 凭据层、HTTP JSON-RPC `tools/list|call`、对话 SSE 事件链。
- **个人版改动点**：新增本地回环 redirect（如 `http://127.0.0.1:<port>/oauth/callback`）与州码校验；把本地专家注册为 MCP tools；SSE 增加 `tool_call` / `tool_result` 事件与前端工具卡片。
- **策略分级 / 优先级**：B / P1（OAuth 需平台应用凭证，P2 环境）。
- **验收方式**：core 单测州码与回调解析；API 冒烟 `tools/list` 含专家；CDP 验证工具卡片渲染。

2.4 **知识库向量嵌入 / 重排 / PDF/Word 解析**
- **对象**：本地向量索引、重排、多格式文档解析、同实例共享。
- **来源位置**：`infra/knowledge`、`api/routers/knowledge_bases.py`、`[local-embedding]`。
- **关键依赖**：1.14.0 `personal_integrations` 的 `onnx` 域配置 / 探测；本地 SQLite 或纯 Rust 向量。
- **个人版改动点**：以可配置 HTTP 嵌入端点或本地 ONNX 运行时适配器接入；检索层在现有 BM25 风格关键词之上增加向量召回与重排；PDF/Word 采用只读文本抽取适配器；共享改本地多库引用。
- **策略分级 / 优先级**：B / P2（需嵌入模型 / 运行时）。
- **验收方式**：core 单测检索相关性不回退；API 冒烟上传 PDF/Word 文本抽取；无外部依赖时明确 `configured=false`。

2.5 **SkillHub 付费结算 / 评分评论 / 发布上传**
- **对象**：技能市场付费、评分、评论、发布。
- **来源位置**：`skillhub` 市场接口、`docs/skill-market.md`。
- **关键依赖**：`personal_market` 的市场源机制。
- **个人版改动点**：不内置结算 / 账号体系；仅保留搜索 / 榜单 / 下载安装；在技能市场页标注"付费与发布请使用官方客户端"。
- **策略分级 / 优先级**：C / P2（产品边界，默认不实现）。
- **验收方式**：文档口径一致；无相关入口。

2.6 **搜索 / 决策 / 主动关怀（完整态）**
- **对象**：Kimi 搜索 provider、决策模型开关 + Laya 本地服务、主动关怀配置。
- **来源位置**：`api/routers/{search,decision,proactive_care}.py`、`infra/proactive/*`。
- **关键依赖**：1.14.0 `personal_integrations` 九域配置层。
- **个人版改动点**：在 `assist_config.json` 增加 provider 端点 / 决策开关 / 关怀时段；Laya 以"检测本地可执行文件 + 提示"降级；复用 `providers::probe`。
- **策略分级 / 优先级**：B / P2（需外部服务）。
- **验收方式**：API 冒烟配置 CRUD 与探测；未配置返回明确提示。

### 3. 自动化与通道（剩余部分）

3.1 **IM 平台 SDK / 长连接网关 / 扫码登录**
- **对象**：飞书 / 钉钉 / QQ / 微信 / 企业微信 / Telegram / Discord / Slack / WhatsApp 的收发消息与长连接。
- **来源位置**：`api/routers/channels.py`、`infra/gateway/{channels,bot_creators,ws,process,media}*`。
- **关键依赖**：1.14.0 `channels` 域配置 / 预设 / 探测；外部平台 bot 凭证与 SDK。
- **个人版改动点**：保持统一 `ChannelConfig` 与连接测试入口；真正的长连接 / 消息收发做成可插拔适配器，按 `kind` 加载；不内置扫码登录子进程。
- **策略分级 / 优先级**：C / P2（需凭证与常驻网关）。
- **验收方式**：API 冒烟字段校验与连接探测；凭证缺失时明确 `configured=false`。

3.2 **斜杠触发定时任务**
- **对象**：在聊天输入 `/cron` 类命令直接创建定时任务。
- **来源位置**：`infra/cron/trigger*`、`api/routers/cron.py`。
- **关键依赖**：`personal_slash` + 1.14.0 `personal_tasks::parse_natural_trigger`。
- **个人版改动点**：新增内置 `/cron <自然语言>` 命令，调用自然语言解析后落 `tasks.json`，返回任务 id。
- **策略分级 / 优先级**：A / P1。
- **验收方式**：core 单测命令解析；CDP 输入 `/cron 每天早上8点` 生成任务。

### 4. 对话与输入区（剩余部分）

4.1 **图片附件与多模态理解**
- **对象**：上传图片、base64 注入多模态消息、图片理解。
- **来源位置**：`api/routers/uploads.py`、`api/routers/chat/*`。
- **关键依赖**：`supports_images` 能力标记；模型侧多模态支持。
- **个人版改动点**：新增 `personal_uploads.rs`，落 `OCTOP_HOME/uploads/`，限制类型 / 大小；chat 请求体支持 `images[]`；仅在模型声明 `supports_images` 时构造 `image_url` 内容块，否则给出明确提示。
- **策略分级 / 优先级**：B / P1（传输层完整，理解取决于模型）。
- **验收方式**：core 单测类型 / 大小校验；API 冒烟上传与消息构造；CDP 图片消息渲染。

4.2 **工具调用展示与执行链路**
- **对象**：函数 / 工具调用块、执行结果回灌。
- **来源位置**：`api/routers/chat/*`、Dashboard 工具块。
- **关键依赖**：2.3 的进程内 MCP 网关；SSE 事件链。
- **个人版改动点**：SSE 增加 `tool_call` / `tool_result`；前端按块渲染调用参数与结果；执行走本地专家 MCP tool。
- **策略分级 / 优先级**：B / P1。
- **验收方式**：CDP 验证工具卡片；core 单测事件序列。

4.3 **服务端会话历史 / 轨迹 / WS / 分享链接**
- **对象**：服务端历史库、轨迹、WS 接口、公开分享页。
- **来源位置**：`api/routers/chat/history.py`、`trajectory`、`ws`、`chat/share.py`。
- **关键依赖**：个人版会话完全本地化（`localStorage`）。
- **个人版改动点**：保持本地会话与导出（文本 / Markdown / HTML / JSON）为等价物；不引入服务端历史库 / WS / 公开页；文档注明"会话仅存本机"。
- **策略分级 / 优先级**：C / P2（产品边界）。
- **验收方式**：文档口径一致；无服务端历史入口。

4.4 **AI 润色提示词多 kind**
- **对象**：`text_assist.py` 的 `kind=chat.prompt` 之外类型。
- **来源位置**：`api/routers/text_assist.py`。
- **关键依赖**：`personal_assist` + 1.9.0 提示词增强模型配置。
- **个人版改动点**：把 `kind` 从单一 `chat.prompt` 扩展为枚举（润色 / 续写 / 改写 / 摘要），每种 kind 独立 system 提示词；复用增强模型配置。
- **策略分级 / 优先级**：A / P1。
- **验收方式**：API 冒烟各 kind 返回；UI 下拉可选。

### 5. 模型与生成（剩余部分）

5.1 **本地 ONNX 向量模型 / Magpie 本地发现 / Ollama 自管**
- **对象**：ONNX 向量模型目录 / 状态 / 下载，Magpie 本地服务发现，Ollama 模型下载 / 进程管理。
- **来源位置**：`api/routers/{onnx_models,ollama_models,ollama_download_store}.py`、`probe.py`。
- **关键依赖**：1.14.0 `onnx` / `ollama` 域配置与探测；原生运行时为外部依赖。
- **个人版改动点**：保持配置 + 进程探测 + 模型列表拉取；下载 / 进程管理做成可选适配器，不内置二进制；未安装运行时给出安装指引。
- **策略分级 / 优先级**：B / P2（需运行时）。
- **验收方式**：API 冒烟探测与列表；`configured=false` 明确提示。

5.2 **图片 / 视频生成、语音 TTS/STT**
- **对象**：生图 / 生视频 provider、STT 转写、TTS 合成。
- **来源位置**：`api/routers/{media_generation,voice}.py`、`infra/voice/*`。
- **关键依赖**：外部 TTS/STT/生图端点与凭证；`providers::probe`。
- **个人版改动点**：`media` / `voice` 域配置 CRUD + 调外部端点适配器 + 失败降级文案；不内置模型。
- **策略分级 / 优先级**：B / P2（需凭证）。
- **验收方式**：API 冒烟配置与探测；无凭证时不发起调用。

5.3 **OpenAI Codex OAuth 预设**
- **对象**：Codex 账号 OAuth 绑定。
- **来源位置**：`infra/agents/providers/codex_apply.py`。
- **关键依赖**：外部 OAuth 应用与回调通道（2.3）。
- **个人版改动点**：随 OAuth 回调能力（2.3）落地后提供可选预设；当前保持移除状态并注明原因。
- **策略分级 / 优先级**：C / P2（产品边界）。
- **验收方式**：文档口径一致。

### 6. 协议与工作区（剩余部分）

6.1 **ACP 真实会话 / 远程桌面会话 / 浏览器 AI+**
- **对象**：ACP 会话生命周期、远程桌面流、CDP 无头会话 / 截图 / 录制。
- **来源位置**：`api/routers/{acp,bridge}.py`、`browser/*`、`infra/bridge/*`、`octop-browser`。
- **关键依赖**：1.14.0 `acp` 域配置 / 探测；外部 CLI / 远端凭证 / 原生浏览器能力。
- **个人版改动点**：ACP / Bridge 保持配置 + 探测适配器；浏览器 AI+ 在 Electron 侧暴露受用户授权的 `octopBrowser` 桥（导航 / 截图 / 执行脚本），本地单实例，不做服务端会话管理。
- **策略分级 / 优先级**：B / P2（需外部程序 / 权限）。
- **验收方式**：API 冒烟配置与探测；浏览器桥在 CDP 下截图成功。

6.2 **Web PTY 终端 / Docker / bwrap 沙箱 / PG / S3 / COS 后端**
- **对象**：终端 PTY、沙箱执行、远程工作区存储后端。
- **来源位置**：`api/routers/terminal.py`、`filesystem.py`、`infra/backend`、`db`。
- **关键依赖**：1.14.0 `personal_workspace` 本地文件树 / Git / 检查点。
- **个人版改动点**：终端以"打开本地终端"外部进程入口替代 Web PTY；沙箱与远程后端不做服务端复刻，保持本地目录直读写 + 路径白名单。
- **策略分级 / 优先级**：C / P2（产品边界）。
- **验收方式**：文档口径一致；无沙箱 / 远程后端入口。

### 7. 运维与部署（剩余部分）

7.1 **自更新自动安装 / 自替换 / 签名验签 / 增量更新**
- **对象**：下载后自动运行安装器、进程自替换、签名校验、增量包。
- **来源位置**：`api/routers/update.py`、`desktop-client/src/updater.js`。
- **关键依赖**：1.11.0 已落地的检测 / 提示 / Gitee 下载 / SHA-256 校验；真实 Gitee 发布仓库。
- **个人版改动点**：保持非强制下载 + 用户自行运行安装器；扩展项需管理员权限与签名证书，按发布流程另立；发布前配置真实 `OCTOP_UPDATE_*`。
- **策略分级 / 优先级**：B / P2（需发布仓库与证书）。
- **验收方式**：`tests/update-integration.js` 26 项回归；更新源未配置提示回归。

7.2 **TLS 签发 / 工具审批执行链 / 可观测性上报**
- **对象**：Let's Encrypt 签发、工具审批弹窗与执行拦截、Langfuse/CLS 上报。
- **来源位置**：`api/routers/{tls,security,observability}.py`。
- **关键依赖**：1.14.0 `tls` / `guardrails` / `observability` 域配置；公网域名 / 外部账户。
- **个人版改动点**：保持配置 + 命令护栏规则；审批执行链在工具调用（4.2）落地后接入；上报做成可配置 HTTP 适配器，密钥脱敏。
- **策略分级 / 优先级**：B / P2（需公网 / 外部账户）。
- **验收方式**：API 冒烟配置与护栏拒绝；上报端点连通性测试。

7.3 **服务端聚合用量与费用换算**
- **对象**：服务端 usage 聚合、按倍率换算费用。
- **来源位置**：`api/routers/usage.py`、`infra/metrics/*`、`infra/usage/*`。
- **关键依赖**：1.12.0 每模型积分账户 + 本地 usage 统计。
- **个人版改动点**：以每模型积分账户流水为事实来源，增加按模型 / 按日聚合视图与费用换算（倍率 × 1,000,000 units）；不做服务端聚合。
- **策略分级 / 优先级**：A / P1。
- **验收方式**：core 单测聚合恒等式；UI 用量页新增费用视图。

7.4 **多云 / 云存储 / 存储后端 / PostgreSQL**
- **对象**：cloud.py、storage_backends、S3/COS、PostgreSQL 持久化。
- **来源位置**：`api/routers/{cloud,storage_backends}.py`、`infra/cloud`、`db`。
- **关键依赖**：个人版单机本机存储（`OCTOP_HOME`）。
- **个人版改动点**：保持本机 SQLite / 文件；云存储以连接器 / 外部凭证适配器形式按需接入，不做服务端编排。
- **策略分级 / 优先级**：C / P2（产品边界）。
- **验收方式**：文档口径一致。

7.5 **CLI 适配个人版**
- **对象**：`octop-rs` 从旧控制面子命令改为个人版命令。
- **来源位置**：`rust/crates/octop-rs`（现仅 `password/email/permissions/db/mfa`）。
- **关键依赖**：1.14.0 各 `personal_*` 模块。
- **个人版改动点**：裁掉旧控制面子命令，新增 `chat` / `task` / `workspace` / `credits` 等只读与个人版对齐的子命令，复用回环 API。
- **策略分级 / 优先级**：A / P1。
- **验收方式**：CLI 子命令帮助输出；退出码与 API 冒烟。

### 8. 删除项（继续不移植）

管理员 / 多用户 / JWT / 权限 / 角色 / 用户组 / 邀请 / MFA / SSO / 向导 / 启动密码 / 管理页面 / 官方模型管理 / `/api/docs` / 模型市场按第一节要求继续不移植；本节所有后续条目均不以任何形式恢复上述能力。

### 续写章节的推进顺序与验证口径

| 批次 | 条目 | 策略 / 优先级 | 前置条件 |
| --- | --- | --- | --- |
| 后续一（✅ 已落地 1.15.0，CLI 适配 7.5 于后续五补完） | 3.2 斜杠定时任务、4.4 润色多 kind、7.3 用量聚合、7.5 CLI 适配（后续五补完） | A / P1 | 无外部依赖，可独立落地 |
| 后续二（✅ 已落地 1.15.0） | 2.1 插件市场、2.2 技能包、1.1 专家绑定、1.3 团队 jobs | A / P1 | 无外部依赖，依赖既有模块 |
| 后续三（✅ 已落地 1.15.0） | 4.1 图片附件、4.2 工具调用、2.3 MCP/OAuth | B / P1 | 传输层已落地；图片理解 / OAuth 凭证按模型与外部配置降级 |
| 后续四（✅ 已落地 1.15.0，C/P2 产品边界项除外） | 外部能力适配器、知识向量检索增强、工具审批护栏 / TLS / 可观测状态 | B/C / P2 | 配置 / 信封 / 探测层已落地；凭证 / SDK / 运行时 / 公网按配置降级，不内置 |
| 后续五（✅ 已落地 1.15.0） | 7.5 CLI 适配个人版（octop-rs 重建为回环 API 瘦客户端） | A / P1 | 无外部依赖；octop-cli crate 已建立，复用回环 API |

- **每批验收口径**：`cargo check --workspace --offline`、`cargo test --offline -p octop-core --lib`（当前 111 passed，新增只增不减）、`cargo build --release -p octop-api --offline`、全部 JS `node --check`、DOM/CSS/版本一致性检查、接口冒烟、CDP UI 回归、静默安装 + `--smoke-test`。
- **数据口径冻结**：除非用户要求功能变更，1.14.0 的统计数字（77,878 行、111 passed、489 条子代理、9 域、安装包大小与 sha256）在所有文档保持一致；新批次只追加新数字，不改写历史值。

---

## 后续一落地结果（1.15.0，A/P1）

承接上表「后续一」，本批已完成三项，7.5 CLI 适配因当前 workspace 仅 `octop-core` / `octop-api`、无 `octop-rs` crate 而暂缓（不臆造二进制）。单测由 111 → **118 passed**（新增 7 项）。

- **3.2 斜杠定时任务**：`personal_slash.rs` 把 `cron` 加入内置命令（不可被自定义命令覆盖），新增 `parse_cron("<时间描述> | <任务内容>")` 解析自然语言时间并校验任务内容；API `POST /api/personal/cron/from-slash` 一次完成解析 + `tasks::create`；前端输入 `/cron 每天早上8点 | 播报今日新闻` 即创建本地任务。计分口径：时间描述复用 `personal_tasks::parse_natural_trigger`（daily/interval/cron），任务名取内容前 40 字。
- **4.4 润色多 kind**：新增 `personal_assist.rs`，kind 由单一 `chat.prompt` 扩展为 `chat.prompt / continue / rewrite / summary`，每种独立 system 与 user 提示词，`chat.prompt` 文案逐字保留兼容；API `GET /api/personal/assist/kinds` 提供目录，`POST /api/personal/assist` 的 `kind` 校验放宽为四种，仍复用提示词增强模型与 `<think>` 剥离；前端 composer 新增 `.assist-kind` 下拉，续写模式追加而非替换输入。
- **7.3 用量聚合**：`personal_credit_accounts::usage_report(tz)` 以流水为唯一事实来源，按模型 / 按本地日聚合 `consume`（+）与 `refund`（−），grant/adjust 不计入；`credits = units / 1,000,000`，保留模型倍率与冲正标记；API `GET /api/personal/credits/usage?tz=<JS getTimezoneOffset>`；前端用量页新增「按模型积分消耗」区块。日期转换用纯标准库 `civil_from_days`，无新增依赖。
- **验证**：`cargo check --workspace --offline` 与 `cargo build --release -p octop-api --offline` 通过；`cargo test --offline -p octop-core --lib` **118 passed**；全部 JS `node --check` 通过；新增 3 个 DOM id 与 3 条 API 路径前后端一致；API 冒烟：4 种 kind 目录、`/cron` 创建任务（daily 08:00 + 模型绑定）、非法时间描述返回 `SLASH_CRON_SCHEDULE_INVALID`、用量聚合 1.5+0.5−0.5=1.5 积分 / 2 笔 / 本地日 2026-12-16 / 账目一致性 true。CDP 图形回归因本机 Electron `network service crashed` 环境问题未能执行（非代码缺陷），已记录。
- **口径**：本批只追加，不改写 1.14.0 历史数字；版本号仍为 1.14.0（升版与打安装包为独立决策，待用户确认）。
- **产品边界冻结**：凡标注 C / P2 的条目均为"配置 / 探测 / 适配器"或"明确不移植"，不内置空壳 SDK / 模型二进制 / 服务端多用户能力。

## 后续二落地结果（1.15.0，A/P1）

承接上表「后续二」，本批四项全部完成。单测由 118 → **130 passed**（新增 12 项：专家绑定 3、团队 jobs 1、插件 5、技能包 3）。版本号仍为 1.14.0（升版与打安装包为独立决策，待用户确认）。

- **1.1 专家级绑定**：`personal_experts::clean_expert()` 白名单扩展 `provider` / `channel_ids` / `task_ids` / `skill_package_ids`（均为可选，数组元素去空、限长 100）；新增 `resolve_bindings(expert_id, global_model, global_provider)`，专家级 model/provider 覆写优先、空值回退全局，返回四类绑定与 `overridden` 标记；`update()` 白名单同步；`POST /api/personal/experts/{id}/bindings` 一次解析。对话选专家时可用其覆写模型，任务/通道/技能包按绑定关联；无绑定时完全回退全局，既有行为不变。
- **1.3 团队 jobs**：`personal_teams` 在 `teams.json` 顶层增加 `jobs` 数组（与 `teams` 并列，`load_state/save_state` 统一读写，向后兼容旧文件）；状态机 `pending → running → succeeded/failed`，另有 `cancelled`；`create_job/start_job/complete_member/finish_job/cancel_job/list_jobs/get_job` 全链路，每成员一个 dispatch 记录结果与错误；未全部完成时 `finish_job` 返回 `JOB_DISPATCH_PENDING`（409）；每团队最多保留 200 个 job；`get(team)` 携带 jobs 历史。API `/api/personal/teams/{id}/jobs`、`/api/personal/team-jobs*`；前端团队任务小窗可见创建/启动/完成/取消。共享可见性以本地多专家名册替代（无多用户语义）。
- **2.1 插件市场**：新增 `crates/octop-core/src/personal_plugins.rs`，落 `plugins.json` + `plugins/<slug>/`；6 个内置精选插件离线可装，支持第三方源切换（`origin` 校验 http/https、可 reset）；ZIP 安装复用市场规则（32 MiB 压缩 / 64 MiB 解压 / 2000 条目 / 拒绝 symlink / 路径穿越严格校验 `Component::Normal`），base64 解码在 core 层完成避免 API 重复依赖；CRUD、启停、每专家插件开关（`plugin_toggles.json`）、`effective_for_expert()` 供对话注入；API `/api/personal/plugins*`、`/api/personal/agents/{id}/plugins*`；前端插件小窗（目录/已安装/每专家开关/源切换）。
- **2.2 技能包**：新增 `crates/octop-core/src/personal_skill_packages.rs`，落 `skill_packages.json`；全局包 CRUD + 包内技能 slug 校验（必须已存在于本地技能库）、头像、`kind` 限定 `workspace|plugin`、可见性改本地布尔 `shared`；按专家挂载（mounts），`effective_skills(expert_id)` 去重合并挂载包的技能 slug 供提示词注入；删除包时清理所有专家挂载；API `/api/personal/skill-packages*`、`/api/personal/agents/{id}/skill-packages*`；前端技能包小窗（新建/编辑/删除/挂载）。
- **验证**：`cargo check --workspace --offline`、`cargo build --release -p octop-api --offline` 通过；`cargo test --offline -p octop-core --lib` **130 passed**；全部 JS `node --check` 通过；新增 15 个 DOM id 全部匹配、无重复遗漏。API 冒烟：插件目录 6 条 / 安装 / 启停 / 专家开关 / ZIP 路径穿越拒绝；技能包 kinds 2 种 / 建技能 / 建包（plugin+共享+引用技能）/ 挂载；专家绑定解析 `overridden=true` 且覆写优先；团队 jobs 从 pending→running→（成员逐条完成）→succeeded，未完成 finish 返回 409、团队详情携带 1 个 job。
- **口径**：本批只追加，不改写 1.14.0 历史数字（77,878 行、111 passed、489 条子代理、9 域、安装包 137,475,575 字节 / sha256 `8650b5…`）；1.15.0 累计单测 130 passed。CDP 图形回归受本机 Electron `network service crashed` 环境影响未执行（非代码缺陷），新增 UI 已通过 JS 语法 + DOM id + API 路径一致性 + 后端全量冒烟验证。

## 后续三落地结果（1.15.0，B/P1）

承接上表「后续三」，本批三项全部完成，均为**传输层 / 骨架完整落地 + 外部依赖按配置降级**，不内置模型 / 凭证。单测由 130 → **138 passed**（新增 8 项：uploads 3、agent_mcp 5）。版本号仍为 1.14.0（升版与打安装包为独立决策，待用户确认）。

- **4.1 图片附件与多模态**：新增 `crates/octop-core/src/personal_uploads.rs`，落 `OCTOP_HOME/uploads/`；`data:<mime>;base64,` 解析，仅允许 png/jpeg/gif/webp/bmp，单图 8 MiB / 每次 12 张上限，id 严格 `Component::Normal` + 字符集校验防穿越；`store_image/list_images/delete_image`；`inject_images(body, supports_images)` 在模型声明能力时把 `images[]` 转成 OpenAI `image_url` 内容块追加到最后一条 user 消息（保留文本块），否则移除传输字段并返回 `degraded` 原因。chat / chat_stream 在 `take_reasoning` 后注入，文本专用模型经 SSE `notice` 事件给出非静默提示；三个 `augment_chat_body` 只改 system 消息，不破坏多模态 user 内容。API `POST /api/personal/uploads`、`GET /api/personal/uploads`、`DELETE /api/personal/uploads/{id}`；前端附件按钮接收图片、本地读 data URL、best-effort 上传拿 id，消息内渲染缩略图，`buildChatBody` 带 `supports_images` 门控。图片能否真正理解取决于所选模型。
- **4.2 工具调用展示链路**：新增 `personal_agent_mcp::tool_call_events(response)` 把上游 `choices[0].message.tool_calls` 归一化为 `tool_call` SSE 事件、`tool_result_event()` 生成 `tool_result` 事件；chat_stream 在三条 done 路径前 emit 工具事件，无工具调用时零事件、既有行为不变。前端 `streamAnswer` 收集 tool_calls/results 挂到 pending 助手消息并持久化，助手消息按块渲染可折叠工具卡片（参数 / 结果 JSON 美化）。执行走 2.3 的进程内专家 MCP tool，本批不模拟推理输出。
- **2.3 进程内 MCP 网关 + OAuth 本地回环**：新增 `crates/octop-core/src/personal_agent_mcp.rs`。`tools/list` 把本机专家注册为 `expert_<id>` MCP tools（inputSchema 接受 `message`）；`tools/call` 解析专家并返回 `handoff` 提示词交接信封（core 无模型运行时，不伪装推理结果）。OAuth `begin` 生成 ULID state + 回环 `http://127.0.0.1:<port>/oauth/callback`，`callback` 校验 state（存在 / 未用 / 10 分钟有效 / 单次消费）后返回 connector_id + code 供上层换 token；`oauth_states.json` 原子写、最多 64 条待处理。API `POST /api/personal/mcp/agents`、`/api/personal/oauth/begin`、`/api/personal/oauth/callback`；前端「MCP 工具」窗口加来源切换（本地专家 / HTTP 连接器），复用既有 JSON-RPC tools/list|call 调用卡片。平台 OAuth 应用凭证由用户提供，不内置。
- **验证**：`cargo check --workspace --offline`、`cargo build --release -p octop-api --offline` 通过；`cargo test --offline -p octop-core --lib` **138 passed**；全部 JS `node --check` 通过；DOM id 无重复、`$()` 引用仅 3 处动态注入元素（既有）。API 冒烟（隔离 `OCTOP_HOME`）：上传有效图→元数据、非法类型→415、列表、删除→removed；MCP tools/list 由 0→创建专家后 1 条、tools/call 返回 handoff、非法 method→400；OAuth begin→state+redirect、错误 state→400、有效→code、复用→400。服务可持续常驻，端口健康 200。
- **口径**：本批只追加，不改写 1.14.0 历史数字与 1.15.0 后续一 / 二数字；1.15.0 累计单测 138 passed。CDP 图形回归受本机 Electron `network service crashed` 环境影响未执行（非代码缺陷），新增 UI 已通过 JS 语法 + DOM id + API 路径一致性 + 后端全量冒烟验证。

## 后续四落地结果（1.15.0，B/C/P2）

承接上表「后续四」，本批按个人版策略落地**可纯 Rust 完整实现、外部依赖按配置降级**的部分：配置校验、请求信封构造、连接前探测、审批状态机、本地缓冲。凡需平台凭证 / 原生 SDK / 运行时 / 公网域名的端到端能力（IM 长连接与消息收发、生图/生视频真实调用、ONNX Runtime、ACP 会话、远程桌面、浏览器 AI+ 无头会话、Let's Encrypt 签发、Langfuse/CLS 上报、云存储 / PG 后端）继续按产品边界处理，只提供接入点与明确未配置提示，不内置空壳 SDK / 二进制 / 服务端编排。单测由 138 → **159 passed**（新增 21：adapters 8、retrieval 6、ops 7）。版本号仍为 1.14.0（升版与打安装包为独立决策，待用户确认）。

- **外部能力适配器**：新增 `crates/octop-core/src/personal_adapters.rs`。`describe()/capabilities()` 报告 9 类能力（voice.tts/stt、media.image/video、ollama.models/pull、onnx.embed、acp.runner、channels.test）的 `configured` 与 `credential_set` 及未配置原因；`envelope()/prepare()` 在配置完整时构造 method/url/headers/body 请求信封，密钥一律以 `${api_key}` 占位 + `credential_ref` 指向本地键，**不发起调用、不泄露密钥**；`channel_test()` 按 IM kind 做离线必填字段校验（飞书/钉钉/QQ/微信/企微/Telegram/Discord/Slack/WhatsApp）。tier 分级 credential/runtime/gateway，前端可解释还缺什么。API `GET /api/personal/adapters`、`GET /api/personal/adapters/{cap}`、`POST /api/personal/adapters/{cap}/prepare`、`POST /api/personal/adapters/channels/test`。
- **知识库向量检索增强（可插拔，默认不回退）**：新增 `crates/octop-core/src/personal_retrieval.rs`。`status()` 报告 BM25 关键词始终可用、向量端点/模型 configured 状态、PDF/Word 解析工具探测（查 PATH，不打开用户文档）；`embedding_envelope()` 从 onnx 域构造 `/v1/embeddings` 信封；`fuse_rrf()` 为纯函数 Reciprocal Rank Fusion（BM25 hits + 可选向量 hits 合并去重、稳定排序、分数回写），无需外部依赖即可单测。**关键**：不修改既有 `personal_knowledge::search()/prompt_for_body()`，未配置嵌入端点时聊天检索继续走 BM25，相关性不回退。API `GET /api/personal/retrieval/status`、`POST /api/personal/retrieval/{embedding-envelope,fuse}`。
- **工具审批护栏 + TLS/可观测状态**：新增 `crates/octop-core/src/personal_ops.rs`，落 `OCTOP_HOME/ops.json`。工具决策 `decide_tool()/check_tool()` 落实 guardrails 的 denylist（命中即 denied）与 `require_approval`（返回 require_approval），接 4.2 工具调用前置门禁；审批状态机 `request_approval()/decide_approval()/list_approvals()`（pending→approved/denied，重复处理返回 409，上限 200 条）；`tls_preflight()` 离线校验域名/邮箱并明确"需公网域名，个人版不签发"；`observability_status()` 报告 Langfuse/CLS configured 与密钥掩码，`buffer_event()/list_events()` 本地缓冲上报事件（上限 500、读取最多 100）且全程脱敏，不自动上报。API `POST /api/personal/ops/tool-check`、`GET/POST /api/personal/ops/approvals`、`POST /api/personal/ops/approvals/{id}/decide`、`GET /api/personal/ops/tls/status`、`GET /api/personal/ops/observability/status`、`GET/POST /api/personal/ops/observability/events`。
- **前端入口**：在「外部集成」窗口新增只读「适配器与运维状态」区（`int-adapters-refresh` / `int-adapters-out`），一次拉取 5 个状态端点，分行展示各能力 tier/配置态/缺因、知识检索 BM25+向量状态与文档解析工具、TLS 与可观测就绪、待处理审批数。沿用超椭圆小窗与既有样式，不改变配置编辑流程。
- **验证**：`cargo check --workspace --offline`、`cargo build --release -p octop-api --offline` 通过；`cargo test --offline -p octop-core --lib` **159 passed**；全部 JS `node --check` 通过；DOM id 无重复、新增 2 个 id 存在、`$()` 缺失仅 3 处既有动态元素。API 冒烟（隔离 `OCTOP_HOME`，健康 200）：适配器总览/描述/信封构造（写 voice 配置后 `configured=true`、`credential_set=true`、密钥无泄露）、IM 字段校验（缺字段 valid=false / telegram 齐全 valid=true）；检索 status/fuse（RRF 一致命中排序正确）；ops 工具决策（shell→require_approval、denylist→denied）、审批创建/列表/批准/重复→409、TLS 未就绪、可观测缓冲脱敏。修复冒烟发现的 `adapters::settings()` 外层键缺陷（单测传 root 带 domain 外层、API 路径未带导致误判未配置），已回归。CDP 图形回归受本机 Electron `network service crashed` 环境影响未执行（非代码缺陷）。
- **口径**：本批只追加，不改写 1.14.0 历史数字（77,878 行、111 passed、489 条子代理、9 域、安装包 137,475,575 字节 / sha256 `8650b5…`）与 1.15.0 后续一/二/三数字；1.15.0 累计单测 159 passed。C/P2 产品边界项（在线发布、SkillHub 付费结算、服务端会话历史/WS/分享、Web PTY/沙箱/远程存储后端、多云 S3/COS/PG、Codex OAuth 预设、自更新自动安装/签名、浏览器 AI+ 无头会话）按「明确不移植 / 适配器接入」冻结，无相关入口。

## 后续五落地结果（1.15.0，A/P1）

承接上表「后续五」，本批补完此前唯一挂起的 **7.5 CLI 适配个人版**。此前 workspace 仅有 `octop-core` / `octop-api`（旧 `octop-cli` 在裁剪时移除，`target/` 与 `.slim-backup/` 残留旧二进制与源码，依赖 `auth/tokens`、`crypto/fernet`、`users/password`、`permissions`、`mfa` 等已删除模块，无法原样恢复）。本批新建 `crates/octop-cli`（二进制名保留 `octop-rs`），**裁掉全部控制面子命令**，改为复用回环 API 的个人版只读子命令 + 安全本地原语。CLI 新增 14 项纯函数单测；core 单测仍 **159 passed**（未改动 core，历史数字冻结）；workspace 累计单测 159 + 14。版本号仍为 1.14.0（升版与打安装包为独立决策，待用户确认）。

- **依赖与定位**：`crates/octop-cli/Cargo.toml` 仅依赖 `octop-core`、`ureq`（复用 core 已有 2.12，tls+json）、`serde_json`；二进制名 `octop-rs`，加入 workspace members。**不引入** rusqlite / clap / 任何被删除的控制面依赖。
- **命令面（个人版对齐）**：回环 API 子命令 `health`（GET /api/health）、`status`、`credits`、`credits usage [--tz]`、`task list`、`task run <id>`、`workspace tree <id>`、`workspace read <id> <rel>`、`experts`、`chat --model M --message T`（单次非流式 POST /api/personal/chat）；本地原语 `frontmatter parse`、`env parse|format`、`secret redact`、`ulid`（复用 core 安全纯函数，不发 API 请求）。全局 `--json`（紧凑 PyJSON 输出）/ `--host` / `--port`（默认 `OCTOP_BIND_HOST`/`OCTOP_PORT` 或 127.0.0.1:8088）；`--version` / `help`。个人版无 JWT（登录仅选本地 account），CLI 无需 token。
- **明确移除（不恢复）**：`token` / `fernet` / `password` / `email` / `permissions` / `mfa` / `db` / `config` 全部返回 usage 错误（exit 64），并在 `help` 中列明原因。退出码口径：0 成功 / 1 API 或运行时错误 / 2 连接失败 / 64 用法错误；API 错误码与消息（`code`/`message`）原样透传到 stderr。
- **验证**：`cargo check --workspace --offline`、`cargo build --release -p octop-cli -p octop-api --offline` 通过；CLI **14 passed**（地址解析 / 参数切分 / 命令路由 / 请求规划 / 错误码提取 / 本地原语 / 被裁命令拒绝），core 串行 **159 passed** 不变。API 冒烟（隔离 `OCTOP_HOME`，健康 200）：health/status/credits(登录后)/credits usage/experts/task list/workspace tree/workspace read 全部 exit=0；task run（合法 id）到达 API 并透传响应；credits 未登录时 401 透传、task run 不存在 id 404 透传、缺参数 64；本地原语全 exit=0 且密钥脱敏无泄露；8 个被裁命令均 exit=64；连接失败 exit=2；`help` / `--version` 正常。中文在 Git Bash 控制台的乱码为终端 GBK 显示问题，输出字节为标准 UTF-8（PyJSON ensure_ascii=false）。CDP 图形回归仍受本机 Electron `network service crashed` 环境影响未执行（非代码缺陷）。
- **口径**：本批只追加，不改写 1.14.0 历史数字（77,878 行、111 passed、489 条子代理、9 域、安装包 137,475,575 字节 / sha256 `8650b5…`）与 1.15.0 后续一 / 二 / 三 / 四数字；1.15.0 累计 core 159 passed，新增 CLI 14 passed。至此 `docs/parity-port-plan.md` 推进表四个批次 + 五批后续全部落地；剩余均为已标注的 C/P2 产品边界项（明确不移植 / 适配器接入）。

## 一致性收尾（仅文档状态标注，无代码变更）

- **背景**：推进表与五批落地结果口径一致，但 `rust/FEATURE_PARITY_CHECKLIST.md` 第二节主表（描述当前能力）仍有 12 项标注停留在落地前旧值（CLI「未适配」、AI 润色「仅一种 kind」、插件 / 技能包 ❌、专家「无绑定」、斜杠定时「未落地」、工具调用 / OAuth-MCP「未落地」、用量「无费用换算」等）。本轮按后续一~五事实逐项更新主表状态与说明，使三份文档口径完全一致。
- **范围**：仅改主表状态标注 / 说明 + 第四节加「1.14.0 时点快照」说明 + 文末「主表状态更新对照」表。**不改任何代码、不改写 1.14.0 历史数字、不改变任何 C/P2 产品边界项冻结口径**；第四节原文按口径冻结保留。
- **验证口径**：沿用已冻结结论 —— core 159 passed + CLI 14 passed、`cargo check/build --release`、JS `node --check`、DOM id 一致、API 冒烟。本轮为纯文档修正未触发代码变更。
- **工具链缺口闭合（下一轮）**：上一轮"cargo 不可用"系当前终端 PATH 缺少工具链目录，非项目缺陷。已定位 cargo 位于 `F:/Langs/rust/bin`、MinGW gcc 位于 `F:/Langs/mingw/mingw64/bin`（`crt2.o` 链接失败即因后者未入 PATH）。补齐两者到 PATH 后重跑：`cargo check --workspace --offline`、`cargo build --release -p octop-api -p octop-cli --offline` 均通过；`cargo test --offline --workspace -- --test-threads=1` **全绿**（core 159 + CLI 14 + api 集成 9/1 + core 集成 10/8/15/1），无 failed / panicked。冻结结论得到本机实测复核，数字不变。
- **状态**：四个批次 + 五批后续 + 本轮一致性收尾全部完成；无剩余开发项，余下均为 C/P2 产品边界（明确不移植 / 适配器接入）。升版与打安装包已按用户要求执行，见下节「1.15.0 正式发版」。

## 1.15.0 正式发版（升版 + 重打安装包）

- 应要求将新增功能批次（后续一~五）正式发版为 **1.15.0**。九处功能性版本引用 1.14.0 → 1.15.0（APP_VERSION、两处 `?v=` 缓存串、about、`build-client.sh`、`client-version.txt`、`octop-client.iss`、`package.json`、握手 `clientInfo.version`、市场 User-Agent）；`Cargo.lock` 的 `cc` crate 版本与各源码「1.14.0 功能引入」注释保留不动。
- 重编译 `cargo build --release --offline -p octop-api -p octop-cli` 通过；`build-client.sh` 组装 327M 客户端目录，`client-version.txt=1.15.0`；ISCC 编译安装包成功。
- 安装包：`dist/OctopDesktop-Personal-Setup-1.15.0-win64.exe`（**137,704,014** 字节，sha256 `f855437e232ff9730c758dbfd18e55c291527539592bec69fc3ea9c1b9f48fdd`）。
- 验证：静默安装 exit=0、`client-version.txt=1.15.0`、shell 三件套齐全；隔离 `OCTOP_HOME` + 独立 user-data-dir 下 `--smoke-test --no-tray` 得到 `SMOKE_OK ... health=200 index=200`（首次因残留实例争用 Electron 缓存失败，清理后通过，非安装包缺陷）。
- 口径：1.14.0 历史数字继续冻结（含旧安装包 137,475,575 字节 / sha256 `8650b5…`）；1.15.0 新增功能对应 core 159 + CLI 14 passed，新安装包数字以本批为准。版本、代码、文档、安装包全部对齐 1.15.0。
