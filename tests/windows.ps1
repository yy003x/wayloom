param([Parameter(Mandatory)][string]$Bundle, [switch]$SharedDesktop = $true, [switch]$Isolated)
$ErrorActionPreference = 'Stop'
$bundle = (Resolve-Path $Bundle).Path
$state = Join-Path $env:USERPROFILE '.wayloom'
if (Test-Path "$state/config/profile.json") { throw '此测试需要无 Wayloom 配置的独立 Windows 测试账户。' }
if (!$Isolated) {
    & "$PSScriptRoot/windows-sandbox.ps1" -Script $PSCommandPath -Arguments @{Bundle=$bundle; SharedDesktop=$SharedDesktop}
    return
}
$profilePath = "$state/config/profile.json"
$fixture = Join-Path $env:TEMP ("wayloom-storage-" + [guid]::NewGuid())
$realHome = $env:USERPROFILE
$realLocal = $env:LOCALAPPDATA
$journal = $null
$previousJournal = $null
try {
    $env:USERPROFILE = "$fixture/user"
    $env:LOCALAPPDATA = "$fixture/local"
    $originalData = [IO.Directory]::CreateDirectory("$env:LOCALAPPDATA/Wayloom")
    [IO.File]::WriteAllText("$originalData/profile.json",'{}')
    $blocked = Start-Process "$bundle/wayloom-cli.exe" 'init-storage' -Wait -PassThru -NoNewWindow -RedirectStandardError "$fixture/init-error"
    if (!$blocked.ExitCode -or (Test-Path "$env:USERPROFILE/.wayloom/config/profile.json")) { throw '已有用户数据时不应创建默认个人配置' }
    Move-Item -LiteralPath "$originalData/profile.json" -Destination "$fixture/archived-profile.json"
    & "$bundle/wayloom-cli.exe" init-storage
    if ($LASTEXITCODE) { throw '存储初始化失败' }
    $dest = "$env:USERPROFILE/.wayloom"
    $reported = & "$bundle/wayloom-cli.exe" profile-path
    if ($LASTEXITCODE -or [IO.Path]::GetFullPath($reported) -ne [IO.Path]::GetFullPath("$dest/config/profile.json")) { throw 'Windows CLI 使用了不同的配置位置' }
    # 损坏企业归档不能阻止共享会话 READY，也不能将旧地址交给当前企业。
    $null = [IO.Directory]::CreateDirectory("$dest/corplink/state")
    [IO.File]::WriteAllText("$dest/corplink/state/company.txt",'other')
    [IO.File]::WriteAllText("$dest/corplink/state/company-probes.json",'[broken')
    [IO.File]::WriteAllText("$dest/config/corplink-rules.json",'{"domain_suffix":[],"ip_cidr":[],"tun_checks":{"company_url":"https://old.test/"}}')
    $sessionInfo = New-Object System.Diagnostics.ProcessStartInfo
    $sessionInfo.FileName = "$bundle/Wayloom.Platform.exe"
    $sessionInfo.Arguments = '--desktop-session'
    $sessionInfo.UseShellExecute = $false
    $sessionInfo.RedirectStandardInput = $true
    $sessionInfo.RedirectStandardOutput = $true
    $session = [Diagnostics.Process]::Start($sessionInfo)
    try {
        $ready = $session.StandardOutput.ReadLineAsync()
        if (!$ready.Wait(15000) -or $ready.Result -ne 'READY') { throw '企业归档损坏阻断了共享桌面启动' }
        $probeStatus = 'null' | & "$bundle/wayloom-cli.exe" desktop corp-status | ConvertFrom-Json
        if ($LASTEXITCODE -or !$probeStatus.probe_error) { throw '未报告企业归档错误' }
        $localProfile = & "$bundle/wayloom-cli.exe" desktop profile | ConvertFrom-Json
        if ($LASTEXITCODE -or !$localProfile.revision -or $localProfile.tun_checks.company_url) { throw '归档异常时未隔离企业地址' }
    } finally {
        $session.StandardInput.Close()
        if (!$session.WaitForExit(10000)) { $session.Kill(); $session.WaitForExit() }
    }
    $journal = "$dest/run/service/system-proxy.json"
    $rolledBack = '{"Before":{"Flags":1},"Server":"127.0.0.1:19179"}'
    # fixture 只隔离文件；guard 操作的是当前账户的 WinINet。
    $proxyKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
    $beforeProxy = Get-ItemProperty $proxyKey
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = "$bundle/Wayloom.Platform.exe"
    $start.Arguments = '--proxy-guard 19179'
    $start.UseShellExecute = $false
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $guard = [Diagnostics.Process]::Start($start)
    try {
        $ready = $guard.StandardOutput.ReadLineAsync()
        if (!$ready.Wait(10000) -or $ready.Result -ne 'READY') { throw '系统代理测试 guard 未就绪' }
        if (!(Test-Path $journal)) { throw '运行目录缺少系统代理租约' }
    } finally {
        try { $guard.StandardInput.Close() } finally {
            if (!$guard.WaitForExit(10000)) { $guard.Kill(); $guard.WaitForExit() }
        }
    }
    $afterProxy = Get-ItemProperty $proxyKey
    if ((Test-Path $journal) -or $guard.ExitCode -or
        [int]$beforeProxy.ProxyEnable -ne [int]$afterProxy.ProxyEnable -or
        ($afterProxy.ProxyEnable -and $beforeProxy.ProxyServer -ne $afterProxy.ProxyServer)) {
        throw 'guard 退出后未按租约恢复系统代理'
    }
    # 无效文件引用可以阻止启动，代理恢复记录仍应被处理。记录不指向测试账户当前的代理。
    $previousJournal = "$dest/config/service/system-proxy.json"
    $null = [IO.Directory]::CreateDirectory((Split-Path $previousJournal))
    [IO.File]::WriteAllText($previousJournal,$rolledBack)
    [IO.File]::WriteAllText("$dest/config/profile.json",'{"service_rules_file":"invalid.json"}')
    [IO.File]::WriteAllText("$fixture/input",'')
    $rejected = Start-Process "$bundle/Wayloom.Platform.exe" '--desktop-session' -Wait -PassThru -NoNewWindow `
        -RedirectStandardInput "$fixture/input" -RedirectStandardOutput "$fixture/output" -RedirectStandardError "$fixture/error"
    if (!$rejected.ExitCode -or (Test-Path $previousJournal) -or [IO.File]::ReadAllText("$fixture/error") -notmatch 'system-rules.json') {
        throw '文件引用无效时未先恢复系统代理并报告配置错误'
    }
} finally {
    try {
        $pending = @(@($journal, $previousJournal) | Where-Object { $_ -and (Test-Path -LiteralPath $_) })
        if ($pending.Count) {
            # 即使 guard 被强制终止，也由持有会话互斥锁的正常启动入口恢复代理。
            [IO.File]::WriteAllText("$fixture/recover-input",'')
            $null = Start-Process "$bundle/Wayloom.Platform.exe" '--desktop-session' -Wait -PassThru -NoNewWindow `
                -RedirectStandardInput "$fixture/recover-input" -RedirectStandardOutput "$fixture/recover-output" -RedirectStandardError "$fixture/recover-error"
            foreach ($path in $pending) {
                if (Test-Path -LiteralPath $path) { throw "未能恢复当前账户的系统代理，已保留 $path" }
            }
        }
        if (Test-Path $fixture) { Remove-Item -LiteralPath $fixture -Recurse -Force }
    } finally {
        $env:USERPROFILE = $realHome
        $env:LOCALAPPDATA = $realLocal
    }
}
$proxyKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
function Proxy-State {
    $p = Get-ItemProperty $proxyKey
    @([int]$p.ProxyEnable,[string]$p.ProxyServer,[string]$p.ProxyOverride) -join '|'
}
$before = Proxy-State
$p = Start-Process "$bundle/Wayloom.exe" -PassThru
try {
    $limit = [DateTime]::UtcNow.AddSeconds(15)
    # 等待真实主窗口，排除初始化时创建的无标题窗口。
    while (!$p.HasExited -and $p.MainWindowTitle -ne 'Wayloom · 织路' -and [DateTime]::UtcNow -lt $limit) {
        Start-Sleep -Milliseconds 250
        $p.Refresh()
    }
    if ($p.MainWindowTitle -ne 'Wayloom · 织路') { throw "未找到 Wayloom 控制面板：$($p.MainWindowTitle)" }
    $initialText = [IO.File]::ReadAllText($profilePath)
    $initial = $initialText | ConvertFrom-Json
    $catalogPath = Join-Path (Split-Path $profilePath) 'system-rules.json'
    if ($initial.service_rules_file -ne 'system-rules.json' -or $initial.PSObject.Properties['service_rules'] -or
        ([IO.File]::ReadAllText($catalogPath)).Trim() -ne '[]') { throw '首次启动未拆分个人配置和系统服务分类' }
    Write-Host "首次启动 OK: $($p.MainWindowTitle)"
    $cli = Join-Path $bundle 'wayloom-cli.exe'
    if ($SharedDesktop) {
        # 第二个进程应将窗口交给已有会话，无需初始化另一套用户目录。
        $secondHome = Join-Path $env:TEMP ("wayloom-second-" + [guid]::NewGuid())
        try {
            $env:USERPROFILE = $secondHome
            $env:LOCALAPPDATA = "$secondHome/local"
            New-Item -ItemType Directory -Force $secondHome | Out-Null
            Copy-Item "$bundle/Wayloom.exe","$bundle/wayloom-cli.exe" -Destination $secondHome
            $second = Start-Process "$secondHome/Wayloom.exe" -PassThru
            if (!$second.WaitForExit(15000)) { $second.Kill(); throw '第二个共享桌面没有退出' }
            if ($second.ExitCode -or (Test-Path "$secondHome/.wayloom/run/service")) {
                throw '第二个 EXE 未能转交给现有桌面会话'
            }
        } finally {
            $env:USERPROFILE = $realHome
            $env:LOCALAPPDATA = $realLocal
            Remove-Item -LiteralPath $secondHome -Recurse -Force
        }
        [IO.File]::WriteAllText($catalogPath,'[broken')
        $broken = & $cli desktop system-rules-read | ConvertFrom-Json
        if ($LASTEXITCODE -or $broken.text -ne '[broken' -or !$broken.issue -or !$broken.base) { throw '无法打开损坏的分类原文' }
        @{save_system_rules=@{base=$broken.base;rules=@()}} | ConvertTo-Json -Depth 4 -Compress | & $cli desktop edit
        if ($LASTEXITCODE -or [IO.File]::ReadAllText($catalogPath).Trim() -ne '[]') { throw '无法从桌面修复损坏的分类文件' }
        $about = & $cli desktop about | ConvertFrom-Json
        if ($LASTEXITCODE -or $about.platform -ne 'windows') { throw '共享桌面无法读取 Rust 后端版本' }
        $corp = 'null' | & $cli desktop corp-status | ConvertFrom-Json
        if ($LASTEXITCODE -or $corp.vm -ne 'Stopped' -or $corp.PSObject.Properties['container']) {
            throw '共享桌面未返回已停止的 QEMU 虚拟机状态'
        }
        $password = [Guid]::NewGuid().ToString('N')
        $data = "proxies:`n  - {name: desktop-import, type: socks5, server: 127.0.0.1, port: 17121, username: ci-user, password: $password}`nrules:`n  - MATCH,desktop-import"
        $request = @{data=$data;template='original';url='https://subscription.example/nodes'}
        $preview = $request | ConvertTo-Json -Compress | & $cli desktop preview-import | ConvertFrom-Json
        if ($LASTEXITCODE -or $preview.nodes -ne 1 -or $preview.issues.Count) { throw '桌面导入预览失败' }
        $request.base = $preview.base
        $request | ConvertTo-Json -Compress | & $cli desktop apply-import
        if ($LASTEXITCODE -or (Get-Content $profilePath -Raw | ConvertFrom-Json).nodes[0].tag -ne 'desktop-import') { throw '桌面导入未保存' }
        $saved = (Get-FileHash $profilePath).Hash
        $conflict = $request | ConvertTo-Json -Compress | & $cli desktop apply-import 2>&1 | Out-String
        if (!$LASTEXITCODE -or $conflict -notmatch 'profile_conflict' -or (Get-FileHash $profilePath).Hash -ne $saved) { throw '旧预览未被正确拒绝' }
        $desktopProfile = & $cli desktop profile | ConvertFrom-Json
        $probe = @{target='direct'; kind='latency'; revision=$desktopProfile.revision; url='https://example.com/'} | ConvertTo-Json -Compress
        $speed = $probe | & $cli desktop speed | ConvertFrom-Json
        $sample = $speed.results[0]
        if ($LASTEXITCODE -or $sample.delay_ms -lt 1 -or $sample.reused -isnot [bool]) { throw "节点延迟探测失败：$($sample.error)" }

        $corpPath = Join-Path (Split-Path $profilePath) 'corplink-rules.json'
        $originalRules = if (Test-Path $corpPath) { [IO.File]::ReadAllText($corpPath) }
        try {
            [IO.File]::WriteAllText($corpPath, '{"domain_suffix":["corp.test"],"ip_cidr":[]}')
            & $cli desktop start
            if ($LASTEXITCODE) { throw '共享会话启动 mixed 失败' }
            # WebView2 和内核都在运行时，当前账户的缓存目录仍可整项删除。
            $null = New-Item -ItemType Directory -Force "$state/cache/tmp"
            Remove-Item -LiteralPath "$state/cache" -Recurse -Force
            $status = & $cli desktop status | ConvertFrom-Json
            if ($LASTEXITCODE -or !$status.ready) { throw '清空缓存后 mixed 不再就绪' }
            [IO.File]::WriteAllText($corpPath, '{"domain_suffix":[],"ip_cidr":[]}')
            $active = 'null' | & $cli desktop outlets | ConvertFrom-Json
            if ($LASTEXITCODE -or $active.selections.target -notcontains 'corplink') { throw '活动出口未保留启动时使用的飞连规则' }
            $previous = $active.revision
            $cred = @{tag='desktop-import'; account=$desktopProfile.nodes[0].account; password=$null}
            $cred | ConvertTo-Json -Compress | & $cli desktop credential
            if ($LASTEXITCODE) { throw '删除测试节点凭据失败' }
            $rejected = & $cli desktop restart 2>&1 | Out-String
            if (!$LASTEXITCODE -or $rejected -notmatch '密码') { throw '无效候选配置未在重启前被拒绝' }
            $stillRunning = ('null' | & $cli desktop outlets | ConvertFrom-Json).revision
            if ($LASTEXITCODE -or !$previous -or $stillRunning -ne $previous) { throw '无效配置中断了原代理' }
            $cred.password = $password
            $cred | ConvertTo-Json -Compress | & $cli desktop credential
            if ($LASTEXITCODE) { throw '恢复测试节点凭据失败' }
            & $cli desktop restart
            if ($LASTEXITCODE) { throw '有效配置未能重启' }
            $current = 'null' | & $cli desktop outlets | ConvertFrom-Json
            if ($LASTEXITCODE -or !$current.revision -or $current.revision -eq $previous) { throw '成功重启后未建立新会话' }
            if ($current.selections.target -contains 'corplink') { throw '重启后诊断仍报告上一会话的飞连出口' }
            foreach ($changes in @(@{mode='global'}, @{selected='direct'}, @{mode='direct'}, @{mode='rule'})) {
                @{changes=$changes} | ConvertTo-Json -Compress | & $cli desktop edit
                if ($LASTEXITCODE) { throw '运行中应用代理策略失败' }
                $status = & $cli desktop status | ConvertFrom-Json
                $expected = if ($changes.ContainsKey('mode')) { $changes.mode } else { 'global' }
                if ($LASTEXITCODE -or !$status.ready -or $status.mode -ne $expected) { throw "运行快照未使用预期模式 $expected" }
                if ($changes.ContainsKey('selected')) {
                    $savedStrategy = & $cli desktop profile | ConvertFrom-Json
                    if ($LASTEXITCODE -or $savedStrategy.selected -ne $changes.selected) { throw '单独切换全局出口未保存' }
                }
            }
            $sessionBefore = ('null' | & $cli desktop outlets | ConvertFrom-Json).revision
            if ($LASTEXITCODE -or !$sessionBefore) { throw '无法读取当前代理会话' }
            $doc = 'null' | & $cli desktop corp-rules-read | ConvertFrom-Json
            if ($LASTEXITCODE -or !$doc.base) { throw '无法读取内网清单版本' }
            $site = '{"domain_suffix":[],"ip_cidr":[],"tun_checks":{"company_url":"https://corp.test/"}}'
            @{base=$doc.base;text=$site} | ConvertTo-Json -Compress | & $cli desktop corp-rules-save
            if ($LASTEXITCODE) { throw '保存可选企业探测地址失败' }
            $status = & $cli desktop status | ConvertFrom-Json
            if ($LASTEXITCODE -or !$status.ready -or $status.tun_checks.company_url -ne 'https://corp.test/') { throw '可选探测地址未同步到运行状态' }
            $sessionAfter = ('null' | & $cli desktop outlets | ConvertFrom-Json).revision
            if ($LASTEXITCODE -or $sessionAfter -ne $sessionBefore) { throw '仅修改可选企业探测地址导致内核重启' }

            $refresh = @{data=$data.Replace('17121','17122');refresh=$true;source_id=$desktopProfile.subscription.id}
            $preview = $refresh | ConvertTo-Json -Compress | & $cli desktop preview-import | ConvertFrom-Json
            if ($LASTEXITCODE -or !$preview.base -or $preview.issues.Count) { throw '运行中刷新订阅预览失败' }
            $refresh.base = $preview.base
            $refresh | ConvertTo-Json -Compress | & $cli desktop apply-import
            if ($LASTEXITCODE -or (Get-Content $profilePath -Raw | ConvertFrom-Json).nodes[0].port -ne 17122) { throw '运行中订阅刷新未保存变更' }
            $updated = ('null' | & $cli desktop outlets | ConvertFrom-Json).revision
            if ($LASTEXITCODE -or !$updated -or $updated -eq $sessionAfter) { throw '节点端口变更后未切换到新代理会话' }
            $status = & $cli desktop status | ConvertFrom-Json
            if ($LASTEXITCODE -or !$status.ready) { throw '订阅刷新后代理未就绪' }
        } finally {
            & $cli desktop stop
            if ($null -ne $originalRules) { [IO.File]::WriteAllText($corpPath,$originalRules) }
            elseif (Test-Path $corpPath) { Remove-Item -LiteralPath $corpPath }
        }
    } else {
        $elapsed = [Diagnostics.Stopwatch]::StartNew()
        $nativePanelStatus = & $cli status 2>&1 | Out-String
        if (!$LASTEXITCODE -or $nativePanelStatus -notmatch 'WinForms' -or $elapsed.Elapsed.TotalSeconds -gt 10) { throw '原生托盘未及时提示使用原生面板' }
    }
} finally { if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() } }
if ($SharedDesktop) {
    $owner = Get-Process -Name Wayloom.Platform -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $bundle 'Wayloom.Platform.exe') }
    foreach ($process in $owner) {
        if (!$process.WaitForExit(20000)) { throw '关闭宿主后控制进程未退出' }
    }
    [IO.File]::WriteAllText($profilePath, $initialText)
}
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
        if (Test-Path "$state/run/sing-box/sing-box.log") { Get-Content "$state/run/sing-box/sing-box.log" -Tail 20 }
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
