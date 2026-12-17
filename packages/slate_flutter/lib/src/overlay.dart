import 'dart:async';

import 'package:flutter/gestures.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/widgets.dart';

import 'driver.dart';
import 'errors.dart';
import 'tree.dart';

/// The id of the overlay's own node. slate leaves it, and what's in it,
/// out of the tree it names nodes from.
const String overlayId = 'slate-pick-overlay';

/// The most events kept between two reads; the oldest go first.
const int maxEvents = 4000;

/// How long the overlay stays up with no `GET /overlay`: once slate stops
/// reading it, it takes itself down.
const Duration overlayLease = Duration(seconds: 10);

/// How often a recording looks at the focused text field for typing.
const Duration _textLook = Duration(milliseconds: 100);

const Color _accent = Color(0xFF2F80ED);
const Color _card = Color(0xEE1E1F22);
const Color _dim = Color(0xFFB8BCC4);

/// What slate asked the overlay to show: the node it outlines and the lines
/// about it. Every part may be left out.
class OverlayShow {
  const OverlayShow({this.frame, this.selector, this.about, this.states, this.hint});

  /// Reads a `show` from `POST /overlay`.
  factory OverlayShow.parse(Object? json) {
    if (json == null) return const OverlayShow();
    final fields = bodyFields(json, 'show', optional: const {'frame', 'selector', 'about', 'states', 'hint'});
    String? text(String key) {
      final value = fields[key];
      if (value == null || value is String) return value as String?;
      throw SlateError.badRequest('show.$key: should be a string');
    }

    SlateFrame? frame;
    if (fields['frame'] case final Object at) {
      final box = bodyFields(at, 'show.frame', required: const {'x', 'y', 'width', 'height'});
      double number(String key) {
        final value = box[key];
        if (value is num && value.isFinite) return value.toDouble();
        throw SlateError.badRequest('show.frame.$key: should be a number');
      }

      frame = SlateFrame(number('x'), number('y'), number('width'), number('height'));
    }
    return OverlayShow(
      frame: frame,
      selector: text('selector'),
      about: text('about'),
      states: text('states'),
      hint: text('hint'),
    );
  }

  final SlateFrame? frame;
  final String? selector;
  final String? about;
  final String? states;
  final String? hint;
}

/// What `slate pick` and `slate record` draw over the app, and the touches
/// they read back, as docs/protocol.md#overlay says. slate names the nodes
/// and writes the lines; the app only shows what it's told and says what
/// the fingers did, with the tree as it was when they did it.
class SlateOverlay {
  SlateOverlay(this.driver);

  final SlateDriver driver;

  /// `off`, `pick` or `record`.
  String get mode => _mode;
  String _mode = 'off';
  OverlayShow _show = const OverlayShow();

  /// In pick: touches go to the app instead of picking.
  bool _using = false;

  /// In record: the next touch adds a check instead of reaching the app.
  bool _checking = false;

  final List<Map<String, Object?>> _events = [];
  final ValueNotifier<int> _changes = ValueNotifier(0);
  final GlobalKey _cardKey = GlobalKey();
  OverlayEntry? _entry;
  OverlayState? _overlay;
  Timer? _textTimer;
  Timer? _leaseTimer;
  final Stopwatch _sinceRead = Stopwatch();

  /// Pointers that went down on the card, whose touches are the overlay's.
  final Set<int> _onCard = {};

  /// Pointers that went down to add a check, with where and the tree then.
  final Map<int, Map<String, Object?>> _checks = {};

  /// The focused text field's node and text, last time a recording looked.
  ({int ref, String value})? _text;

  /// `GET /overlay`: the events since the last read, oldest first.
  Map<String, Object?> read() {
    _sinceRead.reset();
    final events = List.of(_events);
    _events.clear();
    return {'mode': _mode, 'events': events};
  }

  /// `POST /overlay`: turns the overlay on in a mode, or off, and sets what
  /// it shows.
  Map<String, Object?> set(Object? body) {
    final fields = bodyFields(body, 'overlay', optional: const {'mode', 'show'});
    final mode = fields['mode'];
    if (mode != null && (mode is! String || !const {'pick', 'record', 'off'}.contains(mode))) {
      throw const SlateError.badRequest('mode: should be pick, record or off');
    }
    if (fields.containsKey('show')) _show = OverlayShow.parse(fields['show']);
    if (mode is String && mode != _mode) _turn(mode);
    _redraw();
    return {'mode': _mode};
  }

