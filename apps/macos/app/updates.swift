import SwiftUI
import Sparkle

enum TUNServiceStatus: String, Decodable {
  case missing, ready, update, reload, loading, unavailable

  var title: String {
    switch self {
    case .missing: "首次开启 TUN 时安装"
    case .ready: "已就绪"
    case .update: "服务待更新"
    case .reload: "运行中的 TUN 待更新"
    case .loading: "读取中"
    case .unavailable: "无法读取"
    }
  }

  var installed: Bool {
    switch self {
    case .ready, .update, .reload: true
    default: false
    }
  }

  var recoveryAction: String? {
    switch self {
    case .update, .reload: "更新 TUN 服务…"
    case .unavailable: "修复 TUN 服务…"
    default: nil
    }
  }

}

@MainActor final class UpdateChecker: NSObject, ObservableObject, NSApplicationDelegate, SPUUpdaterDelegate {
  @Published private(set) var available: String?
  @Published private(set) var checking = false
  @Published private(set) var message = ""
  @Published private(set) var automatic = true
  let installed = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
  var editingOrBusy: () -> Bool = { false }
  private var installTask: Task<Void, Never>?
  private lazy var controller = SPUStandardUpdaterController(
    startingUpdater: false, updaterDelegate: self, userDriverDelegate: nil)

  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

  func applicationDidFinishLaunching(_ notification: Notification) {
    do {
      try controller.updater.start()
      automatic = controller.updater.automaticallyChecksForUpdates && controller.updater.automaticallyDownloadsUpdates
      if automatic && controller.updater.canCheckForUpdates { controller.updater.checkForUpdatesInBackground() }
    } catch { message = "更新器启动失败：\(error.localizedDescription)" }
  }

  func setAutomatic(_ enabled: Bool) {
    controller.updater.automaticallyChecksForUpdates = enabled
    controller.updater.automaticallyDownloadsUpdates = enabled
    automatic = enabled
  }

  func check() {
    guard controller.updater.canCheckForUpdates else { return }
    checking = true
    message = "正在检查更新…"
    if automatic { controller.updater.checkForUpdatesInBackground() }
    else { controller.checkForUpdates(nil) }
  }

  func updater(_ updater: SPUUpdater, didFindValidUpdate item: SUAppcastItem) {
    available = item.displayVersionString
    message = "发现新版 \(item.displayVersionString)（构建 \(item.versionString)）"
  }

  func updaterDidNotFindUpdate(_ updater: SPUUpdater) {
    checking = false
    available = nil
    message = "当前已是最新版本"
  }

  func updater(_ updater: SPUUpdater, willInstallUpdateOnQuit item: SUAppcastItem,
               immediateInstallationBlock install: @escaping () -> Void) -> Bool {
    // 由 Sparkle 验签和替换；交给独立安装进程前，给编辑中的配置和后台操作留出时间。
    scheduleInstall(install, automatically: true)
    return true
  }

  func updater(_ updater: SPUUpdater, shouldPostponeRelaunchForUpdate item: SUAppcastItem,
               untilInvokingBlock install: @escaping () -> Void) -> Bool {
    guard editingOrBusy() else { return false }
    scheduleInstall(install)
    return true
  }

  private func scheduleInstall(_ install: @escaping () -> Void, automatically: Bool = false) {
    installTask?.cancel()
    installTask = Task { [weak self] in
      guard let self else { return }
      while (automatically && !automatic) || editingOrBusy() {
        message = automatically && !automatic ? "已暂停自动重启" : "新版已就绪，完成当前编辑或操作后将自动重启"
        do { try await Task.sleep(for: .seconds(2)) } catch { return }
      }
      guard !Task.isCancelled else { return }
      message = "正在安装更新并重启 Wayloom…"
      install()
    }
  }

  func updater(_ updater: SPUUpdater, didAbortWithError error: Error) {
    installTask?.cancel()
    checking = false
    available = nil
    let e = error as NSError
    message = e.domain == SUSparkleErrorDomain && e.code == 1001 ? "当前已是最新版本" : "更新未完成：\(e.localizedDescription)"
  }

  func updater(_ updater: SPUUpdater, didFinishUpdateCycleFor updateCheck: SPUUpdateCheck, error: Error?) {
    checking = false
  }
}

struct UpdateControls: View {
  @ObservedObject var updates: UpdateChecker
  var body: some View {
    if !updates.message.isEmpty { Text(updates.message) }
    Toggle("自动下载更新并重启", isOn: Binding(get: { updates.automatic }, set: updates.setAutomatic))
    Button(updates.checking ? "正在检查更新…" : "检查更新…") { updates.check() }
      .disabled(updates.checking)
  }
}
