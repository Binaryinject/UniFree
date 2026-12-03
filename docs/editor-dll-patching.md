# Unity Editor DLL 补丁方法

> **⚠️ 3.0.0 起已废弃。** 本文记录的是 2.x 的二进制补丁方案，相关代码（src-tauri/src/patcher.rs 等）已在 3.0.0 中删除。
> 现行方案见 [fake-licensing-client.md](./fake-licensing-client.md)：不修改任何 Unity 文件，改用本地进程冒充 licensing client。
> 本文仅作历史参考，其中 ULF 生成、签名锚点等内容不再适用。


## 概述

Unity Editor 使用 `Unity.Licensing.EntitlementResolver.dll`（< 6000.7）或
`Unity.Licensing.Client.exe`（>= 6000.7，.NET 10 Native AOT）验证许可证签名。
补丁目标是绕过 `ValidateSignature` 方法，使其接受任何签名的 ULF 文件。

## 版本分界

| Unity 版本 | 目标文件 | 文件类型 | 补丁方法 |
|-----------|---------|---------|---------|
| 2019.x | `System.Security.Cryptography.Xml.dll` + `Unity.exe` | .NET IL DLL + 原生 PE | 替换 DLL + 原生字节级 patch（见下文） |
| 2020 ~ 2022 | `System.Security.Cryptography.Xml.dll` | .NET IL DLL | 替换预编译 DLL |
| 6000.0 ~ 6000.6 | `Unity.Licensing.EntitlementResolver.dll` | .NET IL DLL | 替换预编译 DLL（按 client 发行线 1.17.x / 1.18+ 选择，见下文） |
| **>= 6000.7** | **`Unity.Licensing.Client.exe`** | **Native AOT PE** | **字节级 patch（见下文）** |

---

## Unity 2019.4 原生补丁（`ValidateServerProcess` + `LICENSE SYSTEM` 分发器）

### 背景：2019.4 的许可证校验有两层原生关卡

Unity 2019.4 编辑器启动时的许可证校验链路（2024 年后会双重失败）：

```
Unity.exe
  ├─[关卡 1] LicensingClient::ValidateServerProcess
  │     对 Licensing Client（Hub 共享的 v1.17.4 或编辑器自带的 v1.6.2）做
  │     Authenticode 签名校验（WinVerifyTrust + 与内置 Unity 证书比对）。
  │     其代码签名证书 NotAfter=2024-07-19，过期后校验失败 → 回退 Legacy licensing。
  │     ★ 补丁 P1：把 `cmp edi,9; je`（结果==9 成功）改为 `cmp edi,edi; je`（恒成立），
  │       使编辑器无条件接受 Licensing Client。
  │
  └─[关卡 2] LicensingLegacy / WinILicensingAdapter（原生 C++）
        编辑器原生读取 `C:\ProgramData\Unity\Unity_lic.ulf` 并独立校验其 XML 数字签名
        （原生 RSA 验签，静态链接在 0x143745C70，非 .NET）。失败时错误码 == 2 →
        错误分发器（switch dispatcher）格式化 "Unity license information is invalid." → 编辑器退出。
        ★ 补丁 P2：把分发器读取错误码的 `call [rax+0xD8]` 改为 `xor eax,eax`，
          使错误码恒为 0（成功），不再产生 "license invalid"。
```

### 实现位置

`src-tauri/src/patcher.rs` → `patch_unity_exe_validate_server_process()`

### 补丁一览

| Patch | 位置 | 锚点模式 | 补丁内容 |
|-------|------|---------|---------|
| **P1** | `LicensingClient::ValidateServerProcess` 决策点 `cmp edi,9; je <成功>` | `83 FF 09 0F 84 ?? ?? ?? ?? 49 8B CF 48 8D 15 ?? ?? ?? ?? 80 3C 11 00` | `83 FF 09` → `3B FF 90`（cmp edi,edi; nop，使 je 恒跳成功分支） |
| **P2** | `Licensing` 错误分发器读取错误码 `call [rax+0xD8]` | `48 8B 01 FF 90 D8 00 00 00 83 F8 50` | `FF 90 D8 00 00 00` → `31 C0 90 90 90 90`（xor eax,eax + 4×nop，错误码恒 0） |

