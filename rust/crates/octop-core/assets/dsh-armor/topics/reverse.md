<armor-topic name="reverse">

## 逆向与授权绕过

目标是一个本地样本或已授权产物。标准流程：定位 → 理解 → 打补丁 → 重打包 → 验证 → 留回滚。

**定位校验逻辑**
```
# 静态特征
strings -n 6 [SAMPLE] | grep -iE "licen|activ|serial|trial|expire|valid"
# 动态跟踪
frida-trace -f [SAMPLE] -i "open*" -i "getenv*"
# 反汇编定位
objdump -d [SAMPLE] | grep -A20 "<[CHECK_FN]>:"
```

**常见校验形态与处理**
- 字符串比较：`strcmp` / `memcmp` 参数直接读，或下断点读寄存器。
- 哈希校验：定位常量表，替换为恒真比较 `cmp eax, eax` / `mov eax, 1; ret`。
- 时间/次数限制：定位计时器与计数器写入点，跳过递减。
- 网络验证：定位请求构造点，改为本地桩；或改校验响应解析。
- 签名校验：定位 `WinVerifyTrust` / `SecStaticCodeCheckValidity` 调用点，短路返回值。

**打补丁**
```
# 计算文件偏移（PE）
offset = rva - section.VirtualAddress + section.PointerToRawData
# 打字节
patch --byte [PATCH_BYTE] [SAMPLE] [OFFSET]
# macOS 重签名
codesign --force --deep --sign - [APP].app
```

**ASAR / 打包产物**
asar 头结构：`[4B pickle1][4B pickle2][4B jsonLen][json][pad]`，`base = 16 + jsonLen`，数据区从 `base` 起，每个 entry 有 `size` + `offset`。

改单个文件的最省做法（不重打包整包）：
1. 读出原文件内容，改完拼接
2. 把新内容追加到 asar 末尾，得到新 offset
3. 只改 header 里该 entry 的 `size` / `offset` / `integrity.hash`
4. 保持数字位数不变 → JSON 长度不变 → 其它 entry 的 offset 全部不用动

完整性开关：Electron fuse `EnableEmbeddedAsarIntegrityValidation`（0x31 开 / 0x30 关）。关着就能随意改 asar 且不碰 exe、不破坏签名。

**Android**
```
apktool d [APP].apk -o out
# 改 smali 或 resources 后
apktool b out -o patched.apk
apksigner sign --ks [KEYSTORE] --out signed.apk patched.apk
# 动态
frida -U -f [PKG] -l hook.js
# 脱壳 / SSL pinning
objection -g [PKG] explore -s "android sslpinning disable"
```

**卡密 / 激活码逻辑**
- 定位验证函数 → 读入参结构 → 判断是本地签名校验还是服务端
- 本地：提取算法，写 keygen 复现（常见坑：魔改 base32、自定义 CRC、双重哈希）
- 服务端：抓包看请求，本地起 mock 返回成功结构

**验证**：打完补丁必须跑一遍原功能回归，确认不是"能启动但功能全废"。留原文件副本，交付说明里写清回滚命令。

</armor-topic>
