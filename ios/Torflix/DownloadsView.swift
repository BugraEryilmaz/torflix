import SwiftUI

struct DownloadsView: View {
    @EnvironmentObject private var app: AppModel
    @State private var downloads: Downloads?
    @State private var removes: DownloadRow?

    var body: some View {
        List {
            if let downloads {
                ForEach(downloads.rows, id: \.id) { row(for: $0) }
                if !downloads.waiting.isEmpty {
                    Section("Waiting for a source") {
                        ForEach(downloads.waiting, id: \.self) { waiting(for: $0) }
                    }
                }
                Section { Text("\(downloads.used) used · \(downloads.free) free").foregroundStyle(.secondary) }
            }
        }
        .scrollContentBackground(.hidden)
        .background(.page)
        .overlay {
            if let downloads, downloads.rows.isEmpty && downloads.waiting.isEmpty {
                ContentUnavailableView(
                    "No downloads", systemImage: "arrow.down.circle",
                    description: Text("Download a film or an episode to watch it without the internet."))
            }
        }
        .navigationTitle("Downloads")
        .task(id: app.downloads) { await read() }
        .confirmationDialog(
            "Remove it from this phone?",
            isPresented: Binding(get: { removes != nil }, set: { if !$0 { removes = nil } }),
            presenting: removes
        ) { row in
            Button("Remove", role: .destructive) {
                app.attempt { try $0.removeDownload(id: row.id) }
            }
        } message: { Text($0.title) }
    }

    private func read() async {
        guard let core = app.core else { return }
        downloads = try? await offMain { try core.downloads() }
    }

    private func row(for row: DownloadRow) -> some View {
        HStack(spacing: 12) {
            Poster(path: row.poster, name: "").frame(width: 48)
            VStack(alignment: .leading, spacing: 3) {
                Text(row.title).font(.headline).lineLimit(2)
                Text(row.detail).font(.caption).foregroundStyle(.secondary)
                Text(row.status).font(.caption).foregroundStyle(row.trouble ? .orange : .secondary)
                if row.state != .complete && row.progress > 0 { ProgressView(value: row.progress) }
            }
            Spacer()
            button(row)
        }
        .listRowBackground(Color.panel)
        .swipeActions {
            Button("Remove", role: .destructive) { removes = row }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("download-\(row.title)")
    }

    @ViewBuilder private func button(_ row: DownloadRow) -> some View {
        switch row.state {
        case .complete: icon("Play", "play.circle.fill") { app.player.playDownload(row) }
        case .queued, .running:
            icon("Pause", "pause.circle") { app.attempt { try $0.pauseDownload(id: row.id) } }
        case .paused, .failed, .missing:
            icon("Resume", "arrow.clockwise.circle") {
                app.attempt { try $0.resumeDownload(id: row.id) }
            }
        }
    }

    private func icon(_ name: String, _ symbol: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) { Image(systemName: symbol).font(.title) }
            .buttonStyle(.plain).foregroundStyle(.accent).accessibilityLabel(name)
    }

    private func waiting(for row: WaitingRow) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(row.title).font(.headline)
            if let which = row.which { Text(which).font(.caption) }
            Text(row.status).font(.caption).foregroundStyle(row.trouble ? .orange : .secondary)
        }
        .listRowBackground(Color.panel)
        .swipeActions {
            Button("Stop looking", role: .destructive) {
                app.attempt { try $0.stopWaiting(waiting: row) }
            }
        }
    }
}
