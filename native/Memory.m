#import <AppKit/AppKit.h>

typedef struct {
    uint64_t freeBytes, compressed, swap;
    uint32_t level;
} LiveReading;
extern uint64_t ram_total(void);
extern LiveReading ram_read(uint64_t total);

static NSString *amount(uint64_t bytes) {
    if (bytes == UINT64_MAX) return @"Нет данных";
    if (bytes && bytes < 1048576) return @"< 1 МиБ";
    if (bytes < 1073741824) return [NSString stringWithFormat:@"%.0f МиБ",bytes/1048576.0];
    if (bytes % 1073741824 == 0) return [NSString stringWithFormat:@"%llu ГиБ",bytes/1073741824];
    return [[NSString stringWithFormat:@"%.2f ГиБ",bytes/1073741824.0] stringByReplacingOccurrencesOfString:@"." withString:@","];
}

@interface MemoryView : NSView
@end
@implementation MemoryView
- (BOOL)isFlipped { return YES; }
@end

@interface MemoryCard : MemoryView
@end
@implementation MemoryCard
- (void)drawRect:(NSRect)dirty {
    [NSColor.controlBackgroundColor setFill];
    [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:13 yRadius:13] fill];
}
@end

static NSTextField *field(NSView *parent,NSRect frame,NSString *text,CGFloat size,CGFloat weight) {
    NSTextField *f=[NSTextField labelWithString:text];
    f.font=[NSFont systemFontOfSize:size weight:weight];
    f.frame=frame;
    f.lineBreakMode=NSLineBreakByWordWrapping;
    [parent addSubview:f];
    return f;
}

static NSTextField *metric(NSView *view, CGFloat x, CGFloat y, NSString *title, NSString *description) {
    MemoryCard *card=[[MemoryCard alloc] initWithFrame:NSMakeRect(x,y,198,98)];
    [view addSubview:card];
    field(card,NSMakeRect(13,11,174,19),title,13,NSFontWeightMedium).textColor=NSColor.secondaryLabelColor;
    NSTextField *value=field(card,NSMakeRect(12,31,177,34),@"Нет данных",23,NSFontWeightSemibold);
    [value setAccessibilityLabel:title];
    field(card,NSMakeRect(13,69,178,19),description,11,NSFontWeightRegular).textColor=NSColor.secondaryLabelColor;
    return value;
}

@interface MemoryWindow : NSWindowController <NSWindowDelegate> {
    uint64_t total;
    NSTextField *level, *advice, *ram, *available, *compressed, *swap, *updated;
    NSImageView *dot;
    NSTimer *timer;
    NSDateFormatter *formatter;
    BOOL opened;
}
- (void)present;
@end

