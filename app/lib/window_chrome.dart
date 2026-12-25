import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart' show ValueListenable, kIsWeb;
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:window_manager/window_manager.dart';

/// On macOS and Windows StreamBeam's own top bar *is* the title bar: logo,
/// name and actions sit in one bar next to the window controls, instead of a
/// system title bar saying "StreamBeam" above an app bar saying it again.
///
/// - macOS: the native title bar is transparent and the content runs under
///   it (`MainFlutterWindow.swift`); the traffic lights stay native and are
///   centred in our bar via the `streambeam/window_chrome` channel.
/// - Windows: the native caption is hidden (`TitleBarStyle.hidden`) and
///   [WindowCaptionButtons] draws minimise / maximise / close.
/// - Linux and mobile keep their normal system chrome.
final bool mergedTitleBar = !kIsWeb && (Platform.isMacOS || Platform.isWindows);

/// Height of the merged bar. 52 is the height of a macOS unified toolbar;
/// 48 matches the taller Windows 11 title bars (Terminal, Teams).
double get titleBarHeight {
  if (!mergedTitleBar) return kToolbarHeight;
  return Platform.isMacOS ? 52 : 48;
}

/// The slim bar shown above a stream, so the window can still be moved and
/// closed while the video fills the rest.
const double compactTitleBarHeight = 32;

/// Room the macOS traffic lights take at the start of the bar.
const double _macTrafficLightsWidth = 78;

const _chromeChannel = MethodChannel('streambeam/window_chrome');

/// Whether the window is fullscreen. The traffic lights leave the bar then,
/// so the space kept for them goes too.
final ValueNotifier<bool> windowFullScreen = ValueNotifier<bool>(false);

/// Whether the window is maximised, for the Windows maximise/restore glyph.
final ValueNotifier<bool> windowMaximized = ValueNotifier<bool>(false);

class _ChromeWindowListener with WindowListener {
  @override
  void onWindowEnterFullScreen() => windowFullScreen.value = true;
  @override
  void onWindowLeaveFullScreen() => windowFullScreen.value = false;
  @override
  void onWindowMaximize() => windowMaximized.value = true;
  @override
  void onWindowUnmaximize() => windowMaximized.value = false;
}

final _chromeListener = _ChromeWindowListener();

/// The title bar style to start the window with (see [WindowOptions]).
/// macOS sets its own up natively, before the first frame.
TitleBarStyle? get initialTitleBarStyle =>
    !kIsWeb && Platform.isWindows ? TitleBarStyle.hidden : null;

/// Call once after `windowManager.ensureInitialized()`.
Future<void> initWindowChrome() async {
  if (!mergedTitleBar) return;
  windowManager.addListener(_chromeListener);
  try {
    windowFullScreen.value = await windowManager.isFullScreen();
    windowMaximized.value = await windowManager.isMaximized();
  } catch (_) {}
}

/// Tell macOS how tall the bar is, so it centres the traffic lights in it.
Future<void> _setNativeTitleBarHeight(double height) async {
  if (kIsWeb || !Platform.isMacOS) return;
  try {
    await _chromeChannel.invokeMethod<void>('setTitleBarHeight', height);
  } catch (_) {
    // An older runner without the channel keeps the default position.
  }
}

/// Moves the window when dragged, and maximises / restores it on a double
/// click, like a native title bar. Wraps only the empty parts of the bar and
/// the title, so buttons in the bar keep working normally.
class WindowDragArea extends StatefulWidget {
  const WindowDragArea({super.key, required this.child});

  final Widget child;

  @override
  State<WindowDragArea> createState() => _WindowDragAreaState();
}

class _WindowDragAreaState extends State<WindowDragArea> {
  Duration? _lastDown;
  Offset? _lastDownPosition;

  void _onPointerDown(PointerDownEvent event) {
    if (event.kind != PointerDeviceKind.mouse ||
        event.buttons != kPrimaryMouseButton) {
      return;
    }
    final last = _lastDown;
    final lastPosition = _lastDownPosition;
    final isDouble =
        last != null &&
        lastPosition != null &&
        event.timeStamp - last < kDoubleTapTimeout &&
        (event.position - lastPosition).distance < kDoubleTapSlop;
    if (isDouble) {
      _lastDown = null;
      unawaited(_toggleMaximize());
    } else {
      _lastDown = event.timeStamp;
      _lastDownPosition = event.position;
    }
  }

