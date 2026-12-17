# Octop Rust 重构（`rust/`）

在原有 Python 工程旁新增的 Cargo workspace，迁移边界清晰、可做差分验证的核心基础设施、
用户业务层与鉴权/用户管理 HTTP API。Python 源码未改动；Rust 侧通过 `octop-core` 库、
`octop-rs` CLI 与 `octop-api` 服务暴露能力，并用 Python 原模块做行为对照。

> **当前交付：个人版桌面客户端（1.20.0）**
> `dist/OctopDesktop-Personal-Setup-1.20.0-win64.exe`。`octop-api` 已改为仅供本机个人使用的
> 回环 sidecar：无管理员登录/JWT/权限判断/管理页面；`/api/setup/*`、`/api/auth/*`、
> `/api/admin/*`、`/api/users/*`、`/api/user-groups/*`、`/api/providers/presets` 等路由与对应
> 源码、测试、界面元素已删除。个人版能力集中在 `/api/personal/*`：
> - `GET /api/personal/{status,accounts}`、`POST /api/personal/{login,logout}`：选择本机已登录的
>   WorkBuddy 账号，或 `{"guest":true}` 游客登录（游客禁用官方模型与积分）。
> - `GET /api/personal/{credits,official/models}`、`POST /api/personal/official/chat`：官方积分、
>   模型目录与流式调用（`/v2/chat/completions` SSE，聚合为 OpenAI 形状响应）。
> - `/api/personal/providers*` 与 `POST /api/personal/chat`：第三方 OpenAI 兼容模型的增改删、
>   拉取模型、连通性测试与实际调用（`model = "<provider>/<model>"`）。
> - `/api/preferences`、`/api/envs`、`/api/i18n/*`、`/api/settings/*` 等本地功能保留。
>
> 界面为 `desktop-client/personal-ui/`（由 `build-client.sh` 打包为 `resources/dashboard`），
> 不含任何管理员入口。下方目录与端点表描述的是 `octop-core` 库与早期迁移范围：
> 底层原语（users/roles/groups/invites/providers 等模块）仍作为库代码与差分测试保留，
> 但个人版路由不再引用它们。

## 目录

