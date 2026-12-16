import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/slate_flutter.dart';

import 'act_test.dart' show caught, isSlate;
import 'helpers.dart';

/// What `GET /idle` says is busy, by kind.
List<String> kinds(Map<String, Object?> answer) => [
  for (final busy in answer['busy']! as List) (busy as Map)['kind'] as String,
];

void main() {
  testWidgets('a still app is idle', (tester) async {
    final driver = await drive(tester, const Text('Inbox'));
    await tester.pump();
    expect(driver.idle(), {'idle': true, 'busy': <Object?>[]});
    expect(await driver.wait({'idle': true}), isEmpty);
    driver.dispose();
  });

  testWidgets('a change not yet drawn is a frame waiting, and a wait for idle draws it', (tester) async {
    final label = ValueNotifier('One');
    final driver = await drive(
      tester,
      ValueListenableBuilder(valueListenable: label, builder: (context, text, _) => Text(text)),
    );
    label.value = 'Two';
    expect(driver.idle(), {
      'idle': false,
      'busy': [
        {'kind': 'frame', 'message': 'a frame is waiting to be drawn'},
      ],
    });
    expect(await driver.wait({'idle': true}), isEmpty);
    expect(find.text('Two'), findsOneWidget);
    driver.dispose();
  });

  testWidgets('a wait for idle waits out an animation that ends', (tester) async {
    final shown = ValueNotifier(false);
    final driver = await drive(
      tester,
      ValueListenableBuilder(
        valueListenable: shown,
        builder: (context, on, _) =>
            AnimatedOpacity(opacity: on ? 1 : 0, duration: const Duration(milliseconds: 300), child: const Text('Hi')),
      ),
    );
    shown.value = true;
    await tester.pump();
    expect(kinds(driver.idle()), ['animation']);
    expect(await driver.wait({'idle': true, 'timeout': 2000}), isEmpty);
    expect(
      tester
          .widget<FadeTransition>(find.ancestor(of: find.text('Hi'), matching: find.byType(FadeTransition)).first)
          .opacity
          .value,
      1,
    );
    driver.dispose();
  });

  testWidgets('a wait for idle that runs out names what is still busy', (tester) async {
    final driver = await drive(tester, const CircularProgressIndicator());
    final loading = SlateLoading('the inbox');
    try {
      expect(driver.idle(), {
        'idle': false,
        'busy': [
          {'kind': 'animation', 'message': 'an animation is running'},
          {'kind': 'loading', 'message': 'the app is loading the inbox'},
        ],
      });
      expect(
        await caught(driver.wait({'idle': true, 'timeout': 200})),
        isSlate(408, 'timeout', 'still busy after 200 ms: an animation is running; the app is loading the inbox'),
      );
    } finally {
      loading.done();
    }
    driver.dispose();
  });

  testWidgets('the app is loading while a SlateLoading lasts', (tester) async {
    final driver = await drive(tester, const Text('Inbox'));
    await tester.pump();
    final fetch = Completer<String>();
    final fetched = SlateLoading.during('the avatars', fetch.future);
    final loading = SlateLoading('the inbox');
    expect(kinds(driver.idle()), ['loading', 'loading']);
    expect((driver.idle()['busy']! as List).first, {'kind': 'loading', 'message': 'the app is loading the avatars'});

    fetch.complete('done');
    expect(await fetched, 'done');
    expect(kinds(driver.idle()), ['loading']);
    loading
      ..done()
      ..done();
    expect(driver.idle()['idle'], isTrue);
    driver.dispose();
  });

  testWidgets('an act answers once the animation it starts is over', (tester) async {
    final controller = ScrollController();
    final driver = await drive(
      tester,
      Semantics(
        identifier: 'list',
        child: ListView.builder(
          controller: controller,
          itemCount: 100,
          itemBuilder: (context, index) => SizedBox(height: 50, child: Text('Row $index')),
        ),
      ),
    );
    await driver.act({
      'scroll': {'node': 'list', 'direction': 'down'},
    });
    expect(driver.idle(), {'idle': true, 'busy': <Object?>[]});
    final page = controller.offset;
    expect(page, greaterThan(0));
    await tester.pumpAndSettle();
    expect(controller.offset, page, reason: 'the scroll had ended when the act answered');
    driver.dispose();
  });

  testWidgets('a focused field is idle, though an iOS cursor fades with a ticker', (tester) async {
    final driver = await drive(
      tester,
      Semantics(identifier: 'name', child: const TextField(cursorOpacityAnimates: true)),
    );
    await driver.act({'focus': 'name'});
    // Past the gap between two fades, where a blinking cursor's ticker rests.
    await tester.pump(const Duration(milliseconds: 100));
    expect(driver.idle(), {'idle': true, 'busy': <Object?>[]});
    driver.dispose();
    expect(EditableText.debugDeterministicCursor, isFalse, reason: 'the driver puts it back');
  });

  testWidgets('an act still answers when the app never settles', (tester) async {
    var count = 0;
    final driver = await drive(
      tester,
      StatefulBuilder(
        builder: (context, setState) => Column(
          children: [
            Semantics(
              identifier: 'add',
              child: ElevatedButton(onPressed: () => setState(() => count++), child: Text('Add $count')),
            ),
            if (count > 0) const CircularProgressIndicator(),
          ],
        ),
      ),
    );
    final answer = await driver.act({'press': 'add'});
    expect((answer['node']! as Map)['label'], 'Add 1');
    expect(kinds(driver.idle()), ['animation']);
    driver.dispose();
  });

  testWidgets('a wait for idle takes idle alone, as true or false', (tester) async {
    final driver = await drive(tester, Semantics(identifier: 'here', child: const Text('Here')));
    expect(await caught(driver.wait({'idle': 'yes'})), isSlate(400, 'bad_request', 'idle: should be true or false'));
    expect(
      await caught(driver.wait({'idle': true, 'node': 'here'})),
      isSlate(400, 'bad_request', 'wait: send one of node, changed or idle'),
    );
    expect(await caught(driver.wait({'idle': false})), isSlate(400, 'bad_request'));
    expect(
      await caught(driver.act({'idle': <String, Object?>{}})),
      isSlate(400, 'bad_request', 'idle isn\'t an act: send it to POST /wait'),
    );
    driver.dispose();
  });
}
