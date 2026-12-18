package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"time"
)

const corpRulesURL = "https://gitlab.xiaoluxue.cn/api/v4/projects/3848/packages/generic/wayloom-rules/stable/corplink-rules.json"

// 下载只产生预览，保存由用户确认后交给配置事务。
func (s *DesktopService) FetchCorpRules(ctx context.Context, viaCorp bool) (string, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, corpRulesURL, nil)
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
		return "", fmt.Errorf("下载 GitLab 内网规则失败：%w", err)
	}
	defer response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return "", fmt.Errorf("下载 GitLab 内网规则失败：HTTP %d", response.StatusCode)
	}
	const limit = 256 << 10
	data, err := io.ReadAll(io.LimitReader(response.Body, limit+1))
	if err != nil {
		return "", err
	}
	if len(data) > limit || !json.Valid(data) {
		return "", errors.New("内网规则文件过大或不是有效 JSON")
	}
	return string(data), nil
}
