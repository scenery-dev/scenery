// swift-tools-version:5.9
import PackageDescription

let package = Package(
    name: "Scenery",
    platforms: [.macOS(.v12)],
    products: [
        .executable(name: "SceneryApp", targets: ["SceneryApp"])
    ],
    targets: [
        .target(name: "SceneryKit"),
        .executableTarget(name: "SceneryApp", dependencies: ["SceneryKit"]),
        .testTarget(name: "SceneryKitTests", dependencies: ["SceneryKit", "SceneryApp"]),
    ],
    swiftLanguageVersions: [.v5]
)
