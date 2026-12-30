import SwiftUI
import UserNotifications

/// The Rust side blocks, which Swift's own threads must not.
func offMain<T: Sendable>(
    _ call: @escaping @Sendable () throws -> T
) async throws -> T {
    try await withCheckedThrowingContinuation { done in
        DispatchQueue.global(qos: .userInitiated).async {
            done.resume(with: Result(catching: call))
        }
    }
}

/// Tells the screens what the Rust side did by itself, on any thread.
private final class Relay: Watcher, @unchecked Sendable {
    weak var app: AppModel?

    func changed(what: Change) {
        Task { @MainActor in app?.changed(what) }
    }

    func notify(title: String, body: String) {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        UNUserNotificationCenter.current().add(
            UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil))
    }
}

/// Everything the screens share.
@MainActor
final class AppModel: ObservableObject {
    enum Phase {
        case starting
        case failed(String)
        case running
    }

    enum Tab: Hashable { case home, discover, downloads, activity, settings }

    @Published private(set) var phase = Phase.starting
    @Published private(set) var profiles: [Someone] = []
    @Published var choosesProfile = false
    /// The profile whose review was told of.
    private var toldOfReview: Int64?
    @Published var pairs = false
    @Published var tab = Tab.home
    /// Counted up when what a screen shows of it may be another.
    @Published private(set) var library = 0
    @Published private(set) var downloads = 0
    @Published private(set) var activity = 0
    @Published private(set) var settings = 0
    @Published private(set) var computerChanges = 0
    @Published private(set) var computer: ComputerState?
    @Published private(set) var unread: UInt32 = 0
    /// One sentence over the screen, for a moment.
    @Published var notice: String?
    /// The library title whose movie or episode is being looked for.
    @Published var matches: Card?
    /// The phone would torrent by itself: whether it may is asked once.
    @Published var asksToTransfer: String?
    private var afterAllowed: (() -> Void)?
    private var noticeEnds: Task<Void, Never>?
    private var pending: Set<Change> = []
    private var shown: [Target] = []

    let player = Player()
    private(set) var core: Torflix!
    private let relay = Relay()

    var someone: Someone? { profiles.first(where: \.current) }

    init() {
        player.app = self
        relay.app = self
        Task { await start() }
    }

    private func start() async {
        let relay = relay
        let height = Int(UIScreen.main.nativeBounds.width)
        let name = UIDevice.current.name
        // For the Simulator, whose films come from a program on the Mac.
        let peers = ProcessInfo.processInfo.environment["TORFLIX_PEERS"] ?? ""
        do {
            core = try await offMain {
                let support = URL.applicationSupportDirectory
                var downloads = support.appending(path: "downloads")
                try FileManager.default.createDirectory(
                    at: downloads, withIntermediateDirectories: true)
                // Films can be fetched again: they are no part of a backup.
                var values = URLResourceValues()
                values.isExcludedFromBackup = true
                try downloads.setResourceValues(values)
                return try Torflix(
                    start: Start(
                        data: support.path(percentEncoded: false),
                        cache: URL.cachesDirectory.path(percentEncoded: false),
                        downloads: downloads.path(percentEncoded: false),
                        documents: URL.documentsDirectory.path(percentEncoded: false),
                        phoneName: name,
                        screenHeight: UInt32(height),
                        peers: peers.split(separator: ",").map(String.init),
                        keychain: true
                    ),
                    watcher: relay)
            }
            await readProfiles()
            choosesProfile = someone == nil
            phase = .running
            computer = core.computer()
            lookForComputer()
        } catch {
            phase = .failed(error.words)
        }
    }

    func phase(_ phase: ScenePhase) {
        guard let core else { return }
        switch phase {
        case .active:
            Task.detached { core.woke() }
            lookForComputer()
        case .background: Task.detached { core.sleeps() }
        default: break
        }
    }

    fileprivate func changed(_ what: Change) {
        // Many come at once: the screens read again once for all of them.
        let first = pending.isEmpty
        pending.insert(what)
        guard first else { return }
        Task {
            try? await Task.sleep(for: .milliseconds(300))
            let all = pending
            pending = []
            if all.contains(.library) { library += 1 }
            if all.contains(.downloads) { downloads += 1 }
            if all.contains(.activity) { activity += 1 }
            if all.contains(.settings) {
                settings += 1
                await tellOfReview()
            }
            if all.contains(.computer) {
                computer = core?.computer()
                computerChanges += 1
            }
        }
    }

    /// Nothing is shared before the viewer said how two histories go
    /// together, and only a page of the settings asks for that.
    private func tellOfReview() async {
        guard let core, let someone else { return }
        let state = try? await offMain { try core.syncState() }
        guard state?.reviewing != nil else {
            if toldOfReview == someone.id { toldOfReview = nil }
            return
        }
        if toldOfReview != someone.id {
            toldOfReview = someone.id
            say(
                "\(someone.name) has a history here and on your other devices. Settings, Watch "
                    + "sync asks how to join them.")
        }
    }

    func readProfiles() async {
        guard let core else { return }
        profiles = (try? await offMain { try core.profiles() }) ?? []
        await tellOfReview()
    }

    func use(_ profile: Someone) {
        attempt {
            try $0.useProfile(id: profile.id)
        } then: { _ in
            await self.readProfiles()
            self.choosesProfile = false
        }
    }

    func lookForComputer() {
        guard let core, computer != nil else { return }
        Task { computer = try? await offMain { core.lookForComputer() } }
    }

    /// A suggestion was in sight.
    func saw(_ target: Target) {
        guard let core else { return }
        let first = shown.isEmpty
        shown.append(target)
        guard first else { return }
        Task {
            try? await Task.sleep(for: .seconds(2))
            let all = shown
            shown = []
            try? await offMain { try core.saw(targets: all) }
        }
    }

    func seen(unread: UInt32) { self.unread = unread }

    /// Do something with the Rust side, and say why it did not work.
    func attempt<T: Sendable>(
        _ call: @escaping @Sendable (Torflix) throws -> T,
        then: ((T) async -> Void)? = nil
    ) {
        guard let core else { return }
        Task {
            do {
                let answer = try await offMain { try call(core) }
                await then?(answer)
            } catch {
                report(error)
            }
        }
    }

    func say(_ text: String) {
        notice = text
        noticeEnds?.cancel()
        noticeEnds = Task {
            try? await Task.sleep(for: .seconds(max(4, Double(text.count) / 16)))
            if !Task.isCancelled { notice = nil }
        }
    }

    /// `again` is done once the phone may torrent, if that was missing.
    func report(_ error: Error, again: (() -> Void)? = nil) {
        switch error as? PhoneError {
        case .Cancelled: break
        case .TransfersOff(let why):
            afterAllowed = again
            asksToTransfer = why
        default: say(error.words)
        }
    }

    func allowTransfers() {
        let again = afterAllowed
        attempt { try $0.allowTransfers() } then: { _ in again?() }
    }

    func askForNotifications() {
        UNUserNotificationCenter.current()
            .requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }
}

extension Error {
    /// The Rust side's own words, or the system's.
    var words: String {
        switch self as? PhoneError {
        case .Failed(let words), .Cancelled(let words), .TransfersOff(let words),
            .ChooseFile(let words):
            words
        case nil: localizedDescription
        }
    }
}
