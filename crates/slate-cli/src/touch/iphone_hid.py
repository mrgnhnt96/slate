# Touches a real iPhone (iOS 27 or later) through CoreDevice's HID service,
# the way a finger does, from the Mac. slate's iPhone backend writes this
# file next to the pymobiledevice3 it installs once, and starts it as
#
#   <env>/bin/python iphone_hid.py <udid> <socket> <idle seconds> <version>
#
# where <version> tells slate which source a worker kept warm runs.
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
#   {"op": "elements"}  -> {"elements": [{"label": "Allow", "frame": [x, y, w, h]}, ...]}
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
# `elements` reads the screen through the accessibility daemon's
# remoteAXService (axauditd), as Xcode's Device Hub does: it walks the
# frontmost app's accessibility tree and gives every element with a label,
# its frame in points of the screen as it's turned. The session stays open
# for the next read and closes after AX_IDLE_SECONDS without one. Closing
# says goodbye (clientNeedsAccessibility: NO): a session left open keeps
# axauditd rebuilding the tree about every second and SpringBoard busy,
# until axauditd is killed. So while one is open, ax-<udid>.pid next to the
# socket holds axauditd's pid, removed after the goodbye; a worker that
# finds one left (it was killed, or the phone unplugged) kills that axauditd
# before it carries on. launchd starts it again when it's next asked for.
#
# It stops on SIGTERM, after <idle seconds> with no slate connected and no
# request, and when the phone stops answering (unplugged, restarted): it closes the touch session
# and the tunnel, so nothing is left on the phone.

import asyncio
import collections
import contextlib
import json
import os
import plistlib
import re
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
from pymobiledevice3.dtx import DTXConnection
from pymobiledevice3.dtx.service import DTXControlService, dtx_on_invoke
from pymobiledevice3.remote.userspace_tunnel import UserspaceRsdTunnel
from pymobiledevice3.services.dvt.instruments.device_info import DeviceInfo
from pymobiledevice3.services.dvt.instruments.dvt_provider import DvtProvider
from pymobiledevice3.services.dvt.instruments.process_control import ProcessControl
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
# The accessibility session closes after this long without a screen read.
AX_IDLE_SECONDS = 30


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


# The accessibility daemon's service for reading the screen from the Mac.
AX_SERVICE = "com.apple.accessibility.axAuditDaemon.remoteAXService"
# Its daemon, as the phone lists its processes.
AX_DAEMON = "axauditd"
# The translator protocol's version the Mac speaks, as Xcode 27 does.
HOST_API_VERSION = 7
# Requests come from a client of this kind.
CLIENT_TYPE = 2
# How long one accessibility request gets.
AX_REQUEST_SECONDS = 4
# How long the phone gets to answer the goodbye.
AX_GOODBYE_SECONDS = 1
# A tree deeper than this, or with more elements, is cut short.
AX_DEPTH = 60
AX_ELEMENTS = 2000
# Requests sent before their answers are waited for.
AX_IN_FLIGHT = 64
# AXPTranslatorRequest's request types.
REQUEST_FRONTMOST_APP = 4
REQUEST_ATTRIBUTES = 5
REQUEST_TREE_DUMP = 11
# Its attributes.
ATTR_CHILDREN = 8
ATTR_NAVIGATION_ORDER = 9
ATTR_FRAME = 21
ATTR_LABEL = 33
WALKED = [ATTR_CHILDREN, ATTR_NAVIGATION_ORDER, ATTR_FRAME, ATTR_LABEL]


class AXObject:
    """An element: its app's pid and its id there."""

    def __init__(self, pid, id, app):
        self.pid, self.id, self.app = pid, id, app


class AXResponse:
    def __init__(self, fields):
        self.request = fields.get("associatedRequestType") or 0
        self.notification = fields.get("notification") or 0
        self.error = fields.get("error") or 0
        self.result = fields.get("resultData")


def numbers(text):
    return [float(n) for n in re.findall(r"-?\d+(?:\.\d+)?(?:e-?\d+)?", text)]


