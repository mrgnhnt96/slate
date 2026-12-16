import 'dart:ui' show SemanticsRole, SemanticsValidationResult;

import 'package:flutter/semantics.dart' show OrdinalSortKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/src/driver.dart';
import 'package:slate_flutter/src/target.dart';
import 'package:slate_flutter/src/tree.dart';

import 'helpers.dart';

void main() {
  testWidgets('a node has its ref, id, role, label and frame in logical pixels', (tester) async {
    final driver = await drive(
      tester,
      Stack(
        children: [
          Positioned(
            left: 10,
            top: 20,
            width: 100,
            height: 40,
            child: Semantics(identifier: 'send', button: true, label: 'Send', onTap: () {}, child: const SizedBox()),
          ),
        ],
      ),
    );
    expect(tester.view.devicePixelRatio, isNot(1.0));

    final send = await node(driver, 'send');
    final semantics = tester.getSemantics(find.bySemanticsIdentifier('send'));
    expect(send.toJson(), {
      'ref': semantics.id,
      'role': 'Button',
      'id': 'send',
      'label': 'Send',
      'frame': {'x': 10.0, 'y': 20.0, 'width': 100.0, 'height': 40.0},
      'enabled': true,
      'focused': false,
      'actions': ['press'],
    });
    expect(send.describe(), 'Button "Send" (id "send") at 10,20');

    final tree = await driver.tree();
    expect(tree['window'], {
      'x': 0.0,
      'y': 0.0,
      'width': 800.0,
      'height': 600.0,
      'scale': tester.view.devicePixelRatio,
    });
    driver.dispose();

    // A view lower on the screen says where, in points.
    final scale = tester.view.devicePixelRatio;
    final placed = SlateDriver(frame: () => tester.pump(), origin: () async => Offset(0, 24 * scale))..start();
    expect((await placed.tree())['window'], containsPair('y', 24.0));
    placed.dispose();
    final broken = SlateDriver(frame: () => tester.pump(), origin: () async => throw StateError('no view'))..start();
    expect((await broken.tree())['window'], containsPair('x', 0.0));
    broken.dispose();
    final root = (tree['nodes'] as List).single as Map;
    expect(root['frame'], {'x': 0.0, 'y': 0.0, 'width': 800.0, 'height': 600.0});
    driver.dispose();
  });

  testWidgets('Material widgets get the roles, values and states the protocol names', (tester) async {
    final driver = await drive(
      tester,
      ListView(
        children: [
          Semantics(identifier: 'title', header: true, child: const Text('Settings')),
          Semantics(
            identifier: 'add',
            child: ElevatedButton(onPressed: () {}, child: const Text('Add')),
          ),
          Semantics(
            identifier: 'off',
            child: const ElevatedButton(onPressed: null, child: Text('Off')),
          ),
          Semantics(
            identifier: 'name',
            child: TextField(controller: TextEditingController(text: 'Ada')),
          ),
          Semantics(identifier: 'notes', child: const TextField(maxLines: 3)),
          Semantics(
            identifier: 'secret',
            child: TextField(obscureText: true, controller: TextEditingController(text: 'hunter2')),
          ),
          Semantics(
            identifier: 'dark',
            child: Switch(value: true, onChanged: (_) {}),
          ),
          Semantics(
            identifier: 'agree',
            child: Checkbox(value: false, onChanged: (_) {}),
          ),
          RadioGroup<int>(
            groupValue: 1,
            onChanged: (_) {},
            child: Semantics(identifier: 'small', child: const Radio<int>(value: 1)),
          ),
          Semantics(
            identifier: 'volume',
            child: Slider(value: 0.5, onChanged: (_) {}),
          ),
          Semantics(
            identifier: 'items',
            role: SemanticsRole.list,
            child: const Column(children: [Text('One')]),
          ),
          Semantics(identifier: 'note', child: const Text('Just text')),
        ],
      ),
    );

    Future<Map<String, Object?>> json(String id) async => (await node(driver, id)).toJson();

    expect((await json('title'))['role'], 'Heading');
    expect(await json('add'), containsPair('role', 'Button'));
    expect(await json('add'), containsPair('label', 'Add'));
    expect(await json('add'), containsPair('actions', containsAll(['press', 'focus'])));
    expect(await json('off'), allOf(containsPair('role', 'Button'), containsPair('enabled', false)));
    expect(await json('name'), allOf(containsPair('role', 'TextInput'), containsPair('value', 'Ada')));
    expect((await json('name'))['actions'], contains('focus'));
    expect((await json('notes'))['role'], 'MultilineTextInput');
    expect(await json('secret'), isNot(contains('value')));
    expect(await json('dark'), allOf(containsPair('role', 'Switch'), containsPair('checked', true)));
    expect(await json('agree'), allOf(containsPair('role', 'CheckBox'), containsPair('checked', false)));
    expect((await json('small'))['role'], 'RadioButton');
    expect(await json('volume'), allOf(containsPair('role', 'Slider'), containsPair('value', '50%')));
    expect((await json('volume'))['actions'], containsAll(['increase', 'decrease']));
    expect((await json('items'))['role'], 'List');
    expect(await json('note'), allOf(containsPair('role', 'Label'), containsPair('label', 'Just text')));
    driver.dispose();
  });

  testWidgets('a node gives the states its semantics set, and leaves out the rest', (tester) async {
    final driver = await drive(
      tester,
      Column(
        children: [
          Semantics(identifier: 'inbox', selected: true, child: const Text('Inbox')),
          Semantics(identifier: 'sent', selected: false, child: const Text('Sent')),
          Semantics(identifier: 'more', expanded: false, child: const Text('More')),
          Semantics(
            identifier: 'email',
            validationResult: SemanticsValidationResult.invalid,
            child: const Text('Email'),
          ),
          Semantics(identifier: 'name', validationResult: SemanticsValidationResult.valid, child: const Text('Name')),
          Semantics(identifier: 'note', child: const Text('Just text')),
        ],
      ),
    );

    Future<Map<String, Object?>> json(String id) async => (await node(driver, id)).toJson();

    expect(await json('inbox'), containsPair('selected', true));
    expect(await json('sent'), containsPair('selected', false));
    expect(await json('more'), containsPair('expanded', false));
    expect(await json('email'), containsPair('invalid', true));
    expect(await json('name'), containsPair('invalid', false));
    final note = await json('note');
    for (final state in ['selected', 'checked', 'expanded', 'busy', 'invalid', 'current']) {
      expect(note, isNot(contains(state)), reason: state);
    }
    expect(note, allOf(containsPair('enabled', true), containsPair('focused', false)));
    driver.dispose();
  });

  testWidgets('a merged node speaks for its children, and has none', (tester) async {
    final driver = await drive(
      tester,
      Semantics(
        identifier: 'tile',
        child: const ListTile(title: Text('Inbox'), subtitle: Text('3 new')),
      ),
    );
    final tile = await node(driver, 'tile');
    expect(tile.label, 'Inbox\n3 new');
    expect(tile.children, isEmpty);
    driver.dispose();
  });

  testWidgets('rows scrolled out of a list are clipped, rows in view are not', (tester) async {
    final driver = await drive(
      tester,
      ListView.builder(
        itemCount: 100,
        itemBuilder: (context, index) => Semantics(
          identifier: 'row-$index',
          child: SizedBox(height: 50, child: Text('Row $index')),
        ),
      ),
    );
    final tree = await driver.read();
    final rows = {
      for (final (node, _) in tree.all)
        if (node.id != null) node.id!: node,
    };
    expect(rows['row-0']!.clipped, isFalse);
    expect(rows['row-0']!.frame.y, 0);
    final below = rows.values.where((row) => row.frame.y >= 600).toList();
    expect(below, isNotEmpty);
    expect(below.every((row) => row.clipped), isTrue);
    expect(tree.outOfView(below.first), isTrue);
    driver.dispose();
  });

  test('a list clips a row outside it, with no scroll role or action', () {
    SlateNode node(String role, String id, SlateFrame frame, [List<SlateNode> children = const []]) => SlateNode(
      ref: id.hashCode,
      role: role,
      id: id,
      frame: frame,
      enabled: true,
      focused: false,
      children: children,
    );
    final card = node('Label', 'card', const SlateFrame(400, 0, 200, 56));
    final above = node('ListItem', 'row-1', const SlateFrame(400, 10, 300, 34));
    final shown = node('ListItem', 'row-5', const SlateFrame(400, 100, 300, 34));
    final list = node('List', 'rows', const SlateFrame(400, 80, 300, 200), [above, shown]);
    SlateTree([
      node('Window', 'window', const SlateFrame(0, 0, 800, 500), [card, list]),
    ]);
    expect(above.clipped, isTrue);
    expect(shown.clipped, isFalse);
    expect(card.covered, isFalse);
  });

  testWidgets('a node painted over another\'s middle covers it, whatever order they read in', (tester) async {
    Widget box(String id, double left, double top, double width, double height, {double? sort}) => Positioned(
      left: left,
      top: top,
      width: width,
      height: height,
      child: Semantics(
        sortKey: sort == null ? null : OrdinalSortKey(sort),
        identifier: id,
        container: true,
        button: true,
        label: id,
        onTap: () {},
        child: const SizedBox.expand(),
      ),
    );
    final driver = await drive(
      tester,
      Stack(
        children: [
          box('under', 10, 10, 100, 40, sort: 2),
          // Painted after `under` and over its middle, but read before it.
          box('sheet', 0, 0, 200, 40, sort: 1),
          box('free', 300, 10, 100, 40, sort: 3),
          box('corner', 650, 520, 100, 40, sort: 4),
          // A layer that fills the view, painted last: only its toast
          // covers anything.
          Positioned.fill(
            child: Semantics(
              container: true,
              sortKey: const OrdinalSortKey(5),
              child: Align(
                alignment: Alignment.bottomRight,
                child: Semantics(
                  identifier: 'toast',
                  container: true,
                  label: 'Saved',
                  child: const SizedBox(width: 200, height: 100),
                ),
              ),
            ),
          ),
        ],
      ),
    );
    final tree = await driver.read();
    final nodes = {
      for (final (node, _) in tree.all)
        if (node.id != null) node.id!: node,
    };
    final read = [for (final (node, _) in tree.all) node.id].whereType<String>().toList();
    expect(read.indexOf('sheet'), lessThan(read.indexOf('under')), reason: 'the sheet reads first');
    expect(nodes['under']!.covered, isTrue);
    expect(nodes['under']!.toJson(), containsPair('covered', true));
    expect(nodes['sheet']!.covered, isFalse);
    expect(nodes['sheet']!.toJson().containsKey('covered'), isFalse);
    expect(nodes['free']!.covered, isFalse, reason: 'the layer itself covers nothing');
    expect(nodes['corner']!.covered, isTrue, reason: 'the toast is over it');
    driver.dispose();
  });

  testWidgets('targets pick nodes by id, role and label, or by ref', (tester) async {
    final driver = await drive(
      tester,
      Column(
        children: [
          Semantics(
            identifier: 'send',
            button: true,
            label: 'Send',
            onTap: () {},
            child: const SizedBox(width: 100, height: 40),
          ),
          Semantics(label: 'Send', onTap: () {}, child: const SizedBox(width: 100, height: 40)),
          Semantics(identifier: 'gone', hidden: true, label: 'Gone', child: const SizedBox(width: 100, height: 40)),
        ],
      ),
    );
    final tree = await driver.read();
    final send = Target.parse('send', 'press').find(tree);
    expect(send.label, 'Send');
    expect(Target.parse({'role': 'BUTTON', 'label': 'Send'}, 'press').find(tree), same(send));
    expect(Target.parse({'role': 'AX-button'}, 'press').find(tree), same(send));
    expect(Target.parse({'ref': send.ref}, 'press').find(tree), same(send));

    expect(
      () => Target.parse({'label': 'Send'}, 'press').find(tree),
      throwsA(
        isA<Object>().having(
          (e) => '$e',
          'error',
          startsWith('409 ambiguous: 2 nodes are "Send": Button "Send" (id "send")'),
        ),
      ),
    );
    expect(
      () => Target.parse({'label': 'Send'}, 'press').find(tree),
      throwsA(predicate((e) => '$e'.endsWith('add a role, label or id, or send a ref'))),
    );
    expect(
      () => Target.parse('archive', 'press').find(tree),
      throwsA(predicate((e) => '$e' == '404 no_node: no node is "archive"')),
    );
    expect(() => Target.parse('gone', 'press').find(tree), throwsA(predicate((e) => '$e'.startsWith('404 no_node'))));
    expect(
      () => Target.parse({'ref': 999999}, 'press').find(tree),
      throwsA(predicate((e) => '$e'.startsWith('409 stale'))),
    );
    expect(
      () => Target.parse({'select': 'button'}, 'press'),
      throwsA(predicate((e) => '$e'.startsWith('400 bad_request'))),
    );
    expect(
      () => Target.parse({'name': 'x'}, 'press'),
      throwsA(predicate((e) => '$e'.contains('unknown field "name"'))),
    );
    expect(
      () => Target.parse(<String, Object?>{}, 'press'),
      throwsA(predicate((e) => '$e'.contains('say which node'))),
    );
    expect(sameRole('text-input', 'TextInput'), isTrue);
    driver.dispose();
  });

  testWidgets('rev goes up only when the tree changes', (tester) async {
    final label = ValueNotifier('One');
    final driver = await drive(
      tester,
      ValueListenableBuilder(valueListenable: label, builder: (context, text, _) => Text(text)),
    );
    final first = (await driver.tree())['rev'] as int;
    expect((await driver.tree())['rev'], first);
    label.value = 'Two';
    await tester.pump();
    expect((await driver.tree())['rev'], greaterThan(first));
    driver.dispose();
  });

  testWidgets('an id on a bare Semantics goes to the one node inside it', (tester) async {
    final driver = await drive(
      tester,
      Column(
        children: [
          Semantics(
            identifier: 'add',
            child: ElevatedButton(onPressed: () {}, child: const Text('Add')),
          ),
          Semantics(
            identifier: 'pair',
            child: const Column(children: [Text('One'), Text('Two')]),
          ),
        ],
      ),
    );
    final tree = await driver.read();
    final add = tree.all.where((entry) => entry.$1.label == 'Add').single.$1;
    expect(add.id, 'add');
    expect(add.role, 'Button');
    expect(tree.all.where((entry) => entry.$1.id == 'add'), hasLength(1));
    driver.dispose();
  });
}
