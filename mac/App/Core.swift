import Foundation

/// Called by the engine from any of its threads, so it must not belong to the main actor.
private func wake() {
    DispatchQueue.main.async { MainActor.assumeIsolated { Model.shared.drain() } }
}

/// The engine, spoken to in JSON (crates/dm-mac).
enum Core {
    /// The browser's add-on, which the engine puts there.
    static let addOn = URL.applicationSupportDirectory.appending(path: "EyeDM/extension")

    static func start(dataDir: String?) -> State? { decode(tp_start(dataDir, wake)) }
    static func drain() -> [Event] { decode(tp_drain()) ?? [] }
    static func progress() -> [Look] { decode(tp_progress()) ?? [] }

    @discardableResult
    static func run(_ name: String, _ values: [String: Any?] = [:]) -> Bool {
        var all = values.mapValues { $0 ?? NSNull() }
        all["c"] = name
        guard let json = try? JSONSerialization.data(withJSONObject: all) else { return false }
        return tp_do(String(decoding: json, as: UTF8.self))
    }

    private static func decode<T: Decodable>(_ p: UnsafeMutablePointer<CChar>?) -> T? {
        guard let p else { return nil }
        defer { tp_free(p) }
        let bytes = Data(bytesNoCopy: p, count: strlen(p), deallocator: .none)
        do {
            return try JSONDecoder().decode(T.self, from: bytes)
        } catch {
            assertionFailure("\(error)")
            return nil
        }
    }

    struct State: Decodable, Sendable {
        var error: String?
        /// Another copy runs with the same data, and was told to show itself.
        var elsewhere: Bool?
        var rows: [Event]?
        var options: Options?
        /// Why the browser cannot reach us, if so.
        var link: String?
    }

    /// The part of a row that moves while it runs.
    struct Look: Decodable, Sendable {
        var id: UInt64
        var name: String
        var detail: String
        var badge: String
        var part: Double?
        /// Start, end, how far it has come (parts of the whole), and 1 if it is being received.
        var chunks: [[Double]]?
    }

    struct Options: Decodable, Equatable, Sendable {
        var connections: Int
        var limit: Int?
        var dir: String
        var atOnce: Int
        var sites: [Site]
        var proxy: Proxy?
        var proxyUser: String
        var types: [FileType]
        var schedule: Schedule
        var scheduleAtOnce: Int
        var scheduleRuns: Bool
    }

    struct Site: Decodable, Equatable, Sendable {
        var pattern: String
        var connections: Int
    }

    struct Proxy: Decodable, Hashable, Sendable {
        var host: String
        var port: Int
    }

    struct FileType: Decodable, Hashable, Sendable {
        var category: String
        var extensions: String
        var dir: String
    }

    /// Times are minutes of the day. Monday is the lowest bit of `days`.
    struct Schedule: Decodable, Equatable, Sendable {
        var enabled: Bool
        var start: Int?
        var stop: Int?
        var days: Int
        /// Year, month and day, instead of `days`.
        var once: [Int]?

        enum CodingKeys: String, CodingKey {
            case enabled, start = "start_min", stop = "stop_min", days, once = "once_date"
        }
    }

    struct File: Decodable, Sendable {
        var token: UInt64
        var url: String
        var name: String
        var dir: String
        var size: String?
    }

    struct Choice: Decodable, Hashable, Sendable {
        var label: String
        var name: String
        var size: String?
    }

    /// A video of a list.
    struct Entry: Decodable, Sendable {
        var title: String
        var length: String?
    }

    /// A link of a page.
    struct Link: Decodable, Sendable {
        var name, text, url, category: String
        /// Leads to another site.
        var elsewhere: Bool
    }

    /// A file of a torrent.
    struct Part: Decodable, Sendable {
        var path, size: String
        var bytes: Int64
    }

    /// `t` says which one; the rest is there when it belongs to that.
    struct Event: Decodable, Sendable {
        var t: String
        var id, token, prompt: UInt64?
        var name, detail, badge, url, dir, size, note, title, text, length, page: String?
        var part: Double?
        var bytes: UInt64?
        var added: Int64?
        var complete, failed, working, canStop, canResume, canRefresh, scheduled, lossy: Bool?
        var ok, auth, exists, update, login, cut, live, recording, torrent: Bool?
        var entries: [Entry]?
        var links: [Link]?
        var parts: [Part]?
        var files: [File]?
        var choices: [Choice]?
        var choice: Int?
        var options: Options?
    }
}
