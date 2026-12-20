#import <Foundation/Foundation.h>
#import <SystemConfiguration/SystemConfiguration.h>
#include <unistd.h>

// 只发布不限定物理接口的默认解析器。更具体的公司域仍按最长后缀匹配，
// 内核绑定物理网卡的上游查询仍使用该网卡的 scoped DNS。
int wayloom_sync_tun_dns(SCDynamicStoreRef *session, const char *address) {
    @autoreleasepool {
        CFStringRef key = (CFStringRef)[NSString stringWithFormat:@"State:/Network/Service/io.wayloom.tun-%d/DNS", getpid()];
        if (*session == NULL) {
            *session = SCDynamicStoreCreate(NULL, CFSTR("Wayloom TUN"), NULL, NULL);
            if (*session == NULL) return SCError();
        }
        NSDictionary *dns = @{
            @"ServerAddresses": @[[NSString stringWithUTF8String:address]],
            @"SupplementalMatchDomains": @[@""],
            @"SupplementalMatchOrders": @[@100000],
            @"SupplementalMatchDomainsNoSearch": @YES,
        };
        CFPropertyListRef previous = SCDynamicStoreCopyValue(*session, key);
        if (previous != NULL) {
            BOOL matches = CFEqual(previous, (CFDictionaryRef)dns);
            CFRelease(previous);
            return matches ? kSCStatusOK : kSCStatusKeyExists;
        }
        // 会话结束（包括服务被杀）时由 configd 删除。换网不改写用户的 DHCP 或手工设置。
        return SCDynamicStoreAddTemporaryValue(*session, key, (CFDictionaryRef)dns)
            ? kSCStatusOK : SCError();
    }
}
