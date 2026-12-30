import SwiftUI

struct RootView: View {
    @EnvironmentObject private var app: AppModel
    @EnvironmentObject private var player: Player

    var body: some View {
        ZStack {
            Color.page.ignoresSafeArea()
            switch app.phase {
            case .starting: ProgressView()
            case .failed(let why):
                ContentUnavailableView(
                    "Torflix did not start", systemImage: "exclamationmark.triangle",
                    description: Text(why))
            case .running:
                if app.choosesProfile { ProfilesView() } else { tabs }
            }
        }
        .overlay(alignment: .top) { notice }
        .fullScreenCover(isPresented: $player.isPresented) {
            PlayerView().environmentObject(app).environmentObject(player)
                .preferredColorScheme(.dark)
        }
        .sheet(isPresented: $app.pairs) { PairView() }
        .sheet(
            isPresented: Binding(get: { app.matches != nil }, set: { if !$0 { app.matches = nil } })
        ) { if let card = app.matches { MatchView(card: card) } }
        .alert(
            "Torrent from this phone?",
            isPresented: Binding(
                get: { app.asksToTransfer != nil }, set: { if !$0 { app.asksToTransfer = nil } }),
            presenting: app.asksToTransfer
        ) { _ in
            Button("Allow") { app.allowTransfers() }
            Button("Pair with a computer") { app.pairs = true }
            Button("Cancel", role: .cancel) {}
        } message: { why in
            Text(
                why + " It can torrent by itself instead. Everybody who shares the same film "
                    + "then sees this phone's internet address, and it uses battery and data.")
        }
    }

    private var tabs: some View {
        TabView(selection: $app.tab) {
            stack { HomeView() }
                .tabItem { Label("Home", systemImage: "house") }.tag(AppModel.Tab.home)
            stack { DiscoverView() }
                .tabItem { Label("Discover", systemImage: "magnifyingglass") }
                .tag(AppModel.Tab.discover)
            stack { DownloadsView() }
                .tabItem { Label("Downloads", systemImage: "arrow.down.circle") }
                .tag(AppModel.Tab.downloads)
            stack { ActivityView() }
                .tabItem { Label("Activity", systemImage: "bell") }
                .badge(Int(app.unread)).tag(AppModel.Tab.activity)
            stack { SettingsView() }
                .tabItem { Label("Settings", systemImage: "gearshape") }
                .tag(AppModel.Tab.settings)
        }
    }

    private func stack(@ViewBuilder _ page: () -> some View) -> some View {
        NavigationStack {
            page()
                .navigationDestination(for: Target.self) { TitleScreen(target: $0) }
                .navigationDestination(for: Shelf.self) { ShelfView(shelf: $0) }
        }
    }

    @ViewBuilder private var notice: some View {
        if let notice = app.notice {
            Text(notice)
                .font(.subheadline)
                .padding(.horizontal, 16).padding(.vertical, 10)
                .background(.panel, in: .rect(cornerRadius: 14))
                .shadow(radius: 8)
                .padding(.horizontal)
                .onTapGesture { app.notice = nil }
                .transition(.move(edge: .top).combined(with: .opacity))
                .accessibilityIdentifier("notice")
        }
    }
}

/// Who is watching.
struct ProfilesView: View {
    @EnvironmentObject private var app: AppModel
    @State private var name = ""
    /// The one to delete, once that is confirmed.
    @State private var leaving: Someone?
    /// The paired computer's that no profile here shares its history with.
    @State private var theirs: [ComputerProfile] = []
    /// A profile is being deleted or joined, which may ask the sync server.
    @State private var busy = false

