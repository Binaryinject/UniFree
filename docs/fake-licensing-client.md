# 假 Licensing Client：协议分析与实现

> 适用于 UniFree **3.0.0+**。
> 3.0.0 起不再修改任何 Unity 二进制，改用本地进程冒充 Unity 的 licensing client。
> 本文记录协议规格、实现细节、实测数据、以及为什么放弃旧的打补丁方案。

---

## 1. 为什么放弃打补丁

2.9.x 及更早的做法是改 Unity 的 `Unity.Licensing.Client.exe`：把 `ValidateSignature`
包装函数开头替换成 `mov eax,1 ; ret`，让签名校验无条件通过。这条路有三个硬伤：

| 问题 | 表现 |
|---|---|
| 需要管理员 | `Program Files\WindowsApps` 里的 client 写不进去（AppX 包保护，`takeown` + Administrators FullControl + SYSTEM 都不行） |
| 依赖 Unity 版本 | 锚点函数一到新版就变，补丁脚本会拒绝写入 |
| 必须维护 ULF | 还需要一个签名过的 `Unity_lic.ulf` 才能让编辑器认账 |
| 升级即失效 | Hub / 编辑器一更新就要重打补丁 |

而 licensing client 与 Hub/编辑器之间的通信是**明文 JSON 走命名管道**，没有任何加密或签名。
既然协议是公开的，直接把 client 换掉比改它更简单：不需要管理员、不依赖版本、不需要 ULF。

---

## 2. 协议规格

### 2.1 传输与分帧

Windows 命名管道，名字随协议版本变化：

```
Unity-LicenseClient-<USERNAME>              ← 裸名（Hub 4.x 用）
Unity-LicenseClient-<USERNAME>-1.19.0       ← 带协议后缀（真 client 自己监听这个）
Unity-LicenseClient-<USERNAME>-1.18.3
Unity-LicenseClient-<USERNAME>-1.17.x
Unity-LicenseClient-<USERNAME>-notifications   ← 通知通道（只连接，不收发数据）
```

**帧分隔符是 `0x0C`（Form Feed, `\f`），不是换行。** 每条消息是「一个完整 JSON + 一个 `0x0C`」：

```
{"messageType":"HandshakeRequest",...,"id":"0"} \x0c
```

验证方法（`tools/hub4/dump-ipc.mjs` 记录的 `tailHex`）：

```
api C>S  len=163   tail=64223a2230227d0c    →  d":"0"} \x0c
api S>C  len=946   tail=64223a2230227d0c    →  d":"0"} \x0c
api S>C  len=1388  tail=64223a2232227d0c    →  d":"2"} \x0c
```

> **这是本项目最大的一个坑**。按 `\n` 分帧时 Hub 永远等不到帧结束，超时后报
> `licensing client connect failed: post-launch connect failed: EndpointDisconnected`，
> 然后回退到 1.17.4 再失败，最后 `no rung ran!`。表面看起来像"握手内容不对"，
> 实际只差这一个字节。

### 2.2 消息类型

| 方向 | 类型 | 说明 |
|---|---|---|
| C→S | `HandshakeRequest` | 握手，带 `protocolVersion` / `userAgent` |
| S→C | `HandshakeResponse` | 必须含 5 个字段（见 2.3） |
| C→S | `EntitlementGroupsDetailsRequest` | 拉许可组列表，Hub 每 30 s 轮询一次 |
| S→C | `EntitlementGroupsDetailsResponse` | `entitlementGroupsDetails[]` |
| C→S | `EntitlementDetailsRequest` | 按 entitlement id 查授权 |
| S→C | `EntitlementDetailsResponse` | `entitlementGroups[].matchedEntitlements[]` |
| C→S | `EntitlementsRequest` | **仅 3.x**，`entitlements` 是数组 |
| S→C | `EntitlementsResponse` | **仅 3.x**，`entitlements` 是 map |
| C→S | `UpdateLicenseRequestV2` | 刷新 ULF，4.x/6000.x 会发 |
| S→C | `UpdateLicenseResponseV2` | 回 `202 Request accepted` 即可 |
| C→S | `EntitlementsRequest` / `UpdateLicenseRequest`（无 V2） | 老编辑器（1.12~1.15）的变体 |

