import 'dart:async';
import 'dart:io' show Platform;

import 'package:flutter/services.dart' show MissingPluginException, PlatformException;

import 'driver.dart' show bodyFields, bodyTimeout;
import 'errors.dart';
import 'messages.g.dart';

/// The permissions Slate knows, as docs/environments.md lists them.
const List<String> permissionNames = [
  'camera',
  'microphone',
  'photos',
  'location',
  'notifications',
  'contacts',
  'calendar',
  'bluetooth',
];

/// How long `POST /permissions` waits for the prompt to be answered when
/// the body doesn't say.
const Duration requestTimeout = Duration(milliseconds: 30000);

/// The iOS frameworks' shared authorization values: `AVAuthorizationStatus`,
/// `CNAuthorizationStatus`, `EKAuthorizationStatus` and
/// `CBManagerAuthorization` all start notDetermined, restricted, denied,
/// authorized.
const Map<int, String> _authorization = {0: 'not-asked', 1: 'restricted', 2: 'denied', 3: 'granted'};

/// Each permission's iOS status values, by its framework's raw value.
const Map<String, Map<int, String>> _iosStates = {
  'camera': _authorization,
  'microphone': _authorization,
  // PHAuthorizationStatus: 4 is limited.
  'photos': {..._authorization, 4: 'limited'},
  // CLAuthorizationStatus: 3 is always and 4 when in use; both are granted.
  'location': {..._authorization, 4: 'granted'},
  // UNAuthorizationStatus: notDetermined, denied, authorized, provisional,
  // ephemeral (an App Clip's, granted for a while).
  'notifications': {0: 'not-asked', 1: 'denied', 2: 'granted', 3: 'provisional', 4: 'granted'},
  // CNAuthorizationStatus: 4 is limited, from iOS 18.
  'contacts': {..._authorization, 4: 'limited'},
  // EKAuthorizationStatus: 3 is full access, 4 write only.
  'calendar': {..._authorization, 4: 'limited'},
  'bluetooth': _authorization,
};

/// [reading]'s state on [platform], `ios` or `android`, as
/// `GET /permissions` says it.
///
/// iOS gives the OS's own answer. Android gives `granted` or `not-granted`:
/// it doesn't tell an app a permission it never asked from one the user
/// refused for good, so Slate reads that from `dumpsys package`. A
/// permission an Android version has no prompt for is `granted`, since the
/// app has it from install. A value the app doesn't know, or a framework
/// that didn't load, is `unavailable`.
String permissionState(String platform, PermissionReading reading) {
  if (platform == 'android') {
    if (!reading.exists) return 'granted';
    return reading.status == 1 ? 'granted' : 'not-granted';
  }
  return _iosStates[reading.name]?[reading.status] ?? 'unavailable';
}

/// Why a request for [name] is refused on [platform] when the app doesn't
/// declare [key]: what the developer adds. Slate never adds it.
String undeclared(String platform, String name, String key) => platform == 'android'
    ? 'the app doesn\'t declare $name; add <uses-permission android:name="$key" /> to AndroidManifest.xml'
    : 'the app doesn\'t declare $name; add $key to its Info.plist';

/// Reads the app's permissions and makes its own requests for them: what
/// `GET /permissions` and `POST /permissions` do, without the HTTP.
class SlatePermissions {
  /// [platform] is `ios` or `android`; tests set it, and the app takes the
  /// one it runs on.
  SlatePermissions(this._host, {String? platform}) : platform = platform ?? Platform.operatingSystem;

  final SlateHostApi _host;
  final String platform;

  /// Requests the OS hasn't answered yet, by permission, so a second
  /// request for one waits on the first rather than asking twice.
  final Map<String, Future<PermissionReading>> _asking = {};

  /// Every permission Slate knows, and its state.
  Future<Map<String, Object?>> read() async {
    _check();
    final readings = await _call(() => _host.permissions(permissionNames));
    return {
      'permissions': {for (final reading in readings) reading.name: _entry(reading)},
    };
  }

  /// Makes the app's own OS request for the permission [body] names and
  /// answers its state once the prompt is answered, or `408 timeout` when
  /// it isn't in time. A permission the app doesn't declare is `422 failed`,
  /// naming the key to add, and the OS is never asked: iOS would stop the
  /// app, and Android would answer denied without a prompt.
  Future<Map<String, Object?>> request(Object? body) async {
    _check();
    final fields = bodyFields(
      body,
      'permissions',
      required: const {'request'},
      optional: const {'provisional', 'timeout'},
    );
    final name = fields['request'];
    if (name is! String || !permissionNames.contains(name)) {
      throw SlateError.badRequest('request: should be one of ${permissionNames.join(', ')}');
    }
    final provisional = switch (fields['provisional']) {
      null || false => false,
      true => true,
      _ => throw const SlateError.badRequest('provisional: should be true or false'),
    };
    if (provisional && (name != 'notifications' || platform != 'ios')) {
      throw const SlateError.badRequest('provisional: only iOS notifications are provisional');
    }
    final timeout = bodyTimeout(fields['timeout'], fallback: requestTimeout);
    final asking = _asking[name] ??= _ask(name, provisional).whenComplete(() {
      // A block, not an arrow: the removed future is this one, and
      // whenComplete would wait on it.
      _asking.remove(name);
    });
    final reading = await asking.timeout(
      timeout,
      onTimeout: () =>
          throw SlateError(408, 'timeout', '$name\'s prompt wasn\'t answered after ${timeout.inMilliseconds} ms'),
    );
    return {
      'permissions': {name: _entry(reading)},
    };
  }

  /// Asks the OS for [name] when the app declares it.
  Future<PermissionReading> _ask(String name, bool provisional) async {
    final [now] = await _call(() => _host.permissions([name]));
    if (now case PermissionReading(declared: false, key: final key?)) {
      throw SlateError(422, 'failed', undeclared(platform, name, key));
    }
    return _call(() => _host.requestPermission(name, provisional));
  }

  void _check() {
    if (platform != 'ios' && platform != 'android') {
      throw SlateError.unsupported('$platform has no permissions this server reads');
    }
  }

  Map<String, Object?> _entry(PermissionReading reading) => {
    'declared': reading.declared,
    'key': reading.key,
    'state': permissionState(platform, reading),
    if (platform == 'android' && reading.rationale != null) 'rationale': reading.rationale,
  };
}

/// Runs a platform call, turning its failure into the app turning the
/// request down.
Future<T> _call<T>(Future<T> Function() call) async {
  try {
    return await call();
  } on MissingPluginException {
    throw const SlateError.unsupported('the app has no slate_flutter plugin to read permissions with');
  } on PlatformException catch (error) {
    throw SlateError(422, 'failed', error.message ?? error.code);
  }
}