- 两个锚点均在 2019.4.40f1（build `ffc62b691db5`）的 Unity.exe 中唯一命中一次。
- P1 补丁后差异为两个相距 2 字节的单字节区（中间 `FF` 不变）：`83 FF 09` → `3B FF 90`。
- P2 补丁后差异为一个 6 字节区：`FF 90 D8 00 00 00` → `31 C0 90 90 90 90`。
- `patch_entitlement_resolver()` 检测到 2019.x 编辑器时，先对 Unity.exe 应用这两个补丁，
  再替换 `System.Security.Cryptography.Xml.dll`；`restore()` 会一并恢复 `Unity.exe.bak`。

> ⚠️ P1+P2 已让编辑器**通过** "LICENSE SYSTEM license invalid" 关卡并进入
> entitlement 解析，但 2019.4 仍有**第三个阻塞点**：编辑器报
> `License is not active (com.unity.editor.ui). HasEntitlements will fail.` →
> `No valid Unity Editor license found.`。
> 根因：替换 `System.Security.Cryptography.Xml.dll` 后，Licensing Client 的
> `UlfLicense.Parse`（新格式）签名校验恒通过，于是 ULF 被按**新格式**解析（读
> `<EntitlementGroups>/<Entitlement>`），而 UniFree 生成的 ULF 是**旧格式**
> （`<Features>`），旧格式的 Feature→entitlement 映射只产出
> `com.unity.editor.legacy.pro` 等 legacy 授权，不含编辑器原生要求的
> `com.unity.editor.ui`，因此 HasEntitlements 失败。

---

## Native AOT 补丁（Unity >= 6000.7）

### 目标文件

```
{Editor}/Data/Resources/Licensing/Client/Unity.Licensing.Client.exe
```

例如：`C:\Program Files\Unity\Hub\Editor\6000.7.0a3\Editor\Data\Resources\Licensing\Client\Unity.Licensing.Client.exe`

### 实现位置

`src-tauri/src/patcher.rs` → `patch_licensing_client()`

### 二进制结构

- PE 格式，约 22MB，~66,000 个函数
- `.text` 节：VA 基址 = `0x1000`，文件偏移 = `0x400`
- **文件偏移 = VA - 0xC00**（即 `VA - 0x1000 + 0x400`）
- `.rdata` 节：VA 范围约 `0x140941000` - `0x141249000`
- `.data` 节：VA 范围约 `0x141249000` - `0x1413cc000`

### 许可证验证流程（逆向分析结论）

```
UlfLicense.Parse()
  → XmlReader.Read()
    → [前置] sub_1404F1360 检查文档含 <Signature> 元素（无签名 ULF 在此被拒）
    → XmlExtensions.ValidateSignature 包装函数 (sub_1404F1C10)
        ↑ ★ 唯一补丁点：函数头 → mov eax,1; ret
        ↑ Parse 调用它但忽略返回值；失败路径通过异常/__debugbreak 中断。
        ↑ 短路后以下整条验证链路不再执行：
      │
      ├─[门控] if (!hasSignature || !checkEnabled) → 跳到 LABEL_14
      │
      ├─ CheckSignature()  → BCryptVerifySignature / NCryptVerifySignature
      │
      ├─ 时间检查 (NotBefore / NotAfter)
      │
      ├─ 公钥比较: sub_1401708C0 (SequenceEqual)
      │   比较 ULF XML 中的 <RSAKeyValue> 与 Unity 内嵌证书公钥
      │   ⚠️ UniFree 使用随机 RSA 密钥对，此比较永远失败！
      │
      └─[LABEL_14] sub_14042AE40(doc, cert, a3=1)
           └─ sub_14042ADC0(doc, cert) ← 早期版本的 P3 目标
```

**单点补丁原理**：Parse 流程在 `sub_140738C80` 中以硬编码 `a3=1` 调用 ValidateSignature
包装函数，但**忽略其返回值**——该函数的失败路径靠抛异常中断。把包装函数头改成
`mov eax,1; ret` 后，整个验证链路全部短路，签名 ULF 原样通过。

### 补丁一览

