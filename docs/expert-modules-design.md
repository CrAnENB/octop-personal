# FerriOcto 专家团推荐 + 专家市场增强 · 系统设计与任务分解

- 版本：v1.0（指导工程实现）
- 日期：2026-12-16
- 架构师：software-architect（团队 software-expert-modules）
- 输入：`docs/expert-team-recommendation-prd.md`、`docs/expert-market-prd.md`、`docs/FUNCTION_COVERAGE_AUDIT.md`
- 技术栈：Rust(axum) + Electron + 原生 personal-ui（无新框架 / 无新依赖）

> 本文只做设计与任务分解，不改代码。所有"落点"均已对照当前源码核实（见文末「附：核实依据」）。
> **路径纠正**：主理人盘点中的 `octop-api/src/...`、`personal-ui/...` 实为 `rust/crates/octop-api/src/...`、`rust/desktop-client/personal-ui/...`。能力盘点内容全部成立，仅目录前缀需修正。

---

## 1. 范围界定

### 1.1 总原则
用**最小改动**交付两份 PRD 的 P0 核心用户价值，不重造已有能力：
- 市场 = 供给源（目录/详情/安装已实现）→ **只读消费**；
- 团队 = 运行时（teams/team-jobs 已实现）→ **复用建团，不改编排**；
- 本模块只新增「推荐评分 + 展示 + 一键组合安装编排」这一层。

### 1.2 本期 P0（必须交付）

| 编号 | 交付物 | 性质 |
|------|--------|------|
| F-P0-1 | 团队组合模板清单（本地内置）+ teams-window「推荐模板」分区 + 卡片（场景/成员构成/推荐依据三项） | **纯前端**，零后端改动 |
| F-P0-2 | 一键安装团队模板编排：解析成员→缺则补装（复用安装接口）→建团（复用 `/teams`）→失败不产生半成品、可重试 | **纯前端编排**，复用现有接口 |
| F-P0-3 | 单专家本地智能推荐：读本地专家 + 已启用技能 + 对话关键词，本地打分输出 1–3 候选 + 命中理由 | **纯前端评分**，零后端改动、零上传 |
| F-P0-4 | 本地优先 / 使用中降权 / 去重 / 来源角标（本地·市场·内置） | 前端 |
| F-P0-5 | 专家市场 6 分区标签（对齐技能市场）+ 分区内列表/空态 | **后端加一个可选 `section` 查询参数**（内存分组，不改上游协议）+ 前端标签 |
| F-P0-6 | 专家详情弹层：读目录缓存同一份数据，字段按来源展示 | **纯前端**，不新增 `/{id}` 请求 |
| F-P0-7 | 断网/无上下文/市场不可用的空态与降级；既有搜索/场景/刷新/安装不回退 | 前端 |

### 1.3 延后项（不进本期）

| 归属 | 延后内容 | 原因 |
|------|----------|------|
| 推荐 PRD P1 | 手动场景/任务类型选择、先预览后安装（成员勾选）、本地有用/无用反馈、`recommended` 与推荐位深度对接、完整空态矩阵 | P0 已覆盖最小闭环；P1 为体验增强 |
| 推荐 PRD P2 | 自定义团队模板、历史成功率真实统计、模型辅助语义推荐（默认关闭）、文案 A/B | 需要数据积累 / 模型，超出离线最小集 |
| 市场 PRD P1 | 分区精细排序（热门按下载量）、技能绑定预览、版本更新提示、搜索跨分区、市场不可用分区降级完整矩阵 | P0 用占位/降级即可；后端暂无 downloads 字段 |
| 市场 PRD P2 | 本地发布到市场、付费购买、安装前试聊、分区自定义 | 云端/模型/体验，非阻塞 |

**明确不做**：新增市场目录抓取代码、新增团队运行时/派工代码、新增 `POST /teams/install` 类批量建团原子接口、新增 `/market/experts/{id}` 详情接口、新增 `GET /teams/recommended` 路由。

---

## 2. 接口契约表（最关键）

### 2.0 路由总览与决策

