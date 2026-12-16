import 'dart:convert';
import 'dart:ui' show CheckedState, Rect, SemanticsAction, SemanticsValidationResult, Tristate;

import 'package:flutter/rendering.dart';

/// A rectangle in logical pixels from the top left of the app's view.
class SlateFrame {
  const SlateFrame(this.x, this.y, this.width, this.height);

  factory SlateFrame.fromRect(Rect rect) => SlateFrame(rect.left, rect.top, rect.width, rect.height);

  final double x;
  final double y;
  final double width;
  final double height;

  (double, double) get center => (x + width / 2, y + height / 2);

  bool get isEmpty => width <= 0 || height <= 0;

  bool contains((double, double) point) {
    final (px, py) = point;
    return px >= x && py >= y && px < x + width && py < y + height;
  }

  /// Where it overlaps [other], empty where they don't.
  SlateFrame intersect(SlateFrame other) {
    final left = x > other.x ? x : other.x;
    final top = y > other.y ? y : other.y;
    final right = (x + width) < (other.x + other.width) ? x + width : other.x + other.width;
    final bottom = (y + height) < (other.y + other.height) ? y + height : other.y + other.height;
    return SlateFrame(left, top, right - left > 0 ? right - left : 0, bottom - top > 0 ? bottom - top : 0);
  }

  Map<String, Object?> toJson() => {'x': x, 'y': y, 'width': width, 'height': height};
}

/// The node actions a [SlateNode] can list, each with the Flutter action it
/// comes from, in the order docs/protocol.md lists them. Flutter names the
/// way the finger moves, so `scroll_down` is Flutter's `scrollUp`.
const Map<String, SemanticsAction> nodeActions = {
  'press': SemanticsAction.tap,
  'long_press': SemanticsAction.longPress,
  'focus': SemanticsAction.focus,
  'set_text': SemanticsAction.setText,
  'scroll_up': SemanticsAction.scrollDown,
  'scroll_down': SemanticsAction.scrollUp,
  'scroll_left': SemanticsAction.scrollRight,
  'scroll_right': SemanticsAction.scrollLeft,
  'show': SemanticsAction.showOnScreen,
  'increase': SemanticsAction.increase,
  'decrease': SemanticsAction.decrease,
};

/// One node of the app's semantics tree, in the shape docs/protocol.md
/// gives a node. Absent fields mean "no" or "none".
class SlateNode {
  SlateNode({
    required this.ref,
    required this.role,
    required this.frame,
    required this.enabled,
    required this.focused,
    this.id,
    this.label,
    this.value,
    this.hint,
    this.checked,
    this.selected,
    this.expanded,
    this.invalid,
    this.hidden = false,
    this.actions = const [],
    this.children = const [],
    this.textField = false,
    this.obscured = false,
  });

