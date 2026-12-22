import Foundation

@main enum LoginTest {
  static func main() {
    let instance = FileManager.default.homeDirectoryForCurrentUser
      .appendingPathComponent(".wayloom/docker/build/colima/_lima/colima-wayloom-build")
    LoginKeychain(service: "io.wayloom.corplink.test", instance: instance).run()
  }
}
