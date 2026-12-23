import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:streambeam/auto_update.dart';
import 'package:streambeam/src/rust/api/update.dart';

void main() {
  tearDown(() => updateReady.value = null);

  Widget app(ValueNotifier<bool> streaming) => MaterialApp(
    builder: (context, child) => UpdateBarHost(
      streaming: streaming,
      child: child ?? const SizedBox.shrink(),
    ),
    home: const Scaffold(body: Text('home')),
  );

  testWidgets('no bar until an update is downloaded', (tester) async {
    await tester.pumpWidget(app(ValueNotifier(false)));
    expect(find.text('home'), findsOneWidget);
    expect(find.text('Restart to update'), findsNothing);
  });

  testWidgets('ready update shows the bar; Later hides it', (tester) async {
    await tester.pumpWidget(app(ValueNotifier(false)));
    updateReady.value = const UpdateInfo(
      version: '0.2.0',
      notesUrl: 'https://github.com/ontola/streambeam/releases/tag/v0.2.0',
    );
    await tester.pump();
    expect(find.text('StreamBeam 0.2.0 is ready to install.'), findsOneWidget);
    expect(find.text('Restart to update'), findsOneWidget);
    expect(find.text("What's new"), findsOneWidget);
    await tester.tap(find.text('Later'));
    await tester.pump();
    expect(find.text('Restart to update'), findsNothing);
  });

  testWidgets('bar stays out of a running stream', (tester) async {
    final streaming = ValueNotifier(true);
    await tester.pumpWidget(app(streaming));
    updateReady.value = const UpdateInfo(version: '0.2.0');
    await tester.pump();
    expect(find.text('Restart to update'), findsNothing);
    expect(find.text("What's new"), findsNothing);
    streaming.value = false;
    await tester.pump();
    expect(find.text('Restart to update'), findsOneWidget);
  });
}
