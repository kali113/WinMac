// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
import SwiftUI

/// Every launch switch with its explanation, for testing and fine tuning. Each one is changed right in the list.
struct SwitchesPage: View {
    @ObservedObject var s: Session
    /// Opens Settings or Controls at an option that lives there.
    let show: (String) -> Void
    @State private var search = ""
    @State private var group = "All"
    @State private var onlyMine = false
    @State private var scripts = false
    @State private var selection: String?
    @AppStorage("switchInspector") private var inspector = true

    private static let managed = PadOptions.keys.union(allOptions.map(\.id))
    /// Set from the game's path and the runtime choice, never by hand.
    private static let automatic: Set<String> = ["WINMAC_GAME_DIR", "WINMAC_TITLE_PROFILE", "WINMAC_GPU", "WINMAC_GAME_EXE"]

    private func isSet(_ key: String) -> Bool { s.settings.chosen(key) != nil }

    private var list: [SwitchInfo] {
        var all = Catalogue.app.switches.filter { !Self.automatic.contains($0.key) }
        // Switches the player added by name, which the catalogue does not know.
        for key in s.settings.extra.keys where Catalogue.app[key] == nil { all.append(Self.unknown(key)) }
        return all.filter {
            (scripts || $0.status != .internal || isSet($0.key)) && (group == "All" || $0.group == group)
                && (!onlyMine || isSet($0.key)) && (search.isEmpty || $0.matches(search))
        }.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    static func unknown(_ key: String) -> SwitchInfo {
        SwitchInfo(key: key, name: key, summary: "You added this switch by name. WinMac has no description of it.", group: "Setup",
                   values: "any value", default: "unset", status: .experiment)
    }

    /// The switch in the panel. It stays while its value changes, also when the change takes it out of the list.
    private func chosen(_ items: [SwitchInfo]) -> SwitchInfo? {
        guard let selection else { return items.first }
        return Catalogue.app[selection] ?? Self.unknown(selection)
    }

    /// After another search or filter the panel follows the list.
    private func follow() {
        let items = list
        if !items.contains(where: { $0.key == selection }) { selection = items.first?.key }
    }

    var body: some View {
        let items = list
        SidePanel(title: "Explanation", shown: $inspector) { page(items) } side: { detail(chosen(items)) }
        .searchable(text: $search, prompt: "Name, or what it does")
        .toolbar {
            ToolbarItem {
                Button { inspector.toggle() } label: { Label("Explanation", systemImage: "sidebar.right") }
                    .help(inspector ? "Hide the explanation" : "Show the explanation")
            }
        }
        .onAppear(perform: follow)
        .onChange(of: search) { follow() }
        .onChange(of: group) { follow() }
        .onChange(of: onlyMine) { follow() }
        .onChange(of: scripts) { follow() }
    }

    private func page(_ items: [SwitchInfo]) -> some View {
        let f10 = Dictionary(uniqueKeysWithValues: s.f10Wins().map { ($0.id, $0) })
        let custom = search.trimmingCharacters(in: .whitespaces).uppercased()
        let addable = Settings.validCustomKey(custom) && Catalogue.app[custom] == nil && s.settings.extra[custom] == nil
            && !Settings.optionKeys.contains(custom)
        // Beside an open explanation a small window leaves no room for the extra columns.
        return GeometryReader { space in
            let wide = space.size.width > 640
            VStack(spacing: 0) {
                HStack(spacing: 14) {
                    Picker("Group", selection: $group) {
                        Text("All groups").tag("All")
                        Divider()
                        ForEach(Catalogue.groups, id: \.self) { Text($0).tag($0) }
                    }.fixedSize()
                    if wide {
                        filters
                    } else {
                        Menu("Show") { filters }.fixedSize()
                    }
                    Spacer()
                    Text(items.count == 1 ? "1 switch" : "\(items.count) switches").foregroundStyle(.secondary).monospacedDigit().fixedSize()
                }.padding(.horizontal, 20).padding(.vertical, 10)
                Divider()
                if items.isEmpty && !addable {
                    ContentUnavailableView {
                        Label(onlyMine && search.isEmpty ? "Nothing changed yet" : "No switch found", systemImage: "switch.2")
                    } description: {
                        Text(onlyMine && search.isEmpty ? "Every switch is at its default." : "Try another word, or type a full WINMAC_ name to add a switch of your own.")
                    }
                } else {
                    List(selection: $selection) {
                        if addable {
                            Button("Add \(custom)") { s.settings.extra[custom] = ""; selection = custom; group = "All"; search = "" }
                        }
                        ForEach(items) { info in
                            SwitchRow(s: s, info: info, f10: f10[info.key], wide: wide).tag(info.key)
                        }
                    }.listStyle(.inset(alternatesRowBackgrounds: true))
                }
            }
        }
    }

    @ViewBuilder private var filters: some View {
        Toggle("Only what I changed", isOn: $onlyMine).fixedSize()
        Toggle("Script names too", isOn: $scripts).fixedSize().help("Paths and names that the launch scripts set by themselves")
    }

    private func detail(_ info: SwitchInfo?) -> some View {
        ScrollView {
            if let info {
                VStack(alignment: .leading, spacing: 14) {
                    Text(info.name).font(.title3.bold()).textSelection(.enabled)
                    Text(info.summary).wraps()
                    if let win = s.f10Wins().first(where: { $0.id == info.key }) {
                        Text("You chose \(win.chosen) in the game with F10. It is used instead of \(win.asked).").foregroundStyle(warning).wraps()
                        Button("Clear the F10 choice") { s.clearF10([win]) }.disabled(s.running)
                    }
                    if Self.managed.contains(info.key) {
                        if let reason = s.settings.inactiveReason(info.key), !PadOptions.keys.contains(info.key) {
                            Text(reason).foregroundStyle(warning).wraps()
                        }
                        Button("Open in " + (SettingsTab.holding(info.key) == nil ? "Controls" : "Settings")) { show(info.key) }
                    } else {
                        // A field of its own for each switch: a shared one would carry typed text over to the next.
                        VStack(alignment: .leading, spacing: 8) { value(info) }.id(info.key)
                    }
                    Divider()
                    if info.choices == nil { Fact("Values", info.values) }
                    SwitchFacts(info: info)
                }.padding(18).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    @ViewBuilder private func value(_ info: SwitchInfo) -> some View {
        let key = info.key
        if let decider = s.settings.decider(key) {
            Text("\(decider.name) decides this one, so a value set here is left out.").foregroundStyle(warning).wraps()
            Button("Open \(decider.name)") { show(decider.id) }
            if s.settings.extra[key] != nil { Button("Remove my value") { s.settings.extra[key] = nil } }
        } else {
            if let reason = s.settings.blocked(info.key) { Text(reason).foregroundStyle(warning).wraps() }
            // One of the launcher's own options has a menu for every value it may have, a typed colour aside.
            if Settings.optionKeys.contains(info.key) {
                SwitchControl(s: s, info: info)
            } else {
                own(info)
            }
        }
    }

    private func own(_ info: SwitchInfo) -> some View {
        let key = info.key
        return VStack(alignment: .leading, spacing: 8) {
            Toggle("Use my own value", isOn: Binding(
                get: { s.settings.extra[key] != nil }, set: { s.settings.extra[key] = $0 ? s.settings.extra[key] ?? "" : nil }))
            if let current = s.settings.extra[key] {
                // A field that is just going away may still send its text: that must not bring the value back.
                TextField("Value", text: Binding(
                    get: { s.settings.extra[key] ?? "" }, set: { if s.settings.extra[key] != nil { s.settings.extra[key] = $0 } }))
                    .textFieldStyle(.roundedBorder).accessibilityLabel("Value of \(info.name)")
                if current.isEmpty {
                    Text("An empty value is sent as it is. Some switches use that to turn something off.")
                        .font(.callout).foregroundStyle(.secondary).wraps()
                }
            }
        }
    }
}

/// The menu of a switch with fixed choices, the same in the list and in the panel.
private struct ChoicePicker: View {
    @ObservedObject var s: Session
    let info: SwitchInfo
    var changed: () -> Void = {}

    var body: some View {
        Picker(info.name, selection: Binding(
            get: { s.settings.extra[info.key] }, set: { s.settings.extra[info.key] = $0; changed() })) {
            Text(info.label(info.defaultValue(family: MacHardware.familyNumber)) + " (default)").tag(nil as String?)
            ForEach(info.choices ?? [], id: \.self) { Text(info.label($0)).tag(Optional($0)) }
            if let own = s.settings.extra[info.key], info.choices?.contains(own) != true { Text(info.label(own)).tag(Optional(own)) }
        }.labelsHidden()
    }
}

private struct SwitchRow: View {
    @ObservedObject var s: Session
    let info: SwitchInfo
    let f10: F10Win?
    let wide: Bool

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(info.name).fontWeight(.medium)
                Text(info.key).font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                if let reason = s.settings.blocked(info.key) { Text(reason).font(.caption).foregroundStyle(warning).wraps() }
                if let f10 { Text("F10 in the game says \(f10.chosen), and that is used").font(.caption).foregroundStyle(warning).wraps() }
            }
            Spacer(minLength: 8)
            if wide {
                if info.status == .experiment { Tag("Experiment", color: warning) }
                Text(chips).font(.callout).foregroundStyle(.secondary).frame(width: 128, alignment: .leading)
                    .help("The chips it was tested on")
            }
            SwitchControl(s: s, info: info).frame(width: 170, alignment: .trailing)
        }.padding(.vertical, 4)
    }

    private var chips: String {
        let tested = Catalogue.app.chips.families.filter { info.tested?[String($0.family)] != nil }
            .map { $0.label.replacingOccurrences(of: " and later", with: "") }
        return tested.isEmpty ? "No result" : tested.joined(separator: ", ")
    }
}

/// What changes a switch: its menu, or a field where the value is typed.
private struct SwitchControl: View {
    @ObservedObject var s: Session
    let info: SwitchInfo

