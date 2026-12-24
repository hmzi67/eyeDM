import SwiftUI

/// The panel's content: the first question of those waiting.
struct AskView: View {
    let model: Model

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let a = model.asks.first {
                switch a {
                case .files(let f) where f.count == 1:
                    FileView(offer: f[0]) { model.dismiss(a) }.id(a.id)
                case .files(let f): FilesView(files: f, model: model) { model.dismiss(a) }
                case .video(let v): VideoView(offer: v, model: model) { model.dismiss(a) }.id(a.id)
                case .list(let l): ListOfferView(offer: l, model: model) { model.dismiss(a) }
                    // Not before its turn: a page can have many lists, and each starts yt-dlp.
                    .onAppear { if l.videos.isEmpty, l.note.isEmpty, !l.asking { l.probe() } }
                    // Outside, so that it also appears when it follows another list.
                    .id(a.id)
                case .page(let p): PageView(offer: p) { model.dismiss(a) }.id(a.id)
                case .torrent(let t): TorrentView(offer: t) { model.dismiss(a) }.id(a.id)
                case .power(let c): PowerView(countdown: c, model: model)
                case .prompt(let p): PromptView(prompt: p, model: model) { model.close(a) }.id(a.id)
                }
                if model.asks.count > 1 {
                    Text("\(model.asks.count - 1) more waiting").font(.callout).foregroundStyle(.secondary)
                }
            }
        }
        .padding(20)
        .frame(width: 480)
        .fixedSize(horizontal: false, vertical: true)
        .branded()
    }
}

/// Where something is saved.
private struct Target: View {
    @Binding var name: String
    @Binding var dir: String
    var edited: () -> Void = {}

    var body: some View {
        LabeledContent("Save as") {
            TextField("Save as", text: Binding(get: { name }, set: { name = $0; edited() })).labelsHidden()
        }
        FolderField(dir: $dir, edited: edited)
    }
}

struct FolderField: View {
    @Binding var dir: String
    var edited: () -> Void = {}

    var body: some View {
        LabeledContent("Folder") {
            HStack {
                Text((dir as NSString).abbreviatingWithTildeInPath)
                    .lineLimit(1).truncationMode(.middle).help(dir)
                Spacer()
                Button("Choose…", action: choose)
            }
        }
    }

    private func choose() {
        let p = NSOpenPanel()
        (p.canChooseDirectories, p.canChooseFiles, p.canCreateDirectories) = (true, false, true)
        p.directoryURL = URL(filePath: dir)
        // The panel that asks floats, and would cover this one.
        p.level = .modalPanel
        if p.runModal() == .OK, let u = p.url {
            dir = u.path(percentEncoded: false)
            if dir.count > 1, dir.hasSuffix("/") { dir.removeLast() }
            edited()
        }
    }
}

/// Cancel, later and now; or what to do about a file in the way.
private struct Decide: View {
    let exists: Bool
    let ready: Bool
    var verb = "Download"
    let cancel: () -> Void
    let add: (_ start: String, _ existing: String) -> Void

    @State private var start = "now"
    private var scheduled: Bool { Model.shared.options?.schedule.enabled == true }

    var body: some View {
        HStack {
            if exists {
                Button("Replace", role: .destructive) { add(start, "replace") }
                Spacer()
                Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.cancelAction)
                Button("Keep Both") { add(start, "keep") }.keyboardShortcut(.defaultAction).buttonStyle(SweepButton())
            } else {
                Button("\(verb) Later") { go("later") }
                if scheduled { Button("On Schedule") { go("schedule") } }
                Spacer()
                Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.cancelAction)
                Button(verb) { go("now") }.keyboardShortcut(.defaultAction).buttonStyle(SweepButton())
            }
        }
        .disabled(!ready)
    }

    private func go(_ s: String) {
        start = s
        add(s, "ask")
    }
}

private struct Note: View {
    let text: String
    let busy: String?

