"""Rival 600 lift-off (depth) sensor logger.

python depthlog.py probe          firmware version, lift-off settings, depth register dump, a few live reads
python depthlog.py log [--hz 20]  live view + CSV log; keys: f = freeze happening now (mark + register dump),
                                  m = mark, q = quit
python depthlog.py liftoff off|on [low high]   turn the lift-off sensor's motion cut on or off (not saved:
                                  a replug, or GG applying its settings, puts the saved setting back)
python depthlog.py recal          restart the lift-off calibration (same as holding CPI for 2 s)

probe and log only send read commands: 0x10 (version), 0x99 (lift-off settings), 0x97 (depth reg 0x10),
0x98 with rw=1 (read one depth register). liftoff sends 0x96, recal sends 0x9A; nothing is ever saved.
"""
import argparse
import ctypes
import ctypes.wintypes as wt
import csv
import datetime
import msvcrt
import os
import statistics
import sys
import time

VID, PID, IFACE = 0x1038, 0x1724, 0
LOG_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), 'logs')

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


class OVERLAPPED(ctypes.Structure):
    _fields_ = [('Internal', ctypes.c_size_t), ('InternalHigh', ctypes.c_size_t), ('Offset', wt.DWORD),
                ('OffsetHigh', wt.DWORD), ('hEvent', wt.HANDLE)]


class POINT(ctypes.Structure):
    _fields_ = [('x', wt.LONG), ('y', wt.LONG)]


k32 = ctypes.WinDLL('kernel32', use_last_error=True)
hid = ctypes.WinDLL('hid')
setupapi = ctypes.WinDLL('setupapi', use_last_error=True)
user32 = ctypes.WinDLL('user32')

setupapi.SetupDiGetClassDevsW.restype = ctypes.c_void_p
setupapi.SetupDiGetClassDevsW.argtypes = [ctypes.POINTER(GUID), wt.LPCWSTR, ctypes.c_void_p, wt.DWORD]
setupapi.SetupDiEnumDeviceInterfaces.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(GUID), wt.DWORD,
                                                 ctypes.POINTER(SP_DEVICE_INTERFACE_DATA)]
setupapi.SetupDiGetDeviceInterfaceDetailW.argtypes = [ctypes.c_void_p, ctypes.POINTER(SP_DEVICE_INTERFACE_DATA),
                                                      ctypes.c_void_p, wt.DWORD, ctypes.POINTER(wt.DWORD),
                                                      ctypes.c_void_p]
setupapi.SetupDiDestroyDeviceInfoList.argtypes = [ctypes.c_void_p]
hid.HidD_GetHidGuid.argtypes = [ctypes.POINTER(GUID)]
hid.HidD_GetPreparsedData.argtypes = [wt.HANDLE, ctypes.POINTER(ctypes.c_void_p)]
hid.HidD_FreePreparsedData.argtypes = [ctypes.c_void_p]
hid.HidP_GetCaps.argtypes = [ctypes.c_void_p, ctypes.POINTER(HIDP_CAPS)]
hid.HidP_GetCaps.restype = ctypes.c_long
hid.HidD_SetOutputReport.argtypes = [wt.HANDLE, ctypes.c_void_p, wt.ULONG]
hid.HidD_FlushQueue.argtypes = [wt.HANDLE]
hid.HidD_SetNumInputBuffers.argtypes = [wt.HANDLE, wt.ULONG]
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
user32.GetCursorPos.argtypes = [ctypes.POINTER(POINT)]


def find_path():
    guid = GUID()
    hid.HidD_GetHidGuid(ctypes.byref(guid))
    info = setupapi.SetupDiGetClassDevsW(ctypes.byref(guid), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE)
    want = 'vid_%04x&pid_%04x&mi_%02d' % (VID, PID, IFACE)
    try:
        i = 0
        while True:
            ifd = SP_DEVICE_INTERFACE_DATA()
            ifd.cbSize = ctypes.sizeof(ifd)
            if not setupapi.SetupDiEnumDeviceInterfaces(info, None, ctypes.byref(guid), i, ctypes.byref(ifd)):
                return None
            i += 1
            need = wt.DWORD()
            setupapi.SetupDiGetDeviceInterfaceDetailW(info, ctypes.byref(ifd), None, 0, ctypes.byref(need), None)
            buf = ctypes.create_string_buffer(need.value)
            ctypes.c_uint32.from_buffer(buf).value = 8 if ctypes.sizeof(ctypes.c_void_p) == 8 else 6
            if not setupapi.SetupDiGetDeviceInterfaceDetailW(info, ctypes.byref(ifd), buf, need, None, None):
                continue
            path = ctypes.wstring_at(ctypes.addressof(buf) + 4)
            if want in path.lower():
                return path
    finally:
        setupapi.SetupDiDestroyDeviceInfoList(info)


