import Foundation

// What the app knows about switches and chips. Both come from files in data/, which Build Launcher.command copies into
// the app. `cargo test -p xtask` fails when a launch script or guide names a switch that switches.json does not have.

/// One launch switch, explained for players and testers.
struct SwitchInfo: Codable, Identifiable, Equatable {
    var key: String
    var name: String
    var summary: String
    var group: String
    /// Allowed values joined by "|", or a description such as "number of MB".
    var values: String
    /// The value in effect in a normal start: a value, "unset", "auto" or "unknown".
    var `default`: String
    /// Apple GPU family -> its default, where that differs.
    var families: [String: String]?
    /// Apple GPU family -> "measured" (a number is on record) or "played".
    var tested: [String: String]?
    /// The measured result, with the Mac it was measured on.
    var effect: String?
    /// Another switch, macOS version or part it needs.
    var needs: String?
    var status: Status

    enum Status: String, Codable, CaseIterable {
        case stable, optIn = "opt-in", experiment, diagnostic, `internal`
        var label: String {
            switch self {
            case .stable: "Stable"
            case .optIn: "You turn it on"
            case .experiment: "Experiment"
            case .diagnostic: "For bug reports"
            case .internal: "Used by the scripts"
            }
        }
    }

    var id: String { key }

    /// The choices for a menu, or nil when the value is typed.
    var choices: [String]? {
        let parts = values.components(separatedBy: "|")
        return parts.count > 1 && parts.allSatisfy { SwitchLine.safeValue($0) && !$0.isEmpty } ? parts : nil
    }

    /// The first sentence of the summary, for lists.
    var gist: String {
        summary.range(of: ". ").map { String(summary[..<$0.lowerBound]) } ?? String(summary.last == "." ? summary.dropLast() : summary[...])
    }

    var isToggle: Bool { choices.map { Set($0) == ["0", "1"] } ?? false }

    /// A value in words: 1 and 0 of a plain switch read On and Off.
    func label(_ value: String) -> String {
        if value == "unset" { return "Not set" }
        if value == "auto" { return "Automatic" }
        if value == "unknown" { return "Not known" }
        // Also with a third choice that is a word, such as swap. In 0 to 3 the numbers are steps.
        let numbers = Set((choices ?? []).filter { Double($0) != nil })
        if numbers == ["0", "1"], let word = ["1": "On", "0": "Off"][value] { return word }
        if let word = ["series-s": "Series S", "series-x": "Series X", "balanced": "Balanced", "quality": "Quality"][value] { return word }
        if value.range(of: #"^[0-9]{3,4}x[0-9]{3,4}$"#, options: .regularExpression) != nil { return value.replacingOccurrences(of: "x", with: " × ") }
        return value.isEmpty ? "Empty" : value
    }

    func defaultValue(family: Int?) -> String { family.flatMap { families?[String($0)] } ?? self.default }

    /// What a typed value starts from: the default where that is a value, else an empty field.
    func startValue(family: Int?) -> String {
        let usual = defaultValue(family: family)
        return ["unset", "auto", "unknown"].contains(usual) ? "" : usual
    }

    /// What is odd about a typed value, or nil. Only where the catalogue asks for one plain number, or for one of a range;
    /// the value is sent either way.
    func doubt(_ value: String) -> String? {
        let text = value.trimmingCharacters(in: .whitespaces)
        if text.isEmpty { return nil }
        let number = Double(text)
        if values.range(of: #"^[0-9.]+ to [0-9.]+( MB| milliseconds| seconds)?$"#, options: .regularExpression) != nil {
            let words = values.split(separator: " ")
            if let number, let low = Double(words[0]), let high = Double(words[2]), low...high ~= number { return nil }
            return "WinMac expects a number from \(words[0]) to \(words[2]) here and may leave another one out."
        }
        let plain = values == "number" || values == "positive number" || values.hasPrefix("number of ")
        return plain && number == nil ? "WinMac expects a \(values) here and may leave this out." : nil
    }

    func matches(_ text: String) -> Bool {
        let words = text.split(separator: " ")
        let all = "\(key) \(name) \(summary) \(group)"
        return words.allSatisfy { all.localizedCaseInsensitiveContains($0) }
    }
}

/// What a family of Apple chips can do, and which goal suits it.
struct ChipFamily: Codable, Identifiable, Equatable {
    struct Rule: Codable, Equatable {
        var minGB: Int
        var goal: String
    }
    var family: Int
    var label: String
    var hardwareRays: Bool
    var ownFrameGeneration: Bool
    /// The first rule whose memory the Mac has is the recommended goal, for Macs with a fan.
    var goals: [Rule]
    var id: Int { family }
}

struct Chip: Codable, Identifiable, Equatable {
    var id: String
    var name: String
    var family: Int
}

struct ChipTable: Codable {
    var families: [ChipFamily]
    var chips: [Chip]
    static let empty = ChipTable(families: [], chips: [])
}

struct Catalogue {
    let switches: [SwitchInfo]
    let chips: ChipTable
    private let byKey: [String: SwitchInfo]

