#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#include <stdbool.h>

// Reuse compressed data for ordinary JPEGs and PNGs. Discard EXIF, IPTC and
// XMP instead of pasting personal camera metadata along with the pixels.
static NSData *copyEncoded(CGImageSourceRef source, NSString *type) {
    NSMutableData *bytes = [NSMutableData data];
    CGImageDestinationRef dest = CGImageDestinationCreateWithData(
        (__bridge CFMutableDataRef)bytes, (__bridge CFStringRef)type, 1, NULL);
    if (!dest) return nil;
    NSDictionary *options = @{
        (__bridge NSString *)kCGImageDestinationMetadata: CFBridgingRelease(CGImageMetadataCreateMutable())
    };
    bool ok = CGImageDestinationCopyImageSource(dest, source, (__bridge CFDictionaryRef)options, NULL);
    CFRelease(dest);
    if (!ok || !bytes.length) return nil;
    if ([type isEqual:@"public.jpeg"]) {
        const uint8_t *p = bytes.bytes;
        if (bytes.length < 2 || p[bytes.length - 2] != 0xff || p[bytes.length - 1] != 0xd9) return nil;
    }
    return bytes;
}

// Work on the full-size source, independent of the display cache.
static NSData *imageData(CGImageSourceRef source, BOOL allowEncoded, NSString **type) {
    size_t count = CGImageSourceGetCount(source);
    if (!count) return nil;
    size_t index = CGImageSourceGetPrimaryImageIndex(source);
    if (index >= count) index = 0;
    NSDictionary *properties = CFBridgingRelease(
        CGImageSourceCopyPropertiesAtIndex(source, index, NULL));
    NSUInteger width = [properties[(__bridge NSString *)kCGImagePropertyPixelWidth] unsignedIntegerValue];
    NSUInteger height = [properties[(__bridge NSString *)kCGImagePropertyPixelHeight] unsignedIntegerValue];
    // Bound decoded clipboard allocations. Never silently paste a smaller image.
    if (!width || !height || width > 64000000 / height) return nil;
    NSInteger orientation = [properties[(__bridge NSString *)kCGImagePropertyOrientation] integerValue];
    NSString *format = (__bridge NSString *)CGImageSourceGetType(source);
    if (allowEncoded && count == 1 && orientation <= 1 &&
        ([format isEqual:@"public.jpeg"] || [format isEqual:NSPasteboardTypePNG])) {
        *type = format;
        return copyEncoded(source, format);
    }
    // Apply rotations and reflections before exposing a lossless static PNG.
    *type = NSPasteboardTypePNG;
    NSDictionary *options = @{
        (__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
        (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform: @YES,
        (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize: @(MAX(width, height)),
    };
    CGImageRef image = CGImageSourceCreateThumbnailAtIndex(source, index, (__bridge CFDictionaryRef)options);
    if (!image) return nil;
    NSMutableData *png = [NSMutableData data];
    bool ok = false;
    if (CGImageGetWidth(image) * CGImageGetHeight(image) == width * height &&
        CGImageSourceGetStatusAtIndex(source, index) == kCGImageStatusComplete) {
        CGImageDestinationRef dest = CGImageDestinationCreateWithData(
            (__bridge CFMutableDataRef)png, CFSTR("public.png"), 1, NULL);
        if (dest) {
            CGImageDestinationAddImage(dest, image, NULL);
            ok = CGImageDestinationFinalize(dest);
            CFRelease(dest);
        }
    }
    CGImageRelease(image);
    return ok && png.length ? png : nil;
}

// All pasteboard operations run on the main thread. Prepare the payload before
// clearing so an unreadable image or a superseded request changes nothing.
static bool publish(NSPasteboard *board, id<NSPasteboardWriting> object, int64_t expected) {
    @try {
        if (!object || (expected != -1 && board.changeCount != expected)) return false;
        [board clearContents];
        return [board writeObjects:@[object]];
    } @catch (NSException *exception) {
        return false;
    }
}

int64_t kantu_pasteboard_count(void) {
    @try {
        return NSPasteboard.generalPasteboard.changeCount;
    } @catch (NSException *exception) {
        return -2;
    }
}

bool kantu_copy_image(CFURLRef url, int64_t expected) {
    @autoreleasepool {
        @try {
            NSURL *file = (__bridge NSURL *)url;
            NSNumber *size = nil;
            if (!file.isFileURL || ![file getResourceValue:&size forKey:NSURLFileSizeKey error:nil])
                return false;
            CGImageSourceRef source = CGImageSourceCreateWithURL(url, NULL);
            if (!source) return false;
            NSString *type = nil;
            NSData *bytes = imageData(source, size.unsignedLongLongValue <= 64 * 1024 * 1024, &type);
            CFRelease(source);
            if (!bytes) return false;
            __block bool copied = false;
            void (^commit)(void) = ^{
                @try {
                    NSPasteboardItem *item = [NSPasteboardItem new];
                    // The system also supplies TIFF to native image consumers.
                    if ([item setData:bytes forType:type])
                        copied = publish(NSPasteboard.generalPasteboard, item, expected);
                } @catch (NSException *exception) {
                    copied = false;
                }
            };
            if (NSThread.isMainThread) commit();
            else dispatch_sync(dispatch_get_main_queue(), commit);
            return copied;
        } @catch (NSException *exception) {
            return false;
        }
    }
}

bool kantu_copy_file(CFURLRef rawURL) {
    @autoreleasepool {
        @try {
            NSURL *url = (__bridge NSURL *)rawURL;
            NSNumber *regular = nil;
            if (!url.isFileURL || ![url getResourceValue:&regular forKey:NSURLIsRegularFileKey error:nil]
                || !regular.boolValue) return false;
            return publish(NSPasteboard.generalPasteboard, url, -1);
        } @catch (NSException *exception) {
            return false;
        }
    }
}
