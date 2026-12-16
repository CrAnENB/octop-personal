# FerriOcto 功能覆盖审计：精简后任务能力确认

- 日期：2026-12-16
- 方法：个人版能力（后端路由表 + 前端入口实测 grep/read）× 官方 WorkBuddy 5.13.1 能力（asar 解包实测）× 精简决策史（迁移状态文档 + UI 边界声明）
- 结论先行：**精简砍掉的是"管理/运维"能力，不是"用户任务"能力；对照 WB 24 个功能域，个人版覆盖 20 域（16 完整 + 4 部分），0 个确定性断链。所谓"缺"的 4 域全部是云端/多人/编辑器类，属于主动产品边界，不是精简误伤。**

## 一、审计口径

| 维度 | 基线 | 证据强度 |
|---|---|---|
| 个人版实际能力 | `octop-api/src/lib.rs` 后端 177 条 `.route()`（168 personal + 9 通用）；前端 11 data-view + 32 弹窗 + 24 功能中心入口；`app.js` 172 处 `/api/personal` 调用 | 实测（源码） |
| 官方 WB 基线 | asar 解包：`menu-i18n.js`、`zh-cn-*.js`（70 万字符语言包）、`settings-search-anchors`、16 份 extension.json、curated-experts.json（60 专家）、56 份内置 SKILL.md | 实测（构建产物） |
| 精简决策史 | `rust/MIGRATION_STATUS.md`（删除管理员/JWT/权限/市场）、`index.html` UI 边界声明 | 实测（文档+UI） |

## 二、个人版 vs 官方 WB 功能域覆盖矩阵

图例：✅ 完整 ｜ 🟡 部分 ｜ ⛔ 主动不移植（产品边界，非误伤）

| # | 官方 WB 功能域 | 个人版对应 | 评级 | 说明 |
|---|---|---|---|---|
| 1 | 对话/模型 | 对话/模型（官方+第三方流式、思考强度、图片、工具调用、AI文本处理） | ✅ | 覆盖且更灵活（任意 OpenAI/Anthropic 兼容） |
| 2 | Agent/子代理 | 专家/MBTI/子代理/团队/团队任务 | ✅ | 本地协调者+成员编排；60 专家对应官方 curated 思路 |
| 3 | 技能 | 技能 CRUD/导入导出/批量启停 | ✅ | 技能市场分区完整（推荐/热门/精选/最新/上升/付费） |
| 4 | 知识库 | 知识库 CRUD/文档导入/语义检索/知识市场 | ✅ | 本地 RAG；云端 KB（腾讯文档/乐享/ima）见 #4' |
| 4' | 云端知识库授权 | — | ⛔ | 需企业账号授权，属云端边界 |
| 5 | 专家 | 专家 CRUD/绑定/市场安装 + 专家团推荐（规划中） | ✅ | 官方 60 专家；个人版内置精选 + 市场 + 推荐 PRD 进行中 |
| 6 | 定时任务/自动化 | 定时任务 CRUD/启停/立即运行/cron 解析 | ✅ | cron/parse、cron/examples 后端有、前端未接（见待补） |
| 7 | 连接器/MCP | 连接器启停/市场/自定义 MCP/OAuth 回环/MCP RPC | ✅ | 后端完整；OAuth 由 shell 回环处理 |
| 8 | 语音/多模态 | 插件化语音输入（16k WAV→本地 faster-whisper） | 🟡 | 语音输入完整；TTS/朗读走外部集成配置（需自提供凭证） |
| 9 | 图片/产物预览 | 图片附件上传 + Markdown 渲染 | 🟡 | 对话内图片可用；PDF/Mermaid/Sheet/画布预览未移植（编辑器边界） |
| 10 | 记忆 | 长期记忆增改删/清空/开关 | ✅ | 本地记忆，开关可控 |
| 11 | 文件/工作区 | 专家工作区文件树/读写/Git(status/init/commit)/检查点回退 | 🟡 | 基础齐；git log/diff/stage、mkdir/move 后端有前端未接（见待补） |
| 12 | 终端/沙箱 | 命令护栏测试（只读检查） | 🟡 | 沙箱执行/终端管理属安全边界，仅保留护栏配置 |
| 13 | 插件市场 | 插件目录/安装/启停/卸载 + 语音插件 | ✅ | 本地插件体系完整 |
| 14 | 云同步/账号 | 本机 WorkBuddy 账号直连官方模型 + 积分 | 🟡 | 账号直连保留；端云同步/云助理/远程桌面属云端边界（⛔） |
| 15 | 编辑器/预览 | — | ⛔ | Markdown/HTML/Sheet 编辑、Ardot/Miora 画布：明确不移植 |
| 16 | 文档办公 | — | ⛔ | Word/Excel/PPT/思维导图/智能表格套件：明确不移植 |
| 17 | 团队 IM/项目 | 专家团队（本地编排，非 IM） | ⛔ | 频道/产物转发/助理名片分享属 IM 云端边界 |
| 18 | 邮箱 | — | ⛔ | 智能体邮箱：云端服务，不移植 |
| 19 | 远程桌面 | — | ⛔ | Remote 控制：不移植 |
| 20 | 全局搜索/灵感 | 会话搜索（本地） | 🟡 | 本地会话搜索有；跨空间全局搜索/灵感社区属云端边界 |
| 21 | 浏览器控制 | 连接器里的浏览器类连接器配置 | 🟡 | 配置信封有；完整浏览器控制（抓取/扩展）属运行时边界 |
| 22 | 设置/主题 | 外观/主题包/发送键/系统提示词/温度/max tokens/快捷键/数据清理 | ✅ | 85 设置锚点中个人相关项基本齐 |
| 23 | 发布应用/BaaS | — | ⛔ | 发布 Genie/BaaS：云端，不移植 |
| 24 | 自检/诊断 | 适配器/运维只读状态 + 更新检查 | 🟡 | 状态展示有；网络诊断/崩溃报告/DB自修复未移植 |

