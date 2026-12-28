package main

import "golang.org/x/sys/windows"

func alive(pid int) bool {
	h, e := windows.OpenProcess(windows.SYNCHRONIZE, false, uint32(pid))
	if e != nil {
		return false
	}
	defer windows.CloseHandle(h)
	r, e := windows.WaitForSingleObject(h, 0)
	return e == nil && r == uint32(windows.WAIT_TIMEOUT)
}
