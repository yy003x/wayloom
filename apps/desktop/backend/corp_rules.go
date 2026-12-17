package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"time"
)

var corpRulesTag = regexp.MustCompile(`^internal-rules-v[0-9]+\.[0-9]+\.[0-9]+$`)

// 使用固定项目和文件路径，令牌不会随重定向传给其他站点。
func (s *DesktopService) ImportCorpRules(ctx context.Context, tag, token string, viaCorp bool) (string, error) {
	if len(tag) > 80 || !corpRulesTag.MatchString(tag) {
		return "", errors.New("规则标签格式应为 internal-rules-v1.0.0")
	}
	const raw = "https://gitlab.xiaoluxue.cn/api/v4/projects/3848/repository/files/corplink-routes.json/raw"
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, raw+"?ref="+url.QueryEscape("refs/tags/"+tag), nil)
	if err != nil {
		return "", err
	}
	if token = strings.TrimSpace(token); token != "" {
		req.Header.Set("PRIVATE-TOKEN", token)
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
		return "", fmt.Errorf("GitLab 返回 HTTP %d，请检查规则标签和令牌的仓库读取权限", response.StatusCode)
	}
	const limit = 256 << 10
	data, err := io.ReadAll(io.LimitReader(response.Body, limit+1))
	if err != nil {
		return "", err
	}
	if len(data) > limit || !json.Valid(data) {
		return "", errors.New("内网规则文件过大或不是有效 JSON")
	}
	edit, err := json.Marshal(map[string]any{"import_corp_rules": map[string]any{"tag": tag, "rules": json.RawMessage(data)}})
	if err != nil {
		return "", err
	}
	out, err := s.run(ctx, "edit", edit)
	if err != nil {
		return "", err
	}
	var message string
	if err := json.Unmarshal(out, &message); err != nil {
		return "", err
	}
	return "已导入 " + tag + "。" + message, nil
}
