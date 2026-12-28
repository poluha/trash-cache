#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

typedef void (*RowFn)(const char *,const char *,const char *,const char *,const char *,uint64_t,bool);
extern void *scan_new(void);
extern NSView *memory_pane(NSRect frame);
extern void refresh_memory(NSView *pane);
extern uint64_t scan_list(const void *, bool, RowFn);
extern bool docker_unavailable(const void *);
extern uint64_t scan_clean(const void *, bool, uint64_t, bool (*)(size_t), uint64_t *);
extern void scan_free(void *);

static const CGFloat W = 404, RowH = 52;
static NSString *sizeText(uint64_t bytes) {
    double mb = bytes / 1e6;
    if (mb >= 1000) return [[NSString stringWithFormat:@"%.2f ГБ",mb/1000]
                                 stringByReplacingOccurrencesOfString:@"." withString:@","];
    if (mb < 1 && bytes) return @"< 1 МБ";
    return [NSString stringWithFormat:@"%.0f МБ",mb];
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
@property BOOL releaseGroup;
@property(strong) NSButton *check;
@end
@implementation Item
- (BOOL)locked {
    return _guard.length && [NSRunningApplication runningApplicationsWithBundleIdentifier:_guard].count>0;
}
@end

@interface Controller : NSObject <NSApplicationDelegate,NSPopoverDelegate> {
    NSStatusItem *status;
    NSPopover *popover;
    Panel *root, *view;
    NSView *memory;
    NSSegmentedControl *tabs;
    NSMutableArray<Item *> *items;
    NSScrollView *list;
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
}
- (BOOL)progress:(NSUInteger)index;
- (void)append:(Item *)item;
@end

static Controller *controller;
static void appendRow(const char *title,const char *detail,const char *image,const char *guard,
                      const char *paths,uint64_t bytes,bool releases) {
    Item *item = [Item new];
    item.title = @(title);
    item.detail = @(detail);
    item.symbol = @(image);
    item.guard = @(guard);
    item.paths = @(paths);
    item.bytes = bytes;
    item.releaseGroup = releases;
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
    refresh.toolTip = @"Проверить заново";
    quit = button(root,NSMakeRect(W-46,10,30,30),@"",self,@selector(quit:));
    quit.image = symbol(@"power",14);
    quit.toolTip = @"Завершить Trash Cache";

    modes = [NSSegmentedControl segmentedControlWithLabels:@[@"Безопасный",@"Агрессивный"]
        trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(changeMode:)];
    modes.frame = NSMakeRect(15,49,W-30,30);
    modes.segmentStyle = NSSegmentStyleRounded;
    modes.selectedSegment = 0;
    [modes setWidth:0 forSegment:0];
    [modes setWidth:0 forSegment:1];
    [modes setAccessibilityLabel:@"Режим очистки"];
    [view addSubview:modes];
    explanation = label(view,NSMakeRect(12,85,W-24,18),@"",12,NSFontWeightRegular);
    explanation.alignment = NSTextAlignmentCenter;
    caption = label(view,NSMakeRect(20,110,170,18),@"Выбрано",12,NSFontWeightMedium);
    caption.textColor = NSColor.secondaryLabelColor;
    total = label(view,NSMakeRect(18,126,200,40),@"—",31,NSFontWeightSemibold);
    freeSpace = label(view,NSMakeRect(200,141,184,20),@"",12,NSFontWeightRegular);
    freeSpace.alignment = NSTextAlignmentRight;
    freeSpace.textColor = NSColor.secondaryLabelColor;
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
    submessage = label(view,NSMakeRect(12,mid+16,W-24,52),@"",13,NSFontWeightRegular);
    submessage.maximumNumberOfLines = 3;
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
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,30*NSEC_PER_SEC),dispatch_get_main_queue(), ^{exit(2);});
    }
