#import <AppKit/AppKit.h>
#import <QuickLookUI/QuickLookUI.h>
#include <errno.h>
#include <stdbool.h>
#include <string.h>

extern void kantu_preview_visible(bool visible);
extern void kantu_trash_sheet_done(void *reply, int status);
extern bool kantu_target_matches(const void *target);

// Keep the NSH window key so its normal bindings drive both views. Each new
// panel gets a fresh QLPreviewView, because a closed one cannot be reused.
@interface KantuQuickLookPanel : NSPanel
- (void)ownerClosing:(NSNotification *)note;
@end

static KantuQuickLookPanel *previewPanel;

@implementation KantuQuickLookPanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
- (void)ownerClosing:(NSNotification *)note { [self close]; }
- (void)close {
    [NSNotificationCenter.defaultCenter removeObserver:self];
    [self.parentWindow removeChildWindow:self];
    [super close];
    if (previewPanel == self) {
        previewPanel = nil;
        kantu_preview_visible(false);
    }
}
@end

// toggle=true toggles Quick Look, otherwise just update an existing panel.
// A nil URL closes it. All calls arrive on the main queue.
bool kantu_preview(CFURLRef rawURL, bool toggle) {
    @autoreleasepool {
        @try {
            NSURL *url = (__bridge NSURL *)rawURL;
            if (!url || (toggle && previewPanel)) {
                [previewPanel close];
                return true;
            }
            if (!previewPanel) {
                if (!toggle) return true;
                NSWindow *owner = NSApp.mainWindow ?: NSApp.keyWindow;
                NSScreen *screen = owner.screen ?: NSScreen.mainScreen;
                if (!owner || owner.attachedSheet || !screen) return false;
                NSRect bounds = screen.visibleFrame;
                NSRect frame = NSMakeRect(0, 0, MIN(960, NSWidth(bounds) * 0.80),
                                         MIN(700, NSHeight(bounds) * 0.75));
                QLPreviewView *preview = [[QLPreviewView alloc] initWithFrame:frame
                                                          style:QLPreviewViewStyleNormal];
                if (!preview) return false;
                preview.shouldCloseWithWindow = YES;
                preview.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
                NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                    NSWindowStyleMaskResizable | NSWindowStyleMaskNonactivatingPanel;
                previewPanel = [[KantuQuickLookPanel alloc] initWithContentRect:frame
                    styleMask:style backing:NSBackingStoreBuffered defer:NO screen:screen];
                if (!previewPanel) return false;
                previewPanel.releasedWhenClosed = NO;
                previewPanel.hidesOnDeactivate = YES;
                previewPanel.minSize = NSMakeSize(300, 220);
                previewPanel.contentView = preview;
                previewPanel.collectionBehavior = NSWindowCollectionBehaviorFullScreenAuxiliary;
                [previewPanel center];
                [NSNotificationCenter.defaultCenter addObserver:previewPanel
                    selector:@selector(ownerClosing:) name:NSWindowWillCloseNotification object:owner];
                [owner addChildWindow:previewPanel ordered:NSWindowAbove];
                kantu_preview_visible(true);
            }
            previewPanel.title = url.lastPathComponent;
            QLPreviewView *view = (QLPreviewView *)previewPanel.contentView;
            view.previewItem = url;
            [previewPanel orderFront:nil];
            return true;
        } @catch (NSException *exception) {
            [previewPanel close];
            return false;
        }
    }
}

static BOOL samePath(NSURL *a, NSURL *b) {
    if (!a.isFileURL || !b.isFileURL) return NO;
    const char *left = a.fileSystemRepresentation, *right = b.fileSystemRepresentation;
    return left && right && strcmp(left, right) == 0;
}

// If a read-only bookmark prevents the move, request only the one original
// file. Never widen or replace the user's persistent folder bookmark.
@interface KantuFileGrant : NSObject <NSOpenSavePanelDelegate>
@property(nonatomic, strong) NSURL *target;
@property(nonatomic) BOOL english;
@end

@implementation KantuFileGrant
- (BOOL)panel:(id)sender shouldEnableURL:(NSURL *)url {
    return url.hasDirectoryPath || samePath(url, self.target);
}
- (BOOL)panel:(id)sender validateURL:(NSURL *)url error:(NSError **)outError {
    if (samePath(url, self.target)) return YES;
    if (outError) {
        NSString *message = self.english ? @"Select the original image." : @"请选择原来的图片。";
        *outError = [NSError errorWithDomain:NSCocoaErrorDomain code:NSFileWriteNoPermissionError
                               userInfo:@{NSLocalizedDescriptionKey: message}];
    }
    return NO;
}
@end