    static let groups = ["Picture", "Upscaling", "Frame generation", "Lighting", "World", "Sound", "Controls", "Loading",
                         "Memory", "Shaders", "GPU work", "Speed", "Stability", "Diagnostics", "Setup"]

    init(switches: [SwitchInfo], chips: ChipTable) {
        self.switches = switches
        self.chips = chips
        byKey = Dictionary(switches.map { ($0.key, $0) }, uniquingKeysWith: { first, _ in first })
    }

    init(folder: URL) throws {
        let decoder = JSONDecoder()
        self.init(switches: try decoder.decode([SwitchInfo].self, from: Data(contentsOf: folder.appendingPathComponent("switches.json"))),
                  chips: try decoder.decode(ChipTable.self, from: Data(contentsOf: folder.appendingPathComponent("chips.json"))))
    }

    /// The copy inside the app. Without it the app still runs, only without explanations.
    static let app = Bundle.main.resourceURL.flatMap { try? Catalogue(folder: $0) } ?? Catalogue(switches: [], chips: .empty)

    subscript(key: String) -> SwitchInfo? { byKey[key] }
}

// MARK: - Settings tabs

/// The tabs of the Settings page. Together they hold every option of the launcher but those of Controls.
enum SettingsTab: String, CaseIterable, Identifiable {
    case picture = "Picture", world = "World", effects = "Effects", speed = "Speed and memory", game = "While you play"
    var id: String { rawValue }

    private static let pictureKeys = ["WINMAC_OUTPUT", "WINMAC_UPSCALER_MODE", "WINMAC_FIDELITYFX_METALFX", "RAYS", "WINMAC_COMPUTE_PACK",
                                  "WINMAC_BVH_BRANCH", "RAYS_PLUS", "WINMAC_METALFX_FG", "WINMAC_METALFX_FG_CLEAN", "WINMAC_CONSOLE",
                                  "WINMAC_HDR", "WINMAC_METAL_ASPECT_16_9", "WINMAC_METAL_PRESENT_FILTER", "WINMAC_METAL_RETINA"]
    private static let gameKeys = ["WINMAC_SETTINGS_MENU", "WINMAC_METAL_FPS_OVERLAY", "WINMAC_METAL_HUD_SCALE"]
    private static let speedKeys = ["WINMAC_WINE_RUNTIME", "WINMAC_SET", "WINMAC_PREWARM"]

    var options: [Option] {
        let all = Dictionary(uniqueKeysWithValues: allOptions.map { ($0.id, $0) })
        switch self {
        case .picture: return Self.pictureKeys.compactMap { all[$0] }
        case .world: return winmacWorld
        case .effects: return screenEffects
        case .speed: return Self.speedKeys.compactMap { all[$0] } + memoryOptions.filter { !Self.speedKeys.contains($0.id) }
        case .game: return Self.gameKeys.compactMap { all[$0] }
        }
    }

    /// The options whose name, words or switch name hold every word of a search, with the page or tab they live on.
    static func search(_ text: String, in catalogue: Catalogue) -> [(place: String, options: [Option])] {
        let words = text.split(separator: " ")
        guard !words.isEmpty else { return [] }
        return (allCases.map { ($0.rawValue, $0.options) } + [("Controls", inputOptions)]).compactMap { place, options in
            let found = options.filter { option in
                let choices = option.choices.map(\.1).joined(separator: " ")
                let all = "\(option.id) \(option.name) \(choices) \(option.hint) \(catalogue[option.id]?.summary ?? "")"
                return words.allSatisfy { all.localizedCaseInsensitiveContains($0) }
            }
            return found.isEmpty ? nil : (place, found)
        }
    }

