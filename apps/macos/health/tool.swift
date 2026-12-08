import Foundation

private func readPipe(_ pipe: Pipe) async throws -> Data {
  try await withCheckedThrowingContinuation { continuation in
    DispatchQueue.global().async {
      continuation.resume(with: Result { try pipe.fileHandleForReading.readToEnd() ?? Data() })
    }
  }
}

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
    // 先订阅退出事件，短命令也能被观察到；异步任务恢复时可以位于另一条线程。
    let (exitCodes, completion) = AsyncStream<Int32>.makeStream()
    p.terminationHandler = { process in
      completion.yield(process.terminationStatus)
      completion.finish()
    }
    try p.run()
    let timer = timeout.map { delay in Task {
      try await Task.sleep(for: delay)
      if p.isRunning { p.terminate() }
    } }
    defer { timer?.cancel() }
    async let stdout = readPipe(output)
    async let stderr = readPipe(errors)
    if let text {
      DispatchQueue.global().async {
        try? input.fileHandleForWriting.write(contentsOf: Data(text.utf8))
        try? input.fileHandleForWriting.close()
      }
    }
    var exits = exitCodes.makeAsyncIterator()
    guard let status = await exits.next() else { throw CancellationError() }
    let (data, diagnosticData) = try await (stdout, stderr)
    let result = String(decoding: data, as: UTF8.self).trimmingCharacters(
      in: .whitespacesAndNewlines)
    guard status == 0 else {
      throw NSError(
        domain: "wayloom", code: Int(status),
        userInfo: [NSLocalizedDescriptionKey: [result, String(decoding: diagnosticData, as: UTF8.self)]
          .filter { !$0.isEmpty }.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)])
    }
    return result
  }.value
}
