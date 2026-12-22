import Darwin
import Foundation

@main enum WayloomKeychain {
  static func main() {
    // 用当前系统账户的实际主目录，忽略调用者提供的 HOME、LIMA_HOME 和 COLIMA_HOME。
    guard let home = getpwuid(getuid())?.pointee.pw_dir else { exit(1) }
    let instance = URL(fileURLWithPath: String(cString: home))
      .appendingPathComponent(".wayloom/docker/colima/_lima/colima")
    LoginKeychain(service: "io.wayloom.corplink.login", instance: instance).run()
  }
}
