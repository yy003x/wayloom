import SwiftUI

struct URLTestOptions: Codable {
  let url: String
  let interval, tolerance: Int
}

struct NodeOptions: Codable, Equatable {
  var method: String?
  var tls: Bool?
  var server_name: String?
  var alpn: [String]?
  var fingerprint: String?
  var reality_key: String?
  var short_id: String?
  var flow: String?
  var transport: String?
  var path: String?
  var host: String?
  var grpc_service: String?
  var udp: Bool?
  var tcp_fast_open: Bool?
}

struct SubscriptionInfo: Codable {
  let id: String
  var url: String?
  let updated: UInt64
  let nodes: [String]
  let groups: [String]
  var template: String?
  var separate_local_rules: Bool?
  var date: Date { Date(timeIntervalSince1970: TimeInterval(updated)) }
}

struct RuleTemplatePicker: View {
  @Binding var value: String
  let original: String
  var body: some View {
    Picker("分流规则", selection: $value) {
      Text(original).tag("original")
      Text("局域网直连，其余走代理").tag("basic")
      Text("局域网和中国大陆直连，其余走代理").tag("china")
    }
  }
}

private struct ImportPayload: Encodable {
  var data: String
  var url: String?
  var refresh: Bool
  var template: String
  var base: String?
  var source_id: String?
  var credentials: [String: String] = [:]
  var keep_local: [String]?
  func json() throws -> String { String(decoding: try JSONEncoder().encode(self), as: UTF8.self) }
}

private struct ImportPreview: Decodable {
  struct Endpoint: Decodable {
    let tag, server, username, account: String
    let port: Int
    let `protocol`: String
  }
  struct LegacyRule: Decodable, Identifiable {
    let id: String
    let rule: RuleDraft
    var summary: String {
      let matches = rule.domains + rule.suffixes + rule.keywords + rule.cidrs + rule.ruleSets
      return (matches + [rule.network].compactMap { $0 }).joined(separator: "、") + " → " +
        (rule.action == "reject" ? "拒绝" : rule.outbound)
    }
  }
  let base, format, fallback: String
  let nodes, groups, rules, local_rules: Int
  let issues, names: [String]
  let missing: [Endpoint]
  let legacy_rules: [LegacyRule]
}

private func previewImport(_ request: ImportPayload) async throws -> (ImportPayload, ImportPreview) {
  var payload = request
  let output = try await call(["import-preview"], payload.json())
  let preview = try JSONDecoder().decode(ImportPreview.self, from: Data(output.utf8))
  payload.base = preview.base
  return (payload, preview)
}

private func prepareImport(file: URL?, url: String, refresh: Bool, source: String?, template: String) async throws
  -> (ImportPayload, ImportPreview) {
  let text: String
  if let file {
    let handle = try FileHandle(forReadingFrom: file)
    defer { try? handle.close() }
    let bytes = try handle.read(upToCount: 4_194_305) ?? Data()
    guard bytes.count <= 4_194_304, let source = String(data: bytes, encoding: .utf8) else {
      throw CocoaError(.fileReadInapplicableStringEncoding, userInfo: [
        NSLocalizedDescriptionKey: "请选择 4 MiB 以内的 UTF-8 JSON 或 YAML 文件"])
    }
    text = source
  } else {
    if refresh {
      guard let source else { throw URLError(.resourceUnavailable) }
      text = try await call(["subscription-fetch", "--refresh", source] + (url.isEmpty ? [] : ["--url-stdin"]),
                            url.isEmpty ? nil : url)
    } else {
      text = try await call(["subscription-fetch"], url)
    }
  }
  return try await previewImport(ImportPayload(data: text, url: file == nil && !url.isEmpty ? url : nil,
                                               refresh: refresh, template: template, source_id: refresh ? source : nil))
}

extension Model {
  func refreshSubscriptionIfDue() async {
    guard let source = subscription, source.url != nil, !busy, !settingsChanged, !editingConfiguration,
      subscriptionDailyRefresh,
      Date().timeIntervalSince(source.date) >= 86_400 else { return }
    let attemptKey = "subscriptionAttempt." + source.id
    do {
      let previous = try PanelFile.activity.read()[attemptKey] as? Double ?? 0
      let now = Date().timeIntervalSince1970
      guard now - previous > 3600 else { return }
      try PanelFile.activity.set(now, for: attemptKey)
    } catch {
      self.error = "无法保存订阅更新状态。\(error.localizedDescription)"
      return
    }
    busy = true
    busyLabel = "正在更新订阅…"
    defer { busy = false; busyLabel = "" }
    do {
      let (payload, preview) = try await prepareImport(file: nil, url: "", refresh: true, source: source.id, template: "original")
      guard preview.issues.isEmpty else {
        error = "订阅更新需要确认，请打开「订阅管理」查看兼容性问题。"
        return
      }
      guard !settingsChanged, !editingConfiguration else { return }
      notice = try await call(["import-apply"], payload.json())
      await load()
      await refresh()
    } catch { self.error = "订阅更新失败。\(error.localizedDescription)" }
  }
}

struct ImportSheet: View {
  @ObservedObject var m: Model
  let file: URL?
  @Environment(\.dismiss) private var dismiss
  @State private var url = ""
  @State private var refresh: Bool
  @State private var policy = "original"
  @State private var result: (ImportPayload, ImportPreview)?
  @State private var working = false
  @State private var problem = ""
  @State private var credentials: [String: String] = [:]
  @State private var retained: Set<String> = []