| 能力 | 决策 | 说明 |
|------|------|------|
| 团队模板清单 | **不上后端**：前端内置 `TEAM_TEMPLATES` 常量 | 见 D-1 |
| 单专家推荐 | **不上后端**：纯前端评分函数 | 见 D-2 |
| 一键组队 | **复用** `POST /teams` + `POST /market/experts/{slug}/install`；不新增原子接口 | 见 D-3 |
| 专家市场分区 | **修改现有** `GET /market/experts`，新增可选 `section` 参数 | 见 D-4 |
| 专家详情 | **复用**目录列表缓存；不新增 `/{id}` | 见 D-5 |

### 2.1 D-1：团队模板清单数据来源

**决策**：纯前端内置常量 `TEAM_TEMPLATES`（写在 `app.js`），**不新增** `GET /api/personal/teams/recommended`，**不改** `GET /teams/template`。

**理由**：
1. 离线优先：推荐清单随版本内置、零网络依赖，断网可用（PRD 验收硬性要求）。
2. 可测试：纯数据 + 纯函数（`scoreTeamTemplates`），无需起服务即可单测。
3. 数据结构对齐 PRD 4.3.1 的 `curated-experts.json`：`slug/type/scenarios/description/priority` 沿用，`members` 做结构化增补，`recommend_reasons` 存三项文案（第三项冷启动为「暂无数据」）。
4. 复用边界：`/teams/template` 返回的是**工作区文件预览**（AGENTS/SOUL/MEMORY/manifest），语义是"预览"不是"推荐清单"，扩展它会耦合两种职责；产品待确认问题 Q1 也倾向"首批内置清单放本地"。

**内置常量结构**（字段名固定，工程照此实现，建议首批 3 个模板）：
```js
const TEAM_TEMPLATES = [
  {
    slug: "code-review-team", name: "代码审查团", type: "expert_team",
    scenarios: ["tech", "code-review"], priority: 100,
    description: "架构师把控设计、审查员逐行审阅、测试员补齐用例，覆盖从设计到交付的质量闭环。",
    members: [
      { slug: "builtin-prompt-engineer", name: "架构师", role: "设计评审", source: "builtin" },
      { slug: "builtin-code-reviewer",   name: "审查员", role: "代码审查", source: "builtin" },
      { slug: "senior-test-engineer",    name: "测试员", role: "质量测试", source: "market"  },
    ],
    recommend_reasons: ["适用：技术研发 / 代码审查", "成员覆盖 设计 / 审查 / 测试", "暂无数据"],
  },
  // …内容创作团、数据分析团
];
```
> 注：成员 `slug` 优先用已存在的内置 slug（`builtin-code-reviewer`、`builtin-prompt-engineer`、`builtin-data-analyst`、`builtin-weekly-report`、`builtin-english-coach`、`builtin-travel-planner`，见 `personal_market.rs:537-618`），保证断网也能补装；`source:"market"` 成员用于演示"缺则从市场补装"。

### 2.2 D-2：单专家推荐评分

**决策**：纯前端评分，**不新增**任何后端路由。

**理由**：PRD 要求输入仅限"对话主题关键词 / 已启用技能 / 任务类型"且**不上传**。这三类输入已全部在前端内存中（`state.messages`、`state.skills`、`state.experts`、`state.expertMarket.items`）。走后端意味着把上下文送出本机，直接违反约束；纯前端函数在物理上无法发网络请求（函数体内不得调用 `api()`/`fetch`），是最强的可验证保证。