    var body: some View {
        if let busy {
            HStack(spacing: 10) {
                Eye(width: 72)
                Text(busy).foregroundStyle(.secondary)
            }
        } else if !text.isEmpty {
            Text(text).fixedSize(horizontal: false, vertical: true)
        }
    }
}

private struct FileView: View {
    @Bindable var offer: FileOffer
    let cancel: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Image(nsImage: Icons.of(offer.name)).resizable().frame(width: 40, height: 40)
                .accessibilityHidden(true)
            VStack(alignment: .leading) {
                Text(offer.name).font(.headline).lineLimit(2).truncationMode(.middle)
                Text(offer.size.isEmpty ? " " : offer.size).foregroundStyle(.secondary)
            }
        }
        // Who sends it matters more than the end of a long address.
        Text(offer.url).font(.callout).foregroundStyle(.secondary).lineLimit(1).truncationMode(.tail)
            .textSelection(.enabled).help(offer.url)
        Target(name: $offer.name, dir: $offer.dir) {
            offer.edited = true
            offer.exists = false
        }
        Note(text: offer.note, busy: offer.asking ? "Asking the server about the file…" : nil)
        if offer.needsLogin {
            LoginFields(user: $offer.user, password: $offer.password)
            Button("Log In") { offer.probe() }.disabled(offer.user.isEmpty)
        }
        Decide(exists: offer.exists, ready: !offer.sending && !offer.name.isEmpty, cancel: cancel) {
            offer.add($0, existing: $1)
        }
    }
}

private struct LoginFields: View {
    @Binding var user: String
    @Binding var password: String

    var body: some View {
        LabeledContent("User name") { TextField("User name", text: $user).labelsHidden() }
        LabeledContent("Password") { SecureField("Password", text: $password).labelsHidden() }
    }
}

private struct FilesView: View {
    let files: [FileOffer]
    let model: Model
    let cancel: () -> Void

    /// Kept with the files, as this view goes on to the next question.
    private var together: Binding<Bool> {
        Binding(get: { files.first?.together ?? false }, set: { on in
            let dir = model.options?.dir ?? ""
            for f in files { (f.together, f.dir) = (on, on ? dir : f.usualDir) }
        })
    }

    var body: some View {
        let count = files.count(where: \.picked)
        Text("\(files.count) downloads").font(.headline)
        List(files) { FileLine(offer: $0) }.well().frame(height: 260)
        Picker("Save in", selection: together) {
            Text("The folder of each file type").tag(false)
            Text("One folder").tag(true)
        }
        if together.wrappedValue {
            FolderField(dir: Binding(get: { files.first?.dir ?? "" }, set: { d in for f in files { f.dir = d } }))
        }
        HStack {
            Button(count == files.count ? "Select None" : "Select All") {
                let on = count != files.count
                for f in files { f.picked = on }
            }
            Spacer()
            Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.cancelAction)
            Button("Download Later") { model.add(files, start: "later") }.disabled(count == 0)
            if model.options?.schedule.enabled == true {
                Button("On Schedule") { model.add(files, start: "schedule") }.disabled(count == 0)
            }
            Button("Download \(count)") { model.add(files, start: "queue") }
                .keyboardShortcut(.defaultAction).buttonStyle(SweepButton()).disabled(count == 0)
        }
    }
}

private struct FileLine: View {
    @Bindable var offer: FileOffer

    var body: some View {
        Toggle(isOn: $offer.picked) {
            VStack(alignment: .leading) {
                Text(offer.name).lineLimit(1).truncationMode(.middle)
                Text(offer.note.isEmpty ? offer.url : offer.note)
                    .font(.callout).lineLimit(1).truncationMode(.tail)
                    .foregroundStyle(offer.note.isEmpty ? AnyShapeStyle(.secondary) : AnyShapeStyle(.red))
            }
        }
    }
}

private struct VideoView: View {
    @Bindable var offer: VideoOffer
    let model: Model
    let cancel: () -> Void

