# Wayloom 项目开发约定

本文件适用于整个仓库。macOS 和 Windows 默认共用一套 React 界面和 Rust 产品核心。后续开发按下面的骨架放置源码，按职责选择目录。

## 目录骨架

```text
wayloom/
├── apps/
│   ├── desktop/                  # 双平台共享桌面
│   │   ├── frontend/src/         # React、TypeScript、样式和宿主 API 绑定
│   │   │   ├── pages/            # 用户可见的功能页
│   │   │   └── components/       # 多个页面复用的组件和工作区状态
│   │   ├── backend/              # Go/Wails 宿主、窗口、托盘、事件和 CLI 调用
│   │   └── assets/               # 共享图标、图片；tray/ 为托盘和菜单栏图标
│   ├── cli/                      # Rust 命令行与桌面命令入口；src/、tests/
│   ├── macos/
│   │   ├── ui/                   # 可选 SwiftUI 面板
│   │   ├── updates/              # Sparkle 更新逻辑及共享桌面的 Swift 桥接
│   │   └── health/               # macOS 网络探测工具
│   └── windows/
│       ├── ui/                   # 可选 WinForms 面板
│       └── platform/             # C# 会话、系统代理及飞连虚拟机控制
├── core/                         # 共享 Rust 库；公共入口 src/lib.rs
│   ├── src/
│   │   ├── config/               # 配置与分流规则，配合相邻的 config.rs
│   │   ├── imports/              # 订阅和配置导入
│   │   ├── speedtest/            # 延迟、测速与出口探测
│   │   └── platform/
│   │       ├── macos/            # macOS 控制器、网络、TUN 和服务
│   │       └── windows/          # Windows 的 Rust 控制器与平台适配
│   └── tests/                    # Rust 核心集成测试
├── providers/corplink/           # 飞连运行时，独立 Cargo 工作区和容器镜像
├── config/                       # 随仓库交付的默认配置和示例
│   └── sing-box/                 # 初始配置与用户配置示例
├── launchd/                      # macOS 服务的 plist 模板
├── packaging/
│   ├── macos/                    # App 元数据、签名校验材料和许可证
│   └── windows/                  # Windows 分发材料及 guest/ 启动文件
├── scripts/                      # Make 调用的开发、运行与诊断脚本
│   ├── corplink/                 # 飞连服务、容器和 Colima 实例管理
│   └── package/                  # 桌面资源组装、平台打包、签名和更新清单
├── tests/                        # 桌面更新、系统服务、安装包和恢复场景测试
├── .github/workflows/            # CI 工作流
├── Cargo.toml                    # 主 Rust 工作区，成员为 core 和 apps/cli
├── compose.yaml                  # 飞连容器服务定义
├── Makefile                      # 本地开发命令入口
├── README.md                     # 使用、开发与构建说明
└── RELEASES.md                   # 面向用户的版本说明
```

## 新功能放在哪里

- **双平台界面**：新页面放入 `apps/desktop/frontend/src/pages/`，共用控件放入同级 `components/`。页面通过 `src/api.ts` 调用 Go/Wails 宿主。共享图片和图标统一放入 `apps/desktop/assets/`；打包脚本会将前端产物和静态资源组装到 Go 构建目录。
- **跨平台行为**：配置校验、规则优先级、订阅解析和配置初始化在 `core/` 实现一次。常规桌面命令沿用 **React → Go/Wails → `wayloom desktop <action>` → Rust 核心**。CLI 负责命令分发和输入输出，Go 宿主负责调用、取消和向界面传递状态。例如调整规则优先级时，匹配逻辑改在 `core/src/config/` 及对应模块，前端只负责编辑和呈现。
- **平台能力**：Rust 控制器依赖操作系统的部分放入 `core/src/platform/<平台>/`。需要 Sparkle、AppKit、Windows 会话或系统代理 API 时，沿用已有 Swift、Go 平台文件或 C# 实现。系统能力可供共享桌面调用；`apps/macos/ui/` 和 `apps/windows/ui/` 只承载各自原生面板的界面代码。
- **飞连与规则数据**：飞连连接协议、认证及容器内执行的程序归 `providers/corplink/`，宿主机管理容器与实例的脚本归 `scripts/corplink/`。服务分类、服务组、域名和 IP 规则库、查询索引、DNS 重试数据、许可证及飞连清单统一维护在 GitLab 的 `yangyang/wayloom-rules` 仓库，由独立 Release 分发。应用仓库和安装包不携带这些数据。签名包验证、选择与回退由 `core/src/rule_data.rs` 和 `core/src/rule_update.rs` 处理。飞连清单单独导入，`tun_checks.company_url` 随清单保存。
- **打包与测试**：安装包要携带的元数据和分发文件放在 `packaging/`，生成或组装它们的脚本放在 `scripts/package/`。Rust 单元测试随模块，核心和 CLI 集成测试分别放在各自的 `tests/`；需要运行应用、服务或安装包的测试放在仓库根目录的 `tests/`。按改动涉及的平台和调用路径选择验证入口，具体命令见 [README.md](README.md) 和 [Makefile](Makefile)。

新增功能优先扩展对应模块。确需调整上述目录或跨层职责时，在同一变更中更新本文件及受影响的调用方、资源引用和构建入口。

本机规则分文件保存在 `~/.wayloom/config/`。个人规则、模板和服务出口归 `profile.json`，系统服务分类归 `system-rules.json`，飞连内网清单和企业探测地址 `tun_checks.company_url` 归 `corplink-rules.json`。已导入的签名包与上一版分类按摘要缓存在 `~/.wayloom/rules/`。独立服务分类的读写和事务恢复由 `core/src/service_file.rs` 统一处理，分类和选定出口在渲染时合并。

## 跨平台调用示例：保存飞连内网规则

共享界面向 [桌面命令入口](core/src/desktop.rs) 提交 `corp-rules-save`。规则格式、草稿版本校验和候选配置的生成由 [共享 Rust 逻辑](core/src/corplink.rs) 负责。公共入口将保存请求交给平台控制器。

- **macOS**：控制器把变更提交给持有配置锁的工作进程。[公司规则事务](core/src/platform/macos/corp_rules.rs) 校验候选配置，保存清单并调用控制器激活配置，同时处理失败后的文件恢复。
- **Windows**：[Rust 平台适配](core/src/platform/windows/mod.rs) 通过 `Wayloom.Platform.exe --desktop-call` 将请求交给 [C# 桌面会话](apps/windows/platform/DesktopSession.cs)。[Runtime.SaveCorpRules](apps/windows/platform/Runtime.cs) 持有配置锁，调用 Rust CLI 的 `corp-rules-prepare` 生成候选文件，再负责写盘、按运行状态重启服务和失败回滚。排查规则内容看共享 Rust 逻辑，排查保存后服务未生效看 C# 会话。

## macOS 更新相关验证

| 修改涉及 | 验证入口 |
| --- | --- |
| 更新签名配置、Swift 更新控件编译或原生 TUN 服务状态 | `make test updates`，见 [测试调度](scripts/test.sh) |
| Sparkle 下载、安装、延迟重启或共享桌面更新状态桥接 | 在 macOS 图形会话运行 `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer bash scripts/dev-env.sh python3 tests/update_install.py`。[隔离升级测试](tests/update_install.py) 使用独立测试 App；此项需单独运行。 |
