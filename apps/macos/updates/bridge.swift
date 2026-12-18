import AppKit
import Combine
import Foundation

// Go 宿主在 AppKit 主线程调用。和原面板共用 Sparkle 委托及其延迟重启逻辑。
@MainActor private let checker = UpdateChecker()
@MainActor private var protected = true
@MainActor private var started = false
@MainActor private var observation: AnyCancellable?
@MainActor private var revision = 0

@MainActor private func stateJSON() -> String? {
    let state: [String: Any] = ["supported": true, "automatic": checker.automatic,
        "available": checker.available ?? "", "message": checker.message, "checking": checker.phase == .checking,
        "phase": checker.phase.rawValue,
        "revision": revision]
    guard let data = try? JSONSerialization.data(withJSONObject: state) else { return nil }
    return String(data: data, encoding: .utf8)
}

@_cdecl("wayloom_update_observed")
@MainActor public func wayloomUpdateObserved(_ name: UnsafePointer<CChar>, _ value: Int32,
    _ notify: @escaping @convention(c) (UnsafePointer<CChar>) -> Void) -> UnsafeMutablePointer<CChar>? {
    if observation == nil {
        observation = checker.objectWillChange.sink {
            revision += 1
            let change = revision
            // Published 在赋值前通知。一次委托回调中的多项变更只推送最终快照。
            DispatchQueue.main.async {
                guard change == revision, let text = stateJSON() else { return }
                text.withCString(notify)
            }
        }
    }
    return wayloomUpdate(name, value)
}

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
    guard let text = stateJSON() else { return nil }
    return strdup(text)
}