Hub 4.x 的 `messageType` 分发器（`Unity Hub.exe` 里 `sub_14226DDE0`）只认 `*Request` 类型名，
常量池里没有 `*Response`——响应是靠 `id` 匹配的，`id` 可以缺（老编辑器就不发 `id`）。

### 2.3 Handshake 必须字段

`HandshakeResponse` 缺任何一个字段，Hub 的解析器直接判失败（返回 `-2`）：

```
responseCode      整数，200
responseStatus    "Handshake successful"
protocolVersion   回显请求的版本（去掉末尾 .0）
sessionId         32 位十六进制
correlationId     32 位十六进制
```

除此之外 `context` 需要与真 client 一致（Hub 会与自己采集的机器信息比对）：

```json
"context": {
  "DeviceName": "DESKTOP-XXX",
  "DeviceModel": "MS-7C96 (Micro-Star International Co., Ltd.)",
  "PhysicalMemoryMB": "32149",
  "SystemLanguageISO": "zh-CN",
  "ProcessorCount": "12",
  "ProcessorType": "AMD Ryzen 5 5600G with Radeon Graphics ",
  "OperatingSystem": "Windows 11 (10.0.26300) 64bit",
  "OperatingSystemNumeric": "1000",
  "Legacy.MachineBinding1": "00330-80000-00000-AA074",
  "Legacy.MachineBinding2": "00000_00_000000_00.2",
  "Legacy.MachineBinding4": "VG8gYmUgZmlsbGVkIGJ5IE8uRS5NLg==",
  "Legacy.MachineBinding5": "d8:43:ae:2d:b3:66",
  "EnvironmentUser": "5600g",
  "EnvironmentDomain": "DESKTOP-63MMK72",
  "EnvironmentHostname": "DESKTOP-63MMK72"
}
```

### 2.4 3.x 独有的 `EntitlementsRequest`

3.22.5 除了 `EntitlementDetailsRequest` 之外还发一条：

```json
C>S {"messageType":"EntitlementsRequest","entitlements":["com.unity.editor.ui"],"id":"6"}
S>C {"entitlements":{"com.unity.editor.ui":true},"responseCode":200,
     "responseStatus":"Found 1 entitlements","messageType":"EntitlementsResponse","id":"6"}
```

真 client 无授权时回 `{"entitlements":{},"responseStatus":"Found 0 entitlements"}`，
3.x 就是靠这个 map 里有没有 key 来判断的。不实现它，日志会打：

```
LicenseQueryService: checkEditorEntitlement: licensing client answered 200
  without granting com.unity.editor.ui; not entitled
```

### 2.5 字段大小写

`Unity Hub.exe` 里存的是全小写（`"responsecode"` / `"sessionid"`），底层 `sub_14229FEE0`
是 `memcmp` 精确匹配——说明 JSON key 在建 map 时被统一小写了。所以真 client 发的驼峰
`responseCode` 也能命中。我们回驼峰即可，3.x 和编辑器同样吃。

---

## 3. 覆盖矩阵（实测）

| 宿主 | client 版本 | 协商协议 | 结果 |
|---|---|---|---|
| Hub 4.0.2 | 1.19.0 | 1.19 | 许可证页显示 **PRO / 专业版** |
| Hub 3.22.5 | 1.18.3 | 1.18.3 | 授权通过 |
| 编辑器 6000.3.28f1 | 1.19.0 | 1.19 | `Product: Unity Pro / Type: ULF / Expiration: Unlimited` |
| 编辑器 2022.3.62f1 | 1.16.2 | 1.16.2 | `Serial number assigned to: "F4-I0SA-6VDD-WI39-41QP-XXXX"` |
| 编辑器 2021.3.45f1 | 1.15.4 | 1.15.4 | 同上 + 包正常注册 |
| 编辑器 2020.3.49f1 | 1.12.1 | 1.12 | `Serial number assigned to: "true"` |

