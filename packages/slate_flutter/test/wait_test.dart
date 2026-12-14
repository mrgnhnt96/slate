import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/src/errors.dart';

import 'act_test.dart' show caught, isSlate;
import 'helpers.dart';

void main() {
  testWidgets('wait answers with the node once it shows', (tester) async {
    final show = ValueNotifier(false);
    final driver = await drive(
      tester,
      ValueListenableBuilder(
        valueListenable: show,
        builder: (context, on, _) => on ? Semantics(identifier: 'done', child: const Text('Done')) : const SizedBox(),
      ),
    );
    Future<void>.delayed(Duration.zero, () => show.value = true);
    final answer = await driver.wait({'node': 'done'});
    expect((answer['node']! as Map)['label'], 'Done');
    driver.dispose();
  });

  testWidgets('wait with gone answers once no node matches', (tester) async {
    final show = ValueNotifier(true);
    final driver = await drive(
      tester,
      ValueListenableBuilder(
        valueListenable: show,
        builder: (context, on, _) =>
            on ? Semantics(identifier: 'spinner', child: const Text('Loading')) : const SizedBox(),
      ),
    );
    Future<void>.delayed(Duration.zero, () => show.value = false);
    expect(
      await driver.wait({
        'node': {'id': 'spinner'},
        'gone': true,
      }),
      isEmpty,
    );
    driver.dispose();
  });

  testWidgets('wait for changed answers with the new rev', (tester) async {
    final label = ValueNotifier('One');
    final driver = await drive(
      tester,
      ValueListenableBuilder(valueListenable: label, builder: (context, text, _) => Text(text)),
    );
    final rev = (await driver.tree())['rev']! as int;
    Future<void>.delayed(Duration.zero, () => label.value = 'Two');
    expect(await driver.wait({'changed': rev}), {'rev': rev + 1});
    driver.dispose();
  });

  testWidgets('a wait that runs out answers 408 and says what it waited for', (tester) async {
    final driver = await drive(tester, Semantics(identifier: 'here', child: const Text('Here')));
    expect(
      await caught(driver.wait({'node': 'missing', 'timeout': 0})),
      isSlate(408, 'timeout', 'no node is "missing" after 0 ms'),
    );
    expect(
      await caught(driver.wait({'node': 'here', 'gone': true, 'timeout': 0})),
      isSlate(408, 'timeout', '1 still is "here" after 0 ms'),
    );
    expect(await caught(driver.wait({'node': 'here', 'changed': 1})), isSlate(400, 'bad_request'));
    expect(await caught(driver.wait({'node': 'here', 'later': 1})), isSlate(400, 'bad_request'));
    expect(await caught(driver.wait({'node': 'here', 'timeout': -1})), isSlate(400, 'bad_request'));
    driver.dispose();
  });

  testWidgets('shot is a PNG of the whole view in device pixels', (tester) async {
    final driver = await drive(tester, const ColoredBox(color: Color(0xFF2040FF)));
    final (png, scale) = (await tester.runAsync(driver.shot))!;
    expect(scale, tester.view.devicePixelRatio);
    expect(png.sublist(0, 8), [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    final width = png.buffer.asByteData().getUint32(16);
    final height = png.buffer.asByteData().getUint32(20);
    expect(width, tester.view.physicalSize.width);
    expect(height, tester.view.physicalSize.height);
    driver.dispose();
  });

  test('SlateError is the protocol\'s error body', () {
    expect(const SlateError(409, 'stale', 'gone').toJson(), {
      'error': {'code': 'stale', 'message': 'gone'},
    });
  });
}
