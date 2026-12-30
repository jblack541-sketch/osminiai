#!/usr/bin/env python3
"""Windows interactive desktop E2E verification (#22 & #32).

Usage:
  python scripts/test-windows-desktop-interactive.py <osminiai.exe> <OSminiAI-Desktop.exe> <out_dir>

Verifies on a real Windows interactive desktop session:
  (#22) Launches OSminiAI-Desktop.exe (--features desktop-gui), verifies the real
        WebView2 window opens, exercises:
        - desktop_agent_chat_send: navigates to Agents, types and clicks #bot-submit
          via Windows UI Automation + Win32 SendInput, confirms the chat message
          round-trips to the local OSminiAI server & mock LLM, and saves
          windows-desktop-send.png.
        - desktop_send_click_22: creates a real workspace file, navigates to
          Workspace files via UIA + SendInput, opens the file, clicks the real
          'Save / send' (#share-current-file) control -> 'Send…' -> configures/confirms
          the Team chat destination in #share-send-dialog -> clicks 'Confirm & Send'
          via UIA + SendInput (NOT raw HTTP), verifies POST /api/share/send was
          triggered by the UI click, succeeded (HTTP 200 / 'sent'), the Team
          destination received the exact file payload (API + disk + share_receipts),
          and the UI displays confirmation, saving windows-desktop-file-send.png.
  (#32) Verifies the Windows system tray icon (Shell_NotifyIconW / Shell_NotifyIconGetRect,
        tray left-click Mini visibility toggle, tray right-click popup menu items,
        and WM_COMMAND tray menu actions) AND exercises OSminiAI's Windows desktop
        control (approval gating, desktop_windows discovery/focus on a non-elevated
        Notepad window, desktop_click, desktop_type, desktop_key, desktop_screenshot)
        saving windows-desktop-control.png and windows-desktop-interactive-report.json.

Reports honestly in the JSON report if any Win32/WebView2/tray step is limited
by the runner's session privileges or desktop environment.
"""

import base64
import ctypes
import ctypes.wintypes as wt
from contextlib import ExitStack
import http.server
import json
import os
import platform
import re
import secrets
import shutil
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import zlib
from pathlib import Path

IS_WINDOWS = sys.platform == "win32"

# Win32 constants
WM_APP = 0x8000
TRAY_MSG = WM_APP + 1
WM_COMMAND = 0x0111
WM_CANCELMODE = 0x001F
WM_LBUTTONUP = 0x0202
WM_RBUTTONUP = 0x0205
WM_GETTEXT = 0x000D
WM_GETTEXTLENGTH = 0x000E
MN_GETHMENU = 0x01E1

# OSminiAI tray menu IDs from src/companion/windows.rs
MENU_OPEN = 1001
MENU_BUBBLE = 1002
MENU_MINI = 1003
MENU_TALKING = 1011
MENU_AGENTS = 1020

SW_MINIMIZE = 6
SW_RESTORE = 9

INPUT_MOUSE = 0
INPUT_KEYBOARD = 1
MOUSEEVENTF_LEFTDOWN = 0x0002
MOUSEEVENTF_LEFTUP = 0x0004
KEYEVENTF_KEYUP = 0x0002
KEYEVENTF_UNICODE = 0x0004
VK_RETURN = 0x0D
VK_ESCAPE = 0x1B

SM_CXSCREEN = 0
SM_CYSCREEN = 1
SRCCOPY = 0x00CC0020
CAPTUREBLT = 0x40000000
BI_RGB = 0
DIB_RGB_COLORS = 0

PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
TOKEN_QUERY = 0x0008
TOKEN_ELEVATION_CLASS = 20
TOKEN_INTEGRITY_LEVEL_CLASS = 25
SE_GROUP_INTEGRITY = 0x00000020
DISABLE_MAX_PRIVILEGE = 0x1
DESKTOP_READOBJECTS = 0x0001
UOI_NAME = 2


if IS_WINDOWS:
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
    shell32 = ctypes.WinDLL("shell32", use_last_error=True)
    advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)

    ULONG_PTR = ctypes.c_size_t

    class MOUSEINPUT(ctypes.Structure):
        _fields_ = [
            ("dx", wt.LONG),
            ("dy", wt.LONG),
            ("mouseData", wt.DWORD),
            ("dwFlags", wt.DWORD),
            ("time", wt.DWORD),
            ("dwExtraInfo", ULONG_PTR),
        ]

    class KEYBDINPUT(ctypes.Structure):
        _fields_ = [
            ("wVk", wt.WORD),
            ("wScan", wt.WORD),
            ("dwFlags", wt.DWORD),
            ("time", wt.DWORD),
            ("dwExtraInfo", ULONG_PTR),
        ]

    class HARDWAREINPUT(ctypes.Structure):
        _fields_ = [
            ("uMsg", wt.DWORD),
            ("wParamL", wt.WORD),
            ("wParamH", wt.WORD),
        ]

    class _INPUT_UNION(ctypes.Union):
        _fields_ = [
            ("mi", MOUSEINPUT),
            ("ki", KEYBDINPUT),
            ("hi", HARDWAREINPUT),
        ]

    class INPUT(ctypes.Structure):
        _fields_ = [("type", wt.DWORD), ("u", _INPUT_UNION)]

    class GUID(ctypes.Structure):
        _fields_ = [
            ("Data1", wt.DWORD),
            ("Data2", wt.WORD),
            ("Data3", wt.WORD),
            ("Data4", ctypes.c_ubyte * 8),
        ]

    class NOTIFYICONIDENTIFIER(ctypes.Structure):
        _fields_ = [
            ("cbSize", wt.DWORD),
            ("hWnd", wt.HWND),
            ("uID", wt.UINT),
            ("guidItem", GUID),
        ]

    class BITMAPINFOHEADER(ctypes.Structure):
        _fields_ = [
            ("biSize", wt.DWORD),
            ("biWidth", wt.LONG),
            ("biHeight", wt.LONG),
            ("biPlanes", wt.WORD),
            ("biBitCount", wt.WORD),
            ("biCompression", wt.DWORD),
            ("biSizeImage", wt.DWORD),
            ("biXPelsPerMeter", wt.LONG),
            ("biYPelsPerMeter", wt.LONG),
            ("biClrUsed", wt.DWORD),
            ("biClrImportant", wt.DWORD),
        ]

    class BITMAPINFO(ctypes.Structure):
        _fields_ = [
            ("bmiHeader", BITMAPINFOHEADER),
            ("bmiColors", wt.DWORD * 3),
        ]

    class SID_AND_ATTRIBUTES(ctypes.Structure):
        _fields_ = [("Sid", ctypes.c_void_p), ("Attributes", wt.DWORD)]

    class TOKEN_MANDATORY_LABEL(ctypes.Structure):
        _fields_ = [("Label", SID_AND_ATTRIBUTES)]

    class STARTUPINFOW(ctypes.Structure):
        _fields_ = [
            ("cb", wt.DWORD),
            ("lpReserved", wt.LPWSTR),
            ("lpDesktop", wt.LPWSTR),
            ("lpTitle", wt.LPWSTR),
            ("dwX", wt.DWORD),
            ("dwY", wt.DWORD),
            ("dwXSize", wt.DWORD),
            ("dwYSize", wt.DWORD),
            ("dwXCountChars", wt.DWORD),
            ("dwYCountChars", wt.DWORD),
            ("dwFillAttribute", wt.DWORD),
            ("dwFlags", wt.DWORD),
            ("wShowWindow", wt.WORD),
            ("cbReserved2", wt.WORD),
            ("lpReserved2", ctypes.POINTER(ctypes.c_byte)),
            ("hStdInput", wt.HANDLE),
            ("hStdOutput", wt.HANDLE),
            ("hStdError", wt.HANDLE),
        ]

    class PROCESS_INFORMATION(ctypes.Structure):
        _fields_ = [
            ("hProcess", wt.HANDLE),
            ("hThread", wt.HANDLE),
            ("dwProcessId", wt.DWORD),
            ("dwThreadId", wt.DWORD),
        ]

    user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
    user32.SetProcessDpiAwarenessContext.restype = wt.BOOL
    user32.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
    user32.FindWindowW.restype = wt.HWND
    user32.FindWindowExW.argtypes = [wt.HWND, wt.HWND, wt.LPCWSTR, wt.LPCWSTR]
    user32.FindWindowExW.restype = wt.HWND
    user32.IsWindowVisible.argtypes = [wt.HWND]
    user32.IsWindowVisible.restype = wt.BOOL
    user32.ShowWindow.argtypes = [wt.HWND, ctypes.c_int]
    user32.ShowWindow.restype = wt.BOOL
    user32.SetForegroundWindow.argtypes = [wt.HWND]
    user32.SetForegroundWindow.restype = wt.BOOL
    user32.GetForegroundWindow.argtypes = []
    user32.GetForegroundWindow.restype = wt.HWND
    user32.BringWindowToTop.argtypes = [wt.HWND]
    user32.BringWindowToTop.restype = wt.BOOL
    user32.MoveWindow.argtypes = [wt.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wt.BOOL]
    user32.MoveWindow.restype = wt.BOOL
    user32.GetWindowRect.argtypes = [wt.HWND, ctypes.POINTER(wt.RECT)]
    user32.GetWindowRect.restype = wt.BOOL
    user32.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
    user32.GetWindowThreadProcessId.restype = wt.DWORD
    user32.GetClassNameW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
    user32.GetClassNameW.restype = ctypes.c_int
    ENUM_WINDOWS_PROC = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)

    user32.GetWindowTextW.argtypes = [wt.HWND, wt.LPWSTR, ctypes.c_int]
    user32.GetWindowTextW.restype = ctypes.c_int
    user32.EnumWindows.argtypes = [ENUM_WINDOWS_PROC, wt.LPARAM]
    user32.EnumWindows.restype = wt.BOOL
    user32.EnumChildWindows.argtypes = [wt.HWND, ENUM_WINDOWS_PROC, wt.LPARAM]
    user32.EnumChildWindows.restype = wt.BOOL
    user32.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
    user32.PostMessageW.restype = wt.BOOL
    user32.SendMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
    user32.SendMessageW.restype = ctypes.c_ssize_t
    user32.SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
    user32.SetCursorPos.restype = wt.BOOL
    user32.SendInput.argtypes = [wt.UINT, ctypes.POINTER(INPUT), ctypes.c_int]
    user32.SendInput.restype = wt.UINT
    user32.GetMenuItemCount.argtypes = [wt.HMENU]
    user32.GetMenuItemCount.restype = ctypes.c_int
    user32.GetMenuStringW.argtypes = [wt.HMENU, wt.UINT, wt.LPWSTR, ctypes.c_int, wt.UINT]
    user32.GetMenuStringW.restype = ctypes.c_int
    user32.OpenInputDesktop.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    user32.OpenInputDesktop.restype = wt.HANDLE
    user32.GetThreadDesktop.argtypes = [wt.DWORD]
    user32.GetThreadDesktop.restype = wt.HANDLE
    user32.GetProcessWindowStation.argtypes = []
    user32.GetProcessWindowStation.restype = wt.HANDLE
    user32.SetUserObjectSecurity.argtypes = [wt.HANDLE, ctypes.POINTER(ctypes.c_uint32), ctypes.c_void_p]
    user32.SetUserObjectSecurity.restype = wt.BOOL
    user32.GetUserObjectInformationW.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD)]
    user32.GetUserObjectInformationW.restype = wt.BOOL
    user32.CloseDesktop.argtypes = [wt.HANDLE]
    user32.CloseDesktop.restype = wt.BOOL
    user32.GetDC.argtypes = [wt.HWND]
    user32.GetDC.restype = wt.HDC
    user32.ReleaseDC.argtypes = [wt.HWND, wt.HDC]
    user32.ReleaseDC.restype = ctypes.c_int
    user32.GetSystemMetrics.argtypes = [ctypes.c_int]
    user32.GetSystemMetrics.restype = ctypes.c_int

    gdi32.CreateCompatibleDC.argtypes = [wt.HDC]
    gdi32.CreateCompatibleDC.restype = wt.HDC
    gdi32.DeleteDC.argtypes = [wt.HDC]
    gdi32.DeleteDC.restype = wt.BOOL
    gdi32.CreateDIBSection.argtypes = [
        wt.HDC,
        ctypes.POINTER(BITMAPINFO),
        wt.UINT,
        ctypes.POINTER(ctypes.c_void_p),
        wt.HANDLE,
        wt.DWORD,
    ]
    gdi32.CreateDIBSection.restype = wt.HBITMAP
    gdi32.SelectObject.argtypes = [wt.HDC, wt.HGDIOBJ]
    gdi32.SelectObject.restype = wt.HGDIOBJ
    gdi32.DeleteObject.argtypes = [wt.HGDIOBJ]
    gdi32.DeleteObject.restype = wt.BOOL
    gdi32.BitBlt.argtypes = [
        wt.HDC, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
        wt.HDC, ctypes.c_int, ctypes.c_int, wt.DWORD,
    ]
    gdi32.BitBlt.restype = wt.BOOL
    gdi32.GdiFlush.argtypes = []
    gdi32.GdiFlush.restype = wt.BOOL

    shell32.Shell_NotifyIconGetRect.argtypes = [
        ctypes.POINTER(NOTIFYICONIDENTIFIER),
        ctypes.POINTER(wt.RECT),
    ]
    shell32.Shell_NotifyIconGetRect.restype = ctypes.c_long

    kernel32.OpenProcess.argtypes = [wt.DWORD, wt.BOOL, wt.DWORD]
    kernel32.OpenProcess.restype = wt.HANDLE
    kernel32.CloseHandle.argtypes = [wt.HANDLE]
    kernel32.CloseHandle.restype = wt.BOOL
    kernel32.GetCurrentProcess.argtypes = []
    kernel32.GetCurrentProcess.restype = wt.HANDLE
    kernel32.GetCurrentThreadId.argtypes = []
    kernel32.GetCurrentThreadId.restype = wt.DWORD
    kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    kernel32.LocalFree.restype = ctypes.c_void_p
    kernel32.TerminateProcess.argtypes = [wt.HANDLE, wt.UINT]
    kernel32.TerminateProcess.restype = wt.BOOL
    kernel32.WaitForSingleObject.argtypes = [wt.HANDLE, wt.DWORD]
    kernel32.WaitForSingleObject.restype = wt.DWORD

    advapi32.OpenProcessToken.argtypes = [wt.HANDLE, wt.DWORD, ctypes.POINTER(wt.HANDLE)]
    advapi32.OpenProcessToken.restype = wt.BOOL
    advapi32.GetTokenInformation.argtypes = [
        wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD),
    ]
    advapi32.GetTokenInformation.restype = wt.BOOL
    advapi32.SetTokenInformation.argtypes = [wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD]
    advapi32.SetTokenInformation.restype = wt.BOOL
    advapi32.ConvertStringSidToSidW.argtypes = [wt.LPCWSTR, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.ConvertStringSidToSidW.restype = wt.BOOL
    advapi32.CreateRestrictedToken.argtypes = [
        wt.HANDLE, wt.DWORD, wt.DWORD, ctypes.POINTER(SID_AND_ATTRIBUTES),
        wt.DWORD, ctypes.c_void_p, wt.DWORD, ctypes.c_void_p, ctypes.POINTER(wt.HANDLE),
    ]
    advapi32.CreateRestrictedToken.restype = wt.BOOL
    advapi32.GetLengthSid.argtypes = [ctypes.c_void_p]
    advapi32.GetLengthSid.restype = wt.DWORD
    advapi32.LogonUserW.argtypes = [wt.LPCWSTR, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.POINTER(wt.HANDLE)]
    advapi32.LogonUserW.restype = wt.BOOL
    advapi32.InitializeSecurityDescriptor.argtypes = [ctypes.c_void_p, wt.DWORD]
    advapi32.InitializeSecurityDescriptor.restype = wt.BOOL
    advapi32.SetSecurityDescriptorDacl.argtypes = [ctypes.c_void_p, wt.BOOL, ctypes.c_void_p, wt.BOOL]
    advapi32.SetSecurityDescriptorDacl.restype = wt.BOOL
    advapi32.GetSecurityInfo.argtypes = [wt.HANDLE, wt.DWORD, wt.DWORD, ctypes.c_void_p,
                                      ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p),
                                      ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.GetSecurityInfo.restype = wt.DWORD
    advapi32.SetSecurityInfo.argtypes = [wt.HANDLE, wt.DWORD, wt.DWORD, ctypes.c_void_p,
                                      ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p]
    advapi32.SetSecurityInfo.restype = wt.DWORD
    user32.OpenWindowStationW.argtypes = [wt.LPCWSTR, wt.BOOL, wt.DWORD]
    user32.OpenWindowStationW.restype = wt.HANDLE
    user32.CloseWindowStation.argtypes = [wt.HANDLE]
    user32.CloseWindowStation.restype = wt.BOOL
    user32.OpenDesktopW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.BOOL, wt.DWORD]
    user32.OpenDesktopW.restype = wt.HANDLE
    advapi32.CreateProcessAsUserW.argtypes = [
        wt.HANDLE, wt.LPCWSTR, wt.LPWSTR, ctypes.c_void_p, ctypes.c_void_p,
        wt.BOOL, wt.DWORD, ctypes.c_void_p, wt.LPCWSTR,
        ctypes.POINTER(STARTUPINFOW), ctypes.POINTER(PROCESS_INFORMATION),
    ]
    advapi32.CreateProcessAsUserW.restype = wt.BOOL
    advapi32.CreateProcessWithLogonW.argtypes = [
        wt.LPCWSTR, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD, wt.LPCWSTR, wt.LPWSTR,
        wt.DWORD, ctypes.c_void_p, wt.LPCWSTR,
        ctypes.POINTER(STARTUPINFOW), ctypes.POINTER(PROCESS_INFORMATION),
    ]
    advapi32.CreateProcessWithLogonW.restype = wt.BOOL


