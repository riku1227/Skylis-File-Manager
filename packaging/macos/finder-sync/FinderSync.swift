import Cocoa
import FinderSync

@objc(SkylisFinderSync)
final class FinderSync: FIFinderSync {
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
        var components = URLComponents()
        components.scheme = "skylis"
        components.host = "switch"
        var items = [URLQueryItem(name: "path", value: path)]
        if let windowPath = finderWindow, !windowPath.isEmpty {
            items.append(URLQueryItem(name: "finder_window", value: windowPath))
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