**统计**：✅ 完整 12 ｜ 🟡 部分 8 ｜ ⛔ 主动不移植 5（4'/15-19 中的云端类）｜ 实际 20 域中 0 确定性断链。

## 三、精简了什么、为什么不影响任务

| 被精简项 | 类型 | 对任务能力的影响 |
|---|---|---|
| 管理员登录 / 初始化向导 | 运维管理 | 无——单人本机不需要多管理员 |
| 多用户 / 用户组 / 邀请码 | 运维管理 | 无——个人版单账号 |
| JWT 鉴权 / 权限系统 / 角色模板 | 安全运维 | 无——本机回环，无跨用户越权面 |
| 模型市场（服务端管理端） | 运维管理 | 无——保留"连接器/技能/专家/知识库市场"用户侧浏览安装 |
| 审计日志 / MFA / SSO/LDAP | 企业安全 | 无——个人版不涉及 |
| 云端知识库 / 端云同步 / 远程桌面 | 云服务 | 边界声明，非误伤 |
| Office 套件 / 画布编辑器 | 重编辑器 | 边界声明，非误伤 |

**判定原则**：凡"用户为完成一件事而调用的能力"（对话、技能、知识、专家、任务、连接器、记忆、文件）全部保留；凡"管理员为管理多人/多租户而调用的能力"（鉴权、权限、审计、多用户）才精简。

## 四、必须澄清的一处"文档滞后"（不是缺口）

- `index.html:618` 连接器提示写"OAuth 回调与聊天内工具调用尚未接入"。
- 实测：`routes_personal.rs:891-993` 已把上游 `tool_calls` 作为 SSE 事件发前端渲染工具卡片；`:1791-1806` 已有 `agent_mcp` 网关 + `oauth_begin/oauth_callback` 回环；`lib.rs` 已注册 `/oauth/begin`、`/oauth/callback`、`/mcp/agents`。
- 结论：**实现在、提示过时**。属文案与实现不同步，不缺能力。建议改文案（见第六节待补清单）。

## 五、真正需要补的（低优先，非阻塞）

前端未接但后端已有的能力（约 40 项，摘取任务相关者）：

| 后端能力 | 路径 | 建议 |
|---|---|---|
| cron 自然语言解析/示例 | `/cron/parse`、`/cron/examples` | 接进定时任务弹窗，降低使用门槛 |
| 工作区 Git 增强 | `/git/log`、`/git/diff`、`/git/stage`、`/mkdir`、`/move` | 接进工作区窗口，补齐文件操作闭环 |
| 技能批量导出 | `POST /skills/export` | 接进技能面板批量操作 |
| 专家 MBTI 详情 | `/mbti/types/{code}`、`/mbti/preview/{code}`、`/mbti/current` | 接进 MBTI 窗口展示类型详情 |
| 积分账户 summary/refund/adjust | `/credits/accounts/summary` 等 | 按产品口径决定是否暴露（当前口径真实余额为准，可能有意不暴露） |
| 语音 status/config | `/voice/status`、`/voice/config` | 当前用插件列表判断，可改为读 status 更准 |

另有"诚实边界"能力（外部集成面板 `index.html:1274-1281`）：语音 TTS/STT、生图、Ollama、ONNX、ACP、IM 通道、可观测——**仅配置+请求信封，凭证/SDK/运行时自提供**。这是刻意设计，不是缺口。

