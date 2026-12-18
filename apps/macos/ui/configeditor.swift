import SwiftUI

struct ProfileDraft: Identifiable, Codable {
  var id = UUID()
  private(set) var base = ""
  var mode = "rule"
  var tun = false
  var systemProxy = false
  var mixedPort = 2080
  var apiPort = 2081
  var dns: DNSDraft? = nil
  var lanProbeDomains: [String] = []
  var realIPDomains: [String] = []
  var tunChecks = TunChecksDraft()
  var nodes: [NodeDraft] = []
  var groups: [GroupDraft] = []
  var rules: [RuleDraft] = []
  var internalRules: [RuleDraft] = []
  var systemRules: [RuleDraft] = []
  var localRules: [RuleDraft] {
    get { rules.filter { $0.source != "import" } }
    set { rules = newValue + importedRules }
  }
  var importedRules: [RuleDraft] {
    get { rules.filter { $0.source == "import" } }
    set { rules = localRules + newValue }
  }
  var serviceGroups: [String: String]?
  var serviceRules: [RuleDraft]?
  var subscription: SubscriptionInfo?
  var selected: String? = nil
  var finalOutbound = "direct"

  enum CodingKeys: String, CodingKey {
    case mode, tun
    case systemProxy = "system_proxy"
    case mixedPort = "mixed_port"
    case apiPort = "api_port"
    case dns
    case lanProbeDomains = "lan_probe_domains"
    case realIPDomains = "real_ip_domains"
    case tunChecks = "tun_checks"
    case nodes, groups, rules, selected
    case internalRules = "internal_rules"
    case systemRules = "system_rules"
    case serviceGroups = "service_groups"
    case serviceRules = "service_rules"
    case subscription
    case finalOutbound = "final"
  }

  init() {}
  private enum LegacyKeys: String, CodingKey { case localRules = "local_rules" }

  init(text: String) throws {
    guard let data = text.data(using: .utf8) else {
      throw NSError(
        domain: "wayloom", code: 1,
        userInfo: [NSLocalizedDescriptionKey: "配置不是有效的 UTF-8 文本"])
    }
    self = try JSONDecoder().decode(ProfileDraft.self, from: data)
    base = text
  }

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    mode = try container.decodeIfPresent(String.self, forKey: .mode) ?? "rule"
    tun = try container.decodeIfPresent(Bool.self, forKey: .tun) ?? false
    systemProxy = try container.decodeIfPresent(Bool.self, forKey: .systemProxy) ?? false
    mixedPort = try container.decodeIfPresent(Int.self, forKey: .mixedPort) ?? 2080
    apiPort = try container.decodeIfPresent(Int.self, forKey: .apiPort) ?? 2081
    dns = try container.decodeIfPresent(DNSDraft.self, forKey: .dns)
    lanProbeDomains = try container.decodeIfPresent([String].self, forKey: .lanProbeDomains) ?? []
    realIPDomains = try container.decodeIfPresent([String].self, forKey: .realIPDomains) ?? []
    tunChecks = try container.decodeIfPresent(TunChecksDraft.self, forKey: .tunChecks)
      ?? TunChecksDraft()
    nodes = try container.decodeIfPresent([NodeDraft].self, forKey: .nodes) ?? []
    groups = try container.decodeIfPresent([GroupDraft].self, forKey: .groups) ?? []
    rules = try container.decodeIfPresent([RuleDraft].self, forKey: .rules) ?? []
    internalRules = try container.decodeIfPresent([RuleDraft].self, forKey: .internalRules) ?? []
    systemRules = try container.decodeIfPresent([RuleDraft].self, forKey: .systemRules) ?? []
    let legacy = try decoder.container(keyedBy: LegacyKeys.self)
    if legacy.contains(.localRules) || (!container.contains(.internalRules) && !container.contains(.systemRules)) {
      for i in rules.indices where rules[i].source == nil { rules[i].source = "import" }
    }
    let previous = try legacy.decodeIfPresent([RuleDraft].self, forKey: .localRules) ?? []
    rules.insert(contentsOf: previous.filter { $0.corpRulesTag == nil }, at: 0)
    internalRules.insert(contentsOf: previous.filter { $0.corpRulesTag != nil }, at: 0)
    serviceGroups = try container.decodeIfPresent([String: String].self, forKey: .serviceGroups)
    serviceRules = try container.decodeIfPresent([RuleDraft].self, forKey: .serviceRules)
    subscription = try container.decodeIfPresent(SubscriptionInfo.self, forKey: .subscription)
    selected = try container.decodeIfPresent(String.self, forKey: .selected)
    finalOutbound = try container.decodeIfPresent(String.self, forKey: .finalOutbound) ?? "direct"
  }

  var nodeTags: [String] { nodes.map(\.tag) }
  var allOutboundTags: [String] { ["direct", "selected"] + nodeTags + groups.map(\.tag) }
  var groupChoices: [String] { ["direct"] + nodeTags }

  func jsonText() throws -> String {
    let encoder = JSONEncoder()
    encoder.outputFormatting = [.prettyPrinted, .withoutEscapingSlashes]
    return String(decoding: try encoder.encode(self), as: UTF8.self)
  }
}

struct DNSDraft: Codable {
  static let defaultServer = "223.5.5.5"
  var type: String
  var server: String

  enum CodingKeys: String, CodingKey { case type, server }

