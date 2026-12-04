import AppKit
import Foundation
import Security
import SwiftUI

private func call(_ args: [String], _ text: String? = nil) async throws -> String {
  try await runTool(
    Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/wayloom"), args, text)
}

func runTool(_ executable: URL, _ args: [String], _ text: String? = nil) async throws -> String {
  try await Task.detached {
    let p = Process()
    p.executableURL = executable
    p.arguments = args
    let output = Pipe()
    p.standardOutput = output
    let errors = Pipe()
    p.standardError = errors
    let input = Pipe()
    p.standardInput = text == nil ? FileHandle.nullDevice : input as Any
    try p.run()
    let diagnostics = Task.detached { errors.fileHandleForReading.readDataToEndOfFile() }
    if let text {
      DispatchQueue.global().async {
        try? input.fileHandleForWriting.write(contentsOf: Data(text.utf8))
        try? input.fileHandleForWriting.close()
      }
    }
    let data = output.fileHandleForReading.readDataToEndOfFile()
    let diagnosticData = await diagnostics.value
    p.waitUntilExit()
    let result = String(decoding: data, as: UTF8.self).trimmingCharacters(
      in: .whitespacesAndNewlines)
    guard p.terminationStatus == 0 else {
      throw NSError(
        domain: "wayloom", code: Int(p.terminationStatus),
        userInfo: [NSLocalizedDescriptionKey: [result, String(decoding: diagnosticData, as: UTF8.self)]
          .filter { !$0.isEmpty }.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)])
    }
    return result
  }.value
}

enum RoutingMode: String, CaseIterable, Identifiable {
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
  case running, stopped, unhealthy, cleanup, unknown

  var title: String {
    switch self {
    case .running: "运行中"
    case .stopped: "已停止"
    case .unhealthy: "服务未就绪"
    case .cleanup: "停止未完成"
    case .unknown: "读取中"
    }
  }

  var tint: Color {
    switch self {
    case .running: Brand.mint
    case .stopped: .secondary
    case .unhealthy: Brand.amber
    case .cleanup: Brand.rose
    case .unknown: .secondary
    }
  }

