# Wayloom 双平台桌面改造执行计划

**Wayloom 的业务功能在 Rust 中实现一次，产品页面在 React 中实现一次。** 在已有平台能力范围内，修改导入规则、代理就绪条件或测速结果归属，只改共享业务代码。从同一提交构建 macOS 和 Windows 安装包，两端即获得相同的新行为。新增系统能力时，由相应平台补充适配。

共享桌面已接入 Wayloom 的 Rust 后端，宿主使用 MZ-GUI `v0.0.5` 和 Wails `v3.1.0`。macOS 已可本地构建运行，Windows 已实现共享入口和原生会话控制。阶段 5 的默认入口切换与旧页面移除，等待 Windows 11 真机验收。[桌面依赖](../../apps/desktop/go.mod)

## 一、目标目录与迁移归属

下图列出共享实现的目录结构，以及迁移期间用于对照和回退的原生入口。

```text
wayloom/
├── apps/
│   ├── desktop/                     两端共用的 Go/Wails 桌面宿主
│   │   ├── go.mod
│   │   ├── main.go                  注册服务、加载页面、装配系统资源
│   │   ├── desktop_service.go       React 调用的 DesktopService 方法和类型
│   │   ├── backend_client.go        调用 Rust 后端，传递请求、结果、错误和进度
│   │   ├── tray.go                  共享托盘状态、菜单动作、窗口唤起
│   │   ├── tray_darwin.go           macOS 菜单栏事件及资源接入
│   │   ├── tray_windows.go          Windows 托盘事件及资源接入
│   │   └── frontend/
│   │       ├── package.json
│   │       ├── packages/            固定版本的 UI Kit 分发包及许可
│   │       └── src/
│   │           ├── main.tsx         挂载 React
│   │           ├── App.tsx          共享主题、导航和页面装配
│   │           ├── pages/           配置、代理、测速、飞连等产品页面
│   │           └── components/      基于 @mz-gui/ui-kit 的产品组件
│   ├── cli/src/                     桌面、终端和 Make 共用的 Rust 命令入口
│   ├── macos/
│   │   ├── health/                  保留的原生探测工具
│   │   └── app/                     迁移期 SwiftUI 入口，正式切换后移除旧页面
│   └── windows/                     原生控制进程、系统代理守护、提权及 VM 句柄
│                                    旧 WinForms 页面保留至正式切换
├── backend/src/                     两端共用的 Rust 业务核心
│   ├── entry.rs                     装配共享用例和平台适配
│   ├── config.rs                    配置模型、路由语义、校验和渲染
│   ├── imports.rs                   候选配置、版本冲突、预览和提交规则
│   ├── imports/                     格式解析和订阅下载
│   ├── proxy.rs                     代理启停、就绪判断、失败恢复
│   ├── speedtest.rs                 节点与出口组的测速规则和结果有效性
│   ├── corplink.rs                  企业连接的启动、授权等待和就绪流程
│   └── platform/
│       ├── macos/                   launchd、TUN helper、网卡和路由
│       └── windows/                 对接会话控制进程、系统代理和凭据
├── providers/corplink/              两端共用的飞连客户端和隧道实现
├── launchd/                         macOS 服务定义
├── scripts/
│   ├── corplink/                    macOS Colima 与容器操作
│   └── package/                     macos.sh、windows.ps1 等构建入口
└── packaging/
    ├── macos/                       应用资源、签名和许可文件
    └── windows/                     Windows 包资源和 guest 启动材料
```

| 现有入口 | 迁移时如何拆分 |
| --- | --- |
| `apps/desktop/service.go`、`frontend/src/main.tsx` | 将原型的 Wails 方法移入 `desktop_service.go`，子进程通信移入 `backend_client.go`。React 挂载留在 `main.tsx`，导航迁到 `App.tsx`，具体页面随功能迁入 `pages/`。 |
| `backend/src/lib.rs`、`windows_backend.rs`、`apps/windows/Runtime.cs` | 在 `proxy.rs` 提取一份代理生命周期。把现有 `platform/macos.rs` 及 macOS 专用的 manager、TUN 等模块归入 `platform/macos/`；将调用 Windows 原生操作的 Rust 代码归入 `platform/windows/`。保持 CLI 的命令和结果兼容。 |
| `apps/macos/app/`、`apps/windows/Wayloom.cs` | 产品页面、编辑草稿和展示迁到共享 React。订阅刷新、测速排队等业务判断迁到相应用例。原生层保留系统回调与进程句柄，旧页面在阶段 5 退出。 |
| `providers/corplink/`、`scripts/corplink/`、Windows VM 代码 | 现有飞连客户端继续处理认证和隧道。Wayloom 的 `corplink.rs` 统一“启动、等待授权、报告就绪、停止”的流程，通过适配分别操作 Colima 和 Windows VM。 |

