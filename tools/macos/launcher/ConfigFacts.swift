// WinMac by sahib453 and the WinMac contributors, https://github.com/sahib453/WinMac. GPL-3.0-or-later, credit required: see NOTICE.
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
    static let file = URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Caches/WinMac/community-configs.json")

    static func save(_ configs: [CommunityConfig], to file: URL = file) {
        try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? JSONEncoder().encode(configs).write(to: file, options: .atomic)
    }

    static func load(from file: URL = file) -> [CommunityConfig] {
        (try? JSONDecoder().decode([CommunityConfig].self, from: Data(contentsOf: file))) ?? []
    }
}

// MARK: - Choices made in the game

/// A choice saved with F10 in the game that the game takes in place of the launcher's.
struct F10Win: Identifiable, Equatable {
    /// The switch it beats.
    let id: String
    /// Its name in settings.ini.
    let key: String
    let name: String
    /// The two values in words: what F10 says, and what the launcher asks for in vain.
    let chosen: String
    let asked: String
}

/// The game's own settings file, settings.ini beside the saves: what F10 writes there. The rules are those of
/// crates/winmac-hle/src/settings.rs. CatalogueTests compares the names and values with its option table.
enum F10 {
    struct Choice {
        let key: String
        let target: String
        /// The words F10 writes, each with the switch's value.
        let values: [(word: String, value: String)]
        /// The launcher's own choice beats this one; only over a default does F10 count.
        var yields = false
    }

    private static let onOff = [("off", "0"), ("on", "1")]
    private static let steps = [("off", "0")] + (1...10).map { (String($0), String($0)) }
    private static func same(_ words: [String]) -> [(String, String)] { words.map { ($0, $0) } }

    static let choices = [
        Choice(key: "upscaler", target: upscaler.id, values: same(["temporal", "spatial", "bilinear"])),
        Choice(key: "frame_generation", target: "WINMAC_METALFX_FG", values: onOff, yields: true),
        Choice(key: "frame_generation_cleanup", target: "WINMAC_METALFX_FG_CLEAN", values: onOff, yields: true),
        Choice(key: "present_filter", target: "WINMAC_METAL_PRESENT_FILTER", values: same(["nearest", "linear", "metalfx"])),
        Choice(key: "frame_counter", target: "WINMAC_METAL_FPS_OVERLAY", values: onOff),
        Choice(key: "frame_rate", target: "WINMAC_FRAME_RATE",
               values: same(["20", "25", "30", "35", "40", "45", "50", "55", "60", "72", "90", "120"])),
        Choice(key: "detail_distance", target: "WINMAC_DRAW_SCALE", values: same(["0.5", "0.6", "0.7", "0.8", "0.9", "1", "1.25", "1.5"])),
        Choice(key: "hdr", target: "WINMAC_HDR", values: onOff),
        Choice(key: "hdr_paper_white", target: "WINMAC_HDR_SCENE_WHITE", values: same(["150", "200", "250", "300", "350", "400", "450", "500"])),
        Choice(key: "hdr_shadows", target: "WINMAC_HDR_SHADOWS", values: [("off", "0")] + same(["0.5", "1", "1.5", "2", "3", "4"])),
        Choice(key: "hdr_black", target: "WINMAC_HDR_BLACK", values: [("off", "0")] + same(["0.02", "0.05", "0.1", "0.2"])),
        Choice(key: "hdr_hud", target: "WINMAC_HDR_HUD", values: [("off", "0")] + same(["100", "150", "200", "250"])),
        Choice(key: "hdr_saturation", target: "WINMAC_HDR_SATURATION", values: ["80", "90", "100", "110", "120"].map { ($0 + "%", $0) }),
        Choice(key: "hdr_tone_map", target: "WINMAC_HDR_TONE_MAP", values: onOff),
        Choice(key: "hdr_cap", target: "WINMAC_HDR_CAP", values: onOff),
        Choice(key: "hdr_peak", target: "WINMAC_HDR_PEAK", values: same(["300", "400", "500", "600", "800", "1000", "1300", "1600"])),
        Choice(key: "hdr_preset", target: "WINMAC_HDR_PRESET", values: [("off", "0")] + same(["xdr", "oled", "hdr400"])),
        Choice(key: "hdr_split", target: "WINMAC_HDR_SPLIT", values: onOff),
        Choice(key: "vignette", target: "WINMAC_VIGNETTE", values: onOff, yields: true),
        Choice(key: "dark_edges", target: "WINMAC_DARK_EDGES", values: onOff, yields: true),
        Choice(key: "depth_of_field", target: "WINMAC_DEPTH_OF_FIELD", values: onOff, yields: true),
        Choice(key: "heat_haze", target: "WINMAC_HEAT_HAZE", values: onOff, yields: true),
        Choice(key: "mouse_speed", target: "WINMAC_MOUSE_SENS",
               values: ["0.1", "0.25", "0.5", "0.75", "1", "1.25", "1.5", "2", "3"].map { ($0 + "x", $0) }),
        pad("grip", "GRIP", steps), pad("boost", "BOOST", [("off", "0"), ("light", "1"), ("medium", "2"), ("high", "3")]),
        pad("pulses", "PULSES", onOff), pad("split", "SPLIT", [("combined", "0"), ("split", "1")]),
        pad("trigger", "TRIGGER", steps),
        pad("resistance", "RESISTANCE", [("off", "0")] + ["10", "15", "20", "25", "30", "35", "40"].map { ($0 + "%", $0) }),
        pad("speed_limiter", "SPEED_LIMITER", onOff), pad("adaptive", "ADAPTIVE", steps),
        pad("light", "LIGHT_MODE", [("system", "0"), ("game", "1"), ("custom", "2"), ("off", "3"), ("blue", "4"), ("red", "5"),
                                    ("amber", "6"), ("white", "7")]),
        pad("audio", "AUDIO_MODE", [("off", "0"), ("trace", "1"), ("USB", "2")]), pad("gain", "GAIN", steps),
        pad("controller_speaker", "CONTROLLER_SPEAKER", onOff),
        pad("scanner", "SCANNER", [("off", "0"), ("Dispatch", "1"), ("Environmental radio", "2"), ("Automatic", "3")]),
        pad("speaker_level", "SPEAKER_LEVEL", steps),
        pad("touchpad", "TOUCHPAD", [("click", "0"), ("map", "1"), ("swipes", "2"), ("both", "3")])
    ]

