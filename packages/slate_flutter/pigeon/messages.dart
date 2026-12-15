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

/// Where the Flutter view's top left is on the screen, in physical pixels.
class ViewOrigin {
  ViewOrigin({required this.x, required this.y});

  double x;
  double y;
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

  /// Where the app's Flutter view is on the screen, so a tap the OS sends
  /// lands where a node is. Android: the FlutterView's place on the screen.
  /// iOS: the Flutter view controller's view in its window, which fills the
  /// screen. Null when there's no view yet.
  ViewOrigin? viewOrigin();
}
