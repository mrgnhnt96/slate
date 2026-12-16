import 'dart:ui';

import 'package:flutter/foundation.dart';

import 'messages.g.dart';

/// The settings of docs/time-and-look.md, in the order it lists them and as
/// `GET /info` names them.
const List<String> lookSettings = ['time', 'zone', 'appearance', 'accent', 'text_size', 'locale'];

/// The time and look the computer launched the app with, each null when it
/// didn't set it. See docs/time-and-look.md in the slate repository.
@immutable
class SlateLook {
  const SlateLook({this.time, this.zone, this.appearance, this.accent, this.textSize, this.locale});

  /// A launch that was given nothing.
  static const SlateLook none = SlateLook();

  /// The fixed time `clock.now()` gives, as a local `DateTime`.
  final DateTime? time;

  /// The time zone's IANA name, such as `Europe/Berlin`.
  final String? zone;

  /// Light or dark.
  final Brightness? appearance;

  /// The accent colour, opaque.
  final Color? accent;

  /// The text size, as a scale of the default `1`.
  final double? textSize;

  /// The language and region.
  final Locale? locale;
}

/// A launch's settings read from the strings slate sent: the look, each
/// value in the form `slate.toml` takes for `GET /info`'s `set`, and why
/// any value was refused.
class LaunchedLook {
  LaunchedLook._(this.look, this.values, this.refused);

  /// Nothing was sent.
  static final LaunchedLook none = LaunchedLook._(SlateLook.none, const {}, const []);

  /// Reads [settings]. A value that isn't in the form docs/time-and-look.md
  /// gives is refused, so it's left out of [look] and [values]: slate
  /// checks them before it sends them, so a refused one was sent by
  /// something else.
  factory LaunchedLook.read(LaunchSettings settings) {
    final values = <String, Object>{};
    final refused = <String>[];

    T? take<T>(String key, String? given, (T, Object)? Function(String) parse) {
      if (given == null) return null;
      final parsed = parse(given);
      if (parsed == null) {
        refused.add('$key "$given"');
        return null;
      }
      values[key] = parsed.$2;
      return parsed.$1;
    }

    final time = take('time', settings.time, parseTime);
    // The zone is the platform's to set: it's set only when it said so.
    final zone = settings.zone != null && settings.zoneSet ? settings.zone : null;
    if (zone != null) values['zone'] = zone;
    if (settings.zone != null && zone == null) refused.add('zone "${settings.zone}": the device has no such zone');
    final look = SlateLook(
      time: time,
      zone: zone,
      appearance: take('appearance', settings.appearance, parseAppearance),
      accent: take('accent', settings.accent, parseAccent),
      textSize: take('text_size', settings.textSize, parseTextSize),
      locale: take('locale', settings.locale, parseLocale),
    );
    // Back in the order docs/time-and-look.md lists them.
    final ordered = {
      for (final key in lookSettings)
        if (values.containsKey(key)) key: values[key]!,
    };
    return LaunchedLook._(look, ordered, refused);
  }

  final SlateLook look;

  /// Each setting given, by its `slate.toml` key.
  final Map<String, Object> values;

  /// Each value that was refused, and why.
  final List<String> refused;
}

/// What the app says it took, for `GET /info`'s `look`.
class LookReport {
  const LookReport({required this.takes, required this.set});

  /// An app that takes nothing: one started with `SlateServer.start()`.
  static const LookReport nothing = LookReport(takes: [], set: {});

  /// The settings this app can take.
  final List<String> takes;

  /// Each setting the app applied, with the value it applied.
  final Map<String, Object> set;

  Map<String, Object> toJson() => {'takes': takes, 'set': set};
}

/// `2026-03-14T09:26:00`, or with no seconds, as a local time, and its
/// form with seconds.
(DateTime, Object)? parseTime(String given) {
  final match = RegExp(r'^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})(?::(\d{2}))?$').firstMatch(given);
  if (match == null) return null;
  final parts = [for (var i = 1; i <= 6; i++) int.parse(match.group(i) ?? '0')];
  final time = DateTime(parts[0], parts[1], parts[2], parts[3], parts[4], parts[5]);
  if (time.month != parts[1] || time.day != parts[2] || time.hour != parts[3] || time.minute != parts[4]) {
    return null;
  }
  return (time, match.group(6) == null ? '$given:00' : given);
}

(Brightness, Object)? parseAppearance(String given) => switch (given) {
  'light' => (Brightness.light, given),
  'dark' => (Brightness.dark, given),
  _ => null,
};

/// `#rrggbb`, as an opaque colour and its lower-case form.
(Color, Object)? parseAccent(String given) {
  if (!RegExp(r'^#[0-9A-Fa-f]{6}$').hasMatch(given)) return null;
  return (Color(0xFF000000 | int.parse(given.substring(1), radix: 16)), given.toLowerCase());
}

/// A scale from 0.5 to 3.
(double, Object)? parseTextSize(String given) {
  final scale = double.tryParse(given);
  if (scale == null || !scale.isFinite || scale < 0.5 || scale > 3) return null;
  return (scale, scale);
}

/// A BCP 47 tag such as `de-DE`, `fr` or `zh-Hant-TW`: its language,
/// script and region. Variants and extensions after them are dropped, as
/// `Locale` has no place for them.
(Locale, Object)? parseLocale(String given) {
  final tags = given.split('-');
  final language = tags.first;
  if (!RegExp(r'^[A-Za-z]{2,3}$|^[A-Za-z]{5,8}$').hasMatch(language)) return null;
  var at = 1;
  String? script;
  String? region;
  if (at < tags.length && RegExp(r'^[A-Za-z]{4}$').hasMatch(tags[at])) {
    script = tags[at][0].toUpperCase() + tags[at].substring(1).toLowerCase();
    at++;
  }
  if (at < tags.length && RegExp(r'^[A-Za-z]{2}$|^\d{3}$').hasMatch(tags[at])) {
    region = tags[at].toUpperCase();
    at++;
  }
  if (tags.skip(at).any((tag) => !RegExp(r'^[A-Za-z0-9]{1,8}$').hasMatch(tag))) return null;
  final locale = Locale.fromSubtags(languageCode: language.toLowerCase(), scriptCode: script, countryCode: region);
  return (locale, given);
}