```
rust/
├── Cargo.toml                     # workspace: crates/octop-core, crates/octop-cli, crates/octop-api
├── crates/octop-core/
│   ├── assets/                    # en.json zh.json error_codes.json tz_names.txt permissions.json
│   │                              # migrations/*.sql（上游 SQLite 迁移，编译期 include_str!）
│   ├── src/lib.rs                 # OCTOP_VERSION = "1.0.3b12"
│   ├── src/config.rs              # ← octop/config.py
│   ├── src/auth/tokens.rs         # ← octop/infra/auth/tokens.py (PyJWT 兼容 HS256)
│   ├── src/auth/mfa.rs            # ← infra/auth/mfa/totp.py + recovery.py（base32/HMAC-SHA1、recovery codes）
│   ├── src/auth/mfa_service.rs    # ← infra/auth/mfa/service.py + reauth.py（挑战/reauth 编排）
│   ├── src/auth/agent_access.rs   # ← infra/auth/agent_access.py（路由归一、策略判定、agent token）
│   ├── src/auth/sso/              # ← infra/auth/sso/{pkce,redirect_after,public_base,crypto,discovery}.py
│   ├── src/auth/ldap/throttle.rs  # ← infra/auth/ldap/throttle.py（按 (标识,IP) + 按 IP 喷洒节流）
│   ├── src/crypto/fernet.rs       # ← octop/infra/crypto/fernet.py (Fernet)
│   ├── src/crypto/secrets_store.rs# ← SecretRepo + secrets 表 (SQLite, rusqlite bundled)
│   ├── src/secrets.rs             # ← octop/infra/utils/secret_fields.py
│   ├── src/envfile.rs             # ← octop/infra/utils/env_file.py + desktop.shell_owned_env_key
│   ├── src/utf8.rs                # ← octop/infra/utils/utf8_text.py
│   ├── src/frontmatter.rs         # ← octop/infra/utils/frontmatter.py
│   ├── src/locale.rs, url.rs, ulid.rs
│   ├── src/i18n.rs                # ← octop/i18n/loader.py
│   ├── src/errors.rs, errors_codes.rs  # ← octop/infra/errors.py (186 个 ErrorCode)
│   ├── src/pyjson.rs, pyio.rs     # Python json.dumps / 文本读写换行兼容层
│   ├── src/db.rs                  # ← octop/infra/db/pool.py + migrate.py（SQLite）
│   ├── src/db_migrations_gen.rs   # 迁移清单（生成物）
│   ├── src/users/
│   │   ├── identity.rs            # ← octop/infra/users/identity.py
│   │   ├── password.rs            # ← octop/infra/users/password.py (argon2id)
│   │   ├── email.rs               # ← octop/infra/users/email.py
│   │   ├── permissions.rs         # ← octop/infra/users/permissions.py（数据在 permissions.json）
│   │   ├── policies.rs            # ← octop/infra/users/resource_policy.py（读/写/规范化）
│   │   ├── repo.rs                # ← octop/infra/db/repos/users.py + audit.py
│   │   ├── manager.rs             # ← octop/infra/users/manager.py（本地账号、登录锁定、改密、审计）
│   │   ├── roles.rs               # ← repos/user_roles.py + manager 角色模板同步（策略/权限同步保护）
│   │   ├── profile_avatar.rs      # ← users/profile_avatar.py + repos/profile_avatars.py
│   │   ├── preferences.rs         # ← users/preferences.py（书签/模型/时区/侧边栏/引导）
│   │   ├── groups.rs              # ← users/groups.py + repos/{user_groups,user_group_members,resource_group_grants}.py
│   │   └── invites.rs             # ← users/invites.py + repos/invites.py
│   ├── src/providers/             # ← infra/agents/providers/*（flags/reasoning/presets/store/resolved/references/probe）
│   ├── src/setup.rs               # ← infra/setup/{password_file,wizard_tokens,completion}.py
│   └── tests/parity_vectors.rs    # 15 组行为向量测试
│       tests/db_users.rs          # 迁移/口令/邮箱/权限/用户管理测试（8 组）
│       tests/backend_paths.rs     # agent backend spec 路径约束测试（10 组）
│       tests/auth_units.rs        # SSO/LDAP 节流/agent_access 测试（9 组）
├── crates/octop-cli/src/main.rs   # octop-rs 子命令
├── crates/octop-api/              # axum HTTP 服务
│   ├── src/error.rs               # OctopError → JSON envelope（对齐 api/app.py 异常处理器）
│   ├── src/state.rs               # AppState: Database + OctopConfig + root + setup token store
│   ├── src/guard.rs               # JWT 中间件（对齐 api/middleware/jwt_auth.py）+ 权限守卫
│   ├── src/routes.rs              # /api/health、/api/auth/*、/api/users/*
│   ├── src/routes_mfa.rs          # /api/auth/mfa/* + /api/users/:id/mfa/reset
│   ├── src/routes_admin.rs        # GET /api/admin/audit-log
│   ├── src/routes_roles.rs        # 角色模板 + 用户/角色头像
│   ├── src/routes_groups.rs       # /api/user-groups/*（成员/权限摘要/头像）
│   ├── src/routes_invites.rs      # /api/users/invites/* + /api/auth/invite/*（限流 20 次/60s）
│   ├── src/routes_providers.rs    # /api/providers/* + /api/admin/providers/*（预设/解析/CRUD/可见性）
│   ├── src/routes_control.rs      # envs / i18n / settings 子集
│   ├── src/routes_preferences.rs  # GET/PATCH /api/preferences
│   ├── src/routes_setup.rs        # /api/setup/* 初始化向导核心
│   ├── src/routes_static.rs       # Dashboard SPA 静态托管 + 预压缩协商
│   ├── src/http_middleware.rs     # setup lockdown + CORS
│   ├── src/lib.rs, main.rs
│   └── tests/api.rs               # 12 组端到端 HTTP 测试（tower::ServiceExt）
│       tests/mfa.rs               # 3 组 MFA 流程测试
│       tests/roles.rs             # 8 组角色模板/头像测试
│       tests/groups_invites.rs    # 4 组用户组/邀请码测试
│       tests/providers.rs         # 3 组模型供应商/预设/可见性测试
│       tests/control.rs           # 4 组 envs/i18n/settings/preferences 测试
│       tests/setup.rs             # 4 组初始化向导测试
│       tests/static_site.rs       # 4 组 Dashboard 静态托管测试
├── desktop-client/                # Electron 桌面客户端壳（main.js + build-client.sh + 安装器脚本）
├── installer/                     # Inno Setup 6 安装器（octop.iss 服务端 / octop-client.iss 客户端）
└── parity/run_parity.py           # Python↔Rust 差分 harness（531 个用例）
```

