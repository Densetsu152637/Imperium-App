"""Ends the front when the Node entry that started it is gone, so that a killed `node` leaves no
calculation running. The workers end with the front."""

import os
import sys
import threading
import time

from .pool import remove_probe_folders

if sys.platform == "win32":
    import ctypes

PARENT = "IMPERIUM_CAS_PARENT"  # the process id of the Node entry
POLL_SECONDS = 0.5


def wait_for_end(pid: int) -> None:
    """Returns when the process `pid` has ended."""
    if sys.platform == "win32":
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.OpenProcess.restype = ctypes.c_void_p
        kernel32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
        handle = kernel32.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
        if handle:
            kernel32.WaitForSingleObject(handle, 0xFFFFFFFF)
        return
    while os.getppid() == pid:
        time.sleep(POLL_SECONDS)


def watch(environ=os.environ) -> threading.Thread | None:
    value = environ.get(PARENT, "")
    if not value.isdigit():
        return None

    def end() -> None:
        wait_for_end(int(value))
        remove_probe_folders()
        os._exit(1)

    thread = threading.Thread(target=end, daemon=True, name="cas-parent")
    thread.start()
    return thread
