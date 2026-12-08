import Foundation

@main struct UpdateTests {
  static func main() async throws {
    let deadline = DispatchWorkItem { preconditionFailure("更新回归测试超时") }
    DispatchQueue.global().asyncAfter(deadline: .now() + 30, execute: deadline)
    defer { deadline.cancel() }
    let json = #"""
      {"tag_name":"v1.10.0","draft":false,"prerelease":false,"assets":[
        {"name":"wayloom-arm64-local.dmg","browser_download_url":"https://github.com/yy003x/wayloom/releases/download/v1.10.0/wayloom-arm64-local.dmg"},
        {"name":"wayloom-arm64.dmg","browser_download_url":"https://github.com/yy003x/wayloom/releases/download/v1.10.0/wayloom-arm64.dmg"}]}
      """#
    let stable = try JSONDecoder().decode(GitHubRelease.self, from: Data(json.utf8))
    precondition(stable.isNewer(than: [1, 9, 9]) == true)
    precondition(stable.isNewer(than: [1, 10, 0]) == false)
    precondition(stable.isNewer(than: [2, 0, 0]) == false)
    precondition(stable.download?.lastPathComponent == "wayloom-arm64.dmg")
    for tag in ["v1.0", "v1.0.1-beta.1", "v1.0.-1", "1.00.1"] {
      precondition(GitHubRelease.version(tag) == nil)
    }
    for (draft, preview) in [(true, false), (false, true)] {
      let release = GitHubRelease(tag_name: "v2.0.0", draft: draft, prerelease: preview, assets: [])
      precondition(release.isNewer(than: [1, 0, 0]) == nil)
    }
    let missing = GitHubRelease(tag_name: stable.tag_name, draft: false, prerelease: false,
                                assets: [stable.assets[0]])
    precondition(missing.download == nil)
    for state in [TUNServiceStatus.missing, .ready, .loading, .unavailable, .incompatible] {
      precondition(!state.shouldUpdateOnLaunch(build: "new", lastAttempt: nil))
    }
    for state in [TUNServiceStatus.update, .reload] {
      precondition(state.shouldUpdateOnLaunch(build: "new", lastAttempt: "old"))
      precondition(!state.shouldUpdateOnLaunch(build: "new", lastAttempt: "new"))
      precondition(state.recoveryAction != nil)
    }
    precondition(TUNServiceStatus.ready.recoveryAction == nil && TUNServiceStatus.missing.recoveryAction == nil)
    try await withThrowingTaskGroup(of: Void.self) { tasks in
      for _ in 0..<32 {
        tasks.addTask { _ = try await runTool(URL(fileURLWithPath: "/usr/bin/true"), []) }
      }
      try await tasks.waitForAll()
    }
    let payload = String(repeating: "Wayloom", count: 30_000)
    let echoed = try await runTool(URL(fileURLWithPath: "/usr/bin/tee"), ["/dev/stderr"], payload)
    precondition(echoed == payload)
    do {
      _ = try await runTool(URL(fileURLWithPath: "/bin/sh"), ["-c", "printf output; printf diagnostic >&2; exit 23"])
      preconditionFailure("命令失败应返回退出码")
    } catch let error as NSError {
      precondition(error.code == 23 && error.localizedDescription == "output\ndiagnostic")
    }
    do {
      _ = try await runTool(URL(fileURLWithPath: "/bin/sleep"), ["10"], timeout: .milliseconds(100))
      preconditionFailure("超时进程应退出")
    } catch let error as NSError {
      precondition(error.code == SIGTERM)
    }
    print("通过 GitHub 更新检测、TUN 同步决策和子进程退出回归。")
  }
}
