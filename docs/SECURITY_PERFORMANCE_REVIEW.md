# 代码审查报告：安全漏洞与性能瓶颈

## 审查概览
- 审查目标：`octop/rust/crates`（octop-core / octop-api / octop-cli）
- 审查范围：全量（93 个 `.rs` 文件，含 28 个 SQL 迁移、全部路由与 core 模块）；非仅 diff
- 技术栈：Rust 2024 + Tokio + Axum 0.8 + SQLite（rusqlite）+ 本地 Electron 壳
- 方法：技能正则脚本粗筛（对 Rust 无有效命中，符合预期）→ 人工对照安全检查清单逐项核查 → async 阻塞点专项分析
- 总体评分：**7 / 10**
- 合并建议：⚠️ 修改后可合并（无 Critical；2 个 Major 建议本迭代修复）

## 风险摘要
项目的安全底座相当扎实：默认只绑 `127.0.0.1`、密钥走标准 Fernet（Encrypt-then-MAC + 常量时间比较 + OS 随机源）、路径访问有词法 + canonicalize 双重 containment、上传有 MIME/大小/id 三重校验、OAuth state 为 80 位随机且单次使用。**最需要优先处理的是一处边界失守**：CORS 中间件把任意 `Origin` 原样回显，等于在“本地回环”这道唯一的门上又开了扇窗——恶意网页可诱导浏览器读取本机账号、专家提示词、知识库与工作区文件。性能侧的核心问题是 `status()` 这个高频接口把多次磁盘读和一次 SQLite 查询直接跑在 async 线程上，未复用文件内已有的 `spawn_blocking` 封装。

## 关键问题（Critical / Major）

### [M-1] CORS 无差别反射 Origin，本地 API 无网络层鉴权 — 🟠 Major
- 位置：`crates/octop-api/src/routes_personal.rs:119-153`（`cors()`，回显在第 135、150 行）；鉴权面见 `crates/octop-api/src/lib.rs:467-473`
- 漏洞类型：跨源资源共享配置错误（CORS misconfiguration）→ 跨站本地端口读取 / DNS rebinding
- 问题：`cors()` 从请求头取任意 `Origin`，不校验来源就原样写回 `Access-Control-Allow-Origin`。个人版的边界模型是“绑在 loopback 即安全”，而 `/api/personal/*` 绝大多数端点没有 token 鉴权（`require_account()` 全文件仅 9 处，且校验的是“本地是否有账号”，不是“请求者是不是本人”）。攻击者只需让用户的浏览器打开一个恶意页面，页面内 `fetch('http://127.0.0.1:<port>/api/personal/...')` 即可跨域读到响应：账号列表、`/api/personal/experts` 的 system_prompt、`/api/personal/knowledge` 的文档、`/api/personal/workspace` 的文件内容等。配合 DNS rebinding 可进一步绕过基于主机名的判断。默认绑定 loopback 挡住了远程直连，却挡不住浏览器这个“已经在本机的代理”。
- 触发条件：用户在浏览器访问攻击者页面；本机 octop-api 正在运行且端口可被页面猜到（本地端口枚举成本极低）。
- 修复建议：改为白名单 + Host 校验，两处一起做才闭合。
  1. `Host` 必须是 `127.0.0.1:<port>` 或 `localhost:<port>`（挡 DNS rebinding）；
  2. `Origin` 只接受 Electron 壳来源（`null` / `file://`）与本地回环，其余不写 CORS 头。

