import SwiftUI

@main
struct WinMacApp: App {
    @StateObject private var session = Session()
    @StateObject private var updater = Updater()
    var body: some Scene {
        Window("WinMac", id: "main") {
            Launcher(s: session, updater: updater)
                .onAppear { if !session.profile.isolated { updater.check() } }
                .frame(minWidth: 1000, minHeight: 640)
                .tint(mint)
                .onReceive(NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)) { _ in session.cleanUp() }
        }
        .defaultSize(width: 1280, height: 820)
        .windowResizability(.contentMinSize)
        .commands {
            SidebarCommands()
            CommandGroup(after: .appInfo) {
                Button(updater.checking ? "Checking for Updates…" : "Check for Updates…") {
                    updater.check(manual: true)
                    NSApp.windows.first { $0.title == "WinMac" }?.makeKeyAndOrderFront(nil)
                }.disabled(updater.checking || updater.installing)
            }
        }
    }
}

enum Page: String, CaseIterable, Identifiable {
    case play = "Play", settings = "Settings", controls = "Controls", configs = "Configs", benchmarks = "Benchmarks"
    case setup = "Setup", switches = "All switches", log = "Log", help = "Help"
    var id: String { rawValue }
    static let main: [Page] = [.play, .settings, .controls, .configs, .benchmarks]
    static let tools: [Page] = [.setup, .switches, .log, .help]
    var icon: String {
        switch self {
        case .play: "play.fill"
        case .settings: "slider.horizontal.3"
        case .controls: "gamecontroller"
        case .configs: "square.grid.2x2"
        case .benchmarks: "gauge.with.dots.needle.50percent"
        case .setup: "arrow.down.circle"
        case .switches: "switch.2"
        case .log: "text.alignleft"
        case .help: "questionmark.circle"
        }
    }
    var subtitle: String {
        switch self {
        case .settings: "Saved as you change them. Used the next time you play."
        case .configs: "Settings that players share"
        case .switches: "For testing and fine tuning. Most players only need Settings."
        default: ""
        }
    }
}

struct Launcher: View {
    @ObservedObject var s: Session
    @ObservedObject var updater: Updater
    @State private var page: Page? = .play
    @State private var option: String?
    @State private var reset = false
    @State private var copied = false
    @State private var firstVisit = true

    var body: some View {
        NavigationSplitView {
            sidebar.navigationSplitViewColumnWidth(min: 200, ideal: 218, max: 280)
        } detail: {
            detail
                .safeAreaInset(edge: .top, spacing: 0) { update }
                .navigationTitle((page ?? .play).rawValue)
                .navigationSubtitle((page ?? .play).subtitle)
                .toolbar {
                    if [.play, .settings, .controls, .switches].contains(page) {
                        ToolbarItem {
                            Button("Reset all") { reset = true }.help("Put every launch option back to its default")
                        }
                    }
                }
        }
        .onAppear {
            if firstVisit && s.needsSetup { page = .setup }
            firstVisit = false
        }
        .disabled(updater.installing)
        .alert("WinMac Updates", isPresented: Binding(get: { updater.notice != nil }, set: { if !$0 { updater.notice = nil } })) {
            Button("OK", role: .cancel) {}
        } message: { Text(updater.notice ?? "") }
        .alert("WinMac", isPresented: Binding(get: { s.error != nil }, set: { if !$0 { s.error = nil } })) {
            Button("View log") { page = .log }
            Button("OK", role: .cancel) {}
        } message: { Text(s.error ?? "") }
        .alert("Reset all launch options?", isPresented: $reset) {
            Button("Cancel", role: .cancel) {}
            Button("Reset", role: .destructive) {
                let clean = s.profile.reset(s.settings)
                // A second reset has nothing to keep, and must not take the place of the copy.
                if clean.values != s.settings.values || clean.extra != s.settings.extra {
                    SavedConfigs().add(SavedConfig(name: "Before the reset", from: s.settings, backup: true))
                }
                s.settings = clean
            }
        } message: {
            Text("Settings, Controls and All switches go back to their defaults. What you have now is kept in Configs → My configs as “Before the reset”. Your game, its folder and your F10 choices stay.")
        }
    }

    // MARK: Sidebar

