// swiftc tools/macos/{launcher/{Launch,CommunityModel,BenchmarkModel},tests/BenchmarkTests}.swift -o target/test-benchmark && target/test-benchmark
import Foundation

@main
struct BenchmarkTests {
    static func main() throws {
        let fm = FileManager.default
        let temp = fm.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent("winmac-bench-\(UUID().uuidString)")
        defer { try? fm.removeItem(at: temp) }

        // Results as the runner writes them, an older one with less in it, and a file that is not a result.
        func save(_ path: String, _ json: String) throws {
            let url = temp.appendingPathComponent("runs-root/\(path)/result.json")
            try fm.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data(json.utf8).write(to: url)
        }
        func run(_ name: String, _ fps: Double, _ hour: Int, scene: String = "one", version: Int = 1, valid: Bool = true, comparable: Bool? = nil) -> String {
            #"{"name":"\#(name)","utc":"2026-12-24T\#(hour):00:00+00:00","valid":\#(valid),"comparable":\#(comparable ?? valid),"reasons":[],"fps":\#(fps),"windows":{"fps_min":20.5,"hitches":1},"scene":{"id":"\#(scene)","version":\#(version),"name":"One","seconds":60},"switches":{"RAYS":"1"},"series":[[5,28.5],[10,27],[1]]}"#
        }
        try save("one/runs/a", run("a", 28.4, 10))
        try save("one/runs/b", run("b", 27.2, 11))
        try save("one/runs/c", run("c", 25.0, 12))
        try save("one/runs/stopped", run("stopped", 0, 13, valid: false))
        try save("two/runs/d", run("d", 40, 14, scene: "two"))
        try save("one/runs/v2", run("v2", 40, 15, version: 2))
        try save("one/runs/old", #"{"name":"old","fps":26,"valid":true}"#)
        try save("one/runs/disturbed", run("disturbed", 31, 16, comparable: false))
        try save("one/runs/junk", "not json")
        let runs = BenchmarkStore.runs(in: temp.appendingPathComponent("runs-root"))
        precondition(runs.map { $0.result.name } == ["disturbed", "v2", "d", "stopped", "c", "b", "a", "old"], "\(runs.map { $0.result.name ?? "?" })")
        func get(_ name: String) -> BenchmarkRun { runs.first { $0.result.name == name }! }
        precondition(get("a").points.count == 2 && get("a").result.date != nil && !get("stopped").result.scored)

        precondition(Comparison(a: get("a"), b: get("b")).title == "Too close to call", "1.2 fps is noise")
        precondition(Comparison(a: get("a"), b: get("c")).title == "A is faster" && Comparison(a: get("c"), b: get("a")).title == "B is faster")
        precondition(Comparison(a: get("a"), b: get("d")).title == "Different scenes" && Comparison(a: get("a"), b: get("v2")).title == "Different scenes")
        precondition(Comparison(a: get("a"), b: get("stopped")).title == "No score to compare")
        precondition(!get("disturbed").result.scored && Comparison(a: get("a"), b: get("disturbed")).title == "No score to compare")
        precondition(get("disturbed").result.noScore == "The route was disturbed or the game was paused")
        precondition(Comparison(a: get("a"), b: get("a")).title == "Choose two different runs")

        var one = BenchmarkResult(), two = BenchmarkResult()
        precondition(one.menuDifferences(from: two).isEmpty)
        one.menu = ["frame_generation": "on", "taa": "0"]
        two.menu = ["frame_generation": "off", "taa": "0", "motion_blur": "off"]
        precondition(one.menuDifferences(from: two) == ["frame generation: on, instead of off", "motion blur: default, instead of off"])

        var p = BenchmarkProgress(output: "PHASE preparing\nPHASE loading\nnoise PHASE done\n")
        precondition(p.phase == .loading && p.fraction == nil)
        p = BenchmarkProgress(output: "PHASE measuring\nPROGRESS 15 60\nPROGRESS 30 60\n")
        precondition(p.phase == .measuring && p.fraction == 0.5 && p.text.contains("30 of 60"))

        // Signatures: a good scene passes, a changed one and one signed for something else do not.
        for bad in ["../x", "A", "", "a/b", "x\n"] { precondition(!SceneClient.safe(bad), bad) }
        func sh(_ arguments: [String]) throws {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/usr/bin/ssh-keygen")
            p.arguments = arguments
            p.standardOutput = FileHandle.nullDevice
            p.standardError = FileHandle.nullDevice
            try p.run()
            p.waitUntilExit()
            precondition(p.terminationStatus == 0, "ssh-keygen \(arguments)")
        }
        let key = temp.appendingPathComponent("key"), scene = temp.appendingPathComponent("scene.json"), signers = temp.appendingPathComponent("signers")
        try sh(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", key.path])
        try Data(#"{"id":"one"}"#.utf8).write(to: scene)
        let pub = try String(contentsOf: key.appendingPathExtension("pub"), encoding: .utf8)
        try Data("# a comment\nrelease namespaces=\"git,winmac-scene\" \(pub)".utf8).write(to: signers)
        try sh(["-Y", "sign", "-f", key.path, "-n", "winmac-scene", scene.path])
        let signature = try String(contentsOf: scene.appendingPathExtension("sig"), encoding: .utf8)
        let text = try Data(contentsOf: scene)
        let client = SceneClient(signers: signers, folder: temp.appendingPathComponent("scenes"))
        try client.verify(text, signature: signature)
        func refused(_ data: Data, _ signature: String, _ client: SceneClient) -> Bool { (try? client.verify(data, signature: signature)) == nil }
        precondition(refused(Data(#"{"id":"two"}"#.utf8), signature, client), "a changed scene")
        precondition(refused(text, "", client) && refused(text, "junk", client))
        try Data("release namespaces=\"git\" \(pub)".utf8).write(to: signers)
        precondition(refused(text, signature, client), "a key that may not sign scenes")
        try Data().write(to: signers)
        precondition(refused(text, signature, client), "no signers at all")

        // The run gets the settings of the app, and only the script changes.
        var s = Settings()
        s.exe = "/games/game.exe"
        s.values["RAYS"] = "1"
        let process = s.benchmarkProcess(root: temp, scene: scene, name: "a b")
        precondition(process.executableURL?.path == "/usr/bin/python3" && process.environment?["RAYS"] == "1")
        precondition(process.arguments == [temp.path + "/tools/macos/benchmark.py", "scene", scene.path, "--exe", "/games/game.exe", "--name", "a b", "--from-env"])
        print("Benchmark results, comparison, progress and scene signature tests passed")
    }
}
