#import <Foundation/Foundation.h>
#import <ServiceManagement/ServiceManagement.h>
#include "services_darwin.h"

// 注册必须由所属 App 发起，两种桌面宿主共用这个入口。
int WayloomServiceRegistration(const char *action) {
    @autoreleasepool {
        BOOL remove = strcmp(action, "unregister") == 0;
        int failures = 0;
        if (!remove && strcmp(action, "register") != 0) return 2;
        for (NSString *name in @[@"io.wayloom.manager.plist", @"io.wayloom.tun.plist"]) {
            SMAppService *service = [SMAppService daemonServiceWithPlistName:name];
            SMAppServiceStatus status = service.status;
            if (remove && (status == SMAppServiceStatusNotRegistered || status == SMAppServiceStatusNotFound)) continue;
            if (!remove && status == SMAppServiceStatusEnabled) continue;
            NSError *error = nil;
            if (remove) {
                [service unregisterAndReturnError:&error];
                // 授权中断后可能只注册了一项。每项独立核对，失败也继续处理另一项。
                status = service.status;
                if (status == SMAppServiceStatusNotRegistered || status == SMAppServiceStatusNotFound) continue;
            } else {
                if (status != SMAppServiceStatusRequiresApproval) {
                    [service registerAndReturnError:&error];
                }
                if (service.status == SMAppServiceStatusEnabled) continue;
                if (service.status == SMAppServiceStatusRequiresApproval) {
                    [SMAppService openSystemSettingsLoginItems];
                    fprintf(stderr, "请在「登录项 → 后台 App 活动」中允许 Wayloom，再重试。\n");
                    return 1;
                }
            }
            fprintf(stderr, "%s: %s (status %ld)\n", name.UTF8String,
                    error.localizedDescription.UTF8String ?: "服务注册状态异常", (long)service.status);
            if (!remove) return 1;
            failures++;
        }
        return failures ? 1 : 0;
    }
}
