import Cocoa
import Darwin
import FinderSync
import Security

@objc(SkylisFinderSync)
final class FinderSync: FIFinderSync {
    private static let ticketPrefix = "handoff-"
    private static let ticketSuffix = ".json"
    private static let staleTicketAgeSeconds: TimeInterval = 60
    private static let pruneCooldownSeconds: TimeInterval = 30
    private static let maxPruneEntriesPerPass = 64

    private let ticketQueue = DispatchQueue(
        label: "dev.skylis.file-manager.finder-sync.ticket",
        qos: .userInitiated
    )
    private var lastPruneDate: Date = .distantPast

    override init() {
        super.init()
        // Monitor root filesystem only by default to avoid macOS 15.2+/26.1+
        // external-volume sidebar icon regression (FB16171915).
        FIFinderSyncController.default().directoryURLs = [URL(fileURLWithPath: "/")]
    }

    override var toolbarItemName: String {
        "Skylisで開く"
    }

    override var toolbarItemToolTip: String {
        "現在のフォルダーをSkylisで開く"
    }

    override var toolbarItemImage: NSImage {
        if let symbol = NSImage(
            systemSymbolName: "arrow.up.right.square",
            accessibilityDescription: "Skylisで開く"
        ) {
            symbol.isTemplate = true
            return symbol
        }
        return NSImage(size: NSSize(width: 18, height: 18))
    }

    override func menu(for menuKind: FIMenuKind) -> NSMenu? {
        let action: Selector
        switch menuKind {
        case .contextualMenuForItems:
            action = #selector(openSelectedInSkylis(_:))
        case .contextualMenuForContainer, .contextualMenuForSidebar, .toolbarItemMenu:
            action = #selector(openContainerInSkylis(_:))
        @unknown default:
            return nil
        }
        let menu = NSMenu(title: "")
        let item = NSMenuItem(title: "Skylisで開く", action: action, keyEquivalent: "")
        item.target = self
        menu.addItem(item)
        return menu
    }

    @IBAction func openSelectedInSkylis(_ sender: AnyObject?) {
        let controller = FIFinderSyncController.default()
        let containerPath = controller.targetedURL()?.path
        // Do not call resourceValues() inside the sandboxed .appex (EPERM on TCC folders).
        // Pass the raw item path and let the unsandboxed Skylis app resolve directories/packages/files.
        let targetPath = controller.selectedItemURLs()?.first?.path ?? containerPath
        sendSwitchRequest(path: targetPath, finderWindow: containerPath)
    }

    @IBAction func openContainerInSkylis(_ sender: AnyObject?) {
        let containerPath = FIFinderSyncController.default().targetedURL()?.path
        sendSwitchRequest(path: containerPath, finderWindow: containerPath)
    }

    private func sendSwitchRequest(path: String?, finderWindow: String?) {
        guard let path = path, !path.isEmpty else {
            return
        }
        let windowPath = (finderWindow?.isEmpty == false) ? finderWindow! : path

        ticketQueue.async { [weak self] in
            guard let self = self else { return }
            let token = self.writeHandoffTicket(path: path, finderWindow: windowPath)

            var components = URLComponents()
            components.scheme = "skylis"
            components.host = "switch"
            var items = [URLQueryItem(name: "path", value: path)]
            if let token = token {
                items.append(URLQueryItem(name: "token", value: token))
            }
            components.queryItems = items
            if let encoded = components.percentEncodedQuery {
                components.percentEncodedQuery = encoded.replacingOccurrences(of: "+", with: "%2B")
            }
            guard let url = components.url else {
                return
            }
            NSWorkspace.shared.open(url)
        }
    }

    private func writeHandoffTicket(path: String, finderWindow: String) -> String? {
        let tempDir = FileManager.default.temporaryDirectory
        pruneStaleTicketsIfNeeded(in: tempDir)

        let token = generateToken()
        let nowMs = UInt64(Date().timeIntervalSince1970 * 1000)
        let payload: [String: Any] = [
            "version": 1,
            "path": path,
            "finder_window": finderWindow,
            "created_at_ms": nowMs,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: payload, options: []) else {
            return nil
        }
        let fileURL = tempDir.appendingPathComponent("\(Self.ticketPrefix)\(token)\(Self.ticketSuffix)")
        do {
            try data.write(to: fileURL, options: .atomic)
            return token
        } catch {
            return nil
        }
    }

    private func generateToken() -> String {
        var bytes = [UInt8](repeating: 0, count: 16)
        if SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes) == errSecSuccess {
            return bytes.map { String(format: "%02x", $0) }.joined()
        }
        return UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
    }

    private func pruneStaleTicketsIfNeeded(in directory: URL) {
        let now = Date()
        guard now.timeIntervalSince(lastPruneDate) >= Self.pruneCooldownSeconds else {
            return
        }
        lastPruneDate = now
        Self.pruneStaleTickets(in: directory, now: now)
    }

    static func pruneStaleTickets(in directory: URL, now: Date) {
        let keys: Set<URLResourceKey> = [.contentModificationDateKey, .isRegularFileKey, .isSymbolicLinkKey]
        let fm = FileManager.default
        guard let enumerator = fm.enumerator(
            at: directory,
            includingPropertiesForKeys: Array(keys),
            options: [.skipsSubdirectoryDescendants, .skipsHiddenFiles]
        ) else {
            return
        }
        let cutoff = now.addingTimeInterval(-Self.staleTicketAgeSeconds)
        var inspected = 0
        for case let url as URL in enumerator {
            inspected += 1
            if inspected > Self.maxPruneEntriesPerPass {
                break
            }
            let name = url.lastPathComponent
            // Rust renames a claimed ticket to handoff-<token>.claimed-<pid>-<seq>.
            guard name.range(
                of: #"\Ahandoff-[0-9a-f]{32}\.(json|claimed-[0-9]+-[0-9]+)\z"#,
                options: .regularExpression
            ) != nil,
                let values = try? url.resourceValues(forKeys: keys),
                values.isRegularFile == true,
                values.isSymbolicLink == false,
                let modified = values.contentModificationDate,
                modified < cutoff
            else {
                continue
            }
            // Never recursively remove a directory, even if the entry changes after inspection.
            _ = unlink(url.path)
        }
    }
}
