import Foundation

/// Called by the engine from any of its threads, so it must not belong to the main actor.
private func wake() {
    DispatchQueue.main.async { MainActor.assumeIsolated { Model.shared.drain() } }
}

/// The engine, spoken to in JSON (crates/dm-mac).
enum Core {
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

    /// `t` says which one; the rest is there when it belongs to that.
    struct Event: Decodable, Sendable {
        var t: String
        var id, token, prompt: UInt64?
        var name, detail, badge, url, dir, size, note, title, text, length: String?
        var part: Double?
        var bytes: UInt64?
        var added: Int64?
        var complete, failed, working, canStop, canResume, lossy: Bool?
        var ok, auth, exists, update, login: Bool?
        var files: [File]?
        var choices: [Choice]?
        var choice, connections, limit, atOnce: Int?
    }
}
