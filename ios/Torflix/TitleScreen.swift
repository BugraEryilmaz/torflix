import SwiftUI

/// Tells a page's model that the Rust side has something new to show.
private final class PageRelay: PageListener, @unchecked Sendable {
    weak var model: TitleModel?

    func changed() {
        Task { @MainActor in model?.changed() }
    }
}

/// A title's page, read again whenever it changes.
@MainActor
final class TitleModel: ObservableObject {
    @Published private(set) var view: TitleView?
    @Published private(set) var related: [Card] = []
    @Published private(set) var notes: [UInt32: [UInt32: Note]] = [:]
    @Published private(set) var error: String?
    private(set) var page: TitlePage?
    private let relay = PageRelay()
    private var reading = false
    private var again = false

    init() { relay.model = self }

    func open(_ target: Target, _ core: Torflix) async {
        guard page == nil else { return changed() }
        error = nil
        let relay = relay
        do {
            let page = try await offMain { try core.openTitle(target: target, listener: relay) }
            self.page = page
            await read()
            related = (try? await offMain { try page.related() }) ?? []
        } catch { self.error = error.words }
    }

    func changed() {
        guard !reading else { return again = true }
        Task { await read() }
    }

    private func read() async {
        guard let page, !reading else { return }
        reading = true
        repeat {
            again = false
            if let read = try? await offMain({ try page.view() }) { view = read }
            // Sources arrive one after the other.
            try? await Task.sleep(for: .milliseconds(150))
        } while again
        reading = false
    }

    func readNotes(of season: UInt32) async {
        guard let page, notes[season] == nil else { return }
        guard let read = try? await offMain({ try page.notes(season: season) }) else { return }
        notes[season] = Dictionary(read.map { ($0.number, $0) }) { first, _ in first }
    }

    deinit {
        if let page { DispatchQueue.global().async { page.leave() } }
    }
}

struct TitleScreen: View {
    let target: Target
    @EnvironmentObject private var app: AppModel
    @StateObject private var model = TitleModel()
    @State private var season: UInt32?
    @State private var showsSources = false

