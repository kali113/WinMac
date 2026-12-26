import Foundation

// The tests for testers (data/tests.json): which switches each run gets, what its log says, and the one text
// file that a tester sends. The switches of a run are added to that one start. They are never saved, so the next normal
// start is as it was. No view here, so tests/TesterTests.swift covers it.

struct GameTest: Decodable, Identifiable, Equatable {
    struct Run: Decodable, Equatable {
        let name: String
        let set: [String: String]
    }
    let id: String
    /// The pull requests it belongs to: a number, or the last part of the branch's name.
    var pulls: [String]?
    let title: String
    let group: String
    let about: String
    let steps: [String]
    let questions: [String]
    let runs: [Run]
    /// Which run is played when, by its place in `runs`. Two runs are played off, on, on, off when this is missing.
    var order: [Int]?
    var families: [Int]?
    var minGB: Int?
    var macOS: Int?
    /// Hardware rays in every run. Missing: the player's own choice.
    var rays: Bool?
    /// Frame generation in every run. Missing: the player's own choice.
    var frameGeneration: Bool?
    /// A benchmark scene can play this test by itself.
    var scene: Bool?
    /// Seconds after the start at which tools/macos/cpu-sample.sh looks where the processor time goes.
    var processorAfter: Int?
    /// Patterns of log lines that belong to the result. The last few of each run are taken.
    var lines: [String]?
    /// A script that says first whether this Mac can answer. It needs Apple's command line tools.
    var check: String?
    /// What tools/macos/score-compute.py is asked about the log. The same tools.
    var score: [String]?

    var needsTools: Bool { check != nil || score != nil }
    var plan: [Int] { order ?? (runs.count == 2 ? [0, 1, 1, 0] : Array(runs.indices)) }
    var switches: Set<String> { runs.reduce(into: Set<String>()) { $0.formUnion($1.set.keys) } }
    var label: String { title }
    /// The names it goes by on GitHub: "#704" for a number, "quiet-sound" for a branch.
    var names: String { (pulls ?? []).map { $0.allSatisfy(\.isNumber) ? "#" + $0 : $0 }.joined(separator: ", ") }

    /// Every word of the search must be in the title, the text, the group, a pull request's name or a switch.
    /// The whole name of a pull request (with or without "#", or as "perf/quiet-sound") finds only its own test.
    static func found(_ search: String, in tests: [GameTest]) -> [GameTest] {
        let asked = search.lowercased().trimmingCharacters(in: .whitespacesAndNewlines)
        guard !asked.isEmpty else { return tests }
        let name = asked.hasPrefix("#") ? String(asked.dropFirst()) : asked.split(separator: "/").last.map(String.init) ?? asked
        let own = tests.filter { ($0.pulls ?? []).contains(name) }
        if !own.isEmpty { return own }
        let words = asked.split(separator: " ").compactMap { $0.split(separator: "=").first.map(String.init) }
        return tests.filter { t in
            let text = ([t.title, t.group, t.about] + (t.pulls ?? []) + Array(t.switches)).joined(separator: " ").lowercased()
            return words.allSatisfy(text.contains)
        }
    }

    /// Why this Mac cannot answer it, or nil.
    func unfit(family: Int?, ramGB: Int, macOS version: Int) -> String? {
        if let families, let family, !families.contains(family) {
            let names = [7: "M1", 8: "M2", 9: "M3 and M4", 10: "M5"]
            return "Only for " + families.compactMap { names[$0] }.joined(separator: ", ")
        }
        if let minGB, ramGB < minGB { return "Needs \(minGB) GB of memory" }
        if let macOS, version < macOS { return "Needs macOS \(macOS) or later" }
        return nil
    }
}

struct TestCall: Decodable {
    let tests: [GameTest]

    static func read(_ url: URL) throws -> TestCall { try JSONDecoder().decode(TestCall.self, from: Data(contentsOf: url)) }
}

