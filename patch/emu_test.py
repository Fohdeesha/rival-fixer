"""Run the stock and patched firmware's lift-off code in Unicorn against a model of the depth sensor, and
their version reply (command 0x10) through to the USB packet memory.

usage: emu_test.py STOCK.bin PATCHED.bin
"""
import random
import struct
import sys

from unicorn import UC_ARCH_ARM, UC_HOOK_CODE, UC_MODE_THUMB, Uc
from unicorn.arm_const import (UC_ARM_REG_LR, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R2, UC_ARM_REG_R3,
                               UC_ARM_REG_R4, UC_ARM_REG_R11, UC_ARM_REG_SP)

BASE = 0x0800A000
FP = 0x200015E0
SP = 0x2000A000
GPIOD_IDR = 0x40011408
I2C_WRITE, I2C_READ, DELAY_US = 0x0800D000, 0x0800D0F0, 0x0800A32C
DEPTH_READ_REG = 0x0800A364
CAL_ENTRY, CAL_EXIT = 0x08013002, 0x080114A8
GATE_TEST, DROP, PASS = 0x08013456, 0x080122A4, 0x08011E3A
RET_MAGIC = 0x08000100
WD = 0x20004F00
VERSION_HANDLER, DISPATCH_DONE = 0x0800F794, 0x0800E2D2
PMA = 0x40006000
EP1_ADDR_TX, EP1_COUNT_TX, EP1_BUF = 0x10, 0x14, 0x80
REPLY, SELECTOR = 0x5FC, 0x25A
SUM, TARGET, TOL, REG5, COUNT, BMAX, BMIN, CAL, RECAL = 0x7D8, 0x7DC, 0x7DD, 0x7DE, 0x7DF, 0x7E0, 0x7E1, 0x7E2, 0x6A4


class Sensor:
    """spike_p: chance per sample that a tilt glint starts; it lasts burst samples (1..burst), each reading
    a random 100..255; fail_p: chance an I2C read fails and leaves the buffer untouched."""

    def __init__(self, gain, noise, spike_p=0.0, fail_p=0.0, seed=1, burst=1):
        self.regs = {0x05: 0x0F}
        self.ptr = 0
        self.gain, self.noise, self.spike_p, self.fail_p, self.burst = gain, noise, spike_p, fail_p, burst
        self.rng = random.Random(seed)
        self.reads = self.fails = self.spikes = 0
        self.in_burst = 0

    def reading(self):
        if self.in_burst == 0 and self.rng.random() < self.spike_p:
            self.in_burst = self.rng.randint(1, self.burst)
        if self.in_burst:
            self.in_burst -= 1
            self.spikes += 1
            return self.rng.randint(100, 255)
        v = self.gain(self.regs[0x05]) + self.rng.gauss(0, self.noise)
        return max(0, min(255, int(round(v))))


