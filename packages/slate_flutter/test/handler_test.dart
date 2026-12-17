import 'dart:convert';
import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/slate_flutter.dart' show SlateLoading;
import 'package:slate_flutter/src/driver.dart';
import 'package:slate_flutter/src/handler.dart';
import 'package:slate_flutter/src/messages.g.dart';
import 'package:slate_flutter/src/permissions.dart';
import 'package:slate_flutter/src/server.dart';

const String token = 'test-token-0123456789abcdef0123456789';

/// A response's status, headers and body.
typedef Answer = ({int status, HttpHeaders headers, List<int> body});

extension on Answer {
  Object? get json => jsonDecode(utf8.decode(body));
}

void main() {
  late HttpServer server;
  late HttpClient client;
  late SlateDriver driver;
  var pressed = 0;

  /// Sends a request to the server; [headers] replace the defaults, which
  /// carry the token.
  Future<Answer> send(
    String method,
    String path, {
    Object? json,
    List<int>? bytes,
    Map<String, String> headers = const {},
  }) async {
    final request = await client.open(method, '127.0.0.1', server.port, path);
    request.headers.set(HttpHeaders.authorizationHeader, 'Bearer $token');
    headers.forEach(request.headers.set);
    if (json != null) request.write(jsonEncode(json));
    if (bytes != null) request.add(bytes);
    final response = await request.close();
    final body = await response.fold(<int>[], (all, chunk) => all..addAll(chunk));
    return (status: response.statusCode, headers: response.headers, body: body);
  }

  /// Runs [body] against a server over the given app, outside the test's
  /// fake clock, since sockets need real time.
  Future<void> serve(WidgetTester tester, Future<void> Function() body) async {
    pressed = 0;
    // A server draws real frames; here the tester has drawn them already.
    driver = SlateDriver(frame: () async {}, pause: (_) async {})..start();
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Semantics(
            identifier: 'add',
            child: ElevatedButton(onPressed: () => pressed++, child: const Text('Add')),
          ),
        ),
      ),
    );
    await tester.runAsync(() async {
      server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      final app = AppInfo(id: 'dev.slate.test', name: 'Test', version: '1.0.0', build: '1');
      server.listen(
        SlateHandler(
          driver: driver,
          app: app,
          permissions: SlatePermissions(_Host(), platform: 'ios'),
          token: token,
        ).call,
      );
      // Widget tests swap HttpClient for one that answers 400 to all.
      client = HttpOverrides.runWithHttpOverrides(HttpClient.new, _Real());
      try {
        await body();
      } finally {
        client.close(force: true);
        await server.close(force: true);
      }
    });
    driver.dispose();
  }

  testWidgets('GET /info says what the server is and can do', (tester) async {
    await serve(tester, () async {
      final answer = await send('GET', '/info');
      expect(answer.status, 200);
      expect(answer.headers.contentType?.mimeType, 'application/json');
      final info = answer.json! as Map;
      expect(info['protocol'], 1);
      expect(info['kit'], 'flutter');
      expect(info['mode'], 'debug');
      expect(info['app'], {'id': 'dev.slate.test', 'name': 'Test', 'version': '1.0.0', 'build': '1'});
      expect(info['act'], containsAll(['press', 'set_text', 'type']));
      expect(info['idle'], isTrue);
      expect(info['overlay'], isTrue);
    });
  });

  testWidgets('POST /overlay turns the overlay on and GET /overlay reads its events', (tester) async {
    await serve(tester, () async {
      final on = await send('POST', '/overlay', json: {'mode': 'record'});
      expect(on.json, {'mode': 'record'});
      expect((await send('GET', '/overlay')).json, {'mode': 'record', 'events': <Object?>[]});
      final bad = await send('POST', '/overlay', json: {'mode': 'paint'});
      expect(bad.status, 400);
      expect((await send('POST', '/overlay', json: {'mode': 'off'})).json, {'mode': 'off'});
    });
  });

  testWidgets('GET /idle and POST /wait with idle say what is still busy', (tester) async {
    await serve(tester, () async {
      final loading = SlateLoading('the inbox');
      try {
        final idle = await send('GET', '/idle');
        expect(idle.status, 200);
        expect((idle.json! as Map)['idle'], isFalse);
        expect(((idle.json! as Map)['busy'] as List).last, {
          'kind': 'loading',
          'message': 'the app is loading the inbox',
        });

        final wait = await send('POST', '/wait', json: {'idle': true, 'timeout': 0});
        expect(wait.status, 408);
        final error = (wait.json! as Map)['error'] as Map;
        expect(error['code'], 'timeout');
        expect(
          error['message'],
          allOf(startsWith('still busy after 0 ms: '), endsWith('the app is loading the inbox')),
        );
      } finally {
        loading.done();
      }
    });
  });

  testWidgets('GET /tree and POST /act work over HTTP', (tester) async {
    await serve(tester, () async {
      final tree = (await send('GET', '/tree')).json! as Map;
      expect(tree['rev'], 1);
      expect(jsonEncode(tree), contains('"id":"add"'));

      final act = await send('POST', '/act', json: {'press': 'add'});
      expect(act.status, 200);
      expect(pressed, 1);
      expect(((act.json! as Map)['node'] as Map)['id'], 'add');
    });
  });

  testWidgets('a driver error is a JSON error with its status', (tester) async {
    await serve(tester, () async {
      final answer = await send('POST', '/act', json: {'press': 'nothing'});
      expect(answer.status, 404);
      expect(answer.json, {
        'error': {'code': 'no_node', 'message': 'no node is "nothing"'},
      });
      expect((await send('POST', '/act', json: {'select': 'button'})).status, 400);
      expect((await send('GET', '/nope')).json, {
        'error': {'code': 'no_endpoint', 'message': 'no endpoint is GET /nope'},
      });
      expect((await send('POST', '/tree')).status, 404);
    });
  });

  testWidgets('GET /permissions reads and POST /permissions asks', (tester) async {
    await serve(tester, () async {
      final read = await send('GET', '/permissions');
      expect(read.status, 200);
      final states = (read.json! as Map)['permissions'] as Map;
      expect(states['camera'], {'declared': true, 'key': null, 'state': 'not-asked'});
      expect(states['notifications'], {'declared': true, 'key': null, 'state': 'provisional'});

      final asked = await send('POST', '/permissions', json: {'request': 'camera'});
      expect(asked.status, 200);
      expect(asked.json, {
        'permissions': {
          'camera': {'declared': true, 'key': null, 'state': 'granted'},
        },
      });

      final unknown = await send('POST', '/permissions', json: {'request': 'teleport'});
      expect(unknown.status, 400);
      expect((unknown.json! as Map)['error'], containsPair('code', 'bad_request'));
    });
  });

  testWidgets('a bad body is 400, a body over 1 MiB is 413', (tester) async {
    await serve(tester, () async {
      final bad = await send('POST', '/act', bytes: utf8.encode('{"press":'));
      expect(bad.status, 400);
      expect(((bad.json! as Map)['error'] as Map)['code'], 'bad_request');

      // Only the headers go: the server answers from Content-Length alone.
      final socket = await Socket.connect(InternetAddress.loopbackIPv4, server.port);
      socket.write(
        'POST /wait HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer $token\r\n'
        'Content-Length: ${maxBody + 1}\r\n\r\n',
      );
      final reply = utf8.decode(await socket.fold(<int>[], (all, chunk) => all..addAll(chunk)), allowMalformed: true);
      socket.destroy();
      expect(reply, startsWith('HTTP/1.1 413'));
      expect(reply, contains('"code":"too_large"'));
    });
  });

  testWidgets('a request needs a loopback Host, no Origin and the token', (tester) async {
    await serve(tester, () async {
      Future<(int, Object?)> code(Map<String, String> headers) async {
        final answer = await send('POST', '/act', json: {'press': 'add'}, headers: headers);
        return (answer.status, ((answer.json! as Map)['error'] as Map)['code']);
      }

      expect(await code({'host': 'evil.example:7528'}), (403, 'forbidden'));
      expect(await code({'host': '127.0.0.1.evil.example'}), (403, 'forbidden'));
      expect(await code({'origin': 'http://127.0.0.1:7528'}), (403, 'forbidden'));
      expect(await code({'authorization': 'Bearer wrong'}), (401, 'unauthorized'));
      expect(await code({'authorization': 'Bearer ${token}x'}), (401, 'unauthorized'));
      expect(await code({'authorization': token}), (401, 'unauthorized'));
      expect(pressed, 0);

      expect((await send('GET', '/info', headers: {'host': 'localhost:7528'})).status, 200);
      expect((await send('GET', '/info', headers: {'host': '[::1]:7528'})).status, 200);
    });
  });

  testWidgets('GET /shot is a PNG with its scale', (tester) async {
    await serve(tester, () async {
      final shot = await send('GET', '/shot');
      expect(shot.status, 200);
      expect(shot.headers.contentType?.mimeType, 'image/png');
      expect(shot.headers.value('slate-scale'), '${tester.view.devicePixelRatio}');
      expect(shot.body.sublist(1, 4), utf8.encode('PNG'));
    });
  });

  test('a new token is 64 hex characters a launched token could be', () {
    final made = newToken();
    expect(made, matches(RegExp(r'^[0-9a-f]{64}$')));
    expect(tokenPattern.hasMatch(made), isTrue);
    expect(newToken(), isNot(made));
    expect(tokenPattern.hasMatch('short'), isFalse);
    expect(tokenPattern.hasMatch('${'a' * 40}!'), isFalse);
  });
}

/// HttpOverrides that override nothing, so HttpClient is the real one.
class _Real extends HttpOverrides {}

/// A platform side where the camera hasn't been asked, notifications are
/// provisional, and every request is granted at once.
class _Host extends SlateHostApi {
  @override
  Future<List<PermissionReading>> permissions(List<String> names) async => [
    for (final name in names)
      PermissionReading(name: name, status: name == 'notifications' ? 3 : 0, exists: true, declared: true),
  ];

  @override
  Future<PermissionReading> requestPermission(String name, bool provisional) async =>
      PermissionReading(name: name, status: 3, exists: true, declared: true);
}
