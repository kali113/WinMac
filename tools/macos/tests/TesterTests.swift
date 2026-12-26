// swiftc tools/macos/{launcher/{Launch,CommunityModel,BenchmarkModel,TestModel},tests/TesterTests}.swift -o target/test-tester && target/test-tester
import Foundation

@main
struct TesterTests {
    static func main() throws {
        let call = try TestCall.read(URL(fileURLWithPath: "tools/macos/launcher/data/tests.json")).tests
        try list(call)
        environment(call)
        try normal()
        log()
        game()
        report()
        print("Tests page: \(call.count) tests, switches, log, game and result file passed")
    }

    static func list(_ tests: [GameTest]) throws {
        struct Info: Decodable { let key: String }
        let known = Set(try JSONDecoder().decode([Info].self, from: Data(contentsOf: URL(fileURLWithPath: "tools/macos/launcher/data/switches.json"))).map(\.key))
        precondition(Set(tests.map(\.id)).count == tests.count, "two tests share an id")
        for t in tests {
            precondition(t.id.range(of: "^[a-z0-9-]{3,24}$", options: .regularExpression) != nil, t.id)
            precondition(!t.runs.isEmpty && !t.steps.isEmpty && !t.questions.isEmpty && !t.about.isEmpty, t.id)
            precondition(t.plan.allSatisfy(t.runs.indices.contains) && Set(t.plan) == Set(t.runs.indices), "\(t.id): plan")
            precondition(Set(t.runs.map(\.name)).count == t.runs.count, "\(t.id): two runs share a name")
            precondition(t.switches.isSubset(of: known), "\(t.id): \(t.switches.subtracting(known))")
            precondition(t.runs.allSatisfy { TestReport.safe($0.set) == $0.set }, "\(t.id): a switch that the file would leave out")
            for pattern in t.lines ?? [] { _ = try NSRegularExpression(pattern: pattern) }
            if let check = t.check { precondition(FileManager.default.fileExists(atPath: check), check) }
        }
        // What someone who comes from a pull request types finds its test and no other.
        let names = tests.flatMap { t in (t.pulls ?? []).map { ($0, t.id) } }
        precondition(names.count > 60 && Set(names.map(\.0)).count == names.count, "two tests share a pull request")
        for (name, id) in names { precondition(GameTest.found(" " + name.uppercased(), in: tests).map(\.id) == [id], name) }
        func ids(_ search: String) -> [String] { GameTest.found(search, in: tests).map(\.id) }
        precondition(ids("#704").isEmpty && ids("#700") == ["small-atomics"] && ids("perf/quiet-sound") == ["quiet-sound"] && ids("").count == tests.count)
        precondition(ids("winmac_fence_sleep=1").contains("fence-sleep") && ids("street lamps") == ["street-lamps"] && ids("zzz").isEmpty)
        precondition(tests.first { $0.id == "small-atomics" }!.names == "#700")
        let m5 = tests.first { $0.families == [10] }!
        precondition(m5.unfit(family: 9, ramGB: 64, macOS: 27) == "Only for M5" && m5.unfit(family: 10, ramGB: 64, macOS: 27) == nil)
    }

