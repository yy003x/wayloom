import AppKit
import Combine
import CryptoKit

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
    let delegate = UpdateChecker()
    app.delegate = delegate
    delegate.editingOrBusy = { FileManager.default.fileExists(atPath: directory.appendingPathComponent("editing").path) }
    let observation = delegate.$message.sink { text in
      try? text.write(to: directory.appendingPathComponent("status"), atomically: true, encoding: .utf8)
    }
    try String(ProcessInfo.processInfo.processIdentifier).write(to: directory.appendingPathComponent("pid-" + build), atomically: true, encoding: .utf8)
    withExtendedLifetime((delegate, observation)) { app.run() }
  }
}
