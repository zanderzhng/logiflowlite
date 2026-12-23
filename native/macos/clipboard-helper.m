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

static NSArray<NSURL *> *FileURLs(NSPasteboard *board) {
    NSArray *urls = [board readObjectsForClasses:@[NSURL.class]
        options:@{ NSPasteboardURLReadingFileURLsOnlyKey: @YES }];
    if (urls.count) return urls;

    id paths = [board propertyListForType:@"NSFilenamesPboardType"];
    NSMutableArray *legacy = [NSMutableArray array];
    if ([paths isKindOfClass:NSArray.class]) {
        for (id path in paths) {
            if ([path isKindOfClass:NSString.class] && [path isAbsolutePath])
                [legacy addObject:[NSURL fileURLWithPath:path]];
        }
    }
    return legacy;
}

// Keep the original URLs alive in the process that opens the files.
void *LFLFiles(const char *target, const char **json) {
    @autoreleasepool {
        NSArray<NSURL *> *urls;
        if (target) {
            if (!NSThread.isMainThread) return NULL;
            [NSApplication sharedApplication];
            [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
            if (@available(macOS 14.0, *)) [NSApp activate];
            NSOpenPanel *panel = NSOpenPanel.openPanel;
            panel.canChooseDirectories = YES;
            panel.allowsMultipleSelection = YES;
            panel.resolvesAliases = NO;
            panel.message = [NSString stringWithFormat:
                @"LogiFlowLite — Select files or folders to send to %s. Only your selection will be sent.", target];
            panel.prompt = @"Send";
            urls = [panel runModal] == NSModalResponseOK ? panel.URLs : @[];
        } else {
            urls = FileURLs(NSPasteboard.generalPasteboard);
        }
        NSMutableArray *paths = [NSMutableArray array];
        NSMutableArray *scopes = [NSMutableArray array];
        for (NSURL *url in urls) {
            if (!url.isFileURL || !url.path.isAbsolutePath) return NULL;
            [paths addObject:url.path];
        }
        NSData *data = [NSJSONSerialization dataWithJSONObject:paths options:0 error:nil];
        if (!data) return NULL;
        NSMutableData *bytes = [data mutableCopy];
        [bytes increaseLengthBy:1];
        for (NSURL *url in urls) {
            if ([url startAccessingSecurityScopedResource]) [scopes addObject:url];
        }
        *json = bytes.bytes;
        return (__bridge_retained void *)@[bytes, urls, scopes];
    }
}

void LFLReleaseFiles(void *handle) {
    @autoreleasepool {
        NSArray *held = (__bridge_transfer NSArray *)handle;
        for (NSURL *url in held[2]) [url stopAccessingSecurityScopedResource];
    }
}

static BOOL SetFiles(NSPasteboard *pasteboard, NSString *jsonPath) {
    NSData *data = [NSData dataWithContentsOfFile:jsonPath];
    NSArray<NSString *> *paths =
        data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil]
             : nil;
    if (![paths isKindOfClass:[NSArray class]]) {
        return NO;
    }

    NSMutableArray *urls = [NSMutableArray array];
    for (id value in paths) {
        if (![value isKindOfClass:NSString.class] || ![value isAbsolutePath]) return NO;
        [urls addObject:[NSURL fileURLWithPath:value]];
    }
    if (!urls.count) return NO;
    [pasteboard clearContents];
    return [pasteboard writeObjects:urls];
}

static int SelfTest(NSString *filePath) {
    NSPasteboard *pasteboard = TargetPasteboard(YES);
    @try {
        if (!SetPng(pasteboard, filePath)) {
            return 10;
        }
        NSData *expected = [NSData dataWithContentsOfFile:filePath];
        if (!expected.length || ![GetPng(pasteboard) isEqual:expected]) {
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
        NSArray<NSURL *> *files = FileURLs(pasteboard);
        if (!set || files.count != 1 ||
            ![files[0].path isEqualToString:filePath]) {
            return 11;
        }
        BOOL scoped = [files[0] startAccessingSecurityScopedResource];
        NSData *actual = [NSData dataWithContentsOfURL:files[0]];
        if (scoped) [files[0] stopAccessingSecurityScopedResource];
        if (![actual isEqual:expected]) return 14;
        [pasteboard declareTypes:@[@"NSFilenamesPboardType"] owner:nil];
        [pasteboard setPropertyList:@[filePath] forType:@"NSFilenamesPboardType"];
        if (![FileURLs(pasteboard).firstObject.path isEqualToString:filePath]) return 13;
        return 0;
    } @finally {
        [pasteboard releaseGlobally];
    }
}

int LFLClipboard(const char *operation, const char *file) {
    @autoreleasepool {
        NSString *command = [NSString stringWithUTF8String:operation];
        NSString *path = [NSString stringWithUTF8String:file];
        if ([command isEqualToString:@"files-set"])
            return SetFiles(TargetPasteboard(NO), path) ? 0 : 1;
        if ([command isEqualToString:@"png-get"]) {
            NSData *png = GetPng(TargetPasteboard(NO));
            if (!png) return 3;
            return [png writeToFile:path atomically:YES] ? 0 : 1;
        }
        if ([command isEqualToString:@"png-set"])
            return SetPng(TargetPasteboard(NO), path) ? 0 : 1;
        if ([command isEqualToString:@"selftest"])
            return SelfTest(path);
        return 2;
    }
}
