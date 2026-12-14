// Run on macOS with the FinderSync.swift source, for example
// xcrun swiftc packaging/macos/finder-sync/FinderSync.swift scripts/test-finder-tickets.swift -o target/test-finder-tickets && target/test-finder-tickets
import Foundation

@main
struct FinderTicketTests {
    static func main() throws {
        let fm = FileManager.default
        let dir = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: dir, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: dir) }

        // Advance the cleanup clock so the symlink itself is also stale.
        let now = Date().addingTimeInterval(120)
        let stale = now.addingTimeInterval(-120)
        let stem = "handoff-0123456789abcdef0123456789abcdef"
        let expired = [stem + ".json", stem + ".claimed-123-4"]
        let keep = ["handoff-notes.json", stem + ".json.bak", stem + ".claimed-1-x"]
        for name in expired + keep {
            let url = dir.appendingPathComponent(name)
            try Data().write(to: url)
            try fm.setAttributes([.modificationDate: stale], ofItemAtPath: url.path)
        }

        let fresh = dir.appendingPathComponent(stem + ".claimed-123-5")
        try Data().write(to: fresh)
        try fm.setAttributes([.modificationDate: now], ofItemAtPath: fresh.path)
        let folder = dir.appendingPathComponent(stem + ".claimed-123-6")
        try fm.createDirectory(at: folder, withIntermediateDirectories: false)
        try Data().write(to: folder.appendingPathComponent("keep"))
        try fm.setAttributes([.modificationDate: stale], ofItemAtPath: folder.path)
        let link = dir.appendingPathComponent(stem + ".claimed-123-7")
        try fm.createSymbolicLink(at: link, withDestinationURL: dir.appendingPathComponent(keep[0]))

        FinderSync.pruneStaleTickets(in: dir, now: now)
        let remaining = try fm.contentsOfDirectory(atPath: dir.path)
        let expected = keep + [fresh, folder, link].map { $0.lastPathComponent }
        precondition(Set(remaining) == Set(expected), "Unexpected remaining entries: \(remaining)")
        precondition(fm.fileExists(atPath: folder.appendingPathComponent("keep").path))
    }
}
