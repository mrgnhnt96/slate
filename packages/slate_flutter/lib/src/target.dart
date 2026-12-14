import 'dart:convert';

import 'errors.dart';
import 'tree.dart';

/// The node an action or a wait is about: `"send"`,
/// `{"role": "button", "label": "Send"}` or `{"ref": 41}`.
sealed class Target {
  const Target();

  /// Reads a target from a request body's [field].
  factory Target.parse(Object? json, String field) {
    switch (json) {
      case String id when id.isEmpty:
        throw SlateError.badRequest('$field: the node\'s id is empty');
      case String id:
        return IdTarget(id);
      case Map<String, Object?> map when map.containsKey('select'):
        throw SlateError.badRequest(
          '$field: the server doesn\'t read selectors; read GET /tree, pick the node and send its ref',
        );
      case Map<String, Object?> map when map.containsKey('ref'):
        _onlyFields(map, const {'ref'}, field);
        final ref = map['ref'];
        if (ref is! int) throw SlateError.badRequest('$field.ref: should be a whole number');
        return RefTarget(ref);
      case Map<String, Object?> map:
        _onlyFields(map, const {'id', 'role', 'label'}, field);
        String? text(String key) {
          final value = map[key];
          if (value == null || value is String) return value as String?;
          throw SlateError.badRequest('$field.$key: should be a string');
        }

        final target = MatchTarget(id: text('id'), role: text('role'), label: text('label'));
        if (target.id == null && target.role == null && target.label == null) {
          throw SlateError.badRequest('$field: say which node: an id, a role or a label');
        }
        return target;
      default:
        throw SlateError.badRequest('$field: should be a node\'s id, {"role", "label", "id"} or {"ref"}');
    }
  }

  /// How the target reads in messages: `"send"`, `button "Send"`.
  String describe();

  /// Whether it names [node], hidden or not.
  bool picks(SlateNode node);

  /// The nodes it picks. Nodes that are hidden, or inside a hidden node,
  /// match an id, role or label only as a selector would: not at all.
  List<SlateNode> matches(SlateTree tree) => [
    for (final (node, hidden) in tree.all)
      if (!hidden && picks(node)) node,
  ];

  /// The one node it picks; none or several is an error.
  SlateNode find(SlateTree tree) {
    final found = matches(tree);
    return switch (found) {
      [final node] => node,
      [] => throw notFound(tree),
      _ => throw SlateError(
        409,
        'ambiguous',
        '${found.length} nodes are ${describe()}: ${found.map((node) => node.describe()).join(', ')}; '
            'add a role, label or id, or send a ref',
      ),
    };
  }

  /// The error when no node matches. A list keeps the rows just outside
  /// it built and hidden, so it names any hidden nodes that would match.
  SlateError notFound(SlateTree tree) {
    final hidden = [
      for (final (node, hidden) in tree.all)
        if (hidden && picks(node)) node.describe(),
    ];
    final also = hidden.isEmpty ? '' : '; hidden, and so skipped: ${hidden.join(', ')}; scroll to it or send its ref';
    return SlateError(404, 'no_node', 'no node is ${describe()}$also');
  }
}

class IdTarget extends Target {
  const IdTarget(this.id);

  final String id;

  @override
  String describe() => jsonEncode(id);

  @override
  bool picks(SlateNode node) => node.id == id;
}

class MatchTarget extends Target {
  const MatchTarget({this.id, this.role, this.label});

  final String? id;
  final String? role;
  final String? label;

  @override
  String describe() => [?role, if (label != null) jsonEncode(label), if (id != null) 'id ${jsonEncode(id)}'].join(' ');

  @override
  bool picks(SlateNode node) =>
      (id == null || node.id == id) &&
      (label == null || node.label == label) &&
      (role == null || sameRole(role!, node.role));
}

class RefTarget extends Target {
  const RefTarget(this.ref);

  final int ref;

  @override
  String describe() => 'ref $ref';

  @override
  bool picks(SlateNode node) => node.ref == ref;

  /// A ref names its node hidden or not.
  @override
  List<SlateNode> matches(SlateTree tree) => [?tree.byRef(ref)];

  /// A ref whose node has gone can't be vouched for, so the client reads
  /// the tree and picks again.
  @override
  SlateError notFound(SlateTree tree) =>
      SlateError(409, 'stale', 'node $ref is no longer in the tree; read the tree and pick again');
}

/// Whether two roles are the same once `AX`, case, spaces and dashes are set
/// aside, as `tree.rs` compares them.
bool sameRole(String wanted, String role) {
  String bare(String role) {
    final text = role.startsWith('AX') ? role.substring(2) : role;
    return text.replaceAll(RegExp(r'[^A-Za-z0-9]'), '').toLowerCase();
  }

  return bare(wanted) == bare(role);
}

void _onlyFields(Map<String, Object?> map, Set<String> known, String field) {
  for (final key in map.keys) {
    if (!known.contains(key)) throw SlateError.badRequest('$field: unknown field "$key"');
  }
}
