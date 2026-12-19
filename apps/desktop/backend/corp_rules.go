package main

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"time"

	"github.com/wailsapp/wails/v3/pkg/application"
)

const rulesPackageURL = "https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom-rules/stable/"
const systemRulesFile = "system-rules.json"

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

// 下载只产生预览，保存由用户确认后交给配置事务。
func (s *DesktopService) FetchCorpRules(ctx context.Context, viaCorp bool) (string, error) {
	return fetchGitLabRules(ctx, "corplink-rules.json", "内网规则", viaCorp)
}

func (s *DesktopService) FetchSystemRules(ctx context.Context) (string, error) {
	data, err := fetchGitLabRules(ctx, systemRulesFile, "系统规则", false)
	if err != nil {
		// 部分网络只有飞连隧道能访问 GitLab。已有隧道就绪时才用它重试下载。
		var corp struct{ State string }
		status, statusErr := s.run(ctx, "corp-status", nil)
		if statusErr != nil || json.Unmarshal(status, &corp) != nil || corp.State != "ready" {
			return "", err
		}
		data, err = fetchGitLabRules(ctx, systemRulesFile, "系统规则", true)
		if err != nil {
			return "", err
		}
	}
	return data, nil
}

func fetchGitLabRules(ctx context.Context, file, label string, viaCorp bool) (string, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, rulesPackageURL+file, nil)
	if err != nil {
		return "", err
	}
	transport := http.DefaultTransport.(*http.Transport).Clone()
	defer transport.CloseIdleConnections()
	if viaCorp {
		transport.Proxy = http.ProxyURL(&url.URL{Scheme: "socks5", Host: "127.0.0.1:1080"})
	}
	client := http.Client{
		Transport: transport, Timeout: 15 * time.Second,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
	response, err := client.Do(req)
	if err != nil {
		return "", fmt.Errorf("下载 GitLab %s失败：%w", label, err)
	}
	defer response.Body.Close()
	// 规则包可以独立于客户端发布。远端尚无新文件名时，沿用同一 stable 包的旧文件。
	if response.StatusCode == http.StatusNotFound && file == systemRulesFile {
		return fetchGitLabRules(ctx, "system_rules.json", label, viaCorp)
	}
	if response.StatusCode != http.StatusOK {
		return "", fmt.Errorf("下载 GitLab %s失败：HTTP %d", label, response.StatusCode)
	}
	const limit = 256 << 10
	data, err := io.ReadAll(io.LimitReader(response.Body, limit+1))
	if err != nil {
		return "", err
	}
	if len(data) > limit || !json.Valid(data) {
		return "", fmt.Errorf("%s文件过大或不是有效 JSON", label)
	}
	return string(data), nil
}