    var body: some View {
        VStack(alignment: .leading) {
            Text(offer.title).font(.headline).lineLimit(2)
            if !offer.length.isEmpty { Text(offer.length).foregroundStyle(.secondary) }
        }
        Text(offer.url).font(.callout).foregroundStyle(.secondary).lineLimit(1).help(offer.url)
        if !offer.choices.isEmpty {
            Picker("Quality", selection: $offer.choice) {
                ForEach(offer.choices.indices, id: \.self) { i in
                    let c = offer.choices[i]
                    Text(c.size.map { "\(c.label), \($0)" } ?? c.label)
                }
            }
            Target(name: $offer.name, dir: $offer.dir) { offer.exists = false }
        }
        if offer.live {
            Text("This is a live broadcast. It is recorded from now on, until it ends or you finish the recording. There is no pause, and the size is not known.")
                .fixedSize(horizontal: false, vertical: true)
        }
        ToolNote(
            model: model, note: offer.note, mayUpdate: offer.mayUpdate,
            busy: offer.asking ? "Looking for qualities…" : nil,
            again: offer.choices.isEmpty ? { offer.probe() } : nil)
        Text("Only download videos that you may save.").font(.callout).foregroundStyle(.secondary)
        if offer.choices.isEmpty {
            HStack {
                Spacer()
                Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.cancelAction)
            }
        } else {
            Decide(
                exists: offer.exists, ready: !offer.sending && !offer.name.isEmpty,
                verb: offer.live ? "Record" : "Download", cancel: cancel
            ) {
                offer.add($0, existing: $1)
            }
        }
    }
}

/// What yt-dlp is doing or could not do, and what may help.
private struct ToolNote: View {
    let model: Model
    let note: String
    let mayUpdate: Bool
    let busy: String?
    /// Nil when there is an answer.
    let again: (() -> Void)?

    var body: some View {
        Note(
            text: mayUpdate ? model.toolNote ?? note : note,
            busy: mayUpdate && model.updatingTool ? "Updating yt-dlp…" : busy)
        if let again, busy == nil {
            HStack {
                if mayUpdate { Button("Update yt-dlp") { model.updateTool() } }
                Button("Try Again") {
                    model.toolNote = nil
                    again()
                }
            }
            .disabled(model.updatingTool)
        }
    }
}

/// Ticks all that are shown, or none of them, and says how many are ticked.
private struct PickBar: View {
    let shown: [Int]
    @Binding var picked: Set<Int>

    var body: some View {
        let all = !shown.isEmpty && shown.allSatisfy(picked.contains)
        let hidden = picked.count - shown.count(where: picked.contains)
        HStack {
            Button(all ? "Select None" : "Select All") {
                if all { picked.subtract(shown) } else { picked.formUnion(shown) }
            }
            .disabled(shown.isEmpty)
            Spacer()
            Text(hidden > 0 ? "\(picked.count) selected, \(hidden) of them not shown" : "\(picked.count) selected")
                .foregroundStyle(.secondary).monospacedDigit()
        }
    }
}

extension Set<Int> {
    /// For a check box.
    fileprivate subscript(has i: Int) -> Bool {
        get { contains(i) }
        set { if newValue { insert(i) } else { remove(i) } }
    }
}

private struct ListOfferView: View {
    @Bindable var offer: ListOffer
    let model: Model
    let cancel: () -> Void

