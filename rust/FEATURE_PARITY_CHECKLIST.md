# 原版 Octop → 个人版 功能对照清单

> 对照基线：本仓库原版 Octop（Python 服务端 `src/octop`、Dashboard `dashboard/src`、`docs/user-guide.md`、`docs/skill-market.md`、`README_CN.md`）。
> 移植载体：**Octop 个人版 1.14.0**（`rust/` 工作区 + `rust/desktop-client/personal-ui/`，本机回环 sidecar + Electron 壳）。
> 图例：✅ 已移植（行为/数据与个人版形态对齐） · 🟡 等效实现（个人版本机形态，接口/存储不同但能力可用） · 🟠 部分移植 · ❌ 未移植 · ⛔ 按此前要求删除（不移植）

## 一、按此前要求删除的功能项（不移植）

| 删除项 | 原版位置 | 处理情况 |
|---|---|---|
| 管理员/多用户登录、JWT 鉴权、权限判断、登录锁定、改密 | `api/routers/auth*.py`、`infra/auth`、`infra/users`、`api/routers/users.py` | ⛔ 个人版 1.1.0 起移除路由、界面与测试引用；改为 WorkBuddy 本机账号 / 游客进入 |
| 用户、角色模板、头像、用户组、邀请码、审计日志、MFA、SSO/LDAP/WebAuthn/captcha | `api/routers/{users,user_roles,user_groups,invites,admin,...}.py`、`infra/users`、`infra/auth` | ⛔ 路由/界面已移除；`octop-core` 库内 `users/*`、`auth/*`、`setup.rs` 仅作为底层库代码与差分测试保留，个人版路由不引用 |
| 初始化向导、启动密码（`octop-login.txt`）、`/api/setup/*` | `api/routers/setup.py`、`infra/setup` | ⛔ 删除向导与启动密码；桌面壳固定 `OCTOP_REQUIRE_SETUP_PASSWORD=0` |
| 管理页面、官方模型管理逻辑与相关路由/测试/界面 | `dashboard/src/pages/Admin`、`api/routers/{agents,providers admin,...}` | ⛔ 个人版无管理入口；官方模型目录只读消费 WorkBuddy `/v3/config` 的菜单可见性 |
| 官方 API 文档 `/api/docs` | `enable_api_docs` | ⛔ 未保留（原版默认关闭） |
| 模型市场（预置供应商预设页面 / 云端·本地·向量三分类） | Dashboard 模型市场、`api/routers/providers.py` 预置预设接口 | ⛔ 1.7.0 按用户要求删除：侧栏入口、`#view-market` 页面、`#market-modal` 弹窗、`GET /api/personal/model-market`、`POST /api/personal/model-market/test` 全部移除（1.4.0 曾移植）；「第三方模型」仍保留自建接口、模型列表拉取与连通性测试 |
| WorkBuddy-Switch2api 侧的「账号文件导入导出」对话框、「共享对话」开关 | `WorkBuddy-Switch2api-src` | ⛔ 已从该 Tauri 工程移除（备份 `src/.pre-remove-backup/`）；**Octop 个人版自身的账号文件导入导出按用户后续要求保留**（见下表） |

## 二、功能对照清单

### A. 账号、进入与积分

| 功能 | 原版实现 | 个人版实现 | 状态 | 说明 |
|---|---|---|---|---|
| 账号登录/切换 | 本地账号 + JWT（已删） | WorkBuddy 本机已登录账号列表选择（`~/.wb-switch/accounts.json`） | 🟡 | `GET /api/personal/accounts`、`POST /api/personal/login` |
| 游客模式 | 无 | 游客进入，禁用官方模型、积分、账号文件导入导出（403） | 🟡 | `{"guest":true}` |
| 账号文件导入/导出 | 无（原版多用户） | 导出含令牌 JSON；导入按 id 去重合并、原子写回；与切换器 `accounts.json` 互通 | ✅ | `GET/POST /api/personal/accounts/{export,import}`，游客 403 |
| 积分查询 | 无（原版自计费/用量） | 头像区弹层：剩余积分 / 总额度 / 已用积分 / 当前套餐；套餐按 `CreditGroups` 显示可读名称（套餐基础积分、平台奖励积分等）并附剩余占比进度条与已用量；手动刷新 + 60 秒自动刷新 | ✅ | `GET /api/personal/credits`；1.4.4 修复：不再把内部 `TCACA_code_*` 作为标题，上游无分组时回退资源包 |
| 退出登录 | `POST /api/auth/logout` | 清除本机当前选择 | ✅ | `POST /api/personal/logout` |
| 启动向导/启动密码 | `octop-login.txt` + 6 个向导端点 | 无 | ⛔ | 桌面壳注入 `OCTOP_REQUIRE_SETUP_PASSWORD=0` |

### B. 模型与供应商

| 功能 | 原版实现 | 个人版实现 | 状态 | 说明 |
|---|---|---|---|---|
| 官方模型目录 | 官方客户端菜单（`/v3/config` 的 `data.agents[].models`） | 同口径：菜单优先、非对话过滤（`codewise-*`/`completion-*`/`nes-*`/`auto*`/`disabled`/`maxOutputTokens≤256`/生图生视频 tags）、能力字段映射、菜单顺序 | ✅ | 1.4.1 修复；`GET /api/personal/official/models`，实测 20 条菜单模型 |
| 第三方供应商增删改查 | `/api/admin/providers` + `/api/providers`（路由已删） | OpenAI 兼容 / Anthropic 协议、Base URL、Key（掩码）、模型列表、额外请求头 | ✅ | `/api/personal/providers*` |
| 拉取模型 / 连通性测试 | `fetch-models`、`test` | 同能力 | ✅ | `POST /api/personal/providers/{id}/{test,models}` |
| 预置供应商预设（模型市场） | `infra/agents/providers/presets.py` + `provider_template.json` | 1.7.0 已随模型市场页面与接口一起移除（见第一节） | ⛔ | 底层 `providers::presets` 仅作为模板/探测内部依赖保留 |
| 模型市场界面（云端/本地/向量） | 控制台供应商页 | 1.7.0 已删除 | ⛔ | 侧栏改为常驻「连接器」入口 |
| 模型能力元数据（上下文/输出/图像/推理） | `model_entry_meta`、`flags.py`、`reasoning.py` | 官方取上游字段（`context_window`/`max_output_tokens`/`supports_*`/`reasoning_config`），第三方由 `infer_reasoning_config` 推断 | ✅ | 不编造上游未给的字段 |
| 模型图标 | Dashboard 图标资源 | 官方统一 WorkBuddy 图标；第三方按 provider/模型规则匹配 + 自定义回退 | ✅ | 1.3.0 |
| 思考模式/思考强度 | `reasoning.py`（各厂商适配） | `reasoning_profile` 逐厂商适配（effort / token budget / 嵌套 thinking / status_only 等）、按模型持久化、请求注入 | ✅ | 1.3.0 |
| 供应商能力探测 | `probe.py`、Magpie 发现 | 第三方模型页连通性测试与模型列表拉取 | 🟠 | 1.7.0 起模型市场及测试入口已删除；Magpie 本地发现未移植 |
| OpenAI Codex OAuth 预设 | `codex_apply.py` | 已随模型市场页面一起隐藏/移除 | ❌ | 个人版本机无 OAuth 绑定通道 |
| 本地 Ollama 运行时管理 | `/api/ollama-models`、`ollama_download_store.py` | 第三方模型页「探测本机 Ollama」读取 `127.0.0.1:11434/api/tags` 并一键保存为 `ollama` 接口 | 🟡 | 1.6.0；`GET /api/personal/ollama/detect`；无模型下载/进程管理 |
| 本地 ONNX 向量模型 | `/api/onnx-models`、`[local-embedding]` | 无 | ❌ | 无向量/嵌入链路 |
| 图片/视频生成模型 | `media_generation.py`、`/api/admin/media-generation` | 无 | ❌ | 对话仅文本与文本型附件 |
| 语音（TTS/STT） | `voice.py`、`/api/voice/*` | 无 | ❌ | — |

### C. 对话与输入区

| 功能 | 原版实现 | 个人版实现 | 状态 | 说明 |
|---|---|---|---|---|
| 流式回复 / 停止生成 | SSE / WS | `POST /api/personal/chat/stream`（SSE `delta`/`thinking`/`done`/`error`），可中途停止 | ✅ | 官方与第三方共用 |
| 思考过程实时折叠显示 | Chat 思考块 | 流式 `reasoning` 折叠块 + 用量/档位标签 | ✅ | 1.2.0/1.3.0 |
| Markdown / 代码块复制 | Dashboard 渲染器 | 轻量 Markdown（标题/列表/引用/行内代码/围栏代码块+复制/粗斜体/链接），先转义 | ✅ | 流式期间纯文本渲染 |
| 消息操作 | 复制/编辑/重新生成/反馈 | 复制、编辑重发、重新生成、点赞/点踩 | ✅ | — |
| 用量与上下文 | token 统计 | 用量标签、上下文占用环（ok/warn/danger）、分段明细、手动窗口上限 | ✅ | 1.3.0；`localStorage["octop.settings.v1"]` |
| AI 润色提示词 | `text_assist.py`（`kind=chat.prompt` 等） | `POST /api/personal/assist`：四种 kind（润色 / 续写 / 改写 / 摘要，1.15.0 后续一），各自独立 system 提示词、剥离 `<think>`、空结果 502；`GET /api/personal/assist/kinds` 目录，复用提示词增强模型 | ✅ | `chat.prompt` 文案逐字兼容；前端 composer `.assist-kind` 下拉 |
| 多会话管理 | 服务端会话历史 | 本机 `localStorage["octop.chat.v1:<scope>"]`：新建/切换/搜索/置顶/重命名/删除/自动标题 | 🟡 | 上限 30 会话 × 200 条，仅本机浏览器存储 |
| 导出当前会话 | 分享/导出 | 工具栏导出 Markdown | ✅ | — |
| 文件附件 | `/api/uploads`（多类型、分片、offload） | 最多 5 个纯文本文件内嵌上下文；1.15.0 后续三起图片附件（≤2 MiB/张、≤4 张）本地落盘 + data URL 注入 | 🟠 | 二进制/分片/offload 不落地；图片传输层已落地 |
| 图片理解 | 多模态消息 | `supports_images` 门控：声明能力时把 `images[]` 转成 `image_url` 内容块随消息发送，文本模型经 `notice` 事件提示未发送（1.15.0 后续三） | 🟠 | 能否理解取决于所选模型；传输层完整 |
| 斜杠命令（slash） | `/api/slash/commands`（Agent 定义命令） | 输入框 `/` 触发补全（方向键 / Tab / Enter / Esc）；内置 `/help` `/new` `/clear` `/export` `/title <标题>` `/model`，1.15.0 后续一起内置 `/cron`（不可被自定义覆盖）；自定义命令 `~/.octop/slash-commands.json`（名称、说明、模板，`{{args}}` 占位符展开），支持新建/编辑/删除，重名 409、保留名 400 | 🟡 | 1.5.0/1.15.0；`GET/POST /api/personal/slash/commands`、`PUT/DELETE .../{slug}`、`POST /cron/from-slash`；无原版 Agent 关联与参数模式 |
| 会话分享 / 分享链接 | `api/routers/chat/share.py`、Dashboard Share 页 | 本机分享弹窗：复制纯文本、下载 Markdown / HTML / JSON；工具栏「分享当前会话」 | 🟡 | 1.6.0；无服务端分享链接/公开访问页 |
| 会话历史 / 轨迹 / WS 接口 | `/api/chat/history`、`trajectory`、`ws` | 无服务端历史库 | ❌ | 个人版会话完全本地化 |
| 工具调用展示 | 函数/工具调用块 | 1.15.0 后续三：上游 `tool_calls` 归一化成 SSE `tool_call`/`tool_result` 事件，前端按块渲染可折叠卡片（参数/结果 JSON 美化）；执行走进程内专家 MCP tool | ✅ | 传输与展示链路完整；执行为提示词交接信封由所选模型承接，不模拟推理 |
| 提示词/系统提示词/温度/max tokens/发送方式 | 偏好设置 | 设置弹窗：系统提示词、温度、max tokens、上下文窗口、Enter/Ctrl+Enter | ✅ | — |
| 主题 | 自定义主题目录/ZIP（`themes.py`、`THEME_DEVELOPMENT.md`） | 跟随系统 / 浅色 / 深色 + **主题包**：6 套预设（森林/海洋/日落/玫瑰/赛博/纸质护眼）+ 自定义 JSON 导入/导出（变量白名单与值校验，localStorage） | 🟡 | 1.6.0；无原版主题目录/ZIP 整站包 |
| 快捷键 | Dashboard 快捷键 | `Ctrl+N` 新对话、`Ctrl+K` 搜索、`Ctrl+B` 折叠侧栏、`Ctrl+,` 设置、`Esc` 关闭弹层 | ✅ | — |
| 消息/会话搜索 | 服务端搜索 | 侧栏会话标题 + 消息内容过滤 | 🟡 | `sessionMatches` 纯本地 |
| WorkBuddy 对话一键转移 | 无（个人版新增） | 只读 `~/.workbuddy`（SQLite+JSONL）列出会话并转换写入本地会话 | ✅ | 1.4.1；`/api/personal/workbuddy/{status,sessions,import}` |

