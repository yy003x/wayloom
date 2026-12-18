enum TUNServiceStatus: String, Decodable {
  case missing, ready, update, reload, loading, unavailable

  var title: String {
    switch self {
    case .missing: "首次开启 TUN 时安装"
    case .ready: "已就绪"
    case .update: "服务待更新"
    case .reload: "运行中的 TUN 待更新"
    case .loading: "读取中"
    case .unavailable: "无法读取"
    }
  }

  var installed: Bool {
    switch self {
    case .ready, .update, .reload: true
    default: false
    }
  }

  var recoveryAction: String? {
    switch self {
    case .update, .reload: "更新 TUN 服务…"
    case .unavailable: "修复 TUN 服务…"
    default: nil
    }
  }
}