**调用关系。** 两端页面均经过 Wails 绑定调用同一个 `DesktopService`。普通短操作由 Go 通过标准输入输出调用随包 Rust CLI；已有 CLI、Make 和脚本也进入同一份 Rust 用例。持续持有进程的操作交给阶段 3 的会话后台。Rust 定义请求、结果及错误码，Go 负责传递，React 负责展示。界面根据后端返回的状态和可用操作绘制控件。[CLI 入口](../../apps/cli/src/entry.rs)

## 二、实施顺序

| 阶段 | 可交付的结果 | 前置条件 |
| --- | --- | --- |
| 1. 桌面入口 | 两个平台实际打开同一页面，读取随包 Rust 后端信息 | 可以从本机原型开工。双端窗口验收需要 macOS arm64 和具备交互会话的 Windows 11 x64 |
| 2. 配置导入 | 同一文件在两端完成预览、确认、提交和冲突处理 | 桌面入口和后端通信已通 |
| 3. 配置与服务 | 共用配置编辑、节点、入口切换、启停及状态页 | 导入已跑通，配置写入有统一归属 |
| 4. 诊断与飞连 | 共用剩余业务页面和后台操作 | 服务状态和平台进程生命周期已接好 |
| 5. 切换正式入口 | 现有打包命令生成使用共享桌面的 App 和 ZIP | 已有功能能从新桌面正常操作 |

### 阶段 1　建立可运行的共享桌面

1. 复用现有 Go module 和 npm 锁文件。原型引用的 `vendor/mz-gui-ui-kit-0.0.5.tgz` 被本机 Git 忽略。将按 MZ-GUI 固定版本生成的 npm 包连同许可放入前端可跟踪的 `packages/`，同步更新 `package.json` 和锁文件。独立检出后用 `npm ci` 构建，两端使用同一份组件。
2. 先做一个真正的“关于 Wayloom”区域。两端嵌入同一份前端构建产物，读取各自随包 Rust CLI 的版本。macOS 解析 App 的 Helpers 目录，Windows 解析 EXE 同目录。版本查询失败时显示真实错误。同步验证 Windows 11 免安装包所需的 WebView2 在目标环境可用，缺失时给出明确的启动提示。
3. macOS 复用 `make build desktop`，Windows 开发包运行 `./scripts/package/windows.ps1 -SharedDesktop -OutputDirectory <新目录>`。沿用现有 Windows 工作流的构建步骤时须显式传入该开关。保留旧产品入口用于对照，在隔离账户或测试机上验收会写入配置或改变系统网络的操作。[macOS 开发包](../../scripts/package/desktop-macos.sh) · [Windows 打包入口](../../scripts/package/windows.ps1)
4. 由 `tray.go` 统一管理托盘实例，将 Wayloom 提供的正常、异常、可更新状态映射为菜单和图标，接入 MZ-GUI 的窗口隐藏和唤起能力。MZ-GUI v0.0.5 的 `Controller.Bind` 会自行创建托盘，只在绑定时设置图标。实现动态更新时应由同一个托盘实例接收状态变化。两个平台文件分别把 macOS 点击、Windows 双击及右键菜单接到共享动作。

**两端各开一次真实窗口。** 从仓库独立构建的两个桌面程序都能打开同一页面，显示正确的后端版本。关闭窗口后能从菜单栏或托盘重新打开。此时旧包仍可正常构建。

### 阶段 2　从预览到应用，打通配置导入

共享导入页面将文件或订阅交给 Rust 生成候选配置、校验内核并读取可用的当前出口。macOS 控制器负责运行中应用，Windows 会话控制进程负责协调运行状态与保存。旧原生页面保留作验收对照。[Rust 导入实现](../../backend/src/imports.rs) · [共享导入页](../../apps/desktop/frontend/src/pages/Import.tsx) · [Windows 会话控制](../../apps/windows/DesktopSession.cs)