  init(type: String, server: String) {
    self.type = type
    self.server = server
  }

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    type = try container.decodeIfPresent(String.self, forKey: .type) ?? "udp"
    server = try container.decodeIfPresent(String.self, forKey: .server) ?? Self.defaultServer
  }

  func encode(to encoder: Encoder) throws {
    var container = encoder.container(keyedBy: CodingKeys.self)
    try container.encode(type, forKey: .type)
    // 在编辑器内切换选项时保留手填地址，跟随网络的配置只保存解析方式。
    if type != "local" { try container.encode(server, forKey: .server) }
  }
}

struct TunChecksDraft: Codable {
  var required: [String] = []
  var companyURL: String? = nil
  var overseasURL: String? = nil
  var domesticURL: String? = nil
  var publicURL = "https://www.apple.com/robots.txt"

  enum CodingKeys: String, CodingKey {
    case required
    case companyURL = "company_url"
    case overseasURL = "overseas_url"
    case domesticURL = "domestic_url"
    case publicURL = "public_url"
  }

  init() {}

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    required = try container.decodeIfPresent([String].self, forKey: .required) ?? []
    companyURL = try container.decodeIfPresent(String.self, forKey: .companyURL)
    overseasURL = try container.decodeIfPresent(String.self, forKey: .overseasURL)
    domesticURL = try container.decodeIfPresent(String.self, forKey: .domesticURL)
    publicURL =
      try container.decodeIfPresent(String.self, forKey: .publicURL)
      ?? "https://www.apple.com/robots.txt"
  }
}

struct NodeDraft: Identifiable, Codable {
  var id = UUID()
  var tag = ""
  var label = ""
  var server = ""
  var port = 1080
  var username = ""
  var kind = "socks5"
  var options: NodeOptions?
  var password: String? = nil

  enum CodingKeys: String, CodingKey {
    case tag, label, server, port, username, password
    case kind = "protocol"
    case options
  }

  init() {}

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    tag = try container.decodeIfPresent(String.self, forKey: .tag) ?? ""
    label = try container.decodeIfPresent(String.self, forKey: .label) ?? ""
    server = try container.decodeIfPresent(String.self, forKey: .server) ?? ""
    port = try container.decodeIfPresent(Int.self, forKey: .port) ?? 1080
    username = try container.decodeIfPresent(String.self, forKey: .username) ?? ""
    kind = try container.decodeIfPresent(String.self, forKey: .kind) ?? "socks5"
    options = try container.decodeIfPresent(NodeOptions.self, forKey: .options)
    password = try container.decodeIfPresent(String.self, forKey: .password)
  }
}

struct GroupDraft: Identifiable, Codable {
  var id = UUID()
  var tag = ""
  var label = ""
  var outbounds: [String] = ["direct"]
  var selected = "direct"
  var urlTest: URLTestOptions?

  enum CodingKeys: String, CodingKey {
    case tag, label, outbounds, selected
    case urlTest = "url_test"
  }

  init() {}

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    tag = try container.decodeIfPresent(String.self, forKey: .tag) ?? ""
    label = try container.decodeIfPresent(String.self, forKey: .label) ?? ""
    outbounds = try container.decodeIfPresent([String].self, forKey: .outbounds) ?? ["direct"]
    selected = try container.decodeIfPresent(String.self, forKey: .selected) ?? outbounds.first ?? "direct"
    urlTest = try container.decodeIfPresent(URLTestOptions.self, forKey: .urlTest)
  }
}

struct RuleDraft: Identifiable, Codable {
  var source: String?
  var id = UUID()
  var label = ""
  var domains: [String] = []
  var suffixes: [String] = []
  var keywords: [String] = []
  var cidrs: [String] = []
  var ruleSets: [String] = []
  var network: String? = nil
  var corpRulesTag: String?
  var noResolve: Bool?
  var action = "route" {
    didSet {
      if action == "reject" { outbound = "" }
      else if outbound.isEmpty { outbound = "direct" }
    }
  }
  var outbound = "direct"

  enum CodingKeys: String, CodingKey {
    case label
    case domains = "domain"
    case suffixes = "domain_suffix"
    case keywords = "domain_keyword"
    case cidrs = "ip_cidr"
    case ruleSets = "rule_set"
    case network, action, outbound, source
    case noResolve = "no_resolve"
    case corpRulesTag = "corplink_rules_tag"
  }

  init() {}

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    label = try container.decodeIfPresent(String.self, forKey: .label) ?? ""
    domains = try container.decodeIfPresent([String].self, forKey: .domains) ?? []
    suffixes = try container.decodeIfPresent([String].self, forKey: .suffixes) ?? []
    keywords = try container.decodeIfPresent([String].self, forKey: .keywords) ?? []
    cidrs = try container.decodeIfPresent([String].self, forKey: .cidrs) ?? []
    ruleSets = try container.decodeIfPresent([String].self, forKey: .ruleSets) ?? []
    network = try container.decodeIfPresent(String.self, forKey: .network)
    corpRulesTag = try container.decodeIfPresent(String.self, forKey: .corpRulesTag)
    source = try container.decodeIfPresent(String.self, forKey: .source)
    noResolve = try container.decodeIfPresent(Bool.self, forKey: .noResolve)
    action = try container.decodeIfPresent(String.self, forKey: .action) ?? "route"
    outbound = try container.decodeIfPresent(String.self, forKey: .outbound) ?? ""
  }
}

private enum EditorTab: String, CaseIterable, Identifiable {
  case basic = "基础"
  case nodes = "节点"
  case groups = "出口组"
  case rules = "规则"

  var id: Self { self }

  var icon: String {
    switch self {
    case .basic: "gearshape"
    case .nodes: "server.rack"
    case .groups: "square.stack.3d.up"
    case .rules: "list.bullet.rectangle"
    }
  }
}

