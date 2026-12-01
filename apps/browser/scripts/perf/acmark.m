#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <objc/runtime.h>

@interface CATransaction (ACMarkPrivate)
+ (void)addCommitHandler:(void (^)(void))block forPhase:(unsigned int)phase;
@end

static FILE *gOut;

static void MarkAt(NSString *key, double at, NSInteger window) {
  @synchronized([NSFileHandle class]) {
    fprintf(gOut, "{\"%s\":%.1f,\"window\":%ld}\n", key.UTF8String, at, (long)window);
    fflush(gOut);
  }
}

static void Mark(NSString *key, NSInteger window) {
  MarkAt(key, NSDate.date.timeIntervalSince1970 * 1000, window);
}

static NSMutableSet<NSNumber *> *gShownWindows;
static IMP gNextDrawable;

static id<CAMetalDrawable> MarkedNextDrawable(CAMetalLayer *layer, SEL selector) {
  id<CAMetalDrawable> drawable = ((id<CAMetalDrawable> (*)(CAMetalLayer *, SEL))gNextDrawable)(layer, selector);
  id delegate = layer.delegate;
  NSInteger window = [delegate isKindOfClass:NSView.class] ? ((NSView *)delegate).window.windowNumber : 0;
  if (!drawable || window <= 0) return drawable;
  NSNumber *key = @(window);
  @synchronized(gShownWindows) {
    if ([gShownWindows containsObject:key]) return drawable;
    [gShownWindows addObject:key];
  }
  Mark(@"content", window);
  [CATransaction addCommitHandler:^{ Mark(@"committed", window); } forPhase:2];
  return drawable;
}

#define TURN_CAPACITY 65536
static double gTurnStart[TURN_CAPACITY];
static float gTurnMs[TURN_CAPACITY];
static volatile long gTurns;
static double gTurnBegan;
static char gTurnsPath[2048];

static double NowMs(void) {
  return NSDate.date.timeIntervalSince1970 * 1000;
}

static void TurnObserved(CFRunLoopObserverRef observer, CFRunLoopActivity activity, void *info) {
  if (activity == kCFRunLoopAfterWaiting) {
    gTurnBegan = NowMs();
  } else if (activity == kCFRunLoopBeforeWaiting && gTurnBegan > 0) {
    const long n = gTurns;
    if (n < TURN_CAPACITY) {
      gTurnStart[n] = gTurnBegan;
      gTurnMs[n] = (float)(NowMs() - gTurnBegan);
      gTurns = n + 1;
    }
    gTurnBegan = 0;
  }
}

static void DumpTurns(void) {
  FILE *out = fopen(gTurnsPath, "w");
  if (!out) return;
  const long n = gTurns;
  for (long i = 0; i < n; i++) fprintf(out, "%.1f %.3f\n", gTurnStart[i], gTurnMs[i]);
  fclose(out);
}

static void RecordTurns(const char *dir) {
  snprintf(gTurnsPath, sizeof gTurnsPath, "%s/bench-turns.txt", dir);
  CFRunLoopObserverRef observer = CFRunLoopObserverCreate(NULL, kCFRunLoopAfterWaiting | kCFRunLoopBeforeWaiting, true, 0, TurnObserved, NULL);
  CFRunLoopAddObserver(CFRunLoopGetMain(), observer, kCFRunLoopCommonModes);
  signal(SIGUSR1, SIG_IGN);
  dispatch_source_t dump = dispatch_source_create(DISPATCH_SOURCE_TYPE_SIGNAL, SIGUSR1, 0, dispatch_get_global_queue(QOS_CLASS_UTILITY, 0));
  dispatch_source_set_event_handler(dump, ^{ DumpTurns(); });
  dispatch_resume(dump);
  static dispatch_source_t kept;
  kept = dump;
}

static void MarkMetalFrames(void) {
  gShownWindows = [NSMutableSet set];
  Method method = class_getInstanceMethod(CAMetalLayer.class, @selector(nextDrawable));
  if (method) gNextDrawable = method_setImplementation(method, (IMP)MarkedNextDrawable);
}

__attribute__((constructor)) static void Start(void) {
  const char *dir = getenv("ARDIA_DATA_DIR");
  if (!dir) return;
  if (![NSBundle.mainBundle.bundlePath hasSuffix:@".app"] || [NSBundle.mainBundle.bundlePath containsString:@"Helper"]) return;
  gOut = fopen([NSString stringWithFormat:@"%s/bench-marks.jsonl", dir].UTF8String, "a");
  if (!gOut) return;
  if (getenv("AC_MARK_METAL")) MarkMetalFrames();
  if (getenv("AC_BENCH_TURNS")) RecordTurns(dir);
  if (getenv("AC_BENCH_KEYLOG")) {
    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *event) {
      double now = NSDate.date.timeIntervalSince1970 * 1000;
      fprintf(gOut, "{\"keydown\":%.1f,\"made\":%.1f,\"window\":%ld,\"char\":%d}\n", now,
              now - (NSProcessInfo.processInfo.systemUptime - event.timestamp) * 1000, (long)event.windowNumber, event.characters.length ? (int)[event.characters characterAtIndex:0] : 0);
      fflush(gOut);
      return event;
    }];
  }
  [NSNotificationCenter.defaultCenter addObserverForName:@"RCTContentDidAppearNotification" object:nil queue:nil
                                              usingBlock:^(NSNotification *note) {
    NSInteger window = [note.object isKindOfClass:NSView.class] ? ((NSView *)note.object).window.windowNumber : 0;
    Mark(@"content", window);
    [CATransaction addCommitHandler:^{ Mark(@"committed", window); } forPhase:2];
  }];
}
