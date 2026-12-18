"""Minimal Windows HID access (ctypes): enumerate by VID/PID/usage page, write output/feature reports, read input."""
import ctypes
import ctypes.wintypes as wt
import time

GENERIC_READ, GENERIC_WRITE = 0x80000000, 0x40000000
FILE_SHARE_READ, FILE_SHARE_WRITE = 1, 2
OPEN_EXISTING = 3
FILE_FLAG_OVERLAPPED = 0x40000000
DIGCF_PRESENT, DIGCF_DEVICEINTERFACE = 0x2, 0x10
ERROR_IO_PENDING = 997
INVALID_HANDLE = ctypes.c_void_p(-1).value


class GUID(ctypes.Structure):
    _fields_ = [('Data1', wt.DWORD), ('Data2', wt.WORD), ('Data3', wt.WORD), ('Data4', ctypes.c_ubyte * 8)]


class SP_DEVICE_INTERFACE_DATA(ctypes.Structure):
    _fields_ = [('cbSize', wt.DWORD), ('InterfaceClassGuid', GUID), ('Flags', wt.DWORD), ('Reserved', ctypes.c_size_t)]


class HIDP_CAPS(ctypes.Structure):
    _fields_ = [('Usage', wt.USHORT), ('UsagePage', wt.USHORT), ('InputReportByteLength', wt.USHORT),
                ('OutputReportByteLength', wt.USHORT), ('FeatureReportByteLength', wt.USHORT),
                ('Reserved', wt.USHORT * 17), ('Rest', wt.USHORT * 11)]


class HIDD_ATTRIBUTES(ctypes.Structure):
    _fields_ = [('Size', wt.ULONG), ('VendorID', wt.USHORT), ('ProductID', wt.USHORT), ('VersionNumber', wt.USHORT)]


class OVERLAPPED(ctypes.Structure):
    _fields_ = [('Internal', ctypes.c_size_t), ('InternalHigh', ctypes.c_size_t), ('Offset', wt.DWORD),
                ('OffsetHigh', wt.DWORD), ('hEvent', wt.HANDLE)]


k32 = ctypes.WinDLL('kernel32', use_last_error=True)
hid = ctypes.WinDLL('hid')
setupapi = ctypes.WinDLL('setupapi', use_last_error=True)

setupapi.SetupDiGetClassDevsW.restype = ctypes.c_void_p
setupapi.SetupDiGetClassDevsW.argtypes = [ctypes.POINTER(GUID), wt.LPCWSTR, ctypes.c_void_p, wt.DWORD]
setupapi.SetupDiEnumDeviceInterfaces.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(GUID), wt.DWORD,
                                                 ctypes.POINTER(SP_DEVICE_INTERFACE_DATA)]
setupapi.SetupDiGetDeviceInterfaceDetailW.argtypes = [ctypes.c_void_p, ctypes.POINTER(SP_DEVICE_INTERFACE_DATA),
                                                      ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD),
                                                      ctypes.c_void_p]
setupapi.SetupDiDestroyDeviceInfoList.argtypes = [ctypes.c_void_p]
hid.HidD_GetHidGuid.argtypes = [ctypes.POINTER(GUID)]
hid.HidD_GetAttributes.argtypes = [wt.HANDLE, ctypes.POINTER(HIDD_ATTRIBUTES)]
hid.HidD_GetPreparsedData.argtypes = [wt.HANDLE, ctypes.POINTER(ctypes.c_void_p)]
hid.HidD_FreePreparsedData.argtypes = [ctypes.c_void_p]
hid.HidP_GetCaps.argtypes = [ctypes.c_void_p, ctypes.POINTER(HIDP_CAPS)]
hid.HidP_GetCaps.restype = ctypes.c_long
hid.HidD_SetFeature.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.ULONG]
hid.HidD_FlushQueue.argtypes = [wt.HANDLE]
k32.CreateFileW.restype = wt.HANDLE
k32.CreateFileW.argtypes = [wt.LPCWSTR, wt.DWORD, wt.DWORD, ctypes.c_void_p, wt.DWORD, wt.DWORD, wt.HANDLE]
k32.CreateEventW.restype = wt.HANDLE
k32.CreateEventW.argtypes = [ctypes.c_void_p, wt.BOOL, wt.BOOL, wt.LPCWSTR]
k32.ReadFile.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD), ctypes.POINTER(OVERLAPPED)]
k32.WriteFile.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD), ctypes.POINTER(OVERLAPPED)]
k32.WaitForSingleObject.argtypes = [wt.HANDLE, wt.DWORD]
k32.WaitForSingleObject.restype = wt.DWORD
k32.CancelIoEx.argtypes = [wt.HANDLE, ctypes.POINTER(OVERLAPPED)]
k32.GetOverlappedResult.argtypes = [wt.HANDLE, ctypes.POINTER(OVERLAPPED), ctypes.POINTER(wt.DWORD), wt.BOOL]
k32.ResetEvent.argtypes = [wt.HANDLE]
k32.CloseHandle.argtypes = [wt.HANDLE]