React 和 Go 的 `PreviewImport`、`ApplyImport` 均使用一个 `ImportRequest` 对象。预览时发送文件内容、订阅来源、模板和本次填写的凭据，确认时复用同一份请求并填入预览返回的 `base`。Rust 在写锁内检查版本及端点，冲突由页面显示并允许重新预览。

| 桌面接口 | Rust 负责的语义 |
| --- | --- |
| `PreviewImport` | 接受 Wayloom JSON、Clash YAML 或已取回的 HTTPS 订阅内容。复用 `ImportRequest` 和既有模板，返回 `base`、节点/组/规则数量、缺失凭据、校验问题及可取得的当前出口。 |
| `ApplyImport` | 确认时使用同一份已预览内容、选项和 `base`。在配置写锁内核对版本、来源和凭据端点，执行内核校验，再提交配置。返回保存和运行生效的实际状态。 |
| `GetProfile` | 回读已保存的配置和版本。普通视图返回展示所需字段，完整 JSON 编辑通过明确操作读取。节点密码和私有订阅地址沿用现有存储权限，排除在日志、错误详情和分享导出之外。 |

本地文件、订阅下载、订阅刷新和凭据补录走同一份导入逻辑。4 MiB 限制、HTTPS 校验和订阅来源检查集中在 Rust。Windows 保存失败或代理运行时要求先停止，均返回可识别的结果。macOS 已有的应用、验收和恢复流程继续由原控制器执行。页面根据结果提示“已生效”“已保存，启动后生效”或“需要先停止”。

**用同一份 Clash 文件完成双端验收。** 在两端的测试账户中，通过新面板导入文件，得到相同的节点、规则及校验问题。取消预览后原配置保持原值。预览后从另一入口改动配置，再提交旧预览，两端都提示重新预览，保留后写入的内容。正常提交后从各自原有配置路径读到新内容。

### 阶段 3　迁移配置、服务状态和网络接管

1. **配置与路由。** 从 [Swift 模型](../../apps/macos/app/app.swift)、[可视化编辑器](../../apps/macos/app/configeditor.swift) 和 [Windows 面板](../../apps/windows/Wayloom.cs) 迁移节点与组、规则与 DNS、模式、出口选择、节点密码、完整 JSON 和设置页。共用现有 `Profile`、`Snapshot`、渲染器及校验。局部修改保留未编辑字段，完整替换保留并发冲突检查。按日刷新订阅沿用来源检查、重试时间和编辑中推迟刷新的行为。
2. **配置与运行状态分别返回。** 桌面同时显示已保存设置和实际生效状态。Rust 返回服务是否运行、TUN/系统代理实际状态、权限或恢复动作，以及操作失败的原因。共享页面按返回值绘制控件。macOS 可运行中应用、Windows 当前要求先停代理等差异由平台能力表达。
3. **共享启停用例。** 把 macOS 控制器和 Windows `Runtime.Start/Stop` 的共同决策迁入 `proxy.rs`，以“读取配置 → 请求平台启动 → 检查就绪 → 返回状态或恢复资源”串起一次操作。桌面和 CLI 调用同一入口。平台适配返回实际进程、网络与权限状态，并按共享流程的决定取得或释放资源。[macOS 控制器](../../backend/src/lib.rs) · [Windows 运行时](../../apps/windows/Runtime.cs)
4. **平台持有进程。** macOS 复用 launchd、现有 manager、操作锁和恢复记录；桌面退出后，已启动的代理可继续运行。Windows 由托盘宿主持有当前用户会话唯一的控制子进程。桌面和独立 CLI 的启停、查询都路由到这个实例，通过当前用户专用的命名管道连接；CLI 请求启动时可以唤起托盘宿主，单纯查询可以直接报告未运行。关闭面板时隐藏窗口，退出宿主时释放资源，宿主崩溃时沿用控制管道关闭触发恢复。现有 `host`、系统代理守护和 Job Object 继续承担各自的系统操作。

**用旧配置走一遍新入口。** 两端在同一套页面完成编辑、启动、停止和状态查询，能直接使用已有配置、凭据及偏好。macOS 检查既有 helper 及 TUN 切换失败后的恢复。Windows 检查收起窗口后代理继续运行、退出后恢复先前系统设置、崩溃后回收资源，并保留用户期间自行改动的设置。

