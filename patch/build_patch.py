"""Build the patched Rival 600 firmware (stock 2.52 / 0x0234 -> patched).

Fixes the lift-off (depth) sensor calibration so it can never lock the cursor:
  1. calibration judges each 10-sample batch by its trimmed mean (min and max dropped), resets the batch
     statistics every time, clamps register 0x05 at 0x00/0xFF instead of wrapping, and only finishes after
     STREAK_NEEDED batches in a row land inside target +/- tolerance (stock: one stray sample could finish it
     at any setting);
  2. depth_read_reg returns 0 when the I2C read fails (stock: an uninitialised stack byte);
  3. if the depth sensor reports "lifted" while the main sensor keeps reporting motion for WATCHDOG_LIMIT
     motion events, calibration restarts (same as holding CPI for 2 s); the counter clears whenever the
     depth sensor reports "near".
  4. the firmware version reply (command 0x10) also carries a marker after the version: bytes 2-3 "RF",
     byte 4 the patch level, so a tool can tell this image from stock without rebooting the mouse. GG reads
     only bytes 0-1.

usage: build_patch.py STOCK.bin OUT.bin
"""
import hashlib
import struct
import sys

from capstone import CS_ARCH_ARM, CS_MODE_MCLASS, CS_MODE_THUMB, Cs
from keystone import KS_ARCH_ARM, KS_MODE_THUMB, Ks

BASE = 0x0800A000
STOCK_SHA256 = 'd282628874d709b6148b62ae4e3bbf7bf764616f7566a3954edcb1c38be4e80d'  # firmware-rival-600-0x234.bin
STOCK_SIZE = 47704

I2C2 = 0x40005800
I2C_WRITE = 0x0800D000
I2C_READ = 0x0800D0F0
DELAY_US = 0x0800A32C
DEPTH_READ_REG = 0x0800A364
CAL_ENTRY = 0x08013002
CAL_EXIT = 0x080114A8
GATE_DROP_BRANCH = 0x0801345C
GATE_PASS_BRANCH = 0x08013460
DROP = 0x080122A4
PASS = 0x08011E3A
WATCHDOG_CNT = 0x20004F00
WATCHDOG_LIMIT = 1000
VERSION_REPLY = 0x0800F79E
VERSION_REPLY_RET = 0x0800F7A2
MARKER = 0x4652
PATCH_LEVEL = 1

# state block offsets (fp = 0x200015E0 in main); 0x7D8 was a 32-bit timeout counter that is zeroed at every
# calibration start but never incremented: its low half now holds the batch sum, its top byte the streak of
# consecutive in-window batches
SUM, STREAK = 0x7D8, 0x7DB
TARGET, TOL, REG5, COUNT, BMAX, BMIN, CALIBRATED, RECAL_REQ = 0x7DC, 0x7DD, 0x7DE, 0x7DF, 0x7E0, 0x7E1, 0x7E2, 0x6A4
STREAK_NEEDED = 3

CAVE = BASE + STOCK_SIZE

