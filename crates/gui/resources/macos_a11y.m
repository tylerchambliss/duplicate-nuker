#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>

void macos_announce_voiceover(const char *msg, bool high_priority) {
    if (!msg) return;
    @autoreleasepool {
        NSString *text = [NSString stringWithUTF8String:msg];
        if (!text || [text length] == 0) return;

        dispatch_async(dispatch_get_main_queue(), ^{
            id target = [NSApp mainWindow];
            if (!target) {
                target = NSApp;
            }
            NSInteger priority = high_priority
                ? NSAccessibilityPriorityHigh
                : NSAccessibilityPriorityMedium;

            NSDictionary *userInfo = @{
                NSAccessibilityAnnouncementKey: text,
                NSAccessibilityPriorityKey: @(priority)
            };
            NSAccessibilityPostNotificationWithUserInfo(
                target,
                NSAccessibilityAnnouncementRequestedNotification,
                userInfo
            );
        });
    }
}
