import 'dart:io';

import 'package:flutter_test/flutter_test.dart';

/// Every file the plugin ships for [platform] (`ios` or `android`) that
/// says what goes into the app's build, rather than code, which names the
/// keys it reads: not a `.swift` source (`Package.swift` is in), a `.kt` or
/// what a build leaves behind.
List<File> _declaring(String platform) => [
  for (final entity in Directory(platform).listSync(recursive: true))
    if (entity is File &&
        !entity.path.split(Platform.pathSeparator).contains('build') &&
        (!entity.path.endsWith('.swift') || entity.path.endsWith('Package.swift')) &&
        !entity.path.endsWith('.kt'))
      entity,
];

void main() {
  // Adding slate_flutter to an app must add no permission to it: Slate
  // refuses a permission the app doesn't declare itself, and a key the
  // plugin brought would hide that the app never asked for it.
  test('the plugin\'s iOS side adds no Info.plist usage key', () {
    final files = _declaring('ios');
    expect(
      files.map((file) => file.path),
      containsAll([endsWith('slate_flutter.podspec'), endsWith('Package.swift'), endsWith('PrivacyInfo.xcprivacy')]),
    );
    for (final file in files) {
      final text = file.readAsStringSync();
      expect(text, isNot(contains('UsageDescription')), reason: file.path);
      // A podspec can add Info.plist keys with info_plist.
      expect(text, isNot(contains('info_plist')), reason: file.path);
    }
  });

  test('the plugin\'s Android side asks for no permission', () {
    final files = _declaring('android');
    final manifests = files.where((file) => file.path.endsWith('AndroidManifest.xml')).toList();
    expect(manifests, isNotEmpty);
    for (final file in files) {
      final text = file.readAsStringSync();
      expect(text, isNot(matches(RegExp(r'<uses-permission|<permission\b'))), reason: file.path);
    }
  });
}