    private static func pad(_ key: String, _ target: String, _ values: [(String, String)]) -> Choice {
        Choice(key: "dualsense_" + key, target: PadOptions.prefix + "_" + target, values: values)
    }

    /// settings.ini in the saves folder. The game's folder there is named after the title's eight-digit number;
    /// copies of it with other names are not read by the game.
    static func file(in saves: URL) -> URL? {
        let folders = (try? FileManager.default.contentsOfDirectory(at: saves, includingPropertiesForKeys: nil)) ?? []
        func changed(_ url: URL) -> Date {
            (try? FileManager.default.attributesOfItem(atPath: url.path))?[.modificationDate] as? Date ?? .distantPast
        }
        return folders.filter { $0.lastPathComponent.range(of: "^[0-9A-Fa-f]{8}$", options: .regularExpression) != nil }
            .map { $0.appendingPathComponent("settings.ini") }
            .filter { FileManager.default.fileExists(atPath: $0.path) }
            .max { changed($0) < changed($1) }
    }

    /// Every entry but those at default. The last line of a name counts, as in the game.
    static func read(_ text: String) -> [String: String] {
        var found: [String: String] = [:]
        for line in text.split(whereSeparator: \.isNewline) {
            let entry = line.trimmingCharacters(in: .whitespaces)
            guard let first = entry.first, !";#[".contains(first), let equals = entry.firstIndex(of: "=") else { continue }
            let value = entry[entry.index(after: equals)...].prefix { $0 != ";" && $0 != "#" }.trimmingCharacters(in: .whitespaces)
            found[entry[..<equals].trimmingCharacters(in: .whitespaces)] = value.lowercased() == "default" ? nil : value
        }
        return found
    }

    /// The text with these entries set. Comments, order and line ends stay. A name the file does not have is left out.
    static func setting(_ text: String, _ values: [String: String]) -> String {
        var out = text
        for (key, value) in values {
            let name = NSRegularExpression.escapedPattern(for: key)
            out = out.replacingOccurrences(of: #"(?m)^([ \t]*\#(name)[ \t]*=)[ \t]*[^;#\r\n]*?([ \t]*(?:[;#][^\r\n]*)?)$"#,
                                           with: "$1 " + NSRegularExpression.escapedTemplate(for: value) + "$2", options: .regularExpression)
        }
        return out
    }

    /// The saved choices that the game takes in place of these settings.
    static func wins(_ saved: [String: String], over settings: Settings, in catalogue: Catalogue) -> [F10Win] {
        guard !saved.isEmpty else { return [] }
        let environment = settings.environment
        return choices.compactMap { choice in
            guard let raw = saved[choice.key], settings.blocked(choice.target) == nil,
                  let picked = choice.values.first(where: { $0.word.caseInsensitiveCompare(raw) == .orderedSame || equal($0.value, raw) })
            else { return nil }
            let own = environment[choice.target]
            if choice.yields && own != nil { return nil }
            // A pad's default depends on its other options: only a choice of the player's own is said to lose.
            let usual = PadOptions.keys.contains(choice.target) ? nil
                : catalogue[choice.target]?.defaultValue(family: MacHardware.familyNumber)
            guard let asked = own ?? usual, !["unset", "auto", "unknown"].contains(asked), asked != picked.value,
                  !equal(asked, picked.value) else { return nil }
            // The menu may spell a number another way: 1.0, shown as 100%.
            let menu = (PadOptions.byKey[choice.target] ?? allOptions.first { $0.id == choice.target })?.choices ?? []
            func words(_ value: String) -> String {
                menu.first { equal($0.0, value) }?.1 ?? ConfigFacts.words(value, for: choice.target, in: catalogue)
            }
            // The Upscaler menu's FSR 4 choices reach the game as the temporal path.
            let mine = settings.chosen(choice.target).map(words)
                ?? (choice.target == upscaler.id ? upscaler.defaultLabel : words(asked) + " (default)")
            return F10Win(id: choice.target, key: choice.key,
                          name: allOptions.first { $0.id == choice.target }?.name ?? catalogue[choice.target]?.name ?? choice.target,
                          chosen: words(picked.value), asked: mine)
        }
    }

    private static func equal(_ a: String, _ b: String) -> Bool {
        guard let a = Double(a), let b = Double(b) else { return a == b }
        return abs(a - b) < 1e-4
    }
}
