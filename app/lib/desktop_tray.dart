import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:tray_manager/tray_manager.dart';
import 'package:window_manager/window_manager.dart';

import 'src/rust/api.dart';

/// The system tray (Windows, Linux) or menu bar (macOS) icon.
///
/// StreamBeam keeps hosting after its window is closed, so the icon is the
/// visible sign that it is still running, and the way back in: it shows what
/// the host is doing, reopens the window and quits the app. Closing the window
/// only hides it; "Quit StreamBeam" in the menu really stops it.
class DesktopTray with TrayListener, WindowListener {
  DesktopTray._();

  static final DesktopTray instance = DesktopTray._();

  static bool get supported =>
      Platform.isWindows || Platform.isMacOS || Platform.isLinux;

  Timer? _poll;
  String? _shownStatus;
  bool _ready = false;
  bool _quitting = false;
  BigInt? _raisedForRequest;

  /// Best-effort: a tray failure must not stop the app from starting. Without
  /// a tray on Windows and Linux, closing the window quits as before, so the
  /// app can't end up running with no way to reach it. On macOS the app keeps
  /// running either way (AppDelegate), as Mac apps do: the Dock icon brings
  /// the window back.
  Future<void> init() async {
    if (!supported) return;
    try {
      await _setIcon();
      _status(force: true);
      trayManager.addListener(this);
      _ready = true;
      debugPrint('StreamBeam: tray icon ready');
    } catch (e) {
      debugPrint('StreamBeam: tray icon unavailable ($e)');
      return;
    }
    try {
      windowManager.addListener(this);
      await windowManager.setPreventClose(true);
    } catch (e) {
      debugPrint('StreamBeam: close-to-tray unavailable ($e)');
    }
    _poll = Timer.periodic(const Duration(seconds: 2), (_) => _status());
  }

  Future<void> _setIcon() async {
    if (Platform.isWindows) {
      // tray_manager adds the icon with whatever tooltip it already holds,
      // uninitialized memory on the first call, and Windows keeps that first
      // tooltip as the icon's name under Settings > Taskbar. Set it first.
      await trayManager.setToolTip('StreamBeam');
      await trayManager.setIcon('assets/tray_icon.ico');
    } else if (Platform.isMacOS) {
      // A template image: macOS tints it to match a light or dark menu bar.
      await trayManager.setIcon(
        'assets/tray_icon_template.png',
        isTemplate: true,
      );
    } else {
      await trayManager.setIcon('assets/tray_icon.png');
    }
  }

  /// One line on what this device is doing right now, for the tooltip and the
  /// top of the menu.
  String _describe() {
    if (!hostPlatformSupported()) return 'Running';
    final HostSnapshot snap;
    try {
      snap = hostSnapshot();
    } catch (_) {
      return 'Running';
    }
    if (snap.pendingApproval != null) {
      return '${snap.pendingApproval!.clientName} wants to connect';
    }
    if (snap.viewers.isNotEmpty) {
      final names = snap.viewers.map((v) => v.name).toSet().join(', ');
      return 'Sharing this screen with $names';
    }
    if (snap.error != null && !snap.running) return 'Not sharing: host error';
    if (!snap.running) return 'Not sharing this screen';
    if (!snap.acceptsConnections) return 'Connections paused';
    return 'Ready for connections';
  }

  void _status({bool force = false}) {
    if (!force && !_ready) return;
    _raiseForPairRequest();
    final status = _describe();
    if (!force && status == _shownStatus) return;
    _shownStatus = status;
    unawaited(_apply(status));
  }

  /// A device asking to pair needs an answer in the window. If the window is
  /// hidden, the request would time out unseen, so bring it up once per
  /// request.
  void _raiseForPairRequest() {
    if (!hostPlatformSupported()) return;
    try {
      final request = hostSnapshot().pendingApproval;
      if (request == null || request.id == _raisedForRequest) return;
      _raisedForRequest = request.id;
      unawaited(_showWindow());
    } catch (_) {}
  }

  Future<void> _apply(String status) async {
    try {
      await trayManager.setContextMenu(
        Menu(
          items: [
            MenuItem(key: 'status', label: status, disabled: true),
            MenuItem.separator(),
            MenuItem(key: 'show', label: 'Open StreamBeam'),
            MenuItem(key: 'quit', label: 'Quit StreamBeam'),
          ],
        ),
      );
    } catch (e) {
      debugPrint('StreamBeam: tray menu update failed ($e)');
    }
    // The Linux tray (AppIndicator) has no tooltip; the menu line covers it.
    if (!Platform.isLinux) {
      try {
        await trayManager.setToolTip('StreamBeam: $status');
      } catch (_) {}
    }
  }

  Future<void> _showWindow() async {
    await windowManager.show();
    await windowManager.focus();
  }

  Future<void> quit() async {
    _quitting = true;
    _poll?.cancel();
    try {
      await trayManager.destroy();
    } catch (_) {}
    await windowManager.setPreventClose(false);
    await windowManager.destroy();
  }

  // tray_manager reports a finished click differently per platform: on
  // Windows a button release arrives as onTrayIcon...MouseDown and the ...Up
  // callbacks never fire; macOS sends ...Up. Linux (AppIndicator) handles
  // clicks itself and sends neither.
  //
  // Windows: left click opens the window, right click shows the menu (Windows
  // doesn't open it for us). macOS: a menu bar item opens its menu on click,
  // like every other one.
  @override
  void onTrayIconMouseDown() {
    if (Platform.isWindows) unawaited(_showWindow());
  }

  @override
  void onTrayIconRightMouseDown() {
    if (Platform.isWindows) unawaited(trayManager.popUpContextMenu());
  }

  @override
  void onTrayIconMouseUp() {
    if (Platform.isMacOS) unawaited(trayManager.popUpContextMenu());
  }

  @override
  void onTrayIconRightMouseUp() {
    if (Platform.isMacOS) unawaited(trayManager.popUpContextMenu());
  }

  @override
  void onTrayMenuItemClick(MenuItem menuItem) {
    switch (menuItem.key) {
      case 'show':
        unawaited(_showWindow());
      case 'quit':
        unawaited(quit());
    }
  }

  /// The window's close button hides it; the host keeps running and the tray
  /// icon stays. Only "Quit StreamBeam" (or Cmd+Q on macOS) ends the app.
  @override
  void onWindowClose() {
    if (_quitting) return;
    unawaited(windowManager.hide());
  }
}