struct ConfigEditorSheet: View {
  @ObservedObject var m: Model
  @State var draft: ProfileDraft
  @Environment(\.dismiss) private var dismiss
  @State private var tab: EditorTab = .basic
  @State private var saving = false
  @State private var localError = ""
  @State private var policy: String
  @State private var personalRules: Bool
  @State private var liveSelections: [String: String] = [:]
  @State private var selectionError = ""

  init(m: Model, draft: ProfileDraft) {
    self.m = m
    _draft = State(initialValue: draft)
    _policy = State(initialValue: "original")
    _personalRules = State(initialValue: true)
  }

  var body: some View {
    VStack(spacing: 0) {
      HStack(spacing: 11) {
        Image(systemName: "slider.horizontal.3")
          .font(.system(size: 16, weight: .semibold))
          .foregroundStyle(Brand.violet)
          .frame(width: 36, height: 36)
          .background(Brand.violet.opacity(0.12), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        VStack(alignment: .leading, spacing: 2) {
          Text("可视化编辑 profile.json").font(.title3.bold())
          Text("保存后由本机内核校验，并按现有流程应用")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        Spacer()
        Button {
          dismiss()
        } label: {
          Image(systemName: "xmark").font(.system(size: 11, weight: .bold))
        }
        .buttonStyle(.plain)
        .foregroundStyle(.secondary)
      }
      .padding(.horizontal, 22)
      .padding(.vertical, 16)

      Picker("", selection: $tab) {
        ForEach(EditorTab.allCases) { item in
          Label(item.rawValue, systemImage: item.icon).tag(item)
        }
      }
      .pickerStyle(.segmented)
      .labelsHidden()
      .padding(.horizontal, 22)
      .padding(.bottom, 12)

      Divider().opacity(0.45)

      ScrollView {
        Group {
          switch tab {
          case .basic: basicTab
          case .nodes: nodesTab
          case .groups: groupsTab
          case .rules: rulesTab
          }
        }
        .padding(22)
      }

      Divider().opacity(0.45)

      HStack(spacing: 10) {
        if !localError.isEmpty {
          Label(localError, systemImage: "exclamationmark.triangle.fill")
            .font(.caption)
            .foregroundStyle(Brand.rose)
            .lineLimit(2)
        } else {
          Text("\(draft.nodes.count) 个节点 · \(draft.groups.count) 个出口组 · \(draft.rules.count) 条规则")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        Spacer()
        Button("取消") { dismiss() }
          .keyboardShortcut(.cancelAction)
        Button(saving ? "正在保存…" : "保存并应用") { save() }
          .buttonStyle(ProminentActionStyle())
          .disabled(saving)
          .keyboardShortcut(.defaultAction)
      }
      .padding(.horizontal, 22)
      .padding(.vertical, 14)
      .background(.regularMaterial)
    }
    .frame(minWidth: 780, idealWidth: 840, minHeight: 580, idealHeight: 680)
    .disabled(saving)
    .task(id: tab == .groups && m.isRunning && draft.groups.contains { $0.urlTest != nil }) {
      liveSelections = [:]
      selectionError = ""
      guard tab == .groups, m.isRunning, draft.groups.contains(where: { $0.urlTest != nil }) else { return }
      while !Task.isCancelled {
        do {
          let output = try await call(["automatic-selections"])
          guard !Task.isCancelled else { return }
          liveSelections = try JSONDecoder().decode([String: String].self, from: Data(output.utf8))
          selectionError = ""
        } catch {
          guard !Task.isCancelled else { return }
          liveSelections = [:]
          selectionError = error.localizedDescription
        }
        try? await Task.sleep(for: .seconds(5))
      }
    }
    .task {
      if draft.subscription == nil && draft.nodes.isEmpty && draft.rules.isEmpty
        && draft.internalRules.isEmpty && draft.systemRules.isEmpty && draft.serviceGroups == nil && draft.base != "" {
        await applyTemplate("basic", selectRuleMode: false)
      }
    }
    .onChange(of: draft.nodeTags) { old, new in
      guard policy != "original", draft.finalOutbound == "selected",
            draft.selected == nil || draft.selected == old.first else { return }
      draft.selected = new.first(where: { !$0.isEmpty })
    }
  }

  private var basicTab: some View {
    VStack(alignment: .leading, spacing: 16) {
      editorCard("路由与端口", icon: "arrow.triangle.branch", tint: Brand.violet) {
        if draft.subscription == nil {
          RuleTemplatePicker(value: Binding(get: { policy }, set: { value in
            Task { await applyTemplate(value) }
          }), original: "使用草稿规则")
        }
        editorField("代理模式", hint: "rule 按规则分流，global 使用全局出口") {
          Picker("", selection: $draft.mode) {
            ForEach(RoutingMode.allCases) { option in
              Text(option.title).tag(option.rawValue)
            }
          }
          .pickerStyle(.segmented)
          .labelsHidden()
        }
        editorField("默认出口", hint: "未命中任何规则时使用") {
          Picker("", selection: $draft.finalOutbound) {
            ForEach(draft.allOutboundTags, id: \.self) { tag in
              Text(m.displayName(tag)).tag(tag)
            }
          }
          .pickerStyle(.menu)
          .labelsHidden()
          .frame(maxWidth: 260, alignment: .leading)
        }
        editorField("selected 出口", hint: "规则引用 selected 时使用，可留空自动选择") {
          Picker("", selection: selectedBinding) {
            Text("自动").tag("")
            ForEach(draft.allOutboundTags.filter { $0 != "selected" }, id: \.self) { tag in
              Text(m.displayName(tag)).tag(tag)
            }
          }
          .pickerStyle(.menu)
          .labelsHidden()
          .frame(maxWidth: 260, alignment: .leading)
        }
        editorField("监听端口", hint: "mixed 与 Clash API 必须不同且大于 1023") {
          HStack(spacing: 12) {
            labeledNumber("HTTP / SOCKS5", value: $draft.mixedPort)
            labeledNumber("Clash API", value: $draft.apiPort)
          }
        }
      }

      editorCard("DNS", icon: "globe", tint: Brand.sky) {
        editorField("代理上游", hint: "用于解析代理节点域名。本机直连使用当前网络的 DNS。") {
          Picker("", selection: dnsTypeBinding) {
            Text("默认 · UDP \(DNSDraft.defaultServer)").tag("default")
            Text("跟随当前网络").tag("local")
            Text("自定义 UDP").tag("udp")
            Text("自定义 HTTPS").tag("https")
          }
          .pickerStyle(.menu)
          .labelsHidden()
        }
        if let dns = draft.dns, dns.type != "local" {
          editorField("上游服务器 IP") {
            TextField(DNSDraft.defaultServer, text: dnsServerBinding)
              .textFieldStyle(.roundedBorder)
              .frame(maxWidth: 220)
          }
        }
        StringListField(
          title: "局域网探测主机", placeholder: "printer.example.com",
          values: $draft.lanProbeDomains)
        Text("基础和大陆直连模板只向当前网络 DNS 探测列出的完整主机名。HTTP 或 SOCKS5 请求命中内网地址时直连，未命中时继续分流。留空即可关闭探测。")
          .font(.caption).foregroundStyle(.secondary)
        StringListField(
          title: "返回真实 IP 的域名", placeholder: "printer.example.com 或 +.lab.example.com",
          values: $draft.realIPDomains)
        Text("完整域名只匹配自身。+.lab.example.com 匹配 lab.example.com 及其所有子域。留空时沿用默认的 TUN DNS 规则。\n多个例外域名共用同一 IP 时，SSH 等连接可能按最近解析的域名选择出口。请为它们设置同一出口，需要不同出口的域名请移出名单以使用 Fake-IP。")
          .font(.caption)
          .foregroundStyle(.secondary)
      }

      editorCard("TUN 探测目标", icon: "checkmark.seal", tint: Brand.mint) {
        Text("这些网址用于网站诊断。勾选必测后，启动或更新 TUN 时也会校验该网站。")
          .font(.caption)
          .foregroundStyle(.secondary)
        editorField("公司内网", hint: "可留空") {
          TextField("https://git.example.com/robots.txt", text: checkBinding(\.companyURL))
            .textFieldStyle(.roundedBorder)
        }
        editorField("国外", hint: "可留空") {
          TextField("https://www.google.com/robots.txt", text: checkBinding(\.overseasURL))
            .textFieldStyle(.roundedBorder)
        }
        editorField("国内", hint: "可留空") {
          TextField("https://www.baidu.com/robots.txt", text: checkBinding(\.domesticURL))
            .textFieldStyle(.roundedBorder)
        }
        editorField("公网探测", hint: "「本机直连」延迟使用此网址") {
          TextField("https://www.apple.com/robots.txt", text: $draft.tunChecks.publicURL)
            .textFieldStyle(.roundedBorder)
        }
        HStack {
          Text("启动必测").font(.caption)
          ForEach(["company", "overseas", "domestic", "public"], id: \.self) { key in
            Toggle(["company":"公司", "overseas":"国外", "domestic":"国内", "public":"公网"][key]!, isOn: Binding(
              get: { draft.tunChecks.required.contains(key) },
              set: { enabled in
                draft.tunChecks.required.removeAll { $0 == key }
                if enabled { draft.tunChecks.required.append(key) }
              })).toggleStyle(.checkbox)
          }
        }
      }
    }
  }

  private var nodesTab: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack {
        Text("根据服务提供方的信息填写协议和端点。密码和 UUID 保存在个人配置文件中。")
          .font(.callout)
          .foregroundStyle(.secondary)
        Spacer()
        Button {
          draft.nodes.append(NodeDraft())
        } label: {
          Label("添加节点", systemImage: "plus")
        }
        .buttonStyle(QuietActionStyle())
      }
      if draft.nodes.isEmpty {
        EmptyStateView(
          icon: "server.rack", title: "没有节点",
          message: "添加服务提供方的节点，或在「节点规则」导入订阅。")
          .card()
      } else {
        ForEach($draft.nodes) { $node in
          NodeEditor(node: $node) {
            draft.nodes.removeAll { $0.id == node.id }
          }
        }
      }
    }
  }

  private var groupsTab: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack {
        Text("出口组用于在多个节点之间切换。组成员只能引用 direct 或节点。")
          .font(.callout)
          .foregroundStyle(.secondary)
        Spacer()
        Button {
          draft.groups.append(GroupDraft())
        } label: {
          Label("添加出口组", systemImage: "plus")
        }
        .buttonStyle(QuietActionStyle())
      }
      if draft.groups.isEmpty {
        EmptyStateView(
          icon: "square.stack.3d.up", title: "没有出口组",
          message: "可选。规则可以直接引用节点，也可以引用 selected。")
          .card()
      } else {
        ForEach($draft.groups) { $group in
          GroupEditor(group: $group, choices: draft.groupChoices + draft.groups.map(\.tag).filter { $0 != group.tag },
                      liveSelection: liveSelections[group.tag].map(m.displayName), running: m.isRunning) {
            draft.groups.removeAll { $0.id == group.id }
          }
        }
        if !selectionError.isEmpty { Text(selectionError).font(.caption).foregroundStyle(Brand.rose) }
      }
    }
  }

  private var rulesTab: some View {
    let rules = personalRules ? $draft.localRules : $draft.importedRules
    let editable = personalRules
    return VStack(alignment: .leading, spacing: 14) {
      Picker("规则来源", selection: $personalRules) {
        Text("个人规则（优先匹配）").tag(true)
        Text(draft.subscription == nil ? "基础规则" : "订阅规则（随订阅更新）").tag(false)
      }.pickerStyle(.segmented)
      HStack {
        Text("规则按从上到下的顺序匹配；命中后按动作转发或拒绝。")
          .font(.callout)
          .foregroundStyle(.secondary)
        Spacer()
        Button {
          rules.wrappedValue.append(RuleDraft())
        } label: {
          Label("添加规则", systemImage: "plus")
        }
        .buttonStyle(QuietActionStyle())
        .disabled(!editable)
      }
      if rules.wrappedValue.isEmpty {
        EmptyStateView(
          icon: "list.bullet.rectangle", title: "没有分流规则",
          message: "规则模式下，未命中的流量会使用默认出口。")
          .card()
      } else {
        ForEach(Array(rules.wrappedValue.indices), id: \.self) { index in
          if !editable {
            Button("复制为个人规则") {
              var copy = rules.wrappedValue[index]
              copy.id = UUID()
              copy.source = nil
              copy.corpRulesTag = nil
              draft.localRules.insert(copy, at: 0)
              personalRules = true
            }
          }
          RuleEditor(
            rule: rules[index],
            targets: draft.allOutboundTags,
            index: index,
            total: rules.wrappedValue.count,
            onMoveUp: index > 0 ? { rules.wrappedValue.swapAt(index, index - 1) } : nil,
            onMoveDown: index < rules.wrappedValue.count - 1
              ? { rules.wrappedValue.swapAt(index, index + 1) } : nil,
            onDelete: { rules.wrappedValue.remove(at: index) })
            .disabled(!editable)
        }
      }
    }
  }

  private var selectedBinding: Binding<String> {
    Binding(
      get: { draft.selected ?? "" },
      set: { draft.selected = $0.isEmpty ? nil : $0; policy = "original" })
  }

  private var dnsTypeBinding: Binding<String> {
    Binding(
      get: { draft.dns?.type ?? "default" },
      set: { value in
        let server = draft.dns?.server ?? DNSDraft.defaultServer
        draft.dns = value == "default" ? nil : DNSDraft(type: value, server: server)
      })
  }

  private var dnsServerBinding: Binding<String> {
    Binding(
      get: { draft.dns?.server ?? DNSDraft.defaultServer },
      set: { value in
        let type = draft.dns?.type ?? "udp"
        draft.dns = DNSDraft(type: type, server: value)
      })
  }

  private func checkBinding(_ key: WritableKeyPath<TunChecksDraft, String?>) -> Binding<String> {
    Binding(
      get: { draft.tunChecks[keyPath: key] ?? "" },
      set: { draft.tunChecks[keyPath: key] = $0.isEmpty ? nil : $0 })
  }

  private func applyTemplate(_ value: String, selectRuleMode: Bool = true) async {
    guard value != "original" else { policy = value; return }
    saving = true
    defer { saving = false }
    do {
      let text = try await call(["rules-template", value], draft.jsonText())
      let template = try ProfileDraft(text: text)
      if selectRuleMode { draft.mode = RoutingMode.rule.rawValue }
      draft.serviceGroups = template.serviceGroups
      draft.rules = template.rules
      draft.systemRules = template.systemRules
      draft.selected = template.selected
      draft.finalOutbound = template.finalOutbound
      policy = value
      localError = ""
    } catch { localError = error.localizedDescription }
  }

  private func save() {
    localError = ""
    let text: String
    do {
      text = try draft.jsonText()
    } catch {
      localError = "无法序列化配置：\(error.localizedDescription)"
      return
    }
    saving = true
    Task {
      let ok = await m.applyProfileText(text, base: draft.base)
      saving = false
      if ok {
        dismiss()
      } else {
        localError = m.error
      }
    }
  }

  private func editorCard<Content: View>(
    _ title: String, icon: String, tint: Color, @ViewBuilder content: () -> Content
  ) -> some View {
    VStack(alignment: .leading, spacing: 12) {
      CardTitle(title: title, icon: icon, tint: tint)
      content()
    }
    .card()
  }

  private func editorField<Content: View>(
    _ title: String, hint: String? = nil, @ViewBuilder content: () -> Content
  ) -> some View {
    HStack(alignment: .firstTextBaseline, spacing: 14) {
      VStack(alignment: .leading, spacing: 2) {
        Text(title).font(.callout)
        if let hint {
          Text(hint).font(.caption2).foregroundStyle(.secondary)
        }
      }
      .frame(width: 140, alignment: .leading)
      content()
        .frame(maxWidth: .infinity, alignment: .leading)
    }
  }

  private func labeledNumber(_ title: String, value: Binding<Int>) -> some View {
    HStack(spacing: 6) {
      Text(title).font(.caption).foregroundStyle(.secondary)
      TextField("", value: value, format: .number)
        .textFieldStyle(.roundedBorder)
        .frame(width: 86)
    }
  }
}

