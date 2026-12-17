import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/src/driver.dart';
import 'package:slate_flutter/src/errors.dart';
import 'package:slate_flutter/src/overlay.dart';

import 'helpers.dart';

/// A button that counts its taps, and a name field.
class _Counter extends StatefulWidget {
  const _Counter();

  @override
  State<_Counter> createState() => _CounterState();
}

class _CounterState extends State<_Counter> {
  int count = 0;

  @override
  Widget build(BuildContext context) => Column(
    children: [
      const SizedBox(height: 120),
      Semantics(
        identifier: 'add',
        child: ElevatedButton(onPressed: () => setState(() => count++), child: Text('Add $count')),
      ),
      Semantics(
        identifier: 'name',
        child: const SizedBox(width: 200, child: TextField()),
      ),
      Semantics(
        identifier: 'details',
        child: Builder(
          builder: (context) => TextButton(
            onPressed: () => Navigator.of(context).push(
              PageRouteBuilder<void>(
                pageBuilder: (_, _, _) => const Scaffold(body: Center(child: Text('Details page'))),
              ),
            ),
            child: const Text('Details'),
          ),
        ),
      ),
    ],
  );
}

Future<(SlateDriver, SlateOverlay)> _open(WidgetTester tester, String mode) async {
  final driver = await drive(tester, const _Counter());
  await tester.pump();
  final overlay = SlateOverlay(driver)
    ..set({
      'mode': mode,
      'show': {'hint': 'Touch a control'},
    });
  await tester.pump();
  return (driver, overlay);
}

Future<void> _close(WidgetTester tester, SlateDriver driver, SlateOverlay overlay) async {
  overlay.set({'mode': 'off'});
  await tester.pump();
  overlay.dispose();
  driver.dispose();
}

List<Map<String, Object?>> _events(SlateOverlay overlay) =>
    (overlay.read()['events']! as List).cast<Map<String, Object?>>();

/// The label of the node with [id] in an event's tree.
String? _labelIn(Map<String, Object?> event, String id) {
  String? walk(List<Object?> nodes) {
    for (final node in nodes.cast<Map<String, Object?>>()) {
      if (node['id'] == id) return node['label'] as String?;
      final inside = walk((node['children'] as List?) ?? const []);
      if (inside != null) return inside;
    }
    return null;
  }

  return walk(event['nodes']! as List);
}