协议跨度 **1.12 → 1.19**，一套实现全部覆盖，因为 `protocolVersion` 是**按请求回显**的：

```js
const proto = (req.protocolVersion ?? "").replace(/\.0$/, "") || "1.19";
```

### 3.1 不需要 ULF

删掉 `C:\ProgramData\Unity\Unity_lic.ulf` 之后编辑器照样授权：

```
[Licensing::Module] License group:
  Product: Unity Pro
  Type: ULF
  Expiration: Unlimited
```

`Type: ULF` 只是它把 IPC 结果归类成 ULF，不代表读到了文件。所以 3.0.0 移除了整套许可生成。

### 3.2 编辑器会校验 client 签名，但容错

```
[Licensing::Client] Code 10 while verifying Licensing Client signature
  (process Id: 72448, path: "C:/Program Files/nodejs/node.exe")
[Licensing::Module] LicensingClient has failed validation; ignoring
[Licensing::Module] Successfully connected to LicensingClient on channel: "LicenseClient-<user>"
```

**这个警告不是假 client 独有的**：2.x 的补丁方案改过代码段，签名是 `HashMismatch`，
编辑器同样报 `Code 10`。两条路在编辑器眼里等价，都只是记一行然后继续用。

自签名证书绕不过去（实测）：

```
New-SelfSignedCertificate -Type CodeSigningCert  → 签 node 副本
Get-AuthenticodeSignature                        → Valid
导入 LocalMachine\Root + CurrentUser\Root        → 仍然 Code 10
```

Unity 只接受 `CN=Unity Technologies SF` 的签名，自签名信任链不被采信。

---

## 4. 实现架构

许可服务内嵌在程序自身（`src-tauri/src/fake_service.rs`），`unifree.exe --service` 启动：

```
unifree.exe --service
  ├─ 主线程    单实例锁 + 每 5 s 清一次真 client + 检查停止信号
  └─ 12 个 accept 线程（api / notifications × 6 个版本后缀）
       每个连接再开一个线程处理会话
```

状态文件都放在 `%APPDATA%\UnityHub\fake-guard\`：

| 文件 | 作用 |
|---|---|
| `service.pid` | 当前服务进程号（卸载时按它精确结束） |
| `service.lock` | 单实例锁，`CreateFileW` 以 `FILE_SHARE_NONE` 打开 |
| `fake-guard.stop` | 出现即优雅退出，启动前会被清掉 |
| `fake-service.log` | 运行日志（握手、每个请求、连接/断开） |

登录自启写在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`：
`"<exe 绝对路径>" --service`。不用启动文件夹 / VBS / 计划任务。

### 4.1 管道占用

`VERSION_SUFFIXES` 里的每个后缀都会监听 api + notifications 两根管道：

```js
const VERSION_SUFFIXES = ["", "-1.19.0", "-1.18.0", "-1.18", "-1.17.4", "-1.17"];
```

原因：Hub 会先试带协议后缀的管道，真 client 自己监听 `<name>-<proto>`；我们要抢在它前面
全部占住，否则 Hub 会连到残留的真 client 拿到真实（未授权）结果。

#### 4.1.1 多账户（issue #19：CI / Jenkins 的 batchmode）

编辑器按 `Unity-LicenseClient-<USERNAME>` 找服务端。3.0.4 只监听安装者自己的 `USERNAME`，
当 Unity 以另一个 Windows 账户（例如 Jenkins 服务账户 `jenkins`）跑 batchmode 时：

1. `[Licensing::IpcConnector] Channel LicenseClient-jenkins doesn't exist`
2. 编辑器自己拉起真 client（`Code 10` 说明那个真 client 被旧版补丁改过，但这不是根因）
3. 真 client 读不到 token / 旧 ULF 签名无效 → `500`、`404 com.unity.editor.headless`
4. `IsPro: 0`、`No valid Unity Editor license found`，batchmode 退出码 1

3.0.5 起：

- 服务启动时枚举 **当前用户 + `NetUserEnum(FILTER_NORMAL_ACCOUNT)` 返回的所有本地用户 +
  `extra-users.txt` 中列出的用户名**，为每个用户名各建 12 条管道（api + notifications × 6 个后缀）
