import SwiftUI

@main
struct TorflixApp: App {
    @StateObject private var player = Player()

    var body: some Scene {
        WindowGroup {
            ContentView(player: player)
        }
    }
}
