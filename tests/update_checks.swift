import Foundation

@main struct UpdateTests {
  static func main() async throws {
    let deadline = DispatchWorkItem { preconditionFailure("更新回归测试超时") }
    DispatchQueue.global().asyncAfter(deadline: .now() + 30, execute: deadline)
    defer { deadline.cancel() }
    let bytes = try Data(contentsOf: URL(fileURLWithPath: "packaging/macos/info.plist"))
    let info = try PropertyListSerialization.propertyList(from: bytes, options: [], format: nil) as! [String: Any]
    for key in ["SUVerifyUpdateBeforeExtraction", "SURequireSignedFeed", "SUEnableAutomaticChecks", "SUAutomaticallyUpdate"] {
      precondition(info[key] as? Bool == true)
    }
    precondition(Data(base64Encoded: info["SUPublicEDKey"] as! String)?.count == 32)
    precondition(info["SUFeedURL"] as? String ==
      "https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom/stable/appcast.xml")
    for state in [TUNServiceStatus.update, .reload] {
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
    print("签名更新配置、TUN 服务状态和子进程退出回归通过。")
  }
}
