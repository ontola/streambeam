import 'dart:async';
import 'dart:io';
import 'dart:math' as math;

import 'package:clock/clock.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'decode_watchdog.dart';
import 'hdr_status.dart';
import 'gamepad_forwarder.dart';
import 'src/rust/api.dart';
import 'vk_keys.dart';
import 'remote_keyboard.dart';
import 'edge_follow.dart';
import 'touch_cursor.dart';

/// How single-finger drag maps to the remote mouse.
enum PointerMode {
  /// Finger position maps to a point on the PC screen (absolute).
  direct,

  /// Drag moves the cursor by delta, like a laptop trackpad (relative).
  trackpad,
}

/// Which screen edge the stream menu opens from.
enum MenuSide { left, right }

/// Streaming quality/latency trade-off, sent as part of `SessionRequest.video`
/// when (re)connecting. Only takes effect on connect — see
/// `_WatchPageState._changeStreamMode` in `main.dart`, which stops and
/// reconnects when the mode changes mid-stream.
///
/// The host's bitrate ceiling is `width * height * fps / 15` (see
/// `default_bitrate_bps` in `crates/host/src/encode.rs`), which makes
/// bits-per-frame proportional to resolution alone — fps cancels out of that
/// ratio. So resolution is the real quality lever; fps mostly trades latency
/// and total bandwidth, not per-frame detail.
enum StreamMode {
  /// Default. Android starts at up to 1080p/60 to reduce encode, Wi-Fi and
  /// decode load. Desktop viewers retain up to 4K at their refresh rate.
  game,

  /// Native resolution (maximizes bits-per-frame — see the class doc), fps
  /// capped lower since a game's fast reaction time isn't the point here.
  quality,

  /// Both resolution and fps capped hard, for metered connections or
  /// battery-constrained sessions.
  dataSaver,

  /// User-chosen resolution scale + fps (see `CustomStreamSettings`) instead
  /// of a fixed preset.
  custom;

  String get label => switch (this) {
    StreamMode.game => 'Game',
    StreamMode.quality => 'Quality',
    StreamMode.dataSaver => 'Data saver',
    StreamMode.custom => 'Custom',
  };

  String get description => switch (this) {
    StreamMode.game => 'Low latency, high frame rate',
    StreamMode.quality => 'Maximum detail (up to 4K), lower frame rate',
    StreamMode.dataSaver => 'Reduced resolution and frame rate',
    StreamMode.custom => 'Set your own resolution and frame rate',
  };

  IconData get icon => switch (this) {
    StreamMode.game => Icons.sports_esports_outlined,
    StreamMode.quality => Icons.high_quality_outlined,
    StreamMode.dataSaver => Icons.data_saver_off_outlined,
    StreamMode.custom => Icons.tune,
  };

  /// Longest-side request ceiling — matches `MAX_CLIENT_ENCODE_DIM` in
  /// `crates/host/src/server.rs`. Game/Quality/Custom size their request from
  /// this rather than from the *viewer's* display: the host clamps to its own
  /// native capture resolution, so a 4K host genuinely streams 4K even to a
  /// smaller viewer (the detail pays off on pinch-zoom, TeamViewer-style).
  static const int maxRequestDim = 3840;

  /// Apply this mode's caps to the device's real (width, height, fps).
  /// `dataSaver` and Android `game` only tighten the device's reported size;
  /// desktop `game`, `quality` and `custom` normalize to [maxRequestDim] — see
  /// `normalizeToRequestCeiling` below.
  /// `custom` ignores the preset logic entirely and uses `customSettings`
  /// instead (required whenever `this == StreamMode.custom`).
  (int, int, int) apply(
    int deviceWidth,
    int deviceHeight,
    int deviceFps, {
    CustomStreamSettings? customSettings,
    bool isAndroid = false,
  }) {
    int capLongestSide(int side, int maxLongest) {
      if (deviceWidth <= 0 || deviceHeight <= 0) return side;
      final longest = math.max(deviceWidth, deviceHeight);
      if (longest <= maxLongest) return side;
      return (side * maxLongest / longest).round();
    }

    // Scale the device size (aspect preserved) so its longest side is exactly
    // [maxRequestDim]. Scaling *down* matters as much as up: the request is
    // otherwise only as trustworthy as the viewer's self-reported size, and
    // this Mac double-counted `devicePixelRatio` on a 5K display and asked for
    // 10240x5760. Since the host clamps every request to its own 3840 ceiling,
    // every Custom slider position above ~37% then produced a byte-identical
    // stream — which is exactly what "the % slider does nothing" was
    // (diagnosed 2026-07-19 from Mancave's host.log). Normalizing first makes
    // the percentage mean something no matter how the viewer reports itself.
    // The request stays a cap, not a promise: the host never upscales its
    // capture, so a 1080p host still sends 1080p.
    (int, int) normalizeToRequestCeiling(int w, int h) {
      final longest = math.max(w, h);
      if (longest <= 0) return (w, h);
      final scale = maxRequestDim / longest;
      return ((w * scale).round(), (h * scale).round());
    }

    switch (this) {
      case StreamMode.game:
        // Uneven pacing and slow-feeling input were observed at 4K/120 on
        // the phone over Wi-Fi. Start Android at 1080p/60; Quality and Custom
        // still expose the higher resolutions/frame rates explicitly.
        if (isAndroid) {
          return (
            capLongestSide(deviceWidth, 1920),
            capLongestSide(deviceHeight, 1920),
            deviceFps.clamp(1, 60),
          );
        }
        final (gw, gh) = normalizeToRequestCeiling(deviceWidth, deviceHeight);
        return (gw, gh, deviceFps);
      case StreamMode.quality:
        final (w, h) = normalizeToRequestCeiling(deviceWidth, deviceHeight);
        return (w, h, deviceFps.clamp(1, 30));
      case StreamMode.dataSaver:
        return (
          capLongestSide(deviceWidth, 1280),
          capLongestSide(deviceHeight, 1280),
          deviceFps.clamp(1, 24),
        );
      case StreamMode.custom:
        final settings = customSettings ?? const CustomStreamSettings();
        final (w, h) = normalizeToRequestCeiling(deviceWidth, deviceHeight);
        return (
          (w * settings.resolutionScale).round(),
          (h * settings.resolutionScale).round(),
          settings.maxFps.clamp(1, 120),
        );
    }
  }
}

/// User-chosen values for `StreamMode.custom`. `resolutionScale` is a
/// fraction of the request ceiling (the device's size normalized to
/// `StreamMode.maxRequestDim`, aspect preserved — 100% asks for up to 4K
/// and the host clamps to its native capture size), not an absolute size,
/// so it can never produce something the encoder considers invalid and
/// stays meaningful across different devices/orientations.
class CustomStreamSettings {
  const CustomStreamSettings({this.resolutionScale = 1.0, this.maxFps = 60});

  final double resolutionScale;
  final int maxFps;

  CustomStreamSettings copyWith({double? resolutionScale, int? maxFps}) =>
      CustomStreamSettings(
        resolutionScale: resolutionScale ?? this.resolutionScale,
        maxFps: maxFps ?? this.maxFps,
      );
}

/// Corner the floating menu button snaps to on mouse-first platforms.
enum _MenuCorner { topLeft, topRight, bottomLeft, bottomRight }

/// Fullscreen stream viewer: pinch-zoom, two-finger pan, edge-drag menu.
///
/// Shared by every platform — the caller injects the platform's [video]
/// widget (AndroidView on Android, a Flutter [Texture] on desktop) and
/// declares its capabilities; everything else (menu, diagnostics, gestures,
/// overlays) is one implementation. Don't fork this per platform.
class StreamPlayerScreen extends StatefulWidget {
  const StreamPlayerScreen({
    required this.status,
    required this.statusIsError,
    required this.isStreaming,
    required this.aspectRatio,
    required this.streamWidth,
    required this.streamHeight,
    required this.video,
    required this.onStop,
    required this.streamMode,
    required this.onStreamModeChanged,
    required this.customSettings,
    required this.onCustomSettingsChanged,
    required this.onCustomSettingsCommitted,
    required this.onDisplayChanged,
    this.inputSupported = true,
    this.hostAcceptsTouch = false,
    this.touchControls = true,
    this.upscaleSupported = false,
    this.upscaleActive = false,
    this.onToggleUpscale,
    this.probeDecodeHealth,
    this.probeHdrStatus,
    this.hdrSupported = false,
    this.hdrEnabled = false,
    this.onHdrEnabledChanged,
    this.hostPlatform = '',
    super.key,
  });

  final String? status;
  final bool statusIsError;
  final bool isStreaming;
  final double aspectRatio;
  final int streamWidth;
  final int streamHeight;

  /// The platform's video surface, sized/positioned by this screen.
  final Widget video;
  final VoidCallback onStop;
  final StreamMode streamMode;
  final ValueChanged<StreamMode> onStreamModeChanged;
  final CustomStreamSettings customSettings;
  final ValueChanged<CustomStreamSettings> onCustomSettingsChanged;
  final VoidCallback onCustomSettingsCommitted;

  /// Reconnect after [selectPlaybackDisplay] updates the next session request.
  final VoidCallback onDisplayChanged;

  /// Whether this build can capture & send input to the host at all.
  /// False skips the input layers entirely.
  final bool inputSupported;

  /// Whether the host accepts native full-state touch contacts.
  final bool hostAcceptsTouch;

  /// Whether the primary pointer is touch (phone). False (desktop mouse)
  /// hides the touch-only UI (pointer-mode picker, keyboard, edge-drag
  /// zone) and shows a menu button instead; mouse events always map
  /// directly (hover moves, real button press/release, wheel scroll).
  final bool touchControls;

  /// GPU upscaling (MetalFX on macOS): shown in the menu when supported.
  final bool upscaleSupported;
  final bool upscaleActive;
  final VoidCallback? onToggleUpscale;

  /// Host OS from mDNS (`windows`/`macos`/`android`/…), empty for hosts that
  /// predate the `os` TXT key. Gates OS-specific actions like Ctrl+Alt+Del.
  final String hostPlatform;

  /// Reads the platform decoder's counters, when the platform provides them.
  ///
  /// Frames arriving is *not* evidence of a picture: `playbackFramesRendered`
  /// counts what the wire delivered, so every historical black screen showed
  /// this screen's "streaming" state over a black texture. Only the decoder can
  /// tell the difference — see [DecodeWatchdog]. Null on platforms that don't
  /// implement it yet (Windows, Android), which simply disables the check.
  final Future<DecodeHealth?> Function()? probeDecodeHealth;

  /// Asks the native EDR layer whether HDR frames are reaching the screen, and
  /// what headroom the display granted. Null when the stream isn't HDR — the
  /// menu then says nothing about HDR at all, rather than something reassuring
  /// and untrue.
  final Future<HdrStatus?> Function()? probeHdrStatus;

  /// Whether this device can display HDR at all (hardware AV1 decode plus an
  /// EDR-capable screen). False hides the toggle rather than offering a switch
  /// that cannot do anything.
  final bool hdrSupported;
  final bool hdrEnabled;
  final ValueChanged<bool>? onHdrEnabledChanged;

  @override
  State<StreamPlayerScreen> createState() => _StreamPlayerScreenState();
}

