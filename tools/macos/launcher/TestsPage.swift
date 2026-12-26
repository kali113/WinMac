import AppKit
import SwiftUI

/// Looks at the running game from outside every ten seconds: memory, processor time and heat. It changes nothing.
@MainActor
final class GameWatch {
    private(set) var looks: [GameLook] = []
    private(set) var heat = ProcessInfo.ThermalState.nominal
    private(set) var processor: String?
    private var task: Task<Void, Never>?
    private var sampler: Process?
    private var folder: URL?

    static func name(_ state: ProcessInfo.ThermalState) -> String {
        switch state {
        case .nominal: "normal"
        case .fair: "a little warm"
        case .serious: "hot, macOS slows the Mac down"
        case .critical: "very hot, macOS slows the Mac down a lot"
        @unknown default: "unknown"
        }
    }

    func start(processorAfter: Int?) {
        stop()
        (looks, heat, processor) = ([], .nominal, nil)
        let begun = Date()
        task = Task { [weak self] in
            while !Task.isCancelled {
                let look = await Task.detached { GameWatch.look() }.value
                guard let self, !Task.isCancelled else { return }
                if let look { self.looks.append(GameLook(at: Date().timeIntervalSince(begun), memoryGB: look.memoryGB, processorSeconds: look.seconds)) }
                let now = ProcessInfo.processInfo.thermalState
                if now.rawValue > self.heat.rawValue { self.heat = now }
                if let after = processorAfter, self.sampler == nil, look != nil, Date().timeIntervalSince(begun) > Double(after) { self.sample() }
                try? await Task.sleep(for: .seconds(10))
            }
        }
    }

    /// Ends the watch and returns what it saw. The processor report is there when its script has finished.
    func stop() {
        task?.cancel()
        task = nil
        if let folder {
            let file = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil))?.first { $0.pathExtension == "txt" }
            processor = file.flatMap { try? String(contentsOf: $0, encoding: .utf8) }
            if sampler?.isRunning != true { try? FileManager.default.removeItem(at: folder) }
        }
        (sampler, folder) = (nil, nil)
    }

    private func sample() {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("winmac-cpu-\(UUID().uuidString)")
        guard (try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)) != nil else { return }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/bash")
        p.arguments = [root.appendingPathComponent("tools/macos/cpu-sample.sh").path, "test"]
        var env = Settings.baseEnvironment
        env["CPU_SAMPLE_OUT"] = dir.path
        env["CPU_SAMPLE_QUIET"] = "1"
        env["CPU_SAMPLE_WAIT"] = "0"
        p.environment = env
        p.standardInput = FileHandle.nullDevice
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        guard (try? p.run()) != nil else { return }
        (sampler, folder) = (p, dir)
    }

    private nonisolated static func look() -> (memoryGB: Double, seconds: Double)? {
        let p = Process()
        let pipe = Pipe()
        p.executableURL = URL(fileURLWithPath: "/bin/ps")
        p.arguments = ["-Axww", "-o", "pid=,time=,args="]
        p.standardOutput = pipe
        p.standardError = FileHandle.nullDevice
        guard (try? p.run()) != nil else { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        guard let game = GameUse.game(in: String(decoding: data, as: UTF8.self)) else { return nil }
        var info = rusage_info_v4()
        let answer = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(game.pid, RUSAGE_INFO_V4, $0) }
        }
        return (answer == 0 ? Double(info.ri_phys_footprint) / 1_073_741_824 : 0, game.seconds)
    }
}

@MainActor
final class TestsModel: ObservableObject {
    @Published var tests: [GameTest] = []
    @Published var results: [TestRunResult] = []
    @Published var answers: [String: [Int: String]] = [:]
    @Published var notes: [String: String] = [:]
    @Published var message: String?
    @Published var scenes: [SceneInfo] = []
    /// The run that plays now, and the runs of a scene that follow it.
    @Published private(set) var playing: (test: GameTest, step: Int)?
    @Published private(set) var left: [Int] = []
    private var scene: (info: SceneInfo, file: URL)?
    private let watch = GameWatch()
    private var wasSettings: [String: String] = [:]
    private let client = SceneClient(signers: root.appendingPathComponent("tools/macos/launcher/release-signers.txt"))
    private static let store = SavesFolder.support().appendingPathComponent("Results.json")