**函数签名（纯函数，可单测）**：
```js
function extractContextKeywords(messages, maxMsgs = 6, maxKeys = 8) // -> string[]，仅关键词，不含正文
function detectTaskType(keywords)                                  // -> "write"|"review"|"test"|"translate"|"plan"|""
function scoreExpertCandidates({ keywords, enabledSkillSlugs, taskType,
                                 localExperts, marketItems, inUseExpertId }) // -> Candidate[]
function rankAndDedupe(candidates)                                 // -> 排序+去重后的 top3
// Candidate: { slug, id, name, icon, source:"local"|"market", installed, reason:string[], score:number }
```
**评分口径**（加权求和，与 PRD 4.3② 一致）：
- 主题命中：关键词 ∩ (`name` / `description` / `scene` / `task_examples`) 命中数 × w1；
- 技能命中：`enabledSkillSlugs ∩ item.skill_slugs` 命中数 × w2；
- 任务类型命中：`taskType` 映射到能力标签命中 × w3；
- 本地优先：已安装 +w_local；使用中（当前对话已注入专家）−w_inUse 并标「使用中」；
- 去重：按 `id || slug` 全局去重；最终取 top3。
- 理由文案只输出命中的关键词/技能名/任务类型标签（如「匹配当前话题：代码审查」「与你启用的『单元测试』技能相关」），**绝不拼接消息正文**。
- 无上下文 / 无候选 → 回退到 `recommended` 分区的后端内置精选，给空态文案，不报错。

### 2.3 D-3：一键组队编排（复用，不新增原子接口）

**决策**：**复用** `POST /api/personal/teams`（一次建团）+ `POST /api/personal/market/experts/{slug}/install`（补装），**不新增**"批量建团"原子接口。

**理由**：`teams::create()`（`personal_teams.rs:193-223`）已在一个调用内对**全部** `member_ids` 执行 `validate_members()`（校验数量 ≥2、每个 id 都必须是本地已存在专家、去重）后**一次性** `save_teams()`——建团本身是原子的。半成品风险只来自"先建空团再逐个加成员"，因此**禁止**用 `POST /teams/{id}/members` 增量拼装。补装动作在建团之前完成；任一补装失败即中止，此时尚未建团，故无半成品团队。

**成员解析规则（关键）**：市场/内置专家安装后生成本地随机 `id`，但保留 `source_slug`（`personal_experts.rs:385-438`）。故模板成员 `slug` 解析为本地专家 id 的优先级：
1. 本地专家 `e.source_slug === member.slug`（市场/内置安装所得）→ `e.id`；
2. 本地专家 `e.id === member.slug`（原生本地专家）→ `e.id`；
3. 都不存在 → 缺成员，走补装。

**编排顺序（前端 `installTeamTemplate`，伪代码）**：
```
1) 读 TEAM_TEMPLATES[t]；for each member: resolveLocalId(member.slug)
2) missing = 未解析的成员
3) if missing.length && !askConfirm("需补装 N 名成员…是否继续？") → return  // PRD Q6：明确二次确认
4) for m of missing: await api(`/market/experts/${m.slug}/install`,"POST")  // 幂等 upsert
     失败 → toast「安装失败，未创建团队」→ return（此时未建团）
5) await loadExperts()  // 刷新 state.experts，拿到新 id + source_slug
6) member_ids = 重新 resolve 全部成员（应全部命中）；若 <2 → 报错 return
7) await api("/teams","POST",{ name, description: t.description, member_ids })  // 一次原子建团
     失败 → toast「建团失败，可重试」→ return（无半成品）
8) toast 成功 + loadTeamsWindow()（团队出现在列表）
```
> 协调者说明：个人版 `teams::create` 自动根据成员生成 `host_system_prompt` 作为协调者，协调者**不是**一条 member_id。前端只需传 ≥2 个 `member_ids`，勿额外添加"协调者成员"。

**复用的现有接口契约（不改）**：

| 路由 | 方法 | 请求体 | 成功响应 | 错误 |
|------|------|--------|----------|------|
| `/api/personal/teams` | POST | `{name:string, description?:string, member_ids:string[]}` | `{ok:true, team:{id,name,member_ids,members[],host_system_prompt,...}}` | `{error:{code,message}}`：`TEAM_NAME_REQUIRED`400、`TEAM_TOO_FEW_MEMBERS`400、`TEAM_MEMBER_NOT_FOUND`400 |
| `/api/personal/market/experts/{slug}/install` | POST | 无 | `{ok:true, expert, created, updated, slug, version, source, skills, files}` | `EXPERT_MARKET_SLUG_INVALID`400、`EXPERT_MARKET_DISABLED`400、`EXPERT_MARKET_NOT_FOUND`404、`EXPERT_MARKET_UNAVAILABLE`502、`EXPERT_MARKET_DOWNLOAD_FAILED`502 |

