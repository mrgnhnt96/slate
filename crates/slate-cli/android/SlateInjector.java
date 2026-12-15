// slate's injector: one process on an Android device that plays a whole
// run's touches, so a tap isn't a new `input` process (and a new Java VM)
// each time.
//
// slate pushes it as a dex and starts it with
//
//     CLASSPATH=<dex> app_process / SlateInjector <socket> [<wait ms>]
//
// It listens on the abstract socket <socket>, which slate reaches with
// `adb forward tcp:0 localabstract:<socket>`. It takes one client, the slate
// that started it, and exits when that client goes, or when none comes
// within <wait ms> (30 s by default): a slate that's killed leaves nothing
// running on the device.
//
// The client sends a line and reads a line back, `ok ...` or `err <why>`:
//
//     hello                    ok slate-injector <version> api <sdk>
//     size                     ok <width> <height>    (the screen as it's turned now)
//     tap <x> <y> <count>      ok
//     swipe <x1> <y1> <x2> <y2> <ms>   ok   (a press that doesn't move is a long press)
//     key <KEYCODE_NAME or number>     ok
//     quit                     ok, and it exits
//
// Places are the screen's pixels. Each event goes through InputManager's
// injectInputEvent, the way `input` sends it, and is waited for until the
// app has handled it.
//
// Build it with scripts/build-injector.sh.

import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Build;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;

public final class SlateInjector {
    /** Changes when the protocol does. */
    static final int VERSION = 1;

    /** InputManager.INJECT_INPUT_EVENT_MODE_WAIT_FOR_FINISH. */
    static final int WAIT_FOR_FINISH = 2;

    /** How often a swipe moves, in milliseconds. */
    static final long MOVE_EVERY = 5;

    /** The pause between two taps of a double tap: more than a double tap's 40 ms minimum. */
    static final long BETWEEN_TAPS = 80;

    static Object inputManager;
    static Method inject;
    static Method setDisplayId;
    static Object displays;
    static Method displayInfo;
    static int touchscreen;

    public static void main(String[] args) throws Exception {
        if (args.length < 1) {
            System.err.println("usage: SlateInjector <socket> [<wait ms>]");
            System.exit(2);
        }
        long wait = args.length > 1 ? Long.parseLong(args[1]) : 30000;
        prepare();
        LocalServerSocket server = new LocalServerSocket(args[0]);
        System.out.println("listening on " + args[0]);
        final Thread main = Thread.currentThread();
        final long deadline = wait;
        Thread watchdog = new Thread(() -> {
            try {
                Thread.sleep(deadline);
                System.out.println("no client within " + deadline + " ms");
                System.exit(0);
            } catch (InterruptedException taken) {
                // A client came.
            }
        });
        watchdog.setDaemon(true);
        watchdog.start();
        LocalSocket client = server.accept();
        watchdog.interrupt();
        server.close();
        serve(client);
        System.exit(0);
    }

    /** Finds the hidden APIs it needs, once. */
    static void prepare() throws Exception {
        Class<?> manager;
        try {
            // Android 14 moved injectInputEvent here.
            manager = Class.forName("android.hardware.input.InputManagerGlobal");
        } catch (ClassNotFoundException old) {
            manager = Class.forName("android.hardware.input.InputManager");
        }
        inputManager = manager.getDeclaredMethod("getInstance").invoke(null);
        inject = manager.getMethod("injectInputEvent", InputEvent.class, int.class);
        try {
            setDisplayId = MotionEvent.class.getMethod("setDisplayId", int.class);
        } catch (NoSuchMethodException old) {
            setDisplayId = null;
        }
        Class<?> global = Class.forName("android.hardware.display.DisplayManagerGlobal");
        displays = global.getDeclaredMethod("getInstance").invoke(null);
        displayInfo = global.getMethod("getDisplayInfo", int.class);
        touchscreen = deviceFor(InputDevice.SOURCE_TOUCHSCREEN);
    }

    /** The first input device with `source`, as `input` picks one; 0 when there's none. */
    static int deviceFor(int source) {
        for (int id : InputDevice.getDeviceIds()) {
            InputDevice device = InputDevice.getDevice(id);
            if (device != null && device.supportsSource(source)) {
                return id;
            }
        }
        return 0;
    }

