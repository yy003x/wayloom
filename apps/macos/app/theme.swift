import SwiftUI

/// 品牌色与通用视觉组件。界面只依赖系统材质和语义色，
/// 保证浅色、深色外观下都能保持足够对比度。
enum Brand {
  static let mint = Color(red: 0.34, green: 0.89, blue: 0.72)
  static let sky = Color(red: 0.30, green: 0.68, blue: 0.99)
  static let violet = Color(red: 0.46, green: 0.43, blue: 0.98)
  static let amber = Color(red: 1.00, green: 0.72, blue: 0.30)
  static let rose = Color(red: 0.99, green: 0.40, blue: 0.47)
  static let ink = Color(red: 0.04, green: 0.09, blue: 0.18)

  static var hero: LinearGradient {
    LinearGradient(
      colors: [
        Color(red: 0.05, green: 0.11, blue: 0.24),
        Color(red: 0.06, green: 0.30, blue: 0.44),
        Color(red: 0.08, green: 0.48, blue: 0.46),
      ],
      startPoint: .topLeading, endPoint: .bottomTrailing)
  }

  static var accent: LinearGradient {
    LinearGradient(
      colors: [sky, mint], startPoint: .leading, endPoint: .trailing)
  }
}

struct CardModifier: ViewModifier {
  var padding: CGFloat

  func body(content: Content) -> some View {
    content
      .padding(padding)
      .background(
        RoundedRectangle(cornerRadius: 16, style: .continuous)
          .fill(Color(nsColor: .controlBackgroundColor).opacity(0.72))
      )
      .overlay(
        RoundedRectangle(cornerRadius: 16, style: .continuous)
          .strokeBorder(Color.primary.opacity(0.07), lineWidth: 1)
      )
  }
}

extension View {
  func card(padding: CGFloat = 18) -> some View {
    modifier(CardModifier(padding: padding))
  }
}

struct PageHeader<Trailing: View>: View {
  let title: String
  let subtitle: String
  @ViewBuilder var trailing: Trailing

  var body: some View {
    HStack(alignment: .center, spacing: 16) {
      VStack(alignment: .leading, spacing: 4) {
        Text(title)
          .font(.system(size: 27, weight: .bold, design: .rounded))
        Text(subtitle)
          .font(.callout)
          .foregroundStyle(.secondary)
      }
      Spacer(minLength: 12)
      trailing
    }
  }
}

struct CardTitle: View {
  let title: String
  var subtitle: String? = nil
  var icon: String? = nil
  var tint: Color = Brand.sky

  var body: some View {
    HStack(alignment: .top, spacing: 10) {
      if let icon {
        Image(systemName: icon)
          .font(.system(size: 13, weight: .semibold))
          .foregroundStyle(tint)
          .frame(width: 28, height: 28)
          .background(tint.opacity(0.13), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
      }
      VStack(alignment: .leading, spacing: 2) {
        Text(title).font(.headline)
        if let subtitle {
          Text(subtitle).font(.caption).foregroundStyle(.secondary)
        }
      }
      Spacer(minLength: 0)
    }
  }
}

struct StatusPill: View {
  let text: String
  var tint: Color = .secondary
  var icon: String? = nil

  var body: some View {
    HStack(spacing: 4) {
      if let icon {
        Image(systemName: icon).font(.system(size: 9, weight: .bold))
      }
      Text(text).font(.system(size: 11, weight: .semibold, design: .rounded))
    }
    .padding(.horizontal, 8)
    .padding(.vertical, 4)
    .foregroundStyle(tint)
    .background(tint.opacity(0.13), in: Capsule())
  }
}

struct Chip: View {
  let text: String
  var tint: Color = .secondary
  var mono = false

