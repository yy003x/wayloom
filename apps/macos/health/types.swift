import Foundation

struct WebsiteHealthPlan: Codable, Equatable {
  struct Target: Codable, Identifiable, Equatable {
    let id: String
    let title: String
    let address: String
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
}

struct WebsiteHealthReport: Codable {
  let id: String
  let result: WebsiteHealthResult
}
