package main

import (
	"context"
	"github.com/wailsapp/wails/v3/pkg/application"
	"github.com/wailsapp/wails/v3/pkg/events"
	"io"
	"os/exec"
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

func trayIcon(tray *application.SystemTray, data []byte)        { tray.SetTemplateIcon(data) }
func hideConsole(_ *exec.Cmd)                                   {}
func startOwner(_ context.Context, _ string) (io.Closer, error) { return nil, nil }
func runNativeCheck(_ string, _ []string) (int, bool)           { return 0, false }
func startupError(_ error)                                      {}
