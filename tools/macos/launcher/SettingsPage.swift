import SwiftUI

struct SettingsPage: View {
    @ObservedObject var s: Session
    let open: (Page) -> Void
    /// The option to show, set when All switches sends the player here.
    @Binding var selection: String?
    @State private var tab = SettingsTab.picture
    @State private var search = ""
    @AppStorage("settingsInspector") private var inspector = true

    private var shown: [Option] {
        let active = Set(s.settings.active.map(\.id))
        return tab.options.filter { option in
            // Options of a lighting mode that is not chosen would only confuse; the others stay, dimmed.
            // The one that All switches opened is shown too, with what it needs.
            active.contains(option.id) || option.id == selection || !(compute + hybrid).contains { $0.id == option.id }
        }
    }

    var body: some View {
        SidePanel(title: "Explanation", shown: $inspector, width: 290) { page } side: {
            let list = search.isEmpty ? shown : found.flatMap(\.options)
            Explanation(s: s, option: list.first { $0.id == selection } ?? list.first)
        }
        .searchable(text: $search, prompt: "Find a setting")
        .onChange(of: search) {
            if search.isEmpty { if let selection, let holding = SettingsTab.holding(selection) { tab = holding } }
            else if let first = found.first?.options.first { selection = first.id }
        }
        .toolbar {
            ToolbarItem {
                Button { inspector.toggle() } label: { Label("Explanation", systemImage: "sidebar.right") }
                    .help(inspector ? "Hide the explanation" : "Show the explanation")
            }
        }
        .onAppear {
            if let selection, let holding = SettingsTab.holding(selection) { tab = holding }
            else { selection = shown.first?.id }
        }
        .onChange(of: tab) { if !shown.contains(where: { $0.id == selection }) { selection = shown.first?.id } }
    }

    private var found: [(place: String, options: [Option])] { SettingsTab.search(search, in: .app) }

    @ViewBuilder private var page: some View {
        if search.isEmpty { chosenTab } else { results }
    }

    /// What the search finds, on all tabs and on Controls, ready to change.
    private var results: some View {
        let found = found
        return PageBody {
            if found.isEmpty {
                ContentUnavailableView {
                    Label("No setting found", systemImage: "magnifyingglass")
                } description: { Text("Try another word. All switches holds the rarer ones.") } actions: {
                    Button("Open All switches") { open(.switches) }
                }
            }
            ForEach(found, id: \.place) { place, options in
                Heading(place)
                card(options)
            }
        }
    }

    private var chosenTab: some View {
        PageBody {
            RunningNote(s: s)
            if tab == .picture { FramePath(settings: s.settings) }
            // In a narrow window the five tabs do not fit beside the explanation: a menu takes their place.
            ViewThatFits(in: .horizontal) {
                sections.pickerStyle(.segmented).labelsHidden().fixedSize()
                sections.pickerStyle(.menu).fixedSize()
            }
            card(shown)
            extras
        }
    }

    private func card(_ options: [Option]) -> some View {
        VStack(spacing: 0) {
            ForEach(options) { option in
                if option.id != options.first?.id { Divider().padding(.leading, 16) }
                OptionRow(s: s, option: option, selected: selection == option.id) { selection = option.id; inspector = true }
            }
        }.card().clipShape(RoundedRectangle(cornerRadius: 12))
    }

    private var sections: some View {
        Picker("Section", selection: $tab) {
            ForEach(SettingsTab.allCases) { tab in
                // How many of its settings are the player's own.
                let own = tab.options.filter { s.settings.values[$0.id] != nil }.count
                Text(own == 0 ? tab.rawValue : "\(tab.rawValue) (\(own))").tag(tab)
            }
        }
    }