def encode_rgba_png(width: int, height: int, rgba: bytes) -> bytes:
    stride = width * 4
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        start = y * stride
        raw.extend(rgba[start : start + stride])

    def chunk(ctype: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(ctype + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=6)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def inspect_png(data: bytes) -> dict:
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("invalid PNG signature")
    pos = 8
    width = height = bit_depth = color_type = None
    idat_chunks: list[bytes] = []
    saw_iend = False
    while pos + 12 <= len(data):
        length = struct.unpack(">I", data[pos : pos + 4])[0]
        ctype = data[pos + 4 : pos + 8]
        cdata = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if ctype == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, _interlace = struct.unpack(
                ">IIBBBBB", cdata
            )
            if comp != 0 or filt != 0:
                raise ValueError(f"unexpected PNG compression/filter: {comp}/{filt}")
        elif ctype == b"IDAT":
            idat_chunks.append(cdata)
        elif ctype == b"IEND":
            saw_iend = True
            break
    if not saw_iend or not width or not height or not idat_chunks:
        raise ValueError("incomplete PNG")

    raw = zlib.decompress(b"".join(idat_chunks))
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}.get(color_type, 3)
    bpp = max(1, (bit_depth * channels + 7) // 8)
    stride = width * bpp
    expected_len = height * (1 + stride)
    unique_colors: set[bytes] = set()
    non_zero = 0

    if len(raw) == expected_len:
        prev = bytearray(stride)
        for y in range(height):
            row_start = y * (1 + stride)
            ftype = raw[row_start]
            scan = bytearray(raw[row_start + 1 : row_start + 1 + stride])
            if ftype == 1:
                for i in range(bpp, stride):
                    scan[i] = (scan[i] + scan[i - bpp]) & 0xFF
            elif ftype == 2:
                for i in range(stride):
                    scan[i] = (scan[i] + prev[i]) & 0xFF
            elif ftype == 3:
                for i in range(stride):
                    left = scan[i - bpp] if i >= bpp else 0
                    scan[i] = (scan[i] + ((left + prev[i]) >> 1)) & 0xFF
            elif ftype == 4:
                for i in range(stride):
                    a = scan[i - bpp] if i >= bpp else 0
                    b = prev[i]
                    c = prev[i - bpp] if i >= bpp else 0
                    p = a + b - c
                    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                    pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                    scan[i] = (scan[i] + pr) & 0xFF
            prev = scan
            if y % 8 == 0:
                for x in range(0, stride, bpp * 8):
                    px = bytes(scan[x : x + min(bpp, 3)])
                    unique_colors.add(px)
                    if any(px):
                        non_zero += 1
                    if len(unique_colors) >= 64:
                        break
    else:
        for i in range(0, len(raw), max(1, len(raw) // 1024)):
            sample = raw[i : i + 3]
            unique_colors.add(sample)
            if any(sample):
                non_zero += 1

    return {
        "valid_magic": True,
        "bytes": len(data),
        "width": width,
        "height": height,
        "unique_sampled_colors": len(unique_colors),
        "non_blank": len(unique_colors) >= 3 and non_zero > 0,
    }


def capture_screen_png(out_path: Path) -> dict:
    """Capture primary desktop screenshot via Win32 GDI BitBlt."""
    w = user32.GetSystemMetrics(SM_CXSCREEN)
    h = user32.GetSystemMetrics(SM_CYSCREEN)
    if w <= 0 or h <= 0:
        raise RuntimeError(f"invalid screen dimensions: {w}x{h}")
    screen_dc = user32.GetDC(None)
    if not screen_dc:
        raise RuntimeError("GetDC(NULL) failed")
    mem_dc = gdi32.CreateCompatibleDC(screen_dc)
    bmi = BITMAPINFO()
    bmi.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    bmi.bmiHeader.biWidth = w
    bmi.bmiHeader.biHeight = -h
    bmi.bmiHeader.biPlanes = 1
    bmi.bmiHeader.biBitCount = 32
    bmi.bmiHeader.biCompression = BI_RGB
    bits = ctypes.c_void_p()
    bmp = gdi32.CreateDIBSection(screen_dc, ctypes.byref(bmi), DIB_RGB_COLORS, ctypes.byref(bits), None, 0)
    if not bmp or not bits.value:
        gdi32.DeleteDC(mem_dc)
        user32.ReleaseDC(None, screen_dc)
        raise RuntimeError("CreateDIBSection failed")
    old = gdi32.SelectObject(mem_dc, bmp)
    ok = gdi32.BitBlt(mem_dc, 0, 0, w, h, screen_dc, 0, 0, SRCCOPY | CAPTUREBLT)
    gdi32.GdiFlush()
    buf = bytearray((ctypes.c_ubyte * (w * h * 4)).from_address(bits.value))
    gdi32.SelectObject(mem_dc, old)
    gdi32.DeleteObject(bmp)
    gdi32.DeleteDC(mem_dc)
    user32.ReleaseDC(None, screen_dc)
    if not ok:
        raise RuntimeError("BitBlt screen capture failed")
    # Convert BGRA -> RGBA with opaque alpha
    buf[0::4], buf[2::4] = buf[2::4], buf[0::4]
    buf[3::4] = bytes([255]) * (w * h)
    png_bytes = encode_rgba_png(w, h, bytes(buf))
    out_path.write_bytes(png_bytes)
    info = inspect_png(png_bytes)
    info["path"] = str(out_path)
    return info


def http_json(url: str, body: dict | None = None, timeout: float = 20.0) -> tuple[int, dict]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(url, data=data, headers=headers, method="POST" if data is not None else "GET")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return resp.status, json.loads(raw) if raw.strip() else {}
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = {"raw": raw}
        return err.code, parsed


def http_bytes(url: str, timeout: float = 20.0) -> tuple[int, bytes, dict]:
    req = urllib.request.Request(url, method="GET")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read(), dict(resp.headers.items())
    except urllib.error.HTTPError as err:
        return err.code, err.read(), dict(err.headers.items())


def get_desktop_name(hdesk: int) -> str | None:
    if not hdesk:
        return None
    buf = ctypes.create_unicode_buffer(128)
    needed = wt.DWORD(0)
    if user32.GetUserObjectInformationW(hdesk, UOI_NAME, buf, ctypes.sizeof(buf), ctypes.byref(needed)):
        return buf.value
    return None


def set_mini_visibility(desktop_url: str, mini_hwnd: int, visible: bool) -> None:
    code, response = http_json(desktop_url + "/api/companion", {"visible": visible})
    if code != 200:
        raise RuntimeError(f"Mini visibility update failed: {code} {response}")
    deadline = time.monotonic() + 8.0
    while time.monotonic() < deadline:
        _, state = http_json(desktop_url + "/api/companion")
        if state.get("visible") is visible and bool(user32.IsWindowVisible(mini_hwnd)) == visible:
            return
        time.sleep(0.1)
    raise RuntimeError(f"Mini did not become visible={visible}")


def is_process_elevated(pid: int | None = None) -> bool | None:
    hproc = None
    close_proc = False
    if pid is None:
        hproc = kernel32.GetCurrentProcess()
    else:
        hproc = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        close_proc = True
    if not hproc:
        return None
    htok = wt.HANDLE()
    try:
        if not advapi32.OpenProcessToken(hproc, TOKEN_QUERY, ctypes.byref(htok)):
            return None
        elev = wt.DWORD(0)
        needed = wt.DWORD(0)
        ok = advapi32.GetTokenInformation(
            htok, TOKEN_ELEVATION_CLASS, ctypes.byref(elev), ctypes.sizeof(elev), ctypes.byref(needed)
        )
        return bool(elev.value) if ok else None
    finally:
        if htok.value:
            kernel32.CloseHandle(htok)
        if close_proc and hproc:
            kernel32.CloseHandle(hproc)


def get_window_text(hwnd: int) -> str:
    buf = ctypes.create_unicode_buffer(512)
    user32.GetWindowTextW(hwnd, buf, 512)
    return buf.value


def get_class_name(hwnd: int) -> str:
    buf = ctypes.create_unicode_buffer(256)
    user32.GetClassNameW(hwnd, buf, 256)
    return buf.value


def get_window_rect(hwnd: int) -> list[int]:
    r = wt.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    return [int(r.left), int(r.top), int(r.right), int(r.bottom)]


def get_window_pid(hwnd: int) -> int:
    pid = wt.DWORD(0)
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    return int(pid.value)


def enum_top_windows(pid_filter: int | None = None) -> list[dict]:
    results: list[dict] = []

    def cb(hwnd: int, _lparam: int) -> bool:
        pid = get_window_pid(hwnd)
        if pid_filter is not None and pid != pid_filter:
            return True
        results.append(
            {
                "hwnd": int(hwnd),
                "pid": pid,
                "class": get_class_name(hwnd),
                "title": get_window_text(hwnd),
                "visible": bool(user32.IsWindowVisible(hwnd)),
                "bounds": get_window_rect(hwnd),
            }
        )
        return True

    user32.EnumWindows(ENUM_WINDOWS_PROC(cb), 0)
    return results


def enum_child_windows(parent_hwnd: int) -> list[dict]:
    results: list[dict] = []

    def cb(hwnd: int, _lparam: int) -> bool:
        results.append(
            {
                "hwnd": int(hwnd),
                "class": get_class_name(hwnd),
                "title": get_window_text(hwnd),
                "visible": bool(user32.IsWindowVisible(hwnd)),
                "bounds": get_window_rect(hwnd),
            }
        )
        return True

    user32.EnumChildWindows(parent_hwnd, ENUM_WINDOWS_PROC(cb), 0)
    return results


def send_mouse_click(x: int, y: int) -> None:
    user32.SetCursorPos(int(x), int(y))
    time.sleep(0.08)
    arr = (INPUT * 2)()
    arr[0].type = INPUT_MOUSE
    arr[0].u.mi.dwFlags = MOUSEEVENTF_LEFTDOWN
    arr[1].type = INPUT_MOUSE
    arr[1].u.mi.dwFlags = MOUSEEVENTF_LEFTUP
    if user32.SendInput(2, arr, ctypes.sizeof(INPUT)) != 2:
        raise RuntimeError(f"SendInput mouse click failed (Win32 error {ctypes.get_last_error()})")
    time.sleep(0.1)


def send_unicode_text(text: str) -> None:
    for ch in text:
        encoded = ch.encode("utf-16-le")
        units = struct.unpack(f"<{len(encoded) // 2}H", encoded)
        arr = (INPUT * (len(units) * 2))()
        idx = 0
        for u in units:
            arr[idx].type = INPUT_KEYBOARD
            arr[idx].u.ki.wScan = u
            arr[idx].u.ki.dwFlags = KEYEVENTF_UNICODE
            idx += 1
            arr[idx].type = INPUT_KEYBOARD
            arr[idx].u.ki.wScan = u
            arr[idx].u.ki.dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            idx += 1
        user32.SendInput(len(arr), arr, ctypes.sizeof(INPUT))
        time.sleep(0.015)


def send_vk(vk: int) -> None:
    arr = (INPUT * 2)()
    arr[0].type = INPUT_KEYBOARD
    arr[0].u.ki.wVk = vk
    arr[0].u.ki.dwFlags = 0
    arr[1].type = INPUT_KEYBOARD
    arr[1].u.ki.wVk = vk
    arr[1].u.ki.dwFlags = KEYEVENTF_KEYUP
    user32.SendInput(2, arr, ctypes.sizeof(INPUT))


def read_edit_text(hwnd: int) -> str:
    length = user32.SendMessageW(hwnd, WM_GETTEXTLENGTH, 0, 0)
    if length <= 0:
        return ""
    buf = ctypes.create_unicode_buffer(length + 2)
    user32.SendMessageW(hwnd, WM_GETTEXT, length + 1, ctypes.addressof(buf))
    return buf.value


def uia_find_element(
    hwnd: int,
    automation_id: str | None = None,
    name: str | None = None,
    control_type: str | None = None,
    invoke: bool = False,
    root_automation_id: str | None = None,
) -> dict:
    """Query Windows UI Automation inside a window (including Edge WebView2 DOM)."""
    ps_script = r"""
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class DpiHelper {
    [DllImport("user32.dll")]
    public static extern bool SetProcessDpiAwarenessContext(IntPtr value);
}
"@
[void][DpiHelper]::SetProcessDpiAwarenessContext([IntPtr](-4))

$Hwnd = [long]$env:UIA_HWND
$RootAutoId = $env:UIA_ROOT_AUTO_ID
$AutoId = $env:UIA_AUTO_ID
$Name = $env:UIA_NAME
$CtrlType = $env:UIA_CTRL_TYPE
$DoInvoke = [int]$env:UIA_INVOKE

$root = [System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]$Hwnd)
if ($null -eq $root) {
    @{ found = $false; error = "FromHandle returned null" } | ConvertTo-Json -Compress
    exit 0
}
$scope = $root
if ($RootAutoId) {
    $scopeCond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::AutomationIdProperty, $RootAutoId)
    $scope = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $scopeCond)
    if ($null -eq $scope) {
        @{ found = $false; error = "RootAutomationId not found: $RootAutoId" } | ConvertTo-Json -Compress
        exit 0
    }
}
$conds = New-Object System.Collections.ArrayList
if ($AutoId) {
    [void]$conds.Add((New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::AutomationIdProperty, $AutoId)))
}
if ($Name) {
    [void]$conds.Add((New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::NameProperty, $Name)))
}
if ($CtrlType) {
    $ct = [System.Windows.Automation.ControlType]::$CtrlType
    if ($null -ne $ct) {
        [void]$conds.Add((New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::ControlTypeProperty, $ct)))
    }
}
if ($conds.Count -eq 0) {
    $cond = [System.Windows.Automation.Condition]::TrueCondition
} elseif ($conds.Count -eq 1) {
    $cond = $conds[0]
} else {
    $cond = New-Object System.Windows.Automation.AndCondition($conds.ToArray([System.Windows.Automation.Condition]))
}
$el = $scope.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
if ($null -eq $el) {
    $all = $scope.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
    $sample = @()
    $limit = [Math]::Min(25, $all.Count)
    for ($i = 0; $i -lt $limit; $i++) {
        $c = $all.Item($i).Current
        $sample += "$($c.ControlType.ProgrammaticName)|id=$($c.AutomationId)|name=$($c.Name)"
    }
    @{ found = $false; total_descendants = $all.Count; sample = $sample } | ConvertTo-Json -Compress
    exit 0
}
$rect = $el.Current.BoundingRectangle
$invoked = $false
if ($DoInvoke -eq 1) {
    try {
        $pat = $el.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
        $pat.Invoke()
        $invoked = $true
    } catch {}
}
$hasRect = (-not $rect.IsEmpty) -and ($rect.Width -gt 0) -and ($rect.Height -gt 0) -and (-not [double]::IsInfinity($rect.X))
$selectedNames = @()
try {
    $selection = $el.GetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern)
    $selectedNames = @($selection.GetCurrentSelection() | ForEach-Object { $_.Current.Name })
} catch {}
$value = $null
try {
    $value = $el.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value
} catch {}
@{
    found = $true
    name = $el.Current.Name
    automation_id = $el.Current.AutomationId
    control_type = $el.Current.ControlType.ProgrammaticName
    enabled = $el.Current.IsEnabled
    offscreen = $el.Current.IsOffscreen
    has_rect = $hasRect
    rect = if ($hasRect) { @([int]$rect.Left, [int]$rect.Top, [int]$rect.Right, [int]$rect.Bottom) } else { @() }
    invoked = $invoked
    selected_names = $selectedNames
    value = $value
} | ConvertTo-Json -Compress
"""
    encoded_cmd = base64.b64encode(ps_script.encode("utf-16-le")).decode("ascii")
    ps_env = dict(os.environ)
    ps_env["UIA_HWND"] = str(hwnd)
    ps_env["UIA_ROOT_AUTO_ID"] = root_automation_id or ""
    ps_env["UIA_AUTO_ID"] = automation_id or ""
    ps_env["UIA_NAME"] = name or ""
    ps_env["UIA_CTRL_TYPE"] = control_type or ""
    ps_env["UIA_INVOKE"] = "1" if invoke else "0"
    p = subprocess.run(
        ["powershell.exe", "-NoProfile", "-Sta", "-EncodedCommand", encoded_cmd],
        env=ps_env,
        text=True,
        encoding="utf-8",
        errors="replace",
        capture_output=True,
        timeout=25,
    )
    out = p.stdout.strip()
    if not out:
        return {"found": False, "error": f"powershell rc={p.returncode}: {p.stderr.strip()}"}
    try:
        return json.loads(out.splitlines()[-1])
    except Exception as exc:
        return {"found": False, "error": f"json parse error {exc}: {out[:300]} | {p.stderr[:300]}"}


def uia_collect_texts(hwnd: int, root_automation_id: str | None = None) -> dict:
    """Collect visible accessible text names inside a window or container element."""
    ps_script = r"""
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$Hwnd = [long]$env:UIA_HWND
$RootAutoId = $env:UIA_ROOT_AUTO_ID

$root = [System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]$Hwnd)
if ($null -eq $root) {
    @{ found = $false; texts = @(); full_text = ""; error = "FromHandle returned null" } | ConvertTo-Json -Compress
    exit 0
}
$scope = $root
if ($RootAutoId) {
    $scopeCond = New-Object System.Windows.Automation.PropertyCondition([System.Windows.Automation.AutomationElement]::AutomationIdProperty, $RootAutoId)
    $scope = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $scopeCond)
    if ($null -eq $scope) {
        @{ found = $false; texts = @(); full_text = ""; error = "RootAutomationId not found: $RootAutoId" } | ConvertTo-Json -Compress
        exit 0
    }
}
$all = $scope.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
$texts = New-Object System.Collections.ArrayList
$limit = [Math]::Min(2000, $all.Count)
for ($i = 0; $i -lt $limit; $i++) {
    $n = $all.Item($i).Current.Name
    if ($n -and $n.Trim().Length -gt 0) {
        [void]$texts.Add($n.Trim())
    }
}
if ($texts.Count -gt 200) {
    $texts = New-Object System.Collections.ArrayList(,($texts.GetRange($texts.Count - 200, 200)))
}
@{
    found = $true
    count = $all.Count
    texts = @($texts)
    full_text = ($texts -join " | ")
} | ConvertTo-Json -Compress
"""
    encoded_cmd = base64.b64encode(ps_script.encode("utf-16-le")).decode("ascii")
    ps_env = dict(os.environ)
    ps_env["UIA_HWND"] = str(hwnd)
    ps_env["UIA_ROOT_AUTO_ID"] = root_automation_id or ""
    p = subprocess.run(
        ["powershell.exe", "-NoProfile", "-Sta", "-EncodedCommand", encoded_cmd],
        env=ps_env,
        text=True,
        encoding="utf-8",
        errors="replace",
        capture_output=True,
        timeout=25,
    )
    out = p.stdout.strip()
    if not out:
        return {"found": False, "texts": [], "full_text": "", "error": f"powershell rc={p.returncode}: {p.stderr.strip()}"}
    try:
        parsed = json.loads(out.splitlines()[-1])
        raw_texts = parsed.get("texts")
        if isinstance(raw_texts, str):
            parsed["texts"] = [raw_texts]
        elif raw_texts is None:
            parsed["texts"] = []
        return parsed
    except Exception as exc:
        return {"found": False, "texts": [], "full_text": "", "error": f"json parse error {exc}: {out[:300]} | {p.stderr[:300]}"}


def wait_uia_element(
    hwnd: int,
    automation_id: str | None = None,
    name: str | None = None,
    control_type: str | None = None,
    timeout: float = 12.0,
    require_enabled: bool = False,
    root_automation_id: str | None = None,
) -> dict:
    deadline = time.time() + timeout
    last: dict = {"found": False}
    while time.time() < deadline:
        last = uia_find_element(
            hwnd,
            automation_id=automation_id,
            name=name,
            control_type=control_type,
            root_automation_id=root_automation_id,
        )
        if (
            last.get("found")
            and last.get("has_rect")
            and not last.get("offscreen")
            and (not require_enabled or last.get("enabled"))
        ):
            return last
        time.sleep(0.5)
    return last


def token_is_elevated(token: wt.HANDLE) -> bool:
    elevation = wt.DWORD()
    needed = wt.DWORD()
    if not advapi32.GetTokenInformation(
        token, TOKEN_ELEVATION_CLASS, ctypes.byref(elevation), ctypes.sizeof(elevation), ctypes.byref(needed)
    ):
        raise ctypes.WinError(ctypes.get_last_error())
    return bool(elevation.value)


def grant_desktop_access(resources: ExitStack) -> None:
    """Allow other logon sessions on this ephemeral CI runner; restore DACLs at cleanup."""
    sd = ctypes.create_string_buffer(64)
    if not advapi32.InitializeSecurityDescriptor(sd, 1):  # SECURITY_DESCRIPTOR_REVISION
        raise ctypes.WinError(ctypes.get_last_error())
    # A present NULL DACL grants full access, including the new user's logon session.
    if not advapi32.SetSecurityDescriptorDacl(sd, True, None, False):
        raise ctypes.WinError(ctypes.get_last_error())
    security_info = ctypes.c_uint32(4)  # DACL_SECURITY_INFORMATION
    # These borrowed handles are the objects used by the interactive runner.
    # Do not close them; keep the saved descriptors alive until DACL restoration.
    for handle, expected_name in (
        (user32.GetProcessWindowStation(), "WinSta0"),
        (user32.GetThreadDesktop(kernel32.GetCurrentThreadId()), "Default"),
    ):
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        if (get_desktop_name(handle) or "").lower() != expected_name.lower():
            raise RuntimeError(f"Notepad requires interactive {expected_name}, got {get_desktop_name(handle)!r}")
        old_acl, descriptor = ctypes.c_void_p(), ctypes.c_void_p()
        error = advapi32.GetSecurityInfo(handle, 7, 4, None, None, ctypes.byref(old_acl), None, ctypes.byref(descriptor))
        if error:
            raise ctypes.WinError(error)
        resources.callback(kernel32.LocalFree, descriptor)
        if not user32.SetUserObjectSecurity(handle, ctypes.byref(security_info), sd):
            error = ctypes.get_last_error()
            print(f"SetUserObjectSecurity({expected_name}) failed (Win32 error {error})", flush=True)
            raise ctypes.WinError(error)
        print(f"SetUserObjectSecurity({expected_name}): NULL DACL applied", flush=True)

        def restore(handle=handle, old_acl=old_acl):
            error = advapi32.SetSecurityInfo(handle, 7, 4, None, None, old_acl, None)
            if error:
                raise ctypes.WinError(error)

        resources.callback(restore)


def verified_notepad(pi: "PROCESS_INFORMATION", method: str) -> tuple[int, int, str]:
    kernel32.CloseHandle(pi.hThread)
    if is_process_elevated(int(pi.dwProcessId)) is not False:
        kernel32.TerminateProcess(pi.hProcess, 1)
        kernel32.WaitForSingleObject(pi.hProcess, 5000)
        kernel32.CloseHandle(pi.hProcess)
        raise RuntimeError(f"{method} did not produce a verified non-elevated Notepad")
    return int(pi.dwProcessId), int(pi.hProcess), method


def spawn_non_elevated_notepad(resources: ExitStack) -> tuple[int | None, int | None, str]:
    """Spawn C:\\Windows\\System32\\notepad.exe with a non-elevated Medium-integrity
    token when the runner is elevated, so OSminiAI's !elevated security check accepts it."""
    notepad_exe = r"C:\Windows\System32\notepad.exe"
    runner_elev = is_process_elevated()
    if runner_elev is False:
        proc = subprocess.Popen([notepad_exe])
        return proc.pid, None, "direct_non_elevated"

    grant_desktop_access(resources)

    # Disable Administrators explicitly: SAFER NormalUser can remain elevated with UAC off.
    current_token = wt.HANDLE()
    h_token = wt.HANDLE()
    sid_ptr = ctypes.c_void_p()
    admin_sid = ctypes.c_void_p()
    try:
        # TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT
        if not advapi32.OpenProcessToken(kernel32.GetCurrentProcess(), TOKEN_QUERY | 0x2 | 0x1 | 0x80, ctypes.byref(current_token)):
            raise ctypes.WinError(ctypes.get_last_error())
        if not advapi32.ConvertStringSidToSidW("S-1-5-32-544", ctypes.byref(admin_sid)):
            raise ctypes.WinError(ctypes.get_last_error())
        disabled = SID_AND_ATTRIBUTES(admin_sid.value, 0)
        if not advapi32.CreateRestrictedToken(current_token, DISABLE_MAX_PRIVILEGE, 1, ctypes.byref(disabled),
                                             0, None, 0, None, ctypes.byref(h_token)):
            raise ctypes.WinError(ctypes.get_last_error())
        if not advapi32.ConvertStringSidToSidW("S-1-16-8192", ctypes.byref(sid_ptr)):
            raise ctypes.WinError(ctypes.get_last_error())
        tml = TOKEN_MANDATORY_LABEL(SID_AND_ATTRIBUTES(sid_ptr.value, SE_GROUP_INTEGRITY))
        if not advapi32.SetTokenInformation(h_token, TOKEN_INTEGRITY_LEVEL_CLASS, ctypes.byref(tml),
                                           ctypes.sizeof(tml) + advapi32.GetLengthSid(sid_ptr)):
            raise ctypes.WinError(ctypes.get_last_error())
        if not token_is_elevated(h_token):
            si = STARTUPINFOW()
            si.cb = ctypes.sizeof(si)
            si.lpDesktop = "winsta0\\default"
            pi = PROCESS_INFORMATION()
            if not advapi32.CreateProcessAsUserW(
                h_token, notepad_exe, ctypes.create_unicode_buffer(f'"{notepad_exe}"'),
                None, None, False, 0, None, None, ctypes.byref(si), ctypes.byref(pi),
            ):
                raise ctypes.WinError(ctypes.get_last_error())
            return verified_notepad(pi, "restricted_token_createprocessasuser")
        print("Restricted token still elevated; using a temporary standard local user")
    except (OSError, RuntimeError) as exc:
        print(f"Restricted-token launch failed; using a temporary standard local user: {exc}")
    finally:
        if sid_ptr.value:
            kernel32.LocalFree(sid_ptr)
        if h_token.value:
            kernel32.CloseHandle(h_token)
        if current_token.value:
            kernel32.CloseHandle(current_token)
        if admin_sid.value:
            kernel32.LocalFree(admin_sid)

    username = "osmini_" + secrets.token_hex(5)
    password = "Aa1!" + secrets.token_hex(20)
    # net user creates a standard account; never add it to Administrators.
    result = subprocess.run(
        ["net.exe", "user", username, password, "/add", "/y"],
        stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30,
    )
    if result.returncode:
        raise RuntimeError(f"Temporary standard user creation failed: {result.stdout} {result.stderr}")

    def delete_user():
        result = subprocess.run(["net.exe", "user", username, "/delete"], capture_output=True, text=True, timeout=30)
        if result.returncode:
            raise RuntimeError(f"Temporary user cleanup failed: {result.stdout} {result.stderr}")

    resources.callback(delete_user)
    logon_token = wt.HANDLE()
    if not advapi32.LogonUserW(username, ".", password, 2, 0, ctypes.byref(logon_token)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        if token_is_elevated(logon_token):
            raise RuntimeError("Temporary standard user unexpectedly has an elevated token")
    finally:
        kernel32.CloseHandle(logon_token)
    si = STARTUPINFOW()
    si.cb = ctypes.sizeof(si)
    si.lpDesktop = "winsta0\\default"
    pi = PROCESS_INFORMATION()
    # LOGON_WITH_PROFILE creates/loads the temporary user's writable profile.
    if not advapi32.CreateProcessWithLogonW(
        username, ".", password, 1, notepad_exe, ctypes.create_unicode_buffer(f'"{notepad_exe}"'),
        0, None, os.environ.get("SystemRoot", r"C:\Windows"), ctypes.byref(si), ctypes.byref(pi),
    ):
        raise ctypes.WinError(ctypes.get_last_error())
    return verified_notepad(pi, "temporary_standard_user_createprocesswithlogon")


class MockLlmServer:
    def __init__(self) -> None:
        self.received: list[dict] = []
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length).decode("utf-8", errors="replace")
                try:
                    payload = json.loads(raw)
                except Exception:
                    payload = {"raw": raw}
                outer.received.append({"path": self.path, "payload": payload})
                user_msg = ""
                for msg in reversed(payload.get("messages", [])):
                    if msg.get("role") == "user":
                        user_msg = str(msg.get("content", ""))
                        break
                reply_text = f"Windows WebView2 round-trip confirmed: {user_msg}"
                resp = {
                    "id": "chatcmpl-win-test-1",
                    "object": "chat.completion",
                    "created": int(time.time()),
                    "model": payload.get("model", "test-local"),
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": reply_text},
                            "finish_reason": "stop",
                        }
                    ],
                }
                body = json.dumps(resp).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, fmt: str, *args: object) -> None:
                pass

        self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.srv.server_port
        self.base_url = f"http://127.0.0.1:{self.port}/v1"
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def close(self) -> None:
        self.srv.shutdown()