### 2.4 D-4：专家市场分区（后端最小改动）

**现状核实**：`GET /api/personal/market/experts` 的处理函数 `list_expert_market`（`routes_personal.rs:1627-1632`）只读取 `q`、`scene` **两个参数**，不支持 `section`。技能市场 `list_skill_market`（`:1641-1649`）已支持 `section`，其后端 `SKILL_SECTIONS`（`personal_market.rs:50`）与前端 `SKILL_SECTIONS`（`app.js:5074`）一致。**专家市场无分区标签体系**。

**决策**：在**现有路由**上新增可选 `section` 查询参数（**不新增路由、不改 lib.rs、不改上游市场协议、不加依赖**）。后端对已取回的全量条目在内存中分组；上游仍只拉一次 `{origin}/api/market/experts` 并沿用 30 秒缓存。

**路由契约**：

| 项 | 内容 |
|----|------|
| 方法+路径 | `GET /api/personal/market/experts?q=&scene=&section=` |
| 请求参数 | `q`（可选，搜索）、`scene`（可选，场景）、`section`（可选，取值见下；空/`all` = 兼容旧行为返回全量） |
| `section` 枚举 | `recommended｜hot｜featured｜newest｜trending｜paid` |
| 成功响应 | 现有字段全部保留：`{ok,items,total,source,origin,remote_count,builtin_count,warning}` ** plus ** `{section:string, sections:{recommended:int,hot:int,featured:int,newest:int,trending:int,paid:int}, section_items:Candidate[]}` |
| `items` 语义 | **保持兼容**：始终为按 q/scene 过滤后的**全量**列表（供本地推荐与成员解析使用）；不因 section 过滤 |
| `section_items` | 当前 section 的分组结果；`section` 为空/`all` 时等于 `items` |
| `sections` | 各组条目数（基于全量 items 计算），供前端渲染空态/角标 |
| 错误 | 无新增错误；上游失败仍返回 `ok:true` + `warning`（降级），见下 |

**内存分组规则（`expert_section_items`，不读新字段、不改上游）**：
- `featured`：`source=="builtin"` 的内置精选（无精选权重字段时的降级）；
- `recommended`：内置精选打底（前端在有上下文时用本地评分结果覆盖此区）；
- `newest`：全部条目按 `updated_at` 倒序；
- `trending` / `hot`：专家目录当前**无** downloads/growth 字段 → 按 `updated_at` 倒序**占位降级**（写入文档说明， PRD 市场 P1-1 后续再精化）；
- `paid`：`[]`（占位，PRD 市场 P2-2）。
- 分区与场景是两个正交维度：`q`/`scene` 先过滤 `items`，分组在过滤结果上进行。
- 降级：上游失败时 `items` 仅含内置精选，此时仅 `recommended`/`featured` 有内容，其余组为空 → 前端显示「市场暂时不可用」空态。

**备选（若后端工期紧）**：前端对已加载的全量 `m.items` 用同一分组规则本地计算，接口契约不变、后端零改动；代价是分组规则不在 Rust 单测覆盖内。**推荐仍走后端方案**以保证单一权威规则。

### 2.5 D-5：详情信息（复用缓存，不新增请求）

**决策**：**不新增** `GET /market/experts/{id}`。点击卡片调用前端 `openExpertDetail(slug)`，从 `state.expertMarket.items`（全量缓存）按 `slug||id` 取条目填充弹层。

**字段来源核实**（列表条目已携带，`personal_market.rs:599-615` 内置 + 上游 `data.items` 透传）：
- 必有：`slug/id`、`label`、`description`、`content`、`system_prompt`、`scene`、`icon/icon_name/color`、`skill_slugs/skill_count`、`source`、`version`、`updated_at`、`installed/installed_id`；
- 上游若有则展示，无则省略/占位：`sub_scene`、`quick_prompts`、`task_examples`、`download_url`；
- 遵循 `docs/private-market.md:25`："详情页读的是同一份缓存，不会再去请求 `/{id}`"。

