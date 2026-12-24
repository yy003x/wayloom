package main

import (
	"context"
	"encoding/json"
	"os"
	"sync"
	"testing"
)

func TestRuleTokenIsTakenOnceAndCanBeCleared(t *testing.T) {
	const key = "WAYLOOM_RULES_TOKEN"
	t.Setenv(key, "session-only")
	var service DesktopService
	if err := service.takeRulesToken(); err != nil {
		t.Fatal(err)
	}
	if _, exists := os.LookupEnv(key); exists {
		t.Fatal("规则凭据仍可被子进程继承")
	}
	request, err := service.ruleRequest(context.Background(), "/releases")
	if err != nil || request.Header.Get("PRIVATE-TOKEN") != "session-only" {
		t.Fatal("宿主未接收启动令牌")
	}
	if err := service.SetRulesToken(""); err != nil {
		t.Fatal(err)
	}
	t.Setenv(key, "late-value")
	request, err = service.ruleRequest(context.Background(), "/releases")
	if err != nil || request.Header.Get("PRIVATE-TOKEN") != "" {
		t.Fatal("已清除的令牌被重新启用")
	}
}

func TestRuleVersionPaths(t *testing.T) {
	if !ruleVersion.MatchString("2026.12.23.1") {
		t.Fatal("规则版本未识别")
	}
	for _, v := range []string{"../main", "v1.0.3", "1.2.3.4?file=other", "https://other.test", "1.2.3.4/"} {
		if ruleVersion.MatchString(v) {
			t.Fatalf("版本可改写路径 %q", v)
		}
	}
}

// 显式提供测试 CLI 和只读访问凭据时，使用实际 GitLab Release 验证下载与签名。
func TestRuleRelease(t *testing.T) {
	cli := os.Getenv("WAYLOOM_RULES_TEST_CLI")
	if cli == "" {
		t.Skip("未指定独立测试 CLI")
	}
	ctx := context.Background()
	t.Setenv("HOME", t.TempDir())
	t.Setenv("USERPROFILE", os.Getenv("HOME"))
	service := DesktopService{backendClient: backendClient{cli: cli, lifetime: ctx, running: &sync.RWMutex{}}}
	if path := os.Getenv("WAYLOOM_RULES_TEST_TOKEN_FILE"); path != "" {
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if err = service.SetRulesToken(string(data)); err != nil {
			t.Fatal(err)
		}
	}
	version, err := service.LatestRules(ctx)
	if err != nil {
		t.Fatal(err)
	}
	data, err := service.FetchSystemRules(ctx, version)
	if err != nil {
		t.Fatal(err)
	}
	input, _ := json.Marshal(map[string]string{"bundle": data, "version": version})
	if _, err = service.run(ctx, "verify-rule-pack", input); err != nil {
		t.Fatal(err)
	}
	if _, err = service.FetchCorpRules(ctx, os.Getenv("WAYLOOM_RULES_TEST_CORP") == "1"); err != nil {
		t.Fatal(err)
	}
	t.Log("已验证系统与飞连规则", version)
}