    init() {
        do { tests = try TestCall.read(Bundle.main.url(forResource: "tests", withExtension: "json")!).tests }
        catch { message = "The list of tests could not be read. Please download the test version again." }
        if let data = try? Data(contentsOf: Self.store), let old = try? JSONDecoder().decode([TestRunResult].self, from: data) { results = old }
    }

    func results(of test: GameTest) -> [TestRunResult] { results.filter { $0.test == test.id }.sorted { $0.date < $1.date } }

    private func keep() {
        try? FileManager.default.createDirectory(at: Self.store.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? JSONEncoder().encode(results).write(to: Self.store, options: .atomic)
    }

    func forget(_ test: GameTest) {
        results.removeAll { $0.test == test.id }
        keep()
    }

    func remove(_ result: TestRunResult) {
        results.removeAll { $0.id == result.id }
        keep()
    }

    func loadScenes() async { if scenes.isEmpty { scenes = (try? await client.list()) ?? [] } }

    // MARK: Play

    /// Starts one run. Its switches go to this start only, so nothing has to be put back afterwards.
    func play(_ test: GameTest, step: Int, with s: Session) {
        guard !s.running else { return }
        message = nil
        scene = nil
        left = []
        if test.needsTools, !s.hasPython() { return }
        guard let check = test.check, !passed.contains(test.id) else { return begin(test, step: step, s: s) }
        checking = true
        Task {
            let good = await Task.detached { Self.output("/bin/sh", [root.appendingPathComponent(check).path]).code == 0 }.value
            checking = false
            guard good else {
                message = "This Mac can’t answer this test, so the game was not started. Please pick another one."
                return
            }
            passed.insert(test.id)
            begin(test, step: step, s: s)
        }
    }
    private var passed: Set<String> = []
    @Published private(set) var checking = false

    private nonisolated static func output(_ program: String, _ arguments: [String]) -> (text: String, code: Int32) {
        let p = Process()
        let pipe = Pipe()
        p.executableURL = URL(fileURLWithPath: program)
        p.arguments = arguments
        p.currentDirectoryURL = root
        p.environment = Settings.baseEnvironment
        p.standardInput = FileHandle.nullDevice
        p.standardOutput = pipe
        p.standardError = FileHandle.nullDevice
        guard (try? p.run()) != nil else { return ("", -1) }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        return (String(decoding: data, as: UTF8.self), p.terminationStatus)
    }

    /// Lets a scene play every run of the plan, one after another.
    func playScene(_ test: GameTest, scene info: SceneInfo, with s: Session) async {
        guard !s.running else { return }
        message = nil
        do {
            if !client.has(info) { _ = try await client.fetch(info) }
            scene = (info, try client.ready(info))
        } catch {
            message = error.localizedDescription
            return
        }
        left = Array(test.plan.indices.dropFirst())
        begin(test, step: 0, s: s)
    }

    func stop(_ s: Session) {
        left = []
        s.stopBenchmark()
    }

    private func begin(_ test: GameTest, step: Int, s: Session) {
        let run = test.plan[step]
        let settings = s.settings.prepared(for: test)
        let started = Date()
        let p: Process
        if let scene {
            p = settings.benchmarkProcess(root: root, scene: scene.file, name: "Test \(test.id), \(test.runs[run].name)")
        } else {
            p = settings.process(root: root)
        }
        p.environment = Settings.environment(p.environment ?? [:], test: test, run: run)
        wasSettings = settings.environment.filter { !test.switches.contains($0.key) }
        guard s.startTest(p, settings: settings, scene: scene != nil, done: { [weak self, weak s] log, code in
            guard let self, let s else { return }
            self.end(test, step: step, started: started, log: log, code: code, s: s)
        }) else {
            left = []
            return
        }
        playing = (test, step)
        watch.start(processorAfter: scene == nil ? test.processorAfter : nil)
    }

    private func end(_ test: GameTest, step: Int, started: Date, log: URL?, code: Int32, s: Session) {
        watch.stop()
        playing = nil
        let run = test.plan[step]
        var r = TestRunResult(test: test.id, run: run, name: test.runs[run].name, date: started)
        r.use = GameUse(watch.looks)
        r.heat = GameWatch.name(watch.heat)
        r.processor = watch.processor
        r.switches = TestReport.safe(wasSettings)
        var text = log.flatMap { try? Data(contentsOf: $0) }.map { String(decoding: $0, as: UTF8.self) } ?? ""
        if let scene {
            r.scene = scene.info.name
            let found = BenchmarkStore.runs().first { ($0.result.date ?? .distantPast) >= started.addingTimeInterval(-2) }
            if let found {
                r.numbers = found.result.scored ? RunNumbers(found.result) : nil
                if !found.result.scored { r.problem = "no score: " + found.result.noScore }
                text = (try? Data(contentsOf: found.folder.appendingPathComponent("log.txt"))).map { String(decoding: $0, as: UTF8.self) } ?? ""
            } else {
                r.problem = s.benchmarkStopped ? "stopped" : "the scene did not run"
            }
        } else {
            r.numbers = RunNumbers(log: text)
            if code != 0 { r.problem = "the game ended with code \(code)" }
        }
        r.lines = TestReport.lines(of: text, patterns: test.lines ?? [], switches: Array(test.runs[r.run].set.keys))
        if let score = test.score, let log {
            let said = Self.output("/usr/bin/python3", [root.appendingPathComponent("tools/macos/score-compute.py").path] + score + [log.path])
            if said.code == 0 { r.score = said.text }
        }
        let gone = scene != nil && r.numbers == nil && s.benchmarkStopped
        if !gone {
            results.append(r)
            keep()
        }
        if scene != nil, r.numbers == nil {
            left = []
            if !gone { message = "This run got no result, so the rest was not started. " + (r.problem ?? "") }
        }
        if let next = left.first {
            left.removeFirst()
            // Wine closes its last programs a moment after the game.
            Task { try? await Task.sleep(for: .seconds(8)); self.begin(test, step: next, s: s) }
        }
    }

    // MARK: Result

    func report(_ test: GameTest, _ s: Session) -> TestReport {
        let mine = results(of: test)
        let info = s.engine
        return TestReport(
            test: test, results: mine, answers: answers[test.id] ?? [:], note: notes[test.id] ?? "",
            mac: [MacHardware.model.isEmpty ? MacHardware.kind : MacHardware.model, MacHardware.chipName,
                  MacHardware.gpuCores.map { "\($0) graphics cores" } ?? "", "\(MacHardware.ramGB) GB", "macOS \(MacHardware.macOS)", "Rosetta 2"]
                .filter { !$0.isEmpty }.joined(separator: ", "),
            version: "WinMac \(info?.version ?? "?") with the changes of " + String((info?.commit ?? "unknown").prefix(9)),
            settings: mine.last?.switches ?? TestReport.safe(s.settings.prepared(for: test).environment))
    }

    /// Writes the file beside the app and shows it in Finder. Nothing is sent.
    func save(_ test: GameTest, _ s: Session) {
        let report = report(test, s)
        let folder = root.appendingPathComponent("Results")
        let file = folder.appendingPathComponent(report.fileName)
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try report.text.write(to: file, atomically: true, encoding: .utf8)
            NSWorkspace.shared.activateFileViewerSelecting([file])
        } catch { message = "The file could not be saved. \(error.localizedDescription)" }
    }
}