  /// Reads [node] and everything under it. [parent] takes the parent's
  /// coordinates to the view's physical pixels, and [pixelRatio] those to
  /// logical pixels.
  factory SlateNode.read(SemanticsNode node, Matrix4 parent, double pixelRatio) {
    final transform = node.transform == null ? parent : parent.multiplied(node.transform!);
    final physical = MatrixUtils.transformRect(transform, node.rect);
    final data = node.getSemanticsData();
    final flags = data.flagsCollection;
    // A node that merges what's under it speaks for all of it, as a screen
    // reader reads it, so its children aren't nodes of their own.
    // Children go in the order a screen reader reads them; each keeps its
    // place in the order they're painted (Flutter's inverse hit-test
    // order), which [SlateTree.markCovered] needs.
    final List<SlateNode> children;
    if (node.mergeAllDescendantsIntoThisNode) {
      children = const [];
    } else {
      final painted = {
        for (final (index, child) in node.debugListChildrenInOrder(DebugSemanticsDumpOrder.inverseHitTest).indexed)
          child.id: index,
      };
      children = [
        for (final child in node.debugListChildrenInOrder(DebugSemanticsDumpOrder.traversalOrder))
          SlateNode.read(child, transform, pixelRatio)..paintOrder = painted[child.id] ?? 0,
      ];
    }
    final label = data.label.isNotEmpty ? data.label : data.tooltip;
    final read = SlateNode(
      ref: node.id,
      role: roleOf(data, hasChildren: children.isNotEmpty),
      id: _text(data.identifier),
      label: _text(label),
      value: flags.isObscured ? null : _text(data.value),
      hint: _text(data.hint),
      checked: flags.isToggled != Tristate.none ? flags.isToggled == Tristate.isTrue : _checked(flags.isChecked),
      selected: flags.isSelected.toBoolOrNull(),
      expanded: flags.isExpanded.toBoolOrNull(),
      invalid: switch (data.validationResult) {
        SemanticsValidationResult.none => null,
        SemanticsValidationResult.valid => false,
        SemanticsValidationResult.invalid => true,
      },
      hidden: flags.isHidden,
      frame: SlateFrame.fromRect(
        Rect.fromLTRB(
          physical.left / pixelRatio,
          physical.top / pixelRatio,
          physical.right / pixelRatio,
          physical.bottom / pixelRatio,
        ),
      ),
      enabled: flags.isEnabled != Tristate.isFalse,
      focused: flags.isFocused == Tristate.isTrue,
      actions: [
        for (final MapEntry(key: name, value: action) in nodeActions.entries)
          if (data.hasAction(action)) name,
      ],
      children: children,
      textField: flags.isTextField,
      obscured: flags.isObscured,
    );
    // `Semantics(identifier: 'add', child: ElevatedButton(...))`, the usual
    // way to give a widget an id, makes a bare node holding only the id,
    // with the button under it, maybe under more bare nodes. The id is the
    // button's, so the button takes it and the bare nodes go, and
    // `press "add"` presses it.
    // A list hides the rows it builds past its edge; the button is hidden
    // if anything it took the place of was.
    if (read.id != null && read._bare) {
      var hidden = read.hidden;
      for (var below = _only(children); below != null && below.id == null; below = _only(below.children)) {
        hidden = hidden || below.hidden;
        if (!below._bare) return below._withId(read.id!, hidden: hidden);
      }
    }
    return read;
  }

  /// Says nothing but its id and whether it's hidden: no role, text, state
  /// or action.
  bool get _bare =>
      role == 'GenericContainer' &&
      label == null &&
      value == null &&
      hint == null &&
      checked == null &&
      selected == null &&
      expanded == null &&
      invalid == null &&
      enabled &&
      !focused &&
      actions.isEmpty;

  bool get _empty => _bare && id == null && children.isEmpty;

  /// Whether a tap can land on the node itself, not only on what's in it:
  /// anything but a container with no text or action.
  bool get _takesHits => role != 'GenericContainer' || label != null || actions.isNotEmpty;

  /// The one node in [nodes] that isn't empty. Empty leaves, such as a
  /// slider's overlay, don't count.
  static SlateNode? _only(List<SlateNode> nodes) {
    final said = nodes.where((node) => !node._empty).toList();
    return said.length == 1 ? said.single : null;
  }

  SlateNode _withId(String id, {required bool hidden}) => SlateNode(
    ref: ref,
    role: role,
    frame: frame,
    enabled: enabled,
    focused: focused,
    id: id,
    label: label,
    value: value,
    hint: hint,
    checked: checked,
    selected: selected,
    expanded: expanded,
    invalid: invalid,
    hidden: hidden,
    actions: actions,
    children: children,
    textField: textField,
    obscured: obscured,
  );

  /// `SemanticsNode.id`, valid for as long as the node lives.
  final int ref;
  final String role;
  final String? id;
  final String? label;
  final String? value;
  final String? hint;
  final bool? checked;
  final bool? selected;
  final bool? expanded;

  /// Whether a field's value fails its validation:
  /// `Semantics(validationResult:)`. Flutter has no busy or current flag, so
  /// a Flutter node never has those.
  final bool? invalid;
  final bool hidden;

  /// Its middle is out of view. Set by [SlateTree.markClipped].
  bool clipped = false;

  /// Something painted over it takes its middle. Set by
  /// [SlateTree.markCovered].
  bool covered = false;

  /// Its place among its siblings in the order they're painted, the first
  /// at the bottom. Siblings with the same place are painted in the order
  /// [children] has them.
  int paintOrder = 0;
  final SlateFrame frame;
  final bool enabled;
  final bool focused;
  final List<String> actions;
  final List<SlateNode> children;

  /// Whether it's a text field, and one whose text is hidden: what `type`
  /// needs to know, which a node's JSON doesn't say.
  final bool textField;
  final bool obscured;