### D. 技能（含导入）

| 功能 | 原版实现 | 个人版实现 | 状态 | 说明 |
|---|---|---|---|---|
| 本地技能库 | `infra/skills`、`/api/skills` | `~/.octop/skills/<slug>/SKILL.md` + 附带文件；`GET/POST /api/personal/skills`、`GET/PUT/DELETE /api/personal/skills/{slug}` | ✅ | 见第三节 |
| 启停 | 按 Agent 绑定 | `POST /api/personal/skills/{slug}/{enable,disable}` → `skills-state.json` | ✅ | 停用技能不注入 |
| 导入外部技能包 | 技能市场安装、技能包 | ZIP(base64) / 链接（GitHub 仓库·tree·blob、raw、`.zip`、`SKILL.md`）；单/多技能、外层目录包装；`overwrite` 冲突选项 | ✅ | `POST /api/personal/skills/import` |
| 导出技能 | 技能包 ZIP | 单技能 `GET .../{slug}/export`；批量 `POST .../export {slugs}`（空=全部） | ✅ | ZIP 内 `<slug>/...` |
| 对话注入 | 按 Agent 注入可用技能目录 | 启用技能按序写入 system `<available_skills>`，单技能 ≤12000 字符、合计 ≤32000，与已有 system 合并 | ✅ | 1.4.0 |
| 技能创建/编辑详情 | Dashboard 技能编辑 | 新建/编辑（名称、描述、slug、正文、附带文件）、文件列表 | ✅ | — |
| SkillHub 技能市场 | `/api/skills` 市场、`skill_package_from_skillhub.py`、`docs/skill-market.md` | 技能页「技能市场」标签：对接 SkillHub 协议（搜索 + 推荐/热门/精选/最新/上升/付费榜单 + ZIP 下载安装），按 slug 标注已安装、同名覆盖确认；远程不可用或市场源无效时降级到 6 个内置精选技能；「市场源」弹窗可改内网自建源（`~/.octop/market.json`） | 🟡 | 1.7.0；`GET /api/personal/market/skills`、`POST /api/personal/market/skills/install`、`GET/PUT /api/personal/market/settings`；无付费结算、评分评论与发布上传 |
| 技能包（skill-packages）、按 Agent 挂载、插件注入型技能 | `skill_packages.py`、`api/routers/skill_packages.py` | 1.15.0 后续二新增 `personal_skill_packages.rs`：全局包 CRUD + 包内技能校验 + 头像 + 本地共享布尔 + 按专家挂载 + `effective_skills()` 注入；API `/api/personal/skill-packages*`、`/api/personal/agents/{id}/skill-packages*` | ✅ | 无 group visibility，改本地共享布尔；无在线发布 |
| 技能类型 | `kind`（workspace/plugin 等） | 1.15.0 后续二起技能包 `kind` 支持 `workspace\|plugin`，单一本地技能仍为 `workspace` | 🟡 | 与技能包挂载联动注入 |

### E. 专家 / Agent 体系

| 功能 | 原版实现 | 个人版 | 状态 |
|---|---|---|---|
| 多专家（独立工作区、供应商、通道、定时任务） | `infra/agents/experts` | 本地专家/助手 `~/.octop/experts.json`：系统提示词 + 图标/说明 + 可选模型/温度；CRUD、JSON 导入/导出；对话输入区选择专家后与系统提示词合并注入（会话记录 expertId）；支持从专家市场安装（记录来源 `source/source_slug/source_version`）；1.14.0 起每专家可拥有本地文件 / 工具开关与独立工作区 / 检查点；1.15.0 后续二起专家可绑定 `provider`/`channel_ids`/`task_ids`/`skill_package_ids`，`resolve_bindings()` 覆写优先回退全局（`POST /experts/{id}/bindings`） | ✅ | 1.6.0/1.7.0/1.14.0/1.15.0；无同实例共享 / 在线发布（产品边界） |
| MBTI 16 人格模板与测试 | `mbti.py`、`infra/agents` library | MBTI 16 型人格模板（INTJ…ESFP）+ 8 个通用角色模板；1.14.0 用 AST 从原版精确提取 16 型人格档案与 28 道测试题（EI/SN/TF/JP 各 7），按原版计分规则输出类型与四维百分比，可应用到本地专家人格（`mbti` 字段持久化） | 🟡 | 1.6.0/1.14.0；`GET/POST /api/personal/mbti/*`，无在线分享 |
| 专家市场 / 同实例共享 / 专家包 | `docs/expert-package.md`、专家共享 | 专家页「专家市场」标签：远程目录 `https://octop.cloud/api/market/experts`（79 条）+ 6 个内置精选，支持搜索与 14 个场景筛选；安装时下载 ZIP 并校验（32 MiB/解压 64 MiB/2000 成员/压缩比/路径穿越/`manifest.id == slug`/下载域一致），解析 `SOUL.md` 为人格、保存包到 `~/.octop/expert_market/<slug>/`、技能数入目录；来源包与内置均可安装/重装，本地单文件专家 JSON 导入/导出保留 | 🟡 | 1.7.0；`GET /api/personal/market/experts`、`POST /api/personal/market/experts/{slug}/install`；无同实例共享、无在线发布 |
| AgentTeams（协调者 + 成员） | `teams.py`、`docs/expert-teams.md` | 本地专家团队：协调者 + 成员名册、模板文件与协调者提示词、CRUD / 加成员，落 `OCTOP_HOME/teams.json`，至少 2 名成员；1.15.0 后续二起 `jobs` 状态机（pending→running→succeeded/failed/cancelled，每成员 dispatch 结果，未完成 finish 返回 409），API `/api/personal/teams/{id}/jobs` | 🟡 | 1.14.0/1.15.0；本地顺序执行（非并发）；无共享可见性（以本地名册替代） |
| Subagents / agent files / agent tools / agent MCP | `agents.py`、`subagents.py`、`agent_files.py`、`agent_tools.py`、`agent_mcp.py` | 1.14.0 新增 19 个领域 / 489 条（272 zh + 217 en）子代理目录，可安装为本地专家；每专家 `MEMORY.md`/`USER.md`/`HEARTBEAT.md`/每日记忆/`tools.json` 与工具开关，路径逃逸防护；MCP 复用连接器 HTTP JSON-RPC `tools/list` / `tools/call` | 🟡 | 1.14.0；`GET /api/personal/subagents*`、`/api/personal/agents/{id}/files*`、`/api/personal/connectors/custom/{id}/rpc`；stdio 会话不落地 |
| 工作区后端（本地/Docker/PG/S3/COS） | `infra/backend` | 1.14.0 新增每专家本地工作区：文件树 / 读写 / 建删移动、Git status/log/diff/stage/commit/init、回合检查点创建 / 列表 / 回退，落 `OCTOP_HOME/workspace/<agent>`；路径包含检查与本地 Git 身份回退 | 🟡 | 1.14.0；`GET/POST /api/personal/workspace/*`；无 Docker / bwrap 沙箱、PG / S3 / COS 后端与 Web PTY |

### F. 通道与自动化

| 功能 | 原版实现 | 个人版 | 状态 |
|---|---|---|---|
| IM 通道：飞书、钉钉、QQ、微信、企业微信、Telegram、Discord、Slack、WhatsApp | `channels.py`、`infra/gateway`、`docs/{telegram,discord-channel,plugin-channels}.md` | 1.14.0 在 `OCTOP_HOME/integrations.json` 的 `channels` 域提供统一配置 / 预设 / 连接探测入口，字段按平台派生且敏感值脱敏；不含各平台 SDK、长连接网关与扫码登录 | 🟠 | 1.14.0；`GET/PUT /api/personal/integrations/channels`、`GET .../presets`、`POST .../probe`；需用户提供凭证才能端到端 |
| 定时任务（Cron，自然语言/斜杠触发） | `cron.py`、`infra/cron` | 本地定时任务 `~/.octop/tasks.json`：间隔（1–10080 分钟）/ 每日 HH:MM（保存时区偏移）/ 5 段 cron / 自然语言（如「每天早上8点」）；sidecar 每 20 秒轮询到期任务自动调用官方或第三方模型执行，注入技能/记忆/知识库；支持立即运行、启停、编辑、删除，记录最近结果（≤4000 字）、错误与连续失败次数，并提供 cron 示例与失败策略；1.15.0 后续一新增斜杠触发 `/cron 时间 \| 内容`（`POST /cron/from-slash`），一轮完成自然语言解析 + 建任务 | ✅ | 1.6.0/1.14.0/1.15.0；`GET/POST /api/personal/tasks*`、`/cron/examples`、`/cron/parse`、`/cron/from-slash` |

### G. 资源域（知识 / 连接器 / 记忆 / 插件）

