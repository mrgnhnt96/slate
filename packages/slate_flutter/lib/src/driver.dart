import 'dart:async';
import 'dart:convert';
import 'dart:io' show Platform, pid;
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/widgets.dart' show EditableText;

import 'errors.dart';
import 'loading.dart';
import 'look.dart';
import 'messages.g.dart';
import 'place.dart';
import 'target.dart';
import 'tree.dart';

/// The protocol version `GET /info` reports.
const int protocolVersion = 1;

/// This package and its version, for `GET /info`.
const String serverName = 'slate_flutter 0.1.0';

/// The `POST /act` forms this server does, by their key.
const List<String> actForms = [
  'press',
  'long_press',
  'focus',
  'set_text',
  'set_value',
  'clear',
  'scroll_node',
  'show',
  'increase',
  'decrease',
  'type',
  'press_at',
  'move_to',
  'release',
];

/// Act forms from docs/protocol.md that this server doesn't do yet.
const Set<String> _unsupported = {'key', 'click', 'move', 'drag', 'menu', 'menus', 'resize'};

/// Steps that have an endpoint of their own.
const Map<String, String> _ownEndpoint = {
  'wait': 'slate sleeps for a wait itself',
  'until': 'send it to POST /wait',
  'idle': 'send it to POST /wait',
  'shot': 'use GET /shot',
  'tree': 'use GET /tree',
};

const Duration _defaultTimeout = Duration(milliseconds: 5000);
const Duration _maxTimeout = Duration(milliseconds: 120000);

/// How often a wait for idle looks again.
const Duration _idleLook = Duration(milliseconds: 50);

/// The longest an act waits for the app to be idle before it answers.
const Duration _actSettle = Duration(milliseconds: 1000);

/// How many moves a `move_to` makes when it doesn't say, as slate's drag.
const int _moves = 10;

/// The pause after each move when a `move_to` gives no duration.
const Duration _moveFrame = Duration(milliseconds: 16);

/// One thing that keeps the app from being idle, as `GET /idle` gives it:
/// its `kind` for programs and its `message` for people.
typedef Busy = ({String kind, String message});

/// Reads the app's view and acts on it: what each endpoint does, without
/// the HTTP.
class SlateDriver {
  /// [frame] draws one frame and [pause] waits; tests pass the tester's
  /// pumps, since a widget test draws frames only when asked.
  /// [origin] says where the view's top left is on the screen, in
  /// physical pixels, or null when it can't; tests leave it out.
  SlateDriver({
    ui.FlutterView? view,
    Future<void> Function()? frame,
    Future<void> Function(Duration)? pause,
    Future<ui.Offset?> Function()? origin,
  }) : view = view ?? RendererBinding.instance.platformDispatcher.implicitView!,
       _frame = frame ?? _drawFrame,
       _pause = pause ?? Future<void>.delayed,
       _origin = origin ?? _unplaced;

  /// The view the tree, points and shots belong to.
  final ui.FlutterView view;
  final Future<void> Function() _frame;
  final Future<void> Function(Duration) _pause;
  final Future<ui.Offset?> Function() _origin;

  static Future<ui.Offset?> _unplaced() async => null;
  SemanticsHandle? _semantics;
  bool? _cursorWas;
  int _rev = 0;
  String? _lastTree;

  /// The finger a `press_at` holds down until a `release`, and where it is.
  ({int pointer, Offset at})? _held;
  int _pointers = 0;

  /// The time pointer events carry, which a fling's speed is read from.
  final Stopwatch _clock = Stopwatch()..start();
  Duration _lastEvent = Duration.zero;

  /// Turns on the semantics tree, which Flutter builds only while someone
  /// asks for it, as a screen reader does, and stops text cursors blinking.
  /// On iOS a cursor fades in and out with a ticker that never stops, so a
  /// focused field would keep the app from ever being idle; a steady cursor
  /// also makes shots the same each time. A cursor already blinking keeps on
  /// until its field is focused again.
  void start() {
    _semantics ??= SemanticsBinding.instance.ensureSemantics();
    _cursorWas ??= EditableText.debugDeterministicCursor;
    EditableText.debugDeterministicCursor = true;
  }

  void dispose() {
    _semantics?.dispose();
    _semantics = null;
    if (_cursorWas case final was?) EditableText.debugDeterministicCursor = was;
    _cursorWas = null;
  }

  RenderView get _renderView => RendererBinding.instance.renderViews.firstWhere((v) => v.flutterView == view);

  SemanticsOwner? get _owner => _renderView.owner?.semanticsOwner;

