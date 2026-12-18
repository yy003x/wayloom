package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"github.com/wailsapp/wails/v3/pkg/application"
	"golang.org/x/sys/windows"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"sync"
	"syscall"
	"time"
)

func wireTray(_ *application.App, tray *application.SystemTray, reveal func()) {
	tray.OnDoubleClick(reveal)
}
func trayIcon(tray *application.SystemTray, data []byte) { tray.SetIcon(data) }
func hideConsole(cmd *exec.Cmd) {
	cmd.SysProcAttr = &syscall.SysProcAttr{HideWindow: true, CreationFlags: windows.CREATE_NO_WINDOW}
}

type sessionOwner struct {
	input   io.WriteCloser
	process *exec.Cmd
	once    sync.Once
	err     error
}

func (s *sessionOwner) Close() error {
	s.once.Do(func() { s.err = errors.Join(s.input.Close(), s.process.Wait()) })
	return s.err
}

func configureDesktopCommand(cmd *exec.Cmd) {
	hideConsole(cmd)
	cmd.Cancel = func() error {
		if cmd.Process == nil {
			return os.ErrProcessDone
		}
		ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
		defer cancel()
		system, err := windows.GetSystemDirectory()
		if err != nil {
			return errors.Join(err, cmd.Process.Kill())
		}
		kill := exec.CommandContext(ctx, filepath.Join(system, "taskkill.exe"), "/T", "/F", "/PID", strconv.Itoa(cmd.Process.Pid))
		hideConsole(kill)
		if kill.Run() != nil {
			return cmd.Process.Kill()
		}
		return nil
	}
}

func (s *DesktopService) stopForQuit() {
	owner, ok := s.owner.(*sessionOwner)
	if !ok {
		return
	}
	done := make(chan struct{})
	go func() {
		defer close(done)
		if err := owner.Close(); err != nil {
			application.Get().Logger.Error("关闭桌面会话失败", "error", err)
		}
	}()
	select {
	case <-done:
	case <-time.After(2 * time.Second):
		// 控制进程释放句柄后，虚拟机 Job 和通过标准输入持有的系统代理租约都会被回收。
		if err := owner.process.Process.Kill(); err != nil && !errors.Is(err, os.ErrProcessDone) {
			application.Get().Logger.Error("结束桌面会话失败", "error", err)
		}
	}
}

func startOwner(_ context.Context, cli string) (io.Closer, error) {
	cmd := exec.Command(filepath.Join(filepath.Dir(cli), "Wayloom.Platform.exe"), "--desktop-session")
	hideConsole(cmd)
	input, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	output, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	cmd.Stderr = os.Stderr
	if err = cmd.Start(); err != nil {
		return nil, err
	}
	owner := &sessionOwner{input: input, process: cmd}
	ready, err := bufio.NewReader(output).ReadString('\n')
	if err != nil || (ready != "READY\r\n" && ready != "READY\n") {
		owner.Close()
		return nil, errors.New("无法启动当前用户的 Wayloom 控制进程，请先退出已打开的旧托盘")
	}
	return owner, nil
}

func runHostCommand(dir string, args []string) (int, bool) {
	if len(args) == 0 || (args[0] != "--check" && args[0] != "--check-corplink") {
		return 0, false
	}
	cmd := exec.Command(filepath.Join(dir, "Wayloom.Platform.exe"), args...)
	hideConsole(cmd)
	cmd.Stdin, cmd.Stdout, cmd.Stderr = os.Stdin, os.Stdout, os.Stderr
	if err := cmd.Run(); err != nil {
		return 1, true
	}
	return 0, true
}
func startupError(err error) {
	message, _ := windows.UTF16PtrFromString("无法启动 Wayloom。请确认已安装 Microsoft Edge WebView2 运行时，并保留免安装包内的辅助程序。\n" + err.Error())
	title, _ := windows.UTF16PtrFromString("Wayloom")
	windows.MessageBox(0, message, title, windows.MB_ICONERROR)
}
func updateState(_ string, _ bool) (json.RawMessage, error) {
	return json.RawMessage(`{"supported":false,"message":"退出 Wayloom 后，用新版 ZIP 替换程序目录"}`), nil
}
func updateActivity(_ bool) error { return nil }
func hasUpdate() bool             { return false }