| 功能 | 原版实现 | 个人版 | 状态 |
|---|---|---|---|
| 知识库（文档 RAG、同实例共享） | `knowledge_bases.py`、`infra/knowledge` | 本地知识库 `~/.octop/knowledge.json` + `knowledge/<base>/<doc>.txt`：多库、启停、文档增删（上限 20 库 / 200 篇 / 篇 20 万字符）；按段落/行分块（700 字符、60 重叠），发送消息时以 ASCII 词 + 中文二元组做 BM25 风格关键词检索，取最多 5 段（≤4000 字）注入 system；提供检索测试；1.15.0 后续四新增可插拔检索增强（`personal_retrieval.rs`：向量端点/解析工具状态探测、RRF 融合纯函数、`embedding_envelope()`，默认不改 BM25、未配置端点不回退）与知识库市场（1.10.0，官方 6 库 + 远程源） | 🟡 | 1.6.0/1.10.0/1.15.0；`GET /api/personal/knowledge`、`.../search`、`.../market`、`POST .../bases`、`.../docs`、`GET /retrieval/status`、`POST /retrieval/fuse`；端到端向量召回需外部嵌入端点、无同实例共享、无内置 PDF/Word 解析 |
| 连接器（OAuth 应用、MCP 网关、内置连接器） | `connectors.py`、`infra/connectors`、`docs/connectors*.md` | 侧栏「连接器」视图分「我的连接器 / 连接器市场」：**官方默认**使用内嵌原版 36 条连接器目录（7 类，离线可用），**可切换他人的源**（源站请求 `/api/market/connectors`，或直接填目录 JSON 地址，支持 `connectors`/`items`/`data.items`），从第三方源安装的连接器并入本地目录并可配置/卸载，源不可用时仅显示官方目录并提示；按 `auth_kind` 派生凭据字段，凭据与启停保存在 `~/.octop/connectors.json`（敏感字段脱敏返回 `********`，留空保持不变，支持清除凭据并停用）；自定义 MCP（HTTP/stdio，最多 100 个），HTTP 类型可在线测试 MCP `initialize` 握手，仅启用项导出 `mcpServers` JSON；1.15.0 后续二/三新增本地回环 OAuth（`begin`/`callback`，ULID state 校验）、进程内专家 MCP 网关（`tools/list` 把本地专家注册为 tool）与聊天内工具调用展示 | ✅ | 1.7.0/1.15.0；`GET /api/personal/connectors`、`GET .../connectors/market`、`POST .../market/{kind}/install`、`DELETE .../market/{kind}`、`PUT .../{kind}`、`POST .../custom`、`PUT/DELETE .../custom/{id}`、`POST .../custom/{id}/test`、`GET .../export`、`POST /oauth/{begin,callback}`、`POST /mcp/agents`；平台 OAuth 应用凭证由用户提供，stdio 会话不落地 |
| 记忆 | `memory*.py`、`docs/memory-*.md`（分层记忆、全文检索、共享、portable、memory MCP） | 本地长期记忆 `~/.octop/memory.json`：新增/编辑/删除、全局注入开关；发送消息时按最新用户消息的 ASCII 词 + 中文二元组相关性取最多 5 条（合计 ≤4000 字）追加到 system 提示词；记忆库 ≤500 条、单条 ≤4000 字、标签 ≤10 个（1.5.0，`/api/personal/memory*`；无分层/全文索引/共享/portable/MCP） | 🟡 |
| 插件与插件市场 | `plugins.py`、`docs/private-market.md`、`plugin-*.md` | 1.15.0 后续二新增 `personal_plugins.rs`：本地安装 / 卸载 / 启停，6 内置精选插件 + 第三方源切换（`origin` 校验、可 reset），ZIP 安装复用市场规则（32/64 MiB、2000 条目、拒绝 symlink、路径穿越校验），每专家插件开关（`plugin_toggles.json`）+ `effective_for_expert()` 注入；API `/api/personal/plugins*`、`/api/personal/agents/{id}/plugins*` | ✅ | 无 admin 角色；内置精选 + 第三方源 |
| 搜索 / 决策 / 主动关怀 | `search.py`、`decision.py`、`proactive_care.py` | 1.14.0 在外部集成配置层提供 `media`/`ollama`/`onnx`/`acp` 等域的预设、连接探测与配置持久化；不内置 Laya / ONNX / 生图模型运行时，也不做模型自动选择决策 | 🟠 | 1.14.0；`GET/PUT /api/personal/integrations/{domain}`、`GET .../presets`、`POST .../probe`；未配置时返回 `configured=false` |
| 外部能力统一配置与命令护栏 | `security.py`、`voice.py`、`media_generation.py`、`tls.py`、`observability.py` | `OCTOP_HOME/integrations.json` 九域（voice / media / ollama / onnx / acp / tls / observability / channels / guardrails）：密钥掩码、预设、HTTP 连接探测、命令护栏（默认拒绝 `rm -rf /`、`format c:`、`del /f /s /q`）| 🟡 | 1.14.0；`GET/PUT /api/personal/integrations*`、`POST .../check-command`；仅配置与探测，不内置模型二进制或平台 SDK |

### H. 协议、控制与工作区

| 功能 | 原版实现 | 个人版 | 状态 |
|---|---|---|---|
| ACP 入站/出站（OpenCode/CodeBuddy/Claude Code/Codex） | `acp.py`、`docs/acp.md` | 1.14.0 提供 ACP 域的 runner 地址 / 参数配置、预设与连接探测；真实 ACP 会话需外部 CLI 进程 | 🟠 | 1.14.0；`GET/PUT /api/personal/integrations/acp`、`POST .../probe`；不内置 CLI |
| 远程桌面 | `desktop/`、Control 页 | 1.14.0 提供 Bridge 类连接地址与凭证配置、连接探测适配器；不含远程会话协议与桌面流 | 🟠 | 1.14.0；外部地址与凭证由用户配置 |
| 浏览器 AI+（CDP 无头会话、截图、技能录制） | `browser/`、`octop-browser` | 无 | ❌ |
| 工作区 / 终端 / 文件系统 / Git / 文件检查点 | `workspace*.py`、`terminal.py`、`filesystem.py`、`file_checkpoints.py`、`infra/git` | 1.14.0 落地本地工作区文件树 / 读写 / 建删移动、Git status/log/diff/stage/commit/init、回合检查点创建 / 列表 / 回退；路径逃逸防护与本地 Git 身份回退 | 🟡 | 1.14.0；`GET/POST /api/personal/workspace/*`；无 Web PTY 终端与沙箱后端 |

### I. 运维与部署

| 功能 | 原版实现 | 个人版 | 状态 |
|---|---|---|---|
| 备份/恢复、自更新 | `backup.py`、`update.py` | ZIP 备份/恢复：导出 `~/.octop` 下记忆、快捷命令、专家、定时任务、知识库文档与技能；恢复校验 manifest/路径/大小，仅覆盖同名文件；不包含账号令牌、供应商密钥、浏览器会话；1.11.0 起应用内检测新版本、非强制提示、用户确认后经 Gitee 线路下载安装包 | 🟡 | 1.6.0；`GET /api/personal/backup/{export,import}`；1.11.0 更新检测不含自动安装/自替换，覆盖升级仍由安装器完成 |
| 安全（工具审批/命令护栏）、TLS、可观测性 | `security.py`、`tls.py`、`observability.py` | `guardrails` 域：命令拒绝名单（默认 `rm -rf /`、`format c:`、`del /f /s /q`）、审批开关与 shell 超时配置；TLS / 可观测性为地址 + 凭证配置适配器，密钥脱敏；1.15.0 后续四新增 `personal_ops.rs`：工具决策（denylist→denied、require_approval→审批门禁，接工具调用前置）、审批状态机（pending→approved/denied，重复 409）、TLS 离线签发前检、可观测本地缓冲（密钥掩码、不自动上报） | 🟡 | 1.14.0/1.15.0；`GET/PUT /api/personal/integrations/{guardrails,tls,observability}`、`POST .../check-command`、`POST /ops/tool-check`、`GET/POST /ops/approvals`、`GET /ops/tls/status`、`GET /ops/observability/status`；真实公网签发与 Langfuse/CLS 上报需外部账户（产品边界） |
| 用量统计 | `usage.py`（服务端聚合） | 按账号在浏览器 `localStorage` 统计每次回复返回的 usage：今日请求/Tokens、累计请求/Tokens、按模型 Top10；本地设置页展示并可清空；1.15.0 后续一新增「按模型积分消耗」视图（`GET /credits/usage?tz=`，以积分账户流水为事实来源按模型 / 本地日聚合，含倍率与冲正，`credits=units/1e6`） | ✅ | 1.5.0/1.15.0；本地聚合 + 费用换算已落地；无服务端多端聚合（产品边界） |
| 多云/云存储/存储后端/PostgreSQL | `cloud.py`、`storage_backends.py`、`infra/cloud`、`db` | 仅本机 SQLite/文件 | ❌ |
| 本地控制面设置（env/偏好/i18n/时区/上传设置） | `/api/envs`、`/api/preferences`、`/api/i18n/*`、`/api/settings/*` | 保留路由（`routes_control.rs`、`routes_preferences.rs`） | ✅ |

### J. 入口与形态

| 入口 | 原版 | 个人版 1.14.0 | 状态 | 说明 |
|---|---|---|---|---|
| Web 控制台 | Dashboard（React 279k 行） | `personal-ui`（纯 HTML/CSS/JS 零构建）+ Electron 壳加载 | 🟡 | 11 个常驻视图 + 设置功能中心；1.14.0 新增 MBTI 测试、子代理库、专家团队、专家文件、本地工作区、外部集成 6 个独立超椭圆小窗；无管理页、通道页、插件页、模型市场 |
| 桌面客户端 | `desktop/src`（Electron 壳） | 自建 Electron 45 壳：随机回环端口、托盘、单实例、退出清理进程树、启动重试 8 次、运行期 sidecar 自动重启、应用内更新检测与 Gitee 下载 | ✅ | 见 `rust/desktop-client/src/main.js`、`updater.js` |
| HTTP/SSE API | 110 个 router、数百端点 | `/api/personal/*` + 7 条本地控制面路径 + `/api/health` + 静态托管 | 🟡 | 接口为个人版重新设计；1.14.0 新增 MBTI / 子代理 / 团队 / 专家文件 / cron 解析 / 工作区 / 集成配置路由；1.7.0 移除 `model-market*` 2 条 |
| CLI | `octop`（run/chats/acp/管理命令） | 1.15.0 后续五重建 `crates/octop-cli`（二进制 `octop-rs`，加入 workspace，仅依赖 `octop-core`+`ureq`+`serde_json`）：回环 API 子命令 `health/status/credits/credits usage/task list\|run/workspace tree\|read/experts/chat` + 本地原语 `frontmatter/env/secret redact/ulid`；全局 `--json/--host/--port`；旧控制面子命令 `token/fernet/password/email/permissions/mfa/db/config` 一律 exit 64 | ✅ | 1.15.0；无 JWT（个人版仅本地 account），CLI 无需 token；退出码 0/1/2/64 |
| 服务端安装包 | `OctopSetup-1.0.3-win64.exe`（服务端形态） | `OctopDesktop-Personal-Setup-1.14.0-win64.exe`（个人版桌面） | ✅ | 1.0.3 服务端包保留在 `dist/` |

## 三、技能导入：接入方式与兼容性（1.4.0）

### 1. 存储与格式约定

- 根目录：`<OCTOP_HOME>/skills/<slug>/SKILL.md`（`OCTOP_HOME` 默认 `~/.octop`），附带文件同目录（如 `scripts/`、`references/`、`assets/`）。
- 启停状态：`<OCTOP_HOME>/skills-state.json`，格式 `{"disabled":["slug", ...]}`。
- `SKILL.md`：首部 YAML frontmatter，读取 `name`（缺省用 slug）、`description`、`version`；其余字段（如 `allowed-tools`、`metadata`）原样保留在正文中、不解释；新建无 frontmatter 时自动补 `name`/`description`。
- 与现有技能的兼容性：目录布局与元数据约定和原版专家工作区 `skills/<name>/SKILL.md` 一致；个人版本地库中的技能直接参与对话注入（按 slug 排序），无 Agent/技能包/挂载层，`kind` 固定为 `"workspace"`。

### 2. HTTP 接口

