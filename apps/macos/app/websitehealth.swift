import SwiftUI

extension WebsiteHealthPlan {
  init(_ status: LiveStatus) {
    targets = [
      Target(id: "company", title: "公司内网", address: status.companyURL),
      Target(id: "overseas", title: "国外网站", address: status.overseasURL),
      Target(id: "domestic", title: "国内网站", address: status.domesticURL),
      Target(id: "public", title: "本机直连", address: status.publicURL),
    ].filter { !$0.address.isEmpty }
    mode = status.mode?.rawValue
    corplink = status.corplinkNodes
    guard status.state == .running || status.state == .localOnly, let tun = status.tun else {
      inlet = nil
      return
    }
    if tun {
      inlet = .tun
    } else if let port = status.mixedPort.flatMap(UInt16.init(exactly:)), port > 0 {
      inlet = .mixed(port)
    } else {
      inlet = nil
    }
  }
}

@MainActor final class WebsiteHealthTests: ObservableObject {
  @Published private(set) var results: [String: WebsiteHealthResult] = [:]
  @Published private(set) var running = false
  @Published private(set) var date: Date?
  private var work: Task<Void, Never>?

  func reset() {
    work?.cancel()
    work = nil
    results = [:]
    running = false
    date = nil
  }

  func start(_ plan: WebsiteHealthPlan) {
    guard !running, plan.inlet != nil || plan.directInterface != nil, !plan.targets.isEmpty else { return }
    results = [:]
    date = .now
    running = true
    work = Task {
      guard !Task.isCancelled else { return }
      if let interface = plan.directInterface {
        let kernel = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/sing-box")
        let result = await ExitIPProbe.direct(on: interface, kernel: kernel)
        guard !Task.isCancelled else { return }
        results[WebsiteHealthPlan.Target.exitIP.id] = result
        running = false
        work = nil
        return
      }
      let process = Process()
      process.executableURL = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/wayloom-health")
      let input = Pipe(), output = Pipe()
      process.standardInput = input
      process.standardOutput = output
      do {
        let data = try JSONEncoder().encode(plan)
        try process.run()
        try await withTaskCancellationHandler {
          try input.fileHandleForWriting.write(contentsOf: data)
          try input.fileHandleForWriting.close()
          for try await line in output.fileHandleForReading.bytes.lines {
            try Task.checkCancellation()
            let report = try JSONDecoder().decode(WebsiteHealthReport.self, from: Data(line.utf8))
            results[report.id] = report.result
          }
          try Task.checkCancellation()
          guard results.count == plan.targets.count else { throw URLError(.cannotParseResponse) }
        } onCancel: { if process.isRunning { process.terminate() } }
      } catch {
        if process.isRunning { process.terminate() }
        if !Task.isCancelled {
          for target in plan.targets where results[target.id] == nil {
            results[target.id] = WebsiteHealthResult(state: .failed, summary: "探测未完成",
              routes: [], detail: error.localizedDescription)
          }
        }
      }
      if !Task.isCancelled {
        running = false
        work = nil
      }
    }
  }
}

struct WebsiteHealthView: View {
  @ObservedObject var m: Model
  @ObservedObject var tests: WebsiteHealthTests

  var body: some View {
    let plan = WebsiteHealthPlan(m.service)
    VStack(alignment: .leading, spacing: 11) {
      HStack {
        VStack(alignment: .leading, spacing: 2) {
          Text("网站延迟").font(.callout.weight(.semibold))
          if let inlet = plan.inlet {
            Text([inlet.title, m.service.mode?.title].compactMap { $0 }.joined(separator: " · "))
              .font(.caption).foregroundStyle(.secondary)
          }
        }
        Spacer(minLength: 4)
        Button { tests.start(plan) } label: {
          Label(tests.running ? "测试中" : "测延迟", systemImage: "waveform.path.ecg")
        }
        .buttonStyle(QuietActionStyle())
        .disabled(m.busy || tests.running || plan.inlet == nil || plan.targets.isEmpty)
        .help("先发送 HEAD 预热，显示复用连接的请求耗时和实际出口。新建连接的结果标记为「含建连」。")
      }
      if plan.inlet == nil {
        Text(m.isRunning ? "等待读取可用的流量入口" : "代理运行后可以测试网站延迟")
          .font(.caption).foregroundStyle(.secondary)
      } else if plan.targets.isEmpty {
        Text("可在「节点规则」中配置探测网址").font(.caption).foregroundStyle(.secondary)
      }
      ForEach(plan.targets) { target in
        let result = tests.results[target.id]
        VStack(alignment: .leading, spacing: 3) {
          HStack(alignment: .firstTextBaseline, spacing: 5) {
            let icon = switch result?.state {
            case .passed: "checkmark.circle.fill"
            case .warning: "exclamationmark.triangle.fill"
            case .failed: "xmark.circle.fill"
            case nil: tests.running ? "clock" : "circle"
            }
            let tint: Color = switch result?.state {
            case .passed: Brand.mint
            case .warning: Brand.amber
            case .failed: Brand.rose
            case nil: .secondary
            }
            Image(systemName: icon).foregroundStyle(tint).accessibilityHidden(true)
            Text(target.title).font(.callout.weight(.medium))
            Spacer(minLength: 2)
            Text(result?.summary ?? (tests.running ? "测试中" : "待测试"))
              .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
          }
          Text(target.address).foregroundStyle(.secondary).textSelection(.enabled)
          if let result {
            ForEach(Array(result.routes.enumerated()), id: \.offset) { _, route in
              let names = route.chain?.reversed().map { tag in
                plan.corplink.contains(tag) ? "飞连（\(tag)）" : m.displayName(tag)
              }
              let host = result.routes.count > 1 ? "\(route.host) · " : ""
              Text(host + (names?.joined(separator: " → ") ?? "出口未核实")).textSelection(.enabled)
            }
            if let detail = result.detail {
              Text(detail).foregroundStyle(result.state == .failed ? Brand.rose : Brand.amber)
                .textSelection(.enabled)
            }
          }
        }
        .font(.caption)
      }
      if let date = tests.date {
        let passed = tests.results.values.filter { $0.state == .passed }.count
        Text("\(date.formatted(date: .omitted, time: .standard)) · \(passed)/\(plan.targets.count) 项通过")
          .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
      }
    }
  }
}
