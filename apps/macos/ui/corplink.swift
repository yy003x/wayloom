import SwiftUI

enum CorpLinkLogin: String, Decodable {
  case tps, password

  var title: String { self == .password ? "账号密码" : "飞书授权" }
}

private struct CorpLinkStatus: Decodable {
  let vm: String
  let container: String
  let auth: String
  let configured: Bool
  let company: String
  let method: CorpLinkLogin?
  let notice: String
  var started: Bool { container == "running" || container == "restarting" }
}

@MainActor final class CorpLinkModel: ObservableObject {
  @Published fileprivate var status: CorpLinkStatus?
  @Published var working = ""
  @Published var message = ""
  @Published var error = ""
  @Published var statusError = ""
  private var statusRead = 0
  let loginURL = URL(string: "http://127.0.0.1:18080/")!
  private let bash = URL(fileURLWithPath: "/bin/bash")
  private let script = Bundle.main.bundleURL.appendingPathComponent(
    "Contents/Resources/corplink/scripts/corplink/stack.sh").path

  func refresh() async {
    guard working.isEmpty else { return }
    statusRead += 1
    let read = statusRead
    do {
      let value = try await readStatus()
      if read == statusRead {
        status = value
        statusError = ""
      }
    } catch {
      if read == statusRead {
        status = nil
        statusError = error.localizedDescription
      }
    }
  }

  private func readStatus() async throws -> CorpLinkStatus {
    let text = try await runTool(bash, [script, "status"])
    return try JSONDecoder().decode(CorpLinkStatus.self, from: Data(text.utf8))
  }

  func change(start: Bool, company: String = "", reconfigure: Bool = false,
              method: CorpLinkLogin = .tps, username: String = "", password: String = "") async {
    guard working.isEmpty else { return }
    let setup = reconfigure || (start && status?.configured == false)
    let code = company.trimmingCharacters(in: .whitespacesAndNewlines)
    if setup && (code.isEmpty || code.contains(where: { $0.isNewline })) {
      error = "请输入一行飞连企业识别码。"
      return
    }
    let account = username.trimmingCharacters(in: .whitespacesAndNewlines)
    if setup && method == .password && (account.isEmpty || password.isEmpty) {
      error = "请输入飞连账号和密码。"
      return
    }
    statusRead += 1
    working = start ? "正在启动 Colima 与飞连容器…" : "正在停止飞连与 Colima…"
    error = ""
    statusError = ""
    message = ""
    defer { working = "" }
    do {
      let action = reconfigure ? "reconfigure" : (start ? (setup ? "init" : "start") : "stop")
      var input = code + "\n"
      if setup && method == .password {
        let data = try JSONEncoder().encode(["username": account, "password": password])
        input += String(decoding: data, as: UTF8.self)
      }
      let result = try await runTool(bash, [script, action] + (setup ? [method.rawValue] : []), setup ? input : nil)
      status = try await readStatus()
      if start && status?.method == .tps && status?.auth == "pending" {
        NSWorkspace.shared.open(loginURL)
      }
      if !start && status?.vm == "Running" {
        message = result
      }
    } catch {
      self.error = error.localizedDescription
      status = try? await readStatus()
    }
  }
}

struct CorpLinkView: View {
  @ObservedObject var model: CorpLinkModel
  @ObservedObject var m: Model
  @State private var company = ""
  @State private var changingCompany = false
  @State private var method: CorpLinkLogin = .tps
  @State private var username = ""
  @State private var password = ""
  @State private var domains = ""
  @State private var cidrs = ""
  @State private var routingError = ""

  private var hasDraft: Bool {
    let enteringLogin = model.status?.configured != true && (!company.isEmpty || !username.isEmpty || !password.isEmpty || method != .tps)
    return changingCompany || enteringLogin || !domains.isEmpty || !cidrs.isEmpty
  }