| Patch | 位置 (函数/指令) | 锚点模式 | 补丁内容 |
|-------|-----------------|---------|---------|
| **P1** | `ValidateSignature` 包装函数 `sub_1404F1C10` 函数头 | `57 56 53 48 83 EC 20 48 8B DA 48 85 DB 74 ?? 48 8B 71 10 40 0F B6 79 18 48 8D 15 ?? ?? ?? ?? 48 39 11 74 ?? 48 8D 15 ?? ?? ?? ?? 48 39 11 75 ?? 48 8B D3` | 函数头 6 字节 → `B8 01 00 00 00 C3`（mov eax,1; ret） |

**单个补丁即为完整方案**。历史版本为 4 补丁（P1 证书链 / P2 门控 / P3 LABEL_14 /
P4 BCrypt），先精简为 P2+P3，再演进为当前的单点包装函数补丁。详见更新日志。

### 已验证版本

| 版本 | 文件大小 | 补丁结果 |
|------|---------|---------|
| 6000.7.0a3 | 22,086,568 bytes | ✅ 单点补丁应用成功（1 个写入点，自动测试验证） |

### 排查方法

#### 日志位置

```
C:\Users\{用户名}\AppData\Local\Unity\Unity.Licensing.Client.log
```

关键日志行：
- `Exception caught while parsing license` — ULF 解析失败
- `System.IO.InvalidDataException: The digital signature is invalid.` — 签名验证失败
- `Processed 0 license files` — 0 个许可证被加载
- `Found 0 entitlement groups` — Editor 收到的结果是 0 个授权组 → 显示 "No valid license"

#### 进程管理

补丁后必须杀掉旧的 Licensing Client 进程再重开 Editor：

```powershell
taskkill /F /IM Unity.Licensing.Client.exe
```

补丁前也应确保没有 Editor 正在使用该文件。

#### 验证补丁是否生效

```bash
exe="path/to/Unity.Licensing.Client.exe"
# P1: 期望 b801010000eb139090
dd if="$exe" bs=1 skip=$((0x40D22B)) count=9 2>/dev/null | xxd -p
# P2: 期望 eb46
dd if="$exe" bs=1 skip=$((0x4F02D9)) count=2 2>/dev/null | xxd -p
# P3: 期望 b801000000c3
dd if="$exe" bs=1 skip=$((0x42A1C0)) count=6 2>/dev/null | xxd -p
```

### 适配新版本的 IDA MCP 工作流

当新版本 Unity 发布，锚点模式可能失效。以下是发现新补丁点的流程：

#### 1. 确认失败点

查看 `Unity.Licensing.Client.log` 中的异常调用栈。`ValidateSignature + 0x565`
这样的偏移可以帮助在 IDA 中定位函数。

#### 2. 定位 ValidateSignature 函数

Native AOT 不保留托管方法名作为符号（`lookup_funcs` 找不到），
需要间接定位：

```
# 搜索关键字符串
mcp__ida__find_string("digital signature")

# 搜索 BCrypt/NCrypt 导入的交叉引用
mcp__ida__xrefs_to(BCryptVerifySignature_thunk_VA)

# 从 xref 回溯到调用者函数，找到 ValidateSignature
```

#### 3. 分析验证流程

```python
# 反编译可疑函数
mcp__ida__decompile(function_VA)

# 查看调用者和被调用者
mcp__ida__callers(function_VA)
mcp__ida__callees(function_VA)
```

#### 4. 找到门控指令（P2 等价物）

在 ValidateSignature 反编译中找：
```c
if ((hasSignature & checkEnabled) == 0)
    goto LABEL_14;  // 跳过签名验证
```

对应的汇编是 `test r1, r2; jz +offset`。

#### 5. 提取锚点字节

```python
mcp__ida__get_bytes(address, size=30)
```

用 IDA 中的确切字节构建通配符模式，然后用测试程序验证唯一性：

```rust
// 临时测试程序：验证锚点在文件中只匹配一次
fn main() {
    let data = fs::read("Unity.Licensing.Client.exe").unwrap();
    let anchor = "新锚点模式";
    let mut off = 0usize;
    let mut count = 0;
    while let Some(m) = find_pattern_at(&data[off..], anchor) {
        println!("Match {}: 0x{:X}", count, off + m);
        count += 1;
        off += m + 1;
    }
    println!("Total: {} (should be 1)", count);
}
```

#### 6. 锚点设计原则

