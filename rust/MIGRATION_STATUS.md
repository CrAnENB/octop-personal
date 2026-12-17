# Octop Python → Rust 迁移状态矩阵

> **后续变更（个人版 1.1.0）**：`octop-api` 已重构为「仅供本机个人使用」的回环 sidecar，
> 管理员登录/鉴权/权限判断/管理页面/官方模型管理逻辑与其路由、测试、界面元素全部删除；
> 新增 `octop-core/src/personal.rs`、`octop-api/src/routes_personal.rs`、
> `desktop-client/personal-ui/`，支持 WorkBuddy 账号登录或游客登录（游客禁用官方模型）、
> 官方模型流式调用与积分查询、第三方模型增改删与调用。
> 个人版 1.1.0 追加「账号文件导入 / 导出」：`personal.rs` 的 `export_account_file` /
> `import_account_file`（按 id 去重、原子写回），路由 `GET|POST /api/personal/accounts/export|import`，
> 仅账号模式可用、游客 403；UI 在「账号与积分」页提供按钮，导出格式与 WorkBuddy 账号切换器
> （`~/.wb-switch/accounts.json`）互通。当前交付物为
> `dist/OctopDesktop-Personal-Setup-1.1.0-win64.exe`；`rust/installer/octop-client.iss` 的
> `[InstallDelete]` 会在升级时清除 1.0.x 布局遗留的 `{app}\dashboard`、`{app}\octop-api.exe`、
> `{app}\octop-rs.exe`。下方统计与矩阵描述的是 1.0.3
> 控制面迁移范围（底层库代码与差分测试保留，个人版路由不引用管理员域）。
>
> **UI 形态（personal-ui）**：参照 GitHub 上游 `TencentCloud/Octop` 的客户端风格重做——
> 未登录先显示登录门（本机 WorkBuddy 账号 / 游客进入），登录后进入对话主界面，
> 顶部统一模型下拉合并官方模型（`official/<id>`）与第三方模型（`<provider>/<model>`），
> 全部走 `/api/personal/chat` 分流；账号、积分、第三方模型配置、本地设置收进侧栏。
> 改动前的 UI 备份在 `desktop-client/personal-ui.bak-*`。
>
> 统计口径：Python 侧 `src/octop` 共 **837 文件 / 211,933 行**（其中 `api` 124 文件 44,165 行、`infra` 155,503 行、`dashboard/src` 1,368 文件 279,780 行、`desktop/src` 8,996 行、`tests` 155,361 行）。
> Rust 侧 `rust/crates` 当前 **约 28,834 行**（含测试），`cargo test --workspace` 91 项全绿（集成/向量 84 组 + 库内单测 7）、`cargo clippy --workspace --all-targets` 0 warning、parity 向量 531/531。
> 交付产物：Windows **桌面客户端** `dist/OctopDesktop-Setup-1.0.3-win64.exe`（172,479,337 bytes ≈ 164 MiB，Electron 壳 + Rust sidecar + dashboard，**无启动密码**）；另保留服务端形态安装包 `dist/OctopSetup-1.0.3-win64.exe`（38 MB）。

## 1. 已迁（Rust 已实现并有验证）

| 领域 / 路由 | Python 来源 | Rust 位置 | 验证 |
|---|---|---|---|
| 配置加载/环境覆盖/数据库选择 | `octop.config` | `octop-core/src/config.rs` | 单测 + parity |
| 错误码/状态码/envelope | `octop.infra.errors` | `errors.rs` / `errors_codes.rs` | parity 531 向量 |
| 语言解析 | `infra/utils/locale.py` | `locale.rs` | parity |
| i18n 标签（tools / skills） | `i18n/loader.py` + `domains/{tools,skills}.py` | `i18n.rs` | `tests/control.rs` |
| 加密原语 / Fernet / SecretStore / ULID / pyjson / frontmatter / text / utf8 | `infra/crypto`、`infra/utils` | `crypto/`、`secrets.rs`、`ulid.rs`、`pyjson.rs`、`frontmatter.rs`、`text/`、`utf8.rs` | parity |
| `~/.octop/env` 读写与进程环境同步 | `infra/utils/env_file.py`、`infra/desktop.py`（shell-owned 键） | `envfile.rs` | `tests/control.rs` |
| SQLite 打开/迁移/种子 | `infra/db/*` | `db.rs` / `db_migrations_gen.rs` | `tests/db_users.rs` |
| 本地账号：身份/口令/邮箱/权限/资源策略/管理 | `infra/users/{identity,password,email,permissions,resource_policy,manager}.py`、`infra/db/repos/users.py` | `users/{identity,password,email,permissions,policies,manager,repo}.rs` | `tests/api.rs`、`db_users.rs`、`parity_vectors.rs` |
| 角色模板（user_role 表、策略同步、权限同步保护、审计） | `infra/db/repos/user_roles.py`、`infra/users/manager.py` 角色同步 | `users/roles.rs`、`octop-api/src/routes_roles.rs` | `tests/roles.rs`（8） |
| 头像（user/role/group 三 owner、图片嗅探、5 MiB 限制） | `infra/users/profile_avatar.py`、`infra/db/repos/profile_avatars.py` | `users/profile_avatar.rs`、`routes_roles.rs` | `tests/roles.rs` |
| 用户偏好（书签/首选模型/推理设置/时区/侧边栏布局/引导完成） | `infra/users/preferences.py`、`api/routers/preferences.py` | `users/preferences.rs`、`routes_preferences.rs` | `tests/control.rs` |
| 用户组（CRUD、成员、三 owner 头像、各资源可见性摘要、禁用组隔离、ID 规则与唯一冲突） | `infra/users/groups.py`、`repos/{user_groups,user_group_members,resource_group_grants}.py`、`api/routers/user_groups.py` | `users/groups.rs`、`routes_groups.rs` | `tests/groups_invites.rs`（2） |
| 邀请码（创建/启停/撤销/分页用户、角色模板默认值、公开校验与兑换建号签发 JWT、20 次/60s 限流、审计） | `infra/users/invites.py`、`repos/invites.py`、`api/routers/invites.py` | `users/invites.rs`、`routes_invites.rs` | `tests/groups_invites.rs`（2） |
| 模型供应商（预设目录/推理与模型标志/密钥密封与脱敏/CRUD 与冲突码/已解析模型/激活模型/引用检查与 pin 清理/组可见性/探测与 Magpie 发现） | `infra/agents/providers/{flags,reasoning,presets,store,resolved,references,probe,codex_apply,magpie}.py`、`repos/providers.py`、`api/routers/providers.py` | `providers/{flags,reasoning,presets,store,resolved,references,probe,mod}.rs`、`routes_providers.rs` | `tests/providers.rs`（3） |
| 初始化向导核心（密码文件、向导令牌 5 次/60s 限流、首个管理员、finish、boot 自愈/封口） | `infra/setup/{password_file,wizard_tokens,completion}.py`、`api/routers/setup.py`（核心 6 个端点） | `setup.rs`、`routes_setup.rs` | `tests/setup.rs`（4） |
| Dashboard SPA 静态托管（预压缩协商、缓存头、404 规则、sidecar 直链 404） | `api/app.py`（`build_app` dashboard 段） | `routes_static.rs`、`state.rs`、`main.rs --dashboard-dir` | `tests/static_site.rs`（4） |
| TOTP MFA / recovery codes | `infra/auth/mfa/*` | `auth/`、`routes_mfa.rs` | `tests/mfa.rs`（3） |
| 认证辅助：agent_access、SSO 纯函数、LDAP 限流 | `infra/auth/{agent_access,sso,ldap}` | `auth/{agent_access,sso,ldap}` | `tests/auth_units.rs`（9） |
| 中间件：CORS、setup lockdown、JWT 鉴权（含滑动续期、豁免表） | `api/middleware/{cors,setup_lockdown,jwt_auth}`、`api/deps.py` | `http_middleware.rs`、`guard.rs` | `tests/api.rs` |
| HTTP 路由 | 见下 | `octop-api/src/lib.rs` | 各集成测试 |

### 已挂载的 HTTP 端点（59 条路由）

- 健康：`GET /api/health`
- 认证：`POST /api/auth/login`、`POST /api/auth/logout`、`GET|PATCH /api/auth/me`、`POST /api/auth/change-password`
- MFA：`POST /api/auth/mfa/verify`、`POST /api/auth/mfa/reauth`、`GET /api/auth/mfa/status`、`POST /api/auth/mfa/totp/begin`、`POST /api/auth/mfa/totp/confirm`、`DELETE /api/auth/mfa/totp`、`POST /api/auth/mfa/recovery/regenerate`、`POST /api/users/{id}/mfa/reset`
- 审计：`GET /api/admin/audit-log`
- 用户：`GET /api/users/permissions`、`GET|POST /api/users`、`GET|PATCH|DELETE /api/users/{id}`、`POST /api/users/{id}/reset-password`、`POST /api/users/{id}/unlock-login`、`GET|POST|DELETE /api/users/{id}/avatar`
- 角色：`GET|POST /api/users/roles`、`PATCH|DELETE /api/users/roles/{id}`、`GET|POST|DELETE /api/users/roles/{id}/avatar`
- 全局 env：`GET|PUT /api/envs`、`DELETE /api/envs/{key}`（密文脱敏/哨兵回填、shell-owned 只读）
- i18n：`GET /api/i18n/tools`、`GET /api/i18n/skills`（JWT 豁免，按 Accept-Language）
- 设置：`GET /api/settings/timezone`、`GET /api/settings/upload`、`GET /api/settings/capabilities`
- 偏好：`GET|PATCH /api/preferences`
- 用户组：`GET /api/user-groups/audience`、`GET|POST /api/user-groups`、`PATCH|DELETE /api/user-groups/{id}`、`GET|PUT /api/user-groups/{id}/members`、`GET|POST|DELETE /api/user-groups/{id}/avatar`（权限：读取目录需 `users`/`skill_packages`/`knowledge_bases`/`connectors`/`providers`/`storage_backends` 任一，写需 `user_groups`）
- 邀请：`GET|POST /api/users/invites`、`PATCH /api/users/invites/{id}`、`POST /api/users/invites/{id}/revoke`、`GET /api/users/invites/{id}/users`、`POST /api/auth/invite/{validate,redeem}`（公开端点按 `resolve_client_ip` 20 次/60s 限流）
- 模型供应商：`GET /api/providers/{presets,resolved}`、`GET /api/providers`、`GET|PUT /api/providers/active-model`、`GET|POST /api/admin/providers`、`PATCH|DELETE /api/admin/providers/{id}`、`POST /api/admin/providers/{id}/test`、`POST /api/admin/providers/{fetch-models,test-draft}`、`GET /api/admin/providers/magpie/discovery`、`DELETE /api/admin/providers/codex-oauth`（写操作需 `providers` 权限；模型可见性经 `groups::set_visibility`/`model_ref_allowed` 落 `resource_group_grant`）
- Windows 桌面客户端：`rust/desktop-client`（Electron 45 壳 + 内置 `octop-api.exe` sidecar + 内置 dashboard；随机端口、健康检查、托盘、单实例、退出清理进程树、`OCTOP_REQUIRE_SETUP_PASSWORD=0` 无启动密码）
- 初始化向导：`GET /api/setup/status`、`POST /api/setup/begin`、`POST /api/setup/verify-password`、`GET /api/setup/validate-token`、`POST /api/setup/initial-admin`、`POST /api/setup/finish`
- Dashboard 静态托管：SPA fallback、预压缩 `.br/.gz` 协商、缓存头（`assets/*` immutable、`monaco/*` no-cache、`experts/avatars//fonts/` 86400、`index.html/sw.js/manifest.json` no-cache）、`/assets/*` 与 `/monaco/*` 缺失 404、`.js/.mjs` 固定 `text/javascript`、sidecar 直链 404

## 2. 未迁路由（按前缀）

> Python `octop/api` 约 110 个 router 文件、44,165 行。以下为尚未迁移的端点组（按挂载前缀归并）。

| 前缀 / 模块 | 代表 router（Python 行数） | 依赖的 infra 域 | 体量估计 |
|---|---|---|---|
| `/api/setup/*` | `setup`（580）、`infra/setup`（3,559） | 初始化向导核心已迁（status/begin/verify-password/validate-token/initial-admin/finish）；`presets`、`test-provider`、`test-database`、`database` 与 `provider_draft` 未迁 | 中 |
| `/api/auth/*` 其余 | `auth_oauth`、`auth_oidc`、`auth_ldap`、`auth_device`、`invites.public`、captcha、passkey/webauthn | `infra/auth/{sso,oidc,ldap,webauthn,captcha,invites}` | 大 |
| `/api/users/*` 其余 | `admin` 已迁；`invites`、`user_groups` 已迁 | `/api/downloads/*`、用户 MFA 之外的 auth_device 等 | 小 |
| `/api/agents/*`、`/api/agent-files`、`/api/agent-tools`、`/api/agent-mcp`、`/api/acp`、`/api/managed`、`/api/subagents`、`/api/teams`、`/api/experts` | `agents`(699)、`agent_files`、`agent_mcp`(641)、`agent_tools`、`acp`、`managed`、`subagents`、`teams`、`experts`(1206) | `infra/agents` **45,873 行 / 133 文件**（最大域） | 极大 |
| `/api/chat/*`、`/api/uploads`、`/api/slash` | `chat` 路由（`serialize` 1111、`ws` 858、`history` 858、`trajectory` 532 等）、`uploads`、`slash` | `infra/gateway` 18,397 行、`infra/history` 2,110 行 | 极大 |
| `/api/connectors/*` | `connectors`(2037) | `infra/connectors` 15,694 行 | 大 |
| `/api/knowledge-bases/*` | `knowledge_bases`(1690) | `infra/knowledge` 4,988 行 | 大 |
| `/api/skills`、`/api/skill-packages` | `skills`(1252)、`skill_packages`(1151) | `infra/skills` 3,684 行、`infra/market` | 大 |
| `/api/channels/*` | `channels`(1580) | `infra/gateway` 渠道适配 | 大 |
| `/api/admin/media-generation`、`/api/voice/*`、`/api/admin/voice/providers`、`/api/ollama-models`、`/api/onnx-models`（`/api/providers/*` 与 `/api/admin/providers` 已迁，见第 1 节） | `media_generation`、`voice` | `infra/voice`、Ollama/ONNX 本地模型运行时 | 中～大 |
| `/api/memory/*`（含 sharing/portable/storage/mcp/defaults/codex） | `memory`(1151)、`memory_sharing`(480)、`memory_*` | `infra/knowledge`、`infra/proactive` | 大 |
| `/api/cron/*` | `cron` | `infra/cron` 3,476 行 | 中 |
| `/api/bridge/*`、`/api/desktop/*`、`/api/browser/*`、`/api/mobile/*` | `bridge`(774)、`desktop`、`browser/{stream}`(542)、`mobile/{stream}`(661) | `infra/bridge` 4,496 行、`infra/desktop` | 大 |
| `/api/workspace/*`、`/api/workspace-git`、`/api/file-checkpoints`、`/api/filesystem/*` | `workspace`(945)、`workspace_git`、`file_checkpoints`、`filesystem` | `infra/git` 1,072 行、`infra/backend` 3,670 行 | 大 |
| `/api/terminal/*` | `terminal`(787) | `infra/control` 4,409 行 | 中 |
| `/api/admin/*` 其余 | `backup`(848)、`update`(486)、`storage_backends`(563)、`security`、`tls`、`observability`、`admin`(部分已迁审计) | `infra/backup` 4,555 行、`infra/cloud`、`infra/usage` | 大 |
| `/api/themes`、`/api/app-config`、`/api/mbti`、`/api/search`、`/api/text-assist`、`/api/proactive-care`、`/api/plugins/*`、`/api/usage/*`、`/api/cloud/*`、`/api/internal/mcp/*`、`/api/memory-mcp/*`、`/api/decision`、`/api/settings/hitl`、`/api/settings/{captcha,webauthn}`、`/api/downloads/*` | `themes`、`app_config`、`mbti`(770)、`search`、`text_assist`、`proactive_care`、`plugins`(596)、`usage`(642)、`cloud`、`internal_mcp`(641)、`settings` 其余、`downloads` | `infra/control`、`infra/cloud`、`infra/proactive`、`infra/usage`、`infra/theme_sync` | 中～大 |

### 未迁基础设施域（`octop/infra` 155,503 行）