## 构建

需要 Rust（cargo ≥1.80）与 C 链接器（Windows 下 MinGW）：

```bash
export PATH="/f/Langs/rust/bin:/f/Langs/mingw/mingw64/bin:$PATH"
cargo build --manifest-path rust/Cargo.toml --release --offline
# 产物: rust/target/release/octop-rs.exe, rust/target/release/octop-api.exe
```

首次构建（无缓存）去掉 `--offline`；依赖：serde/serde_json/serde_yaml 0.9/sha2/hmac/base64/aes/cbc/
getrandom/regex/rusqlite(bundled)/argon2/axum 0.8/tokio 1。

## 测试

```bash
# Rust 全部测试（parity 15 + db_users 8 + backend_paths 10 + auth_units 9 + api 12 + mfa 3
#                   + roles 8 + control 4 + setup 4 + static_site 4 + groups_invites 4
#                   + providers 3 = 84 组，另 core 库内 7 个单测）
cargo test --manifest-path rust/Cargo.toml --workspace --offline
# 静态检查
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets --offline

# Python 差分（需 Python 3.13+ 且装有 jwt cryptography pyyaml；argon2-cffi 可选用于交叉校验）
python rust/parity/run_parity.py
```

## 运行 API 服务

```bash
OCTOP_HOME=/tmp/octop-demo rust/target/release/octop-api.exe --db /tmp/octop-demo/octop.db \
  --dashboard-dir src/octop/dashboard
# 配置默认读取 $OCTOP_HOME/config.json（OCTOP_HOME 缺省为 ~/.octop），不存在时写入默认配置；
# 数据库默认 $OCTOP_HOME/octop.db（或 --db）；绑定地址优先 --host/--port，其次 OCTOP_BIND_HOST/OCTOP_PORT，再次配置 bind_host/port（默认 127.0.0.1:8088）。
# 启动时自动跑迁移到版本 28、seed 内置角色，并在 secrets 表 get_or_create("jwt") 生成 HS256 签名密钥；
# 无用户且 require_setup_password=true 时在 <OCTOP_HOME>/octop-login.txt 生成并打印 Setup password。
# 桌面客户端启动 sidecar 时固定注入 OCTOP_REQUIRE_SETUP_PASSWORD=0（与上游 desktop/src/main/supervisor/process-tree.ts
# 一致），即客户端版本没有「启动密码」门槛：/api/setup/status 返回 wizard_password_required=false，
# /api/setup/begin 直接签发向导令牌，initial-admin 不传 password 时生成随机口令并只以 JWT 入场。
# Dashboard 目录解析顺序：--dashboard-dir > OCTOP_DASHBOARD_DIR > <exe_dir>/dashboard > <OCTOP_HOME>/dashboard。
```

## 构建 Dashboard 与 Windows 安装程序

```bash
# 1) 构建前端（Node 22；OOM 时加 NODE_OPTIONS=--max-old-space-size=6144）
cd dashboard && npm ci && npm run build    # 产出 src/octop/dashboard（含 .br/.gz sidecar）

# 2) 构建 release 二进制
export PATH="/f/Langs/rust/bin:/f/Langs/mingw/mingw64/bin:$PATH"
cargo build --manifest-path rust/Cargo.toml --release --offline -p octop-api -p octop-cli

# 3) 编译服务端形态安装程序（Inno Setup 6，仅保留、非推荐交付）
"C:/Program Files (x86)/Inno Setup 6/ISCC.exe" rust/installer/octop.iss
# 产物: dist/OctopSetup-1.0.3-win64.exe（按用户安装到 %LOCALAPPDATA%\Programs\Octop，无需管理员）

# 4) 编译桌面客户端安装程序（推荐交付）
cd rust/desktop-client && npm install && node node_modules/electron/install.js   # electron 45.7.0
bash build-client.sh                       # 产出 dist/client/Octop-win-x64
cd ../.. && "C:/Program Files (x86)/Inno Setup 6/ISCC.exe" rust/installer/octop-client.iss
# 产物: dist/OctopDesktop-Setup-1.0.3-win64.exe（Electron 壳 + Rust sidecar + dashboard，无启动密码）
# 静默安装/卸载：/VERYSILENT /SUPPRESSMSGBOXES /NORESTART [/DIR=...]
# 冒烟：Octop.exe --smoke-test --no-tray（本机需 env -u ELECTRON_RUN_AS_NODE）
```