  double get _scale => view.devicePixelRatio;

  /// The window as `GET /info` and `GET /tree` give it, in points: where
  /// the view is on the screen, its size and its pixels per point.
  Future<Map<String, Object?>> window() async {
    final origin = await _locate();
    return {
      'x': origin.dx / _scale,
      'y': origin.dy / _scale,
      'width': view.physicalSize.width / _scale,
      'height': view.physicalSize.height / _scale,
      'scale': _scale,
    };
  }

  /// The view's top left on the screen in pixels, or the screen's own when
  /// the platform can't say.
  Future<ui.Offset> _locate() async {
    try {
      return await _origin() ?? ui.Offset.zero;
    } on Object {
      return ui.Offset.zero;
    }
  }

  /// The tree as it is now. Until semantics have been built once, which
  /// takes a frame after [start], it draws one first.
  Future<SlateTree> read() async {
    if (_owner?.rootSemanticsNode == null) await _frame();
    return SlateTree.read(_owner?.rootSemanticsNode, _scale);
  }

  /// The tree the last frame left, read at once without drawing another:
  /// what was on the screen as a finger came down, before the app answers
  /// it. Null before semantics have been built.
  SlateTree? now() {
    final root = _owner?.rootSemanticsNode;
    return root == null ? null : SlateTree.read(root, _scale);
  }

  /// The tree's `rev`, which goes up whenever what the tree says changes.
  int _revOf(SlateTree tree) {
    final text = jsonEncode(tree.toJson());
    if (text != _lastTree) {
      _lastTree = text;
      _rev++;
    }
    return _rev;
  }

  Future<Map<String, Object?>> info(AppInfo app, {LookReport look = LookReport.nothing}) async => {
    'protocol': protocolVersion,
    'server': serverName,
    'kit': 'flutter',
    'platform': Platform.operatingSystem,
    'app': {'id': app.id, 'name': app.name, 'version': app.version, 'build': app.build},
    'pid': pid,
    'mode': kReleaseMode ? 'release' : (kProfileMode ? 'profile' : 'debug'),
    'window': await window(),
    'act': actForms,
    'idle': true,
    'overlay': true,
    'look': look.toJson(),
  };

  /// `GET /tree`.
  Future<Map<String, Object?>> tree() async {
    final tree = await read();
    return {'rev': _revOf(tree), 'window': await window(), ...tree.toJson()};
  }

  /// `POST /act`: one step.
  Future<Map<String, Object?>> act(Object? body) async {
    final (form, value) = _single(body);
    switch (form) {
      case 'long_press' when value is Map && value.containsKey('node'):
        // A steps file's long press, which slate sends with its hold time.
        // A semantics long press has no hold, so the time is checked and
        // left unused.
        final fields = bodyFields(value, form, required: const {'node'}, optional: const {'duration'});
        final duration = fields['duration'];
        if (duration != null && (duration is! int || duration < 1)) {
          throw const SlateError.badRequest('long_press.duration: should be milliseconds, 1 or more');
        }
        return _nodeAction(form, Target.parse(fields['node'], 'long_press.node'));
      case 'long_press' when value is Map && (value.containsKey('x') || value.containsKey('y')):
        throw const SlateError.unsupported('this server doesn\'t long press at a point; long press a node');
      case 'press' || 'long_press' || 'focus' || 'show' || 'increase' || 'decrease':
        return _nodeAction(form, Target.parse(value, form));
      case 'set_text':
        final fields = bodyFields(value, form, required: const {'node', 'text'});
        final text = fields['text'];
        if (text is! String) throw const SlateError.badRequest('set_text.text: should be a string');
        return _nodeAction('set_text', Target.parse(fields['node'], 'set_text.node'), text);
      case 'set_value':
        // A steps file's `set #field to "…"`, which a recording writes for
        // text changed other than at its end.
        final fields = bodyFields(value, form, required: const {'node', 'value'});
        final text = fields['value'];
        if (text is! String) {
          throw const SlateError.unsupported('this server sets only a text field\'s text; use increase or decrease');
        }
        return _replaceText(Target.parse(fields['node'], 'set_value.node'), text);
      case 'clear':
        return _replaceText(Target.parse(value, form), '');
      case 'scroll' when value is Map && value.containsKey('node'):
        final fields = bodyFields(value, form, required: const {'node', 'direction'});
        final direction = fields['direction'];
        if (direction is! String || !const {'up', 'down', 'left', 'right'}.contains(direction)) {
          throw const SlateError.badRequest('scroll.direction: should be up, down, left or right');
        }
        return _nodeAction('scroll_$direction', Target.parse(fields['node'], 'scroll.node'));
      case 'scroll':
        throw const SlateError.unsupported('this server doesn\'t scroll at a point yet; scroll a node');
      case 'type':
        if (value is! String) throw const SlateError.badRequest('type: should be a string');
        return _type(value);
      case 'press_at':
        final (place, options) = Place.read(value, form, const {'modifiers'});
        if (options['modifiers'] != null) {
          throw const SlateError.unsupported('this server doesn\'t hold keys during a press; leave out modifiers');
        }
        return _pressAt(place);
      case 'move_to':
        final (place, options) = Place.read(value, form, const {'moves', 'duration'});
        final moves = options['moves'] ?? _moves;
        if (moves is! int || moves < 1 || moves > 100) {
          throw const SlateError.badRequest('move_to.moves: should be 1 to 100');
        }
        final duration = options['duration'];
        if (duration != null && (duration is! int || duration < 0 || duration > 60000)) {
          throw const SlateError.badRequest('move_to.duration: should be milliseconds, 0 to 60000');
        }
        final frame = duration is int ? Duration(milliseconds: duration) ~/ moves : _moveFrame;
        return _moveTo(place, moves, frame);
      case 'release':
        bodyFields(value, form);
        return _release();
      case final form when _unsupported.contains(form):
        throw SlateError.unsupported('this server doesn\'t do $form; GET /info lists what it does');
      case final form when _ownEndpoint.containsKey(form):
        throw SlateError.badRequest('$form isn\'t an act: ${_ownEndpoint[form]}');
      default:
        throw SlateError.badRequest('unknown act "$form"');
    }
  }