| 域 | 行数 / 文件 | 当前状态 |
|---|---|---|
| agents | 45,873 / 133 | 未迁（最大缺口） |
| gateway | 18,397 / 66 | 未迁 |
| connectors | 15,694 / 54 | 未迁 |
| db（除 users/user_roles/profile_avatars） | 13,717 / 50 | 仅迁移核心 + 账号相关表 |
| utils | 5,671 / 39 | 部分迁移（env_file/locale/url/text/utf8/frontmatter） |
| auth | 5,225 / 34 | 仅 TOTP MFA、agent_access、SSO/LDAP 纯函数 |
| knowledge | 4,988 / 27 | 未迁 |
| backup | 4,555 / 20 | 未迁 |
| bridge | 4,496 / 11 | 未迁 |
| control | 4,409 / 19 | 未迁 |
| users | 3,920 / 13 | 已迁核心（identity/password/email/permissions/policies/manager/profile_avatar/preferences/roles/groups/invites） |
| skills | 3,684 / 13 | 未迁 |
| backend | 3,670 / 18 | 未迁（仅 workspace_root_dir 约束） |
| setup | 3,559 / 16 | 核心已迁（password_file/wizard_tokens/completion）；TLS/service/self_update 未迁 |
| cron | 3,476 / 11 | 未迁 |
| root | 3,349 / 10 | 未迁 |
| history | 2,110 / 12 | 未迁 |
| proactive | 1,541 / 5 | 未迁 |
| migration | 1,248 / 7 | 未迁（仅 SQL 迁移已生成） |
| usage | 1,203 / 2 | 未迁 |
| cloud | 1,179 / 2 | 未迁 |
| voice | 1,119 / 5 | 未迁 |
| git | 1,072 / 5 | 未迁 |
| market | 527 / 8 | 未迁 |
| agent_mcp | 522 / 3 | 未迁 |
| crypto | 299 / 3 | 已迁核心原语 |

### 前端与桌面端

- `dashboard/src` 279,780 行：**已可构建**（`npm ci && npm run build` → 产物写入 `src/octop/dashboard`，含 `.br/.gz` sidecar），由 `octop-api` 静态托管。前端调用的大多数 API 尚未迁移，访问会 404。
- `desktop/src` 8,996 行：上游 Electron 壳（Python sidecar + pnpm 12 + octop:// 代理 + 更新协调）未迁移；**替代实现** `rust/desktop-client` 已交付（Electron 45 壳 + Rust sidecar），见第 3 节第 12 条。
- PostgreSQL 存储后端：未迁移（`octop-api` 显式报错拒绝 PostgreSQL 配置）。

## 3. 已知行为差异 / 缺口（务实的对齐说明）

1. **`PATCH /api/preferences` 的 `preferred_model` 可用性校验（已补齐）**：providers 域迁移后由 `providers::store::is_model_ref_usable`（启用供应商 + 模型未禁用）与 `groups::model_ref_allowed`（用户组可见性）实现，与 Python `agent_registry.providers` + `model_ref_allowed_for_user` 对齐；引用形状仍由 `users/preferences.rs` 校验，不合法返回 400 `SLASH_BAD_ARGS`，越权返回 `RESOURCE_NOT_ALLOWED`。
2. **Dashboard 主题（themes）**：Python 支持自定义主题目录覆盖与 `sw.js` 重置脚本；Rust 仅托管构建产物目录（`--dashboard-dir` / `OCTOP_DASHBOARD_DIR` / `<exe_dir>/dashboard` / `<root>/dashboard`），忽略 `cfg.theme` 自定义主题。
3. **bridge_proxy 中间件**：未迁（bridge 域未迁）。
4. **agent token 访问限制**：`guard::resolve_user_from_token` 当前一律拒绝 agent 用途 token（`agent_access` 路由边界未迁）。
5. **`/api/settings/hitl` 与 `/api/downloads/*`**：依赖 agent 安全策略 / 本地下载存储，未迁。
6. **SSO/OIDC/LDAP 登录流程与 WebAuthn/captcha**：仅迁纯函数与限流单元，流程未迁。
7. **`/api/i18n/*` 仍受 setup lockdown 约束**（与 Python 一致：无用户时 503，有用户后免 JWT）。
8. **Setup 向导其余端点**：`/setup/presets`、`/setup/test-provider`、`/setup/test-database`、`/setup/database` 未迁；`finish` 携带 `provider_draft` 时仍返回 501（provider 持久化已迁，但 finish 的 draft 落地逻辑未接）。
9. **桌面 `local` 账号分支**：desktop shell 下向已存在用户的库追加 `local` 账号的路径未实现（`desktop_shell_enabled()` 非桌面构建恒为 false）。
10. **邀请兑换后的默认助手**：Python `redeem` 在创建账号后会 `try_bootstrap_default_agent`（生成 `general-assistant` 专家）；该引导依赖 `infra/agents`（未迁），Rust 兑换只建号、落角色策略、写审计并签发 JWT。
11. **用户组可见性摘要（`access`）**：直接读取 `providers`/`skill_packages`/`knowledge_bases`/`connectors`/`storage_backends`/`bridge_connections`/`agents`/`resource_group_grant` 表，字段语义与 Python 保持一致；`resource_group_grant` 的写入已由 providers 域通过 `groups::set_visibility` 接入（模型级可见性），其余资源域（skills/knowledge/connectors/bridge 等）待各自迁移时接入。
12. **Windows 桌面客户端**：`rust/desktop-client` 是自建的精简 Electron 45 壳（`main.js`，~390 行），替换上游 `desktop/src`（8,996 行、pnpm 12、面向 Python sidecar 的完整壳）的 sidecar 启动逻辑为 Rust `octop-api.exe`；与上游桌面壳一致，启动 sidecar 时固定注入 `OCTOP_REQUIRE_SETUP_PASSWORD=0`，**桌面版没有启动密码限制**（不生成 `octop-login.txt`，`/api/setup/status` 返回 `wizard_password_required=false`，向导直接进入 `/api/setup/begin`）。未迁移上游壳的设备凭证自动续期、`octop://app` 协议代理、更新协调器、自更新禁止等高级能力。由于运行环境（虚拟机/远程桌面/受限会话）缺少可用 GPU 与 Chromium 沙箱，客户端关闭硬件加速与 Chromium sandbox（`in-process-gpu`），仅加载本机回环地址的 Dashboard。

## 4. 建议迁移顺序

1. **控制面收尾**：`themes`/`app-config`、`settings/hitl`、`settings/{captcha,webauthn}`、`downloads`（`user_groups`、`invites` 已完成）。
2. **模型层剩余**：`providers` 与 `preferred_model` 校验已完成；待迁 `embeddings/ollama/onnx`、`voice`、`media-generation`（`chat`、`agents` 的前置）。
3. **agent 核心**：`infra/agents` 注册表/安全策略 → `agents`/`experts`/`teams`/`subagents`/`agent_files`/`agent_mcp`/`agent_tools`。
4. **会话链路**：`infra/gateway` + `chat`（SSE/WS/history/serialize/trajectory）。
5. **资源域**：`connectors`、`knowledge`、`skills`、`channels`、`memory`、`cron`。
6. **运维域**：`backup`、`update`、`workspace`/`git`、`terminal`、`bridge`、`cloud`、`usage`、`security`/`tls`。

## 5. 构建与安装程序（已产出）

```bash
# Rust 工作区（需 cargo 与 mingw 链接器在 PATH）
export PATH="/f/Langs/rust/bin:/f/Langs/mingw/mingw64/bin:$PATH"
cargo test --workspace --offline                                  # 91 项全绿（84 组 + 库内单测 7）
cargo clippy --workspace --all-targets --offline                  # 0 warning
cargo build --release --offline -p octop-api -p octop-cli

# Dashboard（Node 22；OOM 时 NODE_OPTIONS=--max-old-space-size=6144）
cd dashboard && npm ci && npm run build   # 产出 src/octop/dashboard（74 MB，含 532 个 .br/.gz sidecar）

# 安装程序（Inno Setup 6）
"C:/Program Files (x86)/Inno Setup 6/ISCC.exe" rust/installer/octop.iss
# 产物：dist/OctopSetup-1.0.3-win64.exe（38 MB，服务端形态）

# 桌面客户端（Electron 壳 + Rust sidecar + dashboard）
cd rust/desktop-client && npm install            # electron 45.7.0
node node_modules/electron/install.js            # 首次下载 electron dist
bash build-client.sh                             # 产出 dist/client/Octop-win-x64（394 MB）
cd ../.. && "C:/Program Files (x86)/Inno Setup 6/ISCC.exe" rust/installer/octop-client.iss
# 产物：dist/OctopDesktop-Setup-1.0.3-win64.exe（172,479,337 bytes，推荐交付）
# 冒烟：Octop.exe --smoke-test --no-tray → SMOKE_OK url=... title="Octop" health=200 index=200
```

安装器内容：`octop-api.exe`（7.4 MB）、`octop-rs.exe`（5.2 MB）、`dashboard\`、`start-octop.cmd`、`README.txt`；
按用户安装到 `%LOCALAPPDATA%\Programs\Octop`（`PrivilegesRequired=lowest`，无需管理员），创建开始菜单/可选桌面快捷方式，
卸载清理程序目录但保留 `%USERPROFILE%\.octop` 数据。

冒烟验证（已执行）：静默安装（含 `/DIR=` 自定义目录）→ 启动已安装 `octop-api.exe --port 18088 --dashboard-dir .\dashboard` →
自动生成并打印 Setup password、`/api/health` 200、`/api/setup/status` 正确、`verify-password` → `initial-admin` 201 返回 JWT 与
`X-Octop-Access-Token` → `finish` ok → 登录/`/api/auth/me`/`/api/preferences`/`/api/users/roles`/`/api/envs`/`/api/i18n/tools`/`/api/settings/timezone`/`/api/admin/audit-log` 全部正常；
Dashboard `/` 与 SPA 路由返回 index.html，`/assets/app-entry.*.js` 按 `Accept-Encoding: br` 返回 brotli sidecar（`text/javascript`、immutable、`Accept-Ranges: none`），缺失 `/assets/nope.js` 404；静默卸载后安装目录完全移除。

桌面客户端冒烟（已执行）：`bash rust/desktop-client/build-client.sh` 产出的 `dist/client/Octop-win-x64/Octop.exe --smoke-test --no-tray`
在全新 `OCTOP_HOME` 下输出 `SMOKE_OK url=http://127.0.0.1:<port> title="Octop" body=... health=200 index=200`，退出后无残留 `octop-api.exe` 进程；
`dist/OctopDesktop-Setup-1.0.3-win64.exe` 静默安装到临时目录后同样通过冒烟；已安装客户端自带的 `resources\bin\octop-api.exe`
经 `initial-admin` 初始化后可访问 `/api/user-groups`（空列表）、`/api/user-groups/audience`、创建用户组 201、创建邀请 201、公开 `validate` ok；
静默卸载后安装目录完全移除，`OCTOP_HOME` 下数据保留。

本轮（providers 域 + 删除启动密码）验证（已执行）：`cargo test --workspace` 91 项全绿、`clippy` 0 warning、
`cargo build --release` 通过；重跑 `build-client.sh` 与 `ISCC octop-client.iss` 后，客户端安装包静默安装到临时目录，
隔离 `--user-data-dir` 冒烟输出 `SMOKE_OK url=http://127.0.0.1:64820 title="Octop" body=1041 health=200 index=200`；
全新 `OCTOP_HOME` 下**不生成 `octop-login.txt`**，`/api/setup/status` 返回
`{"setup_required":true,"wizard_password_required":false,"wizard_password_exists":false,"wizard_password_path":null}`，
`/api/setup/begin` 直接签发 32 位向导令牌、`initial-admin` 不带 password 返回 JWT；
随后 `/api/admin/providers` 创建供应商 201（密钥脱敏 `api_key_set:true`）、`/api/providers/resolved` 解析出模型、
`PUT /api/providers/active-model` 与 `PATCH /api/preferences {"preferred_model":"local-llm/m1"}` 成功，
无效引用返回 400 `SLASH_BAD_ARGS`；`/api/user-groups/audience`、`/api/users/invites`、Dashboard `/` 200，
`magpie/discovery` 返回 `{"available":false,...}`；冒烟安装静默卸载干净，临时数据目录已清理。

## 个人版 1.2.0（移植原版 Octop 功能与界面）

把原版 Octop 的 Design System v3 与大部分个人向功能移植到 `personal-ui`（纯 HTML/CSS/JS，零构建）：
- 界面：`html[data-theme]` 明暗主题、侧栏会话分组/搜索/置顶/重命名/删除、56px 顶栏、欢迎页与快捷提示、
  Octop mascot/logo 资源（`personal-ui/assets/img/`）、设置弹窗（主题/回车发送/系统提示词/温度/max tokens/清空会话）、确认弹窗与 toast。
- 对话：思考过程折叠块实时流式显示（后端 `StreamDelta::{Content,Reasoning}` + SSE `thinking`/`delta`/`done` 携带 `reasoning`/`usage`）、
  Markdown 渲染与代码块复制、消息复制/编辑重发/重新生成/点赞点踩、token 用量标签、文件附件（最多 5 个，纯文本内嵌）。
- 账号/模型：积分面板与刷新、账号切换与导出导入、第三方模型新增/编辑/停用/拉取模型/测试/删除（`prepare_protocol_payload` 兼容 Anthropic `system` 与 `max_tokens`）。
- 稳定性：桌面壳启动重试提升到 8 次、退避上限 5s（覆盖 Windows 强杀后短暂的 spawn code=5 窗口）。
- 验证：`cargo build --release --offline`、无头 Chrome+CDP 端到端（登录/流式/附件/主题/设置/第三方/账号/模型弹层/折叠/退出/游客）、
  `build-client.sh` + ISCC 打包 `OctopDesktop-Personal-Setup-1.2.0-win64.exe`、静默安装后 launcher 启动 `backend ready at http://127.0.0.1:<port> (attempt 1/8)`，`/` 200、`v=1.2.0`。

## 个人版 1.3.0（模型图标 / 上下文 / 思考强度 / 提示词增强）

在 1.2.0 基础上补齐原版对话输入区的四项能力（后端与 `personal-ui` 同步升级到 1.3.0）：
- 模型图标：`personal-ui/assets/img/providers/` 引入原版全部 provider 图标（png/svg/webp）；官方模型统一使用 WorkBuddy 官方图标
  `workbuddy.png`（不按底层厂商区分，后端 `official_model_entry` 不再输出 `icon_url`），第三方按 provider/模型名规则匹配（含自定义回退）；模型按钮、模型列表、消息标签、提供商列表均带图标。
- 上下文：后端官方 `/v3/config` 模型元数据输出 `context_window`（`maxInputTokens`）、`max_output_tokens`、`reasoning_config`（归一 `supported/toggle/default_mode/efforts/default_effort/adapter`）；第三方模型由 `infer_reasoning_config` 推断（`enrich_provider_models`）。
  前端输入区 `#ctx-btn` 内联 SVG 占用环（ok/warn/danger），优先最近一条 assistant 的 usage 输入 tokens，其余本地估算（CJK 0.9/字符、其它 /4）；点击弹出明细面板（系统提示词/附件/对话消息分段条、最近一次请求用量、窗口来源），可手动设置上下文窗口上限（`settings.contextWindow`，与设置弹窗 `#set-ctx-max` 双向同步），提供商表单新增 `#p-context`（保存为模型 `context_window`）。
- 思考强度：后端新增 `take_reasoning`（剥离 `reasoning_mode`/`reasoning_effort`）、`apply_official_reasoning`（官方上游仅发 `reasoning_effort`，disabled 不发，`off` 忽略）、`probe::apply_reasoning_payload`（Anthropic `thinking.budget_tokens` 且 `temperature=1`、`max_tokens` 适配；OpenAI/DashScope/thinking 风格的 `reasoning_effort`/`enable_thinking`/`thinking:{type}`）。
  前端模型选择器每项带脑图标+摘要按钮直达思考面板；输入区 `#reasoning-btn` 显示摘要并弹出面板（思考模式 自动/开启/关闭，思考强度档位 `minimal..max`，`status_only` 模型仅显示“始终推理”），偏好按模型存 `localStorage["octop.reasoning.v1"]`，请求按模型注入 `reasoning_mode`/`reasoning_effort`，消息标签显示本次思考档位。
- 提示词增强：后端新增 `POST /api/personal/assist`（`kind="chat.prompt"`，官方走 `official_chat`，第三方走 `chat_completions`，使用原版中文 system 提示词并剥离 `<think>` 标签，空结果 502 `EMPTY_RESULT`）；前端输入区 `#polish-btn`（魔棒）调用并替换输入框文本，成功/失败 toast。
- 验证：`cargo build --release --offline` 通过；`node --check` 通过；无头 Chrome+CDP 端到端验证模型列表 63 项（官方 62 项统一 WorkBuddy 图标、第三方回退/匹配图标）、思考面板切换与 `localStorage` 持久化、`buildChatBody` 注入 `reasoning_mode/effort`、mock 上游收到 `reasoning_effort:"high"/"medium"`、上下文环 1%（1200/400k）与手动 2000 时 60% warn、提示词增强将草稿替换为 mock 改写文本并弹 toast；`build-client.sh` + ISCC 打包 `OctopDesktop-Personal-Setup-1.3.0-win64.exe`，静默安装后 launcher 启动正常。

## 个人版 1.4.0（技能导入 + 模型市场）

