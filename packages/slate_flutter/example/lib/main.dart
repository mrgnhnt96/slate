import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/slate_flutter.dart';

void main() {
  SlateServer.start();
  runApp(const ExampleApp());
}

/// A screen with one of each kind of node slate drives: a button, a
/// disabled one, a long press, a text field, a switch, a slider and a long
/// list, each with a `Semantics` identifier, a details page to go back
/// from, and a button that asks the OS for a permission, so its prompt is
/// there to tap by label.
class ExampleApp extends StatelessWidget {
  const ExampleApp({super.key});

  @override
  Widget build(BuildContext context) {
    return const MaterialApp(title: 'Slate example', home: ExampleScreen());
  }
}

class ExampleScreen extends StatefulWidget {
  const ExampleScreen({super.key});

  @override
  State<ExampleScreen> createState() => _ExampleScreenState();
}

class _ExampleScreenState extends State<ExampleScreen> {
  int _count = 0;
  int _held = 0;
  bool _on = false;
  double _volume = 0.5;
  String _permission = 'not asked';

  /// Asks the OS for a runtime permission (notifications, or the camera on
  /// Android before 13): it shows its own prompt, which the app's tree
  /// never has.
  Future<void> _ask() async {
    final answer = await const MethodChannel(
      'slate_example/permission',
    ).invokeMethod<String>('ask');
    setState(() => _permission = answer ?? 'unknown');
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: const Text('Slate example'),
        actions: [
          Semantics(
            identifier: 'details',
            child: TextButton(
              onPressed: () => Navigator.of(context).push(
                MaterialPageRoute<void>(builder: (_) => const DetailsScreen()),
              ),
              child: const Text('Details'),
            ),
          ),
        ],
      ),
      body: Column(
        children: [
          Semantics(identifier: 'count', child: Text('Count: $_count')),
          Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              Semantics(
                identifier: 'add',
                child: ElevatedButton(
                  onPressed: () => setState(() => _count++),
                  child: const Text('Add'),
                ),
              ),
              Semantics(
                identifier: 'disabled',
                child: const ElevatedButton(
                  onPressed: null,
                  child: Text('Disabled'),
                ),
              ),
              Semantics(
                identifier: 'hold',
                child: OutlinedButton(
                  onPressed: () {},
                  onLongPress: () => setState(() => _held++),
                  child: Text('Held $_held times'),
                ),
              ),
            ],
          ),
          Row(
            mainAxisAlignment: MainAxisAlignment.center,
            children: [
              Semantics(
                identifier: 'ask',
                child: TextButton(
                  onPressed: _ask,
                  child: const Text('Ask permission'),
                ),
              ),
              Semantics(
                identifier: 'permission',
                child: Text('Permission: $_permission'),
              ),
            ],
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16),
            child: Semantics(
              identifier: 'name',
              child: const TextField(
                decoration: InputDecoration(labelText: 'Name'),
              ),
            ),
          ),
          Semantics(
            identifier: 'dark',
            child: SwitchListTile(
              title: const Text('Dark'),
              value: _on,
              onChanged: (on) => setState(() => _on = on),
            ),
          ),
          Semantics(
            identifier: 'volume',
            child: Slider(
              value: _volume,
              divisions: 10,
              onChanged: (volume) => setState(() => _volume = volume),
            ),
          ),
          Expanded(
            child: Semantics(
              identifier: 'list',
              child: ListView.builder(
                itemCount: 50,
                itemBuilder: (context, index) => Semantics(
                  identifier: 'row-$index',
                  child: ListTile(title: Text('Row $index')),
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// A page pushed over the example screen, so Back (on iOS, a swipe in from
/// the left edge) has somewhere to go back from.
class DetailsScreen extends StatelessWidget {
  const DetailsScreen({super.key});

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Details')),
      body: Center(
        child: Semantics(
          identifier: 'details-page',
          child: const Text('Nothing more to see'),
        ),
      ),
    );
  }
}
