import Foundation

@main struct ExitIPChecks {
  static func main() {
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