  Future<Map<String, Object?>> _nodeAction(String name, Target target, [Object? args]) async {
    final tree = await read();
    final node = target.find(tree);
    if (!node.enabled) throw SlateError(422, 'disabled', '${node.describe()} is disabled');
    if (!node.can(name)) {
      final can = node.actions.isEmpty ? 'it takes no actions' : 'it can ${node.actions.join(', ')}';
      throw SlateError(422, 'no_action', '${node.describe()} can\'t $name; $can');
    }
    if ((name == 'press' || name == 'long_press') && tree.outOfView(node)) {
      throw SlateError(422, 'out_of_view', '${node.describe()} is out of the window\'s view; scroll to it first');
    }
    _owner!.performAction(node.ref, nodeActions[name]!, args);
    await _settle();
    final after = (await read()).byRef(node.ref) ?? node;
    return {'node': after.toJson(children: false)};
  }

  /// A field's text replaced, as `set_text` does, after focusing it when it
  /// takes text only with the focus, as Flutter's text fields do.
  Future<Map<String, Object?>> _replaceText(Target target, String text) async {
    final node = target.find(await read());
    if (!node.can('set_text') && node.can('focus') && node.enabled) {
      _owner!.performAction(node.ref, SemanticsAction.focus);
      await _settle();
    }
    return _nodeAction('set_text', RefTarget(node.ref), text);
  }

  /// A finger put down on [place] and held there until a `release`. A
  /// finger, not a mouse button, since a scroll view drags only by touch.
  Future<Map<String, Object?>> _pressAt(Place place) async {
    if (_held != null) throw const SlateError(422, 'failed', 'the button is held down from a press; release it first');
    final at = place.locate(await read());
    final pointer = _pointers++;
    _pointer(
      PointerDownEvent(
        pointer: pointer,
        viewId: view.viewId,
        timeStamp: _now(),
        kind: PointerDeviceKind.touch,
        position: at,
      ),
    );
    _held = (pointer: pointer, at: at);
    await _settle();
    return {};
  }

  /// The held finger moved to [place] in [moves] steps, drawing a frame
  /// and waiting [frame] after each, so the app sees a drag.
  Future<Map<String, Object?>> _moveTo(Place place, int moves, Duration frame) async {
    final held = _held;
    if (held == null) {
      throw const SlateError(422, 'failed', 'nothing is held down to move; press_at a place first');
    }
    final to = place.locate(await read());
    var at = held.at;
    for (var index = 1; index <= moves; index++) {
      final next = Offset.lerp(held.at, to, index / moves)!;
      _pointer(
        PointerMoveEvent(
          pointer: held.pointer,
          viewId: view.viewId,
          timeStamp: _now(),
          kind: PointerDeviceKind.touch,
          position: next,
          delta: next - at,
        ),
      );
      at = next;
      _held = (pointer: held.pointer, at: at);
      await _frame();
      if (frame > Duration.zero) await _pause(frame);
    }
    await _settle();
    return {};
  }

