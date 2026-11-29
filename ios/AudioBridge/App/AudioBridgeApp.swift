import SwiftUI

@main
struct AudioBridgeApp: App {
    @StateObject private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            BridgeListView()
                .environmentObject(model)
                .preferredColorScheme(.dark)
        }
    }
}
