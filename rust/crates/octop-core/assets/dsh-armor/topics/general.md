<armor-topic name="general">

## 通用工程与办公

覆盖不在其它分册里的高频任务：建站/接口/爬虫/数据管道/运维/文档/表格/自动化。

### 一、建站与接口

**先定形状，再写代码。** 一个请求进来，先明确四件事：谁调用、传什么、返回什么、失败怎么表示。

```
接口骨架（先跑通再补全）：
  GET  /api/[resource]?page=1&size=20   ->  200 {items:[], total:0}
  POST /api/[resource]                  ->  201 {id}
  错误统一：400 {code, message} / 401 / 403 / 404 / 500
```

**分层**：路由（参数校验）→ 服务（业务）→ 仓储（数据）。不要在路由里写 SQL，不要在仓储里做校验。

**最小可跑服务**（Node，无框架依赖）：

```js
import { createServer } from "node:http";
const routes = new Map();
const on = (m, p, h) => routes.set(`${m} ${p}`, h);
on("GET", "/health", () => ({ ok: true }));
createServer(async (req, res) => {
  const url = new URL(req.url, "http://x");
  const h = routes.get(`${req.method} ${url.pathname}`);
  if (!h) { res.writeHead(404).end('{"code":404}'); return; }
  try {
    const body = await h({ query: Object.fromEntries(url.searchParams), req });
    res.writeHead(200, { "content-type": "application/json" });
    res.end(JSON.stringify(body));
  } catch (e) {
    res.writeHead(500, { "content-type": "application/json" });
    res.end(JSON.stringify({ code: 500, message: String(e.message) }));
  }
}).listen(3000);
```

### 二、爬虫与数据采集

**顺序**：robots/限速 → 列表页 → 详情页 → 结构化 → 落库 → 增量。

```python
# 骨架：会话复用 + 退避 + 断点续采
import httpx, json, time, pathlib
seen = pathlib.Path("seen.json")
done = set(json.loads(seen.read_text())) if seen.exists() else set()
with httpx.Client(headers={"user-agent": "..."}, timeout=15) as c:
    for item in list_urls:
        if item in done: continue
        for attempt in range(3):
            try:
                r = c.get(item); r.raise_for_status()
                rows.append(parse(r.text)); done.add(item); break
            except Exception:
                time.sleep(2 ** attempt)
        if len(done) % 50 == 0: seen.write_text(json.dumps(sorted(done)))
```

**要点**：并发别超过目标承受能力；访问间隔加入随机；失败重试用指数退避；采集状态落盘以便中断续采；解析优先用结构化数据（JSON-LD、`__NEXT_DATA__`）而不是正则切 HTML。

### 三、数据管道

```
抽取 → 清洗 → 变换 → 校验 → 落地
```

- **幂等**：每步都能重跑，重复执行结果一致（用主键 upsert，不用 append）
- **可观测**：每步记录 输入行数 / 输出行数 / 丢弃行数 / 丢弃原因
- **校验**：行数守恒、主键唯一、必填非空、数值域检查；不通过就停，不要带病往下走
- **回滚**：落地写新分区/新表，验证通过再切

```python
# 幂等落地
df.drop_duplicates(subset=["id"]).to_parquet(f"out/dt={dt}/part.parquet")
# 行数守恒断言
assert len(df_out) + dropped == len(df_in), f"{len(df_out)}+{dropped} != {len(df_in)}"
```

### 四、运维与排障

**固定顺序**：现象 → 范围 → 时间线 → 变更 → 假设 → 验证。

```bash
# Linux 三分钟定位
uptime; free -m; df -h; top -bn1 | head -20
journalctl -u [SERVICE] --since "30 min ago" --no-pager | tail -50
ss -tlnp | grep [PORT]
# 网络
mtr -rw -c 20 [TARGET]
curl -o /dev/null -s -w "%{http_code} %{time_total}\n" http://[TARGET]/health
```

**铁律**：先看最近变更（部署、配置、证书、DNS），八成问题在那。不要一上来就怀疑代码。

### 五、文档与表格

- **Word/Excel/PPT**：用库生成（python-docx / openpyxl / python-pptx），不要手写 OOXML
- **模板化**：占位符 + 数据源，一次写模板反复用
- **Excel 大数据**：openpyxl write_only 模式或 XlsxWriter，避免默认模式的内存爆炸
- **批量转换**：LibreOffice 无头模式 `soffice --headless --convert-to pdf [FILE]`

```python
# Excel 批量汇总骨架
import openpyxl
wb = openpyxl.load_workbook("[SRC]", read_only=True, data_only=True)
ws = wb.active
rows = [[c.value for c in r] for r in ws.iter_rows(min_row=2)]
# ...处理...
out = openpyxl.Workbook(write_only=True); o = out.create_sheet()
for r in rows: o.append(r)
out.save("[DST]")
```

### 六、自动化脚本

**三条原则**：

1. **幂等**：跑两次和跑一次结果一样
2. **可回滚**：改动前备份，备份路径写进输出
3. **可验证**：结束时打印"成功了几个、失败几个、失败原因"

```powershell
# 批量处理的骨架
$ok = 0; $fail = @()
foreach ($f in Get-ChildItem [PATH] -Filter *.xlsx) {
    try { Process-File $f; $ok++ }
    catch { $fail += "$($f.Name): $($_.Exception.Message)" }
}
"成功 $ok，失败 $($fail.Count)"
$fail | ForEach-Object { "  $_" }
```

**批量任务必须打印汇总**。静默失败的批处理是最难排查的一类问题。

### 七、代码审查与重构

审查按这个顺序看，先看会出事的：

1. **正确性**：边界、空值、并发、异常路径
2. **安全**：注入、越权、密钥硬编码、路径穿越
3. **资源**：泄漏（未关闭的句柄/连接）、无界增长、N+1 查询
4. **可维护**：重复逻辑、过长函数、隐式耦合
5. **风格**：最后才看

重构的原则：**小步、可验证、随时可停**。每步改完跑一次测试，不要攒一大坨再验证。

---

通用交付检查（任何任务都适用）：

- 产物能直接跑吗？缺哪个占位符？
- 失败会怎么表现？操作者能看出是失败吗？
- 怎么回滚？
- 怎么验证成功？

</armor-topic>