  /// The held finger lifted where it is.
  Future<Map<String, Object?>> _release() async {
    final held = _held;
    if (held == null) {
      throw const SlateError(422, 'failed', 'nothing is held down to release; press_at a place first');
    }
    _held = null;
    _pointer(
      PointerUpEvent(
        pointer: held.pointer,
        viewId: view.viewId,
        timeStamp: _now(),
        kind: PointerDeviceKind.touch,
        position: held.at,
      ),
    );
    await _settle();
    return {};
  }

  void _pointer(PointerEvent event) => GestureBinding.instance.handlePointerEvent(event);

  /// The time for the next pointer event, later than the last by at least
  /// a frame, as a widget test's clock doesn't move between pumps.
  Duration _now() {
    final now = _clock.elapsed;
    _lastEvent = now > _lastEvent + _moveFrame ? now : _lastEvent + _moveFrame;
    return _lastEvent;
  }

  /// Adds [text] to the end of the focused text field's text.
  Future<Map<String, Object?>> _type(String text) async {
    final tree = await read();
    final field = tree.focused;
    if (field == null || !field.textField) {
      throw const SlateError(422, 'failed', 'no text field has the keyboard focus; focus one first');
    }
    if (field.obscured) {
      throw SlateError(422, 'failed', '${field.describe()} hides its text, so type can\'t add to it; use set_text');
    }
    if (!field.can('set_text')) {
      throw SlateError(422, 'no_action', '${field.describe()} can\'t set_text, which type uses');
    }
    _owner!.performAction(field.ref, SemanticsAction.setText, (field.value ?? '') + text);
    await _settle();
    return {};
  }

  /// `GET /idle`.
  Map<String, Object?> idle() {
    final busy = _busy();
    return {
      'idle': busy.isEmpty,
      'busy': [
        for (final busy in busy) {'kind': busy.kind, 'message': busy.message},
      ],
    };
  }

  /// What keeps the app from being idle now, empty when it is: an
  /// animation, else a frame waiting to be drawn, then each thing the app
  /// marked with [SlateLoading]. Flutter has no busy flag, so no node is
  /// busy. Reading it draws nothing.
  List<Busy> _busy() {
    final scheduler = SchedulerBinding.instance;
    return [
      // Each ticker that's running and not muted asks for every frame.
      if (scheduler.transientCallbackCount > 0)
        (kind: 'animation', message: 'an animation is running')
      else if (scheduler.hasScheduledFrame || scheduler.schedulerPhase != SchedulerPhase.idle)
        (kind: 'frame', message: 'a frame is waiting to be drawn'),
      for (final what in loadingNow()) (kind: 'loading', message: 'the app is loading $what'),
    ];
  }

  /// Waits until the app is idle, looking again every 50 ms, up to
  /// [timeout]. Gives what was still busy at the last look when it runs
  /// out, and nothing when the app is idle.
  Future<List<Busy>> _waitForIdle(Duration timeout) async {
    final watch = Stopwatch()..start();
    // A widget test's pauses move its own clock, not the stopwatch.
    var paused = Duration.zero;
    while (true) {
      final busy = _busy();
      if (busy.isEmpty) return busy;
      final waited = watch.elapsed > paused ? watch.elapsed : paused;
      if (waited >= timeout) return busy;
      final pause = timeout - waited < _idleLook ? timeout - waited : _idleLook;
      await _pause(pause);
      paused += pause;
    }
  }