struct NodeEditor: View {
  @Binding var node: NodeDraft
  let onDelete: () -> Void

  var body: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Image(systemName: "server.rack")
          .font(.system(size: 12, weight: .semibold))
          .foregroundStyle(Brand.sky)
        Text(node.label.isEmpty ? (node.tag.isEmpty ? "新节点" : node.tag) : node.label)
          .font(.callout)
          .fontWeight(.semibold)
        Spacer()
        Button(role: .destructive, action: onDelete) {
          Image(systemName: "trash").font(.system(size: 11))
        }
        .buttonStyle(.plain)
        .foregroundStyle(Brand.rose)
        .help("删除节点")
      }
      HStack(spacing: 10) {
        labeled("tag", text: $node.tag, prompt: "public-proxy")
        labeled("显示名称", text: $node.label, prompt: "可选")
      }
      HStack(alignment: .bottom, spacing: 10) {
        Picker("协议", selection: $node.kind) {
          ForEach(["socks5", "http", "shadowsocks", "trojan", "vless"], id: \.self) {
            Text($0.uppercased()).tag($0)
          }
        }.fixedSize()
          .onChange(of: node.kind) { _, kind in
            if ["socks5", "shadowsocks"].contains(kind) { node.options?.tls = false }
          }
        labeled("服务器", text: $node.server, prompt: "127.0.0.1")
        VStack(alignment: .leading, spacing: 4) {
          Text("端口").font(.caption).foregroundStyle(.secondary)
          TextField("1080", value: $node.port, format: .number)
            .textFieldStyle(.roundedBorder)
            .frame(width: 84)
        }
      }
      HStack(spacing: 10) {
        if ["http", "socks5"].contains(node.kind) {
          labeled("用户名", text: $node.username, prompt: "可选")
        } else if node.kind == "shadowsocks" {
          labeled("加密方式", text: option(\.method), prompt: "aes-256-gcm")
        }
        VStack(alignment: .leading, spacing: 4) {
          Text(node.kind == "vless" ? "UUID" : "密码").font(.caption).foregroundStyle(.secondary)
          SecureField("填写节点密码或 UUID", text: passwordBinding)
            .textFieldStyle(.roundedBorder)
        }
      }
      if ["http", "trojan", "vless"].contains(node.kind) {
        HStack {
          if node.kind != "trojan" {
            Toggle("TLS", isOn: Binding(get: { node.options?.tls ?? false }, set: { enabled in
              var options = node.options ?? NodeOptions()
              options.tls = enabled
              node.options = options
            })).fixedSize()
          }
          if node.options?.tls == true || node.kind == "trojan" {
            labeled("TLS 服务器名称", text: option(\.server_name), prompt: "与证书匹配的域名")
          }
        }
      }
      if node.tag == "corplink" && node.port == 1080 {
        Label("本机飞连出口：TUN 会优先放行 Colima 和飞连控制域名。", systemImage: "shippingbox")
          .font(.caption)
          .foregroundStyle(Brand.violet)
      }
    }
    .card()
    // 端点或 TLS 身份改变时需要重新填写，避免把已有密码发送给新的服务端。
    .onChange(of: [node.tag, node.kind, node.server.lowercased(), String(node.port), node.username]) {
      node.password = nil
    }
    .onChange(of: node.options) { node.password = nil }
  }

  private var passwordBinding: Binding<String> {
    Binding(
      get: { node.password ?? "" },
      set: { node.password = $0.isEmpty ? nil : $0 })
  }

  private func option(_ key: WritableKeyPath<NodeOptions, String?>) -> Binding<String> {
    Binding(get: { node.options?[keyPath: key] ?? "" }, set: { value in
      var options = node.options ?? NodeOptions()
      options[keyPath: key] = value.isEmpty ? nil : value
      node.options = options
    })
  }

  private func labeled(_ title: String, text: Binding<String>, prompt: String) -> some View {
    VStack(alignment: .leading, spacing: 4) {
      Text(title).font(.caption).foregroundStyle(.secondary)
      TextField(prompt, text: text).textFieldStyle(.roundedBorder)
    }
  }
}