  @override
  Widget build(BuildContext context) {
    if (!mergedTitleBar) return widget.child;
    // A Listener rather than onDoubleTap: a double-tap recogniser would hold
    // every single click in the bar for 300 ms waiting for a second one.
    return Listener(
      onPointerDown: _onPointerDown,
      child: GestureDetector(
        behavior: HitTestBehavior.translucent,
        onPanStart: (_) => unawaited(windowManager.startDragging()),
        child: widget.child,
      ),
    );
  }
}

Future<void> _toggleMaximize() async {
  if (await windowManager.isMaximized()) {
    await windowManager.unmaximize();
  } else {
    await windowManager.maximize();
  }
}

/// StreamBeam's top bar, merged with the window's title bar on macOS and
/// Windows (see [mergedTitleBar]); a plain [AppBar] elsewhere.
class WindowAppBar extends StatelessWidget implements PreferredSizeWidget {
  const WindowAppBar({super.key, this.title, this.actions = const []});

  final Widget? title;
  final List<Widget> actions;

  @override
  Size get preferredSize => Size.fromHeight(titleBarHeight);

  @override
  Widget build(BuildContext context) {
    if (!mergedTitleBar) {
      return AppBar(title: title, actions: actions);
    }
    if (Platform.isMacOS) {
      return _MacTitleBarInset(
        height: titleBarHeight,
        child: ValueListenableBuilder<bool>(
          valueListenable: windowFullScreen,
          builder: (context, fullScreen, _) =>
              _buildAppBar(context, macFullScreen: fullScreen),
        ),
      );
    }
    return _buildAppBar(context);
  }

  Widget _buildAppBar(BuildContext context, {bool macFullScreen = true}) {
    // macOS: the traffic lights' corner is kept free with a leading spacer,
    // not with padding around the whole toolbar, so a centred title stays
    // centred on the window rather than on the space right of the lights.
    final lightsWidth = macFullScreen ? 0.0 : _macTrafficLightsWidth;
    final canPop = ModalRoute.of(context)?.impliesAppBarDismissal ?? false;
    Widget? leading;
    double? leadingWidth;
    if (Platform.isMacOS && (lightsWidth > 0 || canPop)) {
      leading = Row(
        children: [
          SizedBox(width: lightsWidth),
          if (canPop) const BackButton(),
        ],
      );
      leadingWidth = lightsWidth + (canPop ? kToolbarHeight : 0);
    }
    return AppBar(
      toolbarHeight: titleBarHeight,
      automaticallyImplyLeading: leading == null,
      leading: leading,
      leadingWidth: leadingWidth,
      // Our own bar replaces the title bar, so it doesn't change colour when
      // content scrolls under it (no Material "scrolled under" tint).
      scrolledUnderElevation: 0,
      title: title == null ? null : WindowDragArea(child: title!),
      flexibleSpace: const WindowDragArea(child: SizedBox.expand()),
      actionsPadding: Platform.isWindows
          ? EdgeInsets.zero
          : const EdgeInsets.only(right: 8),
      actions: [
        ...actions,
        if (Platform.isWindows) ...[
          const SizedBox(width: 8),
          const WindowCaptionButtons(),
        ],
      ],
    );
  }
}

/// Tells the native side how tall the bar on screen is, so the traffic
/// lights sit centred in it.
class _MacTitleBarInset extends StatefulWidget {
  const _MacTitleBarInset({required this.height, required this.child});

  final double height;
  final Widget child;

  @override
  State<_MacTitleBarInset> createState() => _MacTitleBarInsetState();
}

class _MacTitleBarInsetState extends State<_MacTitleBarInset> {
  /// Bars currently on screen, newest last. The newest one decides where the
  /// traffic lights go, so a bar that is replaced mid-transition can't leave
  /// them at its own height.
  static final List<_MacTitleBarInsetState> _mounted = [];

  static void _apply() {
    if (_mounted.isEmpty) return;
    unawaited(_setNativeTitleBarHeight(_mounted.last.widget.height));
  }

  @override
  void initState() {
    super.initState();
    _mounted.add(this);
    _apply();
  }

  @override
  void didUpdateWidget(_MacTitleBarInset oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.height != widget.height) _apply();
  }

  @override
  void dispose() {
    _mounted.remove(this);
    _apply();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => widget.child;
}

