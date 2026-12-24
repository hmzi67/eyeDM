import Foundation
import Observation

/// A file somebody wants to download, until the user has decided.
@MainActor @Observable
final class FileOffer: Identifiable {
    let id: UInt64
    let url: String
    var name: String
    var dir: String
    /// The folder for its type.
    @ObservationIgnored let usualDir: String
    /// All of several go to one folder.
    var together = false
    var size: String
    var note = ""
    var asking = false
    var needsLogin = false
    /// There is a file with this name already.
    var exists = false
    var sending = false
    var picked = true
    var user = ""
    var password = ""
    /// The user chose a name or folder, so the server's answer must not replace it.
    @ObservationIgnored var edited = false

    init(_ f: Core.File) {
        (id, url, name, dir, size) = (f.token, f.url, f.name, f.dir, f.size ?? "")
        usualDir = f.dir
    }

    func probe() {
        asking = true
        note = ""
        let login = needsLogin && !user.isEmpty ? ["user": user, "password": password] : nil
        Core.run("probe", ["token": id, "login": login])
    }

    func add(_ start: String, existing: String) {
        sending = Core.run("add", [
            "token": id, "name": name, "dir": dir, "start": start, "existing": existing,
        ])
    }

    func answered(_ e: Core.Event) {
        asking = false
        note = e.note ?? ""
        needsLogin = e.auth ?? false
        guard e.ok == true else { return }
        size = e.size ?? ""
        if !edited {
            name = e.name ?? name
            dir = e.dir ?? dir
        }
    }

    func refused(_ e: Core.Event) {
        sending = false
        exists = e.exists ?? false
        note = e.note ?? ""
    }
}

@MainActor @Observable
final class VideoOffer: Identifiable {
    let id: UInt64
    let url: String
    var title: String
    var length = ""
    var name = ""
    var dir = ""
    var note = ""
    var choices: [Core.Choice] = []
    var choice = 0 {
        didSet { if choices.indices.contains(choice) { name = choices[choice].name } }
    }
    var asking = false
    var mayUpdate = false
    /// Being broadcast now.
    var live = false
    var exists = false
    var sending = false

    init(_ e: Core.Event) {
        (id, url, title) = (e.token ?? 0, e.url ?? "", e.title ?? "Video")
    }

    func probe() {
        asking = true
        (note, mayUpdate) = ("", false)
        Core.run("probe", ["token": id, "login": nil])
    }

    func add(_ start: String, existing: String) {
        sending = Core.run("add", [
            "token": id, "name": name, "dir": dir, "start": start, "existing": existing,
            "choice": choice,
        ])
    }

    func answered(_ e: Core.Event) {
        asking = false
        (note, mayUpdate) = (e.note ?? "", e.update ?? false)
        guard e.ok == true else { return }
        (title, length, dir) = (e.title ?? title, e.length ?? "", e.dir ?? "")
        live = e.live ?? false
        choices = e.choices ?? []
        choice = e.choice ?? 0
    }

    func refused(_ e: Core.Event) {
        (sending, exists, note) = (false, e.exists ?? false, e.note ?? "")
    }
}

/// The videos of a playlist or channel, of which the user picks.
@MainActor @Observable
final class ListOffer: Identifiable {
    struct Video: Identifiable {
        /// Its place in the list.
        let id: Int
        let title: String
        let length: String
    }

    enum Quality: Hashable {
        case best, upTo(Int), sound

        static let all: [Quality] = [.best, .upTo(1080), .upTo(720), .upTo(480), .upTo(360), .sound]

        var title: String {
            switch self {
            case .best: "Best"
            case .upTo(let h): "\(h)p"
            case .sound: "Sound only"
            }
        }
        var value: Any {
            switch self {
            case .best: "Best"
            case .upTo(let h): ["UpTo": h]
            case .sound: "SoundOnly"
            }
        }
    }

    let id: UInt64
    let url: String
    var title = ""
    var videos: [Video] = []
    var picked: Set<Int> = []
    var quality = Quality.upTo(1080)
    var dir = ""
    var note = ""
    /// There are more than are shown.
    var cut = false
    var asking = false
    var mayUpdate = false
    var sending = false

    init(_ e: Core.Event) { (id, url) = (e.token ?? 0, e.url ?? "") }

    func probe() {
        asking = true
        (note, mayUpdate) = ("", false)
        Core.run("probe", ["token": id, "login": nil])
    }

    func add(_ start: String) {
        note = ""
        sending = Core.run("addList", [
            "token": id, "picked": picked.sorted(), "quality": quality.value, "dir": dir, "start": start,
        ])
    }

    func answered(_ e: Core.Event) {
        asking = false
        (note, mayUpdate) = (e.note ?? "", e.update ?? false)
        guard e.ok == true else { return }
        (title, dir, cut) = (e.title ?? "", e.dir ?? "", e.cut ?? false)
        videos = (e.entries ?? []).enumerated().map { Video(id: $0, title: $1.title, length: $1.length ?? "") }
        picked = Set(videos.indices)
    }

