// The camera half of QR scanning, called from camera.rs. Rust asks for the state
// and the latest frame, so no capture thread ever calls into Rust.

import AVFoundation
import Foundation

// Mirrored by `sys` in camera.rs.
private enum CameraState: Int32 {
    case starting = 0
    case running = 1
    case denied = 2
    case noCamera = 3
    case failed = 4
}

private final class Camera: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate {
    private let session = AVCaptureSession()
    private let output = AVCaptureVideoDataOutput()
    /// Starting and stopping a session block, so both happen here, in order.
    private let control = DispatchQueue(label: "app.sealbook.camera.control")
    private let frames = DispatchQueue(label: "app.sealbook.camera.frames")

    // Everything below is shared between threads and guarded by `lock`.
    private let lock = NSLock()
    private var state = CameraState.starting
    private var stopped = false
    private var luma = [UInt8]()
    private var width = 0
    private var height = 0
    private var fresh = false

    private func locked<T>(_ work: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return work()
    }

    private func set(_ next: CameraState) {
        locked { state = next }
    }

    var currentState: CameraState {
        locked { state }
    }

    /// Asks for permission first if macOS has not been told either way.
    func start() {
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            control.async { self.configure() }
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .video) { granted in
                if granted {
                    self.control.async { self.configure() }
                } else {
                    self.set(.denied)
                }
            }
        default:
            set(.denied)
        }
    }

    private static func device() -> AVCaptureDevice? {
        if #available(macOS 13.0, *), let chosen = AVCaptureDevice.systemPreferredCamera {
            return chosen
        }
        return AVCaptureDevice.default(for: .video)
    }

    private func configure() {
        // The person may have given up while the permission question was showing.
        if locked({ stopped }) { return }
        guard let device = Camera.device() else { return set(.noCamera) }
        guard let input = try? AVCaptureDeviceInput(device: device) else { return set(.failed) }
        // Biplanar, so that the first plane is the greyscale picture a QR reader wants.
        output.videoSettings = [
            kCVPixelBufferPixelFormatTypeKey as String:
                kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        ]
        output.alwaysDiscardsLateVideoFrames = true
        output.setSampleBufferDelegate(self, queue: frames)

        session.beginConfiguration()
        guard session.canAddInput(input), session.canAddOutput(output) else {
            session.commitConfiguration()
            return set(.failed)
        }
        session.addInput(input)
        session.addOutput(output)
        // A mirrored QR code does not decode. Rust mirrors the preview itself.
        if let connection = output.connection(with: .video), connection.isVideoMirroringSupported {
            connection.automaticallyAdjustsVideoMirroring = false
            connection.isVideoMirrored = false
        }
        session.commitConfiguration()

        session.startRunning()
        set(session.isRunning ? .running : .failed)
    }

    /// The camera is off by the time this returns.
    func stop() {
        locked { stopped = true }
        control.sync {
            if session.isRunning {
                session.stopRunning()
            }
            output.setSampleBufferDelegate(nil, queue: nil)
        }
    }

    func captureOutput(
        _: AVCaptureOutput, didOutput sample: CMSampleBuffer, from _: AVCaptureConnection
    ) {
        guard let picture = CMSampleBufferGetImageBuffer(sample),
            CVPixelBufferGetPlaneCount(picture) >= 1,
            CVPixelBufferLockBaseAddress(picture, .readOnly) == kCVReturnSuccess
        else { return }
        defer { CVPixelBufferUnlockBaseAddress(picture, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddressOfPlane(picture, 0) else { return }
        let columns = CVPixelBufferGetWidthOfPlane(picture, 0)
        let rows = CVPixelBufferGetHeightOfPlane(picture, 0)
        // Rows may be padded out past the picture's width.
        let stride = CVPixelBufferGetBytesPerRowOfPlane(picture, 0)
        guard columns > 0, rows > 0, stride >= columns else { return }

        locked {
            if luma.count != columns * rows {
                luma = [UInt8](repeating: 0, count: columns * rows)
            }
            luma.withUnsafeMutableBytes { target in
                guard let start = target.baseAddress else { return }
                for row in 0..<rows {
                    memcpy(start + row * columns, base + row * stride, columns)
                }
            }
            width = columns
            height = rows
            fresh = true
        }
    }

    /// Copies out a frame not yet seen. When `capacity` is too small, only the
    /// size is reported and the frame is kept.
    func take(
        into buffer: UnsafeMutablePointer<UInt8>, capacity: Int,
        width outWidth: UnsafeMutablePointer<Int>, height outHeight: UnsafeMutablePointer<Int>
    ) -> Bool {
        locked {
            guard fresh else { return false }
            outWidth.pointee = width
            outHeight.pointee = height
            guard luma.count <= capacity else { return false }
            luma.withUnsafeBufferPointer { source in
                if let start = source.baseAddress {
                    buffer.update(from: start, count: source.count)
                }
            }
            fresh = false
            return true
        }
    }
}

private func camera(_ handle: UnsafeMutableRawPointer) -> Camera {
    Unmanaged<Camera>.fromOpaque(handle).takeUnretainedValue()
}

/// Hands Rust a camera that it gives back to `sealbook_camera_stop`, once.
@_cdecl("sealbook_camera_start")
public func cameraStart() -> UnsafeMutableRawPointer {
    let camera = Camera()
    camera.start()
    return Unmanaged.passRetained(camera).toOpaque()
}

@_cdecl("sealbook_camera_state")
public func cameraState(_ handle: UnsafeMutableRawPointer) -> Int32 {
    camera(handle).currentState.rawValue
}

@_cdecl("sealbook_camera_frame")
public func cameraFrame(
    _ handle: UnsafeMutableRawPointer,
    _ buffer: UnsafeMutablePointer<UInt8>, _ capacity: Int,
    _ width: UnsafeMutablePointer<Int>, _ height: UnsafeMutablePointer<Int>
) -> Bool {
    camera(handle).take(into: buffer, capacity: capacity, width: width, height: height)
}

@_cdecl("sealbook_camera_stop")
public func cameraStop(_ handle: UnsafeMutableRawPointer) {
    Unmanaged<Camera>.fromOpaque(handle).takeRetainedValue().stop()
}