    var body: some View {
        ScrollView {
            if let view = model.view, let page = model.page {
                VStack(alignment: .leading, spacing: 20) {
                    header(view)
                    buttons(view, page)
                    if let trouble = view.trouble {
                        Label(trouble, systemImage: "exclamationmark.triangle")
                            .foregroundStyle(.orange)
                            .accessibilityIdentifier("trouble")
                    }
                    if view.followed, let ready = view.ready {
                        Label(ready, systemImage: "clock").foregroundStyle(view.readyTone.color)
                    }
                    if let why = view.why { Text(why).foregroundStyle(.secondary) }
                    Text(view.overview)
                    if !view.seasons.isEmpty { episodes(view, page) }
                    people(view)
                }
                .padding(.horizontal)
                if !model.related.isEmpty {
                    ShelfRow(shelf: Shelf(title: "More like this", cards: model.related))
                        .padding(.top, 12)
                }
            } else if let error = model.error {
                ContentUnavailableView {
                    Label("“\(target.name)” did not open", systemImage: "exclamationmark.triangle")
                } description: { Text(error) } actions: {
                    Button("Try again") { Task { await model.open(target, app.core) } }
                }
                .padding(.top, 80)
            } else {
                ProgressView().frame(maxWidth: .infinity).padding(.top, 160)
            }
        }
        .background(.page)
        .navigationTitle(target.name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { if let view = model.view, let page = model.page { more(view, page) } }
        .task(id: app.library) { await model.open(target, app.core) }
        .sheet(isPresented: $showsSources) {
            if let page = model.page { SourcesView(model: model, page: page) }
        }
    }

    private func header(_ view: TitleView) -> some View {
        HStack(alignment: .top, spacing: 16) {
            Poster(path: view.poster, name: view.name).frame(width: 128)
            VStack(alignment: .leading, spacing: 8) {
                Text(view.name).font(.title2.bold())
                if let year = view.year { Text(String(year)).foregroundStyle(.secondary) }
                Text(view.facts).font(.subheadline).foregroundStyle(.secondary)
                if let release = view.release { Text(release).font(.subheadline) }
                if let left = view.left { Text(left).font(.subheadline).foregroundStyle(.accent) }
                if let rating = view.rating {
                    Label("You rated it \(rating) of 10", systemImage: "star.fill").font(.subheadline)
                }
            }
        }
        .padding(.top, 8)
    }

    private func buttons(_ view: TitleView, _ page: TitlePage) -> some View {
        VStack(spacing: 10) {
            Button { app.player.play(view.target, on: page, title: view.name, poster: view.poster) } label: {
                Label(view.play, systemImage: "play.fill").frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent).controlSize(.large)
            .accessibilityIdentifier("play")
            HStack {
                small(
                    view.watchlist ? "On the list" : "Watchlist",
                    view.watchlist ? "bookmark.fill" : "bookmark"
                ) {
                    let (target, on) = (view.target, !view.watchlist)
                    app.attempt { try $0.setWatchlist(target: target, on: on) }
                }
                if view.target.series {
                    small(
                        view.followed ? "Following" : "Follow",
                        view.followed ? "bell.fill" : "bell"
                    ) {
                        let on = !view.followed
                        if on { app.askForNotifications() }
                        app.attempt { _ in try page.follow(on: on) }
                    }
                } else if let download = view.download {
                    small(download, view.downloading ? "checkmark.circle" : "arrow.down.circle") {
                        if view.downloading { return app.tab = .downloads }
                        app.attempt { _ in try page.download() } then: { app.say($0) }
                    }
                }
                small("Sources", "list.bullet") { showsSources = true }
                    .accessibilityIdentifier("sources")
                if let trailer = view.trailer, let url = URL(string: trailer) {
                    Link(destination: url) { SmallLabel(name: "Trailer", symbol: "film") }
                }
            }
        }
    }

    private func small(_ name: String, _ symbol: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) { SmallLabel(name: name, symbol: symbol) }
    }

    @ToolbarContentBuilder
    private func more(_ view: TitleView, _ page: TitlePage) -> some ToolbarContent {
        ToolbarItem(placement: .topBarTrailing) {
            Menu {
                if view.resumes {
                    Button("Play from the beginning", systemImage: "arrow.counterclockwise") {
                        app.player.play(
                            view.target, on: page, title: view.name, poster: view.poster,
                            fromStart: true)
                    }
                }
                Menu(view.rating.map { "Rated \($0) of 10" } ?? "Rate", systemImage: "star") {
                    ratings(of: title(view), given: view.rating)
                }
                Button(view.favorite ? "Remove from Favorites" : "Add to Favorites", systemImage: "heart") {
                    let (target, on) = (view.target, !view.favorite)
                    app.attempt { try $0.setFavorite(target: target, on: on) }
                }
                if !view.target.series {
                    Button(view.seen ? "I have not seen it" : "I have seen it", systemImage: "checkmark") {
                        let on = !view.seen
                        app.attempt { _ in try page.markFilm(watched: on) }
                    }
                }
                Button(
                    view.stopped ? "I am still watching it" : "I stopped watching it",
                    systemImage: "stop.circle"
                ) {
                    let (target, on) = (view.target, !view.stopped)
                    app.attempt { try $0.setStopped(target: target, on: on) }
                }
                if view.followed {
                    Toggle("Tell me of new episodes", isOn: follow(view, page, notifies: true))
                    Toggle("Prepare the next episode", isOn: follow(view, page, notifies: false))
                }
            } label: { Image(systemName: "ellipsis.circle") }
                .accessibilityLabel("More")
        }
    }

    private func title(_ view: TitleView) -> Target {
        var target = view.target
        (target.season, target.episode) = (nil, nil)
        return target
    }

