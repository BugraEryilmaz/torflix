import AetherEngine
import Combine
import MediaPlayer
import SwiftUI

/// One film at a time: finds and opens it, plays it, follows how far it was
/// watched, and goes on to the next episode.
@MainActor
final class Player: ObservableObject {
    enum Phase: Equatable {
        case idle
        /// Finding and opening it, up to the first picture.
        case opening
        case playing
        case failed(String)
    }

    @Published private(set) var phase = Phase.idle
    /// The player is on the screen.
    @Published var isPresented = false
    /// What is being played or opened.
    @Published private(set) var title = ""
    @Published private(set) var detail = ""
    @Published private(set) var poster: String?
    /// What is being done to open it.
    @Published private(set) var status = ""
    @Published private(set) var info: PlaybackInfo?
    @Published private(set) var figures: Figures?
    @Published private(set) var marks: Marks?
    @Published private(set) var next: Next?
    /// The viewer watches the credits to their end.
    @Published var staysForCredits = false
    /// It has waited for data for long.
    @Published private(set) var stuck = false
    /// How late the subtitles show, in seconds.
    @Published private(set) var subtitleDelay = 0.0
    @Published var subtitleSize = 100
    @Published var fill = false { didSet { frame() } }

    let engine: AetherEngine
    /// The film in a small window over other apps.
    let window: PictureInPictureSession
    @Published private(set) var windowIsPossible = false

    weak var app: AppModel?
    private var page: TitlePage?
    private var opening: Opening?
    private(set) var playback: Playback?
    private var reader: FilmReader?
    private var work: Task<Void, Never>?
    private var follow: Task<Void, Never>?
    private var subtitles: Task<Void, Never>?
    private var changes: Set<AnyCancellable> = []
    /// Its first picture was shown.
    private var pictured = false
    private var tracksChosen = false
    /// Subtitle files that came before the engine had the film: it starts
    /// with a list of its own.
    private var early: [SubtitleFile]? = []
    private var ended = false
    private var replaced = 0

    init() {
        do {
            engine = try AetherEngine()
        } catch {
            fatalError("The player engine does not start: \(error)")
        }
        // There is no AVPlayerViewController here to start the audio session.
        engine.nativeAudioSessionActivationEnabled = true
        // Nor to put the film and its buttons on the lock screen and in
        // Control Center.
        engine.ownsVideoNowPlayingSession = true
        engine.ownsVideoNowPlayingCommands = true
        engine.ownsSoftwareNowPlaying = true
        engine.ownsAudioNowPlaying = true
        window = PictureInPictureSession(engine: engine)
        window.canStartAutomaticallyFromInline = true
        window.onRestoreUserInterface = { [weak self] done in
            self?.isPresented = true
            done(true)
        }
        window.$isPossible.assign(to: &$windowIsPossible)
        engine.$errorInfo
            .compactMap { $0?.message }
            .sink { [weak self] message in self?.broke(message) }
            .store(in: &changes)
        engine.$state
            .removeDuplicates()
            .sink { [weak self] state in
                UIApplication.shared.isIdleTimerDisabled = state == .playing
                if state == .ended { self?.reachedEnd() }
            }
            .store(in: &changes)
        engine.$audioTracks.combineLatest(engine.$subtitleTracks)
            .receive(on: RunLoop.main)
            .sink { [weak self] _ in self?.chooseTracks() }
            .store(in: &changes)
    }

    // MARK: Opening

    /// Play what a card stands for.
    func play(_ card: Card, fromStart: Bool = false) {
        if let kept = card.kept, !kept.isEmpty {
            start(card.title, card.detail, card.poster) { core, opening, _ in
                (try core.playKept(card: card, opening: opening), nil)
            }
        } else if let target = card.target, !target.series || target.episode != nil {
            play(target, fromStart: fromStart)
        } else if let work = card.work {
            start(card.title, card.detail, card.poster) { core, opening, _ in
                (try core.playWork(work: work, fromStart: fromStart, opening: opening), nil)
            }
        }
    }

