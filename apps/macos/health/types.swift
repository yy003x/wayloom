import Foundation

struct WebsiteHealthPlan: Codable, Equatable {
  struct Target: Codable, Identifiable, Equatable {
    let id: String
    let title: String
    let address: String

    static let exitHost = "one.one.one.one"
    static let exitIP = Self(id: "exit-ip", title: "出口 IP", address: "https://\(exitHost)/cdn-cgi/trace")
  }

  enum Inlet: Codable, Equatable {
    case tun
    case mixed(UInt16)

    var title: String {
      switch self {
      case .tun: "TUN"
      case .mixed(let port): "本地代理 \(port)"
      }
    }
  }

  let targets: [Target]
  let inlet: Inlet?
  let mode: String?
  let corplink: [String]
  var directInterface: String? = nil
}

struct WebsiteHealthResult: Codable {
  struct Route: Codable, Equatable {
    let host: String
    let chain: [String]?
  }
  enum State: String, Codable { case passed, warning, failed }
  let state: State
  let summary: String
  let routes: [Route]
  let detail: String?
  var publicIP: String? = nil
}

struct WebsiteHealthReport: Codable {
  let id: String
  let result: WebsiteHealthResult
}