    @ViewBuilder private func ratings(of target: Target, given: UInt8?) -> some View {
        ForEach((1...10).reversed(), id: \.self) { rating in
            Button("\(rating) · \(app.core.ratingName(rating: UInt8(rating)))") {
                app.attempt { try $0.rate(target: target, rating: UInt8(rating)) }
            }
        }
        if given != nil {
            Button("Remove the rating", role: .destructive) {
                app.attempt { try $0.rate(target: target, rating: 0) }
            }
        }
    }

    private func follow(_ view: TitleView, _ page: TitlePage, notifies: Bool) -> Binding<Bool> {
        Binding(
            get: { notifies ? view.notifies : view.prepares },
            set: { on in
                let told = notifies ? on : view.notifies
                let ready = notifies ? view.prepares : on
                app.attempt { _ in try page.setFollow(notifies: told, prepares: ready) }
            })
    }

    @ViewBuilder private func episodes(_ view: TitleView, _ page: TitlePage) -> some View {
        let shown = season ?? view.season ?? view.seasons[0].number
        let current = view.seasons.first { $0.number == shown } ?? view.seasons[0]
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Picker("Season", selection: Binding(get: { shown }, set: { season = $0 })) {
                    ForEach(view.seasons, id: \.number) { Text($0.name).tag($0.number) }
                }
                .labelsHidden().accessibilityIdentifier("season")
                Spacer()
                Menu {
                    if let download = current.download {
                        Button(download, systemImage: "arrow.down.circle") {
                            app.attempt { _ in try page.downloadSeason(season: shown) } then: {
                                app.say($0)
                            }
                        }
                    }
                    Button("Mark the season watched", systemImage: "checkmark") {
                        app.attempt { _ in try page.markSeason(season: shown, watched: true) }
                    }
                    Button("Mark the season not watched", systemImage: "circle") {
                        app.attempt { _ in try page.markSeason(season: shown, watched: false) }
                    }
                } label: { Image(systemName: "ellipsis") }
                    .accessibilityLabel("The season")
            }
            ForEach(Array(current.episodes.enumerated()), id: \.offset) { _, episode in
                EpisodeRow(
                    episode: episode, note: episode.number.flatMap { model.notes[shown]?[$0] },
                    chosen: episode.season == view.season && episode.number == view.episode
                ) { action in act(action, episode, view, page) }
            }
        }
        .task(id: shown) { await model.readNotes(of: shown) }
    }

    private func act(_ action: EpisodeRow.Action, _ episode: Episode, _ view: TitleView, _ page: TitlePage) {
        guard let number = episode.number else { return }
        var target = view.target
        (target.season, target.episode) = (episode.season, number)
        switch action {
        case .play:
            page.chooseEpisode(season: episode.season, number: number)
            app.player.play(target, on: page, title: view.name, poster: view.poster)
        case .choose: page.chooseEpisode(season: episode.season, number: number)
        case .sources:
            page.chooseEpisode(season: episode.season, number: number)
            showsSources = true
        case .mark(let watched):
            app.attempt { _ in
                try page.markEpisode(season: episode.season, number: number, watched: watched)
            }
        case .markUpTo:
            app.attempt { _ in try page.markUpTo(season: episode.season, number: number) }
        case .download:
            page.chooseEpisode(season: episode.season, number: number)
            app.attempt { _ in try page.download() } then: { app.say($0) }
        case .rate(let rating):
            app.attempt { [target] in try $0.rate(target: target, rating: rating) }
        }
    }

    private func people(_ view: TitleView) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(view.makers, id: \.self) { Text($0) }
            if !view.cast.isEmpty { Text("With " + view.cast.joined(separator: ", ")) }
        }
        .font(.footnote).foregroundStyle(.secondary)
    }
}

private struct SmallLabel: View {
    let name: String
    let symbol: String