  bool can(String action) => actions.contains(action);

  /// How the node reads in messages: `Button "Send" (id "send") at 10,20`,
  /// as `tree.rs` writes it.
  String describe() {
    final text = StringBuffer(role);
    if (label != null) text.write(' ${jsonEncode(label)}');
    if (id != null) text.write(' (id ${jsonEncode(id)})');
    text.write(' at ${_number(frame.x)},${_number(frame.y)}');
    return text.toString();
  }

  Map<String, Object?> toJson({bool children = true}) => {
    'ref': ref,
    'role': role,
    'id': ?id,
    'label': ?label,
    'value': ?value,
    'hint': ?hint,
    'checked': ?checked,
    'selected': ?selected,
    'expanded': ?expanded,
    'invalid': ?invalid,
    if (hidden) 'hidden': true,
    if (clipped) 'clipped': true,
    if (covered) 'covered': true,
    'frame': frame.toJson(),
    'enabled': enabled,
    'focused': focused,
    if (actions.isNotEmpty) 'actions': actions,
    if (children && this.children.isNotEmpty) 'children': [for (final child in this.children) child.toJson()],
  };
}

/// The app's view's semantics tree, as `GET /tree` serves it.
class SlateTree {
  SlateTree(this.nodes) {
    markClipped();
    markCovered();
  }

  /// Reads the tree under [root], the view's root semantics node, whose
  /// coordinates are the view's physical pixels.
  factory SlateTree.read(SemanticsNode? root, double pixelRatio) =>
      SlateTree([if (root != null) SlateNode.read(root, Matrix4.identity(), pixelRatio)]);

  final List<SlateNode> nodes;

  /// Every node, parents before their children, each with whether it's
  /// hidden or inside a hidden node.
  Iterable<(SlateNode, bool)> get all sync* {
    Iterable<(SlateNode, bool)> walk(List<SlateNode> nodes, bool hidden) sync* {
      for (final node in nodes) {
        final inside = hidden || node.hidden;
        yield (node, inside);
        yield* walk(node.children, inside);
      }
    }

    yield* walk(nodes, false);
  }

  SlateNode? byRef(int ref) {
    for (final (node, _) in all) {
      if (node.ref == ref) return node;
    }
    return null;
  }

  /// The node with the keyboard focus, if any.
  SlateNode? get focused {
    for (final (node, _) in all) {
      if (node.focused) return node;
    }
    return null;
  }

  /// Marks each node whose middle is out of view: outside the top node (the
  /// view), or outside a scroll area or list of rows it's in, scrolled out
  /// of it. Other nodes don't clip what's in them. The same rule as
  /// `tree.rs`.
  void markClipped() {
    void walk(List<SlateNode> nodes, SlateFrame? view) {
      for (final node in nodes) {
        node.clipped = view != null && !view.contains(node.frame.center);
        walk(node.children, _innerView(node, view));
      }
    }

    walk(nodes, null);
  }

  /// Marks each node whose middle something painted over it takes: a node
  /// painted later, and not inside it, whose frame holds that point and
  /// which isn't hidden or scrolled out of view there. That's the node a
  /// tap there would hit. A plain container (no role, text or action)
  /// takes no point itself, only what's in it does, so a layer that fills
  /// the view covers only where it has something. The same rule as
  /// `tree.rs`, which gets the tree already in painting order.
  void markCovered() {
    final painted = <_Painted>[];
    void list(List<SlateNode> nodes, SlateFrame? view, bool hidden) {
      final order = nodes.indexed.toList()
        ..sort((a, b) {
          final byPaint = a.$2.paintOrder.compareTo(b.$2.paintOrder);
          return byPaint != 0 ? byPaint : a.$1.compareTo(b.$1);
        });
      for (final (_, node) in order) {
        final inside = hidden || node.hidden;
        final at = painted.length;
        painted.add(_Painted(node, view, drawn: !inside && node._takesHits));
        list(node.children, _innerView(node, view), inside);
        painted[at].end = painted.length;
      }
    }

    list(nodes, null, false);
    for (final below in painted) {
      final middle = below.node.frame.center;
      below.node.covered = painted
          .skip(below.end)
          .any(
            (over) =>
                over.drawn && over.node.frame.contains(middle) && (over.view == null || over.view!.contains(middle)),
          );
    }
  }

