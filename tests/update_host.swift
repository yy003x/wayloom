import AppKit
import CryptoKit

private func recordUpdate(_ state: UnsafePointer<CChar>) {
  let data = Data(String(cString: state).utf8)
  let result = try! JSONSerialization.jsonObject(with: data) as! [String: Any]
  let status = Bundle.main.bundleURL.deletingLastPathComponent().appendingPathComponent("status")
  try! (result["message"] as! String).write(to: status, atomically: true, encoding: .utf8)
}

// 独立的测试应用只加载发行版的更新代理，不操作正在使用的 Wayloom、代理或 TUN。
@main struct UpdateHost {
  @MainActor static func main() throws {
    if CommandLine.arguments.count == 3, CommandLine.arguments[1] == "--generate-test-key" {
      let key = Curve25519.Signing.PrivateKey()
      try key.rawRepresentation.base64EncodedData().write(to: URL(fileURLWithPath: CommandLine.arguments[2]))
      print(key.publicKey.rawRepresentation.base64EncodedString())
      return
    }
    let directory = Bundle.main.bundleURL.deletingLastPathComponent()
    let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as! String
    let app = NSApplication.shared
    let editing = directory.appendingPathComponent("editing")
    let check = directory.appendingPathComponent("check")
    @MainActor func poll() {
      let busy: Int32 = FileManager.default.fileExists(atPath: editing.path) ? 1 : 0
      free(wayloomUpdateObserved("activity", busy, recordUpdate))
      if FileManager.default.fileExists(atPath: check.path) {
        let expected = try! String(contentsOf: check, encoding: .utf8)
        // 连点检查和正在下载时连点，都必须返回原有任务的当前阶段。
        for _ in 0..<2 {
          let reply = wayloomUpdateObserved("check", 0, recordUpdate)!
          defer { free(reply) }
          let state = try! JSONSerialization.jsonObject(with: Data(String(cString: reply).utf8)) as! [String: Any]
          precondition(state["phase"] as? String == (expected.isEmpty ? "checking" : expected))
        }
        try! FileManager.default.removeItem(at: check)
      }
    }
    try String(ProcessInfo.processInfo.processIdentifier).write(to: directory.appendingPathComponent("pid-" + build), atomically: true, encoding: .utf8)
    Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { _ in
      MainActor.assumeIsolated { poll() }
    }
    app.run()
  }
}
