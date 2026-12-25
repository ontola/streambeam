import 'dart:math' as math;

import 'package:flutter/widgets.dart';

/// Keeps the cursor in view while the stream is zoomed in.
///
/// On a phone the desktop is usually zoomed, so moving the cursor toward the
/// edge of the screen must drag the visible part of the desktop along with
/// it. Otherwise the cursor disappears off screen and the rest of the
/// desktop is out of reach without a two-finger pan.
///
/// The transform is the one `InteractiveViewer` owns: a uniform scale plus a
/// translation, with content filling the viewport at scale 1. Every result is
/// clamped so the content still covers the viewport, matching what
/// `InteractiveViewer` itself allows.
class EdgeFollow {
  const EdgeFollow._();

  /// Distance from the viewport edge, in logical pixels, where following
  /// starts. Capped to a fifth of the short side on small viewports.
  static double marginFor(Size viewport) =>
      math.min(56.0, viewport.shortestSide / 5);

  /// The transform that puts `scenePoint` at least [marginFor] inside the
  /// viewport, or null when nothing needs to move (not zoomed, already in
  /// view, or the content edge is reached).
  static Matrix4? follow(Matrix4 transform, Offset scenePoint, Size viewport) {
    final scale = transform.getMaxScaleOnAxis();
    if (scale <= 1.01 || viewport.isEmpty) return null;
    final margin = marginFor(viewport);
    final shown = MatrixUtils.transformPoint(transform, scenePoint);
    var dx = 0.0;
    var dy = 0.0;
    if (shown.dx < margin) {
      dx = margin - shown.dx;
    } else if (shown.dx > viewport.width - margin) {
      dx = viewport.width - margin - shown.dx;
    }
    if (shown.dy < margin) {
      dy = margin - shown.dy;
    } else if (shown.dy > viewport.height - margin) {
      dy = viewport.height - margin - shown.dy;
    }
    return panBy(transform, Offset(dx, dy), viewport);
  }

  /// Hover auto-pan speed for a real mouse resting near the edge: zero
  /// outside the margin, rising to [maxSpeed] px/s at the edge itself.
  /// A mouse at the screen edge sends no more motion, so the pan has to
  /// continue on its own while the pointer stays there.
  static const maxSpeed = 900.0;

  static Offset edgeVelocity(Offset viewportPoint, Size viewport) {
    if (viewport.isEmpty) return Offset.zero;
    final margin = marginFor(viewport);
    double axis(double pos, double extent) {
      if (pos < margin) return maxSpeed * (1 - pos.clamp(0.0, margin) / margin);
      final fromEnd = extent - pos;
      if (fromEnd < margin) {
        return -maxSpeed * (1 - fromEnd.clamp(0.0, margin) / margin);
      }
      return 0;
    }

    return Offset(
      axis(viewportPoint.dx, viewport.width),
      axis(viewportPoint.dy, viewport.height),
    );
  }

  /// Translate the view by `delta` viewport pixels (positive moves the
  /// content right/down), clamped to the content bounds. Returns null when
  /// the clamped translation does not change.
  static Matrix4? panBy(Matrix4 transform, Offset delta, Size viewport) {
    if (delta == Offset.zero) return null;
    final scale = transform.getMaxScaleOnAxis();
    final t = transform.getTranslation();
    final minX = viewport.width - viewport.width * scale;
    final minY = viewport.height - viewport.height * scale;
    final x = (t.x + delta.dx).clamp(math.min(minX, 0.0), 0.0).toDouble();
    final y = (t.y + delta.dy).clamp(math.min(minY, 0.0), 0.0).toDouble();
    if ((x - t.x).abs() < 0.01 && (y - t.y).abs() < 0.01) return null;
    return transform.clone()..setTranslationRaw(x, y, t.z);
  }
}
