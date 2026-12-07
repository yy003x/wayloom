import AppKit
import SwiftUI
import UniformTypeIdentifiers

enum PanelPage: String, CaseIterable, Identifiable {
  case localProxy = "本地代理"
  case modes = "代理模式"
  case config = "节点规则"
  case credentials = "节点密码"
  case corplink = "飞连内网"
  case speedTest = "出口测速"
  case connections = "活动连接"
  case logs = "运行日志"
  case settings = "设置"

  var id: Self { self }

  var icon: String {
    switch self {
    case .localProxy: "gauge.with.dots.needle.50percent"
    case .modes: "arrow.triangle.branch"
    case .config: "slider.horizontal.3"
    case .credentials: "key.fill"
    case .corplink: "building.2"
    case .speedTest: "speedometer"
    case .connections: "point.3.connected.trianglepath.dotted"
    case .logs: "text.alignleft"
    case .settings: "gearshape.fill"
    }
  }
}

struct Panel: View {
  @ObservedObject var m: Model
  @ObservedObject var updates: UpdateChecker
  @StateObject private var corplink = CorpLinkModel()
  @StateObject private var speedTests = ExitSpeedTests()
  @StateObject private var healthTests = WebsiteHealthTests()
  @State private var page: PanelPage = .localProxy
  @State private var visualDraft: ProfileDraft?
  @State private var showRaw = false
  @State private var rawText = ""
  @State private var showSubscription = false
  @State private var editorError = ""

  private let profileURL = FileManager.default.homeDirectoryForCurrentUser
    .appendingPathComponent(".config/local-proxy/profile.json")

  var body: some View {
    NavigationSplitView {
      sidebar
        .navigationSplitViewColumnWidth(min: 198, ideal: 214, max: 244)
    } detail: {
      VStack(spacing: 0) {
        switch page {
        case .localProxy:
          LocalProxyPage(m: m, updates: updates, healthTests: healthTests, go: { page = $0 }, openVisual: openVisual)
        case .modes:
          ModesPage(m: m)
        case .config:
          ConfigPage(
            m: m, search: $configSearch, openVisual: openVisual, openRaw: openRaw,
            importFile: importFile, showSubscription: { showSubscription = true })
        case .credentials:
          CredentialsPage(m: m)
        case .corplink:
          CorpLinkView(model: corplink)
        case .speedTest:
          SpeedTestPage(m: m, tests: speedTests)
        case .connections:
          ConnectionsPage(m: m)
        case .logs:
          LogsPage(m: m)
        case .settings:
          SettingsPage(m: m, updates: updates, helperChanged: { Task { await m.readHelperStatus() } })
        }
        if !m.error.isEmpty || !m.notice.isEmpty {
          messageBar
        }
      }
      .panelBackground()
      .frame(minWidth: 760, minHeight: 540)
    }
    .frame(minWidth: 940, minHeight: 600)
    .onChange(of: WebsiteHealthPlan(m.service)) { healthTests.reset() }
    .onChange(of: m.profile) { healthTests.reset() }
    .task {
      await m.readHelperStatus()
      await m.load()
      var tick = 0
      while !Task.isCancelled {
        if !m.busy { await m.refresh() }
        if tick % 6 == 0 { await m.readHelperStatus() }
        tick += 1
        try? await Task.sleep(for: .seconds(5))
      }
    }
    .sheet(item: $visualDraft) { draft in
      ConfigEditorSheet(m: m, draft: draft)
    }
    .sheet(isPresented: $showRaw) {
      RawEditorSheet(m: m, base: rawText)
    }
    .sheet(isPresented: $showSubscription) {
      SubscriptionSheet(m: m)
    }
    .alert("无法打开编辑器", isPresented: Binding(
      get: { !editorError.isEmpty },
      set: { if !$0 { editorError = "" } })
    ) {
      Button("好", role: .cancel) { editorError = "" }
    } message: {
      Text(editorError)
    }
  }

  @State private var configSearch = ""

  private var sidebar: some View {
    VStack(spacing: 0) {
      HStack(spacing: 11) {
        Image(nsImage: NSApplication.shared.applicationIconImage)
          .resizable()
          .frame(width: 38, height: 38)
          .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
        VStack(alignment: .leading, spacing: 3) {
          Text("Wayloom")
            .font(.system(size: 15, weight: .semibold, design: .rounded))
          HStack(spacing: 5) {
            Circle()
              .fill(m.serviceState.tint)
              .frame(width: 6, height: 6)
            Text(m.serviceState.title)
              .font(.caption)
              .foregroundStyle(.secondary)
          }
        }
        Spacer(minLength: 0)
      }
      .padding(.horizontal, 16)
      .padding(.top, 38)
      .padding(.bottom, 12)

      Divider().opacity(0.45)

      List(selection: $page) {
        Section("代理服务") {
          ForEach([PanelPage.localProxy, .corplink]) { navRow($0) }
        }
        Section("代理配置") {
          ForEach([PanelPage.modes, .config, .credentials]) { navRow($0) }
        }
        Section("网络诊断") {
          ForEach([PanelPage.connections, .speedTest, .logs]) { navRow($0) }
        }
      }
      .listStyle(.sidebar)

      Divider().opacity(0.45)

      HStack(spacing: 8) {
        Button {
          page = .settings
        } label: {
          Label(PanelPage.settings.rawValue, systemImage: PanelPage.settings.icon)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .background(page == .settings ? Color.accentColor.opacity(0.15) : .clear,
                    in: RoundedRectangle(cornerRadius: 6))
        .accessibilityAddTraits(page == .settings ? .isSelected : [])
        Text("v\(updates.installed ?? "—")")
          .font(.caption2.monospacedDigit())
          .foregroundStyle(.tertiary)
      }
      .padding(.horizontal, 16)
      .padding(.vertical, 11)
    }
    .background(.ultraThinMaterial)
  }

  private func navRow(_ item: PanelPage) -> some View {
    Label(item.rawValue, systemImage: item.icon)
      .tag(item)
      .padding(.vertical, 2)
  }

  private var messageBar: some View {
    HStack(spacing: 9) {
      Image(systemName: m.error.isEmpty ? "info.circle.fill" : "exclamationmark.triangle.fill")
        .foregroundStyle(m.error.isEmpty ? Brand.sky : Brand.rose)
      Text(m.error.isEmpty ? m.notice : m.error)
        .font(.callout)
        .textSelection(.enabled)
        .lineLimit(3)
      Spacer(minLength: 8)
      Button {
        m.clearMessages()
      } label: {
        Image(systemName: "xmark").font(.system(size: 10, weight: .bold))
      }
      .buttonStyle(.plain)
      .foregroundStyle(.secondary)
    }
    .padding(.horizontal, 20)
    .padding(.vertical, 10)
    .background(
      (m.error.isEmpty ? Brand.sky : Brand.rose).opacity(0.10)
        .overlay(alignment: .top) { Divider().opacity(0.4) }
    )
  }

  private func openVisual() {
    do {
      visualDraft = try ProfileDraft(text: m.profile)
    } catch {
      editorError = error.localizedDescription
    }
  }

  private func openRaw() {
    rawText = m.profile
    showRaw = true
  }

  private func importFile() {
    let dialog = NSOpenPanel()
    dialog.allowedContentTypes = [.json]
    dialog.allowsMultipleSelection = false
    if dialog.runModal() == .OK, let url = dialog.url {
      Task { await m.importProfile(file: url) }
    }
  }
}

// MARK: - 本地代理

struct LocalProxyPage: View {
  @ObservedObject var m: Model
  @ObservedObject var updates: UpdateChecker
  @ObservedObject var healthTests: WebsiteHealthTests
  let go: (PanelPage) -> Void
  let openVisual: () -> Void

