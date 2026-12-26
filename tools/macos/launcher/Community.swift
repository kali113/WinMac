import SwiftUI

// The Configs page: launch settings shared by the community, sorted for this Mac, and the player's own saved
// configs. The model and the server client are in CommunityModel.swift.

@MainActor
final class CommunityStore: ObservableObject {
    @Published var configs: [CommunityConfig] = []
    @Published var saved: [SavedConfig] = []
    @Published var loading = false
    @Published var online = true
    @Published var message: String?
    let client = CommunityClient()
    private let local = SavedConfigs()

    init() { saved = local.items }

    /// The whole list, sorted and filtered on this Mac. Without the server: the last list, else the built-in sets.
    func load() async {
        guard !loading else { return }
        loading = true
        defer { loading = false }
        do {
            configs = try await client.list()
            online = true
            ConfigCache.save(configs)
        } catch {
            if configs.isEmpty { configs = ConfigCache.load() }
            if configs.isEmpty { configs = builtinConfigs }
            online = false
        }
    }

    func prefer(_ config: CommunityConfig) async {
        guard let i = configs.firstIndex(where: { $0.id == config.id }) else { return }
        let on = !config.preferred
        configs[i].preferred = on
        configs[i].prefers += on ? 1 : -1
        do {
            let result = try await client.prefer(config.id, on)
            if let j = configs.firstIndex(where: { $0.id == config.id }) {
                configs[j].prefers = result.prefers
                configs[j].preferred = result.preferred
            }
        } catch {
            if let j = configs.firstIndex(where: { $0.id == config.id }) { configs[j] = config }
            message = error.localizedDescription
        }
    }

    func report(_ config: CommunityConfig, reason: String) async {
        do {
            try await client.report(config.id, reason: reason)
            message = "Thanks. “\(config.name)” was reported."
        } catch { message = error.localizedDescription }
    }

    func unshare(_ config: CommunityConfig) async {
        do {
            try await client.delete(config.id)
            configs.removeAll { $0.id == config.id }
            for var item in saved where item.sharedID == config.id {
                item.sharedID = nil
                update(item)
            }
        } catch { message = error.localizedDescription }
    }

    func save(_ config: SavedConfig) {
        local.add(config)
        saved = local.items
    }

    func update(_ config: SavedConfig) {
        local.update(config)
        saved = local.items
    }

    func remove(_ config: SavedConfig) {
        local.remove(config.id)
        saved = local.items
    }
}

struct ConfigsPage: View {
    @ObservedObject var s: Session
    @StateObject private var store = CommunityStore()
    @AppStorage("communityTab") private var tab = "community"
    @AppStorage("communitySortOrder") private var sort = CommunitySort.match
    @AppStorage("configInspector") private var inspector = true
    @State private var filter = ConfigFilter()
    @State private var search = ""
    @State private var selection: String?
    @State private var mineSelection: UUID?
    @State private var sharing: SavedConfig?
    @State private var reporting: CommunityConfig?
    @State private var reportReason = ""
    @State private var renaming: SavedConfig?
    @State private var newName = ""
    @State private var saving = false
    @State private var importing = false
    @State private var importText = ""
    /// The settings from before the last config was used, for Undo.
    @State private var undo: (settings: Settings, name: String)?

    private var list: [CommunityConfig] {
        let shown = store.configs.filter { c in
            filter.holds(c) && (search.isEmpty || search.split(separator: " ").allSatisfy {
                "\(c.title) \(c.name) \(c.author) \(c.note) \(c.chipTag) \(c.ramTag) \(c.hardware.model ?? "")".localizedCaseInsensitiveContains($0)
            })
        }
        return sort.sorted(shown, chip: MacHardware.chipName, family: MacHardware.familyNumber, ram: MacHardware.ramGB)
    }