class McpClient:
    def __init__(self, exe: Path, home: Path, env: dict):
        self.proc = subprocess.Popen(
            [str(exe), "--home", str(home), "--no-update-check", "--no-mini", "mcp"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            text=True,
        )
        self._id = 0
        resp = self._send(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "windows-desktop-interactive", "version": "1"},
            },
        )
        if "error" in resp:
            raise RuntimeError(f"MCP initialize failed: {resp}")

    def _send(self, method: str, params: dict) -> dict:
        self._id += 1
        msg = json.dumps({"jsonrpc": "2.0", "id": self._id, "method": method, "params": params})
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(msg + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"MCP closed unexpectedly: {err}")
        return json.loads(line)

    def call_tool(self, name: str, arguments: dict) -> tuple[bool, list]:
        resp = self._send("tools/call", {"name": name, "arguments": arguments})
        if "error" in resp:
            raise RuntimeError(f"JSON-RPC error calling {name}: {resp}")
        res = resp["result"]
        return bool(res.get("isError", False)), res.get("content", [])

    def close(self) -> None:
        if self.proc.stdin:
            try:
                self.proc.stdin.close()
            except Exception:
                pass
        try:
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def host_cmd(exe: Path, home: Path, env: dict, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(exe), "--home", str(home), "--no-update-check", "host", *args],
        env=env,
        text=True,
        capture_output=True,
        timeout=30,
    )


