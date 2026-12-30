import 'dart:async';

import 'package:flutter/material.dart';

import 'main.dart' show showErrorToast;
import 'src/rust/api.dart';
import 'ui.dart';

/// "Who can connect": every device that may reach this host without asking
/// again, connected or not, with view-only and remove controls.
///
/// A device lands here once someone approves it on this host. Removing it
/// closes any open connection and means it needs the QR code and a new
/// approval to come back.
class AccessPage extends StatefulWidget {
  const AccessPage({
    required this.hostName,
    this.onPairAnother,
    this.managedByService = false,
    super.key,
  });

  final String hostName;

  /// The Windows service runs the host ("Allow access when locked"). The
  /// list then comes from the shared pairing file and the service applies
  /// changes within a few seconds; who is connected right now is unknown.
  final bool managedByService;

  /// Shows this host's QR code. The page closes first so the dialog lands on
  /// the main screen.
  final VoidCallback? onPairAnother;

  @override
  State<AccessPage> createState() => _AccessPageState();
}

class _AccessPageState extends State<AccessPage> {
  List<HostPairedDevice> _devices = const [];
  String? _error;
  Timer? _poll;

  @override
  void initState() {
    super.initState();
    _load();
    // Connection state and "last connected" change while the page is open.
    _poll = Timer.periodic(const Duration(seconds: 2), (_) => _load());
  }

  @override
  void dispose() {
    _poll?.cancel();
    super.dispose();
  }

  void _load() {
    if (!mounted) return;
    try {
      final next = hostPairedDevices();
      setState(() {
        _devices = next;
        _error = null;
      });
    } catch (e) {
      setState(() => _error = e.toString());
    }
  }

  void _setControl(HostPairedDevice d, bool allow) {
    try {
      hostSetDeviceControl(pubkey: d.pubkey, allow: allow);
    } catch (e) {
      showErrorToast(e.toString());
    }
    _load();
  }

