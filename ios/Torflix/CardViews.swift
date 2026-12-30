import SwiftUI

extension Tone {
    var color: Color {
        switch self {
        case .good: .green
        case .accent: .accent
        case .caution: .orange
        case .quiet: .secondary
        }
    }
}

/// A TMDB poster, fetched once and kept.
struct Poster: View {
    let path: String?
    let name: String
    @EnvironmentObject private var app: AppModel
    @State private var image: UIImage?

    var body: some View {
        ZStack {
            Color.panel
            if let image {
                Image(uiImage: image).resizable().scaledToFill()
            } else if name.isEmpty {
                Image(systemName: "film").foregroundStyle(.secondary)
            } else {
                Text(name).font(.caption).multilineTextAlignment(.center)
                    .foregroundStyle(.secondary).padding(6)
            }
        }
        .aspectRatio(2 / 3, contentMode: .fit)
        .clipShape(.rect(cornerRadius: 10))
        .task(id: path) {
            guard let path, let core = app.core else { return image = nil }
            image = try? await offMain {
                core.poster(path: path).flatMap { UIImage(contentsOfFile: $0)?.preparingForDisplay() }
            }
        }
        .accessibilityHidden(true)
    }
}

/// A title on a shelf. A press opens its page, and holding it offers the
/// rest.
struct CardView: View {
    let card: Card
    var width: CGFloat? = 118
    @EnvironmentObject private var app: AppModel

    var body: some View {
        Group {
            if let target = card.target {
                NavigationLink(value: target) { face }
            } else {
                Button { app.player.play(card) } label: { face }
            }
        }
        .buttonStyle(.plain)
        .contextMenu { CardMenu(card: card) }
        .onAppear { if card.suggested, let target = card.target { app.saw(target) } }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(spoken)
        .accessibilityAddTraits(.isButton)
        .accessibilityIdentifier("card-\(card.title)")
    }

    private var spoken: String {
        [card.title, card.caption ?? card.detail, card.badge, card.left].compactMap(\.self)
            .joined(separator: ", ")
    }

    private var face: some View {
        VStack(alignment: .leading, spacing: 4) {
            Poster(path: card.poster, name: card.title)
                .overlay(alignment: .topLeading) {
                    if let badge = card.badge {
                        Text(badge).font(.caption2.bold()).lineLimit(1)
                            .padding(.horizontal, 6).padding(.vertical, 3)
                            .background(.black.opacity(0.75), in: .rect(cornerRadius: 6))
                            .foregroundStyle(card.tone == .quiet ? .white : card.tone.color)
                            .padding(5)
                    }
                }
                .overlay(alignment: .bottom) {
                    if let progress = card.progress {
                        ProgressView(value: progress).padding(6)
                    }
                }
                .overlay(alignment: .topTrailing) {
                    if card.watched && card.badge == nil {
                        Image(systemName: "checkmark.circle.fill").padding(6)
                    }
                }
            Text(card.title).font(.footnote.weight(.semibold)).lineLimit(1)
            Text(card.caption ?? card.detail).font(.caption2).foregroundStyle(.secondary)
                .lineLimit(1)
        }
        .frame(width: width)
    }
}

/// What can be done with a card without opening it.
struct CardMenu: View {
    let card: Card
    @EnvironmentObject private var app: AppModel

    var body: some View {
        if card.work != nil || card.kept != nil || card.target.map({ !$0.series || $0.episode != nil }) == true {
            Button(card.progress == nil ? "Play" : "Resume", systemImage: "play.fill") {
                app.player.play(card)
            }
        }
        if card.progress != nil {
            Button("Play from the beginning", systemImage: "arrow.counterclockwise") {
                app.player.play(card, fromStart: true)
            }
        }
        if let work = card.work {
            Button(card.watched ? "Mark not watched" : "Mark watched", systemImage: "checkmark") {
                app.attempt { try $0.markWork(work: work, watched: !card.watched) }
            }
            if card.progress != nil {
                Button("Forget how far it was", systemImage: "eraser") {
                    app.attempt { try $0.clearPosition(work: work) }
                }
            }
            Button(
                card.target == nil ? "Say which title it is…" : "Correct its title…",
                systemImage: "pencil"
            ) { app.matches = card }
            Button("Download", systemImage: "arrow.down.circle") {
                app.attempt { try $0.downloadWork(work: work) } then: { app.say($0) }
            }
        }
        if let target = card.target, target.tmdbId != 0 {
            Button("Add to the watchlist", systemImage: "bookmark") {
                app.attempt { try $0.setWatchlist(target: target, on: true) } then: { _ in
                    app.say("Added “\(target.name)” to the watchlist")
                }
            }
            if card.suggested {
                Menu("Not for me", systemImage: "hand.thumbsdown") {
                    refusal("Not now: ask again in a month", .notNow, target)
                    refusal("I have seen it", .seen, target)
                    refusal("Hide this title", .hide, target)
                    refusal("I dislike it: fewer like this", .dislike, target)
                }
            }
        }
    }

    private func refusal(_ name: String, _ why: Refusal, _ target: Target) -> some View {
        Button(name) {
            app.attempt { try $0.turnDown(target: target, why: why) } then: { app.say($0) }
        }
    }
}

struct ShelfRow: View {
    let shelf: Shelf

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            NavigationLink(value: shelf) {
                HStack {
                    Text(shelf.title).font(.title3.bold())
                    Image(systemName: "chevron.right").font(.footnote).foregroundStyle(.secondary)
                }
            }
            .buttonStyle(.plain)
            .padding(.horizontal)
            ScrollView(.horizontal, showsIndicators: false) {
                LazyHStack(alignment: .top, spacing: 12) {
                    ForEach(shelf.cards, id: \.id) { CardView(card: $0) }
                }
                .padding(.horizontal)
            }
        }
    }
}

struct CardGrid: View {
    let cards: [Card]

    var body: some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 104), spacing: 12)], spacing: 16) {
            ForEach(cards, id: \.id) { CardView(card: $0, width: nil) }
        }
        .padding(.horizontal)
    }
}

/// All of one shelf.
struct ShelfView: View {
    let shelf: Shelf

    var body: some View {
        ScrollView { CardGrid(cards: shelf.cards).padding(.vertical) }
            .background(.page)
            .navigationTitle(shelf.title)
    }
}