### 阶段 4　迁移诊断、测速和飞连

| 功能 | 共用的部分 | 平台保留及验收重点 |
| --- | --- | --- |
| 活动连接、日志、网站健康和出口 IP | 统一连接行、日志读取、探测目标与出口结果，在同一页面展示 | 各端从真实内核、日志或网卡取得数据。分别验证所选代理出口与指定网卡直连，失败时显示对应目标和原因。 |
| 节点和出口组测速 | 迁移 Swift 中的组成员展开、排队、并发控制和结果归属，复用 Rust 单节点探测。保留组目标 URL、嵌套组和按配置版本隔离结果的行为 | 核实 Windows 随包内核对 `tools networkquality` 的支持，适配现有实现中的 `/dev/stdin`、curl 路径和进程终止方式。更换订阅、节点端点或密码后，旧队列和结果不得归到新节点。 |
| 飞连内网 | 统一企业选择、登录方式、启动、等待本人授权、就绪、失败、停止和内网探测流程 | macOS 继续用 Colima/容器及既有配置，Windows 继续用 QEMU、企业数据盘、DPAPI 凭据及 Job Object。验证关闭面板、主动退出和再次使用已保存企业的行为。 |
| 更新与桌面偏好 | 设置界面和“有草稿或操作进行中”状态由共享页面提供 | macOS 将 Sparkle 回调接回 Wails 宿主，有草稿时推迟安装，空闲后恢复。Windows 保留 ZIP 的升级方式。 |

**按旧面板逐项验收。** 原 macOS 面板的九个页面和原 Windows 面板的操作都有对应的新入口。通用功能在两端可操作。安装 macOS helper 等平台专属动作按能力展示。原生辅助程序此时只承担明确的平台职责。

### 阶段 5　替换打包入口并完成切换

- **macOS。** 调整 [macOS 打包脚本](../../scripts/package/macos.sh)，把 Wails 主程序放入 `Contents/MacOS/Wayloom`。沿用 `io.localproxy.app`、Helpers 路径、菜单栏打开面板及异常/更新图标、Sparkle 验签、签名顺序和随包内核。用旧配置运行新包，实测草稿保护、helper 兼容和更新重启。
- **Windows。** 调整 [Windows 打包脚本](../../scripts/package/windows.ps1)，让 `Wayloom.exe` 启动共享桌面。C# 控制程序使用独立的 `Wayloom.Platform.exe`。Rust 适配器、系统代理守护和宿主的诊断命令均调用这个原生程序。保留 `wayloom-cli.exe`、单实例、`--check`、`--check-corplink` 和代理恢复路径。沿用 [Windows 工作流](../../.github/workflows/windows.yml) 中的内核、QEMU、guest、许可和源码归档，验证免安装包。
- **兼容与回退。** 切换期沿用原配置格式、macOS 用户目录、Windows 的 `%LOCALAPPDATA%\Wayloom` 及企业数据盘。若某阶段出现必须升级数据格式的需求，先单列迁移和恢复方案。切换前在测试账户正常退出新桌面并释放其资源，再用旧入口重新读取同一份配置。切换失败时可以恢复旧打包入口，保留用户切换后保存的编辑。
- **收尾。** 正式入口覆盖全部功能后移除旧 SwiftUI、WinForms 页面和重复业务分支。更新仓库里的构建说明与测试调用，让日常开发、CI、打包都走同一套入口。

## 三、如何判定两端已统一

1. **改一条导入规则。** 只改共享 Rust 导入逻辑及其回归用例。从同一提交构建两个包，同一份配置在 macOS 和 Windows 正常桌面入口得到一致的新结果；冲突时返回同一个可识别的原因。
2. **改一条代理就绪条件。** 以“内核已启动，但控制接口尚未就绪时继续等待”为例。沿 macOS 面板、Windows 面板及各自的 CLI 追踪启动入口，确认它们进入同一个 Rust 用例。调整等待条件只改该用例；两端都应在满足新条件后报告就绪，超时则进入同一失败恢复流程。各端原有的进程托管和资源释放动作分别实测。
3. **改一个页面。** 以导入预览新增展示字段为样例，在共享 React 组件完成渲染，同一提交构建的两个包均显示该字段。若接口增加字段，Rust DTO 和共享桌面绑定各调整一次。
4. **分别验证系统行为。** 在 macOS arm64 和 Windows x64 上实际启动最终桌面包，确认窗口收起后能按各自的托盘操作唤回，状态变化能更新相应图标。macOS 复用 `make test tun`、`make test updates` 及更新安装场景，更新旧测试宿主以覆盖新入口。Windows 复用 `tests/windows.ps1`、`tests/windows-corplink.ps1`，并通过真实页面操作覆盖导入。系统代理、TUN 和企业数据恢复使用隔离账户或测试机。