struct GroupEditor: View {
  @Binding var group: GroupDraft
  let choices: [String]
  let liveSelection: String?
  let running: Bool
  let onDelete: () -> Void

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack {
        Image(systemName: "square.stack.3d.up")
          .font(.system(size: 12, weight: .semibold))
          .foregroundStyle(Brand.violet)
        Text(group.tag.isEmpty ? "新出口组" : group.tag)
          .font(.callout)
          .fontWeight(.semibold)
        Spacer()
        Button(role: .destructive, action: onDelete) {
          Image(systemName: "trash").font(.system(size: 11))
        }
        .buttonStyle(.plain)
        .foregroundStyle(Brand.rose)
        .help("删除出口组")
      }
      HStack(spacing: 10) {
        VStack(alignment: .leading, spacing: 4) {
          Text("tag").font(.caption).foregroundStyle(.secondary)
          TextField("office", text: $group.tag).textFieldStyle(.roundedBorder)
        }
        if let test = group.urlTest {
          VStack(alignment: .leading, spacing: 4) {
            Text("自动测速选择").font(.caption).foregroundStyle(.secondary)
            Text(liveSelection ?? (running ? "暂无运行时选择" : "代理已停止"))
            Text("每 \(test.interval) 秒 · 容差 \(test.tolerance) 毫秒").font(.caption)
            Text(test.url).font(.caption).textSelection(.enabled)
          }
        } else {
          VStack(alignment: .leading, spacing: 4) {
            Text("当前选中").font(.caption).foregroundStyle(.secondary)
            Picker("", selection: $group.selected) {
              ForEach(group.outbounds.isEmpty ? ["direct"] : group.outbounds, id: \.self) { tag in
                Text(tag).tag(tag)
              }
            }
            .labelsHidden()
            .pickerStyle(.menu)
            .frame(maxWidth: .infinity, alignment: .leading)
          }
        }
      }
      VStack(alignment: .leading, spacing: 5) {
        Text("组成员").font(.caption).foregroundStyle(.secondary)
        ScrollView(.horizontal, showsIndicators: false) {
          HStack(spacing: 6) {
            ForEach(choices, id: \.self) { tag in
              let included = group.outbounds.contains(tag)
              Button {
                toggle(tag)
              } label: {
                HStack(spacing: 4) {
                  Image(systemName: included ? "checkmark" : "plus")
                    .font(.system(size: 8, weight: .bold))
                  Text(tag).font(.system(size: 11, design: .monospaced))
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .foregroundStyle(included ? Brand.violet : .secondary)
                .background(
                  (included ? Brand.violet : Color.secondary).opacity(0.11), in: Capsule())
              }
              .buttonStyle(.plain)
            }
          }
        }
      }
    }
    .card()
  }

  private func toggle(_ tag: String) {
    if let index = group.outbounds.firstIndex(of: tag) {
      group.outbounds.remove(at: index)
      if group.selected == tag {
        group.selected = group.outbounds.first ?? "direct"
      }
    } else {
      group.outbounds.append(tag)
    }
    if group.outbounds.isEmpty {
      group.outbounds = ["direct"]
      group.selected = "direct"
    }
  }
}

