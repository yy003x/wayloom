import CFNetwork
import Foundation
import Network

private func isWebsiteURL(_ url: URL) -> Bool {
  ["http", "https"].contains(url.scheme?.lowercased()) && url.host?.isEmpty == false
    && url.user == nil && url.password == nil
}

private func normalizeHost(_ value: String) -> String {
  let host = value.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "[]."))
  return host.hasPrefix("::ffff:") ? String(host.dropFirst(7)) : host
}

// 只用这次 HTTP 事务的套接字核对出口，避免误用其他应用恰好访问同一域名的连接。
private struct WebsiteHop {
  let host: String
  let port: Int
  let source: String
  let sourcePort: Int?
  let peer: String
  let peerPort: Int?
  let reused: Bool
  let proxied: Bool
  let udp: Bool
  let status: Int?

  var socket: WebsiteSocket? {
    guard let sourcePort, let peerPort, !source.isEmpty, !peer.isEmpty else { return nil }
    return WebsiteSocket(source: source, peer: peer, sourcePort: sourcePort, peerPort: peerPort,
                         udp: udp, proxied: proxied)
  }

  init?(_ metric: URLSessionTaskTransactionMetrics) {
    guard let url = metric.request.url, let host = url.host else { return nil }
    self.host = normalizeHost(host)
    port = url.port ?? (url.scheme?.lowercased() == "https" ? 443 : 80)
    source = normalizeHost(metric.localAddress ?? "")
    sourcePort = metric.localPort
    peer = normalizeHost(metric.remoteAddress ?? "")
    peerPort = metric.remotePort
    reused = metric.isReusedConnection
    proxied = metric.isProxyConnection
    udp = metric.networkProtocolName?.hasPrefix("h3") == true
    status = (metric.response as? HTTPURLResponse)?.statusCode
  }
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
  private var hosts: Set<String>
  private var observed: [String: Set<Table.Entry>] = [:]
  private var pending: Task<Void, Never>?
  private(set) var readError: String?

  init(_ inlet: WebsiteHealthPlan.Inlet, targets: [WebsiteHealthPlan.Target]) {
    self.inlet = inlet
    hosts = Set(targets.compactMap { URL(string: $0.address)?.host.map(normalizeHost) })
  }

  func capture(redirectHost: String? = nil) async {
    if let redirectHost { hosts.insert(normalizeHost(redirectHost)) }
    if let pending {
      await pending.value
      return
    }
    let read = Task {
      do {
        let cli = Bundle.main.executableURL!.deletingLastPathComponent().appendingPathComponent("wayloom")
        let data = Data(try await runTool(cli, ["connections"], timeout: .seconds(2)).utf8)
        let table = try JSONDecoder().decode(Table.self, from: data)
        for entry in table.connections ?? [] where !entry.chains.isEmpty {
          let meta = entry.metadata
          guard ["tcp", "udp"].contains(meta.network) else { continue }
          // 内核格式为 type/tag，例如 tun/tun、mixed/mixed。
          let tag = meta.type.split(separator: "/").last
          guard tag == (inlet == .tun ? "tun" : "mixed") else { continue }
          guard meta.host.isEmpty || hosts.contains(normalizeHost(meta.host))
                  || hosts.contains(normalizeHost(meta.destinationIP)) else { continue }
          observed[meta.sourcePort, default: []].insert(entry)
        }
        readError = nil
      } catch {
        readError = error.localizedDescription
      }
      pending = nil
    }
    pending = read
    await read.value
  }

  func captureAfterHeaders(host: String?) async {
    if let host { hosts.insert(normalizeHost(host)) }
    // 收到响应前启动的读取可能还没见到最后一跳，保持套接字到下一份连接表返回。
    if let pending { await pending.value }
    await capture()
  }

  func chain(for hop: WebsiteHop) -> [String]? {
    guard hop.proxied == (inlet != .tun), !hop.source.isEmpty, let port = hop.sourcePort,
      let entries = observed[String(port)]
    else { return nil }
    let matches = entries.filter { entry in
      let meta = entry.metadata
      let host = normalizeHost(meta.host)
      let ip = normalizeHost(meta.destinationIP)
      return normalizeHost(meta.sourceIP) == hop.source && Int(meta.destinationPort) == hop.port
        && meta.network == (hop.udp ? "udp" : "tcp")
        && (host == hop.host || ip == hop.host
          || (inlet == .tun && host.isEmpty && !hop.peer.isEmpty && ip == hop.peer))
    }
    let chains = Set(matches.map(\.chains))
    return chains.count == 1 ? chains.first : nil
  }
}

private struct WebsiteResponse {
  var code: Int?
  var elapsed = 0
  var redirects = 0
  var hops: [WebsiteHop] = []
  var error: String?
}

// 每个网址的内存 Cookie 仅在本次跳转链中有效。最终响应头足以判断能否访问网站。
private final class WebsiteRequest: NSObject, URLSessionDataDelegate, @unchecked Sendable {
  let routes: WebsiteRoutes
  let result: AsyncStream<WebsiteResponse>.Continuation
  private let started = ContinuousClock.now
  private var response = WebsiteResponse()

  init(_ routes: WebsiteRoutes, _ result: AsyncStream<WebsiteResponse>.Continuation) {
    self.routes = routes
    self.result = result
  }