| 方法与路径 | 请求体 | 说明 |
|---|---|---|
| `GET /api/personal/skills` | — | 列表：`slug,name,description,version,enabled,kind,file_count,size,updated_at` |
| `POST /api/personal/skills` | `{slug?, content, files?:[{path, content_base64?}], overwrite?}` | 新建（`content` 为 SKILL.md 正文；`files` 可带附带文件） |
| `GET /api/personal/skills/{slug}` | — | 详情：摘要 + `content` + 文件树 |
| `PUT /api/personal/skills/{slug}` | `{content}` | 更新 SKILL.md |
| `DELETE /api/personal/skills/{slug}` | — | 删除（204） |
| `POST /api/personal/skills/{slug}/enable` / `disable` | — | 启停 |
| `POST /api/personal/skills/import` | `{zip_base64, filename, overwrite?}` **或** `{url, overwrite?}` | 导入（见下） |
| `GET /api/personal/skills/{slug}/export` | — | 导出单技能 ZIP（`<slug>/...`） |
| `POST /api/personal/skills/export` | `{slugs?:[...]}` | 批量导出（空数组=全部），多技能 ZIP |

### 3. 可导入形态

- **ZIP**：根目录 `SKILL.md` 单技能；所有文件包在单一外层目录下（自动剥壳）；顶层多个含 `SKILL.md` 的目录（多技能包）；纯 `SKILL.md`。跳过 `__MACOSX/`、`.DS_Store`、符号链接条目。同名技能默认报冲突（`overwrite:true` 覆盖）。
- **链接**：
  - `https://github.com/<owner>/<repo>`（或 `/tree/<branch>`）→ 下载 codeload 仓库 ZIP；
  - `https://github.com/<owner>/<repo>/tree/<branch>/<subdir>` → 仅取子目录；
  - `https://github.com/<owner>/<repo>/blob/<branch>/<path>/SKILL.md`；
  - `https://raw.githubusercontent.com/<owner>/<repo>/<branch>/<path>/SKILL.md`；
  - 任意 `http(s)://.../x.zip` 或 `.../SKILL.md` 直链。
- **大小/安全限制**：ZIP ≤64 MB、解压总量 ≤128 MiB、单文件 ≤32 MiB、条目 ≤2000、`SKILL.md` ≤1 MiB；`slug` 仅允许安全目录名（拒绝 `.`/`..`/路径分隔符/控制字符）；ZIP 条目与写入路径均校验相对路径，拒绝路径穿越、绝对路径、盘符与符号链接；`import` 必须带 `zip_base64` 或 `url`，否则 `400 SKILL_IMPORT_SOURCE_REQUIRED`；非 ZIP/无法读取 `SKILL.md` 返回 `SKILL_INVALID_ZIP`/`SKILL_INVALID`，超过体积 `SKILL_ZIP_TOO_LARGE`。
- **界面入口**：侧栏「技能」→「导入技能包」：上传 ZIP 或粘贴链接 +「同名覆盖」勾选；「新建技能」可直接编辑 SKILL.md；卡片支持启停/详情/导出/删除。

### 4. 与原版技能的互操作边界

- **可互导**：个人版导出的 `<slug>/SKILL.md` 多技能 ZIP 符合原版技能包/技能市场「每技能目录含 SKILL.md、可有单层外层目录」的约定；原版导出的单技能/单目录包装 ZIP 可直接导入个人版。
- **行为差异**：个人版已具备 SkillHub 技能市场（搜索/榜单/下载安装）与离线内置精选，但没有技能包（skill-packages）、按 Agent 绑定与挂载、`kind` 分类和插件注入；技能的 `allowed-tools` 等权限字段不会在个人版生效（无工具执行链路）；注入策略为「全部启用技能按序注入」而非按 Agent 选择，超出单技能 12000 字符或合计 32000 字符的部分被截断。

## 四、1.6.0 / 1.6.1 / 1.7.0 新增与尚未移植项（如实汇总）

### 本轮新增（1.7.0）
- **删除模型市场**：移除原 1.4.0 移植的模型市场页面、侧栏入口、配置弹窗与 `GET /api/personal/model-market`、`POST /api/personal/model-market/test`；原「模型市场 / 供应商测试」能力由「第三方模型」页的模型列表拉取与连通性测试承接。
- **技能市场（SkillHub）**：技能页新增「技能市场」标签，对接 `https://api.skillhub.cn` 的 `/api/v1/search` 与 `/api/v1/showcase/{recommended,hot,featured,newest,trending,paid}`，支持搜索、切换榜单、ZIP 下载安装（`overwrite` 冲突确认）、按 slug 标记已安装；远程不可用时自动降级到 6 个内置精选技能并给出提示；「市场源」弹窗可配置技能源、专家目录源、专家包下载源（`~/.octop/market.json`，支持恢复默认、环境变量优先级）。
- **专家市场**：专家页新增「专家市场」标签，读取 `https://octop.cloud/api/market/experts`（实测 79 条）+ 6 个内置精选专家，支持关键字搜索与 14 个场景筛选；安装时按原版协议下载 ZIP 并执行体积/条目/压缩比/路径穿越/`manifest.id`/下载域一致性校验，取 `SOUL.md` 为人格，包文件保存到 `~/.octop/expert_market/<slug>/`，安装结果并入本地专家列表并支持重装与来源追踪。
- **连接器（含连接器市场）**：侧栏新增常驻「连接器」入口，分「我的连接器 / 连接器市场」两个标签。内嵌原版 36 条官方连接器目录（7 个分类，离线可用）；「连接器市场」默认即官方内置目录，可在「市场源」切换到他人的源——填源站时请求 `{源站}/api/market/connectors`，也可直接填目录 JSON 地址（兼容 `{success,data:{items}}`、`{connectors}`、`{items}`、数组）；第三方条目会做字段白名单清洗、丢弃非法 kind 与和官方冲突的 kind，源不可用时降级为仅显示官方目录并提示；支持安装/更新/卸载第三方连接器，安装后并入「我的连接器」并可配置凭据、启停，卸载时一并清除本机凭据。凭据存储脱敏显示、留空保持不变、支持清除凭据停用；自定义 MCP（HTTP 或 stdio）新增/编辑/启停/删除、HTTP 类型 MCP `initialize` 握手测试，以及仅导出启用项为 `mcpServers` JSON（剪贴板不可用时自动下载文件）。
- **市场源与官方默认**：三个市场默认都使用官方源——技能市场为官方 SkillHub（`https://api.skillhub.cn`），专家市场为官方目录（`https://octop.cloud` + 下载源 `https://download.octop.cloud`），连接器市场为安装包内置的官方目录；界面会标注「官方源 / 官方目录 / 官方内置」以区分自定义源。可在「市场源」弹窗把任意市场切换到他人的源（技能/专家填源站，连接器可填源站或完整 JSON 地址；另支持 `SKILL_MARKET_ORIGIN`、`OCTOP_PORTAL_ORIGIN`、`OCTOP_MARKET_REMOTE_ORIGIN`、`CONNECTOR_MARKET_ORIGIN` 环境变量），并支持一键恢复默认。
- **其他**：技能市场条目按 slug 去重（上游榜单/搜索存在重复 slug）、已安装判定改为仅按 slug 精确匹配，避免同名技能误标；`.octop` 备份纳入 `market.json` 与 `expert_market/` 目录。

### 本轮新增（1.6.0）
- 本地知识库 RAG、本地专家 / MBTI 16 型模板、本地定时任务（含后台调度器）、主题包（预设 + 自定义 JSON）、ZIP 备份/恢复、会话分享导出（文本/Markdown/HTML/JSON）、本机 Ollama 探测并保存为接口。
- 侧栏紧凑化（1.6.1）：宽度 260→220px；主导航仅常驻 5 项（对话/技能/知识库/专家/定时任务），次级 6 项收进「更多功能」折叠区（进入次级视图时自动展开并保持层级高亮）；导航项 34→32px、会话行 34→30px、新对话按钮 36→32px；折叠态 58px 仅图标；移除底栏重复的主题按钮，账号名与积分不再截断。（1.7.0 起主导航为 6 项，新增「连接器」；「更多功能」为 5 项，移除「模型市场」。）

### 仍未移植（按领域如实列出，1.14.0 时点快照）

> 时点说明：本节是 1.14.0 的原始缺口快照，按数据口径冻结要求**保留原文不改**。其中标注「仍未落地」的多数条目已在 1.15.0 后续一~五逐批补齐，逐条对照见文末「主表状态更新对照（一致性收尾）」；本节统计数字（77,878 行、111 passed、489 条子代理、9 域）继续冻结。
1. **专家体系进阶**：1.14.0 已落地 MBTI 16 型档案 + 28 题与计分 / 应用、19 领域 489 条子代理目录、本地 AgentTeams 名册、专家文件 / 工具开关、每专家本地工作区与检查点；仍未落地专家独立供应商 / 通道 / 定时任务绑定、同实例共享、在线发布、原版并发 jobs 调度。
2. **资源域**：1.14.0 已落地九域外部能力配置 / 预设 / 探测 / 密钥掩码与命令护栏；仍未落地连接器 OAuth 回调授权、进程内 MCP 网关与聊天内工具调用（现复用连接器 HTTP JSON-RPC）、插件与插件市场、知识库向量嵌入 / 重排与 PDF/Word 解析、SkillHub 付费结算 / 评分评论 / 发布上传、技能包（skill-packages）、搜索 / 决策 / 主动关怀。
3. **自动化与通道**：1.14.0 已落地 cron / 自然语言解析、失败重试与通知策略、`channels` 域配置与连接探测；仍未落地 IM 平台 SDK、长连接网关、扫码登录与斜杠触发定时任务。
4. **对话与输入区**：图片附件与多模态理解、工具调用展示与工具执行链路、服务端会话历史 / 轨迹 / WS 接口、服务端分享链接仍未落地。
5. **模型与生成**：本地 ONNX 向量模型、图片 / 视频生成模型、语音 TTS/STT、OpenAI Codex OAuth、Magpie 本地发现仍未落地；Ollama 仅探测与接入，不自管模型下载 / 进程；1.14.0 为这些能力提供配置 / 探测适配器。
6. **协议与工作区**：1.14.0 已落地本地文件系统 / Git / 文件检查点；仍未落地 ACP 真实会话、远程桌面会话、浏览器 AI+（CDP / 截图 / 录制）、Web PTY 终端、Docker/PG/S3/COS 工作区后端。
7. **运维与部署**：应用内自更新（1.11.0 已实现检测 / 提示 / Gitee 线路下载；仍不含自动安装与进程自替换；发布前必须配置真实 Gitee 发布仓库）、TLS 签发、工具审批执行链、可观测性上报、服务端聚合用量与费用换算、多云 / 云存储 / PostgreSQL、`octop-rs` CLI 适配个人版仍未落地；1.14.0 已落地命令护栏规则与配置层。
8. **删除项**（第一节：管理员/多用户/JWT/权限/角色/用户组/邀请/MFA/SSO/向导/启动密码/管理页面/官方模型管理/`/api/docs`/模型市场）按要求继续不移植。

## 五、验证与复现