def extract_request_id(err_text: str) -> str:
    m = re.search(r"(desktop-[0-9a-fA-F-]+)", err_text)
    if not m:
        raise AssertionError(f"expected desktop approval ID in error, got: {err_text!r}")
    return m.group(1)


def approve_pending(exe: Path, home: Path, env: dict, req_id: str) -> dict:
    show = host_cmd(exe, home, env, "show")
    if show.returncode != 0:
        raise RuntimeError(f"host show failed: {show.stderr}")
    data = json.loads(show.stdout)
    pending_ids = [r["id"] for r in data.get("desktop", {}).get("requests", [])]
    if req_id not in pending_ids:
        raise AssertionError(f"request {req_id} not listed in host show: {pending_ids}")
    dec = host_cmd(exe, home, env, "decide", req_id, "allow")
    if dec.returncode != 0:
        raise RuntimeError(f"host decide allow failed: {dec.stderr}")
    return json.loads(dec.stdout)


def main() -> None:
    if not IS_WINDOWS:
        raise SystemExit("test-windows-desktop-interactive.py must run on Windows")
    if len(sys.argv) < 4:
        raise SystemExit(
            "usage: test-windows-desktop-interactive.py <osminiai.exe> <OSminiAI-Desktop.exe> <out_dir>"
        )

    # Match OSminiAI's Per-Monitor V2 DPI awareness so all rects & SendInput coordinates are physical pixels.
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))

    cli_exe = Path(sys.argv[1]).resolve()
    desktop_exe = Path(sys.argv[2]).resolve()
    out_dir = Path(sys.argv[3]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    home = out_dir / "home"
    user_dir = out_dir / "user"
    home.mkdir(parents=True, exist_ok=True)
    user_dir.mkdir(parents=True, exist_ok=True)
    ws = home / "sessions" / "default" / "workspace"
    ws.mkdir(parents=True, exist_ok=True)
    (ws / "notes.txt").write_text("Hello from Windows interactive desktop test\n", encoding="utf-8")
    share_file_name = "share-audit-22.txt"
    share_file_payload = (
        "Windows desktop file Send E2E payload #22\n"
        "Triggered via real WebView2 Save / send -> Send... -> Confirm & Send UIA click.\n"
    )
    share_file_bytes = share_file_payload.encode("utf-8")
    (ws / share_file_name).write_bytes(share_file_bytes)

    env = dict(os.environ)
    env["OSMINIAI_HOME"] = str(home)
    env["OSMINIAI_USER_DIR"] = str(user_dir)
    env["OSMINIAI_AUTOSTART_FREE_STACK"] = "0"
    env.pop("OSMINIAI_NO_MINI", None)

    in_desk = user32.OpenInputDesktop(0, False, DESKTOP_READOBJECTS)
    input_desktop_name = get_desktop_name(in_desk) if in_desk else None
    if in_desk:
        user32.CloseDesktop(in_desk)
    thread_desktop_name = get_desktop_name(user32.GetThreadDesktop(kernel32.GetCurrentThreadId()))

    report: dict = {
        "platform": platform.platform(),
        "cli_exe": str(cli_exe),
        "desktop_exe": str(desktop_exe),
        "version": subprocess.check_output([str(cli_exe), "--version"], text=True).strip(),
        "session_diagnostics": {
            "runner_elevated": is_process_elevated(),
            "input_desktop": input_desktop_name,
            "thread_desktop": thread_desktop_name,
            "screen": [user32.GetSystemMetrics(SM_CXSCREEN), user32.GetSystemMetrics(SM_CYSCREEN)],
        },
        "limitations": [],
        "checks": {},
    }

    mock_llm = MockLlmServer()
    desktop_proc: subprocess.Popen | None = None
    notepad_pid: int | None = None
    notepad_handle: int | None = None
    mcp: McpClient | None = None
    desktop_url: str | None = None
    notepad_resources = ExitStack()
    mini_restore = ExitStack()

    try:
        # =====================================================================
        # Launch OSminiAI-Desktop.exe (with Mini + Tray enabled)
        # =====================================================================
        if not desktop_exe.is_file():
            raise RuntimeError(f"OSminiAI-Desktop binary not found at {desktop_exe}")
        desktop_proc = subprocess.Popen(
            [str(desktop_exe), "--home", str(home), "--no-update-check"],
            env=env,
        )
        discovery_path = home / "desktop.json"
        deadline = time.time() + 40.0
        discovery_data = None
        while time.time() < deadline:
            if desktop_proc.poll() is not None:
                raise RuntimeError(f"OSminiAI-Desktop exited early with code {desktop_proc.returncode}")
            if discovery_path.is_file():
                try:
                    data = json.loads(discovery_path.read_text(encoding="utf-8"))
                    url = data.get("url")
                    if url:
                        code, _ = http_json(url + "/health", timeout=2.0)
                        if code == 200:
                            discovery_data = data
                            desktop_url = url
                            break
                except Exception:
                    pass
            time.sleep(0.35)
        if not desktop_url or not discovery_data:
            raise RuntimeError("OSminiAI-Desktop did not publish a healthy desktop.json within 40s")

        report["checks"]["desktop_launch"] = {
            "ok": True,
            "pid": desktop_proc.pid,
            "url": desktop_url,
            "discovery_port": discovery_data.get("port"),
        }

        # Pre-create a local agent backed by our loopback OpenAI-compatible mock server
        agent_code, agent_resp = http_json(
            desktop_url + "/api/agents",
            {
                "name": "WinDesktopBot",
                "description": "Windows WebView2 Send click verification agent",
                "base_url": mock_llm.base_url,
                "api_key_env": "",
                "model": "test-local",
                "tool_mode": "off",
                "system_prompt": "Reply concisely.",
            },
        )
        agent_id = agent_resp.get("id") or (agent_resp.get("agent") or {}).get("id")
        if agent_code not in (200, 201) or not agent_id:
            raise RuntimeError(f"failed to create local test agent: {agent_code} {agent_resp}")
        list_code, agents = http_json(desktop_url + "/api/agents")
        if list_code != 200 or not isinstance(agents, list):
            raise RuntimeError(f"failed to list test agents: {list_code} {agents}")
        test_agent = next((a for a in agents if a.get("id") == agent_id), None)
        if not test_agent or test_agent.get("base_url") != mock_llm.base_url or test_agent.get("model") != "test-local":
            raise RuntimeError(f"test agent is not routed to the stub LLM: {test_agent}")

        # =====================================================================
        # #22: Real WebView2 Window + Real Send Click + Server Round-Trip
        # =====================================================================
        main_win = None
        mini_win = None
        webview_children: list[dict] = []
        win_deadline = time.time() + 25.0
        while time.time() < win_deadline:
            wins = enum_top_windows(pid_filter=desktop_proc.pid)
            for w in wins:
                if w["class"] == "OSminiAIMini":
                    mini_win = w
                elif w["title"] == "OSminiAI" and w["visible"]:
                    bw = w["bounds"][2] - w["bounds"][0]
                    bh = w["bounds"][3] - w["bounds"][1]
                    if bw >= 500 and bh >= 350:
                        main_win = w
            if main_win:
                webview_children = enum_child_windows(main_win["hwnd"])
                has_wv2 = any(
                    "Chrome_WidgetWin" in c["class"] or "WebView" in c["class"]
                    for c in webview_children
                )
                if has_wv2 and mini_win:
                    break
            time.sleep(0.4)

        if not main_win:
            raise RuntimeError(f"main OSminiAI WebView2 window did not appear; seen={enum_top_windows(desktop_proc.pid)}")

        main_hwnd = main_win["hwnd"]
        mini_hwnd = mini_win["hwnd"] if mini_win else user32.FindWindowW("OSminiAIMini", None)
        if mini_hwnd:
            _, companion = http_json(desktop_url + "/api/companion")
            mini_restore.callback(set_mini_visibility, desktop_url, mini_hwnd, bool(companion.get("visible")))
            set_mini_visibility(desktop_url, mini_hwnd, False)
        has_webview2_child = any(
            "Chrome_WidgetWin" in c["class"] or "WebView" in c["class"]
            for c in webview_children
        )
        report["checks"]["webview2_window_open"] = {
            "ok": bool(main_win["visible"] and has_webview2_child),
            "hwnd": main_hwnd,
            "class": main_win["class"],
            "title": main_win["title"],
            "bounds": main_win["bounds"],
            "webview2_child_classes": sorted({c["class"] for c in webview_children if c["class"]}),
        }

        # Focus main WebView2 window and wait briefly for dashboard DOM to settle
        user32.ShowWindow(main_hwnd, SW_RESTORE)
        user32.BringWindowToTop(main_hwnd)
        user32.SetForegroundWindow(main_hwnd)
        # The WebView may have loaded its agent list before the API creation.
        send_vk(0x74)  # F5: reload the real UI and its agent options.
        time.sleep(2.5)

        # Navigate to Agents panel via UIA click on top-bar "Agents" tab button (or #open-agents / tray MENU_AGENTS fallback)
        nav_method = None
        agents_btn = wait_uia_element(main_hwnd, name="Agents", control_type="Button", timeout=8.0)
        if not agents_btn.get("found"):
            agents_btn = wait_uia_element(main_hwnd, automation_id="open-agents", timeout=4.0)
        if agents_btn.get("found") and agents_btn.get("has_rect"):
            r = agents_btn["rect"]
            send_mouse_click((r[0] + r[2]) // 2, (r[1] + r[3]) // 2)
            nav_method = "uia_sendinput_click_open_agents"
            time.sleep(1.0)
        elif mini_hwnd:
            # Real tray menu command -> open_dashboard(port, true) -> focuses main window on #agents
            user32.PostMessageW(mini_hwnd, WM_COMMAND, MENU_AGENTS, 0)
            nav_method = "tray_wm_command_menu_agents"
            time.sleep(1.5)

        # API creation does not change #bot-select. Select our stub-backed agent
        # through the native select keyboard interaction, then verify UIA state.
        agent_picker = wait_uia_element(main_hwnd, automation_id="bot-select", timeout=8.0)
        if not agent_picker.get("has_rect") or agent_picker.get("offscreen"):
            raise RuntimeError(f"Active agent selector unavailable: {agent_picker}")
        r = agent_picker["rect"]
        send_mouse_click((r[0] + r[2]) // 2, (r[1] + r[3]) // 2)
        send_vk(0x24)  # Home: first option; UI preserves /api/agents order.
        for _ in range(next(i for i, a in enumerate(agents) if a["id"] == agent_id)):
            send_vk(0x28)  # Down
        send_vk(VK_RETURN)
        time.sleep(0.5)
        agent_selection = uia_find_element(main_hwnd, automation_id="bot-select")
        if ("WinDesktopBot" not in agent_selection.get("selected_names", [])
                and agent_selection.get("value") != "WinDesktopBot"):
            raise RuntimeError(f"UI did not select WinDesktopBot: {agent_selection}")

        # Ensure Agents panel input (#bot-input) and Send button (#bot-submit) are visible via UIA
        chat_input = wait_uia_element(main_hwnd, automation_id="bot-input", timeout=6.0)
        if not chat_input.get("found"):
            chat_input = wait_uia_element(main_hwnd, name="Message", control_type="Edit", timeout=4.0)
        if not chat_input.get("found") and mini_hwnd:
            user32.PostMessageW(mini_hwnd, WM_COMMAND, MENU_AGENTS, 0)
            time.sleep(1.5)
            chat_input = wait_uia_element(main_hwnd, automation_id="bot-input", timeout=8.0)
            if chat_input.get("found"):
                nav_method = f"{nav_method}+tray_menu_agents"

        send_btn = wait_uia_element(main_hwnd, automation_id="bot-submit", timeout=8.0)
        if not send_btn.get("found"):
            send_btn = wait_uia_element(main_hwnd, name="Send", control_type="Button", timeout=4.0)

        sent_text = "Hello from Windows WebView2 Send click"
        send_mechanism = None
        if mini_hwnd:
            set_mini_visibility(desktop_url, mini_hwnd, False)
        if chat_input.get("found") and chat_input.get("has_rect"):
            user32.SetForegroundWindow(main_hwnd)
            time.sleep(0.2)
            ir = chat_input["rect"]
            send_mouse_click((ir[0] + ir[2]) // 2, (ir[1] + ir[3]) // 2)
            time.sleep(0.2)
            send_unicode_text(sent_text)
            time.sleep(0.3)

            # Re-query after typing: layout may move the submit button.
            send_btn = wait_uia_element(main_hwnd, automation_id="bot-submit", timeout=4.0)
            if send_btn.get("found") and send_btn.get("has_rect") and send_btn.get("enabled"):
                sr = send_btn["rect"]
                send_mouse_click((sr[0] + sr[2]) // 2, (sr[1] + sr[3]) // 2)
                send_mechanism = "uia_rect_sendinput_click"
            elif send_btn.get("found"):
                inv = uia_find_element(main_hwnd, automation_id="bot-submit", invoke=True)
                send_mechanism = "uia_invoke_pattern" if inv.get("invoked") else "keyboard_enter_fallback"
                if not inv.get("invoked"):
                    send_vk(VK_RETURN)
            else:
                send_vk(VK_RETURN)
                send_mechanism = "keyboard_enter_fallback"
        else:
            send_mechanism = "uia_unavailable"
            report["limitations"].append(
                f"WebView2 UIA did not expose #bot-input in this runner session: {chat_input}"
            )

        # Wait for the chat message to round-trip to the mock LLM & OSminiAI server
        llm_hit = False
        persisted_user = False
        persisted_reply = False
        msgs_snapshot: list = []
        rt_deadline = time.time() + 20.0
        while time.time() < rt_deadline:
            llm_hit = any(
                sent_text in json.dumps(req.get("payload", {}))
                for req in mock_llm.received
            )
            m_code, m_data = http_json(f"{desktop_url}/api/agents/{agent_id}/messages")
            if m_code == 200:
                msgs_snapshot = m_data if isinstance(m_data, list) else m_data.get("messages", [])
                persisted_user = any(
                    msg.get("role") == "user" and sent_text in str(msg.get("content", ""))
                    for msg in msgs_snapshot
                )
                persisted_reply = any(
                    msg.get("role") == "assistant"
                    and "Windows WebView2 round-trip confirmed" in str(msg.get("content", ""))
                    and sent_text in str(msg.get("content", ""))
                    for msg in msgs_snapshot
                )
                if llm_hit and persisted_user and persisted_reply:
                    break
            time.sleep(0.4)

        time.sleep(0.8)  # let WebView2 paint the assistant reply before capturing screenshot
        send_png_info = capture_screen_png(out_dir / "windows-desktop-send.png")

        report["checks"]["desktop_agent_chat_send"] = {
            "ok": bool(llm_hit and persisted_user and persisted_reply and send_png_info["non_blank"]),
            "navigation_method": nav_method,
            "send_mechanism": send_mechanism,
            "agent_id": agent_id,
            "agent_base_url": test_agent["base_url"],
            "agent_selection_uia": agent_selection,
            "chat_input_uia": chat_input,
            "send_button_uia": send_btn,
            "llm_received_message": llm_hit,
            "server_persisted_user_message": persisted_user,
            "server_persisted_assistant_reply": persisted_reply,
            "message_count": len(msgs_snapshot),
            "screenshot": send_png_info,
        }

        # =====================================================================
        # #22: Real WebView2 File Send ('Save / send' -> 'Send…' -> 'Confirm & Send' -> POST /api/share/send)
        # =====================================================================
        if mini_hwnd:
            set_mini_visibility(desktop_url, mini_hwnd, False)
        user32.ShowWindow(main_hwnd, SW_RESTORE)
        user32.BringWindowToTop(main_hwnd)
        user32.SetForegroundWindow(main_hwnd)
        time.sleep(0.3)

        # Baseline check BEFORE any file-Send UI click (confirm no pre-existing post or share receipt)
        pre_team_code, pre_team = http_json(desktop_url + "/api/team")
        pre_posts = pre_team.get("posts", []) if pre_team_code == 200 and isinstance(pre_team, dict) else []
        pre_matching_posts = [
            p for p in pre_posts
            if p.get("bot") == "You" and share_file_name in str(p.get("doing", ""))
        ]
        team_history_path = home / "team" / "history.json"
        pre_share_receipts: dict = {}
        if team_history_path.is_file():
            try:
                pre_share_receipts = json.loads(team_history_path.read_text(encoding="utf-8")).get("share_receipts", {})
            except Exception:
                pre_share_receipts = {}
        pre_send_clean = (len(pre_matching_posts) == 0 and len(pre_share_receipts) == 0)

        # Step 1: Navigate to Workspace files panel via UIA + SendInput click
        files_nav_btn = wait_uia_element(main_hwnd, name="Workspace files", control_type="Button", timeout=8.0)
        if not (files_nav_btn.get("found") and files_nav_btn.get("has_rect")):
            raise RuntimeError(f"Workspace files nav button unavailable: {files_nav_btn}")
        fr = files_nav_btn["rect"]
        send_mouse_click((fr[0] + fr[2]) // 2, (fr[1] + fr[3]) // 2)
        time.sleep(0.8)

        # Step 2: Open our real workspace file (share-audit-22.txt) via UIA + SendInput
        file_open_method = None
        file_btn_uia: dict = {"found": False}
        file_body_uia: dict = {"found": False}
        file_loaded_in_editor = False
        for attempt in range(3):
            file_btn_uia = wait_uia_element(main_hwnd, name=share_file_name, control_type="Button", timeout=6.0)
            if file_btn_uia.get("found") and file_btn_uia.get("has_rect"):
                user32.SetForegroundWindow(main_hwnd)
                time.sleep(0.1)
                fbr = file_btn_uia["rect"]
                send_mouse_click((fbr[0] + fbr[2]) // 2, (fbr[1] + fbr[3]) // 2)
                file_open_method = f"uia_sendinput_click_file_list_attempt_{attempt + 1}"
                load_deadline = time.time() + 2.5
                while time.time() < load_deadline:
                    file_body_uia = uia_find_element(main_hwnd, automation_id="file-body")
                    if "Windows desktop file Send E2E payload #22" in str(file_body_uia.get("value") or ""):
                        file_loaded_in_editor = True
                        break
                    time.sleep(0.3)
                if file_loaded_in_editor:
                    break

        if not file_loaded_in_editor:
            # Fallback via UIA + SendInput on #new-path + #new-file ("Create or open")
            new_path_input = wait_uia_element(main_hwnd, automation_id="new-path", timeout=5.0)
            new_file_btn = wait_uia_element(main_hwnd, automation_id="new-file", timeout=5.0)
            if (
                new_path_input.get("found") and new_path_input.get("has_rect")
                and new_file_btn.get("found") and new_file_btn.get("has_rect")
            ):
                user32.SetForegroundWindow(main_hwnd)
                npr = new_path_input["rect"]
                send_mouse_click((npr[0] + npr[2]) // 2, (npr[1] + npr[3]) // 2)
                time.sleep(0.15)
                send_unicode_text(share_file_name)
                time.sleep(0.2)
                nfr = new_file_btn["rect"]
                send_mouse_click((nfr[0] + nfr[2]) // 2, (nfr[1] + nfr[3]) // 2)
                file_open_method = "uia_sendinput_new_path_open"
                load_deadline = time.time() + 4.0
                while time.time() < load_deadline:
                    file_body_uia = uia_find_element(main_hwnd, automation_id="file-body")
                    if "Windows desktop file Send E2E payload #22" in str(file_body_uia.get("value") or ""):
                        file_loaded_in_editor = True
                        break
                    time.sleep(0.3)

        if not file_loaded_in_editor:
            raise RuntimeError(
                f"Workspace file {share_file_name} did not load in #file-body via UIA: "
                f"file_btn={file_btn_uia}, file_body={file_body_uia}"
            )

        # Step 3: Click the real 'Save / send' button (#share-current-file) via UIA + SendInput
        share_trigger_btn = wait_uia_element(
            main_hwnd,
            automation_id="share-current-file",
            timeout=8.0,
            require_enabled=True,
        )
        if not (share_trigger_btn.get("found") and share_trigger_btn.get("has_rect")):
            raise RuntimeError(f"Workspace 'Save / send' button (#share-current-file) unavailable: {share_trigger_btn}")
        user32.SetForegroundWindow(main_hwnd)
        time.sleep(0.15)
        str_rect = share_trigger_btn["rect"]
        send_mouse_click((str_rect[0] + str_rect[2]) // 2, (str_rect[1] + str_rect[3]) // 2)
        time.sleep(0.5)

        # Step 4: Click 'Send…' menu item in the Save / Download / Send menu via UIA + SendInput
        send_menu_item = wait_uia_element(main_hwnd, name="Send\u2026", control_type="MenuItem", timeout=8.0)
        if not (send_menu_item.get("found") and send_menu_item.get("has_rect")):
            send_menu_item = wait_uia_element(main_hwnd, name="Send\u2026", timeout=4.0)
        if not (send_menu_item.get("found") and send_menu_item.get("has_rect")):
            raise RuntimeError(f"Share menu 'Send…' item unavailable: {send_menu_item}")
        smr = send_menu_item["rect"]
        send_mouse_click((smr[0] + smr[2]) // 2, (smr[1] + smr[3]) // 2)
        time.sleep(0.6)

        # Step 5: Verify #share-send-dialog opened, wait for targets + /api/share/send/preview
        # to finish ('Confirm & Send' becomes enabled), then confirm Destination = 'Team chat'
        share_dialog_uia = wait_uia_element(main_hwnd, automation_id="share-send-dialog", timeout=8.0)
        dialog_scope = "share-send-dialog" if share_dialog_uia.get("found") else None
        confirm_send_btn = wait_uia_element(
            main_hwnd,
            name="Confirm & Send",
            control_type="Button",
            timeout=12.0,
            require_enabled=True,
            root_automation_id=dialog_scope,
        )
        if not (confirm_send_btn.get("found") and confirm_send_btn.get("has_rect") and confirm_send_btn.get("enabled")):
            raise RuntimeError(f"'Confirm & Send' button unavailable or disabled: {confirm_send_btn}")

        dest_picker_uia = wait_uia_element(
            main_hwnd,
            name="Destination",
            control_type="ComboBox",
            timeout=6.0,
            root_automation_id=dialog_scope,
        )
        if dest_picker_uia.get("found") and dest_picker_uia.get("has_rect"):
            selected_dests = dest_picker_uia.get("selected_names") or []
            if "Team chat" not in selected_dests and dest_picker_uia.get("value") != "Team chat":
                dr = dest_picker_uia["rect"]
                send_mouse_click((dr[0] + dr[2]) // 2, (dr[1] + dr[3]) // 2)
                send_vk(0x24)  # Home -> first destination option ("Team chat")
                send_vk(VK_RETURN)
                time.sleep(0.5)
                dest_picker_uia = uia_find_element(
                    main_hwnd,
                    name="Destination",
                    control_type="ComboBox",
                    root_automation_id=dialog_scope,
                )
                confirm_send_btn = wait_uia_element(
                    main_hwnd,
                    name="Confirm & Send",
                    control_type="Button",
                    timeout=10.0,
                    require_enabled=True,
                    root_automation_id=dialog_scope,
                )
                if not (confirm_send_btn.get("found") and confirm_send_btn.get("has_rect") and confirm_send_btn.get("enabled")):
                    raise RuntimeError(f"'Confirm & Send' button unavailable after destination change: {confirm_send_btn}")

        # Step 6: Click 'Confirm & Send' via real UIA + Win32 SendInput (NOT raw HTTP)
        user32.SetForegroundWindow(main_hwnd)
        time.sleep(0.15)
        csr = confirm_send_btn["rect"]
        send_mouse_click((csr[0] + csr[2]) // 2, (csr[1] + csr[3]) // 2)
        file_send_mechanism = "uia_rect_sendinput_click"

        # Step 7: Verify POST /api/share/send was triggered by the UI click, succeeded ('sent'),
        # Team destination received the file, and the UI displays confirmation
        expected_ui_confirm = f"Sent {share_file_name} to Team chat."
        matched_team_post: dict | None = None
        matched_attachment: dict | None = None
        dialog_texts_uia: dict = {"found": False, "texts": [], "full_text": ""}
        ui_confirmation_displayed = False
        file_send_deadline = time.time() + 15.0
        while time.time() < file_send_deadline:
            t_code, t_data = http_json(desktop_url + "/api/team")
            if t_code == 200 and isinstance(t_data, dict):
                for post in reversed(t_data.get("posts", [])):
                    if post.get("bot") == "You" and post.get("doing") == f"Shared {share_file_name}":
                        att = next(
                            (f for f in post.get("files", []) if f.get("name") == share_file_name),
                            None,
                        )
                        if att and att.get("id"):
                            matched_team_post = post
                            matched_attachment = att
                            break
            dialog_texts_uia = uia_collect_texts(main_hwnd, root_automation_id=dialog_scope)
            dlg_full_text = str(dialog_texts_uia.get("full_text") or "")
            dlg_texts = dialog_texts_uia.get("texts") or []
            ui_confirmation_displayed = (
                ("Sent" in dlg_texts or "Sent" in dlg_full_text)
                and (expected_ui_confirm in dlg_full_text)
                and ("Failed" not in dlg_texts)
            )
            if matched_team_post and matched_attachment and ui_confirmation_displayed:
                break
            time.sleep(0.4)

        # Step 8: Capture windows-desktop-file-send.png while #share-send-dialog shows the result
        time.sleep(0.5)
        file_send_png_info = capture_screen_png(out_dir / "windows-desktop-file-send.png")

        # Step 9: Verify exact payload received at destination (HTTP download + disk + share_receipts)
        dest_http_status = 0
        dest_http_payload_match = False
        dest_disk_payload_match = False
        share_receipt_recorded = False
        attachment_id = matched_attachment.get("id") if matched_attachment else None
        post_id = matched_team_post.get("id") if matched_team_post else None
        if attachment_id:
            dest_http_status, downloaded_bytes, _ = http_bytes(
                f"{desktop_url}/api/team/file/{attachment_id}"
            )
            dest_http_payload_match = (dest_http_status == 200 and downloaded_bytes == share_file_bytes)
            disk_attachment_path = home / "team" / str(attachment_id)
            if disk_attachment_path.is_file():
                dest_disk_payload_match = (disk_attachment_path.read_bytes() == share_file_bytes)
        if post_id and team_history_path.is_file():
            try:
                post_history = json.loads(team_history_path.read_text(encoding="utf-8"))
                post_receipts = post_history.get("share_receipts", {})
                share_receipt_recorded = (
                    len(post_receipts) > len(pre_share_receipts)
                    and post_id in post_receipts.values()
                )
            except Exception:
                share_receipt_recorded = False

        # Close #share-send-dialog cleanly via UIA click on Close (or Escape fallback)
        close_dlg_btn = uia_find_element(
            main_hwnd,
            name="Close",
            control_type="Button",
            root_automation_id=dialog_scope,
        )
        if close_dlg_btn.get("found") and close_dlg_btn.get("has_rect") and not close_dlg_btn.get("offscreen"):
            clr = close_dlg_btn["rect"]
            send_mouse_click((clr[0] + clr[2]) // 2, (clr[1] + clr[3]) // 2)
        else:
            send_vk(VK_ESCAPE)
        time.sleep(0.3)

        report["checks"]["desktop_send_click_22"] = {
            "ok": bool(
                pre_send_clean
                and file_loaded_in_editor
                and file_send_mechanism == "uia_rect_sendinput_click"
                and matched_team_post is not None
                and matched_attachment is not None
                and share_receipt_recorded
                and dest_http_payload_match
                and dest_disk_payload_match
                and ui_confirmation_displayed
                and file_send_png_info["non_blank"]
            ),
            "feature": "v1.9.16 Save, Download and Send (POST /api/share/send)",
            "source_file": share_file_name,
            "source_bytes": len(share_file_bytes),
            "destination": "team",
            "pre_send_clean": pre_send_clean,
            "file_open_method": file_open_method,
            "file_loaded_in_editor": file_loaded_in_editor,
            "send_mechanism": file_send_mechanism,
            "raw_http_share_send_used": False,
            "files_nav_uia": files_nav_btn,
            "share_trigger_uia": share_trigger_btn,
            "send_menu_item_uia": send_menu_item,
            "share_dialog_uia": share_dialog_uia,
            "destination_picker_uia": dest_picker_uia,
            "confirm_send_button_uia": confirm_send_btn,
            "ui_confirmation_displayed": ui_confirmation_displayed,
            "expected_ui_confirmation": expected_ui_confirm,
            "dialog_texts_uia": dialog_texts_uia,
            "team_post_id": post_id,
            "team_attachment": matched_attachment,
            "share_receipt_recorded": share_receipt_recorded,
            "destination_http_status": dest_http_status,
            "destination_http_payload_match": dest_http_payload_match,
            "destination_disk_payload_match": dest_disk_payload_match,
            "screenshot": file_send_png_info,
        }

        # =====================================================================
        # #32a: Windows System Tray Icon (Shell_NotifyIconW / Tray Menu State)
        # =====================================================================
        mini_restore.close()
        tray_report: dict = {"mini_hwnd": int(mini_hwnd or 0)}
        if not mini_hwnd:
            tray_report["ok"] = False
            tray_report["error"] = "OSminiAIMini host window not found"
            report["limitations"].append("OSminiAIMini window was not found")
        else:
            _, comp_before = http_json(desktop_url + "/api/companion")
            tray_report["companion_initial"] = {
                "desktop_available": comp_before.get("desktop_available"),
                "launched": comp_before.get("launched"),
                "visible": comp_before.get("visible"),
                "bubble": comp_before.get("bubble"),
            }

            # Query Shell_NotifyIconGetRect for (mini_hwnd, uID=1)
            nii = NOTIFYICONIDENTIFIER()
            nii.cbSize = ctypes.sizeof(NOTIFYICONIDENTIFIER)
            nii.hWnd = mini_hwnd
            nii.uID = 1
            icon_rect = wt.RECT()
            hr = shell32.Shell_NotifyIconGetRect(ctypes.byref(nii), ctypes.byref(icon_rect))
            tray_rect_ok = hr == 0
            tray_report["shell_notify_icon_get_rect"] = {
                "hresult": f"0x{hr & 0xFFFFFFFF:08X}",
                "registered": tray_rect_ok,
                "rect": [icon_rect.left, icon_rect.top, icon_rect.right, icon_rect.bottom] if tray_rect_ok else [],
            }
            if not tray_rect_ok:
                report["limitations"].append(
                    f"Shell_NotifyIconGetRect returned 0x{hr & 0xFFFFFFFF:08X} (Windows taskbar shell may be restricted in runner session)"
                )

            # Tray left-click callback (TRAY_MSG, WM_LBUTTONUP) toggles Mini visibility
            vis_before = bool(comp_before.get("visible"))
            user32.PostMessageW(mini_hwnd, TRAY_MSG, 1, WM_LBUTTONUP)
            toggled_hidden = False
            for _ in range(25):
                _, c_now = http_json(desktop_url + "/api/companion")
                if bool(c_now.get("visible")) != vis_before and bool(user32.IsWindowVisible(mini_hwnd)) != vis_before:
                    toggled_hidden = True
                    break
                time.sleep(0.15)

            user32.PostMessageW(mini_hwnd, TRAY_MSG, 1, WM_LBUTTONUP)
            toggled_restored = False
            for _ in range(25):
                _, c_now = http_json(desktop_url + "/api/companion")
                if bool(c_now.get("visible")) == vis_before and bool(user32.IsWindowVisible(mini_hwnd)) == vis_before:
                    toggled_restored = True
                    break
                time.sleep(0.15)

            # Tray WM_COMMAND MENU_BUBBLE toggle round-trip
            bubble_before = bool(comp_before.get("bubble"))
            user32.PostMessageW(mini_hwnd, WM_COMMAND, MENU_BUBBLE, 0)
            bubble_flipped = False
            for _ in range(20):
                _, c_now = http_json(desktop_url + "/api/companion")
                if bool(c_now.get("bubble")) != bubble_before:
                    bubble_flipped = True
                    break
                time.sleep(0.15)
            user32.PostMessageW(mini_hwnd, WM_COMMAND, MENU_BUBBLE, 0)
            time.sleep(0.3)

            # Tray right-click callback (TRAY_MSG, WM_RBUTTONUP) opens native #32768 popup menu
            menu_items: list[str] = []
            menu_hwnd_found = 0
            user32.PostMessageW(mini_hwnd, TRAY_MSG, 1, WM_RBUTTONUP)
            for _ in range(25):
                mh = user32.FindWindowW("#32768", None)
                if mh:
                    menu_hwnd_found = int(mh)
                    hmenu = user32.SendMessageW(mh, MN_GETHMENU, 0, 0)
                    if hmenu:
                        count = user32.GetMenuItemCount(hmenu)
                        for idx in range(max(0, count)):
                            buf = ctypes.create_unicode_buffer(256)
                            if user32.GetMenuStringW(hmenu, idx, buf, 256, 0x0400) > 0:  # MF_BYPOSITION
                                menu_items.append(buf.value)
                    break
                time.sleep(0.12)
            # Dismiss popup menu cleanly so TrackPopupMenu returns
            user32.PostMessageW(mini_hwnd, WM_CANCELMODE, 0, 0)
            send_vk(VK_ESCAPE)
            time.sleep(0.25)

            tray_report["left_click_toggle_hidden"] = toggled_hidden
            tray_report["left_click_toggle_restored"] = toggled_restored
            tray_report["menu_command_bubble_toggle"] = bubble_flipped
            tray_report["right_click_popup_menu"] = {
                "menu_hwnd": menu_hwnd_found,
                "items": menu_items,
                "has_expected_items": (
                    any("Open Dashboard" in item for item in menu_items)
                    and any("Quit OSminiAI" in item for item in menu_items)
                ),
            }
            tray_report["ok"] = bool(
                comp_before.get("launched")
                and toggled_hidden
                and toggled_restored
                and bubble_flipped
                and tray_report["right_click_popup_menu"]["has_expected_items"]
                and tray_rect_ok
            )
            if not tray_rect_ok and comp_before.get("launched") and toggled_hidden and toggled_restored and bubble_flipped:
                # If only Shell_NotifyIconGetRect failed due to headless taskbar shell, still record honestly
                tray_report["tray_responsive_without_shell_rect"] = True

        report["checks"]["windows_tray_32"] = tray_report

        # =====================================================================
        # #32b: OSminiAI Windows Desktop Control (Approval Gating + Notepad)
        # =====================================================================
        # Minimize main dashboard window so Notepad has clean foreground focus
        user32.ShowWindow(main_hwnd, SW_MINIMIZE)
        time.sleep(0.4)

        notepad_pid, notepad_handle, spawn_method = spawn_non_elevated_notepad(notepad_resources)
        notepad_hwnd = None
        notepad_edit_hwnd = None
        np_deadline = time.time() + 15.0
        while time.time() < np_deadline:
            for w in enum_top_windows(pid_filter=notepad_pid):
                if w["class"] == "Notepad" and w["visible"]:
                    notepad_hwnd = w["hwnd"]
                    break
            if notepad_hwnd:
                for c in enum_child_windows(notepad_hwnd):
                    if c["class"] in ("Edit", "RichEditD2DPT"):
                        notepad_edit_hwnd = c["hwnd"]
                        break
                break
            time.sleep(0.25)

        notepad_elev = is_process_elevated(notepad_pid) if notepad_pid else None
        dc_report: dict = {
            "notepad_pid": notepad_pid,
            "notepad_hwnd": notepad_hwnd,
            "notepad_edit_hwnd": notepad_edit_hwnd,
            "notepad_spawn_method": spawn_method,
            "notepad_elevated": notepad_elev,
        }
        if notepad_elev:
            report["limitations"].append(
                f"Notepad remained elevated under runner token ({spawn_method}); OSminiAI's !elevated security policy intentionally excludes elevated targets"
            )
        if notepad_hwnd:
            user32.MoveWindow(notepad_hwnd, 120, 110, 640, 380, True)
            user32.ShowWindow(notepad_hwnd, SW_RESTORE)
            user32.SetForegroundWindow(notepad_hwnd)
            time.sleep(0.5)

        mcp = McpClient(cli_exe, home, env)

        # (a) Refusal when desktop power is off
        is_err_off_w, content_off_w = mcp.call_tool("desktop_windows", {})
        is_err_off_s, content_off_s = mcp.call_tool("desktop_screenshot", {})
        dc_report["refused_power_off"] = {
            "ok": is_err_off_w and is_err_off_s,
            "windows_err": content_off_w[0]["text"] if content_off_w else "",
            "screenshot_err": content_off_s[0]["text"] if content_off_s else "",
        }

        # (b) Forbidden shell executable rejected by host desktop-add
        p_forbid = host_cmd(cli_exe, home, env, "desktop-add", r"C:\Windows\System32\cmd.exe")
        dc_report["forbidden_exe_rejected"] = {
            "ok": p_forbid.returncode != 0,
            "exit_code": p_forbid.returncode,
            "stderr": (p_forbid.stderr or p_forbid.stdout).strip()[:200],
        }

        # (c) Enable screenshot + input leases
        p_on_s = host_cmd(cli_exe, home, env, "desktop", "screenshot")
        p_on_i = host_cmd(cli_exe, home, env, "desktop", "input")
        if p_on_s.returncode != 0 or p_on_i.returncode != 0:
            raise RuntimeError(f"failed enabling desktop power: {p_on_s.stderr} {p_on_i.stderr}")

        # (d) desktop_windows lists Notepad and excludes OSminiAI itself
        is_err_w, content_w = mcp.call_tool("desktop_windows", {})
        if is_err_w:
            err_txt = content_w[0]["text"] if content_w else ""
            dc_report["desktop_windows"] = {"ok": False, "error": err_txt}
            report["limitations"].append(f"desktop_windows returned error: {err_txt}")
        else:
            win_list = json.loads(content_w[0]["text"])
            np_entry = next((w for w in win_list if w.get("exe", "").lower() == "notepad.exe"), None)
            has_osminiai = any("osminiai" in str(w.get("title", "")).lower() for w in win_list)
            dc_report["desktop_windows"] = {
                "ok": np_entry is not None and not has_osminiai,
                "count": len(win_list),
                "notepad_found": np_entry is not None,
                "osminiai_excluded": not has_osminiai,
                "notepad_target": np_entry,
            }

            # (e) desktop_screenshot approval gating + single-use replay prevention
            err_s1, c_s1 = mcp.call_tool("desktop_screenshot", {})
            req_s1 = extract_request_id(c_s1[0]["text"]) if err_s1 and c_s1 else None
            if not req_s1:
                raise AssertionError(f"expected approval prompt for desktop_screenshot, got: {err_s1} {c_s1}")
            approve_pending(cli_exe, home, env, req_s1)
            err_s2, c_s2 = mcp.call_tool("desktop_screenshot", {})
            if err_s2 or not c_s2 or c_s2[0].get("type") != "image":
                raise AssertionError(f"approved desktop_screenshot failed: {err_s2} {c_s2}")
            shot1_bytes = base64.b64decode(c_s2[0]["data"])
            shot1_info = inspect_png(shot1_bytes)
            # Replay must fail (single-use grant)
            err_s3, c_s3 = mcp.call_tool("desktop_screenshot", {})
            dc_report["desktop_screenshot_approval"] = {
                "ok": err_s1 and (not err_s2) and shot1_info["non_blank"] and err_s3,
                "first_shot": shot1_info,
                "replay_refused": err_s3,
            }

            # (f) Mouse click, keyboard type, keyboard Enter on Notepad with owner approval gating
            if np_entry is not None and notepad_hwnd:
                def focus_notepad_and_refresh() -> dict:
                    user32.ShowWindow(notepad_hwnd, SW_RESTORE)
                    user32.BringWindowToTop(notepad_hwnd)
                    user32.SetForegroundWindow(notepad_hwnd)
                    time.sleep(0.25)
                    err_r, c_r = mcp.call_tool("desktop_windows", {})
                    if err_r:
                        raise RuntimeError(f"desktop_windows refresh failed: {c_r}")
                    wlist = json.loads(c_r[0]["text"])
                    entry = next((w for w in wlist if w.get("hwnd") == notepad_hwnd), None)
                    if not entry:
                        entry = next((w for w in wlist if w.get("exe", "").lower() == "notepad.exe"), None)
                    if not entry:
                        raise RuntimeError(f"Notepad vanished from desktop_windows: {wlist}")
                    return entry

                # Click center of Notepad client area
                cur = focus_notepad_and_refresh()
                b = cur["bounds"]
                cx = (b[0] + b[2]) // 2
                cy = (b[1] + b[3]) // 2
                click_args = {"target": cur["target"], "x": cx, "y": cy}
                err_c1, c_c1 = mcp.call_tool("desktop_click", click_args)
                req_c = extract_request_id(c_c1[0]["text"]) if err_c1 and c_c1 else None
                approve_pending(cli_exe, home, env, req_c)
                user32.SetForegroundWindow(notepad_hwnd)
                time.sleep(0.15)
                err_c2, c_c2 = mcp.call_tool("desktop_click", click_args)
                dc_report["desktop_click"] = {
                    "ok": err_c1 and not err_c2,
                    "point": [cx, cy],
                    "result": c_c2[0]["text"] if c_c2 else "",
                }

                # Type literal text via desktop_type
                cur = focus_notepad_and_refresh()
                typed_phrase = "OSminiAI Windows desktop control OK"
                type_args = {"target": cur["target"], "text": typed_phrase}
                err_t1, c_t1 = mcp.call_tool("desktop_type", type_args)
                req_t = extract_request_id(c_t1[0]["text"]) if err_t1 and c_t1 else None
                approve_pending(cli_exe, home, env, req_t)
                user32.SetForegroundWindow(notepad_hwnd)
                time.sleep(0.15)
                err_t2, c_t2 = mcp.call_tool("desktop_type", type_args)
                notepad_text = ""
                if notepad_edit_hwnd:
                    poll_deadline = time.monotonic() + 2.0
                    while True:
                        notepad_text = read_edit_text(notepad_edit_hwnd)
                        if notepad_text == typed_phrase or err_t2 or time.monotonic() >= poll_deadline:
                            break
                        time.sleep(0.1)
                dc_report["desktop_type"] = {
                    "ok": err_t1 and (not err_t2) and (typed_phrase in notepad_text),
                    "expected": typed_phrase,
                    "observed_notepad_text": notepad_text,
                    "result": c_t2[0]["text"] if c_t2 else "",
                }

                # Send Enter key via desktop_key (refresh target because Notepad title gained '*')
                cur = focus_notepad_and_refresh()
                key_args = {"target": cur["target"], "key": "Enter"}
                err_k1, c_k1 = mcp.call_tool("desktop_key", key_args)
                req_k = extract_request_id(c_k1[0]["text"]) if err_k1 and c_k1 else None
                approve_pending(cli_exe, home, env, req_k)
                user32.SetForegroundWindow(notepad_hwnd)
                time.sleep(0.15)
                err_k2, c_k2 = mcp.call_tool("desktop_key", key_args)
                notepad_text_after_enter = ""
                if notepad_edit_hwnd:
                    poll_deadline = time.monotonic() + 2.0
                    while True:
                        notepad_text_after_enter = read_edit_text(notepad_edit_hwnd)
                        if (
                            "\n" in notepad_text_after_enter
                            or "\r" in notepad_text_after_enter
                            or err_k2
                            or time.monotonic() >= poll_deadline
                        ):
                            break
                        time.sleep(0.1)
                dc_report["desktop_key_enter"] = {
                    "ok": err_k1 and (not err_k2) and ("\n" in notepad_text_after_enter or "\r" in notepad_text_after_enter),
                    "observed_after_enter": notepad_text_after_enter,
                    "result": c_k2[0]["text"] if c_k2 else "",
                }

            # (g) Final approved OSminiAI desktop_screenshot saved as windows-desktop-control.png
            err_f1, c_f1 = mcp.call_tool("desktop_screenshot", {})
            req_f = extract_request_id(c_f1[0]["text"]) if err_f1 and c_f1 else None
            approve_pending(cli_exe, home, env, req_f)
            err_f2, c_f2 = mcp.call_tool("desktop_screenshot", {})
            if not err_f2 and c_f2 and c_f2[0].get("type") == "image":
                ctrl_bytes = base64.b64decode(c_f2[0]["data"])
                ctrl_path = out_dir / "windows-desktop-control.png"
                ctrl_path.write_bytes(ctrl_bytes)
                ctrl_info = inspect_png(ctrl_bytes)
                ctrl_info["path"] = str(ctrl_path)
                dc_report["control_screenshot"] = {
                    "ok": ctrl_info["non_blank"],
                    "captured_via": "osminiai_desktop_screenshot",
                    **ctrl_info,
                }
            else:
                dc_report["control_screenshot"] = {"ok": False, "error": str(c_f2)}

        if not (out_dir / "windows-desktop-control.png").is_file():
            try:
                fallback_shot = capture_screen_png(out_dir / "windows-desktop-control.png")
                dc_report.setdefault(
                    "control_screenshot",
                    {"ok": False, "captured_via": "gdi_fallback", **fallback_shot},
                )
            except Exception:
                pass

        # (h) Turn power off and verify revocation
        p_off = host_cmd(cli_exe, home, env, "desktop", "off")
        err_after_off, _ = mcp.call_tool("desktop_windows", {})
        dc_report["revoked_after_off"] = {"ok": p_off.returncode == 0 and err_after_off}

        dc_subchecks = [
            dc_report.get("refused_power_off", {}).get("ok"),
            dc_report.get("forbidden_exe_rejected", {}).get("ok"),
            dc_report.get("desktop_windows", {}).get("ok"),
            dc_report.get("desktop_screenshot_approval", {}).get("ok"),
            dc_report.get("desktop_click", {}).get("ok"),
            dc_report.get("desktop_type", {}).get("ok"),
            dc_report.get("desktop_key_enter", {}).get("ok"),
            dc_report.get("control_screenshot", {}).get("ok"),
            dc_report.get("revoked_after_off", {}).get("ok"),
        ]
        dc_report["ok"] = all(bool(x) for x in dc_subchecks)
        report["checks"]["windows_desktop_control_32"] = dc_report

    except Exception as exc:
        report["error"] = str(exc)
    finally:
        if mcp is not None:
            mcp.close()
        if notepad_handle:
            kernel32.TerminateProcess(notepad_handle, 0)
            kernel32.WaitForSingleObject(notepad_handle, 5000)
            kernel32.CloseHandle(notepad_handle)
        elif notepad_pid:
            subprocess.run(["taskkill", "/F", "/PID", str(notepad_pid)], capture_output=True)
        for resources in (notepad_resources, mini_restore):
            try:
                resources.close()
            except Exception as exc:
                report.setdefault("cleanup_errors", []).append(str(exc))
                report.setdefault("error", f"Cleanup failed: {exc}")
        if desktop_url:
            try:
                http_json(desktop_url + "/api/shutdown", {}, timeout=3.0)
            except Exception:
                pass
        if desktop_proc is not None and desktop_proc.poll() is None:
            try:
                desktop_proc.wait(timeout=8)
            except Exception:
                desktop_proc.terminate()
                try:
                    desktop_proc.wait(timeout=4)
                except Exception:
                    desktop_proc.kill()
        mock_llm.close()
        crash_log = Path(os.path.expandvars(r"%USERPROFILE%\.osminiai\desktop-crash.log"))
        if crash_log.is_file():
            shutil.copy2(crash_log, out_dir / "desktop-crash.log")

    all_ok = "error" not in report and all(
        bool(c.get("ok")) for c in report["checks"].values()
    )
    report["ok"] = all_ok
    report_path = out_dir / "windows-desktop-interactive-report.json"
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    sys.exit(0 if all_ok else 1)


if __name__ == "__main__":
    main()