    var body: some View {
        ScrollView {
            VStack(spacing: 24) {
                Text(app.profiles.isEmpty ? "Welcome to Torflix" : "Who is watching?")
                    .font(.largeTitle.bold())
                    .padding(.top, 60)
                ForEach(app.profiles, id: \.id) { profile in
                    HStack {
                        Button { app.use(profile) } label: {
                            HStack {
                                Initial(name: profile.name)
                                Text(profile.name).font(.title3)
                                Spacer()
                            }
                            .contentShape(.rect)
                        }
                        .buttonStyle(.plain)
                        Button { leaving = profile } label: {
                            Image(systemName: "trash").padding(8)
                        }
                        .foregroundStyle(.secondary)
                        .accessibilityLabel("Delete \(profile.name)")
                    }
                    .padding()
                    .background(.panel, in: .rect(cornerRadius: 16))
                }
                ForEach(theirs, id: \.id) { profile in
                    Button { watch(as: profile) } label: {
                        HStack {
                            Initial(name: profile.name)
                            VStack(alignment: .leading) {
                                Text(profile.name).font(.title3)
                                Text(whose(profile))
                                    .font(.caption).foregroundStyle(.secondary)
                            }
                            Spacer()
                        }
                        .padding()
                        .background(.panel, in: .rect(cornerRadius: 16))
                    }
                    .buttonStyle(.plain)
                }
                if app.profiles.isEmpty && theirs.isEmpty {
                    Text(
                        "Pair with Torflix on your computer to take over your profile, your "
                            + "sources and your keys. The computer then finds and torrents the films."
                    )
                    .foregroundStyle(.secondary).multilineTextAlignment(.center)
                    Button { app.pairs = true } label: {
                        Label("Pair with a computer", systemImage: "qrcode.viewfinder")
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent).controlSize(.large)
                }
                HStack {
                    TextField(app.profiles.isEmpty ? "Or enter your name" : "New profile", text: $name)
                        .textFieldStyle(.roundedBorder)
                        .submitLabel(.done).onSubmit(create)
                        .accessibilityIdentifier("profile-name")
                    Button("Add", action: create).disabled(name.isEmpty)
                }
                if busy { ProgressView() }
            }
            .padding()
            .disabled(busy)
        }
        .task(id: "\(app.profiles.map(\.id)) \(app.computerChanges)") { await readTheirs() }
        .alert(
            "Delete \(leaving?.name ?? "")?",
            isPresented: Binding(get: { leaving != nil }, set: { if !$0 { leaving = nil } }),
            presenting: leaving
        ) { profile in
            Button("Delete", role: .destructive) { delete(profile) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text(
                "Its history, lists, ratings and downloads on this phone are deleted. Your other "
                    + "devices keep theirs.")
        }
    }

    private func readTheirs() async {
        guard let core = app.core, app.computer != nil else { return theirs = [] }
        // Sync may have been turned off since they were read.
        await app.readProfiles()
        let all = (try? await offMain { try core.computerProfiles() }) ?? []
        theirs = all.filter { profile in same(as: profile)?.synced != true }
    }

    /// The profile here that this one goes on as. Only A to Z have no case,
    /// as in the library.
    private func same(as profile: ComputerProfile) -> Someone? {
        func plain(_ name: String) -> [UInt8] {
            name.utf8.map { (65...90).contains($0) ? $0 + 32 : $0 }
        }
        return app.profiles.first { plain($0.name) == plain(profile.name) }
    }

    private func whose(_ profile: ComputerProfile) -> String {
        let computer = "On \(app.computer?.name ?? "your computer")"
        return same(as: profile).map { "\(computer) · joins \($0.name) here" } ?? computer
    }

    private func attempt<T: Sendable>(
        _ call: @escaping @Sendable (Torflix) throws -> T, then: @escaping (T) async -> Void
    ) {
        guard let core = app.core, !busy else { return }
        busy = true
        Task {
            do { await then(try await offMain { try call(core) }) } catch { app.report(error) }
            busy = false
        }
    }

    private func watch(as profile: ComputerProfile) {
        attempt { try $0.watchAs(profile: profile) } then: { trouble in
            // Reading them may have more to say.
            app.say(trouble ?? "Watching as \(profile.name)")
            await app.readProfiles()
            app.choosesProfile = false
        }
    }

    private func delete(_ profile: Someone) {
        attempt { try $0.deleteProfile(id: profile.id) } then: { _ in
            await app.readProfiles()
            if app.someone == nil { app.choosesProfile = true }
        }
    }

    private func create() {
        let name = name
        app.attempt { try $0.createProfile(name: name) } then: { _ in
            await app.readProfiles()
            self.name = ""
            app.choosesProfile = false
        }
    }
}

struct Initial: View {
    let name: String

    var body: some View {
        Text(name.prefix(1).uppercased())
            .font(.headline)
            .foregroundStyle(.white)
            .frame(width: 40, height: 40)
            .background(.accent.opacity(0.6), in: .circle)
    }
}
