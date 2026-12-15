#import <AppKit/AppKit.h>

static NSPasteboard *TargetPasteboard(BOOL isolated) {
    return isolated ? [NSPasteboard pasteboardWithUniqueName]
                    : [NSPasteboard generalPasteboard];
}

static BOOL SetPng(NSPasteboard *pasteboard, NSString *path) {
    NSData *data = [NSData dataWithContentsOfFile:path];
    if (!data) {
        return NO;
    }

    [pasteboard declareTypes:@[NSPasteboardTypePNG] owner:nil];
    return [pasteboard setData:data forType:NSPasteboardTypePNG];
}

static NSData *GetPng(NSPasteboard *pasteboard) {
    NSData *png = [pasteboard dataForType:NSPasteboardTypePNG];
    if (png) {
        return png;
    }

    NSData *tiff = [pasteboard dataForType:NSPasteboardTypeTIFF];
    if (!tiff) {
        return nil;
    }

    NSBitmapImageRep *image = [NSBitmapImageRep imageRepWithData:tiff];
    return [image representationUsingType:NSBitmapImageFileTypePNG
                                properties:@{}];
}

static NSArray<NSString *> *GetFiles(NSPasteboard *pasteboard) {
    NSMutableArray<NSString *> *paths = [NSMutableArray array];
    for (NSPasteboardItem *item in pasteboard.pasteboardItems) {
        NSString *value = [item stringForType:NSPasteboardTypeFileURL];
        if (!value) {
            continue;
        }

        NSURL *url = [NSURL URLWithString:value];
        if (url.isFileURL && url.path) {
            [paths addObject:url.path];
        }
    }
    NSPasteboardType legacyType = @"NSFilenamesPboardType";
    id legacyPaths = [pasteboard propertyListForType:legacyType];
    if ([legacyPaths isKindOfClass:[NSArray class]]) {
        for (id value in legacyPaths) {
            if ([value isKindOfClass:[NSString class]] &&
                ![paths containsObject:value]) {
                [paths addObject:value];
            }
        }
    }
    return paths;
}

static BOOL SetFiles(NSPasteboard *pasteboard, NSString *jsonPath) {
    NSData *data = [NSData dataWithContentsOfFile:jsonPath];
    NSArray<NSString *> *paths =
        data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil]
             : nil;
    if (![paths isKindOfClass:[NSArray class]]) {
        return NO;
    }

    for (id value in paths) {
        if (![value isKindOfClass:[NSString class]]) {
            return NO;
        }
    }

    NSPasteboardType legacyType = @"NSFilenamesPboardType";
    [pasteboard declareTypes:@[legacyType] owner:nil];
    return [pasteboard setPropertyList:paths forType:legacyType];
}

static int SelfTest(NSString *pngPath, NSString *filePath) {
    NSPasteboard *pasteboard = TargetPasteboard(YES);
    @try {
        if (!SetPng(pasteboard, pngPath)) {
            return 10;
        }
        if (GetPng(pasteboard).length == 0) {
            return 12;
        }

        NSData *json = [NSJSONSerialization dataWithJSONObject:@[filePath]
                                                       options:0
                                                         error:nil];
        NSString *jsonPath = [NSTemporaryDirectory()
            stringByAppendingPathComponent:
                [NSString stringWithFormat:@"LogiFlowLite-%@.json",
                                           NSUUID.UUID.UUIDString]];
        [json writeToFile:jsonPath atomically:YES];
        BOOL set = SetFiles(pasteboard, jsonPath);
        [[NSFileManager defaultManager] removeItemAtPath:jsonPath error:nil];
        NSArray<NSString *> *files = GetFiles(pasteboard);
        if (!set || files.count != 1 ||
            ![files[0] isEqualToString:filePath]) {
            return 11;
        }
        return 0;
    } @finally {
        [pasteboard releaseGlobally];
    }
}

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        if (argc < 2) {
            return 2;
        }

        NSString *command = [NSString stringWithUTF8String:argv[1]];
        if ([command isEqualToString:@"files-get"] && argc == 3) {
            NSData *json = [NSJSONSerialization
                dataWithJSONObject:GetFiles(TargetPasteboard(NO))
                options:0
                error:nil];
            return [json writeToFile:
                [NSString stringWithUTF8String:argv[2]]
                atomically:YES] ? 0 : 1;
        }
        if ([command isEqualToString:@"files-set"] && argc == 3) {
            return SetFiles(
                TargetPasteboard(NO),
                [NSString stringWithUTF8String:argv[2]]) ? 0 : 1;
        }
        if ([command isEqualToString:@"png-get"] && argc == 3) {
            NSData *png = GetPng(TargetPasteboard(NO));
            if (!png) {
                return 3;
            }
            return [png writeToFile:
                [NSString stringWithUTF8String:argv[2]]
                atomically:YES] ? 0 : 1;
        }
        if ([command isEqualToString:@"png-set"] && argc == 3) {
            return SetPng(
                TargetPasteboard(NO),
                [NSString stringWithUTF8String:argv[2]]) ? 0 : 1;
        }
        if ([command isEqualToString:@"selftest"] && argc == 4) {
            return SelfTest(
                [NSString stringWithUTF8String:argv[2]],
                [NSString stringWithUTF8String:argv[3]]);
        }
        return 2;
    }
}
