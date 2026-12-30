import SwiftUI
import UniformTypeIdentifiers

struct HomeView: View {
    @EnvironmentObject private var app: AppModel
    @State private var home: Home?
    @State private var kept: [Card] = []
    @State private var adds = false

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 24) {
                if let question = home?.question { QuestionView(question: question) }
                ForEach(home?.shelves ?? [], id: \.title) { ShelfRow(shelf: $0) }
                if !kept.isEmpty {
                    ShelfRow(shelf: Shelf(title: "On your computer", cards: kept))
                }
                if home?.shelves.isEmpty == true && kept.isEmpty { empty }
            }
            .padding(.vertical)
        }
        .background(.page)
        .navigationTitle(app.someone?.name ?? "Home")
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                Button { app.choosesProfile = true } label: {
                    Image(systemName: "person.crop.circle")
                }
                .accessibilityLabel("Change profile")
            }
            ToolbarItem(placement: .topBarTrailing) { ComputerMark() }
            ToolbarItem(placement: .topBarTrailing) {
                Button { adds = true } label: { Image(systemName: "plus") }
                    .accessibilityLabel("Add a film")
            }
        }
        .sheet(isPresented: $adds) { AddView() }
        .refreshable {
            app.lookForComputer()
            await read()
            await readKept()
        }
        .task(id: app.library) { await read() }
        .task(id: app.computerChanges) { await readKept() }
    }

    private var empty: some View {
        ContentUnavailableView {
            Label("Nothing here yet", systemImage: "film")
        } description: {
            Text("Find a film in Discover, or pair with Torflix on your computer.")
        } actions: {
            Button("Discover") { app.tab = .discover }.buttonStyle(.borderedProminent)
            if app.computer == nil { Button("Pair with a computer") { app.pairs = true } }
        }
        .padding(.top, 80)
    }

    private func read() async {
        guard let core = app.core else { return }
        do {
            let read = try await offMain { try core.home() }
            home = read
            app.seen(unread: read.unread)
        } catch { app.report(error) }
    }

    private func readKept() async {
        guard let core = app.core, app.computer != nil else { return kept = [] }
        // Without the computer its films are not there: nothing to say.
        kept = (try? await offMain { try core.computerFilms() }) ?? []
    }
}

/// Whether the computer answers.
struct ComputerMark: View {
    @EnvironmentObject private var app: AppModel

    var body: some View {
        if let computer = app.computer {
            Button { app.tab = .settings } label: {
                Image(systemName: computer.answers ? "desktopcomputer" : "desktopcomputer.trianglebadge.exclamationmark")
                    .foregroundStyle(computer.answers ? .green : .orange)
            }
            .accessibilityLabel(
                computer.answers ? "\(computer.name) answers" : "\(computer.name) does not answer")
        }
    }
}

/// How a title was, or whether to follow a series.
struct QuestionView: View {
    let question: Question
    @EnvironmentObject private var app: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(question.ask).font(.headline)
            HStack {
                if question.rate {
                    Menu("Rate it") {
                        ForEach((1...10).reversed(), id: \.self) { rating in
                            Button("\(rating) · \(app.core.ratingName(rating: UInt8(rating)))") {
                                let target = question.target
                                app.attempt { try $0.rate(target: target, rating: UInt8(rating)) }
                            }
                        }
                    }
                    .buttonStyle(.borderedProminent)
                } else {
                    NavigationLink("Look", value: question.target).buttonStyle(.borderedProminent)
                }
                Button("Not now") {
                    let question = question
                    app.attempt { try $0.decline(question: question) }
                }
                .buttonStyle(.bordered)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding()
        .background(.panel, in: .rect(cornerRadius: 14))
        .padding(.horizontal)
    }
}

/// Add a film of one's own: a link, a `.torrent` file or a video.
struct AddView: View {
    @EnvironmentObject private var app: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var link = ""
    @State private var torrent: Torrent?
    @State private var reading: Opening?
    @State private var error: String?
    @State private var picks = false

    var body: some View {
        NavigationStack {
            Form {
                Section("A magnet link or a .torrent address") {
                    TextField("magnet:…", text: $link, axis: .vertical).lineLimit(1...4)
                        .textInputAutocapitalization(.never).autocorrectionDisabled()
                        .accessibilityIdentifier("link")
                    HStack {
                        PasteButton(payloadType: String.self) { texts in
                            let text = texts.first ?? ""
                            Task { @MainActor in link = text }
                        }
                        Spacer()
                        if reading != nil {
                            ProgressView()
                            Button("Stop") { reading?.cancel() }
                        } else {
                            Button("Read it", action: read).disabled(link.isEmpty)
                        }
                    }
                }
                Section("A file") {
                    Button("Choose a video or a .torrent file…") { picks = true }
                }
                if let error { Text(error).foregroundStyle(.orange) }
                if let torrent {
                    Section(torrent.name) {
                        ForEach(torrent.videos, id: \.file) { video in
                            Button { add(video, of: torrent) } label: {
                                VStack(alignment: .leading) {
                                    Text(video.title)
                                    Text("\(video.name) · \(video.size)").font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                }
            }
            .navigationTitle("Add a film")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
            .fileImporter(
                isPresented: $picks,
                allowedContentTypes: [
                    .movie, .video, UTType(filenameExtension: "mkv") ?? .data,
                    UTType(filenameExtension: "torrent") ?? .data,
                ], onCompletion: picked)
        }
    }

    private func read() {
        let (core, link, opening) = (app.core!, link, Opening())
        (reading, error, torrent) = (opening, nil, nil)
        Task {
            do { torrent = try await offMain { try core.readLink(link: link, opening: opening) } }
            catch PhoneError.TransfersOff(let why) {
                dismiss()
                app.report(PhoneError.TransfersOff(message: why)) {}
            } catch { self.error = error.words }
            reading = nil
        }
    }

    private func add(_ video: Video, of torrent: Torrent) {
        app.attempt { try $0.addTorrent(torrent: torrent, file: video.file) } then: { _ in
            app.say("Added “\(video.title)” to the library")
            dismiss()
        }
    }

    private func picked(_ result: Result<URL, Error>) {
        guard case .success(let url) = result else { return }
        let core = app.core!
        Task {
            do {
                torrent = try await offMain {
                    let open = url.startAccessingSecurityScopedResource()
                    defer { if open { url.stopAccessingSecurityScopedResource() } }
                    if url.pathExtension.lowercased() == "torrent" {
                        return try core.readTorrent(bytes: Data(contentsOf: url))
                    }
                    // The app's own copy: the file may be of another app.
                    let own = URL.documentsDirectory.appending(path: url.lastPathComponent)
                    if own.standardizedFileURL != url.standardizedFileURL {
                        try? FileManager.default.removeItem(at: own)
                        try FileManager.default.copyItem(at: url, to: own)
                    }
                    _ = try core.addFile(path: own.path(percentEncoded: false))
                    return nil
                }
                if torrent == nil {
                    app.say("Added “\(url.deletingPathExtension().lastPathComponent)”")
                    dismiss()
                }
            } catch { self.error = error.words }
        }
    }
}