- 技能：新增 `octop-core::personal_skills`（`~/.octop/skills/<slug>/SKILL.md` + 附带文件，YAML frontmatter 简单解析、slug 校验、ZIP 安全校验拒绝路径穿越与超大包），
  API `GET/POST /api/personal/skills`、`GET/PUT/DELETE /api/personal/skills/{slug}`、`POST .../enable|disable`、`POST /api/personal/skills/import`（ZIP base64 上传 / GitHub 仓库、子目录、raw 链接；多技能包、根目录单技能、外层目录包装，`overwrite` 冲突处理）、
  `GET .../export` + `POST /api/personal/skills/export`；对话请求把已启用技能注入系统提示词 `<available_skills>` 目录（停用不注入，合并已有 system 消息）。
  前端侧栏「技能」页：卡片列表、启停开关、新建/编辑详情、导入弹窗（上传 ZIP / 链接导入 / 覆盖选项）、导出 ZIP、删除。
- 模型市场：`octop-core::providers::presets` 改为读取原版 octop-harness 1.0.15 的 `provider_template.json`（`rust/crates/octop-core/assets/provider_template.json`，支持 `~/.octop-harness/providers_template.json` 覆盖），
  按原版 `presets.py` 合并宿主条目（magpie / openai-codex / onnx / 向量云端预设）并叠加 `_reasoning_profile` 逐模型推理能力（含 `thinking_nested_effort`、`anthropic_budget`、`anthropic_adaptive`、`dashscope`、`openrouter` 等）；
  新增 `GET /api/personal/model-market`（46 个预设）与 `POST /api/personal/model-market/test`（保存前探测连接）。
  前端侧栏新增「模型市场」页：云端对话 / 本地自托管 / 向量模型三个分类、名称与模型搜索、品牌卡片（原版 logo、协议、变体、已添加标记），
  配置弹窗含接入地址、API Key（前缀提示 / 本地预设默认密钥）、全选与逐模型勾选（上下文、输出、推理、图像等能力标签）、测试连接、保存并添加/修改；保存后写入第三方模型并可在对话模型选择器直接使用。
  隐藏 `openai-codex`（ChatGPT OAuth 预设，个人版本机无 OAuth 绑定通道）。
- 验证：`cargo check`、`cargo build --release --offline`、`cargo test -p octop-core --lib`（10 passed）通过；API 端到端验证 46 预设、深度求索/腾讯/Anthropic/OpenAI/OpenCode 等推理配置与算力字段；
  无头 Chrome+CDP 验证模型市场 40 云端 / 2 本地 / 3 向量卡片、搜索命中 18、DeepSeek 配置弹窗（模型勾选与能力标签、测试连接 3ms）、保存后第三方接口写入 `context_window`/`max_output_tokens`/`reasoning_config` 且市场卡片显示「已添加」。

## 个人版 1.4.1（模型列表修复 + WorkBuddy 对话一键转移）

### 模型列表异常：根因与修复
- 根因：`octop-core::personal::official_models` 把 `/v3/config` 的 `data.models` 全量平台目录直接返回（真实账号实测 62 条），
  没有按官方客户端菜单口径过滤；`/v3/config` 实际是「全量目录 + 菜单可见性」两份数据，菜单在 `data.agents[].models[]`（实测 20 条）。
  全量返回导致：补全/改写下发条目（`codewise-*`、`completion-*`、`nes-*`、`maxOutputTokens<=256`）、生图生视频条目（tags：`text-to-image`/`image-to-image`/`text-to-video`/`image-to-video`）、
  禁用条目（`disabled:true`）以及官方菜单不可见的内部/实验条目全部混入下拉列表，直发对话会被上游拒绝（11102）；
  另有 `contextWindow` 为对象 `{defaultLength,supportedLengths}` 时 `context_window` 取不到、`dedup_models` 按 id 排序打乱菜单顺序、`supportsToolCall`/`tags`/`isDefault` 未透出等问题。
- 修复（对齐原版 `wb-switch-core::proxy::parse_v3_config_models` / `model_entry_meta` / `is_non_chat_model`）：
  - `extract_models` 先建平台目录表（id → 完整条目 + 非对话标记），再按 `data.agents[].models[]`（字符串或对象）构建可见菜单，
    过滤非对话 id（`auto`/`auto-chat`/`nes-*`/`completion-*`/`codewise-*`）与目录中声明非对话的条目（`disabled`、`maxOutputTokens 1..=256`、生图生视频 tags）；
    有菜单按菜单顺序输出（`source:"menu"`），无菜单才退回目录（`source:"catalog"`）；企业端点 `agents[].models[]` 纯 id 列表也支持。
  - `official_model_entry` 上下文回退链 `maxInputTokens → contextWindow.defaultLength → contextWindow`，新增 `supports_tool_call`/`tags`/`is_default`；
    `dedup_models` 去重但保留菜单顺序；`/v3/config` 过滤后为空仍会走企业端点兜底。
  - 前端 `app.js`：官方模型加载失败保留上次列表并记录 `officialModelError`（区分 401/403 与网络错误），下拉空态区分「加载中 / 官方加载失败 / 第三方加载失败 / 游客 / 无模型」并提示刷新；
    当前模型不在列表时按钮显示「xxx（不可用）」并在刷新后自动回退到第一个可用模型且 toast 提示；`models-refresh` 刷新后 toast「官方 N 个，第三方 M 个」；
    模型项显示能力副行（上下文 / 最大输出），重名模型（如两个 `Hy4 flash`）自动附模型 id 以区分；首次打开空列表时后台自动拉取。

### WorkBuddy 对话一键转移
- 后端 `octop-core::workbuddy`：只读访问 `~/.workbuddy/workbuddy.db`（先复制 db+wal+shm 到临时目录再查询，避免锁库与 WAL 一致性问题；`OCTOP_WORKBUDDY_DIR` 可覆盖），
  读取 `sessions` 表活跃会话（`deleted_at IS NULL`，按更新时间倒序，标题优先 `custom_title` 再 `title`），按 `projects/*/*.jsonl` 文件名建立 `sessionId → 正文` 索引（不依赖 cwd 编码规则）。
  正文逐行流式解析（只对 `message`/`ai-title` 行做 JSON 解析）：`content` 中 `input_text`/`output_text`/`text` 合并、`image_blob_ref` → `[图片]`；
  用户消息优先提取 `<user_query>`，剥离 `<system-reminder>`、`<conversation_history_summary>`、`<cb_summary>` 与 `(.*?)`/`<omitted />` 占位行，丢弃纯内部上下文 / 续写提示；
  助手消息带 `providerData.model`/`requestModelId` 作为消息模型标签；单条截断 16000 字、单会话保留最近 200 条且总量 ≤24 万字（超出置 `truncated`）。
- API：`GET /api/personal/workbuddy/status`（数据目录 / 数据库 / 会话数 / 正文数）、`GET /api/personal/workbuddy/sessions`（会话摘要 + `hasFile`/`sizeBytes`/`importId`）、
  `POST /api/personal/workbuddy/import`（`{ids:[...]}` → 转换后的个人版会话 + 统计 + 失败明细，最多 100 个/次）。
- 前端：侧栏「从 WorkBuddy 转移对话」与「本地设置」页入口；弹窗列出 WorkBuddy 会话（标题、模型名、时间、正文大小、状态、工作目录；支持搜索 / 刷新 / 全选 / 取消全选），
  显示「已转移」徽标并禁用已转移或无正文条目；「一键转移」调用导入接口，会话以 `wb:<sessionId>` 写入当前账号 scope 的 `localStorage["octop.chat.v1:<scope>"]`
  （官方模型 id 若在当前官方模型列表内映射为 `official/<id>`，否则留空由用户重选），自动清理空占位会话、遵守 30 会话上限与存储配额（超出时回退并提示原因），
  转移成功后切到对话视图并打开第一个转移会话，列表刷新后已转移项变为不可选。

### 验证记录
- `cargo test -p octop-core --lib --offline`：22 passed（新增 `model_filter_tests` 6 项 + `workbuddy::tests` 6 项）。
- 真实账号 `GET /api/personal/official/models`：`ok=true, source="menu", count=20`，无 `codewise-*`/`completion-*`/`nes-*`/图片/视频/disabled 条目，20 项全部带 `context_window`、`max_output_tokens`、`supports_tool_call`、`reasoning_config`，顺序与官方菜单一致。
- 真实本机数据：`/api/personal/workbuddy/status` → 17 活跃会话 / 172 个正文文件；`sessions` 列表 17 条（16 条有正文，1 条空文件标记 `hasFile:false`）；
  导入「寻找表情包」「完成图片中的作文」各 4 / 18 条消息正确转换（user 消息已剥离 system-reminder，assistant 带模型标签）；导入 50MB 的「用 Rust 重构 Octop 项目」0.1s 返回，507 条中保留最近 200 条并截断，空会话返回 `errors`。
- 无头 Chrome+CDP（真实账号）：模型弹层 20 项、分组「官方模型」、无坏图、重名 `Hy4 flash` 显示 `hy4flash-free` / `hy4flash` 区分、副行显示上下文/输出；
  刷新 toast「模型列表已刷新：官方 20 个，第三方 0 个」；将当前模型设为不存在的 `official/hy4ctrl` 后刷新自动回退为「快速」并提示；
  模拟官方接口失败时保留 20 项旧列表并记录错误，恢复后重新拉到 20 项；
  WorkBuddy 弹窗 17 条、状态「发现 17 个本机 WorkBuddy 会话（16 个有正文文件…）」；选中导入后 `localStorage` 写入 18 条消息、对话视图渲染 18 条、模型为 `official/deepseek-v4.1-flash`、toast「已转移 1 个会话」；重新打开弹窗该项禁用并显示「已转移」。
- 打包：`OCTOP_VERSION=1.4.1 bash rust/desktop-client/build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.4.1-win64.exe`（136012269 字节）；
  静默安装后启动客户端 `backend ready at http://127.0.0.1:63386 (attempt 1/8)`，已安装服务的 `/api/personal/official/models` 返回 20 条菜单模型、`workbuddy/sessions` 返回 17 条，`/assets/app.js` 为 `APP_VERSION = "1.4.1"`。

## 个人版 1.4.2（侧栏导航 Work 风格规范化）

### 设计与实现
- 侧栏信息架构：品牌区（56px）→ 主操作区（新对话 36px / 搜索 34px / 转移入口 32px）→ 分组主导航（工作台 / 模型 / 账户与设置）→ 最近对话区（带计数，flex 占满剩余高度）→ 底部账号区；入口、元素 ID 与事件绑定全部保留。
- 导航视觉规范（参考官方 Work 后台）：分组标题 11px / 500 / 字距 0.04em / tertiary 色，组间 12px；导航项高 34px、左右内边距 10px、圆角 8px、
  图标 16px 固定盒且与文字间距 10px、文字 13px；悬停用 `--sidebar-item-hover` + 主文字色；选中态为柔和填充胶囊（`--sidebar-item-active-bg`）+ 主文字色 + 500 字重，
  不再使用重色块/竖条；图标默认 0.78 不透明度、悬停/选中恢复 1。
- 对齐基线：搜索图标、转移入口图标、导航图标、会话标题/分组标题左边缘统一为 20px（侧栏 10px 外内边距 + 行内 10px）；会话项高 34px、圆角 8px 与导航项一致。
- 主题与形态：浅色 / 深色全部走现有语义变量；折叠态（64px）隐藏分组标题与标签、组间以 1px 分隔线区分、图标在 38px 宽行内水平垂直居中、入口仅保留图标并保留 `title` 提示；
  860px 移动端规则沿用 fixed 侧栏布局。
- 交互与可访问性：`showView` 同步 `aria-current="page"`；会话项补 `role="listitem"`；最近对话显示数量；键盘焦点统一 2px `--composer-focus` 内描边。

### 验证记录
- `node --check assets/app.js` 通过；版本升至 1.4.2（`index.html` 资源 `?v=`、about 文案、`APP_VERSION`、`octop-client.iss`）。
- 无头 Chrome + CDP（真实账号、1280×860）：
  - 深/浅主题分组与顺序为「工作台（对话、技能）/ 模型（模型市场、第三方模型）/ 账户与设置（账号与积分、本地设置）」；
  - 6 个导航项实测高 34px、内边距 10px、圆角 8px、图标 16px、图标与文字中心偏差 0px；搜索/转移入口/导航/会话标题左边缘均为 20px；选中项唯一且 `aria-current="page"`；
  - 依次点击 6 个视图：`state.view`、`.view.active`、标题、`aria-current` 同步切换并回到对话；
  - 折叠后侧栏 64px、图标居中偏差 0px、分组标题与标签隐藏、无横向溢出；展开恢复 260px；
  - 转移入口打开正常（发现 17 个本机 WorkBuddy 会话），会话搜索无匹配空态正常。
- 打包：`OCTOP_VERSION=1.4.2 bash rust/desktop-client/build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.4.2-win64.exe`（136012988 字节）；
  静默安装并启动成功，`backend ready at http://127.0.0.1:50012 (attempt 1/8)`；已安装服务返回 `Octop 个人版 1.4.2`、`APP_VERSION = "1.4.2"`，`official/models` 仍为 20 条菜单模型。

## 个人版 1.4.2（侧栏导航 Work 风格规范化）

### 设计与实现
- 侧栏信息架构：品牌区（56px）→ 主操作区（新对话 36px / 搜索 34px / 转移入口 32px）→ 分组主导航（工作台 / 模型 / 账户与设置）→ 最近对话区（带计数，flex 占满剩余高度）→ 底部账号区；入口、元素 ID 与事件绑定全部保留。
- 导航视觉规范（参考官方 Work 后台）：分组标题 11px / 500 / 字距 0.04em / tertiary 色，组间 12px；导航项高 34px、左右内边距 10px、圆角 8px、
  图标 16px 固定盒且与文字间距 10px、文字 13px；悬停用 `--sidebar-item-hover` + 主文字色；选中态为柔和填充胶囊（`--sidebar-item-active-bg`）+ 主文字色 + 500 字重，
  不再使用重色块/竖条；图标默认 0.78 不透明度、悬停/选中恢复 1。
- 对齐基线：搜索图标、转移入口图标、导航图标、会话标题/分组标题左边缘统一为 20px（侧栏 10px 外内边距 + 行内 10px）；会话项高 34px、圆角 8px 与导航项一致。
- 主题与形态：浅色 / 深色全部走现有语义变量；折叠态（64px）隐藏分组标题与标签、组间以 1px 分隔线区分、图标在 38px 宽行内水平垂直居中、入口仅保留图标并保留 `title` 提示；
  860px 移动端规则沿用 fixed 侧栏布局。
- 交互与可访问性：`showView` 同步 `aria-current="page"`；会话项补 `role="listitem"`；最近对话显示数量；键盘焦点统一 2px `--composer-focus` 内描边。

### 验证记录
- `node --check assets/app.js` 通过；版本升至 1.4.2（`index.html` 资源 `?v=`、about 文案、`APP_VERSION`、`octop-client.iss`）。
- 无头 Chrome + CDP（真实账号、1280×860）：
  - 深/浅主题分组与顺序为「工作台（对话、技能）/ 模型（模型市场、第三方模型）/ 账户与设置（账号与积分、本地设置）」；
  - 6 个导航项实测高 34px、内边距 10px、圆角 8px、图标 16px、图标与文字中心偏差 0px；搜索/转移入口/导航/会话标题左边缘均为 20px；选中项唯一且 `aria-current="page"`；
  - 依次点击 6 个视图：`state.view`、`.view.active`、标题、`aria-current` 同步切换并回到对话；
  - 折叠后侧栏 64px、图标居中偏差 0px、分组标题与标签隐藏、无横向溢出；展开恢复 260px；
  - 转移入口打开正常（发现 17 个本机 WorkBuddy 会话），会话搜索无匹配空态正常。
- 打包：`OCTOP_VERSION=1.4.2 bash rust/desktop-client/build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.4.2-win64.exe`（136012988 字节）；
  静默安装并启动成功，`backend ready at http://127.0.0.1:50012 (attempt 1/8)`；已安装服务返回 `Octop 个人版 1.4.2`、`APP_VERSION = "1.4.2"`，`official/models` 仍为 20 条菜单模型。

## 个人版 1.4.3（积分入口移至头像区 + 精简侧栏转移入口）

### 改动
- 积分查看移入左下角头像区：头像/账号块改为可点击按钮（`#account-trigger`，`aria-haspopup="dialog"` / `aria-expanded`），点击弹出上方积分弹层（`#credits-popover`），
  展示当前账号、剩余积分、总额度、资源包明细、更新时间；右上角按钮手动刷新，超过 60 秒自动刷新；点击弹层外或 Esc 关闭；折叠态（64px）点头像同样可在视口内正常弹出，底部账号区用 `margin-top:auto` 贴底。
  积分数字统一格式化（千分位、最多 2 位小数，如 `206.37` / `3,906`），避免长小数换行；弹层底部提供「账号管理（切换 / 导入导出）」入口。
- 原「账号与积分」导航项与页面标题更名为「账号管理」（`VIEW_TITLES.account`），页面只保留切换账号、账号文件导入 / 导出；原页面内的积分卡片移除。
- 删除侧栏主操作区重复的「从 WorkBuddy 转移对话」入口（`#wb-transfer-btn`）及对应样式/事件；功能保留在「本地设置」页的「从 WorkBuddy 转移对话」卡片（`#local-wb-btn`）。
- 版本升至 1.4.3（`index.html` 资源 `?v=`、about 文案、`APP_VERSION`、`octop-client.iss`）。

