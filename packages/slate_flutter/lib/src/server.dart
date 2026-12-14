import 'dart:async';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';

import 'driver.dart';
import 'handler.dart';
import 'messages.g.dart';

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
  static SlateDriver? _driver;
  static Future<void>? _starting;

  /// Turns the server on, in debug builds. Call it once in `main`, before
  /// or after `runApp`; it never throws, and the app carries on whether or
  /// not it serves. It prints where it serves, or why it doesn't.
  static Future<void> start() => _starting ??= _start();

  /// Turns the server off.
  static Future<void> stop() async {
    await _starting;
    _starting = null;
    await _server?.close(force: true);
    _server = null;
    _driver?.dispose();
    _driver = null;
  }

  static Future<void> _start() async {
    if (!kDebugMode) return;
    WidgetsFlutterBinding.ensureInitialized();
    try {
      final launched = Platform.environment['SLATE_TOKEN'];
      if (launched != null && !tokenPattern.hasMatch(launched)) {
        throw const _NotServing('SLATE_TOKEN must be 32 to 256 letters, digits, - or _');
      }
      final token = launched ?? newToken();
      final app = await SlateHostApi().appInfo();
      final server = await _bind(app);
      final driver = SlateDriver()..start();
      server.listen(SlateHandler(driver: driver, app: app, token: token).call);
      _server = server;
      _driver = driver;
      final where = server.address.type == InternetAddressType.unix
          ? server.address.address
          : '127.0.0.1:${server.port}';
      _say('serving on $where${launched == null ? ' with token $token' : ''}');
    } on _NotServing catch (reason) {
      _say('not serving: ${reason.message}');
    } catch (error) {
      _say('not serving: $error');
    }
  }

  /// Android: the abstract Unix socket `@slate_<package>`. iOS: loopback
  /// TCP on `SLATE_PORT`, or the first free port from 7528 to 7537.
  static Future<HttpServer> _bind(AppInfo app) async {
    if (Platform.isAndroid) {
      return HttpServer.bind(InternetAddress('@slate_${app.id}', type: InternetAddressType.unix), 0);
    }
    final asked = Platform.environment['SLATE_PORT'];
    if (asked != null) {
      final port = int.tryParse(asked);
      if (port == null || port < 1 || port > 65535) throw const _NotServing('SLATE_PORT must be a port number');
      try {
        return await HttpServer.bind(InternetAddress.loopbackIPv4, port);
      } on SocketException {
        throw _NotServing('port $port is in use');
      }
    }
    for (var port = firstPort; port < firstPort + portCount; port++) {
      try {
        return await HttpServer.bind(InternetAddress.loopbackIPv4, port);
      } on SocketException {
        continue;
      }
    }
    throw const _NotServing('ports $firstPort-${firstPort + portCount - 1} are in use');
  }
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

class _NotServing implements Exception {
  const _NotServing(this.message);

  final String message;
}