    func play(_ target: Target, fromStart: Bool = false) {
        let detail = target.season.flatMap { season in
            target.episode.map { "S\(season) E\($0)" }
        }
        start(target.name, detail ?? "", target.poster) { core, _, relay in
            let page = try core.openTitle(target: target, listener: relay)
            relay.follow(page)
            return (try page.play(fromStart: fromStart), page)
        }
    }

    /// Play from a title's open page: the best way, or `how`.
    func play(
        _ target: Target, on page: TitlePage, title: String, poster: String?,
        fromStart: Bool = false,
        how: (@Sendable (TitlePage) throws -> Playback)? = nil
    ) {
        let detail = target.season.flatMap { season in
            target.episode.map { "S\(season) E\($0)" }
        }
        start(title, detail ?? "", poster) { _, _, relay in
            relay.follow(page)
            return (try how?(page) ?? page.play(fromStart: fromStart), page)
        }
    }

    func playDownload(_ row: DownloadRow) {
        start(row.title, "", row.poster) { core, opening, _ in
            (try core.playDownload(id: row.id, opening: opening), nil)
        }
    }

    private typealias Open =
        @Sendable (Torflix, Opening, StatusRelay) throws -> (Playback, TitlePage?)

    private func start(
        _ title: String, _ detail: String, _ poster: String?, _ open: @escaping Open
    ) {
        guard let core = app?.core else { return }
        close(dismissing: false)
        (self.title, self.detail, self.poster) = (title, detail, poster)
        (phase, status, replaced) = (.opening, "Opening", 0)
        isPresented = true
        let (opening, relay) = (Opening(), StatusRelay(self))
        self.opening = opening
        work = Task {
            do {
                let (playback, page) = try await offMain { try open(core, opening, relay) }
                guard !Task.isCancelled else { return Self.release(playback, nil) }
                self.page = page
                try await begin(playback)
            } catch {
                guard !Task.isCancelled else { return }
                self.page = relay.page ?? self.page
                switch error as? PhoneError {
                case .Cancelled: close()
                case .ChooseFile:
                    // The page keeps the files there are to choose from.
                    self.page = nil
                    close()
                    app?.say("Choose the file under Sources on its page")
                case .TransfersOff:
                    close()
                    app?.report(error) { self.start(title, detail, poster, open) }
                default: phase = .failed(error.words)
                }
            }
        }
    }

    /// What the page does to open it, for the opening screen.
    fileprivate func says(_ status: String) {
        if phase == .opening && !status.isEmpty { self.status = status }
    }

    fileprivate func opens(_ page: TitlePage) {
        if phase == .opening && playback == nil { self.page = page }
    }

    private func begin(_ playback: Playback) async throws {
        self.playback = playback
        let info = playback.info()
        (self.info, title, detail) = (info, info.title, info.detail)
        poster = info.poster ?? poster
        (subtitleSize, fill) = (Int(info.subtitleSize), info.fill)
        (pictured, tracksChosen, ended, stuck) = (false, false, false, false)
        (marks, next, staysForCredits, subtitleDelay) = (nil, nil, false, 0)
        early = []
        status = info.fromComputer ? "Your computer sends it" : "Starting"
        let (reader, files) = try await offMain {
            (try FilmReader(film: playback.film(), main: true), playback.subtitleFiles())
        }
        guard !Task.isCancelled else { return Self.release(playback, reader) }
        self.reader = reader
        follow = Task { await following(playback) }
        subtitles = Task { await waitForSubtitles(playback) }
        await showOnLockScreen(info)
        var options = LoadOptions()
        options.preferredAudioLanguages = info.audioLanguages
        options.prepareNativeSubtitles = true
        options.externalSubtitles = files.map(\.track)
        try await engine.load(
            source: .custom(reader, formatHint: nil),
            startPosition: info.start > 1 ? info.start : nil, options: options)
        guard !Task.isCancelled else { return }
        for file in early ?? [] { _ = engine.addExternalSubtitleTrack(file.track) }
        early = nil
        frame()
        engine.play()
        if let notice = info.notice { app?.say(notice) }
        next = try? await offMain { try playback.next() }
    }