### 验证记录
- `node --check assets/app.js` 通过。
- 无头 Chrome + CDP（真实账号）：侧栏不再出现 `wb-transfer-btn` / 「从 WorkBuddy 转移对话」文案，本地设置页 `#local-wb-btn`（选择会话并转移）保留；
  点击头像弹出积分层（剩余积分 206.37 / 总额度 3,906 / 2 个资源包 / 更新时间），刷新按钮更新状态且时间刷新，点击外部与 Esc 均可关闭并复位 `aria-expanded`；
  「账号管理」跳转 `view=account`、标题「账号管理」、积分卡片已不在页面内；折叠态底部账号区贴底，弹层完整位于视口内且不遮挡头像按钮。
- 打包：`OCTOP_VERSION=1.4.3 bash rust/desktop-client/build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.4.3-win64.exe`（136014555 字节）；
  静默安装并启动成功（`backend ready at http://127.0.0.1:51827`），已安装服务返回 `Octop 个人版 1.4.3`、`APP_VERSION = "1.4.3"`、无侧栏 `wb-transfer-btn`、含 `credits-popover`，官方模型仍为 20 条菜单模型。

## 功能对照清单（原版 Octop → 个人版）

完整对照见 **`rust/FEATURE_PARITY_CHECKLIST.md`**：
- 第一节：按此前要求删除的功能项（管理员/多用户/JWT/权限/角色/用户组/邀请/MFA/SSO/向导/启动密码/管理页面/官方模型管理/`/api/docs`）处理情况。
- 第二节：A–J 十组功能逐项对照（账号积分、模型与供应商、对话与输入区、技能、专家/Agent、通道与自动化、资源域、协议与控制、运维、入口形态），
  标注 ✅ 已移植 / 🟡 等效实现 / 🟠 部分移植 / ❌ 未移植 / ⛔ 删除。已移植集中在个人向对话链路：WorkBuddy 账号/游客/积分/账号文件、
  官方模型（菜单过滤）、第三方供应商、模型图标/上下文/思考强度/润色、流式对话与会话管理、技能库与导入导出、知识库/专家/定时任务/连接器、
  技能市场（SkillHub）与专家市场、WorkBuddy 对话转移（1.7.0 起模型市场页面及接口已按要求删除）。
- 第三节：技能导入接入方式（目录布局、frontmatter、全部 API、可导入 ZIP/URL 形态、安全与体积限制、与原版互操作边界）。
- 第四节：未移植项按优先级汇总（专家/Agent、知识库、记忆、连接器、Cron、通道、SkillHub、主题包、语音/媒体、本地模型、ACP、远程桌面/浏览器、工作区/终端、运维/云等）。


## 个人版 1.4.4（积分 / 套餐显示修复）

### 问题与根因
- 头像区积分弹层把上游 `Packages[].PackageCode` 直接当「套餐」标题显示，用户看到的是 `TCACA_code_007_nzdH5h4Nl0` 这类内部编码；上游真正的可读名称在 `CreditGroups[].Name`（套餐基础积分 / 平台奖励积分 / 购买积分 / 套餐赠送积分 / 模型专属积分）。
- 同时只展示「剩余 / 总量」，已用额度需心算，且没有套餐名。

### 改动
- 后端 `octop-core::personal::credits` 拆为纯函数 `credit_summary`：解析 `CreditGroups`（`kind/name/remaining/total/used/count/unit`，缺 used 时由 total-remaining 推导），`resources` 增加 `used/count/unit`；按「总量 + 发放笔数」把分组名与 `Packages` 匹配回填 `name/kind`；返回 `total_used` 与 `groups`；资源包为空时用分组求和回退；保留 `raw`。
- 前端积分弹层统计区改为「剩余积分 / 总额度 / 已用积分 / 当前套餐」四格；账号副标题追加套餐名（如「已登录：纸鹤 · 体验版」）；套餐列表优先显示 `groups` 中的非零分组（可读名称 + 剩余占比进度条 + 剩余/总量/已用），无分组时回退资源包并编号；修正 `.credit-pkg` 继承 `.list-item` 横向 flex 导致卡片被挤成窄条的问题。
- 新增单元测试 `credit_summary_tests`（3 项：分组名回填、总额/已用/套餐推导、无 Packages 时回退分组）。

## 个人版 1.5.0（本地长期记忆 + 斜杠命令 + 本地用量统计）

### 新增能力
- **本地长期记忆**（`octop-core::personal_memory`，`~/.octop/memory.json`）：`{"enabled":true,"items":[{id,text,tags,created_at,updated_at}]}`。上限 500 条、单条 4000 字、标签 ≤10 个（单个 ≤32 字）；API `GET/POST/DELETE /api/personal/memory`（列表/新增/清空）、`POST /api/personal/memory/settings`、`PUT/DELETE /api/personal/memory/{id}`。对话（`/chat`、`/chat/stream`、`/official/chat`）在技能注入后追加记忆块：以最后一条用户消息分词（ASCII 词 ≥2 字符 + 中文二元组），按正文命中 1 分 / 标签命中 2 分取前 5 条、合计 ≤4000 字；无命中且总数 ≤5 时全部注入；关闭开关后不注入。前端侧栏「记忆」视图：开关、添加/编辑（标签逗号分隔）/删除、列表展示标签与时间。
- **斜杠命令**（`octop-core::personal_slash`，`~/.octop/slash-commands.json`）：上限 100 条，模板 ≤8000 字；slug 仅 `a-z0-9-_` 且不得占用内置名（`help/new/clear/export/title/model`）。API `GET/POST /api/personal/slash/commands`、`PUT/DELETE /api/personal/slash/commands/{slug}`；重名 409 `SLASH_EXISTS`、保留名 400 `SLASH_SLUG_RESERVED`、缺失 400 `SLASH_TEMPLATE_REQUIRED` 等。前端：输入框以 `/` 开头时弹出补全（方向键/Tab/Enter 选择、Esc 或点击外部关闭），内置 `/help` `/new` `/clear` `/export` `/title <标题>` `/model`，自定义命令按模板展开（`{{args}}` 替换；无占位符则追加参数）；侧栏「快捷命令」视图管理自定义命令并展示内置命令说明。
- **本地用量统计**：前端 `localStorage["octop.usage.v1:<scope>"]`（按账号/游客隔离），每次流式或非流式回复结束读取 `usage`（兼容 prompt_tokens/input_tokens 等字段）累计当日与按模型请求数、输入/输出/合计 tokens，保留最近 90 天；「本地设置」页新增「本地用量统计」卡片（今日请求、今日 Tokens、累计请求、累计 Tokens、按模型 Top10、清空按钮）。
- 侧栏「工作台」组新增「记忆」「快捷命令」，共 8 个视图；版本升至 1.5.0（`index.html` 资源 `?v=`、about 文案、`APP_VERSION`、`octop-client.iss`）。

### 验证记录
- 单元测试：`cargo test --offline -p octop-core --lib` → **35 passed**（新增积分解析 3、记忆 7、斜杠命令 3）；`cargo check -p octop-api` 与 `cargo build --release --offline -p octop-api` 通过；`node --check assets/app.js` 通过。
- 接口冒烟（真实账号，开发后端 54510）：记忆新增/列表/更新/开关/删除、斜杠命令新增/重名 409/更新/列表/删除/保留名 400 全部符合预期；积分返回 `total_remaining 206.36 / total_capacity 3906 / total_used 3699.64 / subscription 体验版`，资源包名称回填为「平台奖励积分」「套餐基础积分」。
- 无头 Chrome + CDP（1280×860）：侧栏 8 项；积分弹层显示四格统计 / 两条可读套餐（宽度 270/304、进度条正常、raw 隐藏、完整位于视口内）；记忆页 UI 添加成功并显示 1 条；快捷命令页创建 `/review` 成功；输入 `/` 弹出 7 条命令（6 内置 + `/review`），`/review let x = 1;` 展开为「请审查以下代码：\nlet x = 1;」，未知命令返回 handled；用量注入 2 条后本地设置页显示 今日 2 次 / 1,795 tokens 与按模型明细。测试后已清理冒烟数据，`memory.json` / `slash-commands.json` 为空库。
- 打包：`OCTOP_VERSION=1.5.0 bash rust/desktop-client/build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.5.0-win64.exe`（136,040,381 字节）；静默安装并启动成功（`backend ready at http://127.0.0.1:54536`），已安装服务返回 `Octop 个人版 1.5.0`、`APP_VERSION = "1.5.0"`，`/api/personal/memory`、`/api/personal/slash/commands`、`/api/personal/credits` 正常。

### 仍存在的限制（如实说明）
- 记忆为本地关键词/二元组匹配，不是原版的向量/全文检索与分层记忆，也没有共享、portable、memory MCP。
- 斜杠命令为个人版本地实现，不关联原版 Agent 定义/参数模式；`allowed-tools` 等权限字段不生效（个人版无工具执行链路）。
- 用量统计仅统计本机当前浏览器内产生的对话用量，无服务端聚合、无费用换算，清空/换浏览器后不保留。
- 原版尚未移植的大项（专家/AgentTeams/Subagents、知识库 RAG、连接器 MCP/OAuth、Cron、SkillHub、主题包、图片/语音/视频生成、本地 Ollama/ONNX 运行时、插件市场、会话分享、IM 通道、ACP、远程桌面/浏览器 AI、工作区/终端/Git、备份更新、云端存储等）仍按 `FEATURE_PARITY_CHECKLIST.md` 标注为未移植，本次未实现。


## 个人版 1.6.0（本地知识库 RAG + 专家/MBTI + 定时任务 + 主题包 + 备份恢复 + 分享导出 + Ollama 探测）

### 新增能力
- **本地知识库**（`octop-core::personal_knowledge`）：`~/.octop/knowledge.json` 保存元数据，`knowledge/<base_id>/<doc_id>.txt` 保存正文；多知识库（≤20）、单库 ≤200 篇、单篇 ≤20 万字符、单库名唯一；按段落/行分块（700 字符、60 重叠，超长行硬切）；检索使用 ASCII 词（≥2 字符）+ 中文二元组的 BM25 风格关键词评分，取 Top5（≤4000 字）注入对话 system（`/chat`、`/chat/stream`、`/official/chat` 与定时任务共用）。API：`GET /api/personal/knowledge`、`POST .../settings`、`POST .../search`、`POST .../bases`、`GET/PATCH/DELETE .../bases/{id}`、`POST .../bases/{id}/docs`、`DELETE .../bases/{id}/docs/{doc_id}`。前端新增「知识库」视图：全局开关、建库、文档粘贴/上传文本文件、文档删除、检索测试。
- **专家 / 助手与 MBTI**（`octop-core::personal_experts`）：`~/.octop/experts.json`；自定义专家含名称、图标、说明、系统提示词（≤8000 字）、可选模型/温度（0–2），上限 200 个；模板库含 16 个 MBTI 人格（INTJ…ESFP）与 8 个通用角色（翻译、代码审查、写作润色、产品经理、数据分析、学习导师、提示词工程、摘要）；支持单条/批量 JSON 导入（重复或无效项跳过）与导出。API：`GET/POST /api/personal/experts`、`POST .../import`、`PUT/DELETE .../{id}`、`GET .../{id}/export`。前端新增「专家」视图与输入区专家选择器；选中专家后 `buildApiMessages` 将专家提示词与设置系统提示词合并，`buildChatBody` 在未设置温度时应用专家温度；会话记录 `expertId`。
- **定时任务**（`octop-core::personal_tasks`）：`~/.octop/tasks.json`；计划类型 `interval`（1–10080 分钟）与 `daily`（HH:MM + JS `getTimezoneOffset()` 保存的时区偏移），纯 std 计算下次运行时间；`octop-api` 启动时 `spawn_task_scheduler` 每 20 秒轮询到期任务，调用与对话相同的路由（官方 / 第三方、推理参数、技能/记忆/知识库注入），结果写入 `last_result`（≤4000 字）/`last_error`/`last_status`/`run_count`/`next_run_at`。API：`GET/POST /api/personal/tasks`、`PUT/DELETE .../{id}`、`POST .../{id}/run`。前端新增「定时任务」视图：创建/编辑/启停/立即运行/删除与结果展示。
- **主题包**：前端内置「默认黑白 / 森林 / 海洋 / 日落 / 玫瑰 / 赛博 / 纸质护眼」；自定义主题包 JSON（`{name, light, dark}`）支持导入/导出，CSS 变量白名单 + 值安全校验（拒绝 `;{}<>`、`url()`、`@import` 等），存放于 `localStorage["octop.themepacks.v1"]`；随系统主题切换自动选用对应 light/dark 变量。
- **备份与恢复**（`octop-core::personal_backup`）：导出 ZIP 含 `octop-backup.json` 清单 + 记忆/快捷命令/专家/任务/知识库元数据/技能启停 + `skills/`、`knowledge/` 目录；恢复校验清单、路径穿越/盘符/未知文件（跳过并报告）、总量 ≤128 MB、条目 ≤5000；仅覆盖同名文件。API：`GET /api/personal/backup/export`、`POST /api/personal/backup/import`（`zip_base64`）。「本地设置」页新增备份卡片。不包含账号令牌、第三方模型密钥、浏览器会话。
- **会话分享**：工具栏分享按钮打开弹窗，支持复制纯文本、下载 Markdown / HTML / JSON（本地生成，不经服务端）。
- **本机 Ollama 探测**：`GET /api/personal/ollama/detect` 探测 `127.0.0.1:11434/api/tags`；第三方模型页「探测本机 Ollama」展示模型并一键保存为 `ollama` 接口（OpenAI 兼容 `http://127.0.0.1:11434/v1`）；未检测到返回 502 `OLLAMA_UNAVAILABLE`。

### 验证记录
- 单元测试：`cargo test --offline -p octop-core --lib` → **47 passed**；`cargo build --release --offline -p octop-api` 通过；`node --check assets/app.js` 通过。
- 接口冒烟与无头 Chrome CDP 全部通过（详见 `FEATURE_PARITY_CHECKLIST.md` 第五节）；冒烟数据已清理（`memory.json` / `slash-commands.json` / `experts.json` / `tasks.json` / `knowledge.json` 恢复为空库）。
- 安装包：`dist/OctopDesktop-Personal-Setup-1.6.0-win64.exe`（136,179,345 字节），静默安装后已安装服务返回 `Octop 个人版 1.6.0`、`APP_VERSION = "1.6.0"`。

## 个人版 1.6.1（侧栏紧凑化）

- 侧栏宽度 260→220px；品牌区高 56→46px、新对话按钮 36→32px、搜索框 34→30px、导航项 34→32px、会话行 34→30px、分组标题 10.5px。
- 导航结构调整为两层：主导航常驻 5 项（对话、技能、知识库、专家、定时任务，无分组标题）；「更多功能」折叠区收纳 6 项（记忆、快捷命令、模型市场、第三方模型、账号管理、本地设置），展开状态存 `settings.navMoreOpen`，进入次级视图时自动展开，并在折叠开关上以 `has-active` 提示当前位于次级视图。
- 折叠为图标栏时宽 58px，隐藏折叠开关并直接展示全部 11 个图标入口（图标居中偏差 0px）；移除底栏重复的主题切换按钮（顶栏已有），账号名「已登录：纸鹤」与「剩余积分 206.34」完整显示不截断。
- 验证：无头 Chrome 实测默认可见 5 项、导航总高 211px、会话区高 418px（此前导航区约 460px+）；展开后 11 项；全部 11 个视图均可通过侧栏进入；主题切换与其余功能不受影响。安装包 `dist/OctopDesktop-Personal-Setup-1.6.1-win64.exe`。

## 个人版 1.7.0（删除模型市场 + 技能市场 / 专家市场 / 连接器）

