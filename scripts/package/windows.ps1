[CmdletBinding()]
param([string]$OutputDirectory, [switch]$SharedDesktop = $true)
$ErrorActionPreference = 'Stop'
if ($SharedDesktop) { Write-Host '桌面界面：React' } else { Write-Host '桌面界面：WinForms' }
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$devRoot = & "$root/scripts/dev-root.ps1"
if (!$OutputDirectory) { $OutputDirectory = Join-Path $devRoot 'dist/windows-x64' }
$out = [IO.Path]::GetFullPath($OutputDirectory)
if (Test-Path $out) { throw "请选择新的打包目录：$out" }
$null = New-Item -ItemType Directory -Path $out
$hash = [Security.Cryptography.SHA256]::Create()
try { $checkout = [BitConverter]::ToString($hash.ComputeHash([Text.Encoding]::UTF8.GetBytes($root))).Replace('-','').Substring(0,12) } finally { $hash.Dispose() }
$work = Join-Path $devRoot "build/$checkout"
$scratch = Join-Path $devRoot ("tmp/" + [guid]::NewGuid())
$cacheEnv = @{ CARGO_HOME="$work/cargo"; GOPATH="$work/go"; GOCACHE="$work/go-build"; GOMODCACHE="$work/go-mod"; npm_config_cache="$work/npm"; TEMP=$scratch; TMP=$scratch }
$previousEnv = @{}
$null = [IO.Directory]::CreateDirectory($scratch)
function Fetch-Checked($url, $path, $expected) {
    curl.exe -q -fLsS --retry 3 --proto '=https' --proto-redir '=https' --output $path $url
    if ($LASTEXITCODE -ne 0 -or (Get-FileHash $path -Algorithm SHA256).Hash -ne $expected) {
        throw "上游文件下载或校验失败：$url"
    }
}
Push-Location $root
try {
    foreach ($name in $cacheEnv.Keys) {
        $previousEnv[$name] = [Environment]::GetEnvironmentVariable($name)
        [Environment]::SetEnvironmentVariable($name,$cacheEnv[$name])
    }
    $target = Join-Path $work 'target'
    cargo build --locked --release --target x86_64-pc-windows-msvc --target-dir $target -p wayloom
    if ($LASTEXITCODE) { throw 'Windows CLI 构建失败' }
    Copy-Item "$target/x86_64-pc-windows-msvc/release/wayloom.exe" "$out/wayloom-cli.exe"
    $compiler = "$env:WINDIR/Microsoft.NET/Framework64/v4.0.30319/csc.exe"
    $sources = @(Get-ChildItem -Path apps/windows -Recurse -File -Filter *.cs | ForEach-Object FullName)
    $cliVersion = & "$out/wayloom-cli.exe" --version
    if ($LASTEXITCODE -or $cliVersion -notmatch '^wayloom (\d+\.\d+\.\d+)$') { throw '无法获取客户端版本' }
    $versionSource = Join-Path $scratch 'AssemblyVersion.cs'
    $version = $Matches[1]
    $releaseInfo = [xml](Get-Content -Raw packaging/macos/info.plist)
    $build = $releaseInfo.SelectSingleNode('/plist/dict/key[text()="CFBundleVersion"]/following-sibling::*[1]').InnerText
    if ($build -notmatch '^\d+$' -or $version -ne $releaseInfo.SelectSingleNode('/plist/dict/key[text()="CFBundleShortVersionString"]/following-sibling::*[1]').InnerText) {
        throw '双平台版本或构建号不一致'
    }
    "[assembly: System.Reflection.AssemblyVersion(`"$version.$build`")]" | Set-Content -Encoding ascii $versionSource
    $sources += $versionSource
    & $compiler /nologo /codepage:65001 /target:winexe /platform:x64 /optimize+ "/out:$out/Wayloom.Platform.exe" /reference:System.Windows.Forms.dll /reference:System.Drawing.dll /reference:System.Web.Extensions.dll /reference:System.Security.dll $sources
    if ($LASTEXITCODE) { throw 'Windows 托盘程序构建失败' }
    if ($SharedDesktop) {
        $desktop = Join-Path $scratch 'desktop'
        node scripts/package/stage-desktop.mjs $desktop
        if ($LASTEXITCODE) { throw '共享桌面源码准备失败' }
        npm.cmd --prefix "$desktop/frontend" ci --no-audit --no-fund
        if ($LASTEXITCODE) { throw '共享桌面依赖安装失败' }
        npm.cmd --prefix "$desktop/frontend" run build
        if ($LASTEXITCODE) { throw '共享页面构建失败' }
        go -C $desktop build -tags production -mod=readonly -trimpath -ldflags '-H windowsgui' -o "$out/Wayloom.exe" .
        if ($LASTEXITCODE) { throw '共享桌面构建失败' }
    } else {
        Copy-Item "$out/Wayloom.Platform.exe" "$out/Wayloom.exe"
    }
    $archive = Join-Path $scratch 'sing-box.zip'
    Fetch-Checked 'https://github.com/SagerNet/sing-box/releases/download/v1.14.8/sing-box-1.14.8-windows-amd64.zip' $archive '2d92eebbfe43cba7830eabac506309a97bf7ba6b2e8ba54543dc49baf3fb84f6'
    Expand-Archive $archive "$scratch/kernel"
    $kernel = "$scratch/kernel/sing-box-1.14.8-windows-amd64"
    Copy-Item "$kernel/sing-box.exe","$kernel/libcronet.dll" $out
    $licenses = New-Item -ItemType Directory -Path "$out/licenses"
    Copy-Item "$kernel/LICENSE" "$licenses/sing-box.txt"
    Copy-Item packaging/macos/GPL-3.0.txt,config/sing-box/rules/*LICENSE.txt,config/sing-box/rules/NOTICE.txt $licenses
    Copy-Item apps/desktop/frontend/packages/MZ-GUI-LICENSE "$licenses/MZ-GUI.txt"
    Copy-Item apps/desktop/frontend/packages/Bootstrap-Icons-LICENSE "$licenses/Bootstrap-Icons.txt"
    Copy-Item providers/corplink/LICENSE "$licenses/corplink.txt"
    Copy-Item providers/corplink/NOTICE.md "$licenses/corplink-notice.md"
    Copy-Item providers/corplink/vendor/boringtun/LICENSE.md "$licenses/boringtun.md"
    Copy-Item config/corplink.example.json,config/sing-box/profile.default.json,config/sing-box/profile.example.json $out
    Copy-Item packaging/windows/README.md "$out/README.md"
    $source = New-Item -ItemType Directory -Path "$out/source"
    Fetch-Checked 'https://codeload.github.com/SagerNet/sing-box/tar.gz/refs/tags/v1.14.8' "$source/sing-box-1.14.8.tar.gz" '253d963ad2a3faca734a0fdb83eaa4fcb56b904617f2da40a52a1b05123a03b2'
    git archive --format=tar.gz --prefix=wayloom/ -o "$source/wayloom.tar.gz" HEAD
    if ($LASTEXITCODE) { throw '源码归档失败' }
    git rev-parse HEAD | Set-Content -Encoding ascii "$source/revision.txt"
    @{version=$version; build=[int]$build; commit=(Get-Content -Raw "$source/revision.txt").Trim()} |
        ConvertTo-Json | Set-Content -Encoding ascii "$source/build.json"
} finally {
    foreach ($name in $previousEnv.Keys) { [Environment]::SetEnvironmentVariable($name,$previousEnv[$name]) }
    Pop-Location
    Remove-Item -LiteralPath $scratch -Recurse -Force
}
