// The Secure Enclave key a saved account needs besides its password, called from
// enclave.rs. Swift for the reason given in touch_id.swift.

import CryptoKit
import Foundation

/// Runs `work` and says 0, or the code of the error that stopped it.
private func code(_ work: () throws -> Void) -> Int {
    do {
        try work()
        return 0
    } catch {
        let code = (error as NSError).code
        return code == 0 ? -1 : code
    }
}

@_cdecl("sealbook_enclave_available")
public func enclaveAvailable() -> Bool {
    SecureEnclave.isAvailable
}

/// Makes a key that asks nothing of the person and works only while the Mac is
/// unlocked, which is CryptoKit's default. What comes back is encrypted so that
/// only this Mac's Secure Enclave can load it. `length` holds the size of `out`,
/// then what was written.
@_cdecl("sealbook_enclave_create")
public func enclaveCreate(
    _ out: UnsafeMutablePointer<UInt8>, _ length: UnsafeMutablePointer<Int>
) -> Int {
    code {
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey().dataRepresentation
        guard key.count <= length.pointee else { throw CryptoKitError.incorrectParameterSize }
        key.copyBytes(to: out, count: key.count)
        length.pointee = key.count
    }
}

/// `point` is an uncompressed SEC1 point, and `out` holds 32 bytes.
@_cdecl("sealbook_enclave_agree")
public func enclaveAgree(
    _ key: UnsafePointer<UInt8>, _ keyLength: Int,
    _ point: UnsafePointer<UInt8>, _ pointLength: Int,
    _ out: UnsafeMutablePointer<UInt8>
) -> Int {
    code {
        let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(
            dataRepresentation: Data(bytes: key, count: keyLength))
        let point = try P256.KeyAgreement.PublicKey(
            x963Representation: UnsafeBufferPointer(start: point, count: pointLength))
        try key.sharedSecretFromKeyAgreement(with: point).withUnsafeBytes { secret in
            guard secret.count == 32 else { throw CryptoKitError.incorrectParameterSize }
            UnsafeMutableRawPointer(out).copyMemory(
                from: secret.baseAddress!, byteCount: secret.count)
        }
    }
}
