import AppKit
import Foundation
import SwiftUI

func call(_ args: [String], _ text: String? = nil) async throws -> String {
  try await runTool(
    Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/wayloom"), args, text)
}

enum RoutingMode: String, Codable, CaseIterable, Identifiable {
  case rule, global, direct

  var id: String { rawValue }
  var title: String {
    switch self {
    case .rule: "规则分流"
    case .global: "全局代理"
    case .direct: "直连"
    }
  }

  var subtitle: String {
    switch self {
    case .rule: "按域名、网段和规则集选择出口"
    case .global: "全部业务流量使用同一个出口"
    case .direct: "不经过任何上游，直接连接目标"
    }
  }

  var icon: String {
    switch self {
    case .rule: "arrow.triangle.branch"
    case .global: "globe.asia.australia.fill"
    case .direct: "bolt.horizontal.fill"
    }
  }
}

enum ServiceState: String {
  case running, localOnly, stopped, unhealthy, cleanup, unknown

  var title: String {
    switch self {
    case .running: "运行中"
    case .localOnly: "仅本地端口"
    case .stopped: "已停止"
    case .unhealthy: "服务未就绪"
    case .cleanup: "停止未完成"
    case .unknown: "读取中"
    }
  }

  var tint: Color {
    switch self {
    case .running, .localOnly: Brand.mint
    case .stopped: .secondary
    case .unhealthy: Brand.amber
    case .cleanup: Brand.rose
    case .unknown: .secondary
    }
  }

  var icon: String {
    switch self {
    case .running, .localOnly: "checkmark.circle.fill"
    case .stopped: "pause.circle.fill"
    case .unhealthy: "exclamationmark.triangle.fill"
    case .cleanup: "exclamationmark.octagon.fill"
    case .unknown: "circle.dotted"
    }
  }
}

enum NetworkKind {
  case tun, systemProxy
}

struct LiveStatus {
  var state: ServiceState = .unknown
  var tun: Bool?
  var tunIPv6: Bool?
  var systemProxy: Bool?
  var mode: RoutingMode?
  var mixedPort: Int?
  var kernelVersion: String?
  var dnsUpstream: String?
  var companyURL = ""
  var overseasURL = ""
  var domesticURL = ""
  var publicURL = ""
  var corplinkNodes: [String] = []
  var cleanupDetail = ""
  var canResumeTun = false
  var needsHelperUpdate = false
  var tunError = ""
  var systemProxyError = ""

  var tunText: String {
    guard let tun else { return "状态未知" }
    guard tun else { return "已释放" }
    return tunIPv6.map { $0 ? "IPv4 + IPv6" : "仅 IPv4" } ?? "接管中"
  }
  var systemProxyText: String { systemProxy.map { $0 ? "已开启" : "已关闭" } ?? "状态未知" }
}

struct NodeSummary: Identifiable, Hashable {
  let tag: String
  let label: String
  let server: String
  let port: Int
  let username: String
  let hasPassword: Bool
  let kind: String
  let credentialAccount: String?

  var id: String { tag }
  var name: String { label.isEmpty ? tag : label }
  var endpoint: String { "\(server):\(port)" }
  var needsAuthentication: Bool { !username.isEmpty || !["http", "socks5"].contains(kind) }
  var isCorplink: Bool {
    tag == "corplink" && port == 1080
      && ["127.0.0.1", "localhost", "::1"].contains(server)
  }
}

struct ProxyGroup: Identifiable, Equatable {
  let tag: String
  let outbounds: [String]
  let selected: String
  let automatic: Bool
  var id: String { tag }

  func latencyNodes(groups: [String: ProxyGroup], nodes: [String: NodeSummary]) -> [NodeSummary?] {
    var visited: Set<String> = [tag]
    var members: [NodeSummary?] = []
    func visit(_ tag: String) {
      guard visited.insert(tag).inserted else { return }
      if tag == "direct" { members.append(nil) }
      else if let node = nodes[tag] { members.append(node) }
      else if let group = groups[tag] { group.outbounds.forEach(visit) }
    }
    outbounds.forEach(visit)
    return members
  }
}

struct RuleEntry: Identifiable, Equatable {
  let id: Int
  let domains: [String]
  let suffixes: [String]
  let keywords: [String]
  let cidrs: [String]
  let ruleSets: [String]
  let network: String?
  let action: String
  let outbound: String

  var matches: [String] {
    domains + suffixes.map { $0.hasPrefix("*.") ? $0 : "*.\($0)" } + keywords.map { "包含 \($0)" } + cidrs + ruleSets
  }

  var target: String { action == "reject" ? "拒绝" : outbound }
}

struct RuleSection: Identifiable {
  let id: Int
  let label: String
  var rows: [RuleEntry]
}

struct ConnectionRow: Identifiable, Equatable {
  let id: String
  let process: String
  let host: String
  let destination: String
  let network: String
  let chains: [String]
  let rule: String
  let upload: Int64
  let download: Int64

  var target: String { host.isEmpty ? destination : host }
  var chainText: String {
    chains.isEmpty ? "—" : chains.joined(separator: " → ")
  }

  static func bytes(_ value: Int64) -> String {
    let units = ["B", "KB", "MB", "GB"]
    var size = Double(value)
    var index = 0
    while size >= 1024 && index < units.count - 1 {
      size /= 1024
      index += 1
    }
    return index == 0 ? "\(Int(size)) \(units[index])" : String(format: "%.1f %@", size, units[index])
  }

  var traffic: String {
    "↑ \(Self.bytes(upload))  ↓ \(Self.bytes(download))"
  }
}

@MainActor final class Model: ObservableObject {
  @Published var service = LiveStatus()
  @Published private(set) var profile = ""
  private var profileRead = 0
  private(set) lazy var speedTests = ExitSpeedTests { [weak self] in
    self?.notice = "测速期间个人配置已变化，请按新配置重新测速。"
    await self?.load(clearError: false, keepingModeEdits: true)
  }
  private var saved = (mode: "rule", selected: "direct")
  @Published var error = ""
  @Published var notice = ""
  @Published var statusError = ""
  @Published var busy = false
  @Published var busyLabel = ""
  @Published private(set) var helperActivity: String?

  @Published var mode = RoutingMode.rule
  @Published var selected = "direct"
  @Published var groups: [ProxyGroup] = []
  @Published var choices: [String: String] = [:]
  @Published var nodes: [NodeSummary] = []
  @Published var nodeLabels: [String: String] = [:]
  @Published var ruleSections: [RuleSection] = []
  @Published var fallback = "direct"
  @Published var rulesUseSelection = false
  @Published var mixedPort = 2080
  @Published var tags: [String] = ["direct"]
  @Published var loaded = false
  @Published var rawLoaded = false
  var editingConfiguration = false

  @Published private(set) var helperState = TUNServiceStatus.loading
  @Published private(set) var helperIssue = ""
  private var helperRead = 0
  private var statusRead = 0
  private let helperAttemptKey = "WayloomTUNUpdateAttempt"
  var helperStatus: String { helperIssue.isEmpty ? helperState.title : helperIssue }
  @Published var subscription: SubscriptionInfo?
  @Published var profileURL = WayloomFiles.config.appendingPathComponent("profile.json")
  @Published private(set) var subscriptionDailyRefresh = false

  @Published var logs = ""
  @Published var logsError = ""
  @Published var connections: [ConnectionRow] = []
  @Published var connectionsError = ""

  init() {
    do {
      subscriptionDailyRefresh = try PanelFile.preferences.read()["subscriptionDailyRefresh"] as? Bool ?? false
    } catch { self.error = "读取订阅偏好失败。\(error.localizedDescription)" }
  }

  func setSubscriptionDailyRefresh(_ enabled: Bool) {
    do {
      try PanelFile.preferences.set(enabled, for: "subscriptionDailyRefresh")
      subscriptionDailyRefresh = enabled
    } catch { self.error = "保存订阅偏好失败。\(error.localizedDescription)" }
  }

  var serviceState: ServiceState { service.state }
  var isRunning: Bool { service.state == .running || service.state == .localOnly }
  var canSwitchNetwork: Bool { isRunning && loaded && !busy }
  var liveMode: RoutingMode? { service.mode }
  var cleanupDetail: String { service.cleanupDetail }
  var canResumeTun: Bool { service.canResumeTun }
  var localProxyAddress: String? {
    // 运行时使用生效端口，停止后使用下次启动的配置，避免复制上次运行的旧地址。
    let activePort = isRunning ? service.mixedPort : nil
    let configuredPort = loaded ? mixedPort : nil
    return (activePort ?? configuredPort).map { "127.0.0.1:\($0)" }
  }
  var nodeCount: Int { nodes.count }
  var ruleCount: Int { ruleSections.reduce(0) { $0 + $1.rows.count } }
  var groupCount: Int { groups.count }
  var authenticatedNodes: [NodeSummary] { nodes.filter(\.needsAuthentication) }

  private var changedSettings: [String: Any] {
    guard loaded else { return [:] }
    var fields: [String: Any] = [:]
    if saved.mode != mode.rawValue { fields["mode"] = mode.rawValue }
    if saved.selected != selected { fields["selected"] = selected }
    var changedGroups: [String: String] = [:]
    for group in groups where choices[group.tag] != group.selected {
      changedGroups[group.tag] = choices[group.tag]
    }
    if !changedGroups.isEmpty { fields["group_selections"] = changedGroups }
    return fields
  }

  var settingsChanged: Bool { !changedSettings.isEmpty }

  func displayName(_ tag: String) -> String {
    if tag == "direct" { return "本机直连" }
    if tag == "selected" { return "已选出口" }
    return nodeLabels[tag] ?? tag
  }

  func groupNames(for node: NodeSummary) -> [String] {
    groups.filter { $0.outbounds.contains(node.tag) }.map(\.tag)
  }

  func clearMessages() {
    error = ""
    notice = ""
  }

  func readHelperStatus() async {
    helperRead += 1
    let read = helperRead
    do {
      guard let build = Bundle.main.object(forInfoDictionaryKey: "WayloomTUNBuild") as? String else {
        throw NSError(domain: "wayloom", code: 1, userInfo: [
          NSLocalizedDescriptionKey: "安装包缺少 TUN 服务版本信息，请重新安装 Wayloom。"])
      }
      let response = try await call(["sing-box", "helper-status", "--for-build", build])
      let state = try JSONDecoder().decode(TUNServiceStatus.self, from: Data(response.utf8))
      guard read == helperRead else { return }
      let previous = helperState
      helperState = state
      helperIssue = ""
      if state == .ready && previous != .ready {
        do { try PanelFile.activity.set(nil, for: helperAttemptKey) }
        catch { self.error = "无法清理 TUN 更新记录。\(error.localizedDescription)" }
      }
    } catch {
      guard read == helperRead else { return }
      helperState = .unavailable
      helperIssue = error.localizedDescription
    }
  }

  func updateHelperOnLaunch() async {
    await readHelperStatus()
    guard !busy, let build = Bundle.main.object(forInfoDictionaryKey: "WayloomTUNBuild") as? String else { return }
    do {
      let previous = try PanelFile.activity.read()[helperAttemptKey] as? String
      guard helperState.shouldUpdateOnLaunch(build: build, lastAttempt: previous) else { return }
      // 取消授权或验收失败后保留手动重试入口，重新打开窗口不会反复请求密码。
      try PanelFile.activity.set(build, for: helperAttemptKey)
    } catch {
      self.error = "无法保存 TUN 更新状态。\(error.localizedDescription)"
      return
    }
    _ = await act("sync-helper")
  }

  func refresh() async {
    statusRead += 1
    let read = statusRead
    do {
      let text = try await call(["status", "--json"])
      guard read == statusRead else { return }
      guard let obj = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any]
      else { throw URLError(.cannotParseResponse) }
      var next = LiveStatus()
      next.state =
        switch obj["state"] as? String {
        case "running": .running
        case "local_only": .localOnly
        case "stopped": .stopped
        case "unhealthy": .unhealthy
        case "cleanup_required": .cleanup
        default: .unknown
        }
      next.tun = obj["tun"] as? Bool
      next.tunIPv6 = obj["tun_ipv6"] as? Bool
      next.systemProxy = obj["system_proxy"] as? Bool
      next.mode = RoutingMode(rawValue: obj["mode"] as? String ?? "rule")
      next.mixedPort = obj["mixed_port"] as? Int
      if let version = obj["version"] as? String {
        next.kernelVersion = version
      } else if let version = obj["version"] as? [String: Any] {
        next.kernelVersion = version["version"] as? String
      }
      if let dns = obj["dns_upstream"] as? [String: Any] {
        let type = dns["type"] as? String ?? "udp"
        if type == "local" {
          next.dnsUpstream = "跟随当前网络"
        } else if let server = dns["server"] as? String {
          next.dnsUpstream = "\(type.uppercased()) · \(server)"
        }
      }
      if let checks = obj["tun_checks"] as? [String: Any] {
        next.companyURL = checks["company_url"] as? String ?? ""
        next.overseasURL = checks["overseas_url"] as? String ?? ""
        next.domesticURL = checks["domestic_url"] as? String ?? ""
        next.publicURL = checks["public_url"] as? String ?? ""
      }
      next.corplinkNodes = obj["corplink_nodes"] as? [String] ?? []
      next.cleanupDetail =
        obj["cleanup_detail"] as? String ?? obj["tun_error"] as? String ?? ""
      next.canResumeTun = obj["can_resume_tun"] as? Bool == true
      next.needsHelperUpdate = obj["needs_helper_update"] as? Bool == true
      next.tunError = obj["tun_error"] as? String ?? ""
      next.systemProxyError = obj["system_proxy_error"] as? String ?? ""
      service = next
      statusError = ""
    } catch {
      guard read == statusRead else { return }
      service = LiveStatus()
      statusError = error.localizedDescription
    }
  }

  func load(clearError: Bool = true, keepingModeEdits: Bool = false) async {
    profileRead += 1
    let read = profileRead
    do {
      struct PanelState: Decodable {
        let path, text, revision: String
        let accounts: [String: String]
        let issue: String?
      }
      let output = try await call(["panel-state"])
      guard read == profileRead else { return }
      let state = try JSONDecoder().decode(PanelState.self, from: Data(output.utf8))
      profileURL = URL(fileURLWithPath: state.path)
      if let issue = state.issue {
        speedTests.useProfile(nil)
        profile = state.text; rawLoaded = true; loaded = false
        nodes = []; groups = []; ruleSections = []
        self.error = "配置读取失败：\(issue)"
        return
      }
      let edits = keepingModeEdits ? changedSettings : [:]
      try applyProfile(state.text, accounts: state.accounts)
      speedTests.useProfile(state.revision, subscriptionID: subscription?.id, groups: groups)
      if let value = edits["mode"] as? String, let pending = RoutingMode(rawValue: value) { mode = pending }
      if let value = edits["selected"] as? String, tags.contains(value) { selected = value }
      for (tag, value) in edits["group_selections"] as? [String: String] ?? [:] {
        if groups.contains(where: { $0.tag == tag && $0.outbounds.contains(value) }) { choices[tag] = value }
      }
      if clearError { error = "" }
    } catch {
      guard read == profileRead else { return }
      speedTests.useProfile(nil)
      self.error = error.localizedDescription
    }
  }

  private func applyProfile(_ text: String, accounts: [String: String]) throws {
    profile = text
    rawLoaded = true
    let obj: [String: Any]
    do {
      guard let parsed = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any]
      else { throw URLError(.cannotParseResponse) }
      obj = parsed
    } catch {
      loaded = false
      nodes = []
      groups = []
      ruleSections = []
      throw error
    }
    mixedPort = obj["mixed_port"] as? Int ?? 2080
    fallback = obj["final"] as? String ?? "direct"
    subscription = try (obj["subscription"] as? [String: Any]).map {
      try JSONDecoder().decode(SubscriptionInfo.self, from: JSONSerialization.data(withJSONObject: $0))
    }

    nodes = (obj["nodes"] as? [[String: Any]] ?? []).compactMap { item in
      guard let tag = item["tag"] as? String, let server = item["server"] as? String,
        let port = item["port"] as? Int
      else { return nil }
      return NodeSummary(
        tag: tag, label: item["label"] as? String ?? "", server: server, port: port,
        username: item["username"] as? String ?? "", hasPassword: !(item["password"] as? String ?? "").isEmpty,
        kind: item["protocol"] as? String ?? "socks5", credentialAccount: accounts[tag])
    }
    nodeLabels = Dictionary(
      nodes.filter { !$0.label.isEmpty }.map { ($0.tag, $0.label) },
      uniquingKeysWith: { _, new in new })

    groups = (obj["groups"] as? [[String: Any]] ?? []).compactMap { item in
      guard let tag = item["tag"] as? String,
        let outbounds = item["outbounds"] as? [String],
        let selected = item["selected"] as? String
      else { return nil }
      if let label = item["label"] as? String, !label.isEmpty { nodeLabels[tag] = label }
      return ProxyGroup(tag: tag, outbounds: outbounds, selected: selected, automatic: item["url_test"] is [String: Any])
    }
    choices = Dictionary(groups.map { ($0.tag, $0.selected) }, uniquingKeysWith: { _, new in new })
    tags = ["direct"] + nodes.map(\.tag) + groups.map(\.tag)
    saved = (
      obj["mode"] as? String ?? "rule",
      obj["selected"] as? String ?? (groups.count == 1 ? groups[0].tag : (groups.isEmpty && nodes.count == 1 ? nodes[0].tag : "direct"))
    )
    mode = RoutingMode(rawValue: saved.mode) ?? .rule
    selected = saved.selected

    let rules = (obj["local_rules"] as? [[String: Any]] ?? []) + (obj["rules"] as? [[String: Any]] ?? [])
    rulesUseSelection =
      fallback == "selected" || rules.contains { $0["outbound"] as? String == "selected" }
    var sections: [RuleSection] = []
    for (index, rule) in rules.enumerated() {
      let label = rule["label"] as? String ?? ""
      let entry = RuleEntry(
        id: index,
        domains: rule["domain"] as? [String] ?? [],
        suffixes: rule["domain_suffix"] as? [String] ?? [],
        keywords: rule["domain_keyword"] as? [String] ?? [],
        cidrs: rule["ip_cidr"] as? [String] ?? [],
        ruleSets: rule["rule_set"] as? [String] ?? [],
        network: rule["network"] as? String,
        action: rule["action"] as? String ?? "route",
        outbound: rule["outbound"] as? String ?? "")
      if sections.last?.label != label {
        sections.append(RuleSection(id: sections.count, label: label, rows: []))
      }
      sections[sections.count - 1].rows.append(entry)
    }
    ruleSections = sections
    loaded = true
  }

  @discardableResult
  func act(_ op: String) async -> Bool {
    guard !busy else { return false }
    busy = true
    busyLabel = busyText(for: op)
    if ["sync-helper", "install-helper", "uninstall-helper"].contains(op) {
      helperActivity = busyLabel
    }
    defer {
      busy = false
      busyLabel = ""
      helperActivity = nil
    }
    var succeeded = true
    do {
      if op == "update" {
        let data = try JSONSerialization.data(withJSONObject: ["changes": changedSettings])
        notice = try await call(["panel-update"], String(decoding: data, as: UTF8.self))
      } else if ["start", "tun-on", "sync-helper"].contains(op) {
        notice = try await call(["panel-" + op])
      } else {
        notice = try await call(["sing-box", op])
      }
      error = ""
      switch op {
      case "update": await load()
      case "start", "tun-on", "tun-off", "proxy-on", "proxy-off":
        await load(clearError: false, keepingModeEdits: true)
      default: break
      }
    } catch {
      self.error = error.localizedDescription
      succeeded = false
    }
    if ["start", "tun-on", "install-helper", "uninstall-helper", "sync-helper"].contains(op) {
      await readHelperStatus()
    }
    await refresh()
    return succeeded
  }

  private func busyText(for op: String) -> String {
    switch op {
    case "start": return "正在启动代理…"
    case "stop": return "正在停止并释放网络接管…"
    case "sync-helper": return "正在同步 TUN 服务…"
    case "install-helper": return "正在准备 TUN 服务…"
    case "uninstall-helper": return "正在卸载 TUN 服务…"
    case "update": return "正在校验并应用配置…"
    case "tun-on", "tun-off": return "正在切换 TUN…"
    case "proxy-on", "proxy-off": return "正在切换系统代理…"
    default: return "正在执行…"
    }
  }

  func restart() async {
    guard !busy else { return }
    if await act("stop") {
      _ = await act("start")
    }
  }

  func setNetwork(_ kind: NetworkKind, enabled: Bool) async {
    guard canSwitchNetwork else { return }
    if kind == .tun {
      _ = await act(enabled ? "tun-on" : "tun-off")
    } else {
      _ = await act(enabled ? "proxy-on" : "proxy-off")
    }
  }

  func repairHelper() async {
    if helperState == .missing || helperState == .unavailable {
      guard await act("install-helper") else { return }
    }
    _ = await act("sync-helper")
  }

  func validateProfileText(_ text: String) async -> String? {
    do {
      _ = try await call(["sing-box", "validate"], text)
      return nil
    } catch {
      return error.localizedDescription
    }
  }

  @discardableResult
  func applyProfileText(_ text: String, base: String) async -> Bool {
    guard !busy else { return false }
    busy = true
    busyLabel = "正在校验并应用配置…"
    defer {
      busy = false
      busyLabel = ""
    }
    do {
      let request: [String: Any] = ["replace": ["base": base, "text": text]]
      let data = try JSONSerialization.data(withJSONObject: request)
      notice = try await call(["panel-update"], String(decoding: data, as: UTF8.self))
      error = ""
      await load()
      await refresh()
      return true
    } catch {
      self.error = error.localizedDescription
      return false
    }
  }

  func loadLogs() async {
    do {
      logs = try await call(["sing-box", "logs"])
      logsError = ""
    } catch {
      logsError = error.localizedDescription
    }
  }

  func loadConnections() async {
    guard isRunning else {
      connections = []
      connectionsError = ""
      return
    }
    do {
      let text = try await call(["connections"])
      let obj = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any]
      let items = obj?["connections"] as? [[String: Any]] ?? []
      connections = items.compactMap { item in
        guard let id = item["id"] as? String else { return nil }
        let meta = item["metadata"] as? [String: Any] ?? [:]
        let destinationIP = meta["destinationIP"] as? String ?? ""
        let destinationPort = meta["destinationPort"] as? String ?? ""
        let destination =
          destinationPort.isEmpty ? destinationIP : "\(destinationIP):\(destinationPort)"
        let processPath = meta["processPath"] as? String ?? ""
        let process =
          (meta["process"] as? String).flatMap { $0.isEmpty ? nil : $0 }
          ?? (processPath.isEmpty ? "未知进程" : URL(fileURLWithPath: processPath).lastPathComponent)
        let chains = (item["chains"] as? [String] ?? []).reversed()
        let rule = [item["rule"] as? String, item["rulePayload"] as? String]
          .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
        return ConnectionRow(
          id: id, process: process, host: meta["host"] as? String ?? "",
          destination: destination, network: meta["network"] as? String ?? "",
          chains: Array(chains), rule: rule.isEmpty ? "—" : rule,
          upload: (item["upload"] as? NSNumber)?.int64Value ?? 0,
          download: (item["download"] as? NSNumber)?.int64Value ?? 0)
      }
      connectionsError = ""
    } catch {
      connectionsError = error.localizedDescription
    }
  }

  func updatePassword(node: NodeSummary, value: String?) async throws {
    guard let account = node.credentialAccount else { throw CocoaError(.validationMissingMandatoryProperty) }
    _ = try await call([value == nil ? "credential-delete" : "credential-save", node.tag, account], value)
    await load(keepingModeEdits: true)
  }
}

