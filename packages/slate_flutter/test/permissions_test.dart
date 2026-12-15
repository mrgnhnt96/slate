import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:slate_flutter/src/errors.dart';
import 'package:slate_flutter/src/messages.g.dart';
import 'package:slate_flutter/src/permissions.dart';

/// The key each permission declares in these tests.
String? keyOf(String name) => name == 'notifications' ? null : 'Key.$name';

PermissionReading reading(String name, int status, {bool exists = true, bool declared = true, bool? rationale}) =>
    PermissionReading(
      name: name,
      status: status,
      exists: exists,
      declared: declared,
      key: keyOf(name),
      rationale: rationale,
    );

/// A platform side that answers from [statuses] and holds each request
/// until the test answers it. The app declares every permission but those
/// in [undeclared].
class FakeHost extends SlateHostApi {
  FakeHost(this.statuses, {this.undeclared = const {}});

  final Map<String, int> statuses;
  final Set<String> undeclared;
  final List<(String, bool)> asked = [];
  final Map<String, Completer<PermissionReading>> open = {};
  PlatformException? refuse;

  @override
  Future<List<PermissionReading>> permissions(List<String> names) async => [
    for (final name in names) reading(name, statuses[name] ?? 0, declared: !undeclared.contains(name)),
  ];

  @override
  Future<PermissionReading> requestPermission(String name, bool provisional) {
    asked.add((name, provisional));
    if (refuse case final error?) return Future.error(error);
    return (open[name] = Completer()).future;
  }

  void answer(String name, int status) => open.remove(name)!.complete(reading(name, status));
}

Matcher refused(int status, String code, [Object message = anything]) => throwsA(
  isA<SlateError>()
      .having((e) => e.status, 'status', status)
      .having((e) => e.code, 'code', code)
      .having((e) => e.message, 'message', message),
);