安装内容：`octop-api.exe`、`octop-rs.exe`、`dashboard\`、`start-octop.cmd`、`README.txt`；开始菜单/可选桌面快捷方式；
数据目录仍为 `%USERPROFILE%\.octop`（卸载保留）。迁移矩阵与未迁清单见 [`MIGRATION_STATUS.md`](MIGRATION_STATUS.md)。

已实现端点（与上游 `api/routers/health.py`、`auth.py`、`users.py` 对齐）：

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/health` | 公开，返回 `{ok, db, started_at}` |
| POST | `/api/auth/login` | 用户名或邮箱登录；已注册 MFA 时返回 `mfa_required`+`mfa_token`；失败计数/锁定 900s |
| GET | `/api/auth/me` | 当前用户 + 权限/角色/头像；2/3 TTL 后附带 `X-Octop-Access-Token` |
| PATCH | `/api/auth/me` | 修改 display_name/locale/avatar_icon |
| POST | `/api/auth/logout` | 204 + 审计 `auth.logout` |
| POST | `/api/auth/change-password` | 校验旧密码/策略，递增 password_version，响应头返回新令牌 |
| GET | `/api/users/permissions` | 权限目录（任意已登录用户） |
| GET/POST | `/api/users` | 列表 / 创建（需 `users` 权限） |
| GET/PATCH/DELETE | `/api/users/:id` | 详情/修改/删除（禁止删自己） |
| POST | `/api/users/:id/unlock-login` | 清除登录锁定 |
| POST | `/api/users/:id/reset-password` | 管理员重置口令 |
| POST | `/api/users/:id/mfa/reset` | 管理员重置用户 MFA（清 TOTP+恢复码，递增 mfa_version） |
| POST | `/api/auth/mfa/reauth` | 口令重认证，返回 300s reauth token |
| GET | `/api/auth/mfa/status` | 当前用户 MFA 注册状态 |
| POST | `/api/auth/mfa/verify` | 公开；用 mfa_token + totp/recovery 完成挑战，返回 access token |
| POST | `/api/auth/mfa/totp/begin` | 开始 TOTP 注册（需 reauth） |
| POST | `/api/auth/mfa/totp/confirm` | 确认 TOTP，返回恢复码与新令牌 |
| DELETE | `/api/auth/mfa/totp` | 关闭 TOTP |
| POST | `/api/auth/mfa/recovery/regenerate` | 重新生成恢复码 |
| GET | `/api/admin/audit-log` | 管理员审计查询（since/actor/action/limit 1-500） |
| GET/POST | `/api/users/roles` | 角色模板列表/创建（`user_role_id` 规则、策略规范化、审计） |
| PATCH/DELETE | `/api/users/roles/:id` | 修改（单事务同步已分配用户）/删除（内置不可删、被使用 409） |
| GET/POST/DELETE | `/api/users/roles/:id/avatar`、`/api/users/:id/avatar` | 头像读取/上传（≤5 MiB、图片嗅探）/删除 |
| GET/PUT | `/api/envs` | 全局 env 列表/保存（`~/.octop/env`；密文脱敏+哨兵回填；shell-owned 只读拒绝） |
| DELETE | `/api/envs/:key` | 删除 env 并同步进程环境 |
| GET | `/api/i18n/tools`、`/api/i18n/skills` | 免 JWT，按 `Accept-Language` 返回本地化标签 |
| GET | `/api/settings/timezone`、`/api/settings/upload`、`/api/settings/capabilities` | 时区/上传上限/移动端能力 |
| GET/PATCH | `/api/preferences` | 书签（≤12、URL 规范化去重）、首选模型、推理设置、IANA 时区、侧边栏布局、引导完成 |
| GET | `/api/user-groups/audience` | 共享受众计数（启用账号数 / 用户组数，任意登录用户） |
| GET/POST | `/api/user-groups` | 用户组列表（含成员、各资源可见性摘要）/创建（`user_group_id` 规则、重名 409） |
| PATCH/DELETE | `/api/user-groups/:id` | 改名/描述/启用/图标（不改头像）/删除（级联成员与组头像） |
| GET/PUT | `/api/user-groups/:id/members` | 成员列表/全量替换（去重、未知用户 404） |
| GET/POST/DELETE | `/api/user-groups/:id/avatar` | 组头像读取/上传（≤5 MiB、图片嗅探）/删除 |
| GET/POST | `/api/users/invites` | 邀请列表/创建（7 天默认、1-90 天、max_uses 1-2147483647、角色模板校验、审计） |
| PATCH / POST .../revoke | `/api/users/invites/:id`、`/api/users/invites/:id/revoke` | 启停邀请（耗尽不可再启用 409；非管理员不得邀请管理员角色） |
| GET | `/api/users/invites/:id/users` | 邀请注册用户分页（page/page_size 1-100） |
| POST | `/api/auth/invite/validate`、`/api/auth/invite/redeem` | 公开（免 JWT）：校验/兑换邀请码并创建账号签发 JWT；20 次/60s 限流 |
| GET | `/api/providers/presets`、`/api/providers/resolved`、`/api/providers` | 内置预设 / 已解析模型目录 / 供应商公开列表（密钥脱敏） |
| GET/PUT | `/api/providers/active-model` | 全局激活模型读写（需 `providers` 权限） |
| GET/POST | `/api/admin/providers` | 供应商列表/创建（密钥 Fernet 密封、`display_name`/`extra_json` 清洗、`PROVIDER_NAME_TAKEN` 409） |
| PATCH/DELETE | `/api/admin/providers/:id` | 修改（名称/启用/模型/备注/密钥/用途/流式用量）/删除（被引用 409 `PROVIDER_REFERENCED`，清理 grant 与 pin） |
| POST | `/api/admin/providers/:id/test`、`/api/admin/providers/fetch-models`、`/api/admin/providers/test-draft` | 连通性探测、OpenAI 兼容 `/models` 拉取、向导草稿探测 |
| GET/DELETE | `/api/admin/providers/magpie/discovery`、`/api/admin/providers/codex-oauth` | 本地 Magpie 发现、Codex OAuth 登出 |
| GET | `/api/setup/status`、`/api/setup/validate-token` | 初始化向导状态/令牌校验（免 JWT 与 lockdown） |
| POST | `/api/setup/begin`、`/api/setup/verify-password`、`/api/setup/initial-admin`、`/api/setup/finish` | 向导令牌（5 次/60s 限流）、创建首个管理员并签发 JWT、关闭向导 |
| GET | 任意非 `/api/*`、`/ws/*` 路径 | Dashboard SPA 托管：静态文件、`.br/.gz` 预压缩协商、缓存头、`assets/`/`monaco/` 缺失 404 |

