import Foundation
import Security

enum TokenKeychainError: Error {
    case status(OSStatus)
    case invalidData
}

/// Token storage only. Metadata never lives here; the token never lives in
/// UserDefaults and is never logged.
enum TokenKeychain {
    static let service = "dev.audiobridge.token"

    static func account(host: String, audioPort: UInt16) -> String {
        "\(host):\(audioPort)"
    }

    static func save(token: Data, account: String) throws {
        guard token.count == 32 else { throw TokenKeychainError.invalidData }

        let baseQuery: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account
        ]
        let valueAttributes: [String: Any] = [
            kSecValueData as String: token
        ]

        let updateStatus = SecItemUpdate(baseQuery as CFDictionary,
                                         valueAttributes as CFDictionary)
        if updateStatus == errSecSuccess { return }
        guard updateStatus == errSecItemNotFound else {
            throw TokenKeychainError.status(updateStatus)
        }

        var addQuery = baseQuery
        addQuery[kSecValueData as String] = token
        addQuery[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let addStatus = SecItemAdd(addQuery as CFDictionary, nil)
        guard addStatus == errSecSuccess else {
            throw TokenKeychainError.status(addStatus)
        }
    }

    static func load(account: String) throws -> Data? {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecReturnData as String: true,
            kSecMatchLimit as String: kSecMatchLimitOne
        ]
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else {
            throw TokenKeychainError.status(status)
        }
        guard let data = result as? Data, data.count == 32 else {
            throw TokenKeychainError.invalidData
        }
        return data
    }

    static func delete(account: String) {
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account
        ]
        _ = SecItemDelete(query as CFDictionary)
    }
}
