package main

import (
	"context"
	"errors"
	"fmt"
	"github.com/wailsapp/wails/v3/pkg/application"
	"github.com/wailsapp/wails/v3/pkg/events"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"sync"
	"syscall"
	"time"
)

func wireTray(app *application.App, tray *application.SystemTray, reveal func()) {
	tray.OnClick(reveal)
	app.Event.OnApplicationEvent(events.Mac.ApplicationShouldHandleReopen, func(*application.ApplicationEvent) { reveal() })
	menu := app.NewMenu()
	menu.AddRole(application.AppMenu)
	menu.AddRole(application.EditMenu)
	menu.AddRole(application.WindowMenu)
	app.Menu.Set(menu)
}

func trayIcon(tray *application.SystemTray, data []byte) { tray.SetTemplateIcon(data) }
func configureDesktopCommand(cmd *exec.Cmd) {
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Cancel = func() error {
		err := syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
		if err == syscall.ESRCH {
			return os.ErrProcessDone
		}
		return err
	}
}
func (s *DesktopService) stopForQuit() {
	// 网络释放由独立命令完成，窗口退出不应中断代理租约和路由的恢复。
	exe, err := os.Executable()
	if err == nil {
		cmd := exec.Command(exe, "--stop-for-quit")
		cmd.SysProcAttr = &syscall.SysProcAttr{Setsid: true}
		cmd.Stderr = os.Stderr
		if run, e := userRunDir(); e == nil {
			if log, e := os.OpenFile(filepath.Join(run, "quit.log"), os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0600); e == nil {
				defer log.Close()
				cmd.Stderr = log
			}
		}
		err = cmd.Start()
		if err == nil {
			done := make(chan error, 1)
			go func() { done <- cmd.Wait() }()
			select {
			case err = <-done:
			case <-time.After(2 * time.Second):
			}
		}
	}
	if err != nil {
		application.Get().Logger.Error("退出清理失败", "error", err)
	}
}

func startOwner(_ context.Context, _ string) (io.Closer, error) { return nil, nil }
func runHostCommand(dir string, args []string) (int, bool) {
	if len(args) == 2 && args[0] == "--background-services" {
		return registerServices(args[1]), true
	}
	if len(args) != 1 || args[0] != "--stop-for-quit" {
		return 0, false
	}
	ctx := context.Background()
	client := backendClient{cli: filepath.Join(dir, "..", "Helpers", "wayloom"), lifetime: ctx, running: new(sync.RWMutex)}
	stopped := make(chan error, 2)
	for _, action := range []string{"force-stop", "corp-force-stop"} {
		go func() {
			cleanup := ctx
			if action == "corp-force-stop" {
				var cancel context.CancelFunc
				cleanup, cancel = context.WithTimeout(ctx, 45*time.Second)
				defer cancel()
			}
			_, err := client.run(cleanup, action, nil)
			if err != nil {
				err = fmt.Errorf("%s: %w", action, err)
			}
			stopped <- err
		}()
	}
	if err := errors.Join(<-stopped, <-stopped); err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1, true
	}
	return 0, true
}
func startupError(_ error) {}
