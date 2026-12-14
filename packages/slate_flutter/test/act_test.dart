import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/src/errors.dart';

import 'helpers.dart';

/// Matches the [SlateError] that [caught] returns.
Matcher isSlate(int status, String code, [Object? message]) => isA<SlateError>()
    .having((e) => e.status, 'status', status)
    .having((e) => e.code, 'code', code)
    .having((e) => e.message, 'message', message ?? anything);

/// What [call] threw. A driver call draws frames with the tester, so it has
/// to finish before the next guarded tester call, `expectLater` among them.
Future<Object?> caught(Future<Object?> call) async {
  try {
    await call;
  } catch (error) {
    return error;
  }
  return null;
}

void main() {
  testWidgets('press taps the node and answers with it as it is after', (tester) async {
    var count = 0;
    final driver = await drive(
      tester,
      StatefulBuilder(
        builder: (context, setState) => Semantics(
          identifier: 'add',
          child: ElevatedButton(onPressed: () => setState(() => count++), child: Text('Add $count')),
        ),
      ),
    );
    final answer = await driver.act({'press': 'add'});
    expect(count, 1);
    expect((answer['node']! as Map)['label'], 'Add 1');
    expect(answer['node'], isNot(contains('children')));
    driver.dispose();
  });

  testWidgets('long_press runs onLongPress', (tester) async {
    var held = 0;
    final driver = await drive(
      tester,
      Semantics(
        identifier: 'hold',
        child: OutlinedButton(onPressed: () {}, onLongPress: () => held++, child: const Text('Hold')),
      ),
    );
    await driver.act({'long_press': 'hold'});
    expect(held, 1);
    driver.dispose();
  });

  testWidgets('long_press takes the node and hold time slate sends from a steps file', (tester) async {
    var held = 0;
    final driver = await drive(
      tester,
      Semantics(
        identifier: 'hold',
        child: OutlinedButton(onPressed: () {}, onLongPress: () => held++, child: const Text('Hold')),
      ),
    );
    final answer = await driver.act({
      'long_press': {'node': 'hold', 'duration': 800},
    });
    expect(held, 1);
    expect((answer['node']! as Map)['id'], 'hold');
    await driver.act({
      'long_press': {
        'node': {'role': 'button', 'label': 'Hold'},
      },
    });
    expect(held, 2);
    driver.dispose();
  });

  testWidgets('focus, set_text and type fill a text field', (tester) async {
    final controller = TextEditingController();
    final driver = await drive(
      tester,
      Semantics(
        identifier: 'name',
        child: TextField(controller: controller),
      ),
    );
    expect(await caught(driver.act({'type': 'x'})), isSlate(422, 'failed'));

    final focused = await driver.act({'focus': 'name'});
    expect((focused['node']! as Map)['focused'], isTrue);

    await driver.act({
      'set_text': {'node': 'name', 'text': 'Ada'},
    });
    expect(controller.text, 'Ada');

    expect(await driver.act({'type': ' Lovelace'}), isEmpty);
    expect(controller.text, 'Ada Lovelace');
    driver.dispose();
  });

  testWidgets('scroll moves a list by a page, named the way slate names it', (tester) async {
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
    final list = await node(driver, 'list');
    expect(list.actions, contains('scroll_down'));
    expect(list.actions, isNot(contains('scroll_up')));

    await driver.act({
      'scroll': {'node': 'list', 'direction': 'down'},
    });
    await tester.pumpAndSettle();
    expect(controller.offset, greaterThan(0));

    await driver.act({
      'scroll': {'node': 'list', 'direction': 'up'},
    });
    await tester.pumpAndSettle();
    expect(controller.offset, 0);
    driver.dispose();
  });

  testWidgets('increase moves a slider', (tester) async {
    var value = 0.5;
    final driver = await drive(
      tester,
      StatefulBuilder(
        builder: (context, setState) => Semantics(
          identifier: 'volume',
          child: Slider(value: value, onChanged: (v) => setState(() => value = v)),
        ),
      ),
    );
    await driver.act({'increase': 'volume'});
    expect(value, greaterThan(0.5));
    driver.dispose();
  });

  testWidgets('a disabled node, a node without the action and a node out of view are refused', (tester) async {
    final driver = await drive(
      tester,
      ListView(
        children: [
          Semantics(
            identifier: 'off',
            child: const ElevatedButton(onPressed: null, child: Text('Off')),
          ),
          Semantics(identifier: 'note', child: const Text('Just text')),
          const SizedBox(height: 560),
          Semantics(
            identifier: 'far',
            child: ElevatedButton(onPressed: () {}, child: const Text('Far')),
          ),
        ],
      ),
    );
    expect(
      await caught(driver.act({'press': 'off'})),
      isSlate(422, 'disabled', 'Button "Off" (id "off") at 0,0 is disabled'),
    );
    expect(
      await caught(driver.act({'press': 'note'})),
      isSlate(422, 'no_action', startsWith('Label "Just text" (id "note") at 0,48 can\'t press')),
    );
    // A list builds the rows just past its edge but hides them, so an id
    // skips them, as a selector does; a ref reaches them.
    final far = (await driver.read()).all.firstWhere((entry) => entry.$1.id == 'far');
    expect(far.$2, isTrue);
    expect(
      await caught(driver.act({'press': 'far'})),
      isSlate(
        404,
        'no_node',
        'no node is "far"; hidden, and so skipped: ${far.$1.describe()}; scroll to it or send its ref',
      ),
    );
    expect(
      await caught(
        driver.act({
          'press': {'ref': far.$1.ref},
        }),
      ),
      isSlate(422, 'out_of_view', '${far.$1.describe()} is out of the window\'s view; scroll to it first'),
    );
    driver.dispose();
  });

  testWidgets('bad act bodies get 400, forms this server lacks get 501', (tester) async {
    final driver = await drive(tester, const SizedBox());
    expect(await caught(driver.act({'press': 'a', 'focus': 'b'})), isSlate(400, 'bad_request'));
    expect(await caught(driver.act('press')), isSlate(400, 'bad_request'));
    expect(await caught(driver.act({'jump': 'a'})), isSlate(400, 'bad_request', 'unknown act "jump"'));
    expect(await caught(driver.act({'until': 'a'})), isSlate(400, 'bad_request', contains('POST /wait')));
    expect(
      await caught(
        driver.act({
          'set_text': {'node': 'a'},
        }),
      ),
      isSlate(400, 'bad_request', 'set_text: missing "text"'),
    );
    expect(
      await caught(
        driver.act({
          'scroll': {'node': 'a', 'direction': 'sideways'},
        }),
      ),
      isSlate(400, 'bad_request'),
    );
    expect(
      await caught(
        driver.act({
          'scroll': {
            'at': [1, 2],
            'by': [0, 10],
          },
        }),
      ),
      isSlate(501, 'unsupported'),
    );
    expect(
      await caught(
        driver.act({
          'long_press': {'node': 'a', 'duration': 0},
        }),
      ),
      isSlate(400, 'bad_request', 'long_press.duration: should be milliseconds, 1 or more'),
    );
    expect(
      await caught(
        driver.act({
          'long_press': {'node': 'a', 'for': 9},
        }),
      ),
      isSlate(400, 'bad_request', 'long_press: unknown field "for"'),
    );
    expect(
      await caught(
        driver.act({
          'long_press': {'x': 1, 'y': 2, 'duration': 800},
        }),
      ),
      isSlate(501, 'unsupported'),
    );
    expect(await caught(driver.act({'key': 'cmd+a'})), isSlate(501, 'unsupported'));
    expect(await caught(driver.act({'press': 'nothing'})), isSlate(404, 'no_node'));
    driver.dispose();
  });
}
