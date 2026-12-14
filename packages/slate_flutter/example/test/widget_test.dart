import 'package:flutter_test/flutter_test.dart';
import 'package:slate_flutter_example/main.dart';

void main() {
  testWidgets('the example counts presses', (tester) async {
    await tester.pumpWidget(const ExampleApp());
    await tester.tap(find.text('Add'));
    await tester.pump();
    expect(find.text('Count: 1'), findsOneWidget);
  });
}