class _StreamPlayerScreenState extends State<StreamPlayerScreen>
    with SingleTickerProviderStateMixin, WidgetsBindingObserver {
  static const _openThreshold = 48.0;
  static const _hintPeek = 72.0;

  /// Extra slide-off so shadows / sub-pixel rounding don't peek at the edge.
  static const _hideSlack = 32.0;

  double _menuWidthFor(double screenW) => (screenW * 0.78).clamp(220.0, 300.0);

  double get _menuWidth => _menuWidthFor(MediaQuery.sizeOf(context).width);

  // Single source of truth for which edge the panel anchors to — kept in
  // sync with the floating button's corner by `_snapMenuButton` (a left
  // corner also anchors the panel left), and with touch edge-drags by
  // `_onEdgeDragStart`.
  bool get _menuOnLeft => _panelSide == MenuSide.left;

  /// Width of the right-edge zone that opens the menu (~14% of screen, 64–96 logical px).
  double _edgeGrabFor(double screenW) => (screenW * 0.14).clamp(64.0, 96.0);

  final _transformController = TransformationController();
  final _controllerActivity = ValueNotifier<int>(0);
  late final AnimationController _hintController;
  late final Animation<double> _hintPeekAnim;

  /// Which edge the menu last opened from, in this app session — carried
  /// across reconnects (a new `StreamPlayerScreen` instance each time) via a
  /// `static` rather than persisted to disk, so the hint peek on the next
  /// connect knows where the user actually swiped from last, without
  /// needing to plumb it through `main.dart`'s state.
  static MenuSide _lastMenuSide = MenuSide.right;

  /// Whether touch platforms show the floating menu button. Static so the
  /// choice sticks across streams for the app's lifetime (same pattern as
  /// [_lastMenuSide]); mouse platforms ignore it — hiding their only way
  /// into the menu would lock them out.
  static bool _touchMenuButtonEnabled = true;

  /// Whether received stream audio plays. Static for the same reason as
  /// [_touchMenuButtonEnabled]: the choice sticks across streams (including
  /// the automatic reconnects a quality change triggers), mirroring the
  /// Rust-side global mute flag.
  static bool _soundEnabled = true;

  double _menuDrag = 0;
  bool _menuOpen = false;

  /// Where the floating menu button lives (mouse-first platforms). Left
  /// corners also anchor the slide-in panel to the left edge.
  _MenuCorner _menuCorner = _MenuCorner.topRight;

  /// Button position while it's being dragged between corners.
  Offset? _buttonDragPos;
  bool _edgeDragActive = false;
  bool _hintPlayed = false;
  MenuSide _panelSide = _lastMenuSide;
  bool _keyboardOpen = false;
  bool _hasVideo = false;
  bool _videoTimedOut = false;
  bool _videoStalled = false;
  bool _negotiatedTouch = false;
  bool get _hostUsesTouch => switch (widget.hostPlatform) {
    'android' => true,
    'windows' || 'macos' => false,
    _ => widget.hostAcceptsTouch || _negotiatedTouch,
  };
  final _decodeWatchdog = DecodeWatchdog();

  /// The watchdog's user-facing message, null while the decode path is healthy
  /// (or unmonitored).
  String? _decodeWarning;
  bool _decodeProbeInFlight = false;
  bool _hdrProbeInFlight = false;

  /// The EDR layer's own account of the HDR picture, null when not streaming
  /// HDR or before the first report arrives.
  String? _hdrLine;
  final _watchClock = Stopwatch();
  DateTime? _streamStartedAt;
  DateTime? _lastVideoFrameAt;
  BigInt _lastRenderedFrames = BigInt.zero;
  Timer? _videoPoll;
  Timer? _diagPoll;
  bool _panEnabled = false;
  bool _multiTouchSession = false;
  PointerMode _pointerMode = PointerMode.trackpad;
  final _liveDiagListenable = ValueNotifier(const _LiveDiagnostics());
  int _decodedWidth = 0;
  int _decodedHeight = 0;
  int _diagLastBytes = 0;
  int _diagLastFrames = 0;
  DateTime? _diagLastSampleAt;

  /// Physical-keyboard forwarding (mouse-first platforms): focus node that
  /// captures keys while streaming, and the VKs currently held remotely so
  /// they can be released if capture stops mid-press (no stuck keys).
  final _streamKeyFocus = FocusNode(debugLabel: 'stream-keys');
  final _pressedVks = <int>{};

  /// Keys keep forwarding with the docked sidebar open — it sits beside the
  /// video, not over it.
  bool get _keyForwardingActive =>
      widget.inputSupported &&
      !widget.touchControls &&
      widget.isStreaming &&
      _hasVideo &&
      !_keyboardOpen;

  KeyEventResult _onStreamKeyEvent(FocusNode node, KeyEvent event) {
    if (!_keyForwardingActive) return KeyEventResult.ignored;
    final vk = vkForLogicalKey(event.logicalKey);
    if (vk == null) return KeyEventResult.ignored;
    if (event is KeyDownEvent || event is KeyRepeatEvent) {
      _pressedVks.add(vk);
      sendKey(vk: vk, down: true);
    } else if (event is KeyUpEvent) {
      _pressedVks.remove(vk);
      sendKey(vk: vk, down: false);
    }
    return KeyEventResult.handled;
  }

  /// Release every remotely-held key (capture stopping must not strand a
  /// pressed modifier on the host).
  void _releaseAllKeys() {
    for (final vk in _pressedVks) {
      sendKey(vk: vk, down: false);
    }
    _pressedVks.clear();
  }

  bool get _showStatusOverlay =>
      !widget.isStreaming && (widget.statusIsError || widget.status != null);

  NoPictureReason? get _noPicture => noPictureReason(
    decodeWarning: _decodeWarning,
    videoStalled: _videoStalled,
    videoTimedOut: _videoTimedOut,
    hasVideo: _hasVideo,
  );

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    // Re-sync the Rust mute flag with the sticky Dart choice (they can
    // drift after a hot restart).
    setAudioMuted(muted: !_soundEnabled);
    if (Platform.isAndroid) {
      SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky);
    }
    _transformController.addListener(_onTransformChanged);
    _hintController = AnimationController(
      vsync: this,
      duration: const Duration(milliseconds: 1300),
    );
    _hintPeekAnim = TweenSequence<double>([
      TweenSequenceItem(
        tween: Tween(
          begin: 0.0,
          end: _hintPeek,
        ).chain(CurveTween(curve: Curves.easeOutCubic)),
        weight: 38,
      ),
      TweenSequenceItem(
        tween: Tween(
          begin: _hintPeek,
          end: 0.0,
        ).chain(CurveTween(curve: Curves.easeInCubic)),
        weight: 62,
      ),
    ]).animate(_hintController);
    _hintController.addListener(_onHintTick);
    _hintController.addStatusListener(_onHintStatus);
    // The screen can mount with the stream already live (desktop connects
    // before showing the player) — didUpdateWidget won't fire for that.
    if (widget.isStreaming) {
      _hintPlayed = true;
      if (widget.touchControls) _hintController.forward(from: 0);
      _beginVideoWatch();
      _beginDiagnostics();
    }
  }

  void _onHintStatus(AnimationStatus status) {
    if (status == AnimationStatus.completed ||
        status == AnimationStatus.dismissed) {
      if (_menuDrag != 0 && !_menuOpen && !_edgeDragActive && mounted) {
        setState(() => _menuDrag = 0);
      }
    }
  }

  void _onHintTick() {
    if (!_hintController.isAnimating || _edgeDragActive || _menuOpen) return;
    final v = _hintPeekAnim.value < 0.5 ? 0.0 : _hintPeekAnim.value;
    if ((_menuDrag - v).abs() > 0.5) {
      setState(() => _menuDrag = v);
    }
  }

  @override
  void didUpdateWidget(StreamPlayerScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.isStreaming && !oldWidget.isStreaming && !_hintPlayed) {
      _hintPlayed = true;
      _panelSide = _lastMenuSide;
      // The peek hint only makes sense for the touch overlay; the docked
      // sidebar (mouse) opens via the menu button instead.
      if (widget.touchControls) _hintController.forward(from: 0);
    }
    if (widget.isStreaming && !oldWidget.isStreaming) {
      _beginVideoWatch();
      _beginDiagnostics();
    } else if (!widget.isStreaming && oldWidget.isStreaming) {
      _endVideoWatch();
      _endDiagnostics();
      _releaseAllKeys();
    }
  }

  void _beginVideoWatch() {
    _hasVideo = false;
    _videoTimedOut = false;
    _videoStalled = false;
    _decodeWarning = null;
    _hdrLine = null;
    _decodeWatchdog.reset();
    _watchClock
      ..reset()
      ..start();
    _streamStartedAt = clock.now();
    _lastVideoFrameAt = _streamStartedAt;
    _lastRenderedFrames = playbackFramesRendered();
    _videoPoll?.cancel();
    _videoPoll = Timer.periodic(const Duration(milliseconds: 400), (_) {
      if (!mounted || !widget.isStreaming) return;
      final now = clock.now();
      final frames = playbackFramesRendered();
      final advanced = frames > _lastRenderedFrames;
      // The player can mount before Rust resets the previous session's
      // counter. Always rebase on the latest sample, including a decrease:
      // otherwise a healthy reconnect looks stalled until it has rendered
      // more frames than the entire previous session.
      _lastRenderedFrames = frames;
      if (advanced) {
        _lastVideoFrameAt = now;
      }
      if (advanced && (!_hasVideo || _videoStalled)) {
        setState(() {
          _hasVideo = true;
          _videoTimedOut = false;
          _videoStalled = false;
        });
      }
      final started = _streamStartedAt;
      if (!_videoTimedOut &&
          !_hasVideo &&
          started != null &&
          now.difference(started) > const Duration(seconds: 12)) {
        setState(() => _videoTimedOut = true);
      }
      final lastFrame = _lastVideoFrameAt;
      if (_hasVideo &&
          !_videoStalled &&
          lastFrame != null &&
          now.difference(lastFrame) > const Duration(seconds: 5)) {
        setState(() => _videoStalled = true);
      }
      unawaited(_pollDecodeHealth());
      unawaited(_pollHdrStatus());
    });
  }

  /// Ask the platform decoder whether the frames we forwarded became pixels.
  /// Silent on any error: a missing `health` implementation must never affect
  /// playback.
  Future<void> _pollDecodeHealth() async {
    final probe = widget.probeDecodeHealth;
    if (probe == null || _decodeProbeInFlight) return;
    _decodeProbeInFlight = true;
    try {
      final health = await probe();
      if (!mounted || !widget.isStreaming || health == null) return;
      _decodeWatchdog.sample(health, _watchClock.elapsed);
      final message = _decodeWatchdog.message;
      if (message != _decodeWarning) {
        setState(() => _decodeWarning = message);
      }
    } catch (_) {
      // Unimplemented on this platform, or the decoder went away mid-call.
    } finally {
      _decodeProbeInFlight = false;
    }
  }

  /// Ask the EDR layer what it is really doing. Same contract as the decode
  /// probe: silent on any error, and never able to affect playback.
  Future<void> _pollHdrStatus() async {
    final probe = widget.probeHdrStatus;
    if (probe == null || _hdrProbeInFlight) return;
    _hdrProbeInFlight = true;
    try {
      final status = await probe();
      if (!mounted || status == null) return;
      final line = hdrStatusLine(status);
      if (line != _hdrLine) setState(() => _hdrLine = line);
    } catch (_) {
      // No HDR layer on this platform.
    } finally {
      _hdrProbeInFlight = false;
    }
  }

  void _endVideoWatch() {
    _videoPoll?.cancel();
    _videoPoll = null;
    _streamStartedAt = null;
    _lastVideoFrameAt = null;
    _lastRenderedFrames = BigInt.zero;
    _hasVideo = false;
    _videoTimedOut = false;
    _videoStalled = false;
    _decodeWarning = null;
    _hdrLine = null;
    _decodeWatchdog.reset();
    _watchClock.stop();
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed && widget.isStreaming) {
      // Timers pause while Android sleeps. Give a resumed decoder/Surface a
      // short chance to produce again instead of declaring the whole sleep
      // interval a live-stream stall on the first resumed timer tick.
      _lastRenderedFrames = playbackFramesRendered();
      _lastVideoFrameAt = clock.now();
    }
  }

  void _beginDiagnostics() {
    _diagPoll?.cancel();
    _diagPoll = null;
    _liveDiagListenable.value = const _LiveDiagnostics();
    _diagLastBytes = 0;
    _diagLastFrames = 0;
    _diagLastSampleAt = null;
    _syncDiagnosticsPoll();
  }

  void _endDiagnostics() {
    _diagPoll?.cancel();
    _diagPoll = null;
    _liveDiagListenable.value = const _LiveDiagnostics();
  }

  void _syncDiagnosticsPoll() {
    if (!widget.isStreaming) {
      _diagPoll?.cancel();
      _diagPoll = null;
      return;
    }
    if (_diagPoll != null) return;
    _updateDiagnostics();
    _diagPoll = Timer.periodic(const Duration(milliseconds: 500), (_) {
      _updateDiagnostics();
    });
  }

  void _updateDiagnostics() {
    if (!mounted || !widget.isStreaming) return;
    final snap = playbackDiagnostics();
    // SessionAccept arrives after this player mounts. Reading the capability
    // only in the parent build leaves Android in mouse/trackpad mode forever.
    final touch = playbackHostAcceptsTouch();
    if (touch != _negotiatedTouch) {
      setState(() => _negotiatedTouch = touch);
    }
    final now = DateTime.now();
    var bytesPerSec = _liveDiagListenable.value.bytesPerSec;
    var renderFps = _liveDiagListenable.value.renderFps;
    final bytes = snap.bytesReceived.toInt();
    final frames = snap.framesRendered.toInt();
    final sampleAt = _diagLastSampleAt;
    if (sampleAt != null) {
      final elapsed = now.difference(sampleAt).inMilliseconds / 1000.0;
      if (elapsed >= 0.25) {
        bytesPerSec = (bytes - _diagLastBytes) / elapsed;
        renderFps = (frames - _diagLastFrames) / elapsed;
        _diagLastBytes = bytes;
        _diagLastFrames = frames;
        _diagLastSampleAt = now;
      }
    } else {
      _diagLastBytes = bytes;
      _diagLastFrames = frames;
      _diagLastSampleAt = now;
    }

    final width = snap.width > 0 ? snap.width : widget.streamWidth;
    final height = snap.height > 0 ? snap.height : widget.streamHeight;
    if (width > 0 &&
        height > 0 &&
        (width != _decodedWidth || height != _decodedHeight)) {
      setState(() {
        _decodedWidth = width;
        _decodedHeight = height;
      });
    }
    final next = _LiveDiagnostics(
      width: width,
      height: height,
      targetFps: snap.fps,
      renderFps: renderFps,
      codec: snap.codec,
      bytesPerSec: bytesPerSec,
      networkRttMs: snap.networkRttUs.toDouble() / 1000.0,
    );
    if (next != _liveDiagListenable.value) {
      _liveDiagListenable.value = next;
    }
  }

  void _onTransformChanged() {
    final scale = _transformController.value.getMaxScaleOnAxis();
    final pan = scale > 1.01;
    if (pan != _panEnabled && mounted) {
      setState(() => _panEnabled = pan);
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    _videoPoll?.cancel();
    _diagPoll?.cancel();
    _hintController.removeListener(_onHintTick);
    _hintController.removeStatusListener(_onHintStatus);
    _hintController.dispose();
    _transformController.removeListener(_onTransformChanged);
    // Restore the system bars (back/home) when leaving the fullscreen player.
    if (Platform.isAndroid) {
      SystemChrome.setEnabledSystemUIMode(
        SystemUiMode.manual,
        overlays: SystemUiOverlay.values,
      );
    }
    _transformController.dispose();
    _controllerActivity.dispose();
    _liveDiagListenable.dispose();
    _releaseAllKeys();
    _streamKeyFocus.dispose();
    super.dispose();
  }

  void _closeMenu() {
    _hintController.stop();
    setState(() {
      _menuOpen = false;
      _menuDrag = 0;
    });
    _syncDiagnosticsPoll();
    if (!widget.touchControls) _streamKeyFocus.requestFocus();
  }

  void _openKeyboard() {
    _closeMenu();
    _releaseAllKeys();
    setState(() => _keyboardOpen = true);
  }

  void _closeKeyboard() {
    setState(() => _keyboardOpen = false);
    if (!widget.touchControls) _streamKeyFocus.requestFocus();
  }

  void _handleStop() {
    _closeMenu();
    _closeKeyboard();
    widget.onStop();
  }

  void _onEdgeDragStart(DragStartDetails details) {
    final screenW = MediaQuery.sizeOf(context).width;
    final grab = _edgeGrabFor(screenW);
    final fromRightEdge = details.globalPosition.dx >= screenW - grab;
    final fromLeftEdge = details.globalPosition.dx <= grab;
    final continuing = _menuOpen || _menuDrag > 0;
    if (fromRightEdge || fromLeftEdge || continuing) {
      // Only re-decide which side this drag belongs to when it's a fresh
      // open gesture starting right at an edge — a drag continuing an
      // already-open (or already-dragging) menu can touch down anywhere on
      // the scrim, which says nothing about which side the panel is on.
      // `grab` is 0 on mouse-first platforms (no touch edge zone — opening
      // there is via the floating button), so `fromRightEdge`/`fromLeftEdge`
      // only ever fire in that mode when `continuing`, which is what we want.
      if (!continuing) {
        _panelSide = fromLeftEdge ? MenuSide.left : MenuSide.right;
      }
      _hintController.stop();
      _edgeDragActive = true;
    }
  }

  void _onEdgeDragUpdate(DragUpdateDetails details) {
    if (!_edgeDragActive) return;
    setState(() {
      final base = _menuOpen ? _menuWidth : _menuDrag;
      // A right-side panel opens by dragging left (negative dx); a
      // left-side panel is the mirror image — dragging right (positive dx).
      final opening = _panelSide == MenuSide.right
          ? -details.delta.dx
          : details.delta.dx;
      _menuDrag = (base + opening).clamp(0.0, _menuWidth);
      if (_menuOpen && _menuDrag < _menuWidth) {
        _menuOpen = false;
      }
    });
  }

  void _onEdgeDragEnd(DragEndDetails details) {
    if (!_edgeDragActive) return;
    _edgeDragActive = false;
    final velocity = details.primaryVelocity ?? 0;
    final flingOpen = _panelSide == MenuSide.right
        ? velocity < -250
        : velocity > 250;
    final flingClose = _panelSide == MenuSide.right
        ? velocity > 250
        : velocity < -250;
    final shouldOpen = !flingClose && (_menuDrag > _openThreshold || flingOpen);
    setState(() {
      _menuOpen = shouldOpen;
      _menuDrag = 0;
    });
    if (shouldOpen) {
      _lastMenuSide = _panelSide;
      _releaseAllKeys();
    }
    _syncDiagnosticsPoll();
  }

  double get _menuVisibleWidth => _menuOpen ? _menuWidth : _menuDrag;

  /// Distance the panel sits off *its own* edge (left or right, per
  /// `_panelSide` — applied with the correct sign where this is used).
  double get _menuSlideOff {
    if (_menuOpen) return 0;
    final visible = _menuDrag;
    if (visible <= 0) return _menuWidth + _hideSlack;
    return _menuWidth - visible;
  }

  /// Overlay mode only (touch): the docked sidebar never covers the video,
  /// so it neither blocks the pointer nor needs a scrim.
  bool get _menuBlocksPointer =>
      widget.touchControls &&
      (_menuOpen ||
          _edgeDragActive ||
          (_menuVisibleWidth > 12 && !_hintController.isAnimating));

  bool get _showMenuScrim =>
      widget.touchControls &&
      (_menuVisibleWidth > 20 || _edgeDragActive) &&
      !_hintController.isAnimating;

  // Drag handle only — don't wrap the whole menu or taps won't reach it.
  Widget _menuDragHandle() => GestureDetector(
    behavior: HitTestBehavior.opaque,
    onHorizontalDragStart: _onEdgeDragStart,
    onHorizontalDragUpdate: _onEdgeDragUpdate,
    onHorizontalDragEnd: _onEdgeDragEnd,
    child: const SizedBox(width: 20),
  );

  Widget _menuContent() => _buildMenuPanel(anchorLeft: _menuOnLeft);

  /// Floating menu button (mouse-first platforms): tap opens the panel,
  /// drag snaps it to any corner — a left corner also moves the panel to
  /// the left edge. One stable Positioned so the drag gesture survives
  /// position updates.
  Widget _buildMenuButton(Size viewport) {
    const buttonSize = 48.0;
    const inset = 10.0;
    final pad = MediaQuery.paddingOf(context);
    final drag = _buttonDragPos;
    final hasLeftCutout = pad.left > 0;
    final hasRightCutout = pad.right > 0;

    final double left;
    final double top;
    if (drag != null) {
      left = (drag.dx - buttonSize / 2).clamp(0.0, viewport.width - buttonSize);
      top = (drag.dy - buttonSize / 2).clamp(0.0, viewport.height - buttonSize);
    } else {
      left = _menuOnLeft
          ? (hasLeftCutout ? 0 : inset)
          : viewport.width - buttonSize - (hasRightCutout ? 0 : inset);
      top =
          (_menuCorner == _MenuCorner.topLeft ||
              _menuCorner == _MenuCorner.topRight)
          ? inset + pad.top
          : viewport.height - buttonSize - inset - pad.bottom;
    }

    return Positioned(
      left: left,
      top: top,
      width: buttonSize,
      height: buttonSize,
      child: GestureDetector(
        onPanStart: (d) => setState(() => _buttonDragPos = d.globalPosition),
        onPanUpdate: (d) => setState(() => _buttonDragPos = d.globalPosition),
        onPanEnd: (_) => _snapMenuButton(viewport),
        onPanCancel: () => _snapMenuButton(viewport),
        child: Opacity(
          opacity: drag != null ? 1.0 : 0.75,
          child: IconButton.filledTonal(
            tooltip: 'Menu (drag to move)',
            icon: const Icon(Icons.menu),
            onPressed: () {
              setState(() {
                _menuOpen = true;
                _menuDrag = 0;
              });
              _releaseAllKeys();
              _syncDiagnosticsPoll();
            },
          ),
        ),
      ),
    );
  }

  void _snapMenuButton(Size viewport) {
    final pos = _buttonDragPos;
    if (pos == null) return;
    final onLeft = pos.dx < viewport.width / 2;
    final onTop = pos.dy < viewport.height / 2;
    setState(() {
      _menuCorner = onTop
          ? (onLeft ? _MenuCorner.topLeft : _MenuCorner.topRight)
          : (onLeft ? _MenuCorner.bottomLeft : _MenuCorner.bottomRight);
      _buttonDragPos = null;
      // Keep the touch edge-drag panel's side concept (`_panelSide`) and the
      // mouse-first floating button's corner in sync — a left corner should
      // also anchor the slide-in panel to the left edge, same as dragging in
      // from the left edge does on touch.
      _panelSide = onLeft ? MenuSide.left : MenuSide.right;
    });
  }

  /// The side panel content — the single builder shared by the touch
  /// overlay (`_menuContent`) and the docked (mouse) sidebar, so the two
  /// presentations can't drift apart.
  Widget _buildMenuPanel({required bool anchorLeft, VoidCallback? onClose}) {
    return ValueListenableBuilder<_LiveDiagnostics>(
      valueListenable: _liveDiagListenable,
      builder: (context, liveDiag, _) => _StreamMenu(
        diagnostics: liveDiag,
        showDiagnostics: widget.isStreaming,
        touchControls: widget.inputSupported && widget.touchControls,
        nativeTouch: _hostUsesTouch,
        anchorLeft: anchorLeft,
        onClose: onClose,
        menuButtonEnabled: _touchMenuButtonEnabled,
        // Only touch may hide the button — edge-swipe remains its way in.
        onMenuButtonEnabledChanged: widget.touchControls
            ? (on) => setState(() => _touchMenuButtonEnabled = on)
            : null,
        pointerMode: _pointerMode,
        onPointerModeChanged: (mode) {
          setState(() {
            _pointerMode = mode;
            _multiTouchSession = false;
          });
        },
        streamMode: widget.streamMode,
        onStreamModeChanged: widget.onStreamModeChanged,
        customSettings: widget.customSettings,
        onCustomSettingsChanged: widget.onCustomSettingsChanged,
        onCustomSettingsCommitted: widget.onCustomSettingsCommitted,
        displays: playbackDisplays(),
        selectedDisplayId: selectedPlaybackDisplay(),
        onDisplayChanged: (id) {
          selectPlaybackDisplay(id: id);
          widget.onDisplayChanged();
        },
        hdrStatus: _hdrLine,
        hdrSupported: widget.hdrSupported,
        hdrEnabled: widget.hdrEnabled,
        onHdrEnabledChanged: widget.onHdrEnabledChanged,
        upscaleSupported: widget.upscaleSupported,
        upscaleActive: widget.upscaleActive,
        onToggleUpscale: widget.onToggleUpscale,
        soundEnabled: _soundEnabled,
        onSoundEnabledChanged: (on) {
          setState(() => _soundEnabled = on);
          setAudioMuted(muted: !on);
        },
        clipboardSyncEnabled: readClipboardSync(),
        onClipboardSyncChanged: (on) {
          try {
            setClipboardSyncEnabled(on_: on);
          } catch (_) {}
          setState(() {});
        },
        onStop: _handleStop,
        onKeyboard: _openKeyboard,
        onSleepHost: _handleSleepHost,
        hostIsWindows: widget.hostPlatform == 'windows',
      ),
    );
  }

  void _handleSleepHost() {
    // The host acks best-effort and suspends; the connection dying right
    // after is the expected outcome — the normal stream-teardown path
    // returns the user to the device list, where the Wake button lives.
    requestHostPower(hibernate: false);
    setState(() {});
  }

  /// Docked sidebar (mouse platforms): pushes the video aside instead of
  /// overlaying it, so it can stay open while playing.
  Widget _buildDockedMenu() {
    final menuW = _menuWidth;
    return ClipRect(
      child: AnimatedContainer(
        duration: const Duration(milliseconds: 180),
        curve: Curves.easeOutCubic,
        width: _menuOpen ? menuW : 0,
        child: OverflowBox(
          // Pin the panel to its screen-edge side so the width animation
          // reads as a slide-in.
          alignment: _menuOnLeft ? Alignment.centerRight : Alignment.centerLeft,
          minWidth: menuW,
          maxWidth: menuW,
          child: _buildMenuPanel(anchorLeft: _menuOnLeft, onClose: _closeMenu),
        ),
      ),
    );
  }

  Size _fitVideoSize(Size viewport) {
    final ratio = _decodedWidth > 0 && _decodedHeight > 0
        ? _decodedWidth / _decodedHeight
        : widget.aspectRatio;
    if (ratio <= 0 || !ratio.isFinite) {
      return viewport;
    }
    final viewportRatio = viewport.width / viewport.height;
    if (viewportRatio > ratio) {
      final height = viewport.height;
      return Size(height * ratio, height);
    }
    final width = viewport.width;
    return Size(width, width / ratio);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final noPicture = _noPicture;

    return PopScope(
      canPop: false,
      onPopInvokedWithResult: (didPop, result) {
        if (didPop) return;
        if (_keyboardOpen) {
          _closeKeyboard();
          return;
        }
        if (_menuOpen || _menuDrag > 0) {
          _closeMenu();
          return;
        }
        _handleStop();
      },
      child: Material(
        color: Colors.black,
        // Physical-keyboard capture (mouse-first platforms): keys go to the
        // host while streaming; the menu/keyboard overlays release focus.
        child: Focus(
          focusNode: _streamKeyFocus,
          autofocus: !widget.touchControls,
          onKeyEvent: _onStreamKeyEvent,
          // Mouse platforms dock the menu beside the video (it reflows);
          // touch keeps the slide-over overlay inside the Stack below.
          child: Row(
            children: [
              if (!widget.touchControls && _menuOnLeft) _buildDockedMenu(),
              Expanded(
                child: LayoutBuilder(
                  builder: (context, constraints) {
                    final viewport = Size(
                      constraints.maxWidth,
                      constraints.maxHeight,
                    );
                    final videoSize = _fitVideoSize(viewport);
                    final videoRect = Rect.fromLTWH(
                      (viewport.width - videoSize.width) / 2,
                      (viewport.height - videoSize.height) / 2,
                      videoSize.width,
                      videoSize.height,
                    );
                    final menuSlide = _menuSlideOff;
                    // Mouse-first platforms get a menu button instead of the
                    // right-edge drag zone (which would swallow clicks near it).
                    final edgeGrab = widget.touchControls
                        ? _edgeGrabFor(constraints.maxWidth)
                        : 0.0;
                    final showStreamInput =
                        widget.inputSupported &&
                        widget.isStreaming &&
                        _hasVideo &&
                        !_videoStalled &&
                        !_menuBlocksPointer &&
                        !_keyboardOpen;
                    final mouseControlEnabled = showStreamInput;

                    return Stack(
                      clipBehavior: Clip.hardEdge,
                      fit: StackFit.expand,
                      children: [
                        // Keep the native Android video surface in the same
                        // widget subtree before and after the first decoded
                        // frame. Reparenting a PlatformView while MediaCodec
                        // is rendering can invalidate its Surface and abort
                        // the decoder with UNKNOWN_ERROR.
                        if (widget.inputSupported)
                          StreamInputLayer(
                            key: const ValueKey('stream-input'),
                            videoRect: videoRect,
                            transformController: _transformController,
                            controllerActivity: _controllerActivity,
                            videoSize: videoSize,
                            refWidth: _decodedWidth > 0
                                ? _decodedWidth
                                : widget.streamWidth,
                            refHeight: _decodedHeight > 0
                                ? _decodedHeight
                                : widget.streamHeight,
                            mode: _pointerMode,
                            screenEdgeGrab: edgeGrab,
                            mouseControlEnabled: mouseControlEnabled,
                            hostAcceptsTouch: _hostUsesTouch,
                            multiTouchSession: _multiTouchSession,
                            onMultiTouchSessionChanged: (active) {
                              if (_multiTouchSession != active) {
                                setState(() => _multiTouchSession = active);
                              }
                            },
                            // Being an ancestor (instead of a transparent sibling
                            // above the video) lets InteractiveViewer receive the
                            // very first pointer too, making pinch recognition
                            // reliable while the raw listener still forwards
                            // one-finger input.
                            child: InteractiveViewer(
                              transformationController: _transformController,
                              minScale: 1,
                              maxScale: 4,
                              scaleEnabled:
                                  widget.touchControls && !_hostUsesTouch,
                              panEnabled:
                                  !_hostUsesTouch &&
                                  _panEnabled &&
                                  _multiTouchSession,
                              clipBehavior: Clip.none,
                              // Fill the viewport so a pinch can begin in
                              // letterbox space above or below the video.
                              child: Center(
                                child: SizedBox(
                                  width: videoSize.width,
                                  height: videoSize.height,
                                  child: widget.video,
                                ),
                              ),
                            ),
                          )
                        else
                          Center(
                            child: SizedBox(
                              width: videoSize.width,
                              height: videoSize.height,
                              child: InteractiveViewer(
                                transformationController: _transformController,
                                minScale: 1,
                                maxScale: 4,
                                // Local pinch-zoom is a touch affordance. On mouse
                                // platforms InteractiveViewer would claim scroll
                                // events for zooming — they must reach the input
                                // layer as remote wheel input instead.
                                scaleEnabled: widget.touchControls,
                                panEnabled: _panEnabled && _multiTouchSession,
                                clipBehavior: Clip.none,
                                child: SizedBox(
                                  width: videoSize.width,
                                  height: videoSize.height,
                                  child: widget.video,
                                ),
                              ),
                            ),
                          ),
                        if (widget.inputSupported && widget.touchControls)
                          // Menus pause state, never unplug a controller from a game.
                          GamepadForwarder(
                            key: const ValueKey('stream-gamepad'),
                            enabled: widget.isStreaming && _hasVideo,
                            paused: !showStreamInput,
                            onActivity: () => _controllerActivity.value++,
                          ),
                        if (_showStatusOverlay)
                          ColoredBox(
                            color: Colors.black87,
                            child: Center(
                              child: Padding(
                                padding: const EdgeInsets.all(24),
                                child: Column(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    if (!widget.statusIsError)
                                      const CircularProgressIndicator(
                                        color: Colors.white,
                                      ),
                                    if (!widget.statusIsError)
                                      const SizedBox(height: 16),
                                    if (widget.statusIsError)
                                      const Icon(
                                        Icons.error_outline,
                                        color: Colors.white,
                                        size: 40,
                                      ),
                                    if (widget.statusIsError)
                                      const SizedBox(height: 16),
                                    Text(
                                      widget.status ?? 'Connecting…',
                                      textAlign: TextAlign.center,
                                      style: theme.textTheme.bodyLarge
                                          ?.copyWith(color: Colors.white),
                                    ),
                                    const SizedBox(height: 24),
                                    FilledButton.tonalIcon(
                                      onPressed: _handleStop,
                                      icon: Icon(
                                        widget.statusIsError
                                            ? Icons.stop_circle_outlined
                                            : Icons.close,
                                      ),
                                      label: Text(
                                        widget.statusIsError
                                            ? 'Stop'
                                            : 'Cancel',
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ),
                        if (widget.isStreaming && noPicture != null)
                          ColoredBox(
                            color: Colors.black,
                            child: Center(
                              child: Padding(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 32,
                                ),
                                child: Column(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    // While waiting, the spinner *is* the icon
                                    // — an hourglass next to a spinner says
                                    // the same thing twice.
                                    SizedBox(
                                      width: 48,
                                      height: 48,
                                      child: noPicture.waiting
                                          ? const Center(
                                              child: SizedBox(
                                                width: 36,
                                                height: 36,
                                                child:
                                                    CircularProgressIndicator(
                                                      strokeWidth: 3,
                                                      color: Colors.white70,
                                                    ),
                                              ),
                                            )
                                          : Icon(
                                              noPicture.icon,
                                              color: Colors.white70,
                                              size: 48,
                                            ),
                                    ),
                                    const SizedBox(height: 16),
                                    Text(
                                      noPicture.title,
                                      textAlign: TextAlign.center,
                                      style: theme.textTheme.titleMedium
                                          ?.copyWith(color: Colors.white),
                                    ),
                                    const SizedBox(height: 10),
                                    Text(
                                      noPicture.detail,
                                      textAlign: TextAlign.center,
                                      style: theme.textTheme.bodyMedium
                                          ?.copyWith(color: Colors.white60),
                                    ),
                                    // Always offered, including while waiting:
                                    // a spinner with no way out leaves an
                                    // impatient user force-quitting the app.
                                    const SizedBox(height: 20),
                                    FilledButton.icon(
                                      onPressed: _handleStop,
                                      icon: const Icon(Icons.stop_circle),
                                      label: Text(
                                        noPicture.waiting
                                            ? 'Cancel'
                                            : 'Stop watching',
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ),
                        if (_showMenuScrim)
                          GestureDetector(
                            behavior: HitTestBehavior.opaque,
                            onTap: _closeMenu,
                            onHorizontalDragStart: _onEdgeDragStart,
                            onHorizontalDragUpdate: _onEdgeDragUpdate,
                            onHorizontalDragEnd: _onEdgeDragEnd,
                            child: Container(
                              color: Colors.black54.withValues(alpha: 0.35),
                            ),
                          ),
                        // Touch: slide-over overlay panel. Mouse platforms dock the panel
                        // beside the video instead (see the Row wrapping this Stack).
                        if (widget.touchControls)
                          Positioned(
                            top: 0,
                            bottom: 0,
                            left: _panelSide == MenuSide.left ? 0 : null,
                            right: _panelSide == MenuSide.right ? 0 : null,
                            width: _menuWidth,
                            child: Transform.translate(
                              // Right-side panel slides off to the right (positive X);
                              // left-side is the mirror image, off to the left (negative X).
                              offset: Offset(
                                _panelSide == MenuSide.right
                                    ? menuSlide
                                    : -menuSlide,
                                0,
                              ),
                              child: Row(
                                children: _panelSide == MenuSide.right
                                    ? [
                                        _menuDragHandle(),
                                        Expanded(child: _menuContent()),
                                      ]
                                    : [
                                        Expanded(child: _menuContent()),
                                        _menuDragHandle(),
                                      ],
                              ),
                            ),
                          ),
                        // These transparent edge zones exist only to begin a
                        // fresh open gesture. Leaving them above an open panel
                        // makes its outer 64–96 px win the hit test, swallowing
                        // taps on sidebar controls.
                        if (widget.touchControls && !_menuOpen) ...[
                          Positioned(
                            right: 0,
                            top: 0,
                            bottom: 0,
                            width: edgeGrab,
                            child: GestureDetector(
                              behavior: HitTestBehavior.opaque,
                              onHorizontalDragStart: _onEdgeDragStart,
                              onHorizontalDragUpdate: _onEdgeDragUpdate,
                              onHorizontalDragEnd: _onEdgeDragEnd,
                              child: const SizedBox.expand(),
                            ),
                          ),
                          Positioned(
                            left: 0,
                            top: 0,
                            bottom: 0,
                            width: edgeGrab,
                            child: GestureDetector(
                              behavior: HitTestBehavior.opaque,
                              onHorizontalDragStart: _onEdgeDragStart,
                              onHorizontalDragUpdate: _onEdgeDragUpdate,
                              onHorizontalDragEnd: _onEdgeDragEnd,
                              child: const SizedBox.expand(),
                            ),
                          ),
                        ],
                        // Floating menu button: always on mouse platforms (their only way
                        // in — no edge-drag), optional on touch (the menu has a switch to
                        // hide it; edge-swipe remains as the fallback there).
                        if (!_menuOpen &&
                            !_keyboardOpen &&
                            (!widget.touchControls || _touchMenuButtonEnabled))
                          _buildMenuButton(viewport),
                        if (_keyboardOpen) ...[
                          GestureDetector(
                            onTap: _closeKeyboard,
                            child: Container(color: Colors.transparent),
                          ),
                          Padding(
                            padding: EdgeInsets.only(
                              bottom: MediaQuery.viewInsetsOf(context).bottom,
                            ),
                            child: Align(
                              alignment: Alignment.bottomCenter,
                              child: RemoteKeyboard(
                                sendKey: sendKey,
                                onClose: _closeKeyboard,
                                onSecureAttention:
                                    widget.hostPlatform == 'windows'
                                    ? sendSecureAttention
                                    : null,
                              ),
                            ),
                          ),
                        ],
                      ],
                    );
                  },
                ),
              ),
              if (!widget.touchControls && !_menuOnLeft) _buildDockedMenu(),
            ],
          ),
        ),
      ),
    );
  }
}

/// Tracks pointers and maps single-finger touch to PC mouse when [mouseControlEnabled].
/// Two or more fingers pass through to [InteractiveViewer] for pinch/pan (no mouse).
@visibleForTesting
class StreamInputLayer extends StatefulWidget {
  const StreamInputLayer({
    super.key,
    required this.videoRect,
    required this.transformController,
    this.controllerActivity,
    required this.videoSize,
    required this.refWidth,
    required this.refHeight,
    required this.mode,
    required this.screenEdgeGrab,
    required this.mouseControlEnabled,
    required this.hostAcceptsTouch,
    required this.multiTouchSession,
    required this.onMultiTouchSessionChanged,
    required this.child,
  });

  final Rect videoRect;
  final TransformationController transformController;
  final Listenable? controllerActivity;
  final Size videoSize;
  final int refWidth;
  final int refHeight;
  final PointerMode mode;
  final double screenEdgeGrab;
  final bool mouseControlEnabled;
  final bool hostAcceptsTouch;
  final bool multiTouchSession;
  final ValueChanged<bool> onMultiTouchSessionChanged;

  final Widget child;

  @override
  State<StreamInputLayer> createState() => _StreamInputLayerState();
}

class _StreamInputLayerState extends State<StreamInputLayer> {
  @override
  void initState() {
    super.initState();
    _listenForMouseDeltas();
    widget.controllerActivity?.addListener(_touchCursor.hide);
  }

  static const _tapSlop = 12.0;
  static const _pinchSlop = 16.0;
  static const _tapTimeout = Duration(milliseconds: 280);
  static const _relFlushInterval = Duration(milliseconds: 8);

  final _touchCursor = TouchCursor();

  final _activePointers = <int>{};
  final _pointers = <int, Offset>{};
  final _touchIds = <int, int>{};

  /// Currently-pressed mouse buttons (Flutter bitmask), for real
  /// press/release semantics (drag & select) on mouse-driven platforms.
  int _mouseButtons = 0;
  double _scrollAccumX = 0;
  double _scrollAccumY = 0;
  Offset? _singleOrigin;
  DateTime? _singleDownAt;
  double _singleTravel = 0;
  Offset? _lastMovePos;
  double _relAccumX = 0;
  double _relAccumY = 0;
  Timer? _relFlushTimer;

  bool _pendingTwoFinger = false;
  double? _twoFingerStartSpan;
  double _twoFingerTravel = 0;
  DateTime? _twoFingerDownAt;

  /// Touch press-hold-drag: holding one finger still starts a remote
  /// left-button drag (move to drag, lift to drop).
  static const _longPressDelay = Duration(milliseconds: 450);
  Timer? _longPressTimer;
  bool _touchDragActive = false;

  int get _refW => widget.refWidth.clamp(1, 65535);
  int get _refH => widget.refHeight.clamp(1, 65535);

  bool get _multiFingerContact =>
      widget.multiTouchSession || _pendingTwoFinger || _pointers.length >= 2;

  @override
  void didUpdateWidget(StreamInputLayer oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controllerActivity != widget.controllerActivity) {
      oldWidget.controllerActivity?.removeListener(_touchCursor.hide);
      widget.controllerActivity?.addListener(_touchCursor.hide);
    }
    if (oldWidget.mode != widget.mode) {
      _resetMouseState();
    }
    if (!widget.mouseControlEnabled && _mouseCaptured) {
      unawaited(_setMouseCaptured(false));
    }
    if (!widget.mouseControlEnabled && _mouseButtons != 0) {
      _syncMouseButtons(0);
    }
  }

  @override
  void dispose() {
    _stopEdgePan();
    _cancelLongPress();
    _cancelRelFlush();
    _flushRel();
    if (_mouseButtons != 0) _syncMouseButtons(0);
    // Never leave the pointer locked to a stream that has gone away.
    if (_mouseCaptured) unawaited(_setMouseCaptured(false));
    widget.controllerActivity?.removeListener(_touchCursor.hide);
    _touchCursor.dispose();
    super.dispose();
  }

  void _cancelRelFlush() {
    _relFlushTimer?.cancel();
    _relFlushTimer = null;
  }

  void _resetMouseState() {
    _cancelLongPress();
    _cancelRelFlush();
    _flushRel();
    _activePointers.clear();
    _touchCursor.setContactActive(false);
    _pointers.clear();
    _touchIds.clear();
    _singleOrigin = null;
    _singleDownAt = null;
    _singleTravel = 0;
    _lastMovePos = null;
    _relAccumX = 0;
    _relAccumY = 0;
    _pendingTwoFinger = false;
    _twoFingerStartSpan = null;
    _twoFingerTravel = 0;
    _twoFingerDownAt = null;
  }

  Offset? _videoLocal(Offset stackLocal, {bool clamp = false}) {
    stackLocal = widget.transformController.toScene(stackLocal);
    if (widget.videoRect.contains(stackLocal)) {
      return stackLocal - widget.videoRect.topLeft;
    }
    if (!clamp) return null;
    final x = (stackLocal.dx - widget.videoRect.left).clamp(
      0.0,
      widget.videoSize.width,
    );
    final y = (stackLocal.dy - widget.videoRect.top).clamp(
      0.0,
      widget.videoSize.height,
    );
    return Offset(x, y);
  }

  void _sendAbs(Offset videoLocal) {
    final x = (videoLocal.dx / widget.videoSize.width * _refW).round().clamp(
      0,
      _refW,
    );
    final y = (videoLocal.dy / widget.videoSize.height * _refH).round().clamp(
      0,
      _refH,
    );
    sendMouseAbs(x: x, y: y, refW: _refW, refH: _refH);
  }

  void _sendTouchCursor(Offset normalized) {
    final position = _touchCursor.place(normalized);
    _sendAbs(
      Offset(
        position.dx * widget.videoSize.width,
        position.dy * widget.videoSize.height,
      ),
    );
  }

  void _sendDirectTouch(Offset viewportPosition) {
    final local = _videoLocal(viewportPosition, clamp: true)!;
    _sendTouchCursor(
      Offset(
        local.dx / widget.videoSize.width,
        local.dy / widget.videoSize.height,
      ),
    );
  }

  int _touchIdFor(int pointer) {
    return _touchIds.putIfAbsent(pointer, () {
      for (var id = 0; id < 10; id++) {
        if (!_touchIds.containsValue(id)) return id;
      }
      return 9;
    });
  }

  void _sendTouchState() {
    if (!widget.hostAcceptsTouch || !widget.mouseControlEnabled) return;
    final contacts =
        _pointers.entries
            .where((entry) => _touchIds.containsKey(entry.key))
            .toList(growable: false)
          ..sort((a, b) => _touchIds[a.key]!.compareTo(_touchIds[b.key]!));
    final ids = <int>[];
    final xs = <int>[];
    final ys = <int>[];
    for (final entry in contacts.take(10)) {
      final local = _videoLocal(entry.value, clamp: true)!;
      ids.add(_touchIds[entry.key]!);
      xs.add(
        (local.dx / widget.videoSize.width * _refW).round().clamp(0, _refW),
      );
      ys.add(
        (local.dy / widget.videoSize.height * _refH).round().clamp(0, _refH),
      );
    }
    sendTouchFrame(ids: ids, xs: xs, ys: ys, refW: _refW, refH: _refH);
  }

  void _sendRel(Offset delta) {
    final zoom = widget.transformController.value.getMaxScaleOnAxis();
    final scaleX = _refW / widget.videoSize.width / zoom;
    final scaleY = _refH / widget.videoSize.height / zoom;
    _relAccumX += delta.dx * scaleX;
    _relAccumY += delta.dy * scaleY;
    _scheduleRelFlush();
  }

  void _scheduleRelFlush() {
    if (_relFlushTimer != null) return;
    _relFlushTimer = Timer(_relFlushInterval, () {
      _relFlushTimer = null;
      _flushRel();
    });
  }

  /// Relative-mouse capture for games (macOS). Absolute positions are right
  /// for a desktop and useless for a game: games read raw motion for the
  /// camera, so an absolute position reads as a teleport and the view never
  /// turns. The native side frees the cursor from the mouse and feeds deltas
  /// back here.
  static const _mouseChannel = MethodChannel('streambeam/mouse');
  bool _mouseCaptured = false;

  Future<void> _setMouseCaptured(bool on) async {
    try {
      final ok =
          await _mouseChannel.invokeMethod<bool>('capture', {'on': on}) ??
          false;
      if (on && ok && (!mounted || !widget.mouseControlEnabled)) {
        await _mouseChannel.invokeMethod<bool>('capture', {'on': false});
        return;
      }
      if (mounted) setState(() => _mouseCaptured = on && ok);
    } catch (_) {
      // Platform without capture support: leave absolute mode alone.
    }
  }

  void _listenForMouseDeltas() {
    _mouseChannel.setMethodCallHandler((call) async {
      switch (call.method) {
        case 'delta':
          if (!widget.mouseControlEnabled) return null;
          final args = (call.arguments as Map?) ?? const {};
          final dx = (args['dx'] as num?)?.toInt() ?? 0;
          final dy = (args['dy'] as num?)?.toInt() ?? 0;
          if (dx != 0 || dy != 0) sendMouseMove(dx: dx, dy: dy);
          return null;
        case 'released':
          if (mounted) setState(() => _mouseCaptured = false);
          return null;
      }
      return null;
    });
  }

  void _flushRel() {
    final dx = _relAccumX.round().clamp(-32768, 32767);
    final dy = _relAccumY.round().clamp(-32768, 32767);
    if (dx == 0 && dy == 0) return;
    _relAccumX -= dx;
    _relAccumY -= dy;
    final position = _touchCursor.move(Offset(dx / _refW, dy / _refH));
    _sendTouchCursor(position);
    _followTouchCursor();
    if (_relAccumX.round() != 0 || _relAccumY.round() != 0) {
      _scheduleRelFlush();
    }
  }

  Size? get _viewportSize {
    final box = context.findRenderObject();
    return box is RenderBox && box.hasSize ? box.size : null;
  }

  /// Zoomed in, the trackpad cursor drags the view along once it nears the
  /// edge of the screen, so the whole desktop stays reachable.
  void _followTouchCursor() {
    final viewport = _viewportSize;
    if (viewport == null) return;
    final position = _touchCursor.position;
    final scene =
        widget.videoRect.topLeft +
        Offset(
          position.dx * widget.videoSize.width,
          position.dy * widget.videoSize.height,
        );
    final next = EdgeFollow.follow(
      widget.transformController.value,
      scene,
      viewport,
    );
    if (next != null) widget.transformController.value = next;
  }

  /// A real mouse stops sending motion at the screen edge, so resting it
  /// near the edge keeps panning the zoomed view until the pointer moves
  /// away or the desktop's edge is in view.
  static const _edgePanTick = Duration(milliseconds: 16);
  Timer? _edgePanTimer;
  Offset? _edgePanPointer;

  void _updateEdgePan(Offset viewportPoint) {
    _edgePanPointer = viewportPoint;
    final viewport = _viewportSize;
    final zoomed = widget.transformController.value.getMaxScaleOnAxis() > 1.01;
    if (viewport == null ||
        !zoomed ||
        EdgeFollow.edgeVelocity(viewportPoint, viewport) == Offset.zero) {
      _stopEdgePan();
      return;
    }
    _edgePanTimer ??= Timer.periodic(_edgePanTick, (_) => _edgePanStep());
  }

  void _edgePanStep() {
    final pointer = _edgePanPointer;
    final viewport = _viewportSize;
    if (!mounted ||
        pointer == null ||
        viewport == null ||
        !widget.mouseControlEnabled ||
        _mouseCaptured) {
      _stopEdgePan();
      return;
    }
    final velocity = EdgeFollow.edgeVelocity(pointer, viewport);
    final seconds = _edgePanTick.inMicroseconds / 1e6;
    final next = EdgeFollow.panBy(
      widget.transformController.value,
      velocity * seconds,
      viewport,
    );
    if (next == null) {
      _stopEdgePan();
      return;
    }
    widget.transformController.value = next;
    // The pointer stays put on screen while the desktop slides under it.
    final local = _videoLocal(pointer, clamp: _mouseButtons != 0);
    if (local != null) _sendAbs(local);
  }

  void _stopEdgePan() {
    _edgePanTimer?.cancel();
    _edgePanTimer = null;
  }

  bool _isInMenuEdgeZone(Offset global) {
    if (widget.screenEdgeGrab <= 0) return false;
    final screenW = MediaQuery.sizeOf(context).width;
    // The menu opens from either edge (dual-edge drag) — keep both out of
    // the touch-input mapping.
    return global.dx >= screenW - widget.screenEdgeGrab ||
        global.dx <= widget.screenEdgeGrab;
  }

  // ---- Mouse path (desktop, or a mouse attached to a phone) ----
  // Touch gestures synthesize taps/drags; a real mouse maps 1:1 instead:
  // hover/move → absolute position, buttons → press/release, wheel → scroll.

  static bool _isMouse(PointerEvent e) =>
      e.kind == PointerDeviceKind.mouse || e.kind == PointerDeviceKind.trackpad;

  /// Diff [next] against the held bitmask and send press/release events.
  void _syncMouseButtons(int next) {
    const mapping = [
      [kPrimaryMouseButton, 0],
      [kSecondaryMouseButton, 1],
      [kMiddleMouseButton, 2],
      [kBackMouseButton, 3],
      [kForwardMouseButton, 4],
    ];
    var tracked = 0;
    for (final m in mapping) {
      tracked |= m[0];
      final wasDown = _mouseButtons & m[0] != 0;
      final isDown = next & m[0] != 0;
      if (wasDown != isDown) {
        sendMouseButton(button: m[1], down: isDown);
      }
    }
    _mouseButtons = next & tracked;
  }

  void _onMouseDown(PointerDownEvent event) {
    if (!widget.mouseControlEnabled) return;
    final local = _videoLocal(event.localPosition);
    if (local == null) return; // clicks on the letterbox stay local
    _touchCursor.hide();
    _sendAbs(local);
    _syncMouseButtons(event.buttons);
  }

  void _onMouseMove(PointerMoveEvent event) {
    if (!widget.mouseControlEnabled) {
      _syncMouseButtons(0);
      return;
    }
    // While captured the host's own pointer is authoritative; sending absolute
    // positions too would drag it back to wherever the local cursor is frozen.
    if (_mouseCaptured) {
      _syncMouseButtons(event.buttons);
      return;
    }
    // Mid-drag the pointer may leave the video; clamp so drags keep tracking.
    final local = _videoLocal(event.localPosition, clamp: _mouseButtons != 0);
    if (local != null) {
      _touchCursor.hide();
      _sendAbs(local);
    }
    _updateEdgePan(event.localPosition);
    _syncMouseButtons(event.buttons);
  }

  void _onMouseUp(PointerEvent event) {
    _syncMouseButtons(event.buttons);
  }

  void _onPointerHover(PointerHoverEvent event) {
    if (!_isMouse(event) || !widget.mouseControlEnabled) return;
    final local = _videoLocal(event.localPosition);
    if (local != null) {
      _touchCursor.hide();
      _sendAbs(local);
    }
    if (!_mouseCaptured) _updateEdgePan(event.localPosition);
  }

  /// Convert pixel deltas to wheel units (±120 per notch, PROTOCOL.md) and
  /// send fractional-notch amounts so trackpad scrolling stays smooth.
  void _sendScrollPixels(double dxPixels, double dyPixels) {
    // One classic notch ≈ 40 px of scroll → 3 wheel units per pixel.
    const unitsPerPixel = 3.0;
    _scrollAccumX += dxPixels * unitsPerPixel;
    _scrollAccumY += dyPixels * unitsPerPixel;
    final sx = _scrollAccumX.truncate();
    final sy = _scrollAccumY.truncate();
    if (sx == 0 && sy == 0) return;
    _scrollAccumX -= sx;
    _scrollAccumY -= sy;
    sendMouseScroll(dx: sx.clamp(-32768, 32767), dy: sy.clamp(-32768, 32767));
  }

  void _onPointerSignal(PointerSignalEvent event) {
    if (event is! PointerScrollEvent || !widget.mouseControlEnabled) return;
    // Wheel-down (positive dy) = scroll down = negative wheel lines.
    _sendScrollPixels(-event.scrollDelta.dx, -event.scrollDelta.dy);
  }

  void _onPointerPanZoomUpdate(PointerPanZoomUpdateEvent event) {
    if (!widget.mouseControlEnabled) return;
    // Trackpad two-finger pan (natural scrolling: sign is already inverted
    // relative to wheel deltas).
    _sendScrollPixels(event.panDelta.dx, event.panDelta.dy);
  }

  bool get _canSendMouse =>
      widget.mouseControlEnabled &&
      !_multiFingerContact &&
      _pointers.length <= 1;

  void _startLongPressTimer() {
    _longPressTimer?.cancel();
    _longPressTimer = Timer(_longPressDelay, () {
      _longPressTimer = null;
      if (!_canSendMouse || _pointers.length != 1 || _touchDragActive) return;
      if (_singleTravel >= _tapSlop) return;
      final pos = _pointers.values.firstOrNull;
      if (pos == null) return;
      _touchDragActive = true;
      if (widget.mode == PointerMode.direct) {
        _sendDirectTouch(pos);
      }
      sendMouseButton(button: 0, down: true);
      HapticFeedback.mediumImpact();
    });
  }

  /// Stop the press-hold timer and, if a drag is in flight, drop it.
  void _cancelLongPress() {
    _longPressTimer?.cancel();
    _longPressTimer = null;
    if (_touchDragActive) {
      sendMouseButton(button: 0, down: false);
      _touchDragActive = false;
    }
  }

  double? _twoFingerSpan() {
    if (_pointers.length < 2) return null;
    final pts = _pointers.values.toList(growable: false);
    return (pts[0] - pts[1]).distance;
  }

  void _trackTwoFingerPinch() {
    final span = _twoFingerSpan();
    final startSpan = _twoFingerStartSpan;
    if (span == null || startSpan == null) return;
    _twoFingerTravel = math.max(_twoFingerTravel, (span - startSpan).abs());
    if (_twoFingerTravel >= _pinchSlop) {
      _beginMultiTouchSession();
    }
  }

  void _beginMultiTouchSession() {
    if (widget.multiTouchSession) {
      _pendingTwoFinger = _pointers.length >= 2;
      return;
    }
    _cancelLongPress();
    _cancelRelFlush();
    _flushRel();
    _pendingTwoFinger = _pointers.length >= 2;
    _singleOrigin = null;
    _singleDownAt = null;
    _singleTravel = 0;
    _lastMovePos = null;
    _relAccumX = 0;
    _relAccumY = 0;
    widget.onMultiTouchSessionChanged(true);
  }

  void _endMultiTouchSession() {
    if (!widget.multiTouchSession) return;
    widget.onMultiTouchSessionChanged(false);
  }

  void _removePointer(int pointer) {
    _activePointers.remove(pointer);
    _touchCursor.setContactActive(_activePointers.isNotEmpty);
    _pointers.remove(pointer);
    _touchIds.remove(pointer);
  }

  void _onPointerDown(PointerDownEvent event) {
    if (_isMouse(event)) {
      _onMouseDown(event);
      return;
    }
    if (_isInMenuEdgeZone(event.position)) return;

    _activePointers.add(event.pointer);
    // Track raw viewport coordinates. Trackpad mode can therefore continue
    // moving through letterbox space; direct mode maps these through a
    // clamped video coordinate only at send time.
    final local = event.localPosition;
    _pointers[event.pointer] = local;

    if (widget.hostAcceptsTouch) {
      _touchIdFor(event.pointer);
      _sendTouchState();
      return;
    }

    if (_pointers.length >= 2) {
      _pendingTwoFinger = true;
      _twoFingerDownAt ??= DateTime.now();
      _twoFingerStartSpan ??= _twoFingerSpan();
      _twoFingerTravel = 0;
      _beginMultiTouchSession();
      return;
    }

    if (!_canSendMouse) return;

    _touchCursor.setContactActive(true);
    _singleOrigin = local;
    _singleDownAt = DateTime.now();
    _singleTravel = 0;
    _lastMovePos = local;
    _relAccumX = 0;
    _relAccumY = 0;
    if (widget.mode == PointerMode.direct) {
      _sendDirectTouch(local);
    } else {
      // Establish the same host position before any tap or drag, including
      // after another application has repositioned its pointer.
      _sendTouchCursor(_touchCursor.position);
    }
    _startLongPressTimer();
  }

  void _onPointerMove(PointerMoveEvent event) {
    if (_isMouse(event)) {
      _onMouseMove(event);
      return;
    }
    if (!_activePointers.contains(event.pointer)) return;

    final local = event.localPosition;
    _pointers[event.pointer] = local;

    if (widget.hostAcceptsTouch) {
      _sendTouchState();
      return;
    }

    if (_multiFingerContact) {
      if (_pointers.length >= 2) {
        _trackTwoFingerPinch();
      }
      return;
    }

    if (!_canSendMouse || _pointers.length != 1 || _singleOrigin == null) {
      return;
    }

    final tracked = _pointers.values.firstOrNull;
    if (tracked == null) return;

    _singleTravel = math.max(
      _singleTravel,
      (tracked - _singleOrigin!).distance,
    );
    // Moving before the hold delay means "move the cursor", not "drag".
    if (!_touchDragActive && _singleTravel >= _tapSlop) {
      _longPressTimer?.cancel();
      _longPressTimer = null;
    }
    if (widget.mode == PointerMode.direct) {
      _sendDirectTouch(tracked);
    } else {
      final last = _lastMovePos;
      if (last != null) {
        _sendRel(tracked - last);
      }
      _lastMovePos = tracked;
    }
  }

  void _onPointerUp(PointerUpEvent event) {
    if (_isMouse(event)) {
      _onMouseUp(event);
      return;
    }
    if (widget.hostAcceptsTouch) {
      _removePointer(event.pointer);
      _sendTouchState();
      return;
    }
    final wasDrag = _touchDragActive;
    _cancelLongPress();
    final countBefore = _pointers.length;
    final activeBefore = _activePointers.length;
    final pendingTwo = _pendingTwoFinger;
    final twoStart = _twoFingerDownAt;
    final twoTravel = _twoFingerTravel;
    final origin = _singleOrigin;
    final downAt = _singleDownAt;
    final travel = _singleTravel;

    _removePointer(event.pointer);
    _flushRel();

    if (_activePointers.isEmpty) {
      if (pendingTwo &&
          activeBefore >= 2 &&
          twoStart != null &&
          DateTime.now().difference(twoStart) < _tapTimeout &&
          twoTravel < _pinchSlop) {
        sendMouseClick(button: 1);
      } else if (activeBefore == 1 &&
          countBefore == 1 &&
          !pendingTwo &&
          !wasDrag &&
          !widget.multiTouchSession &&
          origin != null &&
          downAt != null &&
          travel < _tapSlop &&
          DateTime.now().difference(downAt) < _tapTimeout) {
        if (widget.mode == PointerMode.direct) {
          _sendDirectTouch(origin);
        }
        sendMouseClick(button: 0);
      }

      _resetMouseState();
      _endMultiTouchSession();
    } else if (_activePointers.length == 1) {
      // One finger left after a multi-touch gesture — wait for a fresh touch.
      _pendingTwoFinger = false;
      _twoFingerStartSpan = null;
      _twoFingerTravel = 0;
      _twoFingerDownAt = null;
      _singleOrigin = null;
      _singleDownAt = null;
      _singleTravel = 0;
      _lastMovePos = null;
      _relAccumX = 0;
      _relAccumY = 0;
    }
  }

  void _onPointerCancel(PointerCancelEvent event) {
    if (_isMouse(event)) {
      _syncMouseButtons(0);
      return;
    }
    if (widget.hostAcceptsTouch) {
      _removePointer(event.pointer);
      _sendTouchState();
      return;
    }
    _removePointer(event.pointer);
    if (_activePointers.isEmpty) {
      _resetMouseState();
      _endMultiTouchSession();
    }
  }

  @override
  Widget build(BuildContext context) {
    final input = Listener(
      behavior: HitTestBehavior.translucent,
      onPointerDown: _onPointerDown,
      onPointerMove: _onPointerMove,
      onPointerUp: _onPointerUp,
      onPointerCancel: _onPointerCancel,
      onPointerHover: _onPointerHover,
      onPointerSignal: _onPointerSignal,
      onPointerPanZoomUpdate: _onPointerPanZoomUpdate,
      // Real mice keep their OS cursor. Touch has no OS cursor, so draw its
      // absolute position separately above the native video surface.
      child: widget.child,
    );
    return Stack(
      fit: StackFit.expand,
      children: [
        input,
        if (widget.mouseControlEnabled && !widget.hostAcceptsTouch)
          IgnorePointer(
            child: AnimatedBuilder(
              animation: widget.transformController,
              builder: (context, child) => ValueListenableBuilder<Offset?>(
                valueListenable: _touchCursor,
                builder: (context, position, child) {
                  if (!_touchCursor.hasPosition) return const SizedBox.shrink();
                  final cursorPosition = _touchCursor.position;
                  final scenePosition =
                      widget.videoRect.topLeft +
                      Offset(
                        cursorPosition.dx * widget.videoSize.width,
                        cursorPosition.dy * widget.videoSize.height,
                      );
                  final viewportPosition = MatrixUtils.transformPoint(
                    widget.transformController.value,
                    scenePosition,
                  );
                  return Stack(
                    children: [
                      Positioned(
                        left: viewportPosition.dx - 1,
                        top: viewportPosition.dy - 1,
                        child: AnimatedOpacity(
                          opacity: position == null ? 0 : 1,
                          duration: position == null
                              ? const Duration(milliseconds: 180)
                              : Duration.zero,
                          child: const TouchCursorView(),
                        ),
                      ),
                    ],
                  );
                },
              ),
            ),
          ),
        if (Platform.isMacOS && widget.mouseControlEnabled)
          Positioned(
            bottom: 16,
            left: 0,
            right: 0,
            child: Center(
              child: _mouseCaptured
                  ? const IgnorePointer(
                      child: Card(
                        child: Padding(
                          padding: EdgeInsets.all(8),
                          child: Text('Mouse captured · Cmd+Esc to release'),
                        ),
                      ),
                    )
                  : FilledButton.tonalIcon(
                      onPressed: () => _setMouseCaptured(true),
                      icon: const Icon(Icons.mouse_outlined),
                      label: const Text('Capture mouse for game'),
                    ),
            ),
          ),
      ],
    );
  }
}

class _LiveDiagnostics {
  const _LiveDiagnostics({
    this.width = 0,
    this.height = 0,
    this.targetFps = 0,
    this.renderFps = 0,
    this.codec = '',
    this.bytesPerSec = 0,
    this.networkRttMs = 0,
  });

  final int width;
  final int height;
  final int targetFps;
  final double renderFps;
  final String codec;
  final double bytesPerSec;
  final double networkRttMs;

  bool get hasResolution => width > 0 && height > 0;

  @override
  int get hashCode => Object.hash(
    width,
    height,
    targetFps,
    renderFps.round(),
    bytesPerSec.round(),
    networkRttMs.round(),
    codec,
  );

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is _LiveDiagnostics &&
          width == other.width &&
          height == other.height &&
          targetFps == other.targetFps &&
          (renderFps - other.renderFps).abs() < 0.05 &&
          (bytesPerSec - other.bytesPerSec).abs() < 100 &&
          (networkRttMs - other.networkRttMs).abs() < 0.1 &&
          codec == other.codec;
}

class _StreamMenu extends StatelessWidget {
  const _StreamMenu({
    required this.diagnostics,
    required this.showDiagnostics,
    required this.touchControls,
    required this.nativeTouch,
    this.anchorLeft = false,
    this.onClose,
    this.menuButtonEnabled = true,
    this.onMenuButtonEnabledChanged,
    required this.pointerMode,
    required this.onPointerModeChanged,
    required this.streamMode,
    required this.onStreamModeChanged,
    required this.customSettings,
    required this.onCustomSettingsChanged,
    required this.onCustomSettingsCommitted,
    required this.displays,
    required this.selectedDisplayId,
    required this.onDisplayChanged,
    this.hdrStatus,
    this.hdrSupported = false,
    this.hdrEnabled = false,
    this.onHdrEnabledChanged,
    required this.upscaleSupported,
    required this.upscaleActive,
    required this.onToggleUpscale,
    required this.soundEnabled,
    required this.onSoundEnabledChanged,
    required this.clipboardSyncEnabled,
    required this.onClipboardSyncChanged,
    required this.onStop,
    required this.onKeyboard,
    required this.onSleepHost,
    required this.hostIsWindows,
  });

  final _LiveDiagnostics diagnostics;
  final bool showDiagnostics;
  final bool touchControls;
  final bool nativeTouch;

  /// True when the panel is anchored to the left screen edge.
  final bool anchorLeft;

  /// Shown as a close button in the header (docked sidebar); overlay mode
  /// closes via scrim/edge-drag instead and passes null.
  final VoidCallback? onClose;

  /// Floating menu button state + toggle. The toggle renders only when a
  /// callback is provided (touch platforms) — mouse users must not be able
  /// to hide their only way into this menu.
  final bool menuButtonEnabled;
  final ValueChanged<bool>? onMenuButtonEnabledChanged;
  final PointerMode pointerMode;
  final ValueChanged<PointerMode> onPointerModeChanged;
  final StreamMode streamMode;
  final ValueChanged<StreamMode> onStreamModeChanged;
  final CustomStreamSettings customSettings;
  // Fires continuously while dragging a slider — updates the displayed
  // value only, no reconnect (that would fire dozens of times per drag).
  final ValueChanged<CustomStreamSettings> onCustomSettingsChanged;
  // Fires once when the user releases a slider — this is what actually
  // reconnects with the new settings, mirroring `onStreamModeChanged`.
  final VoidCallback onCustomSettingsCommitted;
  final List<PlaybackDisplay> displays;
  final int? selectedDisplayId;
  final ValueChanged<int> onDisplayChanged;

  /// One line from the EDR layer, or null when this stream isn't HDR.
  final String? hdrStatus;
  final bool hdrSupported;
  final bool hdrEnabled;
  final ValueChanged<bool>? onHdrEnabledChanged;
  final bool upscaleSupported;
  final bool upscaleActive;
  final VoidCallback? onToggleUpscale;
  final bool soundEnabled;
  final ValueChanged<bool> onSoundEnabledChanged;
  final bool clipboardSyncEnabled;
  final ValueChanged<bool> onClipboardSyncChanged;

  /// Ask the host machine to go to sleep (ends the session by design).
  final VoidCallback onSleepHost;

  /// Ctrl+Alt+Del is a Windows concept; hiding it elsewhere keeps the menu
  /// honest rather than offering an action that can't do anything.
  final bool hostIsWindows;
  final VoidCallback onStop;
  final VoidCallback onKeyboard;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final size = MediaQuery.sizeOf(context);
    final insets = MediaQuery.paddingOf(context);
    final compact = size.height < 640 || size.width < 360;
    final metrics = _MenuMetrics(
      compact: compact,
      screenWidth: size.width,
      insets: insets,
    );
    final trackpad = pointerMode == PointerMode.trackpad;
    final tileDensity = compact
        ? VisualDensity.compact
        : VisualDensity.standard;
    // Horizontal zero on purpose: the ListView's padding is the gutter, so a
    // tile's leading icon lines up with every section heading below it.
    final tilePadding = EdgeInsets.symmetric(
      horizontal: 0,
      vertical: compact ? 0 : 2,
    );

    const edgeSide = BorderSide(color: Color(0x33000000), width: 1);
    final cutoutInset = anchorLeft ? insets.left : insets.right;
    return ColoredBox(
      // The camera-cutout gutter is intentionally part of the black player,
      // not the light settings surface. It remains free of labels and controls.
      color: Colors.black,
      child: Padding(
        padding: EdgeInsets.only(
          left: anchorLeft ? cutoutInset : 0,
          right: anchorLeft ? 0 : cutoutInset,
        ),
        child: Material(
          color: theme.colorScheme.surface.withValues(alpha: 0.96),
          elevation: 0,
          shape: anchorLeft
              ? const Border(right: edgeSide)
              : const Border(left: edgeSide),
          child: SafeArea(
            left: false,
            right: false,
            top: true,
            bottom: true,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Padding(
                  padding: EdgeInsets.fromLTRB(
                    metrics.gutter,
                    metrics.top,
                    // Trailing icon buttons carry their own visual padding, so
                    // pull the edge in to keep the tap target from looking
                    // adrift in the corner.
                    metrics.gutter - 8,
                    compact ? 4 : 8,
                  ),
                  child: Row(
                    children: [
                      Expanded(
                        child: Text(
                          'StreamBeam',
                          style:
                              (compact
                                      ? theme.textTheme.titleSmall
                                      : theme.textTheme.titleMedium)
                                  ?.copyWith(fontWeight: FontWeight.w600),
                        ),
                      ),
                      if (onClose != null)
                        IconButton(
                          tooltip: 'Close menu',
                          visualDensity: VisualDensity.compact,
                          icon: const Icon(Icons.close, size: 20),
                          onPressed: onClose,
                        ),
                    ],
                  ),
                ),
                Expanded(
                  child: ListView(
                    padding: EdgeInsets.fromLTRB(
                      metrics.gutter,
                      0,
                      metrics.gutter,
                      metrics.bottom,
                    ),
                    children: [
                      ListTile(
                        leading: Icon(
                          Icons.stop_circle_outlined,
                          size: compact ? 22 : 24,
                        ),
                        title: const Text('Stop'),
                        visualDensity: tileDensity,
                        contentPadding: tilePadding,
                        onTap: onStop,
                      ),
                      if (touchControls)
                        ListTile(
                          leading: Icon(
                            Icons.keyboard_outlined,
                            size: compact ? 22 : 24,
                          ),
                          title: const Text('Keyboard'),
                          subtitle: Text(
                            'Text, shortcuts and key combinations',
                            style: theme.textTheme.bodySmall,
                          ),
                          visualDensity: tileDensity,
                          contentPadding: tilePadding,
                          onTap: onKeyboard,
                        ),
                      Divider(height: metrics.sectionGap),
                      if (displays.length > 1) ...[
                        Padding(
                          padding: EdgeInsets.fromLTRB(
                            0,
                            metrics.sectionGap,
                            0,
                            metrics.labelGap,
                          ),
                          child: Text(
                            'Screen',
                            style: theme.textTheme.titleSmall,
                          ),
                        ),
                        Padding(
                          padding: EdgeInsets.zero,
                          child: DropdownButtonFormField<int>(
                            key: ValueKey(selectedDisplayId),
                            initialValue:
                                displays.any((d) => d.id == selectedDisplayId)
                                ? selectedDisplayId
                                : displays.first.id,
                            isExpanded: true,
                            decoration: InputDecoration(
                              isDense: true,
                              contentPadding: const EdgeInsets.symmetric(
                                horizontal: 12,
                                vertical: 8,
                              ),
                              border: OutlineInputBorder(
                                borderRadius: BorderRadius.circular(8),
                              ),
                            ),
                            items: [
                              for (final display in displays)
                                DropdownMenuItem(
                                  value: display.id,
                                  child: Text(
                                    '${display.name} · ${display.width}×${display.height}',
                                    overflow: TextOverflow.ellipsis,
                                  ),
                                ),
                            ],
                            onChanged: (id) {
                              if (id != null && id != selectedDisplayId) {
                                onDisplayChanged(id);
                              }
                            },
                          ),
                        ),
                        Divider(height: metrics.sectionGap),
                      ],
                      Padding(
                        padding: EdgeInsets.fromLTRB(
                          0,
                          metrics.sectionGap,
                          0,
                          metrics.labelGap,
                        ),
                        child: Text(
                          'Streaming mode',
                          style: theme.textTheme.titleSmall,
                        ),
                      ),
                      Padding(
                        padding: EdgeInsets.zero,
                        child: DropdownButtonFormField<StreamMode>(
                          initialValue: streamMode,
                          isExpanded: true,
                          decoration: InputDecoration(
                            isDense: true,
                            contentPadding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 8,
                            ),
                            border: OutlineInputBorder(
                              borderRadius: BorderRadius.circular(8),
                            ),
                          ),
                          items: [
                            for (final mode in StreamMode.values)
                              DropdownMenuItem(
                                value: mode,
                                child: Row(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    Icon(mode.icon, size: compact ? 18 : 20),
                                    const SizedBox(width: 8),
                                    Flexible(
                                      child: Text(
                                        mode.label,
                                        overflow: TextOverflow.ellipsis,
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                          ],
                          onChanged: (mode) {
                            if (mode != null) onStreamModeChanged(mode);
                          },
                        ),
                      ),
                      Padding(
                        padding: EdgeInsets.fromLTRB(
                          0,
                          metrics.labelGap,
                          0,
                          compact ? 4 : 8,
                        ),
                        child: Text(
                          streamMode.description,
                          style: theme.textTheme.bodySmall?.copyWith(
                            color: theme.colorScheme.onSurfaceVariant,
                          ),
                        ),
                      ),
                      if (streamMode == StreamMode.custom) ...[
                        Padding(
                          padding: EdgeInsets.zero,
                          child: Row(
                            children: [
                              Expanded(
                                child: Text(
                                  'Resolution',
                                  style: theme.textTheme.bodySmall,
                                ),
                              ),
                              Text(
                                '${(customSettings.resolutionScale * 100).round()}%',
                                style: theme.textTheme.bodySmall,
                              ),
                            ],
                          ),
                        ),
                        Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 0),
                          child: Slider(
                            value: customSettings.resolutionScale,
                            min: 0.25,
                            max: 1.0,
                            divisions: 15,
                            label:
                                '${(customSettings.resolutionScale * 100).round()}%',
                            onChanged: (value) => onCustomSettingsChanged(
                              customSettings.copyWith(resolutionScale: value),
                            ),
                            onChangeEnd: (_) => onCustomSettingsCommitted(),
                          ),
                        ),
                        Padding(
                          padding: EdgeInsets.zero,
                          child: Row(
                            children: [
                              Expanded(
                                child: Text(
                                  'Max frame rate',
                                  style: theme.textTheme.bodySmall,
                                ),
                              ),
                              Text(
                                '${customSettings.maxFps} fps',
                                style: theme.textTheme.bodySmall,
                              ),
                            ],
                          ),
                        ),
                        Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 0),
                          child: Slider(
                            value: customSettings.maxFps.toDouble(),
                            min: 15,
                            max: 120,
                            divisions: 21,
                            label: '${customSettings.maxFps} fps',
                            onChanged: (value) => onCustomSettingsChanged(
                              customSettings.copyWith(maxFps: value.round()),
                            ),
                            onChangeEnd: (_) => onCustomSettingsCommitted(),
                          ),
                        ),
                      ],
                      Divider(height: metrics.sectionGap),
                      if (!readSessionCanControl())
                        ListTile(
                          leading: const Icon(Icons.visibility),
                          title: const Text('View only'),
                          subtitle: Text(
                            'The host has turned off control for this device. '
                            'You can watch, but taps, keys and clipboard are '
                            'ignored.',
                            style: theme.textTheme.bodySmall,
                          ),
                          dense: compact,
                          contentPadding: tilePadding,
                        ),
                      SwitchListTile(
                        value: soundEnabled,
                        onChanged: onSoundEnabledChanged,
                        title: const Text('Sound'),
                        subtitle: Text(
                          "Play the host's audio",
                          style: theme.textTheme.bodySmall,
                        ),
                        dense: compact,
                        contentPadding: tilePadding,
                      ),
                      SwitchListTile(
                        value: clipboardSyncEnabled,
                        onChanged: onClipboardSyncChanged,
                        title: const Text('Share clipboard'),
                        subtitle: Text(
                          clipboardSyncText,
                          style: theme.textTheme.bodySmall,
                        ),
                        dense: compact,
                        contentPadding: tilePadding,
                      ),
                      Divider(height: metrics.sectionGap),
                      // Windows only, and only meaningful when the host runs
                      // the secure-desktop service — Ctrl+Alt+Del cannot be
                      // synthesised from key events, so this is a distinct
                      // request the host raises via SendSAS.
                      if (hostIsWindows)
                        ListTile(
                          leading: const Icon(Icons.password_outlined),
                          title: const Text('Send Ctrl+Alt+Del'),
                          subtitle: Text(
                            'For the lock or login screen',
                            style: theme.textTheme.bodySmall,
                          ),
                          dense: compact,
                          contentPadding: tilePadding,
                          onTap: () => sendSecureAttention(),
                        ),
                      if (hostIsWindows) Divider(height: metrics.sectionGap),
                      ListTile(
                        leading: const Icon(Icons.bedtime_outlined),
                        title: const Text('Put PC to sleep'),
                        subtitle: Text(
                          'Ends this session; wake it again from the device list',
                          style: theme.textTheme.bodySmall,
                        ),
                        dense: compact,
                        contentPadding: tilePadding,
                        onTap: onSleepHost,
                      ),
                      Divider(height: metrics.sectionGap),
                      // Off by default and clearly labelled experimental: the
                      // pipeline is verified end to end, but a game's diffuse
                      // white lands near 73 nits, which reads as grey on a
                      // laptop beside the UI's own white. Until exposure is
                      // handled, SDR is the better picture and the honest
                      // default — so this offers the choice instead of
                      // pretending it is finished.
                      if (hdrSupported || hdrStatus != null) ...[
                        Padding(
                          padding: EdgeInsets.fromLTRB(
                            0,
                            metrics.sectionGap,
                            0,
                            metrics.labelGap,
                          ),
                          child: Text('HDR', style: theme.textTheme.titleSmall),
                        ),
                        if (hdrSupported)
                          SwitchListTile(
                            value: hdrEnabled,
                            onChanged: onHdrEnabledChanged,
                            title: const Text('HDR passthrough'),
                            subtitle: Text(
                              'Experimental — 10-bit colour straight from the '
                              'host. Reconnects the stream. Games may look '
                              'dimmer than with it off.',
                              style: theme.textTheme.bodySmall,
                            ),
                            dense: compact,
                            contentPadding: tilePadding,
                          ),
                        if (hdrStatus != null)
                          ListTile(
                            leading: const Icon(Icons.hdr_on),
                            title: Text(
                              hdrStatus!,
                              style: theme.textTheme.bodySmall,
                            ),
                            dense: compact,
                            contentPadding: tilePadding,
                          ),
                        Divider(height: metrics.sectionGap),
                      ],
                      if (upscaleSupported) ...[
                        Padding(
                          padding: EdgeInsets.fromLTRB(
                            0,
                            metrics.sectionGap,
                            0,
                            metrics.labelGap,
                          ),
                          child: Text(
                            'Video',
                            style: theme.textTheme.titleSmall,
                          ),
                        ),
                        SwitchListTile(
                          value: upscaleActive,
                          onChanged: onToggleUpscale == null
                              ? null
                              : (_) => onToggleUpscale!(),
                          title: const Text('Upscaling'),
                          subtitle: Text(
                            'Sharper image via GPU (MetalFX)',
                            style: theme.textTheme.bodySmall,
                          ),
                          dense: compact,
                          contentPadding: tilePadding,
                        ),
                        Divider(height: metrics.sectionGap),
                      ],
                      if (touchControls && !nativeTouch) ...[
                        Padding(
                          padding: EdgeInsets.fromLTRB(
                            0,
                            metrics.sectionGap,
                            0,
                            metrics.labelGap,
                          ),
                          child: Text(
                            'Pointer mode',
                            style: theme.textTheme.titleSmall,
                          ),
                        ),
                        Padding(
                          padding: EdgeInsets.zero,
                          child: SegmentedButton<PointerMode>(
                            segments: [
                              ButtonSegment(
                                value: PointerMode.direct,
                                icon: Icon(
                                  Icons.touch_app,
                                  size: compact ? 18 : 20,
                                ),
                                label: compact ? null : const Text('Direct'),
                                tooltip: 'Direct touch — finger maps to screen',
                              ),
                              ButtonSegment(
                                value: PointerMode.trackpad,
                                icon: Icon(
                                  Icons.swipe,
                                  size: compact ? 18 : 20,
                                ),
                                label: compact ? null : const Text('Trackpad'),
                                tooltip: 'Trackpad — drag moves cursor',
                              ),
                            ],
                            selected: {pointerMode},
                            emptySelectionAllowed: false,
                            showSelectedIcon: false,
                            onSelectionChanged: (selected) {
                              if (selected.isNotEmpty) {
                                onPointerModeChanged(selected.first);
                              }
                            },
                          ),
                        ),
                        Padding(
                          padding: EdgeInsets.fromLTRB(
                            0,
                            compact ? 2 : 6,
                            0,
                            compact ? 4 : 8,
                          ),
                          child: Text(
                            trackpad
                                ? 'Drag to move the cursor · tap to left-click'
                                : 'Your finger position maps to the PC screen · tap to click',
                            style: theme.textTheme.bodySmall?.copyWith(
                              color: theme.colorScheme.onSurfaceVariant,
                            ),
                          ),
                        ),
                        if (onMenuButtonEnabledChanged != null)
                          SwitchListTile(
                            value: menuButtonEnabled,
                            onChanged: onMenuButtonEnabledChanged,
                            title: const Text('Floating menu button'),
                            subtitle: Text(
                              'Drag it to any corner · edge-swipe always works',
                              style: theme.textTheme.bodySmall,
                            ),
                            dense: compact,
                            contentPadding: tilePadding,
                          ),
                      ],
                      Padding(
                        padding: EdgeInsets.fromLTRB(
                          0,
                          compact ? 4 : 8,
                          0,
                          compact ? 4 : 8,
                        ),
                        child: Text(
                          nativeTouch
                              ? 'Touch the remote screen directly: tap, swipe or pinch.\n'
                                    'For control, enable StreamBeam Accessibility on the receiving device.\n'
                                    'Swipe from an edge here to open the menu.'
                              : touchControls
                              ? 'Drag from the left or right edge for menu\n'
                                    '1 finger: move cursor · tap: left click\n'
                                    '2 fingers: pinch zoom / pan (local only)\n'
                                    'Quick 2-finger tap: right click'
                              : 'Mouse controls the remote device directly:\n'
                                    'click · drag · right-click · scroll',
                          style: theme.textTheme.bodySmall?.copyWith(
                            color: theme.colorScheme.onSurfaceVariant,
                            height: compact ? 1.25 : 1.35,
                          ),
                        ),
                      ),
                      if (showDiagnostics) ...[
                        Divider(height: metrics.sectionGap),
                        Padding(
                          padding: EdgeInsets.fromLTRB(
                            0,
                            metrics.sectionGap,
                            0,
                            metrics.labelGap,
                          ),
                          child: Text(
                            'Connection',
                            style: theme.textTheme.titleSmall,
                          ),
                        ),
                        Padding(
                          padding: EdgeInsets.zero,
                          child: _DiagnosticsPanel(
                            diagnostics: diagnostics,
                            compact: compact,
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _DiagnosticsPanel extends StatelessWidget {
  const _DiagnosticsPanel({required this.diagnostics, required this.compact});

  final _LiveDiagnostics diagnostics;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final labelStyle = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final valueStyle =
        (compact ? theme.textTheme.bodySmall : theme.textTheme.bodyMedium)
            ?.copyWith(fontFeatures: const [FontFeature.tabularFigures()]);

    final resolution = diagnostics.hasResolution
        ? '${diagnostics.width}×${diagnostics.height}'
        : '—';
    final fps = diagnostics.renderFps > 0.05
        ? diagnostics.targetFps > 0
              ? '${diagnostics.renderFps.toStringAsFixed(0)} fps (${diagnostics.targetFps} target)'
              : '${diagnostics.renderFps.toStringAsFixed(0)} fps'
        : diagnostics.targetFps > 0
        ? '0 fps (${diagnostics.targetFps} target)'
        : '—';
    final rate = _formatDataRate(diagnostics.bytesPerSec);
    final codec = diagnostics.codec.isNotEmpty ? diagnostics.codec : '—';
    final rtt = diagnostics.networkRttMs > 0
        ? '${diagnostics.networkRttMs.toStringAsFixed(1)} ms'
        : '—';
    final oneWay = diagnostics.networkRttMs > 0
        ? '~${(diagnostics.networkRttMs / 2).toStringAsFixed(1)} ms'
        : '—';

    return Column(
      children: [
        _DiagRow(
          label: 'Resolution',
          value: resolution,
          labelStyle: labelStyle,
          valueStyle: valueStyle,
        ),
        _DiagRow(
          label: 'Frame rate',
          value: fps,
          labelStyle: labelStyle,
          valueStyle: valueStyle,
        ),
        _DiagRow(
          label: 'Data rate',
          value: rate,
          labelStyle: labelStyle,
          valueStyle: valueStyle,
        ),
        _DiagRow(
          label: 'Codec',
          value: codec,
          labelStyle: labelStyle,
          valueStyle: valueStyle,
        ),
        _DiagRow(
          label: 'Network RTT',
          value: rtt,
          labelStyle: labelStyle,
          valueStyle: valueStyle,
        ),
        _DiagRow(
          label: 'Input transport',
          value: oneWay,
          labelStyle: labelStyle,
          valueStyle: valueStyle,
        ),
        _DiagRow(
          label: 'Video transport',
          value: oneWay,
          labelStyle: labelStyle,
          valueStyle: valueStyle,
        ),
        Padding(
          padding: const EdgeInsets.only(top: 4),
          child: Text(
            'Transport estimates exclude host processing and video decode/display.',
            style: labelStyle,
            textAlign: TextAlign.center,
          ),
        ),
      ],
    );
  }

  static String _formatDataRate(double bytesPerSec) {
    if (bytesPerSec <= 0) return '—';
    if (bytesPerSec < 1024) {
      return '${bytesPerSec.round()} B/s';
    }
    if (bytesPerSec < 1024 * 1024) {
      return '${(bytesPerSec / 1024).toStringAsFixed(1)} KB/s';
    }
    return '${(bytesPerSec / (1024 * 1024)).toStringAsFixed(1)} MB/s';
  }
}

class _DiagRow extends StatelessWidget {
  const _DiagRow({
    required this.label,
    required this.value,
    required this.labelStyle,
    required this.valueStyle,
  });

  final String label;
  final String value;
  final TextStyle? labelStyle;
  final TextStyle? valueStyle;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 3),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Expanded(flex: 2, child: Text(label, style: labelStyle)),
          Expanded(
            flex: 3,
            child: Text(value, style: valueStyle, textAlign: TextAlign.end),
          ),
        ],
      ),
    );
  }
}

class _MenuMetrics {
  const _MenuMetrics({
    required this.compact,
    required this.screenWidth,
    required this.insets,
  });

  final bool compact;
  final double screenWidth;
  final EdgeInsets insets;

  /// The single horizontal inset every row in the sidebar aligns to.
  ///
  /// Previously each kind of row added its own: the list added one gutter,
  /// tiles added another via `contentPadding`, section headers added that plus
  /// 4, and the dropdown something else again — so labels, switches and
  /// headings all started at different x. One value, applied once by the list,
  /// and every child sits flush to it.
  ///
  /// Fixed rather than derived from screen width: the panel is a roughly fixed
  /// width, so scaling with the *screen* made a wide display feel cramped
  /// (the clamp bottomed out at 6px) for no benefit.
  double get gutter => compact ? 12 : 16;

  /// Space above a section heading — the rhythm that separates groups.
  double get sectionGap => compact ? 10 : 16;

  /// Space between a heading and the control it labels.
  double get labelGap => compact ? 2 : 4;

  double get top => math.max(insets.top, compact ? 6 : 12);

  double get bottom => math.max(insets.bottom, compact ? 8 : 16);
}

/// Whether the host lets this device control it (`true` if unknown).
bool readSessionCanControl() {
  try {
    return sessionCanControl();
  } catch (_) {
    return true;
  }
}

/// The persisted clipboard-sync choice; `false` if it can't be read.
bool readClipboardSync() {
  try {
    return clipboardSyncEnabled();
  } catch (_) {
    return false;
  }
}

/// Shared explanation for the clipboard toggle (watch and beam screens).
const clipboardSyncText =
    'Copy text on one device, paste on the other. Off by default, because '
    'copied passwords would travel too.';
