import SwiftUI

@main
struct SeeAgentsApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var store = HostStore()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(store)
                .preferredColorScheme(.dark)
        }
    }
}

private let appBackground = Color(red: 38.0 / 255.0, green: 38.0 / 255.0, blue: 36.0 / 255.0)
/// Text on the lime accent: dark, for contrast.
private let onAccent = Color(red: 0.07, green: 0.07, blue: 0.07)

struct RootView: View {
    @EnvironmentObject var store: HostStore
    /// The link to open next: a fresh pairing link once, otherwise the host's page.
    @State private var opening: URL?
    @State private var scanning = false
    @State private var managing = false
    @State private var state: PhoneWebView.LoadState = .loading
    @State private var reload = 0
    @State private var retried = false
    /// The pairing link has loaded; the page finishes pairing in its own time.
    @State private var pairLoaded = false

    var body: some View {
        ZStack {
            appBackground.ignoresSafeArea()
            if let url = opening ?? store.current.flatMap({ URL(string: $0.url) }) {
                PhoneWebView(url: url, reloadToken: reload) { state = $0 }
                    .ignoresSafeArea(.container, edges: .bottom)
                    .opacity(isFailed ? 0 : 1)
                if isFailed { failedView }
                if state == .loading { ProgressView().tint(.secondary) }
                // Once the page is up it owns the screen; switching PCs is in the app
                // icon's quick actions (and on the failure screen).
                if state != .loaded { hostButton }
            } else {
                WelcomeView(scan: { scanning = true })
            }
        }
        .sheet(isPresented: $scanning) {
            ScanSheet { link in
                scanning = false
                _ = store.add(link)
                opening = link.pairURL
                pairLoaded = false
            }
        }
        .sheet(isPresented: $managing) {
            HostsSheet(scan: {
                managing = false
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { scanning = true }
            }, choose: { host in
                managing = false
                opening = nil
                pairLoaded = false
                store.use(host)
                reload += 1
            }, currentRemoved: {
                // The scanned link still points at the removed PC.
                opening = nil
                pairLoaded = false
                reload += 1
            })
        }
        .onAppear {
            #if DEBUG
            let args = ProcessInfo.processInfo.arguments
            if let i = args.firstIndex(of: "-SeeAgentsPair"), i + 1 < args.count,
               let link = PairingLink(scanned: args[i + 1]) {
                _ = store.add(link)
                opening = link.pairURL
                pairLoaded = false
            }
            #endif
        }
        .onReceive(NotificationCenter.default.publisher(for: .seeAgentsShortcut)) { note in
            switch note.object as? String {
            case ShortcutKind.scan: scanning = true
            default: managing = true
            }
        }
        .onChange(of: state) { _, new in
            // One quiet retry: the first request after launch can be slow through the relay.
            if case .failed = new, !retried {
                retried = true
                DispatchQueue.main.asyncAfter(deadline: .now() + 1) { reloadPage() }
            }
            if new == .loaded { retried = false }
            // Leave the loaded pairing page alone (a slow relay may still be pairing);
            // only a later reload goes to the plain page.
            if new == .loaded, opening != nil { pairLoaded = true }
        }
    }

    private func reloadPage() {
        if pairLoaded {
            opening = nil
            pairLoaded = false
        }
        reload += 1
    }

    private var isFailed: Bool {
        if case .failed = state { return true }
        return false
    }

    private var failedView: some View {
        VStack(spacing: 14) {
            Image(systemName: "wifi.exclamationmark")
                .font(.system(size: 34))
                .foregroundStyle(.secondary)
            Text("PC에 연결할 수 없습니다")
                .font(.headline)
            if case let .failed(message) = state {
                Text(message).font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
            }
            Text("PC에서 SeeAgents가 켜져 있는지, 같은 네트워크(또는 중계)에 연결돼 있는지 확인하세요.")
                .font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
            HStack(spacing: 10) {
                Button { reloadPage() } label: { Text("다시 시도").foregroundStyle(onAccent) }.buttonStyle(.borderedProminent)
                Button("다른 PC") { managing = true }.buttonStyle(.bordered)
            }
        }
        .padding(28)
    }

    /// Small, out-of-the-way entry to switch PCs or scan a new code.
    private var hostButton: some View {
        VStack {
            HStack {
                Spacer()
                Button { managing = true } label: {
                    Image(systemName: "desktopcomputer")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.secondary)
                        .frame(width: 44, height: 44)
                }
                .accessibilityLabel("연결한 PC")
                .opacity(0.55)
            }
            Spacer()
        }
        .padding(.top, -6)
    }
}

struct WelcomeView: View {
    var scan: () -> Void

    var body: some View {
        VStack(spacing: 18) {
            Spacer()
            Image(systemName: "qrcode.viewfinder")
                .font(.system(size: 56, weight: .light))
                .foregroundStyle(Color.accentColor)
            Text("SeeAgents")
                .font(.largeTitle.bold())
            Text("PC의 SeeAgents에서 설정 → 모바일 연결을 열고\n화면의 QR 코드를 스캔하세요.")
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            Spacer()
            Button(action: scan) {
                Label("QR 코드로 연결", systemImage: "camera.viewfinder")
                    .font(.headline)
                    .foregroundStyle(onAccent)
                    .frame(maxWidth: .infinity, minHeight: 50)
            }
            .buttonStyle(.borderedProminent)
            .padding(.horizontal, 24)
            .padding(.bottom, 24)
        }
        .padding()
    }
}

