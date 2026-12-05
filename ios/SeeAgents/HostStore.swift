import Foundation

/// A SeeAgents desktop this phone has paired with: the address of its phone page
/// (`<origin>/m/`), without the one-time pairing secret.
struct Host: Codable, Identifiable, Equatable {
    var id: String { url }
    var url: String
    var name: String
    var lastUsed: Date
}

/// What a scanned QR code holds: `<origin>/m/#p=…&d=…` on the local network, or
/// `<relay origin>/#p=…&d=…&r=<relay>` through the relay.
struct PairingLink {
    /// The whole link, opened once so the page can pair (the secret stays in the fragment
    /// and is never stored).
    let pairURL: URL
    /// Where the phone page lives afterwards.
    let homeURL: URL
    let name: String

    init?(scanned text: String) {
        guard let url = URL(string: text.trimmingCharacters(in: .whitespacesAndNewlines)),
              let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https",
              let host = url.host, !host.isEmpty,
              url.path.isEmpty || url.path == "/" || url.path.hasPrefix("/m"),
              let fragment = url.fragment else { return nil }
        let fields = Dictionary(
            fragment.split(separator: "&").compactMap { part -> (String, String)? in
                let kv = part.split(separator: "=", maxSplits: 1)
                guard kv.count == 2 else { return nil }
                return (String(kv[0]), String(kv[1]))
            },
            uniquingKeysWith: { first, _ in first }
        )
        guard let secret = fields["p"], !secret.isEmpty,
              let desktop = fields["d"], desktop.hasPrefix("d_") else { return nil }
        var home = URLComponents()
        home.scheme = scheme
        home.host = host
        home.port = url.port
        home.path = url.path.hasPrefix("/m") ? "/m/" : "/"
        let viaRelay = fields["r"] != nil && !url.path.hasPrefix("/m")
        // Every PC behind one relay shares its origin: name the PC so each keeps its
        // own entry and opening it selects that PC in the page.
        if viaRelay { home.queryItems = [URLQueryItem(name: "phoneHost", value: desktop)] }
        guard let homeURL = home.url else { return nil }
        self.pairURL = url
        self.homeURL = homeURL
        self.name = viaRelay ? "\(desktop.prefix(8)) · 중계 \(host)" : "\(desktop.prefix(8)) · \(host)"
    }
}

/// The paired desktops, most recently used first (kept in UserDefaults; nothing secret).
@MainActor
final class HostStore: ObservableObject {
    @Published private(set) var hosts: [Host] = []
    @Published var current: Host?

    private let key = "seeagents.hosts"

    init() {
        if let data = UserDefaults.standard.data(forKey: key),
           let saved = try? JSONDecoder().decode([Host].self, from: data) {
            hosts = saved.sorted { $0.lastUsed > $1.lastUsed }
        }
        current = hosts.first
    }

    func use(_ host: Host) {
        var h = host
        h.lastUsed = Date()
        hosts.removeAll { $0.url == h.url }
        hosts.insert(h, at: 0)
        current = h
        save()
    }

    func add(_ link: PairingLink) -> Host {
        let host = Host(url: link.homeURL.absoluteString, name: link.name, lastUsed: Date())
        use(host)
        return host
    }

    func remove(_ host: Host) {
        hosts.removeAll { $0.url == host.url }
        if current?.url == host.url { current = hosts.first }
        save()
    }

    func rename(_ host: Host, to name: String) {
        guard let i = hosts.firstIndex(where: { $0.url == host.url }) else { return }
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        hosts[i].name = trimmed.isEmpty ? hosts[i].name : trimmed
        if current?.url == host.url { current = hosts[i] }
        save()
    }

    private func save() {
        if let data = try? JSONEncoder().encode(hosts) {
            UserDefaults.standard.set(data, forKey: key)
        }
    }
}
