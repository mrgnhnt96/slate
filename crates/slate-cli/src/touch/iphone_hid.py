# Touches a real iPhone through CoreDevice's HID service, the way a finger
# does, from the Mac: on iOS 27 or later. An older phone (iOS 17 to 26) is
# touched through WebDriverAgent, an XCUITest runner on the phone, which
# slate builds for it once and this worker runs with xcodebuild while it
# runs; it's reached through the same tunnel, on port 8100, so neither the
# Mac's network nor its own cursor is used. slate's iPhone backend writes this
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
#    "touch": "hid", "ios": "27.3", "name": "Morgans iPhone", "pid": 123}
#
# with the screen's size in points, upright, how SpringBoard is turned and
# what touches it, "hid" or "wda". Through WebDriverAgent it also says the
# xcodebuild that runs it, "runner": {"pid": 456, "started": 1765900000,
# "command": [...]} (started in seconds since 1970), which slate lists with
# its processes as part of this worker: it runs in a process group of its
# own, so a worker that's killed outright leaves it, and the next slate
# command stops it. Or why it couldn't start,
# {"error": "...", "ios": ..., "name": ...}, with "mount": true when the
# disk image isn't mounted, or "wda": true when the phone needs
# WebDriverAgent and slate hasn't built it for this phone (in
# wda/<udid> next to the socket), and then it stops. Then:
#
#   {"op": "orientation"}                       -> {"orientation": 1..4}
#   {"op": "orientation", "touch": true}        -> {"orientation": 1..4}
#   {"op": "tap", "at": [x, y], "count": 2}     -> {"ok": true}
#   {"op": "drag", "from": [x, y], "to": [x, y], "ms": 300} -> {"ok": true}
#   {"op": "button", "page": 12, "code": 64, "hold": 0.05}  -> {"ok": true}
#   {"op": "key", "usage": 40}                  -> {"ok": true}
#   {"op": "elements"}  -> {"elements": [{"label": "Allow", "frame": [x, y, w, h]}, ...]}
#
# Places are the HID touchscreen's own, 0..65535 across and down the
# upright screen: slate turns points into them. Through WebDriverAgent
# they're points of the screen as it's turned, which it takes as they are.
# A drag that doesn't move is a press held for `ms`. A request that fails
# answers {"error": "..."}.
#
# A tap, drag or key on a locked phone, or one whose screen is off, is
# refused with {"error": "...", "locked": true}: iOS takes those touches and
# drops them, or hands them to the lock screen, while the app, suspended,
# stops answering. Buttons still go, so Home and the side button work. With
# "touch": true, `orientation` checks the lock at the same time, and the
# next request, if it's a touch within CHECKED_SECONDS, goes by that check.
# Phones from iOS 27 to 27.1 can't say, and are touched as they are; one
# touched through WebDriverAgent is asked through it.
#
# Through WebDriverAgent, `elements` is its read of the frontmost app's
# tree (the phone has no remoteAXService before iOS 27). Otherwise
# `elements` reads the screen through the accessibility daemon's
# remoteAXService (axauditd), as Xcode's Device Hub does: it walks the
# frontmost app's accessibility tree and gives every element with a label,
# its frame in points of the screen as it's turned. Items inside a
# home-screen widget are drawn by the widget renderer, which gives their
# frames inside the widget; they're moved by where the widget sits, worked
# out from SpringBoard's grid of icons (widget_origins, layout), and left
# out when it can't be. The session stays open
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
# slate asks how SpringBoard is turned just before each tap and drag; the
# worker checks the lock alongside, and a touch this soon after goes by that
# check instead of asking the phone again.
CHECKED_SECONDS = 0.25
# The accessibility session closes after this long without a screen read.
AX_IDLE_SECONDS = 30


def major(version):
    """An iOS version's first number, 0 when it can't be read."""
    head = (version or "").split(".")[0]
    return int(head) if head.isdigit() else 0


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


