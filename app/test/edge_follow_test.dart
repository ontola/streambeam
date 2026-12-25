import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:streambeam/edge_follow.dart';
import 'package:streambeam/src/rust/frb_generated.dart';
import 'package:streambeam/stream_player.dart';

class _MouseApi implements StreambeamFfiApi {
  final positions = <(int, int)>[];

  @override
  void crateApiSendMouseAbs({
    required int x,
    required int y,
    required int refW,
    required int refH,
  }) => positions.add((x, y));

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}

Offset _translation(Matrix4 m) {
  final t = m.getTranslation();
  return Offset(t.x, t.y);
}

void main() {
  final api = _MouseApi();
  setUpAll(() => StreambeamFfi.initMock(api: api));
  tearDownAll(StreambeamFfi.dispose);
  const viewport = Size(800, 600);
  final zoom2 = Matrix4.diagonal3Values(2, 2, 1);

  test('does nothing at scale 1 or when the point is well inside', () {
    expect(
      EdgeFollow.follow(Matrix4.identity(), const Offset(799, 599), viewport),
      isNull,
    );
    // Scene (200, 150) shows at (400, 300) at 2x: centre of the screen.
    expect(EdgeFollow.follow(zoom2, const Offset(200, 150), viewport), isNull);
  });

  test('pans so the point sits a margin inside the right and bottom edge', () {
    // Scene (390, 290) shows at (780, 580), 20 px from the edges.
    final next = EdgeFollow.follow(zoom2, const Offset(390, 290), viewport)!;
    final shown = MatrixUtils.transformPoint(next, const Offset(390, 290));
    final margin = EdgeFollow.marginFor(viewport);
    expect(shown.dx, closeTo(viewport.width - margin, 0.01));
    expect(shown.dy, closeTo(viewport.height - margin, 0.01));
    expect(next.getMaxScaleOnAxis(), 2);
  });

  test('never pans past the content edge', () {
    // Already showing the bottom-right quarter.
    final corner = zoom2.clone()..setTranslationRaw(-800, -600, 0);
    expect(EdgeFollow.follow(corner, const Offset(799, 599), viewport), isNull);
    // Heading left from there stops at translation 0.
    final next = EdgeFollow.panBy(corner, const Offset(5000, 0), viewport)!;
    expect(_translation(next), const Offset(0, -600));
    expect(EdgeFollow.panBy(next, const Offset(10, 0), viewport), isNull);
  });

  test('edge velocity rises toward the edge and is zero inside', () {
    expect(
      EdgeFollow.edgeVelocity(const Offset(400, 300), viewport),
      Offset.zero,
    );
    final atLeft = EdgeFollow.edgeVelocity(const Offset(0, 300), viewport);
    expect(atLeft, const Offset(EdgeFollow.maxSpeed, 0));
    final nearBottom = EdgeFollow.edgeVelocity(
      const Offset(400, 590),
      viewport,
    );
    expect(nearBottom.dx, 0);
    expect(nearBottom.dy, lessThan(0));
    expect(nearBottom.dy, greaterThan(-EdgeFollow.maxSpeed));
  });

  testWidgets('zoomed trackpad cursor drags the view along at the edge', (
    tester,
  ) async {
    api.positions.clear();
    final transform = TransformationController(zoom2.clone());
    await tester.pumpWidget(
      MaterialApp(
        home: StreamInputLayer(
          videoRect: const Rect.fromLTWH(0, 0, 800, 600),
          videoSize: const Size(800, 600),
          refWidth: 1600,
          refHeight: 1200,
          transformController: transform,
          mode: PointerMode.trackpad,
          screenEdgeGrab: 0,
          mouseControlEnabled: true,
          hostAcceptsTouch: false,
          multiTouchSession: false,
          onMultiTouchSessionChanged: (_) {},
          child: const SizedBox.expand(),
        ),
      ),
    );
    // The cursor starts mid-desktop, which at 2x is off the visible
    // top-left quarter. Moving it is what brings the view along.
    final finger = await tester.startGesture(const Offset(400, 300));
    await tester.pump();
    expect(_translation(transform.value), Offset.zero);
    await finger.moveBy(const Offset(40, 0));
    await tester.pump(const Duration(milliseconds: 10));
    final t = _translation(transform.value);
    expect(t.dx, lessThan(0));
    expect(t.dy, lessThan(0));
    // The drawn cursor stays on screen.
    final cursor = MatrixUtils.transformPoint(
      transform.value,
      Offset(api.positions.last.$1 / 2, api.positions.last.$2 / 2),
    );
    expect(cursor.dx, inInclusiveRange(0, 800));
    expect(cursor.dy, inInclusiveRange(0, 600));
    await finger.up();
    await tester.pumpWidget(const SizedBox());
    transform.dispose();
  });

  testWidgets('a mouse resting at the edge keeps panning the zoomed view', (
    tester,
  ) async {
    api.positions.clear();
    final transform = TransformationController(zoom2.clone());
    await tester.pumpWidget(
      MaterialApp(
        home: StreamInputLayer(
          videoRect: const Rect.fromLTWH(0, 0, 800, 600),
          videoSize: const Size(800, 600),
          refWidth: 1600,
          refHeight: 1200,
          transformController: transform,
          mode: PointerMode.trackpad,
          screenEdgeGrab: 0,
          mouseControlEnabled: true,
          hostAcceptsTouch: false,
          multiTouchSession: false,
          onMultiTouchSessionChanged: (_) {},
          child: const SizedBox.expand(),
        ),
      ),
    );
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: const Offset(400, 300));
    await mouse.moveTo(const Offset(799, 300));
    await tester.pump(const Duration(milliseconds: 100));
    final first = _translation(transform.value).dx;
    expect(first, lessThan(0));
    await tester.pump(const Duration(seconds: 3));
    // Clamped at the right edge of the desktop.
    expect(_translation(transform.value).dx, -800);
    // The host pointer follows the desktop sliding under the mouse.
    expect(api.positions.last.$1, 1599);
    await mouse.moveTo(const Offset(400, 300));
    await tester.pump(const Duration(milliseconds: 100));
    await mouse.removePointer();
    await tester.pumpWidget(const SizedBox());
    transform.dispose();
  });
}