  init(m: Model, file: URL?) {
    self.m = m
    self.file = file
    _refresh = State(initialValue: file == nil && m.subscription != nil)
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      Text(file == nil ? "订阅管理" : "导入配置").font(.title2.bold())
      if let file {
        Label(file.lastPathComponent, systemImage: "doc.text")
      } else {
        if let source = m.subscription {
          Picker("来源", selection: $refresh) {
            Text("更新当前订阅").tag(true)
            Text("更换订阅").tag(false)
          }.pickerStyle(.segmented)
          Text("上次更新 \(source.date.formatted())").font(.caption).foregroundStyle(.secondary)
          Toggle("每天自动更新（Wayloom 运行时）", isOn: Binding(
            get: { m.subscriptionDailyRefresh }, set: m.setSubscriptionDailyRefresh))
        }
        if !refresh || m.subscription?.url == nil {
          SecureField(refresh ? "补填原 HTTPS 订阅地址" : "HTTPS 订阅地址", text: $url).textFieldStyle(.roundedBorder)
        }
      }
      if !refresh { RuleTemplatePicker(value: $policy, original: "使用导入规则（仅节点时采用基础模板）") }
      Text(refresh ? "保留个人规则、本地添加的节点和当前可用的出口选择。" : "导入会替换节点、出口组和基础规则。保留个人规则、本机端口、DNS 和流量入口。")
        .font(.callout).foregroundStyle(.secondary)
      if let (_, preview) = result {
        Divider()
        Text("\(preview.format) · \(preview.nodes) 个节点 · \(preview.groups) 个出口组")
          .font(.headline)
        Text("\(preview.rules) 条基础规则，\(preview.local_rules) 条个人规则。默认出口 \(m.displayName(preview.fallback))。")
        if !preview.names.isEmpty {
          Text(preview.names.joined(separator: "、")).lineLimit(3).foregroundStyle(.secondary)
        }
        if !preview.missing.isEmpty || !preview.legacy_rules.isEmpty {
          ScrollView {
            VStack(alignment: .leading) {
              if !preview.legacy_rules.isEmpty {
                Text("勾选要保留的个人规则，其余将随旧订阅移除。").font(.callout)
              }
              ForEach(preview.legacy_rules) { entry in
                Toggle(entry.summary, isOn: Binding(get: { retained.contains(entry.id) }, set: {
                  if $0 { retained.insert(entry.id) } else { retained.remove(entry.id) }
                }))
              }
              ForEach(preview.missing, id: \.account) { node in
                Text("\(node.tag) · \(node.username.isEmpty ? "" : node.username + "@")\(node.server):\(node.port)")
                SecureField(node.protocol == "vless" ? "UUID" : "密码", text: Binding(
                  get: { credentials[node.account] ?? "" }, set: { credentials[node.account] = $0 }))
                  .textFieldStyle(.roundedBorder)
              }
            }
          }.frame(maxHeight: 190)
        }
        if !preview.issues.isEmpty {
          ScrollView { Text(preview.issues.joined(separator: "\n")).frame(maxWidth: .infinity, alignment: .leading) }
            .frame(maxHeight: 140).foregroundStyle(Brand.rose).textSelection(.enabled)
        }
      }
      if !problem.isEmpty { Text(problem).foregroundStyle(Brand.rose).textSelection(.enabled) }
      HStack {
        Spacer()
        Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
        Button(working ? "处理中…" : "预览") { preview() }
          .disabled(working || (file == nil && (!refresh || m.subscription?.url == nil) && url.isEmpty))
        Button("应用配置") { apply() }
          .buttonStyle(ProminentActionStyle())
          .disabled(working || m.busy || result?.1.issues.isEmpty != true ||
                    (result?.1.legacy_rules.isEmpty == false && Set(result?.0.keep_local ?? []) != retained))
      }
    }
    .disabled(working).padding(24).frame(width: 540)
    .onChange(of: url) { invalidate() }.onChange(of: refresh) { url = ""; invalidate() }
    .onChange(of: policy) { invalidate() }
    .task { if file != nil { preview() } }
  }

  private func invalidate() { result = nil; problem = ""; credentials = [:]; retained = [] }
  private func preview() {
    problem = ""
    working = true
    Task {
      defer { working = false }
      do {
        if let (request, previous) = result {
          var payload = request
          payload.credentials.merge(credentials.filter { !$0.value.isEmpty }) { _, value in value }
          if !previous.legacy_rules.isEmpty { payload.keep_local = Array(retained) }
          result = try await previewImport(payload)
        } else {
          result = try await prepareImport(file: file, url: url, refresh: refresh, source: m.subscription?.id, template: policy)
        }
      } catch { invalidate(); problem = error.localizedDescription }
    }
  }
  private func apply() {
    guard let (payload, preview) = result, preview.issues.isEmpty, !m.busy else { return }
    working = true
    m.busy = true
    m.busyLabel = "正在应用配置…"
    Task {
      defer { working = false; m.busy = false; m.busyLabel = "" }
      do {
        m.notice = try await call(["import-apply"], payload.json())
        await m.load()
        await m.refresh()
        dismiss()
      } catch { problem = error.localizedDescription }
    }
  }
}
