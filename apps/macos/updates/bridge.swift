import AppKit
import Foundation

// Go 宿主在 AppKit 主线程调用。和原面板共用 Sparkle 委托及其延迟重启逻辑。
@MainActor private let checker = UpdateChecker()
@MainActor private var protected = true
@MainActor private var started = false

@_cdecl("wayloom_update")
@MainActor public func wayloomUpdate(_ name: UnsafePointer<CChar>, _ value: Int32) -> UnsafeMutablePointer<CChar>? {
    let action = String(cString: name)
    if action == "activity" { protected = value != 0 }
    if !started {
        checker.editingOrBusy = { protected }
        checker.applicationDidFinishLaunching(Notification(name: NSApplication.didFinishLaunchingNotification))
        started = true
    }
    switch action {
    case "check": checker.check()
    case "automatic": checker.setAutomatic(value != 0)
    default: break
    }
    let state: [String: Any] = ["supported": true, "automatic": checker.automatic,
        "available": checker.available ?? "", "message": checker.message, "checking": checker.checking]
    guard let data = try? JSONSerialization.data(withJSONObject: state), let text = String(data: data, encoding: .utf8) else { return nil }
    return strdup(text)
}
