import SwiftUI
import SystemConfiguration
import notify

private struct PhysicalNetwork: Equatable {
  let interface: String
  let name: String
  let service: String
  let router: String
  let addresses: [String]

  static func current() -> Self? {
    guard let store = SCDynamicStoreCreate(nil, "Wayloom 出口 IP" as CFString, nil, nil) else { return nil }
    func fields(_ key: String) -> [String: Any] {
      SCDynamicStoreCopyValue(store, key as CFString) as? [String: Any] ?? [:]
    }
    for family in ["IPv4", "IPv6"] {
      let global = fields("State:/Network/Global/\(family)")
      guard let interface = global["PrimaryInterface"] as? String, !interface.hasPrefix("utun"),
            interface != "lo0", let id = global["PrimaryService"] as? String else { continue }
      let service = fields("State:/Network/Service/\(id)/\(family)")
      guard let router = (global["Router"] ?? service["Router"]) as? String, !router.isEmpty,
            let addresses = service["Addresses"] as? [String], !addresses.isEmpty else { continue }
      let name = fields("Setup:/Network/Service/\(id)")["UserDefinedName"] as? String ?? interface
      return PhysicalNetwork(interface: interface, name: name, service: id, router: router, addresses: addresses.sorted())
    }
    return nil
  }
}

private struct ExitIPSelections: Decodable, Equatable {
  struct Selection: Decodable, Equatable {
    let target: String
    let chain: [String]
    let error: String?
  }

  let revision: UInt64
  let selections: [Selection]
  let requiresUpdate: Bool?

  static let cli = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/wayloom")

  static func read() async throws -> Self {
    let data = try await runTool(cli, ["exit-ip-selections"], timeout: .seconds(6), cancellable: true)
    return try JSONDecoder().decode(Self.self, from: Data(data.utf8))
  }
}

private struct SelectedExitIPRow: View {
  let selection: ExitIPSelections.Selection
  let revision: UInt64
  let network: PhysicalNetwork?
  @ObservedObject var model: Model
  let update: (ExitIPSelections) -> Void

  private struct Query: Equatable {
    let selection: ExitIPSelections.Selection
    let revision: UInt64
    let network: PhysicalNetwork?
    let refresh: Int
  }

  @State private var refresh = 0
  @State private var sample: (query: Query, ip: String?, error: String?, date: Date)?

  var body: some View {
    let query = Query(selection: selection, revision: revision, network: network, refresh: refresh)
    let result = sample?.query == query ? sample : nil
    let running = refresh > 0 && result == nil && selection.error == nil
    let issue = selection.error ?? result?.error
    let chain = selection.chain.isEmpty ? [selection.target] : selection.chain
    VStack(alignment: .leading, spacing: 3) {
      HStack(alignment: .firstTextBaseline) {
        Text("所选节点").font(.callout)
        Spacer(minLength: 4)
        Text(result?.ip ?? (issue != nil ? "查询失败" : running ? "查询中…" : "待查询"))
          .font(.callout.monospacedDigit()).textSelection(.enabled)
        Button(result == nil ? "查询" : "刷新") { refresh += 1 }
          .buttonStyle(.link).disabled(selection.chain.isEmpty || running || model.busy)
          .accessibilityLabel("查询所选节点出口 IP")
      }
      let names = chain.map(model.displayName).joined(separator: " → ")
      Text([names, result?.date.formatted(date: .omitted, time: .standard)].compactMap { $0 }.joined(separator: " · "))
        .font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
      if let issue { Text(issue).font(.caption).foregroundStyle(Brand.rose) }
    }
    .task(id: query) {
      guard refresh > 0, let node = selection.chain.last else { return }
      do {
        let trace = try await runTool(ExitIPSelections.cli, ["exit-ip-trace", selection.target, node, String(revision)],
                                      timeout: .seconds(12), outputLimit: ExitIPProbe.maxBytes, cancellable: true)
        guard let ip = ExitIPProbe.address(in: Data(trace.utf8)) else {
          throw NSError(domain: "wayloom", code: 1, userInfo: [NSLocalizedDescriptionKey: "探测服务未返回有效的出口 IP"])
        }
        // 自动测速组也可能在 HTTPS 请求期间换节点，只展示仍属于当前选择的结果。
        let current = try await ExitIPSelections.read()
        try Task.checkCancellation()
        guard current.revision == revision, current.selections.contains(selection) else { update(current); return }
        sample = (query, ip, nil, .now)
      } catch {
        guard !Task.isCancelled else { return }
        let detail = error.localizedDescription
        sample = (query, nil, detail.isEmpty ? "在 12 秒内未取得节点出口 IP" : detail, .now)
      }
    }
  }
}

