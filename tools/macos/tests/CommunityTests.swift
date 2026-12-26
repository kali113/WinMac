// swiftc tools/macos/launcher/{Launch,CommunityModel}.swift tools/macos/tests/CommunityTests.swift -o target/test-community && target/test-community
import Foundation

@main
struct CommunityTests {
    static func main() {
        // The built-in sets mirror tools/community/seed.sql: ids unique, every switch shareable and shell-safe.
        precondition(!builtinConfigs.isEmpty, "built-in configs are missing")
        precondition(Set(builtinConfigs.map(\.id)).count == builtinConfigs.count, "duplicate config id")
        for config in builtinConfigs {
            precondition(!config.name.isEmpty, "\(config.id) has no name")
            precondition(config.switches.count > 3, "\(config.id) lost its switches")
            for (key, value) in config.switches {
                precondition(SwitchLine.validKey(key), "\(config.id) has an invalid key \(key)")
                precondition(SwitchLine.safeValue(value), "\(config.id) has an unsafe value for \(key)")
                precondition(!ConfigMapping.personal.contains(key), "\(config.id) carries the player's control \(key)")
            }
            precondition(!config.line.contains(where: \.isNewline), "\(config.id) line is not one line")
        }

        // The line round-trips, and pasted text with export, double quotes and a script path still reads.
        let sample = ["RAYS": "1", "WINMAC_OUTPUT": "1920x1080", "WINMAC_UPSCALER_MODE": "55%", "WINMAC_KEYS": ""]
        precondition(SwitchLine.format(sample) == "RAYS='1' WINMAC_KEYS='' WINMAC_OUTPUT='1920x1080' WINMAC_UPSCALER_MODE='55%'")
        precondition(SwitchLine.parse(SwitchLine.format(sample)) == sample, "line does not round-trip")
        let pasted = SwitchLine.parse("export RAYS=1 \\\n WINMAC_OUTPUT=\"1280x720\"; FOO=bar tools/macos/repro-native.sh game.exe")
        precondition(pasted == ["RAYS": "1", "WINMAC_OUTPUT": "1280x720"], "pasted line: \(pasted)")
        precondition(!SwitchLine.safeValue("$(id)") && !SwitchLine.safeValue("a b") && !SwitchLine.safeValue("x'y"))
        precondition(SwitchLine.safeValue("0.5") && SwitchLine.safeValue("55%") && SwitchLine.safeValue("1920x1080"))

        // GPU families follow Apple's: M1 = 7, M2 = 8, M3/M4 = 9, M5 = 10.
        precondition(MacHardware.family(of: "M1 Max") == 7 && MacHardware.family(of: "M2") == 8)
        precondition(MacHardware.family(of: "M3 Pro") == 9 && MacHardware.family(of: "M4") == 9)
        precondition(MacHardware.family(of: "M5 Pro") == 10 && MacHardware.family(of: "Intel") == nil)

        // Matching: the same chip first, then the family, then sets for any Mac.
        let m5 = builtinConfigs.first { $0.id == "c_m5prorays1" }!
        let m1 = builtinConfigs.first { $0.id == "c_m1max32bal" }!
        let any16 = builtinConfigs.first { $0.id == "c_16gb1080bl" }!
        precondition(m5.fits(family: 10, ram: 24) && !m5.fits(family: 9, ram: 24) && !m5.fits(family: 10, ram: 16))
        precondition(any16.fits(family: 8, ram: 16) && !any16.fits(family: 8, ram: 32))
        let onM5 = builtinConfigs.sorted { $0.matchScore(chip: "M5 Pro", family: 10, ram: 24) > $1.matchScore(chip: "M5 Pro", family: 10, ram: 24) }
        precondition(onM5.first?.id == "c_m5prorays1")
        let onM1 = builtinConfigs.sorted { $0.matchScore(chip: "M1 Max", family: 7, ram: 32) > $1.matchScore(chip: "M1 Max", family: 7, ram: 32) }
        precondition(onM1.first?.id == "c_m1max32bal")
        precondition(m1.matchScore(chip: "M2", family: 8, ram: 16) < any16.matchScore(chip: "M2", family: 8, ram: 16))

        // Applying the maintainer's set: FSR 4 Lite and Balanced are the launcher's defaults, so they stay unset.
        var mine = Settings()
        mine.exe = "/game.exe"
        mine.folder = "/games"
        mine.values["WINMAC_MOUSE_SENS"] = "2"
        mine.values["WINMAC_DEPTH_OF_FIELD"] = "0"
        mine.extra["WINMAC_SOMETHING_OLD"] = "1"
        let applied = ConfigMapping.apply(m5.switches, to: mine)
        precondition(applied.exe == "/game.exe" && applied.folder == "/games", "the game must stay")
        precondition(applied.values["WINMAC_MOUSE_SENS"] == "2", "the player's controls must stay")
        precondition(applied.values["WINMAC_DEPTH_OF_FIELD"] == nil && applied.extra["WINMAC_SOMETHING_OLD"] == nil,
                     "the old launch options must go")
        precondition(applied.values["RAYS"] == "1" && applied.values["WINMAC_OUTPUT"] == "1920x1080")
        precondition(applied.values[upscaler.id] == nil && applied.values[renderQuality.id] == nil, "defaults stay unset")
        precondition(applied.extra.isEmpty, "unexpected custom switches: \(applied.extra)")
        let env = applied.environment
        precondition(env["WINMAC_FSR4"] == "412" && env["WINMAC_FSR4_MODE"] == "lite" && env[upscaler.id] == "temporal")

        // FSR 4 off becomes MetalFX temporal; unknown switches become Advanced overrides; controls are ignored.
        let off = ConfigMapping.apply(any16.switches.merging(["WINMAC_PROMPTS": "xbox"]) { $1 }, to: Settings())
        precondition(off.values[upscaler.id] == "temporal" && off.environment["WINMAC_FSR4"] == nil)
        precondition(off.values["WINMAC_SET"] == "16gb" && off.extra["WINMAC_SHADOW_26"] == "1")
        precondition(off.values["WINMAC_PROMPTS"] == nil, "a shared config must not change controls")
        let full = ConfigMapping.apply(["WINMAC_FSR4": "1", "WINMAC_FSR4_MODE": "full"], to: Settings())
        precondition(full.values[upscaler.id] == "fsr4-full")

        // The PS5 Pro look is shared as Series X and its switch, and comes back as one choice, or as Series X on a Mac too small for it.
        let look = Settings.proLook
        Settings.proLook = true
        var pro = Settings()
        pro.values["WINMAC_CONSOLE"] = "ps5-pro"
        let sent = ConfigMapping.switches(from: pro)
        precondition(sent["WINMAC_CONSOLE"] == "series-x" && sent["WINMAC_PRO_LOOK"] == "1")
        for big in [true, false] {
            Settings.proLook = big
            let back = ConfigMapping.apply(sent, to: Settings())
            precondition(back.values["WINMAC_CONSOLE"] == (big ? "ps5-pro" : "series-x") && back.extra["WINMAC_PRO_LOOK"] == nil)
        }
        Settings.proLook = look

        // Sharing the current options leaves out the game folder, the controls and what the launcher adds itself.
        var current = applied
        current.profile = "x"
        current.keepLog = true
        current.extra["WINMAC_SHADERS_DIR"] = "/Users/me/shaders"
        let shared = ConfigMapping.switches(from: current)
        for key in ["WINMAC_GAME_DIR", "WINMAC_TITLE_PROFILE", "WINMAC_METAL_HITCH_MS", "WINMAC_GPU", "RAYS_PLUS",
                    "WINMAC_SHADERS_DIR", "WINMAC_MOUSE_SENS"] {
            precondition(shared[key] == nil, "\(key) must not be shared")
        }
        precondition(shared["RAYS"] == "1" && shared["WINMAC_OUTPUT"] == "1920x1080" && shared["WINMAC_FSR4"] == "412")
        // ...and applying what was shared gives the same launch options back.
        let again = ConfigMapping.apply(shared, to: mine)
        precondition(again.values.filter { $0.key != "WINMAC_MOUSE_SENS" } == applied.values.filter { $0.key != "WINMAC_MOUSE_SENS" })

        // Saved configs: several, one backup at a time, restored as saved.
        let suite = "winmac.community.tests.\(getpid())"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let store = SavedConfigs(defaults: defaults)
        store.add(SavedConfig(name: "Mine", from: applied))
        store.add(SavedConfig(name: "Before A", from: mine, backup: true))
        store.add(SavedConfig(name: "Before B", from: mine, backup: true))
        store.add(SavedConfig(name: "Imported", switches: any16.switches))
        let reloaded = SavedConfigs(defaults: defaults)
        precondition(reloaded.items.map(\.name) == ["Imported", "Before B", "Mine"], "\(reloaded.items.map(\.name))")
        precondition(reloaded.items[2].apply(to: mine).values == applied.values)
        precondition(reloaded.items[0].switches["WINMAC_SET"] == "16gb")
        reloaded.remove(reloaded.items[1].id)
        precondition(SavedConfigs(defaults: defaults).items.count == 2)

        // The server's JSON decodes, with optional fields missing.
        let json = #"{"id":"c_abcdefghij","name":"x","hardware":{"chip":null,"ramGB":16},"switches":{"RAYS":"0"},"createdAt":"2026-12-19T10:00:00.000Z"}"#
        let decoded = try! JSONDecoder().decode(CommunityConfig.self, from: Data(json.utf8))
        precondition(decoded.chipTag == "All Macs" && decoded.ramTag == "16 GB" && decoded.prefers == 0)
        precondition(decoded.isNew(now: decoded.created!.addingTimeInterval(86400)))
        precondition(!decoded.isNew(now: decoded.created!.addingTimeInterval(5 * 86400)))

        lists()
        print("Community tests passed")
    }

