import AppKit
import Observation

@MainActor @Observable
final class Model {
    static let shared = Model()

    /// Newest first.
    private(set) var rows: [Row] = []
    private(set) var asks: [Ask] = []
    private(set) var options: Core.Options?
    /// Not before the engine runs, which can wait for an answer about the keychain.
    private(set) var loaded = false
    private(set) var link: String?
    /// The latest word about yt-dlp's update; nil while none is running or done.
    var toolNote: String?
    var updatingTool = false
    var problem: String?
    /// What covers the main window.
    var sheet: Sheet?
    /// What the user looks for in the window for adding.
    var adding = Adding.files
    /// A new link is being looked at, and why the last one was of no use.
    var renewing = false
    var renewNote = ""
    private(set) var shutsDown = false

    /// Named as the engine's side does.
    enum Adding: String, CaseIterable { case files, list, page }

    enum Sheet: Identifiable {
        case add, schedule, connect, renew(Row)

        var id: String {
            switch self {
            case .add: "add"
            case .schedule: "schedule"
            case .connect: "connect"
            case .renew(let r): "renew \(r.id)"
            }
        }
    }

    @ObservationIgnored private var byID: [UInt64: Row] = [:]
    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored private var activity: (options: ProcessInfo.ActivityOptions, token: NSObjectProtocol)?
    @ObservationIgnored var asksChanged: () -> Void = {}
    @ObservationIgnored var openMain: () -> Void = {}
    /// Nobody sees the progress otherwise, so nobody asks for it.
    @ObservationIgnored var visible = false { didSet { watch() } }

    func begin(_ s: Core.State) {
        (options, link, loaded) = (s.options, s.link, true)
        for e in s.rows ?? [] { row(e) }
        rows.sort { ($0.added, $0.id) > ($1.added, $1.id) }
        watch()
        drain()
    }

    func drain() {
        let before = asks.first?.id
        let count = asks.count
        for e in Core.drain() { handle(e) }
        if asks.first?.id != before || asks.count != count { asksChanged() }
        watch()
    }

    private func handle(_ e: Core.Event) {
        switch e.t {
        case "row": row(e)
        case "removed":
            if let id = e.id, byID.removeValue(forKey: id) != nil { rows.removeAll { $0.id == id } }
        case "options":
            options = e.options ?? options
        case "offer":
            let files = (e.files ?? []).map(FileOffer.init)
            // Of many, only the addresses are looked at: hundreds of questions would not help.
            if files.count == 1 { files[0].probe() }
            asks.append(.files(files))
        case "video":
            let v = VideoOffer(e)
            v.probe()
            asks.append(.video(v))
        case "list":
            asks.append(.list(ListOffer(e)))
        case "page":
            let p = PageOffer(e)
            p.probe()
            asks.append(.page(p))
        case "torrent":
            let t = TorrentOffer(e)
            t.probe()
            asks.append(.torrent(t))
        case "probed": file(e.token)?.answered(e)
        case "looked": video(e.token)?.answered(e)
        case "listed": list(e.token)?.answered(e)
        case "opened": torrent(e.token)?.answered(e)
        case "read":
            for case .page(let p) in asks where p.id == e.token { p.answered(e) }
        case "added": decided(e.token)
        case "refused":
            file(e.token)?.refused(e)
            video(e.token)?.refused(e)
            list(e.token)?.refused(e)
            torrent(e.token)?.refused(e)
        case "prompt":
            asks.append(.prompt(Prompt(
                id: e.prompt ?? 0, name: e.name ?? "", title: e.title ?? "", text: e.text ?? "",
                login: e.login ?? false)))
        case "withdrawn":
            asks.removeAll { if case .prompt(let p) = $0 { p.id == e.prompt } else { false } }
        case "open": openMain()
        case "renewed":
            (renewing, renewNote) = (false, e.note ?? "")
            if e.note == nil, case .renew(let r) = sheet, r.id == e.id { sheet = nil }
        case "finished": if shutsDown { countDown() }
        case "tool": (updatingTool, toolNote) = (false, e.note)
        case "error": problem = [e.name, e.note].compactMap(\.self).joined(separator: "\n")
        default: break
        }
    }

    private func row(_ e: Core.Event) {
        guard let id = e.id else { return }
        if let r = byID[id] { return r.update(e) }
        let r = Row(id: id)
        r.update(e)
        byID[id] = r
        rows.insert(r, at: 0)
    }

    private func file(_ token: UInt64?) -> FileOffer? {
        for case .files(let f) in asks { if let o = f.first(where: { $0.id == token }) { return o } }
        return nil
    }

    private func video(_ token: UInt64?) -> VideoOffer? {
        for case .video(let v) in asks where v.id == token { return v }
        return nil
    }

    private func list(_ token: UInt64?) -> ListOffer? {
        for case .list(let l) in asks where l.id == token { return l }
        return nil
    }

