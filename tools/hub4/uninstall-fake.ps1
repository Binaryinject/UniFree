# 卸载 Hub 4.x 假 licensing client 常驻服务
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File uninstall-fake.ps1
param(
    [switch]$KeepFiles
)

$ErrorActionPreference = "SilentlyContinue"

$appDataHub = Join-Path $env:APPDATA "UnityHub"
$guardDir = Join-Path $appDataHub "fake-guard"
$startupVbs = Join-Path ([Environment]::GetFolderPath("Startup")) "UnityHub4-FakeClient.vbs"

# 1) 自启项
if (Test-Path $startupVbs) {
    Remove-Item $startupVbs -Force
    Write-Host "已删除登录自启: $startupVbs"
}

# 2) 通知看门狗退出
Set-Content -Path (Join-Path $appDataHub "fake-guard.stop") -Value "1" -Encoding ASCII
Start-Sleep -Seconds 7

# 3) 兜底结束
Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" |
    Where-Object { $_.CommandLine -match 'fake-guard\.ps1' } |
    ForEach-Object {
        Write-Host "结束看门狗 pid=$($_.ProcessId)"
        Stop-Process -Id $_.ProcessId -Force
    }
Get-CimInstance Win32_Process -Filter "Name='node.exe'" |
    Where-Object { $_.CommandLine -match 'fake-client\.mjs' } |
    ForEach-Object {
        Write-Host "结束 fake-client pid=$($_.ProcessId)"
        Stop-Process -Id $_.ProcessId -Force
    }

# 4) 清理
Remove-Item (Join-Path $appDataHub "fake-guard.stop"), (Join-Path $appDataHub "fake-guard.pid"), (Join-Path $appDataHub "fake-guard.lock") -Force
if (-not $KeepFiles) {
    Remove-Item $guardDir -Recurse -Force
    Write-Host "已删除 $guardDir"
}

Write-Host "完成。Unity Hub 会回到它自带的 licensing client（未授权状态）。"
