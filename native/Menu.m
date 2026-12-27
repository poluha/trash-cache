#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

typedef void (*RowFn)(const char *,const char *,const char *,const char *,const char *,uint64_t,bool);
extern void *scan_new(void);
extern uint64_t scan_list(const void *, RowFn);
extern uint64_t scan_clean(const void *, uint64_t, bool (*)(size_t), uint64_t *);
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
    Panel *view;
    NSMutableArray<Item *> *items;
    NSScrollView *list;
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
    status.button.toolTip = @"Trash Cache — очистка диска";
    status.button.target = self;
    status.button.action = @selector(toggle:);
    items = [NSMutableArray array];
    popover = [NSPopover new];
    popover.behavior = NSPopoverBehaviorTransient;
    popover.delegate = self;
    popover.animates = NO;
    popover.contentViewController = [NSViewController new];
    CGFloat room = NSScreen.mainScreen.visibleFrame.size.height - 300;
    listH = MAX(3,MIN(7,floor(room / RowH))) * RowH;
    view = [[Panel alloc] initWithFrame:NSMakeRect(0,0,W,240+listH)];
    popover.contentViewController.view = view;

    icon(view,NSMakeRect(17,14,24,22),@"trash",16,NSColor.controlAccentColor);
    label(view,NSMakeRect(46,15,212,22),@"Trash Cache",15,NSFontWeightSemibold);
    refresh = button(view,NSMakeRect(W-80,10,30,30),@"",self,@selector(rescan:));
    refresh.image = symbol(@"arrow.clockwise",14);
    refresh.toolTip = @"Проверить заново";
    quit = button(view,NSMakeRect(W-46,10,30,30),@"",self,@selector(quit:));
    quit.image = symbol(@"power",14);
    quit.toolTip = @"Завершить Trash Cache";

    caption = label(view,NSMakeRect(20,54,170,18),@"Выбрано",12,NSFontWeightMedium);
    caption.textColor = NSColor.secondaryLabelColor;
    total = label(view,NSMakeRect(18,70,200,40),@"—",31,NSFontWeightSemibold);
    freeSpace = label(view,NSMakeRect(200,85,184,20),@"",12,NSFontWeightRegular);
    freeSpace.alignment = NSTextAlignmentRight;
    freeSpace.textColor = NSColor.secondaryLabelColor;
    section = label(view,NSMakeRect(20,121,238,18),@"",12,NSFontWeightSemibold);
    all = button(view,NSMakeRect(W-158,116,140,26),@"",self,@selector(toggleAll:));
    all.font = [NSFont systemFontOfSize:12 weight:NSFontWeightMedium];
    all.alignment = NSTextAlignmentRight;
    all.contentTintColor = NSColor.controlAccentColor;
    list = [[NSScrollView alloc] initWithFrame:NSMakeRect(14,145,W-28,listH)];
    list.hasVerticalScroller = YES;
    list.scrollerStyle = NSScrollerStyleOverlay;
    list.drawsBackground = YES;
    list.backgroundColor = NSColor.controlBackgroundColor;
    list.wantsLayer = YES;
    list.layer.cornerRadius = 12;
    list.layer.masksToBounds = YES;
    [view addSubview:list];
    hint = label(view,NSMakeRect(12,155+listH,W-24,33),@"",11,NSFontWeightRegular);
    hint.textColor = NSColor.secondaryLabelColor;
    hint.alignment = NSTextAlignmentCenter;
    hint.maximumNumberOfLines = 2;
    hint.lineBreakMode = NSLineBreakByWordWrapping;
    primary = [NSButton buttonWithTitle:@"Очистить" target:self action:@selector(action:)];
    primary.controlSize = NSControlSizeLarge;
    primary.bezelStyle = NSBezelStyleRounded;
    primary.frame = NSMakeRect(12,187+listH,W-24,42);
    primary.font = [NSFont systemFontOfSize:14 weight:NSFontWeightSemibold];
    primary.bezelColor = NSColor.controlAccentColor;
    [view addSubview:primary];

    CGFloat mid = 132+listH/2;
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
        // Preview also exercises normal transient popover behavior.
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
- (void)quit:(id)sender { if (!busy) [NSApp terminate:nil]; }
- (void)toggle:(id)sender {
    if (popover.shown) { [popover performClose:nil]; return; }
    if (!busy && !pendingResult) [self rescan:nil];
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
    if (!busy) [self discard];
}
- (void)mode:(BOOL)showList {
    caption.hidden = total.hidden = section.hidden = all.hidden = list.hidden = hint.hidden = !showList;
    message.hidden = submessage.hidden = showList;
    primary.hidden = busy;
    refresh.enabled = quit.enabled = !busy;
    if (busy) [spinner startAnimation:nil]; else [spinner stopAnimation:nil];
    NSDictionary *attrs = [NSFileManager.defaultManager attributesOfFileSystemForPath:NSHomeDirectory() error:nil];
    freeSpace.stringValue = attrs ? [@"Свободно " stringByAppendingString:sizeText([attrs[NSFileSystemFreeSize] unsignedLongLongValue])] : @"";
}
- (void)rescan:(id)sender {
    if (busy) return;
    [self discard];
    busy = YES; confirming = finished = NO;
    [self mode:NO];
    message.stringValue = @"Проверяю диск…";
    submessage.stringValue = @"Ищу кэши и старые релизы";
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0), ^{
        void *result = scan_new();
        dispatch_async(dispatch_get_main_queue(), ^{
            self->snapshot = result;
            self->busy = NO;
            #ifdef DEBUG
            NSLog(@"Scan completed, shown=%d",self->popover.shown);
#endif
            if (!self->popover.shown) { [self discard]; return; }
            self->warnings = scan_list(result,appendRow);
            if (!self->items.count) {
                [self done:self->warnings ? @"Часть папок недоступна" : @"Всё чисто" detail:@"Нет доступных файлов для очистки"];
                return;
            }
            [self render:YES];
        });
    });
}
- (void)render:(BOOL)reset {
    [self mode:YES];
    confirming = NO;
    Panel *doc = [[Panel alloc] initWithFrame:NSMakeRect(0,0,list.contentSize.width,MAX(listH,items.count*RowH))];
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
#ifdef DEBUG
    if ([NSProcessInfo.processInfo.arguments containsObject:@"--preview"]) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,300*NSEC_PER_MSEC),dispatch_get_main_queue(), ^{
            [self preview:@"list"];
            [self toggleAll:nil];
            NSCAssert(!self->primary.enabled,@"select none");
            [self toggleAll:nil];
            for (Item *item in self->items) if (item.releaseGroup) {
                [self confirm:item];
                [self preview:@"confirm"];
                [self toggleAll:nil];
                NSCAssert(!self->confirming,@"back");
                break;
            }
            [NSApp terminate:nil];
        });
    }
#endif
}
#ifdef DEBUG
- (void)preview:(NSString *)name {
    [view displayIfNeeded];
    NSBitmapImageRep *image = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
    [view cacheDisplayInRect:view.bounds toBitmapImageRep:image];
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
    primary.bezelColor = NSColor.controlAccentColor;
    hint.stringValue = warnings ? [NSString stringWithFormat:@"Пропущено при проверке: %llu. Остановите сборки.\nФайлы удаляются без Корзины.",warnings] :
        @"Перед очисткой остановите сборки.\nФайлы удаляются без Корзины.";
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
    if (busy) return;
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
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0), ^{
        uint64_t skipped = 0;
        uint64_t bytes = scan_clean(result,mask,progress,&skipped);
        NSString *detail = skipped ?
            [NSString stringWithFormat:@"Пропущено объектов: %llu.\nОни изменились, недоступны или заняты.",skipped] :
            @"При следующей сборке кэши создадутся заново.";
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
