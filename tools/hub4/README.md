# tools/hub4 — 本地许可服务的运行时脚本

3.0.0 起 UniFree 不再修改 Unity 的任何二进制文件，改为在本机冒充 Unity 自带的
licensing client，通过命名管道直接回答 Hub 与编辑器的许可查询。
原理与协议规格见 [`docs/fake-licensing-client.md`](../../docs/fake-licensing-client.md)。

## 被 embed 进 exe 的运行时脚本

这 5 个文件由 `src-tauri/src/fake_guard.rs` 用 `include_str!` 编进二进制，
安装时释放到 `%APPDATA%\UnityHub\unifree-service\`：

| 文件 | 作用 |
|---|---|
| `fake-client.mjs` | 假 licensing client。监听 `Unity-LicenseClient-<user>` 及其 `-notifications`、`-1.19.0`~`-1.17` 等版本后缀管道，按 LocalIPC 协议应答 |
| `fake-guard.ps1` | 看门狗。5 秒一轮确保假 client 活着、清掉 Hub 自己拉起的真 client |
| `launch-fake.vbs` | 无窗口启动器（`WScript.Shell.Run ..., 0, False`），登录自启项指向它 |
| `install-fake.ps1` | 命令行安装（效果等同 UI 里的「启用」） |
| `uninstall-fake.ps1` | 命令行卸载 |

编码约定：`.ps1` **必须是 UTF-8 with BOM**（PowerShell 5.1 对无 BOM 文件按 ANSI/GBK
解析，中文注释会破坏引号配对）；`.vbs` **必须是纯 ASCII**。

## 调试与抓包工具（不参与运行，仅开发用）

| 文件 | 作用 |
|---|---|
| `dump-ipc.mjs` | 管道中间人。把真 client 改名到 `-real`，自己在原管道名上监听并转发，记录每帧的 `tailHex`。**协议帧以 `0x0C` 结尾**就是靠它确认的 |
| `proxy-override.mjs` | 转发并改写响应（用于单独试某个字段的影响） |
| `proxy-hijack.mjs` | 握手转给真 client、其余自己应答（用于摸清握手字段约束） |
| `test-editor-version.ps1` | 批量用 batchmode 启动各版本编辑器，读取日志里的许可状态 |

抓包日志写在 `%APPDATA%\UnityHub\ipc-dump.log`，假 client 日志在
`%APPDATA%\UnityHub\fake-client.log`，看门狗日志在 `%APPDATA%\UnityHub\fake-guard.log`。

## 2.x 的 patch client 方案已移除

2.x 曾走「把 `Unity.Licensing.Client.exe` 的签名校验函数改成 `mov eax,1; ret`」，
再提到 WindowsApps 目录里。3.0.0 删除了这条路径的所有脚本
（`hub4-guard.ps1`、`install-guard.ps1`、`nowindow.ps1`、`patch-hub4-client*.mjs` 等），
原因有二：

1. Hub 4.x 装在 `C:\Program Files\WindowsApps`，AppX 保护下即使 Administrators
   全权限、`takeown` 后、或 SYSTEM 身份都无法写入（`ACCESS_DENIED`）；
2. 假 client 与 patch client 在编辑器侧完全等价——两者都过不了
   `CN=Unity Technologies SF` 的 Authenticode 校验，编辑器都会报
   `Code 10 while verifying Licensing Client signature` 然后继续使用。
