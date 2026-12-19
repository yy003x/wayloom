import Darwin
import Foundation

enum WayloomFiles {
  static let prepared: Result<Void, Error> = Result {
    let helper = Process()
    helper.executableURL = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/wayloom")
    helper.arguments = ["init-storage"]
    try helper.run()
    helper.waitUntilExit()
    guard helper.terminationStatus == 0 else { throw CocoaError(.fileReadUnknown) }
  }
  static let config = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".wayloom/config")
  static let run = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".wayloom/run")
}

// 与共享桌面使用同一份偏好和订阅重试记录。
enum PanelFile {
  case preferences, activity

  private var url: URL {
    switch self {
    case .preferences: WayloomFiles.config.appendingPathComponent("preferences.json")
    case .activity: WayloomFiles.run.appendingPathComponent("panel-state.json")
    }
  }

  private func withDirectoryLock<T>(_ work: () throws -> T) throws -> T {
    try WayloomFiles.prepared.get()
    let parent = url.deletingLastPathComponent()
    try FileManager.default.createDirectory(at: parent,
      withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    let fd = open(parent.path, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
    guard fd >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
    defer { close(fd) }
    guard flock(fd, LOCK_EX) == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
    return try work()
  }

  private func save(_ values: [String: Any]) throws {
    let data = try JSONSerialization.data(withJSONObject: values, options: [.prettyPrinted, .sortedKeys])
    try data.write(to: url, options: .atomic)
    try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
  }

  private func load() throws -> [String: Any] {
    do {
      guard let values = try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any]
      else { throw CocoaError(.fileReadCorruptFile) }
      return values
    } catch let e as CocoaError where e.code == .fileReadNoSuchFile {
      return [:]
    }
  }

  func read() throws -> [String: Any] {
    try withDirectoryLock { try load() }
  }

  func set(_ value: Any?, for key: String) throws {
    try withDirectoryLock {
      var values = try load()
      if value == nil && values[key] == nil { return }
      values[key] = value
      try save(values)
    }
  }
}