extension Settings {
    /// The player's settings for every run of a test: the same but for what the test is about, and with a log.
    func prepared(for test: GameTest) -> Settings {
        var s = self
        s.keepLog = true
        for key in test.switches {
            s.values[key] = nil
            s.extra[key] = nil
        }
        if test.rays == true { s.values["RAYS"] = "1" }
        if let on = test.frameGeneration { s.values["WINMAC_METALFX_FG"] = on ? "1" : "0" }
        return s
    }

    /// What the launch scripts get: `base` without any switch of the test, then the switches of this run.
    static func environment(_ base: [String: String], test: GameTest, run: Int) -> [String: String] {
        var env = base
        for key in test.switches { env[key] = nil }
        env["WINMAC_METAL_STATS"] = "1"
        env["WINMAC_METAL_HITCH_MS"] = "100"
        env.merge(test.runs[run].set) { _, new in new }
        return env
    }

    /// The first start of the test version takes the game and the settings of the normal WinMac over, as a copy. What
    /// only works with parts that the test version does not have is left out.
    static func fromNormalWinMac(_ data: Data?) -> Data? {
        guard let data, var s = try? JSONDecoder().decode(Settings.self, from: data) else { return nil }
        s.values[wineRuntime.id] = nil
        for key in ["WINMAC_WINE_ARM64", "WINMAC_ARM64_TRANSLATOR", "WINMAC_ARM64EC", "WINMAC_SAVES_FOLDER", "WINMAC_DATA_DIR",
                    "WINMAC_SUPPORT_DIR", "WINMAC_CACHE_DIR", "WINMAC_CONFIG", "WINMAC_METAL_DLL", "WINMAC_METAL_DYLIB",
                    "WINMAC_CONTROLS_FILE", "WINMAC_PREBUILT"] { s.extra[key] = nil }
        return try? JSONEncoder().encode(s)
    }
}

/// What a run's log says about its speed, from the line that the game writes every five seconds.
struct RunNumbers: Codable, Equatable {
    var seconds = 0.0
    var fps = 0.0
    var slowest = 0.0
    var gpuMs = 0.0
    var p95Ms: Double?
    var p99Ms: Double?
    var worstMs = 0.0
    var hitches = 0
    var gpuErrors = 0
    /// True when the run was too short for the quiet part at its end, so all of it was counted.
    var short = false

    /// The part that counts: up to three minutes, which end 20 seconds before the game was closed.
    static let last = 20.0, most = 180.0

    static func plain(_ line: Substring) -> String {
        line.replacingOccurrences(of: "\u{1B}\\[[0-9;]*[A-Za-z]", with: "", options: .regularExpression)
    }

    static func fields(_ line: String) -> [String: String] {
        var out: [String: String] = [:]
        for part in line.split(separator: " ") {
            guard let eq = part.firstIndex(of: "="), eq != part.startIndex else { continue }
            out[String(part[..<eq])] = part[part.index(after: eq)...].trimmingCharacters(in: CharacterSet(charactersIn: "\""))
        }
        return out
    }

    /// Seconds since midnight, from the time at the start of a line ("2026-12-20T16:07:03.302613Z").
    static func clock(_ line: String) -> Double? {
        guard let t = line.firstIndex(of: "T"), let z = line.firstIndex(of: "Z"), t < z else { return nil }
        let parts = line[line.index(after: t)..<z].split(separator: ":").compactMap { Double($0) }
        return parts.count == 3 ? parts[0] * 3600 + parts[1] * 60 + parts[2] : nil
    }

