import AetherEngine
import SwiftUI

/// The film over the whole screen, with its controls.
struct PlayerView: View {
    @EnvironmentObject private var player: Player
    @EnvironmentObject private var app: AppModel
    @State private var controls = true
    @State private var hides: Task<Void, Never>?
    @State private var skipped: Double = 0
    @State private var panel = false

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            AetherPlayerSurface(engine: player.engine).ignoresSafeArea()
                .accessibilityHidden(true)
            SubtitlesView(engine: player.engine, clock: player.engine.clock, raised: controls)
            taps
            switch player.phase {
            case .idle: EmptyView()
            case .opening: openingScreen
            case .playing:
                if controls {
                    PlayerControls(
                        engine: player.engine, clock: player.engine.clock, panel: $panel,
                        used: stayOn)
                }
                PlayerOffers(clock: player.engine.clock, controls: controls)
            case .failed(let why): failure(why)
            }
        }
        .statusBarHidden(!controls)
        .persistentSystemOverlays(controls ? .automatic : .hidden)
        .sheet(isPresented: $panel) { TracksView(engine: player.engine) }
        .onAppear {
            // Not before the player has the screen: iOS asks it which ways up
            // it may be.
            Task {
                try? await Task.sleep(for: .milliseconds(600))
                if player.isPresented { turn(.landscape) }
            }
            stayOn()
        }
        .onDisappear {
            turn(.portrait)
            // In a small window the film goes on.
            if !player.window.isActive && player.phase != .idle { player.close() }
        }
        .onChange(of: player.phase) { stayOn() }
    }

    private func turn(_ orientations: UIInterfaceOrientationMask) {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        scenes.first?.requestGeometryUpdate(.iOS(interfaceOrientations: orientations)) { why in
            print("The screen does not turn: \(why.localizedDescription)")
        }
    }

    /// Show the controls, and hide them after a while of playing.
    private func stayOn() {
        withAnimation(.easeOut(duration: 0.2)) { controls = true }
        hides?.cancel()
        hides = Task {
            try? await Task.sleep(for: .seconds(4))
            guard !Task.isCancelled, player.engine.state == .playing, !panel else { return }
            guard !UIAccessibility.isVoiceOverRunning else { return }
            withAnimation(.easeIn(duration: 0.25)) { controls = false }
        }
    }

    /// One tap shows or hides the controls, two at a side skip.
    private var taps: some View {
        HStack(spacing: 0) {
            side(-10)
            side(10)
        }
        .ignoresSafeArea()
        .overlay {
            if skipped != 0 {
                Text(skipped > 0 ? "+\(Int(skipped)) s" : "\(Int(skipped)) s")
                    .font(.title.bold()).padding().background(.black.opacity(0.5), in: .capsule)
            }
        }
    }

    private func side(_ seconds: Double) -> some View {
        Color.clear.contentShape(.rect)
            .onTapGesture(count: 2) {
                guard player.phase == .playing else { return }
                player.skip(seconds)
                skipped = skipped * seconds > 0 ? skipped + seconds : seconds
                let shown = skipped
                Task {
                    try? await Task.sleep(for: .milliseconds(700))
                    if skipped == shown { skipped = 0 }
                }
            }
            .onTapGesture {
                if controls && player.phase == .playing {
                    hides?.cancel()
                    withAnimation { controls = false }
                } else {
                    stayOn()
                }
            }
            .accessibilityHidden(true)
    }

    private var openingScreen: some View {
        VStack(spacing: 16) {
            Poster(path: player.poster, name: player.title).frame(maxHeight: 180)
            Text([player.title, player.detail].filter { !$0.isEmpty }.joined(separator: " · "))
                .font(.title3.bold())
            HStack {
                ProgressView()
                Text(player.status).foregroundStyle(.secondary)
                    .accessibilityIdentifier("status")
            }
            HStack {
                if player.stuck && player.canTryAnother {
                    Button("Try another source") {
                        player.tryAnother(because: "it took too long to begin")
                    }
                    .buttonStyle(.borderedProminent)
                }
                Button("Stop") { player.close() }.buttonStyle(.bordered)
            }
        }
        .multilineTextAlignment(.center)
        .padding()
    }

    private func failure(_ why: String) -> some View {
        VStack(spacing: 16) {
            Label("“\(player.title)” does not play", systemImage: "exclamationmark.triangle")
                .font(.title3.bold())
            Text(why).foregroundStyle(.secondary).accessibilityIdentifier("failure")
            HStack {
                if player.canTryAnother {
                    Button("Try another source") { player.tryAnother(because: why) }
                        .buttonStyle(.borderedProminent)
                }
                Button("Close") { player.close() }.buttonStyle(.bordered)
            }
        }
        .multilineTextAlignment(.center)
        .padding()
        .background(.black.opacity(0.7), in: .rect(cornerRadius: 20))
    }
}