资源策略字段：`workspace_root_dir`、`token_quota`、`max_agents`、`allowed_backend_types`、
`default_backend_type` 已在创建/修改用户时规范化、校验、落 `user_policies` 并写审计；
容器部署下设置 workspace root 返回 `WORKSPACE_ROOT_CONTAINER_UNSUPPORTED`。

中间件：`/api/*` 在库内无用户时除 health/setup 外返回 `503 {"setup_required":true}`；
配置 `cors_origins` 后按 allowlist 回 CORS 头并暴露 `X-Octop-Access-Token`。

## CLI 用法

```
octop-rs [--json] <command> ...
  version | --version
  config show|init|validate FILE|env-overrides
  token sign|decode|purpose
  fernet keygen|encrypt|decrypt|seal|open|encrypt-json|decrypt-json
  secret redact|merge|redact-config|merge-config|coalesce
  env parse|format
  frontmatter parse|is-agent-file
  locale normalize|resolve|request
  url normalize-nav RAW
  ulid | id short|cron
  i18n lookup|keys
  errors status|localized|envelope
  utf8 coerce|repair-skill
  password hash|verify|policy
  email normalize|validate
  permissions catalog|validate|expand|effective|can-assign
  db init --db PATH
  mfa totp-at --secret B32 --step N
  mfa base32-encode --hex H
```

`--json` 放在命令名之前，输出为 Python `json.dumps(..., ensure_ascii=False)` 风格（`, ` / `: `）。

## 兼容性说明

已验证字节级/行为一致：JWT 令牌（头/payload 序列化与签名）、Fernet 密文与解密、错误码表 186 条与默认 HTTP 状态、
i18n 模板格式化、env 文件解析/格式化、frontmatter 切分、locale 解析、ULID/短 ID 格式、config 默认文件内容与校验错误消息、
SQLite 迁移到版本 28 与内置角色种子、权限目录/展开/生效/可授予校验、口令策略与 argon2id 交叉校验、邮箱规范化、
用户创建/登录锁定/改密/删除及审计、HTTP 错误 envelope 与状态码、SSO 纯函数（PKCE、redirect_after、strict origin、discovery 缓存、`sso_fernet` 密钥）、
agent_access（routed_path/策略/agent token 签发）、LDAP 绑定节流（含 IP 喷洒与窗口重置）。

