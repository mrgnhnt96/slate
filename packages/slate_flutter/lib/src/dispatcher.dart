import 'dart:isolate' show SendPort;
import 'dart:typed_data' show ByteData;
import 'dart:ui';

import 'package:flutter/widgets.dart' show WidgetsFlutterBinding, basicLocaleListResolution;

/// The platform dispatcher a Flutter app sees under Slate: the engine's, with
/// the appearance, text size and locale the computer launched the app with
/// in place of the device's, the way `flutter_test`'s
/// `TestPlatformDispatcher` fakes them. Everything else is the engine's.
class SlatePlatformDispatcher implements PlatformDispatcher {
  SlatePlatformDispatcher(this._real);

  final PlatformDispatcher _real;

  /// The appearance in place of the device's, or null for the device's.
  Brightness? brightness;

  /// The text size in place of the device's, a linear scale, or null for
  /// the device's.
  double? textScale;

  /// The one preferred locale in place of the device's, or null for the
  /// device's.
  Locale? preferredLocale;

  final Map<int, SlateFlutterView> _views = {};

  /// [view] as the app sees it, made once for each view.
  SlateFlutterView? _wrap(FlutterView? view) {
    if (view == null) return null;
    final known = _views[view.viewId];
    if (known != null && identical(known._real, view)) return known;
    return _views[view.viewId] = SlateFlutterView(view, this);
  }

  // The look.

  @override
  Brightness get platformBrightness => brightness ?? _real.platformBrightness;

  @override
  double get textScaleFactor => textScale ?? _real.textScaleFactor;

  @override
  double scaleFontSize(double unscaledFontSize) {
    final scale = textScale;
    return scale == null ? _real.scaleFontSize(unscaledFontSize) : unscaledFontSize * scale;
  }

  @override
  Locale get locale => preferredLocale ?? _real.locale;

  @override
  List<Locale> get locales {
    final locale = preferredLocale;
    return locale == null ? _real.locales : [locale];
  }

  @override
  Locale? computePlatformResolvedLocale(List<Locale> supportedLocales) {
    final locale = preferredLocale;
    if (locale == null) return _real.computePlatformResolvedLocale(supportedLocales);
    return supportedLocales.isEmpty ? null : basicLocaleListResolution([locale], supportedLocales);
  }

  // Views, each wrapped so its platformDispatcher is this one.

  @override
  FlutterView? get implicitView => _wrap(_real.implicitView);

  @override
  Iterable<FlutterView> get views => _real.views.map((view) => _wrap(view)!);

  @override
  FlutterView? view({required int id}) => _wrap(_real.view(id: id));

  // Everything else is the engine's.

  @override
  int? get engineId => _real.engineId;

  @override
  Iterable<Display> get displays => _real.displays;

  @override
  VoidCallback? get onPlatformConfigurationChanged => _real.onPlatformConfigurationChanged;
  @override
  set onPlatformConfigurationChanged(VoidCallback? callback) => _real.onPlatformConfigurationChanged = callback;

  @override
  VoidCallback? get onMetricsChanged => _real.onMetricsChanged;
  @override
  set onMetricsChanged(VoidCallback? callback) => _real.onMetricsChanged = callback;

  @override
  ViewFocusChangeCallback? get onViewFocusChange => _real.onViewFocusChange;
  @override
  set onViewFocusChange(ViewFocusChangeCallback? callback) => _real.onViewFocusChange = callback;

  @override
  void requestViewFocusChange({
    required int viewId,
    required ViewFocusState state,
    required ViewFocusDirection direction,
  }) => _real.requestViewFocusChange(viewId: viewId, state: state, direction: direction);

  @override
  FrameCallback? get onBeginFrame => _real.onBeginFrame;
  @override
  set onBeginFrame(FrameCallback? callback) => _real.onBeginFrame = callback;

  @override
  VoidCallback? get onDrawFrame => _real.onDrawFrame;
  @override
  set onDrawFrame(VoidCallback? callback) => _real.onDrawFrame = callback;