---

## 3. 前后端文件清单与落点

### 3.1 后端工程师文件集（Rust，仅 2 个文件）

| 文件 | 落点（函数/行） | 改动 |
|------|------------------|------|
| `rust/crates/octop-api/src/routes_personal.rs` | `list_expert_market`（`:1627-1632`） | 用 `qparam(&q,"section")` 读取 section，改调用 `market::expert_market_list(&query,&scene,&section)` |
| `rust/crates/octop-core/src/personal_market.rs` | ① `SKILL_SECTIONS` 附近（`:50`）新增 `EXPERT_SECTIONS`；② `expert_market_list`（`:633`）签名加 `section:&str`；③ 新增 `expert_section_items(...)`（参考 `skill_section_items` `:1311`）；④ 响应体（`:701-710`）加 `section/sections/section_items`；⑤ 单测区（`:1674` 起）加分组测试 | 全部为**增量、向后兼容**；`fetch_remote_experts`/`install_expert_market`/`teams`/`lib.rs` **不动** |

> `lib.rs` 无需改动：路由路径未变，仅多一个可选 query 参数。这也保证前后端文件集完全不重叠、无冲突。

编译环境（主理人提供）：PATH 加 `/f/Langs/rust/bin` 与 `/f/Langs/mingw/mingw64/bin`，`CARGO_TARGET_DIR=C:/octop-target`。

### 3.2 前端工程师文件集（3 个文件）

| 文件 | 落点（函数/行） | 改动 |
|------|------------------|------|
| `rust/desktop-client/personal-ui/assets/app.js` | ① `state.expertMarket`（`:91`）加 `section:"recommended"`、`sectionItems:[]`、`catalog:[]`；新增 `state.expertRecommend={loading:false,items:[]}`；② 常量区（`:5074-5083`）加 `EXPERT_SECTIONS`/`EXPERT_SECTION_LABELS`/`TEAM_TEMPLATES`；③ 推荐纯函数（新增，置于专家市场区块 `:5248` 前）`extractContextKeywords`/`detectTaskType`/`scoreExpertCandidates`/`rankAndDedupe`；④ `loadExpertMarket`（`:5265-5290`）传 section、存 `sectionItems`/`catalog`；⑤ `renderExpertMarket`（`:5298-5344`）渲染分区激活态 + `section_items` + 来源角标 + 详情按钮；`recommended` 区用本地评分覆盖；⑥ 新增 `openExpertDetail(slug)`；⑦ `installExpertFromMarket`（`:5345`）保持并在完成后触发推荐重算；⑧ `loadTeamsWindow`（`:8060`）/`renderTeamList`（`:8072`）增渲染 `renderTeamTemplates()`；⑨ 新增 `renderTeamTemplates()`/`scoreTeamTemplates()`/`installTeamTemplate()`；⑩ 事件委托区（`:6782-6802`）加 `[data-expert-section]`、`[data-expert-detail]`；teams 绑定区（`:8167-8182`）加 `[data-tpl-install]` | 见 3.3 细分 |
| `rust/desktop-client/personal-ui/index.html` | ① 专家市场 pane（`:535-560`）在 search/scene 工具行后加 `<div class="market-tabs" id="expert-market-tabs">` 六个 `seg-btn[data-expert-section]`；② 新增详情弹层 `#expert-detail-modal`（建议置于 `#expertbind-window` 之后 `:1412` 附近）；③ `#teams-window`（`:1367-1384`）在 `#team-form` 前加 `#team-template-list`（`.tpl-grid`）与「推荐模板」小标题 | 三处增量 DOM |
| `rust/desktop-client/personal-ui/assets/app.css` | 靠近 `.mk-*`（`:1616-1654`）与 `.team-*`（`:1871-1878`）追加：`.mk-badge.src-builtin/.src-market/.src-local`、`.rec-card`、`.rec-reason`、`.tpl-grid/.tpl-card/.tpl-reasons/.tpl-members`、`.expert-detail-*`、`.market-tabs`（复用/微调） | 仅新增类，不改既有类语义 |

