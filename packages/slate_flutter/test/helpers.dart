import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/src/driver.dart';
import 'package:slate_flutter/src/tree.dart';

/// Shows [child] in a Material app and returns a driver that draws frames
/// with the tester. Dispose the driver before the test ends.
Future<SlateDriver> drive(WidgetTester tester, Widget child) async {
  final driver = SlateDriver(frame: () => tester.pump(), pause: (duration) => tester.pump(duration))..start();
  await tester.pumpWidget(MaterialApp(home: Scaffold(body: child)));
  return driver;
}

/// The node with [id], from a fresh read.
Future<SlateNode> node(SlateDriver driver, String id) async {
  final tree = await driver.read();
  return tree.all.firstWhere((entry) => entry.$1.id == id).$1;
}