```rust
pub async fn cors(req: axum::extract::Request, next: Next) -> Response {
    use axum::http::StatusCode;

    // 1) Host 校验：拒绝 DNS rebinding（Host 不是本机回环直接 403）
    let host_ok = req.headers().get("host")
        .and_then(|v| v.to_str().ok())
        .map(|h| {
            let h = h.to_ascii_lowercase();
            h.starts_with("127.0.0.1:") || h.starts_with("localhost:")
        })
        .unwrap_or(false);
    if !host_ok {
        return (StatusCode::FORBIDDEN, "forbidden host").into_response();
    }

    let origin = req.headers().get("origin")
        .and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let allowed = origin.is_empty()
        || origin == "null"
        || origin.starts_with("file://")
        || origin.starts_with("http://127.0.0.1:")
        || origin.starts_with("http://localhost:");

    if req.method() == Method::OPTIONS {
        let mut resp = Response::builder().status(StatusCode::NO_CONTENT)
            .body(axum::body::Body::empty()).unwrap();
        let h = resp.headers_mut();
        if allowed && !origin.is_empty() {
            h.insert("access-control-allow-origin", origin.parse().unwrap());
            h.insert("vary", "Origin".parse().unwrap());
        }
        h.insert("access-control-allow-methods",
                 "GET, POST, PUT, PATCH, DELETE, OPTIONS".parse().unwrap());
        h.insert("access-control-allow-headers",
                 "Content-Type, Authorization, Accept-Language".parse().unwrap());
        return resp;
    }
    let mut resp = next.run(req).await;
    if allowed && !origin.is_empty() {
        resp.headers_mut().insert("access-control-allow-origin", origin.parse().unwrap());
        resp.headers_mut().insert("vary", "Origin".parse().unwrap());
    }
    resp
}
```
- 备注：`into_response` 需 `use axum::response::IntoResponse;`（文件内多数 handler 已引入该 trait 的作用域，若编译报未找到方法，在 `routes_personal.rs` 顶部补这一行即可）。

### [M-2] `status()` 在 async 线程执行多轮阻塞 IO — 🟠 Major（性能）
- 位置：`crates/octop-api/src/routes_personal.rs:162-187`
- 问题：这是前端启动首屏与轮询高频调用的接口，却连续做四次同步阻塞操作：`wb::load_accounts()`（磁盘读 + JSON 解析，见 `personal.rs:72-77`）、`wb::session_mode()`（读状态文件，`personal.rs:213-214`）、`wb::active_account_id()`（**再读一次同一状态文件**，`personal.rs:233-234`）、`store::list_all(&state.db)`（SQLite 查询）。同文件第 274 行已定义 `blocking()`（`spawn_blocking` 封装），其它 handler 如 `export_accounts_file`（第 204 行）都规范使用了它，唯独 `status()` 漏掉。后果：磁盘抖动或账号文件变大时，Tokio worker 线程被占住，并发请求一起排队放大延迟。
- 成因：把同步 IO 直接写进了 `async fn`，没有下沉到阻塞线程池。
- 修复建议：把整个 handler 体一次性移入 `blocking(move || { ... })`：

```rust
pub async fn status(State(state): State<Arc<AppState>>) -> Result<Json<Value>> {
    blocking(move || {
        let accounts = wb::load_accounts().unwrap_or_default();
        let public: Vec<Value> = accounts.iter().map(wb::sanitized_account).collect();
        let mode = wb::session_mode();
        let active_id = wb::active_account_id();
        let active = match active_id {
            Some(id) => accounts.iter()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(id.as_str()))
                .map(wb::sanitized_account),
            None => None,
        };
        let providers = store::list_all(&state.db).unwrap_or_default().len();
        Ok(Json(json!({
            "edition": "personal", "mode": mode, "guest": mode == "guest",
            "local_user": local_user(&state).username,
            "accounts_file": wb::accounts_file().display().to_string(),
            "accounts": public, "active_account": active, "provider_count": providers,
        })))
    }).await
}
```
- 配套：`blocking()` 要求闭包 `'static`，`&state` 需改为把 `Arc<AppState>` clone 进闭包（即 `let st = state.clone(); blocking(move || { ... &st ... }).await`）。这是本条改动的唯一注意点。

## 一般问题（Minor）

### [m-1] `git_diff` / `git_stage` 的用户路径未走 `safe_path` — 🟡 Minor
- 位置：`crates/octop-core/src/personal_workspace.rs:204-223`
- 问题：`read_file`/`write_file`/`delete`/`move_file` 等入口都用 `safe_path()` 做词法 + canonicalize 双重校验（第 39-71 行，连符号链接逃逸都堵了），但 `git_diff(path)` 与 `git_stage(paths)` 把用户传入的路径直接 `args.push(p)` 交给 git，没有校验。因为用了 `--` 分隔符 + 数组传参（无 shell），不构成命令注入；且 git 在 `current_dir=root` 下会拒绝仓库外路径，实际风险受限。缺口在于“同一模块内校验标准不一致”，一旦将来允许工作区多仓库或放宽 git 配置，就可能读到工作区外文件。
- 修复建议：push 前先校验，两处各加一行：

```rust
if let Some(p) = path {
    let _ = safe_path(&root, p)?;   // git_diff：新增
    args.push(p);
}
// git_stage：循环内
for p in paths {
    let _ = safe_path(&root, p)?;   // 新增
    args.push(p);
}
```