CAVE_ASM = f"""
cave_read:
    push {{r4, lr}}
    sub sp, #8
    strb r0, [sp, #0]
    movs r1, #0
    strb r1, [sp, #4]
    movw r4, #{I2C2 & 0xFFFF:#x}
    movt r4, #{I2C2 >> 16:#x}
    mov r2, sp
    movs r3, #1
    movs r1, #0x10
    mov r0, r4
    bl #{I2C_WRITE:#x}
    movs r0, #0x19
    bl #{DELAY_US:#x}
    add r2, sp, #4
    movs r3, #1
    movs r1, #0x10
    mov r0, r4
    bl #{I2C_READ:#x}
    movs r0, #0x19
    bl #{DELAY_US:#x}
    ldrb r0, [sp, #4]
    add sp, #8
    pop {{r4, pc}}

cave_cal:
    ldrb.w r1, [r11, #{COUNT:#x}]
    cmp r1, #9
    bhi cal_decide
    adds r1, #1
    strb.w r1, [r11, #{COUNT:#x}]
    movs r0, #0x10
    bl cave_read
    ldrh.w r2, [r11, #{SUM:#x}]
    add r2, r0
    strh.w r2, [r11, #{SUM:#x}]
    ldrb.w r2, [r11, #{BMIN:#x}]
    cmp r2, r0
    it hi
    strbhi.w r0, [r11, #{BMIN:#x}]
    ldrb.w r2, [r11, #{BMAX:#x}]
    cmp r2, r0
    it lo
    strblo.w r0, [r11, #{BMAX:#x}]
    b.w #{CAL_EXIT:#x}
cal_decide:
    movs r3, #0
    strb.w r3, [r11, #{COUNT:#x}]
    ldrh.w r0, [r11, #{SUM:#x}]
    ldrb.w r1, [r11, #{BMAX:#x}]
    ldrb.w r2, [r11, #{BMIN:#x}]
    subs r0, r0, r1
    subs r0, r0, r2
    lsrs r0, r0, #3
    strh.w r3, [r11, #{SUM:#x}]
    strb.w r3, [r11, #{BMAX:#x}]
    movs r2, #0xff
    strb.w r2, [r11, #{BMIN:#x}]
    ldrb.w r1, [r11, #{TARGET:#x}]
    ldrb.w r2, [r11, #{TOL:#x}]
    ldrb.w r3, [r11, #{REG5:#x}]
    subs r4, r1, r2
    cmp r0, r4
    blt cal_inc
    adds r4, r1, r2
    cmp r0, r4
    bgt cal_dec
    ldrb.w r4, [r11, #{STREAK:#x}]
    adds r4, #1
    strb.w r4, [r11, #{STREAK:#x}]
    cmp r4, #{STREAK_NEEDED}
    blo cal_write
    movs r4, #1
    strb.w r4, [r11, #{CALIBRATED:#x}]
    movw r1, #{WATCHDOG_CNT & 0xFFFF:#x}
    movt r1, #{WATCHDOG_CNT >> 16:#x}
    movs r4, #0
    strh r4, [r1]
    b cal_write
cal_inc:
    movs r4, #0
    strb.w r4, [r11, #{STREAK:#x}]
    cmp r3, #0xff
    beq cal_write
    adds r3, #1
    b cal_store
cal_dec:
    movs r4, #0
    strb.w r4, [r11, #{STREAK:#x}]
    cmp r3, #0
    beq cal_write
    subs r3, #1
cal_store:
    strb.w r3, [r11, #{REG5:#x}]
cal_write:
    movs r0, #5
    strb.w r0, [sp, #0x50]
    strb.w r3, [sp, #0x51]
    movs r3, #2
    add r2, sp, #0x50
    movs r1, #0x10
    movw r0, #{I2C2 & 0xFFFF:#x}
    movt r0, #{I2C2 >> 16:#x}
    bl #{I2C_WRITE:#x}
    movs r0, #0x19
    bl #{DELAY_US:#x}
    b.w #{CAL_EXIT:#x}

cave_drop:
    orrs.w r1, r2, r3
    beq drop_out
    movw r1, #{WATCHDOG_CNT & 0xFFFF:#x}
    movt r1, #{WATCHDOG_CNT >> 16:#x}
    ldrh r4, [r1]
    adds r4, #1
    cmp.w r4, #{WATCHDOG_LIMIT}
    bhs drop_trigger
    strh r4, [r1]
    b drop_out
drop_trigger:
    movs r4, #0
    strh r4, [r1]
    movs r4, #1
    strb.w r4, [r11, #{RECAL_REQ:#x}]
drop_out:
    b.w #{DROP:#x}

cave_pass:
    movw r1, #{WATCHDOG_CNT & 0xFFFF:#x}
    movt r1, #{WATCHDOG_CNT >> 16:#x}
    movs r4, #0
    strh r4, [r1]
    b.w #{PASS:#x}

cave_ver:
    movw r5, #{MARKER:#x}
    strh.w r5, [r4, #0x5fe]
    movs r5, #{PATCH_LEVEL}
    strh.w r5, [r4, #0x600]
    mov.w r5, #0x234
    b.w #{VERSION_REPLY_RET:#x}
"""

SITES = [
    # (address, expected stock bytes, label for the new branch, condition)
    (DEPTH_READ_REG, bytes.fromhex('10b50d4c'), 'cave_read', 'b.w'),
    (CAL_ENTRY, bytes.fromhex('dbf8d827'), 'cave_cal', 'b.w'),
    (GATE_DROP_BRANCH, bytes.fromhex('3ef522af'), 'cave_drop', 'bmi.w'),
    (GATE_PASS_BRANCH, bytes.fromhex('fef7ebbc'), 'cave_pass', 'b.w'),
    (VERSION_REPLY, bytes.fromhex('4ff40d75'), 'cave_ver', 'b.w'),
]


def assemble(asm, addr):
    ks = Ks(KS_ARCH_ARM, KS_MODE_THUMB)
    enc, _ = ks.asm(asm, addr)
    return bytes(enc)


COND = {'eq': 0, 'ne': 1, 'hs': 2, 'lo': 3, 'mi': 4, 'pl': 5, 'vs': 6, 'vc': 7, 'hi': 8, 'ls': 9, 'ge': 10,
        'lt': 11, 'gt': 12, 'le': 13}


