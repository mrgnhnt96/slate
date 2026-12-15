import 'dart:async';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

import 'driver.dart';
import 'handler.dart';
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
        SlateHandler(driver: driver, app: app, permissions: SlatePermissions(host), token: plan.token).call,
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
