# UniFree — 用假 licensing client 测试任意 Unity 编辑器版本的许可流程
#
#   powershell -ExecutionPolicy Bypass -File test-editor-version.ps1 `
#       -Installer "D:\Soft\UnityEditors\downloads\UnitySetup64-2021.3.45f1.exe" `
#       -Version "2021.3.45f1"
#
# 流程：静默安装 -> 用 -createProject 建一个空项目（batchmode）-> 抓许可相关日志
# 前提：fake-guard 正在运行（Unity-LicenseClient-<user> 管道被假 client 占用）
param(
    [Parameter(Mandatory = $true)][string]$Installer,
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$InstallRoot = "D:\Soft\UnityEditors",
    [switch]$SkipInstall
)

$ErrorActionPreference = "Stop"

$editorDir = Join-Path $InstallRoot $Version
$editorExe = Join-Path $editorDir "Editor\Unity.exe"
$clientExe = Join-Path $editorDir "Editor\Data\Resources\Licensing\Client\Unity.Licensing.Client.exe"

Write-Host "=== $Version ===" -ForegroundColor Cyan

# 1) 安装
if (-not $SkipInstall -and -not (Test-Path $editorExe)) {
    if (-not (Test-Path $Installer)) { throw "找不到安装包: $Installer" }
    Write-Host "静默安装到 $editorDir ..."
    $p = Start-Process -FilePath $Installer -ArgumentList "/S", "/D=$editorDir" -Verb RunAs -PassThru -Wait
    Write-Host "installer exit=$($p.ExitCode)"
    Start-Sleep -Seconds 5
}
if (-not (Test-Path $editorExe)) { throw "安装失败，找不到 $editorExe" }

# 2) 记录 client 信息（版本 + 签名状态）
if (Test-Path $clientExe) {
    $vi = (Get-Item $clientExe).VersionInfo
    $sig = Get-AuthenticodeSignature $clientExe
    Write-Host ("client: {0}  file={1}  sig={2}" -f $vi.ProductVersion, $vi.FileVersion, $sig.Status)
}

# 3) 确认假 client 在线
$pipes = Get-ChildItem '\\.\pipe\' -ErrorAction SilentlyContinue | Where-Object { $_.Name -match 'Unity-LicenseClient' }
$fake = Get-CimInstance Win32_Process -Filter "Name='node.exe'" -ErrorAction SilentlyContinue |
    Where-Object { $_.CommandLine -match 'fake-client' }
if (-not $fake) { Write-Warning "假 client 没在跑！先启动 fake-guard" }
Write-Host ("fake client pid={0}  pipes={1}" -f ($fake.ProcessId -join ','), $pipes.Count)

# 4) batchmode 建空项目，触发许可检查
$proj = Join-Path $env:TEMP ("unifree-test-" + $Version)
if (Test-Path $proj) { Remove-Item $proj -Recurse -Force -ErrorAction SilentlyContinue }
$log = Join-Path $env:TEMP ("unifree-$Version.log")
Remove-Item $log -Force -ErrorAction SilentlyContinue

$fakeLog = Join-Path $env:APPDATA "UnityHub\fake-client.log"
$beforeLines = if (Test-Path $fakeLog) { (Get-Content $fakeLog | Measure-Object -Line).Lines } else { 0 }

Write-Host "启动编辑器（batchmode, -createProject）..."
$ep = Start-Process $editorExe -ArgumentList @(
    "-createProject", $proj, "-batchmode", "-quit", "-nographics", "-logFile", $log
) -PassThru
$ep | Wait-Process -Timeout 600 -ErrorAction SilentlyContinue
Write-Host "editor exit=$($ep.ExitCode)"

Start-Sleep -Seconds 3

# 5) 结果
Write-Host "--- 许可相关日志 ---"
$licenseLines = Get-Content $log -ErrorAction SilentlyContinue |
    Select-String -Pattern "Licensing|License group|entitlement|Product:|Type:|Expiration:|No valid|serial"
if ($licenseLines) {
    $licenseLines | ForEach-Object { $_.Line.Trim() } | Select-Object -First 40
} else {
    Write-Host "(没有任何 licensing 日志)"
}

Write-Host "--- 假 client 收到的请求 ---"
if (Test-Path $fakeLog) {
    Get-Content $fakeLog | Select-Object -Skip $beforeLines |
        ForEach-Object { $_.Substring(0, [Math]::Min(150, $_.Length)) }
}

# 6) 判定
$logText = Get-Content $log -ErrorAction SilentlyContinue -Raw
$verdict = if ($logText -match "Serial number assigned to") { "ENTITLED (serial assigned)" }
    elseif ($logText -match "Product:\s*Unity Pro") { "ENTITLED (Unity Pro)" }
    elseif ($logText -match "No valid Unity Editor license") { "NOT ENTITLED" }
    elseif ($logText -match "Personal") { "Personal/Free" }
    else { "UNKNOWN — 看上面日志" }
Write-Host ""
Write-Host "=== $Version => $verdict ===" -ForegroundColor Green
