package main

import (
	"context"
	"strings"
	"sync"
	"testing"
	"time"
)

func TestOnlyBusyPollMayOmitStatus(t *testing.T) {
	data, state, err := decodeStatus([]byte("null\n"), "poll-status")
	if err != nil || data != nil || state != "" {
		t.Fatalf("锁忙时不应发布状态或错误: %s %q %v", data, state, err)
	}
	for _, action := range []string{"poll-status", "status"} {
		data, state, err := decodeStatus([]byte(`{"state":"running","ready":true}`), action)
		if err != nil || state != "running" || data == nil {
			t.Fatalf("%s 未恢复状态: %s %q %v", action, data, state, err)
		}
		for _, input := range []string{"{", "{}", "null"} {
			if action == "poll-status" && input == "null" {
				continue
			}
			if _, state, err := decodeStatus([]byte(input), action); err == nil || state != "unhealthy" {
				t.Fatalf("%s 忽略了异常响应 %s", action, input)
			}
		}
	}
}

func TestStatusTimeoutIsReportedOnlyOutsideProxyChanges(t *testing.T) {
	ctx, cancel := context.WithDeadline(t.Context(), time.Time{})
	defer cancel()
	service := DesktopService{
		backendClient: backendClient{lifetime: t.Context(), running: new(sync.RWMutex)},
		operation:     &desktopOperation{changesProxy: true},
	}
	if data, state, err := service.pollStatus(ctx); data != nil || state != "" || err != nil {
		t.Fatalf("安装期间应暂停轮询: %s %q %v", data, state, err)
	}
	service.operation = nil
	_, state, err := service.pollStatus(ctx)
	if state != "unhealthy" || err == nil || !strings.Contains(err.Error(), "读取代理运行状态超时") {
		t.Fatalf("真实的状态查询超时未正确提示: %q %v", state, err)
	}
}
