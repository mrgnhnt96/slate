import 'package:clock/clock.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:slate_flutter/slate_flutter.dart';

/// Runs the app in the time and look slate launched it with, and takes
/// the accent too: see docs/time-and-look.md.
void main() => SlateServer.runApp(const ExampleApp(), accent: true);

/// A screen with one of each kind of node slate drives: a button, a
/// disabled one, a long press, a text field, a switch, a slider and a long
/// list, each with a `Semantics` identifier, a details page to go back
/// from, and a button that asks the OS for a permission, so its prompt is
/// there to tap by label. Each state the tree reports changes on screen
/// with a tell a person can see: a row taps selected and fills, "More"
/// expands and flips its arrow, "Reset" is disabled and dimmed until there's
/// a count, and the code field is invalid, with a red border, while it has
/// anything but digits. The details page has a chip to drag into bins. It follows the launch's appearance, accent, text
/// size and language (English or German), and shows the date and time from
/// `clock`, so a launch with a fixed time shows that time.
class ExampleApp extends StatelessWidget {
  const ExampleApp({super.key});

  @override
  Widget build(BuildContext context) {
    final seed = SlateServer.look.accent ?? Colors.indigo;
    return MaterialApp(
      title: 'Slate example',
      theme: ThemeData(colorScheme: ColorScheme.fromSeed(seedColor: seed)),
      darkTheme: ThemeData(
        colorScheme: ColorScheme.fromSeed(
          seedColor: seed,
          brightness: Brightness.dark,
        ),
      ),
      localizationsDelegates: GlobalMaterialLocalizations.delegates,
      supportedLocales: const [Locale('en'), Locale('de')],
      home: const ExampleScreen(),
    );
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
  int? _picked;
  bool _more = false;
  String _code = '';

  bool get _codeOk => RegExp(r'^\d*$').hasMatch(_code);

  /// Today's date and time in the app's language, from `clock`, which
  /// stays on the time slate launched the app with.
  String _today(BuildContext context) {
    final now = clock.now();
    final words = MaterialLocalizations.of(context);
    final time = words.formatTimeOfDay(TimeOfDay.fromDateTime(now));
    return '${words.formatFullDate(now)}, $time';
  }

  /// Asks the OS for a runtime permission (notifications, or the camera on
  /// Android before 13): it shows its own prompt, which the app's tree
  /// never has.
  Future<void> _ask() async {
    final answer = await const MethodChannel('slate_example/permission')
        .invokeMethod<String>('ask');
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
          Semantics(identifier: 'today', child: Text(_today(context))),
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
            child: Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(
                  child: Semantics(
                    identifier: 'name',
                    child: const TextField(
                      decoration: InputDecoration(labelText: 'Name'),
                    ),
                  ),
                ),
                const SizedBox(width: 16),
                Expanded(
                  child: Semantics(
                    identifier: 'code',
                    validationResult: _codeOk
                        ? SemanticsValidationResult.valid
                        : SemanticsValidationResult.invalid,
                    child: TextField(
                      onChanged: (code) => setState(() => _code = code),
                      decoration: InputDecoration(
                        labelText: 'Code',
                        enabledBorder: _codeOk
                            ? null
                            : const UnderlineInputBorder(
                                borderSide: BorderSide(
                                  color: Colors.red,
                                  width: 2,
                                ),
                              ),
                        focusedBorder: _codeOk
                            ? null
                            : const UnderlineInputBorder(
                                borderSide: BorderSide(
                                  color: Colors.red,
                                  width: 2,
                                ),
                              ),
                      ),
                    ),
                  ),
                ),
              ],
            ),
          ),
          Row(
            children: [
              Expanded(
                child: Semantics(
                  identifier: 'dark',
                  child: SwitchListTile(
                    title: const Text('Dark'),
                    value: _on,
                    onChanged: (on) => setState(() => _on = on),
                  ),
                ),
              ),
              Semantics(
                identifier: 'more',
                expanded: _more,
                child: TextButton.icon(
                  onPressed: () => setState(() => _more = !_more),
                  icon: Icon(_more ? Icons.expand_less : Icons.expand_more),
                  label: const Text('More'),
                ),
              ),
              Semantics(
                identifier: 'reset',
                child: TextButton(
                  onPressed: _count == 0
                      ? null
                      : () => setState(() => _count = 0),
                  child: const Text('Reset'),
                ),
              ),
              const SizedBox(width: 8),
            ],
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
                  child: ListTile(
                    title: Text('Row $index'),
                    selected: _picked == index,
                    selectedTileColor: Colors.blue.shade100,
                    onTap: () => setState(() => _picked = index),
                  ),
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
/// the left edge) has somewhere to go back from, with a chip to drag into
/// two bins: a bin says when the chip is over it, mid-drag, with a thicker
/// border, and when it's been dropped in it.
class DetailsScreen extends StatefulWidget {
  const DetailsScreen({super.key});

  @override
  State<DetailsScreen> createState() => _DetailsScreenState();
}

class _DetailsScreenState extends State<DetailsScreen> {
  String? _binned;

  Widget _bin(String id, String name) => DragTarget<String>(
    onAcceptWithDetails: (_) => setState(() => _binned = id),
    builder: (context, over, _) {
      final colors = Theme.of(context).colorScheme;
      final label = over.isNotEmpty
          ? '$name: chip over it'
          : (_binned == id ? '$name: chip' : name);
      return Semantics(
        identifier: id,
        container: true,
        child: Container(
          height: 64,
          alignment: Alignment.center,
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(8),
            border: Border.all(
              color: over.isEmpty ? colors.outline : colors.primary,
              width: over.isEmpty ? 1 : 3,
            ),
          ),
          child: Text(label),
        ),
      );
    },
  );

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Details')),
      body: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          children: [
            Semantics(
              identifier: 'details-page',
              child: const Text('Nothing more to see'),
            ),
            const SizedBox(height: 32),
            Semantics(
              identifier: 'chip',
              child: const Draggable<String>(
                data: 'chip',
                feedback: Material(
                  color: Colors.transparent,
                  child: Chip(label: Text('Chip')),
                ),
                childWhenDragging: Opacity(
                  opacity: 0.4,
                  child: Chip(label: Text('Chip')),
                ),
                child: Chip(label: Text('Chip')),
              ),
            ),
            const SizedBox(height: 32),
            Row(
              children: [
                Expanded(child: _bin('bin-a', 'Bin A')),
                const SizedBox(width: 16),
                Expanded(child: _bin('bin-b', 'Bin B')),
              ],
            ),
          ],
        ),
      ),
    );
  }
}
