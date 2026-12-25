import SwiftUI

/// Every launch switch with its explanation, for testing and fine tuning.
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

    private func isSet(_ key: String) -> Bool {
        Self.managed.contains(key) ? s.settings.values[key] != nil : s.settings.extra[key] != nil
    }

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
        let custom = search.trimmingCharacters(in: .whitespaces).uppercased()
        let addable = Settings.validCustomKey(custom) && Catalogue.app[custom] == nil && s.settings.extra[custom] == nil
            && !Self.managed.contains(custom)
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
                            SwitchRow(s: s, info: info, managed: Self.managed.contains(info.key), wide: wide) { show(info.key) }.tag(info.key)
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
                    if Self.managed.contains(info.key) {
                        Button("Open in " + (SettingsTab.holding(info.key) == nil ? "Controls" : "Settings")) { show(info.key) }
                    } else {
                        value(info)
                    }
                    Divider()
                    if info.choices == nil { Fact("Values", info.values) }
                    SwitchFacts(info: info)
                }.padding(18).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

    @ViewBuilder private func value(_ info: SwitchInfo) -> some View {
        if s.settings.ignoredOverrides.contains(info.key) {
            Text("Hardware rays decides this one, so your value is left out.").foregroundStyle(warning).wraps()
        }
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
    let managed: Bool
    let wide: Bool
    let show: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(info.name).fontWeight(.medium)
                Text(info.key).font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
            }
            Spacer(minLength: 8)
            if wide {
                if info.status == .experiment { Tag("Experiment", color: warning) }
                Text(chips).font(.callout).foregroundStyle(.secondary).frame(width: 128, alignment: .leading)
                    .help("The chips it was tested on")
            }
            control.frame(width: 140, alignment: .trailing)
        }.padding(.vertical, 4)
    }

    private var chips: String {
        let tested = Catalogue.app.chips.families.filter { info.tested?[String($0.family)] != nil }
            .map { $0.label.replacingOccurrences(of: " and later", with: "") }
        return tested.isEmpty ? "No result" : tested.joined(separator: ", ")
    }

    private var standard: String { info.label(info.defaultValue(family: MacHardware.familyNumber)) }

    @ViewBuilder private var control: some View {
        if managed {
            Button(action: show) {
                HStack(spacing: 4) {
                    Text(s.settings.values[info.key].map(info.label) ?? standard).lineLimit(1)
                    Image(systemName: "chevron.right").font(.caption)
                }
            }.buttonStyle(.borderless).help("Open where this option lives")
        } else if let choices = info.choices {
            Picker(info.name, selection: Binding(get: { s.settings.extra[info.key] }, set: { s.settings.extra[info.key] = $0 })) {
                Text("\(standard) (default)").tag(nil as String?)
                ForEach(choices, id: \.self) { Text(info.label($0)).tag(Optional($0)) }
                if let own = s.settings.extra[info.key], !choices.contains(own) { Text(info.label(own)).tag(Optional(own)) }
            }.labelsHidden().disabled(s.settings.ignoredOverrides.contains(info.key))
        } else {
            Text(s.settings.extra[info.key].map(info.label) ?? standard).lineLimit(1).truncationMode(.middle)
                .foregroundStyle(s.settings.extra[info.key] == nil ? AnyShapeStyle(.secondary) : AnyShapeStyle(mint))
        }
    }
}
