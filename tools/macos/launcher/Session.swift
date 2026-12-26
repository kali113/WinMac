// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
import SwiftUI
import UniformTypeIdentifiers

let root = Bundle.main.bundleURL.deletingLastPathComponent()
let fm = FileManager.default
let logs = root.appendingPathComponent("bench-logs")
let shaderAdvice = """
WinMac translates shaders from the game’s shader pack before play, pre-warming Metal IR and standalone compute pipelines. The first scan can take a few minutes; later starts skip it when the pack and settings match.

To avoid in-game pipeline stutters altogether, use Settings → Speed and memory → Prepare all (or select All pipelines before launch) to prebuild the full Metal pipeline archive outside the game.
"""

@MainActor
final class Session: ObservableObject {
    private let defaults: UserDefaults
    let profile: LaunchProfile
    @Published var settings: Settings {
        didSet { defaults.set(try? JSONEncoder().encode(settings), forKey: profile.key) }
    }
    @Published var running = false
    @Published var settingUp = false
    @Published var dmg: URL?
    @Published var arm64Dmg: URL?
    @Published var arm64Loader: URL?
    @Published var arm64Profile: URL?
    @Published var status = "Idle"
    @Published var output = ""
    @Published var error: String?
    @Published var log: URL?
    private var task: Process?
    private var temporary = false
    private var timer: Timer?

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        do {
            profile = try LaunchProfile(path: ProcessInfo.processInfo.environment["WM_LAUNCHER_PRESET"])
        } catch {
            FileHandle.standardError.write(Data("Cannot open launcher preset. Check its path and settings.\n".utf8))
            exit(EXIT_FAILURE)
        }
        settings = profile.restore(defaults.data(forKey: profile.key))
        // Bring the Wine prefixes' saves and controls into the saves folder before the Controls page reads them.
        if savesShared { SavesFolder.run(root: root, ["prepare"], environment: launchEnvironment) }
        savesFolder = SavesFolder.current(environment: launchEnvironment)
        readF10()
    }

    // MARK: Choices made in the game

    /// What is saved with F10 (settings.ini), without the entries at default.
    @Published private(set) var f10: [String: String] = [:]
    /// What `clearF10` took out, for Undo.
    @Published private(set) var f10Cleared: [String: String] = [:]

    /// Only the shared saves folder is looked at: elsewhere the app does not know which file the game reads.
    private var f10File: URL? { savesShared ? F10.file(in: savesFolder) : nil }

    func readF10() {
        let now = f10File.flatMap { try? String(contentsOf: $0, encoding: .utf8) }.map(F10.read) ?? [:]
        if now != f10 { f10 = now }
    }

    /// Puts these choices back to default, so that the settings of the app count. Every other line of the file stays.
    func clearF10(_ list: [F10Win]) {
        let old = f10.filter { entry in list.contains { $0.key == entry.key } }
        if writeF10(old.mapValues { _ in "default" }) { f10Cleared.merge(old) { _, new in new } }
    }

    func undoF10() { if writeF10(f10Cleared) { f10Cleared = [:] } }
    func forgetF10() { f10Cleared = [:] }

    private func writeF10(_ values: [String: String]) -> Bool {
        // The game keeps its own copy of the choices while it runs.
        guard !running, let file = f10File?.resolvingSymlinksInPath() else { return false }
        do {
            try F10.setting(String(contentsOf: file, encoding: .utf8), values).write(to: file, atomically: true, encoding: .utf8)
        } catch {
            self.error = "The choices saved in the game could not be changed.\n\n" + error.localizedDescription
            return false
        }
        readF10()
        return true
    }

    /// The saved choices that the game takes in place of these settings.
    func f10Wins(over other: Settings? = nil) -> [F10Win] { F10.wins(f10, over: other ?? settings, in: .app) }

    @Published var savesFolder = SavesFolder.current()
    private var launchEnvironment: [String: String] { settings.process(root: root).environment ?? [:] }
    /// False when WINMAC_SAVES_FOLDER=0, WINMAC_DATA_DIR or data_dir in winmac.toml keep saves elsewhere.
    var savesShared: Bool { SavesFolder.used(by: launchEnvironment, root: root) }
    var savesDefault: Bool {
        savesFolder.resolvingSymlinksInPath() == SavesFolder.defaultFolder(environment: launchEnvironment).resolvingSymlinksInPath()
    }

    /// Copies the saves folder into one the player picks (tools/macos/saves-folder.sh set) and uses it from then on.
    func chooseSavesFolder() {
        guard !running else { return }
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.prompt = "Use This Folder"
        panel.message = "Your saves, in-game settings and controls are copied here. The current folder is left as it is."
        guard panel.runModal() == .OK, let url = panel.url?.resolvingSymlinksInPath() else { return }
        moveSaves(["set", url.path])
    }

    func resetSavesFolder() {
        guard !running else { return }
        moveSaves(["reset"])
    }

    private func moveSaves(_ arguments: [String]) {
        if let problem = SavesFolder.run(root: root, arguments, environment: launchEnvironment) {
            error = "Your saves stay where they were.\n\n" + problem
        }
        savesFolder = SavesFolder.current(environment: launchEnvironment)
        f10Cleared = [:]
        readF10()
    }

    var checks: [(String, Bool)] {
        let list = [
            ("WinMac source folder", "setup.sh"),
            ("Launch scripts", "tools/macos/repro-native.sh"),
            ("CrossOver Wine", "target/wine-cx/bin/wine"),
            ("Game Porting Toolkit components", "target/wine-cx/lib/external/D3DMetal.framework"),
            ("Native Metal bridge", "target/metal/x86_64-windows/winmac_metal.dll")
        ]
        return list.map { ($0.0, fm.fileExists(atPath: root.appendingPathComponent($0.1).path)) }
    }

    var arm64Installed: Bool { Settings.arm64Installed(root: root) }
    var arm64CrossArch: Bool { Settings.arm64CrossArchInstalled(root: root) }
    var arm64Outdated: Bool { Settings.arm64WineOutdated(root: root) }

    /// The engine under Rosetta, whichever Wine the settings name.
    var engineReady: Bool { !engineOutdated && !checks.contains { !$0.1 } }
    var needsSetup: Bool { settings.wineArm64 ? !arm64Installed : !engineReady }

    /// The ready-built engine, or nil for one built from source.
    var engine: EngineInfo? { EngineInfo.installed(root: root) }
    /// A ready-built engine belongs to one version of WinMac: an update of the app brings its own.
    var engineOutdated: Bool {
        guard let engine, let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String else { return false }
        return engine.version != version
    }
    @Published var installingEngine = false
    @Published var benchmarking = false
    @Published var engineFailure: String?

    /// Plays a scene with the settings of the app (tools/macos/benchmark.py), which closes the game itself.
    func startBenchmark(scene: URL, name: String) {
        guard !running else { return }
        if let issue = settings.problem(root: root) { error = issue; return }
        if needsSetup { error = "Missing components. See Setup for what is left to do."; return }
        // Apple's Python comes with the command line tools; without them this path only offers to install them.
        let tools = Process()
        tools.executableURL = URL(fileURLWithPath: "/usr/bin/xcode-select")
        tools.arguments = ["-p"]
        tools.standardOutput = FileHandle.nullDevice
        tools.standardError = FileHandle.nullDevice
        guard (try? tools.run()) != nil else { return }
        tools.waitUntilExit()
        guard tools.terminationStatus == 0 else {
            error = "Benchmarks need Apple’s command line tools, for the Python in them. Run xcode-select --install in Terminal, then try again."
            return
        }
        benchmarking = true
        benchmarkStopped = false
        run(settings.benchmarkProcess(root: root, scene: scene, name: name), setup: false)
        if !running { benchmarking = false }
    }

    /// The runner closes the game when it is asked to stop, as at the end of a scene.
    func stopBenchmark() {
        guard benchmarking else { return }
        benchmarkStopped = true
        task?.interrupt()
    }
    private(set) var benchmarkStopped = false

    /// Installs the ready-built engine (tools/macos/install-engine.sh). Its log is kept in bench-logs like setup's.
    func installEngine(dmg: URL?, replace: Bool) {
        guard !running else { return }
        engineFailure = nil
        installingEngine = true
        run(Settings.engineProcess(root: root, dmg: dmg, replace: replace), setup: true)
        if !running { installingEngine = false }
    }

    func choose(_ kind: String) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = kind == "folder"
        panel.canChooseFiles = !panel.canChooseDirectories
        if kind == "loader" {
            panel.allowedContentTypes = [.applicationBundle, .zip]
            panel.treatsFilePackagesAsDirectories = false
        } else if panel.canChooseFiles {
            let ext = kind == "arm64dmg" ? "dmg" : kind
            panel.allowedContentTypes = [UTType(filenameExtension: ext) ?? .data]
        }
        guard panel.runModal() == .OK, let url = panel.url?.resolvingSymlinksInPath() else { return }
        switch kind {
        case "dmg": dmg = url
        case "arm64dmg": arm64Dmg = url
        case "loader": arm64Loader = url
        case "provisionprofile": arm64Profile = url
        case "folder": settings.folder = url.path
        case "toml": settings.profile = url.path
        default:
            settings.exe = url.path
            settings.folder = url.deletingLastPathComponent().path
        }
    }

    func refresh() {
        guard let log, let file = try? FileHandle(forReadingFrom: log) else { return }
        defer { try? file.close() }
        guard let end = try? file.seekToEnd() else { return }
        try? file.seek(toOffset: end > 12000 ? end - 12000 : 0)
        if let data = try? file.read(upToCount: 12000) {
            let tail = String(decoding: data, as: UTF8.self)
            if output != tail { output = tail }
        }
    }

    func cleanUp() {
        if temporary, !running, let log { try? fm.removeItem(at: log) }
    }

    func start(prepareRecent: Bool = false, prewarmMode: String? = nil) {
        guard !running else { return }
        if let issue = settings.problem(root: root) { error = issue; return }
        if needsSetup { error = "Missing components. See Setup for what is left to do."; return }
        run(settings.process(root: root, prepareRecent: prepareRecent, prewarmMode: prewarmMode), setup: false)
    }

    func setup() {
        guard !running else { return }
        run(Settings.setupProcess(root: root, dmg: dmg), setup: true)
    }

    /// For the Wine that plays. While the native one is chosen but not there, that is the engine's.
    var fsrInstalled: Bool { Settings.fsrInstalled(root: root, arm64: settings.wineArm64 && arm64Installed) }
    var fsrReducedGrid: Bool { Settings.fsrReducedGrid(root: root) }

    /// The optional FSR 4 upscaler, from the Setup page. Its log is kept in bench-logs like setup's.
    func installFSR() {
        guard !running else { return }
        run(Settings.fsrProcess(root: root), setup: true)
    }

    /// The optional Native ARM64 Wine runtime, from the Setup page. Its log is kept in bench-logs like setup's.
    func installARM64() {
        guard !running else { return }
        run(Settings.arm64SetupProcess(root: root, dmg: arm64Dmg ?? dmg, signedLoader: arm64Loader, profile: arm64Profile), setup: true)
    }

    private func run(_ p: Process, setup: Bool) {
        cleanUp()
        do {
            temporary = !setup && !settings.keepLog
            let dir = temporary ? fm.temporaryDirectory : logs
            try fm.createDirectory(at: dir, withIntermediateDirectories: true)
            let file = dir.appendingPathComponent("winmac-\(UUID().uuidString).log")
            try Data().write(to: file, options: .withoutOverwriting)
            log = file
            let writer = try FileHandle(forWritingTo: file)
            defer { try? writer.close() }
            p.standardOutput = writer
            p.standardError = writer
            p.standardInput = FileHandle.nullDevice
            p.terminationHandler = { [weak self] proc in
                DispatchQueue.main.async { [weak self] in
                    guard let self else { return }
                    self.timer?.invalidate()
                    self.refresh()
                    self.running = false
                    self.readF10()
                    self.task = nil
                    self.settingUp = false
                    if self.benchmarking {
                        self.benchmarking = false
                        // The Benchmarks page shows the result, or why there is none.
                        self.status = proc.terminationStatus == 0 ? "Benchmark finished" : "Benchmark without a score"
                        return
                    }
                    if self.installingEngine {
                        self.installingEngine = false
                        // Said in the step itself, where the button to try again is.
                        self.engineFailure = proc.terminationStatus == 0 ? nil
                            : EngineProgress.failure(log: self.output) ?? "The engine could not be installed. The log says more."
                        self.status = proc.terminationStatus == 0 ? "Engine installed" : "Engine not installed"
                        return
                    }
                    self.status = proc.terminationStatus == 0 ? (setup ? "Setup complete" : "Session ended") : "Exit code \(proc.terminationStatus)"
                    if proc.terminationStatus != 0 { self.error = "WinMac stopped. See Log for details.\n\n" + String(self.output.suffix(450)) }
                }
            }
            try p.run()
            task = p
            output = ""
            running = true
            settingUp = setup
            status = setup ? "Setting up" : "Running"
            timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
                Task { @MainActor in self?.refresh() }
            }
        } catch { self.error = error.localizedDescription }
    }
}
