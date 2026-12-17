$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) 'wayloom'
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$lock = [Threading.Mutex]::new($false, "Global\Wayloom.DevRoot.$sid")
try {
    try { $null = $lock.WaitOne() } catch [Threading.AbandonedMutexException] { }
    try {
        $dir = [IO.Directory]::CreateDirectory($root)
        if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "临时根目录不能是链接：$root" }
        $boot = (Get-CimInstance Win32_OperatingSystem -Property LastBootUpTime).LastBootUpTime.ToUniversalTime().Ticks.ToString()
        $marker = Join-Path $root '.boot-session'
        $previous = if ([IO.File]::Exists($marker)) { [IO.File]::ReadAllText($marker) }
        if ($previous -and $previous -ne $boot) {
            foreach ($name in 'build','dist','docker','tmp') {
                $path = Join-Path $root $name
                if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
            }
        }
        if ($previous -ne $boot) { [IO.File]::WriteAllText($marker, $boot) }
    } finally { $lock.ReleaseMutex() }
} finally { $lock.Dispose() }
$root
