import SwiftUI
import UniformTypeIdentifiers

/// The settings of the profile that the phone shows, as the Rust side saves
/// them. What it knows beyond these stays as it is.
struct ProfileSettings: Codable, Equatable {
    var audioLanguages: [String] = []
    var audioDescription = false
    var understood: [String] = []
    var subtitles = "auto"
    var subtitleLanguages: [String] = []
    var accessibility = false
    var onlineSubtitles = true
    var subtitleLift = 0
    var framing = "fit"
    var quality = "auto"
    var insistQuality = false
    var hdr = "auto"
    var region: String?
    var prepare = false
    var notifyReleases = true
    var notifyReady = true
    var notifyDownloads = true
    var genres: [String] = []
    var autoplay = true
    var onlineMarks = true
    var subtitleSize = 100
    var format = "mixed"
    var explore = "sometimes"
}

struct DeviceSettings: Codable, Equatable {
    var cacheLimitMib = 1907
    var torrentsAllowed = false
    var downloadLimitMbps = 0
    var uploadLimitMbps = 10
    var freeSpaceFloorMib = 4768
    var archiveSearch = true
}

enum SettingsCoding {
    static func read<T: Decodable>(_ text: String) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(T.self, from: Data(text.utf8))
    }

    /// With every value, also the ones that are none: an absent one would
    /// stay as it was.
    static func write<T: Encodable>(_ value: T, none: [String] = []) throws -> String {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        var all = try JSONSerialization.jsonObject(with: encoder.encode(value)) as? [String: Any] ?? [:]
        for name in none where all[name] == nil { all[name] = NSNull() }
        return String(decoding: try JSONSerialization.data(withJSONObject: all), as: UTF8.self)
    }
}

struct SettingsView: View {
    @EnvironmentObject private var app: AppModel

    var body: some View {
        List {
            Section {
                Button { app.choosesProfile = true } label: {
                    HStack {
                        Initial(name: app.someone?.name ?? "")
                        Text(app.someone?.name ?? "")
                        Spacer()
                        Text("Change").foregroundStyle(.secondary)
                    }
                }
                .foregroundStyle(.primary)
                if let computer = app.computer {
                    NavigationLink { ComputerView() } label: {
                        VStack(alignment: .leading) {
                            Label(computer.name, systemImage: "desktopcomputer")
                            Text(computer.answers ? "Answers · \(computer.detail)" : "Does not answer")
                                .font(.caption)
                                .foregroundStyle(computer.answers ? .green : .orange)
                        }
                    }
                } else {
                    Button("Pair with a computer", systemImage: "qrcode.viewfinder") {
                        app.pairs = true
                    }
                }
            }
            Section("This profile") {
                NavigationLink("Audio and subtitles") { LanguageSettings() }
                NavigationLink("Playback and quality") { PlaybackSettings() }
                NavigationLink("Suggestions") { SuggestionSettings() }
                NavigationLink("Watch sync") { SyncView() }
            }
            Section("This phone") {
                NavigationLink("Sources") { SitesView() }
                NavigationLink("Accounts and keys") { KeysView() }
                NavigationLink("Transfers and storage") { TransferSettings() }
            }
            Section {
                Text("This product uses the TMDB API but is not endorsed or certified by TMDB.")
                    .font(.footnote).foregroundStyle(.secondary)
            }
        }
        .scrollContentBackground(.hidden)
        .background(.page)
        .navigationTitle("Settings")
    }
}

/// The profile's settings on a page that saves every change at once.
private struct ProfileForm<Content: View>: View {
    @ViewBuilder let content: (Binding<ProfileSettings>) -> Content
    @EnvironmentObject private var app: AppModel
    @State private var settings: ProfileSettings?

