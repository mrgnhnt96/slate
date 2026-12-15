"""Adds a load command for a dylib to a thin, unsigned 64-bit Mach-O file,
in the free space after its load commands, so the app loads it at launch.

    python3 add_dylib.py BINARY INSTALL_NAME
"""

import struct
import sys

MH_MAGIC_64 = 0xFEEDFACF
LC_SEGMENT_64 = 0x19
LC_LOAD_DYLIB = 0xC
LC_CODE_SIGNATURE = 0x1D


def main():
    path, install_name = sys.argv[1:]
    data = bytearray(open(path, "rb").read())
    magic, _, _, _, ncmds, sizeofcmds, _, _ = struct.unpack_from("<8I", data, 0)
    if magic != MH_MAGIC_64:
        sys.exit(f"{path} isn't a thin 64-bit Mach-O file")

    # The free space ends where the first section's bytes start.
    first_section = len(data)
    at = 32
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<2I", data, at)
        if cmd == LC_CODE_SIGNATURE:
            sys.exit(f"{path} is signed: remove its signature first")
        if cmd == LC_LOAD_DYLIB:
            offset = struct.unpack_from("<I", data, at + 8)[0]
            name = bytes(data[at + offset : at + cmdsize]).split(b"\0")[0].decode()
            if name == install_name:
                return
        if cmd == LC_SEGMENT_64:
            nsects = struct.unpack_from("<I", data, at + 64)[0]
            for index in range(nsects):
                section = at + 72 + index * 80
                offset = struct.unpack_from("<I", data, section + 48)[0]
                if offset:
                    first_section = min(first_section, offset)
        at += cmdsize

    name = install_name.encode() + b"\0"
    cmdsize = 24 + (len(name) + 7) // 8 * 8
    end = 32 + sizeofcmds
    if end + cmdsize > first_section or any(data[end : end + cmdsize]):
        sys.exit(f"{path} has no room for another load command")
    struct.pack_into("<6I", data, end, LC_LOAD_DYLIB, cmdsize, 24, 2, 0x10000, 0x10000)
    data[end + 24 : end + 24 + len(name)] = name
    struct.pack_into("<2I", data, 16, ncmds + 1, sizeofcmds + cmdsize)
    open(path, "wb").write(data)


if __name__ == "__main__":
    main()
