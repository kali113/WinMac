import Foundation

// Benchmarks: a scene is a route, a time of day and the weather, loaded from the community server and played by the
// engine itself, so that every run is the same drive. tools/macos/benchmark.py runs one and writes its result.

/// A scene as the server lists it.
struct SceneInfo: Codable, Identifiable, Equatable {
    var id: String
    var version: Int
    var name: String
    var detail: String?
    var seconds: Int
    var clock: String?
    var weather: String?

    var facts: String {
        ["\(seconds) seconds", clock.map { "at \($0)" }, weather].compactMap { $0 }.joined(separator: ", ")
    }
}

/// One finished run, as tools/macos/benchmark.py wrote it. Everything is optional: older results have less.
struct BenchmarkResult: Codable, Equatable {
    struct Scene: Codable, Equatable {
        var id: String
        var version: Int?
        var name: String?
        var seconds: Double?
    }
    struct Windows: Codable, Equatable {
        var fps_min: Double?
        var fps_p10: Double?
        var fps_median: Double?
        var p95_ms_median: Double?
        var worst_ms_max: Double?
        var gpu_ms_mean: Double?
        var p99_ms_median: Double?
        var hitches: Int?
        var gpu_errors: Int?
    }
    var name: String?
    var utc: String?
    var valid: Bool?
    var comparable: Bool?
    var reasons: [String]?
    var fps: Double?
    var duration_s: Double?
    var windows: Windows?
    var scene: Scene?
    /// Every switch the run was given, as it was.
    var switches: [String: String]?
    /// The choices saved in the game's F10 menu, which the run copied with the saves.
    var menu: [String: String]?
    var app_version: String?
    /// Seconds into the scene, and the frame rate of the five seconds that end there.
    var series: [[Double]]?
    var log: String?

    var date: Date? { utc.flatMap { text in
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f.date(from: text) ?? ISO8601DateFormatter().date(from: text)
    } }
    /// Runs from before the route and pauses counted say `valid` for one that cannot be compared.
    var scored: Bool { valid == true && comparable != false && (fps ?? 0) > 0 }
    var noScore: String {
        guard let reasons, !reasons.isEmpty else { return valid == true ? "The route was disturbed or the game was paused" : "It was stopped" }
        return reasons.joined(separator: ". ")
    }
}

struct BenchmarkRun: Identifiable, Equatable {
    let id: String
    let folder: URL
    let result: BenchmarkResult

    var points: [(t: Double, fps: Double)] { (result.series ?? []).compactMap { $0.count == 2 ? ($0[0], $0[1]) : nil } }
}

enum BenchmarkStore {
    static let folder = URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support/WinMac Test/Benchmarks")
    static let scenes = URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support/WinMac Test/Scenes")

    /// Every saved run, newest first.
    static func runs(in folder: URL = folder) -> [BenchmarkRun] {
        let fm = FileManager.default
        func children(_ url: URL) -> [URL] { (try? fm.contentsOfDirectory(at: url, includingPropertiesForKeys: nil, options: .skipsHiddenFiles)) ?? [] }
        return children(folder).flatMap { children($0.appendingPathComponent("runs")) }.compactMap { run -> BenchmarkRun? in
            guard let data = try? Data(contentsOf: run.appendingPathComponent("result.json")),
                  let result = try? JSONDecoder().decode(BenchmarkResult.self, from: data) else { return nil }
            return BenchmarkRun(id: run.path, folder: run, result: result)
        }.sorted { ($0.result.utc ?? "") > ($1.result.utc ?? "") }
    }
}

extension BenchmarkResult {
    /// F10 choices that are not the same in two runs, in words. They count as settings, but are not in the app's.
    func menuDifferences(from other: BenchmarkResult) -> [String] {
        guard let mine = menu, let theirs = other.menu else { return [] }
        return Set(mine.keys).union(theirs.keys).filter { mine[$0] != theirs[$0] }.sorted().map {
            "\($0.replacingOccurrences(of: "_", with: " ")): \(mine[$0] ?? "default"), instead of \(theirs[$0] ?? "default")"
        }
    }
}

/// Two runs side by side, and what may be said about them.
struct Comparison: Equatable {
    /// Two equal runs differ by up to about this much, so a smaller gap says nothing.
    static let noise = 1.5
    let title: String
    let detail: String

    init(a: BenchmarkRun, b: BenchmarkRun) {
        guard a.id != b.id else {
            (title, detail) = ("Choose two different runs", "A and B are the same run.")
            return
        }
        guard a.result.scored, b.result.scored else {
            (title, detail) = ("No score to compare", "A run without a score was disturbed or stopped early.")
            return
        }
        guard a.result.scene?.id == b.result.scene?.id, a.result.scene?.version == b.result.scene?.version else {
            (title, detail) = ("Different scenes", "Only runs of the same scene and the same version of it can be compared.")
            return
        }
        let gap = (a.result.fps ?? 0) - (b.result.fps ?? 0)
        let text = String(format: "The gap is %.1f fps. Two equal runs can differ by about %.1f fps, so ", abs(gap), Self.noise)
        title = abs(gap) < Self.noise ? "Too close to call" : (gap > 0 ? "A" : "B") + " is faster"
        detail = text + (abs(gap) < Self.noise ? "run both again before you decide." : "this is likely real. Repeat it to be sure.")
    }
}