    var body: some View {
        Text(verbatim: offer.title.isEmpty ? "Videos of a list" : offer.title).font(.headline).lineLimit(2)
        Text(verbatim: offer.url).font(.callout).foregroundStyle(.secondary).lineLimit(1).help(offer.url)
        if !offer.videos.isEmpty {
            List(offer.videos) { VideoLine(offer: offer, video: $0) }.accessibilityLabel("Videos").well().frame(height: 240)
            PickBar(shown: offer.videos.map(\.id), picked: $offer.picked)
            if offer.cut { Text("This list is longer. Only the first \(offer.videos.count) videos are shown.") }
            Picker("Quality", selection: $offer.quality) {
                ForEach(ListOffer.Quality.all, id: \.self) { Text($0.title) }
            }
            FolderField(dir: $offer.dir)
        }
        ToolNote(
            model: model, note: offer.note, mayUpdate: offer.mayUpdate,
            busy: offer.asking ? "Reading the list…" : offer.sending ? "Adding the videos…" : nil,
            again: offer.videos.isEmpty ? { offer.probe() } : nil)
        Text("Only download videos that you may save.").font(.callout).foregroundStyle(.secondary)
        if offer.videos.isEmpty {
            HStack {
                Spacer()
                Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.cancelAction)
            }
        } else {
            Decide(exists: false, ready: !offer.sending && !offer.picked.isEmpty, cancel: cancel) { start, _ in
                offer.add(start)
            }
        }
    }
}

private struct VideoLine: View {
    @Bindable var offer: ListOffer
    let video: ListOffer.Video

    var body: some View {
        Toggle(isOn: $offer.picked[has: video.id]) {
            HStack {
                Text(verbatim: video.title).lineLimit(1).truncationMode(.tail).help(video.title)
                Spacer()
                Text(verbatim: video.length).font(.callout).foregroundStyle(.secondary).monospacedDigit()
            }
        }
    }
}

private struct TorrentView: View {
    @Bindable var offer: TorrentOffer
    let cancel: () -> Void

    var body: some View {
        Text(verbatim: offer.name.isEmpty ? "Torrent" : offer.name).font(.headline).lineLimit(2)
        if !offer.parts.isEmpty {
            List(offer.parts) { p in
                Toggle(isOn: $offer.picked[has: p.id]) {
                    HStack {
                        Text(verbatim: p.part.path).lineLimit(1).truncationMode(.middle).help(p.part.path)
                        Spacer()
                        Text(verbatim: p.part.size).font(.callout).foregroundStyle(.secondary).monospacedDigit().fixedSize()
                    }
                }
            }
            .accessibilityLabel("Files").well().frame(height: offer.parts.count > 4 ? 220 : 110)
            PickBar(shown: offer.parts.map(\.id), picked: $offer.picked)
            Text("Size: \(offer.size)").foregroundStyle(.secondary)
            Target(name: $offer.name, dir: $offer.dir)
        }
        Note(text: offer.note, busy: offer.asking ? "Looking for others who have it. This can take a while…" : nil)
        Text("While a torrent downloads, parts of it are also sent to others, and they can see your IP address. A proxy does not hide it. Only download what you may share.")
            .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        if offer.parts.isEmpty {
            HStack {
                if !offer.asking { Button("Try Again") { offer.probe() } }
                Spacer()
                Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.cancelAction)
            }
        } else {
            Decide(
                exists: false, ready: !offer.sending && !offer.picked.isEmpty && !offer.name.isEmpty, cancel: cancel
            ) { start, _ in
                offer.add(start)
            }
        }
    }
}

private struct PageView: View {
    @Bindable var offer: PageOffer
    let cancel: () -> Void

