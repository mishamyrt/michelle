#import <CoreServices/CoreServices.h>
#import <Foundation/Foundation.h>

enum {
    aliasHeaderSize = 150,
    aliasPlaceholderSize = 1024,
    carbonPathTag = 2,
    volumeMountPathTag = 19,
    diskImageAliasTag = 20,
    endTag = 0xffff,
};

static void appendAliasTag(NSMutableData *alias, uint16_t tag, NSData *data) {
    uint16_t header[] = {CFSwapInt16HostToBig(tag), CFSwapInt16HostToBig((uint16_t)data.length)};
    [alias appendBytes:header length:sizeof(header)];
    [alias appendData:data];
    if (data.length % 2) {
        [alias increaseLengthBy:1];
    }
}

static NSData *backgroundAlias(NSString *background, NSString *volumeName) {
    FSRef reference;
    AliasHandle handle;
    if (FSPathMakeRef((const UInt8 *)background.fileSystemRepresentation, &reference, NULL)
        || FSNewAlias(NULL, &reference, &handle)) {
        return nil;
    }
    Handle memory = (Handle)handle;
    NSData *native = [NSData dataWithBytes:*memory length:(NSUInteger)GetHandleSize(memory)];
    DisposeHandle(memory);

    const uint8_t *bytes = native.bytes;
    if (native.length < aliasHeaderSize || OSReadBigInt16(bytes, 6) != 2) {
        return nil;
    }
    NSMutableData *alias = [NSMutableData dataWithBytes:bytes length:aliasHeaderSize];
    for (NSUInteger offset = aliasHeaderSize; offset + 4 <= native.length;) {
        uint16_t tag = OSReadBigInt16(bytes, offset);
        uint16_t length = OSReadBigInt16(bytes, offset + 2);
        if (tag == endTag) {
            break;
        }
        NSUInteger recordLength = 4 + length + (length % 2);
        if (recordLength > native.length - offset) {
            return nil;
        }
        if (tag != carbonPathTag && tag != volumeMountPathTag && tag != diskImageAliasTag) {
            [alias appendBytes:bytes + offset length:recordLength];
        }
        offset += recordLength;
    }

    // Keep the new volume's identity and use its normal mount path in the shipped alias.
    NSString *carbonName = [volumeName stringByReplacingOccurrencesOfString:@":" withString:@"/"];
    NSString *carbonPath = [NSString stringWithFormat:@"%@:%@:%@", carbonName,
        background.stringByDeletingLastPathComponent.lastPathComponent, background.lastPathComponent];
    appendAliasTag(alias, carbonPathTag, [carbonPath dataUsingEncoding:NSUTF8StringEncoding]);
    NSString *mountPath = [@"/Volumes" stringByAppendingPathComponent:volumeName];
    appendAliasTag(alias, volumeMountPathTag, [mountPath dataUsingEncoding:NSUTF8StringEncoding]);
    appendAliasTag(alias, endTag, [NSData data]);
    if (alias.length > aliasPlaceholderSize) {
        return nil;
    }
    OSWriteBigInt16(alias.mutableBytes, 4, (uint16_t)alias.length);
    return alias;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 5) {
            fprintf(stderr, "Usage: dmg-layout <template> <layout> <background> <volume-name>\n");
            return 1;
        }
        NSMutableData *layout = [NSMutableData dataWithContentsOfFile:@(argv[1])];
        NSMutableData *placeholder = [NSMutableData dataWithLength:aliasPlaceholderSize + 4];
        memset(placeholder.mutableBytes, 0xa5, placeholder.length);
        // Binary plist data marker followed by the two-byte length of the placeholder.
        OSWriteBigInt32(placeholder.mutableBytes, 0, 0x4f110400);
        NSRange slot = [layout rangeOfData:placeholder options:0 range:NSMakeRange(0, layout.length)];
        NSData *alias = backgroundAlias(@(argv[3]), @(argv[4]));
        if (!layout || slot.location == NSNotFound || !alias) {
            fprintf(stderr, "Could not set the Finder background alias.\n");
            return 1;
        }
        // The plist offset table lets the next object stay at its original offset.
        OSWriteBigInt16(layout.mutableBytes, slot.location + 2, (uint16_t)alias.length);
        NSRange payload = NSMakeRange(slot.location + 4, aliasPlaceholderSize);
        memset((uint8_t *)layout.mutableBytes + payload.location, 0, payload.length);
        [layout replaceBytesInRange:NSMakeRange(payload.location, alias.length) withBytes:alias.bytes];
        NSError *error;
        if (![layout writeToFile:@(argv[2]) options:NSDataWritingAtomic error:&error]) {
            fprintf(stderr, "%s\n", error.localizedDescription.UTF8String);
            return 1;
        }
    }
    return 0;
}
