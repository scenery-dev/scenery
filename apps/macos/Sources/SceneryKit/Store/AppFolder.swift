import Foundation

/// The app's own folder, `~/Library/Application Support/dev.scenery.mac`.
/// Not the runner's `Scenery` folder. Nothing creates it until the app
/// first saves something.
public struct AppFolder: Equatable {
    public let url: URL

    public init(url: URL) {
        self.url = url
    }

    public static func standard(fileManager: FileManager = .default) -> AppFolder {
        let support = fileManager.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? fileManager.homeDirectoryForCurrentUser.appendingPathComponent("Library/Application Support")
        return AppFolder(url: support.appendingPathComponent("dev.scenery.mac", isDirectory: true))
    }

    /// Creates the folder (owner-only) when it is missing.
    func create() throws {
        try FileManager.default.createDirectory(
            at: url, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    }

    /// Writes `data` to `name` through a temporary file in the same folder
    /// and a rename, so a reader never sees half a file.
    func write(_ data: Data, to name: String) throws -> URL {
        try create()
        let file = url.appendingPathComponent(name)
        try data.write(to: file, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: file.path)
        return file
    }

    /// Removes `name` if it exists, then the folder if that left it empty.
    func remove(_ name: String) throws {
        let file = url.appendingPathComponent(name)
        if FileManager.default.fileExists(atPath: file.path) {
            try FileManager.default.removeItem(at: file)
        }
        if let rest = try? FileManager.default.contentsOfDirectory(atPath: url.path), rest.isEmpty {
            try? FileManager.default.removeItem(at: url)
        }
    }
}
