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
    MemoryCard *card=[[MemoryCard alloc] initWithFrame:NSMakeRect(x,y,178,98)];
    [view addSubview:card];
    field(card,NSMakeRect(13,11,156,19),title,13,NSFontWeightMedium).textColor=NSColor.secondaryLabelColor;
    NSTextField *value=field(card,NSMakeRect(12,31,156,34),@"Нет данных",23,NSFontWeightSemibold);
    [value setAccessibilityLabel:title];
    field(card,NSMakeRect(13,69,156,19),description,11,NSFontWeightRegular).textColor=NSColor.secondaryLabelColor;
    return value;
}

@interface MemoryPane : MemoryView {
    uint64_t total;
    NSTextField *level, *advice, *ram, *available, *compressed, *swap, *updated;
    NSImageView *dot;
    NSTimer *timer;
    NSDateFormatter *formatter;
}
- (void)syncVisibility;
- (void)readOnce;
@end

@implementation MemoryPane
- (instancetype)initWithFrame:(NSRect)frame {
    self=[super initWithFrame:frame];
    if (!self) return nil;
    NSView *view=self;
    CGFloat gap = (frame.size.height-403)/4;
    CGFloat top = 122+gap;
    CGFloat bottom = top+106+gap;
    field(view,NSMakeRect(21,12,280,19),@"Нагрузка на память",13,NSFontWeightMedium).textColor=NSColor.secondaryLabelColor;
    dot=[NSImageView imageViewWithImage:[NSImage imageWithSystemSymbolName:@"circle.fill" accessibilityDescription:nil]];
    dot.frame=NSMakeRect(20,41,19,19);
    [view addSubview:dot];
    level=field(view,NSMakeRect(45,32,341,36),@"Нет данных",26,NSFontWeightSemibold);
    advice=field(view,NSMakeRect(21,72,362,49),@"",13,NSFontWeightRegular);
    ram=metric(view,18,top,@"Всего ОЗУ",@"Физическая память");
    available=metric(view,208,top,@"Свободно в ОЗУ",@"Без файлового кэша");
    compressed=metric(view,18,bottom,@"Сжато в ОЗУ",@"Занято компрессором");
    swap=metric(view,208,bottom,@"Подкачка",@"Использовано на диске");
    updated=field(view,NSMakeRect(16,bottom+103+gap,372,18),@"",11,NSFontWeightRegular);
    updated.textColor=NSColor.secondaryLabelColor;
    updated.alignment=NSTextAlignmentCenter;
    formatter=[NSDateFormatter new];
    formatter.locale=[NSLocale localeWithLocaleIdentifier:@"ru_RU"];
    formatter.dateFormat=@"HH:mm:ss";
    NSButton *monitor=[NSButton buttonWithTitle:@"Открыть «Мониторинг системы»" target:self action:@selector(openActivity:)];
    monitor.controlSize=NSControlSizeLarge;
    monitor.bezelColor=NSColor.controlAccentColor;
    monitor.frame=NSMakeRect(12,frame.size.height-53,380,42);
    [view addSubview:monitor];
    total=ram_total();
    ram.stringValue=amount(total);
    return self;
}
- (void)openActivity:(id)sender {
    NSURL *url=[NSWorkspace.sharedWorkspace URLForApplicationWithBundleIdentifier:@"com.apple.ActivityMonitor"];
    if (!url || ![NSWorkspace.sharedWorkspace openURL:url]) NSBeep();
}
- (void)viewWillMoveToWindow:(NSWindow *)window {
    [self stop];
    [NSNotificationCenter.defaultCenter removeObserver:self name:NSWindowDidChangeOcclusionStateNotification object:nil];
    [super viewWillMoveToWindow:window];
}
- (void)viewDidMoveToWindow {
    [super viewDidMoveToWindow];
    if (!self.window) return;
    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(visibilityChanged:)
        name:NSWindowDidChangeOcclusionStateNotification object:self.window];
    [self syncVisibility];
}
- (void)visibilityChanged:(NSNotification *)note { [self syncVisibility]; }
- (BOOL)canPoll {
    return self.window.visible && (self.window.occlusionState & NSWindowOcclusionStateVisible);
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
    [self readOnce];
}
- (void)readOnce {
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
@end

NSView *memory_pane(NSRect frame) { return [[MemoryPane alloc] initWithFrame:frame]; }
void refresh_memory(NSView *pane) { [(MemoryPane *)pane readOnce]; }
