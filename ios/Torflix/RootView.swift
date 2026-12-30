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

    var body: some View {
        ScrollView {
            VStack(spacing: 24) {
                Text(app.profiles.isEmpty ? "Welcome to Torflix" : "Who is watching?")
                    .font(.largeTitle.bold())
                    .padding(.top, 60)
                ForEach(app.profiles, id: \.id) { profile in
                    Button { app.use(profile) } label: {
                        HStack {
                            Initial(name: profile.name)
                            Text(profile.name).font(.title3)
                            Spacer()
                        }
                        .padding()
                        .background(.panel, in: .rect(cornerRadius: 16))
                    }
                    .buttonStyle(.plain)
                }
                if app.profiles.isEmpty {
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
            }
            .padding()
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