def unarchive(data):
    """An NSKeyedArchiver archive the translator sent, as Python values."""
    top = plistlib.loads(data)
    objects = top["$objects"]

    def resolve(value, depth=0):
        if not isinstance(value, plistlib.UID):
            return value
        if depth > 200:
            raise ValueError("an archive nested too deep")
        o = objects[value.data]
        if o == "$null":
            return None
        if not isinstance(o, dict) or "$class" not in o:
            return o
        name = objects[o["$class"].data]["$classname"]
        get = lambda key: resolve(o.get(key), depth + 1)
        if name in ("NSDictionary", "NSMutableDictionary"):
            return {resolve(k, depth + 1): resolve(v, depth + 1) for k, v in zip(o["NS.keys"], o["NS.objects"])}
        if name in ("NSArray", "NSMutableArray", "NSSet", "NSMutableSet", "NSOrderedSet"):
            return [resolve(v, depth + 1) for v in o["NS.objects"]]
        if name in ("NSString", "NSMutableString"):
            return get("NS.string")
        if name in ("NSAttributedString", "NSMutableAttributedString"):
            return get("NSString")
        if name in ("NSData", "NSMutableData"):
            return get("NS.data")
        if name == "NSValue" and "NS.rectval" in o:
            return numbers(get("NS.rectval"))
        if name == "AXPTranslationObject":
            return AXObject(get("pid"), get("objectID"), bool(get("isApplicationElement")))
        if name == "AXPTranslatorResponse":
            return AXResponse({key: get(key) for key in o if key != "$class"})
        return {key: get(key) for key in o if key != "$class"}

    return resolve(top["$top"]["root"])


def archive_request(kind, element=None, attributes=None):
    """An AXPTranslatorRequest, archived as NSKeyedArchiver does."""
    objects = ["$null"]
    classes = {}

    def add(value):
        objects.append(value)
        return plistlib.UID(len(objects) - 1)

    def named(name):
        if name not in classes:
            classes[name] = add({"$classname": name, "$classes": [name, "NSObject"]})
        return classes[name]

    root = {}
    uid = add(root)
    root.update(requestType=kind, attributeType=0, actionType=0, clientType=CLIENT_TYPE)
    root["translation"] = plistlib.UID(0)
    if element is not None:
        root["translation"] = add({
            "$class": named("AXPTranslationObject"),
            "bridgeDelegateToken": plistlib.UID(0),
            "didPopuldateAppInfo": False,
            "isApplicationElement": element.app,
            "objectID": add(element.id),
            "pid": element.pid,
            "rawElementData": plistlib.UID(0),
        })
    root["parameters"] = plistlib.UID(0)
    if attributes is not None:
        listed = add({"$class": named("NSArray"), "NS.objects": [add(each) for each in attributes]})
        root["parameters"] = add({"$class": named("NSDictionary"), "NS.keys": [add("attributes")], "NS.objects": [listed]})
    root["$class"] = named("AXPTranslatorRequest")
    archive = {"$archiver": "NSKeyedArchiver", "$version": 100000, "$top": {"root": uid}, "$objects": objects}
    return plistlib.dumps(archive, fmt=plistlib.FMT_BINARY)


class AXControl(DTXControlService):
    """The connection's own channel, where the translator talks."""

    @dtx_on_invoke("hostAPIVersion")
    async def _host_api_version(self, *args):
        return HOST_API_VERSION

    @dtx_on_invoke("processDataFromRemoteDevice:")
    async def _from_phone(self, data=None, *args):
        session = self._ctx["connection"].ctx.get("ax")
        if session is not None:
            session.received(data)