  private var phase: Phase {
    guard let status = model.status else { return .unknown }
    if !status.configured { return .unconfigured }
    if status.vm == "Absent" || status.vm == "Stopped" { return .stopped }
    switch status.auth {
    case "ready": return .ready
    case "pending": return .pending
    case "failed": return .failed
    case "connecting": return .connecting
    default: return status.started ? .connecting : .stopped
    }
  }

  private enum Phase {
    case ready, pending, failed, connecting, stopped, unconfigured, unknown

    var title: String {
      switch self {
      case .ready: "飞连内网已就绪"
      case .pending: "等待飞书授权"
      case .failed: "飞连连接失败"
      case .connecting: "飞连正在连接"
      case .stopped: "飞连已停止"
      case .unconfigured: "尚未配置飞连"
      case .unknown: "正在读取飞连状态"
      }
    }

    var subtitle: String {
      switch self {
      case .ready: "本机 127.0.0.1:1080 已可用于公司内网分流"
      case .pending: "在浏览器完成飞书确认后会自动进入就绪状态"
      case .failed: "请查看日志，必要时重新授权或重启容器"
      case .connecting: "容器已启动，正在等待首次隧道握手"
      case .stopped: "启动后提供 SOCKS5 1080 出口"
      case .unconfigured: "输入企业识别码，选择登录方式"
      case .unknown: "正在查询 Colima 与容器状态"
      }
    }

    var tint: Color {
      switch self {
      case .ready: Brand.mint
      case .pending, .connecting: Brand.amber
      case .failed: Brand.rose
      default: .secondary
      }
    }

    var icon: String {
      switch self {
      case .ready: "checkmark.circle.fill"
      case .pending: "person.badge.clock.fill"
      case .failed: "exclamationmark.triangle.fill"
      case .connecting: "arrow.triangle.2.circlepath"
      case .stopped: "pause.circle.fill"
      case .unconfigured: "shippingbox"
      case .unknown: "circle.dotted"
      }
    }
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        PageHeader(title: PanelPage.corplink.rawValue, subtitle: "连接公司内网，管理飞连授权和本机 SOCKS5 出口") {
          Button {
            Task { await model.refresh() }
          } label: {
            Label("刷新", systemImage: "arrow.clockwise")
          }
          .buttonStyle(QuietActionStyle())
          .disabled(!model.working.isEmpty)
        }

        hero

        if let status = model.status {
          steps(status)
          actionCard(status)
            .disabled(!model.working.isEmpty)
          usageCard
        } else if model.statusError.isEmpty {
          ProgressView("正在读取飞连状态…")
            .frame(maxWidth: .infinity)
            .padding(40)
            .card()
        } else {
          EmptyStateView(
            icon: "exclamationmark.triangle", title: "无法读取飞连状态",
            message: model.statusError)
            .card()
        }