    init?(log: String) {
        struct Window { var at: Double, seconds: Double, f: [String: String], b: [String: String]? }
        var windows: [Window] = []
        var places: [String: Int] = [:]
        var day = 0.0, before = 0.0
        for raw in log.split(whereSeparator: \.isNewline) {
            let frame = raw.contains("metal frame summary")
            guard frame || raw.contains("metal cpu breakdown") else { continue }
            let line = Self.plain(raw)
            let f = Self.fields(line)
            if !frame {
                if let n = f["frame"], let i = places[n] { windows[i].b = f }
                continue
            }
            guard let time = Self.clock(line), let fps = f["fps"].flatMap(Double.init), fps >= 0 else { continue }
            if time + day < before { day += 86400 }
            before = time + day
            if let n = f["frame"] { places[n] = windows.count }
            windows.append(Window(at: before, seconds: 5, f: f, b: nil))
        }
        guard let end = windows.last?.at, let start = windows.first?.at else { return nil }
        var counted = windows.filter { $0.at <= end - Self.last && $0.at > end - Self.last - Self.most }
        if end - start < 90 || counted.count < 6 {
            counted = windows
            short = true
        }
        func values(_ key: String, _ from: (Window) -> [String: String]?) -> [Double] { counted.compactMap { from($0)?[key].flatMap(Double.init) } }
        func mean(_ v: [Double]) -> Double { v.isEmpty ? 0 : v.reduce(0, +) / Double(v.count) }
        func middle(_ v: [Double]) -> Double? { v.isEmpty ? nil : v.sorted()[v.count / 2] }
        let rates = values("fps") { $0.f }
        seconds = Double(counted.count) * 5
        fps = mean(rates)
        slowest = rates.min() ?? 0
        gpuMs = mean(values("gpu_ms") { $0.f })
        p95Ms = middle(values("p95_ms") { $0.b })
        p99Ms = middle(values("p99_ms") { $0.b })
        worstMs = values("worst_ms") { $0.f }.max() ?? 0
        hitches = Int(values("hitches") { $0.f }.reduce(0, +))
        gpuErrors = Int(values("gpu_errors") { $0.f }.max() ?? 0)
    }

    init(_ r: BenchmarkResult) {
        seconds = r.duration_s ?? 0
        fps = r.fps ?? 0
        slowest = r.windows?.fps_min ?? 0
        gpuMs = r.windows?.gpu_ms_mean ?? 0
        p95Ms = r.windows?.p95_ms_median
        p99Ms = r.windows?.p99_ms_median
        worstMs = r.windows?.worst_ms_max ?? 0
        hitches = r.windows?.hitches ?? 0
        gpuErrors = r.windows?.gpu_errors ?? 0
    }
}

/// One look at the game from outside: its memory and the processor time it has used so far.
struct GameLook: Codable, Equatable {
    var at: Double
    var memoryGB: Double
    var processorSeconds: Double
}

struct GameUse: Codable, Equatable {
    var mostGB: Double
    var endGB: Double
    /// Of one core, over the part of the run that the frame rate is taken from.
    var processor: Double?

    init(memoryGB: Double) { (mostGB, endGB) = (memoryGB, memoryGB) }

    init?(_ looks: [GameLook]) {
        guard let last = looks.last else { return nil }
        mostGB = looks.map(\.memoryGB).max() ?? 0
        endGB = last.memoryGB
        let part = looks.filter { $0.at <= last.at - RunNumbers.last && $0.at > last.at - RunNumbers.last - RunNumbers.most }
        let used = part.count < 3 ? looks : part
        if let a = used.first, let b = used.last, b.at - a.at >= 20 {
            processor = 100 * (b.processorSeconds - a.processorSeconds) / (b.at - a.at)
        }
    }

    /// The game among all processes, from `ps -Axww -o pid=,time=,args=`: winmac.exe itself, not a shell or Python script
    /// that names it, and the busiest where there are several.
    static func game(in list: String) -> (pid: Int32, seconds: Double)? {
        var best: (pid: Int32, seconds: Double)?
        for line in list.split(whereSeparator: \.isNewline) where line.contains("winmac.exe") {
            let parts = line.split(separator: " ", maxSplits: 2, omittingEmptySubsequences: true)
            guard parts.count == 3, let pid = Int32(parts[0]) else { continue }
            let first = parts[2].split(separator: " ").first.map(String.init) ?? ""
            let program = first.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init) ?? ""
            if ["sh", "bash", "zsh", "env", "tee", "script", "awk", "grep", "ps"].contains(program) || program.lowercased().hasPrefix("python") { continue }
            let time = parts[1].split(whereSeparator: { $0 == ":" || $0 == "-" }).compactMap { Double($0) }
            var seconds = 0.0
            for (i, value) in time.enumerated() { seconds = seconds * (time.count == 4 && i == 1 ? 24 : 60) + value }
            if best == nil || seconds > best!.seconds { best = (pid, seconds) }
        }
        return best
    }
}

