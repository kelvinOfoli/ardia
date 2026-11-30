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
