#!/usr/bin/env python3
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
"""Exercise memory-target frame requests against oos-gpu on the software renderer."""
import mmap
import socket
import struct
import subprocess
import sys
import tempfile

MAGIC = 0x47534F4F
W, H = 17, 9
SIZE = W * H * 4
OFFSETS = (64, 64 + SIZE + 64)
ARENA_SIZE = OFFSETS[1] + SIZE + 64
SENTINEL = 0xA5


def done(reply):
    magic, kind, status = struct.unpack("=3I20x", reply.read(32))
    if (magic, kind, status) != (MAGIC, 5, 0):
        raise RuntimeError(f"unexpected helper reply {(magic, kind, status)}")


def frames(sock, reply, arena):
    for target in range(2):
        sock.sendall(struct.pack("=8I", MAGIC, 2, target, W, H, 4 * W, 0x34325258, 1))
        done(reply)
    expected = bytearray([SENTINEL] * ARENA_SIZE)
    arena[:] = expected
    for frame in range(1, 21):
        target = (frame - 1) % 2
        read = frame in (15, 16, 19, 20)
        colour = 0x123400 + frame + target * 0x10000
        offset = OFFSETS[target]
        # A clear and no quads or jobs; each target has its own readback region.
        sock.sendall(struct.pack("=8I2192x", MAGIC, 4, target, 0x01000000 | colour, 0, 0, read, offset))
        done(reply)
        if read:
            expected[offset:offset + SIZE] = struct.pack("=I", colour) * (W * H)
        if arena[:] != expected:
            raise AssertionError(f"frame {frame}, target={target}, read={read}, offset={offset}: "
                                 "readback area differs")
        print(f"frame {frame}: target={target}, read={read}, offset={offset}, colour={colour:08x}")


def main():
    with tempfile.TemporaryFile() as backing:
        backing.truncate(ARENA_SIZE)
        ours, theirs = socket.socketpair()
        with ours, theirs, mmap.mmap(backing.fileno(), ARENA_SIZE) as arena:
            with subprocess.Popen([sys.argv[1]], stdin=theirs) as helper:
                theirs.close()
                try:
                    ours.settimeout(60)
                    with ours.makefile("rb") as reply:
                        hello = struct.pack("=4IQ", MAGIC, 2, 1, 0, ARENA_SIZE)
                        socket.send_fds(ours, [hello], [backing.fileno()])
                        done(reply)
                        frames(ours, reply, arena)
                    ours.close()
                    if helper.wait(timeout=60):
                        raise RuntimeError("helper failed at shutdown")
                finally:
                    if helper.poll() is None:
                        helper.kill()


if __name__ == "__main__":
    main()