struct ExitIPView: View {
  private struct PollContext: Equatable {
    let profile: String?
    let tun: Bool?
    let helper: TUNServiceStatus
  }
  @ObservedObject var m: Model
  @StateObject private var direct = WebsiteHealthTests()
  @State private var live: ExitIPSelections?
  @State private var readError: String?
  @State private var group = ""
  @State private var network: PhysicalNetwork?
  @State private var notification: Int32?

  var body: some View {
    let directPlan = WebsiteHealthPlan(targets: [.exitIP], inlet: nil, mode: nil, corplink: [],
                                      directInterface: network?.interface)
    let selection = live?.selections.first { $0.target == group } ?? live?.selections.first
    VStack(alignment: .leading, spacing: 8) {
      HStack {
        Text("出口 IP").font(.callout.weight(.semibold))
        Spacer()
        if let network {
          Text(network.name == network.interface ? network.interface : "\(network.name) · \(network.interface)")
            .font(.caption).foregroundStyle(.secondary)
        }
      }
      if m.isRunning, let live, let selection {
        if live.selections.count > 1 {
          Picker("查看出口", selection: Binding(get: { selection.target }, set: { group = $0 })) {
            ForEach(live.selections, id: \.target) { Text(m.displayName($0.target)).tag($0.target) }
          }.pickerStyle(.menu)
        }
        SelectedExitIPRow(selection: selection, revision: live.revision, network: network, model: m) { self.live = $0 }
      } else {
        Text(m.isRunning ? readError ?? "正在读取所选节点…" : "代理运行后可查询所选节点出口")
          .font(.caption).foregroundStyle(readError == nil ? Color.secondary : Brand.rose)
      }
      if selection?.chain.last != "direct" || !m.isRunning {
        row("本机直连", plan: directPlan, tests: direct, unavailable: "等待物理网络")
      }
    }
    .task(id: PollContext(profile: m.isRunning ? m.profile : nil, tun: m.service.tun, helper: m.helperState)) {
      live = nil
      readError = nil
      guard m.isRunning else { return }
      while !Task.isCancelled {
        do {
          let current = try await ExitIPSelections.read()
          try Task.checkCancellation()
          if current.requiresUpdate == true {
            live = nil
            readError = "请在「设置」更新运行中的 TUN 后台后查询节点出口"
            return
          }
          if live != current { live = current }
          readError = nil
        } catch {
          guard !Task.isCancelled else { return }
          live = nil
          readError = error.localizedDescription
        }
        try? await Task.sleep(for: .seconds(5))
      }
    }
    .onAppear {
      var token: Int32 = 0
      if notification == nil,
         notify_register_dispatch("com.apple.system.config.network_change", &token, .main, { delivered in
           if delivered == notification { refreshNetwork(invalidate: true) }
         }) == NOTIFY_STATUS_OK {
        notification = token
      }
      refreshNetwork()
    }
    .onReceive(m.$service) { _ in
      if notification == nil { refreshNetwork() }
    }
    .onDisappear {
      if let notification { notify_cancel(notification) }
      notification = nil
      direct.reset()
    }
  }

  private func refreshNetwork(invalidate: Bool = false) {
    let next = PhysicalNetwork.current()
    if invalidate || next != network {
      direct.reset()
    }
    network = next
  }

  private func row(_ title: String, plan: WebsiteHealthPlan, tests: WebsiteHealthTests,
                   unavailable: String) -> some View {
    let enabled = plan.inlet != nil || plan.directInterface != nil
    let result = tests.results[WebsiteHealthPlan.Target.exitIP.id]
    let value: String
    if let ip = result?.publicIP {
      value = ip
    } else if tests.running {
      value = "查询中…"
    } else if result != nil {
      value = "查询失败"
    } else {
      value = enabled ? "待查询" : unavailable
    }
    return VStack(alignment: .leading, spacing: 2) {
      HStack(alignment: .firstTextBaseline) {
        Text(title).font(.callout)
        Spacer(minLength: 4)
        Text(value).font(.callout.monospacedDigit()).textSelection(.enabled)
        Button(result == nil ? "查询" : "刷新") { tests.start(plan) }
          .buttonStyle(.link).disabled(!enabled || tests.running || m.busy)
          .help("通过\(title)访问 Cloudflare，查询该次请求的公网 IP")
      }
      if let result {
        let route = result.routes.last?.chain?.reversed().map(m.displayName).joined(separator: " → ")
        if let date = tests.date {
          Text([route, date.formatted(date: .omitted, time: .standard)].compactMap { $0 }.joined(separator: " · "))
            .font(.caption).foregroundStyle(.secondary)
        }
        if let detail = result.detail {
          Text(detail).font(.caption).foregroundStyle(result.state == .failed ? Brand.rose : Brand.amber)
        }
      }
    }
  }
}
