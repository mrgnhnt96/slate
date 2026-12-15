# Touches a real iPhone (iOS 27 or later) through CoreDevice's HID service,
# the way a finger does, from the Mac. slate's iPhone backend writes this
# file next to the pymobiledevice3 it installs once, and starts it as
#
#   <env>/bin/python iphone_hid.py <udid> <socket> <idle seconds>
#
# It keeps running between slate's runs, listed with slate's processes as
# kept warm, so a run finds the phone's tunnel and touch session open. It
# opens a userspace tunnel to the phone (no root, no tunneld), checks the
# developer disk image is mounted, opens a touch session (a media stream
# that holds backboardd's gate open, without which touches are dropped) and
# then serves the Unix socket: one JSON request a line, one JSON answer a
# line, each client's requests in turn. Logs go to stderr.
#
# A client starts with {"op": "hello"}, answered once the phone is ready:
#
#   {"ready": true, "width": 402, "height": 874, "orientation": 1,
#    "ios": "27.3", "name": "Morgans iPhone", "pid": 123}
#
# with the screen's size in points, upright, and how SpringBoard is turned;
# or why it couldn't start, {"error": "...", "ios": ..., "name": ...}, with
# "mount": true when the disk image isn't mounted, and then it stops. Then:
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
#
# A tap, drag or key on a locked phone, or one whose screen is off, is
# refused with {"error": "...", "locked": true}: iOS takes those touches and
# drops them, or hands them to the lock screen, while the app, suspended,
# stops answering. Buttons still go, so Home and the side button work.
# Phones before iOS 27.2 can't say, and are touched as they are.
#
# It stops on SIGTERM, after <idle seconds> with no slate connected and no
# request, and when the phone stops answering (unplugged, restarted): it closes the touch session
# and the tunnel, so nothing is left on the phone.

import asyncio
import contextlib
import json
import os
import signal
import sys
import time

from pymobiledevice3.remote.core_device.hid_service import (
    HID_BUTTON_STATE_DOWN,
    HID_BUTTON_STATE_UP,
    TOUCHSCREEN_STATE_CONTACT,
    TOUCHSCREEN_STATE_RELEASE,
    IndigoHIDService,
    touch_session,
)
from pymobiledevice3.remote.userspace_tunnel import UserspaceRsdTunnel
from pymobiledevice3.services.mobile_image_mounter import MobileImageMounterService
from pymobiledevice3.services.notification_proxy import NotificationStateError, RemoteNotificationProxyService
from pymobiledevice3.services.springboard import SpringBoardServicesService

# A tap holds the finger down this long, as a quick tap does.
TAP_SECONDS = 0.05
# Taps of a double tap are this far apart.
BETWEEN_TAPS_SECONDS = 0.08
# A moving finger reports where it is this often.
FRAME_SECONDS = 0.025
# With no request this long, it asks the phone something to know it's there.
HEARTBEAT_SECONDS = 15
# How long the phone gets to answer that.
HEARTBEAT_TIMEOUT = 10
# What SpringBoard says, nonzero, while the phone is locked, and while its
# screen is off.
LOCKED = "com.apple.springboard.lockstate"
BLANKED = "com.apple.springboard.hasBlankedScreen"


def log(text):
    print(f"{time.strftime('%H:%M:%S')} {text}", file=sys.stderr, flush=True)


async def screen_points(rsd):
    """The screen's upright size in points: lockdown gives it in pixels."""
    itunes = await rsd.get_value(domain="com.apple.mobile.iTunes")
    scale = float(itunes.get("ScreenScaleFactor") or 1)
    width, height = itunes["ScreenWidth"] / scale, itunes["ScreenHeight"] / scale
    return round(min(width, height)), round(max(width, height))


async def mounted(rsd):
    async with MobileImageMounterService(rsd) as mounter:
        return await mounter.is_image_mounted("Personalized")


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


