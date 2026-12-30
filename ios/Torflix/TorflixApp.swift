import SwiftUI

/// Which ways up the app may be: upright, and a film across.
final class Turning: NSObject, UIApplicationDelegate {
    private static var allowed = UIInterfaceOrientationMask.portrait

    func application(
        _: UIApplication, supportedInterfaceOrientationsFor _: UIWindow?
    ) -> UIInterfaceOrientationMask { Self.allowed }

    static func turn(_ way: UIInterfaceOrientationMask) {
        allowed = way
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        for scene in scenes {
            var top = scene.keyWindow?.rootViewController
            while let screen = top {
                screen.setNeedsUpdateOfSupportedInterfaceOrientations()
                top = screen.presentedViewController
            }
            scene.requestGeometryUpdate(.iOS(interfaceOrientations: way)) { why in
                NSLog("The screen does not turn: %@", why.localizedDescription)
            }
        }
    }
}

@main
struct TorflixApp: App {
    @UIApplicationDelegateAdaptor(Turning.self) private var turning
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