/// Progress of a run, from the PHASE and PROGRESS lines of the runner.
struct BenchmarkProgress: Equatable {
    enum Phase: String { case preparing, loading, measuring, done }
    var phase = Phase.preparing
    var seconds = 0.0
    var of = 0.0

    init(output: String) {
        for line in output.split(whereSeparator: \.isNewline) {
            let parts = line.split(separator: " ").map(String.init)
            if parts.count >= 2, parts[0] == "PHASE", let p = Phase(rawValue: parts[1]) { phase = p }
            if parts.count >= 3, parts[0] == "PROGRESS", let now = Double(parts[1]), let all = Double(parts[2]) { (seconds, of) = (now, all) }
        }
    }

    var text: String {
        switch phase {
        case .preparing: "Getting ready. Your saves are copied, the originals stay untouched"
        case .loading: "The game starts and loads. Leave the keyboard and mouse alone"
        case .measuring: of > 0 ? "Measuring, \(Int(seconds)) of \(Int(of)) seconds" : "Measuring"
        case .done: "Done"
        }
    }
    var fraction: Double? { phase == .measuring && of > 0 ? min(1, seconds / of) : nil }
}

// MARK: - Scenes from the server

/// A signed scene. The signature is checked with the system's ssh-keygen against the maintainer's release key, so a
/// scene that the server, or anyone between it and this Mac, changed is not played.
struct SceneClient {
    var client = CommunityClient()
    var signers: URL
    var folder = BenchmarkStore.scenes

    struct Problem: LocalizedError {
        let errorDescription: String?
        init(_ text: String) { errorDescription = text }
    }
    private struct List: Decodable { let scenes: [SceneInfo] }
    private struct Download: Decodable { let id: String; let version: Int; let scene: String; let signature: String }

    func list() async throws -> [SceneInfo] { try await client.get("v1/scenes", as: List.self).scenes }

    func file(_ scene: SceneInfo) -> URL { folder.appendingPathComponent("\(scene.id)-v\(scene.version).json") }
    func has(_ scene: SceneInfo) -> Bool { Self.safe(scene.id) && FileManager.default.fileExists(atPath: file(scene).path) }
    static func safe(_ id: String) -> Bool { id.range(of: #"\A[a-z0-9][a-z0-9-]{0,39}\z"#, options: .regularExpression) != nil }

    /// Downloads a scene, checks it and keeps it. Nothing is written before the signature is right.
    func fetch(_ scene: SceneInfo) async throws -> URL {
        guard Self.safe(scene.id) else { throw Problem("The server sent a scene with a wrong name.") }
        let got = try await client.get("v1/scenes/\(scene.id)", as: Download.self)
        guard got.id == scene.id, got.version == scene.version else { throw Problem("This scene has just been updated. Look for new scenes and try again.") }
        try verify(Data(got.scene.utf8), signature: got.signature)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try Data(got.signature.utf8).write(to: file(scene).appendingPathExtension("sig"), options: .atomic)
        try Data(got.scene.utf8).write(to: file(scene), options: .atomic)
        return file(scene)
    }

    /// A kept scene is checked again before each run: the file could have been changed since.
    func ready(_ scene: SceneInfo) throws -> URL {
        let file = file(scene)
        guard let data = try? Data(contentsOf: file), let signature = try? String(contentsOf: file.appendingPathExtension("sig"), encoding: .utf8)
        else { throw Problem("Get the scene first.") }
        try verify(data, signature: signature)
        return file
    }

    func verify(_ data: Data, signature: String) throws {
        // The names in the signers file are the first word of each line.
        let lines = ((try? String(contentsOf: signers, encoding: .utf8)) ?? "").split(whereSeparator: \.isNewline)
        let names = lines.compactMap { $0.hasPrefix("#") ? nil : $0.split(separator: " ").first.map(String.init) }
        let sig = FileManager.default.temporaryDirectory.appendingPathComponent("winmac-\(UUID().uuidString).sig")
        try Data(signature.utf8).write(to: sig)
        defer { try? FileManager.default.removeItem(at: sig) }
        for name in names {
            let p = Process()
            let input = Pipe()
            p.executableURL = URL(fileURLWithPath: "/usr/bin/ssh-keygen")
            p.arguments = ["-Y", "verify", "-f", signers.path, "-I", name, "-n", "winmac-scene", "-s", sig.path]
            p.standardInput = input
            p.standardOutput = FileHandle.nullDevice
            p.standardError = FileHandle.nullDevice
            guard (try? p.run()) != nil else { continue }
            try? input.fileHandleForWriting.write(contentsOf: data)
            try? input.fileHandleForWriting.close()
            p.waitUntilExit()
            if p.terminationStatus == 0 { return }
        }
        throw Problem("This scene is not signed by the maintainer, so WinMac does not use it.")
    }
}

extension CommunityClient {
    func get<T: Decodable>(_ path: String, as type: T.Type) async throws -> T { try await send(request(path), as: type) }
}

extension Settings {
    /// The launch settings of the app as they are, with the benchmark's script in the launcher's place.
    func benchmarkProcess(root: URL, scene: URL, name: String) -> Process {
        let p = process(root: root)
        p.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        p.arguments = [root.appendingPathComponent("tools/macos/benchmark.py").path, "scene", scene.path, "--exe", exe, "--name", name, "--from-env"]
        return p
    }
}