    private var sidebar: some View {
        List(selection: $page) {
            Section { ForEach(Page.main, id: \.self) { item($0) } }
            Section("This Mac") { ForEach(Page.tools, id: \.self) { item($0) } }
            Section("WinMac") {
                link("Community", "person.2", "https://fluxer.gg/z1ZmC3sG")
                link("Buy Me a Coffee", "cup.and.saucer", "https://buymeacoffee.com/sahib453")
                link("GitHub Sponsors", "heart", "https://github.com/sponsors/sahib453")
            }
        }
        .listStyle(.sidebar)
        .safeAreaInset(edge: .bottom) { mac }
    }

    private func item(_ page: Page) -> some View {
        Label(page.rawValue, systemImage: page.icon)
            .badge(page == .setup && s.needsSetup ? Text("!") : page == .log && s.running ? Text(s.settingUp ? "Setup" : s.benchmarking ? "Benchmark" : "Playing") : nil)
            .tag(page as Page?)
    }

    private func link(_ name: String, _ icon: String, _ address: String) -> some View {
        Link(destination: URL(string: address)!) { Label(name, systemImage: icon) }.buttonStyle(.plain)
    }

    private var mac: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("\(MacHardware.chipName.isEmpty ? "This Mac" : MacHardware.chipName), \(MacHardware.ramGB) GB").font(.callout.weight(.semibold))
            Text(MacHardware.kind.isEmpty ? "macOS \(MacHardware.macOS)" : "\(MacHardware.kind), macOS \(MacHardware.macOS)")
            HStack {
                Text(s.status)
                Spacer()
                if let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String { Text("v" + version) }
            }
        }
        .font(.caption).foregroundStyle(.secondary).lineLimit(1)
        .padding(12).frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 10))
        .padding(10)
    }

    // MARK: Pages

    @ViewBuilder private var detail: some View {
        switch page ?? .play {
        case .play: PlayPage(s: s) { page = $0 }
        case .settings: SettingsPage(s: s, open: { page = $0 }, selection: $option)
        case .controls:
            PageBody {
                if s.profile.isolated { Label("Separate profile", systemImage: "person.crop.circle").foregroundStyle(mint) }
                Controls(settings: s.settings)
                Panel(spacing: 0) {
                    let shown = inputOptions.filter { opt in s.settings.active.contains { $0.id == opt.id } }
                    ForEach(shown) { opt in
                        if opt.id != shown.first?.id { Divider() }
                        OptionRow(s: s, option: opt).padding(.horizontal, -16)
                        if opt.id == "WINMAC_KEYMAP" {
                            Divider()
                            DualSenseControls(settings: $s.settings, seed: s.profile.seed).padding(.vertical, 10)
                        }
                    }
                }
            }
        case .configs: ConfigsPage(s: s)
        case .benchmarks: BenchmarksPage(s: s) { page = $0 }
        case .setup: PageBody { system }
        case .switches:
            SwitchesPage(s: s) { key in
                if SettingsTab.holding(key) != nil { option = key; page = .settings } else { page = .controls }
            }
        case .log: PageBody { session }
        case .help: PageBody { help }
        }
    }

    @ViewBuilder private var update: some View {
        if let release = updater.available {
            HStack {
                if updater.installing {
                    ProgressView().controlSize(.small)
                    Text(release.mirror == nil ? "Installing \(release.tag_name)… Keep WinMac open."
                         : "Building \(release.tag_name) from the mirror (a few minutes)… Keep WinMac open.")
                    Spacer()
                } else {
                    Text("WinMac \(release.tag_name) is available.").bold()
                    if release.mirror != nil {
                        Text("From the mirror, as GitHub didn’t answer.").foregroundStyle(.secondary)
                    }
                    Spacer()
                    if release.mirror == nil {
                        Link("Release notes", destination: URL(string: "https://github.com/sahib453/WinMac/releases/latest")!)
                    }
                    Button("Later") { updater.available = nil }
                    Button("Update & Restart") { updater.install() }
                        .disabled(s.profile.isolated || s.running || updater.checking)
                        .help("Finish setup or stop the game before updating.")
                }
            }.padding(.horizontal, 20).padding(.vertical, 10).background(mint.opacity(0.15)).background(.bar)
        }
    }

    func path(_ label: String, _ value: String, _ kind: String) -> some View {
        HStack {
            VStack(alignment: .leading, spacing: 4) {
                Text(label).bold()
                Text(value.isEmpty ? "None selected" : value).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle).help(value)
            }
            Spacer()
            if kind == "toml" && !value.isEmpty { Button("Clear") { s.settings.profile = "" } }
            Button("Choose…") { s.choose(kind) }
        }
    }

    var system: some View {
        Group {
            SetupSteps(s: s) { page = $0 }
            // First the one engine that every player needs.
            if !s.needsSetup || s.settings.wineArm64 {
                Heading("Optional parts")
                SetupGuide(s: s, part: .extras) { page = .log }
            }
            Heading("Files")
            Panel {
                path("Game executable", s.settings.exe, "exe")
                path("Game folder", s.settings.folder, "folder")
                path("Optional title profile", s.settings.profile, "toml")
                Text("Choosing an executable sets the game folder to its parent. For nested executables, choose the game’s root folder separately.").foregroundStyle(.secondary)
            }
            Heading("Saves")
            Panel {
                HStack {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Saves folder").bold()
                        Text(s.savesFolder.path).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle).help(s.savesFolder.path)
                    }
                    Spacer()
                    Button("Show in Finder") {
                        try? fm.createDirectory(at: s.savesFolder, withIntermediateDirectories: true)
                        NSWorkspace.shared.open(s.savesFolder)
                    }
                    if !s.savesDefault { Button("Use default") { s.resetSavesFolder() }.disabled(s.running) }
                    Button("Change…") { s.chooseSavesFolder() }.disabled(s.running)
                }
                Text(s.savesShared
                     ? "Saves, in-game settings and controls, shared by Rosetta 2 and Native ARM64 Wine. Changing the folder copies everything into the new one and leaves the old one as it is; when two copies differ, the newest saves are used and the other copy goes to Backups in the folder."
                     : "WINMAC_DATA_DIR, WINMAC_SAVES_FOLDER=0 or data_dir in winmac.toml keeps saves elsewhere, so this folder is not used.")
                    .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    var session: some View {
        Group {
            Panel {
                HStack {
                    Text(s.status).font(.title3.bold())
                    Spacer()
                    if let log = s.log {
                        Button("Show log in Finder") { NSWorkspace.shared.activateFileViewerSelecting([log]) }
                    }
                }
                Text(s.settingUp ? "Keep WinMac open during setup. When setup completes, return to Play and choose your game." : "Quit from the game menu or close its window. The latest output appears below.").foregroundStyle(.secondary)
                Text(s.output.isEmpty ? "Waiting for output…" : String(s.output.suffix(1600)))
                    .font(.system(.caption, design: .monospaced)).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            }
            if s.profile.isolated {
                Panel { Text("Separate launch profile. Use Play here to keep the wrapper’s Wine environment and permissions.") }
            } else {
                Heading("Next launch from the WinMac folder")
                Panel {
                    Text(s.settings.command).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                    Button(copied ? "Copied" : "Copy command") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(s.settings.command, forType: .string)
                        copied = true
                        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { copied = false }
                    }.disabled(s.settings.exe.isEmpty)
                }
            }
        }
    }

    func openFile(_ name: String) {
        NSWorkspace.shared.open(root.appendingPathComponent(name))
    }

    var help: some View {
        Group {
            Heading("The first start")
            Panel { Text(shaderAdvice).lineSpacing(3).wraps() }
            Heading("When something is wrong")
            Panel {
                Text("**The window stays black.** Look at Setup for missing parts, then turn off Retina resolution under Settings → Picture.").wraps()
                Text("**The game stops.** Turn on “Keep a log of each session” under Settings → While you play, and play again. The log says more.").wraps()
                Text("**It runs slowly.** Choose a calmer goal on Play, or lower Render quality under Settings → Picture.").wraps()
                HStack {
                    Button("Mac guide") { openFile("docs/macos.md") }
                    Button("Tuning guide") { openFile("docs/tuning.md") }
                    Button("Open the log") { page = .log }
                }
            }
            Heading("Community")
            Panel {
                Text("Ask questions, share results and follow development with other players on the WinMac community server on Fluxer.").wraps()
                Link("Join the community on Fluxer", destination: URL(string: "https://fluxer.gg/z1ZmC3sG")!)
            }
        }
    }
}