    private func showOnLockScreen(_ info: PlaybackInfo) async {
        var shown: [String: Any] = [
            MPMediaItemPropertyTitle: info.detail.isEmpty ? info.title : info.detail
        ]
        if !info.detail.isEmpty { shown[MPMediaItemPropertyArtist] = info.title }
        if let core = app?.core, let path = info.poster,
            let image = try? await offMain({
                core.poster(path: path).flatMap { UIImage(contentsOfFile: $0)?.preparingForDisplay() }
            })
        {
            shown[MPMediaItemPropertyArtwork] = MPMediaItemArtwork(boundsSize: image.size) {
                @Sendable _ in image
            }
        }
        engine.setNowPlayingInfo(shown)
    }

    // MARK: While it plays

    /// Twice a second: how far it is, whether it waits, and how its transfer
    /// goes.
    private func following(_ playback: Playback) async {
        var (waiting, turn) = (0.0, 0)
        while !Task.isCancelled {
            try? await Task.sleep(for: .milliseconds(500))
            guard !Task.isCancelled else { return }
            turn += 1
            if engine.hasFirstFrameReadyForDisplay && !pictured {
                pictured = true
                phase = .playing
                Task { await readMarks(playback) }
                Task { await lookOnline(playback) }
            }
            if pictured && !ended && engine.state != .ended {
                let paused = engine.state != .playing || engine.isBuffering
                playback.observe(
                    time: engine.currentTime, duration: engine.duration > 0 ? engine.duration : nil,
                    paused: paused)
            }
            let starving = !pictured || engine.isBuffering
            waiting = starving && engine.state != .paused ? waiting + 0.5 : 0
            stuck = waiting >= 15
            if turn.isMultiple(of: 2) {
                let film = try? playback.film()
                let read = try? await offMain { film?.figures(starving: starving) }
                guard !Task.isCancelled else { return }
                figures = read ?? figures
                if !pictured, let figures { status = figures.summary }
            }
            // Nobody sends it, and it never began: another source is tried.
            if !pictured && waiting >= 45 && figures?.stalled != false && page != nil && replaced < 3 {
                return tryAnother(because: "nobody sends it now")
            }
        }
    }

    private func readMarks(_ playback: Playback) async {
        let (duration, chapters) = (
            engine.duration,
            engine.mediaChapters.map { Chapter(at: $0.startSeconds, title: $0.name) }
        )
        guard duration > 0 else { return }
        let marks = try? await offMain { playback.marks(duration: duration, chapters: chapters) }
        if playback === self.playback { self.marks = marks }
    }

    func seek(to seconds: Double) {
        playback?.seeked()
        Task { await engine.seek(to: min(max(0, seconds), max(0, engine.duration - 1))) }
    }

    func skip(_ seconds: Double) { seek(to: engine.currentTime + seconds) }

    private func frame() { engine.videoGravity = fill ? .resizeAspectFill : .resizeAspect }

    // MARK: Tracks and subtitles

    private var tracks: [Track] {
        let audio = engine.audioTracks.map {
            Track($0, audio: true, selected: $0.id == engine.activeAudioTrackIndex)
        }
        let subtitles = engine.subtitleTracks.map {
            Track(
                $0, audio: false,
                selected: engine.isSubtitleActive && $0.id == engine.activeSubtitleTrackIndex)
        }
        return audio + subtitles
    }

