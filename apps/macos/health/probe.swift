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

  init(_ sample: WebsiteLatency, url: URL, proxied: Bool) {
    host = normalizeHost(url.host ?? "")
    port = url.port ?? (url.scheme?.lowercased() == "https" ? 443 : 80)
    source = normalizeHost(sample.transfer.localIP ?? "")
    sourcePort = sample.transfer.localPort
    peer = normalizeHost(sample.transfer.remoteIP ?? "")
    peerPort = sample.transfer.remotePort
    reused = sample.reused
    self.proxied = proxied
    udp = false
    status = sample.transfer.status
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

  func capture() async {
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
  var hops: [WebsiteHop] = []
  var error: String?
  var body = Data()
  var reused: Bool?

  static func latency(_ target: WebsiteHealthPlan.Target, through inlet: WebsiteHealthPlan.Inlet) async -> Self {
    guard let url = URL(string: target.address, encodingInvalidCharacters: false), isWebsiteURL(url) else {
      return Self(error: "需要不含凭据的 HTTP(S) 地址")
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
      return Self(code: sample.transfer.status, elapsed: sample.delayMS,
        hops: [WebsiteHop(sample, url: url, proxied: inlet != .tun)], reused: sample.reused)
    } catch {
      return Self(error: error.localizedDescription)
    }
  }
}

// 出口 IP 查询需要读取受限大小的正文，独立于只读取响应头的延迟测量。
private final class ExitIPRequest: NSObject, URLSessionDataDelegate, @unchecked Sendable {
  let routes: WebsiteRoutes
  let result: AsyncStream<WebsiteResponse>.Continuation
  private let started = ContinuousClock.now
  private var response = WebsiteResponse()

  init(_ routes: WebsiteRoutes, _ result: AsyncStream<WebsiteResponse>.Continuation) {
    self.routes = routes
    self.result = result
  }

  static func get(through inlet: WebsiteHealthPlan.Inlet, routes: WebsiteRoutes) async -> WebsiteResponse {
    let url = URL(string: WebsiteHealthPlan.Target.exitIP.address)!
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
    let delegate = ExitIPRequest(routes, sink)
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
    response.error = "出口 IP 服务返回重定向"
    completionHandler(nil)
  }

  func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive headers: URLResponse,
                  completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
    response.code = (headers as? HTTPURLResponse)?.statusCode
    response.elapsed = milliseconds()
    let disposition: URLSession.ResponseDisposition = response.code == 200 ? .allow : .cancel
    Task {
      await routes.captureAfterHeaders(host: headers.url?.host)
      completionHandler(disposition)
    }
  }

  func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
    guard data.count <= ExitIPProbe.maxBytes - response.body.count else {
      response.error = "出口 IP 服务响应过大"
      dataTask.cancel()
      return
    }
    response.body.append(data)
  }

  func urlSession(_ session: URLSession, task: URLSessionTask, didFinishCollecting metrics: URLSessionTaskMetrics) {
    response.hops = metrics.transactionMetrics.compactMap(WebsiteHop.init)
  }

  func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
    if let error, response.error == nil, response.code == nil || response.code == 200 {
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
    let http = target == .exitIP
      ? await ExitIPRequest.get(through: inlet, routes: routes)
      : await WebsiteResponse.latency(target, through: inlet)
    var path: [Route] = []
    var confirmed = VerifiedWebsiteSockets()
    // 成功时核对实际返回 HTTP 的各跳，连接失败时也尽量保留已经观察到的路径。
    let hops = http.error == nil ? http.hops.filter { $0.status != nil } : http.hops
    for hop in hops {
      // 本机直连的拨号器只包含绑定物理网卡的 direct 出口，连接不会进入活动内核的连接表。
      let chain = target.id == "public" ? ["direct"] :
        confirmed.chain(for: hop.socket, reused: hop.reused, observed: await routes.chain(for: hop))
      let route = Route(host: hop.host, chain: chain)
      if path.last != route { path.append(route) }
    }
    let httpText = [http.elapsed > 0 ? "\(http.elapsed) ms" : nil, http.reused == false ? "含建连" : nil,
                    http.code.map { "HTTP \($0)" }]
      .compactMap { $0 }.joined(separator: " · ")
    let state: State
    var detail: String?
    let ip = target == .exitIP && http.code == 200 && http.error == nil ? ExitIPProbe.address(in: http.body) : nil
    if let error = http.error {
      state = .failed
      detail = error
    } else if let code = http.code, code >= 400 || (http.reused == nil && !(200..<300).contains(code)) {
      state = http.reused == nil ? .failed : .warning
      detail = switch code {
      case 401: "网站需要登录"
      case 403: "网站拒绝访问"
      case 404: "网站上没有这个页面"
      case 405: "网站不支持 HEAD 请求"
      case 500..<600: "网站服务器返回错误"
      default: HTTPURLResponse.localizedString(forStatusCode: code)
      }
    } else if http.code == nil {
      state = .failed
      detail = "网站未返回 HTTP 响应"
    } else if target == .exitIP && ip == nil {
      state = .failed
      detail = "探测服务未返回有效的出口 IP"
    } else if path.isEmpty || path.contains(where: { $0.chain == nil }) {
      state = .warning
      detail = await routes.readError.map { "无法核实出口：\($0)" } ?? "已收到网站响应，出口未核实"
    } else if target.id == "company" && plan.mode == "rule" && !plan.corplink.isEmpty
                && !plan.corplink.contains(path.first?.chain?.first ?? "") {
      state = .warning
      detail = "公司网址未走飞连"
    } else {
      state = .passed
    }
    return Self(state: state, summary: httpText.isEmpty ? "测量失败" : httpText, routes: path, detail: detail, publicIP: ip)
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