class AXSession:
    """One remoteAXService connection. Its answers name no request, but
    they come back in the order asked, so they're matched to the requests
    waiting in line by their place in it."""

    def __init__(self, conn):
        self.conn = conn
        self.line = collections.deque()

    @classmethod
    async def open(cls, rsd):
        attributes = await rsd.get_service_connection_attributes(AX_SERVICE, False)
        service = await rsd.create_service_connection(attributes["Port"])
        reader, writer = await service._ensure_started()
        conn = DTXConnection(reader, writer)
        control = AXControl(conn.ctx.child(channel=conn._ctrl_channel))
        conn._control_svc = control
        conn._services[0] = control
        # The capabilities go by hand: the phone may not send its own back,
        # which the connection would wait for. pymobiledevice3 reads no
        # compressed messages, so none are asked for.
        conn.sent_capabilities = None
        session = cls(conn)
        conn.ctx["ax"] = session
        try:
            await conn.connect()
            await control.notify_capabilities({
                "com.apple.private.DTXBlockCompression": 0,
                "com.apple.private.DTXConnection": 1,
            })
            await asyncio.wait_for(conn._ctrl_channel.invoke("deviceAPIVersion"), 5)
            await conn._ctrl_channel.invoke("clientNeedsAccessibility:", True, expects_reply=False)
        except BaseException:
            with contextlib.suppress(Exception):
                await conn.aclose()
            raise
        return session

    def received(self, data):
        try:
            answer = unarchive(bytes(data)) if isinstance(data, (bytes, bytearray)) else data
        except Exception as error:
            log(f"an accessibility answer that doesn't read: {type(error).__name__}: {error}")
            return
        if not isinstance(answer, AXResponse):
            return
        # Trees and notifications it pushes on its own answer no request.
        if answer.notification or answer.request == REQUEST_TREE_DUMP:
            return
        if isinstance(answer.result, dict) and "treeDump" in answer.result:
            return
        if self.line:
            self.line.popleft().set_result(answer)

    async def ask(self, kind, elements, attributes=None):
        """Sends one request per element without waiting between them,
        then their answers, in the same order."""
        loop = asyncio.get_running_loop()
        answers = [loop.create_future() for _ in elements]
        self.line.extend(answers)
        try:
            for element in elements:
                request = archive_request(kind, element, attributes)
                await self.conn._ctrl_channel.invoke("processDataFromHost:", request, expects_reply=False)
            answers = await asyncio.wait_for(asyncio.gather(*answers), AX_REQUEST_SECONDS)
        finally:
            # A request left unanswered would shift every later answer.
            self.line.clear()
        for answer in answers:
            if answer.request != kind:
                raise RuntimeError(f"the translator answered request {answer.request}, not {kind}")
            if answer.error:
                raise RuntimeError(f"the translator failed request {kind}: error {answer.error}")
        return [answer.result for answer in answers]

    async def elements(self):
        """Every element of the frontmost app with a label and a frame, in
        the order VoiceOver reads them. The tree is asked for a level at a
        time, the level's requests all sent before the first answer is
        waited for, then walked in reading order."""
        [app] = await self.ask(REQUEST_FRONTMOST_APP, [None])
        if not isinstance(app, AXObject):
            raise RuntimeError("the phone gave no frontmost app")
        read, level = {}, [app]
        for _ in range(AX_DEPTH + 1):
            fresh = {(e.pid, e.id): e for e in level if (e.pid, e.id) not in read}
            fresh = list(fresh.items())[: AX_ELEMENTS - len(read)]
            if not fresh:
                break
            level = []
            for start in range(0, len(fresh), AX_IN_FLIGHT):
                batch = fresh[start : start + AX_IN_FLIGHT]
                answers = await self.ask(REQUEST_ATTRIBUTES, [e for _, e in batch], WALKED)
                for (key, _), attributes in zip(batch, answers):
                    read[key] = attributes if isinstance(attributes, dict) else {}
                    level += children(read[key])
        found, seen, todo = [], set(), [app]
        while todo:
            element = todo.pop()
            key = (element.pid, element.id)
            if key in seen or key not in read:
                continue
            seen.add(key)
            label, frame = read[key].get(ATTR_LABEL), read[key].get(ATTR_FRAME)
            if isinstance(label, str) and label.strip() and isinstance(frame, list) and len(frame) == 4:
                found.append({"label": label, "frame": frame})
            todo += reversed(children(read[key]))
        return found

    async def goodbye(self):
        """Tells axauditd the session is over: whether it heard."""
        try:
            await asyncio.wait_for(self.conn._ctrl_channel.invoke("clientNeedsAccessibility:", False), AX_GOODBYE_SECONDS)
            heard = True
        except Exception as error:
            log(f"the accessibility goodbye went unanswered: {type(error).__name__}: {error}")
            heard = False
        with contextlib.suppress(Exception):
            await asyncio.wait_for(self.conn.aclose(), AX_GOODBYE_SECONDS)
        return heard