    static func environment(_ tests: [GameTest]) {
        let t = tests.first { $0.id == "cooler" }!
        precondition(t.plan == [0, 1, 1, 0])
        var mine = Settings()
        mine.values["WINMAC_OUTPUT"] = "1280x720"
        mine.extra = ["WINMAC_FENCE_SLEEP": "1", "WINMAC_WAIT_FOR_CULL": "1"]
        let before = try! JSONEncoder().encode(mine)
        let s = mine.prepared(for: t)
        // What the player set stays, but for what the test is about.
        precondition(s.environment["WINMAC_FENCE_SLEEP"] == nil && s.environment["WINMAC_WAIT_FOR_CULL"] == "1" && s.environment["WINMAC_OUTPUT"] == "1280x720")
        let base = s.environment.merging(["WINMAC_KEPT_PIPELINES": "1", "PATH": "/bin"]) { $1 }
        let off = Settings.environment(base, test: t, run: 0), on = Settings.environment(base, test: t, run: 1)
        precondition(t.switches.allSatisfy { off[$0] == nil }, "a normal run has a switch of the test")
        precondition(t.runs[1].set.allSatisfy { on[$0.key] == $0.value } && on["PATH"] == "/bin" && on["WINMAC_METAL_STATS"] == "1")
        // Off and on differ in the test's switches and nothing else, and the saved settings are as they were.
        precondition(on.filter { !t.switches.contains($0.key) } == off)
        precondition((try! JSONDecoder().decode(Settings.self, from: before)).environment == mine.environment)
        let rays = tests.first { $0.rays == true }!
        precondition(mine.prepared(for: rays).environment["RAYS"] == "1" && mine.environment["RAYS"] == nil)
    }

    static func normal() throws {
        var s = Settings()
        (s.exe, s.folder) = ("/Volumes/Games/x.exe", "/Volumes/Games")
        s.values = ["WINMAC_WINE_RUNTIME": "arm64-fex", "RAYS": "1"]
        s.extra = ["WINMAC_DATA_DIR": "Z:\\saves", "WINMAC_DEPTH_TWIN_POOL": "1"]
        let copy = try JSONDecoder().decode(Settings.self, from: Settings.fromNormalWinMac(JSONEncoder().encode(s))!)
        precondition(copy.exe == s.exe && copy.folder == s.folder && copy.values == ["RAYS": "1"] && copy.extra == ["WINMAC_DEPTH_TWIN_POOL": "1"])
        precondition(Settings.fromNormalWinMac(nil) == nil && Settings.fromNormalWinMac(Data("x".utf8)) == nil)
    }

    static func line(_ second: Int, fps: Double, frame: Int) -> String {
        let t = String(format: "%02d:%02d:%02d.302613", (86000 + second) / 3600 % 24, (86000 + second) / 60 % 60, (86000 + second) % 60)
        func f(_ k: String, _ v: String) -> String { "\u{1B}[3m\(k)\u{1B}[0m\u{1B}[2m=\u{1B}[0m\(v)" }
        let head = "\u{1B}[2m2026-12-20T\(t)Z\u{1B}[0m \u{1B}[32m INFO\u{1B}[0m \u{1B}[2mwinmac_gpu::metal\u{1B}[0m\u{1B}[2m:\u{1B}[0m "
        return head + "metal frame summary " + [f("frame", "\(frame)"), f("fps", "\(fps)"), f("gpu_ms", "20.0"), f("pipelines", "[1105, 229, 149, 310]"), f("gpu_errors", "0"), f("worst_ms", "\(second == 100 ? 442 : 34)"), f("hitches", "1")].joined(separator: " ")
            + "\n" + head + "metal cpu breakdown " + [f("frame", "\(frame)"), f("p95_ms", "41.5"), f("p99_ms", "50.0")].joined(separator: " ")
    }

    static func log() {
        // 600 seconds that pass midnight: loading at 60 fps, then 30, and 5 while the game is closed.
        let text = (0..<120).map { i in line(i * 5, fps: i < 60 ? 60 : i > 116 ? 5 : 30, frame: i * 150) }.joined(separator: "\n")
        let n = RunNumbers(log: text)!
        precondition(n.fps == 30 && n.slowest == 30 && n.seconds == 180 && !n.short && n.gpuMs == 20 && n.p95Ms == 41.5 && n.p99Ms == 50 && n.worstMs == 34 && n.hitches == 36, "\(n)")
        let few = RunNumbers(log: (0..<5).map { line($0 * 5, fps: 24, frame: $0) }.joined(separator: "\n"))!
        precondition(few.short && few.fps == 24 && few.seconds == 25)
        precondition(RunNumbers(log: "nothing here\n") == nil)
        precondition(TestReport.lines(of: "a\nwinmac_metal: wait census 1\nb\nwinmac_metal: wait census 2\n", patterns: ["wait census"]).count == 2)
        let on = "x\nWINMAC_XMA_QUIET=1: decoders wake when needed\nqueue turn: a (WINMAC_QUEUE_TURN)\nqueue turn: b\n"
        precondition(TestReport.lines(of: on, patterns: ["queue turn"], switches: ["WINMAC_XMA_QUIET", "WINMAC_QUEUE_TURN"])
            == ["queue turn: a (WINMAC_QUEUE_TURN)", "WINMAC_XMA_QUIET=1: decoders wake when needed", "queue turn: b"])
    }