    static func lists() {
        // Titles: the same cases the server is tested with.
        struct Case: Decodable { let title: String; let switches: [String: String] }
        let cases = try! JSONDecoder().decode([Case].self, from: Data(contentsOf: URL(fileURLWithPath: "tools/community/test/titles.json")))
        precondition(cases.count > 5)
        for c in cases { precondition(ConfigTitle.of(c.switches) == c.title, "\(ConfigTitle.of(c.switches)) != \(c.title)") }

        func config(_ id: String, _ chip: String?, _ ram: Int?, fps: Double? = nil, prefers: Int = 0, day: Int) -> CommunityConfig {
            CommunityConfig(id: id, name: id, hardware: .init(chip: chip, family: chip.flatMap(MacHardware.family), ramGB: ram), fps: fps,
                            switches: ["RAYS": "0"], prefers: prefers, createdAt: "2026-12-\(day)T10:00:00.000Z")
        }
        let list = [config("air", "M5", 16, fps: 30, prefers: 11, day: 20), config("pro", "M5 Pro", 24, prefers: 3, day: 19),
                    config("max", "M3 Max", 36, fps: 45, day: 23), config("any", nil, 16, prefers: 25, day: 21),
                    config("late", "M4", 32, fps: 30, prefers: 1, day: 24)]
        func order(_ sort: CommunitySort) -> [String] { sort.sorted(list, chip: "M5 Pro", family: 10, ram: 24).map(\.id) }
        precondition(order(.match).prefix(2) == ["pro", "air"], "\(order(.match))")
        precondition(order(.new) == ["late", "max", "any", "air", "pro"] && order(.old) == order(.new).reversed())
        precondition(order(.preferred) == ["any", "air", "pro", "late", "max"])
        precondition(order(.fps) == ["max", "air", "late", "any", "pro"], "no frame rate comes last: \(order(.fps))")

        func shown(_ filter: ConfigFilter) -> Set<String> { Set(list.filter(filter.holds).map(\.id)) }
        precondition(shown(ConfigFilter()).count == 5)
        precondition(shown(ConfigFilter(family: 10)) == ["air", "pro", "any"], "a config for any Mac fits every chip")
        precondition(shown(ConfigFilter(memory: .small)) == ["air", "any"] && shown(ConfigFilter(memory: .large)) == ["max", "late"])
        precondition(shown(ConfigFilter(family: 9, memory: .large, onlyWithFPS: true)) == ["max", "late"])
        for ram in [8, 16, 18, 24, 32, 36, 48, 64, 128, 512] {
            precondition(ConfigFilter.Memory.allCases.filter { $0 != .any && $0.holds(ram) }.count == 1, "\(ram) GB")
        }

        // The new fields decode, and a list saved by this Mac reads back.
        let json = #"{"id":"c_abcdefghij","name":"x","title":"t","hardware":{"chip":"M5","family":10,"ramGB":16,"macos":"27.2","model":"MacBook Air","fanless":true,"gpuCores":10},"fps":31,"fpsSource":"typed","appVersion":"0.1.17","switches":{"RAYS":"0"}}"#
        let air = try! JSONDecoder().decode(CommunityConfig.self, from: Data(json.utf8))
        precondition(air.hardware.model == "MacBook Air" && air.hardware.fanless == true && air.hardware.gpuCores == 10)
        precondition(air.fpsSource == "typed" && air.appVersion == "0.1.17" && air.title == "1080p, Balanced, no rays")
    }
}