// Replies: 1 confirmed, 0 cancelled, -1 couldn't present, -2 wrong file.
void kantu_trash_sheet(CFURLRef rawURL, bool permission, bool english, void *reply) {
    @autoreleasepool {
        __block void *pending = reply;
        void (^finish)(int) = ^(int status) {
            dispatch_async(dispatch_get_main_queue(), ^{
                void *token = pending;
                pending = NULL;
                if (token) kantu_trash_sheet_done(token, status);
            });
        };
        @try {
            [previewPanel close];
            NSWindow *owner = NSApp.mainWindow ?: NSApp.keyWindow;
            NSURL *target = (__bridge NSURL *)rawURL;
            if (!owner || owner.attachedSheet || !target.isFileURL) {
                finish(-1);
                return;
            }
            NSString *name = target.lastPathComponent;
            NSURL *parent = target.URLByDeletingLastPathComponent;
            if (permission) {
                NSOpenPanel *panel = [NSOpenPanel openPanel];
                panel.directoryURL = parent;
                panel.canChooseDirectories = NO;
                panel.canChooseFiles = YES;
                panel.canCreateDirectories = NO;
                panel.resolvesAliases = NO;
                panel.allowsMultipleSelection = NO;
                panel.showsHiddenFiles = [name hasPrefix:@"."];
                panel.message = [NSString stringWithFormat:english ?
                    @"Write access is required. Select “%@” to move only this image to the Trash." :
                    @"需要写入权限。请选择原文件“%@”，仅将这张图片移入废纸篓。", name];
                panel.prompt = english ? @"Allow Move" : @"允许移入";
                KantuFileGrant *grant = [KantuFileGrant new];
                grant.target = target;
                grant.english = english;
                panel.delegate = grant;
                [panel beginSheetModalForWindow:owner completionHandler:^(NSModalResponse response) {
                    panel.delegate = nil;
                    if (response != NSModalResponseOK) finish(0);
                    else finish(samePath(panel.URL, grant.target) ? 1 : -2);
                }];
                return;
            }
            NSAlert *alert = [NSAlert new];
            alert.alertStyle = NSAlertStyleWarning;
            alert.messageText = [NSString stringWithFormat:english ?
                @"Move “%@” to the Trash?" : @"将“%@”移入废纸篓？", name];
            alert.informativeText = [NSString stringWithFormat:english ?
                @"This moves the original image from the folder below. You can restore it from the Trash.\n\n%@" :
                @"将移走以下文件夹中的原图，可从废纸篓恢复。\n\n%@", parent.path];
            NSButton *cancel = [alert addButtonWithTitle:english ? @"Cancel" : @"取消"];
            NSButton *move = [alert addButtonWithTitle:english ? @"Move to Trash" : @"移入废纸篓"];
            move.hasDestructiveAction = YES;
            move.keyEquivalent = @"";
            alert.window.defaultButtonCell = cancel.cell;
            // AppKit may set Return on the default button when assigning
            // the cell. Set Escape afterwards, with no Command modifier.
            cancel.keyEquivalent = @"\033";
            cancel.keyEquivalentModifierMask = 0;
            [alert beginSheetModalForWindow:owner completionHandler:^(NSModalResponse response) {
                finish(response == NSAlertSecondButtonReturn ? 1 : 0);
            }];
        } @catch (NSException *exception) {
            finish(-1);
        }
    }
}

static BOOL permissionDenied(NSError *error) {
    for (int i = 0; error && i < 4; i++, error = error.userInfo[NSUnderlyingErrorKey]) {
        if ([error.domain isEqualToString:NSCocoaErrorDomain] &&
            (error.code == NSFileWriteNoPermissionError || error.code == NSFileReadNoPermissionError))
            return YES;
        if ([error.domain isEqualToString:NSPOSIXErrorDomain] &&
            (error.code == EPERM || error.code == EACCES)) return YES;
    }
    return NO;
}

// Called on a worker. The accessor runs synchronously, keeping the file
// descriptor held by Rust alive through the final identity check and move.
// There is deliberately no fallback to unlink or removeItemAtURL.
int kantu_move_to_trash(CFURLRef rawURL, const void *target) {
    @autoreleasepool {
        @try {
            NSURL *url = (__bridge NSURL *)rawURL;
            NSFileCoordinator *coordinator = [[NSFileCoordinator alloc] initWithFilePresenter:nil];
            NSError *coordinationError = nil;
            __block int result = -1;
            [coordinator coordinateWritingItemAtURL:url options:NSFileCoordinatorWritingForDeleting
                error:&coordinationError byAccessor:^(NSURL *coordinated) {
                    if (!samePath(url, coordinated) || !kantu_target_matches(target)) {
                        result = -2;
                        return;
                    }
                    NSError *error = nil;
                    if ([NSFileManager.defaultManager trashItemAtURL:coordinated
                        resultingItemURL:NULL error:&error]) result = 1;
                    else if (permissionDenied(error)) result = -3;
                    else if ([error.domain isEqualToString:NSCocoaErrorDomain] &&
                             error.code == NSUserCancelledError) result = 0;
                }];
            if (result == -1 && permissionDenied(coordinationError)) return -3;
            return result;
        } @catch (NSException *exception) {
            return -1;
        }
    }
}