### [m-2] 命令拒绝清单用子串匹配，可绕过且会误伤 — 🟡 Minor
- 位置：`crates/octop-core/src/personal_ops.rs:106-129`、`crates/octop-core/src/personal_integrations.rs:207-218`
- 问题：`lower.contains(&d.to_ascii_lowercase())` 的朴素子串匹配。`rm -rf /` 可被 `rm -rf  /`（双空格）、`rm -rf / --no-preserve-root`、`rm -rf $HOME` 等变形绕过；反向也会误伤（帮助文本里出现 `format c:` 字样即被拦）。**降级理由**：个人版 core 明确“无执行引擎”（`fernet.rs`/`personal_ops.rs` 注释与 `rpc()` 第 108-120 行），清单只是决策/提示层，不构成可执行 RCE。
- 修复建议：短期在 UI/文档明确标注“此清单为提示层，非安全边界，不得作为沙箱依据”；长期改为 shell 词法归一化后匹配（按空白分词、合并连续空白、展开常见路径别名再比对），或引入成熟的命令策略库。不要仅靠增删字符串条目修补。

### [m-3] 同一状态文件在一次请求内被重复读取 — 🟡 Minor（性能）
- 位置：`crates/octop-core/src/personal.rs:213-243`（`session_mode()`、`active_account_id()` 各自调用 `read_state()`）；调用方 `routes_personal.rs:165,168`
- 问题：`status()` 一次调用里 `session_mode()` 与 `active_account_id()` 分别 `read_state()`，同一个 JSON 文件读两遍、解析两遍。单看很轻，但在 M-2 的高频轮询场景下会被放大。
- 修复建议：让 `read_state()` 返回可复用的值，调用方读一次分别取 `guest` 与 `account_id`；或在 core 提供 `session_snapshot() -> (String, Option<String>)` 一次读两个字段。

### [m-4] `local_user_middleware` 对匹配请求同步查库、缺失时还建库 — 🟡 Minor（性能）
- 位置：`crates/octop-api/src/routes_personal.rs:103-117`（中间件）、`64-98`（`local_user()`）
- 问题：对 `/api/preferences`、`/api/envs`、`/api/i18n`、`/api/settings` 前缀的每个请求，中间件都同步执行 `UserRepo::get_by_username`（SQLite 查询），首次还执行 `create`（写库）——跑在 async 线程上。
- 修复建议：在 `AppState` 初始化时解析一次 local user 并缓存（该身份按设计是固定无权限的），中间件只做一次 `clone()` 注入；或把 `local_user(&state)` 包进 `blocking()`。

### [m-5] 文档解析能力探测每次请求 spawn 多个外部进程 — 🟡 Minor（性能）
- 位置：`crates/octop-core/src/personal_retrieval.rs:162-198`（`parse_support()` → `command_exists()`）
- 问题：每次探测对 `pdftotext`/`antiword`/`libreoffice`/`soffice` 逐个 `Command::new("where"|"which")` 创建子进程（最多 4 次进程创建），同步阻塞。可执行文件列表是硬编码的，无注入风险，但开销纯属重复。
- 修复建议：用 `std::sync::OnceLock<Value>` 缓存探测结果（本机 PATH 在一次进程生命周期内不变），首次调用计算一次，后续直接返回克隆。

## 优化建议（Nit，可选）
- 超大文件职责过重：`routes_personal.rs` 2619 行、`personal.rs` 2013 行、`personal_market.rs` 1809 行、`personal_connectors.rs` 1696 行。建议按领域拆为 `routes_personal/{chat,experts,market,integrations,ops}.rs`，与 core 模块的划分对齐；此为可维护性建议，不影响本轮功能。
- `UPLOAD_LOCK` / `OAUTH_LOCK` / `OPS_LOCK` 用 `.unwrap_or_else(|e| e.into_inner())` 在锁中毒后带着脏状态继续写，本地工具场景影响低；如需更稳，可在中毒时返回 500 让上层重试。
- `personal.rs:162-187` 的 `status()` 里 `accounts_file()` 只用于返回展示路径，可并入 M-2 的闭包一并计算。

