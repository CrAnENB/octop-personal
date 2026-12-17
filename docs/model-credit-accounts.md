# 模型积分账户与对话账号（1.16.0）

> 口径变更（1.16.0）：早期版本这里是「本机虚拟积分账本」（自己 grant 的假积分），既不知道"是谁"、数字也不反映真实扣费。现已改为**积分以真实 WorkBuddy 账号为准**：每个模型账户绑定一个本机已登录账号（`account_id`），显示的余额是去上游查该账号的真实积分；本机只额外记录"每个模型花了多少"的消耗流水，用于统计，不改变上游扣费。对话层面则可为每个会话单独指定用哪个账号发消息、花哪个账号的积分。

每个**单独的对话模型**可绑定一个本机积分账户，账户再绑定一个**真实 WorkBuddy 账号**（`account_id`）；同一个账号可被多个模型共用，共享同一个真实积分池。本机的整数流水记录每个模型的历史消耗，扣减与统计由同一份流水重算，避免出现多处记账不一致。

## 1. 数据模型

存储位置：`OCTOP_HOME/credit_accounts.json`（默认在应用数据目录），原子写入 + 进程内互斥锁，文件权限仅当前用户可读写。

```json
{
  "version": 1,
  "accounts": [
    {
      "id": "ca...",
      "model": "official/<id>",
      "model_id": "<id>",
      "provider": "official",
      "group": "官方模型",
      "label": "<显示名>",
      "credits_rate": "×0.17",
      "account_id": "acc...",
      "account_name": "<该账号昵称，列表时由前端按 id 回填>",
      "auto_debit": true,
      "created_at": 0,
      "updated_at": 0,
      "ledger": [
        { "id": "cl...", "ts": 0, "kind": "grant", "units": 1000000,
          "balance_after": 1000000, "note": "初始额度", "request_id": "",
          "delta_units": 1000000 }
      ]
    }
  ]
}
```

关键约定：

- **绑定关系**：`model` 是唯一键（形如 `official/<id>` 或 `<provider>/<id>`），一个模型最多一个账户；创建后 `model` 不可修改，避免历史流水串到别的模型。账号 id、显示名、分组、倍率、`account_id` 均可编辑（换绑账号只改绑定，不迁移历史流水）。
- **账号绑定**：`account_id` 指向本机已登录的某个 WorkBuddy 账号；留空表示"跟随当前登录账号"。前端按 id 展示昵称与本账号真实余额（来自 `/api/personal/credits?account_id=`，字段 `total_remaining`）；本机不再 grant 假积分作为"可用余额"。`account_name` 不落盘，仅列表时由前端按 `state.accounts` 回填。
- **整数单位**：金额统一用微积分整数存储，`1 积分 = 1,000,000 units`（`UNITS_PER_CREDIT`），避免浮点累加误差；对外展示时格式化为最多 6 位小数。
- **流水为唯一事实来源**：`granted_units = Σ(grant + adjust)`，`used_units = Σ consume − Σ refund`，`remaining_units = granted_units − used_units`。列表、汇总、详情页都用同一 `totals()` 重算，不存可漂移的余额快照。
- **余额链自检**：每笔流水带 `balance_after`，`check_account()` 逐笔重算并比对，手工改文件或旧版本写入的不一致会被 `/verify` 与汇总的 `consistent` 标出。
- **幂等**：`request_id` 去重，同一请求重复提交只记一笔；对话请求体带 `request_id`，网络重试 / 重新生成不会重复扣减。
- **容量边界**：账户数、单账户流水数、标签与备注长度均有上限；金额非法、超范围、负余额、余额不足一律返回结构化错误码（如 `CREDIT_INSUFFICIENT` 409）。

