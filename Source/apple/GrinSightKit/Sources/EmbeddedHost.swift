/// Why the wallet inside the program did not start.
public enum HostStartError: Error, Equatable, Sendable {
    /// The one before is still closing. A thread cannot be ended from outside.
    case stillEnding
    case failed
}

#if os(iOS)
import CGrinSightHost
import Darwin
import Foundation

/// The wallet of this program: no program may start another on a phone, so it
/// runs on threads here and is spoken to over a pair of pipes, in the same
/// lines as its process on a computer. It ends when its input is closed: it
/// locks the profile first (ADR-073).
public final class HostProcess: Sendable {
    public let client: HostClient

    /// Names the helpers built into the program. Before anything else.
    public static func prepare() { gs_prepare() }

    /// A network appeared, or the program is on the screen again. The wallet
    /// looks for its peers anew; the route stays the one the owner chose.
    public static func networkIsBack() { gs_network_ready() }

    /// Starts the wallet and gives it the device's key, which is wiped here
    /// whatever comes of it.
    public init(arguments: [String], key: SecretBytes) throws {
        defer { key.wipe() }
        let list = try JSONValue.array(arguments.map(JSONValue.string)).encoded()
        var questions: [Int32] = [-1, -1]
        var answers: [Int32] = [-1, -1]
        guard Darwin.pipe(&questions) == 0 else { throw HostStartError.failed }
        guard Darwin.pipe(&answers) == 0 else {
            for end in questions { _ = Darwin.close(end) }
            throw HostStartError.failed
        }
        // two of the four ends go to the wallet, which closes them in any case
        let started = list.withUnsafeBytes { bytes in
            gs_host_start(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, questions[0], answers[1])
        }
        guard started == 0 else {
            _ = Darwin.close(questions[1])
            _ = Darwin.close(answers[0])
            // the numbers are those of grinsight_ios.h
            throw started == 2 ? HostStartError.stillEnding : HostStartError.failed
        }
        let transport = PipeTransport(reading: answers[0], writing: questions[1], onInterrupt: {})
        // before any question, as the wallet of a phone wants it (ADR-074)
        transport.write(DeviceKey.line(key)) { _ in }
        client = HostClient(transport: transport)
    }

    /// Closes the wallet's input and waits for it to lock the profile and end.
    /// It is not cut off: after half a minute it is left to end by itself, and
    /// until then no other wallet starts.
    public func stop() async {
        await client.close()
        for _ in 0..<300 where gs_host_running() != 0 { try? await Task.sleep(for: .milliseconds(100)) }
    }
}
#endif
