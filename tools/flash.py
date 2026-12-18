"""Rival 600 firmware tool using SteelSeries' generic bootloader protocol (as GG's SSEdevice.dll FlashFirmwareGeneric).

python flash.py bl-info            enter the bootloader, read its ready byte and slot table, leave again (no writes)
python flash.py flash FILE         flash FILE (only the stock 2.52 image or the patched build are accepted)

Protocol (output/input reports 65 bytes, feature 525 bytes, report ID 0):
  app 1038:1724   02 00 10                        -> restarts into the bootloader (BKP->DR1 = 1)
  bootloader      22                              -> input report, byte 1 == 01 when ready
                  51                              -> slot table: 3 x {w0, max_size, w2, product, ~product} from byte 5
                  40 00 <slot>                    -> erase slot
                  41 00 <slot> 00 <off32> <0x200> <512 bytes> (feature, 524 + report ID = 525)
                                                  -> ack input report, per 512-byte block
                  42 00 <slot>                    -> STM32 CRC of the whole slot, then its complement
                                                     (checked against our own CRC before leaving)
                  01                              -> leave the bootloader, run the app
"""
import datetime
import hashlib
import os
import struct
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import hidwin  # noqa: E402

VID, APP_PID, APP_PRODUCT = 0x1038, 0x1724, 0x10381724
BL_PIDS = (0xB007, 0x1725)
USAGE_PAGE = 0xFFC0
BLOCK = 512
ALLOWED = {
    'd282628874d709b6148b62ae4e3bbf7bf764616f7566a3954edcb1c38be4e80d': 'stock 2.52 (GG firmware-rival-600-0x234.bin)',
    '7b068684382cdd18eb3431571dc4e12f790b5f4fa47e847844b229229225ce07': 'patched 2.52 lift-off fix (build_patch.py)',
    'c93a60b92261a22e681b302901e034d9bbdd8ea1d90772942761469ad699459e': 'patched 2.52 lift-off fix, patch level 1 (RF marker)',
}
LOG_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), 'logs')

log_file = None


def log(msg):
    line = '%s %s' % (datetime.datetime.now().strftime('%H:%M:%S.%f')[:-3], msg)
    print(line, flush=True)
    if log_file:
        log_file.write(line + '\n')
        log_file.flush()


def hexs(b, n=24):
    b = bytes(b)
    return b[:n].hex(' ') + (' ...' if len(b) > n else '')


def stm32_crc(data):
    crc = 0xFFFFFFFF
    for (w,) in struct.iter_unpack('<I', data):
        crc ^= w
        for _ in range(32):
            crc = ((crc << 1) ^ 0x04C11DB7) & 0xFFFFFFFF if crc & 0x80000000 else (crc << 1) & 0xFFFFFFFF
    return crc


def block_report(slot, index, image):
    """41 00 <slot> 00 <offset32> <size32> <512 data> (layout from GG FlashFirmwareGeneric/KLC: offset at
    report byte 5, size at 9, data at 13, 525 bytes with the report ID)."""
    chunk = image[index * BLOCK:(index + 1) * BLOCK].ljust(BLOCK, b'\0')
    rep = bytes([0x41, 0x00, slot, 0x00]) + struct.pack('<II', index * BLOCK, BLOCK) + chunk
    assert len(rep) == 524 and rep[4:8] == struct.pack('<I', index * BLOCK) and rep[12:] == chunk
    return rep


def expected_slot(image, slot_size):
    padded = image + b'\0' * (-len(image) % BLOCK)
    return padded + b'\xff' * (slot_size - len(padded))


def query(dev, data, timeout_ms=2000):
    dev.flush()
    dev.write_output(data)
    log('  -> %s' % hexs(data))
    r = dev.read_input(timeout_ms)
    log('  <- %s' % ('(no answer)' if r is None else hexs(r, 65)))
    return r


def open_app():
    hits = hidwin.find(VID, APP_PID, USAGE_PAGE)
    return hidwin.Device(hits[0][0]) if hits else None


def find_bootloader(timeout_s):
    end = time.monotonic() + timeout_s
    while time.monotonic() < end:
        for pid in BL_PIDS:
            hits = hidwin.find(VID, pid, USAGE_PAGE)
            if hits and not hidwin.find(VID, APP_PID):
                return pid, hits[0][0]
        time.sleep(0.1)
    return None, None


def app_version():
    dev = open_app()
    if not dev:
        return None
    try:
        dev.flush()
        dev.write_output([0x10, 0x00, 0x00])
        r = dev.read_input(1000)
        return None if r is None else r[1] | r[2] << 8
    finally:
        dev.close()


def enter_bootloader():
    for pid in BL_PIDS:
        hits = hidwin.find(VID, pid, USAGE_PAGE)
        if hits:
            log('already in the bootloader (1038:%04x)' % pid)
            return pid, hidwin.Device(hits[0][0])
    app = open_app()
    if not app:
        raise SystemExit('mouse not found (neither the app 1038:1724 nor a bootloader)')
    log('app 1038:1724 found, firmware version 0x%04x' % (app_version() or 0))
    log('sending enter-bootloader 02 00 10')
    try:
        app.write_output([0x02, 0x00, 0x10])
    finally:
        app.close()
    pid, path = find_bootloader(30)
    if not pid:
        raise SystemExit('bootloader did not appear within 30 s (unplug and replug the mouse to get the app back)')
    time.sleep(0.5)
    dev = hidwin.Device(path)
    c = dev.caps
    log('bootloader 1038:%04x up: usage page 0x%04x, input %d, output %d, feature %d bytes'
        % (pid, c.UsagePage, c.InputReportByteLength, c.OutputReportByteLength, c.FeatureReportByteLength))
    return pid, dev


