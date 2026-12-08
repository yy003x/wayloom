import SwiftUI

enum TUNServiceStatus: String, Decodable {
  case missing, ready, update, reload, incompatible, loading, unavailable

  var title: String {
    switch self {
    case .missing: "首次开启 TUN 时安装"
    case .ready: "已就绪"
    case .update: "服务待更新"
    case .reload: "运行中的 TUN 待更新"
    case .incompatible: "服务协议不兼容，请检查 Wayloom 版本"
    case .loading: "读取中"
    case .unavailable: "无法读取"
    }
  }

  var installed: Bool {
    switch self {
    case .ready, .update, .reload, .incompatible: true
    default: false
    }
  }

  var recoveryAction: String? {
    switch self {
    case .update, .reload: "重试更新 TUN 服务"
    case .unavailable: "修复 TUN 服务…"
    default: nil
    }
  }

  func shouldUpdateOnLaunch(build: String, lastAttempt: String?) -> Bool {
    (self == .update || self == .reload) && build != lastAttempt
  }
}

struct GitHubRelease: Decodable {
  struct Asset: Decodable {
    let name: String
    let browser_download_url: URL
  }
  let tag_name: String
  let draft: Bool
  let prerelease: Bool
  let assets: [Asset]

  // 正式发布使用 v主.次.补丁。逐段比较可正确处理 v1.10.0 和 v1.9.9。
  static func version(_ text: String) -> [Int]? {
    let number = text.hasPrefix("v") ? text.dropFirst() : text[...]
    let fields = number.split(separator: ".", omittingEmptySubsequences: false)
    guard fields.count == 3 else { return nil }
    var result: [Int] = []
    for field in fields {
      guard let n = Int(field), n >= 0, String(n) == field else { return nil }
      result.append(n)
    }
    return result
  }

  var download: URL? {
    let name = "wayloom-arm64.dmg"
    let path = "/yy003x/wayloom/releases/download/\(tag_name)/\(name)"
    return assets.first {
      $0.name == name && $0.browser_download_url.absoluteString == "https://github.com" + path
    }?.browser_download_url
  }

  func isNewer(than current: [Int]) -> Bool? {
    guard !draft, !prerelease, let latest = Self.version(tag_name) else { return nil }
    return current.lexicographicallyPrecedes(latest)
  }
}

@MainActor final class UpdateChecker: NSObject, ObservableObject, NSApplicationDelegate {
  @Published private(set) var available: GitHubRelease?
  @Published private(set) var checking = false
  @Published private(set) var message = ""
  let installed = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String

  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

  func applicationDidFinishLaunching(_ notification: Notification) {
    Task {
      while !Task.isCancelled {
        await check()
        do { try await Task.sleep(for: .seconds(86_400)) } catch { return }
      }
    }
  }

  func check() async {
    guard !checking else { return }
    checking = true
    defer { checking = false }
    guard let installed, let current = GitHubRelease.version(installed) else {
      message = "无法识别当前 App 版本"
      return
    }
    let api = URL(string: "https://api.github.com/repos/yy003x/wayloom/releases/latest")!
    var request = URLRequest(url: api, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 15)
    request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
    request.setValue("wayloom/\(installed)", forHTTPHeaderField: "User-Agent")
    do {
      let configuration = URLSessionConfiguration.ephemeral
      configuration.urlCredentialStorage = nil
      let session = URLSession(configuration: configuration)
      defer { session.finishTasksAndInvalidate() }
      let (data, response) = try await session.data(for: request)
      guard let http = response as? HTTPURLResponse else { throw URLError(.badServerResponse) }
      switch http.statusCode {
      case 404:
        available = nil
        message = "GitHub 暂无正式发布"
      case 200:
        let release = try JSONDecoder().decode(GitHubRelease.self, from: data)
        guard let newer = release.isNewer(than: current) else {
          available = nil
          message = "GitHub 未返回可识别的正式版本"
          return
        }
        available = newer ? release : nil
        message = available == nil ? "当前已是最新版本" : "发现新版本 \(release.tag_name)"
      default:
        message = "检查更新失败（GitHub HTTP \(http.statusCode)）"
      }
    } catch {
      if !Task.isCancelled { message = "检查更新失败：\(error.localizedDescription)" }
    }
  }
}

struct UpdateControls: View {
  @ObservedObject var updates: UpdateChecker
  var body: some View {
    if !updates.message.isEmpty { Text(updates.message) }
    if let release = updates.available {
      if let download = release.download {
        Link("下载新版 \(release.tag_name)", destination: download)
      } else {
        Link("查看发布页", destination: URL(string: "https://github.com/yy003x/wayloom/releases/latest")!)
      }
    }
    Button(updates.checking ? "正在检查更新…" : "检查更新…") {
      Task { await updates.check() }
    }.disabled(updates.checking)
  }
}
