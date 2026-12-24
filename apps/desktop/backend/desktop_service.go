package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/wailsapp/wails/v3/pkg/application"
)

type DesktopService struct {
	backendClient
	mu          sync.Mutex
	rulesToken  string
	owner       io.Closer
	tray        *application.SystemTray
	statusItem  *application.MenuItem
	trayState   string
	dirty       bool
	busy        bool
	closingTun  bool
	tunRevision uint64
	quitting    atomic.Bool
	cancelAll   context.CancelFunc
	operation   *desktopOperation
}

func (s *DesktopService) CopyText(value string) error {
	if !application.Get().Clipboard.SetText(value) {
		return errors.New("无法写入系统剪贴板")
	}
	return nil
}

func (s *DesktopService) GetProfile(ctx context.Context) (json.RawMessage, error) {
	return s.run(ctx, "profile", nil)
}

type ProfileSnapshot struct {
	Stamp   string          `json:"stamp"`
	Profile json.RawMessage `json:"profile,omitempty"`
}

// 仅检查三份配置的文件信息。内容解析、合并和修订号仍由 Rust 负责。
func profileStamp(dir string) (string, error) {
	var stamp strings.Builder
	for _, name := range []string{"profile.json", "system-rules.json", "corplink-rules.json"} {
		info, err := os.Stat(filepath.Join(dir, name))
		if errors.Is(err, os.ErrNotExist) {
			stamp.WriteString("-/")
			continue
		}
		if err != nil {
			return "", err
		}
		fmt.Fprintf(&stamp, "%d-%d/", info.Size(), info.ModTime().UnixNano())
	}
	return stamp.String(), nil
}

func (s *DesktopService) ReadProfile(ctx context.Context, previous string) (ProfileSnapshot, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return ProfileSnapshot{}, err
	}
	// 使用读取前的标记，读取过程中发生的修改在下一轮仍会被发现。
	stamp, err := profileStamp(filepath.Join(home, ".wayloom", "config"))
	if err != nil || stamp == previous {
		return ProfileSnapshot{Stamp: stamp}, err
	}
	data, err := s.GetProfile(ctx)
	return ProfileSnapshot{Stamp: stamp, Profile: data}, err
}

func (s *DesktopService) ServiceStartup(ctx context.Context, _ application.ServiceOptions) error {
	owner, err := startOwner(ctx, s.cli)
	if err != nil {
		return err
	}
	s.owner = owner
	go s.monitorStatus(ctx)
	return nil
}

// WebView 隐藏时计时器可能暂停，托盘由宿主持续读取同一份运行状态。
func (s *DesktopService) monitorStatus(ctx context.Context) {
	ticker := time.NewTicker(10 * time.Second)
	defer ticker.Stop()
	refresh := time.NewTicker(time.Minute)
	defer refresh.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-refresh.C:
			application.Get().Event.Emit("wayloom:subscription-tick")
		case <-ticker.C:
			if _, err := updateState("state", false); err != nil {
				application.Get().Logger.Error("读取更新状态失败", "error", err)
			}
			data, state, err := s.pollStatus(ctx)
			if ctx.Err() != nil {
				return
			}
			if data == nil && err == nil {
				continue
			}
			s.updateTray(state)
			if err != nil {
				application.Get().Event.Emit("wayloom:status-error", err.Error())
			} else {
				application.Get().Event.Emit("wayloom:status", data)
			}
		}
	}
}

func (s *DesktopService) tunTransition() (uint64, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.tunRevision, s.closingTun || (s.operation != nil && s.operation.changesProxy)
}

func (s *DesktopService) pollStatus(ctx context.Context) (json.RawMessage, string, error) {
	baseline, changing := s.tunTransition()
	if changing {
		return nil, "", nil
	}
	poll, cancel := context.WithTimeout(ctx, 8*time.Second)
	defer cancel()
	data, state, err := s.readStatus(poll, "poll-status")
	if revision, _ := s.tunTransition(); revision != baseline {
		return nil, "", nil
	}
	if errors.Is(err, context.DeadlineExceeded) {
		err = errors.New("读取代理运行状态超时，将自动重试")
	} else if err != nil {
		err = fmt.Errorf("读取代理运行状态失败：%w", err)
	}
	return data, state, err
}

func (s *DesktopService) readStatus(ctx context.Context, action string) (json.RawMessage, string, error) {
	data, err := s.run(ctx, action, nil)
	if err != nil {
		return nil, "unhealthy", err
	}
	return decodeStatus(data, action)
}

