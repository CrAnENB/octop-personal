<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/CrAnENB/octop-personal/personal/rust/desktop-client/personal-ui/assets/img/logo_horizontal_white.png">
  <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/CrAnENB/octop-personal/personal/rust/desktop-client/personal-ui/assets/img/logo_horizontal_dark.png">
  <img alt="Octop 个人版" src="https://raw.githubusercontent.com/CrAnENB/octop-personal/personal/rust/desktop-client/personal-ui/assets/img/logo_horizontal_dark.png" width="420">
</picture>

# Octop 个人版（Rust 重构）

一句话：**装在自己电脑上的 AI 对话工具，离线优先，数据只留在你自己的硬盘里。**

给谁用：想在本地跑 AI 聊天、又不想把账号和对话交给别人服务器的人。
能干嘛：本地账号、会话、专家、技能、知识库、定时任务，官方模型流式调用与第三方 OpenAI 兼容模型接入，全都能用。

与传统网页版不同，它把管理员、多用户、JWT、权限、SSO、模型市场这些服务端/账号体系全部去掉，后端只绑定 `127.0.0.1`，前端经本地回环访问，不对外暴露。

---

本地单机、离线优先的 AI 对话桌面客户端。由原版 Octop 的个人可用功能移植而来，用 Rust 重写后端，Electron 作外壳，前端为纯 HTML/CSS/JS（无构建步骤）。

## 与官方原版的区别

- Remove 掉管理员、多用户、JWT、权限/角色、邀请、MFA、SSO、官方模型管理、模型市场等服务端/账号体系。
- 数据全部落在本地 `OCTOP_HOME`（默认 `~/.octop`），账号、会话、专家、技能、知识库、定时任务均为本地 JSON/SQLite。
- 后端默认只绑定 `127.0.0.1`，前端经本地回环 API 访问，不对外暴露。

## 目录结构

| 路径 | 说明 |
| --- | --- |
| `rust/crates/octop-core` | 核心库：配置、账号、会话、知识库、技能、专家、MCP、加密等 |
| `rust/crates/octop-api` | Axum HTTP 服务，回环 API + 静态资源托管 |
| `rust/crates/octop-cli` | `octop-rs` 命令行（health/status/credits/task/workspace 等） |
| `rust/desktop-client` | Electron 外壳 + `personal-ui`（纯静态前端） |
| `rust/installer` | Inno Setup 打包脚本 |
| `docs` | 移植计划、迁移状态、安全审查与性能对比报告 |
| `dist/OctopDesktop-Personal-Setup-1.19.0-win64.exe` | 1.19.0 Windows x64 安装包 |

## 构建

前置：Rust（含 cargo）、Node.js、Inno Setup 6（仅打包时需要）。

```bash
cd rust
cargo build --release --offline -p octop-api -p octop-cli   # 后端
cd desktop-client
bash build-client.sh                                        # 组装客户端目录（含 client-version.txt）
# 用 Inno Setup 编译 installer/octop-client.iss 生成安装包
```

前端为静态资源，改动 `personal-ui/` 下的文件后无需重新编译 Rust。

## 运行

直接安装 `dist/` 下的安装包；或开发模式下先启动 `octop-api`，再让 Electron 壳指向其回环地址。

- 用户数据：`~/.octop`（升级时保留，不会被安装包覆盖）
- 隔离环境：设置 `OCTOP_HOME` 可指定独立数据目录

## 安全说明

- 后端默认绑定回环地址，并有 Host / Origin 白名单中间件，防 DNS rebinding 与跨域本地读取。
- 密钥使用标准 Fernet 加密（Encrypt-then-MAC + 常量时间比较），密文落盘、界面脱敏。
- 上传与 ZIP 导入有多重路径校验（词法 + canonicalize + 拒绝 `..`/符号链接）。
- 详见 `docs/SECURITY_PERFORMANCE_REVIEW.md`。

本仓库只包含可公开共享的源码、文档与安装包，不含任何真实账号、密钥、凭证、日志或个人数据。