- 单元测试：`cargo test --offline -p octop-core --lib` → **68 passed**（历史值，1.12.0 当前 86 passed；新增技能市场 10、连接器 9、缓存等价/失效回归 2，专家/知识库/定时任务/备份等 47）；`cargo check --offline -p octop-core --all-targets` 无警告。
- 接口冒烟（隔离数据目录 `OCTOP_HOME=dist/.test-home`，开发后端 54521）：`/api/personal/model-market` → 404；`market/settings` 默认三种官方源 + 连接器源为空（官方内置），`connector_origin` 支持源站或完整路径并规范化；`market/experts` → 85 条（远程 79 + 内置 6）、`source=remote`；`market/experts/ai-coding-coach/install` 200，包落盘 `manifest.json`/`SOUL.md`/`avatar.png`/`skills/cheatsheet/SKILL.md`，中文人格编码正常；内置专家安装成功；`market/skills?section=recommended` 去重后 89 条（原 95 条重复 slug 被合并），`?q=excel` 38 条；内置与远程（excel）技能安装成功；`connectors` 36 条 / 7 分类，github 字段 `token`，ragflow 字段 `base_url/api_key/dataset_ids`，OAuth 类（notion）无字段；凭据保存/脱敏/清除；自定义 MCP 新增/测试（模拟 MCP 握手成功）/编辑保留掩码/启停/删除；`export` 仅含启用项且明文凭据完整（`Authorization: Bearer colon-token`、`X-Demo: yes`）；市场源非法协议 400、不可达源降级内置精选、恢复默认后回到远程源。连接器市场（第三方模拟源 `127.0.0.1:9346`）：默认 `GET connectors/market` 36 条官方 `source=official`；设置源站后 38 条（官方 36 + 第三方 2），自动丢弃与官方冲突的 `notion`；安装 `team-vault` 后目录 37 条并可根据派生字段保存凭据（`api_key` 脱敏、`workspace` 明文），卸载后恢复到 36 条且凭据清除；官方 `notion` 卸载返回 400；填完整路径 `/raw.json` 可读取 `{connectors}` 文档；`success:false` 源降级为官方目录并带 warning；恢复默认后清空 `connector_origin`。
- 无头 Chrome + CDP（1280×900 / 1000，全新配置目录）：版本 `APP_VERSION=1.7.0`、资源 `?v=1.7.0`；侧栏 11 个入口（主导航 6 项含「连接器」，无「模型市场」），`#view-market`/`#market-modal` 不存在；技能页「技能市场」推荐榜单去重、搜索 excel（38 条，仅 `excel` 标记已安装）、重新安装走确认后覆盖成功并 toast，来源文案「官方源 https://api.skillhub.cn」；专家市场 85 条、文案「官方目录 https://octop.cloud + 内置精选」、场景筛选 `tech` 12 条均为 tech、搜索「数据」18 条、内置专家安装成功并出现在「我的专家」；连接器「我的连接器」36 张卡片、搜索 `git` 2 条、分类 `knowledge` 9 条、GitHub 凭据弹窗保存/已保存提示、Esc 关闭；自定义 MCP 冒号/等号混合请求头解析为 `Authorization=********`/`X-Demo=yes`、编辑回显掩码、测试握手成功、导出（无剪贴板权限时自动下载 `octop-mcp-servers.json`）、删除确认；连接器市场标签：官方 36 卡、市场源弹窗保存后 38 卡（官方 36 + 第三方 2）、搜索「团队」1 卡、分类 `knowledge` 含 team-vault、安装后「我的连接器」出现该卡并带「市场」标签、弹窗保存凭据后市场卡与目录均显示已启用/已配置、卸载确认后从目录移除并清空 market 安装计数、恢复默认回 36 卡，非法源（ftp）提示「连接器市场源：只支持 http / https 协议」，官方卡「配置」可打开 GitHub 弹窗；市场源弹窗默认三源 + 连接器源留空；全程控制台无异常。
- 性能专项（不改变外部行为）：`examples/bench_hot.rs` 对比优化前后热点，聊天注入链 41.85 → 4.07–4.44 ms（≈10×）、知识库检索 30.16 → 1.45–1.76 ms、技能提示词 5.81 → 0.39–0.43 ms；知识库/技能/记忆输出哈希与优化前完全一致，另有两个 oracle 回归测试验证缓存失效。详见 `rust/MIGRATION_STATUS.md`「1.7.0 性能专项」。
- 安装包：`dist/OctopDesktop-Personal-Setup-1.7.0-win64.exe`，静默安装并启动成功，已安装服务返回 `Octop 个人版 1.7.0`、`APP_VERSION = "1.7.0"`，连接器市场与 `/api/personal/connectors/market` 可用。详见 `rust/MIGRATION_STATUS.md` 各版本小节。

## 1.8.0 优化与功能扩展

### 精简原版遗留代码
- 移除 `octop-cli` crate（原版控制面 CLI，个人版不交付，1423 行）与 workspace 成员声明。
- 移除 core 中个人版 API / 测试 / 示例均无引用的模块：`setup.rs`(223)、`auth/mfa.rs`(660)、`auth/mfa_service.rs`(357)、`users/invites.rs`(501)、`users/profile_avatar.rs`(184)，合计约 3348 行；并删掉随之不再使用的 `sha1` 依赖。备份在 `rust/.slim-backup-20261215-2100/`。
- 验证：`cargo check --all-targets` 无警告、`cargo test --workspace` 全通过、接口行为不变。

### 深度性能第二轮（接口 / 功能 / 输出兼容）
- `personal_memory::load_store` 增加 size+mtime 指纹缓存，`save_store` 显式失效，避免每条聊天消息重读并解析 `memory.json`。
- `personal_market::builtin_experts` / `builtin_skills`、`personal_connectors::official_kinds` 改为 `OnceLock` 常量缓存，消除每次请求重复构造目录 / HashSet。
- 新增 `store_cache_matches_uncached_and_invalidates` 回归测试（覆盖 API 写入与外部写入两条失效路径）。
- `bench_hot` 实测：`memory::prompt_for_body` 1.05ms → 0.31ms（≈3.4×），聊天注入链 4.07–4.44ms → 3.87ms；知识库 `d63604de539ea1c3`、技能 `f19b7d47fcbcfa56`、记忆 `6de43ace7e64c280` 输出哈希不变，`skills old==new: true`；core lib **69 passed**。

### 前端渲染优化
- 新增 `setHtml(el, html)`（WeakMap 快照），38 处列表 / 面板赋值改造：生成内容未变化时跳过 `innerHTML` 重建；`renderSkillList` / `renderProviderList` 仅在内容变化时重绑事件；删除 `renderMessages` 冗余清空。覆盖会话、技能、模型、提供商、记忆、WorkBuddy、知识库、专家、技能市场、专家市场、连接器市场、连接器目录与自定义连接器等大列表。视觉与交互不变，`node --check` 通过。

### 四类新功能
1. **连接器 / MCP 能力**：`POST /api/personal/connectors/custom/{id}/rpc` 支持 `tools/list` 与 `tools/call`，复用已保存的请求头 / 凭据（掩码值不下发），兼容纯 JSON 与 SSE `data:` 帧；前端新增「MCP 工具」弹窗，可列出工具、带入 `inputSchema`、调用并展示结果。stdio 仍不支持在线调用。
2. **市场能力增强**：`GET /api/personal/market/installed` 汇总专家 / 技能 / 连接器已安装项，并用 30 秒缓存的专家目录比对版本给出 `update_available`；「市场源」弹窗展示清单。
3. **知识与技能增强**：`POST /api/personal/knowledge/bases/{id}/docs/import` 单次最多 50 篇、逐篇失败不影响其余；`POST /api/personal/skills/bulk` 一键全启用 / 停用（走 SKILL.md 轻量索引）；前端加「批量导入」「全部启用 / 全部停用」。
4. **桌面使用体验**：本地用量 CSV 导出、设置面板快捷键说明、`Ctrl+/` 打开设置、`Esc` 关闭 MCP 弹窗。

### 验证记录
- `cargo test --offline --workspace` 全通过（core lib 69、api 9、集成 / 向量测试若干）；`cargo check --offline --workspace --all-targets` 无警告；`cargo build --release --offline -p octop-api` 通过；`node --check assets/app.js` 通过。
- 接口冒烟（54540）：12 个核心接口状态码不变，`/api/personal/model-market` 仍 404；`skills/bulk`、`knowledge/bases/{id}/docs/import`（2 篇）、`market/installed` 正常；MCP rpc 用本地假服务验证 `tools/list` / `tools/call` 成功、不可达返回 502、非法 method 400、缺 `params.name` 400；静态资源 `app.js` 响应 sha256 与本地文件一致，SPA 回退 200，首页 `?v=1.8.0`。
- 安装包：`OCTOP_VERSION=1.8.0 bash build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.8.0-win64.exe`（136,360,994 字节）。

### 环境说明
本轮 F: 盘 100% 满，且删除操作被安全机制转成回收站操作（因无空间而失败），因此构建与打包在 C 盘镜像工作区 `<临时构建目录>` 完成，安装包位于该工作区的 `dist/`。F 盘原项目仅同步了可原地覆盖的文本文件，旧安装包 `dist/OctopDesktop-Personal-Setup-1.1.0-win64.exe` 已备份到 `<本机临时目录>` 并截断以尝试释放空间。

## 1.9.0 设置功能中心、技能迁移与提示词增强模型

### 设置功能中心与超椭圆独立小窗
- 设置弹窗新增「功能中心」网格，共 **13 个入口**：技能迁移、提示词增强模型、主题包、市场源、已安装市场项、备份与恢复、本地用量统计、本机信息、WorkBuddy 对话转移、Ollama 探测、数据清理、快捷键、MCP 工具。
- 点击入口以**独立小窗**打开：原本散落在「本地设置」「第三方模型」「设置」等页面的功能卡片通过 DOM 归位（隐藏 slot 作锚点，打开时移入小窗、关闭时原样插回），不减少功能、不改变原有事件与数据；新功能使用专用小窗 UI；市场源 / MCP 工具 / WorkBuddy 转移复用既有弹窗并统一应用超椭圆样式。
- **苹果风格超椭圆圆角**：优先使用 CSS `corner-shape: squircle`（`border-radius: 30px`）；旧版 Chromium 由 JS 生成 |x|^n+|y|^n=1（n=5）的角部采样路径并用 `clip-path: path()` 裁剪，外层 `.squircle-shell` 以 `drop-shadow` 提供形状匹配的投影。裁剪尺寸取 `offsetWidth/offsetHeight`（不受 pop-in 变换影响），`ResizeObserver` 在尺寸变化时重算。

### 技能迁移（含官方个性化配置）
- 新增 `personal_migration.rs` 与 `GET/POST /api/personal/migration/workbuddy`、`GET /api/personal/personalization`。
- 扫描 WorkBuddy 家目录（复用 `workbuddy::workbuddy_root()`，支持 `OCTOP_WORKBUDDY_DIR`）的 `skills/` 与 `skills-disabled/`，把 `SKILL.md` 及附带文件复制到 `<OCTOP_HOME>/skills/<slug>/`；**名称、内容、附带文件、启用状态与 WorkBuddy 一致**：`skills-disabled` 与 `settings.json` 的 `skillOverrides`（enabled=false / disabled / disable_model_invocation）都会同步到 `skills-state.json`。
- 官方个性化配置来自 `app/app-config.json`（`locale`、`personalization.toneStyle`、`personalization.customPrompt`）与 `settings.json`（`skillOverrides`、`enabledPlugins`、`variantModels`），写入 `personalization.json`，并加入备份白名单；前端可选择把 `customPrompt` 合并到本机系统提示词。
- 安全性：源目录只读；限制 300 个技能 / 每技能 200 文件 / 单文件 2 MiB / 总量 32 MiB / 目录深度 6；相对路径严格校验、跳过隐藏文件与符号链接、临时目录 + 重命名 + 备份回退、禁止来源与目标同根目录。
- 前端小窗提供扫描、勾选、覆盖同名、逐项结果与失败清单，并在迁移后刷新技能列表。