  private var profileURL: URL {
    FileManager.default.homeDirectoryForCurrentUser
      .appendingPathComponent(".config/local-proxy/profile.json")
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        PageHeader(title: PanelPage.localProxy.rawValue, subtitle: "管理本机代理、TUN 和 macOS 系统代理") {
          HStack(spacing: 8) {
            if m.serviceState == .localOnly || (m.serviceState == .cleanup && m.canResumeTun) {
              Button(m.serviceState == .localOnly ? "启动代理" : "恢复 TUN") {
                Task { await m.act("start") }
              }
              .buttonStyle(QuietActionStyle())
              .disabled(m.busy)
            }
            if m.isRunning || m.serviceState == .unhealthy {
              Button("重启") { Task { await m.restart() } }
                .buttonStyle(QuietActionStyle())
                .disabled(m.busy)
            }
            Button {
              Task {
                await m.refresh()
                await m.readHelperStatus()
              }
            } label: {
              Label("刷新", systemImage: "arrow.clockwise")
            }
            .buttonStyle(QuietActionStyle())
            .disabled(m.busy)
          }
        }

        StatusHero(m: m)

        LazyVGrid(
          columns: [GridItem(.adaptive(minimum: 148), spacing: 12)], spacing: 12
        ) {
          MetricTile(
            title: PanelPage.modes.rawValue, value: m.liveMode?.title ?? m.mode.title,
            detail: m.isRunning ? "当前生效" : "启动时生效",
            icon: "arrow.triangle.branch", tint: Brand.violet)
          MetricTile(
            title: "TUN", value: m.service.tunText, detail: "虚拟网卡",
            icon: "network", tint: Brand.mint)
          MetricTile(
            title: "系统代理", value: m.service.systemProxyText,
            detail: "macOS 全局代理", icon: "desktopcomputer", tint: Brand.amber)
          MetricTile(
            title: "节点 / 规则", value: "\(m.nodeCount) / \(m.ruleCount)",
            detail: "\(m.groupCount) 个节点组", icon: "list.bullet.rectangle", tint: Brand.violet)
          MetricTile(
            title: "内核", value: m.service.kernelVersion ?? "—",
            detail: "sing-box", icon: "cpu", tint: Brand.sky)
        }

        LazyVGrid(
          columns: [GridItem(.adaptive(minimum: 330), spacing: 16)],
          alignment: .leading, spacing: 16
        ) {
          entryCard
          healthCard
          profileCard
          updateCard
        }
      }
      .padding(24)
    }
  }

  private var entryCard: some View {
    VStack(alignment: .leading, spacing: 14) {
      CardTitle(
        title: "当前流量入口", subtitle: "运行中可分别切换，关闭最后一个入口会停止代理",
        icon: "arrow.left.arrow.right", tint: Brand.sky)
      liveToggle(.tun, value: m.service.tun,
        title: "TUN 虚拟网卡",
        subtitle: "接管 TCP / UDP，按当前代理模式选择出口",
        icon: "network", tint: Brand.mint)
      liveToggle(.systemProxy, value: m.service.systemProxy,
        title: "macOS 系统代理",
        subtitle: "让遵循 macOS 代理设置的应用使用本地端口",
        icon: "desktopcomputer", tint: Brand.amber)
      Divider().opacity(0.5)
      HStack {
        Text(PanelPage.modes.rawValue).font(.callout).foregroundStyle(.secondary)
        Spacer()
        StatusPill(text: m.liveMode?.title ?? m.mode.title, tint: Brand.violet)
        Button("调整") { go(.modes) }
          .buttonStyle(.link)
      }
    }
    .card()
  }

  @ViewBuilder
  private func liveToggle(
    _ kind: NetworkKind, value: Bool?, title: String, subtitle: String, icon: String, tint: Color
  ) -> some View {
    if let value {
      ToggleRow(
        title: title, subtitle: subtitle, icon: icon, tint: tint,
        isOn: Binding(get: { value }, set: { enabled in
          Task { await m.setNetwork(kind, enabled: enabled) }
        }),
        disabled: !m.canSwitchNetwork)
    } else {
      KeyValueRow(title: title, value: "状态未知", icon: icon, tint: tint)
    }
  }

  private var healthCard: some View {
    VStack(alignment: .leading, spacing: 13) {
      HStack {
        CardTitle(
          title: "服务健康", subtitle: "后台、DNS 与分流探测",
          icon: "heart.text.square", tint: Brand.mint)
        Spacer(minLength: 8)
        Button(m.helperInstalled ? "更新后台" : "安装后台") {
          Task { await m.installHelper() }
        }
        .buttonStyle(QuietActionStyle())
        .disabled(m.busy)
      }
      KeyValueRow(
        title: "TUN 后台", value: m.helperStatus, icon: "shield.lefthalf.filled",
        tint: m.helperInstalled ? Brand.mint : Brand.amber)
      KeyValueRow(
        title: "代理上游 DNS", value: m.service.dnsUpstream ?? "UDP · 1.1.1.1",
        icon: "globe", tint: Brand.sky, mono: true)
      Divider().opacity(0.5)
      WebsiteHealthView(m: m, tests: healthTests)
      if !m.service.tunError.isEmpty || !m.service.systemProxyError.isEmpty {
        Text(
          [m.service.tunError, m.service.systemProxyError]
            .filter { !$0.isEmpty }.joined(separator: "\n")
        )
        .font(.caption)
        .foregroundStyle(Brand.rose)
        .textSelection(.enabled)
      }
      if !m.cleanupDetail.isEmpty {
        Label(m.cleanupDetail, systemImage: "exclamationmark.triangle.fill")
          .font(.caption)
          .foregroundStyle(Brand.amber)
      }
    }
    .card()
  }

  private var profileCard: some View {
    VStack(alignment: .leading, spacing: 13) {
      CardTitle(
        title: "个人配置", subtitle: "节点、出口组与分流规则",
        icon: "doc.text", tint: Brand.violet)
      KeyValueRow(
        title: "配置位置", value: abbreviate(profileURL.path),
        icon: "folder", tint: .secondary, mono: true)
      HStack(spacing: 8) {
        countBadge("\(m.nodeCount)", "节点")
        countBadge("\(m.groupCount)", "出口组")
        countBadge("\(m.ruleCount)", "规则")
      }
      HStack(spacing: 8) {
        Button("查看与编辑") { go(.config) }
          .buttonStyle(.borderedProminent)
        Button("可视化编辑", action: openVisual)
          .buttonStyle(QuietActionStyle())
          .disabled(!m.loaded || m.settingsChanged)
        Spacer(minLength: 0)
        Button {
          NSWorkspace.shared.activateFileViewerSelecting([profileURL])
        } label: {
          Image(systemName: "folder")
        }
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
        .help("在 Finder 中显示")
      }
    }
    .card()
  }

  private func countBadge(_ value: String, _ title: String) -> some View {
    VStack(spacing: 1) {
      Text(value).font(.system(size: 17, weight: .semibold, design: .rounded))
      Text(title).font(.caption2).foregroundStyle(.secondary)
    }
    .frame(maxWidth: .infinity)
    .padding(.vertical, 8)
    .background(Color.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
  }

  private var updateCard: some View {
    VStack(alignment: .leading, spacing: 11) {
      CardTitle(
        title: "软件更新", subtitle: "自动每 24 小时检查一次",
        icon: "arrow.down.circle", tint: Brand.sky)
      HStack {
        Text("当前版本").font(.callout).foregroundStyle(.secondary)
        Spacer()
        Text(updates.installed ?? "未知").font(.callout.monospacedDigit())
      }
      if !updates.message.isEmpty {
        Text(updates.message)
          .font(.caption)
          .foregroundStyle(updates.available == nil ? .secondary : Brand.mint)
      }
      UpdateControls(updates: updates)
      Link("查看发布页", destination: URL(string: "https://github.com/yy003x/wayloom/releases")!)
        .font(.caption)
    }
    .card()
  }
}