- 主循环每 30 秒重新枚举一次，新出现的账户自动补建管道
- 握手响应的 `context.EnvironmentUser` 按**连接方端点对应的用户名**回填（`endpoint_user()`
  从端点名解析用户，macOS/Windows 同一逻辑），不再固定回安装者的用户名——否则以 jenkins 身份连上来的
  Hub/Editor 拿到的上下文与自身采集的不一致
- Win32 管道传入 SDDL `D:(A;;GA;;;WD)` 安全描述符，允许本机所有账户连接
  （进程仍是 asInvoker / Medium 完整性，不会触发 4.4 的 High IL 问题）
- `extra-users.txt` 两个位置：`%APPDATA%\UnityHub\fake-guard\extra-users.txt`、
  `%ProgramData%\UniFree\extra-users.txt`，每行一个用户名，`#` 开头为注释

限制：`HKCU\...\Run` 只在安装该服务的用户**交互登录**时触发。若 CI 机器没有任何交互
登录（Jenkins 以服务账户运行且无人登录桌面），服务不会自动启动 —— 需要在该机器上先运行
`unifree.exe --service`（CI 任务里起一次即可），或自行用开机计划任务 / Windows 服务托管
同一个 `--service` 进程。

#### 4.1.2 macOS 多账户（同类问题的 macOS 对齐）

macOS 的端点同样是带用户名的：`/tmp/Unity-LicenseClient-<user><suffix>.sock`。3.0.4 只监听安装者自己的
用户名，若 Unity 以其他本地账户（CI / Jenkins 等）运行，`LicenseClient-<user>` 同样不存在并回退到真 client。
对齐 Windows 的做法：

- `macos.rs::local_users()` 用 `getpwent()` 枚举本机本地账户（UID ≥ 500 且 < 65000，排除 `_` 系统账户与 `nobody`）；
- `service_usernames()` = 当前用户 + 本地账户 + `extra-users.txt`（`~/Library/Application Support/UnityHub/fake-guard/extra-users.txt`
  与 `/Library/Application Support/UniFree/extra-users.txt`）；
- 为每个用户名创建 17 个 socket，文件权限 `0666`（connect 需要对 socket 有写权限），主循环每 30 秒重新枚举，
  新账户自动补建；日志写 `listening users: ...`
- 限制同 Windows：LaunchAgent 是登录会话按用户触发的，无交互登录的 CI 账户需自己启动一次
  `unifree --service`。

### 4.3 清杀真 client

Hub 启动时会先拉起 `WindowsApps\...\UnityLicensingClient_V1\Unity.Licensing.Client.exe`，
它一旦占住管道，假服务就抢不到，Hub 拿到的是「未授权」的真答案。

主线程每 5 s 扫一次 `Unity.Licensing.Client.exe` 并 `TerminateProcess`，
用 `seen: HashSet<pid>` 去重，只处理没见过的 pid，避免对同一进程反复操作。

**顺序很重要**：必须先确认假服务在监听，再杀真 client。反过来的话，
Hub 会有一瞬间连不到任何对端，直接判 `NotEntitled` 并清掉
`licenseVerification.json`（3.x 的宽限期状态）。

### 4.4 完整性级别（最隐蔽的坑）

`src-tauri/app.manifest` 必须是 **`asInvoker`**，不能是 `requireAdministrator`：

- 提权进程创建的命名管道带 High 完整性级别
- 普通权限的 Hub 连它时被 `NO_WRITE_UP` 策略拒绝，报 `ACCESS_DENIED`
- 此时**显式写宽松 DACL 也救不回来** —— 试过 `D:P(A;;GA;;;WD)`、加
  `S:(ML;;NW;;;ME)` 强制标签、`SetSecurityInfo` 事后修改，全部无效（High IL 管道的强制
  标签挡 Medium 客户端，DACL 改不动这一点）

改回 `asInvoker`（Medium 完整性）。此时显式 DACL 可正常生效：4.1.1 用
`D:(A;;GA;;;WD)` 让其他账户（CI 的 jenkins 等）也能连接。

