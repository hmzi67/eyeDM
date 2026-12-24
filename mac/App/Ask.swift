import Foundation
import Observation

/// A file somebody wants to download, until the user has decided.
@MainActor @Observable
final class FileOffer: Identifiable {
    let id: UInt64
    let url: String
    var name: String
    var dir: String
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
        choices = e.choices ?? []
        choice = e.choice ?? 0
    }

    func refused(_ e: Core.Event) {
        (sending, exists, note) = (false, e.exists ?? false, e.note ?? "")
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
    case prompt(Prompt)
    case power(Countdown)

    /// Prompts have numbers of their own.
    var id: String {
        switch self {
        case .files(let f): "file \(f.first?.id ?? 0)"
        case .video(let v): "file \(v.id)"
        case .prompt(let p): "prompt \(p.id)"
        case .power: "power"
        }
    }
}
