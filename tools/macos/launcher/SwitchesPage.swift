// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
import SwiftUI

/// Every launch switch with its explanation, for testing and fine tuning. Each one is changed right in the list.
struct SwitchesPage: View {
    @ObservedObject var s: Session
    @State private var search = ""
    @State private var group = "All"
    @State private var onlyMine = false
    @State private var scripts = false
    @State private var selection: String?
    @AppStorage("switchInspector") private var inspector = true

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

    var body: some View {
        let items = list
        let f10 = Dictionary(uniqueKeysWithValues: s.f10Wins().map { ($0.id, $0) })
        let custom = search.trimmingCharacters(in: .whitespaces).uppercased()
        let addable = Settings.validCustomKey(custom) && Catalogue.app[custom] == nil && s.settings.extra[custom] == nil
            && !Settings.optionKeys.contains(custom)
        // Beside an open explanation a small window leaves no room for the extra columns.
        GeometryReader { space in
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
                            Button("Add \(custom)") { s.settings.extra[custom] = ""; selection = custom; search = "" }
                        }
                        ForEach(items) { info in
                            SwitchRow(s: s, info: info, f10: f10[info.key], wide: wide).tag(info.key)
                        }
                    }.listStyle(.inset(alternatesRowBackgrounds: true))
                }
            }
        }
        .searchable(text: $search, prompt: "Name, or what it does")
        .inspector(isPresented: $inspector) {
            detail(items.first { $0.key == selection } ?? items.first)
                .inspectorColumnWidth(min: 260, ideal: 300, max: 400)
        }
        .toolbar {
            ToolbarItem {
                Button { inspector.toggle() } label: { Label("Explanation", systemImage: "sidebar.right") }
                    .help(inspector ? "Hide the explanation" : "Show the explanation")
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
                    value(info)
                    Divider()
                    if info.choices == nil { Fact("Values", info.values) }
                    SwitchFacts(info: info)
                }.padding(18).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    @ViewBuilder private func value(_ info: SwitchInfo) -> some View {
        if let reason = s.settings.blocked(info.key) { Text(reason).foregroundStyle(warning).wraps() }
        // One of the launcher's own options has a menu for every value it may have, a typed colour aside.
        if Settings.optionKeys.contains(info.key) {
            SwitchControl(s: s, info: info)
        } else {
            own(info)
        }
    }

    private func own(_ info: SwitchInfo) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Toggle("Use my own value", isOn: Binding(
                get: { s.settings.extra[info.key] != nil },
                set: { s.settings.extra[info.key] = $0 ? info.choices?.first { $0 != info.defaultValue(family: MacHardware.familyNumber) } ?? "" : nil }))
            if let current = s.settings.extra[info.key] {
                TextField("Value", text: Binding(get: { current }, set: { s.settings.extra[info.key] = $0 }))
                    .textFieldStyle(.roundedBorder).accessibilityLabel("Value of \(info.name)")
                if current.isEmpty {
                    Text("An empty value is sent as it is. Some switches use that to turn something off.")
                        .font(.callout).foregroundStyle(.secondary).wraps()
                }
            }
        }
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
}