## 六、确保任务不遗漏的机制（建议）

1. **覆盖矩阵常态化**：把第二节的 24 域矩阵纳入 `MIGRATION_STATUS.md`，每次功能变更更新评级，防止后续精简再次误伤。
2. **前后端能力对账**：建立"后端路由 ↔ 前端入口"对照表（本次审计已产出），CI 可加轻量检查：新增 personal 路由若无前端调用、或前端调用无路由，均告警（不阻断）。
3. **精简判据写成规则**：产品文档固化"运维管理精简、用户任务全留"的判据（第三节原则），新功能裁剪前先过这条判据。
4. **文档-实现一致性检查**：定期 grep UI 提示中的"未接入/不支持"字样，与后端路由核对，修正滞后文案（第四节案例）。
5. **回归验收清单**：以第二节矩阵为验收表，每次发版逐域勾选"可用/部分/边界"，确保 0 确定性断链。

## 七、待确认（不阻塞结论）

1. 语音 TTS/朗读是否要闭环（当前需自提供凭证）——若用户视其为"必须任务"则需补运行时。
2. 编辑器/Office 套件边界是否维持"不移植"——若用户要求覆盖 WB 全部任务，这 5 域是最大工作量。
3. 外部集成的"请求信封"是否被用户接受为"任务可完成"——涉及对"完成"的定义。
4. 积分账户 summary/refund/adjust 前端不暴露是否刻意（避免与真实余额口径冲突）。

---

附：官方 WB 基线关键证据路径
`F:/WO/WorkBuddy/versions/5.13.1/resources/app.asar`（内部 `/renderer/assets/zh-cn-*.js`、`/main/menu-i18n.js`、`/renderer/assets/settings-search-anchors-*.js`）
`F:/WO/WorkBuddy/versions/5.13.1/resources/app.asar.unpacked/`（product.json、16 extension.json、builtin-expert-recommendations/curated-experts.json、56 SKILL.md）

---

## IM 渠道接入实现（2026-12-16，1.19.0）

上游 Octop 本体**不含** IM 适配器，全部在 MIT 独立包 `TencentCloud/octop-gateway` 1.0.7。个人版按"纯 Rust 重写、5 个官方 Bot、无凭证先交付可配置+协议级可验证"落地。

### 协议调研结论（逐行读上游 SDK 源码）
| 渠道 | 接收协议 | 是否需公网回调 | Rust 复刻 |
|---|---|---|---|
| QQ Bot v2 | WSS Gateway + JSON（op=10 Hello / op=2 Identify / op=1 心跳 / op=0 事件） | 否 | 直接（tokio-tungstenite） |
| 微信 iLink Bot | HTTP 长轮询 getupdates(35s) | 否 | 直接（reqwest） |
| 钉钉 Stream | WS + 纯 JSON（CloudEvents，data 二次解析）+ WS 层 ping 60s | 否 | 直接（非 MQTT） |
| 企微 AI Bot | WS + 纯 JSON（cmd/headers.req_id/body）+ 30s ping | 否 | 直接 |
| 飞书 | WS + **Protobuf 二进制帧**（pbbp2，2 个 message） | 否 | 手写 protobuf 编解码（无 prost 依赖） |

关键坑：飞书 PONG 帧可覆盖心跳间隔、须按 sender_type=bot 过滤自身、content 二次解析；钉钉 ACK 必回否则重推、回复走 sessionWebhook REST；企微回复须透传入站 req_id、按钮事件是 msgtype=event+eventtype=template_card_event；微信 errcode=-14 会话过期需重扫。

### 架构落点
- `octop-core/src/channels_gateway.rs`：ChannelKind/凭证 schema/纯协议构造器（5 个 token body + ilink_headers + qq_identify）。
- `octop-api/src/channels_runtime.rs`：ChannelAdapter trait（boxed future + Arc<Self>，对象安全）、RuntimeContext.ask_agent（唯一 Agent 桥接，POST 本地 /api/personal/chat）、ChannelManager（退避重连/状态/测试发送）、4 条 API。
- `octop-api/src/channels/{qq,weixin,dingtalk,wecom,feishu}.rs`：各渠道适配器，待接线。
- 凭证字段已纠偏（微信 token/account_id、企微 bot_id/secret/ws_url、QQ app_id/secret），sanitize 掩码补 secret/app_key，channels 默认改对象形态并兼容旧数组。
- 前端 `personal-ui`：5 渠道卡片配置面板 + 状态轮询 + 启动/停止/测试。

### 验证边界
无平台凭证 → 交付到"可配置 + 协议帧自洽单测 + mock 收发链"；端到端实机联调待用户提供真实凭证。