    var body: some View {
        Form {
            if settings != nil {
                content(Binding(get: { settings ?? .init() }, set: save))
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .task(id: app.settings) { await read() }
    }

    private func read() async {
        guard let core = app.core else { return }
        settings = try? SettingsCoding.read(await offMain { try core.profileSettings() })
    }

    private func save(_ new: ProfileSettings) {
        guard new != settings, let text = try? SettingsCoding.write(new, none: ["region"]) else {
            return
        }
        settings = new
        let core = app.core!
        Task {
            do { try await offMain { try core.changeProfileSettings(changes: text) } } catch {
                app.report(error)
                await read()
            }
        }
    }
}

/// Languages in order, the most wanted first.
private struct LanguageList: View {
    let title: String
    var original = false
    @Binding var codes: [String]
    @EnvironmentObject private var app: AppModel

    var body: some View {
        Section(title) {
            ForEach(codes, id: \.self) { Text(name($0)) }
                .onDelete { places in
                    var left = codes
                    left.remove(atOffsets: places)
                    codes = left
                }
                .onMove { from, to in
                    var moved = codes
                    moved.move(fromOffsets: from, toOffset: to)
                    codes = moved
                }
            Menu("Add a language") {
                if original && !codes.contains("original") {
                    Button("Original") { codes += ["original"] }
                }
                ForEach(app.core.languages().filter { !codes.contains($0.code) }, id: \.code) {
                    language in Button(language.name) { codes += [language.code] }
                }
            }
        }
    }

    private func name(_ code: String) -> String {
        if code == "original" { return "Original" }
        return app.core.languages().first { $0.code == code }?.name ?? code
    }
}

private struct LanguageSettings: View {
    var body: some View {
        ProfileForm { settings in
            LanguageList(title: "Spoken, best first", original: true, codes: settings.audioLanguages)
            LanguageList(title: "Languages you understand", codes: settings.understood)
            Section("Subtitles") {
                Picker("Show", selection: settings.subtitles) {
                    Text("Off").tag("off")
                    Text("When needed").tag("auto")
                    Text("Forced only").tag("forced_only")
                    Text("Always").tag("always")
                }
                Toggle("Find missing ones online", isOn: settings.onlineSubtitles)
                Toggle("For the deaf and hard of hearing", isOn: settings.accessibility)
                Picker("Size", selection: settings.subtitleSize) {
                    ForEach([75, 100, 125, 150, 200], id: \.self) { Text("\($0)%").tag($0) }
                }
                Stepper(
                    "Raised by \(settings.wrappedValue.subtitleLift)%", value: settings.subtitleLift,
                    in: 0...90, step: 5)
            }
            LanguageList(title: "Subtitle languages, best first", codes: settings.subtitleLanguages)
            Toggle("Audio description", isOn: settings.audioDescription)
        }
        .navigationTitle("Audio and subtitles")
        .toolbar { EditButton() }
    }
}

private struct PlaybackSettings: View {
    var body: some View {
        ProfileForm { settings in
            Section("Quality") {
                Picker("Resolution", selection: settings.quality) {
                    Text("Auto").tag("auto")
                    Text("720p").tag("p720")
                    Text("1080p").tag("p1080")
                    Text("4K").tag("p2160")
                }
                Toggle("Nothing else", isOn: settings.insistQuality)
                    .disabled(settings.wrappedValue.quality == "auto")
                Picker("HDR", selection: settings.hdr) {
                    Text("Auto").tag("auto")
                    Text("Prefer").tag("prefer")
                    Text("Avoid").tag("avoid")
                }
            }
            Section("Playback") {
                Toggle("Play the next episode by itself", isOn: settings.autoplay)
                Toggle("Look up intros and credits", isOn: settings.onlineMarks)
                Picker("Picture", selection: settings.framing) {
                    Text("Fit").tag("fit")
                    Text("Fill").tag("fill")
                }
            }
            Section {
                Toggle("Prepare next episodes", isOn: settings.prepare)
                Toggle("New episodes", isOn: settings.notifyReleases)
                Toggle("Episodes that are ready", isOn: settings.notifyReady)
                Toggle("Finished downloads", isOn: settings.notifyDownloads)
            } header: { Text("Followed series and notifications") } footer: {
                Text("Preparing uses the phone's storage and battery, and only while Torflix is open.")
            }
        }
        .navigationTitle("Playback and quality")
    }
}

private struct SuggestionSettings: View {
    @EnvironmentObject private var app: AppModel
    @State private var imports = false
    @State private var picksModel = false
    @State private var busy: String?

    var body: some View {
        ProfileForm { settings in
            Section("Suggest") {
                Picker("Kind", selection: settings.format) {
                    Text("Both").tag("mixed")
                    Text("Series").tag("series")
                    Text("Movies").tag("movies")
                }
                Picker("Something different", selection: settings.explore) {
                    Text("Never").tag("never")
                    Text("Sometimes").tag("sometimes")
                    Text("Often").tag("often")
                }
            }
            Section("Genres you like") {
                ForEach(app.core.genres(), id: \.self) { genre in
                    let on = settings.wrappedValue.genres.contains(genre)
                    Button {
                        if on {
                            settings.wrappedValue.genres.removeAll { $0 == genre }
                        } else {
                            settings.wrappedValue.genres.append(genre)
                        }
                    } label: {
                        HStack {
                            Text(genre)
                            Spacer()
                            if on { Image(systemName: "checkmark") }
                        }
                    }
                    .foregroundStyle(.primary)
                }
            }
            Section {
                Button("Bring in a history…") { imports = true }
                Button("Choose a model file…") { picksModel = true }
                Button("Update the catalog of series") {
                    work("Reading the catalog…") { try $0.refreshCatalog() }
                }
                if let busy { HStack { ProgressView(); Text(busy) } }
            } footer: {
                Text(
                    "A history is what Netflix, IMDb, Letterboxd or Trakt export. The model and "
                        + "the catalog are optional: without them suggestions come from TMDB.")
            }
            .disabled(busy != nil)
            .fileImporter(
                isPresented: $imports, allowedContentTypes: [.commaSeparatedText, .json, .zip, .data],
                allowsMultipleSelection: true
            ) { picked in
                guard case .success(let files) = picked else { return }
                work("Reading the history…") { core in
                    try Self.copied(files) { try core.importHistory(paths: $0).said }
                }
            }
            .background {
                Color.clear.fileImporter(isPresented: $picksModel, allowedContentTypes: [.data]) {
                    picked in
                    guard case .success(let file) = picked else { return }
                    work("Reading the model…") { core in
                        try Self.copied([file]) { "It knows " + (try core.useModel(path: $0[0])) }
                    }
                }
            }
        }
        .navigationTitle("Suggestions")
    }

    private func work(_ what: String, _ call: @escaping @Sendable (Torflix) throws -> String) {
        let core = app.core!
        busy = what
        Task {
            do { app.say(try await offMain { try call(core) }) } catch { app.report(error) }
            busy = nil
        }
    }

    /// Files of other apps can be read only for a moment, through copies.
    private nonisolated static func copied(
        _ files: [URL], _ use: ([String]) throws -> String
    ) throws -> String {
        let folder = URL.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let copies = try files.map { file in
            let open = file.startAccessingSecurityScopedResource()
            defer { if open { file.stopAccessingSecurityScopedResource() } }
            let copy = folder.appending(path: file.lastPathComponent)
            try FileManager.default.copyItem(at: file, to: copy)
            return copy.path(percentEncoded: false)
        }
        return try use(copies)
    }
}

private struct ComputerView: View {
    @EnvironmentObject private var app: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var alone = false
    @State private var profiles: [ComputerProfile] = []

    var body: some View {
        Form {
            if let computer = app.computer {
                Section {
                    LabeledContent("Name", value: computer.name)
                    LabeledContent(computer.answers ? "Reached" : "Not reached", value: computer.detail)
                    Button("Ask again") { app.lookForComputer() }
                }
                Section {
                    Toggle("Use this phone only", isOn: Binding(get: { alone }, set: setAlone))
                } footer: {
                    Text(
                        "Normally the computer finds and torrents the films while it answers, and "
                            + "sends them here. With this on the phone does it by itself.")
                }
                Section("Watch as") {
                    Button("Read its profiles, sources and keys") {
                        app.attempt { try $0.takeOver() } then: { profiles = $0 }
                    }
                    ForEach(profiles, id: \.id) { profile in
                        Button(profile.name) {
                            app.attempt { try $0.watchAs(profile: profile) } then: { trouble in
                                app.say(trouble ?? "Watching as \(profile.name)")
                                await app.readProfiles()
                            }
                        }
                    }
                }
                Button("Forget this computer", role: .destructive) {
                    app.attempt { try $0.unpair() } then: { _ in dismiss() }
                }
            }
        }
        .navigationTitle("Computer").navigationBarTitleDisplayMode(.inline)
        .onAppear { alone = app.core.isAlone() }
    }

    private func setAlone(_ on: Bool) {
        alone = on
        app.attempt { try $0.setAlone(alone: on) }
    }
}

private struct SyncView: View {
    @EnvironmentObject private var app: AppModel
    @State private var state: SyncState?
    @State private var code = ""
    @State private var server = ""
    @State private var ours: String?
    /// Of the titles that differ, those that stay as they are here.
    @State private var keepHere: Set<String> = []
    @State private var devices: [SyncDevice] = []

    var body: some View {
        Form {
            if let state {
                Section { Text(state.summary) }
                if state.on { on(state) } else { off }
            }
        }
        .navigationTitle("Watch sync").navigationBarTitleDisplayMode(.inline)
        .task(id: app.settings) { await read() }
    }

    private func read() async {
        let core = app.core!
        state = try? await offMain { try core.syncState() }
    }

    @ViewBuilder private var off: some View {
        Section {
            TextField("Code from another device", text: $code)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
            TextField("Its server, if it has one of its own", text: $server)
                .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
            Button("Join") {
                let (code, server) = (code, server.isEmpty ? nil : server)
                app.attempt { try $0.enterSyncCode(code: code, server: server) }
            }
            .disabled(code.isEmpty)
        } footer: { Text("Another device gives out a code under Settings, Sync, Add a device.") }
        Button("Start sync with this phone") {
            let server = server.isEmpty ? nil : server
            app.attempt { try $0.startSync(server: server) }
        }
    }

    private func keeps(_ key: String) -> Binding<Bool> {
        Binding(
            get: { keepHere.contains(key) },
            set: { here in
                if here { keepHere.insert(key) } else { keepHere.remove(key) }
            })
    }

    @ViewBuilder private func on(_ state: SyncState) -> some View {
        if let review = state.reviewing {
            Section("Both have a history") {
                Text(
                    "\(review.onlyHere) titles only here, \(review.onlyThere) only there, "
                        + "\(review.differ.count) that differ. Join them if both are yours: it "
                        + "cannot be undone.")
                ForEach(review.differ, id: \.key) { title in
                    Picker(title.title, selection: keeps(title.key)) {
                        Text("The others: \(title.there)").tag(false)
                        Text("This phone: \(title.here)").tag(true)
                    }
                }
                Button("Join them") {
                    let here = Array(keepHere)
                    app.attempt { try $0.finishSyncReview(keepHere: here) }
                }
            }
        }
        ForEach(state.conflicts, id: \.key) { conflict in
            Section(conflict.title) {
                Button("This phone: \(conflict.here)") {
                    app.attempt { try $0.settleSync(key: conflict.key, keepHere: true) }
                }
                Button("The others: \(conflict.there)") {
                    app.attempt { try $0.settleSync(key: conflict.key, keepHere: false) }
                }
            }
        }
        Section {
            Button("Sync now") { app.attempt { try $0.syncNow() } }
            Toggle(
                "Pause",
                isOn: Binding(
                    get: { state.paused },
                    set: { paused in app.attempt { try $0.pauseSync(paused: paused) } }))
            LabeledContent("Server", value: state.server)
        }
        Section("Devices") {
            Button("Add a device") { app.attempt { try $0.syncCode() } then: { ours = $0 } }
            if let ours { Text(ours).textSelection(.enabled).font(.footnote.monospaced()) }
            Button("List them") { app.attempt { try $0.syncDevices() } then: { devices = $0 } }
            ForEach(devices, id: \.id) { device in
                Text(device.name + (device.this ? " (this phone)" : ""))
                    .swipeActions {
                        if !device.this {
                            Button("Remove", role: .destructive) {
                                app.attempt { try $0.removeSyncDevice(id: device.id) } then: { _ in
                                    devices.removeAll { $0.id == device.id }
                                }
                            }
                        }
                    }
            }
        }
        Button("Turn sync off here", role: .destructive) { app.attempt { try $0.stopSync() } }
    }
}

private struct SitesView: View {
    @EnvironmentObject private var app: AppModel
    @State private var sites: [Site] = []
    @State private var label = ""
    @State private var address = ""
    @State private var key = ""
    @State private var kind = "program"

    var body: some View {
        Form {
            Section {
                ForEach(sites, id: \.label) { site in
                    Toggle(
                        isOn: Binding(
                            get: { site.on },
                            set: { on in change { try $0.setSite(label: site.label, on: on) } })
                    ) {
                        VStack(alignment: .leading) {
                            Text(site.label)
                            Text([site.address, site.health].filter { !$0.isEmpty }.joined(separator: " · "))
                                .font(.caption).foregroundStyle(.secondary).lineLimit(2)
                        }
                    }
                    .disabled(site.feed)
                }
                .onDelete { places in
                    let gone = places.map { sites[$0].label }
                    change { core in for label in gone { try core.removeSite(label: label) } }
                }
                .onMove { from, to in
                    guard let from = from.first else { return }
                    let (label, to) = (sites[from].label, UInt32(to > from ? to - 1 : to))
                    change { try $0.moveSite(label: label, place: to) }
                }
                if sites.isEmpty {
                    Text("None yet. Pairing with your computer brings its own.")
                        .foregroundStyle(.secondary)
                }
            } header: { Text("Asked in this order") }
            Section("Add") {
                Picker("Kind", selection: $kind) {
                    Text("Jackett or Prowlarr").tag("program")
                    Text("Torznab indexer").tag("indexer")
                    Text("RSS feed").tag("feed")
                }
                if kind != "program" { TextField("Name", text: $label) }
                TextField("Address", text: $address)
                    .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
                if kind != "feed" { SecureField("API key", text: $key) }
                Button("Add", action: add).disabled(address.isEmpty)
            }
            ArchiveToggle()
        }
        .navigationTitle("Sources").navigationBarTitleDisplayMode(.inline)
        .toolbar { EditButton() }
        .task(id: app.settings) {
            let core = app.core!
            sites = (try? await offMain { core.sites() }) ?? []
        }
    }

    private func change(_ call: @escaping @Sendable (Torflix) throws -> Void) {
        app.attempt(call)
    }

    private func add() {
        let (kind, label, address, key) = (kind, label, address, key)
        app.attempt { core -> String in
            switch kind {
            case "program":
                "Connected: \(try core.connectProgram(address: address, key: key)) indexers"
            case "indexer":
                try { try core.addIndexer(label: label, url: address, key: key); return "Added" }()
            default: try { try core.addFeed(label: label, url: address); return "Added" }()
            }
        } then: { said in
            app.say(said)
            (self.label, self.address, self.key) = ("", "", "")
        }
    }
}

/// The phone's settings on a page that saves every change at once.
private struct DeviceForm<Content: View>: View {
    @ViewBuilder let content: (Binding<DeviceSettings>) -> Content
    @EnvironmentObject private var app: AppModel
    @State private var settings: DeviceSettings?

    var body: some View {
        Group {
            if settings != nil {
                content(Binding(get: { settings ?? .init() }, set: save))
            } else {
                // Something has to be there for the reading to begin.
                ProgressView()
            }
        }
        .task(id: app.settings) {
            let core = app.core!
            settings = try? SettingsCoding.read(await offMain { try core.deviceSettings() })
        }
    }

    private func save(_ new: DeviceSettings) {
        guard new != settings, let text = try? SettingsCoding.write(new) else { return }
        settings = new
        app.attempt { try $0.changeDeviceSettings(changes: text) }
    }
}

private struct ArchiveToggle: View {
    var body: some View {
        Section {
            DeviceForm { settings in Toggle("Internet Archive", isOn: settings.archiveSearch) }
        } footer: { Text("Films in the public domain.") }
    }
}

private struct TransferSettings: View {
    var body: some View {
        Form {
            DeviceForm { settings in
                Section {
                    Toggle("This phone may torrent", isOn: settings.torrentsAllowed)
                } footer: {
                    Text(
                        "Everybody who shares the same film then sees this phone's internet "
                            + "address. Your computer torrents by its own settings.")
                }
                Section("Limits, for this phone") {
                    Stepper(
                        "Download " + limit(settings.wrappedValue.downloadLimitMbps),
                        value: settings.downloadLimitMbps, in: 0...1000, step: 10)
                    Stepper(
                        "Upload " + limit(settings.wrappedValue.uploadLimitMbps),
                        value: settings.uploadLimitMbps, in: 0...1000, step: 1)
                }
                Section("Storage") {
                    Picker("Streamed films keep", selection: settings.cacheLimitMib) {
                        ForEach([477, 954, 1907, 3815, 7629], id: \.self) { size in
                            Text("\((Double(size) * 1.048576 / 1000).formatted(.number.precision(.fractionLength(0...1)))) GB")
                                .tag(size)
                        }
                    }
                }
            }
        }
        .navigationTitle("Transfers and storage").navigationBarTitleDisplayMode(.inline)
    }

    private func limit(_ mbps: Int) -> String { mbps == 0 ? "unlimited" : "\(mbps) Mbit/s" }
}

private struct KeysView: View {
    @EnvironmentObject private var app: AppModel
    @State private var keys: Keys?
    @State private var tmdb = ""
    @State private var subdl = ""
    @State private var user = ""
    @State private var password = ""

    var body: some View {
        Form {
            Section {
                state("TMDB", keys?.tmdb)
                SecureField("API read access token", text: $tmdb)
                save(tmdb.isEmpty && keys?.tmdb == true ? "Remove" : "Save") { [tmdb] in
                    try $0.setTmdb(token: tmdb)
                }
                Link("Get one", destination: URL(string: "https://www.themoviedb.org/settings/api")!)
            } footer: { Text("Needed to search for movies and series.") }
            Section("Subtitles") {
                state("SubDL", keys?.subdl)
                SecureField("SubDL key", text: $subdl)
                save(subdl.isEmpty && keys?.subdl == true ? "Remove" : "Save") { [subdl] in
                    try $0.setSubdl(key: subdl)
                }
            }
            if keys?.opensubtitlesPossible == true {
                Section("OpenSubtitles") {
                    state("Account", keys?.opensubtitles)
                    TextField("User name", text: $user).textInputAutocapitalization(.never)
                    SecureField("Password", text: $password)
                    save("Save") { [user, password] in
                        try $0.setOpensubtitles(user: user, password: password)
                    }
                }
            }
        }
        .navigationTitle("Accounts and keys").navigationBarTitleDisplayMode(.inline)
        .task(id: app.settings) {
            let core = app.core!
            keys = try? await offMain { core.keys() }
        }
    }

    private func state(_ name: String, _ saved: Bool?) -> some View {
        LabeledContent(name, value: saved == true ? "Saved" : "Not set")
    }

    private func save(_ name: String, _ call: @escaping @Sendable (Torflix) throws -> Void) -> some View {
        Button(name) {
            app.attempt(call) { _ in
                (tmdb, subdl, user, password) = ("", "", "", "")
                app.say("Saved")
            }
        }
    }
}