## 2. 接口

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/api/personal/credits/accounts` | 账户列表 + 全局汇总（`accounts`/`summary`/`units_per_credit`） |
| GET | `/api/personal/credits/accounts/summary` | 只要汇总 |
| GET | `/api/personal/credits/accounts/verify` | 账目一致性校验结果 |
| POST | `/api/personal/credits/accounts` | 为模型绑定账户 `{model,label,group,credits_rate,account_id,auto_debit}`（`initial` 已废弃） |
| POST | `/api/personal/credits/accounts/sync` | 按模型清单补齐缺失账户 `{models:[{model,label,group,credits_rate,account_id}]}` |
| GET | `/api/personal/credits/accounts/{id}?limit=50` | 账户详情 + 流水（最新在前） |
| PUT | `/api/personal/credits/accounts/{id}` | 修改 `auto_debit` / `credits_rate` / `label` / `group` / `account_id`（换绑） |
| DELETE | `/api/personal/credits/accounts/{id}` | 解绑账户并删除其流水 |
| POST | `/api/personal/credits/accounts/{id}/grant` | 充值 `{amount,note,request_id}` |
| POST | `/api/personal/credits/accounts/{id}/consume` | 手动扣减 |
| POST | `/api/personal/credits/accounts/{id}/refund` | 冲正（失败调用后回退） |
| POST | `/api/personal/credits/accounts/{id}/adjust` | 额度校正，`amount` 可为负 |

响应中的账户对象同时提供整数单位（`*_units`）、数值（`granted`/`used`/`remaining`）与文本（`*_text`）三种形式，前端一律用 `*_units` 展示，避免精度损失。

## 3. 扣减规则与一致性保证

对话成功返回后（`/api/personal/chat`、`/api/personal/chat/stream`、`/api/personal/chat/official`），后端在**附加字段** `credit_account` 中带回本次扣减结果，不改变原有响应结构：

1. 归一化模型名（无 `/` 前缀时补 `official/`），查绑定账户；找不到、关闭自动扣减、倍率未知或 `usage` 无可用数值时**不扣减也不阻断对话**。
2. 扣减额按优先级取值：`usage` 中显式的 `credits`/`credit`/`cost` 等字段 → 否则 `total_tokens`（或缺省时 `prompt_tokens + completion_tokens`）`/1000 × 倍率`；结果乘 `1e6` 四舍五入为整数。
3. 余额不足时返回 `skipped: "insufficient"`（含 `requested_units` 与 `remaining_units`），不记负余额、不影响对话输出。
4. 追加一笔 `consume` 流水，写入 `balance_after` 与 `request_id`，原子落盘后返回 `debited_units`/`used_units`/`remaining_units`。
5. 流式接口在 `done` 事件里带上同样的 `credit_account`；前端收到后刷新账户列表与余额徽标。

因此「积分扣减」与「余额统计」始终来自同一条流水：`used` 与 `remaining` 是流水的派生量，不单独维护计数器，二者恒满足 `granted − used = remaining`。

## 4. 前端

- 设置 → 功能中心 → **模型积分账户**（超椭圆独立小窗）：4 项汇总卡片、账目一致性告警、为全部模型创建账户、校验账目一致性、刷新、按未绑定模型下拉创建账户（可填初始积分）、账户列表（发放/已消耗/剩余、消耗进度条、余额过低标红、自动扣减开关、充值/扣减/查看流水/解绑）、最近 50 笔流水（时间、类型、增减、余额、备注）。
- 模型选择器：每个模型项显示 `余额 …` 徽标，余额为 0 时弱化；右键模型简介新增「积分账户」一行，显示剩余、已消耗与账户 id。
- 启动完成且模型加载后自动 `sync`，保证可用模型都有对应账户；聊天完成后静默刷新账户，模型弹层若打开则同步重绘徽标。
- 前端不自行计算余额，只展示后端 `*_units`，避免双份账本。

## 5. 隐私与边界

- 账户数据只在本机落盘，不上传、不进入日志；日志不打印流水内容。
- 与 `/api/personal/credits`（上游账号总积分）是两套独立概念：本功能是**本机按模型的记账与统计**，不改变上游扣费。
- 不包含：跨设备同步、余额预测/封顶策略、上游账单对账、自动充值、按会话/按用户分账、签名防篡改（仅做一致性检测）。

## 6. 验证要点

- 单元测试：版本化存储、金额解析、绑定唯一性与不可变、幂等、余额不足拒绝、冲正/校正、汇总恒等式、人为破坏 `balance_after` 后 `consistent=false`、sync 去重、聊天自动扣减计算、`account_id` 绑定与换绑持久化。
- 接口冒烟：绑定 → 充值 → 扣减 → 重复 request_id → 余额不足 → 一致性校验 → 流水顺序与余额链 → 解绑。
- UI 回归：小窗渲染、汇总、创建/同步、开关自动扣减、换绑账号、真实积分展示、流水展示、模型徽标与右键简介。

## 7. 对话级账号与额度耗尽弹窗（1.16.0）

### 7.1 每个对话单独指定账号

- **数据**：会话对象新增 `accountId`（`newSession`/`normalizeSession` 均处理），空值表示"跟随当前登录账号"；每个会话记住自己用哪个账号发消息、花哪个账号的积分。
- **请求**：`buildChatBody` 带上 `account_id`；后端 `account_for(&body)` 优先按 body 里的 id 取账号（`account_by_id` 只查不切全局登录），没有才回退到当前登录账号。覆盖 `official_chat`、`chat`/`chat/stream` 官方分支、`assist`、`credits?account_id=`。token 始终只在后端按 id 查，前端从不接触。
- **UI**：聊天输入区模型按钮旁新增"本对话账号"下拉（跟随登录 + 全部已登录账号），切对话时随 `updateChatSub` 刷新；模型积分账户小窗的创建行与每行新增"绑定账号"下拉，余额列显示该账号真实积分，去掉了虚拟的充值/扣减按钮。

### 7.2 额度耗尽 → 用积分继续

- **识别**：上游对免费模型频控返回 HTTP 429 + `{"code":6004,"msg":"您的使用量已超出频率限制，将在 {time} 重置，您也可以切换其他模型继续使用。"}`（旧版为 60004）。后端纯函数 `quota_fault()` 识别 6004/60004、HTTP 402、`insufficient_balance`/`insufficient_credit`、`quota_exceeded`，以及中文"余额不足/额度已用/免费额度/积分不足/欠费"等；命中后把上游 JSON 信封里的 `msg` 抽成纯文案（`human_upstream_message`），其它错误返回 `None`，行为不变。
- **真实机制（2026-12-17 实测更正）**：上游没有"用积分继续"的请求字段。官方客户端的做法是把模型从**免费变体切到付费变体**再发——映射写在 `/v3/config` 的 `data.productFeaturesConfig.ModelRateLimitCap.lines[]`：`{freeId:"hy4flash-free", paidId:"hy4flash", allowPaidSwitch:true, displayName:"Hy4 flash"}`。后端从同一份 `/v3/config` 响应里提取该映射，放进 `GET /api/personal/official/models` 的 `paid_switches` 字段（`[{free_id, paid_id, display_name}]`）。实测：`hy4flash-free` 返回 429/6004，`hy4flash` 返回 200 且 usage 带 `credit` 计费。
- **传递**：非流式错误由 `spawn_err` 转成 HTTP 402 + `{"error":{"code":"QUOTA_EXHAUSTED","message":纯文案}}`；流式在 SSE `error` 事件上加 `code: "QUOTA_EXHAUSTED"`。第三方 provider 分支的普通错误仍为 `UPSTREAM_ERROR`，不受影响。
- **交互**：前端 `streamAnswer` 把 error 事件的 `code` 带到异常对象。`requestAssistant` 识别后查 `paid_switches`：有付费变体时弹「免费额度已用完」+ 上游原文 + 「是否消耗积分使用付费版「Hy4 flash」继续本次调用？」，按钮「消耗积分继续」；确认后把 `model`/`body.model`/`pending.model`/`state.model`/`session.model` 一并切到 `official/<paidId>` 并 `updateModelUI()`，丢弃失败前的零星内容，用**同一请求体（仅换 model）**重发一次；没有付费变体时退回原请求重发（标题「免费额度已用完」、按钮「用积分继续」）。只重试一次；取消按普通错误处理。非流式 404 回退路径同样处理。
- **记账衔接**：重试走同一条 `/api/personal/chat/stream`，成功后由 `attach_chat_credit` 按返回的 `usage` 记本机消耗流水；失败的那次不记账。真实积分由上游按该账号结算（实测 usage.credit=0.25），本机流水只用于统计。
- **真机验证（2026-12-17）**：本地 sidecar 实测 `GET /api/personal/official/models` 返回 `paid_switches:[{"free_id":"hy4flash-free","paid_id":"hy4flash","display_name":"Hy4 flash"}]`；`POST /api/personal/chat/stream` 用 `official/hy4flash-free` 收到 `{"type":"error","code":"QUOTA_EXHAUSTED","message":"您的使用量已超出频率限制…"}`（无 JSON 信封）；同链路 `official/hy4flash` 返回 200 + `done` 事件。

### 7.3 验证

- 单测：`quota_fault` 命中 60004/402/insufficient_balance 且保留原文，对 20000/transport 等普通错误返回 `None`；流式工具调用分片合并（与本次同时修复的"工具调用丢失"共用测试模块）。
- 全量：`cargo test -p octop-core -p octop-api -p octop-cli` 全绿（core 163 / api 集成 8 / cli 14，其余集成 9/10/15）；`node --check` 通过，新增 DOM 引用完整。
- 真机：额度耗尽弹窗需真实账号额度用尽才能端到端触发，本机无此状态；验证以结构化错误单测 + 接口契约为准。