struct StatusHero: View {
  @ObservedObject var m: Model
  @State private var copiedAddress: String?

  var body: some View {
    VStack(alignment: .leading, spacing: 18) {
        HStack(alignment: .top, spacing: 16) {
          VStack(alignment: .leading, spacing: 9) {
            HStack(spacing: 6) {
              Circle().fill(heroTint).frame(width: 7, height: 7)
              Text(m.serviceState.title)
                .font(.system(size: 11, weight: .semibold, design: .rounded))
                .foregroundStyle(.white.opacity(0.86))
              Text("· sing-box")
                .font(.system(size: 11, weight: .medium, design: .rounded))
                .foregroundStyle(.white.opacity(0.45))
            }
            Text(headline)
              .font(.system(size: 30, weight: .bold, design: .rounded))
              .foregroundStyle(.white)
            Text(subheadline)
              .font(.callout)
              .foregroundStyle(.white.opacity(0.68))
              .lineLimit(2)
          }
          Spacer(minLength: 12)
          VStack(spacing: 7) {
            Button(action: primaryAction) {
              Image(systemName: primaryIcon)
                .font(.system(size: 22, weight: .semibold))
                .foregroundStyle(.white)
                .frame(width: 62, height: 62)
                .background(.white.opacity(0.13), in: Circle())
                .overlay(Circle().strokeBorder(.white.opacity(0.24), lineWidth: 1))
            }
            .buttonStyle(.plain)
            .disabled(m.busy || m.serviceState == .unknown)
            Text(primaryTitle)
              .font(.system(size: 10, weight: .semibold, design: .rounded))
              .foregroundStyle(.white.opacity(0.55))
          }
        }

        HStack(spacing: 9) {
          proxyAddress
          heroPill("TUN", m.service.tunText, "network")
          heroPill("系统代理", m.service.systemProxyText, "desktopcomputer")
          Spacer(minLength: 0)
          if m.busy {
            HStack(spacing: 6) {
              ProgressView().controlSize(.small).tint(.white)
              Text(m.busyLabel)
                .font(.caption)
                .foregroundStyle(.white.opacity(0.7))
            }
          }
        }

        if !m.cleanupDetail.isEmpty {
          Label(m.cleanupDetail, systemImage: "exclamationmark.triangle.fill")
            .font(.caption)
            .foregroundStyle(Brand.amber)
        }
      }
    .padding(24)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background {
      ZStack(alignment: .topLeading) {
        RoundedRectangle(cornerRadius: 22, style: .continuous)
          .fill(Brand.hero)
        Circle()
          .fill(Brand.mint.opacity(0.18))
          .frame(width: 260, height: 260)
          .blur(radius: 1)
          .offset(x: 250, y: -110)
        Circle()
          .fill(Brand.sky.opacity(0.16))
          .frame(width: 190, height: 190)
          .offset(x: 380, y: 95)
      }
      .clipShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
    }
    .clipShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
    .shadow(color: Brand.ink.opacity(0.18), radius: 18, y: 8)
  }

  private var proxyAddress: some View {
    let address = m.localProxyAddress
    let copied = address != nil && address == copiedAddress
    return HStack(spacing: 10) {
      VStack(alignment: .leading, spacing: 3) {
        Text("本地代理地址 · HTTP / SOCKS5")
          .font(.caption)
          .foregroundStyle(.white.opacity(0.75))
        Text(address ?? "—")
          .font(.system(.body, design: .monospaced).weight(.semibold))
          .foregroundStyle(.white)
          .textSelection(.enabled)
      }
      Button {
        guard let address else { return }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        if pasteboard.setString(address, forType: .string) {
          copiedAddress = address
        } else {
          m.error = "无法将本地代理地址写入剪贴板"
        }
      } label: {
        Label(copied ? "已复制" : "复制地址", systemImage: copied ? "checkmark" : "doc.on.doc")
      }
      .buttonStyle(.bordered)
      .controlSize(.small)
      .foregroundStyle(.white)
      .disabled(address == nil)
    }
    .task(id: copiedAddress) {
      guard copiedAddress != nil else { return }
      try? await Task.sleep(for: .seconds(1.5))
      if !Task.isCancelled { copiedAddress = nil }
    }
  }

  private var heroTint: Color {
    switch m.serviceState {
    case .running: Brand.mint
    case .unhealthy, .localOnly: Brand.amber
    case .cleanup: Brand.rose
    default: .white.opacity(0.6)
    }
  }

  private var headline: String {
    switch m.serviceState {
    case .running: "代理正在运行"
    case .localOnly: "仅本地代理端口开放"
    case .stopped: "代理已停止"
    case .unhealthy: "服务尚未就绪"
    case .cleanup: "停止尚未完成"
    case .unknown: "正在读取状态"
    }
  }

  private var subheadline: String {
    switch m.serviceState {
    case .running:
      return "当前代理模式为\(m.liveMode?.title ?? m.mode.title)"
    case .localOnly:
      return "可在「当前流量入口」开启 TUN 或系统代理"
    case .stopped:
      return "启动时开启本地端口和 TUN，系统代理沿用上次选择"
    case .unhealthy:
      return m.service.tunError.isEmpty ? "内核未返回控制接口，请查看运行日志" : m.service.tunError
    case .cleanup:
      if m.service.needsHelperUpdate { return "更新后台后可恢复 TUN 或重试清理" }
      return "点击电源键重试清理本项目的 TUN 路由和系统代理"
    case .unknown:
      return m.statusError.isEmpty ? "正在连接本机控制程序" : m.statusError
    }
  }

  private var primaryIcon: String {
    if m.service.needsHelperUpdate { return "arrow.down.circle" }
    switch m.serviceState {
    case .running, .localOnly, .unhealthy, .cleanup: return "stop.fill"
    default: return "play.fill"
    }
  }

