import 'package:pigeon/pigeon.dart';

// Regenerate the files below after an edit with:
//   dart run pigeon --input pigeon/messages.dart

@ConfigurePigeon(
  PigeonOptions(
    dartPackageName: 'slate_flutter',
    dartOut: 'lib/src/messages.g.dart',
    kotlinOut: 'android/src/main/kotlin/dev/slate/slate_flutter/Messages.g.kt',
    kotlinOptions: KotlinOptions(package: 'dev.slate.slate_flutter'),
    swiftOut: ['ios/slate_flutter/Sources/slate_flutter/Messages.g.swift'],
  ),
)
/// The app as the platform knows it, for `GET /info` and the Android
/// socket's name.
class AppInfo {
  AppInfo({required this.id, required this.name, required this.version, required this.build});

  /// The Android package name or the iOS bundle id.
  String id;

  /// The name the launcher shows.
  String name;

  /// The version people see, such as `1.2.0`.
  String version;

  /// The build number, such as `15`.
  String build;
}

/// The look the computer launched the app with: each `SLATE_*` launch value
/// of docs/time-and-look.md, as the string slate sent, or null when it sent
/// none.
class LaunchSettings {
  LaunchSettings({
    this.time,
    this.zone,
    this.appearance,
    this.accent,
    this.textSize,
    this.locale,
    required this.zoneSet,
  });

  /// `SLATE_TIME`, such as `2026-03-14T09:26:00`.
  String? time;

  /// `SLATE_ZONE`, an IANA name such as `Europe/Berlin`.
  String? zone;

  /// `SLATE_APPEARANCE`: `light` or `dark`.
  String? appearance;

  /// `SLATE_ACCENT`, such as `#1e88e5`.
  String? accent;

  /// `SLATE_TEXT_SIZE`, such as `1.5`.
  String? textSize;

  /// `SLATE_LOCALE`, a BCP 47 tag such as `de-DE`.
  String? locale;

  /// Whether the process's time zone is now [zone], so `DateTime`'s local
  /// time is in it: iOS, slate launched it with `TZ` and the plugin set it
  /// again; Android, the plugin set `TZ` and Java's default zone. False
  /// when there's no [zone] or the device doesn't know it.
  bool zoneSet;
}

/// Where the Flutter view's top left is on the screen, in physical pixels.
class ViewOrigin {
  ViewOrigin({required this.x, required this.y});

  double x;
  double y;
}

/// One permission as the OS has it, before the Dart side turns it into a
/// state: see `lib/src/permissions.dart`.
class PermissionReading {
  PermissionReading({
    required this.name,
    required this.status,
    required this.exists,
    required this.declared,
    this.key,
    this.rationale,
  });

  /// Slate's name for it, such as `camera`.
  String name;

  /// iOS: the framework's own authorization status, as its raw value
  /// (`AVAuthorizationStatus`, `PHAuthorizationStatus` and so on), or -1
  /// when the framework can't be loaded. Android: 1 when granted, 0 when
  /// not.
  int status;

  /// Android: false when this API level has no runtime permission for it,
  /// so the app has it from install. iOS: always true.
  bool exists;

  /// Whether the app as built declares [key]: iOS, its `Info.plist` has the
  /// usage key; Android, its merged manifest requests the permission. True
  /// when there's no [key] to declare.
  bool declared;

  /// What the app declares for it on this OS version: the iOS `Info.plist`
  /// usage key, such as `NSCameraUsageDescription`, or the Android manifest
  /// permission, such as `android.permission.CAMERA`. Null when there's
  /// none: iOS notifications, or Android below the API level it starts at.
  String? key;

  /// Android: `shouldShowRequestPermissionRationale`, null without an
  /// activity. iOS: null.
  bool? rationale;
}

@HostApi()
abstract class SlateHostApi {
  AppInfo appInfo();

  /// The token the computer launched the app with, or null: Android's launch
  /// intent string extra `SLATE_TOKEN`, read once when the plugin first
  /// attaches to an activity, or iOS's launch environment `SLATE_TOKEN`. On
  /// Android it answers once an activity has attached, so an engine that
  /// runs `main` before any activity does still gets the token.
  @asyncCallback
  String? launchToken();

  /// The port the computer asked for, or null: iOS's launch environment
  /// `SLATE_PORT`, which Dart's `Platform.environment` can't see because
  /// it's empty on iOS. Android serves on a Unix socket and answers null.
  String? launchPort();

  /// The look the computer launched the app with: iOS's launch environment
  /// `SLATE_TIME`, `SLATE_ZONE`, `SLATE_APPEARANCE`, `SLATE_ACCENT`,
  /// `SLATE_TEXT_SIZE` and `SLATE_LOCALE`, or Android's launch intent string
  /// extras of the same names, read with the token and taken out of the
  /// intent. Before answering it sets the process's time zone to
  /// `SLATE_ZONE`, so read the time after it. On Android it answers once an
  /// activity has attached, as [launchToken] does.
  @asyncCallback
  LaunchSettings launchSettings();

  /// Where the app's Flutter view is on the screen, so a tap the OS sends
  /// lands where a node is. Android: the FlutterView's place on the screen.
  /// iOS: the Flutter view controller's view in its window, which fills the
  /// screen. Null when there's no view yet.
  ViewOrigin? viewOrigin();

  /// Every permission in [names], read without asking. Async because iOS
  /// reads notifications' settings with a callback.
  @asyncCallback
  List<PermissionReading> permissions(List<String> names);

  /// Makes the app's own OS request for [name] and answers once the user
  /// has, or at once when the OS shows no prompt: a permission already
  /// answered, Android below the API level it starts at, or iOS
  /// notifications with [provisional]. Fails with code `failed` when the
  /// app can't ask, such as with no activity on Android, or when the app
  /// doesn't declare it: then without asking the OS.
  @asyncCallback
  PermissionReading requestPermission(String name, bool provisional);
}