  static func get(_ address: String, through inlet: WebsiteHealthPlan.Inlet, routes: WebsiteRoutes) async -> WebsiteResponse {
    guard let url = URL(string: address, encodingInvalidCharacters: false), isWebsiteURL(url) else {
      return WebsiteResponse(error: "需要不含凭据的 HTTP(S) 地址")
    }
    let config = URLSessionConfiguration.ephemeral
    config.urlCache = nil
    config.urlCredentialStorage = nil
    config.tlsMinimumSupportedProtocolVersion = .TLSv12
    config.requestCachePolicy = .reloadIgnoringLocalCacheData
    config.timeoutIntervalForRequest = 10
    config.timeoutIntervalForResource = 15
    switch inlet {
    case .tun:
      config.connectionProxyDictionary = [
        kCFNetworkProxiesHTTPEnable as String: 0, kCFNetworkProxiesHTTPSEnable as String: 0,
        kCFNetworkProxiesSOCKSEnable as String: 0, kCFNetworkProxiesProxyAutoConfigEnable as String: 0,
        kCFNetworkProxiesProxyAutoDiscoveryEnable as String: 0,
      ]
    case .mixed(let port):
      let endpoint = NWEndpoint.hostPort(host: "127.0.0.1", port: NWEndpoint.Port(rawValue: port)!)
      config.proxyConfigurations = [ProxyConfiguration(socksv5Proxy: endpoint)]
    }
    let (stream, sink) = AsyncStream.makeStream(of: WebsiteResponse.self)
    let delegate = WebsiteRequest(routes, sink)
    let session = URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
    defer { session.invalidateAndCancel() }
    let task = session.dataTask(with: url)
    return await withTaskCancellationHandler {
      task.resume()
      var iterator = stream.makeAsyncIterator()
      return await iterator.next() ?? WebsiteResponse(error: "测试已取消")
    } onCancel: { task.cancel() }
  }

  func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection redirect: HTTPURLResponse,
                  newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
    guard let url = request.url, isWebsiteURL(url), response.redirects < 5 else {
      response.error = "跳转地址无效或超过 5 次跳转"
      completionHandler(nil)
      return
    }
    response.redirects += 1
    Task { await routes.capture(redirectHost: url.host) }
    completionHandler(request)
  }

  func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive headers: URLResponse,
                  completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
    response.code = (headers as? HTTPURLResponse)?.statusCode
    response.elapsed = milliseconds()
    Task {
      await routes.captureAfterHeaders(host: headers.url?.host)
      completionHandler(.cancel)
    }
  }

  func urlSession(_ session: URLSession, task: URLSessionTask, didFinishCollecting metrics: URLSessionTaskMetrics) {
    response.hops = metrics.transactionMetrics.compactMap(WebsiteHop.init)
  }

  func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
    if let error, response.code == nil {
      response.error = switch (error as? URLError)?.code {
      case .timedOut: "等待网站响应超时"
      case .cannotFindHost, .dnsLookupFailed: "无法解析网站域名"
      case .cannotConnectToHost: "无法连接目标服务器"
      case .notConnectedToInternet: "当前网络未连接"
      case .networkConnectionLost: "连接在请求途中断开"
      case .secureConnectionFailed, .serverCertificateUntrusted, .serverCertificateHasBadDate,
           .serverCertificateNotYetValid, .serverCertificateHasUnknownRoot: "TLS 连接或证书验证失败"
      default: error.localizedDescription
      }
    }
    if response.code == nil { response.elapsed = milliseconds() }
    result.yield(response)
    result.finish()
  }

  private func milliseconds() -> Int {
    let elapsed = started.duration(to: .now).components
    return max(1, Int(elapsed.seconds * 1_000 + elapsed.attoseconds / 1_000_000_000_000_000))
  }
}

private extension WebsiteHealthResult {
  static func measure(_ target: WebsiteHealthPlan.Target, plan: WebsiteHealthPlan,
                                  inlet: WebsiteHealthPlan.Inlet, routes: WebsiteRoutes) async -> Self {
    let http = await WebsiteRequest.get(target.address, through: inlet, routes: routes)
    var path: [Route] = []
    var confirmed = VerifiedWebsiteSockets()
    // 成功时核对实际返回 HTTP 的各跳，连接失败时也尽量保留已经观察到的路径。
    let hops = http.error == nil ? http.hops.filter { $0.status != nil } : http.hops
    for hop in hops {
      let chain = confirmed.chain(for: hop.socket, reused: hop.reused, observed: await routes.chain(for: hop))
      let route = Route(host: hop.host, chain: chain)
      if path.last != route { path.append(route) }
    }
    let httpText = [http.code.map { "HTTP \($0)" }, http.elapsed > 0 ? "\(http.elapsed) ms" : nil,
                    http.redirects > 0 ? "跳转 \(http.redirects) 次" : nil]
      .compactMap { $0 }.joined(separator: " · ")
    let state: State
    var detail: String?
    if let error = http.error {
      state = .failed
      detail = error
    } else if let code = http.code, !(200..<300).contains(code) {
      state = .failed
      detail = switch code {
      case 401: "网站需要登录"
      case 403: "网站拒绝访问"
      case 404: "网站上没有这个页面"
      case 500..<600: "网站服务器返回错误"
      default: HTTPURLResponse.localizedString(forStatusCode: code)
      }
    } else if http.code == nil {
      state = .failed
      detail = "网站未返回 HTTP 响应"
    } else if hops.count < http.redirects + 1 || path.isEmpty || path.contains(where: { $0.chain == nil }) {
      state = .warning
      detail = await routes.readError.map { "无法核实出口：\($0)" } ?? "已收到网站响应，出口未核实"
    } else if target.id == "company" && plan.mode == "rule" && !plan.corplink.isEmpty
                && !plan.corplink.contains(path.first?.chain?.first ?? "") {
      state = .warning
      detail = "公司网址未走飞连"
    } else {
      state = .passed
    }
    return Self(state: state, summary: httpText, routes: path, detail: detail)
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
        try? await Task.sleep(for: .milliseconds(150))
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