def _paths():
    guid = GUID()
    hid.HidD_GetHidGuid(ctypes.byref(guid))
    info = setupapi.SetupDiGetClassDevsW(ctypes.byref(guid), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE)
    out = []
    try:
        i = 0
        while True:
            ifd = SP_DEVICE_INTERFACE_DATA()
            ifd.cbSize = ctypes.sizeof(ifd)
            if not setupapi.SetupDiEnumDeviceInterfaces(info, None, ctypes.byref(guid), i, ctypes.byref(ifd)):
                return out
            i += 1
            need = wt.DWORD()
            setupapi.SetupDiGetDeviceInterfaceDetailW(info, ctypes.byref(ifd), None, 0, ctypes.byref(need), None)
            buf = ctypes.create_string_buffer(need.value)
            ctypes.c_uint32.from_buffer(buf).value = 8 if ctypes.sizeof(ctypes.c_void_p) == 8 else 6
            if setupapi.SetupDiGetDeviceInterfaceDetailW(info, ctypes.byref(ifd), buf, need, None, None):
                out.append(ctypes.wstring_at(ctypes.addressof(buf) + 4))
    finally:
        setupapi.SetupDiDestroyDeviceInfoList(info)


def find(vid, pid, usage_page=None):
    """Return (path, caps) of HID collections matching vid/pid (and usage page if given)."""
    tag = 'vid_%04x&pid_%04x' % (vid, pid)
    found = []
    for p in _paths():
        if tag not in p.lower():
            continue
        h = k32.CreateFileW(p, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, 0, None)
        if h in (None, INVALID_HANDLE):
            continue
        try:
            pp = ctypes.c_void_p()
            if not hid.HidD_GetPreparsedData(h, ctypes.byref(pp)):
                continue
            caps = HIDP_CAPS()
            hid.HidP_GetCaps(pp, ctypes.byref(caps))
            hid.HidD_FreePreparsedData(pp)
        finally:
            k32.CloseHandle(h)
        if usage_page is None or caps.UsagePage == usage_page:
            found.append((p, caps))
    return found


class Device:
    def __init__(self, path):
        self.path = path
        self.h = k32.CreateFileW(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, None,
                                 OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None)
        if self.h in (None, INVALID_HANDLE):
            raise OSError('could not open %s (error %d)' % (path, ctypes.get_last_error()))
        pp = ctypes.c_void_p()
        hid.HidD_GetPreparsedData(self.h, ctypes.byref(pp))
        self.caps = HIDP_CAPS()
        hid.HidP_GetCaps(pp, ctypes.byref(self.caps))
        hid.HidD_FreePreparsedData(pp)
        attr = HIDD_ATTRIBUTES()
        attr.Size = ctypes.sizeof(attr)
        hid.HidD_GetAttributes(self.h, ctypes.byref(attr))
        self.attr = attr
        self.ev = k32.CreateEventW(None, True, False, None)

    def close(self):
        k32.CloseHandle(self.ev)
        k32.CloseHandle(self.h)

    def _io(self, fn, buf, n, timeout_ms):
        ov = OVERLAPPED()
        ov.hEvent = self.ev
        k32.ResetEvent(self.ev)
        done = wt.DWORD()
        if not fn(self.h, buf, n, ctypes.byref(done), ctypes.byref(ov)):
            err = ctypes.get_last_error()
            if err != ERROR_IO_PENDING:
                raise OSError('HID I/O failed (error %d)' % err)
            if k32.WaitForSingleObject(self.ev, timeout_ms) != 0:
                k32.CancelIoEx(self.h, ctypes.byref(ov))
                k32.GetOverlappedResult(self.h, ctypes.byref(ov), ctypes.byref(done), True)
                return None
        k32.GetOverlappedResult(self.h, ctypes.byref(ov), ctypes.byref(done), True)
        return done.value

    def flush(self):
        hid.HidD_FlushQueue(self.h)

    def write_output(self, data, timeout_ms=5000):
        n = self.caps.OutputReportByteLength
        if len(data) > n - 1:
            raise ValueError('output report too long')
        buf = (ctypes.c_ubyte * n)()
        for i, b in enumerate(data):
            buf[1 + i] = b
        if self._io(k32.WriteFile, buf, n, timeout_ms) is None:
            raise TimeoutError('output report write timed out')

    def set_feature(self, data):
        n = self.caps.FeatureReportByteLength
        if len(data) > n - 1:
            raise ValueError('feature report too long')
        buf = (ctypes.c_ubyte * n)()
        for i, b in enumerate(data):
            buf[1 + i] = b
        if not hid.HidD_SetFeature(self.h, buf, n):
            raise OSError('feature report write failed (error %d)' % ctypes.get_last_error())

    def read_input(self, timeout_ms):
        n = self.caps.InputReportByteLength
        buf = ctypes.create_string_buffer(n)
        got = self._io(k32.ReadFile, buf, n, timeout_ms)
        return None if got is None else buf.raw[:got]


def wait_for(vid, pid, usage_page, timeout_s, gone=None):
    """Wait until vid:pid (usage page) is present and, if given, gone=(vid, pid) is absent."""
    end = time.monotonic() + timeout_s
    while time.monotonic() < end:
        hits = find(vid, pid, usage_page)
        if hits and not (gone and find(gone[0], gone[1])):
            return hits[0]
        time.sleep(0.1)
    return None
