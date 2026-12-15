"""Adds a __TEXT,__entitlements section holding an entitlements plist to a
thin, unsigned 64-bit Mach-O file, in the free space after its load commands.
The simulator reads an app's entitlements from that section, as Xcode's
simulator builds carry them; in an ad-hoc signature they stop it launching.

    python3 add_entitlements.py BINARY ENTITLEMENTS_PLIST
"""

import struct
import sys

MH_MAGIC_64 = 0xFEEDFACF
LC_SEGMENT_64 = 0x19
LC_CODE_SIGNATURE = 0x1D
SECTION_64 = 80


def name(raw):
    return raw.split(b"\0")[0].decode()


def main():
    path, plist = sys.argv[1:]
    entitlements = open(plist, "rb").read()
    data = bytearray(open(path, "rb").read())
    magic, _, _, _, ncmds, sizeofcmds, _, _ = struct.unpack_from("<8I", data, 0)
    if magic != MH_MAGIC_64:
        sys.exit(f"{path} isn't a thin 64-bit Mach-O file")

    # The free space ends where the first section's bytes start.
    first_section = len(data)
    text = None
    at = 32
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<2I", data, at)
        if cmd == LC_CODE_SIGNATURE:
            sys.exit(f"{path} is signed: remove its signature first")
        if cmd == LC_SEGMENT_64:
            nsects = struct.unpack_from("<I", data, at + 64)[0]
            if name(data[at + 8 : at + 24]) == "__TEXT":
                text = at
            for index in range(nsects):
                section = at + 72 + index * SECTION_64
                if name(data[section : section + 16]) == "__entitlements":
                    sys.exit(f"{path} has an __entitlements section already")
                offset = struct.unpack_from("<I", data, section + 48)[0]
                if offset:
                    first_section = min(first_section, offset)
        at += cmdsize
    if text is None:
        sys.exit(f"{path} has no __TEXT segment")

    # The plist goes at the end of the free space, the new section header at
    # the start of __TEXT's, moving the load commands after it down.
    end = 32 + sizeofcmds
    place = (first_section - len(entitlements)) & ~7
    if end + SECTION_64 > place or any(data[end:first_section]):
        sys.exit(f"{path} has no room for an __entitlements section")
    vmaddr, _, fileoff = struct.unpack_from("<3Q", data, text + 24)
    if fileoff != 0:
        sys.exit(f"{path}'s __TEXT doesn't start the file")
    data[place : place + len(entitlements)] = entitlements

    header = text + 72
    section = struct.pack(
        "<16s16s2Q8I",
        b"__entitlements",
        b"__TEXT",
        vmaddr + place,
        len(entitlements),
        place,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    )
    data[header:end] = section + data[header:end]
    del data[end + SECTION_64 : end + 2 * SECTION_64]

    cmdsize = struct.unpack_from("<I", data, text + 4)[0]
    nsects = struct.unpack_from("<I", data, text + 64)[0]
    struct.pack_into("<I", data, text + 4, cmdsize + SECTION_64)
    struct.pack_into("<I", data, text + 64, nsects + 1)
    struct.pack_into("<2I", data, 16, ncmds, sizeofcmds + SECTION_64)
    open(path, "wb").write(data)


if __name__ == "__main__":
    main()