    private func torrent(_ token: UInt64?) -> TorrentOffer? {
        for case .torrent(let t) in asks where t.id == token { return t }
        return nil
    }

    private func decided(_ token: UInt64?) {
        asks = asks.compactMap {
            switch $0 {
            case .files(let f):
                let rest = f.filter { $0.id != token }
                return rest.isEmpty ? nil : .files(rest)
            case .video(let v): return v.id == token ? nil : $0
            case .list(let l): return l.id == token ? nil : $0
            case .page(let p): return p.id == token ? nil : $0
            case .torrent(let t): return t.id == token ? nil : $0
            case .prompt, .power: return $0
            }
        }
    }

    // MARK: What the user does

    func dismiss(_ a: Ask) {
        switch a {
        case .files(let f): Core.run("dismiss", ["tokens": f.map(\.id)])
        case .video(let v): Core.run("dismiss", ["tokens": [v.id]])
        case .list(let l): Core.run("dismiss", ["tokens": [l.id]])
        case .page(let p): Core.run("dismiss", ["tokens": [p.id]])
        case .torrent(let t): Core.run("dismiss", ["tokens": [t.id]])
        case .prompt(let p): p.answer(restart: false)
        case .power: return shutDownWhenDone(false)
        }
        close(a)
    }

    func close(_ a: Ask) {
        asks.removeAll { $0.id == a.id }
        asksChanged()
    }

    /// The ticked ones of several; the others are given up.
    func add(_ files: [FileOffer], start: String) {
        let rest = files.filter { !$0.picked }.map(\.id)
        for f in files where f.picked && !f.sending { f.add(start, existing: "keep") }
        Core.run("dismiss", ["tokens": rest])
        for t in rest { decided(t) }
        asksChanged()
    }

    func renew(_ r: Row, _ link: String) {
        renewing = Core.run("refresh", ["id": r.id, "url": link])
        renewNote = renewing ? "" : "This is not an http, https or ftp address."
    }

    /// `.torrent` files and magnet addresses, chosen here or handed over by another program.
    func open(_ urls: [URL]) {
        for u in urls {
            let ok = u.isFileURL
                ? Core.run("openTorrent", ["path": u.path(percentEncoded: false)])
                : Core.run("offer", ["text": u.absoluteString, "kind": "files"])
            if !ok { problem = "“\(u.isFileURL ? u.lastPathComponent : "This address")” could not be opened." }
        }
    }

    // MARK: Shutting down

    /// Never remembered: it has to be chosen each time.
    func shutDownWhenDone(_ on: Bool) {
        shutsDown = on
        Core.run("whenDone", ["on": on])
        guard on else { return endCountdown() }
        // Now, because nobody may be there to allow it when the time comes.
        Task {
            if await !Power.allowed() {
                shutDownWhenDone(false)
                problem = "macOS does not let EyeDM shut down this Mac. Allow it to control “loginwindow” in System Settings › Privacy & Security › Automation."
            }
        }
    }

    private func countDown() {
        endCountdown()
        let c = Countdown()
        c.start { [weak self] in
            guard let self else { return }
            // Something new was started. The Mac still shuts down after that.
            if rows.contains(where: \.working) { return endCountdown() }
            if c.left <= 0 { shutDownNow() }
        }
        asks.insert(.power(c), at: 0)
        asksChanged()
    }

    private func endCountdown() {
        for case .power(let c) in asks { c.stop() }
        asks.removeAll { if case .power = $0 { true } else { false } }
        asksChanged()
    }

    func shutDownNow() {
        shutDownWhenDone(false)
        do { try Power.shutDown() } catch {
            problem = "The Mac was not shut down. \(error.localizedDescription)"
            openMain()
        }
    }

    func updateTool() {
        (updatingTool, toolNote) = (true, nil)
        Core.run("updateTool")
    }

    // MARK: Progress

    private func watch() {
        let working = rows.contains(where: \.working)
        // A schedule must not be slept through by the program; the Mac may sleep.
        let want: ProcessInfo.ActivityOptions? =
            working ? .userInitiated
            : options?.schedule.enabled == true ? .userInitiatedAllowingIdleSystemSleep : nil
        if want != activity?.options {
            if let a = activity { ProcessInfo.processInfo.endActivity(a.token) }
            activity = want.map {
                ($0, ProcessInfo.processInfo.beginActivity(options: $0, reason: working ? "Downloading" : "Schedule"))
            }
        }
        if working, visible, timer == nil {
            let t = Timer(timeInterval: 0.5, repeats: true) { _ in
                MainActor.assumeIsolated { Model.shared.tick() }
            }
            t.tolerance = 0.1
            RunLoop.main.add(t, forMode: .common)
            timer = t
            tick()
        } else if !(working && visible), timer != nil {
            timer?.invalidate()
            timer = nil
        }
    }

    private func tick() {
        for l in Core.progress() { byID[l.id]?.update(l) }
    }
}