## 四、本地构建与验收入口

- `make build desktop` 生成 macOS 共享桌面开发包，包含 Rust CLI、sing-box、网站健康工具和随包飞连资源。
- `WAYLOOM_SHARED_DESKTOP=1 make build app` 生成沿用原标识和目录的候选 App，使用共享桌面并加载 Sparkle 桥接库。`make build app` 仍可构建原生入口。
- Windows 使用 `./scripts/package/windows.ps1 -SharedDesktop -OutputDirectory <新目录>` 生成共享 `Wayloom.exe` 和原生控制程序 `Wayloom.Platform.exe`。完整便携包通过 Windows 工作流组装内核、QEMU 与 guest。
- 本地回归入口为 `cargo test --workspace --locked`、`make test tun`、`make test updates`。运行 `bash scripts/dev-env.sh python3 tests/update_install.py` 在独立测试 App 内通过同一 Sparkle 桥接入口验证草稿阻止重启、解除保护后安装签名更新。
- 核心实现见 [桌面命令](../../backend/src/desktop.rs)、[代理生命周期](../../backend/src/proxy.rs)、[Windows 会话控制](../../apps/windows/DesktopSession.cs) 和 [共享页面](../../apps/desktop/frontend/src/App.tsx)。

本地实测已覆盖 macOS 窗口读取随包 Rust 版本、菜单栏重新打开窗口、Clash 预览与取消，以及另一 CLI 写入后拒绝旧预览。配置落盘在临时目录中通过真实内核校验。隔离的 launchd 任务验证了启动、失败恢复和清缓存后重启。嵌套组测速返回了回环 HTTP 服务的实际延迟，HTTPS 订阅刷新验证了来源、配置版本和重试间隔。独立 Sparkle 测试 App 完成了带草稿保护的签名更新和重启。

Windows x64 的 Go 宿主、Rust CLI 和 C# 控制程序已在 macOS 编译。macOS 系统文件选择器、现用系统网络接管和真实企业账号授权仍需在交互环境中验证。

## 五、Windows 11 真机验收（待执行）

在有交互桌面的独立 Windows 11 x64 测试账户中使用同一候选构建。以下项目单独记录实机结果。

| 场景 | 真机通过条件 |
| --- | --- |
| 窗口和托盘 | 打开九个共享页面并读取 Rust 版本，关闭窗口后双击托盘唤回，右键菜单可退出。缺少 WebView2 时显示启动提示。 |
| 配置导入 | 从页面预览同一份 Clash 文件，取消后原配置一致，补录凭据后可提交。CLI 更改配置后旧预览提示冲突。启动后尝试保存配置会提示先停代理。 |
| 会话和网络恢复 | 分别用页面与 CLI 启停 mixed、系统代理和管理员 TUN。运行中移除必需凭据后重启，确认原会话仍可用。恢复凭据后重启应创建新会话。关闭面板保留运行，退出和强制结束宿主均释放句柄并恢复本应用接管的设置，保留用户期间自行改动的设置。 |
| 诊断和飞连 | 验证嵌套出口组的延迟与带宽、指定网卡和节点的出口 IP、日志与活动连接，核对两次 HEAD 的连接复用及首次样本标注。TUN 开启时核对公网直连探测的物理网卡，切换节点后核对出口 IP 失效，并在整组测速期间操作代理面板。用测试企业完成本人授权，验证运行中切换登录方式、DPAPI 凭据复用、内网探测和退出清理。 |
| 完整 ZIP 与回退 | 在完整 ZIP 上运行 `tests/windows.ps1 -SharedDesktop -Bundle <目录>` 和 `tests/windows-corplink.ps1 -Bundle <目录>`。退出共享桌面后用原入口打开同一份配置。 |

正式发布切换和旧页面移除以双端实机验收为准。
