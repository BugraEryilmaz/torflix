import AetherEngine
import SwiftUI

struct ContentView: View {
    @ObservedObject var player: Player
    @State private var link = ""
    @FocusState private var typing: Bool

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                AetherPlayerSurface(engine: player.engine)
                    .aspectRatio(16 / 9, contentMode: .fit)
                    .background(.black)
                    .overlay { if player.phase == .opening { ProgressView().tint(.white) } }

                if case .open(let name) = player.phase {
                    Text(name).font(.headline).accessibilityIdentifier("name")
                    Transport(
                        engine: player.engine, clock: player.engine.clock,
                        openWindow: openWindow)
                }

                HStack {
                    TextField("Magnet link, or the code from your computer", text: $link)
                        .textFieldStyle(.roundedBorder)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .focused($typing)
                        .submitLabel(.go)
                        .onSubmit(open)
                        .accessibilityIdentifier("link")
                    PasteButton(payloadType: String.self) { texts in
                        let text = texts.first ?? ""
                        Task { @MainActor in link = text }
                    }
                    .labelStyle(.iconOnly)
                }
                HStack {
                    Button("Play film", action: open)
                        .buttonStyle(.borderedProminent)
                        .disabled(link.isEmpty)
                    if player.phase != .idle {
                        Button("Stop", role: .destructive, action: player.close)
                            .buttonStyle(.bordered)
                    }
                }

                if let error = player.error {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.red)
                        .accessibilityIdentifier("error")
                }
                if let figures = player.figures {
                    FiguresView(figures: figures, engine: player.engine)
                }
            }
            .padding()
        }
        .scrollDismissesKeyboard(.immediately)
    }

    private var openWindow: (() -> Void)? {
        guard player.windowIsPossible else { return nil }
        return { player.window.start() }
    }

    private func open() {
        typing = false
        player.open(link)
    }
}

private struct Transport: View {
    @ObservedObject var engine: AetherEngine
    @ObservedObject var clock: PlaybackClock
    /// Nil while the film cannot go into a window.
    let openWindow: (() -> Void)?
    /// Where the finger holds the slider.
    @State private var held: Double?

    var body: some View {
        VStack {
            Slider(
                value: Binding(get: { held ?? clock.currentTime }, set: { held = $0 }),
                in: 0...max(engine.duration, 1)
            ) { editing in
                guard !editing, let target = held else { return }
                Task {
                    await engine.seek(to: target)
                    held = nil
                }
            }
            HStack {
                Button(playing ? "Pause" : "Play", systemImage: playing ? "pause.fill" : "play.fill") {
                    engine.togglePlayPause()
                }
                Spacer()
                if let openWindow {
                    Button("Picture in picture", systemImage: "pip.enter", action: openWindow)
                        .labelStyle(.iconOnly)
                }
                Text("\(time(held ?? clock.currentTime)) / \(time(engine.duration))")
                    .monospacedDigit()
                    .accessibilityIdentifier("time")
            }
        }
    }

    private var playing: Bool { engine.state == .playing }

    private func time(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0 else { return "--:--" }
        return Duration.seconds(seconds).formatted(.time(pattern: .hourMinuteSecond))
    }
}

private struct FiguresView: View {
    let figures: Figures
    @ObservedObject var engine: AetherEngine

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(figures.summary)
            if let link = figures.link { Text("Link to the computer: \(link)") }
            Text(
                "\(megabytes(figures.verified)) of \(megabytes(figures.size)) MB "
                    + (figures.link == nil ? "on this phone" : "on the computer")
            )
            Text(
                [
                    engine.sourceVideoCodecName, String(describing: engine.videoFormat),
                    engine.playbackBackend.rawValue, engine.activeVideoDecoder,
                    engine.isBuffering ? "buffering" : nil,
                ]
                .compactMap(\.self).joined(separator: " · ")
            )
        }
        .font(.footnote)
        .foregroundStyle(.secondary)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("figures")
    }

    private func megabytes(_ bytes: UInt64) -> String {
        (Double(bytes) / 1e6).formatted(.number.precision(.fractionLength(0)))
    }
}