  var icon: String {
    switch self {
    case .running: "checkmark.circle.fill"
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
  var systemProxy: Bool?
  var mode: RoutingMode?
  var mixedPort: Int?
  var kernelVersion: String?
  var dnsUpstream: String?
  var companyURL = ""
  var overseasURL = ""
  var domesticURL = ""
  var publicURL = ""
  var cleanupDetail = ""
  var canResumeTun = false
  var tunError = ""
  var systemProxyError = ""
}

struct NodeSummary: Identifiable, Equatable {
  let tag: String
  let label: String
  let server: String
  let port: Int
  let username: String
  let hasPassword: Bool

  var id: String { tag }
  var name: String { label.isEmpty ? tag : label }
  var endpoint: String { "\(server):\(port)" }
  var needsAuthentication: Bool { !username.isEmpty }
  var isCorplink: Bool {
    tag == "corplink" && port == 1080
      && ["127.0.0.1", "localhost", "::1"].contains(server)
  }
}

struct ProxyGroup: Identifiable, Equatable {
  let tag: String
  let outbounds: [String]
  let selected: String
  var id: String { tag }
}

struct RuleEntry: Identifiable, Equatable {
  let id: Int
  let label: String
  let domains: [String]
  let suffixes: [String]
  let cidrs: [String]
  let ruleSets: [String]
  let network: String?
  let action: String
  let outbound: String

  var matches: [String] {
    domains + suffixes.map { $0.hasPrefix("*.") ? $0 : "*.\($0)" } + cidrs + ruleSets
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
  let started: Date?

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
  @Published var profile = ""
  private var base = ""
  @Published var error = ""
  @Published var notice = ""
  @Published var statusError = ""
  @Published var busy = false
  @Published var busyLabel = ""

  @Published var tun = false
  @Published var system = false
  @Published var mode = RoutingMode.rule
  @Published var selected = "direct"
  @Published var storedSelection = "direct"
  @Published var groups: [ProxyGroup] = []
  @Published var choices: [String: String] = [:]
  @Published var nodes: [NodeSummary] = []
  @Published var nodeLabels: [String: String] = [:]
  @Published var ruleSections: [RuleSection] = []
  @Published var fallback = "direct"
  @Published var rulesUseSelection = false
  @Published var mixedPort = 2080
  @Published var apiPort = 2081
  @Published var tags: [String] = ["direct"]
  @Published var loaded = false
  @Published var rawLoaded = false

  @Published var helperStatus = "读取中"
  @Published var helperInstalled = false
  @Published var storedCredentials: Set<String> = []

  @Published var logs = ""
  @Published var logsError = ""
  @Published var connections: [ConnectionRow] = []
  @Published var connectionsError = ""
  @Published var lastUpdated: Date?

  var serviceState: ServiceState { service.state }
  var isRunning: Bool { service.state == .running }
  var liveTun: Bool? { service.tun }
  var liveSystem: Bool? { service.systemProxy }
  var liveMode: RoutingMode? { service.mode }
  var cleanupDetail: String { service.cleanupDetail }
  var canResumeTun: Bool { service.canResumeTun }
  var localEndpoint: String {
    service.mixedPort.map { "127.0.0.1:\($0)" } ?? (loaded ? "127.0.0.1:\(mixedPort)" : "—")
  }
  var nodeCount: Int { nodes.count }
  var ruleCount: Int { ruleSections.reduce(0) { $0 + $1.rows.count } }
  var groupCount: Int { groups.count }
  var authenticatedNodes: [NodeSummary] { nodes.filter(\.needsAuthentication) }

  var settingsChanged: Bool {
    guard loaded, let saved = (try? JSONSerialization.jsonObject(with: Data(base.utf8))) as? [String: Any]
    else { return false }
    return (saved["mode"] as? String ?? "rule") != mode.rawValue
      || (saved["tun"] as? Bool) != tun || (saved["system_proxy"] as? Bool) != system
      || storedSelection != selected || groups.contains { choices[$0.tag] != $0.selected }
  }

  func displayName(_ tag: String) -> String {
    if tag == "direct" { return "本机直连" }
    if tag == "selected" { return "已选出口" }
    return nodeLabels[tag] ?? groups.first(where: { $0.tag == tag })?.tag ?? tag
  }

  func groupNames(for node: NodeSummary) -> [String] {
    groups.filter { $0.outbounds.contains(node.tag) }.map(\.tag)
  }

  func clearMessages() {
    error = ""
    notice = ""
  }

  func readHelperStatus() async {
    do {
      helperStatus = try await call(["sing-box", "helper-status"])
      helperInstalled = helperStatus != "待安装"
    } catch {
      helperStatus = "无法读取"
      helperInstalled = false
    }
  }

  func refresh() async {
    do {
      let text = try await call(["status", "--json"])
      guard let obj = try JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any]
      else { throw URLError(.cannotParseResponse) }
      var next = LiveStatus()
      next.state =
        switch obj["state"] as? String {
        case "running": .running
        case "stopped": .stopped
        case "unhealthy": .unhealthy
        case "cleanup_required": .cleanup
        default: .unknown
        }
      next.tun = obj["tun"] as? Bool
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
        let server = dns["server"] as? String ?? "1.1.1.1"
        next.dnsUpstream = "\(type.uppercased()) · \(server)"
      }
      if let checks = obj["tun_checks"] as? [String: Any] {
        next.companyURL = checks["company_url"] as? String ?? ""
        next.overseasURL = checks["overseas_url"] as? String ?? ""
        next.domesticURL = checks["domestic_url"] as? String ?? ""
        next.publicURL = checks["public_url"] as? String ?? ""
      }
      next.cleanupDetail =
        obj["cleanup_detail"] as? String ?? obj["tun_error"] as? String ?? ""
      next.canResumeTun = obj["can_resume_tun"] as? Bool == true
      next.tunError = obj["tun_error"] as? String ?? ""
      next.systemProxyError = obj["system_proxy_error"] as? String ?? ""
      service = next
      statusError = ""
      lastUpdated = Date()
    } catch {
      service = LiveStatus()
      statusError = error.localizedDescription
    }
  }

  func load(clearError: Bool = true) async {
    do {
      let saved = try await call(["panel-profile"])
      let text = try JSONDecoder().decode(String.self, from: Data(saved.utf8))
      try applyProfile(text)
      if clearError { error = "" }
    } catch {
      self.error = error.localizedDescription
    }
  }

  private func applyProfile(_ text: String) throws {
    profile = text
    base = text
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
    tun = obj["tun"] as? Bool ?? false
    system = obj["system_proxy"] as? Bool ?? false
    mode = RoutingMode(rawValue: obj["mode"] as? String ?? "rule") ?? .rule
    mixedPort = obj["mixed_port"] as? Int ?? 2080
    apiPort = obj["api_port"] as? Int ?? 2081
    fallback = obj["final"] as? String ?? "direct"

    nodes = (obj["nodes"] as? [[String: Any]] ?? []).compactMap { item in
      guard let tag = item["tag"] as? String, let server = item["server"] as? String,
        let port = item["port"] as? Int
      else { return nil }
      return NodeSummary(
        tag: tag, label: item["label"] as? String ?? "", server: server, port: port,
        username: item["username"] as? String ?? "", hasPassword: item["password"] != nil)
    }
    nodeLabels = Dictionary(
      nodes.filter { !$0.label.isEmpty }.map { ($0.tag, $0.label) },
      uniquingKeysWith: { _, new in new })

    groups = (obj["groups"] as? [[String: Any]] ?? []).compactMap { item in
      guard let tag = item["tag"] as? String,
        let outbounds = item["outbounds"] as? [String],
        let selected = item["selected"] as? String
      else { return nil }
      return ProxyGroup(tag: tag, outbounds: outbounds, selected: selected)
    }
    choices = Dictionary(groups.map { ($0.tag, $0.selected) }, uniquingKeysWith: { _, new in new })
    tags = ["direct"] + nodes.map(\.tag) + groups.map(\.tag)
    storedSelection =
      obj["selected"] as? String ?? (groups.count == 1 ? groups[0].tag : "direct")
    selected = storedSelection

    let rules = obj["rules"] as? [[String: Any]] ?? []
    rulesUseSelection =
      fallback == "selected" || rules.contains { $0["outbound"] as? String == "selected" }
    var sections: [RuleSection] = []
    for (index, rule) in rules.enumerated() {
      let label = rule["label"] as? String ?? ""
      let entry = RuleEntry(
        id: index,
        label: label,
        domains: rule["domain"] as? [String] ?? [],
        suffixes: rule["domain_suffix"] as? [String] ?? [],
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
    refreshCredentials()
  }

  @discardableResult
  func act(_ op: String, edit: Bool = false, switches: Bool = false) async -> Bool {
    guard !busy else { return false }
    busy = true
    busyLabel = busyText(for: op, edit: edit)
    defer {
      busy = false
      busyLabel = ""
    }
    do {
      if edit {
        var request: [String: Any] = ["replace": ["base": base, "text": profile]]
        if switches {
          guard let saved = try JSONSerialization.jsonObject(with: Data(base.utf8)) as? [String: Any]
          else { return false }
          var fields: [String: Any] = [:]
          if saved["tun"] as? Bool != tun { fields["tun"] = tun }
          if saved["system_proxy"] as? Bool != system { fields["system_proxy"] = system }
          if storedSelection != selected { fields["selected"] = selected }
          if (saved["mode"] as? String ?? "rule") != mode.rawValue { fields["mode"] = mode.rawValue }
          var changedGroups: [String: String] = [:]
          for group in groups where choices[group.tag] != group.selected {
            changedGroups[group.tag] = choices[group.tag]
          }
          if !changedGroups.isEmpty { fields["group_selections"] = changedGroups }
          request = ["changes": fields]
        }
        let data = try JSONSerialization.data(withJSONObject: request)
        notice = try await call(["panel-update"], String(decoding: data, as: UTF8.self))
      } else {
        notice = try await call(["sing-box", op])
      }
      error = ""
      if edit { await load() }
    } catch {
      self.error = error.localizedDescription
      await refresh()
      return false
    }
    await refresh()
    return true
  }

  private func busyText(for op: String, edit: Bool) -> String {
    if edit { return "正在校验并应用配置…" }
    switch op {
    case "start": return "正在启动代理…"
    case "stop": return "正在停止并释放网络接管…"
    case "install-helper": return "正在安装 TUN 后台…"
    case "uninstall-helper": return "正在卸载 TUN 后台…"
    case "update": return "正在应用配置…"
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
    guard !busy else { return }
    if kind == .tun {
      tun = enabled
      _ = await act(enabled ? "tun-on" : "tun-off")
    } else {
      system = enabled
      _ = await act(enabled ? "proxy-on" : "proxy-off")
    }
    // 失败时保留 act 写入的提示，同时把开关恢复为磁盘上的真实设置。
    await load(clearError: false)
  }

  func installHelper() async {
    _ = await act("install-helper")
    await readHelperStatus()
  }

  func uninstallHelper() async {
    _ = await act("uninstall-helper")
    await readHelperStatus()
  }

  func discardRaw() {
    profile = base
  }

  func importProfile(file: URL? = nil, subscription: String = "") async {
    guard !busy else { return }
    busy = true
    busyLabel = file == nil ? "正在下载并校验订阅…" : "正在导入配置…"
    defer {
      busy = false
      busyLabel = ""
    }
    do {
      if let file {
        let handle = try FileHandle(forReadingFrom: file)
        defer { try? handle.close() }
        let data = try handle.read(upToCount: 1_048_577) ?? Data()
        guard data.count <= 1_048_576, let text = String(data: data, encoding: .utf8) else {
          throw NSError(
            domain: "wayloom", code: 1,
            userInfo: [NSLocalizedDescriptionKey: "配置需要 1 MiB 以内的 UTF-8 JSON"])
        }
        notice = try await call(["sing-box", "update"], text)
      } else {
        notice = try await call(["sing-box", "import-url"], subscription)
      }
      error = ""
      await load()
      await refresh()
    } catch {
      self.error = error.localizedDescription
    }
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
  func applyProfileText(_ text: String) async -> Bool {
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
    guard service.state == .running else {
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
          download: (item["download"] as? NSNumber)?.int64Value ?? 0,
          started: (item["start"] as? String).flatMap(Self.parseDate))
      }
      connectionsError = ""
    } catch {
      connectionsError = error.localizedDescription
    }
  }

  private static let dateFormatters: [ISO8601DateFormatter] = {
    let precise = ISO8601DateFormatter()
    precise.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    let basic = ISO8601DateFormatter()
    basic.formatOptions = [.withInternetDateTime]
    return [precise, basic]
  }()

  private static func parseDate(_ text: String) -> Date? {
    for formatter in dateFormatters {
      if let date = formatter.date(from: text) { return date }
    }
    return nil
  }

  func refreshCredentials() {
    storedCredentials = Set(
      authenticatedNodes.filter { hasKeychainPassword($0.tag) }.map(\.tag))
  }

  func hasKeychainPassword(_ account: String) -> Bool {
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: "local-proxy.socks",
      kSecAttrAccount as String: account,
      kSecMatchLimit as String: kSecMatchLimitOne,
      kSecReturnData as String: false,
    ]
    return SecItemCopyMatching(query as CFDictionary, nil) == errSecSuccess
  }

  func savePassword(account: String, password: String) -> String? {
    let key: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: "local-proxy.socks",
      kSecAttrAccount as String: account,
    ]
    let secret = [kSecValueData as String: Data(password.utf8)]
    var result = SecItemUpdate(key as CFDictionary, secret as CFDictionary)
    if result == errSecItemNotFound {
      result = SecItemAdd(key.merging(secret) { _, new in new } as CFDictionary, nil)
    }
    refreshCredentials()
    return result == errSecSuccess ? nil : "钥匙串返回 \(result)"
  }

  func deletePassword(account: String) -> String? {
    let query: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: "local-proxy.socks",
      kSecAttrAccount as String: account,
    ]
    let result = SecItemDelete(query as CFDictionary)
    refreshCredentials()
    return result == errSecSuccess || result == errSecItemNotFound
      ? nil : "钥匙串返回 \(result)"
  }
}