  @override
  PointerDataPacketCallback? get onPointerDataPacket => _real.onPointerDataPacket;
  @override
  set onPointerDataPacket(PointerDataPacketCallback? callback) => _real.onPointerDataPacket = callback;

  @override
  KeyDataCallback? get onKeyData => _real.onKeyData;
  @override
  set onKeyData(KeyDataCallback? callback) => _real.onKeyData = callback;

  @override
  TimingsCallback? get onReportTimings => _real.onReportTimings;
  @override
  set onReportTimings(TimingsCallback? callback) => _real.onReportTimings = callback;

  @override
  void sendPlatformMessage(String name, ByteData? data, PlatformMessageResponseCallback? callback) =>
      _real.sendPlatformMessage(name, data, callback);

  @override
  void sendPortPlatformMessage(String name, ByteData? data, int identifier, SendPort port) =>
      _real.sendPortPlatformMessage(name, data, identifier, port);

  @override
  void registerBackgroundIsolate(RootIsolateToken token) => _real.registerBackgroundIsolate(token);

  @override
  // ignore: deprecated_member_use
  PlatformMessageCallback? get onPlatformMessage => _real.onPlatformMessage;
  @override
  // ignore: deprecated_member_use
  set onPlatformMessage(PlatformMessageCallback? callback) => _real.onPlatformMessage = callback;

  @override
  void requestDartPerformanceMode(DartPerformanceMode mode) => _real.requestDartPerformanceMode(mode);

  @override
  ByteData? getPersistentIsolateData() => _real.getPersistentIsolateData();

  @override
  void scheduleFrame() => _real.scheduleFrame();

  @override
  void scheduleWarmUpFrame({required VoidCallback beginFrame, required VoidCallback drawFrame}) =>
      _real.scheduleWarmUpFrame(beginFrame: beginFrame, drawFrame: drawFrame);

  @override
  AccessibilityFeatures get accessibilityFeatures => _real.accessibilityFeatures;

  @override
  VoidCallback? get onAccessibilityFeaturesChanged => _real.onAccessibilityFeaturesChanged;
  @override
  set onAccessibilityFeaturesChanged(VoidCallback? callback) => _real.onAccessibilityFeaturesChanged = callback;

  @override
  // ignore: deprecated_member_use
  void updateSemantics(SemanticsUpdate update) => _real.updateSemantics(update);

  @override
  void setApplicationLocale(Locale locale) => _real.setApplicationLocale(locale);

  @override
  VoidCallback? get onLocaleChanged => _real.onLocaleChanged;
  @override
  set onLocaleChanged(VoidCallback? callback) => _real.onLocaleChanged = callback;

  @override
  String get initialLifecycleState => _real.initialLifecycleState;

  @override
  bool get alwaysUse24HourFormat => _real.alwaysUse24HourFormat;

  @override
  VoidCallback? get onTextScaleFactorChanged => _real.onTextScaleFactorChanged;
  @override
  set onTextScaleFactorChanged(VoidCallback? callback) => _real.onTextScaleFactorChanged = callback;

  @override
  bool get nativeSpellCheckServiceDefined => _real.nativeSpellCheckServiceDefined;

  @override
  bool get supportsShowingSystemContextMenu => _real.supportsShowingSystemContextMenu;

  @override
  bool get brieflyShowPassword => _real.brieflyShowPassword;

  @override
  VoidCallback? get onPlatformBrightnessChanged => _real.onPlatformBrightnessChanged;
  @override
  set onPlatformBrightnessChanged(VoidCallback? callback) => _real.onPlatformBrightnessChanged = callback;

  @override
  String? get systemFontFamily => _real.systemFontFamily;

  @override
  VoidCallback? get onSystemFontFamilyChanged => _real.onSystemFontFamilyChanged;
  @override
  set onSystemFontFamilyChanged(VoidCallback? callback) => _real.onSystemFontFamilyChanged = callback;

  @override
  bool get semanticsEnabled => _real.semanticsEnabled;

  @override
  VoidCallback? get onSemanticsEnabledChanged => _real.onSemanticsEnabledChanged;
  @override
  set onSemanticsEnabledChanged(VoidCallback? callback) => _real.onSemanticsEnabledChanged = callback;