    private var standard: String { info.label(info.defaultValue(family: MacHardware.familyNumber)) }
    private var mine: String? { s.settings.chosen(info.key) }
    private var option: Option? { PadOptions.byKey[info.key] ?? allOptions.first { $0.id == info.key } }

    var body: some View {
        control.labelsHidden()
            // A value that was set before can always be taken back.
            .disabled(s.settings.blocked(info.key) != nil && mine == nil)
    }

    @ViewBuilder private var control: some View {
        if let option {
            OptionPicker(s: s, option: option)
        } else if let choices = info.choices {
            Picker(info.name, selection: Binding(get: { mine }, set: { s.settings.choose(info.key, $0) })) {
                Text("\(standard) (default)").tag(nil as String?)
                ForEach(choices, id: \.self) { Text(info.label($0)).tag(Optional($0)) }
                if let mine, !choices.contains(mine) { Text(info.label(mine)).tag(Optional(mine)) }
            }
        } else {
            // Emptied, the field goes back to the default.
            TextField(info.name, text: Binding(get: { mine ?? "" }, set: { s.settings.choose(info.key, $0.isEmpty ? nil : $0) }),
                      prompt: Text(standard))
                .textFieldStyle(.roundedBorder).help(info.values)
        }
    }

    private func link(_ text: String, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 4) {
                Text(text).lineLimit(1)
                Image(systemName: "chevron.right").font(.caption)
            }
        }.buttonStyle(.borderless).help(help)
    }
}
