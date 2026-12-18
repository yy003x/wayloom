package main

import (
	"embed"

	"github.com/heiyeluren/mz-gui/framework/go/lifecycle/wailsapp"
	"github.com/wailsapp/wails/v3/pkg/application"
	"github.com/wailsapp/wails/v3/pkg/events"
)

//go:embed assets/tray/*.png
var trayIcons embed.FS

func bindTray(app *application.App, window *application.WebviewWindow, service *DesktopService) {
	controller := wailsapp.NewController(wailsapp.CloseToTray)
	reveal := func() { wailsapp.RevealWindow(window) }
	quit := func() {
		service.mu.Lock()
		busy := service.busy || service.dirty
		service.mu.Unlock()
		if busy {
			reveal()
			app.Event.Emit("wayloom:quit-pending")
			return
		}
		app.Quit()
	}
	window.RegisterHook(events.Common.WindowClosing, func(e *application.WindowEvent) {
		if service.quitting.Load() {
			return
		}
		controller.ApplyWindowClose(e.Cancel, func() { window.Hide() }, quit)
	})
	menu := application.NewMenu()
	service.statusItem = menu.Add("正在读取状态").SetEnabled(false)
	menu.Add("打开 Wayloom").OnClick(func(*application.Context) { reveal() })
	menu.AddSeparator()
	menu.Add("退出 Wayloom（强制停止所有任务）").OnClick(func(*application.Context) { go service.forceQuit(app.Quit) })
	tray := app.SystemTray.New().SetMenu(menu)
	service.tray = tray
	wireTray(app, tray, reveal)
	tray.OnRightClick(tray.ShowMenu)
	icon, _ := trayIcons.ReadFile("assets/tray/menu-bar-icon-retina.png")
	trayIcon(tray, icon)
}

func (s *DesktopService) updateTray(state string) {
	icon := "menu-bar-icon"
	label := "已停止"
	if state == "running" || state == "local_only" {
		label = "运行中"
	}
	if hasUpdate() {
		icon += "-update"
		label += " · 有更新"
	}
	if state == "unhealthy" || state == "cleanup_required" {
		icon = "menu-bar-icon-alert"
		label = "需要检查"
	}
	application.InvokeSync(func() {
		if s.trayState == label {
			return
		}
		s.trayState = label
		data, err := trayIcons.ReadFile("assets/tray/" + icon + "-retina.png")
		if err == nil {
			trayIcon(s.tray, data)
		}
		s.statusItem.SetLabel(label)
		s.tray.SetTooltip("Wayloom · " + label)
	})
}
