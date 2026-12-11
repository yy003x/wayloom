import Foundation

private func isWebsiteURL(_ url: URL) -> Bool {
  ["http", "https"].contains(url.scheme?.lowercased()) && url.host?.isEmpty == false
    && url.user == nil && url.password == nil
}

private func normalizeHost(_ value: String) -> String {
  let host = value.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "[]."))
  return host.hasPrefix("::ffff:") ? String(host.dropFirst(7)) : host
}

private struct WebsiteLatency: Decodable {
  struct Transfer: Decodable {
    let status: Int
    let localIP: String?
    let localPort: Int?
    let remoteIP: String?
    let remotePort: Int?
    enum CodingKeys: String, CodingKey {
      case status, localIP = "local_ip", localPort = "local_port", remoteIP = "remote_ip", remotePort = "remote_port"
    }
  }
  let delayMS: Int
  let reused: Bool
  let transfer: Transfer
  enum CodingKeys: String, CodingKey { case delayMS = "delay_ms", reused, transfer }
}

private actor WebsiteRoutes {
  struct Table: Decodable {
    struct Entry: Decodable, Hashable {
      struct Metadata: Decodable, Hashable {
        let type, network, sourceIP, sourcePort, destinationIP, destinationPort, host: String
      }
      let metadata: Metadata
      let chains: [String]
    }
    let connections: [Entry]?
  }

  private let inlet: WebsiteHealthPlan.Inlet
  private let hosts: Set<String>
  private var observed: [String: Set<Table.Entry>] = [:]
  private(set) var readError: String?

  init(_ inlet: WebsiteHealthPlan.Inlet, targets: [WebsiteHealthPlan.Target]) {
    self.inlet = inlet
    hosts = Set(targets.compactMap { URL(string: $0.address)?.host.map(normalizeHost) })
  }

  func capture() async {
    do {
      let cli = Bundle.main.executableURL!.deletingLastPathComponent().appendingPathComponent("wayloom")
      let data = Data(try await runTool(cli, ["connections"], timeout: .seconds(2)).utf8)
      let table = try JSONDecoder().decode(Table.self, from: data)
      for entry in table.connections ?? [] where !entry.chains.isEmpty {
        let meta = entry.metadata
        guard meta.network == "tcp", meta.type.split(separator: "/").last == (inlet == .tun ? "tun" : "mixed"),
          meta.host.isEmpty || hosts.contains(normalizeHost(meta.host)) || hosts.contains(normalizeHost(meta.destinationIP))
        else { continue }
        observed[meta.sourcePort, default: []].insert(entry)
      }
      readError = nil
    } catch {
      readError = error.localizedDescription
    }
  }

  // 仅核对这次 HEAD 请求的套接字；同一域名可能同时有其他应用访问。
  func chain(for transfer: WebsiteLatency.Transfer, host: String, port: Int) -> [String]? {
    guard let source = transfer.localIP, let sourcePort = transfer.localPort,
      let entries = observed[String(sourcePort)] else { return nil }
    if inlet == .tun, let peerPort = transfer.remotePort, peerPort != port { return nil }
    let peer = transfer.remoteIP.map(normalizeHost)
    let matches = entries.filter { entry in
      let meta = entry.metadata
      let ip = normalizeHost(meta.destinationIP)
      return normalizeHost(meta.sourceIP) == normalizeHost(source) && Int(meta.destinationPort) == port
        && (normalizeHost(meta.host) == host || ip == host || (inlet == .tun && meta.host.isEmpty && ip == peer))
    }
    let chains = Set(matches.map(\.chains))
    return chains.count == 1 ? chains.first : nil
  }
}

private extension WebsiteHealthResult {
  static func measure(_ target: WebsiteHealthPlan.Target, plan: WebsiteHealthPlan,
                      inlet: WebsiteHealthPlan.Inlet, routes: WebsiteRoutes) async -> Self {
    guard let url = URL(string: target.address, encodingInvalidCharacters: false), isWebsiteURL(url),
      let hostname = url.host else {
      return Self(state: .failed, summary: "测量失败", routes: [], detail: "需要不含凭据的 HTTP(S) 地址")
    }
    let transport: String
    if target.id == "public" {
      transport = "direct"
    } else {
      switch inlet {
      case .tun: transport = "tun"
      case .mixed(let port): transport = String(port)
      }
    }
    do {
      let cli = Bundle.main.executableURL!.deletingLastPathComponent().appendingPathComponent("wayloom")
      let data = try await runTool(cli, ["website-latency", transport], target.address,
        timeout: .seconds(14), outputLimit: 4096, cancellable: true)
      let sample = try JSONDecoder().decode(WebsiteLatency.self, from: Data(data.utf8))
      let host = normalizeHost(hostname)
      let port = url.port ?? (url.scheme?.lowercased() == "https" ? 443 : 80)
      // 本机直连由绑定物理网卡的独立内核发起；其套接字不会出现在活动内核的连接表。
      let chain = target.id == "public" ? ["direct"] : await routes.chain(for: sample.transfer, host: host, port: port)
      let code = sample.transfer.status
      let summary = ["\(sample.delayMS) ms", sample.reused ? nil : "含建连", "HTTP \(code)"]
        .compactMap { $0 }.joined(separator: " · ")
      let detail: String?
      if code >= 400 {
        detail = switch code {
        case 401: "网站需要登录"
        case 403: "网站拒绝访问"
        case 404: "网站上没有这个页面"
        case 405: "网站不支持 HEAD 请求"
        case 500..<600: "网站服务器返回错误"
        default: HTTPURLResponse.localizedString(forStatusCode: code)
        }
      } else if chain == nil {
        detail = await routes.readError.map { "无法核实出口：\($0)" } ?? "已收到网站响应，出口未核实"
      } else if target.id == "company", plan.mode == "rule", !plan.corplink.isEmpty,
                !plan.corplink.contains(chain?.first ?? "") {
        detail = "公司网址未走飞连"
      } else {
        detail = nil
      }
      return Self(state: detail == nil ? .passed : .warning, summary: summary,
                  routes: [Route(host: host, chain: chain)], detail: detail)
    } catch {
      return Self(state: .failed, summary: "测量失败", routes: [], detail: error.localizedDescription)
    }
  }
}

@main private enum WebsiteHealthProbe {
  static func main() async throws {
    var input = Data()
    while let chunk = try FileHandle.standardInput.read(upToCount: 65_536), !chunk.isEmpty {
      input.append(chunk)
      guard input.count <= 1_048_576 else { throw URLError(.dataLengthExceedsMaximum) }
    }
    let plan = try JSONDecoder().decode(WebsiteHealthPlan.self, from: input)
    guard let inlet = plan.inlet, (1...4).contains(plan.targets.count) else { throw URLError(.badURL) }
    let routes = WebsiteRoutes(inlet, targets: plan.targets)
    let sampling = Task {
      while !Task.isCancelled {
        await routes.capture()
        try? await Task.sleep(for: .milliseconds(60))
      }
    }
    defer { sampling.cancel() }
    try await withThrowingTaskGroup(of: WebsiteHealthReport.self) { group in
      for target in plan.targets {
        group.addTask {
          WebsiteHealthReport(id: target.id,
            result: await WebsiteHealthResult.measure(target, plan: plan, inlet: inlet, routes: routes))
        }
      }
      for try await report in group {
        var line = try JSONEncoder().encode(report)
        line.append(0x0a)
        try FileHandle.standardOutput.write(contentsOf: line)
      }
    }
  }
}
