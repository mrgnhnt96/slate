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

  testWidgets('set_value and clear, a steps file\'s set and clear, replace a field\'s text', (tester) async {
    final controller = TextEditingController(text: 'Bob');
    final driver = await drive(
      tester,
      Semantics(
        identifier: 'name',
        child: TextField(controller: controller),
      ),
    );
    await driver.act({
      'set_value': {'node': 'name', 'value': 'Ada'},
    });
    expect(controller.text, 'Ada');
    await driver.act({'clear': 'name'});
    expect(controller.text, isEmpty);
    expect(
      await caught(
        driver.act({
          'set_value': {'node': 'name', 'value': 4},
        }),
      ),
      isSlate(501, 'unsupported'),
    );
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

  group('press_at, move_to and release', () {
    /// A chip to drag and a bin that says when the chip is over it and
    /// when it has been dropped in it.
    Widget bin({required void Function() dropped}) => Column(
      children: [
        Semantics(
          identifier: 'chip',
          child: const Draggable<String>(
            data: 'chip',
            feedback: SizedBox(width: 60, height: 30),
            child: SizedBox(width: 60, height: 30, child: Text('Chip')),
          ),
        ),
        const SizedBox(height: 100),
        DragTarget<String>(
          onAcceptWithDetails: (_) => dropped(),
          builder: (context, over, _) => Semantics(
            identifier: 'bin',
            container: true,
            child: SizedBox(width: 200, height: 80, child: Text(over.isEmpty ? 'Bin' : 'Bin: chip over it')),
          ),
        ),
      ],
    );

    testWidgets('drag in stages, so the app can be read mid-drag', (tester) async {
      var dropped = 0;
      final driver = await drive(tester, bin(dropped: () => dropped++));
      expect(
        await driver.act({
          'press_at': {'node': 'chip'},
        }),
        isEmpty,
      );
      await driver.act({
        'move_to': {'node': 'bin', 'at': 25, 'moves': 5, 'duration': 100},
      });
      expect((await node(driver, 'bin')).label, 'Bin: chip over it');
      expect(dropped, 0);
      await driver.act({'release': <String, Object?>{}});
      expect(dropped, 1);
      expect((await node(driver, 'bin')).label, 'Bin');
      driver.dispose();
    });

    testWidgets('take a point in the view and a point in a node', (tester) async {
      var dropped = 0;
      final driver = await drive(tester, bin(dropped: () => dropped++));
      final chip = (await node(driver, 'chip')).frame;
      final (x, y) = chip.center;
      await driver.act({
        'press_at': {'x': x, 'y': y},
      });
      await driver.act({
        'move_to': {
          'node': 'bin',
          'at': {'x': 10, 'y': 90},
        },
      });
      await driver.act({'release': <String, Object?>{}});
      expect(dropped, 1);
      driver.dispose();
    });

    testWidgets('turn down a press while one is held and a move or release with none', (tester) async {
      final driver = await drive(tester, bin(dropped: () {}));
      expect(
        await caught(
          driver.act({
            'move_to': {'node': 'bin'},
          }),
        ),
        isSlate(422, 'failed', 'nothing is held down to move; press_at a place first'),
      );
      expect(
        await caught(driver.act({'release': <String, Object?>{}})),
        isSlate(422, 'failed', 'nothing is held down to release; press_at a place first'),
      );
      await driver.act({
        'press_at': {'node': 'chip'},
      });
      expect(
        await caught(
          driver.act({
            'press_at': {'node': 'bin'},
          }),
        ),
        isSlate(422, 'failed', 'the button is held down from a press; release it first'),
      );
      await driver.act({'release': <String, Object?>{}});
      driver.dispose();
    });

    testWidgets('check their bodies', (tester) async {
      final driver = await drive(tester, bin(dropped: () {}));
      for (final body in [
        {'press_at': <String, Object?>{}},
        {
          'press_at': {'x': 1},
        },
        {
          'press_at': {'x': 1, 'y': 2, 'node': 'chip'},
        },
        {
          'press_at': {'node': 'chip', 'at': 120},
        },
        {
          'press_at': {'node': 'chip', 'button': 'right'},
        },
        {
          'move_to': {'node': 'bin', 'moves': 0},
        },
        {
          'move_to': {'node': 'bin', 'duration': -1},
        },
        {
          'release': {'node': 'bin'},
        },
        {'release': 'now'},
      ]) {
        expect(await caught(driver.act(body)), isSlate(400, 'bad_request'), reason: '$body');
      }
      expect(
        await caught(
          driver.act({
            'press_at': {'node': 'chip', 'modifiers': 'alt'},
          }),
        ),
        isSlate(501, 'unsupported'),
      );
      expect(
        await caught(
          driver.act({
            'press_at': {'node': 'nothing'},
          }),
        ),
        isSlate(404, 'no_node'),
      );
      driver.dispose();
    });
  });
}
