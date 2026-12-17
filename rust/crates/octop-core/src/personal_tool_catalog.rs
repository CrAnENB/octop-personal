//! Built-in agent tool catalog for the personal edition (Rust port).
//!
//! Mirrors upstream `src/octop/infra/agents/settings/tool_catalog.py`:
//! [`BUILTIN_TOOL_CATALOG`] (50 entries, grouped by category), critical tools
//! that can never be disabled, and the A/B capability split used to decide
//! what is actually sent to the model.
//!
//! * **A class** (`available = true`, 32 entries) has a real execution kernel
//!   in the personal edition (`personal_tool_exec`). These are injected into
//!   `body["tools"]` in OpenAI function-calling format and are executed by the
//!   agent loop in `routes_personal`.
//! * **B class** (`available = false`, 18 entries) has no execution kernel
//!   here. They are never injected; only a consolidated "unavailable"
//!   note is appended to the system message so the model does not attempt
//!   to call them.
//!
//! Three personal-edition additions sit alongside the upstream catalog:
//! `shell` (real command execution in the agent workspace, gated by
//! `guardrails.require_approval`), `office_read` and `office_write` (docx /
//! xlsx / pptx text extraction and generation). `delete` (scoped file
//! deletion) remains the kernel that `guardrails.require_approval`
//! `"file_delete"` matches. Every other name/category pair matches upstream
//! one-for-one.

use serde_json::{json, Value};

/// A single built-in tool definition.
#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    /// Standard JSON Schema (type:object, properties, required) used as the
    /// `function.parameters` of an OpenAI function-calling tool.
    pub input_schema: Value,
    /// True only for tools with an execution kernel (A class).
    pub available: bool,
}

fn obj(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

fn str_prop(description: &'static str) -> Value {
    json!({"type": "string", "description": description})
}

/// Tools that must stay enabled: a `disabled_builtin` denylist entry naming
/// one of these is ignored. Mirrors upstream `CRITICAL_TOOLS`.
pub const CRITICAL: &[&str] = &["ls", "read_file", "glob", "grep", "write_todos", "task"];

pub fn critical_tools() -> &'static [&'static str] {
    CRITICAL
}

pub fn is_critical(name: &str) -> bool {
    CRITICAL.contains(&name)
}