## 架构评估
- 模块边界：`octop-core`（纯逻辑 + 本地持久化）/ `octop-api`（路由 + 中间件）/ `octop-cli`（瘦客户端）三层清晰，依赖方向为 api → core，无循环依赖。
- 安全分层：鉴权层（agent_access / require_account）、加密层（Fernet + secrets_store）、路径层（safe_path / valid_id / safe_target）、护栏层（ops/integrations）齐备，且各有单测。
- 主要风险：唯一的系统性缺口是“loopback = 安全”这一假设没有在 CORS/Host 层兑现（M-1）；其余均为局部一致性或性能问题。
- 性能结构：core 侧 IO 多为同步文件读写，api 侧已普遍用 `spawn_blocking` 隔离，`status()` 与 `local_user_middleware` 是两处漏网；模式统一后即可消除主要阻塞源。

## 未发现明显问题的维度
- 注入类：SQL 全部走 SQLite 参数化；git/where/which 均为数组传参 + `--`，无 shell；模板无用户输入注入点。
- 敏感信息：粗筛无硬编码密钥命中；`secrets::redact_mapping` / `mask_secrets` 对已知密钥字段脱敏；token 在 `sanitized_account` 中不外泄。
- 加密误用：标准 Fernet（AES-128-CBC + HMAC-SHA256，Encrypt-then-MAC，常量时间比较），IV 每次 OS 随机生成；无明显自研加密。
- 反序列化：仅 JSON（`serde_json`），无 pickle/二进制反序列化风险。
- 路径穿越：uploads / workspace / backup / migration / market 五处均有专门校验函数与对应单测。

---

## 修复落地与验证（2026-12-16）

本轮按上述报告实际修复，并跑全量回归确认"功能正常、无新问题"。改动前已备份至 `/tmp/octop-fix-backup-20261216/`；`rust/` 未纳入 git，改动范围用备份逐文件 diff 核对，无越界修改。

### 已修复项

| 编号 | 位置 | 改动 | 对外行为 |
|---|---|---|---|
| M-1 | `octop-api/src/routes_personal.rs` `cors()` | 增加 Host 回环白名单（挡 DNS rebinding，`Host` 缺失的内部调用放行）+ Origin 白名单（只回显 `null`/`file://`/回环）；`origin.parse().unwrap()` 改为安全解析，畸形 Origin 不再 panic | Electron 壳来源照常放行；恶意网页/Host 被拒 |
| M-2 | 同文件 `status()` | 整个 handler 体移入 `blocking(move || …)`，`Arc<AppState>` 克隆进闭包满足 `'static`；闭包返回裸 `Json`（`blocking` 外层补 `Result`） | 响应字段不变，只是不再占用 Tokio worker |
| m-1 | `octop-core/src/personal_workspace.rs` `git_diff()`/`git_stage()` | push 参数前调用 `safe_path(&root, p)`，与其余文件 I/O 统一校验标准 | 合法工作区内路径不变；越界路径现在返回校验错误 |
| m-4 | `octop-api/src/routes_personal.rs` `local_user_middleware()` | 同步查库下沉到 `blocking()`，注入的 `User` 完全一致 | 不变 |
| m-5 | `octop-core/src/personal_retrieval.rs` `parse_support()` | 用 `OnceLock<Value>` 缓存探测结果，不再每次 spawn 最多 4 个子进程 | 不变（探测工具列表固定、PATH 进程内不变） |

### 未改项及理由
- **m-3**（状态文件一次请求读两次）：M-2 已把这两次读移入阻塞线程池，不再放大 async 延迟；新增 core 公共 API `session_snapshot()` 会扩大改动面，收益/风险不划算，暂不单独改。
- **m-2**（命令拒绝清单子串匹配）：个人版 core 无执行引擎，该清单仅为提示/决策层、非安全边界；改为词法归一化匹配属行为变更，本轮不动，维持报告原建议（文档标注 + 长期方案）。
- Nit 类（超大文件拆分、锁中毒策略、Nit 级 `accounts_file()` 并入闭包）均属可维护性建议，不影响本轮功能，未改。