    func refused(_ e: Core.Event) { (sending, note) = (false, e.note ?? "") }
}

/// The files of a torrent, of which the user picks.
@MainActor @Observable
final class TorrentOffer: Identifiable {
    struct Part: Identifiable {
        /// Its place in the torrent.
        let id: Int
        let part: Core.Part
    }

    let id: UInt64
    var name = ""
    var dir = ""
    private(set) var parts: [Part] = []
    var picked: Set<Int> = []
    var note = ""
    var asking = false
    var sending = false

    init(_ e: Core.Event) { id = e.token ?? 0 }

    /// Of those that are ticked.
    var size: String {
        let sum = parts.reduce(Int64(0)) { picked.contains($1.id) ? $0 + $1.part.bytes : $0 }
        return ByteCountFormatter.string(fromByteCount: sum, countStyle: .binary)
    }

    func probe() {
        asking = true
        note = ""
        Core.run("probe", ["token": id, "login": nil])
    }

    func add(_ start: String) {
        note = ""
        sending = Core.run("addTorrent", [
            "token": id, "picked": picked.sorted(), "name": name, "dir": dir, "start": start,
        ])
    }

    func answered(_ e: Core.Event) {
        asking = false
        note = e.note ?? ""
        guard e.ok == true else { return }
        (name, dir) = (e.name ?? "", e.dir ?? "")
        parts = (e.parts ?? []).enumerated().map { Part(id: $0, part: $1) }
        picked = Set(parts.indices)
    }

    func refused(_ e: Core.Event) { (sending, note) = (false, e.note ?? "") }
}

/// The links of a page. Those the user picks become files to ask about.
@MainActor @Observable
final class PageOffer: Identifiable {
    struct Link: Identifiable {
        /// Its place on the page.
        let id: Int
        let link: Core.Link
    }

    let id: UInt64
    let url: String
    var title = ""
    private(set) var links: [Link] = []
    private(set) var categories: [String] = []
    /// What the filters let through. Kept, because there can be thousands.
    private(set) var shown: [Link] = []
    var picked: Set<Int> = []
    var text = "" { didSet { sift() } }
    /// Empty for all.
    var category = "" { didSet { sift() } }
    var sameSite = false { didSet { sift() } }
    var note = ""
    var cut = false
    var asking = false
    var needsLogin = false
    var user = ""
    var password = ""

    init(_ e: Core.Event) { (id, url) = (e.token ?? 0, e.url ?? "") }

    func probe() {
        asking = true
        note = ""
        let login = needsLogin && !user.isEmpty ? ["user": user, "password": password] : nil
        Core.run("probe", ["token": id, "login": login])
    }

    func answered(_ e: Core.Event) {
        asking = false
        (note, needsLogin) = (e.note ?? "", e.auth ?? false)
        guard e.ok == true else { return }
        (title, cut) = (e.title ?? "", e.cut ?? false)
        links = (e.links ?? []).enumerated().map { Link(id: $0, link: $1) }
        categories = Set(links.map(\.link.category)).sorted()
        if links.isEmpty { note = "No links were found on this page." }
        sift()
    }

    func take() {
        if !Core.run("takeLinks", ["token": id, "picked": picked.sorted()]) {
            note = "That is too many at once. Select fewer links."
        }
    }

    private func sift() {
        let words = text.trimmingCharacters(in: .whitespaces)
        shown = links.filter { l in
            (category.isEmpty || l.link.category == category) && !(sameSite && l.link.elsewhere)
                && (words.isEmpty || [l.link.name, l.link.text, l.link.url].contains { $0.localizedStandardContains(words) })
        }
    }
}

/// A question of the engine about a download in the list.
struct Prompt: Identifiable {
    let id: UInt64
    let name: String
    let title: String
    let text: String
    let login: Bool

    func answer(restart: Bool, login: [String: Any]? = nil) {
        Core.run("answer", ["prompt": id, "restart": restart, "login": login])
    }
}

/// Everything the panel can ask. One at a time; the others wait.
@MainActor
enum Ask {
    case files([FileOffer])
    case video(VideoOffer)
    case list(ListOffer)
    case page(PageOffer)
    case torrent(TorrentOffer)
    case prompt(Prompt)
    case power(Countdown)

    /// Prompts have numbers of their own.
    var id: String {
        switch self {
        case .files(let f): "file \(f.first?.id ?? 0)"
        case .video(let v): "file \(v.id)"
        case .list(let l): "file \(l.id)"
        case .page(let p): "file \(p.id)"
        case .torrent(let t): "file \(t.id)"
        case .prompt(let p): "prompt \(p.id)"
        case .power: "power"
        }
    }
}
