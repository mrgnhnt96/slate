import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:slate_flutter/src/messages.g.dart';
import 'package:slate_flutter/src/server.dart';

const String launched = 'launch-token-0123456789abcdef0123456789';

/// The platform side, as a test sets it up.
class _Host extends SlateHostApi {
  _Host(this.token, this.port);

  final String? token;
  final String? port;

  @override
  Future<AppInfo> appInfo() async => AppInfo(id: 'dev.slate.test', name: 'Test', version: '1.0.0', build: '1');

  @override
  Future<String?> launchToken() async => token;

  @override
  Future<String?> launchPort() async => port;
}

void main() {
  group('servePlan', () {
    test('a debug build launched without a token makes one and says so', () {
      final plan = servePlan(debug: true, launched: null)!;
      expect(plan.made, isTrue);
      expect(tokenPattern.hasMatch(plan.token), isTrue);
      expect(servePlan(debug: true, launched: null)!.token, isNot(plan.token));
    });

    test('a profile or release build launched without a token doesn\'t serve', () {
      expect(servePlan(debug: false, launched: null), isNull);
    });

    test('any build launched with a token serves with it', () {
      for (final debug in [true, false]) {
        final plan = servePlan(debug: debug, launched: launched)!;
        expect(plan.token, launched);
        expect(plan.made, isFalse);
      }
    });

    test('no build serves with a token that breaks the rules', () {
      for (final debug in [true, false]) {
        for (final token in ['', 'short', 'a' * 31, 'a' * 257, '${'a' * 40} ', '${'a' * 40}/']) {
          expect(
            () => servePlan(debug: debug, launched: token),
            throwsA(isA<NotServing>().having((e) => e.message, 'message', contains('SLATE_TOKEN'))),
            reason: '${debug ? 'debug' : 'release'} with ${token.length} characters',
          );
        }
      }
    });
  });

  group('start', () {
    late List<String> printed;
    late int port;

    Future<void> start({required bool debug, required String? token, String? asked}) async {
      printed = [];
      final free = await ServerSocket.bind(InternetAddress.loopbackIPv4, 0);
      port = free.port;
      await free.close();
      SlateServer.debugBuild = debug;
      SlateServer.host = _Host(token, asked ?? '$port');
      await runZoned(
        SlateServer.start,
        zoneSpecification: ZoneSpecification(print: (_, _, _, line) => printed.add(line)),
      );
    }

    /// Starts the server as a [debug] build or a release one, launched with
    /// [token] and asked for a port that was free, or for [asked] when it's
    /// given, keeps what it prints, runs [body] and stops the server, outside
    /// the test's fake clock.
    Future<void> serve(
      WidgetTester tester, {
      required bool debug,
      required String? token,
      String? asked,
      required Future<void> Function() body,
    }) async {
      await tester.runAsync(() async {
        try {
          await start(debug: debug, token: token, asked: asked);
          await body();
        } finally {
          await SlateServer.stop();
          SlateServer.debugBuild = kDebugMode;
        }
      });
    }

    /// The status of a `GET /info` sent with [authorization].
    Future<int> info(String? authorization) async {
      final client = HttpOverrides.runWithHttpOverrides(HttpClient.new, _Real());
      try {
        final request = await client.get('127.0.0.1', port, '/info');
        if (authorization != null) request.headers.set(HttpHeaders.authorizationHeader, authorization);
        final response = await request.close();
        await response.drain<void>();
        return response.statusCode;
      } finally {
        client.close(force: true);
      }
    }

    /// Whether anything listens on the port.
    Future<bool> listening() async {
      try {
        final socket = await Socket.connect(InternetAddress.loopbackIPv4, port);
        socket.destroy();
        return true;
      } on SocketException {
        return false;
      }
    }

    testWidgets('a release build launched without a token opens no port and prints nothing', (tester) async {
      await serve(
        tester,
        debug: false,
        token: null,
        body: () async {
          expect(SlateServer.server, isNull);
          expect(printed, isEmpty);
          expect(await listening(), isFalse);
        },
      );
    });

    testWidgets('a release build launched with a token serves on the loopback and wants the token', (tester) async {
      await serve(
        tester,
        debug: false,
        token: launched,
        body: () async {
          expect(SlateServer.server!.address, InternetAddress.loopbackIPv4);
          expect(printed, ['slate: serving on 127.0.0.1:$port']);
          expect(await info(null), 401);
          expect(await info('Bearer ${'0' * 64}'), 401);
          expect(await info('Bearer ${launched}x'), 401);
          expect(await info(launched), 401);
          expect(await info('Bearer $launched'), 200);
        },
      );
    });

    testWidgets('a release build launched with a bad token says why and opens no port', (tester) async {
      await serve(
        tester,
        debug: false,
        token: 'not a token',
        body: () async {
          expect(SlateServer.server, isNull);
          expect(printed, ['slate: not serving: SLATE_TOKEN must be 32 to 256 letters, digits, - or _']);
          expect(await listening(), isFalse);
        },
      );
    });

    testWidgets('a launch port that isn\'t a port number says why and opens no port', (tester) async {
      await serve(
        tester,
        debug: false,
        token: launched,
        asked: 'seventy',
        body: () async {
          expect(SlateServer.server, isNull);
          expect(printed, ['slate: not serving: SLATE_PORT must be a port number']);
          expect(await listening(), isFalse);
        },
      );
    });

    testWidgets('a debug build launched without a token prints the one it made and wants it', (tester) async {
      await serve(
        tester,
        debug: true,
        token: null,
        body: () async {
          expect(printed, hasLength(1));
          final made = RegExp(r'^slate: serving on 127\.0\.0\.1:\d+ with token ([0-9a-f]{64})$').firstMatch(printed[0]);
          expect(made, isNotNull, reason: printed[0]);
          expect(await info(null), 401);
          expect(await info('Bearer ${made![1]}'), 200);
        },
      );
    });

    testWidgets('a debug build launched with a token never prints it', (tester) async {
      await serve(
        tester,
        debug: true,
        token: launched,
        body: () async {
          expect(printed, ['slate: serving on 127.0.0.1:$port']);
          expect(await info('Bearer $launched'), 200);
        },
      );
    });
  });
}

/// Real sockets, where widget tests swap in a client that answers 400.
class _Real extends HttpOverrides {}
