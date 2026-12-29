"""Whether the screen is on, and switching it on.

With the screen off Windows composes without a clock (a core and more for `dwm.exe`) and an app may draw
nothing at all, so everything measured then is worthless, and too good for the app that rests.
"""

import ctypes
import threading
import time
import uuid

NOTIFY_CALLBACK = 2
POWER_SETTING_CHANGE = 0x8013
CONSOLE_DISPLAY_STATE = uuid.UUID("6fe69556-704a-47a0-8f24-c28d936fda47")


class _Guid(ctypes.Structure):
    _fields_ = [("bytes", ctypes.c_ubyte * 16)]


class _Setting(ctypes.Structure):
    _fields_ = [("guid", _Guid), ("length", ctypes.c_ulong), ("data", ctypes.c_ulong)]


_Callback = ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(_Setting))


class _Subscriber(ctypes.Structure):
    _fields_ = [("callback", _Callback), ("context", ctypes.c_void_p)]


def is_on():
    """Windows tells the state once at each registration, and a dimmed screen is on."""
    told, state = threading.Event(), []

    def tell(_context, kind, setting):
        if kind == POWER_SETTING_CHANGE:
            state.append(setting.contents.data)
            told.set()
        return 0

    power = ctypes.WinDLL("powrprof")
    subscriber, handle = _Subscriber(_Callback(tell), None), ctypes.c_void_p()
    guid = _Guid.from_buffer_copy(CONSOLE_DISPLAY_STATE.bytes_le)
    if power.PowerSettingRegisterNotification(ctypes.byref(guid), NOTIFY_CALLBACK, ctypes.byref(subscriber), ctypes.byref(handle)):
        return True  # not known, and no reason to stop
    told.wait(2)
    power.PowerSettingUnregisterNotification(handle)
    return not state or state[-1] != 0


def keep_on():
    """Keeps the screen on for as long as this process lives, and switches it on if it is off."""
    ctypes.WinDLL("kernel32").SetThreadExecutionState(0x80000003)
    if is_on():
        return True
    # Windows switches it off again within a second unless there is input: here a mouse movement of
    # no distance, which leaves the pointer where it is.
    ctypes.WinDLL("user32").mouse_event(0x0001, 0, 0, 0, 0)
    time.sleep(10)
    return is_on()