    static func game() {
        let list = """
          120   1:02.50 /bin/bash tools/macos/play.sh Z:\\x\\winmac.exe
          121  12:02.50 /Users/jo/WinMac Test/target/engine/x86_64-pc-windows-gnullvm/release/winmac.exe run --execute Z:\\g\\t.exe
          122   0:02.50 winmac.exe run
          123 100:02.50 /usr/sbin/other
        """
        // The busiest one that is no shell, also from a folder with a space in its name.
        precondition(GameUse.game(in: list)?.pid == 121)
        precondition(GameUse.game(in: "  7  12:02.50 Z:\\WinMac\\winmac.exe run\n  8 1-01:00:00 winmac.exe run")!.pid == 8)
        let looks = (0...60).map { GameLook(at: Double($0) * 10, memoryGB: $0 == 30 ? 15 : 12, processorSeconds: Double($0) * 30) }
        let use = GameUse(looks)!
        precondition(use.mostGB == 15 && use.endGB == 12 && abs(use.processor! - 300) < 0.01 && GameUse([]) == nil)
    }

    static func report() {
        let c = Cleaner(names: ["Jo Doe", "jo", "Jos-MacBook-Pro", ""])
        precondition(c.line("winmac_metal: reading /Users/jo/My Games/title.exe 12") == "winmac_metal: reading <path>")
        precondition(c.line("open Z:\\Users\\jo\\saves") == "open <path>" && c.line("title.exe and winmac.exe, major 1") == "<file> and winmac.exe, major 1")
        precondition(c.line("by JO on Jos-MacBook-Pro: " + String(repeating: "ab", count: 20)) == "by <name> on <name>: <number>")
        precondition(c.words("the file /Users/jo/x.png shows it, fps/GPU fine") == "the file <path> shows it, fps/GPU fine")
        let t = GameTest(id: "cooler", title: "A cooler Mac", group: "Main", about: "", steps: [], questions: ["Loud?", "Broken?"],
                         runs: [.init(name: "Normal", set: [:]), .init(name: "Cooler", set: ["WINMAC_HEAP_KEEP": "1"])])
        var r = TestRunResult(test: "cooler", run: 1, name: "Cooler", date: Date(timeIntervalSince1970: 1))
        r.lines = ["winmac_metal: x in /Users/jo/y"]
        r.use = GameUse(memoryGB: 12.34)
        r.processor = "report of jo\n  100 %  main"
        let text = TestReport(test: t, results: [r], answers: [0: " no ", 1: ""], note: "jo here", mac: "MacBook Pro, M5 Pro", version: "v",
                              settings: ["WINMAC_OUTPUT": "1280x720", "WINMAC_GAME_DIR": "Z:\\Users\\jo", "WINMAC_TITLE_PROFILE": "x", "PATH": "/bin"], cleaner: c).text
        precondition(!text.lowercased().contains("jo ") && !text.contains("Users") && !text.contains("GAME_DIR") && !text.contains("/bin"), text)
        precondition(text.contains("test: cooler, A cooler Mac") && text.contains("WINMAC_HEAP_KEEP=1") && text.contains("answer: no\n") && !text.contains("Broken?"), text)
        precondition(text.contains("memory 12.3 GB at most") && text.contains("  100 %  main") && text.contains("settings in every run: WINMAC_OUTPUT=1280x720\n"), text)
    }
}
