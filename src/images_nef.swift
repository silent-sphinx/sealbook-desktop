import CoreGraphics
import CoreImage
import Foundation
import ImageIO
import Darwin

// Screen-sized output lets Core Image use its faster draft RAW renderer.
private let rawDisplayMaxSide: Float = 3_000

@_cdecl("sealbook_nef_decode")
public func decodeNef(
    _ bytes: UnsafePointer<UInt8>, _ count: Int,
    _ maxSide: UInt32, _ maxPixels: UInt64,
    _ status: UnsafeMutablePointer<Int32>,
    _ width: UnsafeMutablePointer<UInt32>,
    _ height: UnsafeMutablePointer<UInt32>
) -> UnsafeMutablePointer<UInt8>? {
    status.pointee = 2
    guard count > 0 else { return nil }
    let data = Data(bytes: bytes, count: count)
    if #available(macOS 12.0, *) {
        return decodeRaw(
            data, maxSide: maxSide, maxPixels: maxPixels,
            status: status, width: width, height: height
        )
    }
    return decodeWithImageIO(
        data, maxSide: maxSide, maxPixels: maxPixels,
        status: status, width: width, height: height
    )
}

@available(macOS 12.0, *)
private func decodeRaw(
    _ data: Data, maxSide: UInt32, maxPixels: UInt64,
    status: UnsafeMutablePointer<Int32>,
    width: UnsafeMutablePointer<UInt32>,
    height: UnsafeMutablePointer<UInt32>
) -> UnsafeMutablePointer<UInt8>? {
    // Without this hint Core Image reads this NEF's 160x120 preview IFD.
    guard let filter = CIRAWFilter(imageData: data, identifierHint: "com.nikon.raw-image") else {
        return nil
    }
    let nativeSize = filter.nativeSize
    guard nativeSize.width.isFinite, nativeSize.height.isFinite,
        nativeSize.width > 0, nativeSize.height > 0
    else { return nil }
    guard nativeSize.width <= Double(maxSide), nativeSize.height <= Double(maxSide) else {
        status.pointee = 1
        return nil
    }
    let nativePixels = UInt64(nativeSize.width.rounded(.up))
        .multipliedReportingOverflow(by: UInt64(nativeSize.height.rounded(.up)))
    guard !nativePixels.overflow, nativePixels.partialValue <= maxPixels else {
        status.pointee = 1
        return nil
    }

    filter.scaleFactor = min(
        1, rawDisplayMaxSide / Float(max(nativeSize.width, nativeSize.height))
    )
    filter.isDraftModeEnabled = true
    guard let rawImage = filter.outputImage else { return nil }
    let source = CGImageSourceCreateWithData(data as CFData, nil)
    let properties = source.flatMap {
        CGImageSourceCopyPropertiesAtIndex($0, 0, nil) as? [CFString: Any]
    }
    let orientation = properties?[kCGImagePropertyOrientation] as? Int ?? 1
    let oriented = rawImage.oriented(forExifOrientation: Int32(orientation))
    guard let image = CIContext().createCGImage(oriented, from: oriented.extent) else {
        return nil
    }
    return copyPixels(
        image, maxSide: maxSide, maxPixels: maxPixels,
        status: status, width: width, height: height
    )
}

private func decodeWithImageIO(
    _ data: Data, maxSide: UInt32, maxPixels: UInt64,
    status: UnsafeMutablePointer<Int32>,
    width: UnsafeMutablePointer<UInt32>,
    height: UnsafeMutablePointer<UInt32>
) -> UnsafeMutablePointer<UInt8>? {
    guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
    let options: [CFString: Any] = [
        kCGImageSourceCreateThumbnailFromImageAlways: true,
        kCGImageSourceCreateThumbnailWithTransform: true,
        kCGImageSourceThumbnailMaxPixelSize: maxSide,
        kCGImageSourceShouldCacheImmediately: true,
    ]
    guard let image = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) else {
        return nil
    }
    return copyPixels(
        image, maxSide: maxSide, maxPixels: maxPixels,
        status: status, width: width, height: height
    )
}

private func copyPixels(
    _ image: CGImage, maxSide: UInt32, maxPixels: UInt64,
    status: UnsafeMutablePointer<Int32>,
    width: UnsafeMutablePointer<UInt32>,
    height: UnsafeMutablePointer<UInt32>
) -> UnsafeMutablePointer<UInt8>? {
    guard image.width > 0, image.height > 0,
        image.width <= Int(maxSide), image.height <= Int(maxSide)
    else { return nil }
    let pixels = UInt64(image.width).multipliedReportingOverflow(by: UInt64(image.height))
    let rowBytes = image.width.multipliedReportingOverflow(by: 4)
    guard !pixels.overflow, pixels.partialValue <= maxPixels, !rowBytes.overflow else {
        status.pointee = 1
        return nil
    }
    let length = rowBytes.partialValue.multipliedReportingOverflow(by: image.height)
    guard !length.overflow else {
        status.pointee = 1
        return nil
    }
    guard let output = malloc(length.partialValue)?.assumingMemoryBound(to: UInt8.self) else {
        return nil
    }
    guard let context = CGContext(
        data: output, width: image.width, height: image.height,
        bitsPerComponent: 8, bytesPerRow: rowBytes.partialValue,
        space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: CGBitmapInfo(
            rawValue: CGImageAlphaInfo.premultipliedLast.rawValue
                | CGBitmapInfo.byteOrder32Big.rawValue
        )
    ) else {
        free(output)
        return nil
    }
    context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    width.pointee = UInt32(image.width)
    height.pointee = UInt32(image.height)
    status.pointee = 0
    return output
}

@_cdecl("sealbook_nef_free")
public func freeNef(_ pixels: UnsafeMutableRawPointer) {
    free(pixels)
}
