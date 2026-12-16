import 'dart:ui';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/src/dispatcher.dart';
import 'package:slate_flutter/src/driver.dart';
import 'package:slate_flutter/src/look.dart';
import 'package:slate_flutter/src/messages.g.dart';
import 'package:slate_flutter/src/server.dart';

LaunchSettings _every({bool zoneSet = true}) => LaunchSettings(
  time: '2026-03-14T09:26:00',
  zone: 'Europe/Berlin',
  appearance: 'dark',
  accent: '#1E88E5',
  textSize: '1.5',
  locale: 'de-DE',
  zoneSet: zoneSet,
);

void main() {
  group('LaunchedLook.read', () {
    test('takes every setting, each in the form slate.toml takes', () {
      final launched = LaunchedLook.read(_every());
      final look = launched.look;
      expect(look.time, DateTime(2026, 3, 14, 9, 26));
      expect(look.time!.isUtc, isFalse);
      expect(look.zone, 'Europe/Berlin');
      expect(look.appearance, Brightness.dark);
      expect(look.accent, const Color(0xFF1E88E5));
      expect(look.textSize, 1.5);
      expect(look.locale, const Locale('de', 'DE'));
      expect(launched.values, {
        'time': '2026-03-14T09:26:00',
        'zone': 'Europe/Berlin',
        'appearance': 'dark',
        'accent': '#1e88e5',
        'text_size': 1.5,
        'locale': 'de-DE',
      });
      expect(launched.values.keys, lookSettings);
      expect(launched.refused, isEmpty);
    });

    test('a launch that sent nothing has nothing', () {
      final launched = LaunchedLook.read(LaunchSettings(zoneSet: false));
      expect(launched.values, isEmpty);
      expect(launched.look.time, isNull);
      expect(launched.refused, isEmpty);
    });

    test('a zone the platform couldn\'t set isn\'t taken', () {
      final launched = LaunchedLook.read(_every(zoneSet: false));
      expect(launched.look.zone, isNull);
      expect(launched.values.containsKey('zone'), isFalse);
      expect(launched.refused, ['zone "Europe/Berlin": the device has no such zone']);
    });

    test('refuses a value in another form and keeps the rest', () {
      final launched = LaunchedLook.read(
        LaunchSettings(
          time: '2026-03-14T09:26:00Z',
          appearance: 'dim',
          accent: '1e88e5',
          textSize: '4',
          locale: 'de_DE',
          zoneSet: false,
        ),
      );
      expect(launched.values, isEmpty);
      expect(launched.refused, [
        'time "2026-03-14T09:26:00Z"',
        'appearance "dim"',
        'accent "1e88e5"',
        'text_size "4"',
        'locale "de_DE"',
      ]);
    });
  });

  test('parseTime takes a time without seconds and writes them', () {
    expect(parseTime('2026-03-14T09:26'), (DateTime(2026, 3, 14, 9, 26), '2026-03-14T09:26:00'));
    expect(parseTime('2026-02-30T09:26'), isNull);
    expect(parseTime('2026-03-14T09:26:00.5'), isNull);
  });

  test('parseTextSize takes 0.5 to 3', () {
    expect(parseTextSize('0.5')?.$1, 0.5);
    expect(parseTextSize('3')?.$1, 3);
    expect(parseTextSize('0.4'), isNull);
    expect(parseTextSize('NaN'), isNull);
  });

  test('parseLocale reads the language, script and region of a BCP 47 tag', () {
    expect(parseLocale('fr')?.$1, const Locale('fr'));
    expect(parseLocale('ar-EG')?.$1, const Locale('ar', 'EG'));
    expect(
      parseLocale('zh-Hant-TW')?.$1,
      const Locale.fromSubtags(languageCode: 'zh', scriptCode: 'Hant', countryCode: 'TW'),
    );
    expect(parseLocale('es-419')?.$1, const Locale('es', '419'));
    expect(parseLocale('de-DE-1996')?.$1, const Locale('de', 'DE'));
    expect(parseLocale('de-DE-1996')?.$2, 'de-DE-1996');
    expect(parseLocale('de_DE'), isNull);
    expect(parseLocale(''), isNull);
  });

  group('takeLook', () {
    test('takes all but the accent, and sets what it takes', () {
      final dispatcher = SlatePlatformDispatcher(PlatformDispatcher.instance);
      final (look, report) = takeLook(LaunchedLook.read(_every()), dispatcher, accent: false, platform: 'ios');
      expect(report.takes, ['time', 'zone', 'appearance', 'text_size', 'locale']);
      expect(report.set.keys, ['time', 'zone', 'appearance', 'text_size', 'locale']);
      expect(look.accent, const Color(0xFF1E88E5), reason: 'look gives every setting the launch was given');
      expect(dispatcher.brightness, Brightness.dark);
      expect(dispatcher.textScale, 1.5);
      expect(dispatcher.preferredLocale, const Locale('de', 'DE'));
    });

    test('takes the accent when the app says so', () {
      final dispatcher = SlatePlatformDispatcher(PlatformDispatcher.instance);
      final (_, report) = takeLook(LaunchedLook.read(_every()), dispatcher, accent: true, platform: 'android');
      expect(report.takes, lookSettings);
      expect(report.set['accent'], '#1e88e5');
    });

    test('takes no zone where the plugin can\'t set it', () {
      final dispatcher = SlatePlatformDispatcher(PlatformDispatcher.instance);
      final (_, report) = takeLook(LaunchedLook.read(_every()), dispatcher, accent: false, platform: 'macos');
      expect(report.takes, isNot(contains('zone')));
      expect(report.set.containsKey('zone'), isFalse);
    });

    test('a launch that set nothing leaves the device\'s look', () {
      final dispatcher = SlatePlatformDispatcher(PlatformDispatcher.instance);
      final (_, report) = takeLook(LaunchedLook.none, dispatcher, accent: false, platform: 'ios');
      expect(report.set, isEmpty);
      expect(dispatcher.brightness, isNull);
      expect(dispatcher.platformBrightness, PlatformDispatcher.instance.platformBrightness);
    });
  });

  group('SlatePlatformDispatcher', () {
    testWidgets('the app\'s views read the look from it', (tester) async {
      final real = tester.platformDispatcher;
      real.platformBrightnessTestValue = Brightness.light;
      real.textScaleFactorTestValue = 1;
      real.localesTestValue = [const Locale('en', 'US')];
      addTearDown(real.clearAllTestValues);
      final dispatcher = SlatePlatformDispatcher(real)
        ..brightness = Brightness.dark
        ..textScale = 2
        ..preferredLocale = const Locale('de', 'DE');
      final view = dispatcher.implicitView!;
      expect(view.platformDispatcher, same(dispatcher));
      expect(dispatcher.implicitView, same(view));
      expect(dispatcher.view(id: view.viewId), same(view));
      expect(dispatcher.views.single, same(view));
      expect(view.physicalSize, real.implicitView!.physicalSize);

      final media = MediaQueryData.fromView(view);
      expect(media.platformBrightness, Brightness.dark);
      expect(media.textScaler.scale(10), 20);
      expect(dispatcher.locales, [const Locale('de', 'DE')]);
      expect(dispatcher.locale, const Locale('de', 'DE'));
      expect(dispatcher.computePlatformResolvedLocale([const Locale('en'), const Locale('de')]), const Locale('de'));
    });

    testWidgets('leaves each one it\'s not given as the device has it', (tester) async {
      final real = tester.platformDispatcher;
      real.platformBrightnessTestValue = Brightness.dark;
      real.textScaleFactorTestValue = 1.25;
      addTearDown(real.clearAllTestValues);
      final dispatcher = SlatePlatformDispatcher(real);
      expect(dispatcher.platformBrightness, Brightness.dark);
      expect(dispatcher.textScaleFactor, 1.25);
      expect(dispatcher.locales, real.locales);
    });
  });

  testWidgets('GET /info says what the app takes and set', (tester) async {
    final driver = SlateDriver(frame: () => tester.pump());
    addTearDown(driver.dispose);
    final app = AppInfo(id: 'dev.slate.test', name: 'Test', version: '1.0.0', build: '1');
    expect((await driver.info(app))['look'], {'takes': <String>[], 'set': <String, Object>{}});
    const report = LookReport(takes: ['time', 'appearance'], set: {'appearance': 'dark'});
    expect((await driver.info(app, look: report))['look'], {
      'takes': ['time', 'appearance'],
      'set': {'appearance': 'dark'},
    });
  });
}
