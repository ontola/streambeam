import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:streambeam/access_page.dart';
import 'package:streambeam/src/rust/api.dart';
import 'package:streambeam/src/rust/frb_generated.dart';

import 'widget_test.dart' show IdleApi;

class _AccessApi extends IdleApi {
  final devices = <HostPairedDevice>[];
  final removed = <int>[];
  final controlChanges = <(int, bool)>[];

  void reset() {
    devices
      ..clear()
      ..addAll([
        _device('Pixel 9', 1, connected: true),
        _device('iPad', 2, canControl: false, lastSeen: 1),
      ]);
    removed.clear();
    controlChanges.clear();
  }

  static HostPairedDevice _device(
    String name,
    int key, {
    bool connected = false,
    bool canControl = true,
    int? lastSeen,
  }) => HostPairedDevice(
    name: name,
    pubkey: Uint8List.fromList(List.filled(32, key)),
    fingerprint: '0${key}0$key-0000-0000',
    canControl: canControl,
    connected: connected,
    pairedUnix: 1,
    lastSeenUnix: lastSeen,
  );

  @override
  List<HostPairedDevice> crateApiHostPairedDevices() => List.of(devices);

  @override
  bool crateApiHostForgetDevice({required List<int> pubkey}) {
    removed.add(pubkey.first);
    devices.removeWhere((d) => d.pubkey.first == pubkey.first);
    return true;
  }

  @override
  bool crateApiHostSetDeviceControl({
    required List<int> pubkey,
    required bool allow,
  }) {
    controlChanges.add((pubkey.first, allow));
    return true;
  }
}

void main() {
  // flutter_rust_bridge allows one mock per test file, so reset it per test.
  final api = _AccessApi();
  setUpAll(() => StreambeamFfi.initMock(api: api));
  tearDownAll(StreambeamFfi.dispose);
  setUp(api.reset);

  testWidgets('lists paired devices and removes one after confirming', (
    tester,
  ) async {
    await tester.pumpWidget(
      const MaterialApp(home: AccessPage(hostName: 'Mancave')),
    );
    expect(find.text('Pixel 9'), findsOneWidget);
    expect(find.text('iPad'), findsOneWidget);
    expect(find.text('Connected'), findsOneWidget);
    expect(find.textContaining('View only'), findsOneWidget);
    expect(find.textContaining('can connect to Mancave'), findsOneWidget);

    await tester.tap(find.byTooltip('Options for iPad'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Allow control'));
    await tester.pumpAndSettle();
    expect(api.controlChanges, [(2, true)]);

    await tester.tap(find.byTooltip('Options for iPad'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Remove access'));
    await tester.pumpAndSettle();
    expect(find.text('Remove iPad?'), findsOneWidget);
    await tester.tap(find.widgetWithText(FilledButton, 'Remove'));
    await tester.pumpAndSettle();

    expect(api.removed, [2]);
    expect(find.text('iPad'), findsNothing);
    // Stop the refresh timer.
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('says nobody can connect when nothing is paired', (tester) async {
    api.devices.clear();
    await tester.pumpWidget(
      const MaterialApp(home: AccessPage(hostName: 'Mancave')),
    );
    expect(find.text('No devices yet'), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('explains when the Windows service runs the host', (
    tester,
  ) async {
    await tester.pumpWidget(
      const MaterialApp(
        home: AccessPage(hostName: 'Mancave', managedByService: true),
      ),
    );
    expect(find.textContaining('background service'), findsOneWidget);
    expect(find.text('Pixel 9'), findsOneWidget);
    await tester.pumpWidget(const SizedBox());
  });

  test('relative times read naturally', () {
    final now = DateTime(2026, 12, 25, 12);
    expect(relativeTime(now, now), 'just now');
    expect(
      relativeTime(now.subtract(const Duration(minutes: 1)), now),
      '1 minute ago',
    );
    expect(
      relativeTime(now.subtract(const Duration(hours: 3)), now),
      '3 hours ago',
    );
    expect(
      relativeTime(now.subtract(const Duration(days: 1)), now),
      'yesterday',
    );
    expect(relativeTime(DateTime(2026, 10, 3), now), 'on 3 Oct');
    expect(relativeTime(DateTime(2025, 10, 3), now), 'on 3 Oct 2025');
  });
}