    var body: some View {
        let shown = list
        GeometryReader { space in
            let wide = space.size.width > 760
            VStack(spacing: 0) {
                // The filters side by side need more room than the page has beside its details in a middling window.
                bar(wide: space.size.width > 1020, count: shown.count)
                Divider()
                notices
                if tab == "community" { community(shown, wide: space.size.width > 560) } else { mine }
            }
        }
        .searchable(text: $search, prompt: "Chip, setting or name")
        .inspector(isPresented: $inspector) {
            Group {
                if tab == "community" {
                    detail(shown.first { $0.id == selection } ?? shown.first)
                } else {
                    mineDetail(store.saved.first { $0.id == mineSelection } ?? store.saved.first)
                }
            }.inspectorColumnWidth(min: 270, ideal: 310, max: 420)
        }
        .toolbar {
            ToolbarItem {
                Button("Share my settings…") { sharing = SavedConfig(name: "", from: s.settings) }
                    .disabled(!store.online || ConfigMapping.switches(from: s.settings).isEmpty)
                    .help("Share the settings you play with now")
            }
            ToolbarItem {
                Button { Task { await store.load() } } label: { Label("Load again", systemImage: "arrow.clockwise") }.disabled(store.loading)
            }
            ToolbarItem {
                Button { inspector.toggle() } label: { Label("Details", systemImage: "sidebar.right") }
                    .help(inspector ? "Hide the details" : "Show the details")
            }
        }
        .task { await store.load() }
        .alert("Report this config", isPresented: Binding(get: { reporting != nil }, set: { if !$0 { reporting = nil } })) {
            TextField("What is wrong?", text: $reportReason)
            Button("Report", role: .destructive) {
                if let c = reporting { Task { await store.report(c, reason: reportReason) } }
                reportReason = ""
            }
            Button("Cancel", role: .cancel) { reportReason = "" }
        } message: {
            Text("For spam, broken settings, or something that should not be public. Configs reported by several players are hidden.")
        }
        .alert("Rename", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
            TextField("Name", text: $newName)
            Button("Rename") {
                if var c = renaming, !newName.trimmingCharacters(in: .whitespaces).isEmpty {
                    c.name = newName.trimmingCharacters(in: .whitespaces)
                    c.backup = false
                    store.update(c)
                }
            }
            Button("Cancel", role: .cancel) {}
        }
        .alert("Save your settings", isPresented: $saving) {
            TextField("Name", text: $newName)
            Button("Save") {
                let name = newName.trimmingCharacters(in: .whitespaces)
                store.save(SavedConfig(name: name.isEmpty ? ConfigTitle.of(ConfigMapping.switches(from: s.settings)) : name, from: s.settings))
                mineSelection = store.saved.first?.id
            }
            Button("Cancel", role: .cancel) {}
        } message: { Text("The settings you play with now, under a name of yours.") }
        .sheet(isPresented: $importing) { importSheet }
        .sheet(item: $sharing) { config in
            ShareConfigSheet(config: config, client: store.client) { id, dropped in
                if store.saved.contains(where: { $0.id == config.id }) {
                    var c = config
                    c.sharedID = id
                    store.update(c)
                }
                store.message = "Shared. Thank you." + (dropped.isEmpty ? "" : " Left out: " + dropped.joined(separator: ", ") + ".")
                tab = "community"
                selection = id
                Task { await store.load() }
            }
        }
    }

    // MARK: Filters

    private func bar(wide: Bool, count: Int) -> some View {
        HStack(spacing: 12) {
            Picker("List", selection: $tab) {
                Text("Community").tag("community")
                Text("My configs").tag("mine")
            }.pickerStyle(.segmented).labelsHidden().fixedSize()
            if tab == "community" {
                if wide {
                    sortPicker.fixedSize()
                    filters
                } else {
                    sortPicker.labelsHidden().frame(maxWidth: 205)
                    Menu(filter == ConfigFilter() ? "Filter" : "Filter (on)") { filters }.fixedSize()
                }
                Spacer(minLength: 4)
                if store.loading { ProgressView().controlSize(.small) }
                Text(count == store.configs.count ? "\(count) configs" : "\(count) of \(store.configs.count)")
                    .foregroundStyle(.secondary).monospacedDigit().fixedSize()
            } else {
                Spacer()
                Button("Paste a line…") { importing = true }
                Button("Save my settings…") { newName = ""; saving = true }
            }
        }.padding(.horizontal, 20).padding(.vertical, 10)
    }

    private var sortPicker: some View {
        Picker("Sort by", selection: $sort) { ForEach(CommunitySort.allCases) { Text($0.label).tag($0) } }
    }

    @ViewBuilder private var filters: some View {
        Picker("Chip", selection: $filter.family) {
            Text("Any chip").tag(nil as Int?)
            ForEach(Catalogue.app.chips.families) { family in
                Text(family.label + (family.family == MacHardware.familyNumber ? " (this Mac)" : "")).tag(Optional(family.family))
            }
        }.labelsHidden().fixedSize()
        Picker("Memory", selection: $filter.memory) {
            ForEach(ConfigFilter.Memory.allCases) { Text($0.rawValue).tag($0) }
        }.labelsHidden().fixedSize()
        Toggle("With a frame rate", isOn: $filter.onlyWithFPS).fixedSize()
    }

