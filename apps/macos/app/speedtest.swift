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
  let httpStatus: Int
}

@MainActor final class ExitSpeedTests: ObservableObject {
  static let concurrency = 4
  static let defaultGroupURL = "https://www.apple.com/robots.txt"

  struct ProfileVersion: Hashable, Identifiable {
    let revision: String
    let id = UUID()
  }

  struct Key: Hashable {
    let kind: ExitTestKind
    let tag: String
    var group: String? = nil
  }

  private struct Job: Hashable {
    let profile: ProfileVersion
    let kind: ExitTestKind
    let tag: String
    let url: String
  }

  enum Measurement {
    case latency(ExitLatency)
    case bandwidth(ExitSpeedReport)
  }

  enum Phase { case queued, running }

  struct Sample {
    let profile: ProfileVersion
    let url: String
    let date: Date
    let result: Result<Measurement, Error>
  }

  @Published var kind = ExitTestKind.latency
  @Published var latencyURL = ""
  @Published var configURL = ""
  @Published private(set) var groupURLs: [String: String] = [:]
  @Published private(set) var profile: ProfileVersion?
  @Published private(set) var activity: [Key: Phase] = [:]
  @Published private var samples: [Key: Sample] = [:]
  private var pending: ArraySlice<Job> = []
  private var running: Set<Job> = []
  private var recipients: [Job: [Key]] = [:]
  private var subscriptionID: String?
  private let reloadProfile: () async -> Void

  init(reloadProfile: @escaping () async -> Void) { self.reloadProfile = reloadProfile }

  func useProfile(_ revision: String?, subscriptionID: String? = nil, groups: [ProxyGroup] = []) {
    guard revision != profile?.revision || self.subscriptionID != subscriptionID else { return }
    if subscriptionID == nil || subscriptionID != self.subscriptionID {
      groupURLs.removeAll()
    } else {
      let tags = Set(groups.map(\.tag))
      groupURLs = groupURLs.filter { tags.contains($0.key) }
    }
    self.subscriptionID = subscriptionID
    resetMeasurements(to: revision.map { ProfileVersion(revision: $0) })
  }

  private func resetMeasurements(to version: ProfileVersion?) {
    // 已派发的任务在结束前仍占用并发名额，但不再向当前界面返回结果。
    profile = version
    pending = []
    recipients.removeAll()
    samples.removeAll()
    activity.removeAll()
  }

  var target: String {
    (kind == .latency ? latencyURL : configURL).trimmingCharacters(in: .whitespacesAndNewlines)
  }

  func key(for node: NodeSummary?) -> Key { Key(kind: kind, tag: node?.tag ?? "direct") }

  func sample(for key: Key, url: String) -> Sample? {
    guard let sample = samples[key], sample.profile == profile, sample.url == url else { return nil }
    return sample
  }

  func enqueue(_ nodes: [NodeSummary?], profile: ProfileVersion?) {
    enqueue(nodes, kind: kind, url: target, group: nil, profile: profile)
  }

  func target(for group: String) -> String {
    groupURLs[group] ?? Self.defaultGroupURL
  }

  func setGroupURL(_ text: String, for group: String, profile expected: ProfileVersion) async throws {
    let url = text.trimmingCharacters(in: .whitespacesAndNewlines)
    if !url.isEmpty { _ = try await call(["validate-latency-url"], url) }
    guard profile == expected, !isTesting(group: group) else {
      throw NSError(domain: "wayloom", code: 1, userInfo: [
        NSLocalizedDescriptionKey: "配置或测速状态已变化，请重新打开网址设置。"])
    }
    groupURLs[group] = url.isEmpty ? nil : url
  }

  func isTesting(group: String) -> Bool { activity.keys.contains { $0.group == group } }

  func enqueueGroup(_ group: String, nodes: [NodeSummary?], profile: ProfileVersion?) {
    guard !isTesting(group: group) else { return }
    enqueue(nodes, kind: .latency, url: target(for: group), group: group, profile: profile)
  }

  private func enqueue(_ nodes: [NodeSummary?], kind: ExitTestKind, url: String, group: String?,
                       profile: ProfileVersion?) {
    guard let profile, profile == self.profile else { return }
    for node in nodes {
      let job = Job(profile: profile, kind: kind, tag: node?.tag ?? "direct", url: url)
      let key = Key(kind: kind, tag: job.tag, group: group)
      guard activity[key] == nil else { continue }
      // 两个组同时测同一节点和网址时复用请求，结果只发给实际点过的组。
      if recipients[job] == nil { pending.append(job) }
      recipients[job, default: []].append(key)
      activity[key] = running.contains(job) ? .running : .queued
    }
    startPending()
  }

  private func startPending() {
    while running.count < Self.concurrency, let job = pending.popFirst() {
      running.insert(job)
      for key in recipients[job] ?? [] { activity[key] = .running }
      Task { await measure(job) }
    }
  }

  private func measure(_ job: Job) async {
    defer { running.remove(job); startPending() }
    guard job.profile == profile else { return }
    struct Request: Encodable {
      let kind, tag, revision: String
      let url: String?
    }
    let result: Result<Measurement, Error>
    do {
      let request = Request(kind: job.kind == .latency ? "latency" : "bandwidth", tag: job.tag,
                            revision: job.profile.revision, url: job.url.isEmpty ? nil : job.url)
      let payload = try JSONEncoder().encode(request)
      let response = try await call(["panel-exit-test"], String(decoding: payload, as: UTF8.self))
      guard job.profile == profile else { return }
      if response == "null" {
        resetMeasurements(to: nil)
        await reloadProfile()
        return
      }
      let data = Data(response.utf8)
      let decoder = JSONDecoder()
      decoder.keyDecodingStrategy = .convertFromSnakeCase
      switch job.kind {
      case .latency:
        let report = try decoder.decode(ExitLatency.self, from: data)
        guard report.node == job.tag else { throw URLError(.cannotParseResponse) }
        result = .success(.latency(report))
      case .bandwidth:
        let report = try decoder.decode(ExitSpeedReport.self, from: data)
        guard report.node == job.tag else { throw URLError(.cannotParseResponse) }
        result = .success(.bandwidth(report))
      }
    } catch {
      result = .failure(error)
    }
    guard job.profile == profile else { return }
    let sample = Sample(profile: job.profile, url: job.url, date: .now, result: result)
    for key in recipients.removeValue(forKey: job) ?? [] {
      samples[key] = sample
      activity[key] = nil
    }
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
    tests.activity.compactMap { $0.key.group == nil && $0.key.kind == tests.kind ? $0.value : nil }
  }

  var body: some View {
    let profile = tests.profile
    ScrollView {
      VStack(alignment: .leading, spacing: 20) {
        PageHeader(title: "出口测速", subtitle: "通过本机直连或指定节点测量网络表现") {
          Button("全部\(tests.kind.action)") { tests.enqueue(nodes, profile: profile) }
            .buttonStyle(ProminentActionStyle())
            .disabled(tests.profile == nil || nodes.allSatisfy { tests.activity[tests.key(for: $0)] != nil })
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
    let profile = tests.profile
    let key = tests.key(for: node)
    let sample = tests.sample(for: key, url: tests.target)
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
      Button { tests.enqueue([node], profile: profile) } label: {
        if phase == .running {
          ProgressView().controlSize(.small).frame(minWidth: 36)
        } else {
          Text(tests.kind.action).frame(minWidth: 36)
        }
      }
      .buttonStyle(QuietActionStyle())
      .disabled(phase != nil || tests.profile == nil)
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
