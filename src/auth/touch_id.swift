// The Secure Enclave half of Touch ID unlock, called from touch_id.rs.
//
// This is Swift because CryptoKit is the only public API that can save a Secure
// Enclave key without the Keychain. A biometry-gated Keychain item needs an
// entitlement that an ad-hoc signed app cannot have.

import CryptoKit
import Foundation
import LocalAuthentication
import Security

// Mirrored by `Status` in touch_id.rs.
private enum Status: Int32 {
    case ok = 0
    case unavailable = 1
    case cancelled = 2
    case fingerprintsChanged = 3
    case lockedOut = 4
    case failed = 5
}

private struct Sealed: Codable {
    /// The private key, encrypted so that only this Mac's Secure Enclave can load it.
    let key: Data
    let ephemeral: Data
    let box: Data
    /// Which fingerprints were enrolled when this was made.
    let fingerprints: Data
}

private struct Failure: Error {
    let status: Status
}

/// A context that can use Touch ID now, with the id of the enrolled set of fingerprints.
private func biometry() throws -> (LAContext, Data) {
    let context = LAContext()
    var error: NSError?
    guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &error),
        let fingerprints = context.evaluatedPolicyDomainState
    else {
        throw Failure(status: error?.code == LAError.biometryLockout.rawValue ? .lockedOut : .unavailable)
    }
    return (context, fingerprints)
}

private func recordKey(_ secret: SharedSecret, _ binding: Data) -> SymmetricKey {
    secret.hkdfDerivedSymmetricKey(
        using: SHA256.self, salt: Data("sealbook-touch-id-v1".utf8), sharedInfo: binding,
        outputByteCount: 32)
}

private func seal(_ secret: UnsafeBufferPointer<UInt8>, _ binding: Data) throws -> Data {
    guard SecureEnclave.isAvailable else { throw Failure(status: .unavailable) }
    let (_, fingerprints) = try biometry()
    // `biometryCurrentSet` makes the Enclave itself drop the key when a finger is added or removed.
    guard
        let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            [.privateKeyUsage, .biometryCurrentSet], nil)
    else { throw Failure(status: .failed) }
    let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: access)
    // Sealing needs only the public half, so nothing is asked of the person here.
    let ephemeral = P256.KeyAgreement.PrivateKey()
    let shared = try ephemeral.sharedSecretFromKeyAgreement(with: key.publicKey)
    guard
        let box = try AES.GCM.seal(secret, using: recordKey(shared, binding), authenticating: binding)
            .combined
    else { throw Failure(status: .failed) }
    return try PropertyListEncoder().encode(
        Sealed(
            key: key.dataRepresentation, ephemeral: ephemeral.publicKey.rawRepresentation, box: box,
            fingerprints: fingerprints))
}

private func open(_ record: Data, _ binding: Data, _ reason: String) throws -> Data {
    let sealed = try PropertyListDecoder().decode(Sealed.self, from: record)
    let (context, fingerprints) = try biometry()
    if fingerprints != sealed.fingerprints { throw Failure(status: .fingerprintsChanged) }
    context.localizedReason = reason
    context.localizedCancelTitle = "Use Password"
    // The login password must not stand in for a finger.
    context.localizedFallbackTitle = ""
    let key = try SecureEnclave.P256.KeyAgreement.PrivateKey(
        dataRepresentation: sealed.key, authenticationContext: context)
    // Shows the Touch ID prompt and blocks until it is answered.
    let shared = try key.sharedSecretFromKeyAgreement(
        with: P256.KeyAgreement.PublicKey(rawRepresentation: sealed.ephemeral))
    return try AES.GCM.open(
        AES.GCM.SealedBox(combined: sealed.box), using: recordKey(shared, binding),
        authenticating: binding)
}

private func status(of error: Error) -> Status {
    if let failure = error as? Failure { return failure.status }
    let error = error as NSError
    guard error.domain == LAError.errorDomain else { return .failed }
    switch LAError.Code(rawValue: error.code) {
    case .userCancel, .appCancel, .systemCancel, .userFallback: return .cancelled
    case .biometryLockout: return .lockedOut
    case .biometryNotAvailable, .biometryNotEnrolled: return .unavailable
    default: return .failed
    }
}

private func data(_ bytes: UnsafePointer<UInt8>, _ length: Int) -> Data {
    Data(bytes: bytes, count: length)
}

/// Hands a result to Rust, which gives it back to `sealbook_touch_id_free`.
private func reply(
    _ out: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>,
    _ outLength: UnsafeMutablePointer<Int>,
    _ work: () throws -> Data
) -> Int32 {
    do {
        var result = try work()
        // It may be the password. Nothing else holds it, so this wipes the
        // bytes themselves and not a copy.
        defer {
            result.withUnsafeMutableBytes { bytes in
                _ = memset_s(bytes.baseAddress, bytes.count, 0, bytes.count)
            }
        }
        let buffer = UnsafeMutablePointer<UInt8>.allocate(capacity: result.count)
        result.copyBytes(to: buffer, count: result.count)
        out.pointee = buffer
        outLength.pointee = result.count
        return Status.ok.rawValue
    } catch {
        return status(of: error).rawValue
    }
}

@_cdecl("sealbook_touch_id_available")
public func touchIdAvailable() -> Bool {
    SecureEnclave.isAvailable && (try? biometry()) != nil
}

@_cdecl("sealbook_touch_id_seal")
public func touchIdSeal(
    _ secret: UnsafePointer<UInt8>, _ secretLength: Int,
    _ binding: UnsafePointer<UInt8>, _ bindingLength: Int,
    _ out: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>,
    _ outLength: UnsafeMutablePointer<Int>
) -> Int32 {
    reply(out, outLength) {
        // The password is read where Rust holds it, which Rust wipes.
        try seal(
            UnsafeBufferPointer(start: secret, count: secretLength), data(binding, bindingLength))
    }
}

@_cdecl("sealbook_touch_id_open")
public func touchIdOpen(
    _ record: UnsafePointer<UInt8>, _ recordLength: Int,
    _ binding: UnsafePointer<UInt8>, _ bindingLength: Int,
    _ reason: UnsafePointer<CChar>,
    _ out: UnsafeMutablePointer<UnsafeMutablePointer<UInt8>?>,
    _ outLength: UnsafeMutablePointer<Int>
) -> Int32 {
    reply(out, outLength) {
        try open(
            data(record, recordLength), data(binding, bindingLength), String(cString: reason))
    }
}

/// Wipes before freeing, since the buffer may have held the password.
@_cdecl("sealbook_touch_id_free")
public func touchIdFree(_ buffer: UnsafeMutablePointer<UInt8>, _ length: Int) {
    memset_s(buffer, length, 0, length)
    buffer.deallocate()
}
