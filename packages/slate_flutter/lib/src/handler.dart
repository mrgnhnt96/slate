import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data' show BytesBuilder;

import 'driver.dart';
import 'errors.dart';
import 'look.dart';
import 'messages.g.dart';
import 'overlay.dart';
import 'permissions.dart';

/// The largest request body the server reads.
const int maxBody = 1024 * 1024;

const Set<String> _loopbackHosts = {'127.0.0.1', 'localhost', '[::1]'};

/// Answers each request as docs/protocol.md says, one at a time in the
/// order they arrive.
class SlateHandler {
  SlateHandler({
    required this.driver,
    required this.app,
    required this.permissions,
    required String token,
    this.look = LookReport.nothing,
    SlateOverlay? overlay,
  }) : overlay = overlay ?? SlateOverlay(driver),
       _token = utf8.encode(token);

  final SlateDriver driver;
  final AppInfo app;

  /// What the app took of the launch's time and look, for `GET /info`.
  final LookReport look;
  final SlatePermissions permissions;

  /// What `slate pick` and `slate record` draw over the app.
  final SlateOverlay overlay;
  final List<int> _token;
  Future<void> _last = Future.value();

  /// Queues [request] behind the ones before it.
  void call(HttpRequest request) {
    _last = _last.then((_) => _answer(request));
  }

  Future<void> _answer(HttpRequest request) async {
    final response = request.response;
    try {
      _check(request);
      switch ((request.method, request.uri.path)) {
        case ('GET', '/info'):
          await _json(response, await driver.info(app, look: look));
        case ('GET', '/tree'):
          await _json(response, await driver.tree());
        case ('POST', '/act'):
          await _json(response, await driver.act(await _body(request)));
        case ('GET', '/idle'):
          await _json(response, driver.idle());
        case ('POST', '/wait'):
          await _json(response, await driver.wait(await _body(request)));
        case ('GET', '/permissions'):
          await _json(response, await permissions.read());
        case ('POST', '/permissions'):
          await _json(response, await permissions.request(await _body(request)));
        case ('GET', '/overlay'):
          await _json(response, overlay.read());
        case ('POST', '/overlay'):
          await _json(response, overlay.set(await _body(request)));
        case ('GET', '/shot'):
          final (png, scale) = await driver.shot();
          response.headers
            ..contentType = ContentType('image', 'png')
            ..set('Slate-Scale', scale.toString());
          response.add(png);
          await response.close();
        default:
          throw SlateError(404, 'no_endpoint', 'no endpoint is ${request.method} ${request.uri.path}');
      }
    } on SlateError catch (error) {
      await _fail(response, error);
    } catch (error) {
      await _fail(response, SlateError(500, 'internal', '$error'));
    }
  }

  /// The Host, Origin and token checks every request goes through before
  /// its body is read.
  void _check(HttpRequest request) {
    if (!_loopbackHosts.contains(_hostPart(request.headers.value(HttpHeaders.hostHeader)))) {
      throw const SlateError(403, 'forbidden', 'the Host must be 127.0.0.1, localhost or [::1]');
    }
    if (request.headers.value('origin') != null) {
      throw const SlateError(403, 'forbidden', 'requests with an Origin are refused');
    }
    final auth = request.headers.value(HttpHeaders.authorizationHeader);
    const bearer = 'Bearer ';
    if (auth == null || !auth.startsWith(bearer) || !_sameToken(utf8.encode(auth.substring(bearer.length)))) {
      throw const SlateError(401, 'unauthorized', 'send Authorization: Bearer <token>, with the app\'s token');
    }
  }

  /// Compares in constant time for tokens of the same length.
  bool _sameToken(List<int> given) {
    if (given.length != _token.length) return false;
    var diff = 0;
    for (var i = 0; i < given.length; i++) {
      diff |= given[i] ^ _token[i];
    }
    return diff == 0;
  }
}

/// The host part of a Host header: `127.0.0.1` of `127.0.0.1:7528`,
/// `[::1]` of `[::1]:7528`.
String? _hostPart(String? host) {
  if (host == null) return null;
  if (host.startsWith('[')) {
    final end = host.indexOf(']');
    return end < 0 ? host : host.substring(0, end + 1);
  }
  final colon = host.indexOf(':');
  return colon < 0 ? host : host.substring(0, colon);
}

Future<Object?> _body(HttpRequest request) async {
  if (request.contentLength > maxBody) throw _tooLarge();
  final bytes = BytesBuilder(copy: false);
  await for (final chunk in request) {
    bytes.add(chunk);
    if (bytes.length > maxBody) throw _tooLarge();
  }
  try {
    return jsonDecode(utf8.decode(bytes.takeBytes()));
  } on FormatException catch (error) {
    throw SlateError.badRequest('the body isn\'t JSON: ${error.message}');
  }
}

/// Answers [error] and closes the connection. Some of the body may still
/// be unread, and `HttpServer` holds a response back until the body has
/// been read, so the answer goes straight to the socket.
Future<void> _fail(HttpResponse response, SlateError error) async {
  final body = utf8.encode(jsonEncode(error.toJson()));
  response
    ..statusCode = error.status
    ..persistentConnection = false
    ..headers.contentType = ContentType.json
    ..contentLength = body.length;
  final socket = await response.detachSocket();
  try {
    socket.add(body);
    await socket.flush();
  } finally {
    socket.destroy();
  }
}

SlateError _tooLarge() => const SlateError(413, 'too_large', 'the body is over 1 MiB');

Future<void> _json(HttpResponse response, Object? body, {int status = 200}) async {
  response
    ..statusCode = status
    ..headers.contentType = ContentType.json
    ..write(jsonEncode(body));
  await response.close();
}