@main struct WayloomApp: App {
  @StateObject var model = Model()
  @NSApplicationDelegateAdaptor(UpdateChecker.self) private var updates
  @Environment(\.openWindow) private var openWindow
  @State private var menuBarButton: MenuBarButton?

  var body: some Scene {
    Window("Wayloom", id: "dashboard") {
      Panel(m: model, updates: updates)
    }
    .defaultSize(width: 1060, height: 720)
    .windowStyle(.hiddenTitleBar)
    .onChange(of: menuIconName, initial: true) {
      if menuBarButton == nil {
        menuBarButton = MenuBarButton(model: model, openWindow: openWindow)
      }
      let label = updates.available == nil ? "打开 Wayloom 控制面板" : "打开 Wayloom 控制面板，有新版本"
      let image = Self.menuIcons[menuIconName]
        ?? NSImage(systemSymbolName: menuIconSymbol, accessibilityDescription: label)
      menuBarButton?.update(image: image, label: label)
    }
  }

  private var menuIconName: String {
    if updates.available != nil { return "MenuBarIconUpdate" }
    switch model.serviceState {
    case .unhealthy, .cleanup: return "MenuBarIconAlert"
    default: return "MenuBarIcon"
    }
  }

  private var menuIconSymbol: String {
    if updates.available != nil { return "arrow.down.circle.fill" }
    switch model.serviceState {
    case .unhealthy, .cleanup: return "exclamationmark.triangle.fill"
    default: return "network"
    }
  }

