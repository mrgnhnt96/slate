# Touches a real iPhone (iOS 27 or later) through CoreDevice's HID service,
# the way a finger does, from the Mac: slate's iPhone backend runs it with
#
#   uv run --no-project --python 3.13 --with pymobiledevice3==<pinned> \
#     python -c <this file> <udid>
#
# and keeps it running for as long as slate touches the phone. It opens a
# userspace tunnel to the phone (no root, no tunneld), a touch session (a
# media stream that holds backboardd's gate open, without which touches are
# dropped), then reads one JSON request a line on stdin and writes one JSON
# answer a line on stdout. Logs go to stderr.
#
# The first line it writes says it's ready, with the screen's size in points,
# upright, and how SpringBoard is turned:
#
#   {"ready": true, "width": 402, "height": 874, "orientation": 1}
#
# or why it couldn't start: {"error": "..."}. Then, for each request:
#
#   {"op": "orientation"}                       -> {"orientation": 1..4}
#   {"op": "tap", "at": [x, y], "count": 2}     -> {"ok": true}
#   {"op": "drag", "from": [x, y], "to": [x, y], "ms": 300} -> {"ok": true}
#   {"op": "button", "page": 12, "code": 64, "hold": 0.05}  -> {"ok": true}
#   {"op": "key", "usage": 40}                  -> {"ok": true}
#
# Places are the HID touchscreen's own, 0..65535 across and down the
# upright screen: slate turns points into them. A drag that doesn't move is
# a press held for `ms`. A request that fails answers {"error": "..."}.

import asyncio
import json
import os
import sys

from pymobiledevice3.remote.core_device.hid_service import (
    HID_BUTTON_STATE_DOWN,
    HID_BUTTON_STATE_UP,
    TOUCHSCREEN_STATE_CONTACT,
    TOUCHSCREEN_STATE_RELEASE,
    IndigoHIDService,
    touch_session,
)
from pymobiledevice3.remote.userspace_tunnel import UserspaceRsdTunnel
from pymobiledevice3.services.springboard import SpringBoardServicesService

# A tap holds the finger down this long, as a quick tap does.
TAP_SECONDS = 0.05
# Taps of a double tap are this far apart.
BETWEEN_TAPS_SECONDS = 0.08
# A moving finger reports where it is this often.
FRAME_SECONDS = 0.025

# The protocol's own stdout: anything else printing goes to stderr instead.
answers = os.fdopen(os.dup(sys.stdout.fileno()), "w", buffering=1)
sys.stdout = sys.stderr


def say(answer):
    answers.write(json.dumps(answer) + "\n")
    answers.flush()


async def screen_points(rsd):
    """The screen's upright size in points: lockdown gives it in pixels."""
    itunes = await rsd.get_value(domain="com.apple.mobile.iTunes")
    scale = float(itunes.get("ScreenScaleFactor") or 1)
    width, height = itunes["ScreenWidth"] / scale, itunes["ScreenHeight"] / scale
    return round(min(width, height)), round(max(width, height))


async def orientation(rsd):
    async with SpringBoardServicesService(rsd) as springboard:
        return int(await springboard.get_interface_orientation())


async def tap(hid, at, count):
    x, y = at
    for n in range(max(count, 1)):
        if n:
            await asyncio.sleep(BETWEEN_TAPS_SECONDS)
        await hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, x, y)
        await asyncio.sleep(TAP_SECONDS)
        await hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, x, y)


async def drag(hid, start, end, ms):
    (x1, y1), (x2, y2) = start, end
    seconds = max(ms, 0) / 1000
    await hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, x1, y1)
    if (x1, y1) == (x2, y2):
        await asyncio.sleep(seconds)
    else:
        steps = max(round(seconds / FRAME_SECONDS), 1)
        for n in range(1, steps + 1):
            await asyncio.sleep(seconds / steps)
            t = n / steps
            await hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, round(x1 + (x2 - x1) * t), round(y1 + (y2 - y1) * t))
    await hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, x2, y2)


async def button(rsd, page, code, hold):
    async with IndigoHIDService(rsd) as buttons:
        await buttons.send_button(page, code, HID_BUTTON_STATE_DOWN)
        await asyncio.sleep(hold)
        await buttons.send_button(page, code, HID_BUTTON_STATE_UP)
        # The button service handles messages after they arrive: closing at
        # once can drop the last one.
        await asyncio.sleep(0.1)


async def serve(udid):
    reader = asyncio.StreamReader()
    loop = asyncio.get_running_loop()
    await loop.connect_read_pipe(lambda: asyncio.StreamReaderProtocol(reader), sys.stdin)
    try:
        tunnel = UserspaceRsdTunnel(serial=udid)
        rsd = await tunnel.aopen()
    except Exception as error:
        say({"error": f"opening a tunnel to {udid}: {error}"})
        return
    try:
        width, height = await screen_points(rsd)
        async with touch_session(rsd) as hid:
            keyboard = None
            say({"ready": True, "width": width, "height": height, "orientation": await orientation(rsd)})
            while line := await reader.readline():
                try:
                    request = json.loads(line)
                    op = request.get("op")
                    if op == "orientation":
                        say({"orientation": await orientation(rsd)})
                        continue
                    if op == "tap":
                        await tap(hid, request["at"], request.get("count", 1))
                    elif op == "drag":
                        await drag(hid, request["from"], request["to"], request.get("ms", 300))
                    elif op == "button":
                        await button(rsd, request["page"], request["code"], request.get("hold", 0.05))
                    elif op == "key":
                        if keyboard is None:
                            keyboard = await hid.create_keyboard_service()
                        await hid.send_keyboard(keyboard, [request["usage"]])
                        await asyncio.sleep(TAP_SECONDS)
                        await hid.send_keyboard(keyboard, [])
                    else:
                        say({"error": f"no such request: {op!r}"})
                        continue
                    say({"ok": True})
                except Exception as error:
                    say({"error": f"{type(error).__name__}: {error}"})
    except Exception as error:
        say({"error": f"{type(error).__name__}: {error}"})
    finally:
        await tunnel.aclose()


asyncio.run(serve(sys.argv[1]))