    static void serve(LocalSocket client) throws Exception {
        BufferedReader in = new BufferedReader(new InputStreamReader(client.getInputStream(), StandardCharsets.UTF_8));
        OutputStream out = client.getOutputStream();
        String line;
        while ((line = in.readLine()) != null) {
            String answer;
            boolean quit = line.trim().equals("quit");
            try {
                answer = quit ? "ok" : handle(line.trim().split("\\s+"));
            } catch (Throwable error) {
                Throwable cause = error.getCause() != null ? error.getCause() : error;
                answer = "err " + cause.toString().replace('\n', ' ');
            }
            out.write((answer + "\n").getBytes(StandardCharsets.UTF_8));
            out.flush();
            if (quit) {
                break;
            }
        }
        client.close();
    }

    static String handle(String[] words) throws Exception {
        switch (words[0]) {
            case "hello":
                return "ok slate-injector " + VERSION + " api " + Build.VERSION.SDK_INT;
            case "size":
                Object info = displayInfo.invoke(displays, 0);
                Field width = info.getClass().getField("logicalWidth");
                Field height = info.getClass().getField("logicalHeight");
                return "ok " + width.getInt(info) + " " + height.getInt(info);
            case "tap":
                need(words, 4);
                tap(number(words[1]), number(words[2]), Integer.parseInt(words[3]));
                return "ok";
            case "swipe":
                need(words, 6);
                swipe(number(words[1]), number(words[2]), number(words[3]), number(words[4]),
                        Long.parseLong(words[5]));
                return "ok";
            case "key":
                need(words, 2);
                key(words[1]);
                return "ok";
            default:
                return "err no such command: " + words[0];
        }
    }

    static void need(String[] words, int count) {
        if (words.length != count) {
            throw new IllegalArgumentException(words[0] + " takes " + (count - 1) + " numbers");
        }
    }

    static float number(String word) {
        return Float.parseFloat(word);
    }

    static void tap(float x, float y, int count) throws Exception {
        for (int i = 0; i < Math.max(count, 1); i++) {
            if (i > 0) {
                Thread.sleep(BETWEEN_TAPS);
            }
            long now = SystemClock.uptimeMillis();
            motion(MotionEvent.ACTION_DOWN, now, now, x, y, 1f);
            motion(MotionEvent.ACTION_UP, now, now, x, y, 0f);
        }
    }

    static void swipe(float x1, float y1, float x2, float y2, long ms) throws Exception {
        long start = SystemClock.uptimeMillis();
        long end = start + Math.max(ms, 0);
        motion(MotionEvent.ACTION_DOWN, start, start, x1, y1, 1f);
        long now = SystemClock.uptimeMillis();
        while (now < end) {
            float along = (float) (now - start) / (float) (end - start);
            motion(MotionEvent.ACTION_MOVE, start, now, x1 + (x2 - x1) * along, y1 + (y2 - y1) * along, 1f);
            Thread.sleep(Math.min(MOVE_EVERY, Math.max(end - SystemClock.uptimeMillis(), 1)));
            now = SystemClock.uptimeMillis();
        }
        motion(MotionEvent.ACTION_MOVE, start, now, x2, y2, 1f);
        motion(MotionEvent.ACTION_UP, start, now, x2, y2, 0f);
    }

    static void key(String name) throws Exception {
        int code = name.matches("\\d+") ? Integer.parseInt(name) : KeyEvent.keyCodeFromString(name);
        if (code == KeyEvent.KEYCODE_UNKNOWN) {
            throw new IllegalArgumentException("no such key: " + name);
        }
        long now = SystemClock.uptimeMillis();
        send(new KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, 0, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0,
                InputDevice.SOURCE_KEYBOARD));
        send(new KeyEvent(now, now, KeyEvent.ACTION_UP, code, 0, 0, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0,
                InputDevice.SOURCE_KEYBOARD));
    }

    static void motion(int action, long down, long at, float x, float y, float pressure) throws Exception {
        MotionEvent event =
                MotionEvent.obtain(down, at, action, x, y, pressure, 1f, 0, 1f, 1f, touchscreen, 0);
        event.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        if (setDisplayId != null) {
            setDisplayId.invoke(event, 0);
        }
        try {
            send(event);
        } finally {
            event.recycle();
        }
    }

    static void send(InputEvent event) throws Exception {
        if (!(Boolean) inject.invoke(inputManager, event, WAIT_FOR_FINISH)) {
            throw new IllegalStateException("the system didn't take the event");
        }
    }
}