func clockText(_ seconds: Double) -> String {
    guard seconds.isFinite, seconds >= 0 else { return "--:--" }
    let whole = Int(seconds)
    let (hours, minutes) = (whole / 3600, whole / 60 % 60)
    let rest = String(format: "%02d", whole % 60)
    return hours > 0 ? "\(hours):\(String(format: "%02d", minutes)):\(rest)" : "\(minutes):\(rest)"
}

private struct PlayerControls: View {
    @ObservedObject var engine: AetherEngine
    @ObservedObject var clock: PlaybackClock
    @Binding var panel: Bool
    let used: () -> Void
    @EnvironmentObject private var player: Player
    /// Where the finger holds the slider.
    @State private var held: Double?
    @State private var preview: CGImage?

    var body: some View {
        VStack {
            HStack(spacing: 20) {
                button("Close", "xmark") { player.close() }
                VStack(alignment: .leading) {
                    Text(player.title).font(.headline).lineLimit(1)
                    if !player.detail.isEmpty { Text(player.detail).font(.caption).lineLimit(1) }
                }
                Spacer()
                if player.windowIsPossible {
                    button("Picture in picture", "pip.enter") { player.window.start() }
                }
                button(player.fill ? "Fit" : "Fill", player.fill ? "arrow.down.right.and.arrow.up.left" : "arrow.up.left.and.arrow.down.right") {
                    player.fill.toggle()
                }
                button("Audio and subtitles", "captions.bubble") { panel = true }
            }
            Spacer()
            HStack(spacing: 48) {
                button("Back 10 seconds", "gobackward.10", .title) { player.skip(-10) }
                Button { engine.togglePlayPause(); used() } label: {
                    ZStack {
                        if engine.isBuffering {
                            ProgressView().controlSize(.large)
                        } else {
                            Image(systemName: engine.state == .playing ? "pause.fill" : "play.fill")
                                .font(.system(size: 44))
                        }
                    }
                    .frame(width: 64, height: 64).contentShape(.rect)
                }
                .accessibilityLabel(engine.state == .playing ? "Pause" : "Play")
                .accessibilityIdentifier("play-pause")
                button("Forward 10 seconds", "goforward.10", .title) { player.skip(10) }
            }
            Spacer()
            if let line { Text(line).font(.caption).foregroundStyle(.secondary) }
            if player.stuck && player.canTryAnother {
                Button("Try another source") { player.tryAnother(because: "it stopped sending") }
                    .buttonStyle(.bordered)
            }
            bar
        }
        .foregroundStyle(.white)
        .buttonStyle(.plain)
        .padding(.horizontal, 24).padding(.vertical, 12)
        .background { Color.black.opacity(0.45).ignoresSafeArea().allowsHitTesting(false) }
    }

    /// Who sends the film, and how fast.
    private var line: String? {
        guard let figures = player.figures, player.info?.offline != true else { return nil }
        return [figures.summary, figures.link].compactMap(\.self).filter { !$0.isEmpty }
            .joined(separator: " · ")
    }

    private var bar: some View {
        HStack(spacing: 14) {
            Text(clockText(held ?? clock.currentTime)).monospacedDigit()
                .accessibilityIdentifier("time")
            Slider(
                value: Binding(get: { held ?? clock.currentTime }, set: { held = $0 }),
                in: 0...max(engine.duration, 1)
            ) { editing in
                used()
                guard !editing, let target = held else { return }
                player.seek(to: target)
                (held, preview) = (nil, nil)
            }
            .overlay(alignment: .top) {
                if let preview {
                    Image(decorative: preview, scale: 1).resizable().scaledToFit()
                        .frame(height: 90).clipShape(.rect(cornerRadius: 8)).offset(y: -100)
                }
            }
            .task(id: held.map { Int($0 / 5) }) {
                guard let held, engine.supportsCacheBackedStills else { return }
                preview = await engine.scrubThumbnail(atSeconds: held)
            }
            Text("-" + clockText(max(0, engine.duration - (held ?? clock.currentTime))))
                .monospacedDigit()
            if player.next != nil {
                button("Next episode", "forward.end.fill") { player.playNext() }
            }
        }
        .font(.footnote)
    }

    private func button(
        _ name: String, _ symbol: String, _ font: Font = .title3, _ action: @escaping () -> Void
    ) -> some View {
        Button {
            action()
            used()
        } label: {
            Image(systemName: symbol).font(font).frame(minWidth: 40, minHeight: 40)
                .contentShape(.rect)
        }
        .accessibilityLabel(name)
    }
}

