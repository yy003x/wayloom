package main

/*
#cgo LDFLAGS: -framework Foundation -framework ServiceManagement
#include <stdlib.h>
#include "services_darwin.h"
*/
import "C"
import "unsafe"

func registerServices(action string) int {
	value := C.CString(action)
	defer C.free(unsafe.Pointer(value))
	return int(C.WayloomServiceRegistration(value))
}
