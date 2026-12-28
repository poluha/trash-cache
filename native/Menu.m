#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

typedef void (*RowFn)(const char *,const char *,const char *,const char *,const char *,uint64_t,bool,bool,bool);
extern void *scan_new(void);
extern NSView *memory_pane(NSRect frame);
extern void refresh_memory(NSView *pane);
extern uint64_t scan_list(const void *, bool, RowFn);
extern bool docker_unavailable(const void *);
extern uint64_t scan_clean(const void *, bool, uint64_t, bool (*)(size_t), uint64_t *);
extern void scan_free(void *);
typedef void (*UsageFn)(void *,const char *,const char *,const char *,uint64_t);
typedef void (*UsageProgressFn)(size_t,const char *,size_t,size_t);
extern bool usage_list(size_t,void *,UsageFn,UsageProgressFn);
extern void usage_cancel(size_t);

static const CGFloat W = 404, RowH = 52;
static NSString *sizeText(uint64_t bytes) {
    double mb = bytes / 1e6;
    if (mb >= 1000) return [[NSString stringWithFormat:@"%.2f ГБ",mb/1000]
                                 stringByReplacingOccurrencesOfString:@"." withString:@","];
    if (mb < 1 && bytes) return @"< 1 МБ";
    return [NSString stringWithFormat:@"%.0f МБ",mb];
}
static NSNumber *freeDiskBytes(void) {
    NSDictionary *attrs = [NSFileManager.defaultManager attributesOfFileSystemForPath:NSHomeDirectory() error:nil];
    return attrs[NSFileSystemFreeSize];
}
static NSString *diskChange(NSNumber *before, NSNumber *after) {
    if (!before || !after) return @"Замер места недоступен";
    uint64_t a = before.unsignedLongLongValue, b = after.unsignedLongLongValue;
    if (a == b) return @"Свободное место без изменений";
    return [NSString stringWithFormat:@"Свободное место на Mac  %@%@",
        b > a ? @"+" : @"−",sizeText(b > a ? b-a : a-b)];
}
static NSImage *symbol(NSString *name, CGFloat size) {
    NSImage *image = [NSImage imageWithSystemSymbolName:name accessibilityDescription:nil];
    return [image imageWithSymbolConfiguration:
        [NSImageSymbolConfiguration configurationWithPointSize:size weight:NSFontWeightMedium]];
}
static NSTextField *label(NSView *view, NSRect bounds, NSString *text, CGFloat size, CGFloat weight) {
    NSTextField *field = [NSTextField labelWithString:text];
    field.frame = bounds;
    field.font = [NSFont systemFontOfSize:size weight:weight];
    field.lineBreakMode = NSLineBreakByTruncatingTail;
    [view addSubview:field];
    return field;
}
static NSButton *button(NSView *view, NSRect bounds, NSString *title, id target, SEL action) {
    NSButton *b = [NSButton buttonWithTitle:title target:target action:action];
    b.bordered = NO;
    b.frame = bounds;
    [view addSubview:b];
    return b;
}
static NSImageView *icon(NSView *view, NSRect bounds, NSString *name, CGFloat size, NSColor *color) {
    NSImageView *iv = [NSImageView imageViewWithImage:symbol(name,size) ?: symbol(@"folder.fill",size)];
    iv.contentTintColor = color;
    iv.frame = bounds;
    [view addSubview:iv];
    return iv;
}
@interface Panel : NSView
@end
@implementation Panel
- (BOOL)isFlipped { return YES; }
@end

@interface Item : NSObject
@property(copy) NSString *title, *detail, *symbol, *guard, *paths;
@property uint64_t bytes;
@property BOOL releaseGroup, imageGroup, dockerGroup;
@property(strong) NSButton *check;
@end
@implementation Item
- (BOOL)locked {
    return _guard.length && [NSRunningApplication runningApplicationsWithBundleIdentifier:_guard].count>0;
}
@end

static void appendUsage(void *context,const char *title,const char *note,const char *path,uint64_t bytes) {
    void (^append)(Item *) = (__bridge void (^)(Item *))context;
    Item *item = [Item new];
    item.title = @(title);
    item.detail = @(note);
    item.paths = @(path);
    item.bytes = bytes;
    append(item);
}

@interface Controller : NSObject <NSApplicationDelegate,NSPopoverDelegate> {
    NSStatusItem *status;
    NSPopover *popover;
    Panel *root, *view;
    NSView *memory;
    NSSegmentedControl *tabs;
    NSMutableArray<Item *> *items;
    NSScrollView *list, *usageList;
    NSTextField *usageTitle, *usageHint, *usageStage, *usageCount;
    NSProgressIndicator *usageSpinner;
    BOOL showingUsage, measuring, resumeUsage;
    NSDate *usageDate; // Only the read-only report survives closing the popover.
    NSUInteger generation;
    NSSet<NSString *> *unchecked;
    NSSegmentedControl *modes;
    NSTextField *explanation;
    BOOL aggressive, dockerOffline;
    NSTextField *total, *caption, *freeSpace, *hint, *section, *message, *submessage;
    NSProgressIndicator *spinner;
    NSButton *primary, *all, *refresh, *quit;
    void *snapshot;
    CGFloat listH;
    BOOL busy, confirming, finished, pendingResult;
    uint64_t warnings;
#ifdef DEBUG
    BOOL previewRefreshed;
#endif
}
- (BOOL)progress:(NSUInteger)index;
- (void)append:(Item *)item;
- (void)usageProgress:(NSUInteger)request title:(NSString *)title step:(NSUInteger)step total:(NSUInteger)count;
@end

