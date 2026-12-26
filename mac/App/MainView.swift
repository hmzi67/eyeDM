import SwiftUI
import UniformTypeIdentifiers

struct MainView: View {
    enum Scope: String, CaseIterable { case all = "All", unfinished = "Unfinished", finished = "Finished" }

    @Bindable var model: Model
    @State private var scope = Scope.all
    @State private var search = ""
    @State private var selected: Set<UInt64> = []
    @State private var stopping: [Row] = []
    @State private var removing: [Row] = []

    private var shown: [Row] {
        if scope == .all, search.isEmpty { return model.rows }
        return model.rows.filter { r in
            (scope == .all || r.complete == (scope == .finished))
                && (search.isEmpty || r.name.localizedStandardContains(search))
        }
    }
    /// Not what a filter hides at the moment.
    private var picked: [Row] { shown.filter { selected.contains($0.id) } }

    var body: some View {
        ScrollViewReader { list in
            List(shown, selection: $selected) { RowView(row: $0) }
                // One that is added above the others would stay behind the toolbar.
                .onChange(of: shown.first?.id) { _, id in list.scrollTo(id, anchor: .top) }
        }
            .scrollContentBackground(.hidden)
            .contextMenu(forSelectionType: UInt64.self) { ids in
                menu(rows(ids))
            } primaryAction: { ids in
                for r in rows(ids) { open(r) }
            }
            .onDeleteCommand { removing = picked }
            .overlay { empty }
            .searchable(text: $search, prompt: "Name")
            .toolbar { tools }
            .sheet(item: $model.sheet) { s in
                switch s {
                case .add: AddView(model: model)
                case .schedule:
                    if let o = model.options {
                        ScheduleView(schedule: o.schedule, atOnce: o.scheduleAtOnce, runs: o.scheduleRuns)
                    }
                case .connect: ConnectView()
                case .renew(let r): RenewView(model: model, row: r)
                }
            }
            .confirmationDialog(
                "Stop and lose what was received?", isPresented: $stopping.isNotEmpty, presenting: stopping
            ) { rows in
                Button("Stop", role: .destructive) { stop(rows) }
            } message: { rows in
                Text("The server cannot continue later:\n" + names(rows.filter(\.lossy)))
            }
            .confirmationDialog(
                removing.count == 1 ? "Remove “\(removing[0].name)”?" : "Remove \(removing.count) downloads?",
                isPresented: $removing.isNotEmpty, presenting: removing
            ) { rows in
                Button("Remove from List") { remove(rows, files: false) }
                if rows.contains(where: \.complete) {
                    Button("Delete File Too", role: .destructive) { remove(rows, files: true) }
                }
            } message: { rows in
                Text((rows.contains(where: \.recording)
                    ? "A running recording ends and is deleted. To keep it, finish it first. " : "")
                    + (rows.contains(where: \.complete)
                    ? "Files that are deleted do not go to the Trash. Unfinished parts are always deleted."
                    : "The part already received is deleted."))
            }
            .alert("That did not work", isPresented: $model.problem.isPresent, presenting: model.problem) { _ in
            } message: { Text($0) }
            .frame(minWidth: 520, minHeight: 300)
            .branded()
    }

    @ViewBuilder private var empty: some View {
        if !model.loaded {
            VStack(spacing: 6) {
                Eye(width: 200)
                Text("Opening your list…").foregroundStyle(.secondary)
            }
        } else if model.rows.isEmpty {
            VStack(spacing: 10) {
                Eye(width: 230)
                Wordmark()
                Text("No downloads yet").font(.title3.weight(.semibold))
                Text("Click a download in your browser, or add an address.").foregroundStyle(.secondary)
                Button("Add Download…") { model.sheet = .add }
                    .buttonStyle(SweepButton())
                    .padding(.top, 6)
            }
            .padding()
        } else if shown.isEmpty {
            ContentUnavailableView("Nothing here", systemImage: "line.3.horizontal.decrease.circle")
        }
    }

    @ToolbarContentBuilder private var tools: some ToolbarContent {
        ToolbarItem(placement: .navigation) {
            Eye(width: 40, moving: model.rows.contains(where: \.working))
        }
        ToolbarItem(placement: .navigation) {
            Picker("Show", selection: $scope) {
                ForEach(Scope.allCases, id: \.self) { Text($0.rawValue) }
            }
            .pickerStyle(.segmented)
        }
        ToolbarItemGroup {
            let rows = picked
            Button("Add Download", systemImage: "plus") { model.sheet = .add }
                .disabled(!model.loaded)
                .help("Add a download")
            Button("Resume", systemImage: "play.fill") { resume(rows) }
                .disabled(!rows.contains(where: \.canResume))
                .help("Resume")
            Button(stopTitle(rows), systemImage: rows.contains { $0.live && $0.canStop } ? "stop.fill" : "pause.fill") {
                askToStop(rows)
            }
                .disabled(!rows.contains(where: \.canStop))
                .help(stopTitle(rows))
            Button("Remove", systemImage: "trash") { removing = rows }
                .disabled(rows.isEmpty)
                .help("Remove")
            let waits = model.shutsDown || model.options?.schedule.enabled == true
            Menu {
                Button("Schedule…") { model.sheet = .schedule }
                Toggle("Shut Down Mac When Finished", isOn: Binding(
                    get: { model.shutsDown }, set: { model.shutDownWhenDone($0) }))
            } label: {
                Image(systemName: waits ? "clock.badge.checkmark" : "clock")
                    .accessibilityLabel("Schedule and shutting down")
            }
            .disabled(!model.loaded)
            .help("Schedule, and what happens when everything is finished")
        }
    }