已知边界/偏差：
- 未迁移：`octop/api` 其余路由（chat、agents、gateway、connectors、cron、memory、themes、voice/media-generation 等）与
  `octop/infra` 的 agents/gateway/connectors/knowledge/skills 等业务域，完整清单与体量见 [`MIGRATION_STATUS.md`](MIGRATION_STATUS.md)。
  前端 dashboard 已可构建并由 `octop-api` 静态托管（`--dashboard-dir` / `OCTOP_DASHBOARD_DIR` / `<exe_dir>/dashboard`），但多数后端 API 尚未迁移。
  API 仅用 SQLite；PostgreSQL 仅保留配置解析（`octop-api` 显式报错拒绝）。
- `PATCH /api/preferences` 的 `preferred_model`：已与 Python 对齐（`providers::store::is_model_ref_usable` + `groups::model_ref_allowed`），无效或未授权的引用返回 400 `SLASH_BAD_ARGS` / `RESOURCE_NOT_ALLOWED`。
- setup 向导：核心流程已迁；`/setup/presets`、`/setup/test-provider`、`/setup/test-database`、`/setup/database` 与 `finish` 的 `provider_draft`（需要 provider 持久化）未迁，带 provider draft 的 finish 返回 501。
- Dashboard 主题：仅托管构建产物目录，未迁移 `infra/themes.py` 自定义主题覆盖与 `sw.js` 重置脚本。
- MFA 仅 TOTP + 恢复码；WebAuthn/passkey 注册与登录（`webauthn.py` 336 行，需 CBOR/COSE 解析与 challenge 仓储）未迁移。
- 用户模型仅本地账号（`auth_source=local`）；LDAP/OIDC 登录路由未迁移。
- LDAP 仅迁移了内存节流器（`ldap/throttle.rs`）；`ldap/{config,client,service}.py` 需 TLS/网络与连接池，未迁移。
- SSO 仅迁移纯函数与缓存（PKCE/redirect_after/public_base/crypto/discovery）；`sso/service.py`、`sso/providers/*`、`id_token.py` 依赖 HTTP 往返与 RS256/ES256 JWKS 校验，未迁移。
- 中间件实现了 setup lockdown + CORS。上游 `app.py` 只安装 CORS/JWT/setup_lockdown/bridge_proxy，无全局限流、无 TrustedHost 中间件；限流仅业务级（setup wizard 5 次/60s、invite validate/redeem 20 次/60s 已迁移；SSO/LDAP 等其余业务限流随对应路由未迁）。CORS 为 allowlist 手工实现（未用 tower-http）。
- workspace_root_dir：已移植 `host_dirs.py` 的 POSIX deny-list（`/proc /sys /dev /etc /root`，home 豁免、`/private` 剥离）、`~` 展开、`as_posix()` 输出、显式 `OCTOP_IN_CONTAINER` 关闭值与 `/.dockerenv` 检测（unix）；agent backend spec 路径约束已移植到 `users/policies.rs`（`is_host_filesystem_root`、`iter_local_backend_root_dirs`、`assert_safe_host_path`、`assert_backend_within_user_root`、`raise_if_backend_outside_user_root`、`clamp_backend_to_workspace_root`、`resolve_workspace_host_path`、`persisted_workspace_within_root`、`raise_if_workspace_dir_outside_user_root`、`apply_workspace_root_to_config`），由 `tests/backend_paths.rs` 覆盖。
- JWT `sub` 非整数：Python 抛 `ValueError`（未封装，穿透为 500），Rust 映射为 `InvalidToken`（401）——有意选择更安全的行为，非遗漏；由 `jwt_non_integer_sub_is_invalid_not_a_panic` 锁定。
- YAML 其余 1.1 特性（如 sexagesimal 数字 `12:30`）仍按 1.2 解析；布尔字面量 `yes/no/on/off` 已由 `frontmatter.rs::yaml_11_bools` 对齐（引号内不变），差分严格比对。
- UTF-8 修复：已用 27 个无效序列（截断/overlong/surrogate/超范围/游离续字节/已知修复）对照 Python `coerce_utf8_text_bytes`，`from_utf8_lossy` 的 U+FFFD 个数与 CPython `replace` 一致，差分严格比对。
- 时间/随机：ULID 同毫秒单调递增与 Python 实现同构，但随机源不同，仅格式与单调性可断言。