struct MenuContent: View {
  @ObservedObject var m: Model
  @ObservedObject var updates: UpdateChecker
  @Environment(\.openWindow) var openWindow

  var body: some View {
    Text("Wayloom · \(m.serviceState.title)")
    Text("\(m.mode.title) · \(m.localEndpoint)")
    Divider()
    Button("打开控制面板") {
      NSApp.activate(ignoringOtherApps: true)
      openWindow(id: "dashboard")
    }
    if m.serviceState == .running || m.serviceState == .unhealthy {
      Button("停止代理") { Task { await m.act("stop") } }
        .disabled(m.busy)
    } else if m.serviceState == .cleanup {
      Button("重试清理") { Task { await m.act("stop") } }
        .disabled(m.busy)
      if m.canResumeTun && m.tun {
        Button("恢复 TUN") { Task { await m.act("start") } }
          .disabled(m.busy)
      }
    } else {
      Button("启动代理") { Task { await m.act("start") } }
        .disabled(m.busy || m.serviceState != .stopped || m.settingsChanged)
    }
    Divider()
    UpdateControls(updates: updates)
    Divider()
    Button("退出界面") { NSApplication.shared.terminate(nil) }
  }
}

@main struct WayloomApp: App {
  @StateObject var model = Model()
  @NSApplicationDelegateAdaptor(UpdateChecker.self) private var updates

  var body: some Scene {
    Window("Wayloom", id: "dashboard") {
      Panel(m: model, updates: updates)
    }
    .defaultSize(width: 1060, height: 720)
    .windowStyle(.hiddenTitleBar)

    MenuBarExtra {
      MenuContent(m: model, updates: updates)
    } label: {
      Image(systemName: menuIcon)
        .accessibilityLabel(updates.available == nil ? "Wayloom" : "Wayloom 有新版本")
        .task {
          while !Task.isCancelled {
            if !model.busy { await model.refresh() }
            try? await Task.sleep(for: .seconds(5))
          }
        }
    }
  }

  private var menuIcon: String {
    if updates.available != nil { return "arrow.down.circle.fill" }
    switch model.serviceState {
    case .running: return "network"
    case .unhealthy, .cleanup: return "exclamationmark.triangle.fill"
    default: return "network"
    }
  }
}
