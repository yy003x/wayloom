# Wayloom v1.1.0

## 更新内容

- 导入 Clash 配置时保留原有代理模式，分流规则可单独匹配 TCP 或 UDP。
- 初始配置使用 `profile.default.json`，个人分流示例使用 `profile.example.json`。Windows 首次保存配置时会保护已有文件。
- macOS 启动飞连时会恢复已迁移目录的服务锁和镜像选择，并核对旧容器的数据挂载。两端的受管飞连进程会清理旧版本中断写入遗留的配置和 Cookie 临时文件。

## macOS Apple Silicon

支持 macOS 15.0 及以上，构建号为 **32**。v1.0.4（构建 31）用户可在「设置 → 软件更新」检查更新。首次安装请将 DMG 中的 Wayloom 拖入「应用程序」。此包使用项目离线自签证书，未经 Apple 公证。[下载 macOS DMG](https://github.com/yy003x/wayloom/releases/download/v1.1.0/wayloom-arm64.dmg)

文件大小为 125,558,758 字节，SHA-256 为 `e1378877428ee85d3ae1a3d0328c68d825d1c616159a31fb2c872f05f83fca2c`。

## Windows 11 x64

完整解压 ZIP 后打开 `Wayloom.exe`。飞连运行环境随包提供，无需额外安装 Docker Desktop 或 WSL。[下载 Windows x64 ZIP](https://github.com/yy003x/wayloom/releases/download/v1.1.0/wayloom-windows-x64.zip)

文件大小为 126,271,848 字节，SHA-256 为 `c92bc00e177fd55918bc266b380ce85dc200291010cb20e2a6a2fe768653f4cc`。