async def states(notify, names):
    """The notification states of `names`, in their order, asked for all at
    once and then waited for: a round trip to the phone in all, not one a
    name. Raises NotificationStateError when the phone can't read one, as
    before iOS 27.2."""
    for name in names:
        await notify.service.send_request({"Command": "GetNotificationState", "Name": name}, wanting_reply=True)
    found = {}
    while len(found) < len(names):
        answer = await notify.service.receive_response()
        name = answer.get("Name")
        if answer.get("Command") == "RelayNotificationState" and name in names:
            found[name] = answer
    for name in names:
        if status := found[name].get("Status", 0):
            raise NotificationStateError(name, status)
    return [int(found[name]["State"]) for name in names]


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
REQUEST_APP = 1
REQUEST_FRONTMOST_APP = 4
REQUEST_ATTRIBUTES = 5
REQUEST_TREE_DUMP = 11
# Its attributes.
ATTR_CHILDREN = 8
ATTR_NAVIGATION_ORDER = 9
ATTR_FRAME = 21
ATTR_LABEL = 33
WALKED = [ATTR_CHILDREN, ATTR_NAVIGATION_ORDER, ATTR_FRAME, ATTR_LABEL]
ATTR_BUNDLE = 6
# The groups an app or a screen is laid out in: SpringBoard's page of
# icons and its dock, or each widget the widget renderer draws.
ATTR_GROUPS = 79
# An icon's picture, without its name under it.
ATTR_PICTURE = 114
# The process that draws the home screen's widgets, whose elements' frames
# are inside their widget rather than on the screen.
WIDGET_RENDERER = "com.apple.chrono.WidgetRenderer"
# How far an icon's picture can be from the grid and still be on it.
GRID_SLACK = 2
# How much longer a widget can be than the icons' pictures it stands for.
WIDGET_MARGIN = 20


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