    private func chooseTracks() {
        guard let playback, !engine.audioTracks.isEmpty, phase != .idle else { return }
        let tracks = tracks
        if !tracksChosen {
            tracksChosen = true
            let choice = playback.chooseTracks(tracks: tracks)
            if let audio = choice.audio, Int(audio) != engine.activeAudioTrackIndex {
                engine.selectAudioTrack(index: Int(audio))
            }
            show(choice.subtitle)
        } else if let audio = engine.activeAudioTrackIndex,
            let choice = playback.followAudio(tracks: tracks, audio: Int64(audio))
        {
            show(choice.subtitle)
        }
    }

    private func show(_ subtitle: Int64?) {
        guard let subtitle else { return engine.clearSubtitle() }
        engine.selectSubtitleTrack(index: Int(subtitle))
        guard let playback, let track = tracks.first(where: { !$0.audio && $0.id == subtitle })
        else { return }
        Task {
            let delay = try? await offMain { playback.subtitleDelay(track: track) }
            setDelay(Double(delay ?? 0) / 1000)
        }
    }

    func choose(audio: TrackInfo) {
        engine.selectAudioTrack(index: audio.id)
        guard let playback else { return }
        // Subtitles go with the language that is spoken.
        if let choice = playback.followAudio(tracks: tracks, audio: Int64(audio.id)) {
            show(choice.subtitle)
        }
    }

    func choose(subtitle: TrackInfo?) {
        playback?.subtitlesChosen()
        show(subtitle.map { Int64($0.id) })
    }

    var shownSubtitle: Track? { tracks.first { !$0.audio && $0.selected } }

    func delaySubtitles(by seconds: Double) {
        setDelay(((subtitleDelay + seconds) * 10).rounded() / 10)
        guard let playback, let track = shownSubtitle else { return }
        let delay = Int64((subtitleDelay * 1000).rounded())
        Task {
            try? await offMain { try playback.saveSubtitleDelay(track: track, delayMs: delay) }
        }
    }

    private func setDelay(_ seconds: Double) {
        subtitleDelay = seconds
        engine.setSoftwareSubtitleDelay(seconds)
    }

    /// Use the tracks of now for every episode of the series.
    func keepTracks() {
        guard let playback else { return }
        let (audio, subtitle) = (tracks.first { $0.audio && $0.selected }, shownSubtitle)
        app?.attempt { _ in
            if let audio { try playback.keepAudio(track: audio) }
            try playback.keepSubtitles(track: subtitle)
        } then: { [weak self] _ in self?.app?.say("Kept for every episode of this series") }
    }

    /// The files that came with the film, as they arrive.
    private func waitForSubtitles(_ playback: Playback) async {
        let relay = SubtitleRelay { [weak self] file in
            guard let self, playback === self.playback else { return }
            if early != nil {
                early?.append(file)
            } else {
                _ = engine.addExternalSubtitleTrack(file.track)
            }
        }
        try? await offMain { playback.waitForSubtitles(listener: relay) }
    }

    /// Subtitles the viewer needs and the film lacks.
    private func lookOnline(_ playback: Playback) async {
        // The film's own may still be on their way.
        try? await Task.sleep(for: .seconds(6))
        guard playback === self.playback else { return }
        let tracks = tracks
        let found = try? await offMain { try playback.lookForSubtitles(tracks: tracks) }
        if let file = found ?? nil, playback === self.playback { add(file) }
    }

    /// Show subtitles that were fetched.
    func add(_ file: SubtitleFile) {
        let track = engine.addExternalSubtitleTrack(file.track)
        show(Int64(track.id))
    }

    // MARK: Ending

    private func broke(_ message: String) {
        // The Rust side knows why; the engine only saw a read fail.
        let why = reader?.lastError ?? message
        if !pictured && page != nil && replaced < 3 { return tryAnother(because: why) }
        phase = .failed(why)
    }

    /// Whether the page can look for another source.
    var canTryAnother: Bool { page != nil && playback != nil }

