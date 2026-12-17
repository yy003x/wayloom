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
	"syscall"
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
}

func (s *sessionOwner) Close() error {
	err := s.input.Close()
	return errors.Join(err, s.process.Wait())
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
	owner := &sessionOwner{input, cmd}
	ready, err := bufio.NewReader(output).ReadString('\n')
	if err != nil || (ready != "READY\r\n" && ready != "READY\n") {
		owner.Close()
		return nil, errors.New("无法启动当前用户的 Wayloom 控制进程，请先退出已打开的旧托盘")
	}
	return owner, nil
}

func runNativeCheck(dir string, args []string) (int, bool) {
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
