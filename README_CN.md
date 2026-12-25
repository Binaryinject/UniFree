# UniFree 3.0.5

[English](README.md) | [中文](README_CN.md)

> Unity Hub & Unity Editor 免许可工具 —— **不修改任何 Unity 文件**

## 3.0.0 换了方案

2.x 的做法是改 Unity 的二进制（补丁 `Unity.Licensing.Client.exe` 的签名校验 + 生成签名过的 ULF）。
3.0.0 直接用本地服务冒充 Unity 的 licensing client：

```
Unity Hub / 编辑器  ──命名管道 (Win) / Unix Socket (macOS)──>  unifree --service（常驻进程）
                                                                自己回答 Handshake 和 Entitlement 查询
```

| | 2.x 打补丁 | 3.0.0 假 client |
|---|---|---|
| 改 Unity 文件 | 要改 client / asar / IL | **一个都不改** |
| 需要 ULF | 要 | **不需要** |
| 需要管理员 | 要（写 `Program Files`） | **不需要**（仅 Windows 还原旧补丁时用到） |
| Unity 升级后 | 锚点变了要重打 | 不受影响（协议版本按请求回显） |
| 支持范围 | Windows + macOS | **Windows + macOS** |

技术细节见 [docs/fake-licensing-client.md](docs/fake-licensing-client.md)。

## 功能特性

- **许可服务** - 本地进程冒充 licensing client，Hub 与编辑器通用，免 ULF
- **覆盖 2020 ~ 6000** - 协议 1.12 → 1.19 一套实现通吃
- **免登录** - 写入 Hub `Settings`、`settings.json` 与 `hubConfig.json` 并由后台服务每 30 秒巡检兜底，兼容 Hub 3.15.x / 3.22+ / 4.x，被云端刷新或升级覆写后自动恢复
- **屏蔽升级** - 禁止 Hub 自动检查更新
- **自动迁移** - 从 2.x 升上来会检测旧版 Hub 与编辑器补丁，一键还原 + 启用新方案
- **零运行时依赖** - 服务内嵌在程序自身，不需要 PowerShell / Node / VBS
- **现代化界面** - Tauri 2.0 + React + Material-UI（Toast 即时反馈 + 可折叠日志抽屉）
- **多语言** - 中文 & 英文

## 快速开始