    var body: some View {
        VStack(spacing: 4) {
            Image(systemName: symbol).font(.title3).frame(height: 24).accessibilityHidden(true)
            Text(name).font(.caption2).lineLimit(1).minimumScaleFactor(0.7)
        }
        .frame(maxWidth: .infinity)
        .contentShape(.rect)
    }
}

struct EpisodeRow: View {
    enum Action {
        case play, choose, sources, mark(Bool), markUpTo, download, rate(UInt8)
    }

    let episode: Episode
    let note: Note?
    let chosen: Bool
    let act: (Action) -> Void
    @State private var unfolded = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top) {
                Button { act(.play) } label: {
                    HStack(alignment: .top) {
                        Image(systemName: episode.watched ? "checkmark.circle.fill" : "play.circle")
                            .foregroundStyle(episode.watched ? .secondary : Color.accent)
                        VStack(alignment: .leading, spacing: 2) {
                            Text([episode.number.map { "\($0). " }, episode.name].compactMap(\.self).joined())
                                .font(.subheadline.weight(.semibold))
                            Text(detail).font(.caption).foregroundStyle(.secondary)
                            if let status = episode.status {
                                Text(status).font(.caption).foregroundStyle(episode.tone.color)
                            }
                        }
                        Spacer(minLength: 0)
                    }
                    .contentShape(.rect)
                }
                .buttonStyle(.plain).disabled(episode.number == nil)
                .accessibilityIdentifier("episode-\(episode.season)-\(episode.number ?? 0)")
                if episode.number != nil { menu }
            }
            if let progress = episode.progress, !episode.watched { ProgressView(value: progress) }
            if let overview = note?.overview, !overview.isEmpty {
                Text(overview).font(.caption).foregroundStyle(.secondary)
                    .lineLimit(unfolded ? nil : 2).onTapGesture { unfolded.toggle() }
            }
        }
        .padding(10)
        .background(chosen ? Color.panel : .clear, in: .rect(cornerRadius: 10))
    }

    private var detail: String {
        [
            episode.day, note?.minutes.map { "\($0) min" },
            episode.rating.map { "You rated it \($0) of 10" },
        ].compactMap(\.self).filter { !$0.isEmpty }.joined(separator: " · ")
    }

    private var menu: some View {
        Menu {
            Button("Play", systemImage: "play.fill") { act(.play) }
            Button("Choose a source…", systemImage: "list.bullet") { act(.sources) }
            Button("Download", systemImage: "arrow.down.circle") { act(.download) }
            Button(
                episode.watched ? "Mark not watched" : "Mark watched", systemImage: "checkmark"
            ) { act(.mark(!episode.watched)) }
            Button("Watched up to here", systemImage: "checkmark.circle") { act(.markUpTo) }
            Menu("Rate", systemImage: "star") {
                ForEach((1...10).reversed(), id: \.self) { rating in
                    Button("\(rating)") { act(.rate(UInt8(rating))) }
                }
                if episode.rating != nil { Button("Remove the rating") { act(.rate(0)) } }
            }
        } label: {
            Image(systemName: "ellipsis").frame(width: 32, height: 32).contentShape(.rect)
        }
        .accessibilityLabel("More about episode \(episode.number ?? 0)")
    }
}

/// Where the title can play from.
struct SourcesView: View {
    @ObservedObject var model: TitleModel
    let page: TitlePage
    @EnvironmentObject private var app: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var link = ""
    @State private var showsRejected = false
    @State private var showsSites = false