/// Wraps the whole app. While a stream fills the window ([immersive]) the
/// pages show no top bar, so this adds a slim dark one: still draggable,
/// with the window controls, and nothing else on top of the video.
class WindowChromeFrame extends StatelessWidget {
  const WindowChromeFrame({
    super.key,
    required this.immersive,
    required this.child,
  });

  final ValueListenable<bool> immersive;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    if (!mergedTitleBar) return child;
    return ValueListenableBuilder<bool>(
      valueListenable: immersive,
      builder: (context, immersive, child) {
        return ValueListenableBuilder<bool>(
          valueListenable: windowFullScreen,
          builder: (context, fullScreen, _) => Column(
            children: [
              if (immersive && !fullScreen) const _CompactTitleBar(),
              Expanded(child: child!),
            ],
          ),
        );
      },
      child: child,
    );
  }
}

class _CompactTitleBar extends StatelessWidget {
  const _CompactTitleBar();

  @override
  Widget build(BuildContext context) {
    final bar = Theme(
      data: ThemeData(
        brightness: Brightness.dark,
        colorScheme: ColorScheme.fromSeed(
          seedColor: Colors.indigo,
          brightness: Brightness.dark,
        ),
      ),
      child: Material(
        color: Colors.black,
        child: SizedBox(
          height: compactTitleBarHeight,
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              const Expanded(child: WindowDragArea(child: SizedBox.expand())),
              if (Platform.isWindows) const WindowCaptionButtons(),
            ],
          ),
        ),
      ),
    );
    if (!Platform.isMacOS) return bar;
    return _MacTitleBarInset(height: compactTitleBarHeight, child: bar);
  }
}

/// Minimise, maximise / restore and close, drawn the way Windows 11 draws
/// them (Segoe Fluent Icons glyphs, red close on hover). Close goes through
/// `windowManager.close()`, so close-to-tray (`setPreventClose`) still
/// applies.
class WindowCaptionButtons extends StatelessWidget {
  const WindowCaptionButtons({super.key});

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<bool>(
      valueListenable: windowMaximized,
      builder: (context, maximized, _) => Row(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _CaptionButton(
            glyph: '\uE921',
            tooltip: 'Minimize',
            onPressed: () => unawaited(windowManager.minimize()),
          ),
          _CaptionButton(
            glyph: maximized ? '\uE923' : '\uE922',
            tooltip: maximized ? 'Restore' : 'Maximize',
            onPressed: () => unawaited(_toggleMaximize()),
          ),
          _CaptionButton(
            glyph: '\uE8BB',
            tooltip: 'Close',
            isClose: true,
            onPressed: () => unawaited(windowManager.close()),
          ),
        ],
      ),
    );
  }
}

class _CaptionButton extends StatefulWidget {
  const _CaptionButton({
    required this.glyph,
    required this.tooltip,
    required this.onPressed,
    this.isClose = false,
  });

  final String glyph;
  final String tooltip;
  final VoidCallback onPressed;
  final bool isClose;

  @override
  State<_CaptionButton> createState() => _CaptionButtonState();
}

class _CaptionButtonState extends State<_CaptionButton> {
  bool _hovered = false;
  bool _pressed = false;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final dark = colors.brightness == Brightness.dark;
    Color background = Colors.transparent;
    Color foreground = colors.onSurface;
    if (widget.isClose && (_hovered || _pressed)) {
      background = _pressed ? const Color(0xFFB0281A) : const Color(0xFFC42B1C);
      foreground = Colors.white;
    } else if (_pressed) {
      background = (dark ? Colors.white : Colors.black).withValues(alpha: 0.06);
    } else if (_hovered) {
      background = (dark ? Colors.white : Colors.black).withValues(alpha: 0.09);
    }
    return Semantics(
      button: true,
      label: widget.tooltip,
      child: MouseRegion(
        onEnter: (_) => setState(() => _hovered = true),
        onExit: (_) => setState(() {
          _hovered = false;
          _pressed = false;
        }),
        child: GestureDetector(
          onTapDown: (_) => setState(() => _pressed = true),
          onTapCancel: () => setState(() => _pressed = false),
          onTap: () {
            setState(() => _pressed = false);
            widget.onPressed();
          },
          child: Container(
            width: 46,
            color: background,
            alignment: Alignment.center,
            child: Text(
              widget.glyph,
              style: TextStyle(
                fontFamily: 'Segoe Fluent Icons',
                fontFamilyFallback: const ['Segoe MDL2 Assets'],
                fontSize: 10,
                color: foreground,
              ),
            ),
          ),
        ),
      ),
    );
  }
}
