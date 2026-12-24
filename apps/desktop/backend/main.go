package main

import (
	"context"
	"embed"
	"fmt"
	"io/fs"
	"log"
	"os"
	"path/filepath"
	"runtime"
	"sync"

	"github.com/heiyeluren/mz-gui/framework/go/lifecycle/wailsapp"
	"github.com/wailsapp/wails/v3/pkg/application"
)

//go:embed all:frontend/dist
var assets embed.FS

func main() {
	// 在宿主命令、Windows 会话或 WebView 有机会创建子进程之前移除环境凭据。
	service := &DesktopService{}
	if err := service.takeRulesToken(); err != nil {
		log.Fatal(err)
	}
	exe, err := os.Executable()
	if err != nil {
		log.Fatal(err)
	}
	dir := filepath.Dir(exe)
	if code, handled := runHostCommand(dir, os.Args[1:]); handled {
		os.Exit(code)
	}
	cli := filepath.Join(dir, "..", "Helpers", "wayloom")
	var windows application.WindowsOptions
	if runtime.GOOS == "windows" {
		home, err := os.UserHomeDir()
		if err != nil {
			log.Fatal(err)
		}
		cli = filepath.Join(dir, "wayloom-cli.exe")
		// ServiceStartup 在 WebView 启动前等待会话取得用户互斥锁并完成 Runtime.Init。
		windows.WebviewUserDataPath = filepath.Join(home, ".wayloom", "run", "webview")
	}
	frontend, err := fs.Sub(assets, "frontend/dist")
	if err != nil {
		log.Fatal(err)
	}
	lifetime, cancel := context.WithCancel(context.Background())
	defer cancel()
	service.backendClient = backendClient{cli: cli, lifetime: lifetime, running: new(sync.RWMutex)}
	service.cancelAll = cancel
	var window *application.WebviewWindow
	app := application.New(application.Options{
		Name: "Wayloom", Assets: application.AssetOptions{Handler: application.BundledAssetFileServer(frontend)},
		Services: []application.Service{application.NewService(service)},
		SingleInstance: &application.SingleInstanceOptions{
			UniqueID: "io.localproxy.shared-desktop",
			OnSecondInstanceLaunch: func(application.SecondInstanceData) {
				if window != nil {
					wailsapp.RevealWindow(window)
				}
			},
		},
		ShouldQuit: func() bool {
			if service.quitting.Load() {
				return true
			}
			service.mu.Lock()
			protected := service.dirty || service.busy
			service.mu.Unlock()
			if protected && window != nil {
				wailsapp.RevealWindow(window)
				window.EmitEvent("wayloom:quit-pending")
				return false
			}
			return true
		},
		Windows: windows,
		Mac: application.MacOptions{
			ActivationPolicy: application.ActivationPolicyAccessory,
			ApplicationShouldTerminateAfterLastWindowClosed: false,
		},
	})
	if runtime.GOOS == "windows" && app.Env.Info().PlatformInfo["WebView2"] == "" {
		startupError(fmt.Errorf("未检测到 Microsoft Edge WebView2 Runtime"))
		os.Exit(1)
	}
	window = app.Window.NewWithOptions(application.WebviewWindowOptions{
		Name: "main", Title: "Wayloom · 织路", URL: "/", Width: 1080, Height: 648, MinWidth: 600, MinHeight: 440,
		Mac: application.MacWindow{TitleBar: application.MacTitleBarHiddenInset},
	})
	bindTray(app, window, service)
	if err := app.Run(); err != nil {
		startupError(err)
		log.Fatal(err)
	}
}
