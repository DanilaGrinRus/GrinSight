import Darwin
import Foundation
import Security

/// The device's key in the Keychain: it stays on this device, is not sent to
/// iCloud, and can be read after the first unlock, because the wallet receives
/// with the screen off (ADR-074).
public struct KeychainVault: KeyVault {
    private let service = "org.grinsight.device-key"
    private let account = "guard-v1"

    public init() {}

    private func record(_ account: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service, kSecAttrAccount: account,
         kSecAttrSynchronizable: false, kSecUseDataProtectionKeychain: true]
    }

    public func read() -> KeyAnswer { read(account) }

    private func read(_ account: String) -> KeyAnswer {
        var query = record(account)
        query[kSecReturnData] = true
        query[kSecMatchLimit] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        switch status {
        case errSecSuccess:
            guard let data = item as? Data else { return .failed(errSecDecode) }
            // the copy of the system cannot be wiped; ours can
            return .found(data.withUnsafeBytes { SecretBytes(copying: $0) })
        case errSecItemNotFound: return .absent
        case errSecInteractionNotAllowed: return .locked
        default: return .failed(status)
        }
    }

    public func add(_ key: SecretBytes) -> KeyWrite { add(key, as: account) }

    private func add(_ key: SecretBytes, as account: String) -> KeyWrite {
        var item = record(account)
        item[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = key.withBytes { bytes in
            item[kSecValueData] = Data(bytes)
            return SecItemAdd(item as CFDictionary, nil)
        }
        switch status {
        case errSecSuccess: return .added
        case errSecDuplicateItem: return .exists
        case errSecInteractionNotAllowed: return .locked
        default: return .failed(status)
        }
    }

    public func probe() -> KeyWrite {
        let name = "probe-" + UUID().uuidString
        let mark = SecretBytes(name)
        let written = add(mark, as: name)
        guard written == .added else { return written }
        let found = read(name)
        let removed = SecItemDelete(record(name) as CFDictionary)
        switch found {
        case .found(let back): return back.matches(mark) && removed == errSecSuccess ? .added : .failed(errSecDecode)
        case .absent: return .failed(errSecItemNotFound)
        case .locked: return .locked
        case .failed(let code): return .failed(code)
        }
    }

    public func random(_ count: Int) -> SecretBytes? {
        var bytes = [UInt8](repeating: 0, count: count)
        defer { bytes.withUnsafeMutableBytes { if let base = $0.baseAddress { memset_s(base, $0.count, 0, $0.count) } } }
        guard SecRandomCopyBytes(kSecRandomDefault, count, &bytes) == errSecSuccess else { return nil }
        return bytes.withUnsafeBytes { SecretBytes(copying: $0) }
    }
}