  @override
  SemanticsActionEventCallback? get onSemanticsActionEvent => _real.onSemanticsActionEvent;
  @override
  set onSemanticsActionEvent(SemanticsActionEventCallback? callback) => _real.onSemanticsActionEvent = callback;

  @override
  FrameData get frameData => _real.frameData;

  @override
  VoidCallback? get onFrameDataChanged => _real.onFrameDataChanged;
  @override
  set onFrameDataChanged(VoidCallback? callback) => _real.onFrameDataChanged = callback;

  @override
  ErrorCallback? get onError => _real.onError;
  @override
  set onError(ErrorCallback? callback) => _real.onError = callback;

  @override
  String get defaultRouteName => _real.defaultRouteName;

  @override
  void setIsolateDebugName(String name) => _real.setIsolateDebugName(name);

  @override
  double? get lineHeightScaleFactorOverride => _real.lineHeightScaleFactorOverride;

  @override
  double? get letterSpacingOverride => _real.letterSpacingOverride;

  @override
  double? get wordSpacingOverride => _real.wordSpacingOverride;

  @override
  double? get paragraphSpacingOverride => _real.paragraphSpacingOverride;

  @override
  HitTestCallback? get onHitTest => _real.onHitTest;
  @override
  set onHitTest(HitTestCallback? callback) => _real.onHitTest = callback;

  @override
  void setSemanticsTreeEnabled(bool enabled) => _real.setSemanticsTreeEnabled(enabled);

  @override
  void resetInternalState() => _real.resetInternalState();

  /// A member a newer `dart:ui` adds, which this class doesn't pass on yet,
  /// answers null, as `TestPlatformDispatcher`'s do, so the package still
  /// builds with it.
  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

/// A view of the app's under Slate: the engine's, but its
/// [platformDispatcher] is the [SlatePlatformDispatcher], so
/// `MediaQuery.fromView` reads the look from it.
class SlateFlutterView implements FlutterView {
  SlateFlutterView(this._real, this.platformDispatcher);

  final FlutterView _real;

  @override
  final SlatePlatformDispatcher platformDispatcher;

  @override
  int get viewId => _real.viewId;

  @override
  Display get display => _real.display;

  @override
  double get devicePixelRatio => _real.devicePixelRatio;

  @override
  ViewConstraints get physicalConstraints => _real.physicalConstraints;

  @override
  Size get physicalSize => _real.physicalSize;

  @override
  ViewPadding get viewInsets => _real.viewInsets;

  @override
  ViewPadding get viewPadding => _real.viewPadding;

  @override
  ViewPadding get systemGestureInsets => _real.systemGestureInsets;

  @override
  ViewPadding get padding => _real.padding;

  @override
  GestureSettings get gestureSettings => _real.gestureSettings;

  @override
  List<DisplayFeature> get displayFeatures => _real.displayFeatures;

  @override
  DisplayCornerRadii? get displayCornerRadii => _real.displayCornerRadii;

  @override
  void render(Scene scene, {Size? size}) => _real.render(scene, size: size);

  @override
  void updateSemantics(SemanticsUpdate update) => _real.updateSemantics(update);

  @override
  String toString() => 'SlateFlutterView(id: $viewId)';

  /// As [SlatePlatformDispatcher.noSuchMethod].
  @override
  dynamic noSuchMethod(Invocation invocation) => null;
}

/// A [WidgetsFlutterBinding] whose platform dispatcher is a
/// [SlatePlatformDispatcher]. It has to be the app's first binding: once
/// one is made, it's the only one.
class SlateBinding extends WidgetsFlutterBinding {
  SlateBinding._();

  /// The dispatcher every binding of this kind sees.
  static final SlatePlatformDispatcher dispatcher = SlatePlatformDispatcher(PlatformDispatcher.instance);

  @override
  PlatformDispatcher get platformDispatcher => dispatcher;

  /// Makes the binding.
  static SlateBinding make() => SlateBinding._();
}
