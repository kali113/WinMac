// Adapted from earlier GPL-3.0-or-later projects (see NOTICE).
import AppKit

/// An app that is open next to WinMac, with the memory it uses together with its helper processes.
struct OpenApp: Identifiable, Equatable, Sendable {
    let id: pid_t
    let name: String
    let bytes: UInt64
    var size: String { ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .memory) }
}

enum OpenApps {
    /// Smaller apps are not worth a word.
    static let least: UInt64 = 1 << 30

    /// The large apps, largest first. Reads every process of this user, so call it away from the main thread.
    static func large(_ apps: [(pid: pid_t, name: String)]) -> [OpenApp] {
        let use = memory(of: Set(apps.map(\.pid)))
        return apps.map { OpenApp(id: $0.pid, name: $0.name, bytes: use[$0.pid] ?? 0) }
            .filter { $0.bytes >= least }.sorted { $0.bytes > $1.bytes }
    }

    @MainActor static func running() -> [(pid: pid_t, name: String)] {
        NSWorkspace.shared.runningApplications.filter {
            $0.activationPolicy == .regular && !$0.isTerminated && $0.processIdentifier != getpid()
                && $0.bundleIdentifier != "com.apple.finder"
        }.map { ($0.processIdentifier, $0.localizedName ?? "App") }
    }

    /// Browser tabs and other helpers are processes of their own; macOS knows which app each one works for.
    private static let owner: @Sendable (pid_t) -> pid_t = {
        typealias Call = @convention(c) (pid_t) -> pid_t
        guard let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "responsibility_get_pid_responsible_for_pid")
        else { return { $0 } }
        let call = unsafeBitCast(symbol, to: Call.self)
        return { call($0) }
    }()

    private static func memory(of apps: Set<pid_t>) -> [pid_t: UInt64] {
        var pids = [pid_t](repeating: 0, count: Int(max(0, proc_listallpids(nil, 0))) + 64)
        let count = proc_listallpids(&pids, Int32(pids.count * MemoryLayout<pid_t>.stride))
        var total: [pid_t: UInt64] = [:]
        for pid in pids.prefix(Int(max(0, count))) where pid > 0 {
            let app = apps.contains(pid) ? pid : owner(pid)
            guard apps.contains(app) else { continue }
            var info = rusage_info_v4()
            let result = withUnsafeMutablePointer(to: &info) {
                $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(pid, RUSAGE_INFO_V4, $0) }
            }
            if result == 0 { total[app, default: 0] += info.ri_phys_footprint }
        }
        return total
    }

    /// Asks an app to quit as its own Quit command does, so it can still offer to save. Never by force.
    @MainActor static func quit(_ app: OpenApp) { NSRunningApplication(processIdentifier: app.id)?.terminate() }
}