    var body: some View {
        NavigationStack {
            List {
                if let view = model.view {
                    if !view.status.isEmpty {
                        HStack {
                            Text(view.status)
                            Spacer()
                            Button("Stop") { page.stop() }
                        }
                    }
                    if let trouble = view.trouble { Text(trouble).foregroundStyle(.orange) }
                    if !view.files.isEmpty {
                        Section("Which file is it?") {
                            ForEach(view.files, id: \.file) { file in
                                Button { play { try $0.playFile(file: file.file) } } label: {
                                    LabeledContent(file.name, value: file.size)
                                }
                            }
                        }
                    }
                    if !view.saved.isEmpty {
                        Section("Saved") {
                            ForEach(view.saved, id: \.self) { source in
                                Button {
                                    play {
                                        try $0.playSaved(infoHash: source.infoHash, file: source.file)
                                    }
                                } label: {
                                    HStack {
                                        Text(source.said)
                                        Spacer()
                                        if source.current { Image(systemName: "checkmark") }
                                    }
                                }
                            }
                        }
                    }
                    found(view)
                }
                Section("A link of your own") {
                    // One row, so the keyboard does not cover the button.
                    HStack {
                        TextField("magnet: or .torrent address", text: $link)
                            .textInputAutocapitalization(.never).autocorrectionDisabled()
                            .submitLabel(.go).onSubmit(playLink)
                            .accessibilityIdentifier("own-link")
                        Button("Play", action: playLink).disabled(link.isEmpty)
                            .accessibilityIdentifier("play-link")
                    }
                }
            }
            .scrollDismissesKeyboard(.immediately)
            .navigationTitle("Sources")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
            .task { if model.view?.sources == nil { find() } }
        }
    }

    @ViewBuilder private func found(_ view: TitleView) -> some View {
        if let sources = view.sources {
            Section {
                ForEach(sources.rows.filter { $0.rejected == nil }, id: \.key) { row($0) }
                if sources.rows.isEmpty {
                    Text(sources.searching ? "Asking the sites…" : "No site lists a source for it yet.")
                        .foregroundStyle(.secondary)
                }
                let rejected = sources.rows.filter { $0.rejected != nil }
                if !rejected.isEmpty {
                    DisclosureGroup("\(rejected.count) set aside", isExpanded: $showsRejected) {
                        ForEach(rejected, id: \.key) { row($0) }
                    }
                }
            } header: {
                HStack {
                    Text(sources.byComputer ? "Found by your computer" : "Found")
                    if sources.searching { ProgressView().controlSize(.mini) }
                }
            }
            Section {
                DisclosureGroup("Sites", isExpanded: $showsSites) {
                    ForEach(sources.providers, id: \.name) { site in
                        LabeledContent(site.name) {
                            Text(site.state).foregroundStyle(site.failed ? .orange : .secondary)
                                .lineLimit(2)
                        }
                    }
                }
                Button("Look again", action: find).disabled(sources.searching)
            }
        } else {
            Button("Look for sources", action: find)
        }
    }

    private func row(_ source: SourceRow) -> some View {
        Button { play { try $0.playSource(key: source.key) } } label: {
            VStack(alignment: .leading, spacing: 3) {
                HStack {
                    if source.best { Image(systemName: "star.fill").foregroundStyle(.yellow) }
                    Text(source.quality).font(.headline)
                    Spacer()
                    Text(source.mark).font(.caption).foregroundStyle(source.tone.color)
                }
                Text([source.made, source.facts].filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(.caption).foregroundStyle(.secondary)
                ForEach(source.notes, id: \.self) { Text($0).font(.caption) }
                if let why = source.rejected { Text(why).font(.caption).foregroundStyle(.orange) }
                Text(source.release).font(.caption2).foregroundStyle(.tertiary).lineLimit(2)
            }
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("source")
    }

    private func playLink() {
        let link = link
        guard !link.isEmpty else { return }
        play { try $0.playSource(key: $0.addLink(link: link)) }
    }

    private func find() {
        let page = page
        app.attempt { _ in try page.findSources() }
    }

    private func play(_ how: @escaping @Sendable (TitlePage) throws -> Playback) {
        guard let view = model.view else { return }
        dismiss()
        app.player.play(view.target, on: page, title: view.name, poster: view.poster, how: how)
    }
}
