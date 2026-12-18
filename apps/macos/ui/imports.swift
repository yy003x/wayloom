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
  var mode: RoutingMode?
  var base: String?
  var source_id: String?
  var confirm_empty = false
  var credentials: [String: String] = [:]
  func json() throws -> String { String(decoding: try JSONEncoder().encode(self), as: UTF8.self) }
}

private struct ImportPreview: Decodable {
  struct Endpoint: Decodable {
    let tag, server, username, account: String
    let port: Int
    let `protocol`: String
  }
  let base, format, fallback: String
  let selection_default, selection_live, selection_note: String?
  let mode: RoutingMode
  let nodes, groups, rules, local_rules, effective_rules: Int
  let internal_rules, system_rules: Int
  let empty_refresh: Bool
  let issues, names: [String]
  let missing: [Endpoint]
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
      text = try await call(["subscription-fetch", "--refresh", source])
    } else {
      text = try await call(["subscription-fetch"], url)
    }
  }
  return try await previewImport(ImportPayload(data: text, url: file == nil && !url.isEmpty ? url : nil,
                                               refresh: refresh, template: template, source_id: refresh ? source : nil))
}

extension Model {
  func refreshSubscriptionIfDue() async {
    guard subscriptionDailyRefresh, !busy, !settingsChanged, !editingConfiguration else { return }
    struct Source: Decodable { let id: String; let updated: Double }
    let source: Source
    do {
      let current = try await call(["subscription-status"])
      guard let saved = try JSONDecoder().decode(Source?.self, from: Data(current.utf8)),
        subscriptionDailyRefresh, !busy, !settingsChanged, !editingConfiguration,
        Date().timeIntervalSince1970 - saved.updated >= 86_400 else { return }
      source = saved
    } catch { self.error = "读取当前订阅失败。\(error.localizedDescription)"; return }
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
      guard preview.issues.isEmpty, !preview.empty_refresh else {
        error = "订阅更新需要确认，请打开「订阅管理」查看导入预览。"
        return
      }
      guard subscriptionDailyRefresh, !settingsChanged, !editingConfiguration else { return }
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
        if !refresh {
          SecureField("HTTPS 订阅地址", text: $url).textFieldStyle(.roundedBorder)
        }
      }
      if !refresh { RuleTemplatePicker(value: $policy, original: "使用导入规则（仅节点时采用基础模板）") }
      Text(refresh ? "保留个人规则、本地添加的节点和当前可用的出口选择。" : "导入会替换节点、出口组和基础规则。保留个人规则、本机端口、DNS 和流量入口。")
        .font(.callout).foregroundStyle(.secondary)
      if let (_, preview) = result {
        Divider()
        Text("\(preview.format) · \(preview.nodes) 个节点 · \(preview.groups) 个出口组")
          .font(.headline)
        Picker("应用后的代理模式", selection: Binding(get: { preview.mode }, set: { previewMode($0) })) {
          ForEach(RoutingMode.allCases) { Text($0.title).tag($0) }
        }.pickerStyle(.segmented)
        Text("个人 \(preview.local_rules) 条、公司 \(preview.internal_rules) 条、导入 \(preview.rules) 条、系统 \(preview.system_rules) 条。当前模式生效 \(preview.effective_rules) 条。")
        if let member = preview.selection_default {
          Text("兜底出口跟随运行时选择。配置默认成员为「\(member)」。")
          if let live = preview.selection_live {
            Text("预览时运行成员为「\(live)」。")
          } else if let note = preview.selection_note {
            Text("运行选择不可用（\(note)）。").foregroundStyle(.secondary)
          }
        } else {
          Text("兜底出口为「\(preview.fallback)」。")
        }
        if !preview.names.isEmpty {
          Text(preview.names.joined(separator: "、")).lineLimit(3).foregroundStyle(.secondary)
        }
        if !preview.missing.isEmpty {
          ScrollView {
            VStack(alignment: .leading) {
              ForEach(preview.missing, id: \.account) { node in
                Text("\(node.tag) · \(node.username.isEmpty ? "" : node.username + "@")\(node.server):\(node.port)")
                SecureField(node.protocol == "vless" ? "UUID" : "密码", text: Binding(
                  get: { credentials[node.account] ?? "" }, set: { credentials[node.account] = $0 }))
                  .textFieldStyle(.roundedBorder)
              }
            }
          }.frame(maxHeight: 190)
        }
        if preview.empty_refresh { Text("订阅返回了空列表。继续将移除该订阅的已有节点。").foregroundStyle(Brand.rose) }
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
          .disabled(working || (file == nil && !refresh && url.isEmpty))
        Button(result?.1.empty_refresh == true ? "确认移除订阅节点" : "应用配置") { apply() }
          .buttonStyle(ProminentActionStyle())
          .disabled(working || m.busy || result?.1.issues.isEmpty != true)
      }
    }
    .disabled(working).padding(24).frame(width: 540)
    .onChange(of: url) { invalidate() }.onChange(of: refresh) { url = ""; invalidate() }
    .onChange(of: policy) { invalidate() }
    .task { if file != nil { preview() } }
  }

  private func invalidate() { result = nil; problem = ""; credentials = [:] }
  private func previewMode(_ mode: RoutingMode) {
    guard var current = result else { return }
    current.0.mode = mode
    result = current
    preview()
  }

  private func preview() {
    problem = ""
    working = true
    Task {
      defer { working = false }
      do {
        if let (request, _) = result {
          var payload = request
          payload.credentials.merge(credentials.filter { !$0.value.isEmpty }) { _, value in value }
          result = try await previewImport(payload)
        } else {
          result = try await prepareImport(file: file, url: url, refresh: refresh, source: m.subscription?.id, template: policy)
        }
      } catch { invalidate(); problem = error.localizedDescription }
    }
  }
  private func apply() {
    guard let (previewed, preview) = result, preview.issues.isEmpty, !m.busy else { return }
    var payload = previewed
    payload.confirm_empty = preview.empty_refresh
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