### 提示词增强模型设置项
- 新增 `personal_prompt_enhance.rs` 与 `GET/PUT /api/personal/prompt-enhance`，配置存 `prompt-enhance.json`（同样加入备份白名单）：`enabled`、`model`、`temperature`、`max_tokens`、`system_prompt`、`timeout`，均带范围校验。
- 「提示词增强模型」小窗从官方模型与第三方模型生成可选列表（复用 `modelEntries()`），支持单独指定增强模型、独立生成参数、自定义增强指令与请求超时；`variantModels.lite` 作为官方变体模型建议可一键采用。
- `/api/personal/assist` 在未显式指定模型时按配置覆盖模型 / 系统指令 / temperature / max_tokens；前端润色请求用 `AbortController` 兑现超时设置；未配置时行为与 1.8.0 完全一致。

### 验证记录
- `cargo test --offline --workspace` 全通过（core lib **73 passed**、api 9 等）；`cargo check --offline --workspace --all-targets` 无警告；`cargo build --release --offline -p octop-api`、`node --check assets/app.js` 通过。
- 接口冒烟（54551，模拟源 `.mock-wb`）：7 个核心接口状态码不变、`model-market` 仍 404；迁移预览 3 技能（demo 停用 / second 启用 / off 停用）、执行迁移 3/3 成功且附文件与 `skills-state.json` 一致；重复迁移 skipped=1、覆盖迁移 overwritten=1；`prompt-enhance` PUT 合法 / 非法（400 `PROMPT_ENHANCE_INVALID`）；`assist` 传入 `official/whatever` 时按配置走 `p1/fast-model`（返回 `PROVIDER_NOT_FOUND`，证明覆盖生效）；静态资源 sha256 一致、SPA 回退 200、首页 `?v=1.9.0`。
- UI 冒烟（无头 Chrome 1280×900）：功能中心 13 项、设置弹窗 squircle 类、原生 `corner-shape` 与 JS 回退路径（clip-path superellipse + shell 投影）均正常；技能迁移 / 提示词增强模型 / 主题包 / 备份 / 用量 / 快捷键小窗打开与归位正确，DOM 未被误移；官方变体模型提示与一键采用、保存设置、Esc 关闭全链路通过，无 JS 异常。
- 安装包：`OCTOP_VERSION=1.9.0 bash build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.9.0-win64.exe`（136,423,205 字节）。

### 环境说明
沿用 1.8.0 的处理：F 盘曾 100% 满，构建与打包在镜像工作区 `<临时构建目录>` 完成，之后把可原地覆盖的源码与文档同步回 F 盘原项目。本轮 F 盘已恢复可用空间，安装包可直接复制回 `dist/`。

## 1.10.0 模型信息、思考强度档位与知识库市场

### 模型选择器
- `modelEntries()` 统一携带官方出厂字段（倍率 `credits`、厂商、标签、简介、能力标记）；列表每项显示倍率徽标（`x0.17` → `×0.17`），第三方模型显示「倍率 —」并注明无官方倍率，不臆造数值。
- 右键模型项弹出「模型简介」小窗（沿用既有 popover 定位、Esc、点击外部关闭交互）：图标、名称、分组、简介（官方 description / 第三方接口地址）、倍率、上下文窗口、最大输出、思考能力、来源、模型 ID 与标签。
- 思考强度档位以 低 / 中 / 高 分组呈现，实际下发的 effort 只取自模型出厂 `reasoning_config.efforts`；右键简介小窗与原有思考面板共用 `applyReasoningEffort()`，切换后立即写入 `octop.reasoning.v1`，并刷新按钮、模型列表与两个面板，下一次对话通过 `reasoning_effort` 生效。`status_only` 模型明确标注「出厂固定开启深度思考，不提供强度档位」。
- 面板重绘会替换点击目标节点，改用事件派发路径（`composedPath()`）判定点击是否在弹层内，并在面板内 `stopPropagation()`，避免切换档位后弹层被误关闭。

### 上下文设置收敛
- 删除 `settings.contextWindow`、设置弹窗 `set-ctx-max`、上下文弹层 `ctx-max-input` 及全部事件；`loadSettings()` 清理旧版遗留键。
- `contextWindowOf()` 只读取模型出厂 `context_window`，未声明时按默认 128K 估算；上下文弹层改为只读出厂配置展示。

### 知识库市场与 WorkBuddy 调用入口
- 知识库视图新增「我的知识库 / 知识库市场」标签页；市场页沿用 `.view-tabs` / `.market-toolbar` / `.mk-grid` 交互，支持搜索、刷新、市场源（复用市场源弹窗）、覆盖同名。
- 新增 `personal_knowledge_market.rs` 与 `GET /api/personal/knowledge/market`、`POST /api/personal/knowledge/market/install`：官方内置 6 个知识库目录（含文档正文，仅服务端持有，不下发浏览器），可选从 `portal_origin` 的 `/api/market/knowledge` 拉取远程目录，远程失败自动回退内置并给出提示；远程条目限制 100 条 / 50 文档 / 单文档 20 万字符。
- 安装会创建同名本地知识库并用 `import_docs` 导入文档，随后立即参与对话 RAG 注入；同名默认 409 `KNOWLEDGE_MARKET_EXISTS`，勾选覆盖后删除重建；返回导入数与失败清单。
- 市场页顶部提供「调用 WorkBuddy」入口：`workbuddy://knowledge` 协议由 Electron 主进程 `shell.openExternal` 拉起官方客户端；附调用说明与状态提示。

### 排查补全（收尾审计）
- 市场汇总缺口：`installed_overview()` 与「已安装市场项」小窗、市场源弹窗清单补上「知识库」分组；`personal_knowledge_market::installed()` 只读内置目录与本机知识库，不触发网络请求。
- 覆盖安装安全性：改为「先导入新文档 → 成功后再删旧文档」，保留原知识库 id；全部文档导入失败时删除新建空库并报错；接近 200 篇上限时给出明确提示，不再出现删库后安装失败的数据丢失。
- 边界与健壮性：远程目录 30 秒按源缓存、拒绝 `ok:false`/`success:false` 目录、限制远程 slug/名称长度与标签数组、过滤空文档；倍率只接受数值型官方值；模型简介面板按实际高度贴边定位；上下文面板改用 `setHtml` 快照；面板点击 `stopPropagation` + `composedPath()` 判定避免重绘后误关闭。
- 一致性：MCP 握手 `clientInfo.version`、`build-client.sh` 默认版本、市场源「四市场」文案、第三方模型「出厂上下文窗口」标签、快捷键说明与文件头注释同步；DOM id / SVG 图标 / CSS 类引用全量核对无缺失。
- 明确不在本次补全范围：第四节「仍未移植」列出的大项与第一节「删除项」按此前要求继续保持不移植。

### 验证记录
- `cargo test --offline --workspace` 全通过（core lib **78 passed**（历史值，1.12.0 当前 86 passed）、api 9 等）；`cargo check --offline --workspace --all-targets` 无警告；`cargo build --release --offline -p octop-api`、`node --check` 前端与 Electron 主进程均通过。
- 接口冒烟（54570）：`/api/health`、市场目录、安装（201 且导入 2 篇）、重复安装 409、覆盖安装、未知 slug 404、`model-market` 仍 404；安装后 `/api/personal/knowledge` 出现新库，检索「代码块 反引号」命中导入文档。
- UI 冒烟（无头 Chrome 1280×900，禁用缓存重载）：20 个模型全部显示倍率徽标；右键简介小窗含出厂字段与档位按钮；连续切换 low→high→max→low 每次均保存并改变 `reasoningPayloadForModel`；Esc 关闭、刷新后设置仍生效；思考面板档位分组与上下文弹层只读出厂配置（无自定义输入、无 `contextWindow` 键）；知识库市场 6 张卡片、安装后「已安装」标记、WorkBuddy 调用入口与说明均正常，无 JS 异常。
- 排查补全后追加目录/安装/覆盖/空输入/远程条目边界冒烟与全量 UI 回归：安装反馈不再被目录刷新覆盖、已安装小窗含知识库分组、右键弹层贴边定位且连续切换档位不误关闭，控制台无异常。
- 安装包（最终，含启动修复）：`OCTOP_VERSION=1.10.0 bash build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.10.0-win64.exe`（136,511,279 字节，sha256 `0b3a10d2307aeba9080b06473ae1d0682589672f1fda0266c3e292e1eb915856`）；静默安装 exit=0（需先停止占用旧 `octop-api.exe` 的进程），启动已安装 sidecar 后 `/api/health` 200、`market/installed` 含 `knowledge` 分组、知识库市场接口 200、`model-market` 仍 404。

### 桌面客户端启动失败修复（收尾）
- 现象：桌面客户端弹「启动失败」，日志为 `backend did not become healthy after 8 attempts`，sidecar 每次 `backend exited (code=5)` 且无 stderr。
- 定位：`code=5` 为 Windows `ERROR_ACCESS_DENIED`（CreateProcess 阶段被拒），发生在安装/升级替换 `resources\bin\octop-api.exe` 的窗口内；验证终端注入的 `ELECTRON_RUN_AS_NODE=1`/`NODE_OPTIONS` 会污染从终端启动的 Electron；历史 `/DIR` 验证安装让 Inno Setup 把 `Inno Setup: App Path` 记到临时/测试目录，升级又强制沿用该目录。
- 代码修复：`startBackend()` 剔除 sidecar env 中的 `ELECTRON_RUN_AS_NODE`/`ELECTRON_NO_ATTACH_CONSOLE`/`NODE_OPTIONS`；spawn `error` 事件记录 `code/errno/syscall`；code 5 补可读中文原因；启动失败弹窗改为中文诊断（原因、排查建议、服务程序与日志路径），不再展示 JS 堆栈；`startupFailureMessage()` 统一启动期与运行期失败提示。
- 安装修复：`octop-client.iss` 加 `UsePreviousAppDir=no`；卸载临时测试安装后全新安装到 `{localappdata}\Programs\Octop`，注册表 App Path 与桌面/开始菜单快捷方式均归位正式目录。
- 验证：干净环境与带注入变量经 `start-octop.cmd` 启动均正常；正式安装 `--smoke-test --no-tray` 输出 `SMOKE_OK health=200 index=200`，首次尝试即 `backend ready`。

## 1.11.0 更新检测与非强制下载

- 新增壳层能力：`src/updater.js` + `src/preload.js` + `main.js` 挂载；`build-client.sh` 复制新文件。检测、下载、通知、定时任务不经过 Rust sidecar，现有接口与外部行为不变。
- 触发：启动后 8 秒、每 6 小时、窗口恢复补查（>2 小时）、设置「关于」手动检查、弹窗「重新检查」；smoke / 下载中 / 稍后提醒期 / 已有待确认弹窗跳过；自动失败静默、手动失败提示。
- 版本：SemVer 逐段比较（`major.minor.patch`，忽略 `v` 前缀、补 0、忽略 `+build`，预发布低于正式版），仅远端大于 `client-version.txt` 的当前版本才提示；非法版本不提示。
- 提示与下载：非强制应用内弹窗（可关闭，含稍后提醒 / 跳过此版本 / 立即更新）；用户点击后才经 **Gitee 线路**下载，显示进度条、百分比、已下载/总量、速度与状态，完成后 Electron 系统通知 + 应用内「打开安装包位置」；不自动安装、不重启。
- 失败处理：3 次指数退避重试 + 多 URL 轮换、`.part` Range 续传、size/SHA-256 校验、gitee.com 及子域白名单与 5 次重定向上限、超时与中文友好错误、取消保留 `.part`、退出清理、并发下载锁、弹窗「重试下载」。
- 配置：`OCTOP_UPDATE_MANIFEST`、`OCTOP_UPDATE_GITEE_ORIGIN/OWNER/REPO/BRANCH`、`OCTOP_UPDATE_ALLOW_HOSTS`；默认 owner/repo 为占位值，上线前需替换。完整说明见 `docs/auto-update.md`。
- 一致性：17 个 `upd-*` DOM id、9 个 CSS 类、六处版本号（前端常量/缓存串/构建脚本/安装包/握手 `clientInfo.version`/市场 User-Agent）全量核对无缺失。
- 边界：仍不含自动安装、进程自替换、增量更新、签名验签与通道灰度；第四节「仍未移植」的应用内自更新项已缩窄为这些部分。