    var body: some View {
        Text(verbatim: offer.title.isEmpty ? "Links on a page" : offer.title).font(.headline).lineLimit(2)
        Text(verbatim: offer.url).font(.callout).foregroundStyle(.secondary).lineLimit(1).help(offer.url)
        if !offer.links.isEmpty {
            HStack {
                TextField("Filter", text: $offer.text, prompt: Text("Name, text or address"))
                Picker("Type", selection: $offer.category) {
                    Text("All types").tag("")
                    ForEach(offer.categories, id: \.self) { Text($0) }
                }
                .labelsHidden().fixedSize()
            }
            Toggle("Only links to this site", isOn: $offer.sameSite)
            List(offer.shown) { LinkLine(offer: offer, id: $0.id, link: $0.link) }.accessibilityLabel("Links").well().frame(height: 260)
                .overlay {
                    if offer.shown.isEmpty { Text("No link fits the filter.").foregroundStyle(.secondary) }
                }
            PickBar(shown: offer.shown.map(\.id), picked: $offer.picked)
            if offer.cut { Text("This page is very long. Only its first \(offer.links.count) links are shown.") }
        }
        Note(text: offer.note, busy: offer.asking ? "Reading the page…" : nil)
        if offer.needsLogin {
            LoginFields(user: $offer.user, password: $offer.password)
        }
        HStack {
            if offer.links.isEmpty, !offer.asking, !offer.needsLogin { Button("Try Again") { offer.probe() } }
            Spacer()
            Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.cancelAction)
            if offer.needsLogin {
                Button("Log In") { offer.probe() }
                    .keyboardShortcut(.defaultAction).buttonStyle(SweepButton())
                    .disabled(offer.user.isEmpty || offer.asking)
            } else if !offer.links.isEmpty {
                Button("Continue") { offer.take() }
                    .keyboardShortcut(.defaultAction).buttonStyle(SweepButton()).disabled(offer.picked.isEmpty)
            }
        }
    }
}

private struct LinkLine: View {
    @Bindable var offer: PageOffer
    let id: Int
    let link: Core.Link

    var body: some View {
        Toggle(isOn: $offer.picked[has: id]) {
            VStack(alignment: .leading) {
                HStack {
                    Text(verbatim: link.name).lineLimit(1).truncationMode(.middle).layoutPriority(1)
                    Text(verbatim: link.text).lineLimit(1).truncationMode(.tail).foregroundStyle(.secondary)
                    Spacer()
                    Text(verbatim: link.category).font(.callout).foregroundStyle(.secondary).fixedSize()
                }
                Text(verbatim: link.url).font(.callout).foregroundStyle(.secondary)
                    .lineLimit(1).truncationMode(.middle).help(link.url)
            }
        }
    }
}

private struct PowerView: View {
    let countdown: Countdown
    let model: Model

    var body: some View {
        Text("The Mac shuts down in ^[\(countdown.left) second](inflect: true).").font(.headline).monospacedDigit()
        Text("EyeDM has finished downloading, and you asked it to shut down the Mac then. Save your work in other programs, or choose Cancel to keep the Mac on.")
            .fixedSize(horizontal: false, vertical: true)
        HStack {
            Button("Shut Down Now") { model.shutDownNow() }
            Spacer()
            Button("Cancel", role: .cancel) { model.shutDownWhenDone(false) }.keyboardShortcut(.defaultAction)
                .buttonStyle(SweepButton())
        }
    }
}

private struct PromptView: View {
    let prompt: Prompt
    let model: Model
    let done: () -> Void

    @State private var user = ""
    @State private var password = ""
    @State private var remember = false

    var body: some View {
        Text(prompt.title).font(.headline)
        if !prompt.name.isEmpty { Text(prompt.name).lineLimit(1).truncationMode(.middle) }
        Text(prompt.text).fixedSize(horizontal: false, vertical: true)
        if prompt.login {
            LoginFields(user: $user, password: $password)
            Toggle("Remember this login", isOn: $remember)
        }
        HStack {
            Spacer()
            Button(prompt.login ? "Cancel" : "Keep and Stop", role: .cancel) {
                prompt.answer(restart: false)
                done()
            }
            .keyboardShortcut(.cancelAction)
            if prompt.login {
                Button("Log In") {
                    prompt.answer(
                        restart: false, login: ["user": user, "password": password, "remember": remember])
                    done()
                }
                .keyboardShortcut(.defaultAction).buttonStyle(SweepButton())
                .disabled(user.isEmpty)
            } else {
                Button("Download Again") {
                    prompt.answer(restart: true)
                    done()
                }
            }
        }
    }
}
