# tools/hub4 — 本地许可服务的调试工具

3.0.0 起 UniFree 不再修改 Unity 的任何二进制文件，改为在本机冒充 Unity 自带的
licensing client，通过命名管道直接回答 Hub 与编辑器的许可查询。
原理与协议规格见 [`docs/fake-licensing-client.md`](../../docs/fake-licensing-client.md)。

## 运行时：已内嵌进 exe，这里没有运行时脚本

许可服务本身是 `src-tauri/src/fake_service.rs`，编译进 `unifree.exe`：

```powershell
unifree.exe --service    # 前台跑许可服务（调试用，Ctrl+C 退出）
unifree.exe --probe      # 逐根探测 12 个管道端点，结果写日志
```

> 3.0.0 早期用 `fake-client.mjs` + `fake-guard.ps1` + `launch-fake.vbs` 三个文件
> 部署到 `%APPDATA%\UnityHub\fake-guard\`，还要处理 UTF-8 BOM、双 BOM、
> 看门狗自启动等一堆脚本层问题。改成 Rust 后全部删除，
> 现在不需要 PowerShell / Node / VBS 任何运行时。

日志与状态文件：

| 路径 | 内容 |
|---|---|
| `%APPDATA%\UnityHub\fake-service.log` | 服务日志（握手、每个请求、连接/断开、清杀真 client） |
| `%APPDATA%\UnityHub\fake-guard\service.pid` | 服务进程号 |
| `%APPDATA%\UnityHub\fake-guard\service.lock` | 单实例锁 |
| `%APPDATA%\UnityHub\fake-guard\fake-guard.stop` | 放个文件即优雅退出 |

## 调试与抓包工具（不参与运行，仅开发用）

| 文件 | 作用 |
|---|---|
| `dump-ipc.mjs` | 管道中间人。把真 client 改名到 `-real`，自己在原管道名上监听并转发，记录每帧的 `tailHex`。**协议帧以 `0x0C` 结尾**就是靠它确认的 |
| `proxy-override.mjs` | 转发并改写响应（用于单独试某个字段的影响） |
| `proxy-hijack.mjs` | 握手转给真 client、其余自己应答（用于摸清握手字段约束） |
| `fake-client.mjs` | 早期的 Node 版应答实现，保留作协议参考（字段形状、默认能力集都在里面） |
| `test-editor-version.ps1` | 批量用 batchmode 启动各版本编辑器，读取日志里的许可状态 |

抓包日志写在 `%APPDATA%\UnityHub\ipc-dump.log`。

改动 `test-editor-version.ps1` 时注意：`.ps1` **必须是 UTF-8 with BOM**，
否则 PowerShell 5.1 按 ANSI/GBK 解析，中文注释会破坏引号配对、脚本静默失败。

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
