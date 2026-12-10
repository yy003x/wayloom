param([Parameter(Mandatory)][string]$Bundle)
$ErrorActionPreference = 'Stop'
$bundle = (Resolve-Path $Bundle).Path
$services = Get-Service docker,com.docker.service,WslService,LxssManager -ErrorAction SilentlyContinue
foreach ($service in $services) {
    Set-Service $service.Name -StartupType Disabled
    if ($service.Status -ne 'Stopped') { Stop-Service $service.Name -Force }
    Write-Host "$($service.Name) $((Get-Service $service.Name).Status), disabled for portable test"
}
# 模拟干净的用户环境，防止构建机已有的 MSYS2、Docker 或 QEMU 为发行包补齐依赖。
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
$qemu = Start-Process "$bundle/corplink-vm/qemu-system-x86_64.exe" -ArgumentList '--version' -PassThru -RedirectStandardOutput "$env:TEMP/wayloom-qemu.out" -RedirectStandardError "$env:TEMP/wayloom-qemu.err"
if (!$qemu.WaitForExit(15000)) {
    # Windows 加载器可能以对话框报告组件错误，CI 没有交互桌面可供点击。
    Add-Type -AssemblyName UIAutomationClient
    $root = [Windows.Automation.AutomationElement]::RootElement
    $filter = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ProcessIdProperty,$qemu.Id)
    foreach ($dialog in $root.FindAll([Windows.Automation.TreeScope]::Children,$filter)) {
        Write-Host $dialog.Current.Name
        foreach ($child in $dialog.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)) { Write-Host $child.Current.Name }
    }
    $qemu.Kill()
    throw '随包 QEMU 无法启动'
}
Get-Content "$env:TEMP/wayloom-qemu.out","$env:TEMP/wayloom-qemu.err"
if ($qemu.ExitCode -ne 0) { throw ('QEMU 加载失败 0x{0:X8}' -f $qemu.ExitCode) }
$company = 'Wayloom-Portable-CI'
$hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($company))).ToLowerInvariant()
$dir = Join-Path "$env:LOCALAPPDATA/Wayloom/corplink" $hash
if (Test-Path $dir) { throw '需要独立的飞连测试数据目录' }
$null = New-Item -ItemType Directory -Path $dir -Force
$cfg = Get-Content "$bundle/corplink.example.json" -Raw | ConvertFrom-Json
$cfg.company_name = $company
# 使用真实客户端，保留在连接控制面的阶段，不向任何企业提交授权请求。
$cfg | Add-Member -NotePropertyName server -NotePropertyValue 'https://wayloom-ci.invalid'
$cfg | ConvertTo-Json | Set-Content -Encoding utf8 "$dir/config.json"
foreach ($expected in 'initialized','resumed') {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process "$bundle/Wayloom.exe" -ArgumentList '--check-corplink',$company -PassThru -RedirectStandardOutput "$dir/check.out" -RedirectStandardError "$dir/check.err"
    try {
        if (!$p.WaitForExit(150000)) { $p.Kill(); throw '等待真实飞连进程超时' }
        if ($p.ExitCode -ne 0) { throw (Get-Content "$dir/check.err" -Raw) }
        if ((Get-Content "$dir/check.out" -Raw) -notmatch 'auth-status=connecting') { throw '未收到飞连授权服务的预期应答' }
        if (!(Select-String -Path "$dir/vm.log" -SimpleMatch "Wayloom guest: $expected")) { throw "企业数据盘状态错误：$expected" }
        if (Get-NetTCPConnection -State Listen -LocalPort 1080,18080 -ErrorAction SilentlyContinue) { throw '停止后本机端口没有释放' }
        Write-Host "$expected OK, real provider /auth-status=connecting, boot/check/stop $([math]::Round($clock.Elapsed.TotalSeconds,1)) seconds"
    } catch {
        if (Test-Path "$dir/vm.log") { Get-Content "$dir/vm.log" -Tail 80 }
        throw
    }
}
$probe = Join-Path $bundle 'Wayloom.PasswordCheck.exe'
try {
    $checkSource = (Get-Item -LiteralPath (Join-Path $PSScriptRoot 'windows-corplink-password.cs')).FullName
    & "$env:WINDIR/Microsoft.NET/Framework64/v4.0.30319/csc.exe" /nologo /codepage:65001 "/out:$probe" $checkSource
    if ($LASTEXITCODE) { throw '凭据验证程序编译失败' }
    & $probe $company $dir
    if ($LASTEXITCODE) { throw '账号密码启动、复用或切换失败' }
} finally { if (Test-Path $probe) { Remove-Item -LiteralPath $probe } }