class Phone:
    """The tunnel, the touch session and the services kept open on them."""

    def __init__(self, udid):
        self.udid = udid
        self.stack = contextlib.AsyncExitStack()
        self.rsd = None
        self.hid = None
        self.springboard = None
        self.buttons = None
        self.keyboard = None
        self.notify = None
        self.name = udid
        # Until the phone shows it can't say whether it's locked.
        self.tells_lock = True

    async def open(self):
        """The answer to hello: the phone ready, or why it isn't."""
        try:
            tunnel = UserspaceRsdTunnel(serial=self.udid)
            self.rsd = await tunnel.aopen()
            self.stack.push_async_callback(tunnel.aclose)
        except Exception as error:
            return {"error": f"opening a tunnel to {self.udid}: {error}"}
        about = {"ios": self.rsd.product_version, "name": await self.rsd.get_value(key="DeviceName")}
        self.name = about["name"] or self.udid
        try:
            if not await mounted(self.rsd):
                return {"error": "the developer disk image isn't mounted", "mount": True, **about}
            width, height = await screen_points(self.rsd)
            self.hid = await self.stack.enter_async_context(touch_session(self.rsd))
            orientation = await self.orientation()
        except Exception as error:
            return {"error": f"{type(error).__name__}: {error}", **about}
        return {"ready": True, "width": width, "height": height, "orientation": orientation, **about}

    async def orientation(self):
        # One SpringBoard connection for every request: a new one costs
        # about 80 ms, a request on an open one about 10.
        if self.springboard is None:
            self.springboard = await self.stack.enter_async_context(SpringBoardServicesService(self.rsd))
        try:
            return int(await self.springboard.get_interface_orientation())
        except Exception:
            self.springboard = None
            raise

    async def unseen(self):
        """Why a touch now wouldn't reach the app, or None when it would or
        the phone can't say: it's locked, or its screen is off."""
        if not self.tells_lock:
            return None
        try:
            if self.notify is None:
                self.notify = await self.stack.enter_async_context(RemoteNotificationProxyService(self.rsd))
            locked = await self.notify.notify_get_state(LOCKED)
            blanked = await self.notify.notify_get_state(BLANKED)
        except NotificationStateError:
            # Before iOS 27.2: no state to read.
            self.tells_lock = False
            return None
        except Exception:
            self.notify = None
            raise
        if blanked:
            return f"{self.name}'s screen is off, so a touch would go nowhere: wake and unlock it, and turn Auto-Lock off"
        if locked:
            return f"{self.name} is locked, so a touch would reach the lock screen, not the app: unlock it, and turn Auto-Lock off"
        return None

    async def button(self, page, code, hold):
        if self.buttons is None:
            self.buttons = await self.stack.enter_async_context(IndigoHIDService(self.rsd))
        await self.buttons.send_button(page, code, HID_BUTTON_STATE_DOWN)
        await asyncio.sleep(hold)
        await self.buttons.send_button(page, code, HID_BUTTON_STATE_UP)

    async def key(self, usage):
        if self.keyboard is None:
            self.keyboard = await self.hid.create_keyboard_service()
        await self.hid.send_keyboard(self.keyboard, [usage])
        await asyncio.sleep(TAP_SECONDS)
        await self.hid.send_keyboard(self.keyboard, [])

    async def play(self, request):
        op = request.get("op")
        if op == "orientation":
            return {"orientation": await self.orientation()}
        if op in ("tap", "drag", "key") and (why := await self.unseen()):
            return {"error": why, "locked": True}
        if op == "tap":
            await tap(self.hid, request["at"], request.get("count", 1))
        elif op == "drag":
            await drag(self.hid, request["from"], request["to"], request.get("ms", 300))
        elif op == "button":
            await self.button(request["page"], request["code"], request.get("hold", 0.05))
        elif op == "key":
            await self.key(request["usage"])
        else:
            return {"error": f"no such request: {op!r}"}
        return {"ok": True}

    async def alive(self):
        await asyncio.wait_for(self.rsd.get_value(key="DeviceName"), HEARTBEAT_TIMEOUT)

    async def close(self):
        with contextlib.suppress(Exception):
            await asyncio.wait_for(self.stack.aclose(), 5)


class Server:
    def __init__(self, phone, idle):
        self.phone = phone
        self.idle = idle
        self.ready = asyncio.get_running_loop().create_future()
        self.turn = asyncio.Lock()
        self.used = time.monotonic()
        self.checked = self.used
        self.clients = 0
        self.stop = asyncio.Event()

    async def client(self, reader, writer):
        self.clients += 1
        try:
            while line := await reader.readline():
                self.used = time.monotonic()
                try:
                    request = json.loads(line)
                    if request.get("op") == "hello":
                        answer = {**await self.ready, "pid": os.getpid()}
                    else:
                        async with self.turn:
                            answer = await self.phone.play(request)
                except Exception as error:
                    answer = {"error": f"{type(error).__name__}: {error}"}
                self.used = time.monotonic()
                writer.write((json.dumps(answer) + "\n").encode())
                await writer.drain()
                if "error" in await self.ready:
                    self.stop.set()
        except (ConnectionError, asyncio.IncompleteReadError):
            pass
        finally:
            self.clients -= 1
            self.used = time.monotonic()
            writer.close()

    async def watch(self):
        """Stops it when idle too long or the phone stops answering."""
        while not self.stop.is_set():
            with contextlib.suppress(asyncio.TimeoutError):
                await asyncio.wait_for(self.stop.wait(), 1)
            now = time.monotonic()
            if not self.clients and now - self.used > self.idle:
                log(f"unused for {self.idle:.0f}s: stopping")
                self.stop.set()
            elif now - max(self.used, self.checked) > HEARTBEAT_SECONDS and not self.turn.locked():
                self.checked = now
                try:
                    async with self.turn:
                        await self.phone.alive()
                except Exception as error:
                    log(f"the phone stopped answering ({type(error).__name__}: {error}): stopping")
                    self.stop.set()


async def serve(udid, path, idle):
    loop = asyncio.get_running_loop()
    phone = Phone(udid)
    server = Server(phone, idle)

    def stopped_by(each):
        log(f"{signal.Signals(each).name}: stopping")
        server.stop.set()

    for each in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        loop.add_signal_handler(each, stopped_by, each)
    with contextlib.suppress(FileNotFoundError):
        os.unlink(path)
    listening = await asyncio.start_unix_server(server.client, path)
    bound = os.stat(path).st_ino
    log(f"listening on {path}")
    try:
        try:
            answer = await phone.open()
        except Exception as error:
            answer = {"error": f"{type(error).__name__}: {error}"}
        server.ready.set_result(answer)
        log(f"ready: {json.dumps(answer)}")
        if "error" in answer:
            # Long enough for the slate that started it to read why.
            with contextlib.suppress(asyncio.TimeoutError):
                await asyncio.wait_for(server.stop.wait(), 30)
        else:
            await server.watch()
    finally:
        listening.close()
        with contextlib.suppress(OSError):
            if os.stat(path).st_ino == bound:
                os.unlink(path)
        await phone.close()
        log("stopped")


asyncio.run(serve(sys.argv[1], sys.argv[2], float(sys.argv[3])))