- **唯一性优先**：锚点在 22MB 文件中必须只命中一次
- **保守通配**：对绝对地址（call 偏移、栈偏移）使用 `??`，对寄存器操作码保持精确
- **测试验证**：始终在 .bak（干净副本）上测试，确保所有锚点正确命中
- **上下文包围**：尽量包含目标指令前后足够多的上下文字节
- **避免匹配开头**：`find_pattern` 返回第一个匹配，如果锚点在文件中有多个命中，取第一个会导致补丁错位

### Version-specific hardcoded offsets (for shell/dd manual patching)

以下偏移仅适用于 **6000.7.0a3** 版本的参考，patch.rs 使用锚点模式匹配，
不依赖硬编码偏移：

| Patch | 文件偏移 | 原始字节 | 补丁字节 |
|-------|---------|---------|---------|
| P1 (包装函数) | 0x4F1010 | 5756534883EC20 | B801000000C3 |

---

## 旧版 .NET IL DLL 补丁（< 6000.7）

### 补丁原理

`ValidateSignature` 方法位于 DLL 中，负责：
1. 验证许可证文件的 XML 数字签名
2. 验证 PACL（来自 Unity 服务器）的签名

#### IL 级补丁方法（历史方案，现由就地补丁实现）

> ⚠️ 注意操作码：`throw` 是 **0x7A**，`ret` 才是 0x2A（早期 `tools/patch-dll`
> 的原始字节扫描误用 0x2A，勿再参考）。

1. 搜索错误字符串 `"The digital signature is invalid."` 的 UTF-16 编码
2. 向前搜索 IL 指令模式：`ldstr` (0x72) + `newobj` (0x73) + `throw` (0x7A)
3. 将这三条指令 NOP 掉（替换为 0x00）

```
原始 IL:
  ldstr "The digital signature is invalid."  // 0x72 XX XX XX XX
  newobj InvalidDataException                // 0x73 XX XX XX XX
  throw                                      // 0x7A

补丁后:
  nop                                        // 0x00
  nop                                        // 0x00
  nop                                        // 0x00
```

4. 搜索 `CheckSignature` 字符串
5. 向前搜索 `callvirt` (0x6F) + `brtrue.s` (0x2D) 模式
6. 将 `brtrue.s` NOP 掉（忽略 CheckSignature 返回值）

```
原始 IL:
  callvirt CheckSignature                    // 0x6F XX XX XX XX
  brtrue.s <label>                           // 0x2D XX  （签名有效 → 跳过错误块）

补丁后（等价形式；就地补丁用 13 字节等长替换）:
  callvirt CheckSignature                    // 0x6F XX XX XX XX
  pop                                        // 0x26  （丢弃 bool，落地即成功路径）
  nop                                        // 0x00
  nop                                        // 0x00
```

### 当前实现（就地 IL 补丁为主，预编译为回退）

对于 < 6000.7 版本，`patch_entitlement_resolver()` / `patch_hub_licensing_client()`
**默认使用就地字节级 IL 补丁**（`src-tauri/src/il_patch.rs`）：

1. 全文件扫描 `0x2D 0x?? 0x72 t0..t3 0x73 m0..m3 0x7A`（`brtrue.s + ldstr + newobj +
   throw`，注意 throw 是 **0x7A**，0x2A 是 ret），并用 `ldstr` token 反查 `#US` 堆
   精确匹配字符串 `"The digital signature is invalid."`（堆里存在 66/67 字节两种
   编码变体，容忍尾部 0x00/0xFF 填充）；
2. 每处站点改写为 `0x26( pop ) + 12×0x00( nop )`（13 字节等长替换，栈语义等价：
   pop 消费 CheckSignature 的 bool，执行流穿过原错误块落到 `ret`）；
3. **必须同时清零 CLI 头的 `ManagedNativeHeader`（RVA+Size，偏移 +64/+68）**：
   Unity 的 resolver 是 **ReadyToRun（RTR）镜像**，运行时优先执行 R2R 原生代码，
   只改 IL 时运行期行为不变（dnlib 读 IL 会"验证通过"，运行期仍在执行旧原生码）；
   清零后运行时按纯 IL 加载并从补丁后的 IL 重新 JIT。该操作幂等无害（dnlib 重写
   产物本来就没有 native header）。

