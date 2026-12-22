package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	"github.com/wailsapp/wails/v3/pkg/application"
)

type operationStatus struct {
	ID       string `json:"id"`
	Phase    string `json:"phase"`
	Seconds  int    `json:"seconds"`
	Stopping bool   `json:"stopping"`
}

type desktopOperation struct {
	dir          string
	status       operationStatus
	cancel       context.CancelFunc
	changesProxy bool
}

func (s *DesktopService) OperationStatus() operationStatus {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.operation == nil {
		return operationStatus{}
	}
	return s.operation.status
}

func (s *DesktopService) CancelOperation(id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	op := s.operation
	if op == nil || op.status.ID != id {
		return nil
	}
	if !op.status.Stopping {
		// Windows 会话与 CLI 分属不同进程，撤销凭据后排队中的请求也不能再启动。
		err := os.Remove(filepath.Join(op.dir, "active"))
		op.status.Stopping = true
		op.cancel()
		if err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	return nil
}

func userRunDir() (string, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return "", err
	}
	dir := filepath.Join(home, ".wayloom", "run")
	return dir, os.MkdirAll(dir, 0700)
}

func (s *DesktopService) runOperation(ctx context.Context, action string, input json.RawMessage) (json.RawMessage, error) {
	run, err := userRunDir()
	if err != nil {
		return nil, err
	}
	dir, err := os.MkdirTemp(run, "wayloom-action-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(dir)
	if err := os.WriteFile(filepath.Join(dir, "active"), nil, 0600); err != nil {
		return nil, err
	}
	ctx, cancel := context.WithCancel(context.WithValue(ctx, operationDirKey{}, dir))
	defer cancel()
	op := &desktopOperation{
		dir: dir, cancel: cancel,
		status:       operationStatus{ID: filepath.Base(dir), Phase: "正在准备操作"},
		changesProxy: !strings.HasPrefix(action, "corp-"),
	}
	s.mu.Lock()
	if s.operation != nil || s.quitting.Load() {
		s.mu.Unlock()
		return nil, errors.New("已有操作进行中或正在退出")
	}
	s.operation = op
	if op.changesProxy {
		// 使安装或切换开始前已经发出的轮询失效，即使它在操作结束后才返回。
		s.tunRevision++
	}
	s.mu.Unlock()
	finished := make(chan struct{})
	reported := make(chan struct{})
	go func() { defer close(reported); s.reportProgress(op, finished) }()
	defer func() {
		close(finished)
		<-reported
		s.mu.Lock()
		s.operation = nil
		s.mu.Unlock()
		application.Get().Event.Emit("wayloom:operation", operationStatus{ID: op.status.ID})
	}()
	data, err := s.run(ctx, action, input)
	if !s.OperationStatus().Stopping || s.quitting.Load() {
		if err != nil && action == "helper-install" {
			return nil, fmt.Errorf("安装 TUN 后台服务失败：%w", err)
		}
		return data, err
	}
	if action != "helper-install" {
		stop := "force-stop"
		if !op.changesProxy {
			stop = "corp-force-stop"
		}
		cleanup := s.lifetime
		if stop == "corp-force-stop" || runtime.GOOS == "windows" {
			var finish context.CancelFunc
			cleanup, finish = context.WithTimeout(cleanup, 30*time.Second)
			defer finish()
		}
		if _, err := s.run(cleanup, stop, nil); err != nil {
			return nil, fmt.Errorf("操作已中断，停止服务失败：%w", err)
		}
	}
	return nil, errors.New("操作已强制停止")
}

func (s *DesktopService) reportProgress(op *desktopOperation, finished <-chan struct{}) {
	started := time.Now()
	ticker := time.NewTicker(400 * time.Millisecond)
	defer ticker.Stop()
	var last operationStatus
	for {
		phase, err := os.ReadFile(filepath.Join(op.dir, "phase"))
		s.mu.Lock()
		if err == nil && len(phase) > 0 && len(phase) < 256 {
			op.status.Phase = strings.TrimSpace(string(phase))
		}
		op.status.Seconds = int(time.Since(started).Seconds())
		state := op.status
		s.mu.Unlock()
		if state != last {
			application.Get().Event.Emit("wayloom:operation", state)
			last = state
		}
		select {
		case <-finished:
			return
		case <-ticker.C:
		}
	}
}

func (s *DesktopService) forceQuit(quit func()) {
	if !s.quitting.CompareAndSwap(false, true) {
		return
	}
	// 即使 WebView 或框架的退出钩子无响应，宿主也有独立的退出期限。
	time.AfterFunc(5*time.Second, func() { os.Exit(0) })
	s.mu.Lock()
	op := s.operation
	s.mu.Unlock()
	if op != nil {
		if err := s.CancelOperation(op.status.ID); err != nil {
			application.Get().Logger.Error("中断操作失败", "error", err)
		}
	}
	s.cancelAll()
	// 清理应排在已启动命令的中断之后，也覆盖订阅刷新、测速等无进度栏的命令。
	drained := make(chan struct{})
	go func() { s.running.Lock(); s.running.Unlock(); close(drained) }()
	select {
	case <-drained:
	case <-time.After(time.Second):
	}
	s.stopForQuit()
	quit()
}
