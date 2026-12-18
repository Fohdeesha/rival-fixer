"""Offline check of flash.py's block packets against the bootloader parse model (offset at report byte 5,
size at 9, data at 13), which matches the CRC the bootloader reports."""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import flash  # noqa: E402

SLOT = 88064


def bootloader_model(reports):
    mem = bytearray(b'\xff' * SLOT)
    for rep in reports:
        off, size = struct.unpack_from('<II', rep, 4)
        if size <= 512 and off + size <= SLOT:
            for k in range(size):
                mem[off + k] &= rep[12 + k]
    return bytes(mem)


for path in sys.argv[1:]:
    image = open(path, 'rb').read()
    blocks = (len(image) + 511) // 512
    reps = [flash.block_report(2, i, image) for i in range(blocks)]
    mem = bootloader_model(reps)
    want = flash.expected_slot(image, SLOT)
    print('%s: %d blocks, flash == expected: %s, CRC model %08x expected %08x, vector SP %08x reset %08x'
          % (os.path.basename(path), blocks, mem == want, flash.stm32_crc(mem), flash.stm32_crc(want),
             *struct.unpack_from('<II', mem, 0)))
    old = []
    for i in range(blocks):
        chunk = image[i * 512:(i + 1) * 512].ljust(512, b'\0')
        old.append((bytes([0x41, 0x00, 0x02]) + struct.pack('<II', i * 512, 512) + chunk).ljust(524, b'\0'))
    print('  old (broken) layout would give CRC %08x' % flash.stm32_crc(bootloader_model(old)))
