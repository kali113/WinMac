// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
import Foundation

// The ready-built engine, and finding the game in the folder a player picks.

/// The note a ready-built engine carries (target/engine/engine.json). An engine built from source has none.
struct EngineInfo: Decodable, Equatable {
    var version: String
    var commit: String?

    static func installed(root: URL) -> EngineInfo? {
        (try? Data(contentsOf: root.appendingPathComponent("target/engine/engine.json")))
            .flatMap { try? JSONDecoder().decode(EngineInfo.self, from: $0) }
    }
}

/// How far tools/macos/install-engine.sh is, from the STEP and PROGRESS lines of its log.
struct EngineProgress: Equatable {
    var step = 0
    var of = 5
    var text = "Starting"
    /// The download, 0 to 100, while it runs.
    var percent: Int?

    init(log: String) {
        for line in log.split(whereSeparator: \.isNewline) {
            let parts = line.split(separator: " ", maxSplits: 3).map(String.init)
            if parts.count == 4, parts[0] == "STEP", let n = Int(parts[1]), let all = Int(parts[2]), all > 0, (1...all).contains(n) {
                (step, of, text, percent) = (n, all, parts[3], nil)
            } else if parts.count == 2, parts[0] == "PROGRESS", let p = Int(parts[1]) {
                percent = min(100, max(0, p))
            }
        }
    }

    /// The bar moves on with each step, and within the download, which is most of the wait.
    var fraction: Double { (Double(max(0, step - 1)) + Double(percent ?? 0) / 100) / Double(max(1, of)) }

    /// The reason a run gave for stopping, without the script's prefix.
    static func failure(log: String) -> String? {
        log.split(whereSeparator: \.isNewline).last { $0.hasPrefix("error: ") }.map { String($0.dropFirst(7)) }
    }
}

extension Settings {
    static func engineProcess(root: URL, dmg: URL?, replace: Bool) -> Process {
        let p = Process()
        p.currentDirectoryURL = root
        p.executableURL = URL(fileURLWithPath: "/bin/bash")
        p.arguments = [root.appendingPathComponent("tools/macos/install-engine.sh").path] + (replace ? ["--replace"] : [])
        var env = baseEnvironment
        env.removeValue(forKey: "GPTK_DMG")
        if let dmg { env["GPTK_DMG"] = dmg.path }
        p.environment = env
        return p
    }
}

enum GameFinder {
    enum Result: Equatable {
        case found(exe: URL, folder: URL)
        case problem(String)
    }

    /// The game's program in a folder: a player knows the folder, not which .exe of several it is. The one beside the
    /// game's own packages wins, then the largest. An .exe chosen directly is taken as it is.
    static func look(at url: URL, root: URL) -> Result {
        let fm = FileManager.default
        var isFolder: ObjCBool = false
        guard fm.fileExists(atPath: url.path, isDirectory: &isFolder) else { return .problem("This folder cannot be read.") }
        func issue(_ exe: URL) -> String? {
            var s = Settings()
            s.exe = exe.path
            s.folder = exe.deletingLastPathComponent().path
            return s.problem(root: root)
        }
        guard isFolder.boolValue else {
            guard url.pathExtension.lowercased() == "exe" else { return .problem("Choose the game’s folder, or its .exe file.") }
            return issue(url).map(Result.problem) ?? .found(exe: url, folder: url.deletingLastPathComponent())
        }
        let base = url.standardizedFileURL.pathComponents.count
        var programs: [(url: URL, size: Int, packed: Bool)] = []
        let walk = fm.enumerator(at: url, includingPropertiesForKeys: [.fileSizeKey, .isRegularFileKey],
                                 options: [.skipsHiddenFiles, .skipsPackageDescendants])
        var seen = 0
        while let file = walk?.nextObject() as? URL {
            seen += 1
            if seen > 20_000 { break }
            // The program sits at the top or a folder or two below it.
            if file.standardizedFileURL.pathComponents.count - base >= 3 { walk?.skipDescendants() }
            guard file.pathExtension.lowercased() == "exe", let info = try? file.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey]),
                  info.isRegularFile == true else { continue }
            let beside = (try? fm.contentsOfDirectory(atPath: file.deletingLastPathComponent().path)) ?? []
            programs.append((file.resolvingSymlinksInPath(), info.fileSize ?? 0, beside.contains { $0.lowercased().hasSuffix(".rpf") }))
        }
        guard !programs.isEmpty else { return .problem("There is no .exe file in this folder. Choose the folder that holds the whole game.") }
        programs.sort { ($0.packed ? 1 : 0, $0.size) > ($1.packed ? 1 : 0, $1.size) }
        var first: String?
        for program in programs.prefix(12) {
            guard let why = issue(program.url) else { return .found(exe: program.url, folder: program.url.deletingLastPathComponent()) }
            if first == nil { first = why }
        }
        return .problem(first ?? "No program in this folder can run.")
    }
}