  void _turn(String mode) {
    if (mode == 'off') {
      _off();
      return;
    }
    if (_mode == 'off') {
      final overlay = _findOverlay();
      if (overlay == null) {
        throw const SlateError(
          422,
          'no_overlay',
          'the app has no Overlay to draw in; show it under a WidgetsApp, MaterialApp or CupertinoApp',
        );
      }
      _overlay = overlay;
      _insert();
      GestureBinding.instance.pointerRouter.addGlobalRoute(_route);
      _leaseTimer = Timer.periodic(const Duration(seconds: 1), (_) {
        if (_sinceRead.elapsed > overlayLease) _turn('off');
      });
      _sinceRead
        ..reset()
        ..start();
      SchedulerBinding.instance.addPostFrameCallback(_keepOnTop);
    }
    _mode = mode;
    _using = false;
    _checking = false;
    _events.clear();
    _onCard.clear();
    _checks.clear();
    _text = null;
    _textTimer?.cancel();
    _textTimer = mode == 'record' ? Timer.periodic(_textLook, (_) => _watchText()) : null;
  }

  void _off() {
    _mode = 'off';
    _show = const OverlayShow();
    GestureBinding.instance.pointerRouter.removeGlobalRoute(_route);
    _textTimer?.cancel();
    _leaseTimer?.cancel();
    _textTimer = _leaseTimer = null;
    _sinceRead.stop();
    _drop();
    _overlay = null;
    _events.clear();
  }

  void _insert() {
    final entry = OverlayEntry(
      builder: (context) => ValueListenableBuilder(valueListenable: _changes, builder: _build),
    );
    _overlay!.insert(entry);
    _entry = entry;
  }

  void _drop() {
    final entry = _entry;
    _entry = null;
    if (entry == null) return;
    entry.remove();
    SchedulerBinding.instance.addPostFrameCallback((_) => entry.dispose());
  }

  void _redraw() => _changes.value++;

  /// The app's first Overlay, the one its root Navigator puts routes in.
  static OverlayState? _findOverlay() {
    OverlayState? found;
    void visit(Element element) {
      if (found != null) return;
      if (element is StatefulElement && element.state is OverlayState) {
        found = element.state as OverlayState;
        return;
      }
      element.visitChildren(visit);
    }

    WidgetsBinding.instance.rootElement?.visitChildren(visit);
    return found;
  }

  /// A route the app pushes goes above the overlay; after each frame the
  /// overlay checks its card is still on top, and goes back on top if not.
  void _keepOnTop(Duration _) {
    if (_mode == 'off') return;
    if (!_cardOnTop()) {
      _drop();
      _insert();
    }
    SchedulerBinding.instance.addPostFrameCallback(_keepOnTop);
  }

  RenderBox? get _cardBox {
    final box = _cardKey.currentContext?.findRenderObject();
    return box is RenderBox && box.attached && box.hasSize ? box : null;
  }

  bool _cardOnTop() {
    final box = _cardBox;
    if (box == null) return true;
    final result = HitTestResult();
    GestureBinding.instance.hitTestInView(result, box.localToGlobal(box.size.center(Offset.zero)), driver.view.viewId);
    for (final entry in result.path) {
      final target = entry.target;
      if (target is! RenderObject) continue;
      for (RenderObject? at = target; at != null; at = at.parent) {
        if (identical(at, box)) return true;
      }
      return false;
    }
    return false;
  }

  bool _overCard(Offset at) {
    final box = _cardBox;
    return box != null && (box.localToGlobal(Offset.zero) & box.size).contains(at);
  }

  /// Every pointer event, after the widgets under it had it and before the
  /// next frame, so the tree is still the one the finger touched.
  void _route(PointerEvent event) {
    if (event is PointerHoverEvent || event is PointerAddedEvent || event is PointerRemovedEvent) return;
    final pointer = event.pointer;
    final done = event is PointerUpEvent || event is PointerCancelEvent;
    if (event is PointerDownEvent) {
      if (_overCard(event.position)) {
        _onCard.add(pointer);
        return;
      }
      _watchText();
      if (_checking) {
        _checks[pointer] = {..._where(event), ..._tree()};
        return;
      }
      _add({'kind': 'down', ..._where(event), 'app': _passes, ..._tree()});
      return;
    }
    if (_onCard.contains(pointer)) {
      if (done) _onCard.remove(pointer);
      return;
    }
    if (_checks.containsKey(pointer)) {
      final check = _checks[pointer]!;
      if (!done) return;
      _checks.remove(pointer);
      if (event is PointerUpEvent) {
        _add({'kind': 'check', ...check});
        _checking = false;
        _redraw();
      }
      return;
    }
    switch (event) {
      case PointerMoveEvent():
        _add({'kind': 'move', ..._where(event)});
      case PointerUpEvent():
        _add({'kind': 'up', ..._where(event), 'app': _passes, ..._tree()});
      case PointerCancelEvent():
        _add({'kind': 'cancel', 'pointer': pointer});
      default:
    }
  }

  /// Whether touches reach the app now.
  bool get _passes => _mode == 'record' ? !_checking : _using;

  Map<String, Object?> _where(PointerEvent event) => {
    'pointer': event.pointer,
    'x': event.position.dx,
    'y': event.position.dy,
    'ms': event.timeStamp.inMilliseconds,
  };

  Map<String, Object?> _tree() => {'nodes': driver.now()?.toJson()['nodes'] ?? const []};

