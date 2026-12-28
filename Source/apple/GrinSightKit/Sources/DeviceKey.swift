import Foundation

/// What the keeper of keys said when it was asked for the device's key.
public enum KeyAnswer: Sendable {
    case found(SecretBytes)
    /// There is no such record. Not said when the keeper only failed to look.
    case absent
    /// The device has not been unlocked since it was switched on.
    case locked
    case failed(Int32)
}

/// What came of adding a record.
public enum KeyWrite: Equatable, Sendable {
    case added
    /// Somebody has added one in the meantime.
    case exists
    case locked
    case failed(Int32)
}

/// The Keychain as the device's key needs it. The tests put their own in its place.
public protocol KeyVault: Sendable {
    func read() -> KeyAnswer
    func add(_ key: SecretBytes) -> KeyWrite
    /// Makes a throwaway record, finds it again and removes it.
    func probe() -> KeyWrite
    /// Random bytes of the system, `nil` when it gives none.
    func random(_ count: Int) -> SecretBytes?
}

public enum DeviceKeyError: Error, Equatable, Sendable {
    /// Unlock the device and open the wallet again.
    case locked
    /// A record of an unexpected size, or one that did not come back as written. It is left as it is.
    case damaged
    case noRandomness
    /// The Keychain refused; its own code.
    case refused(Int32)
}

/// The 32 bytes this device keeps for the rollback guard of its wallets
/// (ADR-074). They spend nothing and open nothing by themselves. A new key
/// makes the guard of every wallet here foreign, so a refusal of the Keychain
/// is never taken for "there is no key".
public enum DeviceKey {
    public static let length = 32

    /// The key, made on first use. `hasWallets`: a wallet is on this device
    /// already, so a missing key is unexpected and is believed only after the
    /// Keychain has shown that it finds what it is given.
    public static func load(from vault: some KeyVault, hasWallets: Bool) throws(DeviceKeyError) -> SecretBytes {
        if let key = try look(in: vault) { return key }
        if hasWallets {
            switch vault.probe() {
            case .added: break
            case .locked: throw .locked
            case .exists: throw .damaged
            case .failed(let code): throw .refused(code)
            }
            // asked again only now
            if let key = try look(in: vault) { return key }
        }
        guard let made = vault.random(length) else { throw .noRandomness }
        guard made.count == length else {
            made.wipe()
            throw .noRandomness
        }
        let written = vault.add(made)
        do throws(DeviceKeyError) {
            switch written {
            case .added, .exists: break
            case .locked: throw .locked
            case .failed(let code): throw .refused(code)
            }
            // the record must open again before anything relies on it
            guard let kept = try look(in: vault) else { throw .damaged }
            guard written == .exists || kept.matches(made) else {
                kept.wipe()
                throw .damaged
            }
            made.wipe()
            return kept
        } catch {
            made.wipe()
            throw error
        }
    }

    private static func look(in vault: some KeyVault) throws(DeviceKeyError) -> SecretBytes? {
        switch vault.read() {
        case .found(let key):
            guard key.count == length else {
                key.wipe()
                throw .damaged
            }
            return key
        case .absent: return nil
        case .locked: throw .locked
        case .failed(let code): throw .refused(code)
        }
    }

    /// The one line the wallet is given before any request
    /// (`--device-key-stdin`), with its end. The host takes exactly this
    /// (`device_key_line` in `paycore/host/src/lib.rs`).
    public static func line(_ key: SecretBytes) -> SecretBytes {
        let head = #"{"jsonrpc":"2.0","method":"host.device_key","params":{"key":""#
        let tail = "\"}}\n"
        let line = SecretBytes(capacity: head.utf8.count + key.count * 2 + tail.utf8.count)
        append(head, to: line)
        let digits = Array("0123456789abcdef".utf8)
        key.withBytes { bytes in
            for byte in bytes {
                withUnsafeBytes(of: (digits[Int(byte >> 4)], digits[Int(byte & 15)])) { line.append($0) }
            }
        }
        append(tail, to: line)
        return line
    }

    private static func append(_ text: String, to line: SecretBytes) {
        var text = text
        text.withUTF8 { line.append(UnsafeRawBufferPointer($0)) }
    }
}

/// Asks the system to leave a folder out of backups. It is a request, not a
/// promise of the system: against another device the key above protects.
public enum BackupExclusion {
    /// Marks the folder and reads the mark back.
    public static func mark(_ folder: URL) -> Bool {
        var marked = URL(fileURLWithPath: folder.path, isDirectory: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        guard (try? marked.setResourceValues(values)) != nil else { return false }
        // a fresh address: the first one remembers what it was told
        let again = URL(fileURLWithPath: folder.path, isDirectory: true)
        return (try? again.resourceValues(forKeys: [.isExcludedFromBackupKey]))?.isExcludedFromBackup == true
    }
}