/// Skip intro, and the next episode over the credits.
private struct PlayerOffers: View {
    @ObservedObject var clock: PlaybackClock
    let controls: Bool
    @EnvironmentObject private var player: Player

    var body: some View {
        VStack {
            Spacer()
            HStack {
                Spacer()
                if let to = introEnd {
                    Button("Skip intro") { player.seek(to: to) }
                        .buttonStyle(.borderedProminent)
                } else if let next = offered {
                    VStack(alignment: .leading, spacing: 10) {
                        Text(status).font(.caption).foregroundStyle(.secondary)
                        Text(next.line).font(.headline).lineLimit(2)
                        HStack {
                            Button("Play now", systemImage: "play.fill") { player.playNext() }
                                .buttonStyle(.borderedProminent)
                            Button("Watch credits") { player.staysForCredits = true }
                                .buttonStyle(.bordered)
                        }
                    }
                    .padding()
                    .frame(maxWidth: 340, alignment: .leading)
                    .background(.panel.opacity(0.95), in: .rect(cornerRadius: 16))
                }
            }
        }
        .padding(.trailing, 24).padding(.bottom, controls ? 84 : 24)
    }

    private var introEnd: Double? {
        guard let marks = player.marks, let from = marks.introFrom, let to = marks.introTo,
            clock.currentTime >= from, clock.currentTime < to - 1,
            controls || clock.currentTime < from + 10
        else { return nil }
        return to
    }

    private var offered: Next? {
        guard let marks = player.marks, clock.currentTime >= marks.credits,
            !player.staysForCredits
        else { return nil }
        return player.next
    }

    private var status: String {
        guard player.info?.autoplay == true else { return "Next episode" }
        let left = max(0, player.engine.duration - clock.currentTime)
        return "Next episode in \(Int(left.rounded(.up))) s"
    }
}

/// The engine leaves drawing the subtitles to the app.
private struct SubtitlesView: View {
    @ObservedObject var engine: AetherEngine
    @ObservedObject var clock: PlaybackClock
    let raised: Bool
    @EnvironmentObject private var player: Player

    var body: some View {
        GeometryReader { room in
            let now = clock.sourceTime - player.subtitleDelay
            let cues = engine.isSubtitleActive
                ? engine.subtitleCues.filter { $0.startTime <= now && now < $0.endTime } : []
            let size = max(14, min(room.size.height, room.size.width) * 0.052)
                * Double(player.subtitleSize) / 100
            ZStack {
                ForEach(cues) { cue in
                    if case .image(let image) = cue.body {
                        picture(image, in: room.size)
                    }
                }
                words(cues.filter { isTop($0) }, size)
                    .frame(maxHeight: .infinity, alignment: .top).padding(.top, 16)
                words(cues.filter { !isTop($0) }, size)
                    .frame(maxHeight: .infinity, alignment: .bottom)
                    .padding(.bottom, lift(room.size.height))
            }
            .frame(maxWidth: .infinity)
        }
        .allowsHitTesting(false)
    }

    private func lift(_ height: Double) -> Double {
        let chosen = height * Double(player.info?.subtitleLift ?? 0) / 100
        return max(chosen + 16, raised && player.phase == .playing ? 72 : 0)
    }

    private func isTop(_ cue: SubtitleCue) -> Bool { (cue.placement?.alignment ?? 2) >= 7 }

    private func words(_ cues: [SubtitleCue], _ size: Double) -> some View {
        VStack(spacing: 2) {
            ForEach(cues) { cue in
                if let text = styled(cue) {
                    text.font(.system(size: size, weight: .semibold))
                        .multilineTextAlignment(.center)
                        .foregroundStyle(.white)
                        .shadow(color: .black, radius: 1).shadow(color: .black, radius: 3)
                        .shadow(color: .black.opacity(0.8), radius: 6)
                }
            }
        }
        .padding(.horizontal, 40)
        .frame(maxWidth: .infinity)
    }

    private func styled(_ cue: SubtitleCue) -> Text? {
        switch cue.body {
        case .text(let text): Text(text)
        case .richText(let runs):
            runs.reduce(Text("")) { all, run in
                var text = Text(run.text)
                if run.isItalic { text = text.italic() }
                if run.isBold { text = text.bold() }
                if run.isUnderlined { text = text.underline() }
                return Text("\(all)\(text)")
            }
        case .image: nil
        }
    }