    @ViewBuilder private var extras: some View {
        switch tab {
        case .picture:
            if s.settings.values["RAYS"] == "1", s.settings.ignoredOverrides.contains(where: { s.settings.extra[$0] != nil }) {
                note("Hardware rays leaves out some of your extra switches for tracing and replacement shaders.")
            }
        case .effects:
            note("Turning an effect off leaves it out of the shaders that make it. The next start prepares those few shaders again.")
        case .speed:
            Panel {
                Text("Prepare shaders now").font(.headline)
                Text("The game makes most shaders while you play, which can stutter in new places. Preparing them first avoids that. All takes much longer than Recent, which covers what you met in earlier sessions. Your settings stay as they are.")
                    .foregroundStyle(.secondary).wraps()
                HStack {
                    Button("Prepare recent") { s.start(prepareRecent: true); if s.running { open(.log) } }
                    Button("Prepare all") { s.start(prewarmMode: "pipelines"); if s.running { open(.log) } }
                }.disabled(s.running || s.needsSetup || s.settings.exe.isEmpty)
            }
        case .game:
            Panel {
                Toggle(isOn: $s.settings.keepLog) {
                    Text("Keep a log of each session")
                    Text("Saved in bench-logs in the WinMac folder. Turn it on to look into a crash.").foregroundStyle(.secondary)
                }.toggleStyle(.switch)
            }
        case .world: EmptyView()
        }
    }

    private func note(_ text: String) -> some View { Text(text).font(.callout).foregroundStyle(.secondary).wraps() }
}

/// One option: what it is, its menu, and a way back to its default.
struct OptionRow: View {
    @ObservedObject var s: Session
    let option: Option
    var selected = false
    var select: (() -> Void)?

    private var hint: String {
        switch option.id {
        case "RAYS": s.settings.lightingHint
        case "WINMAC_CONSOLE": s.settings.consoleHint
        case upscaler.id: s.settings.upscalerHint(fsrInstalled: s.fsrInstalled)
        case wineRuntime.id: s.settings.runtimeHint(arm64Installed: s.arm64Installed, crossArch: s.arm64CrossArch, outdated: s.arm64Outdated)
        default: option.hint
        }
    }

    var body: some View {
        let reason = s.settings.inactiveReason(option.id)
        HStack(spacing: 10) {
            // Only the words choose the row. A gesture around the menu and the button could take their clicks.
            if let select {
                Button(action: select) { words(reason).contentShape(Rectangle()) }.buttonStyle(.plain)
                    .accessibilityHint("Explains this option")
            } else { words(reason) }
            if s.settings.values[option.id] != nil {
                Button { s.settings.choose(nil, for: option.id); select?() } label: { Image(systemName: "arrow.uturn.backward") }
                    .buttonStyle(.borderless).help("Back to the default")
                    .accessibilityLabel("Set \(option.name) back to its default")
            }
            OptionPicker(s: s, option: option) { select?() }.frame(width: 230, alignment: .trailing)
        }
        .padding(.horizontal, 16).frame(minHeight: 50)
        .background(selected ? mint.opacity(0.13) : .clear)
        .help(option.id)
    }

    private func words(_ reason: String?) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 7) {
                Text(option.name).fontWeight(.medium)
                if s.settings.values[option.id] != nil {
                    Circle().fill(mint).frame(width: 7, height: 7).help("You changed this one").accessibilityLabel("Changed by you")
                }
            }
            if let reason {
                Text(reason).font(.callout).foregroundStyle(warning).wraps()
            } else if select == nil {
                // Controls has no explanation beside the list, so it shows the whole hint.
                let text = hint.isEmpty ? Catalogue.app[option.id]?.summary ?? "" : hint
                if !text.isEmpty { Text(text).font(.callout).foregroundStyle(.secondary).wraps() }
            } else if let info = Catalogue.app[option.id] {
                Text(info.gist).font(.callout).foregroundStyle(.secondary).lineLimit(3)
            }
        }.padding(.vertical, 10).frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The menu of an option, the same wherever the option is shown.
struct OptionPicker: View {
    @ObservedObject var s: Session
    let option: Option
    var changed: () -> Void = {}

    var body: some View { picker.disabled(s.settings.inactiveReason(option.id) != nil) }

    private func set(_ value: String?) {
        s.settings.choose(value, for: option.id)
        changed()
    }

