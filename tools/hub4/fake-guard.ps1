# UniFree — Hub 4.x 假 licensing client 的看门狗
#
# 常驻后台，保证 `fake-client.mjs` 一直在跑（它监听 Unity-LicenseClient-<user>
# 与 -1.19.0 两根管道，替 Unity Hub 4.x 提供授权应答）。
#
# fake-client 崩了 / 被 Hub 结束 -> 5 秒内重新拉起。
# 不依赖任何 Unity 二进制：Hub 更新、client 换版本都不影响。
param(
    [int]$IntervalSeconds = 5
)

$ErrorActionPreference = "SilentlyContinue"

$appDataHub = Join-Path $env:APPDATA "UnityHub"
$guardDir = Join-Path $appDataHub "fake-guard"
$fakeScript = Join-Path $guardDir "fake-client.mjs"
$launchVbs = Join-Path $guardDir "launch-fake.vbs"
$logFile = Join-Path $appDataHub "fake-guard.log"
$pidFile = Join-Path $appDataHub "fake-guard.pid"
$stopFile = Join-Path $appDataHub "fake-guard.stop"
$lockFile = Join-Path $appDataHub "fake-guard.lock"

# 单实例：独占打开 lock
try {
    $guardLock = [System.IO.File]::Open($lockFile,
        [System.IO.FileMode]::OpenOrCreate,
        [System.IO.FileAccess]::ReadWrite,
        [System.IO.FileShare]::None)
    $guardLock.SetLength(0)
    $b = [Text.Encoding]::UTF8.GetBytes("$PID")
    $guardLock.Write($b, 0, $b.Length)
    $guardLock.Flush()
} catch {
    exit 0
}

function Write-Log([string]$msg) {
    try {
        Add-Content -Path $logFile -Value ("{0} {1}" -f (Get-Date -Format "yyyy-MM-dd HH:mm:ss"), $msg) -Encoding UTF8
        if ((Get-Item $logFile).Length -gt 262144) {
            $tail = Get-Content $logFile -Tail 300
            Set-Content -Path $logFile -Value $tail -Encoding UTF8
        }
    } catch {}
}

function Get-FakeClient {
    Get-CimInstance Win32_Process -Filter "Name='node.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine -match 'fake-client\.mjs' }
}

function Start-FakeClient {
    if (-not (Test-Path $fakeScript)) {
        Write-Log "ERROR: 找不到 $fakeScript"
        return
    }
    if (Test-Path $launchVbs) {
        Start-Process wscript.exe -ArgumentList "//nologo", "`"$launchVbs`"" -WindowStyle Hidden
    } else {
        Start-Process node -ArgumentList "`"$fakeScript`"" -WorkingDirectory $guardDir -WindowStyle Hidden
    }
    Write-Log "已拉起 fake-client"
}

Set-Content -Path $pidFile -Value $PID -Encoding ASCII
Write-Log "=== fake-guard started (pid=$PID) ==="

while ($true) {
    if (Test-Path $stopFile) {
        Write-Log "收到停止信号，退出"
        Get-FakeClient | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
        Remove-Item $pidFile, $stopFile -Force -ErrorAction SilentlyContinue
        exit 0
    }
    $procs = @(Get-FakeClient)
    if ($procs.Count -eq 0) {
        Start-FakeClient
        Start-Sleep -Seconds 2
    }
    Start-Sleep -Seconds $IntervalSeconds
}
