import SwiftUI

struct SettingsView: View {
    private enum Page: String, CaseIterable { case general = "General", types = "File Types", sites = "Sites", proxy = "Proxy" }

    let model: Model
    @State private var page = Page.general
    @State private var category = "Compressed"

    var body: some View {
        if let o = model.options {
            VStack(spacing: 0) {
                Picker("Page", selection: $page) {
                    ForEach(Page.allCases, id: \.self) { Text($0.rawValue) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .padding([.horizontal, .top], 20)
                // A page begins anew when what it shows has changed.
                Group {
                    switch page {
                    case .general: OptionsForm(model: model, options: o).id(o.dir)
                    case .types:
                        if let t = o.types.first(where: { $0.category == category }) {
                            TypesForm(all: o.types.map(\.category), category: $category, type: t).id(t)
                        }
                    case .sites: SitesForm(sites: o.sites)
                    case .proxy: ProxyForm(o)
                    }
                }
                .formStyle(.grouped)
                .scrollContentBackground(.hidden)
                .scrollDisabled(true)
            }
            .frame(width: 480)
            .fixedSize(horizontal: false, vertical: true)
            .branded()
        }
    }
}

private struct OptionsForm: View {
    let model: Model
    @State var options: Core.Options
    @AppStorage(Theme.key) private var theme = Theme.dark

    var body: some View {
        Form {
            Section("Downloads") {
                FolderField(dir: $options.dir)
                ConnectionsPicker(title: "Connections for each file", count: $options.connections)
                Stepper("Of several, \(options.atOnce) at once", value: $options.atOnce, in: 1...16)
                Toggle("Limit the speed", isOn: $options.limit.isLimited)
                if options.limit != nil {
                    LabeledContent("KB per second") {
                        TextField("KB per second", value: $options.limit.kilobytes, format: .number)
                            .labelsHidden()
                    }
                }
            }
            Section("Appearance") {
                Picker("Theme", selection: $theme) {
                    ForEach(Theme.allCases, id: \.self) { Text($0.rawValue.capitalized) }
                }
                .onChange(of: theme) { Theme.apply() }
            }
            Section("Videos") {
                Text("Videos need yt-dlp, and most qualities also ffmpeg. They are looked for in EyeDM’s tools folder, in Homebrew’s, and in PATH.")
                    .foregroundStyle(.secondary)
                HStack {
                    Button("Open Tools Folder") { Self.openTools() }
                    Button("Update yt-dlp") { model.updateTool() }.disabled(model.updatingTool)
                }
                if model.updatingTool { ProgressView().controlSize(.small) }
                if let n = model.toolNote { Text(n) }
            }
            if let l = model.link {
                Section("Browser") { Text("The browser add-on cannot reach EyeDM: \(l)").foregroundStyle(.red) }
            }
        }
        .onChange(of: options) { save() }
    }

    private func save() {
        Core.run("options", [
            "connections": options.connections, "limit": options.limit, "dir": options.dir,
            "at_once": options.atOnce,
        ])
    }

    private static func openTools() {
        let dir = URL.applicationSupportDirectory.appending(path: "EyeDM/tools")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        NSWorkspace.shared.open(dir)
    }
}

private struct ConnectionsPicker: View {
    let title: String
    @Binding var count: Int

    var body: some View {
        Picker(title, selection: $count) {
            ForEach([1, 2, 4, 8, 16, 24, 32], id: \.self) { Text("\($0)") }
        }
    }
}

/// Which files belong to a category, and where they go.
private struct TypesForm: View {
    let all: [String]
    @Binding var category: String
    let type: Core.FileType
    @State private var extensions: String
    @State private var dir: String

    init(all: [String], category: Binding<String>, type: Core.FileType) {
        (self.all, _category, self.type) = (all, category, type)
        (_extensions, _dir) = (State(initialValue: type.extensions), State(initialValue: type.dir))
    }

    var body: some View {
        Form {
            Section {
                Picker("Category", selection: $category) { ForEach(all, id: \.self) { Text($0) } }
                LabeledContent("File types") {
                    TextField("File types", text: $extensions, axis: .vertical).lineLimit(3...8).labelsHidden()
                }
                FolderField(dir: $dir)
                HStack {
                    Spacer()
                    Button("Save") {
                        Core.run("types", ["category": category, "extensions": extensions, "dir": dir])
                    }
                    .disabled(extensions == type.extensions && dir == type.dir)
                }
            } footer: {
                Text("New downloads of these types are saved in this folder. All others go to the folder on the General page.")
                    .footnote()
            }
        }
    }
}

/// Fewer or more connections than usual for some sites.
private struct SitesForm: View {
    let sites: [Core.Site]
    @State private var pattern = ""
    @State private var connections = 4
    @State private var bad = false

    var body: some View {
        Form {
            Section {
                ForEach(sites, id: \.pattern) { s in
                    HStack {
                        ConnectionsPicker(title: s.pattern, count: Binding(get: { s.connections }, set: { n in
                            save(sites.map { $0 == s ? Core.Site(pattern: s.pattern, connections: n) : $0 })
                        }))
                        Button("Remove \(s.pattern)", systemImage: "minus.circle") { save(sites.filter { $0 != s }) }
                            .labelStyle(.iconOnly).buttonStyle(.borderless)
                    }
                }
                if sites.isEmpty { Text("No site has a limit of its own.").foregroundStyle(.secondary) }
            } header: {
                Text("Connections for each file, by site")
            }
            Section {
                LabeledContent("Site") {
                    TextField("Site", text: $pattern, prompt: Text(verbatim: "*.example.com")).labelsHidden()
                        .onChange(of: pattern) { bad = false }
                }
                ConnectionsPicker(title: "Connections", count: $connections)
                if bad { Text("Enter a site name, such as example.com.").foregroundStyle(.red) }
                HStack {
                    Spacer()
                    Button("Add") {
                        bad = !save(sites + [Core.Site(pattern: pattern, connections: connections)])
                        if !bad { pattern = "" }
                    }
                    .disabled(pattern.allSatisfy(\.isWhitespace))
                }
            } footer: {
                Text("A star stands for anything: *.example.com is every part of example.com.").footnote()
            }
        }
    }

    @discardableResult
    private func save(_ all: [Core.Site]) -> Bool {
        Core.run("sites", ["sites": all.map { ["pattern": $0.pattern, "connections": $0.connections] as [String: Any] }])
    }
}

private struct ProxyForm: View {
    private let known: String
    @State private var on: Bool
    @State private var host: String
    @State private var port: Int
    @State private var login: Bool
    @State private var user: String
    @State private var password = ""
    @State private var note = ""
    @State private var bad = false

    init(_ o: Core.Options) {
        known = o.proxyUser
        _on = State(initialValue: o.proxy != nil)
        _host = State(initialValue: o.proxy?.host ?? "")
        _port = State(initialValue: o.proxy?.port ?? 8080)
        _login = State(initialValue: !o.proxyUser.isEmpty)
        _user = State(initialValue: o.proxyUser)
    }

    var body: some View {
        Form {
            Section {
                Toggle("Use an HTTP proxy", isOn: $on)
                Group {
                    LabeledContent("Address") {
                        TextField("Address", text: $host, prompt: Text(verbatim: "proxy.example.com")).labelsHidden()
                    }
                    LabeledContent("Port") {
                        TextField("Port", value: $port, format: .number.grouping(.never)).labelsHidden()
                    }
                    Toggle("The proxy needs a login", isOn: $login)
                    if login {
                        LabeledContent("User name") { TextField("User name", text: $user).labelsHidden() }
                        LabeledContent("Password") { SecureField("Password", text: $password).labelsHidden() }
                    }
                }
                .disabled(!on)
                HStack {
                    Text(note).foregroundStyle(bad ? AnyShapeStyle(.red) : AnyShapeStyle(.secondary))
                    Spacer()
                    Button("Save", action: save)
                }
            } footer: {
                Text("Downloads from ftp addresses do not use the proxy."
                    + (login && !known.isEmpty ? " A password is saved. Leave the box empty to keep it." : ""))
                    .footnote()
            }
        }
    }

    private func save() {
        let name = login ? user.trimmingCharacters(in: .whitespaces) : ""
        let problem: String? =
            if !on { nil } else if host.isEmpty { "Enter the address of the proxy." }
            else if !(1...65535).contains(port) { "Enter a port from 1 to 65535." }
            else if login, name.isEmpty { "Enter the user name for the proxy." }
            else if login, name != known, password.isEmpty { "Enter the password for the proxy." }
            else { nil }
        let sent = problem == nil && Core.run("proxy", [
            "host": on ? host : nil, "port": on ? port : 0, "user": name, "password": login ? password : "",
        ])
        bad = !sent
        if sent { password = "" }
        note = problem ?? (sent ? "Saved." : "This address or login cannot be used.")
    }
}

extension View {
    /// Below a section. A form would set it to the right.
    func footnote() -> some View {
        foregroundStyle(.secondary).multilineTextAlignment(.leading).frame(maxWidth: .infinity, alignment: .leading)
    }
}

extension Int? {
    fileprivate var isLimited: Bool {
        get { self != nil }
        set { self = newValue ? self ?? 1024 * 1024 : nil }
    }
    fileprivate var kilobytes: Int {
        get { (self ?? 0) / 1024 }
        set { self = Swift.min(Swift.max(newValue, 1), 1 << 30) * 1024 }
    }
}
