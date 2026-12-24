import 'dart:io';

import 'package:flutter/material.dart';
import 'package:package_info_plus/package_info_plus.dart';
import 'package:url_launcher/url_launcher.dart';

import 'error_reporting.dart';

final _privacyUrl = Uri.parse('https://streambeam.eu/privacy/');

/// The app bar's feedback button.
class FeedbackButton extends StatelessWidget {
  const FeedbackButton({super.key, this.screen = 'home'});

  /// Shown and sent as context, so we know where the person was.
  final String screen;

  @override
  Widget build(BuildContext context) {
    if (!ErrorReporting.instance.available) return const SizedBox.shrink();
    return IconButton(
      tooltip: 'Send feedback',
      icon: const Icon(Icons.feedback_outlined),
      onPressed: () => showFeedbackDialog(context, screen: screen),
    );
  }
}

/// The context sent with feedback: only what is needed to place the report,
/// and exactly what the dialog lists.
Future<Map<String, String>> feedbackContext(String screen) async {
  var version = 'unknown';
  try {
    final info = await PackageInfo.fromPlatform();
    version = '${info.version} (${info.buildNumber})';
  } catch (_) {}
  var os = Platform.operatingSystemVersion;
  if (os.length > 60) os = os.substring(0, 60);
  return {
    'screen': screen,
    'app_version': version,
    'platform': '${Platform.operatingSystem} $os',
  };
}

Future<void> showFeedbackDialog(
  BuildContext context, {
  String screen = 'home',
}) async {
  final details = await feedbackContext(screen);
  if (!context.mounted) return;
  final sent = await showDialog<bool>(
    context: context,
    builder: (_) => FeedbackDialog(details: details),
  );
  if (sent == null || !context.mounted) return;
  ScaffoldMessenger.maybeOf(context)?.showSnackBar(
    SnackBar(
      behavior: SnackBarBehavior.floating,
      content: Text(
        sent
            ? 'Thanks, your feedback was sent.'
            : 'Could not send feedback. Please try again later.',
      ),
    ),
  );
}

class FeedbackDialog extends StatefulWidget {
  const FeedbackDialog({super.key, required this.details, this.send});

  final Map<String, String> details;

  /// Replaces the real send in tests.
  final Future<bool> Function({
    required String message,
    String? contact,
    required Map<String, String> context,
    String? errorId,
  })?
  send;

  @override
  State<FeedbackDialog> createState() => _FeedbackDialogState();
}

class _FeedbackDialogState extends State<FeedbackDialog> {
  final _message = TextEditingController();
  final _contact = TextEditingController();
  late final String? _errorId = ErrorReporting.instance.lastErrorId.value;
  bool _includeError = true;
  bool _sending = false;

  @override
  void initState() {
    super.initState();
    _message.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _message.dispose();
    _contact.dispose();
    super.dispose();
  }

  Future<void> _send() async {
    setState(() => _sending = true);
    final send = widget.send ?? ErrorReporting.instance.sendFeedback;
    var ok = false;
    try {
      ok = await send(
        message: _message.text,
        contact: _contact.text,
        context: widget.details,
        errorId: _includeError ? _errorId : null,
      );
    } catch (_) {}
    if (mounted) Navigator.of(context).pop(ok);
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final muted = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final reporting = ErrorReporting.instance;
    final lines = <String>[
      'App version ${widget.details['app_version']}',
      'Platform: ${widget.details['platform']}',
      'Screen: ${widget.details['screen']}',
    ];
    return AlertDialog(
      title: const Text('Send feedback'),
      scrollable: true,
      content: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 420),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            TextField(
              key: const Key('feedback-message'),
              controller: _message,
              autofocus: true,
              minLines: 3,
              maxLines: 8,
              textCapitalization: TextCapitalization.sentences,
              decoration: const InputDecoration(
                labelText: 'What went wrong, or what could be better?',
                alignLabelWithHint: true,
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: 12),
            TextField(
              key: const Key('feedback-contact'),
              controller: _contact,
              keyboardType: TextInputType.emailAddress,
              decoration: const InputDecoration(
                labelText: 'Email or name (optional)',
                helperText: 'Only if you would like a reply',
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: 16),
            Text(
              'Sent along with your message',
              style: theme.textTheme.labelLarge,
            ),
            const SizedBox(height: 4),
            for (final l in lines) Text(l, style: muted),
            if (_errorId != null)
              CheckboxListTile(
                contentPadding: EdgeInsets.zero,
                dense: true,
                value: _includeError,
                onChanged: (v) => setState(() => _includeError = v ?? false),
                title: Text(
                  'Link to the last error (${_errorId.substring(0, 8)})',
                  style: muted,
                ),
              ),
            const SizedBox(height: 8),
            ValueListenableBuilder<bool>(
              valueListenable: reporting.crashReports,
              builder: (context, on, _) => SwitchListTile(
                key: const Key('crash-reports'),
                contentPadding: EdgeInsets.zero,
                value: on,
                onChanged: (v) => reporting.setCrashReports(v),
                title: const Text('Send crash reports automatically'),
                subtitle: Text(
                  'Errors and crashes, without addresses, names or what '
                  'is on screen',
                  style: muted,
                ),
              ),
            ),
            Align(
              alignment: Alignment.centerLeft,
              child: TextButton(
                style: TextButton.styleFrom(padding: EdgeInsets.zero),
                onPressed: () => launchUrl(
                  _privacyUrl,
                  mode: LaunchMode.externalApplication,
                ),
                child: const Text('Privacy'),
              ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: _sending ? null : () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('feedback-send'),
          onPressed: _sending || _message.text.trim().isEmpty ? null : _send,
          child: Text(_sending ? 'Sending…' : 'Send'),
        ),
      ],
    );
  }
}