### 3.3 前端事件委托清单（避免逐卡绑定）

| 容器 | 选择器 | 动作 |
|------|--------|------|
| `#expert-market-tabs` | `[data-expert-section]` | 设 `state.expertMarket.section`，清 q，`loadExpertMarket(true)`（对齐技能市场 `:6768-6776`） |
| `#expert-market-list` | `[data-expert-detail]` | `openExpertDetail(slug)`（读缓存） |
| `#expert-market-list` | `[data-expert-install]` | 既有 `installExpertFromMarket`（不改） |
| `#team-template-list` | `[data-tpl-install]` | `installTeamTemplate(slug)` |
| `#team-template-list` | `[data-tpl-reason]` | 展开/收起推荐依据三项 |

---

## 4. 依赖图与任务分解

### 4.1 依赖图

```
T0 后端：section 参数 + 内存分组 + Rust 单测
        │ (契约: GET /market/experts?section= -> section_items/sections)
        ▼
T4 前端：loadExpertMarket 消费 section  ←── 可与 T0 并行编码（按契约），T0 落地后联调
        ▲
T1 前端：常量 + 纯函数(模板/推荐) ──┬──► T2 前端：市场 DOM + 分区渲染 + 详情弹层
                                   └──► T3 前端：teams-window 模板渲染 + 一键安装编排
                                                │
                           T0 ✔ & T1/T2/T3/T4 ✔ ──► T5 QA 回归（任务 #2）
```
- `T1` 是前端三个任务的公共依赖（常量与纯函数）。
- `T2`/`T3` 均需 `T1`，但彼此只共享 `app.js` 的**不同函数区块**；建议由同一前端工程师顺序完成，避免同文件写冲突。
- `T0`（后端 2 文件）与 `T1/T2/T3`（前端 3 文件）**文件集零重叠**，可完全并行。

### 4.2 有序任务列表

| 序 | 任务 | 负责人 | 依赖 | 文件集 | 验收自检 |
|----|------|--------|------|--------|----------|
| T0 | 实现 `section` 查询参数：handler 读参 → core 分组 → 响应加 `section/sections/section_items`；补 6 组分组单测 + 空态/降级测试 | 后端工程师 | 无 | `routes_personal.rs`,`personal_market.rs` | `cargo test` 通过；`GET /market/experts?section=newest` 返回按 updated_at 倒序；无 section 时响应与旧版一致 |
| T1 | 前端常量与纯函数：`EXPERT_SECTIONS`/`LABELS`、`TEAM_TEMPLATES`、`extractContextKeywords`/`detectTaskType`/`scoreExpertCandidates`/`rankAndDedupe`/`scoreTeamTemplates` | 前端工程师 | 无 | `app.js` | 纯函数体内无 `api()`/`fetch`；关键词函数输出不含原文 |
| T2 | 市场 DOM + 分区渲染 + 详情弹层：`index.html` 加 tabs/弹层；`app.js` 改 `loadExpertMarket`/`renderExpertMarket`、加 `openExpertDetail`；`app.css` 加类 | 前端工程师 | T1（T0 联调） | `app.js`,`index.html`,`app.css` | 6 tabs 切换正确；点详情网络面板无 `/{id}` 请求；空分区有空态 |
| T3 | teams-window 模板：DOM `#team-template-list`；`renderTeamTemplates`/`installTeamTemplate`；事件委托 | 前端工程师 | T1 | `app.js`,`index.html`,`app.css` | 模板卡含三项依据；缺成员二次确认后补装；中断安装无团队；成功建团可重试 |
| T4 | `recommended` 区接入本地智能推荐：有上下文时 top3 覆盖、无上下文回退内置精选；使用中降权/去重/来源角标 | 前端工程师 | T1,T2,T0 | `app.js` | 断网可用；抓包无上传；本地专家排在市场前；无重复 |
| T5 | QA 回归（对齐任务 #2） | QA（software-qa-engineer） | T0–T4 | 测试 | 见 §6 验收映射 |

> 并行建议：后端启动 T0 的同时，前端启动 T1→T2→T3；T4 待 T0 契约落地后接入。两工程师不碰同一文件。

