import Foundation

func runTool(_ executable: URL, _ args: [String], _ text: String? = nil,
             timeout: Duration? = nil) async throws -> String {
  try await Task.detached {
    let p = Process()
    p.executableURL = executable
    p.arguments = args
    let output = Pipe()
    p.standardOutput = output
    let errors = Pipe()
    p.standardError = errors
    let input = Pipe()
    p.standardInput = text == nil ? FileHandle.nullDevice : input as Any
    try p.run()
    let timer = timeout.map { delay in Task {
      try await Task.sleep(for: delay)
      if p.isRunning { p.terminate() }
    } }
    defer { timer?.cancel() }
    let diagnostics = Task.detached { errors.fileHandleForReading.readDataToEndOfFile() }
    if let text {
      DispatchQueue.global().async {
        try? input.fileHandleForWriting.write(contentsOf: Data(text.utf8))
        try? input.fileHandleForWriting.close()
      }
    }
    let data = output.fileHandleForReading.readDataToEndOfFile()
    let diagnosticData = await diagnostics.value
    p.waitUntilExit()
    let result = String(decoding: data, as: UTF8.self).trimmingCharacters(
      in: .whitespacesAndNewlines)
    guard p.terminationStatus == 0 else {
      throw NSError(
        domain: "wayloom", code: Int(p.terminationStatus),
        userInfo: [NSLocalizedDescriptionKey: [result, String(decoding: diagnosticData, as: UTF8.self)]
          .filter { !$0.isEmpty }.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)])
    }
    return result
  }.value
}
