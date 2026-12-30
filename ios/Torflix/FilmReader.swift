import AetherEngine
import Foundation

/// Where the player's bytes come from: a reader of the Rust side, which
/// does not say whether this phone or a computer torrents the film.
final class FilmReader: IOReader, @unchecked Sendable {
    private let film: PhoneFilm
    private let reader: PhoneReader
    private let failure = Failure()

    /// Blocks.
    init(film: PhoneFilm, main: Bool) throws {
        self.film = film
        reader = try film.reader(main: main)
    }

    /// A film is one file, never a disc image, and the search for one reads
    /// the end of it first.
    var discImageProbeEnabled: Bool { false }

    /// Why the last read failed. The player only learns that it did.
    var lastError: String? { failure.text }

    func read(_ buffer: UnsafeMutablePointer<UInt8>?, size: Int32) -> Int32 {
        guard let buffer, size > 0 else { return -1 }
        do {
            let data = try reader.read(max: UInt32(size))
            data.copyBytes(to: buffer, count: data.count)
            failure.text = nil
            return Int32(data.count)
        } catch {
            failure.text = error.words
            return -1
        }
    }

    func seek(offset: Int64, whence: Int32) -> Int64 {
        (try? reader.seek(offset: offset, whence: whence)) ?? -1
    }

    func cancel() {
        reader.nudge()
    }

    func close() {
        reader.close()
    }

    func makeIndependentReader() -> IOReader? {
        try? FilmReader(film: film, main: false)
    }
}

/// Written on the player's reading thread and read on the main one.
private final class Failure: @unchecked Sendable {
    private let lock = NSLock()
    private var value: String?

    var text: String? {
        get { lock.withLock { value } }
        set { lock.withLock { value = newValue } }
    }
}

extension Error {
    /// The Rust side's own words, or the system's.
    var words: String {
        switch self as? PhoneError {
        case .Failed(let message), .Cancelled(let message): message
        case nil: localizedDescription
        }
    }
}