    /// Its place is told in shares of the picture, which is fitted into the
    /// screen.
    private func picture(_ image: SubtitleImage, in room: CGSize) -> some View {
        let canvas = image.canvasSize == .zero ? CGSize(width: 16, height: 9) : image.canvasSize
        let scale = min(room.width / canvas.width, room.height / canvas.height)
        let shown = CGSize(width: canvas.width * scale, height: canvas.height * scale)
        let place = image.position
        return Image(decorative: image.cgImage, scale: 1).resizable()
            .frame(width: place.width * shown.width, height: place.height * shown.height)
            .position(
                x: (room.width - shown.width) / 2 + place.midX * shown.width,
                y: (room.height - shown.height) / 2 + place.midY * shown.height)
    }
}

/// Audio, subtitles, and finding more of them.
private struct TracksView: View {
    @ObservedObject var engine: AetherEngine
    @EnvironmentObject private var player: Player
    @EnvironmentObject private var app: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var found: [SubtitleRow] = []
    @State private var searching = false
    @State private var error: String?
    @State private var language = ""

    var body: some View {
        NavigationStack {
            List {
                Section("Audio") {
                    ForEach(engine.audioTracks) { track in
                        choice(label(track), track.id == engine.activeAudioTrackIndex) {
                            player.choose(audio: track)
                        }
                    }
                }
                Section("Subtitles") {
                    choice("Off", !engine.isSubtitleActive) { player.choose(subtitle: nil) }
                    ForEach(engine.subtitleTracks) { track in
                        choice(
                            label(track),
                            engine.isSubtitleActive && track.id == engine.activeSubtitleTrackIndex
                        ) { player.choose(subtitle: track) }
                    }
                    if engine.isSubtitleActive {
                        Stepper(
                            "Delay \(player.subtitleDelay.formatted(.number.precision(.fractionLength(1)))) s"
                        ) { player.delaySubtitles(by: 0.1) } onDecrement: {
                            player.delaySubtitles(by: -0.1)
                        }
                        Picker("Size", selection: $player.subtitleSize) {
                            ForEach([75, 100, 125, 150, 200], id: \.self) { Text("\($0)%").tag($0) }
                        }
                        .onChange(of: player.subtitleSize) { _, size in
                            app.attempt {
                                try $0.changeProfileSettings(changes: "{\"subtitle_size\": \(size)}")
                            }
                        }
                    }
                }
                online
                if player.playback?.isSeries() == true {
                    Section {
                        Button("Use these for the whole series") { player.keepTracks() }
                        if player.playback?.hasRule() == true, let playback = player.playback {
                            Button("Forget what was kept for the series") {
                                app.attempt { _ in try playback.forgetRule() }
                            }
                        }
                    }
                }
            }
            .navigationTitle("Audio and subtitles")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("Done") { dismiss() } }
        }
        .presentationDetents([.medium, .large])
    }

    private var online: some View {
        Section("Online") {
            Picker("Language", selection: $language) {
                Text("As in Settings").tag("")
                ForEach(app.core.languages(), id: \.code) { Text($0.name).tag($0.code) }
            }
            if searching {
                HStack { ProgressView(); Text("Searching…") }
            } else {
                Button("Find subtitles", action: find)
            }
            if let error { Text(error).foregroundStyle(.orange) }
            ForEach(Array(found.enumerated()), id: \.offset) { at, row in
                Button { fetch(UInt32(at)) } label: {
                    VStack(alignment: .leading) {
                        Text(row.name).lineLimit(2)
                        Text(row.detail).font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
        }
    }

    private func choice(_ name: String, _ on: Bool, _ choose: @escaping () -> Void) -> some View {
        Button(action: choose) {
            HStack {
                Text(name)
                Spacer()
                if on { Image(systemName: "checkmark") }
            }
        }
        .foregroundStyle(.primary)
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    private func label(_ track: TrackInfo) -> String {
        let language = track.language.flatMap { Locale.current.localizedString(forLanguageCode: $0) }
        var parts = [language ?? "Unknown language"]
        if !track.name.isEmpty && track.name != language && track.name != track.language {
            parts.append(track.name)
        }
        if track.isForced { parts.append("Forced") }
        if track.isHearingImpaired { parts.append("SDH") }
        if track.channels > 2 { parts.append("\(track.channels) channels") }
        return parts.joined(separator: " · ")
    }

    private var languages: [String] { language.isEmpty ? [] : [language] }

    private func find() {
        guard let playback = player.playback else { return }
        let languages = languages
        (searching, error) = (true, nil)
        Task {
            do { found = try await offMain { try playback.findSubtitles(languages: languages) } }
            catch { self.error = error.words }
            searching = false
        }
    }

    private func fetch(_ row: UInt32) {
        guard let playback = player.playback else { return }
        let languages = languages
        searching = true
        Task {
            do {
                player.add(
                    try await offMain { try playback.fetchSubtitles(row: row, languages: languages) })
                dismiss()
            } catch { self.error = error.words }
            searching = false
        }
    }
}