struct TestRunResult: Codable, Identifiable, Equatable {
    var id = UUID()
    var test: String
    var run: Int
    var name: String
    var date: Date
    var numbers: RunNumbers?
    var use: GameUse?
    var heat: String?
    var scene: String?
    /// Nil for a normal end.
    var problem: String?
    var lines: [String] = []
    var processor: String?
    var score: String?
    /// The settings of the run, already without paths.
    var switches: [String: String] = [:]
}

/// Takes out of a text what says who somebody is or where their files are.
struct Cleaner {
    var names: [String]
    private static let path = #"((?<![A-Za-z])[A-Za-z]:[\\/]|\\\\|~/|/(Users|Volumes|private|var|tmp|Applications|Library|opt|System|usr|home)/)"#

    /// The names that must not be in a file: the user's, the account's and the Mac's.
    static var mine: Cleaner {
        let host = ProcessInfo.processInfo.hostName
        return Cleaner(names: [NSFullUserName(), NSUserName(), host, host.components(separatedBy: ".").first ?? "", Host.current().localizedName ?? ""])
    }

    func names(in text: String) -> String {
        var out = text
        for name in Set(names).sorted(by: { $0.count > $1.count }) where name.count >= 2 {
            let pattern = "(?<![A-Za-z0-9])" + NSRegularExpression.escapedPattern(for: name) + "(?![A-Za-z0-9])"
            out = out.replacingOccurrences(of: pattern, with: "<name>", options: [.regularExpression, .caseInsensitive])
        }
        return out
    }

