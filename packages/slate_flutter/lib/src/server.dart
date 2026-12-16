import 'dart:async';
import 'dart:io';
import 'dart:math';

import 'package:clock/clock.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter/widgets.dart' as widgets show runApp;

import 'dispatcher.dart';
import 'driver.dart';
import 'handler.dart';
import 'look.dart';
import 'messages.g.dart';
import 'peer.dart';
import 'permissions.dart';

/// The first port the server tries on iOS, and how many after it.
const int firstPort = 7528;
const int portCount = 10;

/// What a token may be: 32 to 256 letters, digits, `-` or `_`.
final RegExp tokenPattern = RegExp(r'^[A-Za-z0-9_-]{32,256}$');

/// The app's built-in Slate server, which hands `slate` the app's semantics
/// tree, acts on its nodes and takes screenshots, on the device's loopback
/// only. See docs/protocol.md in the slate repository.
abstract final class SlateServer {
  static HttpServer? _server;
  static ServerSocket? _socket;
  static SlateDriver? _driver;
  static Future<void>? _starting;
  static SlateLook _look = SlateLook.none;
  static LookReport _report = LookReport.nothing;

  /// Whether this is a debug build, which serves without a launch token.
  /// Profile and release builds serve only when launched with one.
  @visibleForTesting
  static bool debugBuild = kDebugMode;

  /// Where the server learns the app's id, the launch token and the port
  /// asked for.
  @visibleForTesting
  static SlateHostApi host = SlateHostApi();

  /// The server, while it serves.
  @visibleForTesting
  static HttpServer? get server => _server;

  /// The time and look this launch was given, each null when it wasn't:
  /// always [SlateLook.none] in an app that doesn't start with [runApp].
  static SlateLook get look => _look;

  /// What `GET /info` says the app takes.
  @visibleForTesting
  static LookReport get report => _report;

  /// Runs [app] as Flutter's `runApp` does, in the time and look the
  /// computer launched it with, and turns the server on as [start] does.
  /// Call it in `main` in place of `runApp`, before anything else makes the
  /// binding: it makes its own, whose platform dispatcher has the launch's
  /// appearance, text size and locale in place of the device's, and runs
  /// the app in a zone whose `clock` from `package:clock` stays on the
  /// launch's time. Pass [accent] true when the app colours itself from
  /// [look]'s accent, so slate knows it takes one.
  ///
  /// The look is taken only when the server turns on: always in a debug
  /// build, and in a profile or release build only when launched with a
  /// token. Otherwise, or when a binding was made before it, it runs the
  /// app as `runApp` does and takes none. See docs/time-and-look.md in the
  /// slate repository.
  static Future<void> runApp(Widget app, {bool accent = false}) async {
    if (_bindingMade()) {
      _say('takes no look: the binding was made before SlateServer.runApp');
      unawaited(start());
      widgets.runApp(app);
      return;
    }
    DateTime? fixed;
    final outside = clock;
    // The binding is made in the zone, so the callbacks it hands the engine
    // (frames, gestures, platform messages) run in it and read its clock.
    return withClock(Clock(() => fixed ?? outside.now()), () async {
      SlateBinding.make();
      // Android answers once an activity attaches; an engine that never
      // gets one still runs the app, without the look.
      final launched = await _launchedLook().timeout(
        lookWait,
        onTimeout: () {
          _say('takes no look: the platform didn\'t give it within ${lookWait.inSeconds} s');
          return null;
        },
      );
      if (launched != null) {
        final (look, report) = takeLook(launched, SlateBinding.dispatcher, accent: accent, platform: platform);
        fixed = look.time;
        _look = look;
        _report = report;
        _notify();
      }
      unawaited(start());
      widgets.runApp(app);
    });
  }

  /// Whether the app already has a binding: `WidgetsBinding.instance`
  /// throws until one is made.
  static bool _bindingMade() {
    try {
      WidgetsBinding.instance;
      return true;
    } on Object {
      return false;
    }
  }

  /// How long [runApp] waits for the launch's look before it runs the app
  /// without it.
  static const Duration lookWait = Duration(seconds: 5);

  /// The platform the app runs on, whose plugin can set the time zone.
  @visibleForTesting
  static String platform = Platform.operatingSystem;

  /// The launch's settings when the server turns on, or null when it
  /// doesn't or the platform side can't say.
  static Future<LaunchedLook?> _launchedLook() async {
    try {
      if (servePlan(debug: debugBuild, launched: await _launchToken()) == null) return null;
    } on NotServing {
      return null;
    }
    try {
      final launched = LaunchedLook.read(await host.launchSettings());
      for (final reason in launched.refused) {
        _say('not taking $reason');
      }
      return launched;
    } catch (error) {
      _say('takes no look: $error');
      return null;
    }
  }

  /// Tells whatever listens that the look the binding sees changed.
  static void _notify() {
    final binding = WidgetsBinding.instance;
    binding
      ..handlePlatformBrightnessChanged()
      ..handleTextScaleFactorChanged()
      ..handleLocaleChanged();
  }

  /// Turns the server on: always in a debug build, and in a profile or
  /// release build only when the computer launched the app with a token.
  /// Call it once in `main`, before or after `runApp`; it never throws, and
  /// the app carries on whether or not it serves. It prints where it
  /// serves, or why it doesn't, except in a profile or release build
  /// launched without a token, which prints nothing and opens no port.
  static Future<void> start() => _starting ??= _start();

