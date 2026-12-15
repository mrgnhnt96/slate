"""Copies the Metal shader libraries embedded in a simulator Flutter engine
into a folder, once it has checked that each library embedded in the device
engine has a simulator twin with the same functions (what sim_metal.m swaps
by).

    python3 metallibs.py DEVICE_ENGINE SIMULATOR_ENGINE OUT_DIR

Both engines are thin arm64 Mach-O files from one engine revision.
"""

import os
import struct
import sys


def libraries(path):
    """Each embedded metallib's bytes and its sorted function names."""
    data = open(path, "rb").read()
    found = []
    at = data.find(b"MTLB")
    while at >= 0:
        # A metallib's header keeps its whole size at 0x10.
        size = struct.unpack_from("<Q", data, at + 0x10)[0]
        if 0x58 < size < 64 << 20 and at + size <= len(data):
            blob = data[at : at + size]
            found.append((blob, names(blob)))
            at += size
        else:
            at += 4
        at = data.find(b"MTLB", at)
    return found


def names(blob):
    """The function names a metallib lists: a NAME tag, a u16 length, then
    the name and its NUL."""
    result = set()
    at = blob.find(b"NAME")
    while at >= 0:
        length = struct.unpack_from("<H", blob, at + 4)[0]
        name = blob[at + 6 : at + 6 + length]
        if 1 < length < 256 and name.endswith(b"\0"):
            result.add(name[:-1].decode("ascii", "replace"))
        at = blob.find(b"NAME", at + 4)
    return tuple(sorted(result))


def main():
    device, simulator, out = sys.argv[1:]
    on_device = libraries(device)
    on_simulator = {functions: blob for blob, functions in libraries(simulator)}
    if not on_device:
        sys.exit(f"found no shader libraries in {device}")
    missing = [functions for _, functions in on_device if functions not in on_simulator]
    if missing:
        first = ", ".join(missing[0][:3])
        sys.exit(
            f"the simulator engine has no shader library matching the device one with {first}, …: "
            "are both engines from the same Flutter?"
        )
    os.makedirs(out, exist_ok=True)
    for index, (_, functions) in enumerate(on_device):
        with open(os.path.join(out, f"impeller{index}.metallib"), "wb") as file:
            file.write(on_simulator[functions])
    print(len(on_device))


if __name__ == "__main__":
    main()