class Emu:
    def __init__(self, image, sensor):
        self.uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB)
        self.uc.mem_map(0x08000000, 0x40000)
        self.uc.mem_write(BASE, image)
        self.uc.mem_map(0x20000000, 0xC000)
        self.uc.mem_map(0x40000000, 0x30000)
        self.s = sensor
        self.exits = set()
        self.uc.hook_add(UC_HOOK_CODE, self.hook)

    def ret(self):
        self.uc.reg_write(UC_ARM_REG_PC, self.uc.reg_read(UC_ARM_REG_LR))

    def hook(self, uc, addr, size, _):
        if addr == I2C_WRITE:
            buf, n = uc.reg_read(UC_ARM_REG_R2), uc.reg_read(UC_ARM_REG_R3)
            data = uc.mem_read(buf, n) if n else b''
            if n >= 1:
                self.s.ptr = data[0]
            if n == 2:
                self.s.regs[data[0]] = data[1]
            uc.reg_write(UC_ARM_REG_R0, 0)
            self.ret()
        elif addr == I2C_READ:
            buf = uc.reg_read(UC_ARM_REG_R2)
            self.s.reads += 1
            if self.s.rng.random() < self.s.fail_p:
                self.s.fails += 1
            elif self.s.ptr == 0x10:
                uc.mem_write(buf, bytes([self.s.reading()]))
            else:
                uc.mem_write(buf, bytes([self.s.regs.get(self.s.ptr, 0)]))
            uc.reg_write(UC_ARM_REG_R0, 0)
            self.ret()
        elif addr == DELAY_US:
            self.ret()
        elif addr in self.exits:
            uc.emu_stop()

    def b(self, off, v=None):
        if v is None:
            return self.uc.mem_read(FP + off, 1)[0]
        self.uc.mem_write(FP + off, bytes([v & 0xFF]))

    def start_calibration(self):
        self.uc.mem_write(FP + SUM, b'\0\0\0\0')
        for off, v in ((COUNT, 0), (BMAX, 0), (BMIN, 0xFF), (CAL, 0), (TARGET, 0x7D), (TOL, 3)):
            self.b(off, v)
        self.b(REG5, self.s.regs[0x05])

    def tick(self):
        self.exits = {CAL_EXIT}
        self.uc.reg_write(UC_ARM_REG_SP, SP)
        self.uc.reg_write(UC_ARM_REG_R11, FP)
        self.uc.reg_write(UC_ARM_REG_R3, 0)
        self.uc.emu_start(CAL_ENTRY | 1, 0, count=100000)

    def gate(self, pd2, dx, dy):
        self.exits = {DROP, PASS}
        self.uc.mem_write(GPIOD_IDR, struct.pack('<I', 4 if pd2 else 0))
        self.uc.reg_write(UC_ARM_REG_SP, SP)
        self.uc.reg_write(UC_ARM_REG_R11, FP)
        self.uc.reg_write(UC_ARM_REG_R2, dy & 0xFFFFFFFF)
        self.uc.reg_write(UC_ARM_REG_R3, dx & 0xFFFFFFFF)
        self.uc.emu_start(GATE_TEST | 1, 0, count=1000)
        return 'drop' if self.uc.reg_read(UC_ARM_REG_PC) == DROP else 'pass'

    def version_reply(self, selector):
        self.exits = {DISPATCH_DONE}
        self.uc.mem_write(FP + REPLY, bytes(32))
        self.uc.mem_write(PMA, bytes(0x200))
        self.uc.mem_write(PMA + EP1_ADDR_TX, struct.pack('<H', EP1_BUF))
        self.b(SELECTOR, selector)
        self.uc.reg_write(UC_ARM_REG_SP, SP)
        self.uc.reg_write(UC_ARM_REG_R4, FP)
        self.uc.emu_start(VERSION_HANDLER | 1, 0, count=1000)
        if self.uc.reg_read(UC_ARM_REG_PC) != DISPATCH_DONE:
            raise SystemExit('version handler did not return to the dispatcher')
        count = struct.unpack('<H', self.uc.mem_read(PMA + EP1_COUNT_TX, 2))[0]
        return b''.join(bytes(self.uc.mem_read(PMA + 2 * EP1_BUF + 4 * i, 2)) for i in range(16)), count

    def depth_read(self, reg, stack_fill):
        self.exits = {RET_MAGIC}
        self.uc.mem_write(SP - 0x40, bytes([stack_fill]) * 0x40)
        self.uc.reg_write(UC_ARM_REG_SP, SP)
        self.uc.reg_write(UC_ARM_REG_R0, reg)
        self.uc.reg_write(UC_ARM_REG_LR, RET_MAGIC | 1)
        self.uc.emu_start(DEPTH_READ_REG | 1, 0, count=1000)
        return self.uc.reg_read(UC_ARM_REG_R0) & 0xFF


def run_cal(image, sensor, ticks):
    e = Emu(image, sensor)
    e.start_calibration()
    wraps = 0
    prev = e.b(REG5)
    done_at = None
    for t in range(ticks):
        e.tick()
        r5 = e.b(REG5)
        if prev - r5 > 128:
            wraps += 1
        prev = r5
        if e.b(CAL) and done_at is None:
            done_at = t
            break
    surface = [sensor.gain(e.b(REG5)) for _ in range(1)][0]
    return {'calibrated': bool(e.b(CAL)), 'at_tick': done_at, 'reg05': e.b(REG5), 'wraps': wraps,
            'pad_reading_then': round(surface, 1), 'reads': sensor.reads, 'fails': sensor.fails, 'spikes': sensor.spikes}