    private var picker: some View {
        let isUpscaler = option.id == upscaler.id
        let fsr = !isUpscaler || s.fsrInstalled
        let grid = !isUpscaler || s.fsrReducedGrid
        return Picker(option.name, selection: Binding(get: { s.settings.values[option.id] }, set: { set($0) })) {
            Text(isUpscaler ? s.settings.upscalerDefault(fsrInstalled: fsr)
                 : option.id == "WINMAC_PROMPTS" ? s.settings.padDefault(option) : defaultLabel).tag(nil as String?)
            ForEach(isUpscaler ? s.settings.upscalerChoices : option.id == "WINMAC_CONSOLE" ? s.settings.consoleChoices : option.choices, id: \.0) { value, label in
                Text(option.id == wineRuntime.id
                     ? s.settings.runtimeLabel(value, label, arm64Installed: s.arm64Installed, crossArch: s.arm64CrossArch)
                     : s.settings.upscalerLabel(value, label, fsrInstalled: fsr, reducedGrid: grid))
                    .tag(Optional(value))
                    .disabled((option.id == "WINMAC_OUTPUT" && !s.settings.supportsOutput(value))
                              || (!fsr && value.hasPrefix("fsr4-"))
                              || (!grid && Settings.needsReducedGrid(value))
                              || (option.id == wineRuntime.id && (!s.arm64Installed || (value == "arm64-crossarch" && !s.arm64CrossArch))))
            }
        }.labelsHidden()
    }

    /// "Default" says nothing; the catalogue knows the value behind it.
    private var defaultLabel: String {
        guard option.defaultLabel == "Default", let info = Catalogue.app[option.id] else { return option.defaultLabel }
        let value = info.defaultValue(family: MacHardware.familyNumber)
        guard !["unset", "unknown"].contains(value) else { return "Default" }
        let label = option.choices.first { $0.0 == value || (Double($0.0) != nil && Double($0.0) == Double(value)) }?.1 ?? info.label(value)
        return "\(label) (default)"
    }
}

/// What the selected option does, beside the list.
private struct Explanation: View {
    @ObservedObject var s: Session
    let option: Option?

    private var live: String? {
        switch option?.id {
        case "RAYS": s.settings.lightingHint
        case "WINMAC_CONSOLE": s.settings.consoleHint
        case upscaler.id: s.settings.upscalerHint(fsrInstalled: s.fsrInstalled)
        case wineRuntime.id: s.settings.runtimeHint(arm64Installed: s.arm64Installed, crossArch: s.arm64CrossArch, outdated: s.arm64Outdated)
        default: option.flatMap { $0.hint.isEmpty ? nil : $0.hint }
        }
    }