    @ViewBuilder private var notices: some View {
        let beaten = s.f10Wins().filter { !ConfigMapping.personal.contains($0.id) }
        if !beaten.isEmpty || !s.f10Cleared.isEmpty {
            F10Note(s: s, wins: beaten).padding(.horizontal, 20).padding(.vertical, 9)
        }
        if let message = store.message {
            HStack {
                Text(message).wraps()
                Spacer()
                if let undo, message.contains(undo.name) {
                    Button("Undo") {
                        s.settings = undo.settings
                        self.undo = nil
                        store.message = "Your earlier settings are back."
                    }
                }
                Button("OK") { store.message = nil; undo = nil }
            }.padding(.horizontal, 20).padding(.vertical, 9).background(mint.opacity(0.13))
        }
        if !store.online && tab == "community" {
            Label("The community server does not answer. This is the last list this Mac has. Preferring and sharing need a connection.", systemImage: "wifi.slash")
                .font(.callout).foregroundStyle(warning).wraps()
                .padding(.horizontal, 20).padding(.vertical, 9).frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    // MARK: Community

    @ViewBuilder private func community(_ shown: [CommunityConfig], wide: Bool) -> some View {
        if shown.isEmpty && !store.loading {
            ContentUnavailableView {
                Label("No config fits", systemImage: "line.3.horizontal.decrease.circle")
            } description: {
                Text("Choose any chip and any memory to see more, or share your own.")
            } actions: {
                Button("Show all") { filter = ConfigFilter(); search = "" }
            }
        } else {
            List(shown, selection: $selection) { c in
                HStack(spacing: 14) {
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(c.title).fontWeight(.medium).lineLimit(1)
                            if c.verified { Image(systemName: "checkmark.seal.fill").foregroundStyle(mint).help("Tested by the maintainer").accessibilityLabel("Tested by the maintainer") }
                            if c.isNew() { Tag("New", color: mint) }
                            if c.mine { Tag("Yours", color: .purple) }
                        }
                        Text(c.name == c.title ? (c.author.isEmpty ? "No name given" : c.author) : c.name)
                            .font(.callout).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Spacer(minLength: 6)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(c.hardware.chip ?? "Any chip")
                        Text(c.ramTag).font(.callout).foregroundStyle(.secondary)
                    }.frame(width: 88, alignment: .leading)
                    if wide {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(c.fps.map { String(format: "%g fps", $0) } ?? "No fps").foregroundStyle(c.fps == nil ? .secondary : .primary)
                            if c.fps != nil { Text(c.fpsSource == "measured" ? "Measured" : "Typed").font(.callout).foregroundStyle(.secondary) }
                        }.frame(width: 74, alignment: .leading)
                        Text(c.created?.formatted(.dateTime.day().month(.abbreviated)) ?? "").foregroundStyle(.secondary).frame(width: 58, alignment: .leading)
                    }
                    Label("\(c.prefers)", systemImage: c.preferred ? "hand.thumbsup.fill" : "hand.thumbsup")
                        .foregroundStyle(c.preferred ? AnyShapeStyle(mint) : AnyShapeStyle(.secondary)).monospacedDigit().frame(width: 48, alignment: .leading)
                        .accessibilityLabel("\(c.prefers) players prefer it")
                }.padding(.vertical, 5).tag(c.id)
            }.listStyle(.inset(alternatesRowBackgrounds: true))
        }
    }

    private func fit(_ c: CommunityConfig) -> String {
        let chip = c.hardware.chip, family = c.hardware.family
        let sameRAM = c.hardware.ramGB == MacHardware.ramGB
        if chip == nil { return sameRAM || c.hardware.ramGB == nil ? "Made for any chip" : "Made for \(c.ramTag)" }
        if chip == MacHardware.chipName { return sameRAM ? "Same chip and memory as yours" : "Same chip as yours" }
        return family == MacHardware.familyNumber ? "Same chip family as yours" : "Another chip family"
    }

    private func detail(_ c: CommunityConfig?) -> some View {
        ScrollView {
            if let c {
                VStack(alignment: .leading, spacing: 14) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(c.title).font(.title3.bold()).wraps()
                        if c.name != c.title { Text(c.name).foregroundStyle(.secondary).wraps() }
                    }
                    HStack(spacing: 6) {
                        if c.verified { Tag("Maintainer tested", color: mint) }
                        Tag(fit(c))
                    }
                    HStack {
                        Button("Use these settings") { use(c.title, c.switches) }.disabled(s.running)
                            .buttonStyle(Primary()).help(s.running ? "Stop the game first." : "Your settings are kept, so you can go back")
                    }
                    HStack {
                        Button { Task { await store.prefer(c) } } label: {
                            Label(c.preferred ? "Preferred" : "Prefer", systemImage: c.preferred ? "hand.thumbsup.fill" : "hand.thumbsup")
                        }.disabled(!store.online || c.mine)
                            .help(c.mine ? "Your own config" : "Tell others that it works well for you. Once per Mac.")
                        Button("Save") {
                            store.save(SavedConfig(name: c.name, switches: c.switches))
                            store.message = "Saved under My configs."
                        }
                        Spacer()
                        Menu {
                            Button("Copy the switch line") { copy(c.line) }
                            Button("Copy link") { copy(store.client.link(c.id).absoluteString) }
                            if store.online && !c.mine { Button("Report…") { reporting = c } }
                            if c.mine { Button("Remove from the community", role: .destructive) { Task { await store.unshare(c) } } }
                        } label: { Image(systemName: "ellipsis.circle") }.menuStyle(.borderlessButton).fixedSize().accessibilityLabel("More")
                    }
                    if !c.note.isEmpty { Text(c.note).wraps().textSelection(.enabled) }
                    Divider()
                    Text("Tested on").font(.headline)
                    VStack(alignment: .leading, spacing: 8) {
                        Fact("Chip", (c.hardware.chip ?? "Any") + (c.hardware.gpuCores.map { ", \($0)-core GPU" } ?? ""))
                        Fact("Memory", c.hardware.ramGB.map { "\($0) GB" } ?? "Any")
                        if let model = c.hardware.model { Fact("Mac", model + (c.hardware.fanless == true ? ", no fan" : "")) }
                        Fact("macOS", c.hardware.macos ?? "Not given")
                        if let version = c.appVersion { Fact("WinMac", version) }
                        Fact("Frame rate", c.fps.map { String(format: "%g fps, ", $0) + (c.fpsSource == "measured" ? "measured by WinMac" : "typed by the player") } ?? "Not given")
                        Fact("Added", (c.created?.formatted(date: .abbreviated, time: .omitted) ?? "") + (c.author.isEmpty ? "" : ", by \(c.author)"))
                    }
                    Divider()
                    Changes(list: ConfigFacts.changes(applying: c.switches, to: s.settings, in: .app),
                            beaten: beaten(ConfigMapping.apply(c.switches, to: s.settings)))
                }.padding(18).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    private func beaten(_ settings: Settings) -> [F10Win] {
        s.f10Wins(over: settings).filter { !ConfigMapping.personal.contains($0.id) }
    }

    private func use(_ name: String, _ switches: [String: String]) {
        let before = s.settings
        store.save(SavedConfig(name: "Before \(name)", from: before, backup: true))
        s.settings = ConfigMapping.apply(switches, to: before)
        undo = (before, name)
        store.message = "You now play with “\(name)”. Your earlier settings are in My configs."
    }

    // MARK: My configs

    @ViewBuilder private var mine: some View {
        if store.saved.isEmpty {
            ContentUnavailableView {
                Label("Nothing saved yet", systemImage: "square.and.arrow.down")
            } description: {
                Text("Save the settings you play with, and switch between them here.")
            } actions: {
                Button("Save my settings…") { newName = ""; saving = true }
            }
        } else {
            List(store.saved, selection: $mineSelection) { c in
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(c.name).fontWeight(.medium).lineLimit(1)
                            if c.backup { Tag("Backup", color: warning) }
                            if c.sharedID != nil { Tag("Shared", color: mint) }
                        }
                        Text(ConfigTitle.of(c.switches)).font(.callout).foregroundStyle(.secondary).lineLimit(1)
                    }
                    Spacer()
                    Text(c.created.formatted(date: .abbreviated, time: .shortened)).foregroundStyle(.secondary)
                }.padding(.vertical, 5).tag(c.id)
            }.listStyle(.inset(alternatesRowBackgrounds: true))
        }
    }

    private func mineDetail(_ c: SavedConfig?) -> some View {
        ScrollView {
            if let c {
                let line = SwitchLine.format(c.switches)
                VStack(alignment: .leading, spacing: 14) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(c.name).font(.title3.bold()).wraps()
                        Text(ConfigTitle.of(c.switches)).foregroundStyle(.secondary).wraps()
                    }
                    Button("Use these settings") {
                        let before = s.settings
                        store.save(SavedConfig(name: "Before \(c.name)", from: before, backup: true))
                        s.settings = c.apply(to: before)
                        undo = (before, c.name)
                        store.message = "You now play with “\(c.name)”. Your earlier settings are in My configs."
                    }.buttonStyle(Primary()).disabled(s.running)
                    HStack {
                        Button("Share…") { sharing = c }
                            .disabled(line.isEmpty || c.sharedID != nil || !store.online)
                            .help(c.sharedID != nil ? "Already shared" : "Share it with the community")
                        Button("Rename…") { newName = c.name; renaming = c }
                        Spacer()
                        Menu {
                            Button("Copy the switch line") { copy(line) }.disabled(line.isEmpty)
                            if let id = c.sharedID { Button("Copy community link") { copy(store.client.link(id).absoluteString) } }
                            Button("Delete", role: .destructive) { store.remove(c) }
                        } label: { Image(systemName: "ellipsis.circle") }.menuStyle(.borderlessButton).fixedSize().accessibilityLabel("More")
                    }
                    Divider()
                    Changes(list: ConfigFacts.difference(from: s.settings, to: c.apply(to: s.settings), in: .app),
                            beaten: beaten(c.apply(to: s.settings)))
                }.padding(18).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    private var importSheet: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Paste a line of switches").font(.title2.bold())
            Text("As players post them, for example RAYS='1' WINMAC_OUTPUT='1920x1080'. It is saved under My configs. Your settings do not change yet.")
                .foregroundStyle(.secondary).wraps()
            TextEditor(text: $importText).font(.system(.callout, design: .monospaced)).frame(height: 110)
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(.separator)).accessibilityLabel("Switches")
            HStack {
                let found = SwitchLine.parse(importText)
                Text(importText.isEmpty ? "" : found.count == 1 ? "1 switch found" : "\(found.count) switches found").foregroundStyle(.secondary)
                Spacer()
                Button("Cancel") { importing = false }.keyboardShortcut(.cancelAction)
                Button("Save") {
                    store.save(SavedConfig(name: ConfigTitle.of(found), switches: found))
                    mineSelection = store.saved.first?.id
                    importText = ""
                    importing = false
                }.keyboardShortcut(.defaultAction).disabled(found.isEmpty)
            }
        }.padding(22).frame(width: 520)
    }

    private func copy(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        store.message = "Copied."
    }
}