struct RuleEditor: View {
  @Binding var rule: RuleDraft
  let targets: [String]
  let index: Int
  let total: Int
  let onMoveUp: (() -> Void)?
  let onMoveDown: (() -> Void)?
  let onDelete: () -> Void

  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack {
        Text("\(index + 1)")
          .font(.system(size: 11, weight: .semibold, design: .monospaced))
          .foregroundStyle(.secondary)
          .frame(width: 24, height: 24)
          .background(Color.primary.opacity(0.06), in: Circle())
        TextField("分类名称（可选）", text: $rule.label)
          .textFieldStyle(.roundedBorder)
        Button(action: { onMoveUp?() }) {
          Image(systemName: "arrow.up").font(.system(size: 10, weight: .semibold))
        }
        .buttonStyle(.plain)
        .disabled(onMoveUp == nil)
        Button(action: { onMoveDown?() }) {
          Image(systemName: "arrow.down").font(.system(size: 10, weight: .semibold))
        }
        .buttonStyle(.plain)
        .disabled(onMoveDown == nil)
        Button(role: .destructive, action: onDelete) {
          Image(systemName: "trash").font(.system(size: 11))
        }
        .buttonStyle(.plain)
        .foregroundStyle(Brand.rose)
      }
      LazyVGrid(
        columns: [
          GridItem(.flexible(), spacing: 12, alignment: .top),
          GridItem(.flexible(), spacing: 12, alignment: .top),
        ], alignment: .leading, spacing: 10
      ) {
        StringListField(
          title: "精确域名", placeholder: "example.com", values: $rule.domains)
        StringListField(
          title: "域名后缀", placeholder: "corp.example.com", values: $rule.suffixes)
        StringListField(title: "域名关键词", placeholder: "example", values: $rule.keywords)
        StringListField(
          title: "IP 网段", placeholder: "10.0.0.0/8", values: $rule.cidrs)
        StringListField(
          title: "规则集", placeholder: "geosite-cn", values: $rule.ruleSets)
      }
      HStack(spacing: 12) {
        VStack(alignment: .leading, spacing: 4) {
          Text("网络").font(.caption).foregroundStyle(.secondary)
          Picker("", selection: networkBinding) {
            Text("全部").tag("")
            Text("TCP").tag("tcp")
            Text("UDP").tag("udp")
          }
          .labelsHidden()
          .pickerStyle(.menu)
        }
        VStack(alignment: .leading, spacing: 4) {
          Text("动作").font(.caption).foregroundStyle(.secondary)
          Picker("", selection: $rule.action) {
            Text("转发").tag("route")
            Text("拒绝").tag("reject")
          }
          .labelsHidden()
          .pickerStyle(.menu)
        }
        if rule.action != "reject" {
          VStack(alignment: .leading, spacing: 4) {
            Text("出口").font(.caption).foregroundStyle(.secondary)
            Picker("", selection: $rule.outbound) {
              ForEach(targets, id: \.self) { tag in
                Text(tag).tag(tag)
              }
            }
            .labelsHidden()
            .pickerStyle(.menu)
            .frame(minWidth: 130)
          }
        }
        Spacer()
      }
    }
    .card()
  }

  private var networkBinding: Binding<String> {
    Binding(
      get: { rule.network ?? "" },
      set: { rule.network = $0.isEmpty ? nil : $0 })
  }
}

