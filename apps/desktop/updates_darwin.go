package main

/*
#include <dlfcn.h>
#include <stdlib.h>
typedef char* (*update_func)(const char*,int);
static char *callUpdate(void *fn,const char *action, int value) { return ((update_func)fn)(action,value); }
*/
import "C"
import (
	"encoding/json"
	"errors"
	"github.com/wailsapp/wails/v3/pkg/application"
	"os"
	"path/filepath"
	"sync"
	"sync/atomic"
	"unsafe"
)

var updateLibrary struct {
	once sync.Once
	fn   unsafe.Pointer
	err  error
}
var availableUpdate atomic.Bool

func updateState(action string, value bool) (json.RawMessage, error) {
	if action != "state" && action != "check" && action != "automatic" && action != "activity" {
		return nil, errors.New("未知更新操作")
	}
	updateLibrary.once.Do(func() {
		exe, err := os.Executable()
		if err != nil {
			updateLibrary.err = err
			return
		}
		path := filepath.Join(filepath.Dir(exe), "..", "Frameworks", "libWayloomUpdates.dylib")
		if _, err := os.Stat(path); os.IsNotExist(err) {
			return
		}
		p := C.CString(path)
		defer C.free(unsafe.Pointer(p))
		handle := C.dlopen(p, C.RTLD_LOCAL|C.RTLD_NOW)
		if handle == nil {
			updateLibrary.err = errors.New("无法加载随包 Sparkle 更新组件")
			return
		}
		name := C.CString("wayloom_update")
		defer C.free(unsafe.Pointer(name))
		updateLibrary.fn = C.dlsym(handle, name)
		if updateLibrary.fn == nil {
			updateLibrary.err = errors.New("随包更新组件缺少入口")
		}
	})
	if updateLibrary.err != nil {
		return nil, updateLibrary.err
	}
	if updateLibrary.fn == nil {
		return json.RawMessage(`{"supported":false,"message":"开发包通过重新构建更新"}`), nil
	}
	name := C.CString(action)
	defer C.free(unsafe.Pointer(name))
	var flag C.int
	if value {
		flag = 1
	}
	return application.InvokeSyncWithResultAndError(func() (json.RawMessage, error) {
		result := C.callUpdate(updateLibrary.fn, name, flag)
		if result == nil {
			return nil, errors.New("更新组件未返回状态")
		}
		defer C.free(unsafe.Pointer(result))
		data := json.RawMessage(C.GoString(result))
		var state struct{ Available string }
		err := json.Unmarshal(data, &state)
		if err == nil {
			availableUpdate.Store(state.Available != "")
		}
		return data, err
	})
}
func updateActivity(value bool) error { _, err := updateState("activity", value); return err }
func hasUpdate() bool                 { return availableUpdate.Load() }
