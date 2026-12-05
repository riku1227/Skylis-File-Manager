// Native macOS volume notifications, capability lookup, and safe eject adapter.
// Compile with ARC. Capability queries and eject run only on background worker
// threads; NSWorkspace notifications forward mount/unmount/rename events to a
// non-blocking Rust callback.
#import <AppKit/AppKit.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

typedef void (*SkylisVolumeCallback)(int32_t kind, const char *path, const char *new_path);

static void write_error(char *message, size_t capacity, NSString *text) {
    if (message == NULL || capacity == 0) {
        return;
    }
    message[0] = '\0';
    const char *utf8 = text.UTF8String;
    if (utf8 != NULL) {
        snprintf(message, capacity, "%s", utf8);
    }
}

static const char *url_fs_path(id value) {
    if (![value isKindOfClass:[NSURL class]]) {
        return NULL;
    }
    NSURL *url = (NSURL *)value;
    return url.isFileURL ? url.fileSystemRepresentation : NULL;
}

@interface SkylisVolumeObserver : NSObject
@property(nonatomic) SkylisVolumeCallback callback;
@end

@implementation SkylisVolumeObserver

- (void)didMount:(NSNotification *)notification {
    @autoreleasepool {
        @try {
            if (self.callback == NULL) return;
            id url = notification.userInfo[NSWorkspaceVolumeURLKey];
            self.callback(1, url_fs_path(url), NULL);
        } @catch (NSException *exception) {
            (void)exception;
        }
    }
}

- (void)didUnmount:(NSNotification *)notification {
    @autoreleasepool {
        @try {
            if (self.callback == NULL) return;
            id url = notification.userInfo[NSWorkspaceVolumeURLKey];
            self.callback(2, url_fs_path(url), NULL);
        } @catch (NSException *exception) {
            (void)exception;
        }
    }
}

- (void)didRename:(NSNotification *)notification {
    @autoreleasepool {
        @try {
            if (self.callback == NULL) return;
            id oldUrl = notification.userInfo[NSWorkspaceVolumeOldURLKey];
            id newUrl = notification.userInfo[NSWorkspaceVolumeURLKey];
            self.callback(3, url_fs_path(oldUrl), url_fs_path(newUrl));
        } @catch (NSException *exception) {
            (void)exception;
        }
    }
}

@end

static SkylisVolumeObserver *sharedVolumeObserver = nil;

void skylis_macos_start_volume_observer(SkylisVolumeCallback callback) {
    if (callback == NULL) {
        return;
    }
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        @autoreleasepool {
            SkylisVolumeObserver *observer = [[SkylisVolumeObserver alloc] init];
            observer.callback = callback;
            sharedVolumeObserver = observer;
            NSNotificationCenter *center = [[NSWorkspace sharedWorkspace] notificationCenter];
            [center addObserver:observer
                       selector:@selector(didMount:)
                           name:NSWorkspaceDidMountNotification
                         object:nil];
            [center addObserver:observer
                       selector:@selector(didUnmount:)
                           name:NSWorkspaceDidUnmountNotification
                         object:nil];
            [center addObserver:observer
                       selector:@selector(didRename:)
                           name:NSWorkspaceDidRenameVolumeNotification
                         object:nil];
        }
    });
}

static int8_t tri_bool(NSNumber *value) {
    if (value == nil) return -1;
    return value.boolValue ? 1 : 0;
}

// Query NSURL volume capabilities for a local non-root volume on a worker thread.
// Outputs: -1 unknown, 0 false, 1 true.
bool skylis_macos_volume_capabilities(
    const char *path,
    int8_t *is_internal,
    int8_t *is_removable,
    int8_t *is_ejectable
) {
    if (is_internal) *is_internal = -1;
    if (is_removable) *is_removable = -1;
    if (is_ejectable) *is_ejectable = -1;
    if (path == NULL || path[0] != '/') {
        return false;
    }
    @autoreleasepool {
        @try {
            NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path
                                                        isDirectory:YES
                                                      relativeToURL:nil];
            if (url == nil) {
                return false;
            }
            NSArray<NSURLResourceKey> *keys = @[
                NSURLVolumeIsInternalKey,
                NSURLVolumeIsRemovableKey,
                NSURLVolumeIsEjectableKey,
            ];
            NSError *error = nil;
            NSDictionary<NSURLResourceKey, id> *values =
                [url resourceValuesForKeys:keys error:&error];
            if (values == nil) {
                return false;
            }
            if (is_internal) *is_internal = tri_bool(values[NSURLVolumeIsInternalKey]);
            if (is_removable) *is_removable = tri_bool(values[NSURLVolumeIsRemovableKey]);
            if (is_ejectable) *is_ejectable = tri_bool(values[NSURLVolumeIsEjectableKey]);
            return true;
        } @catch (NSException *exception) {
            (void)exception;
            return false;
        }
    }
}

bool skylis_macos_eject_volume(const char *path, char *message, size_t capacity) {
    if (message != NULL && capacity > 0) {
        message[0] = '\0';
    }
    if (path == NULL || path[0] != '/') {
        write_error(message, capacity, @"無効なボリュームパスです");
        return false;
    }
    @autoreleasepool {
        @try {
            NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path
                                                        isDirectory:YES
                                                      relativeToURL:nil];
            if (url == nil) {
                write_error(message, capacity, @"ボリュームURLを作成できませんでした");
                return false;
            }
            NSError *error = nil;
            if ([[NSWorkspace sharedWorkspace] unmountAndEjectDeviceAtURL:url error:&error]) {
                return true;
            }
            write_error(
                message,
                capacity,
                error.localizedDescription ?: @"ボリュームを取り出せませんでした"
            );
            return false;
        } @catch (NSException *exception) {
            write_error(message, capacity, exception.reason ?: exception.name);
            return false;
        }
    }
}
