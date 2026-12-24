import SwiftUI

/// For a download whose address works no longer. While this is open, the engine looks for the same
/// file in what the browser hands over.
struct RenewView: View {
    let model: Model
    let row: Row
    @Environment(\.dismiss) private var dismiss
    @State private var link = ""
    @FocusState private var focused: Bool

    /// It came with the browser's message, so not every kind of address is opened.
    private var page: URL? { URL(string: row.page).flatMap { ["http", "https"].contains($0.scheme) ? $0 : nil } }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Get a New Link").font(.headline)
            VStack(alignment: .leading) {
                Text(row.name).lineLimit(1).truncationMode(.middle)
                Text(row.detail).font(.callout).foregroundStyle(.secondary).lineLimit(1)
            }
            Text(page == nil
                ? "Some links stop working after a while. Start the download again on the page this file came from. EyeDM notices it and continues where it stopped."
                : "Some links stop working after a while. Open the page this file came from and start the download there again. EyeDM notices it and continues where it stopped.")
                .fixedSize(horizontal: false, vertical: true)
            if let page {
                Button("Open the Page") { NSWorkspace.shared.open(page) }
            }
            Text("Or paste a new link to the same file:")
            TextField("New link", text: $link, prompt: Text(verbatim: "https://"))
                .focused($focused)
                .onChange(of: link) { model.renewNote = "" }
            if model.renewing {
                HStack {
                    ProgressView().controlSize(.small)
                    Text("Asking the server about the file…").foregroundStyle(.secondary)
                }
            } else if !model.renewNote.isEmpty {
                Text(model.renewNote).foregroundStyle(.red).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button("Cancel", role: .cancel) { dismiss() }.keyboardShortcut(.cancelAction)
                Button("Continue") { model.renew(row, link) }
                    .keyboardShortcut(.defaultAction)
                    .buttonStyle(SweepButton())
                    .disabled(link.allSatisfy(\.isWhitespace) || model.renewing)
            }
        }
        .padding(20)
        .frame(width: 460)
        .branded()
        .onAppear {
            focused = page == nil
            (model.renewNote, model.renewing) = ("", false)
            Core.run("renew", ["id": row.id])
        }
        .onDisappear { Core.run("renew", ["id": nil]) }
        // Finished or on its way there.
        .onChange(of: row.canRefresh) { if !row.canRefresh { dismiss() } }
    }
}
