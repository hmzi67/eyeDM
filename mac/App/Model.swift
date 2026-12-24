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

    @ObservationIgnored private var byID: [UInt64: Row] = [:]
    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored private var activity: NSObjectProtocol?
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
            options = Core.Options(
                connections: e.connections ?? 8, limit: e.limit, dir: e.dir ?? "", atOnce: e.atOnce ?? 1)
        case "offer":
            let files = (e.files ?? []).map(FileOffer.init)
            // Of many, only the addresses are looked at: hundreds of questions would not help.
            if files.count == 1 { files[0].probe() }
            asks.append(.files(files))
        case "video":
            let v = VideoOffer(e)
            v.probe()
            asks.append(.video(v))
        case "probed": file(e.token)?.answered(e)
        case "looked": video(e.token)?.answered(e)
        case "added": decided(e.token)
        case "refused":
            file(e.token)?.refused(e)
            video(e.token)?.refused(e)
        case "prompt":
            asks.append(.prompt(Prompt(
                id: e.prompt ?? 0, name: e.name ?? "", title: e.title ?? "", text: e.text ?? "",
                login: e.login ?? false)))
        case "withdrawn":
            asks.removeAll { if case .prompt(let p) = $0 { p.id == e.prompt } else { false } }
        case "open": openMain()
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

    private func decided(_ token: UInt64?) {
        asks = asks.compactMap {
            switch $0 {
            case .files(let f):
                let rest = f.filter { $0.id != token }
                return rest.isEmpty ? nil : .files(rest)
            case .video(let v): return v.id == token ? nil : $0
            case .prompt: return $0
            }
        }
    }

    // MARK: What the user does

    func dismiss(_ a: Ask) {
        switch a {
        case .files(let f): Core.run("dismiss", ["tokens": f.map(\.id)])
        case .video(let v): Core.run("dismiss", ["tokens": [v.id]])
        case .prompt(let p): p.answer(restart: false)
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

    func updateTool() {
        (updatingTool, toolNote) = (true, nil)
        Core.run("updateTool")
    }

    // MARK: Progress

    private func watch() {
        let working = rows.contains(where: \.working)
        if working, activity == nil {
            activity = ProcessInfo.processInfo.beginActivity(options: .userInitiated, reason: "Downloading")
        } else if !working, let a = activity {
            ProcessInfo.processInfo.endActivity(a)
            activity = nil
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
