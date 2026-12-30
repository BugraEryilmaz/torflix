import AetherEngine
import Combine
import MediaPlayer
import UIKit

/// One film at a time: opens it from a link, plays it, and tells how its
/// transfer goes.
@MainActor
final class Player: ObservableObject {
    enum Phase: Equatable {
        case idle
        case opening
        case open(name: String)
    }

    @Published private(set) var phase = Phase.idle
    @Published private(set) var figures: Figures?
    @Published private(set) var error: String?

    let engine: AetherEngine
    /// The film in a small window over other apps.
    let window: PictureInPictureSession
    @Published private(set) var windowIsPossible = false
    private var opening: Opening?
    private var film: PhoneFilm?
    private var reader: FilmReader?
    private var work: Task<Void, Never>?
    private var watch: Task<Void, Never>?
    private var changes: Set<AnyCancellable> = []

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
        window.onRestoreUserInterface = { done in done(true) }
        window.$isPossible.assign(to: &$windowIsPossible)
        engine.$errorInfo
            .compactMap { $0?.message }
            .sink { [weak self] message in self?.fail(message) }
            .store(in: &changes)
        engine.$state
            .removeDuplicates()
            .sink { UIApplication.shared.isIdleTimerDisabled = $0 == .playing }
            .store(in: &changes)
    }

    func open(_ link: String) {
        close()
        error = nil
        phase = .opening
        let opening = Opening()
        self.opening = opening
        work = Task {
            do {
                let (film, reader) = try await Self.offMain {
                    let film = try opening.open(link: link, storage: .phone())
                    return (film, try FilmReader(film: film, main: true))
                }
                guard !Task.isCancelled else {
                    Self.release(film, reader)
                    return
                }
                self.film = film
                self.reader = reader
                phase = .open(name: film.name())
                follow(film)
                engine.setNowPlayingInfo([
                    MPMediaItemPropertyTitle: URL(filePath: film.name())
                        .deletingPathExtension().lastPathComponent
                ])
                try await engine.load(source: .custom(reader, formatHint: nil))
                guard !Task.isCancelled else { return }
                engine.play()
            } catch {
                if !Task.isCancelled { fail(error.words) }
            }
        }
    }

    func close() {
        opening?.cancel()
        opening = nil
        work?.cancel()
        watch?.cancel()
        engine.stop()
        if let film, let reader { Self.release(film, reader) }
        film = nil
        reader = nil
        figures = nil
        phase = .idle
    }

    private func fail(_ message: String) {
        // The Rust side knows why; the player only saw a read fail.
        error = [reader?.lastError, message].compactMap(\.self).joined(separator: "\n")
        if film == nil { phase = .idle }
    }

    /// Ask for the figures once a second, off the main thread: they may
    /// come from the computer.
    private func follow(_ film: PhoneFilm) {
        watch = Task {
            while !Task.isCancelled {
                let starving = engine.isBuffering || !engine.hasFirstFrameReadyForDisplay
                let figures = try? await Self.offMain { film.figures(starving: starving) }
                guard !Task.isCancelled else { return }
                self.figures = figures
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    /// Stopping a torrent engine or a connection can take a second.
    private static func release(_ film: PhoneFilm, _ reader: FilmReader) {
        DispatchQueue.global().async {
            reader.close()
            _ = film
        }
    }

    /// The Rust side blocks, which Swift's own threads must not.
    private static func offMain<T: Sendable>(
        _ call: @escaping @Sendable () throws -> T
    ) async throws -> T {
        try await withCheckedThrowingContinuation { done in
            DispatchQueue.global(qos: .userInitiated).async {
                done.resume(with: Result(catching: call))
            }
        }
    }
}

extension Storage {
    /// iOS may empty the caches folder while the app does not run, and
    /// leaves it out of backups.
    static func phone() -> Storage {
        Storage(
            folder: URL.cachesDirectory.appending(path: "films").path(percentEncoded: false),
            keepBytes: 2 << 30,
            uploadBps: 1_000_000
        )
    }
}
