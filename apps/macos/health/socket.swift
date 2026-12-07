struct WebsiteSocket: Hashable {
  let source, peer: String
  let sourcePort, peerPort: Int
  let udp, proxied: Bool
}

struct VerifiedWebsiteSockets {
  private var confirmed: [WebsiteSocket: [String]] = [:]

  mutating func chain(for socket: WebsiteSocket?, reused: Bool, observed: [String]?) -> [String]? {
    guard let socket else { return observed }
    // HTTP/2 可以跨域名复用同一套接字。新连接即使占用旧端口，也必须重新核实。
    let chain = observed ?? (reused ? confirmed[socket] : nil)
    confirmed[socket] = chain
    return chain
  }
}