  Future<void> _remove(HostPairedDevice d) async {
    final sure = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text('Remove ${d.name}?'),
        content: Text(
          d.connected
              ? '${d.name} is connected now and will be disconnected. '
                    'To come back it needs to scan the QR code again, and '
                    'you need to approve it.'
              : 'To connect again, ${d.name} needs to scan the QR code, '
                    'and you need to approve it.',
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            style: FilledButton.styleFrom(
              backgroundColor: Theme.of(ctx).colorScheme.error,
              foregroundColor: Theme.of(ctx).colorScheme.onError,
            ),
            onPressed: () => Navigator.pop(ctx, true),
            child: const Text('Remove'),
          ),
        ],
      ),
    );
    if (sure != true) return;
    try {
      hostForgetDevice(pubkey: d.pubkey);
    } catch (e) {
      showErrorToast(e.toString());
    }
    _load();
  }

  Widget _deviceRow(BuildContext context, HostPairedDevice d, DateTime now) {
    final theme = Theme.of(context);
    final name = d.name.isEmpty ? 'Unnamed device' : d.name;
    return ListTile(
      leading: Icon(
        d.canControl ? Icons.devices : Icons.visibility,
        color: d.connected
            ? theme.colorScheme.primary
            : theme.colorScheme.onSurfaceVariant,
      ),
      title: Row(
        children: [
          Flexible(child: Text(name, overflow: TextOverflow.ellipsis)),
          if (d.connected) ...[
            const SizedBox(width: 8),
            const StatusChip(label: 'Connected', highlight: true),
          ],
        ],
      ),
      subtitle: Text(deviceAccessSubtitle(d, now)),
      isThreeLine: true,
      trailing: PopupMenuButton<String>(
        tooltip: 'Options for $name',
        icon: const Icon(Icons.more_vert),
        onSelected: (choice) {
          switch (choice) {
            case 'view':
              _setControl(d, false);
            case 'control':
              _setControl(d, true);
            case 'remove':
              unawaited(_remove(d));
          }
        },
        itemBuilder: (_) => [
          if (d.canControl)
            const PopupMenuItem(
              value: 'view',
              child: ListTile(
                leading: Icon(Icons.visibility),
                title: Text('Make view only'),
                subtitle: Text('It can watch, not control'),
              ),
            )
          else
            const PopupMenuItem(
              value: 'control',
              child: ListTile(
                leading: Icon(Icons.mouse),
                title: Text('Allow control'),
                subtitle: Text('Mouse, keyboard and gamepads'),
              ),
            ),
          PopupMenuItem(
            value: 'remove',
            child: ListTile(
              leading: Icon(
                Icons.delete_outline,
                color: theme.colorScheme.error,
              ),
              title: Text(
                'Remove access',
                style: TextStyle(color: theme.colorScheme.error),
              ),
            ),
          ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final muted = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final host = widget.hostName.isEmpty ? 'this device' : widget.hostName;
    final now = DateTime.now();

    return Scaffold(
      appBar: AppBar(title: const Text('Who can connect')),
      body: SafeArea(
        child: CenteredContent(
          child: ListView(
            padding: const EdgeInsets.all(16),
            children: [
              Text(
                'These devices can connect to $host without asking you '
                'again. A new device needs this device\'s QR code, and you '
                'approve it here.',
                style: theme.textTheme.bodyMedium?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
              if (widget.managedByService) ...[
                const SizedBox(height: 12),
                const StatusNotice(
                  message:
                      'The background service runs sharing while "Allow '
                      'access when locked" is on. Changes here reach it '
                      'within a few seconds; whether a device is connected '
                      'right now isn\'t shown.',
                ),
              ],
              const SizedBox(height: 16),
              if (_error != null)
                StatusNotice(message: _error!, isError: true)
              else if (_devices.isEmpty)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 24),
                  child: Column(
                    children: [
                      Icon(
                        Icons.lock_outline,
                        size: 40,
                        color: theme.colorScheme.primary,
                      ),
                      const SizedBox(height: 12),
                      Text(
                        'No devices yet',
                        style: theme.textTheme.titleMedium,
                      ),
                      const SizedBox(height: 4),
                      Text(
                        'Nobody else can reach $host until you pair a device.',
                        style: muted,
                        textAlign: TextAlign.center,
                      ),
                    ],
                  ),
                )
              else ...[
                SectionHeader(
                  'Paired devices',
                  trailing: Text('${_devices.length}', style: muted),
                ),
                Card(
                  clipBehavior: Clip.antiAlias,
                  child: Column(
                    children: [
                      for (final (i, d) in _devices.indexed) ...[
                        if (i > 0) const Divider(height: 1),
                        _deviceRow(context, d, now),
                      ],
                    ],
                  ),
                ),
              ],
              if (widget.onPairAnother != null) ...[
                const SizedBox(height: 16),
                Center(
                  child: OutlinedButton.icon(
                    icon: const Icon(Icons.qr_code_2),
                    label: const Text('Pair another device'),
                    onPressed: () {
                      Navigator.of(context).pop();
                      widget.onPairAnother!();
                    },
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

/// "Full control · last connected 2 hours ago", then "Key ab12-cd34-ef56".
String deviceAccessSubtitle(HostPairedDevice d, DateTime now) {
  final parts = <String>[d.canControl ? 'Full control' : 'View only'];
  if (!d.connected) {
    final seen = d.lastSeenUnix;
    final paired = d.pairedUnix;
    if (seen != null) {
      parts.add('last connected ${relativeTime(_fromUnix(seen), now)}');
    } else if (paired != null) {
      parts.add('paired ${relativeTime(_fromUnix(paired), now)}');
    }
  }
  return '${parts.join(' · ')}\nKey ${d.fingerprint}';
}

DateTime _fromUnix(int seconds) =>
    DateTime.fromMillisecondsSinceEpoch(seconds * 1000);

/// "just now", "5 minutes ago", "yesterday", "12 days ago", or a date.
String relativeTime(DateTime then, DateTime now) {
  final d = now.difference(then);
  if (d.inMinutes < 1) return 'just now';
  if (d.inMinutes < 60) return _plural(d.inMinutes, 'minute');
  if (d.inHours < 24) return _plural(d.inHours, 'hour');
  if (d.inDays == 1) return 'yesterday';
  if (d.inDays < 30) return '${d.inDays} days ago';
  const months = [
    'Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', //
    'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec',
  ];
  final date = '${then.day} ${months[then.month - 1]}';
  return then.year == now.year ? 'on $date' : 'on $date ${then.year}';
}

String _plural(int n, String unit) =>
    n == 1 ? '1 $unit ago' : '$n ${unit}s ago';