  void _add(Map<String, Object?> event) {
    _events.add(event);
    if (_events.length > maxEvents) _events.removeAt(0);
  }

  /// In a recording, says when the focused text field's text changed since
  /// the last look: typing, which comes from the keyboard rather than a
  /// touch on the app.
  void _watchText() {
    if (_mode != 'record') return;
    final tree = driver.now();
    final field = tree?.focused;
    if (tree == null || field == null || !field.textField || field.obscured) {
      _text = null;
      return;
    }
    final value = field.value ?? '';
    final last = _text;
    _text = (ref: field.ref, value: value);
    if (last == null || last.ref != field.ref || last.value == value) return;
    _add({'kind': 'text', 'ref': field.ref, 'before': last.value, 'value': value, ...tree.toJson()});
  }

  void _toggle() {
    if (_mode == 'pick') _using = !_using;
    if (_mode == 'record') _checking = !_checking;
    _redraw();
  }

  void _done() => _add({'kind': 'done'});

  Widget _build(BuildContext context, int _, Widget? _) {
    final view = driver.view;
    final size = MediaQuery.maybeSizeOf(context) ?? view.physicalSize / view.devicePixelRatio;
    final padding = MediaQuery.maybePaddingOf(context) ?? EdgeInsets.zero;
    // Over the keyboard when it shows, so Check and Done stay in reach.
    final keyboard = MediaQuery.maybeViewInsetsOf(context)?.bottom ?? 0;
    final frame = _show.frame;
    // The card keeps out of the way of the node: at the bottom, or at the
    // top when the node is in the lower half.
    final top = frame != null && frame.y + frame.height / 2 > size.height / 2;
    final absorbs = !_passes;
    return Directionality(
      textDirection: TextDirection.ltr,
      child: DefaultTextStyle(
        style: const TextStyle(color: Color(0xFFFFFFFF), fontSize: 13, decoration: TextDecoration.none),
        child: Semantics(
          identifier: overlayId,
          container: true,
          explicitChildNodes: true,
          child: Stack(
            children: [
              Positioned.fill(
                child: absorbs
                    ? const Listener(behavior: HitTestBehavior.opaque, child: SizedBox.expand())
                    : const IgnorePointer(child: SizedBox.expand()),
              ),
              if (frame != null && !frame.isEmpty)
                Positioned(
                  left: frame.x,
                  top: frame.y,
                  width: frame.width,
                  height: frame.height,
                  child: IgnorePointer(
                    child: Semantics(
                      identifier: 'slate-pick-outline',
                      container: true,
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          color: _accent.withValues(alpha: 0.12),
                          border: Border.all(color: _accent, width: 2),
                        ),
                      ),
                    ),
                  ),
                ),
              Positioned(
                left: 8,
                right: 8,
                top: top ? padding.top + 8 : null,
                bottom: top ? null : (keyboard > padding.bottom ? keyboard : padding.bottom) + 8,
                child: _cardView(),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _cardView() {
    final show = _show;
    final toggle = _mode == 'pick'
        ? _button('slate-pick-use', 'Use app', _toggle, on: _using)
        : _button('slate-pick-check', 'Check', _toggle, on: _checking);
    return Listener(
      // A touch on the card is the overlay's, never the app's.
      behavior: HitTestBehavior.opaque,
      child: Container(
        key: _cardKey,
        padding: const EdgeInsets.all(10),
        decoration: BoxDecoration(color: _card, borderRadius: BorderRadius.circular(10)),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (show.selector case final selector?)
              _line(
                'slate-pick-selector',
                selector,
                const TextStyle(fontSize: 15, fontWeight: FontWeight.w600, fontFamily: 'Menlo'),
              ),
            if (show.about case final about?) _line('slate-pick-about', about, null),
            if (show.states case final states? when states.isNotEmpty)
              _line('slate-pick-states', states, const TextStyle(color: _dim)),
            Row(
              children: [
                Expanded(child: _line('slate-pick-hint', show.hint ?? '', const TextStyle(color: _dim, fontSize: 12))),
                const SizedBox(width: 8),
                toggle,
                const SizedBox(width: 8),
                _button('slate-pick-done', 'Done', _done),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Widget _line(String id, String text, TextStyle? style) => Padding(
    padding: const EdgeInsets.only(bottom: 4),
    child: Semantics(
      identifier: id,
      container: true,
      child: Text(text, style: style, maxLines: 3, overflow: TextOverflow.ellipsis),
    ),
  );

  Widget _button(String id, String label, VoidCallback onTap, {bool? on}) => Semantics(
    identifier: id,
    container: true,
    button: true,
    toggled: on,
    child: GestureDetector(
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
        decoration: BoxDecoration(
          color: on ?? false ? _accent : const Color(0xFF3A3B40),
          borderRadius: BorderRadius.circular(8),
        ),
        child: Text(label, style: const TextStyle(fontWeight: FontWeight.w600)),
      ),
    ),
  );

  void dispose() {
    if (_mode != 'off') _off();
    _changes.dispose();
  }
}