def read_slots(dev):
    r = query(dev, [0x22])
    if not r or len(r) < 2 or r[1] != 0x01:
        raise RuntimeError('bootloader not ready (22 -> %s)' % (hexs(r) if r else 'nothing'))
    r = query(dev, [0x51])
    if not r or len(r) < 65:
        raise RuntimeError('no slot table')
    slots = []
    for i in range(3):
        w0, size, w2, prod, nprod = struct.unpack_from('<5I', r, 5 + 20 * i)
        ok = prod == (~nprod & 0xFFFFFFFF)
        slots.append((i + 1, w0, size, w2, prod, ok))
        log('  slot %d: w0 0x%08x  max size 0x%08x (%d)  w2 0x%08x  product 0x%08x  %s'
            % (i + 1, w0, size, size, w2, prod, 'valid' if ok else 'check word mismatch'))
    return slots


def leave(dev):
    log('sending leave-bootloader 01')
    try:
        dev.write_output([0x01])
    except Exception as e:  # the device may drop off the bus mid-write
        log('  (write ended with %s)' % e)
    dev.close()
    end = time.monotonic() + 30
    while time.monotonic() < end:
        if hidwin.find(VID, APP_PID, USAGE_PAGE):
            time.sleep(1.0)
            v = app_version()
            log('app 1038:1724 is back, firmware version %s' % ('0x%04x' % v if v is not None else 'unknown'))
            return v
        time.sleep(0.2)
    log('app did not come back within 30 s')
    return None


def check_caps(dev):
    c = dev.caps
    if (c.OutputReportByteLength, c.InputReportByteLength, c.FeatureReportByteLength) != (65, 65, 525):
        raise RuntimeError('unexpected bootloader report sizes %d/%d/%d (want 65/65/525)'
                           % (c.OutputReportByteLength, c.InputReportByteLength, c.FeatureReportByteLength))


def bl_info():
    pid, dev = enter_bootloader()
    try:
        check_caps(dev)
        read_slots(dev)
    finally:
        leave(dev)


def flash(path):
    image = open(path, 'rb').read()
    digest = hashlib.sha256(image).hexdigest()
    what = ALLOWED.get(digest)
    if what is None:
        raise SystemExit('refusing %s: sha256 %s is not an accepted image' % (path, digest))
    log('image %s: %d bytes, sha256 %s (%s)' % (path, len(image), digest, what))
    pid, dev = enter_bootloader()
    try:
        check_caps(dev)
        slots = read_slots(dev)
        match = [s for s in slots if s[5] and s[4] == APP_PRODUCT]
        if len(match) != 1:
            raise RuntimeError('no unique valid slot for product 0x%08x' % APP_PRODUCT)
        slot, _, max_size, _, _, _ = match[0]
        if len(image) > max_size:
            raise RuntimeError('image (%d bytes) larger than slot %d (%d bytes)' % (len(image), slot, max_size))
    except Exception:
        leave(dev)
        raise
    want = stm32_crc(expected_slot(image, max_size))
    log('expected slot CRC after writing: %08x (complement %08x)' % (want, ~want & 0xFFFFFFFF))
    log('erasing slot %d' % slot)
    dev.flush()
    dev.write_output([0x40, 0x00, slot])
    time.sleep(4.0)
    dev.flush()
    blocks = (len(image) + BLOCK - 1) // BLOCK
    log('writing %d blocks of %d bytes' % (blocks, BLOCK))
    t0 = time.monotonic()
    for i in range(blocks):
        dev.flush()
        dev.set_feature(block_report(slot, i, image))
        ack = dev.read_input(3000)
        if ack is None:
            raise RuntimeError('no acknowledgement for block %d; staying in the bootloader (run again)' % i)
        if i < 2 or i == blocks - 1:
            log('  block %3d @0x%05x ack %s' % (i, i * BLOCK, hexs(ack, 16)))
    log('wrote %d blocks in %.2f s' % (blocks, time.monotonic() - t0))
    log('finishing (42)')
    r = query(dev, [0x42, 0x00, slot], 5000)
    got = struct.unpack_from('<II', r, 1) if r and len(r) >= 9 else None
    if not got or got[0] != want or got[1] != (~want & 0xFFFFFFFF):
        dev.close()
        raise SystemExit('slot CRC mismatch (bootloader %s, expected %08x): NOT leaving the bootloader; '
                         'the mouse stays in recovery mode, nothing is lost, run again'
                         % ('%08x/%08x' % got if got else 'no answer', want))
    log('slot CRC matches (%08x): image verified in flash' % want)
    time.sleep(0.1)
    v = leave(dev)
    if v != 0x0234:
        raise SystemExit('after flashing the app did not report version 0x0234; '
                         'hold left + right + CPI while plugging in and flash the stock image')
    log('done')


def main():
    global log_file
    os.makedirs(LOG_DIR, exist_ok=True)
    log_file = open(os.path.join(LOG_DIR, 'flash-%s.log' % datetime.datetime.now().strftime('%Y%m%d-%H%M%S')), 'w')
    if len(sys.argv) >= 2 and sys.argv[1] == 'bl-info':
        bl_info()
    elif len(sys.argv) == 3 and sys.argv[1] == 'flash':
        flash(sys.argv[2])
    else:
        raise SystemExit(__doc__)


if __name__ == '__main__':
    main()