struct ScanSheet: View {
    var onLink: (PairingLink) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var allowed: Bool?
    @State private var problem: String?
    @State private var attempt = 0

    var body: some View {
        NavigationStack {
            ZStack {
                Color.black.ignoresSafeArea()
                switch allowed {
                case .some(true):
                    QRScanner { code in
                        if let link = PairingLink(scanned: code) {
                            onLink(link)
                        } else {
                            problem = "SeeAgents 연결 QR 코드가 아닙니다. PC의 모바일 연결 화면에 있는 코드를 스캔하세요."
                            // The scanner stops at its first code: a new one reads the next.
                            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { attempt += 1 }
                        }
                    }
                    .ignoresSafeArea()
                    .id(attempt)
                    RoundedRectangle(cornerRadius: 18)
                        .strokeBorder(.white.opacity(0.7), lineWidth: 2)
                        .frame(width: 240, height: 240)
                case .some(false):
                    VStack(spacing: 12) {
                        Text("카메라 권한이 필요합니다").font(.headline)
                        Text("설정 → SeeAgents → 카메라를 켜 주세요.").foregroundStyle(.secondary)
                        Button {
                            if let url = URL(string: UIApplication.openSettingsURLString) {
                                UIApplication.shared.open(url)
                            }
                        } label: {
                            Text("설정 열기").foregroundStyle(onAccent)
                        }
                        .buttonStyle(.borderedProminent)
                    }
                    .padding()
                case .none:
                    ProgressView()
                }
                if let problem {
                    VStack {
                        Spacer()
                        Text(problem)
                            .font(.footnote)
                            .padding(12)
                            .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12))
                            .padding()
                    }
                }
            }
            .navigationTitle("QR 코드 스캔")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("닫기") { dismiss() } }
            }
            .task { allowed = await CameraAccess.request() }
        }
    }
}

struct HostsSheet: View {
    @EnvironmentObject var store: HostStore
    var scan: () -> Void
    var choose: (Host) -> Void
    var currentRemoved: () -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var renaming: Host?
    @State private var newName = ""

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(store.hosts) { host in
                        Button { choose(host) } label: {
                            HStack {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(host.name).foregroundStyle(.primary)
                                    Text(host.url).font(.caption).foregroundStyle(.secondary)
                                }
                                Spacer()
                                if store.current?.url == host.url {
                                    Image(systemName: "checkmark").foregroundStyle(Color.accentColor)
                                }
                            }
                        }
                        .swipeActions {
                            Button(role: .destructive) {
                                let shown = store.current?.url
                                store.remove(host)
                                if store.current?.url != shown { currentRemoved() }
                            } label: {
                                Label("삭제", systemImage: "trash")
                            }
                            Button {
                                newName = host.name
                                renaming = host
                            } label: {
                                Label("이름 바꾸기", systemImage: "pencil")
                            }
                        }
                    }
                } footer: {
                    Text("목록에서 지워도 PC 쪽 연결은 남아 있습니다. 완전히 해제하려면 PC의 모바일 연결 화면에서 이 기기를 삭제하세요.")
                }
                Section {
                    Button(action: scan) { Label("새 PC 연결(QR 스캔)", systemImage: "qrcode.viewfinder") }
                }
            }
            .navigationTitle("연결한 PC")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("완료") { dismiss() } }
            }
            .alert("이름 바꾸기", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
                TextField("이름", text: $newName)
                Button("취소", role: .cancel) { renaming = nil }
                Button("저장") {
                    if let host = renaming { store.rename(host, to: newName) }
                    renaming = nil
                }
            }
        }
    }
}

// MARK: - Home Screen quick actions

enum ShortcutKind {
    static let hosts = "app.seeagents.phone.hosts"
    static let scan = "app.seeagents.phone.scan"
}

extension Notification.Name {
    static let seeAgentsShortcut = Notification.Name("SeeAgentsShortcut")
}

final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication,
                     configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let config = UISceneConfiguration(name: nil, sessionRole: session.role)
        config.delegateClass = SceneDelegate.self
        if let item = options.shortcutItem { SceneDelegate.post(item) }
        return config
    }

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        application.shortcutItems = [
            UIApplicationShortcutItem(type: ShortcutKind.hosts, localizedTitle: "연결한 PC",
                                      localizedSubtitle: nil,
                                      icon: UIApplicationShortcutIcon(systemImageName: "desktopcomputer")),
            UIApplicationShortcutItem(type: ShortcutKind.scan, localizedTitle: "새 PC 연결",
                                      localizedSubtitle: nil,
                                      icon: UIApplicationShortcutIcon(systemImageName: "qrcode.viewfinder")),
        ]
        return true
    }
}

final class SceneDelegate: NSObject, UIWindowSceneDelegate {
    static func post(_ item: UIApplicationShortcutItem) {
        // Give the SwiftUI view a moment to subscribe on a cold start.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) {
            NotificationCenter.default.post(name: .seeAgentsShortcut, object: item.type)
        }
    }

    func windowScene(_ windowScene: UIWindowScene, performActionFor shortcutItem: UIApplicationShortcutItem,
                     completionHandler: @escaping (Bool) -> Void) {
        SceneDelegate.post(shortcutItem)
        completionHandler(true)
    }
}