class Mouse:
    def __init__(self):
        path = find_path()
        if not path:
            raise SystemExit('Rival 600 config interface not found (1038:1724 interface 0). Is the mouse plugged in?')
        self.h = k32.CreateFileW(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, None,
                                 OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None)
        if self.h in (None, INVALID_HANDLE):
            raise SystemExit('could not open the mouse config interface (error %d)' % ctypes.get_last_error())
        pp = ctypes.c_void_p()
        hid.HidD_GetPreparsedData(self.h, ctypes.byref(pp))
        caps = HIDP_CAPS()
        hid.HidP_GetCaps(pp, ctypes.byref(caps))
        hid.HidD_FreePreparsedData(pp)
        self.caps = caps
        self.inlen = caps.InputReportByteLength
        self.outlen = caps.OutputReportByteLength
        self.ev = k32.CreateEventW(None, True, False, None)
        hid.HidD_SetNumInputBuffers(self.h, 64)

    def close(self):
        k32.CloseHandle(self.ev)
        k32.CloseHandle(self.h)

    def send(self, data):
        buf = (ctypes.c_ubyte * self.outlen)()
        for i, b in enumerate(data):
            buf[1 + i] = b
        if not hid.HidD_SetOutputReport(self.h, buf, self.outlen):
            raise OSError('output report failed (error %d)' % ctypes.get_last_error())

    def read(self, timeout_ms):
        buf = ctypes.create_string_buffer(self.inlen)
        ov = OVERLAPPED()
        ov.hEvent = self.ev
        k32.ResetEvent(self.ev)
        n = wt.DWORD()
        if not k32.ReadFile(self.h, buf, self.inlen, ctypes.byref(n), ctypes.byref(ov)):
            err = ctypes.get_last_error()
            if err != ERROR_IO_PENDING:
                raise OSError('read failed (error %d)' % err)
            if k32.WaitForSingleObject(self.ev, timeout_ms) != 0:
                k32.CancelIoEx(self.h, ctypes.byref(ov))
                k32.GetOverlappedResult(self.h, ctypes.byref(ov), ctypes.byref(n), True)
                return None
        k32.GetOverlappedResult(self.h, ctypes.byref(ov), ctypes.byref(n), True)
        return buf.raw[1:n.value]

    def request(self, data, timeout_ms=150):
        hid.HidD_FlushQueue(self.h)
        self.send(data)
        return self.read(timeout_ms)

    def version(self):
        r = self.request([0x10, 0x00, 0x00])
        return None if r is None else r[0] | r[1] << 8

    def liftoff_settings(self):
        r = self.request([0x99, 0x00])
        return None if r is None else (r[0], r[1], r[2])

    def prox(self):
        r = self.request([0x97])
        return None if r is None else r[0]

    def depth_reg(self, reg):
        r = self.request([0x98, 0x00, 0x01, reg, 0x00])
        return None if r is None else r[0]


def cursor():
    p = POINT()
    user32.GetCursorPos(ctypes.byref(p))
    return p.x, p.y


def dump(m, regs=range(0x20), watch_cursor=False):
    out = []
    for reg in regs:
        before = cursor()
        v = m.depth_reg(reg)
        moved = None
        if watch_cursor:
            time.sleep(0.15)
            after = cursor()
            moved = abs(after[0] - before[0]) + abs(after[1] - before[1])
        out.append((reg, v, moved))
    return out


def fmt_dump(rows):
    parts = []
    for reg, v, moved in rows:
        s = '%02x=%s' % (reg, '--' if v is None else '%02x' % v)
        if moved:
            s += '(cursor +%d)' % moved
        parts.append(s)
    return ' '.join(parts)


def probe():
    m = Mouse()
    c = m.caps
    print('HID caps: usage page 0x%04x usage 0x%04x, input %d, output %d, feature %d bytes'
          % (c.UsagePage, c.Usage, c.InputReportByteLength, c.OutputReportByteLength, c.FeatureReportByteLength))
    v = m.version()
    print('firmware version:', 'no answer' if v is None else '0x%04x' % v)
    if v is None:
        raise SystemExit('no answer to the version query; stopping before sending anything else')
    s = m.liftoff_settings()
    print('lift-off settings (enable, low, high):', s)
    print('live depth reading (0x97), 10 reads:', [m.prox() for _ in range(10)])
    print('depth reg 0x10 via 0x98, 5 reads:', [m.depth_reg(0x10) for _ in range(5)])
    print('depth registers 00-1f:', fmt_dump(dump(m)))
    m.close()


