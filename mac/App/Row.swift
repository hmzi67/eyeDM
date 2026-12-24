import Foundation
import Observation

/// One download. Observed by itself, so that progress redraws one row and not the list.
@MainActor @Observable
final class Row: Identifiable {
    let id: UInt64
    private(set) var name = ""
    private(set) var detail = ""
    private(set) var badge = ""
    private(set) var part: Double?
    private(set) var chunks: [[Double]] = []
    private(set) var url = ""
    private(set) var dir = ""
    private(set) var added: Int64 = 0
    private(set) var complete = false
    private(set) var failed = false
    private(set) var working = false
    private(set) var canStop = false
    private(set) var canResume = false
    private(set) var canRefresh = false
    /// Waits for the schedule.
    private(set) var scheduled = false
    /// Where the browser found it.
    private(set) var page = ""
    /// What was received is lost when it is stopped.
    private(set) var lossy = false
    /// A broadcast; stays true when it is over.
    private(set) var live = false
    private(set) var torrent = false
    /// Stopping ends it and keeps it.
    private(set) var recording = false

    var file: URL { URL(filePath: dir).appending(path: name) }

    init(id: UInt64) { self.id = id }

    func update(_ e: Core.Event) {
        look(name: e.name ?? "", detail: e.detail ?? "", badge: e.badge ?? "", part: e.part)
        set(\.url, e.url ?? "")
        set(\.dir, e.dir ?? "")
        set(\.added, e.added ?? 0)
        set(\.complete, e.complete ?? false)
        set(\.failed, e.failed ?? false)
        set(\.working, e.working ?? false)
        if !working { set(\.chunks, []) }
        set(\.canStop, e.canStop ?? false)
        set(\.canResume, e.canResume ?? false)
        set(\.canRefresh, e.canRefresh ?? false)
        set(\.scheduled, e.scheduled ?? false)
        set(\.page, e.page ?? "")
        set(\.lossy, e.lossy ?? false)
        set(\.live, e.live ?? false)
        set(\.torrent, e.torrent ?? false)
        set(\.recording, e.recording ?? false)
    }

    func update(_ l: Core.Look) {
        look(name: l.name, detail: l.detail, badge: l.badge, part: l.part)
        set(\.chunks, l.chunks ?? [])
    }

    private func look(name: String, detail: String, badge: String, part: Double?) {
        set(\.name, name)
        set(\.detail, detail)
        set(\.badge, badge)
        set(\.part, part)
    }

    /// Views are told of every assignment, also of the same value.
    private func set<T: Equatable>(_ key: ReferenceWritableKeyPath<Row, T>, _ value: T) {
        if self[keyPath: key] != value { self[keyPath: key] = value }
    }
}