def archive_request(kind, element=None, attributes=None, pid=None):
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
    parameters = {}
    if attributes is not None:
        parameters["attributes"] = add({"$class": named("NSArray"), "NS.objects": [add(each) for each in attributes]})
    if pid is not None:
        parameters["pid"] = add(pid)
    if parameters:
        keys = [add(key) for key in parameters]
        root["parameters"] = add({"$class": named("NSDictionary"), "NS.keys": keys, "NS.objects": list(parameters.values())})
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
        # The last widgets placed, with what the read found then.
        self.placed = (None, {})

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
        return await self.send([(kind, element, attributes, None) for element in elements])

    async def send(self, requests):
        """Sends the requests, each (kind, element, attributes, pid),
        without waiting between them, then their answers, in the same
        order."""
        loop = asyncio.get_running_loop()
        answers = [loop.create_future() for _ in requests]
        self.line.extend(answers)
        try:
            for request in requests:
                archived = archive_request(*request)
                await self.conn._ctrl_channel.invoke("processDataFromHost:", archived, expects_reply=False)
            answers = await asyncio.wait_for(asyncio.gather(*answers), AX_REQUEST_SECONDS)
        finally:
            # A request left unanswered would shift every later answer.
            self.line.clear()
        for (kind, *_), answer in zip(requests, answers):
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
        origins = await self.widget_origins(app, read)
        found, seen, todo = [], set(), [app]
        while todo:
            element = todo.pop()
            key = (element.pid, element.id)
            if key in seen or key not in read:
                continue
            seen.add(key)
            label, frame = read[key].get(ATTR_LABEL), read[key].get(ATTR_FRAME)
            if is_frame(frame) and key in origins:
                origin = origins[key]
                frame = origin and [frame[0] + origin[0], frame[1] + origin[1], frame[2], frame[3]]
            if isinstance(label, str) and label.strip() and is_frame(frame):
                found.append({"label": label, "frame": frame})
            todo += reversed(children(read[key]))
        return found

    async def widget_origins(self, app, read):
        """Where on the screen the widgets are whose items were read: each
        item's key, with its widget's top-left corner, or None for one that
        can't be placed, which is left out rather than tapped in the wrong
        place. The widget renderer gives its items' frames inside their
        widget and axauditd gives no widget's place, so the widgets are
        placed on SpringBoard's grid of icons (see layout). They're placed
        again only once the screen has changed, which takes about 0.1 s."""
        pids = sorted({pid for pid, _ in read if pid != app.pid})
        if not pids or len(pids) > AX_IN_FLIGHT:
            return {}
        found = signature(read)
        if self.placed[0] == found:
            return self.placed[1]
        try:
            # The apps of the processes the items are from, and SpringBoard's
            # groups; then what those apps are and the groups they draw,
            # and what's in SpringBoard's groups.
            *apps, about = await self.send(
                [(REQUEST_APP, None, None, pid) for pid in pids] + [(REQUEST_ATTRIBUTES, app, [ATTR_GROUPS], None)]
            )
            apps = [each for each in apps if isinstance(each, AXObject)]
            groups = objects(attributes_of(about).get(ATTR_GROUPS))[: AX_IN_FLIGHT - len(apps)]
            answers = await self.send(
                [(REQUEST_ATTRIBUTES, each, [ATTR_BUNDLE, ATTR_GROUPS], None) for each in apps]
                + [(REQUEST_ATTRIBUTES, group, [ATTR_CHILDREN, ATTR_NAVIGATION_ORDER], None) for group in groups]
            )
            widgets = {}
            for about in map(attributes_of, answers[: len(apps)]):
                if str(about.get(ATTR_BUNDLE)).startswith(WIDGET_RENDERER):
                    for group in objects(about.get(ATTR_GROUPS)):
                        widgets[(group.pid, group.id)] = group
            # SpringBoard's page of icons, in reading order: the group the
            # items from other processes are in.
            listed = (children(attributes_of(each)) for each in answers[len(apps) :])
            page = next((items for items in listed if any(item.pid in pids for item in items)), [])
            icons = [item for item in page if item.pid == app.pid]
            if not widgets or len(widgets) + len(icons) > AX_IN_FLIGHT:
                return {}
            # Each widget's size and items, and each icon's picture.
            answers = await self.send(
                [(REQUEST_ATTRIBUTES, group, [ATTR_CHILDREN, ATTR_FRAME], None) for group in widgets.values()]
                + [(REQUEST_ATTRIBUTES, icon, [ATTR_PICTURE], None) for icon in icons]
            )
            group_of, sizes = {}, {}
            for group, attributes in zip(widgets, map(attributes_of, answers)):
                frame = attributes.get(ATTR_FRAME)
                if not is_frame(frame):
                    continue
                sizes[group] = frame[2:]
                todo = objects(attributes.get(ATTR_CHILDREN))
                while todo:
                    item = todo.pop()
                    key = (item.pid, item.id)
                    if key in read and key not in group_of:
                        group_of[key] = group
                        todo += children(read[key])
            picture_of = {}
            for icon, attributes in zip(icons, map(attributes_of, answers[len(widgets) :])):
                if is_frame(attributes.get(ATTR_PICTURE)):
                    picture_of[(icon.pid, icon.id)] = attributes[ATTR_PICTURE]
            placed, seen = [], set()
            for item in page:
                key = (item.pid, item.id)
                if key in picture_of:
                    placed.append(("icon", picture_of[key]))
                elif key in group_of and group_of[key] not in seen:
                    seen.add(group_of[key])
                    placed.append(("widget", group_of[key], sizes[group_of[key]]))
            width = attributes_of(read.get((app.pid, app.id))).get(ATTR_FRAME)
            origins = layout(placed, width[2]) if is_frame(width) else {}
        except Exception as error:
            log(f"couldn't place the widgets: {type(error).__name__}: {error}")
            return {}
        self.placed = (found, {key: origins.get(group) for key, group in group_of.items()})
        return self.placed[1]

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


def is_frame(frame):
    return isinstance(frame, list) and len(frame) == 4 and all(isinstance(n, (int, float)) for n in frame)


def signature(read):
    """What a read found, comparable with another read's."""

    def plain(value):
        if isinstance(value, AXObject):
            return (value.pid, value.id)
        if isinstance(value, list):
            return tuple(map(plain, value))
        return value

    return sorted((key, sorted((name, plain(value)) for name, value in attributes.items())) for key, attributes in read.items())


def attributes_of(answer):
    return answer if isinstance(answer, dict) else {}


def objects(listed):
    return [each for each in listed or [] if isinstance(each, AXObject)] if isinstance(listed, list) else []