def log(hz, minutes):
    m = Mouse()
    os.makedirs(LOG_DIR, exist_ok=True)
    stamp = datetime.datetime.now().strftime('%Y%m%d-%H%M%S')
    path = os.path.join(LOG_DIR, 'depth-%s.csv' % stamp)
    f = open(path, 'w', newline='')
    w = csv.writer(f)
    w.writerow(['time', 't', 'prox', 'reg05', 'cur_x', 'cur_y', 'note'])
    t0 = time.perf_counter()

    def row(prox, reg5, note=''):
        x, y = cursor()
        w.writerow([datetime.datetime.now().isoformat(timespec='milliseconds'), '%.3f' % (time.perf_counter() - t0),
                    '' if prox is None else prox, '' if reg5 is None else reg5, x, y, note])

    v = m.version()
    s = m.liftoff_settings()
    base = dump(m)
    head = 'version 0x%04x, lift-off settings (enable, low, high) %s' % (v or 0, s)
    row(None, None, head)
    row(None, None, 'regs ' + fmt_dump(base))
    regs = dict((r, v) for r, v, _ in base)
    print('logging to', path)
    print(head)
    print('depth regs:', fmt_dump(base))
    print('keys: f = it is frozen right now (keep wiggling the mouse for ~6 s), m = mark, q = quit')
    print('one line per second: depth reading avg [min-max], reads with no answer (calibrating), reg 05, cursor movement')

    period = 1.0 / hz
    reg5 = regs.get(5)
    sec = []
    busy = 0
    last_cur = cursor()
    moved = 0
    next_sec = time.perf_counter() + 1
    end = time.perf_counter() + minutes * 60
    try:
        while time.perf_counter() < end:
            t = time.perf_counter()
            p = m.prox()
            if p is None:
                busy += 1
            else:
                sec.append(p)
            cur = cursor()
            moved += abs(cur[0] - last_cur[0]) + abs(cur[1] - last_cur[1])
            last_cur = cur
            row(p, None, '' if p is not None else 'no answer')
            if t >= next_sec:
                next_sec += 1
                r5 = m.depth_reg(5)
                note = ''
                if r5 is not None and r5 != reg5:
                    note = 'reg05 %s -> %02x (calibration step)' % ('--' if reg5 is None else '%02x' % reg5, r5)
                    reg5 = r5
                row(None, r5, note)
                if sec:
                    line = '%s  depth %5.1f [%3d-%3d] n%-3d busy %-3d reg05 %s  cursor %5dpx %s' % (
                        datetime.datetime.now().strftime('%H:%M:%S'), statistics.mean(sec), min(sec), max(sec),
                        len(sec), busy, '--' if r5 is None else '%02x' % r5, moved, note)
                else:
                    line = '%s  depth no answers (busy %d) reg05 %s  cursor %5dpx %s' % (
                        datetime.datetime.now().strftime('%H:%M:%S'), busy, '--' if r5 is None else '%02x' % r5,
                        moved, note)
                print(line)
                sec, busy, moved = [], 0, 0
                f.flush()
            while msvcrt.kbhit():
                k = msvcrt.getwch().lower()
                if k == 'q':
                    raise KeyboardInterrupt
                if k == 'm':
                    row(None, None, 'MARK')
                    print('-- mark --')
                if k == 'f':
                    print('-- FREEZE marked, dumping registers; keep wiggling the mouse --')
                    row(None, None, 'FREEZE')
                    rows = dump(m, watch_cursor=True)
                    row(None, None, 'freeze regs ' + fmt_dump(rows))
                    print('freeze regs:', fmt_dump(rows))
                    back = [r for r, _, mv in rows if mv]
                    print('cursor moved during the dump after reading:', ' '.join('%02x' % r for r in back) or 'none')
                    f.flush()
            dt = period - (time.perf_counter() - t)
            if dt > 0:
                time.sleep(dt)
    except KeyboardInterrupt:
        pass
    finally:
        f.close()
        m.close()
        print('saved', path)


def liftoff(args):
    if not args or args[0] not in ('on', 'off'):
        raise SystemExit('usage: depthlog.py liftoff off|on [low high]')
    m = Mouse()
    cur = m.liftoff_settings()
    if cur is None:
        raise SystemExit('no answer to the settings query; nothing sent')
    low, high = (int(args[1]), int(args[2])) if len(args) == 3 else (cur[1], cur[2])
    if not (0 <= low <= high <= 255):
        raise SystemExit('low and high must be 0-255 with low <= high')
    m.send([0x96, 0x00, 1 if args[0] == 'on' else 0, low, high])
    time.sleep(0.2)
    print('lift-off was (enable, low, high) %s, now %s' % (cur, m.liftoff_settings()))
    m.close()


def recal():
    m = Mouse()
    m.send([0x9A])
    print('calibration restarted: move the mouse around on the pad for a few seconds')
    m.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('mode', choices=['probe', 'log', 'liftoff', 'recal'])
    ap.add_argument('args', nargs='*')
    ap.add_argument('--hz', type=float, default=20)
    ap.add_argument('--minutes', type=float, default=120)
    a = ap.parse_args()
    if a.mode == 'probe':
        probe()
    elif a.mode == 'log':
        log(a.hz, a.minutes)
    elif a.mode == 'liftoff':
        liftoff(a.args)
    else:
        recal()


if __name__ == '__main__':
    main()