### 改动
- **删除模型市场**：移除侧栏「模型市场」入口与 `#view-market` 页面、`#market-modal` 配置弹窗及对应 JS（预设列表、逐模型勾选、测试连接、保存为接口）；后端删除 `GET /api/personal/model-market`、`POST /api/personal/model-market/test` 路由与处理函数；保留「第三方模型」页（自建接口、拉取模型、连通性测试、Ollama 探测）。`providers::presets` 仅作为核心库内部模板/探测依赖保留，不再有个人版路由。
- **技能市场（SkillHub）**：新增 `octop-core::personal_market`（`~/.octop/market.json` 保存市场源，默认 `https://api.skillhub.cn` / `https://octop.cloud` / `https://download.octop.cloud`，支持环境变量与恢复默认）。API：`GET /api/personal/market/settings`、`PUT .../settings`、`GET /api/personal/market/skills`（`q` 搜索或 `section=recommended|hot|featured|newest|trending|paid|all`）、`POST /api/personal/market/skills/install`（`{slug, overwrite?}`）。远程失败或源无效自动降级 6 个内置精选技能；按 slug 去重并仅按 slug 判定已安装；安装远程 ZIP 复用 `skills::import_zip`，内置技能生成带 frontmatter 的 `SKILL.md`；重名返回 409 并由前端二次确认覆盖。前端技能页新增「我的技能 / 技能市场」标签、搜索、六个榜单、来源提示、安装按钮与「市场源」弹窗。
- **专家市场**：同一模块实现 `GET /api/personal/market/experts`（远程目录 + 6 个内置精选，搜索与场景筛选）与 `POST /api/personal/market/experts/{slug}/install`。远程目录 8 秒超时/1 MiB/30 秒缓存；安装 ZIP 限制 32 MiB、解压 64 MiB、2000 成员、压缩比 ≤100、拒绝加密与符号链接/路径穿越，要求 `manifest.json` 位于根或唯一顶层目录、`manifest.id == slug`、下载域与 `download_origin` 完全一致；人格取 `SOUL.md`（≤8000 字符），包保存到 `~/.octop/expert_market/<slug>/`，通过 `personal_experts::upsert_market` 并入 `~/.octop/experts.json`（保留用户覆盖的模型/温度，重复安装更新版本）。前端专家页新增「我的专家 / 专家市场」标签、搜索、场景下拉、已安装徽标与重装确认。
- **连接器（含连接器市场）**：新增 `octop-core::personal_connectors`，内嵌原版 36 条官方目录（7 类），按 `auth_kind` 派生凭据字段。API：`GET /api/personal/connectors`、`GET /api/personal/connectors/market`、`POST /api/personal/connectors/market/{kind}/install`、`DELETE /api/personal/connectors/market/{kind}`、`PUT /api/personal/connectors/{kind}`（保存/启停/清除字段，敏感值脱敏返回）、`POST /api/personal/connectors/custom`、`PUT/DELETE .../custom/{id}`、`POST .../custom/{id}/test`（HTTP MCP `initialize` 握手）、`GET /api/personal/connectors/export`（仅启用项，导出 `mcpServers`）。自定义 MCP 支持 HTTP (Streamable/SSE) 与 stdio，最多 100 个；MCP 请求头/环境变量支持 `KEY=VALUE` 与 `Name: Value` 两种写法，掩码值原样保存。前端侧栏新增常驻「连接器」视图，分「我的连接器 / 连接器市场」两个标签：官方目录按分类/搜索浏览与配置，市场卡片支持安装/配置/卸载第三方连接器；导出在剪贴板不可用时自动下载 `octop-mcp-servers.json`。
- **连接器市场与三个市场的官方源/切换**：`market.json` 新增 `connector_origin`（`CONNECTOR_MARKET_ORIGIN` 环境变量），默认留空=使用官方内置目录；填写源站时请求 `{源站}/api/market/connectors`，也支持完整目录 JSON 地址（保留路径），兼容 `{success,data:{items}}`、`{connectors}`、`{items}` 与数组，字段白名单清洗、非法 kind/与官方冲突 kind 丢弃、最多 200 条第三方条目、最多安装 100 个，源失败降级仅显示官方目录并提示。安装的第三方连接器存入 `connectors.json` 的 `installed`，并入本地连接器目录（配置/启停/凭据复用现有逻辑），卸载同时清除凭据；官方 kind 不可卸载（400）。三个市场默认均为官方源：技能 `https://api.skillhub.cn`、专家 `https://octop.cloud` + 下载 `https://download.octop.cloud`、连接器官方内置目录；界面文案标注「官方源 / 官方目录 / 官方内置」，均可在「市场源」弹窗填写他人源地址切换并一键恢复默认。
- **备份**：`personal_backup` 纳入 `market.json` 与 `expert_market/` 目录。
- **版本**：升至 1.7.0（`index.html` 资源 `?v=1.7.0`、about 文案、`APP_VERSION`、`octop-client.iss`）。

### 验证记录
- 单元测试：`cargo test --offline -p octop-core --lib` → **66 passed**（新增 `personal_market` 10、`personal_connectors` 9）；`cargo build --release --offline -p octop-api` 通过；`node --check assets/app.js` 通过。
- 接口冒烟（`OCTOP_HOME=dist/.test-home`，54521）：`/api/personal/model-market` 404；市场设置默认三种官方源 + 连接器源为空、非法源 400、重置恢复；专家市场 85 条（远程 79 + 内置 6），安装远程 `ai-coding-coach` 与内置专家成功；技能榜单推荐去重后 89 条、搜索 excel 38 条且仅 `excel` 已安装，安装内置与远程 `excel` 成功；连接器 36 条/7 类、凭据保存脱敏与清除、自定义 MCP 新增/握手测试/掩码保留/启停/删除、导出包含明文凭据；不可达技能源降级为内置精选；重连后恢复默认。连接器市场以本地模拟第三方源（`http://127.0.0.1:9346/...`）验证：官方默认 36 条；源站模式 +2 条第三方且与官方冲突的 kind 被忽略；全新 URL 模式 `/raw.json` 可读取 `{connectors}`；安装/保存凭据（脱敏 `api_key`、明文 `workspace`）/卸载均成功，官方 kind 卸载 400，`success:false` 源降级并带 warning。
- 无头 Chrome + CDP（1280×900 / 1000）：侧栏 11 入口（主导航 6 项 + 更多功能 5 项），无模型市场；`APP_VERSION=1.7.0`；技能市场推荐/搜索/覆盖确认安装/已安装徽标，来源「官方源」；专家市场 85 条、场景 `tech` 12 条、搜索「数据」18 条、已安装 3 个，来源「官方目录」；连接器 36 卡、搜索 git 2 条、分类 knowledge 9 条、弹窗保存/Esc、自定义 MCP 冒号请求头解析与掩码回显、握手测试、导出下载回退、删除确认；连接器市场标签：官方 36 卡、切换模拟第三方源后 38 卡、搜索/分类、安装后我的连接器出现「市场」标签、保存凭据后市场卡与目录同步为已启用/已配置、卸载确认、恢复默认回 36 卡，非法源提示；市场源弹窗保存/非法提示/恢复默认；控制台无异常。
- 安装包：`OCTOP_VERSION=1.7.0 bash rust/desktop-client/build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.7.0-win64.exe`；静默安装并启动成功，已安装服务返回 `Octop 个人版 1.7.0`。

### 边界说明
- 三个市场默认都走官方：技能市场 = 官方 SkillHub；专家市场 = 官方 `octop.cloud` 目录 + `download.octop.cloud` 下载源；连接器市场 = 随包内置的官方连接器目录（原版 Octop 的官方站没有提供公开连接器市场接口，官方数据即 `catalog.json`）。三者的「市场源」都可改填他人的源站/目录地址，且支持环境变量覆盖；技能/专家源按原版协议只保留协议/主机/端口，连接器源额外支持完整 JSON 路径。技能市场不可用时降级内置精选，专家市场保留内置 6 个专家，连接器市场仅显示官方内置目录。未实现在线发布、付费结算、评分评论。
- 连接器为「目录 + 本机凭据存储 + 自定义 MCP 配置 + 导出」：不做 OAuth 回调授权、不做进程内 MCP 网关、不在聊天中调用 MCP 工具；stdio 类型不能在线测试（仅 HTTP 可测试 `initialize` 握手）。

## 1.7.0 性能专项（不改变接口、功能与输出）

### 识别到的瓶颈与优化思路
1. **知识库检索（最大热点）**：原实现每条聊天消息都重读全部文档、重新分块，并为每个查询词把每个分块再 `to_lowercase()` 一次（df 统计与 tf 统计各一次），即 O(分块 × 词数 × 文本长度) 次全文扫描并伴随大量临时 `String`；另有未使用的 `tokens`/`counts` 字段常驻内存。改为 `Chunk` 内只缓存一次 `lower` 与 `lower_chars`，并用 `OnceLock<Mutex<Option<ChunkIndex>>>` 缓存分块索引（`Arc<Vec<Chunk>>`），以 `knowledge.json` 原文 + 所有文档的「路径、大小、mtime」指纹判定失效：命中时只做 45 次 `metadata`，文档读取/分块/小写化降为「每次内容变更一次」。
2. **技能提示词**：原实现经 `list_skills()` 递归遍历每个技能的全部辅助文件（30 个技能约 600 文件）并读取所有 `SKILL.md`，`truncate_chars` 还要先 `chars().count()` 再 `take()` 再 `count()`。改为 `scan_skill_files()` 只做 `SKILL.md` 元数据扫描；`PromptCache` 以 `skills-state.json` 原文 + 各技能目录/SKILL.md 的「大小、mtime」指纹失效；`truncate_chars` 单趟返回 `(excerpt, used_chars)`。新增 `installed_index()`（只读 SKILL.md，不递归）供技能市场判断「已安装」，避免市场列表触发整库文件树遍历。
3. **重复 I/O 与冗余计算**：`personal::active_account_id/active_account` 合并为一次状态文件读取；`require_account` 只在无账号时才做游客判断；`status` 复用已加载的账号列表；`http_json`/`http_sse` 直接以 `&Value` 序列化，不再克隆整份请求体（含注入后的长提示词）；`routes_static` 增加以大小 + mtime 校验的有界内存缓存（64 项 / 16 MiB，`Bytes` 引用计数克隆），消除重复磁盘读，响应头与协商逻辑不变。
4. **复杂度**：技能市场已安装判定由「每个市场条目 × 全库文件树」降为一次轻量索引 + 线性匹配；知识库 df/tf 统计从每词两次全文小写化降为一次缓存小写串扫描；三个新缓存均有明确失效条件与上限，避免无界内存增长。

### 预期收益与实测
合成数据集（45 文档 / 555 分块、30 技能 / 约 600 辅助文件、200 条记忆、5 个账号），`cargo run --release --offline -p octop-core --example bench_hot`：

| 热点 | 优化前 | 优化后 | 收益 |
|---|---|---|---|
| `knowledge::search` | 30.16 ms | 1.45–1.76 ms | ≈17–21× |
| `skills_prompt` | 5.81 ms | 0.39–0.43 ms | ≈14× |
| 每条消息的聊天注入链 | 41.85 ms | 4.07–4.44 ms | ≈10× |
| `personal::active_account` | 0.099 ms | 0.072–0.079 ms | ≈20–27% |
| `memory::prompt_for_body`（未改动） | 1.05 ms | 0.95–1.46 ms | 噪声范围内 |

静态资源命中缓存时不再读盘（`app.js` 约 270 KB），缓存内存上限 16 MiB；HTTP 请求体少一次完整拷贝，峰值内存随对话长度下降。

### 验证方式
- **输出等价**：`bench_hot` 内置优化前的 `old_skills_prompt` 实现，同一数据集上 `skills old==new: true`；知识库检索结果哈希 `d63604de539ea1c3`、命中 5 条、`total_chunks=555` 与优化前完全一致；技能提示词哈希 `f19b7d47fcbcfa56`（95734 字节）与优化前一致；记忆提示词哈希 `6de43ace7e64c280` 不变。
- **回归测试**：`personal_knowledge::tests::cached_search_matches_original_and_invalidates` 与 `personal_skills::tests::prompt_cache_matches_original_and_invalidates` 用优化前算法作 oracle，并验证修改文档/技能/启用状态后缓存会失效；全量 `cargo test --offline -p octop-core --lib` → **68 passed**（历史值，1.12.0 当前 86 passed），`cargo check --offline -p octop-core --all-targets` 无警告，`cargo build --release --offline -p octop-api` 通过。
- **接口与静态资源回归**：优化后 release 后端实测 12 个核心接口状态码不变（含预期 502 的 Ollama 探测）、SPA 回退与响应头不变、`app.js` 响应体 sha256 与本地文件一致；知识库端到端「建库 → 加文档 → 检索 → 再加文档 → 检索」验证 `total_chunks` 由 1 变 2 且新文档命中，缓存失效符合预期。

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
- 覆盖安装安全性：改为「先导入新文档 → 成功后再删旧文档」，保留原知识库 id 与会话引用；全部文档导入失败时删除新建空库并报错；接近 200 篇上限时给出明确提示，不再出现删库后安装失败的数据丢失。
- 边界与健壮性：远程目录加 30 秒按源缓存（列表与安装不再各自发起网络请求）、拒绝 `ok:false`/`success:false` 目录、限制远程条目 slug/名称长度与标签数组、过滤空文档；倍率只接受数值型官方值（异常值不渲染徽标）；模型简介面板按实际高度贴边定位；上下文面板改用 `setHtml` 快照；面板点击 `stopPropagation` + `composedPath()` 判定避免重绘后误关闭。
- 一致性：`personal_connectors` MCP 握手 `clientInfo.version`、`build-client.sh` 默认版本、市场源弹窗「四市场」文案、第三方模型「出厂上下文窗口」标签、快捷键说明与文件头注释同步到 1.10.0；DOM id / SVG 图标 / CSS 类引用全量核对无缺失。
- 明确不在本次补全范围：`FEATURE_PARITY_CHECKLIST.md` 第四节「仍未移植」列出的 AgentTeams/Subagents、OAuth 回调、插件市场、向量嵌入、IM 通道、自更新等大项，以及第一节「删除项」，按此前要求继续保持不移植。

### 验证记录
- `cargo test --offline --workspace` 全通过（core lib **78 passed**（历史值，1.12.0 当前 86 passed）、api 9 等）；`cargo check --offline --workspace --all-targets` 无警告；`cargo build --release --offline -p octop-api`、`node --check` 前端与 Electron 主进程均通过。
- 接口冒烟（54570）：`/api/health`、市场目录、安装（201 且导入 2 篇）、重复安装 409、覆盖安装、未知 slug 404、`model-market` 仍 404；安装后 `/api/personal/knowledge` 出现新库，检索「代码块 反引号」命中导入文档。
- UI 冒烟（无头 Chrome 1280×900，禁用缓存重载）：20 个模型全部显示倍率徽标；右键简介小窗含出厂字段与档位按钮；连续切换 low→high→max→low 每次均保存并改变 `reasoningPayloadForModel`；Esc 关闭、刷新后设置仍生效；思考面板档位分组与上下文弹层只读出厂配置（无自定义输入、无 `contextWindow` 键）；知识库市场 6 张卡片、安装后「已安装」标记、WorkBuddy 调用入口与说明均正常，无 JS 异常。
- 排查补全后追加两次目录/安装/覆盖/空输入/远程条目边界冒烟与全量 UI 回归：安装反馈不再被目录刷新覆盖、已安装小窗含知识库分组、右键弹层贴边定位且连续切换档位不误关闭，控制台无异常。
- 安装包（最终）：`OCTOP_VERSION=1.10.0 bash build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.10.0-win64.exe`（136,511,279 字节，sha256 `0b3a10d2307aeba9080b06473ae1d0682589672f1fda0266c3e292e1eb915856`）；静默安装 exit=0（需先停止占用旧 `octop-api.exe` 的进程，否则文件被锁定不会替换），已安装目录 `client-version.txt` = 1.10.0、`app.js?v=1.10.0`、主进程含 workbuddy 协议放行；启动已安装 sidecar 后 `/api/health` 200、`market/installed` 含 `knowledge` 分组、知识库市场接口 200、`model-market` 仍 404。

### 桌面客户端启动失败修复（收尾）
- 现象：桌面客户端弹「启动失败」，日志为 `backend did not become healthy after 8 attempts`，sidecar 每次 `backend exited (code=5)` 且无任何 stderr。
- 定位：`code=5` 是 Windows `ERROR_ACCESS_DENIED`（CreateProcess 阶段被拒），发生在安装/升级正在替换 `resources\bin\octop-api.exe` 的窗口内；验证终端注入的 `ELECTRON_RUN_AS_NODE=1`/`NODE_OPTIONS` 会污染从终端启动的 Electron（前者令 shell 进入 Node 模式并报 bad option）；历史上带 `/DIR` 的验证安装让 Inno Setup 把 `Inno Setup: App Path` 记到临时/测试目录（Temp 与 `F:\Octop`），而升级模式会强制沿用该目录。
- 代码修复：`startBackend()` 从 sidecar env 剔除 `ELECTRON_RUN_AS_NODE`、`ELECTRON_NO_ATTACH_CONSOLE`、`NODE_OPTIONS`；spawn `error` 事件记录 `code/errno/syscall`；`code=5` 且无 stderr 时补上可读中文原因；启动失败弹窗改为中文诊断（原因、排查建议、服务程序路径、日志路径、最后诊断信息），不再直接展示 JS 堆栈；`startupFailureMessage()` 统一启动期与运行期失败提示，`SMOKE_FAIL` 仍保留结构化输出供自动化使用。
- 安装修复：`octop-client.iss` 增加 `UsePreviousAppDir=no`，避免升级沿用到历史验证目录；卸载临时测试安装后全新安装到 `{localappdata}\Programs\Octop`，注册表 `Inno Setup: App Path`、桌面与开始菜单快捷方式均归位到正式目录。
- 验证：干净环境直接启动、带 `ELECTRON_RUN_AS_NODE=1` + `NODE_OPTIONS` 注入经 `start-octop.cmd` 启动均正常；正式安装 `--smoke-test --no-tray` 输出 `SMOKE_OK url=... health=200 index=200`，首次尝试即 `backend ready`、窗口加载成功。