void main() {
  testWidgets('pick shows what slate sends and keeps touches from the app', (tester) async {
    final (driver, overlay) = await _open(tester, 'pick');
    overlay.set({
      'show': {
        'frame': {'x': 10, 'y': 120, 'width': 100, 'height': 40},
        'selector': '#add',
        'about': 'Button "Add 0"',
        'states': 'enabled',
        'hint': 'Lift to copy',
      },
    });
    await tester.pump();
    final tree = await driver.read();
    final ids = {for (final (node, _) in tree.all) node.id: node.label};
    expect(ids['slate-pick-overlay'], isNull);
    expect(ids.containsKey('slate-pick-overlay'), isTrue);
    expect(ids['slate-pick-selector'], '#add');
    expect(ids['slate-pick-about'], 'Button "Add 0"');
    expect(ids['slate-pick-hint'], 'Lift to copy');
    expect(ids.containsKey('slate-pick-outline'), isTrue);

    await tester.tap(find.text('Add 0'), warnIfMissed: false);
    await tester.pump();
    expect(find.text('Add 0'), findsOneWidget, reason: 'pick keeps the touch from the app');
    final events = _events(overlay);
    expect(events.map((e) => e['kind']), ['down', 'up']);
    expect(events.first['app'], isFalse);
    expect(_labelIn(events.first, 'add'), 'Add 0');
    await _close(tester, driver, overlay);
  });

  testWidgets('pick with Use app on lets touches through', (tester) async {
    final (driver, overlay) = await _open(tester, 'pick');
    await tester.tap(find.text('Use app'));
    await tester.pump();
    expect(_events(overlay), isEmpty, reason: 'a touch on the card is the overlay\'s');
    await tester.tap(find.text('Add 0'));
    await tester.pump();
    expect(find.text('Add 1'), findsOneWidget);
    expect(_events(overlay).map((e) => e['app']), [true, true]);
    await _close(tester, driver, overlay);
  });

  testWidgets('record passes touches on, with the tree from before the app answered', (tester) async {
    final (driver, overlay) = await _open(tester, 'record');
    final gesture = await tester.startGesture(tester.getCenter(find.text('Add 0')));
    await gesture.moveBy(const Offset(1, 0));
    await gesture.up();
    await tester.pump();
    expect(find.text('Add 1'), findsOneWidget);
    final events = _events(overlay);
    expect(events.map((e) => e['kind']), ['down', 'move', 'up']);
    expect(events.last['app'], isTrue);
    expect(_labelIn(events.last, 'add'), 'Add 0');
    expect(events.first['ms'], isA<int>());
    expect(_events(overlay), isEmpty, reason: 'a read takes the events');
    await _close(tester, driver, overlay);
  });

  testWidgets('Check makes the next touch a check that misses the app', (tester) async {
    final (driver, overlay) = await _open(tester, 'record');
    await tester.tap(find.text('Check'));
    await tester.pump();
    final check = (await driver.read()).all.firstWhere((entry) => entry.$1.id == 'slate-pick-check').$1;
    expect(check.checked, isTrue);
    await tester.tap(find.text('Add 0'), warnIfMissed: false);
    await tester.pump();
    expect(find.text('Add 0'), findsOneWidget);
    final events = _events(overlay);
    expect(events.map((e) => e['kind']), ['check']);
    expect(_labelIn(events.single, 'add'), 'Add 0');
    // One touch only: the next goes to the app.
    await tester.tap(find.text('Add 0'));
    await tester.pump();
    expect(find.text('Add 1'), findsOneWidget);
    await _close(tester, driver, overlay);
  });

  testWidgets('typing into the focused field comes as text', (tester) async {
    final (driver, overlay) = await _open(tester, 'record');
    await tester.tap(find.byType(TextField));
    await tester.pump(const Duration(milliseconds: 150));
    await tester.enterText(find.byType(TextField), 'Ada');
    await tester.pump(const Duration(milliseconds: 150));
    await tester.enterText(find.byType(TextField), 'Ad');
    // A look comes before the frame a pump draws, so each change shows a
    // pump later.
    await tester.pump(const Duration(milliseconds: 150));
    await tester.pump(const Duration(milliseconds: 150));
    final texts = _events(overlay).where((e) => e['kind'] == 'text').toList();
    expect(texts.map((e) => (e['before'], e['value'])), [('', 'Ada'), ('Ada', 'Ad')]);
    expect(texts.first['ref'], isA<int>());
    await _close(tester, driver, overlay);
  });

  testWidgets('Done says so, and off takes the overlay down', (tester) async {
    final (driver, overlay) = await _open(tester, 'record');
    await tester.tap(find.text('Done'));
    await tester.pump();
    expect(_events(overlay).map((e) => e['kind']), ['done']);
    overlay.set({'mode': 'off'});
    await tester.pump();
    expect(find.text('Done'), findsNothing);
    await tester.tap(find.text('Add 0'));
    await tester.pump();
    expect(overlay.read(), {'mode': 'off', 'events': <Object?>[]});
    overlay.dispose();
    driver.dispose();
  });

  testWidgets('a route the app pushes stays under the overlay', (tester) async {
    final (driver, overlay) = await _open(tester, 'record');
    await tester.tap(find.text('Details'));
    await tester.pumpAndSettle();
    expect(find.text('Details page'), findsOneWidget);
    await tester.pump();
    await tester.tap(find.text('Done'));
    await tester.pump();
    expect(_events(overlay).last['kind'], 'done');
    await _close(tester, driver, overlay);
  });

  testWidgets('a bad body is a bad request', (tester) async {
    final (driver, overlay) = await _open(tester, 'pick');
    for (final body in [
      {'mode': 'draw'},
      {
        'show': {
          'frame': {'x': 1},
        },
      },
      {
        'show': {'selector': 3},
      },
      {'colour': 'red'},
      'pick',
    ]) {
      expect(
        () => overlay.set(body),
        throwsA(isA<SlateError>().having((e) => e.status, 'status', 400)),
        reason: '$body',
      );
    }
    await _close(tester, driver, overlay);
  });

  testWidgets('with no Overlay in the app it says so', (tester) async {
    final driver = SlateDriver(frame: () => tester.pump(), pause: (duration) => tester.pump(duration))..start();
    await tester.pumpWidget(const Directionality(textDirection: TextDirection.ltr, child: Text('bare')));
    final overlay = SlateOverlay(driver);
    expect(() => overlay.set({'mode': 'pick'}), throwsA(isA<SlateError>().having((e) => e.code, 'code', 'no_overlay')));
    expect(overlay.mode, 'off');
    overlay.dispose();
    driver.dispose();
  });
}
