// Finder defaults, via the public Launch Services interface in NSWorkspace.
// No preference-file writes, shell commands or changes to sandbox permissions.
#import <AppKit/AppKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <stdbool.h>

static NSString *const KantuIdentifier = @"local.lei.kantu";
extern void kantu_default_done(void *reply, CFStringRef error);
extern bool kantu_english(void);

static NSString *KantuText(NSString *zh, NSString *en) {
    return kantu_english() ? en : zh;
}

static UTType *KantuImageType(CFStringRef identifier) {
    UTType *type = [UTType typeWithIdentifier:(__bridge NSString *)identifier];
    return type.isDeclared && [type conformsToType:UTTypeImage] ? type : nil;
}

CFStringRef kantu_copy_handler(CFStringRef identifier, bool *ours, bool *available)
    CF_RETURNS_RETAINED {
    @autoreleasepool {
        *ours = *available = false;
        @try {
            UTType *type = KantuImageType(identifier);
            if (!type) return NULL;
            NSURL *app = [NSWorkspace.sharedWorkspace URLForApplicationToOpenContentType:type];
            *available = true;
            if (!app) return NULL;
            *ours = [[NSBundle bundleWithURL:app].bundleIdentifier isEqualToString:KantuIdentifier];
            NSString *name = nil;
            [app getResourceValue:&name forKey:NSURLLocalizedNameKey error:nil];
            if (!name.length) name = [NSFileManager.defaultManager displayNameAtPath:app.path];
            if (!name.length) name = app.lastPathComponent;
            if ([name.pathExtension.lowercaseString isEqualToString:@"app"])
                name = name.stringByDeletingPathExtension;
            return CFBridgingRetain(name);
        } @catch (NSException *exception) {
            *ours = *available = false;
            return NULL;
        }
    }
}

void kantu_set_default(CFStringRef identifier, void *reply) {
    @autoreleasepool {
        // NSWorkspace may call back on a different queue. Consume the sender
        // only once on the main queue, including synchronous validation errors.
        __block void *pending = reply;
        void (^finish)(NSString *) = ^(NSString *message) {
            dispatch_async(dispatch_get_main_queue(), ^{
                void *token = pending;
                pending = NULL;
                if (token) kantu_default_done(token, (__bridge CFStringRef)message);
            });
        };
        @try {
            NSBundle *bundle = NSBundle.mainBundle;
            NSURL *app = bundle.bundleURL;
            if (![bundle.bundleIdentifier isEqualToString:KantuIdentifier] || !app.isFileURL ||
                ![app.pathExtension.lowercaseString isEqualToString:@"app"]) {
                finish(KantuText(@"请在「看图」应用中更改默认打开方式",
                                 @"Open Kantu to change the default app."));
                return;
            }
            UTType *type = KantuImageType(identifier);
            if (!type) {
                finish(KantuText(@"系统不支持此图片格式",
                                 @"This Mac doesn’t support this image format."));
                return;
            }
            [NSWorkspace.sharedWorkspace setDefaultApplicationAtURL:app
                toOpenContentType:type completionHandler:^(NSError *error) {
                    if (!error) {
                        finish(nil);
                    } else if (([error.domain isEqualToString:NSCocoaErrorDomain] &&
                                error.code == NSUserCancelledError) ||
                               ([error.domain isEqualToString:NSOSStatusErrorDomain] &&
                                error.code == -128)) {
                        finish(KantuText(@"已取消更改", @"Change canceled."));
                    } else {
                        finish(error.localizedDescription ?: KantuText(
                            @"系统未更改默认打开方式", @"macOS didn’t change the default app."));
                    }
                }];
        } @catch (NSException *exception) {
            finish(KantuText(@"无法请求系统更改默认打开方式",
                             @"Couldn’t ask macOS to change the default app."));
        }
    }
}