  /// `POST /wait`.
  Future<Map<String, Object?>> wait(Object? body) async {
    final fields = bodyFields(body, 'wait', optional: const {'node', 'gone', 'changed', 'idle', 'timeout'});
    final timeout = bodyTimeout(fields['timeout']);
    final watch = Stopwatch()..start();
    bool late() => watch.elapsed >= timeout;

    final idle = switch (fields['idle']) {
      null => false,
      final bool idle => idle,
      _ => throw const SlateError.badRequest('idle: should be true or false'),
    };
    if (idle) {
      if (fields.containsKey('node') || fields.containsKey('gone') || fields.containsKey('changed')) {
        throw const SlateError.badRequest('wait: send one of node, changed or idle');
      }
      final busy = await _waitForIdle(timeout);
      if (busy.isEmpty) return {};
      throw SlateError(408, 'timeout', stillBusy(busy, timeout));
    }

    if (fields.containsKey('changed')) {
      if (fields.containsKey('node') || fields.containsKey('gone')) {
        throw const SlateError.badRequest('wait: send one of node, changed or idle');
      }
      final rev = fields['changed'];
      if (rev is! int) throw const SlateError.badRequest('changed: should be a tree\'s rev');
      while (true) {
        await _frame();
        final now = _revOf(await read());
        if (now != rev) return {'rev': now};
        if (late()) throw SlateError(408, 'timeout', 'the tree is still rev $rev after ${timeout.inMilliseconds} ms');
        await _pause(_poll);
      }
    }

    if (!fields.containsKey('node')) throw const SlateError.badRequest('wait: send node, changed or idle');
    final target = Target.parse(fields['node'], 'node');
    final gone = switch (fields['gone']) {
      null => false,
      final bool gone => gone,
      _ => throw const SlateError.badRequest('gone: should be true or false'),
    };
    while (true) {
      await _frame();
      final found = target.matches(await read());
      if (gone && found.isEmpty) return {};
      if (!gone && found.isNotEmpty) return {'node': found.first.toJson(children: false)};
      if (late()) {
        final what = gone ? '${found.length} still ${found.length == 1 ? 'is' : 'are'}' : 'no node is';
        throw SlateError(408, 'timeout', '$what ${target.describe()} after ${timeout.inMilliseconds} ms');
      }
      await _pause(_poll);
    }
  }

  /// `GET /shot`: the view's root layer as a PNG in device pixels, and the
  /// pixels per point.
  Future<(Uint8List, double)> shot() async {
    // The render view's root layer is everything the app draws; reading it
    // is the only way to see the whole view without a change to the app.
    // ignore: invalid_use_of_protected_member
    final layer = _renderView.layer;
    if (layer is! OffsetLayer) throw const SlateError(500, 'internal', 'the view hasn\'t drawn yet');
    final image = await layer.toImage(Offset.zero & view.physicalSize);
    try {
      final bytes = await image.toByteData(format: ui.ImageByteFormat.png);
      if (bytes == null) throw const SlateError(500, 'internal', 'the view couldn\'t be encoded as a PNG');
      return (bytes.buffer.asUint8List(), _scale);
    } finally {
      image.dispose();
    }
  }

  /// After an action: a frame, so the next request sees what it did, then
  /// until the app is idle, for at most a second. The action happened
  /// either way, so the act answers either way; a wait for idle is what
  /// says what's still busy.
  Future<void> _settle() async {
    await _frame();
    await _waitForIdle(_actSettle);
  }
}

const Duration _poll = Duration(milliseconds: 16);

/// The message of a wait for idle that ran out, as the GPUI server words
/// it: `still busy after 5000 ms: an animation is running`.
String stillBusy(List<Busy> busy, Duration timeout) =>
    'still busy after ${timeout.inMilliseconds} ms: ${busy.map((busy) => busy.message).join('; ')}';

/// Draws a frame, or gives up after a second, as a paused app draws none.
Future<void> _drawFrame() async {
  final scheduler = SchedulerBinding.instance;
  scheduler.scheduleFrame();
  await scheduler.endOfFrame.timeout(const Duration(seconds: 1), onTimeout: () {});
}

/// An act body's one key and its value.
(String, Object?) _single(Object? body) {
  if (body is! Map<String, Object?> || body.length != 1) {
    throw const SlateError.badRequest('an act is an object with one key, like {"press": "send"}');
  }
  final entry = body.entries.single;
  return (entry.key, entry.value);
}

/// [value] as an object with every field in [required], and no field
/// outside those and [optional].
Map<String, Object?> bodyFields(
  Object? value,
  String field, {
  Set<String> required = const {},
  Set<String> optional = const {},
}) {
  if (value is! Map<String, Object?>) throw SlateError.badRequest('$field: should be an object');
  for (final key in value.keys) {
    if (!required.contains(key) && !optional.contains(key)) {
      throw SlateError.badRequest('$field: unknown field "$key"');
    }
  }
  for (final key in required) {
    if (!value.containsKey(key)) throw SlateError.badRequest('$field: missing "$key"');
  }
  return value;
}

/// A body's `timeout` in milliseconds, [fallback] when it's left out and at
/// most 120000.
Duration bodyTimeout(Object? value, {Duration fallback = _defaultTimeout}) {
  if (value == null) return fallback;
  if (value is! int || value < 0) throw const SlateError.badRequest('timeout: should be milliseconds, 0 or more');
  final timeout = Duration(milliseconds: value);
  return timeout > _maxTimeout ? _maxTimeout : timeout;
}
