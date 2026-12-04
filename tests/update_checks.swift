import Foundation

@main struct UpdateTests {
  static func main() throws {
    let json = #"""
      {"tag_name":"v1.10.0","draft":false,"prerelease":false,"assets":[
        {"name":"wayloom-arm64-local.dmg","browser_download_url":"https://github.com/yy003x/wayloom/releases/download/v1.10.0/wayloom-arm64-local.dmg"},
        {"name":"wayloom-arm64.dmg","browser_download_url":"https://github.com/yy003x/wayloom/releases/download/v1.10.0/wayloom-arm64.dmg"}]}
      """#
    let stable = try JSONDecoder().decode(GitHubRelease.self, from: Data(json.utf8))
    precondition(stable.isNewer(than: [1, 9, 9]) == true)
    precondition(stable.isNewer(than: [1, 10, 0]) == false)
    precondition(stable.isNewer(than: [2, 0, 0]) == false)
    precondition(stable.download?.lastPathComponent == "wayloom-arm64.dmg")
    for tag in ["v1.0", "v1.0.1-beta.1", "v1.0.-1", "1.00.1"] {
      precondition(GitHubRelease.version(tag) == nil)
    }
    for (draft, preview) in [(true, false), (false, true)] {
      let release = GitHubRelease(tag_name: "v2.0.0", draft: draft, prerelease: preview, assets: [])
      precondition(release.isNewer(than: [1, 0, 0]) == nil)
    }
    let missing = GitHubRelease(tag_name: stable.tag_name, draft: false, prerelease: false,
                                assets: [stable.assets[0]])
    precondition(missing.download == nil)
    print("更新检测通过：正式版本排序、草稿与预发布过滤、DMG 附件选择。")
  }
}
