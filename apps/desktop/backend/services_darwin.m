#import <Foundation/Foundation.h>
#import <ServiceManagement/ServiceManagement.h>
#import <dispatch/dispatch.h>
#include "services_darwin.h"

static BOOL unregistered(SMAppServiceStatus status) {
    return status == SMAppServiceStatusNotRegistered || status == SMAppServiceStatusNotFound;
}

// 此入口运行在独立命令进程，完成回调由系统投递到全局队列。
// status 可能先于旧进程退出变为 NotRegistered，只有回调成功后才允许重新注册。
static BOOL unregisterService(SMAppService *service, NSString *name) {
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block BOOL succeeded = NO;
    [service unregisterWithCompletionHandler:^(NSError *error) {
        succeeded = error == nil;
        if (error) fprintf(stderr, "%s: %s\n", name.UTF8String, error.localizedDescription.UTF8String);
        dispatch_semaphore_signal(done);
    }];
    long timeout = dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC));
#if !__has_feature(objc_arc)
    dispatch_release(done);
#endif
    if (timeout) {
        fprintf(stderr, "%s: 等待后台服务注销超时\n", name.UTF8String);
        return NO;
    }
    return succeeded;
}

static BOOL approvalError(NSError *error) {
    if ([error.domain isEqualToString:NSPOSIXErrorDomain] && error.code == EPERM) return YES;
    if (@available(macOS 15.0, *)) {
        return [error.domain isEqualToString:SMAppServiceErrorDomain] &&
               (error.code == kSMErrorLaunchDeniedByUser || error.code == kSMErrorAuthorizationFailure);
    }
    return NO;
}

// 注册必须由所属 App 发起，两种桌面宿主共用这个入口。
int WayloomServiceRegistration(const char *action) {
    @autoreleasepool {
        BOOL remove = strcmp(action, "unregister") == 0;
        BOOL both = strcmp(action, "refresh-both") == 0;
        BOOL manager = both || strcmp(action, "refresh-manager") == 0;
        BOOL tun = both || strcmp(action, "refresh-tun") == 0;
        int failures = 0;
        if (!remove && !manager && !tun && strcmp(action, "register") != 0) return 2;
        for (NSString *name in @[@"io.wayloom.manager.plist", @"io.wayloom.tun.plist"]) {
            SMAppService *service = [SMAppService daemonServiceWithPlistName:name];
            SMAppServiceStatus status = service.status;
            BOOL refresh = [name isEqualToString:@"io.wayloom.manager.plist"] ? manager : tun;
            NSError *error = nil;
            if ((remove && !unregistered(status)) || (refresh && status == SMAppServiceStatusEnabled)) {
                if (!unregisterService(service, name)) {
                    if (!remove) return 1;
                    failures++;
                    continue;
                }
                // 授权中断后可能只注册了一项。每项独立核对，失败也继续处理另一项。
                service = [SMAppService daemonServiceWithPlistName:name];
                status = service.status;
                if (!unregistered(status)) {
                    fprintf(stderr, "%s: 后台服务未能注销 (status %ld)\n", name.UTF8String, (long)status);
                    if (!remove) return 1;
                    failures++;
                    continue;
                }
            }
            if (remove || status == SMAppServiceStatusEnabled) continue;
            if (status != SMAppServiceStatusRequiresApproval) {
                [service registerAndReturnError:&error];
                status = service.status;
            }
            if (status == SMAppServiceStatusEnabled) continue;
            if (status == SMAppServiceStatusRequiresApproval || approvalError(error)) {
                [SMAppService openSystemSettingsLoginItems];
                fprintf(stderr, "请在「登录项 → 后台 App 活动」中允许 Wayloom，再重试。\n");
                return 1;
            }
            fprintf(stderr, "%s: %s (status %ld)\n", name.UTF8String,
                    error.localizedDescription.UTF8String ?: "服务注册状态异常", (long)service.status);
            return 1;
        }
        return failures ? 1 : 0;
    }
}