  /// Whether a press there would land outside the view, or in a part of a
  /// scroll area that's scrolled away.
  bool outOfView(SlateNode node) =>
      node.clipped || (nodes.isNotEmpty && !nodes.first.frame.contains(node.frame.center));

  Map<String, Object?> toJson() => {
    'nodes': [for (final node in nodes) node.toJson()],
  };
}

/// A node in painting order: the area it shows in, whether a tap can land
/// on it, and where in the list the nodes inside it end.
class _Painted {
  _Painted(this.node, this.view, {required this.drawn});

  final SlateNode node;
  final SlateFrame? view;
  final bool drawn;
  int end = 0;
}

/// The area what's inside [node] shows in, given the area [node] shows in:
/// the top node (the view) starts it, and a scroll area cuts it to its own
/// frame.
SlateFrame? _innerView(SlateNode node, SlateFrame? view) {
  if (view == null && !node.frame.isEmpty) return node.frame;
  if (view != null && (_scrolls(node) || _holdsRows(node)) && !node.frame.isEmpty) return view.intersect(node.frame);
  return view;
}

bool _scrolls(SlateNode node) => node.role == 'ScrollView' || node.actions.any((action) => action.startsWith('scroll'));

/// Whether the node is a list, table, grid or tree, which shows its rows
/// only inside its own frame, scrolling or not. The same rule as `tree.rs`.
bool _holdsRows(SlateNode node) => const {'List', 'ListBox', 'Table', 'Grid', 'Tree', 'TreeGrid'}.contains(node.role);

/// The node's `role`, from the first row of docs/protocol.md's Flutter roles
/// table that fits.
String roleOf(SemanticsData data, {required bool hasChildren}) {
  final named = _roles[data.role.name];
  if (named != null) return named;
  final flags = data.flagsCollection;
  if (flags.isTextField) return flags.isMultiline ? 'MultilineTextInput' : 'TextInput';
  if (flags.isButton) return 'Button';
  if (flags.isLink) return 'Link';
  if (flags.isToggled != Tristate.none) return 'Switch';
  if (flags.isChecked != CheckedState.none) {
    return flags.isInMutuallyExclusiveGroup ? 'RadioButton' : 'CheckBox';
  }
  if (flags.isSlider) return 'Slider';
  if (flags.isHeader) return 'Heading';
  if (flags.isImage) return 'Image';
  if (flags.hasImplicitScrolling) return 'ScrollView';
  if (data.label.isNotEmpty && !hasChildren) return 'Label';
  return 'GenericContainer';
}

/// Each `SemanticsRole`'s AccessKit name, by the role's name so that
/// Flutter versions without some of the roles still build. `none`, and the
/// roles AccessKit has no name for, fall through to the flags.
const Map<String, String> _roles = {
  'tab': 'Tab',
  'tabBar': 'TabList',
  'tabPanel': 'TabPanel',
  'dialog': 'Dialog',
  'alertDialog': 'AlertDialog',
  'table': 'Table',
  'cell': 'Cell',
  'row': 'Row',
  'columnHeader': 'ColumnHeader',
  'spinButton': 'SpinButton',
  'comboBox': 'ComboBox',
  'menuBar': 'MenuBar',
  'menu': 'Menu',
  'menuItem': 'MenuItem',
  'menuItemCheckbox': 'MenuItemCheckBox',
  'menuItemRadio': 'MenuItemRadio',
  'list': 'List',
  'listItem': 'ListItem',
  'form': 'Form',
  'tooltip': 'Tooltip',
  'loadingSpinner': 'ProgressIndicator',
  'progressBar': 'ProgressIndicator',
  'radioGroup': 'RadioGroup',
  'status': 'Status',
  'alert': 'Alert',
  'complementary': 'Complementary',
  'contentInfo': 'ContentInfo',
  'main': 'Main',
  'navigation': 'Navigation',
  'region': 'Region',
  'slider': 'Slider',
};

String? _text(String text) => text.isEmpty ? null : text;

bool? _checked(CheckedState state) => switch (state) {
  CheckedState.isTrue => true,
  CheckedState.isFalse => false,
  CheckedState.none || CheckedState.mixed => null,
};

/// A coordinate as Rust writes an `f32`: `10` for 10.0, `10.5` for 10.5.
String _number(double value) => value == value.roundToDouble() ? value.toInt().toString() : value.toString();