static Controller *controller;
static void usageProgress(size_t request,const char *name,size_t step,size_t count) {
    NSString *title = @(name);
    dispatch_async(dispatch_get_main_queue(), ^{
        [controller usageProgress:request title:title step:step total:count];
    });
}
static void appendRow(const char *title,const char *detail,const char *image,const char *guard,
                      const char *paths,uint64_t bytes,bool releases,bool images,bool docker) {
    Item *item = [Item new];
    item.title = @(title);
    item.detail = @(detail);
    item.symbol = @(image);
    item.guard = @(guard);
    item.paths = @(paths);
    item.bytes = bytes;
    item.releaseGroup = releases;
    item.imageGroup = images;
    item.dockerGroup = docker;
    [controller append:item];
}
static bool progress(size_t index) {
    __block BOOL available = NO;
    dispatch_sync(dispatch_get_main_queue(), ^{ available = [controller progress:index]; });
    return available;
}

@implementation Controller
- (void)append:(Item *)item { [items addObject:item]; }
- (BOOL)progress:(NSUInteger)i {
    if (i>=items.count || items[i].locked) return NO;
    submessage.stringValue = items[i].title;
    return YES;
}
- (void)applicationDidFinishLaunching:(NSNotification *)note {
    status = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    status.button.image = symbol(@"trash",16);
    status.button.toolTip = @"Trash Cache — диск и память";
    status.button.target = self;
    status.button.action = @selector(toggle:);
    items = [NSMutableArray array];
    popover = [NSPopover new];
    popover.behavior = NSPopoverBehaviorTransient;
    popover.delegate = self;
    popover.animates = NO;
    popover.contentViewController = [NSViewController new];
    CGFloat room = NSScreen.mainScreen.visibleFrame.size.height - 356;
    listH = MAX(3,MIN(6,floor(room / RowH))) * RowH;
    root = [[Panel alloc] initWithFrame:NSMakeRect(0,0,W,296+listH)];
    view = [[Panel alloc] initWithFrame:root.bounds];
    [root addSubview:view];
    popover.contentViewController.view = root;

    icon(root,NSMakeRect(17,14,24,22),@"trash",16,NSColor.controlAccentColor);
    label(root,NSMakeRect(46,15,114,22),@"Trash Cache",15,NSFontWeightSemibold);
    tabs = [NSSegmentedControl segmentedControlWithLabels:@[@"Диск",@"ОЗУ"]
        trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(changeTab:)];
    tabs.frame = NSMakeRect(165,10,148,30);
    tabs.segmentStyle = NSSegmentStyleRounded;
    tabs.selectedSegment = 0;
    [tabs setWidth:0 forSegment:0];
    [tabs setWidth:0 forSegment:1];
    [tabs setAccessibilityLabel:@"Раздел"];
    [root addSubview:tabs];
    refresh = button(root,NSMakeRect(W-80,10,30,30),@"",self,@selector(rescan:));
    refresh.image = symbol(@"arrow.clockwise",14);
    refresh.toolTip = @"Обновить диск и ОЗУ";
    [refresh setAccessibilityLabel:@"Обновить диск и ОЗУ"];
    quit = button(root,NSMakeRect(W-46,10,30,30),@"",self,@selector(quit:));
    quit.image = symbol(@"power",14);
    quit.toolTip = @"Завершить Trash Cache";

    modes = [NSSegmentedControl segmentedControlWithLabels:@[@"Безопасный",@"Агрессивный",@"Потенциальный"]
        trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(changeMode:)];
    modes.frame = NSMakeRect(15,49,W-30,30);
    modes.segmentStyle = NSSegmentStyleRounded;
    modes.selectedSegment = 0;
    [modes setWidth:0 forSegment:0];
    [modes setWidth:0 forSegment:1];
    [modes setWidth:0 forSegment:2];
    [modes setToolTip:@"Занятое место · только просмотр" forSegment:2];
    [modes setAccessibilityLabel:@"Режим работы с диском"];
    [view addSubview:modes];
    explanation = label(view,NSMakeRect(12,85,W-24,18),@"",12,NSFontWeightRegular);
    explanation.alignment = NSTextAlignmentCenter;
    caption = label(view,NSMakeRect(20,110,170,18),@"Выбрано · оценка",12,NSFontWeightMedium);
    caption.textColor = NSColor.secondaryLabelColor;
    total = label(view,NSMakeRect(18,126,200,40),@"—",31,NSFontWeightSemibold);
    freeSpace = label(view,NSMakeRect(200,141,184,20),@"",12,NSFontWeightRegular);
    freeSpace.alignment = NSTextAlignmentRight;
    freeSpace.textColor = NSColor.secondaryLabelColor;
    usageTitle = label(view,NSMakeRect(12,85,W-24,18),@"Занято на диске · только просмотр",12,NSFontWeightRegular);
    usageTitle.alignment = NSTextAlignmentCenter;
    usageTitle.textColor = NSColor.secondaryLabelColor;
    usageSpinner = [[NSProgressIndicator alloc] initWithFrame:NSMakeRect(19,86,16,16)];
    usageSpinner.style = NSProgressIndicatorStyleSpinning;
    usageSpinner.controlSize = NSControlSizeSmall;
    usageSpinner.displayedWhenStopped = NO;
    [usageSpinner setAccessibilityLabel:@"Сканирование диска"];
    [view addSubview:usageSpinner];
    usageStage = label(view,NSMakeRect(41,85,W-165,19),@"",12,NSFontWeightMedium);
    usageCount = label(view,NSMakeRect(W-122,85,104,19),@"",12,NSFontWeightMedium);
    usageCount.alignment = NSTextAlignmentRight;
    usageCount.textColor = NSColor.secondaryLabelColor;
    usageList = [[NSScrollView alloc] initWithFrame:NSMakeRect(14,113,W-28,listH+115)];
    usageList.hasVerticalScroller = YES;
    usageList.scrollerStyle = NSScrollerStyleOverlay;
    usageList.backgroundColor = NSColor.controlBackgroundColor;
    usageList.wantsLayer = YES;
    usageList.layer.cornerRadius = 12;
    usageList.layer.masksToBounds = YES;
    [view addSubview:usageList];
    usageHint = label(view,NSMakeRect(14,237+listH,W-28,48),@"",11,NSFontWeightRegular);
    usageHint.alignment = NSTextAlignmentCenter;
    usageHint.maximumNumberOfLines = 3;
    usageHint.lineBreakMode = NSLineBreakByWordWrapping;
    usageHint.textColor = NSColor.secondaryLabelColor;
    section = label(view,NSMakeRect(20,177,238,18),@"",12,NSFontWeightSemibold);
    all = button(view,NSMakeRect(W-158,172,140,26),@"",self,@selector(toggleAll:));
    all.font = [NSFont systemFontOfSize:12 weight:NSFontWeightMedium];
    all.alignment = NSTextAlignmentRight;
    all.contentTintColor = NSColor.controlAccentColor;
    list = [[NSScrollView alloc] initWithFrame:NSMakeRect(14,201,W-28,listH)];
    list.hasVerticalScroller = YES;
    list.scrollerStyle = NSScrollerStyleOverlay;
    list.drawsBackground = YES;
    list.backgroundColor = NSColor.controlBackgroundColor;
    list.wantsLayer = YES;
    list.layer.cornerRadius = 12;
    list.layer.masksToBounds = YES;
    [view addSubview:list];
    hint = label(view,NSMakeRect(12,211+listH,W-24,33),@"",11,NSFontWeightRegular);
    hint.textColor = NSColor.secondaryLabelColor;
    hint.alignment = NSTextAlignmentCenter;
    hint.maximumNumberOfLines = 2;
    hint.lineBreakMode = NSLineBreakByWordWrapping;
    primary = [NSButton buttonWithTitle:@"Очистить" target:self action:@selector(action:)];
    primary.controlSize = NSControlSizeLarge;
    primary.bezelStyle = NSBezelStyleRounded;
    primary.frame = NSMakeRect(12,243+listH,W-24,42);
    primary.font = [NSFont systemFontOfSize:14 weight:NSFontWeightSemibold];
    primary.bezelColor = NSColor.controlAccentColor;
    [view addSubview:primary];

    CGFloat mid = 160+listH/2;
    spinner = [[NSProgressIndicator alloc] initWithFrame:NSMakeRect(W/2-14,mid-62,28,28)];
    spinner.style = NSProgressIndicatorStyleSpinning;
    spinner.displayedWhenStopped = NO;
    [view addSubview:spinner];
    message = label(view,NSMakeRect(14,mid-16,W-28,28),@"",19,NSFontWeightSemibold);
    submessage = label(view,NSMakeRect(12,mid+16,W-24,110),@"",13,NSFontWeightRegular);
    submessage.maximumNumberOfLines = 6;
    submessage.lineBreakMode = NSLineBreakByWordWrapping;
    submessage.textColor = NSColor.secondaryLabelColor;
    message.alignment = submessage.alignment = NSTextAlignmentCenter;
#ifdef DEBUG
    if ([NSProcessInfo.processInfo.arguments containsObject:@"--preview"]) {
        popover.behavior = NSPopoverBehaviorApplicationDefined;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,500*NSEC_PER_MSEC),dispatch_get_main_queue(), ^{
            [self toggle:nil];
            NSLog(@"Preview started, shown=%d",self->popover.shown);
        });
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,90*NSEC_PER_SEC),dispatch_get_main_queue(), ^{exit(2);});
    }