  // 打包时由 scripts/package/icon.swift 生成 1x/2x 两档模板图，菜单栏只提供 alpha，
  // 颜色由系统按浅色或深色外观决定。只在首次访问时读取，避免状态轮询反复解码 PNG。
  private static let menuIcons: [String: NSImage] = {
    var icons: [String: NSImage] = [:]
    for name in ["MenuBarIcon", "MenuBarIconAlert", "MenuBarIconUpdate"] {
      let image = NSImage(size: NSSize(width: 18, height: 18))
      for suffix in ["", "@2x"] {
        guard let url = Bundle.main.resourceURL?.appendingPathComponent(name + suffix + ".png"),
              let data = try? Data(contentsOf: url),
              let rep = NSBitmapImageRep(data: data) else { continue }
        rep.size = NSSize(width: 18, height: 18)
        image.addRepresentation(rep)
      }
      if image.representations.isEmpty { continue }
      image.isTemplate = true
      icons[name] = image
    }
    return icons
  }()
}

@MainActor private final class MenuBarButton: NSObject {
  private let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
  private let openWindow: OpenWindowAction
  private let refreshTask: Task<Void, Never>

  init(model: Model, openWindow: OpenWindowAction) {
    self.openWindow = openWindow
    // 窗口关闭后，菜单栏仍需反映后台代理的状态。
    refreshTask = Task {
      await model.refresh()
      await model.updateHelperOnLaunch()
      var ticks = 0
      while !Task.isCancelled {
        if ticks % 12 == 0 { await model.refreshSubscriptionIfDue() }
        try? await Task.sleep(for: .seconds(5))
        guard !Task.isCancelled else { return }
        if !model.busy { await model.refresh() }
        ticks += 1
      }
    }
    super.init()
    item.button?.target = self
    item.button?.action = #selector(showDashboard)
    item.button?.sendAction(on: [.leftMouseUp, .rightMouseUp])
  }

  deinit { refreshTask.cancel() }

  func update(image: NSImage?, label: String) {
    item.button?.image = image
    item.button?.setAccessibilityLabel(label)
  }

  @objc private func showDashboard() {
    NSApp.activate(ignoringOtherApps: true)
    openWindow(id: "dashboard")
  }
}