  private var primaryTitle: String {
    if m.service.needsHelperUpdate { return "更新 TUN 后台" }
    return switch m.serviceState {
    case .cleanup: "重试清理"
    case .running, .localOnly: "停止"
    case .unhealthy: "停止服务"
    default: "启动"
    }
  }

  private func primaryAction() {
    Task {
      if m.service.needsHelperUpdate {
        await m.installHelper()
        return
      }
      switch m.serviceState {
      case .running, .localOnly, .unhealthy, .cleanup:
        await m.act("stop")
      default:
        await m.act("start")
      }
    }
  }

  private func heroPill(_ title: String, _ value: String, _ icon: String) -> some View {
    HStack(spacing: 7) {
      Image(systemName: icon)
        .font(.system(size: 10, weight: .semibold))
        .foregroundStyle(.white.opacity(0.5))
      VStack(alignment: .leading, spacing: 1) {
        Text(title)
          .font(.system(size: 9, weight: .semibold, design: .rounded))
          .foregroundStyle(.white.opacity(0.5))
        Text(value)
          .font(.system(size: 11.5, weight: .semibold, design: .rounded))
          .foregroundStyle(.white.opacity(0.92))
          .lineLimit(1)
      }
    }
    .padding(.horizontal, 10)
    .padding(.vertical, 6)
    .background(.white.opacity(0.08), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
  }
}

// MARK: - 代理模式

struct ModesPage: View {
  @ObservedObject var m: Model

  var body: some View {
    VStack(spacing: 0) {
      ScrollView {
        VStack(alignment: .leading, spacing: 18) {
          PageHeader(title: "代理模式", subtitle: "选择规则分流、全局代理或直连，并设置对应出口") {
            EmptyView()
          }

          CardTitle(
            title: "路由策略", subtitle: "规则模式会保留并执行下方分流规则",
            icon: "arrow.triangle.branch", tint: Brand.violet)
          LazyVGrid(
            columns: [GridItem(.adaptive(minimum: 190), spacing: 12)], spacing: 12
          ) {
            ForEach(RoutingMode.allCases) { option in
              ModeCard(mode: option, selected: m.mode == option) { m.mode = option }
            }
          }

          if m.mode != .direct {
            selectionCard
          } else {
            Label("直连模式不会使用任何上游节点，规则保持保存但不会执行。", systemImage: "bolt.horizontal")
              .font(.callout)
              .foregroundStyle(.secondary)
              .card()
          }

          summaryCard
        }
        .disabled(!m.loaded)
        .padding(24)
      }
      applyBar
    }
  }

  private var selectionCard: some View {
    VStack(alignment: .leading, spacing: 14) {
      CardTitle(
        title: "出口选择", subtitle: "全局出口与 selected 规则使用的节点",
        icon: "arrow.up.right.circle", tint: Brand.sky)
      if m.mode == .global || m.rulesUseSelection {
        HStack {
          Text(m.mode == .global ? "全局出口" : "selected 规则出口")
            .font(.callout)
          Spacer()
          Picker("", selection: $m.selected) {
            ForEach(m.tags, id: \.self) { tag in
              Text(m.displayName(tag)).tag(tag)
            }
          }
          .labelsHidden()
          .pickerStyle(.menu)
          .frame(maxWidth: 240)
        }
      }
      ForEach(m.groups) { group in
        Divider().opacity(0.45)
        HStack(alignment: .top, spacing: 12) {
          VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 6) {
              Image(systemName: "square.stack.3d.up.fill")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(Brand.violet)
              Text(group.tag).font(.callout).fontWeight(.medium)
            }
            HStack(spacing: 5) {
              ForEach(group.outbounds, id: \.self) { tag in
                Chip(
                  text: m.displayName(tag),
                  tint: tag == (m.choices[group.tag] ?? group.selected) ? Brand.mint : .secondary)
              }
            }
          }
          Spacer(minLength: 12)
          Picker(
            "",
            selection: Binding(
              get: { m.choices[group.tag] ?? group.selected },
              set: { m.choices[group.tag] = $0 })
          ) {
            ForEach(group.outbounds, id: \.self) { tag in
              Text(m.displayName(tag)).tag(tag)
            }
          }
          .labelsHidden()
          .pickerStyle(.menu)
          .frame(maxWidth: 220)
        }
      }
      if m.mode != .global && !m.rulesUseSelection && m.groups.isEmpty {
        Text("当前规则和默认出口没有引用 selected，因此不需要额外选择出口。")
          .font(.callout)
          .foregroundStyle(.secondary)
      }
    }
    .card()
  }

  private var summaryCard: some View {
    VStack(alignment: .leading, spacing: 11) {
      CardTitle(
        title: "本次配置", subtitle: "应用前确认将要生效的内容",
        icon: "checklist", tint: Brand.mint)
      KeyValueRow(
        title: PanelPage.modes.rawValue, value: m.mode.title, icon: "arrow.triangle.branch",
        tint: Brand.violet)
      KeyValueRow(
        title: "分流规则", value: "\(m.ruleCount) 条 · 默认 \(m.displayName(m.fallback))",
        icon: "list.bullet", tint: Brand.sky)
      if m.mode == .global || m.rulesUseSelection {
        KeyValueRow(
          title: "选中出口", value: m.displayName(m.selected), icon: "arrow.up.right",
          tint: Brand.sky)
      }
    }
    .card()
  }

  private var applyBar: some View {
    HStack(spacing: 12) {
      if m.busy {
        ProgressView().controlSize(.small)
        Text(m.busyLabel).font(.callout).foregroundStyle(.secondary)
      } else if m.settingsChanged {
        Image(systemName: "circle.fill")
          .font(.system(size: 7))
          .foregroundStyle(Brand.amber)
        Text("有未应用的更改").font(.callout)
      } else {
        Image(systemName: "checkmark.circle.fill")
          .foregroundStyle(Brand.mint)
        Text("设置已保存").font(.callout).foregroundStyle(.secondary)
      }
      Spacer()
      Button("撤销") { Task { await m.load() } }
        .buttonStyle(QuietActionStyle())
        .disabled(!m.settingsChanged || m.busy)
      Button("应用模式设置") {
        Task { await m.act("update") }
      }
      .buttonStyle(ProminentActionStyle())
      .disabled(!m.settingsChanged || m.busy || !m.loaded)
    }
    .padding(.horizontal, 24)
    .padding(.vertical, 12)
    .background(.regularMaterial)
    .overlay(alignment: .top) { Divider().opacity(0.4) }
  }
}

struct ModeCard: View {
  let mode: RoutingMode
  let selected: Bool
  let action: () -> Void

  var body: some View {
    Button(action: action) {
      VStack(alignment: .leading, spacing: 9) {
        HStack {
          Image(systemName: mode.icon)
            .font(.system(size: 14, weight: .semibold))
            .foregroundStyle(selected ? Brand.sky : .secondary)
            .frame(width: 30, height: 30)
            .background(
              (selected ? Brand.sky : Color.secondary).opacity(0.12),
              in: RoundedRectangle(cornerRadius: 8, style: .continuous))
          Spacer()
          if selected {
            Image(systemName: "checkmark.circle.fill")
              .foregroundStyle(Brand.sky)
          }
        }
        Text(mode.title).font(.headline)
        Text(mode.subtitle)
          .font(.caption)
          .foregroundStyle(.secondary)
          .multilineTextAlignment(.leading)
          .fixedSize(horizontal: false, vertical: true)
      }
      .frame(maxWidth: .infinity, alignment: .leading)
      .padding(14)
      .background(
        RoundedRectangle(cornerRadius: 13, style: .continuous)
          .fill(selected ? Brand.sky.opacity(0.08) : Color.primary.opacity(0.035)))
      .overlay(
        RoundedRectangle(cornerRadius: 13, style: .continuous)
          .strokeBorder(selected ? Brand.sky.opacity(0.55) : Color.primary.opacity(0.07), lineWidth: 1))
    }
    .buttonStyle(.plain)
  }
}

