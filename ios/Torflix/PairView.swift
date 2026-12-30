import AVFoundation
import SwiftUI
import VisionKit

/// Pair with Torflix on a computer: scan the picture it shows, or paste its
/// code. Then choose whose profile to watch as.
struct PairView: View {
    @EnvironmentObject private var app: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var code = ""
    @State private var pairing = false
    @State private var error: String?
    @State private var profiles: [ComputerProfile]?
    @State private var scans = DataScannerViewController.isSupported

    var body: some View {
        NavigationStack {
            Group {
                if let profiles { choose(profiles) } else { scan }
            }
            .navigationTitle(profiles == nil ? "Pair with a computer" : "Who are you?")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button(profiles == nil ? "Cancel" : "Done") { dismiss() } }
        }
        .interactiveDismissDisabled(pairing)
    }

    private var scan: some View {
        Form {
            Section {
                Text("On the computer open Torflix, then Settings, Phones, and press Add a phone.")
                if scans && !pairing {
                    CodeScanner { found in pair(found) }
                        .frame(height: 280).clipShape(.rect(cornerRadius: 12))
                }
            }
            Section("Or paste its code") {
                TextField("torflix3…", text: $code)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .accessibilityIdentifier("code")
                PasteButton(payloadType: String.self) { texts in
                    let text = texts.first ?? ""
                    Task { @MainActor in code = text }
                }
                Button("Pair") { pair(code) }.disabled(code.isEmpty || pairing)
            }
            if pairing { HStack { ProgressView(); Text("Reaching the computer…") } }
            if let error { Text(error).foregroundStyle(.orange).accessibilityIdentifier("error") }
        }
    }

    private func choose(_ profiles: [ComputerProfile]) -> some View {
        Form {
            Section {
                ForEach(profiles, id: \.id) { profile in
                    Button { watch(as: profile) } label: {
                        HStack {
                            Initial(name: profile.name)
                            Text(profile.name)
                            Spacer()
                        }
                    }
                    .disabled(pairing)
                }
            } footer: {
                Text(
                    "The phone and the computer then share its history, lists and ratings through "
                        + "watch sync.")
            }
            if app.someone != nil {
                Button("Keep watching as \(app.someone?.name ?? "")") { dismiss() }
            }
            if pairing { HStack { ProgressView(); Text("Joining…") } }
            if let error { Text(error).foregroundStyle(.orange) }
        }
    }

    private func pair(_ text: String) {
        guard !pairing, app.core.isInvitation(text: text) else {
            if !pairing { error = "That is not a code from Torflix on a computer." }
            return
        }
        let core = app.core!
        (pairing, error) = (true, nil)
        Task {
            do { profiles = try await offMain { try core.pair(code: text) } }
            catch { self.error = error.words }
            pairing = false
        }
    }

    private func watch(as profile: ComputerProfile) {
        let core = app.core!
        (pairing, error) = (true, nil)
        Task {
            do {
                let trouble = try await offMain { try core.watchAs(profile: profile) }
                await app.readProfiles()
                app.choosesProfile = false
                app.say(trouble ?? "Watching as \(profile.name)")
                dismiss()
            } catch { self.error = error.words }
            pairing = false
        }
    }
}

/// The camera, looking for the picture a computer shows.
private struct CodeScanner: UIViewControllerRepresentable {
    let found: (String) -> Void

    func makeCoordinator() -> Finder { Finder(found) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])], isHighlightingEnabled: true)
        scanner.delegate = context.coordinator
        Task {
            if await AVCaptureDevice.requestAccess(for: .video) { try? scanner.startScanning() }
        }
        return scanner
    }

    func updateUIViewController(_: DataScannerViewController, context _: Context) {}

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator _: Finder) {
        scanner.stopScanning()
    }

    final class Finder: NSObject, DataScannerViewControllerDelegate {
        private let found: (String) -> Void

        init(_ found: @escaping (String) -> Void) { self.found = found }

        func dataScanner(
            _: DataScannerViewController, didAdd items: [RecognizedItem], allItems _: [RecognizedItem]
        ) {
            for case .barcode(let code) in items {
                if let text = code.payloadStringValue { return found(text) }
            }
        }
    }
}
