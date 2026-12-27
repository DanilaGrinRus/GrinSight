#if os(macOS)
import Darwin
import Foundation

/// The wallet process of this window. It is started with arguments that hold
/// nothing secret, spoken to over its standard input and output, and ends when
/// its input is closed: it locks the profile first (ADR-073).
public final class HostProcess: Sendable {
    public let client: HostClient
    private let pid: pid_t
    private let ended: AsyncStream<Void>
    /// Kept while the wallet runs, so that its end is told. Not used again.
    private struct Kept: @unchecked Sendable { let process: Process }
    private let kept: Kept

    /// Starts `program`. Throws when it cannot be started at all.
    public init(program: URL, arguments: [String]) throws {
        let process = Process()
        let (input, output) = (Pipe(), Pipe())
        process.executableURL = program
        process.arguments = arguments
        process.standardInput = input
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        let (ended, sink) = AsyncStream.makeStream(of: Void.self, bufferingPolicy: .bufferingNewest(1))
        process.terminationHandler = { _ in sink.finish() }
        // copies of our two ends, owned by the transport from here on
        let writing = dup(input.fileHandleForWriting.fileDescriptor)
        let reading = dup(output.fileHandleForReading.fileDescriptor)
        guard writing >= 0, reading >= 0 else {
            for copy in [writing, reading] where copy >= 0 { _ = Darwin.close(copy) }
            throw CocoaError(.fileReadUnknown)
        }
        // the wallet must not inherit its own writing end: its input would never end
        _ = fcntl(writing, F_SETFD, FD_CLOEXEC)
        _ = fcntl(reading, F_SETFD, FD_CLOEXEC)
        do {
            try process.run()
        } catch {
            _ = Darwin.close(writing)
            _ = Darwin.close(reading)
            throw error
        }
        for handle in [input.fileHandleForReading, input.fileHandleForWriting, output.fileHandleForReading, output.fileHandleForWriting] {
            try? handle.close()
        }
        let pid = process.processIdentifier
        self.pid = pid
        self.ended = ended
        kept = Kept(process: process)
        client = HostClient(transport: PipeTransport(reading: reading, writing: writing, onInterrupt: { _ = Darwin.kill(pid, SIGKILL) }))
    }

    /// Ends the process at once, as a crash would. For the tests.
    func kill() { _ = Darwin.kill(pid, SIGKILL) }

    /// Closes the wallet's input and waits for it to lock the profile and
    /// end; one that does not end in five seconds is ended.
    public func stop() async {
        await client.close()
        let pid = self.pid
        let overdue = Task.detached {
            do { try await Task.sleep(for: .seconds(5)) } catch { return }
            _ = Darwin.kill(pid, SIGKILL)
        }
        for await _ in ended {}
        overdue.cancel()
    }
}
#endif