struct TestsPage: View {
    @ObservedObject var s: Session
    @ObservedObject var model: TestsModel
    let open: (Page) -> Void
    @AppStorage("chosenTest") private var chosen = ""
    @State private var copied = false
    @State private var forgetting = false
    @State private var scene = ""
    @State private var search = ""

    private var found: [GameTest] { GameTest.found(search, in: model.tests) }
    private var test: GameTest? { model.tests.first { $0.id == chosen } }
    private var version: Int { ProcessInfo.processInfo.operatingSystemVersion.majorVersion }
    private func unfit(_ t: GameTest) -> String? { t.unfit(family: MacHardware.familyNumber, ramGB: MacHardware.ramGB, macOS: version) }
    private var groups: [String] { found.reduce(into: []) { if !$0.contains($1.group) { $0.append($1.group) } } }
    private var ready: Bool { !s.running && !s.needsSetup && !s.settings.exe.isEmpty && s.settings.problem(root: root) == nil }

    var body: some View {
        HSplitView {
            list.frame(minWidth: 230, idealWidth: 260, maxWidth: 380, maxHeight: .infinity)
            PageBody {
                if let message = model.message {
                    HStack { Text(message).wraps(); Spacer(); Button("OK") { model.message = nil } }
                        .padding(12).background(warning.opacity(0.15), in: RoundedRectangle(cornerRadius: 10))
                }
                if let test { page(test) } else { intro }
            }.frame(minWidth: 420, idealWidth: 480, maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var list: some View {
        VStack(spacing: 0) {
            TextField("Pull request, switch or word", text: $search).textFieldStyle(.roundedBorder).padding(10)
                .help("From a pull request: type the name it gives you, or its number").accessibilityLabel("Search the tests")
            if found.isEmpty { Text("No test found. Try one word of it.").foregroundStyle(.secondary).padding(10) }
            List(selection: Binding(get: { Optional(chosen) }, set: { chosen = $0 ?? "" })) {
                ForEach(groups, id: \.self) { group in
                    Section(group) {
                        ForEach(found.filter { $0.group == group }) { t in
                            let why = unfit(t)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(t.label).wraps().foregroundStyle(why == nil ? .primary : .secondary)
                                if !t.names.isEmpty { Text(t.names).font(.caption).foregroundStyle(.secondary) }
                                if let why { Text(why).font(.caption).foregroundStyle(.secondary) }
                            }
                            .badge(model.results(of: t).count)
                            .tag(t.id)
                        }
                    }
                }
            }
        }.disabled(model.playing != nil)
            .onChange(of: search) { _, _ in if found.count == 1, let only = found.first { chosen = only.id } }
    }

    private var intro: some View {
        Panel {
            Text("Pick a test on the left").font(.title2.bold())
            Text("Do you come from a pull request? Type the name it gives you in the search field, and its test opens.").wraps()
            Text("One test is plenty. Each one starts the game with its own switches, and the next normal start is as before.").wraps()
            Text("Your normal WinMac, its settings and its saves are not touched. This version plays with a copy of your saves.").wraps()
            Text("When you’re done, press Save result file and send that file yourself. This app sends nothing.").wraps()
        }
    }

    @ViewBuilder private func page(_ test: GameTest) -> some View {
        Text(test.label).font(.title2.bold()).wraps()
        if !test.names.isEmpty { Text("Pull request: " + test.names).foregroundStyle(.secondary) }
        Text(test.about).wraps()
        if let why = unfit(test) { Label(why, systemImage: "exclamationmark.triangle.fill").foregroundStyle(warning) }
        if !ready && !s.running {
            HStack {
                Label(s.needsSetup ? "Finish the setup first." : "Choose your game first.", systemImage: "exclamationmark.triangle.fill").foregroundStyle(warning)
                Button("Open Setup") { open(.setup) }
            }
        }
        Panel {
            Text("What to do").font(.headline)
            ForEach(Array(test.steps.enumerated()), id: \.offset) { i, step in
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text("\(i + 1).").foregroundStyle(.secondary)
                    Text(step).wraps()
                }
            }
        }
        runs(test)
        if test.scene == true { scenes(test) }
        questions(test)
        result(test)
    }

    private func runs(_ test: GameTest) -> some View {
        let done = model.results(of: test)
        return Panel(spacing: 10) {
            Text("Runs").font(.headline)
            if model.checking { HStack { ProgressView().controlSize(.small); Text("Looking whether this Mac can answer…") } }
            ForEach(Array(test.plan.enumerated()), id: \.offset) { i, run in
                HStack(spacing: 12) {
                    Text("\(i + 1). \(test.runs[run].name)").fontWeight(.medium)
                    Spacer()
                    if let playing = model.playing, playing.test.id == test.id, playing.step == i {
                        ProgressView().controlSize(.small)
                        Text("Playing").foregroundStyle(.secondary)
                    } else {
                        Button(i == done.count ? "Play this next" : "Play") { model.play(test, step: i, with: s) }.disabled(!ready || model.checking)
                    }
                }.help(TestReport.shown(test.runs[run].set))
            }
            if !done.isEmpty {
                Divider()
                ForEach(done) { r in
                    HStack(alignment: .firstTextBaseline, spacing: 10) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(r.name + (r.scene.map { ", \($0)" } ?? ""))
                            Text(r.numbers.map(TestReport.shown) ?? r.problem ?? "No numbers in the log").font(.caption).foregroundStyle(.secondary).wraps()
                        }
                        Spacer()
                        Button { model.remove(r) } label: { Image(systemName: "xmark") }.buttonStyle(.borderless)
                            .help("Leave this run out").accessibilityLabel("Leave \(r.name) out")
                    }
                }
            }
        }
    }

    private func scenes(_ test: GameTest) -> some View {
        Panel(spacing: 10) {
            Text("Or let it play by itself").font(.headline)
            Text("A scene drives the same route in every run, all runs one after another. Leave the keyboard and mouse alone. It needs Apple’s command line tools.").wraps()
            if s.benchmarking {
                let progress = BenchmarkProgress(output: s.output)
                Text(progress.text + "." + (model.left.isEmpty ? "" : " \(model.left.count) more after this one.")).wraps()
                if let fraction = progress.fraction { ProgressView(value: fraction) } else { ProgressView().progressViewStyle(.linear) }
                Button("Stop") { model.stop(s) }
            } else if model.scenes.isEmpty {
                Text("The scenes could not be loaded. Play the runs above yourself.").foregroundStyle(.secondary).wraps()
            } else {
                HStack {
                    Picker("Scene", selection: $scene) {
                        ForEach(model.scenes) { Text($0.name).tag($0.id) }
                    }.frame(maxWidth: 320)
                    Button("Play all \(test.plan.count) runs") {
                        guard let info = model.scenes.first(where: { $0.id == scene }) ?? model.scenes.first else { return }
                        Task { await model.playScene(test, scene: info, with: s) }
                    }.disabled(!ready)
                }
            }
        }.task {
            await model.loadScenes()
            if !model.scenes.contains(where: { $0.id == scene }) {
                scene = (model.scenes.min { $0.seconds < $1.seconds })?.id ?? ""
            }
        }
    }

    private func questions(_ test: GameTest) -> some View {
        Panel(spacing: 10) {
            Text("What did you see?").font(.headline)
            ForEach(Array(test.questions.enumerated()), id: \.offset) { i, question in
                Text(question).wraps()
                TextField("Your answer", text: Binding(
                    get: { model.answers[test.id]?[i] ?? "" },
                    set: { model.answers[test.id, default: [:]][i] = $0 }), axis: .vertical).lineLimit(1...4).textFieldStyle(.roundedBorder)
            }
            Text("Anything else?")
            TextField("Optional", text: Binding(get: { model.notes[test.id] ?? "" }, set: { model.notes[test.id] = $0 }), axis: .vertical)
                .lineLimit(1...6).textFieldStyle(.roundedBorder)
        }
    }

    private func result(_ test: GameTest) -> some View {
        Panel(spacing: 10) {
            Text("Send the result").font(.headline)
            Text("The file holds your Mac’s model, the macOS version, the test, its numbers and your answers. No names, folders, saves or game files. Read it first, it’s plain text.").wraps()
            HStack(spacing: 12) {
                Button("Save result file") { model.save(test, s) }.buttonStyle(Primary())
                Button(copied ? "Copied" : "Copy as text") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(model.report(test, s).text, forType: .string)
                    copied = true
                    DispatchQueue.main.asyncAfter(deadline: .now() + 2) { copied = false }
                }
                Link("Open the discussion", destination: URL(string: "https://github.com/sahib453/WinMac/discussions/680")!)
                Spacer()
                Button("Start over…") { forgetting = true }.disabled(model.results(of: test).isEmpty || s.running)
            }.disabled(model.playing != nil)
        }
        .alert("Forget the runs of this test?", isPresented: $forgetting) {
            Button("Cancel", role: .cancel) {}
            Button("Forget", role: .destructive) { model.forget(test) }
        } message: { Text("Files that you saved stay.") }
    }
}
