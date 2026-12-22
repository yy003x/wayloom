import Darwin
import Foundation
import Security

private func fail(_ message: String) -> Never {
  FileHandle.standardError.write(Data("飞连登录：\(message)\n".utf8))
  exit(1)
}

private func check(_ status: OSStatus) {
  guard status != errSecSuccess else { return }
  let reason = SecCopyErrorMessageString(status, nil) as String? ?? String(status)
  fail("钥匙串访问失败：\(reason)")
}

// 实例和钥匙串名称由编译入口指定。调用者不能选择接收密码的命令、路径或实例。
struct LoginKeychain {
  let service: String
  let instance: URL

  private var alias: String { "lima-" + instance.lastPathComponent }

  private func lines(_ file: String) -> [[String]] {
    guard let text = try? String(contentsOf: instance.appendingPathComponent(file), encoding: .utf8)
    else { fail("无法读取虚拟机连接信息，请检查 Colima 是否已启动。") }
    return text.split(whereSeparator: \.isNewline).map {
      $0.split(whereSeparator: \.isWhitespace).map(String.init)
    }
  }

  private func hostKey() -> String {
    for row in lines("ssh.known_hosts") where row.count >= 3 {
      if row[0].split(separator: ",").contains(Substring(alias)), row[1] == "ssh-ed25519",
         Data(base64Encoded: row[2]) != nil {
        return row[2]
      }
    }
    fail("缺少飞连虚拟机的主机公钥。")
  }

  private func deliver(_ data: Data, id: String, pinnedKey: String) {
    // Lima 会在重启后分配新端口。只读取端口和用户，不加载可执行命令的 SSH 配置。
    let config = lines("ssh.config")
    guard let port = config.first(where: { $0.count == 2 && $0[0] == "Port" })?.last.flatMap(UInt16.init),
          port > 0,
          let user = config.first(where: { $0.count == 2 && $0[0] == "User" })?.last,
          hostKey() == pinnedKey
    else { fail("飞连虚拟机身份已改变或配置无效，请确认实例后重新配置登录。") }

    let task = Process()
    task.executableURL = URL(fileURLWithPath: "/usr/bin/ssh")
    task.environment = ["PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "SHELL": "/bin/sh"]
    // 不复用调用者的连接或信任库。仅向保存密码时绑定的主机发送数据。
    task.arguments = [
      "-F", "/dev/null", "-S", "none", "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5",
      "-o", "IdentitiesOnly=yes", "-i", instance.deletingLastPathComponent().appendingPathComponent("_config/user").path,
      "-o", "StrictHostKeyChecking=yes", "-o", "UserKnownHostsFile=/dev/null",
      "-o", "GlobalKnownHostsFile=/dev/null", "-o", "HostKeyAlias=\(alias)",
      "-o", "KnownHostsCommand=/bin/echo \(alias) ssh-ed25519 \(pinnedKey)",
      "-l", user, "-p", String(port), "127.0.0.1", """
      sudo -n sh -ec '
        umask 077
        dir=/run/wayloom/corplink-login
        mkdir -p "$dir"
        test "$(stat -f -c %T "$dir")" = tmpfs
        tmp=$(mktemp "$dir/.login.XXXXXX")
        trap "rm -f \\"$tmp\\"" EXIT
        cat > "$tmp"
        test "$(wc -c < "$tmp")" -eq \(data.count)
        mv -f "$tmp" "$dir/\(id)"
        rm -f "/var/lib/wayloom/corplink-login/\(id)"
      '
      """
    ]
    let pipe = Pipe()
    task.standardInput = pipe
    task.standardOutput = FileHandle.nullDevice
    task.standardError = FileHandle.nullDevice
    do {
      try task.run()
      signal(SIGPIPE, SIG_IGN)
      try pipe.fileHandleForWriting.write(contentsOf: data)
      try pipe.fileHandleForWriting.close()
      task.waitUntilExit()
      guard task.terminationStatus == 0 else { fail("无法投递临时凭据，请检查飞连虚拟机及 SSH 连接。") }
    } catch {
      try? pipe.fileHandleForWriting.close()
      if task.isRunning { task.waitUntilExit() }
      fail("无法向飞连虚拟机投递临时凭据。")
    }
  }

  func run() {
    let args = CommandLine.arguments
    guard args.count == 3, UUID(uuidString: args[2]) != nil else { exit(2) }
    let id = args[2]
    let item: [String: Any] = [
      kSecClass as String: kSecClassGenericPassword,
      kSecAttrService as String: service,
      kSecAttrAccount as String: id
    ]
    func readRecord() -> Data {
      var query = item
      query[kSecReturnData as String] = true
      var result: CFTypeRef?
      let status = SecItemCopyMatching(query as CFDictionary, &result)
      if status == errSecItemNotFound { exit(44) }
      check(status)
      guard let data = result as? Data, !data.isEmpty else { fail("钥匙串记录为空。") }
      return data
    }

    switch args[1] {
    case "store":
      let input = FileHandle.standardInput.readDataToEndOfFile()
      guard var fields = try? JSONDecoder().decode([String: String].self, from: input),
            fields.count == 3,
            ["company", "username", "password"].allSatisfy({ fields[$0]?.isEmpty == false })
      else { exit(2) }
      fields["hostKey"] = hostKey()
      let encoder = JSONEncoder()
      encoder.outputFormatting = .sortedKeys
      guard let data = try? encoder.encode(fields) else { exit(2) }
      var record = item
      record[kSecValueData as String] = data
      let status = SecItemAdd(record as CFDictionary, nil)
      if status != errSecDuplicateItem { check(status) }
      guard readRecord() == data else { fail("无法确认钥匙串写入。") }
    case "deliver":
      let company = String(data: FileHandle.standardInput.readDataToEndOfFile(), encoding: .utf8)
      guard var fields = try? JSONDecoder().decode([String: String].self, from: readRecord()),
            let pin = fields.removeValue(forKey: "hostKey"), let company, fields["company"] == company,
            let data = try? JSONEncoder().encode(fields)
      else { fail("钥匙串记录与当前企业或虚拟机不匹配，请重新配置登录。") }
      deliver(data, id: id, pinnedKey: pin)
    case "delete":
      let status = SecItemDelete(item as CFDictionary)
      if status != errSecItemNotFound { check(status) }
    default:
      exit(2)
    }
  }
}
