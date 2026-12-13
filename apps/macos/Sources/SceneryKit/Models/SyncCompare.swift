import Foundation

/// `scenery sync compare <held id> --json`, schema 1: a held copy of a skill against the synced copy (or, with
/// none, the other held copies). Read-only. Decode with `RunnerJSON.decoder()`.
public struct SyncCompareReport: Decodable, Equatable {
    public struct CopyRef: Decodable, Equatable {
        public let id: String
        /// `~`-masked.
        public let path: String

        public init(id: String, path: String) {
            self.id = id
            self.path = path
        }
    }

    /// One copy the held copy is compared with.
    public struct Counterpart: Decodable, Equatable {
        public let id: String
        public let path: String
        /// The synced copy at `~/.agents/skills/<name>`; false for another held copy.
        public let published: Bool
        /// The synced copy is the user's own (true) or a catalog skill (false); nil for another held copy.
        public let own: Bool?
        public let files: [File]
    }

    public struct File: Decodable, Equatable {
        public let path: String
        public let status: Status
        /// The text was not sent: not UTF-8, holds a NUL, or over the runner's size cap.
        public let binaryOrLarge: Bool
        /// The text was left out because the whole report was over its cap.
        public let truncated: Bool
        public let here: Side?
        public let other: Side?
        /// Why the text was not sent although it may be text: `secret_name` (a secret-named file such as
        /// `.env*`, `*.pem`, `*.key`; `binary_or_large` is then true). Nil otherwise.
        public let withheld: String?
    }

    public enum Status: String, Decodable, Equatable {
        case same, changed
        case onlyHere = "only_here"
        case onlyOther = "only_other"
        case unknown

        public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
    }

    public struct Side: Decodable, Equatable {
        public let kind: Kind
        public let size: Int64?
        public let sha256: String?
        public let exec: Bool
        public let text: String?
        /// A link's `~`-masked target; never followed.
        public let target: String?

        private enum CodingKeys: String, CodingKey { case kind, size, sha256, exec, text, target }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            kind = try c.decode(Kind.self, forKey: .kind)
            size = try c.decodeIfPresent(Int64.self, forKey: .size)
            sha256 = try c.decodeIfPresent(String.self, forKey: .sha256)
            exec = try c.decodeIfPresent(Bool.self, forKey: .exec) ?? false
            text = try c.decodeIfPresent(String.self, forKey: .text)
            target = try c.decodeIfPresent(String.self, forKey: .target)
        }
    }

    public enum Kind: String, Decodable, Equatable {
        case file, symlink, dir, unknown

        public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
    }

    public enum Outcome: String, Decodable, Equatable {
        case compared, refused
        case notFound = "not_found"
        case failed, unknown

        public init(from decoder: Decoder) throws { self = try decodeOrUnknown(decoder, Self.unknown) }
    }

    public let schema: Int
    public let command: String
    public let presence: Presence
    public let id: String
    public let result: Outcome
    /// Plain words, shown as they are.
    public let message: String
    public let name: String?
    public let here: CopyRef?
    public let against: [Counterpart]
    /// Some text was left out because the report was over its cap.
    public let truncated: Bool
}

/// A `sync compare` report and its exit code: 0 compared, 2 refused, 1 failed.
public struct SyncCompareResult: Equatable {
    public let report: SyncCompareReport
    public let exitCode: Int32

    public init(report: SyncCompareReport, exitCode: Int32) {
        self.report = report
        self.exitCode = exitCode
    }
}
