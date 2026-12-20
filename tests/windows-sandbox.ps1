param([string]$Script, [System.Collections.IDictionary]$Arguments)
$ErrorActionPreference = 'Stop'
$root = & "$PSScriptRoot/../scripts/dev-root.ps1"
$session = Join-Path $root ("tmp/test-" + [guid]::NewGuid())
$paths = @{ USERPROFILE="$session/user"; LOCALAPPDATA="$session/local"; TEMP="$session/tmp"; TMP="$session/tmp" }
$original = @{}
try {
    foreach ($name in $paths.Keys) {
        $original[$name] = [Environment]::GetEnvironmentVariable($name)
        $null = [IO.Directory]::CreateDirectory($paths[$name])
        [Environment]::SetEnvironmentVariable($name, $paths[$name])
    }
    & $Script @Arguments -Isolated
} finally {
    foreach ($name in $original.Keys) { [Environment]::SetEnvironmentVariable($name, $original[$name]) }
    if (Test-Path -LiteralPath $session) {
        $leases = @(Get-ChildItem -LiteralPath $session -Filter system-proxy.json -File -Recurse -Force)
        if ($leases.Count) { Write-Warning ("系统代理租约仍待恢复，保留测试目录 " + $session) }
        else { Remove-Item -LiteralPath $session -Recurse -Force }
    }
}