    /// This source does not play: find another and play it from here.
    func tryAnother(because why: String) {
        guard let page, let playback else { return }
        replaced += 1
        stopEngine()
        phase = .opening
        status = "Finding another source"
        let reader = reader
        self.reader = nil
        work = Task {
            do {
                let another = try await offMain {
                    reader?.close()
                    return try page.replace(playback: playback, why: why)
                }
                guard !Task.isCancelled else { return Self.release(another, nil) }
                try await begin(another)
            } catch {
                guard !Task.isCancelled else { return }
                phase = .failed(error.words)
            }
        }
    }

    private func reachedEnd() {
        guard pictured, !ended else { return }
        ended = true
        if let next, info?.autoplay == true, !staysForCredits { return goOn(to: next, natural: true) }
        close(natural: true)
    }

    /// The next episode, now.
    func playNext() {
        guard let next else { return }
        // Over the credits this one was seen.
        let seen = marks.map { engine.currentTime >= $0.credits } ?? false
        goOn(to: next, natural: seen)
    }

    private func goOn(to next: Next, natural: Bool) {
        let card = next.card
        close(natural: natural, dismissing: false)
        play(card)
    }

    private func stopEngine() {
        work?.cancel()
        follow?.cancel()
        subtitles?.cancel()
        engine.stop()
        (figures, stuck) = (nil, false)
    }

    /// Stop, and save how far it came. `natural` says that it was seen to
    /// its end.
    func close(natural: Bool = false, dismissing: Bool = true) {
        opening?.cancel()
        let page = page
        if phase == .opening, let page { DispatchQueue.global().async { page.stop() } }
        stopEngine()
        if let playback { Self.release(playback, reader, natural: natural) }
        (opening, self.page, playback, reader, info) = (nil, nil, nil, nil, nil)
        phase = .idle
        if dismissing { isPresented = false }
    }

    /// Stopping a torrent engine or a connection can take a second.
    private static func release(_ playback: Playback, _ reader: FilmReader?, natural: Bool = false) {
        DispatchQueue.global().async {
            reader?.close()
            playback.finish(natural: natural)
        }
    }
}

/// Follows what a page does while the film is found and opened.
final class StatusRelay: PageListener, @unchecked Sendable {
    private weak var player: Player?
    private let lock = NSLock()
    /// Not kept by this: the page keeps its listener.
    private weak var opened: TitlePage?

    @MainActor init(_ player: Player) { self.player = player }

    var page: TitlePage? { lock.withLock { opened } }

    /// Any thread.
    func follow(_ page: TitlePage) {
        lock.withLock { opened = page }
        // A page that was open tells its own screen: it is asked instead.
        Task { @MainActor [weak player] in
            player?.opens(page)
            while let player, player.phase == .opening, player.playback == nil {
                player.says(page.status())
                try? await Task.sleep(for: .milliseconds(300))
            }
        }
    }

    func changed() {
        guard let page else { return }
        Task { @MainActor in player?.says(page.status()) }
    }
}

private final class SubtitleRelay: SubtitleListener, @unchecked Sendable {
    private let take: @MainActor (SubtitleFile) -> Void

    init(_ take: @escaping @MainActor (SubtitleFile) -> Void) { self.take = take }

    func found(file: SubtitleFile) {
        Task { @MainActor in take(file) }
    }
}

extension SubtitleFile {
    fileprivate var track: ExternalSubtitleTrack {
        ExternalSubtitleTrack(url: URL(filePath: path), name: name, language: language)
    }
}

extension Track {
    fileprivate init(_ info: TrackInfo, audio: Bool, selected: Bool) {
        self.init(
            id: Int64(info.id), audio: audio, language: info.language, title: info.name,
            forced: info.isForced, default: info.isDefault, selected: selected,
            hearingImpaired: info.isHearingImpaired, visualImpaired: info.isVisualImpaired,
            external: info.isExternal)
    }
}
