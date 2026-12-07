import SwiftUI

struct ExitSpeedReport: Decodable {
  struct Rate: Decodable {
    let mbps: Double
    let accuracy: String

    var formatted: String {
      let (value, unit) =
        mbps >= 1 ? (mbps, "Mbps") : mbps >= 0.001 ? (mbps * 1_000, "Kbps") : (mbps * 1_000_000, "bps")
      return "\(value.formatted(.number.precision(.fractionLength(0...1)))) \(unit)"
    }

    var precision: String {
      switch accuracy {
      case "High": "高"
      case "Medium": "中"
      case "Low": "低"
      default: accuracy
      }
    }
  }

  let node: String
  let idleLatencyMs: Int
  let download: Rate?
  let upload: Rate?
}

enum ExitTestKind: String, CaseIterable {
  case latency = "节点延迟"
  case bandwidth = "上下行网速"

  var action: String { self == .latency ? "测延迟" : "测网速" }
}

struct ExitLatency: Decodable {
  let node: String
  let delayMs: Int
  let reused: Bool
}

@MainActor final class ExitSpeedTests: ObservableObject {
  static let concurrency = 4

  struct Key: Hashable {
    let kind: ExitTestKind
    let tag: String
  }

  private struct Job {
    let key: Key
    let node: NodeSummary?
    let url: String
  }

  enum Measurement {
    case latency(ExitLatency)
    case bandwidth(ExitSpeedReport)
  }

  enum Phase { case queued, running }

  struct Sample {
    let node: NodeSummary?
    let url: String
    let date: Date
    let result: Result<Measurement, Error>
  }

  @Published var kind = ExitTestKind.latency
  @Published var latencyURL = ""
  @Published var configURL = ""
  @Published private(set) var activity: [Key: Phase] = [:]
  @Published private(set) var samples: [Key: Sample] = [:]
  private var pending: ArraySlice<Job> = []
  private var runningCount = 0

  var target: String {
    (kind == .latency ? latencyURL : configURL).trimmingCharacters(in: .whitespacesAndNewlines)
  }

  func key(for node: NodeSummary?) -> Key { Key(kind: kind, tag: node?.tag ?? "direct") }

  func enqueue(_ nodes: [NodeSummary?]) {
    let url = target
    for node in nodes {
      let key = key(for: node)
      guard activity[key] == nil else { continue }
      activity[key] = .queued
      pending.append(Job(key: key, node: node, url: url))
    }
    startPending()
  }

  private func startPending() {
    while runningCount < Self.concurrency, let job = pending.popFirst() {
      runningCount += 1
      activity[job.key] = .running
      Task { await measure(job) }
    }
  }

  private func measure(_ job: Job) async {
    let result: Result<Measurement, Error>
    do {
      let latency = job.key.kind == .latency
      let args = [latency ? "latency-test" : "speed-test", job.key.tag]
        + (job.url.isEmpty ? [] : [latency ? "--url" : "--config-url", job.url])
      let data = Data(try await call(args).utf8)
      let decoder = JSONDecoder()
      decoder.keyDecodingStrategy = .convertFromSnakeCase
      switch job.key.kind {
      case .latency:
        let report = try decoder.decode(ExitLatency.self, from: data)
        guard report.node == job.key.tag else { throw URLError(.cannotParseResponse) }
        result = .success(.latency(report))
      case .bandwidth:
        let report = try decoder.decode(ExitSpeedReport.self, from: data)
        guard report.node == job.key.tag else { throw URLError(.cannotParseResponse) }
        result = .success(.bandwidth(report))
      }
    } catch {
      result = .failure(error)
    }
    samples[job.key] = Sample(node: job.node, url: job.url, date: .now, result: result)
    activity[job.key] = nil
    runningCount -= 1
    startPending()
  }
}

struct SpeedTestPage: View {
  @ObservedObject var m: Model
  @ObservedObject var tests: ExitSpeedTests