    @ViewBuilder private func menu(_ rows: [Row]) -> some View {
        if !rows.isEmpty {
            if rows.allSatisfy(\.complete) {
                Button("Open") { for r in rows { open(r) } }
                Button("Show in Finder") {
                    NSWorkspace.shared.activateFileViewerSelecting(rows.map(\.file))
                }
                Divider()
            }
            Button("Resume") { resume(rows) }.disabled(!rows.contains(where: \.canResume))
            Button(stopTitle(rows)) { askToStop(rows) }.disabled(!rows.contains(where: \.canStop))
            Button("Download Again from the Beginning") {
                Core.run("restart", ["ids": rows.filter { $0.failed || $0.canResume }.map(\.id)])
            }
            .disabled(!rows.contains { $0.failed || $0.canResume })
            if rows.count == 1, rows[0].canRefresh {
                Button("Get a New Link…") { model.sheet = .renew(rows[0]) }
            }
            if rows.allSatisfy(\.scheduled) {
                Button("Remove from Schedule") { Core.run("enqueue", ["ids": rows.map(\.id), "on": false]) }
            } else {
                Button("Add to Schedule") { schedule(rows) }.disabled(!rows.contains(where: \.canResume))
            }
            Divider()
            Button(rows.count == 1 ? "Copy Address" : "Copy Addresses") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(rows.map(\.url).joined(separator: "\n"), forType: .string)
            }
            Button("Remove…") { removing = rows }
        }
    }

    private func rows(_ ids: Set<UInt64>) -> [Row] { shown.filter { ids.contains($0.id) } }

    private func names(_ rows: [Row]) -> String {
        let few = rows.prefix(8).map(\.name).joined(separator: "\n")
        return rows.count > 8 ? few + "\n…and \(rows.count - 8) more" : few
    }

    private func open(_ r: Row) {
        if r.complete {
            if !NSWorkspace.shared.open(r.file) { model.problem = "“\(r.name)” could not be opened. Was it moved or deleted?" }
        } else if r.canResume {
            resume([r])
        }
    }

    private func resume(_ rows: [Row]) {
        Core.run("resume", ["ids": rows.filter(\.canResume).map(\.id)])
    }

    private func schedule(_ rows: [Row]) {
        Core.run("enqueue", ["ids": rows.filter(\.canResume).map(\.id), "on": true])
        // Without one they would wait forever.
        if model.options?.schedule.enabled != true { model.sheet = .schedule }
    }

    /// For a recording it is the end, and no pause.
    private func stopTitle(_ rows: [Row]) -> String {
        let recordings = rows.count(where: \.recording)
        if recordings == 0 { return "Stop" }
        if rows.contains(where: { $0.canStop && !$0.recording }) { return "Stop, and Finish Recordings" }
        return recordings == 1 ? "Finish Recording" : "Finish Recordings"
    }

    private func askToStop(_ rows: [Row]) {
        if rows.contains(where: \.lossy) { stopping = rows } else { stop(rows) }
    }

    private func stop(_ rows: [Row]) {
        Core.run("stop", ["ids": rows.filter(\.canStop).map(\.id)])
    }

    private func remove(_ rows: [Row], files: Bool) {
        Core.run("delete", ["ids": rows.map(\.id), "files": files])
        selected.subtract(rows.map(\.id))
    }
}

extension Array {
    /// For dialogs about some rows; clearing it closes them.
    fileprivate var isNotEmpty: Bool {
        get { !isEmpty }
        set { if !newValue { self = [] } }
    }
}

extension Optional {
    fileprivate var isPresent: Bool {
        get { self != nil }
        set { if !newValue { self = nil } }
    }
}

private struct RowView: View {
    let row: Row
    @Environment(\.backgroundProminence) private var prominence

    private var tone: AnyShapeStyle {
        // On the colour of a selected row only white can be read.
        if prominence == .increased { return AnyShapeStyle(.primary) }
        if row.failed { return AnyShapeStyle(.red) }
        return row.working || row.complete ? AnyShapeStyle(Brand.mark) : AnyShapeStyle(.secondary)
    }

    var body: some View {
        HStack(spacing: 10) {
            Image(nsImage: Icons.of(row.name, torrent: row.torrent))
                .resizable()
                .frame(width: 36, height: 36)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                HStack {
                    Text(row.name).fontWeight(.medium).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    Text(row.badge)
                        .monospacedDigit()
                        .foregroundStyle(tone)
                }
                if let part = row.part {
                    ProgressView(value: part).progressViewStyle(SweepBar(chunks: row.chunks))
                }
                Text(row.detail)
                    .font(.callout)
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .help(row.detail)
            }
        }
        .padding(.vertical, 6)
        .accessibilityElement(children: .combine)
    }
}

/// Of file types; asking the system each time a row is drawn is slow.
@MainActor
enum Icons {
    private static var known: [String: NSImage] = [:]

    static func of(_ name: String, torrent: Bool = false) -> NSImage {
        // Most torrents are folders, and a folder's name has no real ending.
        if torrent, UTType(filenameExtension: (name as NSString).pathExtension)?.isDeclared != true {
            return NSWorkspace.shared.icon(for: .folder)
        }
        let ext = (name as NSString).pathExtension.lowercased()
        if let i = known[ext] { return i }
        let i = NSWorkspace.shared.icon(for: UTType(filenameExtension: ext) ?? .data)
        known[ext] = i
        return i
    }
}