#endif
}
- (BOOL)applicationShouldHandleReopen:(NSApplication *)sender hasVisibleWindows:(BOOL)flag {
    if (!popover.shown) [self toggle:nil];
    return YES;
}
- (void)changeTab:(id)sender {
    BOOL ram = tabs.selectedSegment == 1;
    view.hidden = ram;
    refresh.enabled = ram || !busy;
    refresh.toolTip = ram ? @"Обновить показатели памяти" : @"Проверить заново";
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
        modes.selectedSegment = 0;
        [self rescan:nil];
    }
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
    tabs.selectedSegment = 0;
    [self changeTab:nil];
    memory = nil;
    modes.selectedSegment = 0;
    if (!busy) [self discard];
}
- (void)mode:(BOOL)showList {
    modes.hidden = explanation.hidden = caption.hidden = total.hidden = section.hidden = all.hidden = list.hidden = hint.hidden = !showList;
    message.hidden = submessage.hidden = showList;
    primary.hidden = busy;
    refresh.enabled = view.hidden || !busy;
    quit.enabled = !busy;
    if (busy) [spinner startAnimation:nil]; else [spinner stopAnimation:nil];
    NSDictionary *attrs = [NSFileManager.defaultManager attributesOfFileSystemForPath:NSHomeDirectory() error:nil];
    freeSpace.stringValue = attrs ? [@"Свободно " stringByAppendingString:sizeText([attrs[NSFileSystemFreeSize] unsignedLongLongValue])] : @"";
}
- (void)rescan:(id)sender {
    if (view.hidden) { refresh_memory(memory); return; }
    if (busy) return;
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
#ifdef DEBUG
            if ([NSProcessInfo.processInfo.arguments containsObject:@"--preview"]) [self testModes];
#endif
        });
    });
}
- (void)changeMode:(id)sender {
    if (!snapshot || busy || confirming) return;
    aggressive = modes.selectedSegment == 1;
    [items removeAllObjects];
    warnings = scan_list(snapshot,aggressive,appendRow);
    explanation.stringValue = aggressive ? @"Могут потребоваться сеть и повторная загрузка пакетов" :
        @"Скачанные пакеты и образы Docker сохранятся";
    explanation.textColor = aggressive ? NSColor.systemOrangeColor : NSColor.secondaryLabelColor;
    [self render:YES];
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
        BOOL selected = reset || item.check.state == NSControlStateValueOn;
        NSButton *box = [NSButton checkboxWithTitle:@"" target:self action:@selector(changed:)];
        box.frame = NSMakeRect(11,y+16,20,20);
        box.enabled = !locked;
        box.state = (selected && !locked) ? NSControlStateValueOn : NSControlStateValueOff;
        [box setAccessibilityLabel:item.title];
        item.check = box;
        [doc addSubview:box];
        NSColor *tint = locked ? NSColor.tertiaryLabelColor :
            (item.releaseGroup ? NSColor.systemOrangeColor : NSColor.controlAccentColor);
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
- (void)testModes {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,300*NSEC_PER_MSEC),dispatch_get_main_queue(), ^{
        NSCAssert(!self->aggressive,@"starts in safe mode");
        NSString *safe = self->total.stringValue;
        [self preview:@"list"];
        [self toggleAll:nil];
        NSCAssert(!self->primary.enabled,@"select none");
        void *scan = self->snapshot;
        self->tabs.selectedSegment = 1;
        [self changeTab:nil];
        [self rescan:nil];
        NSCAssert(self->view.hidden && self->memory.window == self->root.window,@"same popover");
        [self preview:@"ram"];
        self->tabs.selectedSegment = 0;
        [self changeTab:nil];
        NSCAssert(!self->view.hidden && !self->memory.superview,@"memory detached");
        NSCAssert(self->snapshot == scan && !self->busy && !self->primary.enabled,@"disk selection retained");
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
        [NSApp terminate:nil];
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
    NSString *statusLine = dockerOffline ? @"Docker недоступен. Запустите его и обновите список." :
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
- (void)confirm:(Item *)item {
    confirming = YES;
    modes.enabled = NO;
    NSArray *paths = [item.paths componentsSeparatedByString:@"\n"];
    section.stringValue = [NSString stringWithFormat:@"Старые релизы (%lu)",paths.count];
    all.title = @"Назад";
    CGFloat width = list.contentSize.width;
    Panel *doc = [[Panel alloc] initWithFrame:NSMakeRect(0,0,width,MAX(listH,12+paths.count*26))];
    CGFloat y=6;
    for (NSString *path in paths) {
        icon(doc,NSMakeRect(12,y+3,22,18),@"folder.fill",14,NSColor.systemOrangeColor);
        NSTextField *f = label(doc,NSMakeRect(43,y+4,width-55,20),path.lastPathComponent,13,NSFontWeightRegular);
        f.toolTip = path;
        y+=26;
    }
    list.documentView = doc;
    [doc scrollPoint:NSZeroPoint];
    hint.stringValue = @"Будут удалены перечисленные папки релизов\nи остальные отмеченные файлы без Корзины.";
    primary.title = @"Подтвердить удаление";
    primary.bezelColor = NSColor.systemRedColor;
}
- (void)action:(id)sender {
    if (view.hidden || busy || (!finished && !snapshot)) return;
    if (finished) { [self rescan:nil]; return; }
    uint64_t mask=0;
    Item *release=nil;
    NSUInteger i=0;
    for (Item *item in items) {
        if (item.check.state) {
            if (item.locked) {
                [self render:NO];
                hint.stringValue = @"Приложение запущено, его кэш исключён.\nПроверьте выбор ещё раз.";
                return;
            }
            if (item.releaseGroup) release=item;
            mask |= UINT64_C(1)<<i;
        }
        i++;
    }
    if (release && !confirming) { [self confirm:release]; return; }
    if (!mask) return;
#ifdef DEBUG
    if ([NSProcessInfo.processInfo.arguments containsObject:@"--preview"]) return;
#endif
    busy=YES;
    [self mode:NO];
    message.stringValue = @"Очищаю…";
    submessage.stringValue = @"";
    void *result=snapshot;
    bool includeDownloads=aggressive;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0), ^{
        uint64_t skipped = 0;
        uint64_t bytes = scan_clean(result,includeDownloads,mask,progress,&skipped);
        NSString *detail = skipped ?
            [NSString stringWithFormat:@"Пропущено объектов: %llu.\nОни изменились, недоступны или заняты.",skipped] :
            (includeDownloads ? @"При сборке может понадобиться повторная загрузка пакетов." : @"Пакеты сохранены. Первая сборка может занять больше времени.");
        dispatch_async(dispatch_get_main_queue(), ^{
            [self done:[@"Удалено " stringByAppendingString:sizeText(bytes)] detail:detail];
        });
    });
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
