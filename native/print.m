// AppKit owns the print panel and its preview. The same Rust renderer draws
// both the selected printer's page and standalone, physical-size PDFs.
#import <AppKit/AppKit.h>

extern void kantu_draw_page(const void *job, CGContextRef context, CGRect printable);
extern void kantu_print_done(void *job, int status);

@interface KantuPrintView : NSView
@property(nonatomic, assign) void *job;
@property(nonatomic) CGFloat inset;
@end

@implementation KantuPrintView
- (BOOL)knowsPageRange:(NSRangePointer)range {
    *range = NSMakeRange(1, 1);
    // The print operation has its own copy, updated by the system panel.
    self.frameSize = NSPrintOperation.currentOperation.printInfo.paperSize;
    return YES;
}
- (NSRect)rectForPage:(NSInteger)page {
    if (page != 1) return NSZeroRect;
    self.frameSize = NSPrintOperation.currentOperation.printInfo.paperSize;
    return self.bounds;
}
- (NSPoint)locationOfPrintRect:(NSRect)rect {
    return NSZeroPoint;
}
- (void)drawRect:(NSRect)dirtyRect {
    NSPrintInfo *info = NSPrintOperation.currentOperation.printInfo;
    NSRect paper = {NSZeroPoint, info.paperSize};
    NSRect area = NSIntersectionRect(NSInsetRect(paper, self.inset, self.inset), info.imageablePageBounds);
    if (_job && !NSIsEmptyRect(area))
        kantu_draw_page(_job, NSGraphicsContext.currentContext.CGContext, area);
}
- (void)finish:(int)status {
    void *job = _job;
    _job = NULL;
    if (job) kantu_print_done(job, status);
}
- (void)completed:(NSPrintOperation *)op success:(BOOL)success contextInfo:(void *)context {
    [self finish:success ? 1 : 0];
}
- (void)dealloc {
    if (_job) kantu_print_done(_job, -1);
}
@end

// Runs only on the main thread. Never execute a nested application-modal
// loop inside NSH's main-queue transaction. The sheet completes asynchronously.
void kantu_print_sheet(void *job, CGSize size, CGFloat inset, const char *title) {
    @autoreleasepool {
        KantuPrintView *view = nil;
        @try {
            NSWindow *window = NSApp.keyWindow ?: NSApp.mainWindow;
            if (!window || window.attachedSheet || NSPrintOperation.currentOperation) {
                kantu_print_done(job, -1);
                return;
            }
            NSPrintInfo *info = [NSPrintInfo new];
            info.paperSize = NSMakeSize(MIN(size.width, size.height), MAX(size.width, size.height));
            info.orientation = size.width > size.height ? NSPaperOrientationLandscape : NSPaperOrientationPortrait;
            info.scalingFactor = 1;
            info.leftMargin = info.rightMargin = info.topMargin = info.bottomMargin = 0;
            info.horizontalPagination = info.verticalPagination = NSPrintingPaginationModeClip;
            view = [[KantuPrintView alloc] initWithFrame:(NSRect){NSZeroPoint, info.paperSize}];
            if (!view) {
                kantu_print_done(job, -1);
                return;
            }
            view.job = job;
            view.inset = inset;
            NSPrintOperation *op = [NSPrintOperation printOperationWithView:view printInfo:info];
            op.jobTitle = [NSString stringWithUTF8String:title];
            op.showsPrintPanel = YES;
            op.canSpawnSeparateThread = NO;
            op.printPanel.options = NSPrintPanelShowsCopies | NSPrintPanelShowsPaperSize |
                                   NSPrintPanelShowsOrientation | NSPrintPanelShowsPreview;
            [op runOperationModalForWindow:window delegate:view
                didRunSelector:@selector(completed:success:contextInfo:) contextInfo:NULL];
        } @catch (NSException *exception) {
            if (view) [view finish:-1];
            else kantu_print_done(job, -1);
        }
    }
}

// PDF file export has no printer destination or implicit hardware margins.
void kantu_print_pdf(const void *job, CGSize size, CGFloat inset, CFMutableDataRef data) {
    CGDataConsumerRef sink = CGDataConsumerCreateWithCFData(data);
    if (!sink) return;
    CGRect paper = {CGPointZero, size};
    CGContextRef ctx = CGPDFContextCreate(sink, &paper, NULL);
    CGDataConsumerRelease(sink);
    if (!ctx) return;
    CGPDFContextBeginPage(ctx, NULL);
    kantu_draw_page(job, ctx, CGRectInset(paper, inset, inset));
    CGPDFContextEndPage(ctx);
    CGPDFContextClose(ctx);
    CGContextRelease(ctx);
}
