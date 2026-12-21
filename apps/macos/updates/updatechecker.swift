import SwiftUI
import Sparkle

@MainActor final class UpdateChecker: NSObject, ObservableObject, NSApplicationDelegate, SPUUpdaterDelegate {
  enum Phase: String { case idle, checking, downloading, retrying, downloadFailed, preparing, waitingToRestart, installing }

  @Published private(set) var available: String?
  @Published private(set) var phase: Phase = .idle {
    didSet {
      if phase != .downloading { elapsedTask?.cancel() }
      if phase != .retrying { retryTask?.cancel() }
    }
  }
  @Published private(set) var message = ""
  @Published private(set) var automatic = true
  let installed = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
  var editingOrBusy: () -> Bool = { false }
  private var installTask: Task<Void, Never>?
  private var elapsedTask: Task<Void, Never>?
  private var retryTask: Task<Void, Never>?
  private var retryCount = 0
  private var backgroundDownload = false
  private lazy var controller = SPUStandardUpdaterController(
    startingUpdater: false, updaterDelegate: self, userDriverDelegate: nil)

  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

  func applicationDidFinishLaunching(_ notification: Notification) {
    do {
      try controller.updater.start()
      automatic = controller.updater.automaticallyChecksForUpdates && controller.updater.automaticallyDownloadsUpdates
      if automatic && controller.updater.canCheckForUpdates { startCheck(inBackground: true) }
    } catch { message = "更新器启动失败：\(error.localizedDescription)" }
  }

  func setAutomatic(_ enabled: Bool) {
    controller.updater.automaticallyChecksForUpdates = enabled
    controller.updater.automaticallyDownloadsUpdates = enabled
    automatic = enabled
    if !enabled && phase == .retrying {
      phase = .downloadFailed
      message = "更新下载中断，已关闭自动重试"
    }
  }

  func check() {
    let retry = phase == .retrying || phase == .downloadFailed
    guard phase == .idle || retry else { return }
    retryCount = 0
    startCheck(inBackground: retry && backgroundDownload && automatic)
  }

  private func startCheck(inBackground: Bool) {
    // Sparkle 会忽略已有会话中的后台检查，不能把它显示成新一轮检查。
    guard controller.updater.canCheckForUpdates && !(inBackground && controller.updater.sessionInProgress) else {
      if phase == .retrying { phase = .downloadFailed }
      message = "更新器暂时无法检查，请稍后重试"
      return
    }
    if !inBackground && controller.updater.sessionInProgress {
      controller.checkForUpdates(nil)
      return
    }
    markChecking(inBackground: inBackground)
    if inBackground { controller.updater.checkForUpdatesInBackground() }
    else { controller.checkForUpdates(nil) }
  }

  func updater(_ updater: SPUUpdater, mayPerform updateCheck: SPUUpdateCheck) throws {
    if phase == .downloadFailed { retryCount = 0 }
    markChecking(inBackground: updateCheck == .updatesInBackground)
  }

  private func markChecking(inBackground: Bool) {
    backgroundDownload = inBackground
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
    let size = item.contentLength > 0 ? " · 共 " + ByteCountFormatter.string(fromByteCount: Int64(clamping: item.contentLength), countStyle: .file) : ""
    let title = (backgroundDownload ? "正在后台下载" : "正在下载") + " Wayloom \(item.displayVersionString)\(size)"
    let start = ContinuousClock.now
    message = title
    elapsedTask?.cancel()
    // 后台会话只通知下载阶段；手动更新的字节进度由 Sparkle 窗口显示。
    elapsedTask = Task { [weak self] in
      while !Task.isCancelled {
        do { try await Task.sleep(for: .seconds(5)) } catch { return }
        guard let self, phase == .downloading else { return }
        let seconds = start.duration(to: .now).components.seconds
        let elapsed = seconds < 60 ? "\(seconds) 秒" : "\(seconds / 60) 分 \(seconds % 60) 秒"
        message = title + " · 已用 " + elapsed
      }
    }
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
    phase = backgroundDownload ? .preparing : .idle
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

  private static func networkFailure(_ error: NSError) -> String? {
    if error.domain == NSURLErrorDomain {
      switch error.code {
      case NSURLErrorNetworkConnectionLost: return "网络连接中断"
      case NSURLErrorTimedOut: return "连接更新服务器超时"
      case NSURLErrorNotConnectedToInternet: return "网络未连接"
      case NSURLErrorCannotFindHost, NSURLErrorDNSLookupFailed: return "无法解析更新服务器地址"
      case NSURLErrorCannotConnectToHost: return "无法连接更新服务器"
      default: break
      }
    }
    return (error.userInfo[NSUnderlyingErrorKey] as? NSError).flatMap(networkFailure)
  }

  func updater(_ updater: SPUUpdater, didFinishUpdateCycleFor updateCheck: SPUUpdateCheck, error: Error?) {
    if let error = error as NSError? {
      installTask?.cancel()
      installTask = nil
      if phase == .downloading || (phase == .checking && retryCount > 0),
         let reason = Self.networkFailure(error) {
        if automatic && updateCheck == .updatesInBackground && retryCount < 2 {
          retryCount += 1
          phase = .retrying
          message = "\(reason)，10 秒后重试（\(retryCount)/2）"
          retryTask = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(10)) } catch { return }
            guard let self, phase == .retrying, automatic else { return }
            startCheck(inBackground: true)
          }
        } else {
          phase = .downloadFailed
          message = retryCount == 2 ? "\(reason)，自动重试两次后仍未完成下载" : reason
        }
        return
      }
      phase = .idle
      available = nil
      message = error.domain == SUSparkleErrorDomain && error.code == 1001 ? "当前已是最新版本" : "更新未完成：\(error.localizedDescription)"
    } else if installTask == nil {
      if phase == .checking { message = "更新检查已结束" }
      phase = .idle
    }
    retryCount = 0
  }
}
