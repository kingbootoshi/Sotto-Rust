import FluidAudio
import Foundation

public typealias Completion = @convention(c) (UnsafeMutableRawPointer, Int32, UnsafePointer<CChar>?, Double, Double, Double, UnsafePointer<CChar>?) -> Void

// The Rust recognition worker waits for completion before sending another request.
private var manager: AsrManager?

@_cdecl("sotto_prepare")
public func prepare(_ model: Int32, _ context: UnsafeMutableRawPointer, _ done: @escaping Completion) {
    Task {
        do {
            manager = nil
            let models = try await AsrModels.downloadAndLoad(version: model == 3 ? .v3 : .v2)
            manager = AsrManager(config: .default, models: models)
            done(context, 0, nil, 0, 0, 0, nil)
        } catch {
            error.localizedDescription.withCString { done(context, 1, nil, 0, 0, 0, $0) }
        }
    }
}

@_cdecl("sotto_recognize")
public func recognize(_ path: UnsafePointer<CChar>, _ context: UnsafeMutableRawPointer, _ done: @escaping Completion) {
    let url = URL(fileURLWithPath: String(cString: path))
    Task {
        guard let manager else {
            done(context, 1, nil, 0, 0, 0, "The speech model is still loading.")
            return
        }
        do {
            var decoder = try TdtDecoderState(decoderLayers: 2)
            let result = try await manager.transcribe(url, decoderState: &decoder)
            result.text.withCString {
                done(context, 0, $0, Double(result.confidence), Double(result.duration), Double(result.processingTime), nil)
            }
        } catch {
            error.localizedDescription.withCString { done(context, 1, nil, 0, 0, 0, $0) }
        }
    }
}