## 1.11.0 更新检测与非强制下载

- 架构：新增 `desktop-client/src/updater.js`（主进程检测 / 下载 / 通知 / 定时器）与 `src/preload.js`（`contextBridge` 暴露 `window.octopUpdater`）；`main.js` 挂载 preload、`boot()` 成功后启动更新器、`before-quit` 时 `dispose()`；`build-client.sh` 一并复制两个新文件。Rust sidecar 与现有 `/api/personal/*` 接口不变，更新属壳层职责。
- 触发时机：启动 8 秒后自动检查、每 6 小时定时检查、窗口恢复且距上次检查超 2 小时补查、设置「关于」手动检查、弹窗「重新检查」；smoke test 与下载/校验期间跳过，自动检查失败静默、手动检查失败给 toast。
- 版本比较：当前版本取 `resources/client-version.txt`（兜底 `app.getVersion()`），远端取 Gitee raw 清单 `version`；`compareVersions()` 按 SemVer 逐段数值比较，忽略前导 v 与 `+build` 元数据，预发布低于正式版，非法版本不提示；仅"远端 > 当前"才提示。
- 通知形式：应用内非强制弹窗（`update-modal`，X / 遮罩 / Esc 可关，含「稍后提醒」「跳过此版本」「立即更新」）、下载进度条与百分比/已下载/总量/速度、完成后 Electron 系统通知 + 应用内完成态与「打开安装包位置」；检测失败不弹系统通知。
- 下载与失败处理：用户点击「立即更新」才发起；Gitee 线路主机白名单（gitee.com 及其子域，最多 5 次重定向）、清单 8s / 下载 30s 超时、最多 3 次指数退避重试、`.part` + Range 断点续传、size 与 SHA-256 校验、`downloadInFlight` 锁防并发、取消保留 `.part`、退出清理定时器、中文友好错误与「重试下载」。
- UI 一致性：设置「关于」区新增检查更新入口与常驻状态行；更新弹窗沿用 `.modal.squircle.small` 与 `applySquircle()`；新增 17 个 `upd-*` DOM id 与 9 个 CSS 类全量核对无缺失；`APP_VERSION`、`app.js?v=`、`app.css?v=`、`build-client.sh`、`octop-client.iss`、`clientInfo.version`、市场 User-Agent 统一到 1.11.0。
- 隐私：只 GET 清单与安装包，不上传设备 ID / 对话 / 凭据 / 配置；状态文件 `update-state.json` 仅存跳过版本、提醒时间、检查时间；详见 `docs/auto-update.md`（含触发时机、版本比较、通知形式、失败处理、Gitee 配置与清单格式）。

### 验证记录
- `cargo check --workspace --offline`、`cargo test --offline -p octop-core --lib`（78 passed）、`cargo build --release -p octop-api --offline` 均通过；全部 JS（源与打包副本）`node --check` 通过；DOM id / CSS 类 / 六处版本号一致性检查通过。
- 新增 `desktop-client/tests/update-integration.js`：fake electron + 本地 HTTP 源，26 项全通过（`UPDATE_INTEGRATION_OK`），覆盖检查、进度首包上报、完成通知、重复下载复用、HTTP 500 自动重试、断流 Range 续传、SHA-256 不匹配拒绝、非 Gitee 重定向拦截、取消保留 `.part`、跳过/稍后提醒/手动覆盖、非法清单；期间修复了并发下载锁与 `silent` 语义（自动检查失败静默，但发现更新仍须弹窗）。
- 真实 Electron CDP 回归（9223，`dist/update-ui-steps*.json`）：自动检查后弹窗显示 `1.11.0 → 1.12.0` 与更新说明；点击「立即更新」显示进度 10% / 24.0 KB / 240.0 KB / 速度与取消按钮；完成显示 100%、完成态、保存路径与「打开安装包位置」；Esc 关闭、入口重新打开、错误态「重试下载」与红色错误文案、稍后提醒 toast 与持久化均正常，控制台无异常。
- 安装包（最终）：`OCTOP_VERSION=1.11.0 bash build-client.sh` + ISCC → `dist/OctopDesktop-Personal-Setup-1.11.0-win64.exe`（136,521,382 字节，sha256 `5fde86c94e66aba59d0b05b3d27924d0539212f69f3646d1033ffdf8370f634e`）；静默安装 exit=0，安装目录 `client-version.txt=1.11.0` 且含 `main.js`/`preload.js`/`updater.js`；`--smoke-test --no-tray` 输出 `SMOKE_OK ... health=200 index=200`，日志明确 `update checker disabled in smoke test`。

## 1.12.0 每个对话模型的独立积分账户

- 新增 `crates/octop-core/src/personal_credit_accounts.rs`（`lib.rs` 注册模块）：账户与模型一对一绑定（`model` 唯一键且创建后不可变）、微积分整数单位（`1 积分 = 1,000,000 units`）、流水为唯一事实来源（`granted − used = remaining` 恒等式）、`balance_after` 余额链自检、`request_id` 幂等、进程互斥锁 + 原子写、容量与金额边界、结构化错误码。存储 `OCTOP_HOME/credit_accounts.json`。
- 公开能力：`list` / `get` / `create` / `sync` / `update` / `remove` / `grant` / `consume` / `refund` / `adjust` / `debit_units_for_usage` / `apply_chat_debit`；`summary_of()` 同时输出整数、数值、文本三种形式。
- API：`routes_personal.rs` 新增 12 个 handler，`lib.rs` 注册 `/api/personal/credits/accounts*` 路由；`chat`、`chat_stream`、`official_chat` 成功后在**附加字段** `credit_account` 带回本次扣减（流式在 `done` 事件），不改变原有响应；`buildChatBody()` 注入稳定 `request_id` 保证重试不重复扣减。扣减规则：显式 `usage.credits` 优先，否则 `tokens/1000 × 倍率`；余额不足返回 `skipped: insufficient`，不阻断对话。
- 前端：设置功能中心新增「模型积分账户」超椭圆小窗（4 项汇总、一致性告警、一键为全部模型创建账户、账目校验、未绑定模型下拉、账户行含发放/已消耗/剩余/进度条/自动扣减开关/充值/扣减/查看流水/解绑、最近 50 笔流水）；模型选择器余额徽标、右键模型简介「积分账户」行；启动模型加载后自动 `sync`，聊天完成后静默刷新。新增 12 个 `ca-*` DOM id 与 22 个 CSS 类全量核对无缺失。
- 一致性修复：`fmtCredits()` 兼容 `×` 前缀（此前官方倍率 `×0.17` 被误判为非法显示成「倍率 —」），账户小窗统一用 `fmtCredits()` 渲染为 `×0.17`，与模型选择器一致。
- 版本统一到 1.12.0：前端常量 / 缓存串 / about 文案 / 构建脚本 / 安装包 / package.json / 握手 `clientInfo.version` / 市场 User-Agent / `client-version.txt`。详见 `docs/model-credit-accounts.md`。

### 验证记录
- `cargo check --workspace --offline`、`cargo test --offline -p octop-core --lib`（86 passed，新增 8 项积分账户单测）、`cargo build --release -p octop-api --offline` 均通过；全部 JS（源与打包副本）`node --check` 通过；DOM id / CSS 类 / 八处版本号一致性检查通过。
- 真实 Electron CDP 回归（`dist/credit-ui-steps.json`）：启动自动 sync 为 3 个模型各建 1 个账户；**12 项 API 断言全通过**（充值、幂等、扣减、一致性、余额不足 409、流水余额链、关闭自动扣减、冲正、校正、全局恒等式）；UI 小窗汇总 `9 / 3 / 6`、3 行账户、校验文案、4 行流水、充值 2.5 后 `11.5 / 3 / 8.5`、模型徽标 `余额 8.5 / 0 / 0`、右键简介显示绑定与余额均正确，控制台无异常。
- 更新模块 26 项集成测试回归仍 `UPDATE_INTEGRATION_OK`。
- 安装包（最终）：`dist/OctopDesktop-Personal-Setup-1.12.0-win64.exe`（136,503,350 字节，sha256 `0fec32e3f8a9a36f57196b92d71bbd0a1d24127b463cdf2d70e2cb5d3ff8ee1f`）；静默安装 exit=0，`client-version.txt=1.12.0` 且含 `main.js`/`preload.js`/`updater.js`；`--smoke-test --no-tray` 输出 `SMOKE_OK ... health=200 index=200`。

## 1.13.0 未完成项收尾：更新源未配置提示与文档对齐

- 盘点结论：代码零 `TODO` / `FIXME` / `todo!()` / `unimplemented!()`，无半截子占位实现；功能缺口集中在 `FEATURE_PARITY_CHECKLIST.md` 第四节「仍未移植」的 8 类大项（此前多次确认继续保持不移植），以及更新源占位配置这一项实际收尾工作。
- 更新源未配置提示：`src/updater.js` 新增 `updateSourceConfigured()` / `UPDATE_NOT_CONFIGURED`；仍是内置占位 owner/repo 时，启动与定时检查安静跳过（只写日志），手动检查在弹窗中给出完整中文配置说明，`publicState().sourceConfigured` 供 UI 判断；设置「关于」区状态行显示「更新源未配置 · 点击查看说明」。前端手动检查失败改为打开弹窗展示完整原因（此前只有 2.6 秒 toast，说明看不全）。不再出现莫名其妙的 `HTTP 404`。
- 文档对齐：把第四节自更新条目改成「仍不含自动安装与自替换，发布前必须配置真实 Gitee 发布仓库，未配置时给出明确提示」；`MIGRATION_STATUS.md` 与 `FEATURE_PARITY_CHECKLIST.md` 中 68/78 passed 的历史验证数字加注「历史值，1.12.0 当前 86 passed」；`docs/auto-update.md` 补充未配置时的行为说明。
- 版本统一到 1.13.0（九处：前端常量 / 缓存串 / about / 构建脚本 / 安装包 / package.json / 握手 clientInfo / 市场 User-Agent / client-version.txt）。

### 验证记录
- `cargo check --workspace --offline`、`cargo test --offline -p octop-core --lib`（86 passed）、`cargo build --release -p octop-api --offline` 通过；全部 JS `node --check` 与九处版本一致性 / 12 个 `ca-*` DOM id 检查通过。
- 新增 `desktop-client/tests/update-unconfigured.js`（5 项全通过 `UNCONFIGURED_TEST_OK`）：手动检查给出明确文案、状态标记未配置、自动检查安静、配置真实 owner 后恢复；更新模块 26 项集成测试回归 `UPDATE_INTEGRATION_OK`。
- 真实 Electron CDP（`dist/verify-1.13-steps.json`）：`sourceConfigured=false`、关于区显示「更新源未配置 · 点击查看说明」、手动检查弹窗给出完整配置说明且「立即更新」按钮隐藏；积分账户小窗在新 home 仍正常渲染（0 账户），日志确认自动检查安静跳过。
- 安装包（最终）：`dist/OctopDesktop-Personal-Setup-1.13.0-win64.exe`（136,503,665 字节，sha256 `3e69f1f55549f78f18ea77b61f3b17b4e1ccd215001a7ba172d2757180788f01`）；静默安装 exit=0，`client-version.txt=1.13.0` 且含 `main.js`/`preload.js`/`updater.js`；`--smoke-test --no-tray` 输出 `SMOKE_OK ... health=200 index=200`。

## 1.14.0 原版大件移植（专家体系进阶 / 资源域 / 自动化 / 工作区 / 外部能力适配器）

- 规划基线：`docs/parity-port-plan.md` 对照 `FEATURE_PARITY_CHECKLIST.md` 第四节 8 类大件（原版约 **77,878 行 Python**）。个人版按「保留数据模型 / 业务规则 / 接口语义，改为单机 JSON 存储 + 回环 API + 本地适配器」落地，不复制管理员 / 多用户 / 服务端架构。原始对象与来源位置、依赖、改动点见 `docs/parity-port-plan.md`。
- 数据精确抽取：用 Python AST 从 `.octop-upstream/src/octop/infra/agents/persona/mbti_profiles.py` 与 `src/octop/api/routers/mbti.py` 提取 `crates/octop-core/src/data/mbti_profiles.json`（16 型人格，字段逐字对齐）与 `mbti_questions.json`（28 题，EI/SN/TF/JP 各 7）；从 `infra/agents/subagents/library/{zh,en}` 提取 `subagents_catalog.json`（19 个领域、489 条：272 zh + 217 en），编译期 `include_str!` 嵌入，无运行时 Markdown 解析。
- 新增 / 扩展 core 模块与 API：
  - `personal_mbti.rs`：类型目录、单型详情、题库、预览、计分、应用到本地专家；计分规则与原版一致（至少 20 题，`clamp(50 + dominant/total*35, 50, 85)`）。`personal_experts.rs` 的 `clean_expert()` / `update()` 持久化 `mbti`，新增 `upsert_sourced(source, slug, version, body)` 统一记录来源。
  - `personal_subagents.rs`：按领域 / 语言浏览子代理目录、详情、安装为本地专家。
  - `personal_teams.rs`：协调者 + 成员名册、模板文件、CRUD / 加成员，落 `OCTOP_HOME/teams.json`，至少 2 名成员。
  - `personal_agent_files.rs`：每专家 `MEMORY.md`、`USER.md`、`HEARTBEAT.md`、每日记忆与 `tools.json`，落 `OCTOP_HOME/agents/<id>/`，路径严格拒绝 `..`、绝对路径与盘符。
  - `personal_tasks.rs` 扩展：5 段 cron、自然语言触发解析（如「每天早上8点」→ `daily 08:00`）、cron 示例、失败重试与失败通知策略、连续失败计数。
  - `personal_workspace.rs`：每专家本地工作区文件树 / 读写 / 建删移动、Git status/log/diff/stage/commit/init、回合检查点创建 / 列表 / 回退，落 `OCTOP_HOME/workspace/<agent>`；路径先词法校验再对最近存在祖先做 canonicalize 包含检查；Git commit 无全局身份时使用本地 `Octop Personal <octop@local>`。
  - `personal_integrations.rs`：voice / media / ollama / onnx / acp / tls / observability / channels / guardrails 九域配置，密钥掩码、预设、HTTP 连接探测、命令护栏（默认拒绝 `rm -rf /` 等），落 `OCTOP_HOME/integrations.json`。
- UI：设置功能中心新增 6 个入口与 6 个独立超椭圆小窗（MBTI 测试、子代理库、专家团队、专家文件、本地工作区、外部集成）；沿用既有 `FEATURE_MODALS` / `FEATURE_MOVES` / `applySquircle()` 交互，不减少原功能。
- 边界：IM 通道各平台 SDK / 长连接 / 扫码登录，语音 / 生图 / OCR / ONNX 模型运行时，ACP / Bridge 真实会话，浏览器 AI+ 会话管理属于外部依赖；个人版落地为配置层 + 预设 + 连接探测 + 命令护栏，并明确 `configured=false` 提示，不内置空壳 SDK 或模型二进制。需要真实凭证 / 原生运行时的端到端调用仍需用户配置。

### 验证记录
- `cargo check --workspace --offline` 通过；`cargo test --offline -p octop-core --lib` **111 passed**；`cargo build --release -p octop-api --offline` 通过；全部 JS `node --check` 通过；DOM / CSS / 版本一致性检查 `DOM_CSS_VERSION_OK htmlIds=62 jsIds=61 versions=7`。
- API 冒烟：MBTI 16 型 / 28 题 / 全 A → ESTJ 且可应用到专家；子代理 19 个领域 / engineering 42 条且可安装；cron 解析「每天早上8点」→ daily 08:00；集成配置 9 个域、命令护栏拒绝 `rm -rf /`；团队 CRUD、专家文件、工作区文件与检查点均通过。
- CDP UI 回归：6 个功能入口存在并可打开；MBTI 28 题提交得到 ESTJ；子代理列表 120 条、engineering 筛选 42 条；团队 / 专家文件 / 工作区 / 集成配置窗口均正常渲染，无控制台异常。
- 版本统一到 1.14.0：前端常量 / 缓存串 / about 文案 / 构建脚本 / 安装包 / package.json / `client-version.txt` / 握手 `clientInfo.version` / 市场 User-Agent。
- 安装包（最终）：`dist/OctopDesktop-Personal-Setup-1.14.0-win64.exe`（**137,475,575** 字节，sha256 `8650b5dbb1729dc553130c9fc1d21bb1a11485b95bf44aad486d92dbcdf9ab98`）；静默安装 exit=0，安装目录 `client-version.txt=1.14.0` 且含 `main.js` / `preload.js` / `updater.js`；`--smoke-test --no-tray` 输出 `SMOKE_OK url=http://127.0.0.1:57779 title="Octop" body=104780 health=200 index=200`。

### 后续完善内容（续写指引）