    var body: some View {
        ScrollView {
            if let option {
                VStack(alignment: .leading, spacing: 14) {
                    Text(option.name).font(.title3.bold())
                    if let info = Catalogue.app[option.id] {
                        // The option's own text says more about its choices, and changes with the state of this Mac.
                        Text(live ?? info.summary).wraps()
                        Divider()
                        SwitchFacts(info: info)
                    } else if let live { Text(live).wraps() }
                }.padding(18).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

/// The facts about a switch, the same in Settings and All switches.
struct SwitchFacts: View {
    let info: SwitchInfo
    /// The last list of shared configs this Mac loaded. Read once: the page is about explaining, not about news.
    private static let shared = ConfigCache.load()

    private var others: String? {
        let top = ConfigFacts.popular(info.key, in: Self.shared, catalogue: .app).prefix(3)
        guard let first = top.first, top.count > 1 || first.value != ConfigFacts.standard else { return nil }
        return top.map { "\($0.value): \($0.count)" }.joined(separator: ", ") + " of \(Self.shared.count) configs"
    }

    var body: some View {
        let mine = MacHardware.familyNumber
        VStack(alignment: .leading, spacing: 9) {
            Fact("Default", info.label(info.defaultValue(family: mine)))
            if let needs = info.needs { Fact("Needs", needs) }
            Fact("Status", info.status.label)
            if let others { Fact("Others use", others) }
        }
        // On a line of its own: a name broken with a hyphen could be copied wrongly.
        Text(info.key).font(.system(.callout, design: .monospaced)).foregroundStyle(.secondary)
            .lineLimit(1).minimumScaleFactor(0.6).textSelection(.enabled)
        Text("Tested on").font(.headline)
        VStack(alignment: .leading, spacing: 7) {
            ForEach(Catalogue.app.chips.families) { family in
                let result = info.tested?[String(family.family)]
                HStack(spacing: 8) {
                    Image(systemName: result == nil ? "circle.dashed" : "checkmark.circle.fill")
                        .foregroundStyle(result == nil ? AnyShapeStyle(.tertiary) : AnyShapeStyle(mint)).accessibilityHidden(true)
                    Text(family.label + (family.family == mine ? " (this Mac)" : ""))
                    Spacer()
                    Text(result == "measured" ? "Measured" : result == "played" ? "Played" : "No result").foregroundStyle(.secondary)
                }.font(.callout).accessibilityElement(children: .combine)
            }
        }
        if let effect = info.effect {
            Text("Result").font(.headline)
            Text(effect).font(.callout).textSelection(.enabled).wraps()
        }
    }
}

/// How large the game draws, and how large the picture becomes, to scale.
private struct FramePath: View {
    let settings: Settings

    var body: some View {
        let size = Self.output(settings)
        let drawn = Self.drawn(settings)
        let screen = Self.screen
        let fit = min(210 / screen.width, 130 / screen.height)
        HStack(spacing: 26) {
            ZStack(alignment: .bottomLeading) {
                frame(screen, fit, .secondary, fill: 0)
                frame(CGSize(width: min(size.width, screen.width), height: min(size.height, screen.height)), fit, mint, fill: 0.12)
                frame(drawn, fit, mint, fill: 0.9)
            }.accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 12) {
                let facts = [("The game draws", "About " + text(drawn)), ("Upscaled to", text(size)), ("Your display", text(screen))]
                // Side by side where they fit, else below each other.
                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .top, spacing: 30) { ForEach(facts, id: \.0) { fact($0.0, $0.1).fixedSize() } }
                    VStack(alignment: .leading, spacing: 6) { ForEach(facts, id: \.0) { fact($0.0, $0.1).fixedSize() } }
                }
                Text(String(format: "%.1f million pixels are drawn for each frame. Fewer pixels means more frames per second.",
                            drawn.width * drawn.height / 1_000_000))
                    .font(.callout).foregroundStyle(.secondary).wraps()
            }
            Spacer(minLength: 0)
        }.padding(18).frame(maxWidth: .infinity, alignment: .leading).card()
    }

    private func text(_ size: CGSize) -> String { "\(Int(size.width)) × \(Int(size.height))" }

    private func fact(_ name: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(name).font(.callout).foregroundStyle(.secondary)
            Text(value).font(.title3.weight(.semibold)).monospacedDigit()
        }.accessibilityElement(children: .combine)
    }

    private func frame(_ size: CGSize, _ fit: CGFloat, _ color: Color, fill: Double) -> some View {
        RoundedRectangle(cornerRadius: 4).fill(color.opacity(fill))
            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(color, lineWidth: 1))
            .frame(width: size.width * fit, height: size.height * fit)
    }

    static var screen: CGSize {
        guard let main = NSScreen.main else { return CGSize(width: 2560, height: 1600) }
        return CGSize(width: main.frame.width * main.backingScaleFactor, height: main.frame.height * main.backingScaleFactor)
    }

    static func output(_ settings: Settings) -> CGSize {
        let parts = (settings.values["WINMAC_OUTPUT"] ?? "1920x1080").split(separator: "x").compactMap { Double($0) }
        return parts.count == 2 ? CGSize(width: parts[0], height: parts[1]) : CGSize(width: 1920, height: 1080)
    }

    /// Near the engine's own size, which moves it to a 16-pixel grid and past a few sizes that draw wrongly.
    static func drawn(_ settings: Settings) -> CGSize {
        let mode = settings.values["WINMAC_UPSCALER_MODE"] ?? "balanced"
        let scale = mode == "quality" ? 2.0 / 3 : mode.hasSuffix("%") ? (Double(mode.dropLast()) ?? 58) / 100 : 0.58
        let full = output(settings)
        return CGSize(width: (full.width * scale / 16).rounded() * 16, height: (full.height * scale / 16).rounded() * 16)
    }
}