def main():
    stock = open(sys.argv[1], 'rb').read()
    patched = open(sys.argv[2], 'rb').read()
    ok = True

    def expect(cond, msg):
        nonlocal ok
        print('  %s %s' % ('PASS' if cond else 'FAIL', msg))
        ok = ok and cond

    def pad(r5):
        return r5 * 0.75

    def desk(r5):
        return 6 + r5 * 0.35

    ticks = 200000
    print('calibration, 200000 motion ticks max (2 ms each = 400 s of moving the mouse):')
    def noisy_pad(r5):
        return r5 * 0.75

    scen = [
        ('mousepad, clean', pad, 2.0, 0.0, 0.0, 1),
        ('mousepad, 1% tilt spikes, 2% failed reads', pad, 2.0, 0.01, 0.02, 1),
        ('mousepad, noisy (sd 6), 2% glint bursts <=15, 5% fails', noisy_pad, 6.0, 0.02, 0.05, 15),
        ('glossy desk (max ~95), clean', desk, 3.0, 0.0, 0.0, 1),
        ('glossy desk, 0.2% tilt spikes', desk, 3.0, 0.002, 0.0, 1),
        ('glossy desk, 1% tilt spikes, 2% failed reads', desk, 3.0, 0.01, 0.02, 1),
        ('glossy desk, 3% spikes, 5% failed reads', desk, 3.0, 0.03, 0.05, 1),
        ('glossy desk, 1% glint bursts <=15 samples', desk, 3.0, 0.01, 0.0, 15),
        ('glossy desk, 3% glint bursts <=30 samples, 5% fails', desk, 5.0, 0.03, 0.05, 30),
    ]
    for name, gain, noise, sp, fp, burst in scen:
        for label, img in (('stock  ', stock), ('patched', patched)):
            for seed in ((7,) if label == 'stock  ' else (7, 11, 23)):
                res = run_cal(img, Sensor(gain, noise, sp, fp, seed=seed, burst=burst), ticks)
                print('  %-56s %s seed %2d %s' % (name, label, seed, res))
                if label == 'patched':
                    expect(res['wraps'] == 0, 'patched: register 0x05 never wraps')
                    if gain is not desk:
                        expect(res['calibrated'] and 119 <= res['pad_reading_then'] <= 131,
                               'patched: calibrates with the pad reading at target (125 +/- 6)')
                    else:
                        safe = (not res['calibrated']) or res['pad_reading_then'] >= 85
                        expect(safe, 'patched: on the desk it either never calibrates or only where the flat desk '
                                     'reads above the "near" threshold (85), so the cut cannot fire on the desk '
                                     '(calibrated=%s, reg05=0x%02x, desk reads %.1f)'
                               % (res['calibrated'], res['reg05'], res['pad_reading_then']))

    print('calibrated on a pad, then moved onto the glossy desk:')
    s = Sensor(pad, 2.0, seed=5)
    e = Emu(patched, s)
    e.start_calibration()
    for _ in range(ticks):
        e.tick()
        if e.b(CAL):
            break
    r5 = e.b(REG5)
    print('  pad calibration ended at reg05 0x%02x; desk would read %.0f there (threshold 81)' % (r5, desk(r5)))
    e.uc.mem_write(WD, b'\0\0')
    e.b(RECAL, 0)
    events = 0
    while not e.b(RECAL) and events < 5000:
        e.gate(desk(r5) < 81, 2, 1)
        events += 1
    expect(e.b(RECAL) == 1, 'safety net asks for recalibration after %d dropped moves' % events)
    s.gain = desk
    e.start_calibration()
    for _ in range(ticks):
        e.tick()
    expect(not e.b(CAL) and e.b(REG5) == 0xFF, 'the recalibration on the desk never finishes: lift cut stays off')

    print('depth_read_reg with a failed I2C read (stack pre-filled with 0xAA):')
    for label, img in (('stock  ', stock), ('patched', patched)):
        e = Emu(img, Sensor(pad, 0, 0, 1.0))
        v = e.depth_read(0x10, 0xAA)
        print('  %s returns 0x%02x' % (label, v))
        if label == 'patched':
            expect(v == 0, 'patched: failed read returns 0')
    e = Emu(patched, Sensor(pad, 0, 0, 0.0))
    e.s.regs[0x05] = 0x99
    expect(e.depth_read(0x05, 0xAA) == 0x99, 'patched: a good read still returns the register value')

    print('lift gate with the depth sensor stuck on "lifted":')
    e = Emu(patched, Sensor(pad, 0))
    e.uc.mem_write(WD, b'\0\0')
    e.b(RECAL, 0)
    res = [e.gate(True, 3, -2) for _ in range(999)]
    expect(all(r == 'drop' for r in res) and e.b(RECAL) == 0, '999 moving events while "lifted": dropped, no recalibration yet')
    expect(e.gate(True, 3, -2) == 'drop' and e.b(RECAL) == 1, '1000th: recalibration requested (flag +0x6A4 = 1)')
    expect(struct.unpack('<H', e.uc.mem_read(WD, 2))[0] == 0, 'counter cleared after the request')
    e.b(RECAL, 0)
    for _ in range(500):
        e.gate(True, 1, 0)
    expect(e.gate(False, 1, 0) == 'pass' and struct.unpack('<H', e.uc.mem_read(WD, 2))[0] == 0,
           'sensor back to "near": motion passes and the counter clears')
    for _ in range(5000):
        e.gate(True, 0, 0)
    expect(e.b(RECAL) == 0 and struct.unpack('<H', e.uc.mem_read(WD, 2))[0] == 0,
           'no motion while "lifted" (mouse held in the air): never counts')
    es = Emu(stock, Sensor(pad, 0))
    expect(es.gate(True, 3, -2) == 'drop' and es.gate(False, 3, -2) == 'pass', 'stock gate behaves the same way per event')

    print('version reply (10 00 00), as the 32-byte USB packet:')
    for label, img in (('stock  ', stock), ('patched', patched)):
        pkt, count = Emu(img, Sensor(pad, 0)).version_reply(0)
        print('  %s %s (count %d)' % (label, pkt.hex(' '), count))
        expect(count == 32, '%s: 32-byte reply queued on endpoint 1' % label.strip())
        if label == 'stock  ':
            expect(pkt == bytes([0x34, 0x02]) + bytes(30), 'stock: version 0x0234, rest zero')
        else:
            expect(pkt == bytes([0x34, 0x02, 0x52, 0x46, 0x01]) + bytes(27),
                   'patched: version 0x0234 (what GG reads), then "RF" and patch level 1, rest zero')
        none, count = Emu(img, Sensor(pad, 0)).version_reply(1)
        expect(none == bytes(32) and count == 0, '%s: a nonzero selector (10 00 01) still sends nothing' % label.strip())

    print('ALL PASS' if ok else 'SOME TESTS FAILED')
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    main()