    static func holding(_ key: String) -> SettingsTab? { allCases.first { $0.options.contains { $0.id == key } } }
}

// `world` inside the enum is its own case.
private var winmacWorld: [Option] { world }

// MARK: - Goals

/// A way to play: a few settings chosen together. Everything else stays as the player has it.
struct Goal: Identifiable, Equatable {
    let id: String
    let name: String
    let detail: String
    /// The settings it chooses. A setting it manages and does not list goes back to its default.
    let values: [String: String]
    var minGB = 0

    /// Every setting a goal decides.
    static let managed = ["WINMAC_CONSOLE", "WINMAC_OUTPUT", "RAYS", "WINMAC_UPSCALER_MODE", "WINMAC_FIDELITYFX_METALFX",
                          "WINMAC_SET", "WINMAC_CROWD_DENSITY", "WINMAC_TRAFFIC_DENSITY", "WINMAC_DRAW_SCALE"]

    static let all = [
        Goal(id: "cool", name: "Cool and quiet",
             detail: "1280 × 720, no rays, calmer streets. For battery, heat or 16 GB.",
             values: ["WINMAC_OUTPUT": "1280x720", "RAYS": "0", "WINMAC_UPSCALER_MODE": "quality",
                      "WINMAC_FIDELITYFX_METALFX": "temporal", "WINMAC_CROWD_DENSITY": "0.2",
                      "WINMAC_TRAFFIC_DENSITY": "0.2", "WINMAC_DRAW_SCALE": "0.5"]),
        Goal(id: "smooth", name: "Smooth", detail: "1920 × 1080 without rays, so more frames are left for driving.",
             values: ["WINMAC_OUTPUT": "1920x1080", "RAYS": "0"]),
        Goal(id: "balanced", name: "Balanced", detail: "1920 × 1080 with hardware rays.",
             values: ["WINMAC_OUTPUT": "1920x1080", "RAYS": "1"]),
        Goal(id: "sharp", name: "Sharp", detail: "2304 × 1440 fills a MacBook screen. Hardware rays, Series X.",
             values: ["WINMAC_CONSOLE": "series-x", "WINMAC_OUTPUT": "2304x1440", "RAYS": "1", "WINMAC_UPSCALER_MODE": "quality"],
             minGB: 24)
    ]

    /// What an unset setting amounts to, so that a fresh install and a goal that spells it out count as the same.
    private static let unset = ["WINMAC_OUTPUT": "1920x1080", "RAYS": "0"]

    private static func effective(_ values: [String: String], _ key: String) -> String? { values[key] ?? unset[key] }

    /// The memory preset does not count: it depends on the Mac, not on the goal.
    func matches(_ settings: Settings) -> Bool {
        Self.managed.allSatisfy {
            $0 == "WINMAC_SET" || Self.effective(settings.values, $0) == Self.effective(values, $0)
        }
    }

    static func current(_ settings: Settings) -> Goal? { all.first { $0.matches(settings) } }

    func apply(to settings: Settings, ram: Int) -> Settings {
        var out = settings
        for key in Self.managed {
            out.values[key] = values[key]
            out.extra[key] = nil
        }
        if ram <= 16 { out.values["WINMAC_SET"] = "16gb" }
        return out
    }

    /// The goal for a Mac, and why. Rules, not measurements: they follow the settings players share for such Macs.
    static func recommended(chips: ChipTable, family: Int?, ram: Int, fanless: Bool) -> (goal: Goal, why: String) {
        func goal(_ id: String) -> Goal { all.first { $0.id == id } ?? all[0] }
        if fanless { return (goal("cool"), "Cool and quiet is recommended: this Mac has no fan, and heat slows it down in long sessions.") }
        if ram <= 16 { return (goal("cool"), "Cool and quiet is recommended: this Mac has \(ram) GB of memory, which the game nearly fills.") }
        let rule = chips.families.first { $0.family == family }?.goals.first { ram >= $0.minGB }
        let picked = goal(rule?.goal ?? "smooth")
        let label = chips.families.first { $0.family == family }?.label ?? "this chip"
        switch picked.id {
        case "balanced": return (picked, "Balanced is recommended for \(label) with \(ram) GB. The maintainer tested these settings on an M5 Pro.")
        case "cool": return (picked, "Cool and quiet is recommended for \(label) with \(ram) GB. Try Smooth if it stays cool.")
        default: return (picked, "\(picked.name) is recommended for \(label) with \(ram) GB. Rays cost many frames there.")
        }
    }
}
