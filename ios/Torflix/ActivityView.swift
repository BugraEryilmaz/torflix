import SwiftUI

struct ActivityView: View {
    @EnvironmentObject private var app: AppModel
    @State private var activity: Activity?
    /// New when the page opened: they stay marked while it is open.
    @State private var new: Set<Int64> = []
    @State private var showsChores = false

    var body: some View {
        List {
            if let activity {
                Section("Following") {
                    if activity.follows.isEmpty {
                        Text("Follow a series on its page to hear of its new episodes.")
                            .foregroundStyle(.secondary)
                    }
                    ForEach(activity.follows, id: \.card.id) { follow(for: $0) }
                }
                .listRowBackground(Color.panel)
                if !activity.notices.isEmpty {
                    Section("What happened") {
                        ForEach(activity.notices, id: \.id) { notice(for: $0) }
                    }
                    .listRowBackground(Color.panel)
                }
                Section {
                    Toggle(
                        "Look for new episodes",
                        isOn: Binding(
                            get: { !activity.paused },
                            set: { on in app.attempt { try $0.pauseBackground(paused: !on) } }))
                    DisclosureGroup("\(activity.chores.count) in the queue", isExpanded: $showsChores) {
                        ForEach(Array(activity.chores.enumerated()), id: \.offset) { _, chore in
                            LabeledContent(chore.what) {
                                Text(chore.status)
                                    .foregroundStyle(chore.trouble ? .orange : .secondary)
                            }
                            .font(.footnote)
                        }
                    }
                    LabeledContent("Streamed films", value: activity.cached)
                    Button("Clear them") {
                        app.attempt { try $0.clearCache() } then: {
                            app.say("Freed \($0)")
                            await read()
                        }
                    }
                } header: {
                    Text("In the background")
                } footer: {
                    Text(
                        "iOS lets Torflix work only while it is open or plays. "
                            + "Your computer goes on looking while it runs.")
                }
                .listRowBackground(Color.panel)
            }
        }
        .scrollContentBackground(.hidden)
        .background(.page)
        .navigationTitle("Activity")
        .refreshable {
            app.core.checkNow()
            await read()
        }
        .task(id: app.activity) { await read() }
        .onDisappear { new = [] }
    }

    private func read() async {
        guard let core = app.core, let read = try? await offMain({ try core.activity() }) else {
            return
        }
        new.formUnion(read.notices.filter(\.new).map(\.id))
        activity = read
        app.seen(unread: 0)
    }

    @ViewBuilder private func follow(for follow: Follows) -> some View {
        if let target = follow.card.target {
            NavigationLink(value: target) {
                HStack(spacing: 12) {
                    Poster(path: follow.card.poster, name: "").frame(width: 48)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(follow.card.title).font(.headline)
                        if !follow.card.detail.isEmpty { Text(follow.card.detail).font(.caption) }
                        Text(follow.state).font(.caption).foregroundStyle(follow.tone.color)
                        if !follow.detail.isEmpty && follow.detail != follow.state {
                            Text(follow.detail).font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private func notice(for notice: Notice) -> some View {
        let row = VStack(alignment: .leading, spacing: 3) {
            HStack {
                if new.contains(notice.id) { Circle().fill(.accent).frame(width: 8) }
                Text(notice.title).font(.headline)
                Spacer()
                Text(notice.when).font(.caption).foregroundStyle(.secondary)
            }
            Text(notice.body).font(.subheadline)
        }
        if let target = notice.target { NavigationLink(value: target) { row } } else { row }
    }
}