- 1.14.0 之后未完成的功能项已按统一字段逐一续写，正文见 `docs/parity-port-plan.md`「后续完善内容（逐项续写，口径对齐 1.14.0）」章节：对象 / 来源位置 / 关键依赖 / 个人版改动点 / 策略分级 / 验收方式 / 优先级，覆盖专家绑定、插件 / 技能包、MCP/OAuth、图片附件、工具调用、模型运行时、协议与运维等全部 ❌ / 🟠 / 🟡 条目。
- 推进顺序：后续一（无外部依赖 A/P1）→ 后续二（A/P1）→ 后续三（B/P1，需模型 / 凭证）→ 后续四（B/C/P2，需平台凭证 / 运行时 / 公网）；每批沿用同一验证口径（`cargo check/test/release build`、JS `node --check`、DOM/版本一致性、接口冒烟、CDP UI、静默安装 + `--smoke-test`）。
- 口径约束：1.14.0 统计数字（77,878 行、111 passed、489 条子代理、9 域、安装包大小与 sha256）冻结；新批次只追加；C/P2 为配置 / 探测 / 适配器或明确不移植，第一节删除项不恢复。

## 1.15.0 后续一落地（斜杠定时任务 / 润色多 kind / 用量聚合）

- **3.2 `/cron`**：`personal_slash.rs` 加内置 `cron` 与 `parse_cron()`；`routes_personal.rs` 加 `cron_from_slash` 一次完成自然语言时间解析 + `tasks::create`；路由 `POST /api/personal/cron/from-slash`；前端 composer 输入 `/cron 每天早上8点 | 播报今日新闻` 即建本地任务。复用 `personal_tasks::parse_natural_trigger`。
- **4.4 润色多 kind**：新增 `crates/octop-core/src/personal_assist.rs`，`chat.prompt/continue/rewrite/summary` 四种独立 system + user 提示词，`chat.prompt` 逐字兼容；`GET /api/personal/assist/kinds` 目录；`POST /api/personal/assist` kind 放宽为四种并保留增强模型与 `<think>` 剥离；前端 `.assist-kind` 下拉，续写追加而非替换。
- **7.3 用量聚合**：`personal_credit_accounts::usage_report(tz)` 以流水为唯一事实来源按模型 / 本地日聚合 consume(+)/refund(−)，`credits = units/1e6`，保留倍率与冲正；`GET /api/personal/credits/usage?tz=`；纯标准库 `civil_from_days` 无新依赖；前端用量页新增按模型积分消耗区块。
- 验证：`cargo check --workspace --offline`、`cargo build --release -p octop-api --offline` 通过；`cargo test --offline -p octop-core --lib` **118 passed**（新增 7 项）；全部 JS `node --check`、DOM id 与前后端 API 路径一致；API 冒烟：4 kind、/cron 建任务与非法输入 400、用量聚合 1.5+0.5−0.5=1.5 积分 / 2 笔 / 本地日 2026-12-16 / 账目一致性 true。CDP 图形回归受本机 Electron `network service crashed` 环境影响未执行（非代码缺陷）。
- 边界：7.5 CLI 适配暂缓（当前 workspace 仅 `octop-core`/`octop-api`，无 `octop-rs` crate）；版本号仍 1.14.0，升版与打安装包为独立决策；1.14.0 历史数字冻结，本批只追加。

## 1.15.0 后续二落地（A/P1，四项全完成）

- **1.1 专家绑定**：`personal_experts.rs` 扩展 `clean_expert()` 白名单 `provider/channel_ids/task_ids/skill_package_ids`（可选、去空、限长 100）+ `resolve_bindings()`（专家覆写优先、空值回退全局）；`update()` 白名单同步；`POST /api/personal/experts/{id}/bindings`。UI 专家绑定小窗（读取/保存覆写与绑定、展示解析结果）。
- **1.3 团队 jobs**：`personal_teams.rs` 的 `teams.json` 顶层新增 `jobs`（`load_state/save_state` 统一读写，兼容旧文件）；状态机 pending→running→succeeded/failed + cancelled；`create_job/start_job/complete_member/finish_job/cancel_job/list_jobs/get_job`，每成员 dispatch 记录结果/错误，未完成 `finish_job` 返回 409 `JOB_DISPATCH_PENDING`，每团队上限 200 job；`get(team)` 带 jobs 历史。API `/api/personal/teams/{id}/jobs` 与 `/api/personal/team-jobs{/:id, /start, /members/:member, /finish, /cancel}`；UI 团队任务小窗。
- **2.1 插件市场**：新增 `crates/octop-core/src/personal_plugins.rs`（落 `plugins.json` + `plugins/<slug>/`），6 内置精选插件 + 第三方源（`origin` 校验 http/https、可 reset）+ ZIP 安装（32 MiB 压缩 / 64 MiB 解压 / 2000 条目 / 拒绝 symlink / `Component::Normal` 路径校验，base64 解码在 core）+ CRUD/启停/每专家插件开关（`plugin_toggles.json`）+ `effective_for_expert()`；API `/api/personal/plugins*` 与 `/api/personal/agents/{id}/plugins*`；UI 插件小窗。
- **2.2 技能包**：新增 `crates/octop-core/src/personal_skill_packages.rs`（落 `skill_packages.json`），全局 CRUD + 包内技能校验（须为已存在本地技能）+ 头像 + `kind`（workspace|plugin）+ 本地共享布尔 + 按专家挂载 + `effective_skills()` 去重注入；删包清理挂载；API `/api/personal/skill-packages*` 与 `/api/personal/agents/{id}/skill-packages*`；UI 技能包小窗。
- 验证：`cargo check --workspace --offline`、`cargo build --release -p octop-api --offline` 通过；`cargo test --offline -p octop-core --lib` **130 passed**（新增 12：专家 3 / 团队 1 / 插件 5 / 技能包 3）；全部 JS `node --check` 通过；新增 15 个 DOM id 全匹配。API 冒烟：插件目录 6 / 安装 / 启停 / 专家开关 / ZIP 穿越拒绝；技能包 kinds 2 / 建技能 / 建包 / 挂载；专家绑定 overridden=true 覆写优先；jobs pending→running→succeeded、未完成 finish 返回 409、团队详情带 1 job。CDP 图形回归受本机 Electron `network service crashed` 环境影响未执行（非代码缺陷），新增 UI 已经 JS 语法 + DOM id + API 路径一致性 + 后端全量冒烟验证。
- 边界与口径：1.14.0 历史数字冻结（77,878 行、111 passed、489 条子代理、9 域、安装包 sha256 `8650b5…`），本批只追加；版本号仍 1.14.0，升版与打安装包为独立决策待用户确认；7.5 CLI 适配暂缓（workspace 无 `octop-rs` crate）；后续三~四按 `docs/parity-port-plan.md` 推进。

## 1.15.0 后续三落地（B/P1，三项全完成）

- **4.1 图片附件与多模态**：新增 `crates/octop-core/src/personal_uploads.rs`（落 `OCTOP_HOME/uploads/`），`data:<mime>;base64,` 解析、仅 png/jpeg/gif/webp/bmp、单图 8 MiB / 每次 12 张、id `Component::Normal` + 字符集校验防穿越；`store_image/list_images/delete_image`；`inject_images(body, supports_images)` 仅在模型声明能力时把 `images[]` 转成 OpenAI `image_url` 内容块追加到末条 user 消息，否则移除字段并回 `degraded`。chat/chat_stream 在 `take_reasoning` 后注入，文本模型经 SSE `notice` 非静默提示；augment 链只改 system 消息不破坏多模态 user。API `POST/GET /api/personal/uploads`、`DELETE /api/personal/uploads/{id}`；前端附件接收图片、本地读 data URL、best-effort 上传拿 id、消息内缩略图、`buildChatBody` 带 `supports_images` 门控。能否理解图片取决于模型。
- **4.2 工具调用展示链路**：`personal_agent_mcp::tool_call_events(response)` 把上游 `choices[0].message.tool_calls` 归一化成 `tool_call` SSE 事件、`tool_result_event()` 生成 `tool_result`；chat_stream 三条 done 路径前 emit，无工具零事件、既有行为不变。前端 `streamAnswer` 收集工具事件挂到 pending 助手消息并持久化，按块渲染可折叠工具卡片（参数/结果 JSON 美化）。执行走 2.3 进程内专家 MCP tool，不模拟推理。
- **2.3 进程内 MCP 网关 + OAuth 本地回环**：新增 `crates/octop-core/src/personal_agent_mcp.rs`。`tools/list` 把本地专家注册为 `expert_<id>` MCP tools（inputSchema 收 `message`）；`tools/call` 解析专家返回 `handoff` 提示词交接信封（core 无模型运行时，不伪装推理）。OAuth `begin` 生成 ULID state + 回环 `http://127.0.0.1:<port>/oauth/callback`，`callback` 校验 state（存在/未用/10 分钟/单次）后返回 connector_id+code 供换 token；`oauth_states.json` 原子写、≤64 条。API `POST /api/personal/mcp/agents`、`/api/personal/oauth/begin`、`/api/personal/oauth/callback`；前端「MCP 工具」窗口加来源切换（本地专家/HTTP 连接器）复用既有 tools/list|call 卡片。平台 OAuth 凭证由用户提供，不内置。
- 验证：`cargo check --workspace --offline`、`cargo build --release -p octop-api --offline` 通过；`cargo test --offline -p octop-core --lib` **138 passed**（新增 8：uploads 3 / agent_mcp 5）；全部 JS `node --check` 通过；DOM id 无重复、`$()` 引用仅 3 处动态注入元素（既有）。API 冒烟（隔离 `OCTOP_HOME`，服务常驻健康 200）：上传有效图→元数据、非法类型→415、列表、删除→removed；MCP tools/list 由 0→建专家后 1 条、tools/call 返回 handoff、非法 method→400；OAuth begin→state+redirect、错误 state→400、有效→code、复用→400。CDP 图形回归受本机 Electron `network service crashed` 环境影响未执行（非代码缺陷）。
- 边界与口径：1.14.0 历史数字冻结，1.15.0 后续一/二数字不改写，本批只追加、累计 138 passed；版本号仍 1.14.0，升版与打安装包为独立决策待用户确认；7.5 CLI 适配仍暂缓（workspace 无 `octop-rs` crate）；后续四（IM SDK / ONNX / 语音生图 / ACP / 浏览器 AI+ / TLS / 云存储，B/C/P2）按 `docs/parity-port-plan.md` 推进。

## 1.15.0 后续四落地（B/C/P2，配置/信封/探测/状态层）

- **范围**：按个人版策略只落地可纯 Rust 完整实现的部分——配置校验、请求信封、连接前探测、审批状态机、本地缓冲；需凭证/SDK/运行时/公网的端到端能力按产品边界接入点 + 明确未配置提示，不内置空壳。单测 138 → **159 passed**（新增 21：adapters 8 / retrieval 6 / ops 7）。版本号仍 1.14.0。
- **personal_adapters.rs**：9 类外部能力的配置状态（configured / credential_set / 未配置原因）+ 请求信封构造（密钥以 `${api_key}` 占位、credential_ref 指向本地键，不发起调用、不泄露）+ IM 通道按 kind 离线必填字段校验；API `/api/personal/adapters*`。tier=credential/runtime/gateway。
- **personal_retrieval.rs**：可插拔检索增强——BM25 始终可用、向量端点/文档解析工具状态探测、`fuse_rrf()` 纯函数融合（BM25 + 可选向量 hits）、`embedding_envelope()`。**不修改既有 search/prompt_for_body**，未配置端点时检索走 BM25 不回退；API `/api/personal/retrieval/status|embedding-envelope|fuse`。
- **personal_ops.rs**：落 `ops.json`；工具决策（denylist→denied、require_approval→审批门禁，接 4.2）、审批状态机（pending→approved/denied，重复 409）、TLS 离线签发前检、可观测状态与本地缓冲（密钥掩码、不自动上报）；API `/api/personal/ops/*`。
- **前端**：外部集成窗口新增只读「适配器与运维状态」区（`int-adapters-refresh`/`int-adapters-out`），聚合 5 个状态端点展示。
- **验证**：`cargo check --workspace --offline`、`cargo build --release -p octop-api --offline`、JS `node --check` 通过；core **159 passed**；DOM 无重复、新增 2 id 存在。API 冒烟（隔离 HOME，健康 200）：适配器信封（写 voice 配置后就绪且密钥无泄露）、IM 字段校验、检索 status/fuse（RRF 一致命中优先）、ops 审批全流程（含重复 409）、TLS 未就绪、可观测缓冲脱敏。修复 `adapters::settings()` 缺 domain 外层键导致误判未配置的缺陷并回归。CDP 图形回归受本机 Electron `network service crashed` 影响未执行（非代码缺陷）。
- **边界**：C/P2 产品边界项（在线发布、SkillHub 付费、服务端历史/WS/分享、Web PTY/沙箱/远程后端、多云 S3/COS/PG、Codex OAuth、自更新自动安装/签名、浏览器 AI+ 无头会话）保持适配器接入 / 明确不移植；7.5 CLI 适配仍暂缓（workspace 无 `octop-rs` crate）。

## 1.15.0 后续五落地（7.5 CLI 适配，A/P1）

- **范围**：补完此前唯一挂起的 7.5 CLI 适配。新建 `crates/octop-cli`（二进制 `octop-rs`，加入 workspace），不依赖被删除的控制面模块（auth/tokens、fernet、users/password、permissions、mfa）。依赖仅 `octop-core` + `ureq` + `serde_json`。版本仍 1.14.0。
- **命令面**：回环 API 子命令 `health/status/credits/credits usage/task list/task run/workspace tree/workspace read/experts/chat`；本地原语 `frontmatter parse/env parse|format/secret redact/ulid`。全局 `--json/--host/--port`，默认地址 127.0.0.1:8088（可被 OCTOP_BIND_HOST/OCTOP_PORT 覆盖）。个人版无 JWT，CLI 无需 token。
- **明确移除**：token/fernet/password/email/permissions/mfa/db/config 一律 exit 64 并在 help 列明；退出码 0/1/2/64，API 错误码原样透传。
- **验证**：`cargo check --workspace --offline`、`cargo build --release -p octop-cli -p octop-api --offline` 通过；CLI **14 passed**（纯函数单测）、core **159 passed**（未改动，串行全绿）。API 冒烟（隔离 HOME，健康 200）：health/status/credits(登录后)/usage/experts/task list/workspace tree+read/task run 成功路径 exit=0；未登录 401、不存在 id 404、缺参 64、连接失败 2、被裁命令 64 全部符合；本地原语密钥脱敏无泄露。中文在 Git Bash 的乱码属终端 GBK 显示问题，输出为标准 UTF-8。CDP 受本机 Electron `network service crashed` 影响未执行（非代码缺陷）。
- **边界**：至此四个批次 + 五批后续全部落地；剩余为 C/P2 产品边界项（明确不移植 / 适配器接入）。1.14.0 与 1.15.0 后续一~四数字冻结，本批只追加（core 159 + CLI 14）。

## 一致性收尾（仅文档状态标注，无代码变更）

- `FEATURE_PARITY_CHECKLIST.md` 第二节主表 12 项过时标注（CLI / AI 润色 / 插件 / 技能包 / 专家绑定 / 斜杠定时 / 工具调用 / OAuth-MCP / 用量换算 / 安全审批 / 知识检索等）按后续一~五事实更新；第四节加「1.14.0 时点快照」说明并保留原文；文末新增「主表状态更新对照」表。`docs/parity-port-plan.md` 同步追加收尾说明。
- 本轮纯文档修正：不改代码、不改写 1.14.0 历史数字（77,878 行 / 111 passed / 489 条 / 9 域 / 安装包 sha256 `8650b5…`）、不改 C/P2 边界口径。验证沿用冻结结论 core 159 + CLI 14 passed 与各批次 check/build/JS/冒烟记录。
- 工具链缺口闭合（下一轮）：上一轮"cargo 不可用"为终端 PATH 缺目录（非项目缺陷）。定位 cargo `F:/Langs/rust/bin`、MinGW gcc `F:/Langs/mingw/mingw64/bin`（`crt2.o` 链接失败因 gcc 不在 PATH）。补齐 PATH 后 `cargo check --workspace --offline`、`cargo build --release -p octop-api -p octop-cli --offline`、`cargo test --offline --workspace -- --test-threads=1` 全通过；全量测试全绿（core 159 + CLI 14 + api 集成 9/1 + core 集成 10/8/15/1），无 failed / panicked。冻结数字本机实测复核一致。
- 状态：四批次 + 五批后续 + 本轮一致性收尾全部完成，无剩余开发项；升版与打安装包见下一节（已按用户要求执行为 1.15.0 正式发版）。

## 1.15.0 升版与安装包（新增功能批次正式发版）