就地补丁**保留程序集身份与全部元数据**（版本、引用运行时、方法表、EH、局部变量），
因此**不依赖 LocalIPC 发行线**（1.17.x / 1.18+ / 未来新线通吃）——只要
`ValidateSignature` 的 IL 结构未改型即可命中。命中失败（结构改型）时回退到下面的
预编译补丁 DLL + 按发行线匹配逻辑。

验证工具（均需真实 DLL）：
- `tools/verify-resolver`：dnlib 加载 + 指令流检查（无残留错误字符串 ldstr、
  Pop+3×Nop 补丁形态、R2R 状态）；
- `tools/resolver-invoke`：反射直接调用 `XmlExtensions.ValidateSignature` 验证语义；
- 端到端：把补丁后的 resolver 放进完整 licensing client 目录启动 client，日志应出现
  `Successfully parsed (ULF) license ...` 且无 `The digital signature is invalid.`。

### 回退方案：6000.0-6000.6 的两个发行线（LocalIPC 1.17.x vs 1.18+）

就地补丁未命中时的回退。6000.3.x 编辑器自带的 licensing client 分两个发行线，
**预编译补丁 DLL 必须与 client 发行线匹配**，否则 editor 自带的 client 根本无法启动：

| client 线 | 代表版本 | 原版 EntitlementResolver | 补丁 DLL |
|-----------|---------|--------------------------|---------|
| LocalIPC **1.17.x** | 6000.3.10f1 | 程序集版本 `1.17.4.0`、引用 v7 运行时、~514KB | `resources/win/Unity.Licensing.EntitlementResolver.1.17.4.dll` |
| LocalIPC **1.18+** | 6000.3.20f1 / 6000.3.22f1 | 程序集版本 `0.0.0.0`、引用 v8 运行时、~514KB | `resources/win/Unity.Licensing.EntitlementResolver.dll` |

**为什么必须匹配**：client 通过 `Unity.Licensing.Client.deps.json` 声明的库版本
（`"Unity.Licensing.EntitlementResolver/1.17.4"`）加载解析器。把 0.0.0.0 的补丁
DLL（1.18 线）装进 1.17.4 client 的目录后，1.17.4 client 启动即崩：

```
An unexpected error has occurred: System.IO.FileNotFoundException:
Could not load file or assembly 'Unity.Licensing.EntitlementResolver, Version=1.17.4.0'.
   at Unity.Licensing.Client.DependencyInjection.ConfigureSharedServices(...)
```

因此 1.17.x 线必须用**基于 1.17.4 原版生成的补丁 DLL**（`patchresolver` 工具：
定位 `XmlExtensions.ValidateSignature` 中 `brtrue.s` + `ldstr "The digital signature
is invalid."` + `newobj` + `throw` 序列，替换为 `pop; nop; nop; nop`，保留程序集
版本 `1.17.4.0` 不变），1.18+ 线沿用原捆绑 0.0.0.0 补丁 DLL。
client 线由 `Unity.Licensing.Client.deps.json` 中的 `"Unity.Licensing.Client/<ver>"`
自动识别。

### 从 Hub 启动编辑器时的授权链路（Hub licensing client 一并打补丁）

Hub 3.20.0 启动时自带未补丁的 licensing client（`UnityLicensingClient_V1`，
`--namedPipe Unity-LicenseClient-wbn`，LocalIPC 1.17.4）。**编辑器无论如何启动，
都会先尝试连接全局管道 `LicenseClient-wbn`**：

```
编辑器 → 尝试连接全局管道 "LicenseClient-wbn"
   ├─ Hub client 在（且版本匹配）→ 用 Hub client
   │     10f1 (LocalIPC 1.17.4 == Hub 1.17.4) → Hub client 的 resolver 未补丁
   │     → "Cannot load ULF license: The digital signature is invalid."
   │     → "Found 0 entitlement groups" → "No valid Unity Editor license found."
   │
   ├─ Hub client 在（版本不匹配）→ 505 "Unsupported protocol version"
   │     22f1 (LocalIPC 1.18.1 ≠ 1.17.4) → 编辑器启动自带 client（已补丁）→ 正常
   │
   └─ Hub client 不在 → 编辑器启动自带 client（已补丁）→ 正常
```