---

## 5. 风险与边界

| 风险 | 应对 / 验证方式 |
|------|-----------------|
| **离线约束被破坏**（推荐上传对话） | 评分函数限定为纯函数，函数体内禁止 `api()`/`fetch`；QA 用 DevTools Network 过滤：触发推荐时**无任何**请求，尤其无 `/chat*`、`/assist`、`/memory*`。可选加静态检查：grep 评分函数区块不得出现 `api(`。 |
| **市场不可用 / 断网** | 后端 `expert_market_list` 上游失败返回 `ok:true`+`warning`+仅内置精选；前端 `recommended`/`featured` 仍可用，其余分区显「市场暂时不可用」；模板内置成员断网可装；推荐位无候选回退内置精选并给空态。 |
| **建团失败产生半成品** | 严格按 D-3 顺序：补装全部成功后才**一次** `POST /teams`；禁止 `POST /{id}/members` 拼装。任一补装失败或建团失败均中止并 toast，可重试。孤立的安装专家可接受（其为独立本地专家，非半团队）。 |
| **成员解析错位** | 安装后生成随机 `id`，必须按 `source_slug` 解析（`personal_experts.rs:372-379`）；建团前 `await loadExperts()` 刷新；`member_ids` 数量 <2 直接报错。 |
| **与现有 teams/market 冲突** | 路由路径不变（仅加可选 query）、`lib.rs` 不动、安装/建团接口契约不变、无 section 时响应与旧版逐字段一致；既有 `renderExpertMarket`/`installExpertFromMarket`/`loadTeamsWindow` 保留，只做增量分支。 |
| **`recommended` 双重来源** | 明确分工：后端 `recommended` = 内置精选打底；前端有上下文时用本地评分覆盖，无上下文回退打底。避免两处重复渲染（渲染时二选一）。 |
| **数据字段缺失（详情）** | `sub_scene`/`quick_prompts`/`task_examples` 上游可能没有 → 有则展示、无则省略，不报错；系统提示词展示摘要、完整版在「我的专家」查看。 |
| **付费/热门/上升无真实数据** | `paid` 固定空占位；`hot`/`trending` 按 `updated_at` 降级占位并在文档/UI 注明，避免伪造数字。 |

---

## 6. 验收映射

### 6.1 专家团推荐 PRD（P0 Checklist → 实现项 / 测试项）

| PRD P0 验收点 | 实现项 | 测试项 |
|---------------|--------|--------|
| 团队窗口有「推荐模板」分区，≥1 内置模板，离线可打开 | F-P0-1（§3.2 index.html③、app.js⑧⑨） | T3 自检；断网打开 teams-window 可见模板卡 |
| 卡片展示场景/成员构成/推荐依据三项；无数据显示「暂无数据」 | `renderTeamTemplates` + `TEAM_TEMPLATES.recommend_reasons` | T3 自检；断言第三项为「暂无数据」 |
| 一键安装：齐全直接建团；缺失先补装再建团；失败无半成品可重试 | F-P0-2（D-3 编排） | T3 自检：模拟安装失败→无团队；重试成功 |
| 建团后在「我的团队」与可用，与手动建团一致 | 复用 `POST /teams`，`loadTeamsWindow()` 刷新 | 与 `saveTeam()` 建团结果逐字段比对 |
| 单专家推荐位可见，1–3 候选 + 命中理由 | F-P0-3/T4（`scoreExpertCandidates`） | 构造上下文断言返回条数 ∈[1,3] 且 `reason` 非空 |
| 理由只含关键词/标签不含正文；本地标「本地」、市场标「市场」 | `extractContextKeywords` + 角标 | 断言 `reason` 不含消息原文；检查角标文案 |
| 断网下两种推荐正常；抓包无任何上传请求 | 纯前端 + 内置模板 | **Network 抓包验收**（模型辅助默认关闭/未实现） |
| 本地专家优先、使用中降权、无重复 | `rankAndDedupe` | 构造混合候选断言排序与去重 |
| 新会话/无上下文/市场不可用给空态引导 | F-P0-7 降级 | 清空 messages 与断网分别验证空态 |
| 未新增重复目录抓取或团队运行时代码 | 设计约束 §1.3 | diff 审查：无新 route、无 `fetch` 目录逻辑 |