        Label(
          "停止飞连时，若没有其他容器运行，Colima 也会关闭。可在「本地代理」管理 sing-box 和 TUN。",
          systemImage: "info.circle"
        )
        .font(.caption)
        .foregroundStyle(.secondary)
        .padding(.horizontal, 2)
      }
      .padding(24)
    }
    .task {
      while !Task.isCancelled {
        await model.refresh()
        try? await Task.sleep(for: .seconds(5))
      }
    }
    .modifier(UpdateDraft(model: m, active: hasDraft))
  }

  private var hero: some View {
    HStack(alignment: .top, spacing: 18) {
        Image(systemName: "shippingbox.fill")
          .font(.system(size: 26, weight: .semibold))
          .foregroundStyle(Brand.mint)
          .frame(width: 58, height: 58)
          .background(.white.opacity(0.10), in: RoundedRectangle(cornerRadius: 15, style: .continuous))
        VStack(alignment: .leading, spacing: 7) {
          HStack(spacing: 6) {
            Circle().fill(phase.tint).frame(width: 7, height: 7)
            Text(phase.title)
              .font(.system(size: 11, weight: .semibold, design: .rounded))
              .foregroundStyle(.white.opacity(0.86))
            Text("· Docker")
              .font(.system(size: 11, weight: .medium, design: .rounded))
              .foregroundStyle(.white.opacity(0.42))
          }
          Text(phase.subtitle)
            .font(.system(size: 21, weight: .bold, design: .rounded))
            .foregroundStyle(.white)
            .fixedSize(horizontal: false, vertical: true)
          HStack(spacing: 9) {
            heroPill("SOCKS5", "127.0.0.1:1080", "network")
            if let status = model.status, status.configured {
              heroPill("登录方式", status.method?.title ?? "配置异常", "person.badge.key")
            }
          }
        }
        Spacer(minLength: 0)
      }
    .padding(24)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background {
      ZStack(alignment: .topLeading) {
        RoundedRectangle(cornerRadius: 22, style: .continuous)
          .fill(Brand.hero)
        Circle()
          .fill(Brand.violet.opacity(0.22))
          .frame(width: 240, height: 240)
          .offset(x: 280, y: -100)
      }
      .clipShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
    }
    .clipShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
    .shadow(color: Brand.ink.opacity(0.18), radius: 18, y: 8)
  }

  private func heroPill(_ title: String, _ value: String, _ icon: String) -> some View {
    HStack(spacing: 7) {
      Image(systemName: icon)
        .font(.system(size: 10, weight: .semibold))
        .foregroundStyle(.white.opacity(0.5))
      VStack(alignment: .leading, spacing: 1) {
        Text(title)
          .font(.system(size: 9, weight: .semibold, design: .rounded))
          .foregroundStyle(.white.opacity(0.5))
        Text(value)
          .font(.system(size: 11.5, weight: .semibold, design: .rounded))
          .foregroundStyle(.white.opacity(0.92))
      }
    }
    .padding(.horizontal, 10)
    .padding(.vertical, 6)
    .background(.white.opacity(0.08), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
  }

  private func steps(_ status: CorpLinkStatus) -> some View {
    LazyVGrid(columns: [GridItem(.adaptive(minimum: 200), spacing: 12)], spacing: 12) {
      StepCard(
        index: 1, title: "Colima 虚拟机",
        value: ["Running": "运行中", "Stopped": "已停止", "Absent": "尚未创建"][status.vm]
          ?? status.vm,
        done: status.vm == "Running", icon: "desktopcomputer")
      StepCard(
        index: 2, title: "飞连容器",
        value: ["running": "运行中", "stopped": "已停止", "exited": "已退出"][status.container]
          ?? status.container,
        done: status.container == "running", icon: "shippingbox")
      StepCard(
        index: 3, title: status.method?.title ?? "飞连登录",
        value: ["ready": "已就绪", "pending": "等待授权", "failed": "失败", "connecting": "连接中"][status.auth]
          ?? status.auth,
        done: status.auth == "ready",
        icon: "person.badge.key")
    }
  }

  private func actionCard(_ status: CorpLinkStatus) -> some View {
    VStack(alignment: .leading, spacing: 14) {
      CardTitle(
        title: "控制", subtitle: "启动、授权与停止",
        icon: "switch.2", tint: Brand.sky)

      if !status.configured || changingCompany {
        editorField("企业识别码") {
          TextField("输入飞连企业识别码", text: $company)
            .textFieldStyle(.roundedBorder)
            .frame(maxWidth: 320)
        }
        editorField("登录方式") {
          Picker("登录方式", selection: $method) {
            Text(CorpLinkLogin.tps.title).tag(CorpLinkLogin.tps)
            Text(CorpLinkLogin.password.title).tag(CorpLinkLogin.password)
          }.labelsHidden().pickerStyle(.segmented).frame(maxWidth: 320)
        }
        if method == .password {
          editorField("账号") {
            TextField("用户名、手机号或邮箱", text: $username).textFieldStyle(.roundedBorder).frame(maxWidth: 320)
          }
          editorField("密码") {
            SecureField("飞连密码", text: $password).textFieldStyle(.roundedBorder).frame(maxWidth: 320)
          }
          Text("凭据保存在本机 Colima 虚拟机中，供启动和重连使用。能管理该虚拟机或 Docker 的用户可以读取凭据。")
            .font(.caption).foregroundStyle(.secondary)
        }
        Text(changingCompany ? "保存后会断开当前飞连，清除旧登录态，再用选定的方式连接。" :
              (method == .tps ? "首次启动会在浏览器打开飞书授权。" : "企业启用飞连密码且无需额外验证时，可自动连接。"))
          .font(.caption)
          .foregroundStyle(.secondary)
      }

      if status.configured {
        if changingCompany {
          HStack {
            Button("保存并连接") { connect(editing: true) }.disabled(!loginComplete)
            Button("取消") { changingCompany = false; password = ""; username = "" }
          }
        } else {
          Button("修改登录设置") {
            company = status.company; method = status.method ?? .tps; username = ""; password = ""; changingCompany = true
          }
          .disabled(status.method == nil)
        }
      }

      HStack(spacing: 9) {
        Button {
          if status.configured { Task { await model.change(start: true) } }
          else { connect(editing: false) }
        } label: {
          Label(status.started ? "飞连已启动" : "启动飞连", systemImage: "play.fill")
        }
        .buttonStyle(ProminentActionStyle())
        .accessibilityIdentifier("corplink-start")
        .disabled(
          changingCompany || status.method == nil || status.started || (!status.configured && !loginComplete))

        Button {
          Task { await model.change(start: false) }
        } label: {
          Label("停止飞连", systemImage: "stop.fill")
        }
        .buttonStyle(QuietActionStyle())
        .accessibilityIdentifier("corplink-stop")
        .disabled(status.vm == "Stopped" || status.vm == "Absent")

        if status.method == .tps && status.auth == "pending" {
          Link(destination: model.loginURL) {
            Label("打开飞书授权", systemImage: "arrow.up.forward.square")
          }
          .buttonStyle(QuietActionStyle())
        }
        Spacer()
      }

      if !model.working.isEmpty {
        HStack(spacing: 8) {
          ProgressView().controlSize(.small)
          Text(model.working).font(.callout).foregroundStyle(.secondary)
        }
      }
      if !model.message.isEmpty {
        Text(model.message).font(.callout).textSelection(.enabled)
      }
      if !status.notice.isEmpty {
        Text(status.notice).font(.callout).foregroundStyle(.secondary)
      }
      if !model.error.isEmpty {
        Label(model.error, systemImage: "exclamationmark.triangle.fill")
          .font(.callout).foregroundStyle(Brand.rose).textSelection(.enabled)
      }
      if status.method == .password && status.auth == "failed" && model.error.isEmpty {
        Text("自动登录已暂停。请在「修改登录设置」中更新账号密码；企业要求额外验证时可选择飞书授权。")
          .font(.callout).foregroundStyle(.secondary)
      }
      if !model.statusError.isEmpty {
        Label(model.statusError, systemImage: "exclamationmark.triangle.fill")
          .font(.callout).foregroundStyle(Brand.rose).textSelection(.enabled)
      }
    }
    .card()
  }

  private var loginComplete: Bool {
    !company.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
      (method == .tps || (!username.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !password.isEmpty))
  }

  private func connect(editing: Bool) {
    let enteredPassword = password
    password = ""
    Task {
      await model.change(start: true, company: company, reconfigure: editing,
                         method: method, username: username, password: enteredPassword)
      if model.error.isEmpty { changingCompany = false; username = "" }
    }
  }

  private var usageCard: some View {
    VStack(alignment: .leading, spacing: 12) {
      CardTitle(
        title: "接入分流", subtitle: "把公司内网流量交给飞连出口",
        icon: "arrow.triangle.branch", tint: Brand.violet)
      Text("填写公司提供的域名后缀或网段，以逗号分隔。匹配的 TCP 流量转到本机飞连，UDP 流量会被拒绝。个人规则优先于订阅和大陆直连规则。")
        .font(.callout)
        .foregroundStyle(.secondary)
      HStack(spacing: 8) {
        Chip(text: "corplink", tint: Brand.violet, mono: true)
        Image(systemName: "arrow.right")
          .font(.system(size: 9, weight: .bold))
          .foregroundStyle(.tertiary)
        Chip(text: "127.0.0.1:1080", tint: Brand.sky, mono: true)
        Image(systemName: "arrow.right")
          .font(.system(size: 9, weight: .bold))
          .foregroundStyle(.tertiary)
        Chip(text: "公司内网", tint: Brand.mint)
      }
      TextField("公司域名后缀，例如 corp.example", text: $domains).textFieldStyle(.roundedBorder)
      TextField("公司网段，例如 10.20.0.0/16", text: $cidrs).textFieldStyle(.roundedBorder)
      Button("添加飞连节点和个人规则") { addRoutes() }
        .buttonStyle(QuietActionStyle()).disabled(m.busy || !m.loaded || m.settingsChanged || (domains.isEmpty && cidrs.isEmpty))
      if !routingError.isEmpty { Text(routingError).font(.caption).foregroundStyle(Brand.rose) }
    }
    .card()
  }

  private func addRoutes() {
    func values(_ text: String) -> [String] {
      let parts = text.components(separatedBy: CharacterSet(charactersIn: ",，").union(.whitespacesAndNewlines))
      return Array(Set(parts.filter { !$0.isEmpty }.map { $0.lowercased() })).sorted()
    }
    routingError = ""
    do {
      var draft = try ProfileDraft(text: m.profile)
      if let existing = draft.nodes.first(where: { $0.tag == "corplink" }) {
        guard existing.kind == "socks5", existing.port == 1080, ["127.0.0.1","localhost","::1"].contains(existing.server)
        else { routingError = "已有同名节点指向其他端点，请先在节点规则中核对。"; return }
      } else {
        var node = NodeDraft()
        node.tag = "corplink"; node.label = "飞连内网"; node.server = "127.0.0.1"; node.port = 1080
        draft.nodes.append(node)
      }
      var tcp = RuleDraft()
      tcp.label = "飞连内网"; tcp.network = "tcp"; tcp.outbound = "corplink"
      tcp.suffixes = values(domains); tcp.cidrs = values(cidrs)
      guard !tcp.suffixes.isEmpty || !tcp.cidrs.isEmpty else { routingError = "请填写域名或网段"; return }
      var udp = tcp
      udp.network = "udp"; udp.action = "reject"
      for rule in [tcp, udp] {
        if !draft.localRules.contains(where: {
          $0.network == rule.network && $0.action == rule.action && $0.outbound == rule.outbound
            && $0.suffixes == rule.suffixes && $0.cidrs == rule.cidrs && $0.domains.isEmpty && $0.ruleSets.isEmpty
        }) { draft.localRules.insert(rule, at: 0) }
      }
      let text = try draft.jsonText()
      Task {
        if await m.applyProfileText(text, base: draft.base) { domains = ""; cidrs = "" }
        else { routingError = m.error }
      }
    } catch { routingError = error.localizedDescription }
  }

  private func editorField<Content: View>(
    _ title: String, @ViewBuilder content: () -> Content
  ) -> some View {
    HStack(alignment: .center, spacing: 14) {
      Text(title).font(.callout).foregroundStyle(.secondary).frame(width: 90, alignment: .leading)
      content()
      Spacer()
    }
  }
}

private struct StepCard: View {
  let index: Int
  let title: String
  let value: String
  let done: Bool
  let icon: String

  var body: some View {
    HStack(spacing: 11) {
      ZStack {
        Circle()
          .fill((done ? Brand.mint : Brand.sky).opacity(0.12))
          .frame(width: 32, height: 32)
        Image(systemName: done ? "checkmark" : icon)
          .font(.system(size: 12, weight: .semibold))
          .foregroundStyle(done ? Brand.mint : Brand.sky)
      }
      VStack(alignment: .leading, spacing: 2) {
        Text("\(index). \(title)")
          .font(.caption)
          .foregroundStyle(.secondary)
        Text(value).font(.callout).fontWeight(.semibold)
      }
      Spacer(minLength: 0)
    }
    .card(padding: 13)
  }
}