> 注意 `build.rs` 用 `include_str!` 引入 manifest，**改 manifest 不会触发重编译**。
> 需要 touch `build.rs` 再构建，否则会拼出旧 manifest + 新二进制的组合，
> 运行时报 `side-by-side configuration is incorrect`。

### 4.5 幽灵管道

被强杀的提权服务会留下**无持有者、但无法重建**的管道对象：
`Get-ChildItem \\.\pipe\` 能看到，`handle64` 找不到持有进程，
连管理员在同一名字上 `CreateNamedPipe` 都返回 `ACCESS_DENIED`。

用户态无法清理，**只能重启**。这也是 3.0.0 坚持 `asInvoker` 的原因之一 ——
中等完整性进程被强杀时不会留下这种残留。

### 4.6 编码陷阱（PowerShell 时代，保留备查）

内嵌脚本时代踩过的坑，现在运行时已不需要 PowerShell，但改动 `tools/hub4/`
里的调试脚本时仍然适用：

| 文件类型 | 要求 | 原因 |
|---|---|---|
| `.ps1` | **必须 UTF-8 BOM** | PowerShell 5.1 对无 BOM 的 UTF-8 按 ANSI(GBK) 解析，中文注释会破坏引号配对，脚本静默失败 |
| `.vbs` | **必须纯 ASCII** | 同上，且 VBScript 没有编码声明，`Dim` 行会被前面的乱码注释吃掉 |

---

## 5. 3.0.0 代码变更清单

### 5.1 删除

| 文件 | 大小 | 原因 |
|---|---|---|
| `src-tauri/src/patcher.rs` | 87 KB | 全部补丁逻辑（client / asar / fuse / ULF 拷贝） |
| `src-tauri/src/ulf_signer.rs` | 6 KB | ULF 签名 |
| `src-tauri/src/alf_generator.rs` | 1.5 KB | ALF 生成 |
| `src-tauri/src/license.rs` | 1.5 KB | 许可文件处理 |
| `src-tauri/src/il_patch.rs` | 18 KB | IL 字节补丁 |
| `src-tauri/src/config_patcher.rs` | 2.2 KB | 由 `hub_config.rs` 取代 |
| `src-tauri/src/hub4_guard.rs` | 12.5 KB | 旧守卫（补丁 client + 管道抢占） |
| `src/components/LicenseTab.tsx` | — | "许可证" tab |
| `src/components/EditorTab.tsx` | — | "补丁" tab |

### 5.2 新增

| 文件 | 作用 |
|---|---|
| `src-tauri/src/fake_service.rs` | 许可服务：命名管道服务端 + `0x0C` 分帧 + 协议应答 + 单实例 + 清杀真 client |
| `src-tauri/src/fake_guard.rs` | 安装 / 卸载 / 状态 / 老补丁还原 / 遗留体检 / 自启注册（`HKCU\...\Run`） |
| `src-tauri/src/hub_config.rs` | Hub 行为开关（免登录、屏蔽升级），可双向写入 |
| `src-tauri/src/process_util.rs` | 进程查询/结束 |
| `tools/hub4/dump-ipc.mjs` | 命名管道中间人（抓帧） |
| `tools/hub4/proxy-override.mjs` | 转发 + 改写响应 |
| `tools/hub4/proxy-hijack.mjs` | 握手转真 client、之后自己应答 |
| `tools/hub4/fake-client.mjs` | 早期的 Node 版应答实现，保留作协议参考 |
| `tools/hub4/test-editor-version.ps1` | 装一个编辑器版本 + batchmode 验证许可 |

### 5.3 命令变化

```
移除：patch_editor_dll  patch_hub  restore_dll  restore_hub  copy_license
      generate_alf  generate_license_direct  check_license_status
      check_hub_dll_status  check_hub_config_status  get_hub4_guard_status
      install_hub4_guard  uninstall_hub4_guard

