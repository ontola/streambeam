import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:streambeam/ui.dart';

Widget _tile(double width) => MaterialApp(
  theme: ThemeData.dark(),
  home: Scaffold(
    body: Center(
      child: SizedBox(
        width: width,
        child: DeviceTile(
          icon: Icons.computer,
          title: 'MANCAVE',
          subtitle: 'Last seen at 192.168.0.85:47989',
          status: const StatusChip(label: 'Offline'),
          actions: [
            IconButton(
              key: const Key('wake'),
              icon: const Icon(Icons.power_settings_new),
              onPressed: () {},
            ),
            IconButton(
              icon: const Icon(Icons.delete_outline),
              onPressed: () {},
            ),
          ],
        ),
      ),
    ),
  ),
);

void main() {
  testWidgets('narrow tile stacks status and actions under the text', (
    tester,
  ) async {
    await tester.pumpWidget(_tile(360));
    expect(tester.takeException(), isNull);
    final address = tester.getRect(find.textContaining('192.168.0.85'));
    final status = tester.getRect(find.text('Offline'));
    final wake = tester.getRect(find.byKey(const Key('wake')));
    expect(status.top, greaterThan(address.bottom));
    expect(wake.top, greaterThan(address.bottom - 8));
    // The address gets (nearly) the full tile width instead of a sliver
    // between the icon and the action buttons.
    expect(address.width, greaterThan(250));
  });

  testWidgets('wide tile keeps everything in one row', (tester) async {
    await tester.pumpWidget(_tile(700));
    expect(tester.takeException(), isNull);
    final title = tester.getRect(find.text('MANCAVE'));
    final status = tester.getRect(find.text('Offline'));
    final wake = tester.getRect(find.byKey(const Key('wake')));
    expect(status.left, greaterThan(title.right));
    expect(wake.center.dy, closeTo(status.center.dy, 12));
  });
}
