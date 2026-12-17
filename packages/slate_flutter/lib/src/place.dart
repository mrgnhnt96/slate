import 'dart:math' as math;
import 'dart:ui' show Offset;

import 'driver.dart' show bodyFields;
import 'errors.dart';
import 'target.dart';
import 'tree.dart';

/// Where a pointer act lands: a point in the view, or a node and maybe
/// where in it. Read from a body as slate sends it: `{"x": 10, "y": 20}`
/// or `{"node": …, "at": …}`, beside the act's own options.
sealed class Place {
  const Place();

  /// The place in an act's [value], and the [options] beside it.
  static (Place, Map<String, Object?>) read(Object? value, String form, Set<String> options) {
    if (value is! Map<String, Object?>) {
      throw SlateError.badRequest('$form: should be an object with x and y, or a node');
    }
    final given = {
      for (final key in options)
        if (value.containsKey(key)) key: value[key],
    };
    final rest = {...value}..removeWhere((key, _) => options.contains(key));
    final point = rest.containsKey('x') || rest.containsKey('y');
    if (point && rest.containsKey('node')) {
      throw SlateError.badRequest('$form: a node or a point (x and y), not both');
    }
    if (point) {
      final fields = bodyFields(rest, form, required: const {'x', 'y'});
      final (x, y) = (fields['x'], fields['y']);
      if (x is! num || y is! num || !x.isFinite || !y.isFinite) {
        throw SlateError.badRequest('$form: x and y should be numbers');
      }
      return (PointPlace(Offset(x.toDouble(), y.toDouble())), given);
    }
    if (rest.containsKey('node')) {
      final fields = bodyFields(rest, form, required: const {'node'}, optional: const {'at'});
      final at = fields['at'] == null ? null : At.parse(fields['at'], '$form.at');
      return (NodePlace(Target.parse(fields['node'], '$form.node'), at), given);
    }
    throw SlateError.badRequest('$form: needs x and y, or a node');
  }

  /// Where it is in [tree] now, in the view's logical pixels.
  Offset locate(SlateTree tree);
}

/// A point in the view, in logical pixels.
class PointPlace extends Place {
  const PointPlace(this.at);

  final Offset at;

  @override
  Offset locate(SlateTree tree) => at;
}

/// A node, at its middle or at [at] in it.
class NodePlace extends Place {
  const NodePlace(this.target, [this.at]);

  final Target target;
  final At? at;

  @override
  Offset locate(SlateTree tree) {
    final node = target.find(tree);
    if (tree.outOfView(node)) {
      throw SlateError(422, 'out_of_view', '${node.describe()} is out of the window\'s view; scroll to it first');
    }
    final (x, y) = at?.point(node.frame) ?? node.frame.center;
    return Offset(x, y);
  }
}

/// A point in a node in percent of its frame: `{"x": 25, "y": 50}` from
/// its top left (either one left out is 50), or one number, how far along
/// its longer side: from the left of a wide node, from the bottom of a tall
/// one. As slate reads it.
class At {
  const At.along(double this.along) : x = null, y = null;
  const At.point(double this.x, double this.y) : along = null;

  final double? along;
  final double? x;
  final double? y;

  factory At.parse(Object? value, String field) {
    double percent(Object? value, String name) {
      if (value == null) return 50;
      if (value is! num || value < 0 || value > 100) {
        throw SlateError.badRequest('$field$name: should be a percent, 0 to 100');
      }
      return value.toDouble();
    }

    return switch (value) {
      num along => At.along(percent(along, '')),
      Map<String, Object?> point => () {
        bodyFields(point, field, optional: const {'x', 'y'});
        return At.point(percent(point['x'], '.x'), percent(point['y'], '.y'));
      }(),
      _ => throw SlateError.badRequest('$field: should be a percent or {"x", "y"} in percents'),
    };
  }

  /// The point it means in [frame], kept inside the frame so 100% still
  /// lands on the node.
  (double, double) point(SlateFrame frame) {
    final (px, py) = switch (along) {
      final along? when frame.width >= frame.height => (along, 50.0),
      final along? => (50.0, 100 - along),
      null => (x!, y!),
    };
    double inside(double start, double length, double percent) =>
        start + math.max(0, math.min(length * percent / 100, length - 0.5));

    return (inside(frame.x, frame.width, px), inside(frame.y, frame.height, py));
  }
}