  /// Turns the server off.
  static Future<void> stop() async {
    await _starting;
    _starting = null;
    await _server?.close(force: true);
    await _socket?.close();
    _server = null;
    _socket = null;
    _driver?.dispose();
    _driver = null;
  }

  static Future<void> _start() async {
    WidgetsFlutterBinding.ensureInitialized();
    try {
      final plan = servePlan(debug: debugBuild, launched: await _launchToken());
      if (plan == null) return;
      final app = await host.appInfo();
      final socket = await _bind(app);
      // Only adb reaches an Android app's socket: any app on the phone can
      // launch this one with a token of its own, but none connects as shell.
      final server = HttpServer.listenOn(Platform.isAndroid ? GuardedServerSocket(socket, fromAdb) : socket);
      final driver = SlateDriver(origin: _viewOrigin)..start();
      server.listen(
        SlateHandler(
          driver: driver,
          app: app,
          permissions: SlatePermissions(host),
          token: plan.token,
          look: _report,
        ).call,
      );
      _socket = socket;
      _server = server;
      _driver = driver;
      final where = socket.address.type == InternetAddressType.unix
          ? socket.address.address
          : '127.0.0.1:${socket.port}';
      _say('serving on $where${plan.made ? ' with token ${plan.token}' : ''}');
    } on NotServing catch (reason) {
      _say('not serving: ${reason.message}');
    } catch (error) {
      _say('not serving: $error');
    }
  }

  /// Where the app's view is on the screen, in pixels, for OS taps.
  static Future<Offset?> _viewOrigin() async {
    final origin = await host.viewOrigin();
    return origin == null ? null : Offset(origin.x, origin.y);
  }

  /// The launch token, or null when there's none or the platform side can't
  /// say, which a profile or release build takes as no token.
  static Future<String?> _launchToken() async {
    try {
      return await host.launchToken();
    } on Object {
      return null;
    }
  }

  /// Android: the abstract Unix socket `@slate_<package>`. iOS: loopback
  /// TCP on `SLATE_PORT`, or the first free port from 7528 to 7537. The
  /// port comes from the platform side: `Platform.environment` is empty on
  /// iOS.
  static Future<ServerSocket> _bind(AppInfo app) async {
    if (Platform.isAndroid) {
      return ServerSocket.bind(InternetAddress('@slate_${app.id}', type: InternetAddressType.unix), 0);
    }
    final asked = await host.launchPort();
    if (asked != null) {
      final port = int.tryParse(asked);
      if (port == null || port < 1 || port > 65535) throw const NotServing('SLATE_PORT must be a port number');
      try {
        return await ServerSocket.bind(InternetAddress.loopbackIPv4, port);
      } on SocketException {
        throw NotServing('port $port is in use');
      }
    }
    for (var port = firstPort; port < firstPort + portCount; port++) {
      try {
        return await ServerSocket.bind(InternetAddress.loopbackIPv4, port);
      } on SocketException {
        continue;
      }
    }
    throw const NotServing('ports $firstPort-${firstPort + portCount - 1} are in use');
  }
}

/// Puts [launched] in place on [dispatcher], and says what the app takes
/// and what it set: every setting but the accent, which only an app that
/// said so with [accent] takes, and the zone only where the plugin sets it.
(SlateLook, LookReport) takeLook(
  LaunchedLook launched,
  SlatePlatformDispatcher dispatcher, {
  required bool accent,
  required String platform,
}) {
  final zone = platform == 'ios' || platform == 'android';
  final takes = [
    for (final key in lookSettings)
      if ((key != 'accent' || accent) && (key != 'zone' || zone)) key,
  ];
  final look = launched.look;
  dispatcher
    ..brightness = look.appearance
    ..textScale = look.textSize
    ..preferredLocale = look.locale;
  final set = {
    for (final MapEntry(:key, :value) in launched.values.entries)
      if (takes.contains(key)) key: value,
  };
  return (look, LookReport(takes: takes, set: set));
}

/// The token to serve with, and whether the app made it, or null when this
/// build doesn't serve: a profile or release build launched without a
/// token. A token that isn't 32 to 256 letters, digits, `-` or `_` is the
/// computer's mistake, and no build serves with it.
({String token, bool made})? servePlan({required bool debug, required String? launched}) {
  if (launched != null) {
    if (!tokenPattern.hasMatch(launched)) {
      throw const NotServing('SLATE_TOKEN must be 32 to 256 letters, digits, - or _');
    }
    return (token: launched, made: false);
  }
  return debug ? (token: newToken(), made: true) : null;
}

/// A new token: 32 random bytes as 64 lowercase hex characters.
String newToken() {
  final random = Random.secure();
  return List.generate(32, (_) => random.nextInt(256).toRadixString(16).padLeft(2, '0')).join();
}

void _say(String line) {
  // The serving line is how the person or tool running the app finds the
  // server, so it goes out in every build.
  // ignore: avoid_print
  print('slate: $line');
}

/// Why the server doesn't serve.
class NotServing implements Exception {
  const NotServing(this.message);

  final String message;
}