  var body: some View {
    Text(text)
      .font(mono ? .system(size: 10.5, design: .monospaced) : .system(size: 10.5, weight: .medium))
      .padding(.horizontal, 7)
      .padding(.vertical, 3)
      .foregroundStyle(tint)
      .background(tint.opacity(0.11), in: Capsule())
  }
}

struct MetricTile: View {
  let title: String
  let value: String
  var detail: String? = nil
  let icon: String
  let tint: Color

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack {
        Image(systemName: icon)
          .font(.system(size: 12, weight: .semibold))
          .foregroundStyle(tint)
          .frame(width: 26, height: 26)
          .background(tint.opacity(0.13), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
        Spacer(minLength: 0)
      }
      Text(value)
        .font(.system(size: 19, weight: .semibold, design: .rounded))
        .lineLimit(1)
        .minimumScaleFactor(0.55)
      VStack(alignment: .leading, spacing: 1) {
        Text(title).font(.caption).foregroundStyle(.secondary)
        if let detail {
          Text(detail).font(.caption2).foregroundStyle(.tertiary).lineLimit(1)
        }
      }
    }
    .frame(maxWidth: .infinity, alignment: .leading)
    .card(padding: 14)
  }
}

struct KeyValueRow: View {
  let title: String
  let value: String
  var icon: String? = nil
  var tint: Color = .secondary
  var mono = false

  var body: some View {
    HStack(spacing: 9) {
      if let icon {
        Image(systemName: icon)
          .font(.system(size: 11, weight: .semibold))
          .foregroundStyle(tint)
          .frame(width: 16)
      }
      Text(title).font(.callout).foregroundStyle(.secondary)
      Spacer(minLength: 12)
      Text(value)
        .font(mono ? .system(.callout, design: .monospaced) : .callout)
        .fontWeight(.medium)
        .multilineTextAlignment(.trailing)
        .textSelection(.enabled)
    }
  }
}

struct ToggleRow: View {
  let title: String
  let subtitle: String
  let icon: String
  var tint: Color = Brand.sky
  @Binding var isOn: Bool
  var disabled = false

  var body: some View {
    HStack(spacing: 12) {
      Image(systemName: icon)
        .font(.system(size: 13, weight: .semibold))
        .foregroundStyle(tint)
        .frame(width: 30, height: 30)
        .background(tint.opacity(0.13), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
      VStack(alignment: .leading, spacing: 2) {
        Text(title).font(.callout).fontWeight(.medium)
        Text(subtitle).font(.caption).foregroundStyle(.secondary)
      }
      Spacer(minLength: 12)
      Toggle(title, isOn: $isOn).labelsHidden().toggleStyle(.switch)
    }
    .disabled(disabled)
    .opacity(disabled ? 0.55 : 1)
  }
}

struct EmptyStateView: View {
  let icon: String
  let title: String
  let message: String
  var actionTitle: String? = nil
  var action: (() -> Void)? = nil

  var body: some View {
    VStack(spacing: 10) {
      Image(systemName: icon)
        .font(.system(size: 28, weight: .light))
        .foregroundStyle(Brand.sky.opacity(0.8))
      Text(title).font(.headline)
      Text(message)
        .font(.callout)
        .foregroundStyle(.secondary)
        .multilineTextAlignment(.center)
        .frame(maxWidth: 340)
      if let actionTitle, let action {
        Button(actionTitle, action: action).padding(.top, 2)
      }
    }
    .frame(maxWidth: .infinity)
    .padding(.vertical, 34)
  }
}

struct ProminentActionStyle: ButtonStyle {
  @Environment(\.isEnabled) private var isEnabled

  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(.system(size: 13, weight: .semibold, design: .rounded))
      .padding(.horizontal, 17)
      .padding(.vertical, 9)
      .foregroundStyle(.white)
      .background(Brand.accent, in: Capsule())
      .opacity(isEnabled ? (configuration.isPressed ? 0.78 : 1) : 0.42)
      .scaleEffect(configuration.isPressed ? 0.98 : 1)
  }
}

struct QuietActionStyle: ButtonStyle {
  @Environment(\.isEnabled) private var isEnabled

  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(.system(size: 12, weight: .semibold, design: .rounded))
      .padding(.horizontal, 12)
      .padding(.vertical, 7)
      .foregroundStyle(.primary)
      .background(Color.primary.opacity(configuration.isPressed ? 0.12 : 0.06), in: Capsule())
      .opacity(isEnabled ? 1 : 0.42)
  }
}

extension View {
  func panelBackground() -> some View {
    background(
      LinearGradient(
        colors: [Brand.sky.opacity(0.055), Color.clear, Brand.mint.opacity(0.035)],
        startPoint: .topLeading, endPoint: .bottomTrailing)
    )
  }
}