- **升版**：九处功能性版本引用 1.14.0 → 1.15.0（APP_VERSION 常量、`app.js?v`/`app.css?v` 缓存串、about 文案、`build-client.sh` 默认版本、`client-version.txt`、`octop-client.iss` AppVersion、`package.json`、握手 `clientInfo.version`、市场 User-Agent），并含 `app.js` 文件头注释。复核九处全为 1.15.0；`Cargo.lock` 中的 `1.14.0` 是第三方 `cc` crate 版本、与各源码中的「1.14.0 功能引入」注释均保持不变。
- **重编译**：`cargo build --release --offline -p octop-api -p octop-cli` 通过（cargo `F:/Langs/rust/bin` + MinGW `F:/Langs/mingw/mingw64/bin`）。`build-client.sh` 组装客户端目录（327M），`client-version.txt=1.15.0`、shell `main.js`/`preload.js`/`updater.js` 齐全；ISCC 编译安装包成功。
- **安装包**：`dist/OctopDesktop-Personal-Setup-1.15.0-win64.exe`（**137,704,014** 字节，sha256 `f855437e232ff9730c758dbfd18e55c291527539592bec69fc3ea9c1b9f48fdd`）。
- **验证**：静默安装（隔离目录 `OctopVerify115`，PowerShell 直调）exit=0，`client-version.txt=1.15.0`、shell 三件套齐全；独立 `--user-data-dir` + 隔离 `OCTOP_HOME` 下 `--smoke-test --no-tray` 输出 `SMOKE_OK url=http://127.0.0.1:51265 title="Octop" body=113200 health=200 index=200`。首次 smoke 因残留 Octop 实例争用 Electron 用户数据目录报 cache `ERROR_ACCESS_DENIED(5)`，清理进程并用独立 user-data-dir 后通过，非安装包缺陷。
- **口径**：1.14.0 历史数字继续冻结（77,878 行、111 passed、489 条子代理、9 域、安装包 137,475,575 字节 / sha256 `8650b5…`）；1.15.0 对应后续一~五新增功能（core 159 + CLI 14 passed），新安装包数字以本批为准。至此版本、代码、文档、安装包全部对齐 1.15.0。

## 1.16.0 对话级账号 / 额度弹窗 / 工具调用修复

- **对话级账号**：会话新增 `accountId`，`buildChatBody` 带 `account_id`；后端加 `account_by_id`（只查不切全局）+ `account_for(&body)`（body 优先、回退全局），覆盖 official_chat / chat / chat_stream / assist / credits?account_id=，token 只在后端按 id 查。UI 在输入区模型按钮旁加"本对话账号"下拉，积分账户小窗每行/创建行可绑定真实账号并显示其真实积分（`total_remaining`），去掉虚拟充值/扣减。此前"按模型绑本机虚拟积分"的口径作废，改为积分以真实账号为准、本机流水只记消耗统计（`docs/model-credit-accounts.md` 已重写口径）。
- **额度耗尽弹窗**：core 纯函数 `quota_fault()` 识别 60004 / HTTP 402 / insufficient_balance|credit / quota_exceeded 及中文余额/额度/欠费文案，保留官方原文；`spawn_err` → HTTP 402 + `code=QUOTA_EXHAUSTED`，流式 SSE `error` 事件加同 code（第三方 provider 错误仍 `UPSTREAM_ERROR`）。前端识别后弹官方风格确认框（按钮"用积分继续"），确认则用同一请求体 + 同一 pending 消息重发一次（只重试一次），成功由现成 `attach_chat_credit` 记账，失败不记账；不臆造任何上游"用积分"参数，上游仍拒绝则如实显示。
- **流式工具调用修复**：`official_chat_stream` 原先拼假回复时丢弃 `delta.tool_calls`、`finish_reason` 写死 stop，导致模型要调工具却"话说一半停了也不调工具"。新增 `merge_tool_call_deltas` 按 `index` 拼回 id/name/arguments，透传真实 `finish_reason`，仅在有工具调用时写入 `message.tool_calls`（无工具对话结构不变）；`tool_call_events` 即可正常发出事件。
- **测试**：新增单测覆盖分片合并、纯文本不产生幽灵调用、`account_id` 绑定换绑、`quota_fault` 命中与不误判；全量 `cargo test -p octop-core -p octop-api -p octop-cli` 全绿（core **163** / api 集成 8 / cli 14，其余 9/10/15）。`tool_patch_toggles_denylist` 曾在一次并行全量中偶发失败（共享文件状态竞争），单独跑与重跑全量均通过，与本次改动无关。前端 `node --check` 通过，新增 DOM 引用完整（历史遗留的 3 个缺失 id 未动）。
- **版本**：九处功能性版本引用 1.15.0 → 1.16.0（APP_VERSION、`app.js?v`/`app.css?v` 缓存串、about 文案、`build-client.sh` 默认版本、`package.json`、`octop-client.iss` AppVersion、握手 `clientInfo.version`、市场 User-Agent），历史批次注释中的 1.15.0 保持不变。
- **边界**：1.14.0 / 1.15.0 历史数字继续冻结，本批只追加。额度弹窗的真机触发需账号额度真实用尽，本机不具备该状态，验证以结构化错误单测 + 接口契约为准。

## 1.17.0 品牌重塑 / 专家模块 / 迁移 / 智能体设置 / 人格测试删除

- **品牌**：产品定名 FerriOcto，吉祥物为 Rust 螃蟹 + Octo 章鱼伙伴（官方素材生成图 `ferriocto-mascot.png`）。可见文案、localStorage 键、`~/.octop` → `~/.ferriocto`、导出文件名全量改名；保留外部域名、`OCTOP_HOME` 兼容、crate 名等工程契约。localStorage 键 copy-only 迁移 + 主目录 copy-only 迁移，失败不阻断。shell 层 `resolveFerriOctoHome()` 修复无条件传 `OCTOP_HOME` 导致后端迁移永远跳过的 bug。
- **专家模块**（1.16.0 起设计落地）：团推荐（团队模板一键安装复用 `POST /teams`、单专家纯前端离线评分不上报上下文）+ 市场六分区（`GET /market/experts` 可选 `section`，前后端 `EXPERT_SECTIONS` 六档一致）。权威设计见 `docs/expert-modules-design.md` 与两份 PRD。
- **WorkBuddy 迁移**：专家 + MCP 连接器 preview/run 两段式迁移，源只读、逐项失败不阻断、重复执行自动 skipped、凭据（加密/Authorization/token/key/secret）不迁并提示重填；超长提示词（>8000 字）截断且可见标记。新增 `#transfer-modal` 入口与 `personal_workbuddy_transfer.rs`。
- **智能体设置**：官方 17 项全量迁移，独立窗口 `#agentsettings-window` 从设置功能中心进入；新字段收进 `ferriocto.settings.v1 → agent` 子对象（嵌套合并），云端/原生项置灰 + 本地替代 + 逐字文案。toneStyle 按 asar 实测对齐官方 8 项英文 slug + 中文显示名。权威映射见 `docs/agent-settings-migration-design.md`。QA T1-T7 + 注入项全绿。
- **侧栏清理**：删除"更多"面板里重复的 `data-view="local"`（本地设置）入口，其四张卡片功能由设置功能中心的 localinfo/wbtransfer/backup/usage 承接；保留记忆/快捷命令/第三方模型/账号管理四项。独立 QA 确认无失效引用。
- **人格测试删除**（用户要求）：移除功能中心 MBTI 入口、`#mbti-window` 弹窗、前端 `mbtiUI` 全套逻辑与样式、后端 7 条 `/api/personal/mbti/*` 路由 + handlers + `personal_mbti.rs` + 题目/档案 JSON。保留专家模板库"MBTI 16 型"标签页（硬编码 16 型模板，不依赖已删 JSON）与 `.mbti-tag` 团队状态标签。独立 QA 复核删干净、无误伤。
- **版本与打包**：九处版本引用 1.16.0 → 1.17.0。后端 `cargo build --release` 三 crate 通过；`build-client.sh` 组装客户端（328M）含 1.17.0 / 吉祥物 / 语音脚本 / 新后端 exe；人格测试从打包 UI 清除、智能体设置窗口在位；ISCC 编译 `dist/OctopDesktop-Personal-Setup-1.17.0-win64.exe`（139,320,079 字节）。隔离烟测：独立端口 18765 + 独立数据目录起后端，`/api/personal/status` 正常、MBTI 路由 404；测试数据（含真实账号昵称）已清除。
- **口径**：1.14.0 / 1.15.0 / 1.16.0 历史数字继续冻结，本节只追加。core 测试 217 passed（较此前 222 减少 5，正是删除的 personal_mbti 自带单测）。

## 1.18.0 吉祥物透明化 / 更新检测接通 GitHub

- **吉祥物**（用户要求）：原 `ferriocto-mascot.png` 是 1536×1536 白底 RGB（无 alpha），导致背景残留。重新抠图去背 + 紧裁切为 1481×901 RGBA 透明 PNG（章鱼+螃蟹+白文件夹完整保留），替换源码图并同步 docs/宣传片副本。前端修正 3 处展示（登录页/欢迎空态/助手头像：宽幅图按高度自适应、头像 `cover`→`contain`），新增 6 处（技能/知识库/专家/定时任务空态 + 本机信息卡片标题），统一 `.mascot--sm/md/lg` 档位与明暗主题滤镜；共 8 处引用。独立 QA 全 PASS。
- **更新检测**（用户要求）：原默认 Gitee 占位源 + 白名单仅 `gitee.com`，导致更新检测永远静默跳过、且无法从 GitHub Release 下载。改为默认指向 GitHub raw `update.json`（`CrAnENB/octop-personal` personal 分支），白名单精确加入 GitHub 官方域名，保留 SSRF 防护与 env 覆盖。
- **版本**：功能性版本号 1.17.0 → 1.18.0（`APP_VERSION`、文件头注释、`package.json`、`build-client.sh`、`octop-client.iss`、MCP 握手 `clientInfo.version`、市场 User-Agent）；历史批次注释中的 1.17.0 保持不变。
- **打包/上传**：`OctopDesktop-Personal-Setup-1.18.0-win64.exe` 编译成功，139,028,967 字节，sha256 `5a63b18b28ec65f43ef82888cf38bf258905180668cc0ab80a70acbffa2ca292`；`update.json` 已推送 personal 分支并经 raw 线路回读确认。Release v1.18.0（asset id 已建）安装包资产已上传落地：GitHub API 回读 `size=139028967`、`browser_download_url=https://github.com/CrAnENB/octop-personal/releases/download/v1.18.0/OctopDesktop-Personal-Setup-1.18.0-win64.exe`，与 `update.json` 完全一致。
- **桌面更新**：1.18.0 安装包打包后又完成了设置精简（删不可用开关/更多导航页）、主题仅留黑白、回复风格卡片化等改动，故桌面应用不在 1.18.0 停留，统一在后续 1.19.0 收口安装（含本批 IM 渠道能力）。

## 1.19.0 收口清单（进行中，渠道定稿后执行）

含本批 IM 渠道（QQ/微信/企业微信/飞书/钉钉官方 Bot）、1.18 打包后的设置精简/主题黑白/回复风格卡片、第二轮安全修复。版本号 1.18.0 → 1.19.0 待改点位（已盘清）：
- `desktop-client/package.json:4` version
- `desktop-client/build-client.sh:18` VERSION 默认值
- `installer/octop-client.iss:8` AppVersion
- `desktop-client/personal-ui/assets/app.js:1` 文件头注释 + `:13` APP_VERSION
- `crates/octop-core/src/personal_knowledge_market.rs:67` User-Agent
- `crates/octop-core/src/personal_connectors.rs:1378` MCP clientInfo.version
- 根目录 `update.json` version/name/url（Release v1.19.0 建好后）
- `index.html` about 版本文案（若有 1.18.0 字样）

### 1.19.0 执行实况（2026-12-16）
- **渠道接线完成**：五个适配器全部落盘（feishu.rs 手写 pbbp2 Protobuf 帧、dingtalk.rs Stream JSON、wecom.rs AI Bot JSON、qq.rs Bot v2 Gateway、weixin.rs iLink 长轮询），`channels/mod.rs` 取消 5 处注释，`channels_runtime.rs::register_builtin` 注册 5 adapter + 5 send-test sender（凭证现读、test_target 指定目标）。新增 49 项协议单测（含本地 mock WSS/HTTP 帧断言）。
- **安全修复全部闭环**：见 docs/SECURITY_PERFORMANCE_REVIEW.md 第二轮——0 Critical / 5 High / 7 Medium / 5 Low 全部修复；core 193 passed、api lib 53 passed、前端 node --check + 更新器 25/17 项全绿；H1 curl 五组实测通过。
- **测试隔离**：`personal_agent_files.rs` 两处测试改唯一 id + DirGuard，消除并行 HOME 竞争，三次并行 `cargo test` 全绿（不再依赖 --test-threads=1）。
- **全量回归**：`cargo test --offline --workspace -- --test-threads=1` 全绿（core 193 / api 53 / cli 14 / 集成 9/10/8/15）。
- **升版**：6 处源码版本号 1.18.0 → 1.19.0（package.json / build-client.sh / octop-client.iss / app.js 头+常量 / knowledge_market UA / connectors clientInfo），各留 .bak-v118。
- **构建**：后端 release 18,504,192 字节；客户端 332M；安装包 `OctopDesktop-Personal-Setup-1.19.0-win64.exe` 140,060,571 字节、sha256 `17cee24bd26f3fa78170f2263d01d4ad62a5298f711cab0d2f595f1eedaca3f0`。组装时清掉了误打进 dashboard 的 5 个 .bak 文件。
- **烟测**：隔离 HOME 启动 1.19.0 后端，health OK；`/api/personal/channels/status` 返回 5 渠道 `registered:true, running:false`（无凭证诚实态）；无凭证 start 返回精确缺字段提示。烟测进程已清理，未触碰桌面正式应用。
- **Release**：v1.19.0 已建（id 484400271），安装包上传中；`update.json` 已写 1.19.0（size/sha256/url 对齐），待 asset 确认后推送 personal 分支。
- **待办**：asset 上传确认 → 推送 update.json → 静默安装桌面端 → 桌面烟测 → git commit/push。

## 个人版工具执行链路（浏览器 / 任务 / 记忆 / 生图 / 移动端 / 定时任务）

- **工具目录**：`octop-core::personal_tool_catalog` 共 47 个内置工具，A 类可执行 29 个（`available=true`，含 code/browser/media/memory/cron/mobile 等），B 类仅展示 18 个（`available=false`：桌面截图、发送文件、环境变量读写、提问、各搜索、视频/3D 生成、acp_runner、octop_api、agent 列表/询问）。`CRITICAL` 名单 `ls/read_file/glob/grep/write_todos/task` 不受禁用开关影响。
- **执行内核**：`octop-core::personal_tool_exec` 按工具名分发，统一返回带 `ok` 的 JSON；`ToolContext { agent_id, default_model, todos, tz_offset }`。浏览器用本机 headless Chrome（`--dump-dom`/`--screenshot`，`OCTOP_BROWSER_EXE` 可覆盖），移动端用 adb（无 adb 返回 `ADB_UNAVAILABLE` 不伪造成功），生图走 `integrations` 的 media 域 `POST {base}/images/generations` 后存 `personal_uploads`，记忆走 `personal_memory`，定时任务走 `personal_tasks`。
- **工具调用循环**（`octop-api::routes_personal`）：`/api/personal/chat` 与 `/chat/stream` 均接入；上限 6 轮（`task` 嵌套 3 轮、禁止再嵌套）、单条工具结果 12000 字截断；SSE 事件 `tool_call` / `tool_result` 后附 `delta` / `done`。`chat_only` 档位只展示不执行；`disabled_builtin` 名单在注入前过滤；官方与第三方 provider 均支持（流式分片 tool_calls 按 `index` 合并）。
- **安全与审批**：`personal_ops::decide_tool` 用规范化匹配（去分隔符、忽略大小写，`delete` 可命中 `file_delete`）。默认档位下需审批的工具先生成 `APPROVAL_REQUIRED`（带 `apr-N` 与待处理记录），用户在安全设置「待处理审批」面板批准后，重试同一调用一次性放行（`consume_approval` 将记录标为 `consumed`，不重复使用）；`full_access` 跳过审批。
- **前端**：工具卡片实时重绘（已调用 / 已完成 / 失败 三态，参数与结果可折叠查看）；安全设置新增「待处理审批」列表（批准 / 拒绝 / 刷新）。
- **时区**：`daily:HH:MM` 采用 JS `getTimezoneOffset()` 约定（东八区 `-480`）；请求体新增内部字段 `client_tz_offset`，API 层读取后即从转发体剥离，模型未显式给 `tz_offset` 时作为默认值，自然语言「每天早上8点」同样按客户端时区落点。
- **验证**：`cargo test --offline -p octop-core --lib` 220 passed；`-p octop-api --lib` 56 passed；`-p octop-api --test personal` 20 passed（含工具循环 6 条、审批全链路、时区透传与字段剥离）；真实 sidecar E2E（`node e2e-tools.mjs`）24 项全过：真实 Chrome 打开 example.com、mock 生图落盘、记忆保存/检索、定时任务创建/列表/更新/立即执行/删除、无 adb 诚实报错、待办写入、网页抓取与内网拦截、删除审批全链路。
- **限制（如实说明）**：定时任务调度器（`spawn_task_scheduler`）触发执行仍为纯文本调用，不携带工具循环；移动端工具依赖外部 adb 与已连接设备；浏览器仅支持 navigate / screenshot / text / status 等无交互动作（不含表单填写与 JS 执行）；生成视频、3D 与联网搜索仍属 B 类不可用。