/// The settings that would change, before the player decides.
private struct Changes: View {
    let list: [SettingChange]
    /// Choices saved in the game that would beat the config.
    let beaten: [F10Win]
    var body: some View {
        if !beaten.isEmpty {
            Text("Your F10 choices stay for " + beaten.map(\.name).joined(separator: ", ") + ". You can clear them once you use these settings.")
                .font(.callout).foregroundStyle(warning).wraps()
        }
        Text(list.isEmpty ? "Nothing would change" : list.count == 1 ? "1 setting would change" : "\(list.count) settings would change").font(.headline)
        if list.isEmpty {
            Text("You already play with these settings.").foregroundStyle(.secondary)
        }
        VStack(alignment: .leading, spacing: 9) {
            ForEach(list) { change in
                VStack(alignment: .leading, spacing: 1) {
                    Text(change.name).foregroundStyle(.secondary)
                    HStack(alignment: .firstTextBaseline, spacing: 6) {
                        Text(change.from).strikethrough().foregroundStyle(.secondary)
                        Image(systemName: "arrow.right").font(.caption).foregroundStyle(.secondary).accessibilityLabel("becomes")
                        Text(change.to).fontWeight(.medium)
                    }
                }.font(.callout).help(change.id).accessibilityElement(children: .combine)
            }
        }
    }
}