struct StringListField: View {
  let title: String
  let placeholder: String
  @Binding var values: [String]
  @State private var input = ""

  var body: some View {
    VStack(alignment: .leading, spacing: 5) {
      Text(title).font(.caption).foregroundStyle(.secondary)
      if !values.isEmpty {
        ScrollView(.horizontal, showsIndicators: false) {
          HStack(spacing: 5) {
            ForEach(Array(values.enumerated()), id: \.offset) { index, value in
              HStack(spacing: 4) {
                Text(value)
                  .font(.system(size: 10.5, design: .monospaced))
                Button {
                  values.remove(at: index)
                } label: {
                  Image(systemName: "xmark")
                    .font(.system(size: 7, weight: .bold))
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
              }
              .padding(.horizontal, 7)
              .padding(.vertical, 3)
              .foregroundStyle(Brand.sky)
              .background(Brand.sky.opacity(0.10), in: Capsule())
            }
          }
        }
      }
      HStack(spacing: 6) {
        TextField(placeholder, text: $input)
          .textFieldStyle(.roundedBorder)
          .onSubmit(add)
        Button("添加", action: add)
          .buttonStyle(QuietActionStyle())
          .disabled(input.trimmingCharacters(in: .whitespaces).isEmpty)
      }
    }
  }

  private func add() {
    let pieces = input.split(whereSeparator: {
      [",", "，", " ", "\n", ";", "；"].contains($0)
    })
    for piece in pieces {
      let value = String(piece).trimmingCharacters(in: .whitespacesAndNewlines)
      if !value.isEmpty && !values.contains(value) {
        values.append(value)
      }
    }
    input = ""
  }
}

struct RawEditorSheet: View {
  @ObservedObject var m: Model
  let base: String
  @State var text: String
  @Environment(\.dismiss) private var dismiss
  @State private var localError = ""
  @State private var validation = ""
  @State private var working = false
  @State private var copied = false

