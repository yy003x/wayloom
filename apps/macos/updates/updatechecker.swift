import SwiftUI
import Sparkle

@MainActor final class UpdateChecker: NSObject, ObservableObject, NSApplicationDelegate, SPUUpdaterDelegate {
  enum Phase: String { case idle, checking, downloading, preparing, waitingToRestart, installing }

  @Published private(set) var available: String?
  @Published private(set) var phase: Phase = .idle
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
      if automatic && controller.updater.canCheckForUpdates { check() }
    } catch { message = "更新器启动失败：\(error.localizedDescription)" }
  }

  func setAutomatic(_ enabled: Bool) {
    controller.updater.automaticallyChecksForUpdates = enabled
    controller.updater.automaticallyDownloadsUpdates = enabled
    automatic = enabled
  }

  func check() {
    guard phase == .idle else { return }
    if controller.updater.sessionInProgress {
      if !automatic && controller.updater.canCheckForUpdates { controller.checkForUpdates(nil) }
      else if message.isEmpty { markChecking() }
      return
    }
    guard controller.updater.canCheckForUpdates else {
      if message.isEmpty { message = "更新器暂时无法检查，请稍后重试" }
      return
    }
    markChecking()
    if automatic { controller.updater.checkForUpdatesInBackground() }
    else { controller.checkForUpdates(nil) }
  }

  func updater(_ updater: SPUUpdater, mayPerform updateCheck: SPUUpdateCheck) throws {
    markChecking()
  }

  private func markChecking() {
    guard phase == .idle else { return }
    phase = .checking
    message = "正在检查更新…"
  }

  func updater(_ updater: SPUUpdater, didFindValidUpdate item: SUAppcastItem) {
    phase = .idle
    available = item.displayVersionString
    message = "发现新版 \(item.displayVersionString)（构建 \(item.versionString)）"
  }

  func updaterDidNotFindUpdate(_ updater: SPUUpdater) {
    phase = .idle
    available = nil
    message = "当前已是最新版本"
  }

  func updater(_ updater: SPUUpdater, willDownloadUpdate item: SUAppcastItem, with request: NSMutableURLRequest) {
    phase = .downloading
    let size = item.contentLength > 0 ? "（共 " + ByteCountFormatter.string(fromByteCount: Int64(clamping: item.contentLength), countStyle: .file) + "）" : ""
    message = "正在下载 Wayloom \(item.displayVersionString)\(size)…"
  }

  func updater(_ updater: SPUUpdater, didDownloadUpdate item: SUAppcastItem) {
    phase = .preparing
    message = "下载完成，正在准备安装…"
  }

  func updater(_ updater: SPUUpdater, willExtractUpdate item: SUAppcastItem) {
    phase = .preparing
    message = "正在解压 Wayloom \(item.displayVersionString)…"
  }

  func updater(_ updater: SPUUpdater, didExtractUpdate item: SUAppcastItem) {
    // 手动更新可能等待用户确认，允许重新唤起 Sparkle 的安装窗口。
    phase = automatic ? .preparing : .idle
    message = "Wayloom \(item.displayVersionString) 已准备好安装"
  }

  func userDidCancelDownload(_ updater: SPUUpdater) {
    phase = .idle
    message = "已取消下载更新"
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
    phase = .waitingToRestart
    installTask = Task { [weak self] in
      guard let self else { return }
      while (automatically && !automatic) || editingOrBusy() {
        message = automatically && !automatic ? "已暂停自动重启" : "新版已就绪，完成当前编辑或操作后将自动重启"
        do { try await Task.sleep(for: .seconds(2)) } catch { return }
      }
      guard !Task.isCancelled else { return }
      phase = .installing
      message = "正在安装更新并重启 Wayloom…"
      install()
    }
  }

  func updater(_ updater: SPUUpdater, didAbortWithError error: Error) {
    installTask?.cancel()
    installTask = nil
    phase = .idle
    available = nil
    let e = error as NSError
    message = e.domain == SUSparkleErrorDomain && e.code == 1001 ? "当前已是最新版本" : "更新未完成：\(e.localizedDescription)"
  }

  func updater(_ updater: SPUUpdater, didFinishUpdateCycleFor updateCheck: SPUUpdateCheck, error: Error?) {
    if let error {
      self.updater(updater, didAbortWithError: error)
    } else if installTask == nil {
      if phase == .checking { message = "更新检查已结束" }
      phase = .idle
    }
  }
}