def encode_bcond_w(addr, target, cond):
    """Thumb-2 B<cond>.W (encoding T3, +/-1 MB); keystone gets this one wrong."""
    off = target - (addr + 4)
    if off & 1 or not -(1 << 20) <= off < (1 << 20):
        raise SystemExit('conditional branch out of range')
    v = off & 0x1FFFFF
    s, j2, j1 = (v >> 20) & 1, (v >> 19) & 1, (v >> 18) & 1
    imm6, imm11 = (v >> 12) & 0x3F, (v >> 1) & 0x7FF
    hw1 = 0xF000 | (s << 10) | (COND[cond] << 6) | imm6
    hw2 = 0x8000 | (j1 << 13) | (j2 << 11) | imm11
    return struct.pack('<HH', hw1, hw2)


def labels(asm, addr):
    """Find label addresses: append a b.w to each label after the code and decode those branches."""
    names = [l.strip()[:-1] for l in asm.strip().splitlines() if l.strip().endswith(':')]
    plain = assemble(asm, addr)
    probe = assemble(asm + '\n' + '\n'.join('b.w %s' % n for n in names), addr)
    if probe[:len(plain)] != plain or len(probe) != len(plain) + 4 * len(names):
        raise SystemExit('label probe changed the code')
    md = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS)
    out = {}
    for i, n in enumerate(names):
        a = addr + len(plain) + 4 * i
        ins = next(md.disasm(probe[len(plain) + 4 * i:len(plain) + 4 * i + 4], a))
        out[n] = int(ins.op_str.lstrip('#'), 16)
    return out


def build(stock):
    if len(stock) != STOCK_SIZE or hashlib.sha256(stock).hexdigest() != STOCK_SHA256:
        raise SystemExit('input is not the stock 2.52 (0x0234) image')
    cave = assemble(CAVE_ASM, CAVE)
    syms = labels(CAVE_ASM, CAVE)
    img = bytearray(stock)
    for addr, expected, label, op in SITES:
        off = addr - BASE
        if img[off:off + 4] != expected:
            raise SystemExit('unexpected bytes at %08x' % addr)
        if op == 'b.w':
            code = assemble('b.w #%#x' % syms[label], addr)
        else:
            code = encode_bcond_w(addr, syms[label], op[1:3])
        if len(code) != 4:
            raise SystemExit('branch at %08x is not 4 bytes' % addr)
        img[off:off + 4] = code
    img += cave
    while len(img) % 4:
        img += b'\xff'
    return bytes(img), cave, syms


def check(stock, img, syms):
    md = Cs(CS_ARCH_ARM, CS_MODE_THUMB | CS_MODE_MCLASS)
    diffs = [i for i in range(len(stock)) if stock[i] != img[i]]
    sites = {a - BASE + k for a, _, _, _ in SITES for k in range(4)}
    if not set(diffs) <= sites:
        raise SystemExit('unexpected changes outside the patch sites: %s' % [hex(BASE + d) for d in diffs if d not in sites][:8])
    print('changed bytes inside stock image: %d (all at the %d patch sites)' % (len(diffs), len(SITES)))
    for addr, expected, label, op in SITES:
        off = addr - BASE
        ins = next(md.disasm(img[off:off + 4], addr))
        target = int(ins.op_str.lstrip('#'), 16)
        ok = target == syms[label] and ins.mnemonic.replace('.w', '') == op.replace('.w', '')
        print('  %08x: %s %s -> %s %s' % (addr, ins.mnemonic, ins.op_str, label, 'ok' if ok else 'WRONG'))
        if not ok:
            raise SystemExit('patch site check failed')
    print('cave %08x..%08x (%d bytes); labels: %s' % (CAVE, BASE + len(img), len(img) - len(stock),
                                                     ', '.join('%s=%08x' % kv for kv in syms.items() if not kv[0].startswith(('cal_', 'drop_')))))
    allowed = {I2C_WRITE, I2C_READ, DELAY_US, CAL_EXIT, DROP, PASS, VERSION_REPLY_RET} | set(syms.values())
    count = 0
    end = CAVE
    for ins in md.disasm(img[CAVE - BASE:], CAVE):
        end = ins.address + ins.size
        if ins.mnemonic.startswith('b') and ins.op_str.startswith('#0x'):
            t = int(ins.op_str.lstrip('#'), 16)
            if t not in allowed:
                raise SystemExit('cave branch to unexpected %08x at %08x (%s)' % (t, ins.address, ins.mnemonic))
            count += 1
    if end != BASE + len(img) and img[end - BASE:].strip(b'\xff'):
        raise SystemExit('cave did not disassemble cleanly (stopped at %08x)' % end)
    print('cave branches checked: %d, all land on cave labels or known firmware addresses' % count)


def main():
    stock = open(sys.argv[1], 'rb').read()
    img, cave, syms = build(stock)
    check(stock, img, syms)
    open(sys.argv[2], 'wb').write(img)
    print('wrote %s: %d bytes, sha256 %s' % (sys.argv[2], len(img), hashlib.sha256(img).hexdigest()))


if __name__ == '__main__':
    main()