def layout(page, width):
    """Where each widget on a page of the home screen sits, by its group:
    its top-left corner in points. `page` lists the page's icons and
    widgets in reading order, ("icon", its picture's frame) or ("widget",
    its group, [width, height]), on a screen `width` points across.

    The page is a grid of cells, an icon in each, centred across the
    screen. A widget covers a block of cells and is centred on the pictures
    of the icons it stands for, as long as they are or a little longer
    (see step). Reading order goes along each row, a widget's top-left cell
    standing for it, so each widget takes the first free block after the
    item read before it. A page with no two columns of icons, icons off
    the grid, or a widget that doesn't fit gives nothing for it."""
    pictures = [entry[1] for entry in page if entry[0] == "icon"]
    widgets = [entry for entry in page if entry[0] == "widget"]
    if not pictures or not widgets:
        return {}
    side = sorted(picture[2] for picture in pictures)[len(pictures) // 2]
    xs, ys = distinct(p[0] for p in pictures), distinct(p[1] for p in pictures)
    if len(xs) < 2:
        return {}
    across = step(xs, [size[0] for _, _, size in widgets], side)
    down = step(ys, [size[1] for _, _, size in widgets], side)
    if not across or not down:
        return {}
    columns = int((width - side) / across + 1e-6) + 1
    left = (width - (columns - 1) * across - side) / 2
    cells = []
    for picture in pictures:
        column, row = on_grid(picture[0], left, across), on_grid(picture[1], ys[0], down)
        if column is None or row is None or column >= columns:
            return {}
        cells.append((row, column))
    taken, blocks, shift, cursor, icons = set(), {}, None, (0, -1), iter(cells)

    def block(row, column, rows, cols):
        cells = {(row + i, column + j) for i in range(rows) for j in range(cols)}
        return cells if column + cols <= columns and not cells & taken else None

    for entry in page:
        if entry[0] == "icon":
            row, column = next(icons)
            if shift is None:
                # The rows are counted from the first icon's; the widgets
                # read before it are above it, or before it in its row.
                first = cursor[0] if column > cursor[1] else cursor[0] + 1
                while (first, column) in taken:
                    first += 1
                shift = first - row
                for cell in ((r + shift, c) for r, c in cells):
                    if cell in taken:
                        return {}
                    taken.add(cell)
            cell = (row + shift, column)
            if cell <= cursor:
                return {}
            cursor = cell
            continue
        _, group, size = entry
        rows, cols = round((size[1] - side) / down) + 1, round((size[0] - side) / across) + 1
        spot = next(
            (
                (row, column)
                for row in range(cursor[0], cursor[0] + 64)
                for column in range(columns)
                if (row, column) > cursor and block(row, column, rows, cols)
            ),
            None,
        )
        if spot is None:
            continue
        taken |= block(*spot, rows, cols)
        blocks[group] = (*spot, rows, cols, size)
        cursor = spot
    return {
        group: (
            left + column * across + ((cols - 1) * across + side) / 2 - size[0] / 2,
            ys[0] + (row - shift) * down + ((rows - 1) * down + side) / 2 - size[1] / 2,
        )
        for group, (row, column, rows, cols, size) in blocks.items()
    }


def step(values, lengths, side):
    """The grid's step one way, from where the icons' pictures start
    (`values`, distinct) and the widgets' lengths that way: the longest
    that every distance between two pictures is a whole number of, more
    than a picture and at most two, and that makes every widget as long as
    the pictures of the icons it covers, or up to WIDGET_MARGIN longer.
    With the pictures all in one line, it comes from the widgets alone."""
    if len(values) > 1:
        gap = min(b - a for a, b in zip(values, values[1:]))
        tried = [gap / n for n in range(1, 9)]
    else:
        tried = sorted({(length - side) / n for length in lengths for n in range(1, 9)}, reverse=True)
    for each in tried:
        if not side < each <= 2 * side or any(on_grid(value, values[0], each) is None for value in values):
            continue
        spans = [round((length - side) / each) * each + side for length in lengths]
        if all(-GRID_SLACK <= length - span <= WIDGET_MARGIN for length, span in zip(lengths, spans)):
            return each
    return None


def on_grid(value, start, step):
    """Which line of a grid `value` is on, or None when it's off the grid."""
    n = round((value - start) / step)
    return n if n >= 0 and abs(start + n * step - value) <= GRID_SLACK else None


def distinct(values):
    """The values, sorted, with those within GRID_SLACK of the one before
    taken as the same."""
    kept = []
    for value in sorted(values):
        if not kept or value - kept[-1] > GRID_SLACK:
            kept.append(value)
    return kept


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


# The first iOS whose HID service takes touches from the Mac: an older
# phone is touched through WebDriverAgent.
HID_FIRST_IOS = 27
# WebDriverAgent's port on the phone, reached through the tunnel.
WDA_PORT = 8100
# How long WebDriverAgent gets to answer once xcodebuild has started it:
# about fifteen seconds, more the first time, when it's installed.
WDA_START_SECONDS = 150
# How long one request to WebDriverAgent gets.
WDA_REQUEST_SECONDS = 30
# How long xcodebuild gets to stop before it's killed.
WDA_STOP_SECONDS = 10
# The attributes a screen read leaves out, so WebDriverAgent asks less.
WDA_LEFT_OUT = "visible,accessible,enabled,value,placeholderValue,selected,hittable,index"
# The keys a HID usage code types, through WebDriverAgent.
WDA_KEYS = {40: "\n", 42: "\b", 43: "\t", 44: " "}
# The buttons on HID's consumer page WebDriverAgent presses, by name.
WDA_BUTTONS = {0x40: "home", 0xE9: "volumeUp", 0xEA: "volumeDown"}


class WdaError(Exception):
    pass


class Wda:
    """WebDriverAgent, an XCUITest runner, on a phone too old for the HID
    service: xcodebuild runs it from the build slate made for this phone,
    and its HTTP server is reached through the phone's tunnel."""

    def __init__(self, rsd, process, log_path, command, started):
        self.rsd = rsd
        self.process = process
        self.log_path = log_path
        self.command = command
        self.started = started
        self.session = None

    @staticmethod
    def built(home, udid):
        """The build slate made for this phone, or None."""
        products = os.path.join(home, "wda", udid, "Build", "Products")
        with contextlib.suppress(FileNotFoundError):
            runs = sorted(name for name in os.listdir(products) if name.endswith(".xctestrun"))
            if runs:
                return os.path.join(products, runs[-1])
        return None

    @classmethod
    async def start(cls, rsd, udid, xctestrun):
        folder = os.path.dirname(os.path.dirname(os.path.dirname(xctestrun)))
        log_path = os.path.join(folder, "run.log")
        command = [
            "xcodebuild", "test-without-building", "-xctestrun", xctestrun,
            "-destination", f"id={udid}", "-derivedDataPath", os.path.join(folder, "run"),
        ]
        started = int(time.time())
        with open(log_path, "w") as out:
            process = await asyncio.create_subprocess_exec(
                *command,
                stdin=asyncio.subprocess.DEVNULL, stdout=out, stderr=asyncio.subprocess.STDOUT,
                start_new_session=True,
            )
        wda = cls(rsd, process, log_path, command, started)
        log(f"WebDriverAgent starting: xcodebuild {process.pid}")
        try:
            await wda.ready()
            await wda.new_session()
        except BaseException:
            await wda.stop()
            raise
        return wda

    async def ready(self):
        began = time.monotonic()
        while time.monotonic() - began < WDA_START_SECONDS:
            if self.process.returncode is not None:
                raise WdaError(f"WebDriverAgent stopped while starting: {self.tail()}")
            with contextlib.suppress(OSError, asyncio.TimeoutError, asyncio.IncompleteReadError, WdaError, ValueError):
                status = await self.http("GET", "/status", timeout=3)
                if status.get("ready"):
                    log(f"WebDriverAgent ready in {time.monotonic() - began:.1f}s")
                    return
            await asyncio.sleep(1)
        raise WdaError(f"WebDriverAgent didn't answer in {WDA_START_SECONDS}s: {self.tail()}")

    def tail(self):
        with contextlib.suppress(OSError):
            with open(self.log_path, errors="replace") as file:
                lines = [line.strip() for line in file if line.strip()]
            said = [line for line in lines if "error" in line.lower() or "fail" in line.lower()]
            return " / ".join((said or lines)[-3:]) + f" (its log: {self.log_path})"
        return f"(its log: {self.log_path})"

    async def http(self, method, path, body=None, timeout=WDA_REQUEST_SECONDS):
        """One request, on a connection of its own; its answer's value."""
        reader, writer = await asyncio.wait_for(self.rsd.open_connection(self.rsd.service.address[0], WDA_PORT), timeout)
        try:
            data = json.dumps(body).encode() if body is not None else b""
            head = (
                f"{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n"
                f"Content-Length: {len(data)}\r\nConnection: close\r\n\r\n"
            )
            writer.write(head.encode() + data)
            await writer.drain()

            async def answer():
                lines = (await reader.readuntil(b"\r\n\r\n")).decode(errors="replace").split("\r\n")
                length = next((int(line.split(":", 1)[1]) for line in lines if line.lower().startswith("content-length:")), 0)
                return lines[0], await reader.readexactly(length)

            status, payload = await asyncio.wait_for(answer(), timeout)
        finally:
            writer.close()
        value = json.loads(payload or b"{}").get("value")
        if " 200 " not in f"{status} ":
            kind = value.get("error", "") if isinstance(value, dict) else ""
            message = value.get("message", status) if isinstance(value, dict) else status
            raise WdaError(f"{kind}: {message}" if kind else message)
        return value

    async def new_session(self):
        # A Flutter app never goes idle: don't wait for it to.
        capabilities = {"shouldWaitForQuiescence": False, "waitForIdleTimeout": 0}
        created = await self.http("POST", "/session", {"capabilities": {"alwaysMatch": capabilities}})
        self.session = created.get("sessionId") if isinstance(created, dict) else None
        if not self.session:
            raise WdaError(f"WebDriverAgent made no session: {created}")

    async def in_session(self, method, path, body=None):
        """A request in the session, made again in a new one when the
        session is gone."""
        try:
            return await self.http(method, f"/session/{self.session}{path}", body)
        except WdaError as error:
            if "session" not in str(error):
                raise
        await self.new_session()
        return await self.http(method, f"/session/{self.session}{path}", body)

    async def actions(self, moves):
        finger = {"type": "pointer", "id": "finger", "parameters": {"pointerType": "touch"}, "actions": moves}
        await self.in_session("POST", "/actions", {"actions": [finger]})

    async def tap(self, at, count):
        x, y = at
        moves = []
        for n in range(max(count, 1)):
            if n:
                moves.append({"type": "pause", "duration": round(BETWEEN_TAPS_SECONDS * 1000)})
            moves += [
                {"type": "pointerMove", "duration": 0, "x": x, "y": y},
                {"type": "pointerDown", "button": 0},
                {"type": "pause", "duration": round(TAP_SECONDS * 1000)},
                {"type": "pointerUp", "button": 0},
            ]
        await self.actions(moves)

    async def drag(self, start, end, ms):
        (x1, y1), (x2, y2) = start, end
        held = (
            {"type": "pause", "duration": max(ms, 0)}
            if (x1, y1) == (x2, y2)
            else {"type": "pointerMove", "duration": max(ms, 0), "x": x2, "y": y2}
        )
        await self.actions([
            {"type": "pointerMove", "duration": 0, "x": x1, "y": y1},
            {"type": "pointerDown", "button": 0},
            held,
            {"type": "pointerUp", "button": 0},
        ])

    async def button(self, page, code):
        name = WDA_BUTTONS.get(code) if page == 0x0C else None
        if name is None:
            raise WdaError(f"WebDriverAgent presses Home and the volume buttons, not HID {page:#x}/{code:#x}")
        if name == "home":
            await self.http("POST", "/wda/homescreen")
        else:
            await self.in_session("POST", "/wda/pressButton", {"name": name})

    async def key(self, usage):
        text = WDA_KEYS.get(usage)
        if text is None:
            raise WdaError(f"WebDriverAgent types Return, Backspace, Tab and Space, not HID usage {usage}")
        await self.in_session("POST", "/wda/keys", {"value": [text]})

    async def locked(self):
        return bool(await self.http("GET", "/wda/locked"))

    async def elements(self):
        """Every element of the frontmost app with a label and a frame on
        the screen, in points of the screen as it's turned."""
        tree = await self.in_session("GET", f"/source?format=json&excluded_attributes={WDA_LEFT_OUT}")
        found, stack = [], [tree] if isinstance(tree, dict) else []
        while stack and len(found) < AX_ELEMENTS:
            element = stack.pop()
            stack.extend(reversed(element.get("children") or []))
            label, rect = element.get("label"), element.get("rect") or {}
            frame = [rect.get(key) for key in ("x", "y", "width", "height")]
            if label and label.strip() and all(isinstance(n, (int, float)) for n in frame) and frame[2] > 0 and frame[3] > 0:
                found.append({"label": label, "frame": frame})
        return found

    async def stop(self):
        """Stops xcodebuild, and with it the runner on the phone."""
        if self.process.returncode is not None:
            return
        with contextlib.suppress(ProcessLookupError):
            os.killpg(self.process.pid, signal.SIGTERM)
        try:
            await asyncio.wait_for(self.process.wait(), WDA_STOP_SECONDS)
        except asyncio.TimeoutError:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(self.process.pid, signal.SIGKILL)


class Phone:
    """The tunnel, the touch session and the services kept open on them."""

    def __init__(self, udid, marker, home):
        self.udid = udid
        self.marker = marker
        self.home = home
        self.wda = None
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
        # The lock check made alongside the last orientation: (when, why).
        self.checked = None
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
            if 0 < major(about["ios"]) < HID_FIRST_IOS:
                xctestrun = Wda.built(self.home, self.udid)
                if xctestrun is None:
                    return {"error": "WebDriverAgent isn't built for this phone", "wda": True, **about}
                # It says whether the phone is locked; the notification
                # proxy has no lock state to read before iOS 27.2.
                self.tells_lock = False
                self.wda = await Wda.start(self.rsd, self.udid, xctestrun)
            else:
                await self.end_orphan()
                self.hid = await self.stack.enter_async_context(touch_session(self.rsd))
            orientation = await self.orientation()
        except Exception as error:
            return {"error": f"{type(error).__name__}: {error}", **about}
        ready = {"ready": True, "width": width, "height": height, "orientation": orientation, **about}
        if self.wda is None:
            return {**ready, "touch": "hid"}
        runner = {"pid": self.wda.process.pid, "started": self.wda.started, "command": self.wda.command}
        return {**ready, "touch": "wda", "runner": runner}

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

    async def orientation_and_lock(self):
        """How SpringBoard is turned, with the lock checked at the same time
        on its own connection, for the touch that follows. A check that fails
        is left for that touch to make itself."""
        if self.wda is not None or not self.tells_lock:
            return await self.orientation()
        orientation, why = await asyncio.gather(self.orientation(), self.unseen(), return_exceptions=True)
        if isinstance(orientation, BaseException):
            raise orientation
        if isinstance(why, BaseException):
            log(f"checking the lock: {type(why).__name__}: {why}")
        else:
            self.checked = (time.monotonic(), why)
        return orientation

    async def unseen(self):
        """Why a touch now wouldn't reach the app, or None when it would or
        the phone can't say: it's locked, or its screen is off."""
        if self.wda is not None:
            if await self.wda.locked():
                return f"{self.name} is locked, so a touch would reach the lock screen, not the app: unlock it, and turn Auto-Lock off"
            return None
        if not self.tells_lock:
            return None
        try:
            if self.notify is None:
                self.notify = await self.stack.enter_async_context(RemoteNotificationProxyService(self.rsd))
            locked, blanked = await states(self.notify, (LOCKED, BLANKED))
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
        if self.wda is not None:
            return await self.wda.elements()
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
        checked, self.checked = self.checked, None
        if op == "orientation":
            if request.get("touch"):
                return {"orientation": await self.orientation_and_lock()}
            return {"orientation": await self.orientation()}
        if op == "elements":
            return {"elements": await self.elements()}
        if op in ("tap", "drag", "key"):
            if checked and time.monotonic() - checked[0] < CHECKED_SECONDS:
                why = checked[1]
            else:
                why = await self.unseen()
            if why:
                return {"error": why, "locked": True}
        if self.wda is not None:
            return await self.play_wda(op, request)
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

    async def play_wda(self, op, request):
        """A touch through WebDriverAgent, whose places are points of the
        screen as it's turned, not the HID touchscreen's."""
        if op == "tap":
            await self.wda.tap(request["at"], request.get("count", 1))
        elif op == "drag":
            await self.wda.drag(request["from"], request["to"], request.get("ms", 300))
        elif op == "button":
            await self.wda.button(request["page"], request["code"])
        elif op == "key":
            await self.wda.key(request["usage"])
        else:
            return {"error": f"no such request: {op!r}"}
        return {"ok": True}

    async def alive(self):
        if self.wda is not None and self.wda.process.returncode is not None:
            raise WdaError(f"WebDriverAgent stopped: {self.wda.tail()}")
        await asyncio.wait_for(self.rsd.get_value(key="DeviceName"), HEARTBEAT_TIMEOUT)

    async def close(self):
        if self.wda is not None:
            with contextlib.suppress(Exception):
                await self.wda.stop()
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
    home = os.path.dirname(path)
    phone = Phone(udid, os.path.join(home, f"ax-{udid}.pid"), home)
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