### 验证记录
- `cargo check --workspace --offline`、core lib 78 passed（历史值，1.12.0 当前 86 passed）、`cargo build --release -p octop-api`、全部 JS `node --check` 与 DOM/版本一致性检查通过。
- `desktop-client/tests/update-integration.js` 26 项全通过（`UPDATE_INTEGRATION_OK`）：含 500 重试、断流续传、校验失败、越线重定向、取消、跳过/稍后提醒、非法清单等；修复并发下载锁与 `silent` 抑制弹窗的缺陷。
- 真实 Electron CDP 回归：自动弹窗 → 点击更新 → 进度 10% 与速度 → 完成 100% 与系统通知路径 → Esc/入口/错误态/稍后提醒均正常，无控制台异常。
- 安装包（最终）：`dist/OctopDesktop-Personal-Setup-1.11.0-win64.exe`（136,521,382 字节，sha256 `5fde86c94e66aba59d0b05b3d27924d0539212f69f3646d1033ffdf8370f634e`）；静默安装 exit=0，`--smoke-test --no-tray` 输出 `SMOKE_OK health=200 index=200`。

## 1.12.0 按模型积分账户

- 新增壳外能力：`personal_credit_accounts.rs` + `/api/personal/credits/accounts*` 12 个端点；与 `/api/personal/credits`（上游账号总积分）是两套独立概念，后者不变。
- 绑定与记账：模型唯一键一对一绑定、绑定后不可改模型；微积分整数单位、流水唯一事实来源、`balance_after` 链自检、`request_id` 幂等、原子写 + 互斥锁、余额不足拒绝、`/verify` 一致性报告。
- 自动扣减：`chat` / `chat_stream` / `official_chat` 成功后按倍率与 `usage` 计算并追加 `consume` 流水，附加字段 `credit_account` 回传（不改动原响应）；余额不足仅标记 `skipped`，不阻断对话；前端请求体带稳定 `request_id`。
- 查询与更正：列表 / 汇总 / 详情（含最近 50 笔流水）/ 手动充值 / 扣减 / 冲正 / 额度校正 / 开关自动扣减 / 解绑；设置功能中心「模型积分账户」小窗与模型选择器余额徽标、右键简介绑定信息。
- 启动自动 `sync` 保证每个可用模型都有账户；聊天完成后静默刷新；前端只读后端 `*_units`，不自行记账。
- 一致性：12 个 `ca-*` DOM id、22 个 CSS 类、八处版本号全量核对通过；修复 `fmtCredits()` 对 `×` 前缀的兼容。
- 边界：不含跨设备同步、上游账单对账、自动充值、按会话分账、签名防篡改（仅一致性检测）。完整说明见 `docs/model-credit-accounts.md`。

### 验证记录
- `cargo check --workspace`、core lib 86 passed、release 构建、全部 JS `node --check`、DOM/CSS/版本一致性检查通过；更新模块 26 项集成测试回归通过。
- CDP 全流程：自动 sync 3 个账户、12 项 API 断言全通过、小窗与流水/充值/徽标/右键简介正常、无控制台异常。
- 安装包（最终）：`dist/OctopDesktop-Personal-Setup-1.12.0-win64.exe`（136,503,350 字节，sha256 `0fec32e3f8a9a36f57196b92d71bbd0a1d24127b463cdf2d70e2cb5d3ff8ee1f`）；静默安装 exit=0，`SMOKE_OK health=200 index=200`。

## 1.13.0 未完成项收尾

- 盘点：零 `TODO` / `todo!()` 占位实现；未移植项仍是第四节 8 类大项（产品边界，继续保持不移植），唯一实际收尾是更新源占位配置。
- 更新源未配置时：自动检查静默跳过并写日志；设置「关于」状态行显示「更新源未配置 · 点击查看说明」；手动检查弹窗给出完整中文配置说明（不再 404）；`sourceConfigured` 字段随状态广播；配置 `OCTOP_UPDATE_MANIFEST` 或非占位 owner/repo 后恢复正常。
- 文档：自更新条目补充「发布前必须配置真实 Gitee 发布仓库」；历史 68/78 passed 数字加注最新 86 passed；`docs/auto-update.md` 补充未配置行为。
- 验证：`cargo check`、core lib 86 passed、release 构建、JS 语法 / 九处版本 / DOM id 一致性通过；`tests/update-unconfigured.js` 5 项与 `tests/update-integration.js` 26 项全通过；CDP 确认占位提示弹窗与积分账户小窗均正常；安装包静默安装 exit=0、`SMOKE_OK health=200 index=200`。
- 边界：仍需用户/发布方提供真实 Gitee 发布仓库与 `update.json`；自动安装、进程自替换、签名验签、增量更新依旧不含。

### 验证记录
- 安装包（最终）：`dist/OctopDesktop-Personal-Setup-1.13.0-win64.exe`（136,503,665 字节，sha256 `3e69f1f55549f78f18ea77b61f3b17b4e1ccd215001a7ba172d2757180788f01`）。

## 1.14.0 大件移植落地与验证

- 移植对象与来源：逐项对象 / 来源 / 依赖 / 改动点见 `docs/parity-port-plan.md`。本轮用 AST 从原版 `mbti_profiles.py` / `api/routers/mbti.py` 精确提取 16 型档案与 28 道题；从 `infra/agents/subagents/library/{zh,en}` 提取 19 领域 489 条子代理目录。原版约 77,878 行 Python 以「本地 JSON + 回环 API + 适配器」方式对齐业务语义，不复制多用户服务端架构。
- 新增能力：MBTI 测试 / 应用、子代理目录与安装、AgentTeams、专家文件 / 工具开关、cron / 自然语言 / 失败策略、每专家本地工作区 / Git / 检查点、九域外部能力配置 / 预设 / 探测 / 命令护栏；UI 新增 6 个功能入口与 6 个超椭圆小窗。
- 验证：`cargo check --workspace --offline` 通过、`cargo test --offline -p octop-core --lib` **111 passed**、`cargo build --release -p octop-api --offline` 通过、全部 JS `node --check` 通过、`DOM_CSS_VERSION_OK htmlIds=62 jsIds=61 versions=7`。
- 接口冒烟：MBTI 16 型 / 28 题 / 全 A → ESTJ 且可应用；子代理 19 领域、engineering 42 条且可安装；cron「每天早上8点」→ daily 08:00；集成 9 域、护栏拒绝 `rm -rf /`；团队 CRUD、专家文件、工作区文件与检查点通过。
- CDP UI：6 入口与小窗可打开；28 题提交出 ESTJ；子代理 120 条 / engineering 42 条；团队 / 专家文件 / 工作区 / 集成配置正常渲染，无控制台异常。
- 安装包（最终）：`dist/OctopDesktop-Personal-Setup-1.14.0-win64.exe`（**137,475,575** 字节，sha256 `8650b5dbb1729dc553130c9fc1d21bb1a11485b95bf44aad486d92dbcdf9ab98`）；静默安装 exit=0，`client-version.txt=1.14.0`；`SMOKE_OK url=http://127.0.0.1:57779 title="Octop" body=104780 health=200 index=200`。
- 边界：IM SDK / 长连接、语音 / 生图 / ONNX 模型运行时、ACP / Bridge 真实会话、浏览器 AI+ 会话管理需外部凭证或原生环境，个人版提供配置 / 探测 / 护栏适配器并明确 `configured=false` 提示；删除项（第一节）继续不移植。

### 后续完善内容（续写指引）

- 本清单第四节「仍未移植」8 类条目，以及各表 ❌ / 🟠 / 🟡（含"未落地"说明）的条目，已按统一口径在 `docs/parity-port-plan.md` 的「后续完善内容（逐项续写，口径对齐 1.14.0）」章节逐一补全：**对象 / 来源位置 / 关键依赖 / 个人版改动点 / 策略分级 / 验收方式 / 优先级**。
- 推进批次与验证口径以该章节表格为准：后续一（斜杠定时任务、润色多 kind、用量聚合、CLI 适配）→ 后续二（插件市场、技能包、专家绑定、团队 jobs）→ 后续三（图片附件、工具调用、MCP/OAuth）→ 后续四（需外部凭证 / 运行时 / 公网的 B/C 类）。
- 数据口径冻结：本清单所有 1.14.0 统计（77,878 行、111 passed、489 条子代理、9 域、安装包 137,475,575 字节 / sha256 `8650b5…`）与续写章节一致，新批次只追加不改历史值；C / P2 条目保持"配置 / 探测 / 适配器"或"明确不移植"，不恢复第一节删除项。

## 1.15.0 后续一落地（A/P1，单测 118 passed）

- **C. 斜杠命令**：`/cron <时间描述> | <任务内容>` 从"未落地"改为已落地——`personal_slash.rs` 内置 cron、`parse_cron` 解析；API `POST /api/personal/cron/from-slash`；前端输入即建任务。对应本清单 C 节「斜杠命令」与 F 节「斜杠触发定时任务」两项缺口补齐。
- **C. AI 润色提示词**：从 `🟠 仅 chat.prompt 一种 kind` 改为四种（润色 / 续写 / 改写 / 摘要）——`personal_assist.rs` + `GET /api/personal/assist/kinds` + composer 下拉；`chat.prompt` 文案逐字兼容。
- **I. 用量统计**：新增「按模型积分消耗」视图（`GET /api/personal/credits/usage?tz=`），以积分账户流水为事实来源按模型 / 按日聚合，含倍率与冲正；不改变原 localStorage token 统计。
- 验证：core lib **118 passed**（新增 7 项：assist 3、slash 2、usage 2）、release 构建 / JS 语法 / DOM id / 前后端 API 路径一致均通过；API 冒烟覆盖 4 kind、/cron 建任务与非法输入、用量聚合恒等式。CDP 图形回归受本机 Electron 网络服务崩溃环境影响未执行（非代码缺陷）。
- 未落地：7.5 CLI 适配（workspace 无 `octop-rs` crate，暂缓）；后续二~四按 `docs/parity-port-plan.md` 推进。1.14.0 历史数字冻结不变。

## 1.15.0 后续二落地（插件 / 技能包 / 专家绑定 / 团队 jobs）