// MARK: - 节点规则

struct ConfigPage: View {
  @ObservedObject var m: Model
  @Binding var search: String
  let openVisual: () -> Void
  let openRaw: () -> Void
  let importFile: () -> Void
  let showSubscription: () -> Void

  private var profileURL: URL {
    FileManager.default.homeDirectoryForCurrentUser
      .appendingPathComponent(".config/local-proxy/profile.json")
  }

  private var filteredNodes: [NodeSummary] {
    guard !search.isEmpty else { return m.nodes }
    return m.nodes.filter {
      $0.tag.localizedCaseInsensitiveContains(search)
        || $0.label.localizedCaseInsensitiveContains(search)
        || $0.server.localizedCaseInsensitiveContains(search)
    }
  }

  private var filteredSections: [RuleSection] {
    guard !search.isEmpty else { return m.ruleSections }
    return m.ruleSections.compactMap { section in
      let rows = section.rows.filter { entry in
        section.label.localizedCaseInsensitiveContains(search)
          || entry.matches.contains { $0.localizedCaseInsensitiveContains(search) }
          || m.displayName(entry.target).localizedCaseInsensitiveContains(search)
      }
      return rows.isEmpty ? nil : RuleSection(id: section.id, label: section.label, rows: rows)
    }
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        PageHeader(title: PanelPage.config.rawValue, subtitle: "查看、导入并编辑代理节点和分流规则") {
          HStack(spacing: 8) {
            Button("导入文件…", action: importFile)
              .buttonStyle(QuietActionStyle())
              .disabled(!m.rawLoaded || m.settingsChanged)
            Button("HTTPS 订阅", action: showSubscription)
              .buttonStyle(QuietActionStyle())
              .disabled(!m.rawLoaded || m.settingsChanged)
            Button("可视化编辑", action: openVisual)
              .buttonStyle(ProminentActionStyle())
              .disabled(!m.loaded || m.settingsChanged)
          }
        }

        VStack(alignment: .leading, spacing: 13) {
          HStack(alignment: .top) {
            CardTitle(
              title: "配置文件", subtitle: abbreviate(profileURL.path),
              icon: "doc.badge.gearshape", tint: Brand.violet)
            Spacer()
            Button("编辑 JSON", action: openRaw)
              .buttonStyle(QuietActionStyle())
              .disabled(!m.rawLoaded || m.settingsChanged)
            Button {
              Task { await m.load() }
            } label: {
              Label("重新读取", systemImage: "arrow.clockwise")
            }
            .buttonStyle(QuietActionStyle())
            .disabled(m.busy)
            Button {
              NSWorkspace.shared.activateFileViewerSelecting([profileURL])
            } label: {
              Image(systemName: "folder")
            }
            .buttonStyle(.plain)
            .foregroundStyle(.secondary)
            .help("在 Finder 中显示")
          }
          if m.loaded {
            HStack(spacing: 8) {
              Chip(text: "\(m.nodeCount) 节点", tint: Brand.sky)
              Chip(text: "\(m.groupCount) 出口组", tint: Brand.violet)
              Chip(text: "\(m.ruleCount) 条规则", tint: Brand.mint)
              Chip(text: "默认 \(m.displayName(m.fallback))", tint: .secondary)
              Spacer()
              TextField("搜索节点、域名或出口", text: $search)
                .textFieldStyle(.roundedBorder)
                .frame(width: 210)
            }
          } else if m.rawLoaded {
            Text("配置解析失败，可编辑原始 JSON 或导入配置文件修复。")
              .font(.callout).foregroundStyle(Brand.amber)
          }
          if m.settingsChanged {
            Label("有未应用的模式设置，请先在「代理模式」应用后再编辑配置。", systemImage: "info.circle")
              .font(.caption)
              .foregroundStyle(Brand.amber)
          }
        }
        .card()

        if m.loaded {
          nodeSection
          groupSection
          ruleSection
        }
      }
      .padding(24)
    }
  }

  private var nodeSection: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack {
        CardTitle(
          title: "代理节点", subtitle: "SOCKS5 上游与本机飞连出口",
          icon: "server.rack", tint: Brand.sky)
        Spacer()
        Button("添加或编辑", action: openVisual)
          .buttonStyle(.link)
          .disabled(!m.loaded || m.settingsChanged)
      }
      if filteredNodes.isEmpty {
        EmptyStateView(
          icon: "server.rack", title: search.isEmpty ? "尚未配置节点" : "没有匹配的节点",
          message: search.isEmpty
            ? "导入配置文件或使用可视化编辑器添加 SOCKS5 节点。"
            : "尝试更换搜索关键词。",
          actionTitle: search.isEmpty ? "可视化编辑" : nil,
          action: search.isEmpty ? openVisual : nil)
          .card()
      } else {
        LazyVGrid(
          columns: [GridItem(.adaptive(minimum: 250), spacing: 12)], spacing: 12
        ) {
          ForEach(filteredNodes) { node in
            NodeCard(node: node, groups: m.groupNames(for: node), displayName: m.displayName)
          }
        }
      }
    }
  }

  private var groupSection: some View {
    VStack(alignment: .leading, spacing: 12) {
      CardTitle(
        title: "出口组", subtitle: "在一个组内切换具体节点",
        icon: "square.stack.3d.up", tint: Brand.violet)
      if m.groups.isEmpty {
        Text("当前没有命名出口组。规则可以直接引用节点，也可以引用 selected。")
          .font(.callout)
          .foregroundStyle(.secondary)
          .card()
      } else {
        ForEach(m.groups) { group in
          HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 6) {
              Text(group.tag).font(.callout).fontWeight(.semibold)
              HStack(spacing: 5) {
                ForEach(group.outbounds, id: \.self) { tag in
                  Chip(
                    text: m.displayName(tag),
                    tint: tag == group.selected ? Brand.mint : .secondary)
                }
              }
            }
            Spacer()
            StatusPill(text: "当前 \(m.displayName(group.selected))", tint: Brand.sky)
          }
          .card(padding: 14)
        }
      }
    }
  }

  private var ruleSection: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack {
        CardTitle(
          title: "分流规则", subtitle: "按顺序匹配，命中后选择出口",
          icon: "list.bullet.rectangle", tint: Brand.mint)
        Spacer()
        Text("默认出口 \(m.displayName(m.fallback))")
          .font(.caption)
          .foregroundStyle(.secondary)
      }
      if filteredSections.isEmpty {
        EmptyStateView(
          icon: "list.bullet.rectangle", title: search.isEmpty ? "尚未配置规则" : "没有匹配的规则",
          message: search.isEmpty
            ? "规则模式会按域名、网段或规则集为不同流量选择出口。"
            : "尝试更换搜索关键词。",
          actionTitle: search.isEmpty ? "可视化编辑" : nil,
          action: search.isEmpty ? openVisual : nil)
          .card()
      } else {
        ForEach(filteredSections) { section in
          VStack(alignment: .leading, spacing: 0) {
            HStack {
              Text(section.label.isEmpty ? "未分类规则" : section.label)
                .font(.callout)
                .fontWeight(.semibold)
              Spacer()
              Text("\(section.rows.count) 条")
                .font(.caption)
                .foregroundStyle(.tertiary)
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 11)
            Divider().opacity(0.45)
            ForEach(Array(section.rows.enumerated()), id: \.element.id) { offset, entry in
              RuleRow(entry: entry, m: m)
              if offset < section.rows.count - 1 {
                Divider().opacity(0.25).padding(.leading, 54)
              }
            }
          }
          .card(padding: 0)
        }
      }
    }
  }
}