@implementation MemoryWindow
- (instancetype)init {
    NSWindow *w=[[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,448,430)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
        backing:NSBackingStoreBuffered defer:NO];
    self=[super initWithWindow:w];
    if (!self) return nil;
    w.title=@"Оперативная память";
    w.releasedWhenClosed=NO;
    w.delegate=self;
    [w center];
    MemoryView *view=[[MemoryView alloc] initWithFrame:NSMakeRect(0,0,448,430)];
    w.contentView=view;
    field(view,NSMakeRect(21,17,280,19),@"Нагрузка на память",13,NSFontWeightMedium).textColor=NSColor.secondaryLabelColor;
    dot=[NSImageView imageViewWithImage:[NSImage imageWithSystemSymbolName:@"circle.fill" accessibilityDescription:nil]];
    dot.frame=NSMakeRect(20,46,19,19);
    [view addSubview:dot];
    level=field(view,NSMakeRect(45,37,373,36),@"Нет данных",26,NSFontWeightSemibold);
    advice=field(view,NSMakeRect(21,79,406,42),@"",13,NSFontWeightRegular);
    ram=metric(view,20,129,@"Всего ОЗУ",@"Физическая память");
    available=metric(view,230,129,@"Свободно в ОЗУ",@"Без файлового кэша");
    compressed=metric(view,20,239,@"Сжато в ОЗУ",@"Занято компрессором");
    swap=metric(view,230,239,@"Подкачка",@"Использовано на диске");
    updated=field(view,NSMakeRect(20,351,409,18),@"",11,NSFontWeightRegular);
    updated.textColor=NSColor.secondaryLabelColor;
    updated.alignment=NSTextAlignmentCenter;
    formatter=[NSDateFormatter new];
    formatter.locale=[NSLocale localeWithLocaleIdentifier:@"ru_RU"];
    formatter.dateFormat=@"HH:mm:ss";
    NSButton *monitor=[NSButton buttonWithTitle:@"Открыть «Мониторинг системы»" target:self action:@selector(openActivity:)];
    monitor.controlSize=NSControlSizeLarge;
    monitor.frame=NSMakeRect(14,377,420,40);
    [view addSubview:monitor];
    return self;
}
- (void)openActivity:(id)sender {
    NSURL *url=[NSWorkspace.sharedWorkspace URLForApplicationWithBundleIdentifier:@"com.apple.ActivityMonitor"];
    if (!url || ![NSWorkspace.sharedWorkspace openURL:url]) NSBeep();
}
- (void)present {
    if (!opened) {
        opened=YES;
        total=ram_total();
        ram.stringValue=amount(total);
    }
    [NSApp activateIgnoringOtherApps:YES];
    if (self.window.miniaturized) [self.window deminiaturize:nil];
    [self.window makeKeyAndOrderFront:nil];
    [self syncVisibility];
}
- (BOOL)canPoll {
    return opened && self.window.visible && !self.window.miniaturized &&
        (self.window.occlusionState & NSWindowOcclusionStateVisible);
}
- (void)stop {
    [timer invalidate];
    timer=nil;
}
- (void)syncVisibility {
    if (![self canPoll]) { [self stop]; return; }
    [self sample:nil];
    if (!timer) {
        timer=[NSTimer scheduledTimerWithTimeInterval:5 target:self selector:@selector(sample:) userInfo:nil repeats:YES];
    }
}
- (void)sample:(NSTimer *)sender {
    if (![self canPoll]) { [self stop]; return; }
    LiveReading reading=ram_read(total);
    available.stringValue=amount(reading.freeBytes);
    compressed.stringValue=amount(reading.compressed);
    swap.stringValue=amount(reading.swap);
    switch (reading.level) {
        case 1:
            level.stringValue=@"Нормальная";
            dot.contentTintColor=NSColor.systemGreenColor;
            advice.stringValue=@"Памяти хватает. Сброс кэша сейчас не нужен.";
            break;
        case 2:
            level.stringValue=@"Повышенная";
            dot.contentTintColor=NSColor.systemOrangeColor;
            advice.stringValue=@"Сброс кэша может не помочь. Проверьте, какие процессы занимают больше всего памяти.";
            break;
        case 4:
            level.stringValue=@"Критическая";
            dot.contentTintColor=NSColor.systemRedColor;
            advice.stringValue=@"Сохраните работу. Сброс кэша может не помочь. Проверьте расход памяти приложениями.";
            break;
        default:
            level.stringValue=@"Нет данных";
            dot.contentTintColor=NSColor.secondaryLabelColor;
            advice.stringValue=@"macOS не сообщила уровень нагрузки. Объёма свободной памяти недостаточно для оценки.";
    }
    updated.stringValue=[NSString stringWithFormat:@"Обновлено в %@  ·  Интервал 5 секунд",[formatter stringFromDate:NSDate.date]];
}
- (void)windowDidChangeOcclusionState:(NSNotification *)n { [self syncVisibility]; }
- (void)windowDidBecomeKey:(NSNotification *)n { [self syncVisibility]; }
- (void)windowDidMiniaturize:(NSNotification *)n { [self stop]; }
- (void)windowDidDeminiaturize:(NSNotification *)n { [self syncVisibility]; }
- (void)windowWillClose:(NSNotification *)n { opened=NO; [self stop]; }
@end

void show_memory(void) {
    static MemoryWindow *window;
    if (!window) window=[MemoryWindow new];
    [window present];
}