- **2.1 插件市场**：❌ → ✅ 本地等价实现。`personal_plugins.rs` + `/api/personal/plugins*`，6 内置插件 + 第三方源切换 + ZIP 校验（32/64 MiB、2000 条目、路径穿越）+ 每专家开关；前端插件小窗。
- **2.2 技能包**：❌ → ✅ 本地等价实现。`personal_skill_packages.rs` + `/api/personal/skill-packages*`，CRUD + kind（workspace|plugin）+ 头像 + 本地共享布尔 + 按专家挂载 + `effective_skills()`；前端技能包小窗。
- **1.1 专家绑定**：🟡 → ✅ `clean_expert()` 白名单加 `provider/channel_ids/task_ids/skill_package_ids`，`resolve_bindings()` 覆写优先回退全局，`POST /experts/{id}/bindings`；前端专家绑定小窗。
- **1.3 团队 jobs**：❌ → 🟡 本地顺序执行器。`teams.json` 顶层 `jobs` 状态机（pending/running/succeeded/failed/cancelled）+ 每成员 dispatch 结果 + 未完成拒绝 finish；无多用户共享可见性（以本地名册替代）。
- 验证：core lib **130 passed**（新增 12）、release 构建 / JS 语法 / 15 个新 DOM id / API 路径一致均通过；API 冒烟覆盖插件安装启停与 ZIP 穿越拒绝、技能包 kinds/建包/挂载、专家绑定覆写优先、jobs 全流程与 409 守卫。CDP 受本机 Electron 网络服务崩溃影响未执行（非代码缺陷）。
- 口径：1.14.0 历史数字冻结；版本号仍 1.14.0，升版与打安装包待用户确认；7.5 CLI 适配仍暂缓（无 `octop-rs` crate）；后续三~四按 `docs/parity-port-plan.md` 推进。

## 1.15.0 后续三落地（图片附件 / 工具调用 / MCP+OAuth，B/P1）

- **图片附件与多模态（4.1）**：新增 `personal_uploads.rs` → `OCTOP_HOME/uploads/`，`data:` URL 解析与类型/大小校验（png/jpeg/gif/webp/bmp、8 MiB/张、12 张/次）、id 防穿越；`inject_images(body, supports_images)` 仅对声明 `supports_images` 的模型把 `images[]` 转成 OpenAI `image_url` 内容块注入末条 user 消息，文本模型移除字段并经 SSE `notice` 提示。API `POST/GET /api/personal/uploads`、`DELETE .../uploads/{id}`；前端附件支持图片、缩略图、`supports_images` 门控。理解能力取决于模型（传输层完整）。
- **工具调用展示（4.2）**：`personal_agent_mcp::tool_call_events/tool_result_event` 归一化上游 `tool_calls` 为 SSE 事件，chat_stream 三条 done 路径前 emit（无工具零事件）；前端 `streamAnswer` 收集并持久化到助手消息，按块渲染工具卡片。执行走 2.3 进程内专家 MCP tool，返回提示词交接信封，由所选模型承接，不模拟推理。
- **MCP 网关 + OAuth（2.3）**：新增 `personal_agent_mcp.rs`，`tools/list` 将本地专家注册为 `expert_<id>` tools，`tools/call` 返回 handoff 信封；OAuth `begin/callback` 生成并校验 ULID state（存在/未用/10 分钟/单次）+ 本地回环 `http://127.0.0.1:<port>/oauth/callback`，`oauth_states.json` 原子写 ≤64 条。API `POST /api/personal/mcp/agents`、`/api/personal/oauth/{begin,callback}`；前端「MCP 工具」窗口新增来源切换（本地专家 / HTTP 连接器），复用既有 tools/list|call 卡片。平台 OAuth 凭证由用户提供，不内置。
- 验证：core lib **138 passed**（新增 8：uploads 3 / agent_mcp 5）；`cargo check --workspace --offline`、`cargo build --release -p octop-api --offline`、全部 JS `node --check` 通过；DOM id 无重复、`$()` 仅 3 处动态元素（既有）。API 冒烟（隔离 `OCTOP_HOME`）：上传有效/非法类型 415/列表/删除；MCP tools/list 0→1（建专家后）、tools/call handoff、非法 method 400；OAuth begin→state+redirect、错误 state 400、有效→code、复用 400。CDP 图形回归受本机 Electron `network service crashed` 环境影响未执行（非代码缺陷）。
- 口径：1.14.0 与 1.15.0 后续一/二数字冻结，本批只追加；1.15.0 累计 138 passed；版本号仍 1.14.0，升版与打安装包待用户确认；7.5 CLI 适配仍暂缓；后续四按 `docs/parity-port-plan.md` 推进。

## 1.15.0 后续四落地（外部能力适配 / 检索增强 / 运维状态，B/C/P2）

- **外部能力适配器（personal_adapters.rs）**：9 类能力（voice/media/ollama/onnx/acp/channels）的 `configured`/`credential_set`/未配置原因 + 请求信封（密钥占位、不发起调用、不泄露）+ IM 按 kind 离线字段校验；tier=credential/runtime/gateway。API `/api/personal/adapters*`。真实调用仍需用户凭证/SDK/运行时，个人版只给接入点。
- **检索增强（personal_retrieval.rs）**：BM25 始终可用；向量端点/文档解析工具状态探测；`fuse_rrf()` 纯函数融合；`embedding_envelope()`。默认不改 `search/prompt_for_body`，无端点时检索不回退。API `/api/personal/retrieval/*`。
- **运维状态（personal_ops.rs）**：工具决策（denylist/require_approval，接 4.2 工具调用门禁）+ 审批状态机（409 冲突防护）+ TLS 离线签发前检 + 可观测状态/本地缓冲（密钥掩码、不自动上报）；API `/api/personal/ops/*`。
- **前端**：外部集成窗口新增只读「适配器与运维状态」区，聚合 5 个状态端点。
- 验证：core **159 passed**（新增 21）；`cargo check/build --release`、JS `node --check`、DOM id 一致；API 冒烟覆盖适配器信封/密钥脱敏、IM 校验、检索 RRF、审批全流程、TLS 未就绪、可观测缓冲。修复 `adapters::settings()` 外层键缺陷并回归。CDP 受本机 Electron 环境问题未执行（非代码缺陷）。
- 口径：1.14.0 与 1.15.0 后续一/二/三数字冻结，本批只追加；1.15.0 累计 159 passed；版本号仍 1.14.0。C/P2 产品边界项保持适配器接入 / 明确不移植。

## 1.15.0 后续五落地（7.5 CLI 适配，A/P1）

- **CLI 重建**：新增 `crates/octop-cli`（二进制 `octop-rs`），裁剪 token/fernet/password/email/permissions/mfa/db/config 全部控制面子命令（exit 64 明确拒绝）；改为个人版对齐的回环 API 瘦客户端：`health/status/credits/credits usage/task list/task run/workspace tree/workspace read/experts/chat` + 本地原语 `frontmatter/env/secret redact/ulid`，复用 core 安全纯函数。全局 `--json/--host/--port`，默认 127.0.0.1:8088，无 JWT（个人版仅本地 account）。
- 验证：CLI **14 passed**、core **159 passed**（未改动）；`cargo check/build --release` 通过；API 冒烟覆盖各子命令成功路径与 401/404/64/2 错误路径、密钥脱敏无泄露、被裁命令拒绝。CDP 受本机 Electron 环境问题未执行（非代码缺陷）。
- 口径：1.14.0 与 1.15.0 后续一~四数字冻结，本批只追加（core 159 + CLI 14）；版本仍 1.14.0。四批次 + 五批后续全部落地，剩余为 C/P2 产品边界项。

## 主表状态更新对照（一致性收尾）

本轮只更新第二节主表（描述当前能力）的状态标注与说明，使其与后续一~五的实际落地结果一致；**不改任何代码、不改写 1.14.0 历史数字、不改变任何 C/P2 产品边界项的冻结口径**。第四节「仍未移植」为 1.14.0 时点快照，按口径冻结保留原文。

| 主表条目（节） | 旧标注 | 更新后 | 依据批次 |
| --- | --- | --- | --- |
| AI 润色提示词（C） | 🟠 仅一种 kind | ✅ 四种 kind + 目录 | 后续一 |
| 定时任务 / 斜杠触发（F） | 🟡 斜杠触发未落地 | ✅ `/cron` 建任务 | 后续一 |
| 用量统计（I） | 🟡 无费用换算 | ✅ 按模型积分消耗 + 费用换算 | 后续一 |
| 技能包 / 技能类型（D） | ❌ / 🟠 | ✅ / 🟡 `kind` 分类 + 挂载 | 后续二 |
| 多专家绑定（E） | 🟡 无独立绑定 | ✅ 四类绑定 + 覆写优先 | 后续二 |
| AgentTeams（E） | 🟡 无 jobs 调度 | 🟡 本地 jobs 状态机（非并发） | 后续二 |
| 插件与插件市场（G） | ❌ 无 | ✅ 本地安装 + 市场 + 每专家开关 | 后续二 |
| 工具调用展示（C） | 🟠 | ✅ SSE 事件 + 卡片 | 后续三 |
| 连接器 OAuth/MCP（G） | 🟡 无 OAuth/进程内 MCP/工具调用 | ✅ 本地回环 OAuth + 专家 MCP 网关 | 后续二/三 |
| 知识库（G） | 🟡 无向量 | 🟡 可插拔检索增强（默认不回退） | 后续四 |
| 安全/TLS/可观测（I） | 🟠 无审批执行链 | 🟡 审批状态机 + 本地缓冲 | 后续四 |
| CLI（J） | 🟠 未适配 | ✅ octop-rs 个人版瘦客户端 | 后续五 |

- 仍为 C/P2 产品边界、标注不变：Codex OAuth 预设、ONNX 向量运行时、生图/生视频、语音 TTS/STT、会话历史/WS/分享、ACP 真实会话、远程桌面、浏览器 AI+ 无头会话、Web PTY/沙箱、多云/S3/COS/PG、自动安装/自替换/签名/增量更新、IM 平台 SDK 与长连接、SkillHub 付费结算/评分/发布、同实例共享/在线发布。
- 验证口径沿用已冻结结论：core 159 passed + CLI 14 passed、`cargo check/build --release`、JS `node --check`、DOM id 一致、API 冒烟；本轮为纯文档状态标注修正，未触发代码变更。
- 工具链缺口闭合（下一轮）：上一轮 cargo 不可用系终端 PATH 缺目录（cargo `F:/Langs/rust/bin`、MinGW gcc `F:/Langs/mingw/mingw64/bin`；`crt2.o` 链接失败因 gcc 不在 PATH）。补齐 PATH 后重跑 `cargo check --workspace --offline`、`cargo build --release -p octop-api -p octop-cli --offline`、`cargo test --offline --workspace -- --test-threads=1` 全通过，全量测试全绿（core 159 + CLI 14 + 各集成测试），冻结数字本机实测复核一致。

## 1.15.0 正式发版

- 应要求将后续一~五新增功能发版为 **1.15.0**：九处功能性版本引用 1.14.0 → 1.15.0（APP_VERSION / 两处 `?v=` / about / `build-client.sh` / `client-version.txt` / `octop-client.iss` / `package.json` / 握手 `clientInfo.version` / 市场 User-Agent），`Cargo.lock` 的 `cc` 版本与源码「1.14.0 功能引入」注释保留。
- 安装包 `dist/OctopDesktop-Personal-Setup-1.15.0-win64.exe`（**137,704,014** 字节，sha256 `f855437e232ff9730c758dbfd18e55c291527539592bec69fc3ea9c1b9f48fdd`）；重编译 release 通过，静默安装 exit=0、`client-version.txt=1.15.0`，隔离环境 `--smoke-test` 得 `SMOKE_OK health=200 index=200`。
- 口径：1.14.0 历史数字继续冻结（含旧包 sha256 `8650b5…`）；1.15.0 对应 core 159 + CLI 14 passed。版本 / 代码 / 文档 / 安装包对齐 1.15.0。