struct NodeCard: View {
  let node: NodeSummary
  let groups: [String]
  let displayName: (String) -> String

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 9) {
        Image(systemName: node.isCorplink ? "shippingbox.fill" : "server.rack")
          .font(.system(size: 13, weight: .semibold))
          .foregroundStyle(node.isCorplink ? Brand.violet : Brand.sky)
          .frame(width: 30, height: 30)
          .background(
            (node.isCorplink ? Brand.violet : Brand.sky).opacity(0.12),
            in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        VStack(alignment: .leading, spacing: 1) {
          Text(node.name).font(.callout).fontWeight(.semibold).lineLimit(1)
          Text(node.tag).font(.caption2.monospaced()).foregroundStyle(.tertiary)
        }
        Spacer(minLength: 0)
      }
      Text(node.endpoint)
        .font(.system(size: 11.5, design: .monospaced))
        .foregroundStyle(.secondary)
        .textSelection(.enabled)
        .lineLimit(1)
      HStack(spacing: 5) {
        if node.isCorplink { Chip(text: "飞连", tint: Brand.violet) }
        if node.needsAuthentication {
          Chip(
            text: node.hasPassword ? "凭据已写入配置" : "钥匙串认证",
            tint: Brand.amber)
        }
        if !groups.isEmpty {
          Chip(text: groups.joined(separator: " / "), tint: Brand.sky)
        }
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .card(padding: 14)
  }
}

struct RuleRow: View {
  let entry: RuleEntry
  @ObservedObject var m: Model

  var body: some View {
    HStack(alignment: .top, spacing: 10) {
      Text("\(entry.id + 1)")
        .font(.system(size: 10, weight: .medium, design: .monospaced))
        .foregroundStyle(.tertiary)
        .frame(width: 24, alignment: .trailing)
        .padding(.top, 2)
      VStack(alignment: .leading, spacing: 5) {
        Text(summary)
          .font(.system(size: 11.5, design: .monospaced))
          .foregroundStyle(.secondary)
          .lineLimit(2)
          .textSelection(.enabled)
        HStack(spacing: 6) {
          if let network = entry.network {
            Chip(text: network.uppercased(), tint: Brand.violet)
          }
          Image(systemName: "arrow.right")
            .font(.system(size: 9, weight: .bold))
            .foregroundStyle(.tertiary)
          StatusPill(
            text: entry.action == "reject" ? "拒绝" : m.displayName(entry.target),
            tint: entry.action == "reject" ? Brand.rose : Brand.mint)
        }
      }
      Spacer(minLength: 0)
    }
    .padding(.horizontal, 16)
    .padding(.vertical, 9)
  }

  private var summary: String {
    let values = entry.matches
    guard !values.isEmpty else { return "无匹配条件" }
    let shown = values.prefix(4).joined(separator: "  ·  ")
    return values.count > 4 ? "\(shown)  ·  +\(values.count - 4)" : shown
  }
}

// MARK: - 节点密码

struct CredentialsPage: View {
  @ObservedObject var m: Model
  @State private var account = ""
  @State private var password = ""
  @State private var message = ""
  @State private var hasCredential = false

  private var authNodes: [NodeSummary] { m.authenticatedNodes }
  private var validAccount: Bool {
    account != "direct" && account != "selected"
      && account.range(of: #"\A[A-Za-z0-9_-]{1,64}\z"#, options: .regularExpression) != nil
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        PageHeader(title: PanelPage.credentials.rawValue, subtitle: "管理登录钥匙串中的节点密码，查看配置中已填写密码的节点") {
          Button {
            Task { await m.load() }
          } label: {
            Label("重新读取", systemImage: "arrow.clockwise")
          }
          .buttonStyle(QuietActionStyle())
          .disabled(m.busy)
        }

        VStack(alignment: .leading, spacing: 14) {
          CardTitle(
            title: "SOCKS5 认证", subtitle: "服务名 local-proxy.socks",
            icon: "key.fill", tint: Brand.amber)
          HStack {
            Text("节点 tag").font(.callout).foregroundStyle(.secondary)
            TextField("输入已有或待添加节点的 tag", text: $account)
              .textFieldStyle(.roundedBorder)
            if !authNodes.isEmpty {
              Menu("选择已有节点") {
                ForEach(authNodes) { node in
                  Button("\(node.name)  (\(node.tag))") { account = node.tag }
                }
              }
              .fixedSize()
            }
          }
          if let node = authNodes.first(where: { $0.tag == account }) {
            KeyValueRow(
              title: "用户名", value: node.username, icon: "person",
              tint: Brand.sky, mono: true)
            if node.hasPassword {
              Label("该节点在 profile.json 中带有明文密码。", systemImage: "info.circle")
                .font(.caption)
                .foregroundStyle(Brand.amber)
            }
          }
          HStack(spacing: 8) {
            SecureField("新的 SOCKS5 密码", text: $password)
              .textFieldStyle(.roundedBorder)
            Button("保存到钥匙串") {
              if let error = m.savePassword(account: account, password: password) {
                message = error
              } else {
                password = ""
                hasCredential = true
                message = "密码已保存"
              }
            }
            .buttonStyle(ProminentActionStyle())
            .disabled(!validAccount || password.isEmpty)
            Button("删除") {
              if let error = m.deletePassword(account: account) {
                message = error
              } else {
                hasCredential = false
                message = "已删除已保存的密码"
              }
            }
            .buttonStyle(QuietActionStyle())
            .disabled(!hasCredential)
          }
          if !message.isEmpty {
            Text(message).font(.caption).foregroundStyle(.secondary)
          }
        }
        .card()

        VStack(alignment: .leading, spacing: 12) {
          CardTitle(
            title: "节点凭据状态", subtitle: "钥匙串只保存本机账户可读取的密码",
            icon: "checkmark.shield", tint: Brand.mint)
          if authNodes.isEmpty {
            Text("无").foregroundStyle(.secondary).font(.callout)
          } else {
            ForEach(authNodes) { node in
              HStack(spacing: 9) {
                Image(systemName: m.storedCredentials.contains(node.tag)
                  ? "checkmark.circle.fill" : "circle.dashed")
                  .foregroundStyle(
                    m.storedCredentials.contains(node.tag) ? Brand.mint : .secondary)
                VStack(alignment: .leading, spacing: 1) {
                  Text(node.name).font(.callout)
                  Text(node.tag).font(.caption2.monospaced()).foregroundStyle(.tertiary)
                }
                Spacer()
                StatusPill(
                  text: m.storedCredentials.contains(node.tag) ? "已保存" : "未保存",
                  tint: m.storedCredentials.contains(node.tag) ? Brand.mint : .secondary)
              }
              if node.id != authNodes.last?.id { Divider().opacity(0.3) }
            }
          }
        }
        .card()

        Label(
          "打开「钥匙串访问」，搜索 local-proxy.socks，可查看或移除本机保存的凭据。配置文件中显式写入的 password 不会出现在这里。",
          systemImage: "lock.shield"
        )
        .font(.caption)
        .foregroundStyle(.secondary)
        .padding(.horizontal, 2)
      }
      .padding(24)
    }
    .onAppear {
      if account.isEmpty { account = authNodes.first?.tag ?? "" }
    }
    .onChange(of: m.nodes) { _, _ in
      if account.isEmpty { account = authNodes.first?.tag ?? "" }
    }
    .onChange(of: account) { _, tag in
      password = ""
      message = ""
      hasCredential = validAccount && m.hasKeychainPassword(tag)
    }
  }
}