def children(attributes):
    """An element's children, in reading order when it gives one."""
    children = attributes.get(ATTR_NAVIGATION_ORDER) or attributes.get(ATTR_CHILDREN) or []
    return [child for child in children if isinstance(child, AXObject)]


async def ax_daemons(dvt):
    """The pids of the phone's axauditd."""
    async with DeviceInfo(dvt) as info:
        return [p["pid"] for p in await info.proclist() if p.get("name") == AX_DAEMON]


async def end_orphan(rsd, marker):
    """Kills the axauditd an accessibility session was left open on, when
    it's still running: the marker holds its pid."""
    try:
        with open(marker) as file:
            pid = int(file.read().strip() or 0)
    except FileNotFoundError:
        return
    except ValueError:
        pid = 0
    if pid:
        async with DvtProvider(rsd) as dvt:
            if pid in await ax_daemons(dvt):
                async with ProcessControl(dvt) as control:
                    await control.kill(pid)
                log(f"killed axauditd {pid}, left with an accessibility session open")
    with contextlib.suppress(FileNotFoundError):
        os.unlink(marker)


class Phone:
    """The tunnel, the touch session and the services kept open on them."""

    def __init__(self, udid, marker):
        self.udid = udid
        self.marker = marker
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
        self.ax = None
        self.ax_used = 0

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
            await self.end_orphan()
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

    async def end_orphan(self):
        try:
            await end_orphan(self.rsd, self.marker)
        except Exception as error:
            log(f"ending a session left open: {type(error).__name__}: {error}")

    async def elements(self):
        self.ax_used = time.monotonic()
        if self.ax is not None and self.ax.conn._closed:
            log("the accessibility connection was closed by the phone")
            await self.close_ax()
        if self.ax is None:
            await self.end_orphan()
            self.ax = await AXSession.open(self.rsd)
            try:
                async with DvtProvider(self.rsd) as dvt:
                    pids = await ax_daemons(dvt)
                with open(self.marker, "w") as file:
                    file.write(str(pids[0] if pids else 0))
            except BaseException:
                await self.close_ax()
                raise
        try:
            return await self.ax.elements()
        except BaseException:
            await self.close_ax()
            raise
        finally:
            self.ax_used = time.monotonic()

    async def close_ax(self):
        """Says goodbye to axauditd, and when it didn't hear ends the
        axauditd the session was open on."""
        ax, self.ax = self.ax, None
        if ax is None:
            return
        if await ax.goodbye():
            with contextlib.suppress(FileNotFoundError):
                os.unlink(self.marker)
        else:
            await self.end_orphan()

    async def play(self, request):
        op = request.get("op")
        if op == "orientation":
            return {"orientation": await self.orientation()}
        if op == "elements":
            return {"elements": await self.elements()}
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
            await self.close_ax()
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
            elif self.phone.ax is not None and now - self.phone.ax_used > AX_IDLE_SECONDS and not self.turn.locked():
                async with self.turn:
                    await self.phone.close_ax()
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
    phone = Phone(udid, os.path.join(os.path.dirname(path), f"ax-{udid}.pid"))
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


if __name__ == "__main__":
    asyncio.run(serve(sys.argv[1], sys.argv[2], float(sys.argv[3])))
