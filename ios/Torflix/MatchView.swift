import SwiftUI

/// Say which movie or episode a file of the library is.
struct MatchView: View {
    let card: Card
    @EnvironmentObject private var app: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var text = ""
    @State private var season = 1
    @State private var episode = 1
    @State private var others: UInt32 = 0
    @State private var cards: [Card] = []
    @State private var error: String?
    @State private var busy = false

    var body: some View {
        NavigationStack {
            List {
                Section {
                    TextField("Title", text: $text).autocorrectionDisabled()
                        .submitLabel(.search).onSubmit(search)
                    Stepper("Season \(season)", value: $season, in: 0...100)
                    Stepper("Episode \(episode)", value: $episode, in: 1...2000)
                    Button("Search", action: search).disabled(text.isEmpty || busy)
                } footer: {
                    Text(
                        others > 0
                            ? "The season and episode count for a series, whose \(others) other files "
                                + "are matched along."
                            : "The season and episode count for a series.")
                }
                if busy { ProgressView() }
                if let error { Text(error).foregroundStyle(.orange) }
                ForEach(cards, id: \.id) { found in
                    Button { match(found) } label: {
                        HStack {
                            Poster(path: found.poster, name: "").frame(width: 44)
                            VStack(alignment: .leading) {
                                Text(found.title).font(.headline)
                                Text(found.detail).font(.caption).foregroundStyle(.secondary)
                            }
                        }
                    }
                    .foregroundStyle(.primary)
                }
            }
            .navigationTitle("Which title is it?")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Cancel") { dismiss() } }
            .task {
                guard let work = card.work else { return }
                let core = app.core!
                guard let guess = try? await offMain({ try core.guess(work: work) }) else { return }
                (text, others) = (guess.name, guess.others)
                if let known = guess.season { season = Int(known) }
                if let known = guess.episode { episode = Int(known) }
                search()
            }
        }
    }

    private func search() {
        let (core, text) = (app.core!, text)
        guard !text.isEmpty, !busy else { return }
        (busy, error) = (true, nil)
        Task {
            do { cards = try await offMain { try core.search(text: text, series: nil, page: 1).cards } }
            catch { self.error = error.words }
            busy = false
        }
    }

    private func match(_ found: Card) {
        guard let work = card.work, var target = found.target else { return }
        if target.series { (target.season, target.episode) = (UInt32(season), UInt32(episode)) }
        let (core, chosen) = (app.core!, target)
        (busy, error) = (true, nil)
        Task {
            do {
                app.say(try await offMain { try core.matchWork(work: work, target: chosen) })
                dismiss()
            } catch { self.error = error.words }
            busy = false
        }
    }
}