### 6.2 专家市场 PRD（P0 Checklist → 实现项 / 测试项）

| PRD P0 验收点 | 实现项 | 测试项 |
|---------------|--------|--------|
| 6 分区标签，与技能市场命名一致 | F-P0-5（D-4 后端 + #expert-market-tabs） | 断言 tabs key = `recommended/hot/featured/newest/trending/paid` |
| 每分区有卡片或明确空态；无数据不整页空白 | `section_items`/`sections` + 空态分支 | `paid` 分区显空态；断网非内置分区显「市场暂时不可用」 |
| 点卡片看详情，4.4 字段按来源展示；读缓存不请求 `/{id}` | F-P0-6（D-5 `openExpertDetail`） | **Network 断言点详情零请求**；字段逐项核对 |
| 搜索/场景/刷新/市场源可用；空结果「没有匹配的专家」 | 保留既有 `:6782-6806` 逻辑 | 回归既有用例 |
| 安装符合 4.6：manifest.id==slug、人格→提示词、记录 source/source_version | **既有** `install_expert_market` 未改 | 回归既有安装测试 |
| 已装条目「已安装/重新安装」，重装为更新不重复、含 updated | 既有 `upsert_market` 未改 | 回归幂等测试 |
| 断网内置精选可用 +「内置精选（离线可用）」角标；联网区分来源 | 来源角标 `.mk-badge.src-*` | 断网/联网分别看角标 |
| 目录失败仅内置精选分区可用，其余提示不可用 | D-4 降级 + 前端空态 | 注入失败响应验证 |
| 既有入口/文案/接口未回退 | 增量改动约束 | diff 审查 `index.html:486/528-534`、`app.js:5265/5345` |
| `recommended` 可与本地智能推荐对接，推荐过程无上传 | D-2 + D-4 + T4 | 抓包 + 排序断言 |

---

## 附：核实依据（关键源码位置）

- 路由注册：`rust/crates/octop-api/src/lib.rs:259-276`（teams/team-jobs）、`:314-321`（market/experts + install）
- Handler：`routes_personal.rs:1627-1639`（`list_expert_market` 仅 q/scene；`install_expert_market`）、`:1641-1649`（skill market 已支持 section）、`:2359-2396`（team_* 全套）
- 建团原子性：`personal_teams.rs:110-128`（`validate_members`）、`:193-223`（`create`）、`:174-176`（`template`=工作区文件预览）、`TEAM_MIN_MEMBERS=2`（`:14`）
- 安装/解析：`personal_experts.rs:372-379`（`market_installed_id`，按 source_slug）、`:385-438`（`upsert_market` 幂等+随机 id）、`:307-309`（`list` 字段）
- 市场分组/字段：`personal_market.rs:50`（`SKILL_SECTIONS`）、`:537-618`（6 个内置专家 slug）、`:633-711`（`expert_market_list` 响应体）、`:701-710`、`:1311+`（`skill_section_items` 参考）、`fetch_remote_experts:492-528`（上游一次拉取+30s 缓存）
- 前端：`app.js:30-99`（state）、`:5074-5083`（Section/Scene 常量）、`:5126-5206`（技能市场分区样板）、`:5248-5367`（专家市场现状）、`:6768-6802`（事件委托）、`:8059-8120`（teamsUI/建团）、`:7171-7203`（openFeature 映射）
- DOM/CSS：`index.html:482-564`（专家视图）、`:325-335`（技能 tabs 样板）、`:1367-1384`（teams-window）、`:1413-1425`（team-jobs-window）；`app.css:1242`（market-tabs）、`:1616-1654`（mk-*）、`:1871-1878`（team-*）
- 错误封装：`routes_personal.rs:42-47`（`fail` → `{error:{code,message}}`）
- 市场协议：`docs/private-market.md:25`（详情读同一份缓存，不请求 `/{id}`）
