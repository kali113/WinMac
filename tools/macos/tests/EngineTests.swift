// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
// swiftc tools/macos/{launcher/{Launch,Engine},tests/EngineTests}.swift -o target/test-engine && target/test-engine
import Foundation

@main
struct EngineTests {
    static func main() throws {
        let start = EngineProgress(log: "")
        precondition(start.step == 0 && start.fraction == 0)
        var p = EngineProgress(log: "STEP 1 5 Checking this Mac\nSTEP 2 5 Downloading the engine\nPROGRESS 40\nPROGRESS 50\n")
        precondition(p.step == 2 && p.text == "Downloading the engine" && p.percent == 50 && abs(p.fraction - 0.3) < 0.001)
        p = EngineProgress(log: "PROGRESS 99\nSTEP 3 5 Unpacking\nSTEP 9 5 no\nSTEP x y z\nPROGRESS much")
        precondition(p.step == 3 && p.percent == nil && p.text == "Unpacking", "a new step starts without the old percentage")
        precondition(EngineProgress.failure(log: "STEP 1 5 x\nerror: Quit the game first.\n") == "Quit the game first.")
        precondition(EngineProgress.failure(log: "fine") == nil)

        let fm = FileManager.default
        let temp = fm.temporaryDirectory.resolvingSymlinksInPath().appendingPathComponent("winmac-engine-\(UUID().uuidString)")
        defer { try? fm.removeItem(at: temp) }
        let root = temp.appendingPathComponent("WinMac")
        let script = root.appendingPathComponent("tools/macos/repro-native.sh")
        try fm.createDirectory(at: script.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data("#!/bin/sh\n".utf8).write(to: script)
        try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: script.path)

        // engine.json: none for a build from source.
        precondition(EngineInfo.installed(root: root) == nil)
        let note = root.appendingPathComponent("target/engine/engine.json")
        try fm.createDirectory(at: note.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(#"{"version": "0.1.17", "commit": "abc", "format": 1}"#.utf8).write(to: note)
        precondition(EngineInfo.installed(root: root)?.version == "0.1.17")

        func program(_ path: String, machine: UInt16 = 0x8664, size: Int = 4096) throws -> URL {
            var bytes = Data(count: max(size, 512))
            func put(_ values: [UInt8], _ at: Int) { bytes.replaceSubrange(at..<(at + values.count), with: values) }
            put([0x4d, 0x5a], 0)
            put([0x80, 0, 0, 0], 0x3c)
            put([0x50, 0x45, 0, 0, UInt8(machine & 0xff), UInt8(machine >> 8)], 0x80)
            put([112, 0], 0x80 + 20)
            put([0x0b, 0x02], 0x80 + 24)
            let url = temp.appendingPathComponent(path)
            try fm.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try bytes.write(to: url)
            return url
        }
        func problem(_ path: String) -> String? {
            if case .problem(let why) = GameFinder.look(at: temp.appendingPathComponent(path), root: root) { return why }
            return nil
        }
        // The program beside the packages wins over a larger one, and an installer that cannot run is passed over.
        let game = try program("game/main.exe")
        try Data().write(to: temp.appendingPathComponent("game/data.rpf"))
        _ = try program("game/tools/setup.exe", size: 90_000)
        _ = try program("game/helper32.exe", machine: 0x014c, size: 200_000)
        precondition(GameFinder.look(at: temp.appendingPathComponent("game"), root: root) == .found(exe: game, folder: game.deletingLastPathComponent()))
        precondition(GameFinder.look(at: game, root: root) == .found(exe: game, folder: game.deletingLastPathComponent()))
        // A folder above the game works too.
        let deep = try program("shelf/a/game.exe")
        precondition(GameFinder.look(at: temp.appendingPathComponent("shelf"), root: root) == .found(exe: deep, folder: deep.deletingLastPathComponent()))
        try fm.createDirectory(at: temp.appendingPathComponent("empty"), withIntermediateDirectories: true)
        precondition(problem("empty")?.contains("no .exe") == true && problem("missing")?.contains("cannot be read") == true)
        _ = try program("arm/x.exe", machine: 0xaa64)
        precondition(problem("arm")?.contains("ARM64") == true, "\(problem("arm") ?? "found")")
        precondition(problem("game/data.rpf")?.contains(".exe") == true)
        _ = try program("WinMac/inside/x.exe")
        precondition(problem("WinMac/inside")?.contains("outside the WinMac folder") == true)
        print("Engine progress and game finder tests passed")
    }
}
