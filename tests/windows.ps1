param([Parameter(Mandatory)][string]$Bundle)
$ErrorActionPreference = 'Stop'
$bundle = (Resolve-Path $Bundle).Path
$state = Join-Path $env:LOCALAPPDATA 'Wayloom'
if (Test-Path $state) { throw '此测试需要无 Wayloom 配置的独立 Windows 测试账户。' }
$profilePath = "$state/profile.json"
$proxyKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
function Proxy-State {
    $p = Get-ItemProperty $proxyKey
    @([int]$p.ProxyEnable,[string]$p.ProxyServer,[string]$p.ProxyOverride) -join '|'
}
$before = Proxy-State
$p = Start-Process "$bundle/Wayloom.exe" -PassThru
try {
    $limit = [DateTime]::UtcNow.AddSeconds(15)
    # WinForms 初始化中也会创建无标题窗口，等待实际控制面板完成显示。
    while (!$p.HasExited -and $p.MainWindowTitle -ne 'Wayloom · 织路' -and [DateTime]::UtcNow -lt $limit) {
        Start-Sleep -Milliseconds 250
        $p.Refresh()
    }
    if ($p.MainWindowTitle -ne 'Wayloom · 织路') { throw "未找到 Wayloom 控制面板：$($p.MainWindowTitle)" }
    if ((Get-FileHash $profilePath).Hash -ne (Get-FileHash "$bundle/profile.default.json").Hash) { throw '首次启动未写入随包初始配置' }
    Write-Host "首次启动 OK: $($p.MainWindowTitle)"
} finally { if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() } }
$base = Get-Content $profilePath -Raw | ConvertFrom-Json
foreach ($mode in @('mixed','system','tun')) {
    $base.system_proxy = $mode -eq 'system'
    $base.tun = $mode -eq 'tun'
    $base | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 $profilePath
    $savedProfile = (Get-FileHash $profilePath).Hash
    $out = "$state/$mode.out"
    $err = "$state/$mode.err"
    $p = Start-Process "$bundle/Wayloom.exe" -ArgumentList '--check','https://example.com/' -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
    if (!$p.WaitForExit(90000)) { $p.Kill(); throw "$mode 超时" }
    if ($p.ExitCode -ne 0) {
        if (Test-Path "$state/sing-box.log") { Get-Content "$state/sing-box.log" -Tail 20 }
        throw "$mode 失败：$(Get-Content $err -Raw)"
    }
    if ((Get-Content $out -Raw) -notmatch 'HTTP [23][0-9]{2}') { throw "$mode 缺少成功 HTTP 响应" }
    if ((Get-FileHash $profilePath).Hash -ne $savedProfile) { throw "$mode 启动覆盖了已有配置" }
    if ((Proxy-State) -ne $before) { throw "$mode 未恢复原系统代理" }
    if (Get-NetAdapter -Name 'Wayloom' -ErrorAction SilentlyContinue | Where-Object Status -eq Up) { throw '退出后 TUN 网卡仍活动' }
    Write-Host "$mode OK, $(Get-Content $out)"
}
$base.tun = $false
$base | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 $profilePath
$request = @{data="proxies:`n  - {name: demo, type: socks5, server: 127.0.0.1, port: 1080}";template='basic'} | ConvertTo-Json -Compress
$request | & "$bundle/wayloom-cli.exe" import $profilePath "$state/candidate.json"
if ($LASTEXITCODE -or (Get-Content "$state/candidate.json" -Raw | ConvertFrom-Json).nodes[0].tag -ne 'demo') { throw 'Clash 导入失败' }