  init(m: Model, base: String) {
    self.m = m
    self.base = base
    _text = State(initialValue: Self.pretty(base) ?? base)
  }

  private var lineCount: Int {
    text.isEmpty ? 0 : text.split(separator: "\n", omittingEmptySubsequences: false).count
  }

  var body: some View {
    VStack(spacing: 0) {
      HStack(spacing: 11) {
        Image(systemName: "curlybraces")
          .font(.system(size: 16, weight: .semibold))
          .foregroundStyle(Brand.sky)
          .frame(width: 36, height: 36)
          .background(Brand.sky.opacity(0.12), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        VStack(alignment: .leading, spacing: 2) {
          Text("编辑 profile.json").font(.title3.bold())
          Text("完整 JSON 编辑；保存前会执行内核校验").font(.caption).foregroundStyle(.secondary)
        }
        Spacer()
        Button {
          if let pretty = Self.pretty(text) { text = pretty }
        } label: {
          Label("格式化", systemImage: "text.alignleft")
        }
        .buttonStyle(QuietActionStyle())
        Button {
          NSPasteboard.general.clearContents()
          NSPasteboard.general.setString(text, forType: .string)
          copied = true
          Task {
            try? await Task.sleep(for: .seconds(1.5))
            copied = false
          }
        } label: {
          Label(copied ? "已复制" : "复制", systemImage: copied ? "checkmark" : "doc.on.doc")
        }
        .buttonStyle(QuietActionStyle())
      }
      .padding(.horizontal, 22)
      .padding(.vertical, 16)

      Divider().opacity(0.45)

      TextEditor(text: $text)
        .font(.system(size: 12, design: .monospaced))
        .autocorrectionDisabled()
        .textEditorStyle(.plain)
        .padding(10)
        .background(Color(nsColor: .textBackgroundColor).opacity(0.55))
        .overlay(
          RoundedRectangle(cornerRadius: 10, style: .continuous)
            .strokeBorder(Color.primary.opacity(0.07), lineWidth: 1))
        .padding(18)

      HStack(spacing: 10) {
        if !localError.isEmpty {
          Label(localError, systemImage: "exclamationmark.triangle.fill")
            .font(.caption).foregroundStyle(Brand.rose).lineLimit(2)
        } else if !validation.isEmpty {
          Label(validation, systemImage: "checkmark.circle.fill")
            .font(.caption).foregroundStyle(Brand.mint).lineLimit(2)
        } else {
          Text("\(lineCount) 行 · \(text.count) 字符")
            .font(.caption.monospacedDigit()).foregroundStyle(.tertiary)
        }
        Spacer()
        Button("仅校验") { validate() }
          .buttonStyle(QuietActionStyle())
          .disabled(working)
        Button("取消") { dismiss() }
          .keyboardShortcut(.cancelAction)
        Button(working ? "正在处理…" : "校验并应用") { apply() }
          .buttonStyle(ProminentActionStyle())
          .disabled(working)
          .keyboardShortcut(.defaultAction)
      }
      .padding(.horizontal, 22)
      .padding(.vertical, 14)
      .background(.regularMaterial)
    }
    .frame(minWidth: 760, idealWidth: 820, minHeight: 560, idealHeight: 640)
    .onChange(of: text) { _, _ in
      localError = ""
      validation = ""
    }
    .onChange(of: m.busy) { _, busy in
      if !busy && working { working = false }
    }
  }

  static func pretty(_ text: String) -> String? {
    guard let data = text.data(using: .utf8),
      let object = try? JSONSerialization.jsonObject(with: data),
      let pretty = try? JSONSerialization.data(
        withJSONObject: object,
        options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])
    else { return nil }
    return String(decoding: pretty, as: UTF8.self)
  }

  private func syntaxCheck() -> String? {
    guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
      return "内容为空"
    }
    guard let data = text.data(using: .utf8) else { return "无法读取文本" }
    do {
      _ = try JSONSerialization.jsonObject(with: data)
      return nil
    } catch {
      return "JSON 语法错误：\(error.localizedDescription)"
    }
  }

  private func validate() {
    localError = ""
    validation = ""
    if let error = syntaxCheck() {
      localError = error
      return
    }
    working = true
    Task {
      let result = await m.validateProfileText(text)
      working = false
      if let result {
        localError = result
      } else {
        validation = "配置校验通过"
      }
    }
  }

  private func apply() {
    localError = ""
    validation = ""
    if let error = syntaxCheck() {
      localError = error
      return
    }
    working = true
    Task {
      let ok = await m.applyProfileText(text, base: base)
      working = false
      if ok {
        dismiss()
      } else {
        localError = m.error
      }
    }
  }
}
