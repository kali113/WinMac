import Foundation

// What a config means for this player, and what the shared configs have in common.

/// One setting that a config would change.
struct SettingChange: Identifiable, Equatable {
    let id: String
    let name: String
    let from: String
    let to: String
}

enum ConfigFacts {
    static let standard = "Default"

    /// A saved value in the words of its menu.
    static func words(_ value: String?, for key: String, in catalogue: Catalogue) -> String {
        guard let value else {
            let usual = catalogue[key]?.defaultValue(family: MacHardware.familyNumber) ?? "unknown"
            return ["unset", "unknown"].contains(usual) ? standard : words(usual, for: key, in: catalogue) + " (default)"
        }
        if key == upscaler.id || allOptions.contains(where: { $0.id == key }),
           let label = allOptions.first(where: { $0.id == key })?.choices.first(where: { $0.0 == value })?.1 { return label }
        return catalogue[key]?.label(value) ?? (value.isEmpty ? "Empty" : value)
    }

    /// The settings a config would change here, the ones of the Settings page first, then the rest by name.
    static func changes(applying switches: [String: String], to current: Settings, in catalogue: Catalogue) -> [SettingChange] {
        difference(from: current, to: ConfigMapping.apply(switches, to: current), in: catalogue)
    }

    static func difference(from: Settings, to: Settings, in catalogue: Catalogue) -> [SettingChange] {
        func all(_ s: Settings) -> [String: String] { s.values.merging(s.extra) { a, _ in a } }
        let old = all(from), new = all(to)
        let place = Dictionary(uniqueKeysWithValues: SettingsTab.allCases.flatMap(\.options).enumerated().map { ($1.id, $0) })
        // A value spelled out that equals the default changes nothing.
        func meaning(_ value: String?, _ key: String) -> String? {
            guard let value, let info = catalogue[key] else { return value }
            let usual = info.defaultValue(family: MacHardware.familyNumber)
            return value == usual || (Double(value) != nil && Double(value) == Double(usual)) ? nil : value
        }
        return Set(old.keys).union(new.keys)
            .filter { $0 != ConfigMapping.runtimeKey && meaning(old[$0], $0) != meaning(new[$0], $0) }
            .map { key in
                SettingChange(id: key, name: allOptions.first { $0.id == key }?.name ?? catalogue[key]?.name ?? key,
                              from: words(old[key], for: key, in: catalogue), to: words(new[key], for: key, in: catalogue))
            }
            .sorted { (place[$0.id] ?? .max, $0.name) < (place[$1.id] ?? .max, $1.name) }
    }

    /// What the player set away from the defaults, without the controls: first what a goal would decide, then the rest.
    static func own(_ settings: Settings, in catalogue: Catalogue) -> (goal: [SettingChange], others: [SettingChange]) {
        let list = difference(from: Settings(), to: settings, in: catalogue).filter { !ConfigMapping.personal.contains($0.id) }
        return (list.filter { Goal.managed.contains($0.id) }, list.filter { !Goal.managed.contains($0.id) })
    }

    /// What the shared configs choose for one setting: the default's share, then the most common other values.
    static func popular(_ key: String, in configs: [CommunityConfig], catalogue: Catalogue) -> [(value: String, count: Int)] {
        guard !configs.isEmpty, !ConfigMapping.personal.contains(key), ConfigMapping.shareable(key) else { return [] }
        let usual = catalogue[key]?.default
        var counts: [String: Int] = [:]
        for config in configs {
            let s = ConfigMapping.apply(config.switches, to: Settings())
            let value = s.values[key] ?? s.extra[key]
            counts[value == nil || value == usual ? standard : words(value, for: key, in: catalogue), default: 0] += 1
        }
        return counts.map { (value: $0.key, count: $0.value) }.sorted { ($0.count, $1.value) > ($1.count, $0.value) }
    }
}

/// The last list from the server, so that Settings can say what others use without asking the server itself.
enum ConfigCache {
    static let file = URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Caches/WinMac Test/community-configs.json")

    static func save(_ configs: [CommunityConfig], to file: URL = file) {
        try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? JSONEncoder().encode(configs).write(to: file, options: .atomic)
    }

    static func load(from file: URL = file) -> [CommunityConfig] {
        (try? JSONDecoder().decode([CommunityConfig].self, from: Data(contentsOf: file))) ?? []
    }
}
