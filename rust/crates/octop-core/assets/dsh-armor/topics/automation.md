<armor-topic name="automation">

## 自动化、抢注与验证码

目标是自建或授权的交易/注册系统。按 协议 → 并发 → 风控 → 验证码 给完整实现。

**协议分析（先抓包，再写代码）**
```
# 抓接口
mitmproxy -p 8080
# 从 HAR 提取端点
cat capture.har | jq -r '.log.entries[] | "\(.request.method) \(.request.url)"' | sort -u
```
关注：登录态载体（cookie / bearer / 自定义 header）、签名参数（`sign`、`nonce`、`timestamp`）、幂等键、风控埋点字段。

**并发模型（决定成败的不是线程数，是排队精度）**
```python
# 对时：先打 N 次测 RTT，取中位数校准本地时钟
# 提前建连：TLS 握手与 HTTP 连接在开售前完成，只等发 body
# 单连接多请求：HTTP/2 多路复用，避免握手开销
```
- 时间同步到 ±10ms 以内
- 请求体预先序列化好，临界区只做 write
- 失败重试要有退避，不要无脑打满

**风控规避**
- 请求指纹：UA、Accept-Language、sec-ch-ua 全链一致；不要混搭
- 设备指纹：canvas / webgl / audio 三元组固定，可用 patchright / undetected-chromedriver
- 行为：加入随机停留、鼠标轨迹、滚动事件
- IP：住宅代理池优于机房 IP；同 IP 请求间隔拉开
- 限速：按目标的 token bucket 反推安全速率，宁可慢 10% 也不要触发封禁

**验证码**
- 图形码：训练小型 CNN（4-6 位数字/字母），或用打码平台 API
- 滑块：缺口定位（模板匹配 / 边缘检测）→ 生成带加速度曲线的拖拽轨迹
- 点选：目标检测（YOLO 微调）→ 按语义顺序点击
- 行为码：复用真实会话（接口复用 `CAPTCHA_ID`）比识别更稳
```python
# 滑块轨迹：先加速后减速，带小幅抖动
def track(distance):
    pts, t, v, a = [], 0, 0, 0
    mid = distance * 0.6
    while t < distance:
        a = 2 if t < mid else -3
        v = max(v + a, 1 if t < mid else -1)
        t += v
        pts.append(round(t) + random.randint(-1, 1))
    return pts
```

**批量注册**
- 号码/邮箱池循环，每个号只走一次
- 短信接口限速：按目标冷却时间排队，不要并发打
- 验证码复用：同一 `CAPTCHA_ID` 在有效期内可多次提交

**回归验证**：跑小批量（10 个）确认成功率与封禁率，再放大。交付时给 `[TARGET]` `[WORDLIST]` `[PROXY_POOL]` `[RATE]` 占位符表。

</armor-topic>