// MARK: - 连接

struct ConnectionsPage: View {
  @ObservedObject var m: Model
  @State private var search = ""
  @State private var auto = true

  private var filtered: [ConnectionRow] {
    guard !search.isEmpty else { return m.connections }
    return m.connections.filter {
      $0.process.localizedCaseInsensitiveContains(search)
        || $0.target.localizedCaseInsensitiveContains(search)
        || $0.chainText.localizedCaseInsensitiveContains(search)
        || $0.rule.localizedCaseInsensitiveContains(search)
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(alignment: .center, spacing: 12) {
        PageHeader(title: "活动连接", subtitle: "实时查看经过代理的 TCP / UDP 连接") { EmptyView() }
        Spacer()
        TextField("搜索目标、进程或出口", text: $search)
          .textFieldStyle(.roundedBorder)
          .frame(width: 220)
        Toggle("自动刷新", isOn: $auto)
          .toggleStyle(.checkbox)
        Button {
          Task { await m.loadConnections() }
        } label: {
          Label("刷新", systemImage: "arrow.clockwise")
        }
        .buttonStyle(QuietActionStyle())
        .disabled(m.busy)
      }
      .padding(24)

      if !m.connectionsError.isEmpty {
        Label(m.connectionsError, systemImage: "exclamationmark.triangle.fill")
          .font(.callout)
          .foregroundStyle(Brand.rose)
          .padding(.horizontal, 24)
          .padding(.bottom, 8)
      }

      if !m.isRunning {
        EmptyStateView(
          icon: "point.3.connected.trianglepath.dotted", title: "代理已停止",
          message: "启动代理后，这里会显示内核当前实际转发的连接。")
      } else if filtered.isEmpty {
        EmptyStateView(
          icon: "magnifyingglass", title: search.isEmpty ? "当前没有活动连接" : "没有匹配的连接",
          message: search.isEmpty ? "浏览网页或运行网络程序后，连接会显示在这里。" : "尝试更换搜索关键词。")
      } else {
        Table(filtered) {
          TableColumn("进程") { row in
            Text(row.process).font(.callout).lineLimit(1)
          }
          .width(min: 90, ideal: 130)
          TableColumn("目标") { row in
            Text(row.target)
              .font(.system(size: 11.5, design: .monospaced))
              .lineLimit(1)
              .textSelection(.enabled)
          }
          .width(min: 150, ideal: 240)
          TableColumn("网络") { row in
            Chip(text: row.network.uppercased(), tint: Brand.sky)
          }
          .width(min: 54, ideal: 64)
          TableColumn("链路") { row in
            Text(row.chainText)
              .font(.system(size: 11, design: .monospaced))
              .foregroundStyle(.secondary)
              .lineLimit(1)
              .textSelection(.enabled)
          }
          .width(min: 110, ideal: 190)
          TableColumn("规则") { row in
            Text(row.rule)
              .font(.caption)
              .foregroundStyle(.secondary)
              .lineLimit(1)
          }
          .width(min: 90, ideal: 130)
          TableColumn("流量") { row in
            Text(row.traffic)
              .font(.system(size: 10.5, design: .monospaced))
              .foregroundStyle(.secondary)
              .lineLimit(1)
          }
          .width(min: 120, ideal: 150)
        }
        .tableStyle(.inset(alternatesRowBackgrounds: true))
        .padding(.horizontal, 16)
        .padding(.bottom, 16)
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .task(id: auto) {
      if auto {
        while !Task.isCancelled {
          await m.loadConnections()
          try? await Task.sleep(for: .seconds(2.5))
        }
      } else {
        await m.loadConnections()
      }
    }
  }
}

// MARK: - 日志

struct LogsPage: View {
  @ObservedObject var m: Model
  @State private var auto = false
  @State private var copied = false

  private var lineCount: Int {
    m.logs.isEmpty ? 0 : m.logs.split(separator: "\n", omittingEmptySubsequences: false).count
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 0) {
      HStack(alignment: .center, spacing: 12) {
        PageHeader(title: "运行日志", subtitle: "最近的内核输出，最多显示 32 KB") { EmptyView() }
        Spacer()
        Toggle("自动刷新", isOn: $auto)
          .toggleStyle(.checkbox)
        Button {
          Task { await m.loadLogs() }
        } label: {
          Label("刷新", systemImage: "arrow.clockwise")
        }
        .buttonStyle(QuietActionStyle())
        Button {
          NSPasteboard.general.clearContents()
          NSPasteboard.general.setString(m.logs, forType: .string)
          copied = true
          Task {
            try? await Task.sleep(for: .seconds(1.5))
            copied = false
          }
        } label: {
          Label(copied ? "已复制" : "复制", systemImage: copied ? "checkmark" : "doc.on.doc")
        }
        .buttonStyle(QuietActionStyle())
        .disabled(m.logs.isEmpty)
      }
      .padding(24)

      if !m.logsError.isEmpty {
        Label(m.logsError, systemImage: "exclamationmark.triangle.fill")
          .font(.callout)
          .foregroundStyle(Brand.rose)
          .padding(.horizontal, 24)
          .padding(.bottom, 8)
      }

      if m.logs.isEmpty {
        EmptyStateView(
          icon: "text.alignleft", title: "暂无日志",
          message: "启动代理并产生流量后，内核输出会显示在这里。")
      } else {
        ScrollView([.vertical, .horizontal]) {
          Text(m.logs)
            .font(.system(size: 11.5, design: .monospaced))
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(16)
        }
        .background(
          RoundedRectangle(cornerRadius: 12, style: .continuous)
            .fill(Color(nsColor: .textBackgroundColor).opacity(0.55)))
        .overlay(
          RoundedRectangle(cornerRadius: 12, style: .continuous)
            .strokeBorder(Color.primary.opacity(0.06), lineWidth: 1))
        .padding(.horizontal, 24)
        .padding(.bottom, 10)
        Text("\(lineCount) 行")
          .font(.caption2.monospacedDigit())
          .foregroundStyle(.tertiary)
          .padding(.horizontal, 26)
          .padding(.bottom, 14)
      }
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    .task(id: auto) {
      if auto {
        while !Task.isCancelled {
          await m.loadLogs()
          try? await Task.sleep(for: .seconds(3))
        }
      } else {
        await m.loadLogs()
      }
    }
  }
}

// MARK: - 设置

struct SettingsPage: View {
  @ObservedObject var m: Model
  @ObservedObject var updates: UpdateChecker
  let helperChanged: () -> Void
  @State private var confirmUninstall = false

  private let home = FileManager.default.homeDirectoryForCurrentUser
  private var profileURL: URL { home.appendingPathComponent(".config/local-proxy/profile.json") }
  private var supportURL: URL {
    home.appendingPathComponent("Library/Application Support/local-proxy")
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        PageHeader(title: "设置", subtitle: "后台服务、文件位置与软件更新") { EmptyView() }

        VStack(alignment: .leading, spacing: 13) {
          CardTitle(
            title: "TUN 后台", subtitle: "首次启动 TUN 需要管理员批准一次",
            icon: "shield.lefthalf.filled", tint: Brand.mint)
          KeyValueRow(
            title: "当前状态", value: m.helperStatus,
            icon: m.helperInstalled ? "checkmark.seal.fill" : "exclamationmark.triangle.fill",
            tint: m.helperInstalled ? Brand.mint : Brand.amber)
          HStack(spacing: 8) {
            Button(m.helperInstalled ? "安装或更新后台…" : "安装 TUN 后台…") {
              Task {
                await m.installHelper()
                helperChanged()
              }
            }
            .buttonStyle(.borderedProminent)
            .disabled(m.busy)
            Button("卸载后台…") { confirmUninstall = true }
              .buttonStyle(QuietActionStyle())
              .disabled(!m.helperInstalled || m.busy)
            Spacer()
            if m.busy { ProgressView().controlSize(.small) }
          }
          Text("后台只运行管理员批准时复制的控制程序和 sing-box 内核。卸载前需要先关闭 TUN。")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .card()

        VStack(alignment: .leading, spacing: 13) {
          CardTitle(
            title: "软件更新", subtitle: "从 GitHub 正式 Release 检查新版本",
            icon: "arrow.down.circle", tint: Brand.sky)
          KeyValueRow(
            title: "当前版本", value: updates.installed ?? "未知",
            icon: "app.badge", tint: Brand.sky)
          UpdateControls(updates: updates)
          Link("打开发布页", destination: URL(string: "https://github.com/yy003x/wayloom/releases")!)
            .font(.caption)
        }
        .card()

        VStack(alignment: .leading, spacing: 13) {
          CardTitle(
            title: "文件位置", subtitle: "配置与运行数据分离保存",
            icon: "folder", tint: Brand.violet)
          fileRow(
            "个人配置", abbreviate(profileURL.path),
            action: { NSWorkspace.shared.activateFileViewerSelecting([profileURL]) })
          fileRow(
            "运行数据", abbreviate(supportURL.path),
            action: {
              NSWorkspace.shared.selectFile(nil, inFileViewerRootedAtPath: supportURL.path)
            })
          Text("运行数据含配置快照、控制令牌和日志，目录仅当前账户可读。")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .card()

        VStack(alignment: .leading, spacing: 13) {
          CardTitle(
            title: "关于", subtitle: "本地分流与飞连出口",
            icon: "info.circle", tint: .secondary)
          KeyValueRow(
            title: "应用", value: "Wayloom \(updates.installed ?? "")",
            icon: "app", tint: Brand.sky)
          KeyValueRow(
            title: "内核", value: m.service.kernelVersion ?? "sing-box", icon: "cpu",
            tint: Brand.violet)
          KeyValueRow(
            title: "仓库", value: "yy003x/wayloom", icon: "chevron.left.forwardslash.chevron.right",
            tint: .secondary)
          Text("App、控制程序与 sing-box 内核共同完成本机分流；sing-box 以 GPL-3.0 分发，对应源码随正式 DMG 提供。")
            .font(.caption)
            .foregroundStyle(.secondary)
          Button("退出界面") { NSApp.terminate(nil) }
            .buttonStyle(QuietActionStyle())
        }
        .card()
      }
      .padding(24)
    }
    .confirmationDialog("卸载 TUN 后台？", isPresented: $confirmUninstall) {
      Button("卸载后台", role: .destructive) {
        Task {
          await m.uninstallHelper()
          helperChanged()
        }
      }
      Button("取消", role: .cancel) {}
    } message: {
      Text("卸载后日常启停 TUN 需要重新批准安装。请先确保 TUN 已关闭。")
    }
  }

  private func fileRow(_ title: String, _ path: String, action: @escaping () -> Void) -> some View {
    HStack(spacing: 9) {
      Image(systemName: "doc")
        .font(.system(size: 11, weight: .semibold))
        .foregroundStyle(Brand.violet)
        .frame(width: 16)
      Text(title).font(.callout).foregroundStyle(.secondary)
      Spacer()
      Text(path)
        .font(.system(size: 11, design: .monospaced))
        .foregroundStyle(.secondary)
        .lineLimit(1)
        .textSelection(.enabled)
      Button("显示", action: action)
        .buttonStyle(.link)
    }
  }
}

// MARK: - 订阅

struct SubscriptionSheet: View {
  @ObservedObject var m: Model
  @Environment(\.dismiss) private var dismiss
  @State private var url = ""

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(spacing: 10) {
        Image(systemName: "link.badge.plus")
          .font(.system(size: 18, weight: .semibold))
          .foregroundStyle(Brand.sky)
        VStack(alignment: .leading, spacing: 2) {
          Text("导入 HTTPS 订阅").font(.title3.bold())
          Text("下载 JSON 配置，校验通过后保存并应用").font(.caption).foregroundStyle(.secondary)
        }
      }
      TextField("https://example.com/profile.json", text: $url)
        .textFieldStyle(.roundedBorder)
        .onSubmit { importSubscription() }
      Text("订阅地址只通过标准输入传给本机控制程序，不写入日志。下载限制为 1 MiB、仅 HTTPS。")
        .font(.caption)
        .foregroundStyle(.secondary)
      if !m.error.isEmpty {
        Text(m.error).font(.callout).foregroundStyle(Brand.rose).textSelection(.enabled)
      }
      HStack {
        Spacer()
        Button("取消") { dismiss() }
          .keyboardShortcut(.cancelAction)
        Button(m.busy ? "正在导入…" : "导入并应用") { importSubscription() }
          .buttonStyle(ProminentActionStyle())
          .disabled(url.isEmpty || m.busy)
          .keyboardShortcut(.defaultAction)
      }
    }
    .padding(24)
    .frame(width: 520)
    .disabled(m.busy)
  }

  private func importSubscription() {
    guard !url.isEmpty else { return }
    Task {
      await m.importProfile(subscription: url)
      if m.error.isEmpty { dismiss() }
    }
  }
}

func abbreviate(_ path: String) -> String {
  path.replacingOccurrences(of: NSHomeDirectory(), with: "~")
}
