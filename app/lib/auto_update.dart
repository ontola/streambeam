// Desktop self-update (docs/UPDATES.md).
//
// Windows and macOS release builds check the signed update manifest shortly
// after start and then every six hours. A newer version is downloaded and
// verified in the background; the user then gets a bar with "Restart to
// update". Nothing restarts on its own, so a running stream is never cut off.
// Mobile updates through the app stores; Linux and debug builds skip this.

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart' show ValueListenable, kDebugMode;
import 'package:flutter/material.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:url_launcher/url_launcher.dart';

import 'src/rust/api/update.dart';

/// The downloaded update waiting for a restart, or null.
final ValueNotifier<UpdateInfo?> updateReady = ValueNotifier(null);

const _firstCheckDelay = Duration(seconds: 30);
const _checkInterval = Duration(hours: 6);

Timer? _timer;
String? _currentVersion;
bool _checking = false;

/// Start background update checks. Safe to call on any platform: it does
/// nothing where self-update does not apply.
Future<void> startAutoUpdate() async {
  if (kDebugMode || !(Platform.isWindows || Platform.isMacOS)) return;
  try {
    if (!updateSupported()) return;
    unawaited(updateCleanup());
    _currentVersion = (await PackageInfo.fromPlatform()).version;
  } catch (e) {
    debugPrint('auto-update unavailable: $e');
    return;
  }
  _timer?.cancel();
  Timer(_firstCheckDelay, () => unawaited(_check()));
  _timer = Timer.periodic(_checkInterval, (_) => unawaited(_check()));
}

Future<void> _check() async {
  final current = _currentVersion;
  if (current == null || _checking || updateReady.value != null) return;
  _checking = true;
  try {
    final info = await updateCheckAndDownload(currentVersion: current);
    if (info != null) updateReady.value = info;
  } catch (e) {
    // Offline, mirror down, or not yet published: try again next interval.
    debugPrint('update check failed: $e');
  } finally {
    _checking = false;
  }
}

/// Install the downloaded update and restart into it.
Future<void> installUpdateAndRestart(BuildContext context) async {
  final messenger = ScaffoldMessenger.maybeOf(context);
  try {
    await updateInstallAndRelaunch();
    exit(0);
  } catch (e) {
    messenger?.showSnackBar(
      SnackBar(
        content: Text('Update failed: $e'),
        duration: const Duration(seconds: 8),
      ),
    );
  }
}

/// Wraps the app: shows a slim bar at the bottom once an update is ready.
class UpdateBarHost extends StatefulWidget {
  const UpdateBarHost({
    super.key,
    required this.streaming,
    required this.child,
  });

  /// True while a stream fills the window; the bar stays out of the picture.
  final ValueListenable<bool> streaming;
  final Widget child;

  @override
  State<UpdateBarHost> createState() => _UpdateBarHostState();
}

class _UpdateBarHostState extends State<UpdateBarHost> {
  bool _dismissed = false;
  bool _installing = false;

  @override
  Widget build(BuildContext context) {
    return ValueListenableBuilder<bool>(
      valueListenable: widget.streaming,
      builder: (context, streaming, _) => ValueListenableBuilder<UpdateInfo?>(
        valueListenable: updateReady,
        builder: (context, info, _) {
          final show = info != null && !_dismissed && !streaming;
          return Column(
            children: [
              Expanded(child: widget.child),
              if (show) _bar(context, info),
            ],
          );
        },
      ),
    );
  }

  Widget _bar(BuildContext context, UpdateInfo info) {
    final colors = Theme.of(context).colorScheme;
    final notes = info.notesUrl;
    return Material(
      color: colors.secondaryContainer,
      child: SafeArea(
        top: false,
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 6, 8, 6),
          child: Row(
            children: [
              Icon(Icons.system_update_alt, color: colors.onSecondaryContainer),
              const SizedBox(width: 12),
              Expanded(
                child: Semantics(
                  liveRegion: true,
                  child: Text(
                    'StreamBeam ${info.version} is ready to install.',
                    style: TextStyle(color: colors.onSecondaryContainer),
                  ),
                ),
              ),
              if (notes != null)
                TextButton(
                  onPressed: () => launchUrl(
                    Uri.parse(notes),
                    mode: LaunchMode.externalApplication,
                  ),
                  child: const Text("What's new"),
                ),
              TextButton(
                onPressed: () => setState(() => _dismissed = true),
                child: const Text('Later'),
              ),
              FilledButton(
                onPressed: _installing
                    ? null
                    : () async {
                        setState(() => _installing = true);
                        await installUpdateAndRestart(context);
                        if (mounted) setState(() => _installing = false);
                      },
                child: Text(_installing ? 'Installing…' : 'Restart to update'),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