#endif
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
    if (!popover.shown) [self toggle:nil];
    return YES;
}
- (void)updateUsageStatus {
    BOOL active = measuring && showingUsage && !usageList.hidden && !view.hidden;
    usageTitle.hidden = usageList.hidden || measuring;
    usageStage.hidden = usageCount.hidden = !active;
    if (active) [usageSpinner startAnimation:nil];
    else [usageSpinner stopAnimation:nil];
}
- (void)usageProgress:(NSUInteger)request title:(NSString *)title step:(NSUInteger)step total:(NSUInteger)count {
    if (request != generation || !measuring) return;
    usageStage.stringValue = [@"Сканирование · " stringByAppendingString:title];
    usageCount.stringValue = [NSString stringWithFormat:@"Этап %lu из %lu",step,count];
#ifdef DEBUG
    if (step == count && [NSProcessInfo.processInfo.arguments containsObject:@"--usage-preview"]) {
        NSCAssert(!usageStage.hidden && !usageCount.hidden && usageTitle.hidden,@"progress stays visible through last stage");
        NSCAssert(usageCount.intrinsicContentSize.width <= usageCount.bounds.size.width,@"stage count fits");
        [self preview:@"scanning"];
    }
#endif
}
- (BOOL)recentUsage {
    if (!usageDate) return NO;
    NSTimeInterval age = -usageDate.timeIntervalSinceNow;
    return age >= 0 && age < 10 * 60;
}
- (void)clearUsage {
    usage_cancel(++generation);
    measuring = resumeUsage = NO;
    usageDate = nil;
    usageTitle.stringValue = @"Занято на диске · только просмотр";
    [self updateUsageStatus];
    usageList.documentView = nil;
}
- (void)measureUsage {
    if (measuring || [self recentUsage]) return;
    if (usageDate) [self clearUsage];
    measuring = YES;
    usageStage.stringValue = @"Сканирование…";
    usageCount.stringValue = @"";
    [self updateUsageStatus];
    NSUInteger request = generation;
    usageHint.stringValue = @"Результаты появляются по мере проверки.\nМожно сменить режим.";
    Panel *placeholder = [[Panel alloc] initWithFrame:usageList.contentView.bounds];
    NSTextField *loading = label(placeholder,NSMakeRect(0,NSMidY(placeholder.bounds)-12,placeholder.bounds.size.width,24),@"Проверяю диск…",15,NSFontWeightMedium);
    loading.alignment = NSTextAlignmentCenter;
    usageList.documentView = placeholder;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        NSMutableArray<Item *> *rows = [NSMutableArray array];
        __attribute__((objc_precise_lifetime)) void (^append)(Item *) = ^(Item *row) {
            dispatch_async(dispatch_get_main_queue(), ^{
                if (request != self->generation) return;
                [rows addObject:row];
                [rows sortUsingComparator:^NSComparisonResult(Item *a,Item *b) {
                    return [@(b.bytes) compare:@(a.bytes)];
                }];
                [self showUsage:rows partial:NO];
            });
        };
        BOOL partial = usage_list(request,(__bridge void *)append,appendUsage,usageProgress);
        dispatch_async(dispatch_get_main_queue(), ^{
            if (request != self->generation) return;
            self->measuring = NO;
            if (rows.count) {
                self->usageDate = NSDate.date;
                NSDateFormatter *time = [NSDateFormatter new];
                time.locale = [NSLocale localeWithLocaleIdentifier:@"ru_RU"];
                time.dateFormat = @"HH:mm:ss";
                self->usageTitle.stringValue = [NSString stringWithFormat:@"Обновлено в %@  ·  Только просмотр",
                    [time stringFromDate:self->usageDate]];
            }
            [self updateUsageStatus];
            [self showUsage:rows partial:partial];
        });
    });
}
- (void)showUsage:(NSArray<Item *> *)rows partial:(BOOL)partial {
    CGFloat w = usageList.contentSize.width;
    Panel *doc = [[Panel alloc] initWithFrame:NSMakeRect(0,0,w,MAX(usageList.contentSize.height,rows.count*61))];
    CGFloat y = 0;
    for (Item *item in rows) {
        NSTextField *name = label(doc,NSMakeRect(13,y+7,w-120,19),item.title,13,NSFontWeightSemibold);
        NSTextField *size = label(doc,NSMakeRect(w-101,y+7,88,19),sizeText(item.bytes),13,NSFontWeightMedium);
        size.alignment = NSTextAlignmentRight;
        NSTextField *detail = label(doc,NSMakeRect(13,y+26,w-26,17),item.detail,11,NSFontWeightRegular);
        detail.textColor = NSColor.secondaryLabelColor;
        name.toolTip = size.toolTip = detail.toolTip = item.paths.length ? item.paths : item.detail;
        NSView *bar = [[NSView alloc] initWithFrame:NSMakeRect(13,y+47,MAX(2,(w-26)*item.bytes/rows.firstObject.bytes),4)];
        bar.wantsLayer = YES;
        bar.layer.cornerRadius = 2;
        bar.layer.backgroundColor = NSColor.controlAccentColor.CGColor;
        [doc addSubview:bar];
        y += 61;
    }
    NSPoint pos = usageList.contentView.bounds.origin;
    usageList.documentView = doc;
    [doc scrollPoint:pos];
    if (measuring) return;
    usageHint.stringValue = !rows.count ? @"Нет доступных данных" :
        [@"Объёмы Docker могут пересекаться.\n" stringByAppendingString:
            partial ? @"Часть данных недоступна." : @"Наведите на папку, чтобы увидеть путь."];
#ifdef DEBUG
    if ([NSProcessInfo.processInfo.arguments containsObject:@"--usage-preview"]) {
        NSCAssert(usageStage.hidden && usageCount.hidden && !usageTitle.hidden,@"scan finished");
        [self preview:@"usage"];
        modes.selectedSegment = 0;
        [self changeMode:modes];
        NSCAssert(!list.hidden && !primary.hidden && !primary.enabled,@"safe choices retained");
        modes.selectedSegment = 1;
        [self changeMode:modes];
        [self toggleAll:nil];
        modes.selectedSegment = 2;
        [self changeMode:modes];
        NSCAssert(primary.hidden && !modes.hidden,@"usage is read-only");
        modes.selectedSegment = 1;
        [self changeMode:modes];
        NSCAssert(aggressive && !primary.hidden && !primary.enabled,@"aggressive choices retained");
        modes.selectedSegment = 2;
        [self changeMode:modes];
        [self testUsageCache];
    }
#endif
}
- (void)changeTab:(id)sender {
    BOOL ram = tabs.selectedSegment == 1;
    view.hidden = ram;
    [self updateUsageStatus];
    refresh.enabled = !busy;
    if (ram) {
        if (!memory) memory = memory_pane(NSMakeRect(0,49,W,root.bounds.size.height-49));
        if (!memory.superview) [root addSubview:memory];
    } else {
        [memory removeFromSuperview];
    }
}
- (void)quit:(id)sender { if (!busy) [NSApp terminate:nil]; }
- (void)toggle:(id)sender {
    if (popover.shown) { [popover performClose:nil]; return; }
    if (!busy && !pendingResult) {
        if (resumeUsage && (measuring || [self recentUsage])) {
            // No deletion snapshot is retained. Load it only on a cleanup tab.
            showingUsage = YES;
            modes.selectedSegment = 2;
            [self mode:YES];
        } else {
            modes.selectedSegment = 0;
            [self rescan:nil];
        }
    }
    resumeUsage = NO;
    pendingResult = NO;
    [NSApp activateIgnoringOtherApps:YES];
    [popover showRelativeToRect:status.button.bounds ofView:status.button preferredEdge:NSRectEdgeMinY];
}
- (void)discard {
    scan_free(snapshot);
    snapshot = NULL;
    [items removeAllObjects];
    list.documentView = nil;
}
- (void)popoverDidClose:(NSNotification *)note {
    resumeUsage = showingUsage && tabs.selectedSegment == 0;
    showingUsage = NO;
    tabs.selectedSegment = 0;
    [self changeTab:nil];
    memory = nil;
    unchecked = nil;
    modes.selectedSegment = 0;
    if (!busy) [self discard];
}
- (void)mode:(BOOL)showList {
    modes.hidden = !showList;
    explanation.hidden = caption.hidden = total.hidden = section.hidden = all.hidden =
        list.hidden = hint.hidden = !showList || showingUsage;
    message.hidden = submessage.hidden = showList;
    usageList.hidden = usageHint.hidden = !showList || !showingUsage;
    [self updateUsageStatus];
    primary.hidden = busy || (showList && showingUsage);
    freeSpace.hidden = showList && showingUsage;
    refresh.enabled = !busy;
    quit.enabled = !busy;
    if (busy) [spinner startAnimation:nil]; else [spinner stopAnimation:nil];
    NSNumber *available = freeDiskBytes();
    freeSpace.stringValue = available ? [@"Свободно " stringByAppendingString:sizeText(available.unsignedLongLongValue)] : @"";
}
- (void)rescan:(id)sender {
    if (busy) return;
    if (sender) {
        if (!memory) memory = memory_pane(NSMakeRect(0,49,W,root.bounds.size.height-49));
        refresh_memory(memory);
    }
    if (sender && snapshot) {
        NSMutableSet *names = [NSMutableSet set];
        for (Item *item in items) {
            if (item.check.enabled && !item.check.state) [names addObject:item.title];
        }
        unchecked = names;
    }
    if (sender) [self clearUsage];
    [self discard];
    if (finished) modes.selectedSegment = 0;
    busy = YES; confirming = finished = NO;
    [self mode:NO];
    message.stringValue = @"Проверяю диск…";
    submessage.stringValue = @"Проверяю папки и кэш Docker";
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0), ^{
        void *result = scan_new();
        dispatch_async(dispatch_get_main_queue(), ^{
            self->snapshot = result;
            self->busy = NO;
            #ifdef DEBUG
            NSLog(@"Scan completed, shown=%d",self->popover.shown);
#endif
            if (!self->popover.shown) { [self discard]; return; }
            self->dockerOffline = docker_unavailable(result);
            [self changeMode:nil];
            self->unchecked = nil;
#ifdef DEBUG
            if ([NSProcessInfo.processInfo.arguments containsObject:@"--preview"]) [self testModes];
#endif
        });
    });
}
- (void)changeMode:(id)sender {
    if (busy || confirming) return;
    if (!snapshot) {
        if (showingUsage && modes.selectedSegment != 2) {
            showingUsage = NO;
            [self rescan:nil];
        }
        return;
    }
    BOOL wasUsage = showingUsage;
    showingUsage = modes.selectedSegment == 2;
    // The third segment has no cleanup mask. Keep the previous list intact,
    // rebuilding it only for a new scan or a different cleanup mode.
    if (sender && (showingUsage || (wasUsage && aggressive == (modes.selectedSegment == 1)))) {
        [self mode:YES];
        if (showingUsage) [self measureUsage];
        return;
    }
    if (!showingUsage) aggressive = modes.selectedSegment == 1;
    [items removeAllObjects];
    warnings = scan_list(snapshot,aggressive,appendRow);
    explanation.stringValue = aggressive ? @"Могут потребоваться сеть и повторная загрузка пакетов" :
        @"Docker может повторно загрузить образы и пакеты";
    explanation.textColor = aggressive ? NSColor.systemOrangeColor : NSColor.secondaryLabelColor;
    [self render:YES];
    if (showingUsage) [self measureUsage];
}
- (void)render:(BOOL)reset {
    [self mode:YES];
    confirming = NO;
    modes.enabled = YES;
    Panel *doc = [[Panel alloc] initWithFrame:NSMakeRect(0,0,list.contentSize.width,MAX(listH,items.count*RowH))];
    if (!items.count) {
        NSTextField *empty = label(doc,NSMakeRect(6,listH/2-18,doc.bounds.size.width-12,44),
            aggressive ? @"Нечего очищать" : @"Локальных кэшей для очистки нет",13,NSFontWeightMedium);
        empty.alignment = NSTextAlignmentCenter;
        empty.textColor = NSColor.secondaryLabelColor;
    }
    NSUInteger index=0;
    for (Item *item in items) {
        CGFloat y = RowH*index++, w=doc.bounds.size.width;
        BOOL locked = item.locked;
        BOOL selected = reset ? ![unchecked containsObject:item.title] : item.check.state == NSControlStateValueOn;
        NSButton *box = [NSButton checkboxWithTitle:@"" target:self action:@selector(changed:)];
        box.frame = NSMakeRect(11,y+16,20,20);
        box.enabled = !locked;
        box.state = (selected && !locked) ? NSControlStateValueOn : NSControlStateValueOff;
        [box setAccessibilityLabel:item.title];
        item.check = box;
        [doc addSubview:box];
        NSColor *tint = locked ? NSColor.tertiaryLabelColor :
            ((item.releaseGroup || item.imageGroup) ? NSColor.systemOrangeColor : NSColor.controlAccentColor);
        icon(doc,NSMakeRect(38,y+13,26,26),item.symbol,17,tint);
        NSTextField *name = label(doc,NSMakeRect(71,y+7,w-155,19),item.title,13,NSFontWeightSemibold);
        NSString *detail = locked ? ([item.guard isEqual:@"com.apple.dt.Xcode"] ? @"Закройте Xcode и обновите список" : @"Закройте приложение и обновите список") : item.detail;
        NSTextField *info = label(doc,NSMakeRect(71,y+27,w-82,17),detail,11,NSFontWeightRegular);
        info.textColor = NSColor.secondaryLabelColor;
        NSTextField *amount = label(doc,NSMakeRect(w-95,y+8,80,18),sizeText(item.bytes),12,NSFontWeightMedium);
        amount.alignment = NSTextAlignmentRight;
        if (locked) name.textColor = amount.textColor = NSColor.secondaryLabelColor;
        name.toolTip = info.toolTip = box.toolTip = item.paths;
        if (index<items.count) {
            NSBox *line = [[NSBox alloc] initWithFrame:NSMakeRect(71,y+RowH-1,w-83,1)];
            line.boxType = NSBoxSeparator;
            [doc addSubview:line];
        }
    }
    list.documentView = doc;
    [doc scrollPoint:NSZeroPoint];
    [self changed:nil];
}
#ifdef DEBUG
- (void)testUsageCache {
    NSView *report = usageList.documentView;
    NSUInteger request = generation;
    NSCAssert([self recentUsage], @"finished report cached");
    [popover performClose:nil];
    dispatch_async(dispatch_get_main_queue(), ^{
        NSCAssert(!self->snapshot && !self->popover.shown, @"cleanup snapshot discarded");
        [self toggle:nil];
        NSCAssert(self->popover.shown && self->showingUsage && self->modes.selectedSegment == 2, @"reopen report");
        NSCAssert(!self->busy && !self->measuring && self->generation == request && self->usageList.documentView == report, @"report reused without scan");
        NSCAssert(self->primary.hidden && !self->snapshot, @"no cleanup from cached data");
        [self preview:@"cached"];
        self->usageDate = [NSDate dateWithTimeIntervalSinceNow:-601];
        NSCAssert(![self recentUsage], @"old report expired");
        self->usageDate = NSDate.date;
        [self rescan:self->refresh];
        NSCAssert(self->busy && !self->usageDate && self->generation != request, @"manual refresh invalidates report");
        [NSApp terminate:nil];
    });
}
- (void)testModes {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,300*NSEC_PER_MSEC),dispatch_get_main_queue(), ^{
        NSCAssert(!self->aggressive,@"starts in safe mode");
        if (self->previewRefreshed) {
            self->tabs.selectedSegment = 0;
            [self changeTab:nil];
            NSCAssert(!self->primary.enabled,@"previously disabled choices preserved");
            [self toggleAll:nil];
        }
        NSString *safe = self->total.stringValue;
        [self preview:@"list"];
        [self toggleAll:nil];
        NSCAssert(!self->primary.enabled,@"select none and preserve after refresh");
        void *scan = self->snapshot;
        self->tabs.selectedSegment = 1;
        [self changeTab:nil];
        NSCAssert(self->view.hidden && self->memory.window == self->root.window,@"same popover");
        [self preview:@"ram"];
        self->tabs.selectedSegment = 0;
        [self changeTab:nil];
        NSCAssert(!self->view.hidden && !self->memory.superview,@"memory detached");
        NSCAssert(self->snapshot == scan && !self->busy && !self->primary.enabled,@"disk selection retained");
        if (!self->previewRefreshed) {
            self->previewRefreshed = YES;
            self->tabs.selectedSegment = 1;
            [self changeTab:nil];
            [self rescan:self->refresh];
            NSCAssert(self->busy && self->view.hidden,@"refresh from memory scans disk");
            return;
        }
        [self toggleAll:nil];
        NSCAssert([self->total.stringValue isEqual:safe],@"select all safe");
        for (Item *item in self->items) if (item.releaseGroup) {
            NSCAssert(item.check.state == NSControlStateValueOn, @"old releases selected in safe mode");
            [self action:nil];
            NSCAssert(self->confirming && !self->modes.enabled, @"safe release confirmation");
            [self preview:@"safe-confirm"];
            [self toggleAll:nil];
            NSCAssert(!self->confirming && self->modes.enabled, @"back to safe mode");
            break;
        }
        for (Item *image in self->items) if (image.imageGroup) {
            NSCAssert(image.check.state == NSControlStateValueOn, @"unused images selected in safe mode");
            for (Item *item in self->items) item.check.state = item == image;
            [self changed:nil];
            [self action:nil];
            NSCAssert(self->confirming && [self->section.stringValue hasPrefix:@"Образы Docker"],@"image-only confirmation");
            [self preview:@"images"];
            [self toggleAll:nil];
            break;
        }
        self->modes.selectedSegment=1;
        [self changeMode:nil];
        [self preview:@"aggressive"];
        for (Item *item in self->items) if (item.releaseGroup) {
            [self action:nil];
            NSCAssert(self->confirming && !self->modes.enabled,@"release confirmation");
            [self preview:@"confirm"];
            [self toggleAll:nil];
            NSCAssert(!self->confirming && self->modes.enabled,@"back");
            break;
        }
        self->modes.selectedSegment=0;
        [self changeMode:nil];
        NSCAssert(!self->aggressive && [self->total.stringValue isEqual:safe],@"safe total restored");
        if ([NSProcessInfo.processInfo.arguments containsObject:@"--usage-preview"]) {
            [self toggleAll:nil];
            self->modes.selectedSegment = 2;
            [self changeMode:self->modes];
            NSCAssert(self->primary.hidden && self->list.hidden && !self->modes.hidden && !self->usageList.hidden,@"read-only third segment");
        } else {
            [self showResult:800000000 selected:7300000000 skipped:109 docker:YES before:@10000000000 after:@10800000000];
            NSCAssert([self->message.stringValue containsString:@"+800 МБ"],@"disk delta");
            NSCAssert([diskChange(@10800000000,@10000000000) containsString:@"−800 МБ"],@"negative delta");
            NSCAssert([diskChange(nil,@0) containsString:@"недоступен"],@"missing measurement");
            [self preview:@"result"];
            [NSApp terminate:nil];
        }
    });
}
- (void)preview:(NSString *)name {
    [root displayIfNeeded];
    NSBitmapImageRep *image = [root bitmapImageRepForCachingDisplayInRect:root.bounds];
    [root cacheDisplayInRect:root.bounds toBitmapImageRep:image];
    [[image representationUsingType:NSBitmapImageFileTypePNG properties:@{}]
        writeToFile:[NSString stringWithFormat:@"target/%@.png",name] atomically:YES];
}
#endif
- (void)changed:(id)sender {
    uint64_t bytes=0;
    NSUInteger selected=0, enabled=0;
    for (Item *item in items) {
        if (item.check.enabled) enabled++;
        if (item.check.state == NSControlStateValueOn) { selected++; bytes+=item.bytes; }
    }
    total.stringValue = sizeText(bytes);
    section.stringValue = [NSString stringWithFormat:@"Отмечено %lu из %lu",selected,items.count];
    all.title = selected==enabled ? @"Снять все" : @"Выбрать все";
    all.enabled = enabled>0;
    primary.title = @"Очистить";
    primary.enabled = selected>0;
    primary.bezelColor = aggressive ? NSColor.systemOrangeColor : NSColor.controlAccentColor;
    NSString *statusLine = dockerOffline ? @"Часть данных Docker недоступна. Обновите список." :
        @"Перед очисткой остановите сборки.";
    if (warnings) statusLine = [NSString stringWithFormat:@"Пропущено при проверке: %llu. Остановите сборки.",warnings];
    hint.stringValue = [statusLine stringByAppendingString:@"\nФайлы удаляются без Корзины."];
}
- (void)toggleAll:(id)sender {
    if (confirming) { [self render:NO]; return; }
    BOOL select = NO;
    for (Item *item in items) if (item.check.enabled && !item.check.state) select=YES;
    for (Item *item in items) item.check.state = select && item.check.enabled;
    [self changed:nil];
}
- (void)confirmReleases:(Item *)release images:(Item *)images {
    confirming = YES;
    modes.enabled = NO;
    NSArray *folders = [release.paths componentsSeparatedByString:@"\n"];
    NSArray *records = [images.paths componentsSeparatedByString:@"\n"];
    section.stringValue = release && images ?
        [NSString stringWithFormat:@"Релизы (%lu) и образы (%lu)",folders.count,records.count] :
        images ? [NSString stringWithFormat:@"Образы Docker (%lu)",records.count] :
                 [NSString stringWithFormat:@"Старые релизы (%lu)",folders.count];
    all.title = @"Назад";
    CGFloat width = list.contentSize.width;
    Panel *doc = [[Panel alloc] initWithFrame:NSMakeRect(0,0,width,MAX(listH,12+(folders.count+records.count)*26))];
    CGFloat y=6;
    for (NSArray *lines in @[folders ?: @[], records ?: @[]]) {
        BOOL isImage = lines == records;
        for (NSString *line in lines) {
            icon(doc,NSMakeRect(12,y+3,22,18),isImage ? @"shippingbox.fill" : @"folder.fill",14,NSColor.systemOrangeColor);
            NSTextField *f = label(doc,NSMakeRect(43,y+4,width-55,20),isImage ? line : line.lastPathComponent,12,NSFontWeightRegular);
            f.toolTip = line;
            y+=26;
        }
    }
    list.documentView = doc;
    [doc scrollPoint:NSZeroPoint];
    hint.stringValue = images ?
        @"Будет удалено всё отмеченное. Образы без тега могут\nостаться без копии. Может потребоваться пересборка." :
        @"Будут удалены перечисленные папки релизов\nи остальные отмеченные файлы без Корзины.";
    primary.title = @"Подтвердить удаление";
    primary.bezelColor = NSColor.systemRedColor;
}
- (void)action:(id)sender {
    if (view.hidden || showingUsage || busy || (!finished && !snapshot)) return;
    if (finished) { [self rescan:nil]; return; }
    uint64_t mask=0, selectedBytes=0;
    BOOL docker=NO;
    Item *release=nil, *images=nil;
    NSUInteger i=0;
    for (Item *item in items) {
        if (item.check.state) {
            if (item.locked) {
                [self render:NO];
                hint.stringValue = @"Приложение запущено, его кэш исключён.\nПроверьте выбор ещё раз.";
                return;
            }
            if (item.releaseGroup) release=item;
            if (item.imageGroup) images=item;
            selectedBytes += item.bytes;
            docker |= item.dockerGroup;
            mask |= UINT64_C(1)<<i;
        }
        i++;
    }
    if ((release || images) && !confirming) { [self confirmReleases:release images:images]; return; }
    if (!mask) return;
#ifdef DEBUG
    if ([NSProcessInfo.processInfo.arguments containsObject:@"--preview"]) return;
#endif
    busy=YES;
    [self clearUsage];
    [self mode:NO];
    message.stringValue = @"Очищаю…";
    submessage.stringValue = @"";
    void *result=snapshot;
    bool includeDownloads=aggressive;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0), ^{
        uint64_t skipped = 0;
        NSNumber *before = freeDiskBytes();
        uint64_t bytes = scan_clean(result,includeDownloads,mask,progress,&skipped);
        if (docker) [NSThread sleepForTimeInterval:2];
        NSNumber *after = freeDiskBytes();
        dispatch_async(dispatch_get_main_queue(), ^{
            [self showResult:bytes selected:selectedBytes skipped:skipped docker:docker before:before after:after];
        });
    });
}
- (void)showResult:(uint64_t)bytes selected:(uint64_t)selected skipped:(uint64_t)skipped
            docker:(BOOL)docker before:(NSNumber *)before after:(NSNumber *)after {
    NSMutableString *detail = [NSMutableString stringWithFormat:@"Выбрано ≈ %@ · Удалено ≈ %@",
        sizeText(selected),sizeText(bytes)];
    if (skipped) [detail appendFormat:@"\nПропущено или не подтверждено объектов — %llu",skipped];
    if (docker) [detail appendString:@"\nDocker может вернуть место с задержкой."];
    if (before && after) [detail appendString:@"\nЗамер учитывает работу других приложений."];
    [self done:diskChange(before,after) detail:detail];
}
- (void)done:(NSString *)title detail:(NSString *)detail {
    busy=confirming=NO;
    finished=YES;
    pendingResult=!popover.shown;
    [self discard];
    [self mode:NO];
    primary.enabled=YES;
    primary.title=@"Проверить заново";
    primary.bezelColor=NSColor.controlAccentColor;
    message.stringValue=title;
    submessage.stringValue=detail;
}
@end

void menu_run(void) {
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        controller = [Controller new];
        app.delegate = controller;
        [app run];
    }
}