func decodeStatus(data json.RawMessage, action string) (json.RawMessage, string, error) {
	var status *struct{ State string }
	if err := json.Unmarshal(data, &status); err != nil {
		return nil, "unhealthy", err
	}
	// 其他进程持有配置锁时保留上次状态，不更新托盘或发送失败事件。
	if status == nil && action == "poll-status" {
		return nil, "", nil
	}
	if status == nil || status.State == "" {
		return nil, "unhealthy", errors.New("缺少代理运行状态")
	}
	return data, status.State, nil
}

func (s *DesktopService) ServiceShutdown() error {
	if s.owner != nil && !s.quitting.Load() {
		return s.owner.Close()
	}
	return nil
}

func (s *DesktopService) Action(ctx context.Context, operation string, request json.RawMessage) (json.RawMessage, error) {
	// Rust 仅分发显式注册的桌面用例，名称不会参与命令行解析。
	switch operation {
	case "start", "restart", "helper-install", "corp-start", "corp-reconfigure":
		return s.runOperation(ctx, operation, request)
	case "set-tun":
		if string(request) == "true" {
			return s.runOperation(ctx, operation, request)
		}
	case "status":
		data, state, err := s.readStatus(ctx, "status")
		if ctx.Err() == nil {
			s.updateTray(state)
		}
		return data, err
	case "speed", "close-tun":
		if operation == "close-tun" {
			s.mu.Lock()
			if s.closingTun {
				s.mu.Unlock()
				return nil, errors.New("正在关闭 TUN")
			}
			s.closingTun = true
			s.tunRevision++
			s.mu.Unlock()
			defer func() {
				s.mu.Lock()
				s.closingTun = false
				s.mu.Unlock()
			}()
		}
		return s.stream(ctx, operation, request, func(data json.RawMessage) { application.Get().Event.Emit("wayloom:"+operation, data) })
	case "speed-stream", "close-tun-stream", "prepare-refresh", "fetch-subscription", "apply-import", "preview-import":
		return nil, errors.New("此操作使用专用桌面接口")
	}
	return s.run(ctx, operation, request)
}

func (s *DesktopService) Updates(action string, value bool) (json.RawMessage, error) {
	return updateState(action, value)
}

func (s *DesktopService) SetActivity(dirty, busy bool) error {
	s.mu.Lock()
	s.dirty, s.busy = dirty, busy
	s.mu.Unlock()
	return updateActivity(dirty || busy)
}

type ImportRequest struct {
	Data         string            `json:"data"`
	Mode         string            `json:"mode,omitempty"`
	Base         string            `json:"base,omitempty"`
	URL          string            `json:"url,omitempty"`
	SourceID     string            `json:"source_id,omitempty"`
	Refresh      bool              `json:"refresh,omitempty"`
	ConfirmEmpty bool              `json:"confirm_empty,omitempty"`
	Template     string            `json:"template,omitempty"`
	Credentials  map[string]string `json:"credentials,omitempty"`
}

func (s *DesktopService) FetchSubscription(ctx context.Context, url, sourceID string) (string, error) {
	source := map[string]string{"url": url}
	if sourceID != "" {
		source = map[string]string{"source_id": sourceID}
	}
	input, err := json.Marshal(source)
	if err != nil {
		return "", err
	}
	data, err := s.run(ctx, "fetch-subscription", input)
	return string(data), err
}

// 自动刷新只将结果送到页面，下载内容和节点凭据留在后端。
func (s *DesktopService) RefreshSubscription(ctx context.Context, sourceID string) (string, error) {
	source, err := json.Marshal(sourceID)
	if err != nil {
		return "", err
	}
	candidate, err := s.run(ctx, "prepare-refresh", source)
	if err != nil {
		return "", err
	}
	s.mu.Lock()
	dirty := s.dirty
	s.mu.Unlock()
	if dirty {
		return "", nil
	}
	return s.text(ctx, "apply-import", candidate)
}

func (s *DesktopService) PreviewImport(ctx context.Context, request ImportRequest) (json.RawMessage, error) {
	input, err := json.Marshal(request)
	if err != nil {
		return nil, err
	}
	return s.run(ctx, "preview-import", input)
}

func (s *DesktopService) ApplyImport(ctx context.Context, request ImportRequest) (string, error) {
	input, err := json.Marshal(request)
	if err != nil {
		return "", err
	}
	return s.text(ctx, "apply-import", input)
}
