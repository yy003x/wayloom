package main

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"regexp"
	"strings"
	"time"

	"github.com/wailsapp/wails/v3/pkg/application"
)

const rulesProject = "https://gitlab.xiaoluxue.cn/api/v4/projects/3893"
const packFile = "wayloom-rules.json"

var ruleVersion = regexp.MustCompile(`^[0-9]+(\.[0-9]+){3}$`)

func (s *DesktopService) OpenRulesRelease() error {
	return application.Get().Browser.OpenURL("https://gitlab.xiaoluxue.cn/yangyang/wayloom-rules/-/releases")
}

func (s *DesktopService) OpenCorpRules(ctx context.Context) error {
	data, err := s.run(ctx, "corp-rules-path", nil)
	if err != nil {
		return err
	}
	var path string
	if err := json.Unmarshal(data, &path); err != nil {
		return fmt.Errorf("读取内网规则文件路径失败：%w", err)
	}
	info, err := os.Stat(path)
	if err != nil {
		return fmt.Errorf("无法打开内网规则文件：%w", err)
	}
	if !info.Mode().IsRegular() {
		return fmt.Errorf("内网规则路径不是普通文件：%s", path)
	}
	return application.Get().Browser.OpenFile(path)
}

// 仅在宿主启动时接收一次。用户清除后，后续下载不再从环境恢复。
func (s *DesktopService) takeRulesToken() error {
	token, ok := os.LookupEnv("WAYLOOM_RULES_TOKEN")
	if !ok {
		return nil
	}
	if err := os.Unsetenv("WAYLOOM_RULES_TOKEN"); err != nil {
		return fmt.Errorf("无法移除规则下载环境凭据：%w", err)
	}
	return s.SetRulesToken(token)
}

func (s *DesktopService) SetRulesToken(token string) error {
	token = strings.TrimSpace(token)
	if strings.ContainsAny(token, "\r\n") {
		return fmt.Errorf("请检查 GitLab 令牌格式")
	}
	s.mu.Lock()
	s.rulesToken = token
	s.mu.Unlock()
	return nil
}

func (s *DesktopService) rulesClient(viaCorp bool) *http.Client {
	transport := http.DefaultTransport.(*http.Transport).Clone()
	if viaCorp {
		transport.Proxy = http.ProxyURL(&url.URL{Scheme: "socks5", Host: "127.0.0.1:1080"})
	}
	return &http.Client{Transport: transport, Timeout: 30 * time.Second,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
}

func (s *DesktopService) ruleRequest(ctx context.Context, path string) (*http.Request, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rulesProject+path, nil)
	if err != nil {
		return nil, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.rulesToken != "" {
		req.Header.Set("PRIVATE-TOKEN", s.rulesToken)
	}
	return req, nil
}

func (s *DesktopService) ruleFile(ctx context.Context, path string, limit int64, viaCorp bool) (string, error) {
	fetch := func(corp bool) (string, error) {
		client := s.rulesClient(corp)
		defer client.CloseIdleConnections()
		req, err := s.ruleRequest(ctx, path)
		if err != nil {
			return "", err
		}
		res, err := client.Do(req)
		if err != nil {
			return "", err
		}
		defer res.Body.Close()
		if res.StatusCode == 401 || res.StatusCode == 403 || res.StatusCode == 404 {
			return "", fmt.Errorf("GitLab 返回 HTTP %d，请检查只读令牌与项目访问权限，或从发布页下载后导入", res.StatusCode)
		}
		if res.StatusCode != http.StatusOK {
			return "", fmt.Errorf("下载规则失败 HTTP %d", res.StatusCode)
		}
		data, err := io.ReadAll(io.LimitReader(res.Body, limit+1))
		if err != nil {
			return "", err
		}
		if int64(len(data)) > limit || !json.Valid(data) {
			return "", fmt.Errorf("GitLab 规则文件过大或 JSON 无效")
		}
		return string(data), nil
	}
	data, err := fetch(viaCorp)
	if err == nil || viaCorp || ctx.Err() != nil {
		return data, err
	}
	var corp struct{ State string }
	if result, e := s.run(ctx, "corp-status", nil); e == nil && json.Unmarshal(result, &corp) == nil && corp.State == "ready" {
		return fetch(true)
	}
	return "", err
}

func (s *DesktopService) latestRules(ctx context.Context, viaCorp bool) (string, error) {
	raw, err := s.ruleFile(ctx, "/releases?per_page=1", 512<<10, viaCorp)
	if err != nil {
		return "", err
	}
	var releases []struct {
		Tag string `json:"tag_name"`
	}
	if err = json.Unmarshal([]byte(raw), &releases); err != nil {
		return "", err
	}
	if len(releases) != 1 {
		return "", fmt.Errorf("尚未发布规则")
	}
	version := strings.TrimPrefix(releases[0].Tag, "v")
	if !ruleVersion.MatchString(version) {
		return "", fmt.Errorf("GitLab 规则版本格式错误")
	}
	return version, nil
}
func (s *DesktopService) LatestRules(ctx context.Context) (string, error) {
	return s.latestRules(ctx, false)
}

// 仅拼接受限版本号，不使用发布页中可变的外部下载链接。
func packagePath(version string) string { return "/packages/generic/wayloom-rules/" + version + "/" }

func (s *DesktopService) FetchSystemRules(ctx context.Context, version string) (string, error) {
	if !ruleVersion.MatchString(version) {
		return "", fmt.Errorf("规则版本无效")
	}
	return s.ruleFile(ctx, packagePath(version)+packFile, 6<<20, false)
}

func (s *DesktopService) FetchCorpRules(ctx context.Context, viaCorp bool) (string, error) {
	version, err := s.latestRules(ctx, viaCorp)
	if err != nil {
		return "", err
	}
	path := packagePath(version)
	pack, err := s.ruleFile(ctx, path+packFile, 6<<20, viaCorp)
	if err != nil {
		return "", err
	}
	corp, err := s.ruleFile(ctx, path+"corplink-rules.json", 256<<10, viaCorp)
	if err != nil {
		return "", err
	}
	input, err := json.Marshal(map[string]string{"bundle": pack, "corporate": corp, "version": version})
	if err != nil {
		return "", err
	}
	if _, err = s.run(ctx, "verify-rule-pack", input); err != nil {
		return "", err
	}
	return corp, nil
}
