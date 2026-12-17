package main

/*
#include <dlfcn.h>
#include <stdlib.h>
extern void wayloomUpdateChanged(char *state);
typedef char* (*update_func)(const char*, int, void (*)(char*));
static char *callUpdate(void *fn, const char *action, int value) {
    return ((update_func)fn)(action, value, wayloomUpdateChanged);
}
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

func readUpdateState(raw *C.char) (json.RawMessage, error) {
	data := json.RawMessage(C.GoString(raw))
	var state struct{ Available string }
	if err := json.Unmarshal(data, &state); err != nil {
		return nil, err
	}
	availableUpdate.Store(state.Available != "")
	return data, nil
}

//export wayloomUpdateChanged
func wayloomUpdateChanged(raw *C.char) {
	data, err := readUpdateState(raw)
	if err != nil {
		application.Get().Logger.Error("读取更新通知失败", "error", err)
		return
	}
	application.Get().Event.Emit("wayloom:update", data)
}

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
		name := C.CString("wayloom_update_observed")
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
		return readUpdateState(result)
	})
}
func updateActivity(value bool) error { _, err := updateState("activity", value); return err }
func hasUpdate() bool                 { return availableUpdate.Load() }
