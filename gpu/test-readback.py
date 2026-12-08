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
ARENA_SIZE = 2 * SIZE


def done(reply):
    magic, kind, status = struct.unpack("=3I20x", reply.read(32))
    if (magic, kind, status) != (MAGIC, 5, 0):
        raise RuntimeError(f"unexpected helper reply {(magic, kind, status)}")


def frames(sock, reply, arena):
    sock.sendall(struct.pack("=8I", MAGIC, 2, 0, W, H, 4 * W, 0x34325258, 1))
    done(reply)
    expected = bytes(ARENA_SIZE)  # A new shared file reads as zeros.
    for frame in range(1, 19):
        read = frame in (16, 18)
        colour = 0x123400 + frame
        # A clear and no quads or jobs. Read at the beginning and at the exact end of the arena.
        off = SIZE if frame >= 18 else 0
        sock.sendall(struct.pack("=8I2192x", MAGIC, 4, 0, 0x01000000 | colour, 0, 0, read, off))
        done(reply)
        previous = expected
        if read:
            expected = expected[:off] + struct.pack("=I", colour) * (W * H) + expected[off + SIZE:]
        pixels = arena[:]
        if pixels != expected:
            raise AssertionError(f"frame {frame}, read={read}: unexpected readback pixels")
        changed = sum(a != b for a, b in zip(memoryview(previous).cast("I"), memoryview(pixels).cast("I")))
        print(f"frame {frame}: {changed} changed xrgb words" + (f", all {colour:08x}" if read else ""))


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