    /// A line of a log. A folder's name can have spaces, so nothing after the start of a path is kept.
    func line(_ text: String) -> String {
        var out = text
        if let at = out.range(of: Self.path, options: .regularExpression) { out = out[..<at.lowerBound] + "<path>" }
        out = out.replacingOccurrences(of: #"(?i)(?<![\w.-])(?!winmac\.exe)[\w.-]+\.(exe|rpf|dll)\b"#, with: "<file>", options: .regularExpression)
        out = out.replacingOccurrences(of: #"\b[0-9a-fA-F]{32,}\b"#, with: "<number>", options: .regularExpression)
        return String(names(in: out).prefix(400))
    }

    /// What the tester wrote: their words stay, a path in them goes.
    func words(_ text: String) -> String {
        names(in: text.replacingOccurrences(of: Self.path + #"\S*"#, with: "<path>", options: .regularExpression))
    }
}

struct TestReport {
    var test: GameTest
    var results: [TestRunResult]
    /// By the question's place in the test.
    var answers: [Int: String]
    var note = ""
    var mac: String
    var version: String
    var settings: [String: String]
    var cleaner = Cleaner.mine

    /// Every switch that is no path and holds nothing private. Numbers and short words only.
    static func safe(_ switches: [String: String]) -> [String: String] {
        switches.filter { key, value in
            key.range(of: #"^(WINMAC_[A-Z0-9_]+|RAYS|RAYS_PLUS|WINEMSYNC|BRIDGE_DIR)$"#, options: .regularExpression) != nil
                && key.range(of: "(_DIR|_PATH|_FILE|_ROOT|_LOG|_URL|_EXE|_DLL|_DYLIB|TOKEN|SECRET|PROFILE|CONFIG)$", options: .regularExpression) == nil
                && value.count <= 64 && value.range(of: #"^[A-Za-z0-9.,;:=%_+-]*$"#, options: .regularExpression) != nil
        }
    }

    static func shown(_ switches: [String: String]) -> String {
        switches.isEmpty ? "none" : switches.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }.joined(separator: " ")
    }

    static func shown(_ n: RunNumbers) -> String {
        func f(_ v: Double, _ digits: Int = 1) -> String { String(format: "%.\(digits)f", v) }
        var parts = ["\(f(n.fps, 2)) fps", "slowest 5 s \(f(n.slowest))", "GPU \(f(n.gpuMs)) ms"]
        if let p = n.p95Ms { parts.append("p95 \(f(p)) ms") }
        if let p = n.p99Ms { parts.append("p99 \(f(p)) ms") }
        parts += ["worst frame \(f(n.worstMs, 0)) ms", "hitches \(n.hitches)", "GPU errors \(n.gpuErrors)"]
        return parts.joined(separator: ", ") + " (over \(Int(n.seconds)) s\(n.short ? ", a short run" : ""))"
    }

    var text: String {
        var out = ["WinMac test result, Petre's test version",
                   "test: \(test.id), \(test.label)", "version: \(version)", "mac: \(mac)",
                   "settings in every run: " + Self.shown(Self.safe(settings))]
        let ordered = results.sorted { $0.date < $1.date }
        if ordered.isEmpty { out.append("no run was played") }
        for (i, r) in ordered.enumerated() {
            out += ["", "run \(i + 1): \(r.name)" + (r.scene.map { ", scene \($0)" } ?? "")]
            out.append("  switches of the test: " + Self.shown(Self.safe(test.runs.indices.contains(r.run) ? test.runs[r.run].set : [:])))
            out.append("  " + (r.numbers.map(Self.shown) ?? "no numbers in the log"))
            if let u = r.use {
                out.append(String(format: "  memory %.1f GB at most, %.1f GB at the end", u.mostGB, u.endGB)
                    + (u.processor.map { String(format: ", processor %.0f %% of a core", $0) } ?? ""))
            }
            if let heat = r.heat { out.append("  heat as macOS says it: \(heat)") }
            if let problem = r.problem { out.append("  " + cleaner.line(problem)) }
            out += r.lines.map { "  log: " + cleaner.line($0) }
        }
        let said = test.questions.enumerated().compactMap { i, q -> [String]? in
            let a = (answers[i] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            return a.isEmpty ? nil : ["", "question: \(q)", "answer: \(cleaner.words(a))"]
        }
        out += said.flatMap { $0 }
        let more = note.trimmingCharacters(in: .whitespacesAndNewlines)
        if !more.isEmpty { out += ["", "also: " + cleaner.words(more)] }
        for (i, r) in ordered.enumerated() {
            for (title, part) in [("graphics time by program", r.score), ("processor time", r.processor)] {
                guard let part else { continue }
                out += ["", "\(title), run \(i + 1): \(r.name)"] + part.split(separator: "\n", omittingEmptySubsequences: false).prefix(200).map { cleaner.line(String($0)) }
            }
        }
        return out.joined(separator: "\n") + "\n"
    }

    var fileName: String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "MMdd-HHmm"
        return "winmac-test-\(test.id)-\(f.string(from: results.map(\.date).max() ?? Date())).txt"
    }

    /// The first three lines that name each switch of the run, which say if it is on, and the last lines that the test asks
    /// for, at most eight for each pattern. No line twice.
    static func lines(of log: String, patterns: [String], switches: [String] = []) -> [String] {
        guard !patterns.isEmpty || !switches.isEmpty else { return [] }
        let all = log.split(whereSeparator: \.isNewline).filter { !$0.isEmpty }
        var found: [Substring] = []
        for name in switches.sorted() { found += all.lazy.filter { $0.contains(name) }.prefix(3) }
        for pattern in patterns { found += all.lazy.reversed().filter { $0.range(of: pattern, options: .regularExpression) != nil }.prefix(8).reversed() }
        var seen = Set<String>()
        return found.map { RunNumbers.plain($0) }.filter { seen.insert($0).inserted }
    }
    }
}