/// Uploads one saved config. Everything here is public, so the server checks the text too.
struct ShareConfigSheet: View {
    let config: SavedConfig
    let client: CommunityClient
    /// A benchmark result, shared with the settings it was measured at. It takes the place of a typed frame rate.
    var measured: CommunityClient.Measured?
    let onShared: (String, [String]) -> Void
    @Environment(\.dismiss) private var dismiss
    @AppStorage("communityAuthor") private var author = ""
    @State private var name = ""
    @State private var note = ""
    @State private var fps = ""
    @State private var sending = false
    @State private var error: String?

    private var title: String { ConfigTitle.of(config.switches) }
    private var version: String? { Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String }

    var body: some View {
        let hw = MacHardware.hardware
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 3) {
                Text("Share your settings").font(.title2.bold())
                Text("Everything below becomes public. Nothing else is sent.").foregroundStyle(.secondary)
            }
            HStack(alignment: .top, spacing: 16) {
                VStack(alignment: .leading, spacing: 12) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Title, made from your settings").font(.callout).foregroundStyle(.secondary)
                        Text(title).font(.headline).wraps()
                    }
                    field("Name (optional)", "For example: Quiet evening drive", $name)
                    VStack(alignment: .leading, spacing: 4) {
                        Text("What is it good for? (optional)").font(.callout)
                        TextField("What you noticed while you played", text: $note, axis: .vertical).lineLimit(2...4).textFieldStyle(.roundedBorder).labelsHidden()
                    }
                    field("Your name (optional)", "", $author)
                    if let measured {
                        VStack(alignment: .leading, spacing: 3) {
                            HStack { Text("Result").font(.callout); Tag("Measured by WinMac", color: mint) }
                            Text(String(format: "%.1f fps", measured.fps)).font(.title2.bold()).monospacedDigit()
                            Text("In “\(measured.scene)”, version \(measured.sceneVersion)"
                                 + (measured.low.map { String(format: ". Slowest 5 seconds: %.1f fps", $0) } ?? "")).font(.callout).foregroundStyle(.secondary).wraps()
                        }
                    } else {
                        field("Average frame rate (optional)", "As the counter showed it", $fps)
                    }
                }.frame(maxWidth: .infinity)
                VStack(alignment: .leading, spacing: 12) {
                    Panel(spacing: 8) {
                        Text("This Mac").font(.headline)
                        Fact("Chip", (hw.chip ?? "Unknown") + (hw.gpuCores.map { ", \($0)-core GPU" } ?? ""))
                        Fact("Memory", "\(MacHardware.ramGB) GB")
                        if let model = hw.model { Fact("Mac", model + (hw.fanless == true ? ", no fan" : "")) }
                        Fact("macOS", MacHardware.macOS)
                        if let version { Fact("WinMac", version) }
                    }
                    Panel(spacing: 6) {
                        Text("Never shared").font(.headline)
                        Text("Your game, folders, saves, controls, logs and serial number.").font(.callout).wraps()
                    }
                }.frame(width: 260)
            }
            DisclosureGroup("The \(config.switches.count) switches") {
                Text(SwitchLine.format(config.switches)).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 6)
            }
            if let error { Text(error).foregroundStyle(warning).wraps() }
            HStack {
                Text("Leave out links, file hashes and build numbers: the server refuses them.").font(.callout).foregroundStyle(.secondary)
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Share") { Task { await send() } }.keyboardShortcut(.defaultAction).disabled(sending)
            }
        }
        .padding(24).frame(width: 700)
        .onAppear { if name.isEmpty && !config.backup && config.name != title { name = config.name } }
    }

    private func field(_ label: String, _ prompt: String, _ text: Binding<String>) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(.callout)
            TextField(prompt, text: text).textFieldStyle(.roundedBorder).labelsHidden().accessibilityLabel(label)
        }
    }

    private func send() async {
        sending = true
        defer { sending = false }
        let typed = Double(fps.replacingOccurrences(of: ",", with: "."))
        if !fps.trimmingCharacters(in: .whitespaces).isEmpty && typed == nil {
            error = "Enter the frame rate as a number, or leave it empty."
            return
        }
        let own = name.trimmingCharacters(in: .whitespaces)
        do {
            let result = try await client.upload(.init(
                name: own.isEmpty ? title : own, author: author.trimmingCharacters(in: .whitespaces),
                note: note, fps: measured?.fps ?? typed, appVersion: version, hardware: MacHardware.hardware, switches: config.switches,
                result: measured))
            onShared(result.id, result.dropped ?? [])
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }
}
