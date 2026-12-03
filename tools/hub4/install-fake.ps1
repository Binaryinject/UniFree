# 安装 Hub 4.x 假 licensing client 常驻服务（登录自启、无窗口）
#
# 装完之后 Unity Hub 4.x 直接显示已授权，不需要 ULF、不需要补丁 client、
# 不需要守卫抢管道，也不受 Unity 更新影响。
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File install-fake.ps1
param(
    [switch]$KeepOldGuard
)

$ErrorActionPreference = "Stop"

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$appDataHub = Join-Path $env:APPDATA "UnityHub"
$guardDir = Join-Path $appDataHub "fake-guard"
$startupVbs = Join-Path ([Environment]::GetFolderPath("Startup")) "UnityHub4-FakeClient.vbs"

# 1) 部署运行文件
New-Item -ItemType Directory -Path $guardDir -Force | Out-Null
foreach ($f in @("fake-client.mjs", "fake-guard.ps1", "launch-fake.vbs")) {
    $src = Join-Path $scriptDir $f
    if (-not (Test-Path $src)) { throw "缺少 $src" }
    Copy-Item $src (Join-Path $guardDir $f) -Force
}
Write-Host "已部署 -> $guardDir"

# 2) 节点存在性
$node = Get-Command node -ErrorAction SilentlyContinue
if (-not $node) { throw "找不到 node，先装 Node.js" }
Write-Host "node: $($node.Source)"

# 3) 停掉旧的补丁 client 方案（hub4 守卫 + 补丁 client），避免两套抢管道
if (-not $KeepOldGuard) {
    $me = $PID
    Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" |
        Where-Object { $_.ProcessId -ne $me -and $_.CommandLine -match 'hub4-guard\.ps1' } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Get-Process -Name "Unity.Licensing.Client" -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -like "*patched-client*" } |
        ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue }
    $oldStartup = Join-Path ([Environment]::GetFolderPath("Startup")) "UnityHub4-Guard.vbs"
    if (Test-Path $oldStartup) { Remove-Item $oldStartup -Force; Write-Host "已移除旧守卫自启项" }
}

# 4) 写登录自启（隐藏窗口）
$vbsBody = @"
Option Explicit
' UniFree - Unity Hub 4 fake licensing client guard (hidden, no console)
Dim sh, cmd
Set sh = CreateObject("WScript.Shell")
cmd = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File ""$(Join-Path $guardDir 'fake-guard.ps1')"""
sh.Run cmd, 0, False
"@
Set-Content -Path $startupVbs -Value $vbsBody -Encoding ASCII
Write-Host "已写入登录自启: $startupVbs"

# 5) 立即启动
$stopFile = Join-Path $appDataHub "fake-guard.stop"
Remove-Item $stopFile -Force -ErrorAction SilentlyContinue
$already = Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" |
    Where-Object { $_.CommandLine -match 'fake-guard\.ps1' }
if (-not $already) {
    Start-Process powershell.exe -ArgumentList "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$(Join-Path $guardDir 'fake-guard.ps1')`"" -WindowStyle Hidden
    Start-Sleep -Seconds 6
}

# 6) 状态
$guard = Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" |
    Where-Object { $_.CommandLine -match 'fake-guard\.ps1' }
$fake = Get-CimInstance Win32_Process -Filter "Name='node.exe'" |
    Where-Object { $_.CommandLine -match 'fake-client\.mjs' }
if ($guard) { Write-Host "看门狗: pid=$($guard.ProcessId -join ',')" } else { Write-Host "看门狗未运行，见 %APPDATA%\UnityHub\fake-guard.log" }
if ($fake) { Write-Host "fake-client: pid=$($fake.ProcessId -join ',')" } else { Write-Host "fake-client 未运行" }
Get-ChildItem '\\.\pipe\' -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match 'LicenseClient' } |
    ForEach-Object { Write-Host "pipe: $($_.Name)" }

Write-Host ""
Write-Host "完成。直接打开 Unity Hub 4.x 即为已授权状态。"
Write-Host "日志: $appDataHub\fake-guard.log / fake-client.log"
Write-Host "卸载: powershell -ExecutionPolicy Bypass -File uninstall-fake.ps1"