### 验证结果（本机实测）
- `cargo check --workspace --offline` ✅（F 盘磁盘满，增量缓存写入失败属环境问题；已清理 `target/debug/incremental` 并将目标目录临时切至 C 盘）
- `cargo test --offline --workspace -- --test-threads=1` 全绿：core **159**、CLI **14**、api 集成 9 + 1、个人版集成 **2**（含新增 `cors_rejects_foreign_origin_and_host`）、core 集成 10/8/15；零 failed、零 panicked
- 新增回归测试 `tests/personal.rs::cors_rejects_foreign_origin_and_host`：4 个断言全过（可信 Origin 回显、`null` 回显、恶意 Origin 不回显、恶意 Host 403、无 Host 内部调用放行）
- 真实 API 冒烟（隔离 HOME，`octop-api --host 127.0.0.1 --port 51999`）：`health` 200；`status` 返回完整（脱敏正常、`local_user` 正常）；可信 Origin → ACAO + `vary`；恶意 Origin → 200 无 ACAO；恶意 Host → 403
- 前端 JS `node --check`：app.js + 3 个测试脚本全通过（本轮未改前端）
- 二进制：用 C 盘临时 target 下含全部修复的 debug 构建冒烟；测试进程已全部清理

### 结论
两个 Major（M-1 安全、M-2 性能）与三个低风险 Minor（m-1、m-4、m-5）已修复并有测试/冒烟背书；冻结数字（core 159 + CLI 14）复核一致。本轮未升版本号、未重打安装包——这些是独立决策；若需随版本交付，需另行升版打包。

---

## 第二轮审查（2026-12-16，FerriOcto 1.18 → 1.19 收口前）

两名审查工程师并行覆盖 Rust 后端（约 3.9 万行）与 Electron 主进程/前端/更新器，全部只读、结论带 `文件:行号`。合计 **0 Critical / 5 High / 7 Medium / 5 Low**。

### High（5）

| 编号 | 位置 | 漏洞 | 影响 | 修复方向 |
|---|---|---|---|---|
| H1 | `octop-api/src/routes_personal.rs:151-212` + `lib.rs:495` + `main.rs:141-152` | CORS Origin 把 `null`/`file://`/任意 `127.0.0.1:*`/`localhost:*` 当可信并回显，无 CSRF | 恶意网页/iframe sandbox opaque origin 可跨源读写全部 state-changing API（chat、uploads、workspace、backup） | Origin 必须与 Host 派生的 `http://{host}` 精确相等；非空且不匹配的非 GET 直接 403。注：`null`/`file://` 分支是上一轮 M-1 修复时引入，本轮回退 |
| H2 | `octop-api/src/routes_personal.rs:2651` + `personal_integrations.rs:75-80` | `integ_list` 绕过 `sanitize()` 直接回显 integrations.json 原始内容 | GET 明文泄漏 api_key/secret/token/password；叠加 H1 可被跨站读取 | 每个 domain 过 `sanitize(domain, settings)` 后组装，形状不变 |
| H3 | `octop-core/src/personal_skills.rs:991-1016`、`:1144-1164` | 技能 URL 导入只查 http(s) 前缀 + 后缀，无 host 白名单，ureq 跟随重定向 | SSRF：可打 `169.254.169.254` 云元数据、本机内部端口，响应部分回显 | 新建 `is_safe_external_url`：禁 IP 字面量/私网/环回，https 任意公网、http 限 GitHub 域，禁跟随重定向 |
| H4 | `octop-core/src/personal_integrations.rs:206-219` `probe()` | 任意 URL GET，无 host 校验 | 内网端口探测 | 复用 H3 的 URL 校验函数 |
| FE-H1 | `desktop-client/src/main.js:614` | 全局 `--no-sandbox` 抹掉渲染器沙箱（窗口虽 `sandbox:true`） | 渲染器一旦被攻破直接拿 OS 级权限 | 删除该 appendSwitch，保留 GPU 开关 |

### Medium（7）

| 编号 | 位置 | 漏洞 | 修复方向 |
|---|---|---|---|
| M5 | `personal_connectors.rs:985-997`、`:1259-1400` | 自定义 MCP URL 可指向内网，POST 任意 JSON-RPC | `valid_http_url` 复用安全 URL 校验 |
| M6 | `personal_connectors.rs:1487-1527` | `export_mcp` 导出 headers/env 凭据明文 | 导出时掩码疑似 key 与 Authorization/Cookie |
| M7 | `personal_integrations.rs:221-234`、`personal_ops.rs:106-157` | 命令黑名单用子串匹配，`rm\t-rf\t/` 绕过 | 按空白规范化后 token 子序列匹配（个人版暂无执行 sink，属决策层） |
| M8 | `personal_voice.rs:118-137`、`:199-214` | 语音 python 路径可指向任意可执行文件 | 文件名白名单 + 存在性校验 |
| FE-M1 | `main.js:369-371` 等 | `isLocalUrl` 用 `url.startsWith(backendUrl)`，`...:<port>.evil.com` 被当本地，放行导航/权限 | 改 `new URL()` 结构化比较 host/port/protocol |
| FE-M2 | `updater.js:405`、`:492-500` | sha256/size 校验是可选的，manifest 缺省即完全不校验完整性 | Release artifact 强制 64 位 hex sha256，缺失直接 throw |
| FE-M3 | `updater.js:545-579` | 下载无绝对大小上限，size=0 可灌满磁盘 | 累加 received，超 512MB 取消+销毁 |

