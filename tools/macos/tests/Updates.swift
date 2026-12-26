// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
import Foundation

let root = URL(fileURLWithPath: "/")

@main
struct UpdateTests {
    static func main() throws {
        func release(_ tag: String, draft: Bool = false, prerelease: Bool = false) -> Release {
            Release(tag_name: tag, assets: [], draft: draft, prerelease: prerelease)
        }
        precondition(release("v0.1.10").newer(than: "0.1.9"))
        precondition(release("v1.0.0").newer(than: "0.99.99"))
        for tag in ["v0.1.2", "v0.1.1", "v0.1.3-beta", "v2x3x4", "v1.2.3/other"] {
            precondition(!release(tag).newer(than: "0.1.2"))
        }
        precondition(!release("v1.0.0", draft: true).newer(than: "0.1.2"))
        precondition(!release("v1.0.0", prerelease: true).newer(than: "0.1.2"))
        let json = """
        {"tag_name":"v1.2.3","draft":false,"prerelease":false,"assets":[
            {"name":"other","digest":"wrong"},
            {"name":"WinMac-v1.2.3-macOS-arm64.zip","digest":"sha256:example"}]}
        """
        let update = try JSONDecoder().decode(Release.self, from: Data(json.utf8))
        precondition(update.digest == "sha256:example")
        let tags = "a\trefs/tags/v0.1.9\nb\trefs/tags/v0.1.10\nc\trefs/tags/v0.2.0-beta\nd\trefs/tags/v9x\n"
        let mirrored = Release.newest(lsRemote: tags, mirror: "https://mirror.invalid/WinMac.git")
        precondition(mirrored?.tag_name == "v0.1.10" && mirrored?.mirror == "https://mirror.invalid/WinMac.git")
        precondition(Release.newest(lsRemote: "", mirror: "x") == nil)
        precondition(update.mirror == nil)
        // A Mac with the ready-built engine waits for the engine of the release, and never takes a mirror's.
        precondition(update.fits(readyBuilt: false) && !update.fits(readyBuilt: true))
        let engine = """
        {"tag_name":"v1.2.3","draft":false,"prerelease":false,"assets":[{"name":"WinMac-engine-v1.2.3.tar.xz"},
            {"name":"WinMac-engine-v1.2.3.tar.xz.sha256"}]}
        """
        var full = try JSONDecoder().decode(Release.self, from: Data(engine.utf8))
        precondition(full.fits(readyBuilt: true))
        full.mirror = "https://mirror.invalid/WinMac.git"
        precondition(!full.fits(readyBuilt: true) && full.fits(readyBuilt: false))
    }
}
