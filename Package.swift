// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "Sotto",
    platforms: [.macOS("15.0")],
    products: [.library(name: "SottoASR", type: .dynamic, targets: ["SottoASR"])],
    dependencies: [
        .package(url: "https://github.com/FluidInference/FluidAudio.git", exact: "0.15.6")
    ],
    targets: [
        .target(
            name: "SottoASR",
            dependencies: [.product(name: "FluidAudio", package: "FluidAudio")]
        )
    ]
)