**解决方案（`patch_hub()` 中自动执行 `patch_hub_licensing_client()`）**：把 Hub 自带
licensing client 的 `Unity.Licensing.EntitlementResolver.dll`（1.17.4，~514KB，与
编辑器 6000.3.10f1 同一版本族）一并替换为预补丁 DLL（基于 Hub 原版生成、保留程序集
版本 1.17.4.0；备份为 .bak，`restore_hub()` 恢复）。效果：

- **无需额外启动任何独立 IPC 进程**：Hub 启动/重启时自动拉起其 client，补丁一次
  永久生效（含重启、关机后）；
- 从 Hub 启动的编辑器走 Hub client → `Processed 1 license files` →
  `Found 1 entitlement groups` → 编辑器正常启动；
- 直接启动编辑器走编辑器自己的补丁 client，同样正常；
- 不依赖 UniFree 常驻，也不需要 runas/接管赛跑（因此不涉及早期方案里的
  `EndpointPermissionDenied` / 随机管道回退问题）。
- **不影响 1.18+ 编辑器的自己的 licensing client**：该 DLL 只被 Hub 目录下的
  client 进程加载（`UnityLicensingClient_V1/`）；1.18+ 编辑器（20f1/22f1）用自己
  `Editor\Data\Resources\Licensing\Client\` 目录下的 client 与补丁 resolver
  （程序集版本 0.0.0.0、v8 引用），走版本化管道
  （`Unity-LicenseClient-wbn-6000.3.22`）。Hub client 的协议检查在
  `Unity.Licensing.Client.dll` 中、并未改动，因此仍会对 1.18.1 编辑器回
  `505 Unsupported protocol version` → 编辑器继续用自己的补丁 client，行为不变。
  补丁 Hub resolver 时也只结束 `UnityLicensingClient_V1` 目录下的 client 进程，
  不会误杀编辑器自己的 client。
- 支持 Hub licensing client LocalIPC **1.17.x**（Hub 3.20.0 时代，补丁 DLL 保留程序集
  版本 1.17.4.0）与 **1.18+**（Hub 3.21.1 起，如 1.18.3，用与编辑器 1.18 线相同的
  补丁 DLL），发行线由 `UnityLicensingClient_V1/Unity.Licensing.Client.deps.json` 中
  的 `"Unity.Licensing.Client/<ver>"` 自动识别；其他版本 line 时 `patch_hub()`
  会输出警告并跳过该 DLL。

> ⚠️ **为什么必须补 Hub 的 resolver（Hub 3.21.1+）**：Hub 3.21.1 的 licensing client
> 已升级到 LocalIPC 1.18.x，与 6000.3.20f1/22f1/23f1 编辑器 client **协议版本相同**，
> 编辑器会优先连接全局管道 `LicenseClient-wbn`（Hub client）而**不启动自己已补丁的
> client**；若 Hub resolver 未补丁，UlfLicense.Parse 抛
> `The digital signature is invalid.` → `Processed 0 license files` →
> `Found 0 entitlement groups` → 编辑器退出码 198（"No valid Unity Editor license
> found."）。补丁后需重启 licensing client 进程
> （`taskkill /F /IM Unity.Licensing.Client.exe`）。

> 注：Editor.log 中 `Code 1 while verifying Licensing Client signature ...
> LicensingClient has failed validation; ignoring` 属正常现象（2019.x 同理），
> 编辑器忽略该签名校验，随后 handshake 照常成功。

---

## Unity Hub 补丁（Hub 3.20.0+）

### 为什么旧的"解包 asar"方法失效了

Hub 3.20.0（Electron 43.2.0）的二进制里带 **`OnlyLoadAppFromAsar` fuse**，
强制只能从 `app.asar` 加载应用。旧式 UniHacker 方法（把 `app.asar` 改名成 `.bak`、
解包到 `resources/app/` 让 Electron 从目录加载）会导致 **Hub 启动立即退出
（exit code 1，无任何日志）**。

证据：二进制可搜到 `IsOnlyLoadAppFromAsarEnabled@fuses@electron` 符号；
实测改名后 Hub 启动 10 秒内退出，stdout/stderr 全空。

### Hub 3.20.0 的许可证架构

Hub 3.20.0 用独立的 licensing client（`UnityLicensingClient_V1\Unity.Licensing.Client.exe`，
managed .NET 自包含，LocalIPC **1.17.4**）。签名校验在
`Unity.Licensing.EntitlementResolver.dll`（1.17.4，514KB，**托管 IL DLL**），
**不是** Editor 6000.7+ 的 Native AOT exe —— doc 里 P1 单点补丁
（`mov eax,1; ret`）不适用于 Hub。

日志位置：
- `%LOCALAPPDATA%\Unity\Unity.Licensing.Client.log`：`The digital signature is invalid.`
  @ `Unity.Licensing.EntitlementResolver.Xml.XmlExtensions.ValidateSignature` → `Processed 0 license files`
- `%APPDATA%\UnityHub\logs\info-log.json`（Hub 自己的日志）：`Invalid license file: ... reason: The digital signature in the license is invalid.`

### JS-only 补丁（当前方案）

`src-tauri/src/patcher.rs` → `patch_hub()` / `flip_hub_exe_fuses()` / `rewrite_hub_asar()`

Hub 3.20.0 的 exe 有**两个 fuse 全开**，必须一起处理：

| Fuse | 作用 | 处理 |
|------|------|------|
| `OnlyLoadAppFromAsar` (5) | 只能从 app.asar 加载 | 保持 app.asar 存在即可（不处理） |
| `EnableEmbeddedAsarIntegrityValidation` (4) | 校验 app.asar 头 JSON 的 SHA256 | **翻转为 0**（见下） |

**步骤：**

1. **翻转 exe fuse**：`flip_hub_exe_fuses()` 把 `EnableEmbeddedAsarIntegrityValidation`
   （wire 段 fuse 4）从 `'1'` 改成 `'0'`。wire 格式 `[magic][version=01][length=09][9 个 ASCII '0'/'1' 字节]`，
   fuse4 字节在 magic 后 `2+4` 处。首次修改前备份 exe 为 `<exe>.bak`。
   否则改动 asar 会触发 `FATAL: Integrity check failed for asar archive`。
2. **完整重建 app.asar**：`rewrite_hub_asar()` 重建数据区 + header，
   **手动保留 10 个 unpacked native 模块的 `unpacked: true` 标记**（不写入数据区，
   Electron 仍从 `app.asar.unpacked/` 加载）。允许任意改 JS 内容：
   - `licenseQueryService.getLicense()` → 返回假的 **Unity Pro ULF** 许可证数组
     （`{label:'Unity Pro', licenseType:'ULF', valid:true, activated:true, ...}`），
     让 Hub 的许可证页面/状态**显示**出来；
   - `licenseService` / `licenseQueryService` 的 `isLicenseValid()` → `return true;`；
   - `DefaultLocalConfig-*.js` 的 `DisableSignIn/DisableAutoUpdate` → `true`。
3. **不替换任何 DLL**（不再碰 `System.Security.Cryptography.Xml.dll` 或
   `Unity.Licensing.EntitlementResolver.dll`）。

⚠️ **不要用 AsarWriter 重建整个 asar**：它会丢掉 10 个 native 模块的
`unpacked: true` 标记，导致 Electron 不再把 `app.asar/node_modules/**/*.node`
重定向到 `app.asar.unpacked/`，报 `Cannot find native binding ... keyring...node`。
重建时需自己按 `{"size":N,"unpacked":true}` 保留这些条目。

补丁后 Hub 许可证页会显示 **"Unity Pro"**（数据来自 getLicense 假对象）、正常启动；
licensing client 进程仍会因原始 DLL 报 "signature invalid"，但 JS 层已绕过，不影响 UI 显示。
启动 Editor 时走 Editor 自己的补丁（< 6000.7 IL DLL / >= 6000.7 Native AOT）。

## 相关文件

- `src-tauri/src/patcher.rs` — 补丁实现（包含 Native AOT 和 IL DLL 两种路径）
- `src-tauri/src/scanner.rs` — 版本检测（`is_native_aot_editor`）
- `src-tauri/src/ulf_signer.rs` — ULF 签名生成
- `src-tauri/resources/win/` — 预编译补丁 DLL（< 6000.7 版本）

## 更新日志

- 2026-09-04: 新增**就地 IL 补丁**（`il_patch.rs`），取代预编译 DLL 作为默认方案：
  等长改写 ValidateSignature 的 `brtrue.s+ldstr+newobj+throw` 为
  `pop+nop×12`，并**清零 CLI 头 ManagedNativeHeader 禁用 ReadyToRun**（关键：
  Unity resolver 是 RTR 镜像，只改 IL 会在运行期仍执行旧 R2R 原生码）。
  保留程序集身份 → 任意 LocalIPC 线（1.17.x/1.18+/未来）通吃；未命中时回退
  预编译 DLL 按线匹配。新增 `tools/verify-resolver`、`tools/resolver-invoke`。
  同日适配 Hub 3.21.1 licensing client（LocalIPC 1.18.3）：
  现象：6000.3.23f1 编辑器已打补丁仍报 "No valid Unity Editor license found."
  （退出码 198）。根因：Hub 3.21.1 把自带 licensing client 从 1.17.4 升级为
  1.18.3，与编辑器（1.18.3）协议版本一致 → 编辑器优先连接全局管道使用
  **未补丁的 Hub client** → 其 EntitlementResolver 拒绝 UniFree 签名的 ULF
  （`The digital signature is invalid.`）→ 0 个 entitlement。修复：
  `patch_hub_licensing_client()` 增加 1.18+ 线支持（就地补丁优先）。
- 2026-08-22: 修复 6000.3.10f1（LocalIPC 1.17.4）patch 后仍报
  "No valid Unity Editor license found."。根因：(1) 捆绑的 0.0.0.0 补丁
  EntitlementResolver 与 1.17.4 client（deps 声明 1.17.4.0）不匹配，editor 自带
  client 启动即 FileNotFoundException → 新增按发行线生成的
  `Unity.Licensing.EntitlementResolver.1.17.4.dll`；(2) 从 Hub 启动的编辑器
  使用 Hub 的未补丁 licensing client（版本匹配）→ 改为在 `patch_hub()` 中
  一并替换 Hub licensing client 的 resolver（`Unity.Licensing.EntitlementResolver.hub.1.17.4.dll`），
  无需启动独立 IPC 进程、无需 UniFree 常驻，补丁一次永久生效（含重启）。
- 2026-08-03: Hub 3.20.0+ 改 JS-only 就地重建 asar 补丁 + exe fuse 翻转。
  根因有两层：(1) Hub 3.20.0 (Electron 43) 带 `OnlyLoadAppFromAsar` + 
  `EnableEmbeddedAsarIntegrityValidation` 双 fuse，旧"解包 app/ + 改名 .bak"直接退出，
  重建 asar 又触发 Integrity FATAL；(2) Hub 签名校验在托管 IL DLL
  `Unity.Licensing.EntitlementResolver.dll` (1.17.4)，与 Editor 6000.7+ Native AOT
  是两套架构。最终方案：`flip_hub_exe_fuses()` 翻转完整性 fuse → 
  `rewrite_hub_asar()` 完整重建 asar（手动保留 unpacked 标记），
  patch `getLicense()` 返回假 Unity Pro ULF（让 Hub UI 显示许可证）+ `isLicenseValid()` → true。
  不替换 DLL、不落地解包。
- 2026-07-31: 精简为单点补丁 —— 直接短路 ValidateSignature 包装函数 (sub_1404F1C10)。
  逆向确认：Parse 调用它但忽略返回值，失败靠异常中断；前置检查 sub_1404F1360 要求文档
  必须含 `<Signature>` 元素（无签名 ULF 不可行），因此保留签名 ULF、只打这一个函数头。
  锚点含配置字段读取 + 双重类型检查，唯一命中。注意 `cmp [rcx],rdx` 编码为 `48 39 11`
  （ModRM 0x11，rm=rcx），误写 17 会匹配失败。
- 2026-07-31: 精简为 P2+P3 两个补丁。IDA 实证确认：P1 仅经 sub_14042AE40 的 a3==0
  分支可达（本工具不走）；P4 的字节模式全文件命中 19 处（含无关函数），全量打补丁会
  误改代码。移除后补丁点从 21 个写入点降到 2 个。
- 2026-07-28: 完成 Unity 6000.7+ Native AOT 字节级补丁（4 个 patch 点），更新文档
- 2026-07-04: 添加离线二进制补丁工具（tools/patch-dll），按版本组织 DLL
- 2026-07-04: 简化为直接使用预编译 DLL，移除二进制补丁逻辑