1. 从 [Releases](https://github.com/Binaryinject/UniFree/releases) 下载最新版（Windows 选 `*-setup.exe`，Apple Silicon macOS 选 `*_aarch64.dmg`）
2. 启动 **UniFree**（**不需要管理员**；macOS 请先将 `UniFree.app` 拖入 `/Applications` —— 因未购买 Apple 开发者公证，经浏览器下载首次打开如提示“已损坏”或无法验证开发者，执行一次 `xattr -cr /Applications/UniFree.app` 即可）
3. 进入 **许可服务** 选项卡 → 点 **"启用服务"**
4. 按需拨动 **免登录** / **屏蔽升级**，开关即时生效（重启 Unity Hub 生效）
5. 打开 Unity Hub 即可看到已授权

启用后服务会注册登录自启，开机自动在后台运行，Hub 启动前它已经在监听 IPC 通道了：

- **Windows**：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
- **macOS**：`~/Library/LaunchAgents/com.binaryinject.unifree.license-service.plist`

> **多账户 / CI（Jenkins 等用其他 Windows 用户跑 batchmode）**
> Windows 上服务会为**当前用户 + 本机所有本地账户 + `extra-users.txt` 里列出的账户**同时占住
> `\\.\pipe\Unity-LicenseClient-<user><suffix>` 管道（每个账户 12 个端点），管道 DACL 允许本机
> 其他账户连接。所以即使用 `jenkins` 之类的账户运行 `Unity.exe -batchmode`，只要服务已在任意
> 账户会话中运行，就能连到它。
> 无法自动枚举的账户（域账户等）把用户名逐行写进
> `%APPDATA%\UnityHub\fake-guard\extra-users.txt`（或机器级 `%ProgramData%\UniFree\extra-users.txt`），
> 服务每 30 秒巡检一次，新出现的账户也会被自动补上管道。
> 注意：`HKCU\...\Run` 只在**当前用户交互登录**时触发；纯 CI 机器没有交互登录时，需要手动或在
> CI 任务里先运行一次 `unifree.exe --service`（无窗口常驻）。

> **macOS 多账户 / CI**：`/tmp/Unity-LicenseClient-<user>*.sock` 会同时为**当前用户 + 本机所有本地账户（UID ≥ 500）
> + `extra-users.txt` 里的名字**绑定，权限 `0666` 允许本机其他账户连接，并每 30 秒重新枚举。
> 额外用户名写入 `~/Library/Application Support/UnityHub/fake-guard/extra-users.txt` 或
> `/Library/Application Support/UniFree/extra-users.txt`（每行一个，`#` 为注释）。
> LaunchAgent 是按用户注册的：无交互登录的 CI 账户需要自己启动一次
> `/Applications/UniFree.app/Contents/MacOS/unifree --service`。

> 从 2.x 升级：启动后会弹「检测到旧版补丁」，点"还原并启用"即可。
> 它会还原被补丁过的 Unity Hub 与编辑器文件、清理旧方案目录、再启用新方案。
> Windows 还原 `Program Files` 下文件需要管理员权限；macOS 若还原 `Unity Hub.app` 被系统拦截，
> 在「系统设置 → 隐私与安全性 → App 管理」开启 **UniFree** 后重试即可。

## 实测覆盖

| 宿主 | licensing client | 协议 | 结果 |
|---|---|---|---|
| Hub 4.0.2（Windows） | 1.19.0 | 1.19 | 许可证页显示 PRO，含起止日期 |
| Hub 3.22.5（Windows）/ 3.22.6（macOS） | 1.18.3 | 1.18.3 | 授权通过 |
| Hub 3.15.4（Windows） | 1.17.4 | 1.17.4 | 免登录与屏蔽升级生效 |
| 编辑器 6000.3.28f1（Windows & macOS arm64） | 1.19.0 | 1.19 | `Product: Unity Pro / ULF` |
| 编辑器 2022.3.62f1 | 1.16.2 | 1.16.2 | 序列号已分配 |
| 编辑器 2021.3.45f1 | 1.15.4 | 1.15.4 | 序列号已分配 |
| 编辑器 2020.3.49f1 | 1.12.1 | 1.12 | 序列号已分配 |

## 平台支持

| 平台 | 状态 |
|---|---|
| Windows | ✅ 完整实现（命名管道多账户 + `HKCU\...\Run`，Hub 3.x / 4.x + 2020~6000 编辑器） |
| macOS | ✅ 完整实现（Unix Domain Socket `/tmp/Unity-LicenseClient-<user>*.sock` + LaunchAgent，已在 arm64 + Hub 3.22.6 / 编辑器 6000.3.28f1 实测通过） |

2.x 时代的 macOS AOT 补丁文档 [docs/macos-licensing-client.md](docs/macos-licensing-client.md) 保留作为历史参考。

## 工作原理

### 许可

Unity 的 `Unity.Licensing.Client` 通过本地 IPC 提供许可，协议是**明文 JSON**，
帧分隔符是 `0x0C`（不是换行）：

- **Windows**：命名管道 `\\.\pipe\Unity-LicenseClient-<user><suffix>`（每个本机账户 12 个端点；DACL 允许 Everyone）
- **macOS**：Unix Domain Socket `/tmp/Unity-LicenseClient-<user><suffix>.sock`（共 17 个端点，带 inode 巡检防抢占自愈）

服务占住同名端点，按协议回应：

```
HandshakeRequest                 → HandshakeResponse（5 个必需字段 + context）
EntitlementGroupsDetailsRequest  → Unity Pro 授权组（含 matchedEntitlements / tag / type）
EntitlementDetailsRequest        → 默认能力集 + 请求里问到的所有 id
EntitlementsRequest (3.x/2020+)  → entitlements map（值为序列号字符串）+ 顶层 serialNumber
UpdateLicenseRequestV2           → 202 Request accepted
```

两个容易踩的点：

- **字段不能省**。Hub 4.x 用 serde 反序列化，授权组少 `tag` / `type` 会让整条应答被判失败，
  回落到 `404 Found 0 entitlement groups`，日志里表现为
  `checkEditorEntitlement: ... without granting com.unity.editor.ui`。
- **`matchedEntitlements` 是累加不是覆盖**。Hub 只问 `com.unity.editor.access.xlts` 之类，
  按请求覆盖会把 `com.unity.editor.ui` 从组里抹掉，随后被判 not entitled。

协议版本按请求回显，所以 1.12 ~ 1.19 都能对上；带版本后缀
（`-1.19.0` / `-1.18.0` / `-1.17.4` …）也与裸名一并监听。

### Hub 行为

同时写入 `Settings`（Hub 3.22+ / 4.x 持久层）、`settings.json`（`hubSettings` 持久层，兼容漏写 `await electronSettings.get()` 的 Hub 3.15.x）与 `hubConfig.json`（若存在）：

- **Windows**：`%APPDATA%\UnityHub\Settings`、`%APPDATA%\UnityHub\settings.json` 与 `%APPDATA%\UnityHub\hubConfig.json`
- **macOS**：`~/Library/Application Support/UnityHub/Settings`、`~/Library/Application Support/UnityHub/settings.json` 与 `~/Library/Application Support/UnityHub/hubConfig.json`

```json
{ "hubDisableSignInRequired": true, "hubDisableAutoUpdate": true }
```

开关意图会同步持久化到 UniFree 自身配置（Windows：`%APPDATA%\UniFree\config.json`，macOS：`~/Library/Application Support/UniFree/config.json`）。后台许可服务在启动时及每隔 30 秒巡检一次，一旦检测到 Hub 配置文件被云端刷新、升级或重装覆写/丢失，会自动按设定补写恢复（同样尊重显式关闭）。

### 命令行（不走 GUI）

```powershell
# Windows
unifree.exe --service    # 前台跑许可服务（调试用）
unifree.exe --probe      # 逐根探测管道连通性并写日志
```

```bash
# macOS
/Applications/UniFree.app/Contents/MacOS/unifree --service
/Applications/UniFree.app/Contents/MacOS/unifree --probe
```

服务单实例由 UnityHub 数据目录下的 `fake-guard/service.lock` 保证（Windows 为 `%APPDATA%\UnityHub`，
macOS 为 `~/Library/Application Support/UnityHub`）；在 `fake-guard/fake-guard.stop` 放个文件就能让它优雅退出。

## 构建

```bash
npm install
npm run tauri build
```

Windows 需要 Windows SDK（`winget install Microsoft.WindowsSDK.10.0.26100`）。

## 更新日志

### 3.0.5
- **所有本地账户共用授权服务**：服务现在同时为当前用户和本机全部本地账户提供端点。
  - Windows：每个本地账户监听 12 条命名管道（`Unity-LicenseClient-<user><suffix>`），显式 Everyone DACL，每 30 秒重枚举（#19）。
  - macOS：每个本地账户（UID 500–65000）监听 17 个 Unix socket，权限 `0666`，每 30 秒重枚举。
  - 额外账户写入 `extra-users.txt`（Windows：`%APPDATA%\UnityHub\fake-guard\extra-users.txt` 与 `%ProgramData%\UniFree\extra-users.txt`；macOS：`~/Library/Application Support/UnityHub/fake-guard/extra-users.txt` 与 `/Library/Application Support/UniFree/extra-users.txt`）。
  - 握手上下文的 `EnvironmentUser` 改为**连接方账户**，不再是服务进程的账户。
  - 修复以其他账户（如 Jenkins）运行 batchmode / CI 的问题：编辑器不再回退到真 client 并报 "No valid Unity Editor license found"。

### 3.0.4
- **支持 Extended LTS 编辑器**：服务现在会授予 `com.unity.editor.access.xlts` 授权，Hub 可以正常安装 Extended LTS 编辑器。
- 文档：补充 Hub 3.15.4 的验证结果与 30 秒配置守护（watchdog）说明。

### 3.0.3
- 服务会每 30 秒复查并恢复 Hub 的免登录 / 禁用自动更新开关，被 Hub 更新或云端刷新覆盖后会自动写回（#17）。

### 3.0.2
- 持久化写入 `settings.json`（`hubSettings` 层），修复 Unity Hub 3.15.x 的免登录补丁失效问题（#16）。

### 3.0.1
- macOS：在 macOS Tauri 配置中启用 ad-hoc 打包签名，并补充 Gatekeeper 的 `xattr -cr` 处理说明。
- Windows：桌面 shell 已是管理员时跳过降权。
- 移除遗留的 `.mimocode` 目录。

## 文档

- [假 licensing client：协议分析与实现](docs/fake-licensing-client.md) —— 3.0.0 主文档
- [Hub 4.x 工具链说明](tools/hub4/README.md) —— 抓包 / 调试脚本
- [编辑器 DLL 补丁（已废弃）](docs/editor-dll-patching.md)
- [macOS AOT client 补丁（已废弃）](docs/macos-licensing-client.md)

## 许可

见 [LICENSE](LICENSE)。
