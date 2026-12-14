@TestOn('mac-os || linux')
library;

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:slate_flutter/src/peer.dart';

void main() {
  late Directory folder;
  late InternetAddress address;

  setUp(() async {
    folder = await Directory.systemTemp.createTemp('slate_peer');
    address = InternetAddress('${folder.path}/s', type: InternetAddressType.unix);
  });

  tearDown(() => folder.delete(recursive: true));

  /// Serves 200 on a Unix socket through a guard that lets in [allow], and
  /// gives what a request gets: its status, or null when the connection was
  /// closed without an answer.
  Future<int?> through(bool Function(Socket) allow) async {
    final inner = await ServerSocket.bind(address, 0);
    final server = HttpServer.listenOn(GuardedServerSocket(inner, allow));
    server.listen((request) => request.response.close());
    final socket = await Socket.connect(address, 0);
    // A refused connection is closed under the request, which may fail the write.
    socket.done.ignore();
    try {
      socket.write('GET /info HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n');
      final answer = String.fromCharCodes(await socket.fold<List<int>>(<int>[], (all, chunk) => all..addAll(chunk)));
      return answer.isEmpty ? null : int.parse(answer.split(' ')[1]);
    } on SocketException {
      return null;
    } finally {
      socket.destroy();
      await server.close(force: true);
      await inner.close();
    }
  }

  test('peerUid gives the uid of the process at the other end', () async {
    final uid = int.parse((await Process.run('id', ['-u'])).stdout.toString().trim());
    final server = await ServerSocket.bind(address, 0);
    final client = await Socket.connect(address, 0);
    final accepted = await server.first;
    expect(peerUid(accepted), uid);
    client.destroy();
    accepted.destroy();
  });

  test('the guard hands on the connections it lets in', () async {
    expect(await through((_) => true), 200);
  });

  test('the guard closes the others without an answer', () async {
    expect(await through((_) => false), isNull);
  });

  test('a process that isn\'t adb gets no answer', () async {
    // The test runs as neither shell (2000) nor root.
    final uid = int.parse((await Process.run('id', ['-u'])).stdout.toString().trim());
    expect(adbUids, isNot(contains(uid)));
    expect(await through(fromAdb), isNull);
  });
}
