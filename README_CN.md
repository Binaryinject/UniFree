# UniFree 3.0.0

[English](README.md) | [中文](README_CN.md)

> Unity Hub & Unity Editor 免许可工具 —— **不修改任何 Unity 文件**

## 3.0.0 换了方案

2.x 的做法是改 Unity 的二进制（补丁 `Unity.Licensing.Client.exe` 的签名校验 + 生成签名过的 ULF）。
3.0.0 直接用本地服务冒充 Unity 的 licensing client：

```
Unity Hub / 编辑器  ──命名管道──>  unifree.exe --service（常驻进程）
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
- **免登录** - 写 `hubConfig.json`，不强制登录也能进项目
- **屏蔽升级** - 禁止 Hub 自动检查更新
- **自动迁移** - 从 2.x 升上来会检测旧补丁并一键还原 + 启用新方案
- **零运行时依赖** - 服务内嵌在程序自身，不需要 PowerShell / Node / VBS
- **现代化界面** - Tauri 2.0 + React + Material-UI
- **多语言** - 中文 & 英文

## 快速开始

1. 从 [Releases](https://github.com/Binaryinject/UniFree/releases) 下载最新版
2. 直接双击 `unifree.exe`（**不需要管理员**）
3. 进入 **许可服务** 选项卡 → 点 **"启用"**
4. 按需拨动 **免登录** / **屏蔽升级**，开关即时生效，无需确认
5. 打开 Unity Hub 即可看到已授权

启用后服务会注册登录自启，开机自动在后台运行，Hub 启动前它已经在监听 IPC 通道了：

- **Windows**：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
- **macOS**：`~/Library/LaunchAgents/com.binaryinject.unifree.license-service.plist`

> 从 2.x 升级：启动后会弹「检测到旧版补丁」，点"还原并启用"即可。
> 它会还原被补丁过的编辑器 client、清理旧方案目录、再启用新方案。
> 这一步需要管理员权限（要写 `Program Files`）。

## 实测覆盖

| 宿主 | licensing client | 协议 | 结果 |
|---|---|---|---|
| Hub 4.0.2 | 1.19.0 | 1.19 | 许可证页显示 PRO，含起止日期 |
| Hub 3.22.5 | 1.18.3 | 1.18.3 | 授权通过 |
| 编辑器 6000.3.28f1 | 1.19.0 | 1.19 | `Product: Unity Pro / ULF` |
| 编辑器 2022.3.62f1 | 1.16.2 | 1.16.2 | 序列号已分配 |
| 编辑器 2021.3.45f1 | 1.15.4 | 1.15.4 | 序列号已分配 |
| 编辑器 2020.3.49f1 | 1.12.1 | 1.12 | 序列号已分配 |

## 平台支持

| 平台 | 状态 |
|---|---|
| Windows | ✅ 完整实现（命名管道 + `HKCU\...\Run`，Hub 3.x / 4.x + 2020~6000 编辑器） |
| macOS | ✅ 完整实现（Unix Domain Socket `/tmp/Unity-LicenseClient-<user>*.sock` + LaunchAgent，已在 arm64 + Hub 3.22.6 / 编辑器 6000.3.28f1 实测通过） |

2.x 时代的 macOS AOT 补丁文档 [docs/macos-licensing-client.md](docs/macos-licensing-client.md) 保留作为历史参考。

## 工作原理

### 许可

Unity 的 `Unity.Licensing.Client.exe` 只通过命名管道提供许可，协议是**明文 JSON**，
帧分隔符是 `0x0C`（不是换行）。服务占住同名管道，按协议回应：

```
HandshakeRequest                → HandshakeResponse（5 个必需字段 + context）
EntitlementGroupsDetailsRequest → Unity Pro 授权组（含 matchedEntitlements / tag / type）
EntitlementDetailsRequest       → 默认能力集 + 请求里问到的所有 id
EntitlementsRequest (3.x 独有)  → entitlements map 里带上 key
UpdateLicenseRequestV2          → 202 Request accepted
```

两个容易踩的点：

- **字段不能省**。Hub 4.x 用 serde 反序列化，授权组少 `tag` / `type` 会让整条应答被判失败，
  回落到 `404 Found 0 entitlement groups`，日志里表现为
  `checkEditorEntitlement: ... without granting com.unity.editor.ui`。
- **`matchedEntitlements` 是累加不是覆盖**。Hub 只问 `com.unity.editor.access.xlts` 之类，
  按请求覆盖会把 `com.unity.editor.ui` 从组里抹掉，随后被判 not entitled。

协议版本按请求回显，所以 1.12 ~ 1.19 都能对上；管道的版本后缀
（`-1.19.0` / `-1.18.0` / `-1.17.4` …）也一并监听，共 12 个端点。

### Hub 行为

直接写 `%APPDATA%\UnityHub\hubConfig.json`：

```json
{ "hubDisableSignInRequired": true, "hubDisableAutoUpdate": true }
```

### 命令行安装（不走 GUI）

```powershell
unifree.exe --service    # 前台跑许可服务（调试用）
unifree.exe --probe      # 逐根探测管道连通性并写日志
```

服务单实例由 `%APPDATA%\UnityHub\fake-guard\service.lock` 保证；
在 `%APPDATA%\UnityHub\fake-guard\fake-guard.stop` 放个文件就能让它优雅退出。

## 构建

```bash
npm install
npm run tauri build
```

Windows 需要 Windows SDK（`winget install Microsoft.WindowsSDK.10.0.26100`）。

## 文档

- [假 licensing client：协议分析与实现](docs/fake-licensing-client.md) —— 3.0.0 主文档
- [Hub 4.x 工具链说明](tools/hub4/README.md) —— 抓包 / 调试脚本
- [编辑器 DLL 补丁（已废弃）](docs/editor-dll-patching.md)
- [macOS AOT client 补丁（已废弃）](docs/macos-licensing-client.md)

## 许可

见 [LICENSE](LICENSE)。