void main() {
  group('permissionState on iOS', () {
    String ios(String name, int status) => permissionState('ios', reading(name, status));

    test('the shared values are not-asked, restricted, denied and granted', () {
      for (final name in ['camera', 'microphone', 'contacts', 'calendar', 'bluetooth', 'photos', 'location']) {
        expect(
          [for (var status = 0; status < 4; status++) ios(name, status)],
          ['not-asked', 'restricted', 'denied', 'granted'],
          reason: name,
        );
      }
    });

    test('photos and contacts can be limited, and calendar write only is limited', () {
      expect(ios('photos', 4), 'limited');
      expect(ios('contacts', 4), 'limited');
      expect(ios('calendar', 4), 'limited');
    });

    test('location granted always or when in use is granted', () {
      expect(ios('location', 3), 'granted');
      expect(ios('location', 4), 'granted');
    });

    test('notifications follow UNAuthorizationStatus, provisional included', () {
      expect(
        [for (var status = 0; status < 5; status++) ios('notifications', status)],
        ['not-asked', 'denied', 'granted', 'provisional', 'granted'],
      );
    });

    test('a framework that didn\'t load, or a value the app doesn\'t know, is unavailable', () {
      expect(ios('camera', -1), 'unavailable');
      expect(ios('camera', 4), 'unavailable');
      expect(ios('notifications', 9), 'unavailable');
    });
  });

  group('permissionState on Android', () {
    test('is granted or not-granted, never a guess at whether it was asked', () {
      expect(permissionState('android', reading('camera', 1)), 'granted');
      expect(permissionState('android', reading('camera', 0, rationale: false)), 'not-granted');
      expect(permissionState('android', reading('camera', 0, rationale: true)), 'not-granted');
    });

    test('a permission this API level has no prompt for is granted', () {
      expect(permissionState('android', reading('notifications', 0, exists: false)), 'granted');
    });
  });

  group('read', () {
    test('says every permission Slate knows', () async {
      final permissions = SlatePermissions(FakeHost({'camera': 3, 'notifications': 3, 'photos': 4}), platform: 'ios');
      final answer = await permissions.read();
      final states = (answer['permissions']! as Map<String, Object?>).cast<String, Map<String, Object?>>();
      expect(states.keys, permissionNames);
      expect(states['camera'], {'declared': true, 'key': 'Key.camera', 'state': 'granted'});
      expect(states['notifications'], {'declared': true, 'key': null, 'state': 'provisional'});
      expect(states['photos'], {'declared': true, 'key': 'Key.photos', 'state': 'limited'});
      expect(states['location'], {'declared': true, 'key': 'Key.location', 'state': 'not-asked'});
    });

    test('says which permissions the app doesn\'t declare, and the key it looked for', () async {
      final host = FakeHost({}, undeclared: {'photos'});
      final states = (await SlatePermissions(host, platform: 'ios').read())['permissions']! as Map;
      expect(states['photos'], {'declared': false, 'key': 'Key.photos', 'state': 'not-asked'});
      expect(states['camera'], containsPair('declared', true));
    });

    test('gives Android\'s rationale with its state', () async {
      final host = _RationaleHost();
      final answer = await SlatePermissions(host, platform: 'android').read();
      expect((answer['permissions']! as Map)['camera'], {
        'declared': true,
        'key': 'Key.camera',
        'state': 'not-granted',
        'rationale': true,
      });
    });

    test('is unsupported on a platform without permissions', () async {
      expect(SlatePermissions(FakeHost({}), platform: 'macos').read(), refused(501, 'unsupported'));
    });
  });

  group('request', () {
    test('makes the app\'s request and answers once it\'s answered', () async {
      final host = FakeHost({});
      final permissions = SlatePermissions(host, platform: 'ios');
      final asking = permissions.request({'request': 'camera'});
      await pumpEventQueue();
      expect(host.asked, [('camera', false)]);
      host.answer('camera', 3);
      expect(await asking, {
        'permissions': {
          'camera': {'declared': true, 'key': 'Key.camera', 'state': 'granted'},
        },
      });
    });

    test('refuses a permission the app doesn\'t declare, naming its key, without asking the OS', () async {
      final ios = FakeHost({}, undeclared: {'camera'});
      await expectLater(
        SlatePermissions(ios, platform: 'ios').request({'request': 'camera'}),
        refused(422, 'failed', 'the app doesn\'t declare camera; add Key.camera to its Info.plist'),
      );
      expect(ios.asked, isEmpty);

      final android = FakeHost({}, undeclared: {'location'});
      await expectLater(
        SlatePermissions(android, platform: 'android').request({'request': 'location'}),
        refused(
          422,
          'failed',
          'the app doesn\'t declare location; add <uses-permission android:name="Key.location" /> to AndroidManifest.xml',
        ),
      );
      expect(android.asked, isEmpty);
    });

    test('a permission with no key to declare is asked for', () async {
      final host = _NoKeyHost();
      final asking = SlatePermissions(host, platform: 'ios').request({'request': 'notifications'});
      await pumpEventQueue();
      expect(host.asked, [('notifications', false)]);
      host.answer('notifications', 2);
      expect(((await asking)['permissions']! as Map)['notifications'], containsPair('state', 'granted'));
    });

    test('asks for provisional notifications on iOS', () async {
      final host = FakeHost({});
      final asking = SlatePermissions(host, platform: 'ios').request({'request': 'notifications', 'provisional': true});
      await pumpEventQueue();
      expect(host.asked, [('notifications', true)]);
      host.answer('notifications', 3);
      expect(((await asking)['permissions']! as Map)['notifications'], containsPair('state', 'provisional'));
    });

    test('a second request while the first is open waits on it rather than asking again', () async {
      final host = FakeHost({});
      final permissions = SlatePermissions(host, platform: 'ios');
      final first = permissions.request({'request': 'photos'});
      final second = permissions.request({'request': 'photos'});
      await pumpEventQueue();
      expect(host.asked, hasLength(1));
      host.answer('photos', 4);
      expect(await first, await second);
      final third = permissions.request({'request': 'photos'});
      await pumpEventQueue();
      expect(host.asked, hasLength(2));
      host.answer('photos', 4);
      await third;
    });

    test('times out when nobody answers the prompt', () async {
      final permissions = SlatePermissions(FakeHost({}), platform: 'ios');
      expect(
        permissions.request({'request': 'camera', 'timeout': 10}),
        refused(408, 'timeout', 'camera\'s prompt wasn\'t answered after 10 ms'),
      );
    });

    test('the app turning it down is 422 failed, with the platform\'s message', () async {
      final host = FakeHost({})
        ..refuse = PlatformException(code: 'failed', message: 'the app has no activity to ask for camera from');
      expect(
        SlatePermissions(host, platform: 'android').request({'request': 'camera'}),
        refused(422, 'failed', 'the app has no activity to ask for camera from'),
      );
    });

    group('refuses', () {
      final permissions = SlatePermissions(FakeHost({}), platform: 'ios');
      final android = SlatePermissions(FakeHost({}), platform: 'android');

      test('a body that isn\'t an object, or names no permission', () {
        expect(permissions.request('camera'), refused(400, 'bad_request', 'permissions: should be an object'));
        expect(permissions.request(<String, Object?>{}), refused(400, 'bad_request', 'permissions: missing "request"'));
      });

      test('a permission Slate doesn\'t know', () {
        expect(
          permissions.request({'request': 'teleport'}),
          refused(400, 'bad_request', startsWith('request: should be one of camera, microphone')),
        );
      });

      test('an unknown field', () {
        expect(
          permissions.request({'request': 'camera', 'quietly': true}),
          refused(400, 'bad_request', 'permissions: unknown field "quietly"'),
        );
      });

      test('provisional on anything but iOS notifications', () {
        expect(
          permissions.request({'request': 'camera', 'provisional': true}),
          refused(400, 'bad_request', 'provisional: only iOS notifications are provisional'),
        );
        expect(
          android.request({'request': 'notifications', 'provisional': true}),
          refused(400, 'bad_request', 'provisional: only iOS notifications are provisional'),
        );
        expect(
          permissions.request({'request': 'notifications', 'provisional': 'yes'}),
          refused(400, 'bad_request', 'provisional: should be true or false'),
        );
      });

      test('a timeout that isn\'t milliseconds', () {
        expect(
          permissions.request({'request': 'camera', 'timeout': -1}),
          refused(400, 'bad_request', startsWith('timeout:')),
        );
      });
    });
  });
}

/// An app that reads every permission as undeclared with no key, as iOS
/// notifications and Android below a permission's API level are.
class _NoKeyHost extends FakeHost {
  _NoKeyHost() : super({});

  @override
  Future<List<PermissionReading>> permissions(List<String> names) async => [
    for (final name in names) PermissionReading(name: name, status: 0, exists: true, declared: false),
  ];
}

class _RationaleHost extends FakeHost {
  _RationaleHost() : super({});

  @override
  Future<List<PermissionReading>> permissions(List<String> names) async => [
    for (final name in names) reading(name, 0, rationale: name == 'camera'),
  ];
}