/// The full 50-entry catalog, aligned with upstream BUILTIN_TOOL_CATALOG
/// plus `shell`, `office_read` and `office_write`.
pub fn catalog() -> Vec<ToolDef> {
    vec![
        // ── filesystem / orchestration ──────────────────────────────────
        ToolDef {
            name: "ls", category: "filesystem",
            description: "列出目录中的文件与子目录。",
            input_schema: obj(json!({
                "path": str_prop("要列出的目录路径，默认为工作区根目录"),
            }), &[]),
            available: true,
        },
        ToolDef {
            name: "read_file", category: "filesystem",
            description: "读取一个文本文件的完整内容。",
            input_schema: obj(json!({
                "path": str_prop("要读取的文件路径"),
            }), &["path"]),
            available: true,
        },
        ToolDef {
            name: "write_file", category: "filesystem",
            description: "创建或覆盖一个文本文件。",
            input_schema: obj(json!({
                "path": str_prop("要写入的文件路径"),
                "content": str_prop("要写入的完整文本内容"),
            }), &["path", "content"]),
            available: true,
        },
        ToolDef {
            name: "edit_file", category: "filesystem",
            description: "对已有文件做精确的文本替换。",
            input_schema: obj(json!({
                "path": str_prop("要编辑的文件路径"),
                "old_string": str_prop("需要被替换的原始文本"),
                "new_string": str_prop("替换后的新文本"),
            }), &["path", "old_string", "new_string"]),
            available: true,
        },
        ToolDef {
            name: "glob", category: "filesystem",
            description: "按通配符模式查找匹配的文件路径。",
            input_schema: obj(json!({
                "pattern": str_prop("glob 匹配模式，例如 src/**/*.rs"),
                "path": str_prop("搜索的起始目录，默认为工作区根目录"),
            }), &["pattern"]),
            available: true,
        },
        ToolDef {
            name: "grep", category: "filesystem",
            description: "在文件内容中搜索匹配的字符串或正则。",
            input_schema: obj(json!({
                "pattern": str_prop("要搜索的字符串或正则表达式"),
                "path": str_prop("搜索的目录或文件路径，默认为工作区根目录"),
            }), &["pattern"]),
            available: true,
        },
        ToolDef {
            name: "delete", category: "filesystem",
            description: "删除指定的文件或目录（受安全档位审批约束）。",
            input_schema: obj(json!({
                "path": str_prop("要删除的文件或目录路径"),
            }), &["path"]),
            available: true,
        },
        ToolDef {
            name: "shell", category: "filesystem",
            description: "在智能体工作区目录内执行一条系统命令（Windows 用 cmd /C，macOS/Linux 用 sh -c），返回退出码与标准输出/错误输出。受安全档位约束：默认需用户审批，命中拒绝清单的命令会被拦截，单次超时受 guardrails.max_shell_timeout_sec 限制。",
            input_schema: obj(json!({
                "command": str_prop("要执行的命令文本，例如 dir 或 python -V"),
                "cwd": str_prop("可选，工作区内的相对子目录，默认为工作区根目录"),
                "timeout_sec": json!({"type": "integer", "description": "可选超时秒数，不超过 guardrails.max_shell_timeout_sec，默认取该配置值"}),
            }), &["command"]),
            available: true,
        },
        // ── office documents ────────────────────────────────────────────
        ToolDef {
            name: "office_read", category: "filesystem",
            description: "读取工作区内的办公文档并提取文本：支持 .docx（段落文本）、.xlsx（各工作表逐行单元格）、.pptx（按页提取文本），以及 .txt/.md/.csv/.json 等纯文本文件。",
            input_schema: obj(json!({
                "path": str_prop("工作区内的文件路径，例如 reports/季度报告.docx"),
                "sheet": str_prop("可选，仅读取指定名称的工作表（xlsx 有效）"),
                "slide": json!({"type": "integer", "description": "可选，仅读取指定页码（pptx，从 1 开始）"}),
            }), &["path"]),
            available: true,
        },
        ToolDef {
            name: "office_write", category: "filesystem",
            description: "在工作区内生成办公文档：根据标题与段落生成 .docx；根据工作表数据生成 .xlsx；根据每页标题与要点生成 .pptx。",
            input_schema: obj(json!({
                "path": str_prop("要写入的文件路径（扩展名 .docx/.xlsx/.pptx 决定格式）"),
                "title": str_prop("文档标题（docx 或 pptx 首页标题）"),
                "paragraphs": json!({
                    "type": "array",
                    "description": "docx 的正文段落列表（每项一段）",
                    "items": {"type": "string"},
                }),
                "sheets": json!({
                    "type": "array",
                    "description": "xlsx 的工作表列表：每项 {name, rows}，rows 为二维数组（行 → 单元格，字符串或数字）",
                    "items": json!({
                        "type": "object",
                        "properties": {
                            "name": str_prop("工作表名称"),
                            "rows": json!({"type": "array", "items": json!({"type": "array"})}),
                        },
                        "required": ["name", "rows"],
                    }),
                }),
                "slides": json!({
                    "type": "array",
                    "description": "pptx 的幻灯片列表：每项 {title, bullets}，bullets 为要点字符串数组",
                    "items": json!({
                        "type": "object",
                        "properties": {
                            "title": str_prop("本页标题"),
                            "bullets": json!({"type": "array", "items": {"type": "string"}}),
                        },
                        "required": ["title"],
                    }),
                }),
            }), &["path"]),
            available: true,
        },
        ToolDef {
            name: "write_todos", category: "orchestration",
            description: "维护当前会话的待办事项列表，适合把多步骤任务拆成清晰清单并跟踪进度。每次调用传入完整列表并覆盖上一次。",
            input_schema: obj(json!({
                "todos": json!({
                    "type": "array",
                    "description": "完整的待办事项列表",
                    "items": json!({
                        "type": "object",
                        "properties": {
                            "content": str_prop("待办事项内容"),
                            "status": json!({
                                "type": "string",
                                "enum": ["pending", "in_progress", "completed", "cancelled"],
                                "description": "状态，默认 pending"
                            }),
                        },
                        "required": ["content"],
                    }),
                }),
            }), &["todos"]),
            available: true,
        },
        ToolDef {
            name: "task", category: "orchestration",
            description: "委派一个独立子任务给子智能体执行，返回子智能体的结果。适合可并行或需要专注上下文的子任务。",
            input_schema: obj(json!({
                "description": str_prop("子任务的简短说明，用于展示"),
                "prompt": str_prop("交给子智能体执行的完整任务描述"),
                "subagent_type": str_prop("子智能体类型（可选）"),
            }), &["description", "prompt"]),
            available: true,
        },
        // ── harness builtins ────────────────────────────────────────────
        ToolDef {
            name: "current_time", category: "misc",
            description: "获取当前 UTC 时间（ISO 8601 字符串与 Unix 毫秒）。",
            input_schema: obj(json!({}), &[]),
            available: true,
        },
        ToolDef {
            name: "web_fetch", category: "web",
            description: "抓取一个公开 URL 的网页内容并转成文本。",
            input_schema: obj(json!({
                "url": str_prop("要抓取的公开 http/https URL"),
            }), &["url"]),
            available: true,
        },
        ToolDef {
            name: "browser_use", category: "web",
            description: "通过本机 Chrome/Edge 浏览器（无头模式）访问公网网页：打开页面并返回标题与正文、读取正文、截图、查询状态或关闭会话。登录状态按 profile 保留。仅支持 http/https 公网地址，不访问本机与内网地址；不支持点击、输入与执行脚本。",
            input_schema: obj(json!({
                "action": str_prop("浏览器动作：navigate（打开网页并返回标题与正文）、text（读取当前页面或指定 url 的正文）、screenshot（截图保存到本机）、status（检查浏览器环境）、close（清除该 profile 的页面记录）"),
                "url": str_prop("要访问的公网 http/https 地址；navigate 时必填，text/screenshot 省略时使用当前页面"),
                "window_size": str_prop("截图窗口尺寸，格式 宽,高，默认 1280,900"),
                "profile": str_prop("浏览器配置文件名（仅字母、数字、下划线、连字符，用于保留登录状态），默认 default"),
            }), &["action"]),
            available: true,
        },
        ToolDef {
            name: "desktop_screenshot", category: "web",
            description: "截取桌面屏幕截图。",
            input_schema: obj(json!({}), &[]), available: false,
        },
        ToolDef {
            name: "send_file_to_user", category: "misc",
            description: "把生成的文件发送给用户下载。",
            input_schema: obj(json!({}), &[]), available: false,
        },
        ToolDef {
            name: "read_env_file", category: "misc",
            description: "读取环境变量文件内容。",
            input_schema: obj(json!({}), &[]), available: false,
        },
        ToolDef {
            name: "write_env_file", category: "misc",
            description: "写入环境变量文件内容。",
            input_schema: obj(json!({}), &[]), available: false,
        },
        ToolDef {
            name: "ask_user_question", category: "interaction",
            description: "向用户提出澄清性问题。",
            input_schema: obj(json!({}), &[]), available: false,
        },
        // ── web search (conditionally gated) ───────────────────────────
        ToolDef { name: "tavily_search", category: "web", description: "Tavily 网络搜索。", input_schema: obj(json!({}), &[]), available: false },
        ToolDef { name: "brave_search", category: "web", description: "Brave 网络搜索。", input_schema: obj(json!({}), &[]), available: false },
        ToolDef { name: "deepseek_search", category: "web", description: "DeepSeek 网络搜索。", input_schema: obj(json!({}), &[]), available: false },
        ToolDef { name: "google_search", category: "web", description: "Google 网络搜索。", input_schema: obj(json!({}), &[]), available: false },
        ToolDef { name: "kimi_search", category: "web", description: "Kimi 网络搜索。", input_schema: obj(json!({}), &[]), available: false },
        ToolDef { name: "yuanbao_search", category: "web", description: "元宝网络搜索。", input_schema: obj(json!({}), &[]), available: false },
        ToolDef { name: "searchfree_search", category: "web", description: "SearchFree 网络搜索。", input_schema: obj(json!({}), &[]), available: false },
        // ── media generation ────────────────────────────────────────────
        ToolDef {
            name: "generate_image", category: "media",
            description: "根据文字描述生成图片。使用「设置 → 集成 → 媒体」中配置的默认生图供应商；生成的图片保存在本地上传目录。",
            input_schema: obj(json!({
                "prompt": str_prop("图片描述：主体、构图、风格、光线等"),
                "size": str_prop("可选尺寸，例如 1024x1024，留空由供应商决定"),
                "count": json!({"type": "integer", "description": "生成张数，1-4，默认 1"}),
                "seed": json!({"type": "integer", "description": "可选随机种子"}),
                "watermark": json!({"type": "boolean", "description": "是否添加水印，默认 false"}),
            }), &["prompt"]),
            available: true,
        },
        ToolDef { name: "generate_video", category: "media", description: "生成视频。", input_schema: obj(json!({}), &[]), available: false },
        ToolDef { name: "generate_3d", category: "media", description: "生成 3D 模型。", input_schema: obj(json!({}), &[]), available: false },
        // ── memory ──────────────────────────────────────────────────────
        ToolDef {
            name: "memory_search", category: "memory",
            description: "按关键词或问题搜索本机长期记忆，返回相关记忆条目。",
            input_schema: obj(json!({
                "query": str_prop("搜索关键词或问题"),
                "limit": json!({"type": "integer", "description": "返回条数，1-20，默认 5"}),
            }), &["query"]),
            available: true,
        },
        ToolDef {
            name: "memory_get", category: "memory",
            description: "按 id 读取一条长期记忆的完整内容。",
            input_schema: obj(json!({
                "id": str_prop("记忆条目的 id，可从 memory_search 结果中获得"),
            }), &["id"]),
            available: true,
        },
        ToolDef {
            name: "memory_save", category: "memory",
            description: "把一条信息保存为长期记忆，之后的对话会自动参考。适合保存用户的偏好、事实和长期约定。",
            input_schema: obj(json!({
                "text": str_prop("要长期保存的记忆内容"),
                "tags": json!({
                    "type": "array",
                    "description": "可选标签列表",
                    "items": {"type": "string"},
                }),
            }), &["text"]),
            available: true,
        },
        // ── misc runner / knowledge / api ──────────────────────────────
        ToolDef { name: "acp_runner", category: "misc", description: "运行 ACP 智能体。", input_schema: obj(json!({}), &[]), available: false },
        // ── cron jobs ───────────────────────────────────────────────────
        ToolDef {
            name: "cronjob_list", category: "cron",
            description: "列出本机的定时任务及下次运行时间。",
            input_schema: obj(json!({
                "include_disabled": json!({"type": "boolean", "description": "是否包含已停用的任务，默认 true"}),
            }), &[]),
            available: true,
        },
        ToolDef {
            name: "cronjob_get", category: "cron",
            description: "查看一个定时任务的详情。",
            input_schema: obj(json!({
                "id": str_prop("定时任务 id"),
            }), &["id"]),
            available: true,
        },
        ToolDef {
            name: "cronjob_create", category: "cron",
            description: "创建一个定时任务。触发规则 trigger 支持 cron:<5段表达式>（如 cron:0 9 * * *）、interval:<秒数>（如 interval:3600）、daily:HH:MM（按用户所在时区的本地时间，省略 tz_offset 时自动使用当前客户端时区），或自然语言如「每天早上8点」。",
            input_schema: obj(json!({
                "name": str_prop("任务名称"),
                "prompt": str_prop("触发时发送给模型的提示词"),
                "trigger": str_prop("触发规则：cron:<5段表达式>、interval:<秒数>、daily:HH:MM 或自然语言"),
                "tz_offset": json!({"type": "integer", "description": "可选，daily 时间的时区偏移，采用 JS getTimezoneOffset() 约定（UTC - 本地，东八区为 -480）。省略时使用客户端时区"}),
                "model": str_prop("可选，任务使用的模型；省略时使用当前对话模型"),
                "enabled": json!({"type": "boolean", "description": "是否启用，默认 true"}),
            }), &["name", "prompt", "trigger"]),
            available: true,
        },
        ToolDef {
            name: "cronjob_update", category: "cron",
            description: "更新已有定时任务的名称、提示词、模型、触发规则或启用状态。",
            input_schema: obj(json!({
                "id": str_prop("定时任务 id"),
                "name": str_prop("新名称"),
                "prompt": str_prop("新提示词"),
                "trigger": str_prop("新触发规则：cron:<表达式>、interval:<秒数>、daily:HH:MM 或自然语言"),
                "tz_offset": json!({"type": "integer", "description": "可选，daily 时间的时区偏移，采用 JS getTimezoneOffset() 约定（UTC - 本地，东八区为 -480）。省略时使用客户端时区"}),
                "model": str_prop("新模型"),
                "enabled": json!({"type": "boolean", "description": "是否启用"}),
            }), &["id"]),
            available: true,
        },
        ToolDef {
            name: "cronjob_delete", category: "cron",
            description: "删除一个定时任务。",
            input_schema: obj(json!({
                "id": str_prop("定时任务 id"),
            }), &["id"]),
            available: true,
        },
        ToolDef {
            name: "cronjob_run_now", category: "cron",
            description: "立即运行一个定时任务并返回执行结果。",
            input_schema: obj(json!({
                "id": str_prop("定时任务 id"),
            }), &["id"]),
            available: true,
        },
        // ── knowledge ───────────────────────────────────────────────────
        ToolDef {
            name: "search_knowledge", category: "knowledge",
            description: "在本地知识库中检索相关片段。",
            input_schema: obj(json!({
                "query": str_prop("要检索的问题或关键词"),
                "knowledge_base_id": str_prop("限定检索的知识库 id，可选"),
            }), &["query"]),
            available: true,
        },
        ToolDef { name: "octop_api", category: "misc", description: "调用 Octop 平台 API。", input_schema: obj(json!({}), &[]), available: false },
        // ── mobile (adb) ────────────────────────────────────────────────
        ToolDef {
            name: "mobile_screenshot", category: "mobile",
            description: "截取已连接的 Android 设备屏幕并保存为本地图片。需要通过 adb 连接设备并开启 USB 调试。",
            input_schema: obj(json!({
                "device": str_prop("adb 设备序列号，省略时使用第一台已连接设备"),
            }), &[]),
            available: true,
        },
        ToolDef {
            name: "mobile_tap", category: "mobile",
            description: "点击 Android 设备屏幕上的指定像素坐标。",
            input_schema: obj(json!({
                "x": json!({"type": "integer", "description": "水平像素坐标"}),
                "y": json!({"type": "integer", "description": "垂直像素坐标"}),
                "device": str_prop("adb 设备序列号（可选）"),
            }), &["x", "y"]),
            available: true,
        },
        ToolDef {
            name: "mobile_swipe", category: "mobile",
            description: "在 Android 设备屏幕上从一点滑动到另一点。",
            input_schema: obj(json!({
                "x1": json!({"type": "integer", "description": "起点水平坐标"}),
                "y1": json!({"type": "integer", "description": "起点垂直坐标"}),
                "x2": json!({"type": "integer", "description": "终点水平坐标"}),
                "y2": json!({"type": "integer", "description": "终点垂直坐标"}),
                "duration_ms": json!({"type": "integer", "description": "滑动时长（毫秒），默认 300"}),
                "device": str_prop("adb 设备序列号（可选）"),
            }), &["x1", "y1", "x2", "y2"]),
            available: true,
        },
        ToolDef {
            name: "mobile_launch_app", category: "mobile",
            description: "在 Android 设备上启动指定包名的应用。",
            input_schema: obj(json!({
                "package": str_prop("应用包名，例如 com.android.settings"),
                "device": str_prop("adb 设备序列号（可选）"),
            }), &["package"]),
            available: true,
        },
        ToolDef {
            name: "mobile_ui_dump", category: "mobile",
            description: "导出 Android 设备当前界面的 UI 层级 XML，用于定位控件。",
            input_schema: obj(json!({
                "device": str_prop("adb 设备序列号（可选）"),
            }), &[]),
            available: true,
        },
        ToolDef {
            name: "mobile_handoff_to_user", category: "mobile",
            description: "把移动设备控制权交还给用户。",
            input_schema: obj(json!({}), &[]),
            available: true,
        },
        // ── agents ──────────────────────────────────────────────────────
        ToolDef { name: "agent_list", category: "teams", description: "列出可用的智能体。", input_schema: obj(json!({}), &[]), available: false },
        ToolDef { name: "ask_agent", category: "teams", description: "向另一个智能体提问。", input_schema: obj(json!({}), &[]), available: false },
    ]
}