新增：get_fake_guard_status  install_fake_guard  uninstall_fake_guard
      detect_legacy_upgrade  restore_all_editors  cleanup_legacy_files
      is_hub4_installed  get_hub_config_status  get_hub_config_flags  apply_hub_config
```

### 5.4 UI 变化

```
2.9.4:  [许可证] [Unity Hub] [Unity Editor] [关于]
3.0.0:  [许可服务] [关于]
```

"许可服务" tab 里三块：

1. **Unity Hub 位置**（浏览 / 重置）
2. **许可服务（免补丁）**（启用 / 停用 / 还原所有编辑器补丁）
3. **Hub 行为**（免登录、屏蔽升级、应用）

---

## 6. 升级迁移

从 2.x 升上来时，`detect_legacy_upgrade` 会检查四个信号：

```rust
oldGuardStartup      %APPDATA%\...\Startup\UnityHub4-Guard.vbs 还在
oldGuardDir          %APPDATA%\UnityHub\unifree-guard 还在
patchedClientCopy    %APPDATA%\UnityHub\patched-client 还在
patchedEditors       <editor>/Editor/Data/Resources/Licensing/Client/*.bak 还在
```

任一项命中就弹「检测到旧版补丁」对话框，点"还原并启用"依次执行：

1. `restore_all_editors` —— 把每个编辑器的 `*.bak` 还原回去并删除备份
2. `cleanup_legacy_files` —— 删 `patched-client`、`unifree-guard`、旧 `guard.*`
3. `install_fake_guard` —— 部署假 client + 看门狗 + 启动项

还原编辑器需要管理员权限（要写 `Program Files`），失败时会把失败的版本号列出来。

### 6.1 备份文件名按版本不同（实测踩到）

`scanner` 按编辑器版本给出不同的补丁目标：

| 编辑器版本 | 旧方案补丁目标 |
|---|---|
| 2020 / 2021 / 2022 | `System.Security.Cryptography.Xml.dll` |
| 6000.x | `Unity.Licensing.Client.exe` |

所以还原时**不能只找 `Unity.Licensing.Client.exe.bak`**。3.0.0 的 `client_backups()`
先按 `scanner` 给出的实际文件名拼 `<name>.bak`，再兜底三个历史写法：

```rust
fn client_backups(path: &Path) -> Vec<PathBuf> {
    let mut out = vec![dir.join(format!("{}.bak", path.file_name()...))];  // 实际文件名优先
    for name in ["Unity.Licensing.Client.exe.bak",
                 "Unity.Licensing.Client.dll.bak",
                 "System.Security.Cryptography.Xml.dll.bak"] { ... }
}
```

这个 bug 在第一次验证时才暴露：造了 `Unity.Licensing.Client.exe.bak` 之后
`patchedEditors` 仍是空数组，因为 2020.3 的实际目标文件是那个 Xml.dll。

### 6.2 验证方法

`src-tauri/examples/restore_check.rs` 是一个可直接跑的验证程序：

```bash
cd src-tauri && cargo run --example restore_check
```

它打印 `install()` 的耗时与前后状态、看门狗/假 client 的 pid、以及 `legacy_report()`。

```
=== status before ===
stopped
install ok (7.4454427s): 许可服务已启用：看门狗 + 登录自启已就位（...）
=== status after install ===
running
processes: guard=86156 client=55588
```

### 6.3 install 曾经的两处死锁 / 失效（PowerShell 时代，Rust 重写后已不存在）

> 这三条记录的是把脚本部署到磁盘再拉起的时代。那时的死锁点是
> 「同步 command 里 `output()` 等一个死循环进程」。现在的实现直接
> `Command::new(exe).arg("--service").spawn()`，服务本身是同一个二进制的
> 另一个进程，不再有脚本文件、BOM、看门狗重启这些问题。
> 保留下来是因为 ① 仍然适用于任何「UI 线程等长命进程」的写法，
> ② 万一要回退到脚本方案能省一次排查。

**① `output()` 等待常驻进程 → UI 永久卡在"处理中…"**

看门狗 `fake-guard.ps1` 是死循环进程，`Command::output()` 会等它退出，永远等不到。
而 Tauri 的**同步** command 在主线程执行，于是整个窗口变成"未响应"。

```rust
// ❌ 旧写法
hidden_cmd("powershell").args([...]).output();
// ✅ 新写法：spawn 不等待
hidden_cmd("powershell").args([...]).spawn();
```

同时把 `install_fake_guard` / `uninstall_fake_guard` / `restore_all_editors` /
`cleanup_legacy_files` 全部改成 `async` + `spawn_blocking`，避免任何阻塞落在 UI 线程上。

**② 停止信号文件没清 → 看门狗起来就自杀**

`install()` 开头调 `stop_fake_guard()` 写 `fake-guard.stop` 让旧看门狗退出，
但启动新看门狗前没删这个文件，于是日志里出现：

```
08:38:16 === fake-guard started (pid=175404) ===
08:38:16 收到停止信号，退出
```

`start_guard()` 现在第一步就 `remove_file(fake-guard.stop)`。

**③ 双 BOM → PowerShell 语法错误**

`include_str!` 会把源文件自身的 BOM 保留成 `U+FEFF`，而 `with_bom()` 又无条件加了一次，
部署出来的脚本是 `EF BB BF EF BB BF 23 20 55...`。PowerShell 把第二个 BOM 当普通字符，
于是第一行注释变成 `?# UniFree ...`，报 `CommandNotFoundException`：

```
+ ?# UniFree — Hub 4.x 假 licensing client 的看门狗
+ ~~
    + CategoryInfo : ObjectNotFound: (?#:String) []
param : 无法将"param"项识别为 cmdlet、函数或脚本文件
```

`with_bom()` 现在先检查前 3 字节，已有 BOM 就原样返回。

---

## 7. Hub 行为开关

与许可无关，写的是 UnityHub 数据目录下的 `Settings`（Hub 3.22+ / 4.x 持久层）、`settings.json`（`hubSettings` 持久层，兼容漏写 `await electronSettings.get()` 导致忽略 `Settings` 的 Hub 3.15.x）以及 `hubConfig.json`（若存在）：

- Windows：`%APPDATA%\UnityHub\Settings` + `%APPDATA%\UnityHub\settings.json` + `%APPDATA%\UnityHub\hubConfig.json`
- macOS：`~/Library/Application Support/UnityHub/Settings` + `~/Library/Application Support/UnityHub/settings.json` + `~/Library/Application Support/UnityHub/hubConfig.json`

```json
{
  "hubDisableSignInRequired": true,   // 免登录：不强制登录也能进项目
  "hubDisableAutoUpdate": true        // 屏蔽升级：AutoUpdater 初始化即禁用
}
```

> 仅写 `hubConfig.json` 在 Hub 3.x 上会被跳过或覆盖；仅写 `Settings` 在 Hub 3.15.x 上因官方 `localSettings.js` 漏写 `await electronSettings.get()` 而被 `Object.assign` 丢弃；同时写入 `Settings` 与 `settings.json` 后，Hub 3.15.x / 3.22+ / 4.x 均持久生效。

3.0.0 的实现 `hub_config.rs` 支持**双向写入**（2.x 的 `config_patcher.rs` 只能设 true，
取消勾选无效），改完需要重启 Hub 生效。

---

## 8. macOS 实现

**已实现并实测通过**（macOS arm64 + Unity Hub 3.22.6 + Editor 6000.3.28f1）。`fake_guard::supported()` 返回 `cfg!(any(target_os = "windows", target_os = "macos"))`。

与 Windows 的对照如下：

| 机制 | Windows | macOS |
|---|---|---|
| IPC 传输 | 命名管道 `\\.\pipe\Unity-LicenseClient-<user><suffix>` | Unix Domain Socket `/tmp/Unity-LicenseClient-<user><suffix>.sock` |
| 分帧符与协议 | `0x0C`（Form Feed）+ 明文 JSON | **完全一致**（实测确认） |
| `licenseFilePath` | `C:\ProgramData\Unity\Unity_lic.ulf` | `/Library/Application Support/Unity/Unity_lic.ulf` |
| 单实例锁 | `CreateFileW(FILE_SHARE_NONE)` | `flock(LOCK_EX \| LOCK_NB)` |
| 状态与日志目录 | `%APPDATA%\UnityHub\fake-guard\` / `fake-service.log` | `~/Library/Application Support/UnityHub/fake-guard/` / `fake-service.log` |
| 登录自启 | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | LaunchAgent `~/Library/LaunchAgents/com.binaryinject.unifree.license-service.plist` |
| 清杀真 client | ToolHelp32 + `TerminateProcess` | `libproc`（`proc_listallpids` + `proc_pidpath`，避开 `pgrep -x` 15 字符截断）+ `SIGKILL` |
| 通道防抢占 | 命名管道由内核持有 | 记录每个 `.sock` 的 `inode`，巡检若被真 client `unlink`/覆盖立即重绑 |
| 旧版 2.x 还原 | 还原编辑器目录旁 `*.bak` | 额外还原 `~/Library/Application Support/UniFree/backups/` 包外备份及 `Unity.Licensing.Client.real` 包装脚本 |

实测结果（Apple M2 Pro / macOS arm64）：

- `unifree --probe` 17 个 Unix Socket 端点全部 `OK`；
- Unity 6000.3.28f1 `-batchmode -quit -createProject` 退出码 **0**，日志显示 `Product: Unity Pro / Type: ULF / Expiration: Unlimited`（并成功解析全部包授权）；
- Unity Hub 3.22.6 在真 client 被清理后自动切入本地服务完成 `1.18.3` 握手；
- 收到 `fake-guard.stop` 或 `SIGTERM` 后优雅退出，自动清理自身持有的 `.sock` 文件与 `service.pid`。

旧文档 `docs/macos-licensing-client.md` 仍保留作为 2.x AOT 补丁历史参考。

---

## 9. 调试工具链

| 工具 | 用途 |
|---|---|
| `dump-ipc.mjs` | 真 client 改名到 `-real`，原名转发出帧到 `ipc-dump.log`（JSONL，含 `tailHex`） |
| `fake-client.mjs --user <name>` | 换用户名调试 |
| `proxy-override.mjs` | 转发 + 把 `Invalid` 改写成 `Valid`，验证"数据可控" |
| `proxy-hijack.mjs` | 握手交给真 client、握手后自己应答 |
| `test-editor-version.ps1` | 装编辑器 + batchmode + 判定结果，一条命令验证新版本 |

日志位置：

```
%APPDATA%\UnityHub\fake-client.log      收到的请求 + 应答摘要
%APPDATA%\UnityHub\fake-guard.log       看门狗自身
%APPDATA%\UnityHub\ipc-dump.log         抓帧结果（dump-ipc.mjs）
```

> 以后 Unity 改协议，先看 `dump-ipc.mjs` 输出的 `tailHex` 那一列——分帧符一变，其它都白搭。

---

## 10. 已知限制

1. **协议版本回退**：Hub 4.x 先试 1.19.0，被拒会回退 1.17.4，都失败才 `no rung ran!`。
   如果将来 Unity 引入 1.20 且改动不兼容，需要重新抓包适配。
2. **签名警告**：编辑器每次启动会打 `Code 10 ... failed validation; ignoring`。
   无害（补丁方案同样有），但如果哪天 Unity 把"校验失败"从警告改成硬失败，这条路会断。
3. **管道竞争**：如果系统里同时有真 client 在跑（例如编辑器自己拉起的），
   它会监听 `<name>-<proto>`，可能抢在假 client 前面。`VERSION_SUFFIXES` 已覆盖常见版本，
   但新版本后缀需要补。
4. **Hub 更新后**：Hub 自身升级不影响假 client（不依赖 Hub 文件），但如果升级后协议变了，
   `proto` 回显能兼容大部分情况，仍建议跑一次 `test-editor-version.ps1` 验证。
5. **卸载时不还原本地 ULF**：3.0.0 不再生成 ULF，卸载假 client 后编辑器会回到未授权状态；
   如果之前手动放过 ULF 且没删，它会重新被读到（可能是过期的）。