  private var latency: Bool { tests.kind == .latency }
  private var publicNodes: [NodeSummary] { m.nodes.filter { !$0.isCorplink } }
  private var nodes: [NodeSummary?] { [nil] + publicNodes.map(Optional.some) }
  private var columnCount: Int { latency ? 3 : 5 }
  private var active: [ExitSpeedTests.Phase] {
    tests.activity.compactMap { $0.key.kind == tests.kind ? $0.value : nil }
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 20) {
        PageHeader(title: "出口测速", subtitle: "通过本机直连或指定节点测量网络表现") {
          Button("全部\(tests.kind.action)") { tests.enqueue(nodes) }
            .buttonStyle(ProminentActionStyle())
            .disabled(!m.loaded || nodes.allSatisfy { tests.activity[tests.key(for: $0)] != nil })
        }

        HStack {
          Picker("测试项目", selection: $tests.kind) {
            ForEach(ExitTestKind.allCases, id: \.self) { Text($0.rawValue).tag($0) }
          }
          .pickerStyle(.segmented).labelsHidden().frame(width: 230)
          Spacer()
          if !active.isEmpty {
            let running = active.filter { $0 == .running }.count
            Text("进行中 \(running) · 排队 \(active.count - running)")
              .font(.caption).foregroundStyle(.secondary)
          }
        }

        VStack(alignment: .leading, spacing: 10) {
          CardTitle(title: latency ? "延迟测试地址" : "测速服务",
                    subtitle: tests.target.isEmpty
                      ? (latency ? "http://cp.cloudflare.com/generate_204" : "Apple 网络质量测试") : tests.target,
                    icon: "network")
          DisclosureGroup(latency ? "自定义测试地址" : "自定义测速服务") {
            VStack(alignment: .leading, spacing: 6) {
              if latency {
                TextField("HTTP 或 HTTPS 地址", text: $tests.latencyURL).textFieldStyle(.roundedBorder)
                Text("目标需支持 HEAD 请求。留空使用 Clash Verge 默认的 Cloudflare 地址。")
                  .font(.caption).foregroundStyle(.secondary)
              } else {
                TextField("Network Quality 配置的 HTTPS 地址", text: $tests.configURL)
                  .textFieldStyle(.roundedBorder).accessibilityLabel("测速配置地址")
                Text("内网出口可填写自建测速服务的配置地址。留空使用 Apple。")
                  .font(.caption).foregroundStyle(.secondary)
              }
            }
            .padding(.top, 6)
          }
          .disabled(!active.isEmpty)
        }
        .card()

        Grid(alignment: .leading, horizontalSpacing: 18, verticalSpacing: 12) {
          GridRow {
            Text("出口").frame(maxWidth: .infinity, alignment: .leading)
            if latency {
              Text("统一延迟")
            } else {
              Text("下载")
              Text("上传")
              Text("HTTPS 请求耗时")
            }
            Color.clear.gridCellUnsizedAxes([.horizontal, .vertical])
          }
          .font(.caption.weight(.semibold)).foregroundStyle(.secondary)
          if m.loaded {
            speedRow(nil)
            ForEach(publicNodes) { node in speedRow(node) }
          } else {
            Text("等待读取节点配置").foregroundStyle(.secondary).gridCellColumns(columnCount)
          }
        }
        .card()
        Text(latency
          ? "优先显示复用连接的第二次 HEAD 请求耗时。最多同时测试 \(ExitSpeedTests.concurrency) 个出口。"
          : "上下行负载最长 10 秒。并发测速会共享本机带宽，单测一个出口可估计它独占线路时的速度。")
          .font(.caption).foregroundStyle(.secondary)
      }
      .padding(24)
    }
    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
  }

  @ViewBuilder private func speedRow(_ node: NodeSummary?) -> some View {
    let key = tests.key(for: node)
    let latest = tests.samples[key]
    let sample = latest?.node == node && latest?.url == tests.target ? latest : nil
    let phase = tests.activity[key]
    let result = phase == nil ? sample?.result : nil
    Divider()
    GridRow {
      VStack(alignment: .leading, spacing: 2) {
        Text(m.displayName(key.tag)).font(.headline)
        if let phase {
          Text(phase == .queued ? "排队中" : "测试中…").font(.caption).foregroundStyle(.secondary)
        } else if let sample {
          Text(sample.date, style: .time).font(.caption).foregroundStyle(.secondary)
        }
      }
      if latency {
        if case .success(.latency(let delay)) = result {
          VStack(alignment: .leading) {
            Text("\(delay.delayMs) ms").monospacedDigit()
            if !delay.reused { Text("含首次建连").font(.caption).foregroundStyle(.secondary) }
          }
        } else { Text("—") }
      } else if case .success(.bandwidth(let report)) = result {
        rate(report.download)
        rate(report.upload)
        Text("\(report.idleLatencyMs) ms").monospacedDigit()
      } else {
        Text("—")
        Text("—")
        Text("—")
      }
      Button { tests.enqueue([node]) } label: {
        if phase == .running {
          ProgressView().controlSize(.small).frame(minWidth: 36)
        } else {
          Text(tests.kind.action).frame(minWidth: 36)
        }
      }
      .buttonStyle(QuietActionStyle())
      .disabled(phase != nil)
      .accessibilityLabel("\(m.displayName(key.tag))\(tests.kind.action)")
    }
    if case .failure(let error) = result {
      Label(error.localizedDescription, systemImage: "exclamationmark.triangle")
        .font(.caption).foregroundStyle(Brand.rose).textSelection(.enabled)
        .gridCellColumns(columnCount)
    }
  }

  private func rate(_ value: ExitSpeedReport.Rate?) -> some View {
    Text(value?.formatted ?? "未测得")
      .monospacedDigit()
      .help(value.map { "测量精度为\($0.precision)" } ?? "")
  }
}
