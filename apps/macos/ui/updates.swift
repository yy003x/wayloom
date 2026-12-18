import SwiftUI

struct UpdateControls: View {
  @ObservedObject var updates: UpdateChecker
  var body: some View {
    if !updates.message.isEmpty { Text(updates.message) }
    if updates.phase == .downloading { ProgressView().progressViewStyle(.linear).accessibilityLabel("正在下载更新") }
    Toggle("自动下载更新并重启", isOn: Binding(get: { updates.automatic }, set: updates.setAutomatic))
    Button(updates.phase == .checking ? "正在检查更新…" : "检查更新…") { updates.check() }
      .disabled(updates.phase != .idle)
  }
}