/// A-class tools only (32 entries): the ones with a real execution kernel.
pub fn available_tools() -> Vec<ToolDef> {
    catalog().into_iter().filter(|t| t.available).collect()
}

/// B-class tool names (18 entries): display-only, never injected.
pub fn unavailable_tool_names() -> Vec<&'static str> {
    catalog().into_iter().filter(|t| !t.available).map(|t| t.name).collect()
}

/// A-class tools still enabled for an agent after applying its
/// `disabled_builtin` denylist. Critical tools can never be disabled.
pub fn enabled_tools(disabled_builtin: &[String]) -> Vec<ToolDef> {
    available_tools()
        .into_iter()
        .filter(|t| is_critical(t.name) || !disabled_builtin.iter().any(|d| d == t.name))
        .collect()
}

/// Render tool definitions into the OpenAI function-calling `tools` array:
/// `{ "type": "function", "function": { name, description, parameters } }`.
pub fn openai_tools(tools: &[ToolDef]) -> Value {
    Value::Array(tools.iter().map(|t| json!({
        "type": "function",
        "function": {
            "name": t.name,
            "description": t.description,
            "parameters": t.input_schema,
        },
    })).collect())
}

/// System-message note listing capabilities that are currently unavailable.
pub fn unavailable_prompt_note() -> String {
    let names = unavailable_tool_names().join(", ");
    format!(
        "注意：以下内置工具能力在当前版本中暂不可用，请勿尝试调用它们：{names}。"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_shape() {
        assert_eq!(catalog().len(), 50);
        assert_eq!(available_tools().len(), 32);
        assert_eq!(unavailable_tool_names().len(), 18);
        assert_eq!(critical_tools(), &["ls", "read_file", "glob", "grep", "write_todos", "task"]);
    }

    #[test]
    fn a_class_has_schema() {
        for t in available_tools() {
            assert_eq!(t.input_schema["type"], "object", "{} missing schema", t.name);
            assert!(t.input_schema.get("properties").is_some(), "{}", t.name);
            assert!(t.input_schema.get("required").is_some(), "{}", t.name);
        }
    }

    #[test]
    fn denylist_keeps_critical() {
        let disabled = vec!["ls".to_string(), "web_fetch".to_string()];
        let enabled = enabled_tools(&disabled);
        let names: Vec<&str> = enabled.iter().map(|t| t.name).collect();
        assert!(names.contains(&"ls"), "critical tool must survive denylist");
        assert!(!names.contains(&"web_fetch"));
    }
}