### Low（5）

- `L9` `routes_personal.rs:1221-1240` `strip_thinking_tags` 重复扫描（可控）。
- `L10` router 无 `DefaultBodyLimit`（建议 100MB，注意前端图片 8MB×12）。
- `FE-L1` `updater.js:402` 文件名净化不处理 `..`/Windows 保留名。
- `FE-L2` `main.js:409/417` `openExternal` 放行 `workbuddy://` 与明文 http。
- `FE-L3` `personal-ui/index.html:3-9` 无 CSP（当前无远程脚本，配合 FE-M1 时缺第二道防线）。

### 已核实安全（勿重复报）

Zip Slip 四套解压均净化（plugins/backup/market/skills）；路径穿越有词法 + canonical + symlink 双重 containment（workspace/agent_files/uploads/knowledge）；SQL 全参数化，动态 SQL 仅拼硬编码白名单字段；fernet 常量时间 HMAC + 随机 IV、tokens HS256 白名单 + exp/iat/nbf、OAuth state 80bit 单次；默认绑 `127.0.0.1`；backup import 128MB/条目上限。

### 修复与验证

- **前端 FE 全部 7 项已修**（`main.js`/`updater.js`/`index.html`）：`node --check` main.js/updater.js OK；`update-integration.js` 25 项 OK、`update-unconfigured.js` 17 项 OK。CSP 加 `script-src 'self'` 后，原 4 处内联 `onerror=` 图标降级被拦（会出破图）——lead 在 `personal-ui/assets/app.js` 加捕获阶段全局 `error` 委托 + `data-fallback` 标记（logo/emoji）替代内联 handler，内联事件属性清零，`node --check` OK。
- **后端 M5-M8 已修**（`personal_connectors.rs`/`personal_ops.rs`/`personal_voice.rs`）：`cargo test --offline -p octop-core` → lib 191 passed（含 5 新测试）、auth 9、backend_paths 10、db_users 8、parity_vectors 15；`cargo check --offline -p octop-api` OK。
- 进行中：后端 H1-H4/M7(CORS+列表泄漏+SSRF+护栏)、QQ/微信渠道适配器、飞书/钉钉/企微私有 WS 协议调研。全部回来后跑全量回归并回填最终回显。
- **URL 校验收敛完成**：`personal_integrations.rs::is_safe_external_url` 成为外部公网校验唯一实现（https 任意公网 FQDN；http 仅 GitHub 三域或 `OCTOP_MCP_HTTP_ALLOW` env 白名单；拒环回/私网/IP 字面量/本地后缀），`personal_connectors.rs` 的重复 `safe_url`/`host_looks_public` 已删除并委托过去。`personal_adapters.rs::valid_http_url` 保留独立语义（本地服务配置，环回合法；只做结构化 scheme/authority 校验挡伪装），两套注释各自说明用途。`cargo test --offline -p octop-core` → **193 passed / 0 failed**。

### 第二轮修复验证汇总（2026-12-16）
- 0 Critical；5 High（H1 CORS/CSRF、H2 列表明文泄漏、H3 技能 SSRF、H4 probe SSRF、FE-H1 no-sandbox）+ 7 Medium + 5 Low **全部修复**。
- 后端 core **193 passed**；api 集成 4+3 passed；`cargo build --offline -p octop-api` OK。
- 前端 `node --check` main.js/updater.js/app.js OK；update-integration 25 项、update-unconfigured 17 项全 ok。
- H1 curl 五组实测：null origin 无 ACAO、同源正常、精确 origin 回显、跨源 PUT 403、OPTIONS 204。
- 此轮结论：本地单机定位本身不是漏洞，但 CORS 反射 + 列表接口绕过掩码是真实可利用链，已一并堵死。
