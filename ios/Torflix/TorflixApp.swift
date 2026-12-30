import SwiftUI

@main
struct TorflixApp: App {
    @StateObject private var app = AppModel()
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(app)
                .environmentObject(app.player)
                .preferredColorScheme(.dark)
                .tint(.accent)
        }
        .onChange(of: phase) { _, now in app.phase(now) }
    }
}

extension Color {
    static let accent = Color(red: 0.55, green: 0.48, blue: 1)
    static let page = Color(red: 0.055, green: 0.05, blue: 0.09)
    static let panel = Color(red: 0.12, green: 0.115, blue: 0.18)
}

extension ShapeStyle where Self == Color {
    static var accent: Color { Color.accent }
    static var page: Color { Color.page }
    static var panel: Color { Color.panel }
}
