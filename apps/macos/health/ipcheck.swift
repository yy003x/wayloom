import Foundation
import Network

enum ExitIPProbe {
  static let maxBytes = 4096

  static func address(in data: Data) -> String? {
    guard data.count <= maxBytes, let text = String(data: data, encoding: .utf8) else { return nil }
    let fields = text.split(whereSeparator: \.isNewline)
    let addresses = fields.filter { $0.hasPrefix("ip=") }
    guard fields.contains(Substring("h=\(WebsiteHealthPlan.Target.exitHost)")),
          addresses.count == 1, let line = addresses.first else { return nil }
    let ip = String(line.dropFirst(3))
    guard !ip.contains("%"), IPv4Address(ip) != nil || IPv6Address(ip) != nil else { return nil }
    return ip
  }

  static func direct(on interface: String, kernel: URL) async -> WebsiteHealthResult {
    guard interface != "lo0", !interface.hasPrefix("utun"), if_nametoindex(interface) != 0 else {
      return WebsiteHealthResult(state: .failed, summary: "查询失败", routes: [], detail: "物理网卡已断开")
    }
    do {
      // 在独立内核内绑定物理网卡。固定探测服务的双栈地址跳过 Fake-IP，TLS 仍校验域名。
      let config: [String: Any] = [
        "log": ["disabled": true],
        "dns": ["servers": [["type": "hosts", "tag": "echo",
          "predefined": [WebsiteHealthPlan.Target.exitHost: ["1.1.1.1", "2606:4700:4700::1111"]]]]],
        "route": ["default_domain_resolver": "echo"],
        "outbounds": [["type": "direct", "tag": "direct", "bind_interface": interface]],
      ]
      let input = try JSONSerialization.data(withJSONObject: config)
      let trace = try await runTool(kernel, ["tools", "fetch", "--disable-color", "-c", "/dev/stdin",
        "--outbound", "direct", WebsiteHealthPlan.Target.exitIP.address], String(decoding: input, as: UTF8.self),
        timeout: .seconds(10), outputLimit: maxBytes, cancellable: true)
      guard let ip = address(in: Data(trace.utf8)) else {
        return WebsiteHealthResult(state: .failed, summary: "查询失败", routes: [], detail: "探测服务未返回有效的出口 IP")
      }
      return WebsiteHealthResult(state: .passed, summary: "已取得公网 IP", routes: [], detail: nil, publicIP: ip)
    } catch {
      let message = error.localizedDescription
      return WebsiteHealthResult(state: .failed, summary: "查询失败", routes: [],
                                 detail: message.isEmpty ? "在 10 秒内未取得出口 IP" : message)
    }
  }
}
