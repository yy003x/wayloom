import Foundation

@main struct WebsiteSocketChecks {
  static func main() {
    let connection = WebsiteSocket(source: "127.0.0.1", peer: "192.0.2.7", sourcePort: 51730,
                                   peerPort: 443, udp: false, proxied: false)
    let otherPeer = WebsiteSocket(source: connection.source, peer: "192.0.2.8", sourcePort: connection.sourcePort,
                                  peerPort: 443, udp: false, proxied: false)
    let direct = ["direct"]
    var sockets = VerifiedWebsiteSockets()
    precondition(sockets.chain(for: connection, reused: false, observed: direct) == direct)
    precondition(sockets.chain(for: connection, reused: true, observed: nil) == direct)
    precondition(sockets.chain(for: otherPeer, reused: true, observed: nil) == nil)
    precondition(sockets.chain(for: nil, reused: true, observed: nil) == nil)
    precondition(sockets.chain(for: connection, reused: false, observed: nil) == nil)
    precondition(sockets.chain(for: connection, reused: true, observed: nil) == nil)

    for ip in ["203.0.113.21", "2001:db8::21"] {
      precondition(ExitIPProbe.address(in: Data("h=one.one.one.one\nip=\(ip)\r\ncolo=TEST\n".utf8)) == ip)
    }
    for invalid in ["<html>登录</html>", "h=other.example\nip=1.1.1.1", "h=one.one.one.one\nip=proxy.example",
                    "h=one.one.one.one\nip=1.1.1.1\nip=8.8.8.8",
                    "h=one.one.one.one\nip=1.1.1.1\n" + String(repeating: "x", count: ExitIPProbe.maxBytes)] {
      precondition(ExitIPProbe.address(in: Data(invalid.utf8)) == nil)
    }
  }
}
