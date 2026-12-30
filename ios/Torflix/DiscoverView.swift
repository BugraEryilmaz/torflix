import SwiftUI

struct DiscoverView: View {
    @EnvironmentObject private var app: AppModel
    @State private var text = ""
    @State private var series: Bool?
    @State private var genre: String?
    @State private var cards: [Card] = []
    @State private var page: UInt32 = 0
    @State private var more = false
    /// What is being waited for.
    @State private var waiting: Asked?
    @State private var error: String?
    @State private var suggested: [Shelf] = []
    @State private var hasToken = true

    /// What is asked for: another one starts over.
    private struct Asked: Equatable {
        let text: String
        let series: Bool?
        let genre: String?
    }

    private var asked: Asked {
        Asked(text: text.trimmingCharacters(in: .whitespaces), series: series, genre: genre)
    }

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 20) {
                Picker("Show", selection: $series) {
                    Text("All").tag(Bool?.none)
                    Text("Movies").tag(Bool?.some(false))
                    Text("Series").tag(Bool?.some(true))
                }
                .pickerStyle(.segmented).padding(.horizontal)
                genres
                if let error {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.orange).padding(.horizontal)
                }
                if asked.text.isEmpty && genre == nil {
                    ForEach(suggested, id: \.title) { ShelfRow(shelf: $0) }
                    if suggested.isEmpty {
                        Text(
                            hasToken
                                ? "Search for a title, or choose a genre."
                                : "Searching needs a TMDB token: add one in Settings, Accounts and "
                                    + "keys, or pair with your computer.")
                            .foregroundStyle(.secondary).padding(.horizontal)
                    }
                } else {
                    CardGrid(cards: cards)
                    if waiting != nil {
                        ProgressView().frame(maxWidth: .infinity)
                    } else if more {
                        Button("More") { Task { await search(page + 1) } }
                            .frame(maxWidth: .infinity)
                            .onAppear { Task { await search(page + 1) } }
                    } else if cards.isEmpty && error == nil {
                        Text("Nothing found").foregroundStyle(.secondary)
                            .frame(maxWidth: .infinity)
                    }
                }
            }
            .padding(.vertical)
        }
        .background(.page)
        .navigationTitle("Discover")
        .searchable(
            text: $text, placement: .navigationBarDrawer(displayMode: .always),
            prompt: "Movies and series")
        .autocorrectionDisabled()
        .task(id: asked) {
            // Typing goes on.
            try? await Task.sleep(for: .milliseconds(asked.text.isEmpty ? 0 : 350))
            guard !Task.isCancelled else { return }
            (cards, page, more, error) = ([], 0, false, nil)
            if !asked.text.isEmpty || genre != nil { await search(1) }
        }
        .task(id: app.library) { await suggest() }
        .task(id: app.settings) {
            if let core = app.core { hasToken = (try? await offMain { core.keys().tmdb }) ?? true }
        }
    }

    private var genres: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack {
                ForEach(app.core?.genres() ?? [], id: \.self) { name in
                    Button(name) { genre = genre == name ? nil : name }
                        .buttonStyle(.bordered)
                        .tint(genre == name ? .accent : .secondary)
                }
            }
            .padding(.horizontal)
        }
    }

    private func search(_ next: UInt32) async {
        let asked = asked
        guard let core = app.core, waiting != asked else { return }
        waiting = asked
        defer { if waiting == asked { waiting = nil } }
        do {
            let found = try await offMain {
                asked.text.isEmpty
                    ? try core.browse(genre: asked.genre ?? "", series: asked.series, page: next)
                    : try core.search(text: asked.text, series: asked.series, page: next)
            }
            guard asked == self.asked else { return }
            let known = Set(cards.map(\.id))
            cards += found.cards.filter { !known.contains($0.id) }
            (page, more) = (next, found.more)
        } catch {
            if asked == self.asked { self.error = error.words }
        }
    }

    private func suggest() async {
        guard let core = app.core else { return }
        let home = try? await offMain { try core.home() }
        suggested = (home?.shelves ?? []).filter { shelf in shelf.cards.contains(where: \.suggested) }
    }
}
