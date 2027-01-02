import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:sentry_flutter/sentry_flutter.dart';

/// Project `streambeam` on Ontola's own GlitchTip (monitor.ontola.io), which
/// speaks the Sentry protocol, so the Sentry SDK is used as is. A DSN only
/// allows sending events, so it is fine in a public repo; `--dart-define=SENTRY_DSN=` (empty) turns
/// Sentry off entirely, e.g. for a fork.
const _sentryDsn = String.fromEnvironment(
  'SENTRY_DSN',
  defaultValue: 'https://4389d816978543a9b619cb5da6332c9e@monitor.ontola.io/15',
);

const _settingsFile = 'error_reporting.json';

/// Crash reports and feedback, both through Sentry.
///
/// Feedback is sent only when someone presses Send in the feedback dialog.
/// Crash reports are opt-in: until the switch in that dialog is on, Sentry
/// runs without its native SDK and drops every event that is not feedback.
/// Either way there are no breadcrumbs, screenshots, sessions or traces, and
/// [scrubText] takes addresses, pairing payloads, paths and this device's
/// name out of whatever text is sent.
class ErrorReporting {
  ErrorReporting._();
  static final instance = ErrorReporting._();

  /// Whether crash reports are on. Listen to rebuild a switch.
  final ValueNotifier<bool> crashReports = ValueNotifier<bool>(false);

  /// Reference of the last error that was reported, offered as context in
  /// the feedback dialog so a message can be tied to the crash it is about.
  final ValueNotifier<String?> lastErrorId = ValueNotifier<String?>(null);

  String? _dataDir;
  bool _started = false;
  final _sensitive = <String>{};

  bool get available => _sentryDsn.isNotEmpty;

  String get environment => kDebugMode
      ? 'debug'
      : kProfileMode
      ? 'profile'
      : 'production';

  /// Reads the saved choice and starts Sentry. Safe to call before `runApp`;
  /// never throws, because the app must start whatever Sentry does.
  Future<void> init(String dataDir) async {
    _dataDir = dataDir;
    try {
      final file = File('$dataDir/$_settingsFile');
      if (await file.exists()) {
        final json = jsonDecode(await file.readAsString());
        crashReports.value = json is Map && json['crash_reports'] == true;
      }
    } catch (e) {
      debugPrint('StreamBeam: could not read error reporting setting ($e)');
    }
    await _start();
  }

  /// Turns crash reports on or off, saves the choice and restarts Sentry so
  /// the native crash handler follows it.
  Future<void> setCrashReports(bool on) async {
    crashReports.value = on;
    final dir = _dataDir;
    if (dir != null) {
      try {
        await File(
          '$dir/$_settingsFile',
        ).writeAsString(jsonEncode({'crash_reports': on}));
      } catch (e) {
        debugPrint('StreamBeam: could not save error reporting setting ($e)');
      }
    }
    if (_started) {
      await Sentry.close();
      _started = false;
    }
    await _start();
  }

  /// A string that must never leave the device, such as this device's name.
  void addSensitive(String value) {
    final v = value.trim();
    if (v.length >= 3) _sensitive.add(v);
  }

  /// Reports an error the app already shows to the user (the red toast).
  /// Those carry the most useful diagnostics, but they are caught, so Sentry
  /// would never see them on its own.
  void reportShownError(String message) {
    if (!_started || !crashReports.value) return;
    unawaited(
      Sentry.captureMessage(
        message,
        level: SentryLevel.error,
        withScope: (scope) => scope.setTag('source', 'error_toast'),
      ).then(_rememberId),
    );
  }

  /// Reports a caught exception, for code that recovers but wants to know.
  void reportException(Object error, StackTrace? stackTrace) {
    if (!_started || !crashReports.value) return;
    unawaited(
      Sentry.captureException(error, stackTrace: stackTrace).then(_rememberId),
    );
  }

  /// Sends feedback. Returns false when nothing could be sent.
  ///
  /// Feedback goes out as an ordinary info-level event tagged
  /// `soort=feedback`, not through `captureFeedback`: Ontola's GlitchTip
  /// stores standalone feedback but shows it nowhere and mails nobody about
  /// it (ontola-internal `strategie/app-werkwijze.md` §2). It is sent even
  /// when crash reports are off, because the person pressed Send.
  Future<bool> sendFeedback({
    required String message,
    String? contact,
    required Map<String, String> context,
    String? errorId,
  }) async {
    if (!_started) return false;
    final id = await Sentry.captureEvent(
      feedbackEvent(
        message: message,
        contact: contact,
        context: context,
        errorId: errorId,
      ),
    );
    return id != SentryId.empty();
  }

  void _rememberId(SentryId id) {
    if (id != SentryId.empty()) lastErrorId.value = id.toString();
  }

  Future<void> _start() async {
    if (!available || _started) return;
    final crash = crashReports.value;
    try {
      await SentryFlutter.init((options) {
        options
          ..dsn = _sentryDsn
          ..environment = environment
          ..sendDefaultPii = false
          // The native SDKs catch crashes in the video and audio paths, but
          // they also send on their own, so they only start after opt-in.
          ..autoInitializeNativeSdk = crash
          ..enableNativeCrashHandling = crash
          ..enableAutoSessionTracking = false
          ..enableAutoPerformanceTracing = false
          ..enableUserInteractionTracing = false
          ..enableFramesTracking = false
          ..tracesSampleRate = null
          ..attachScreenshot = false
          ..attachViewHierarchy = false
          ..attachThreads = false
          ..reportPackages = false
          // Log lines and breadcrumbs hold host addresses and pairing links.
          ..maxBreadcrumbs = 0
          ..enablePrintBreadcrumbs = false
          ..enableAutoNativeBreadcrumbs = false
          ..enableUserInteractionBreadcrumbs = false
          ..beforeSend = ((event, hint) => filter(event));
      });
      _started = true;
    } catch (e) {
      debugPrint('StreamBeam: Sentry did not start ($e)');
    }
  }

  /// Lets feedback through always and everything else only after opt-in,
  /// scrubbed either way.
  SentryEvent? filter(SentryEvent event) {
    if (isFeedback(event)) return scrub(event);
    return crashReports.value ? scrub(event) : null;
  }

  /// Removes what could identify a person or their network from an event.
  /// The contact details someone typed into the feedback dialog stay: they
  /// were given on purpose, so we can answer.
  SentryEvent scrub(SentryEvent event) {
    final feedback = isFeedback(event);
    event.serverName = null;
    final user = event.user;
    event.user = feedback && user != null
        ? SentryUser(
            email: user.email,
            username: user.username,
            name: user.name,
          )
        : null;
    event.breadcrumbs = null;
    event.request = null;
    final device = event.contexts.device;
    if (device != null) device.name = null;
    final message = event.message;
    if (message != null) {
      message.formatted = scrubText(message.formatted, _sensitive);
      message.params = null;
    }
    for (final e in event.exceptions ?? const <SentryException>[]) {
      if (e.value != null) e.value = scrubText(e.value!, _sensitive);
      for (final f in e.stackTrace?.frames ?? const <SentryStackFrame>[]) {
        if (f.absPath != null) f.absPath = scrubText(f.absPath!, _sensitive);
        if (f.fileName != null) f.fileName = scrubText(f.fileName!, _sensitive);
      }
    }
    // GlitchTip shows `extra` on the issue page; contexts are less visible.
    // ignore: deprecated_member_use
    final extra = event.extra;
    if (extra != null && extra['feedback'] is String) {
      // What someone typed is theirs to send, but a pasted pairing link or
      // address still gets cut: it is never needed to understand a bug.
      // ignore: deprecated_member_use
      event.extra = {
        ...extra,
        'feedback': scrubText(extra['feedback'] as String, const {}),
      };
    }
    return event;
  }
}

bool isFeedback(SentryEvent event) => event.tags?['soort'] == 'feedback';

/// The event the feedback dialog sends: `Feedback (<screen>)` as the title,
/// never text the person typed, because the title ends up in GlitchTip's
/// alert mail (sent through Postmark in the US). The whole text goes in
/// `extra.feedback`, the dialog's context in tags, and the contact in `user`
/// only when the person filled it in.
@visibleForTesting
SentryEvent feedbackEvent({
  required String message,
  String? contact,
  required Map<String, String> context,
  String? errorId,
}) {
  final text = message.trim();
  final c = contact?.trim() ?? '';
  final isEmail = _email.hasMatch(c);
  // Its own random id as fingerprint, so two messages that start the same
  // way are still two GlitchTip issues. New per message; says nothing about
  // the device or the person.
  final id = SentryId.newId();
  return SentryEvent(
    eventId: id,
    fingerprint: ['feedback', id.toString()],
    level: SentryLevel.info,
    message: SentryMessage('Feedback (${context['screen'] ?? 'app'})'),
    tags: {'soort': 'feedback', ...context, 'error_ref': ?errorId},
    // ignore: deprecated_member_use
    extra: {'feedback': text},
    user: c.isEmpty
        ? null
        : SentryUser(
            email: isEmail ? c : null,
            // SentryUser needs an id, username or email; a typed name is
            // sent as both username and name.
            username: isEmail ? null : c,
            name: isEmail ? null : c,
          ),
  );
}

final _pairing = RegExp(
  r'(https?://\S*#)?sbm1:[A-Za-z0-9_\-+/=.:]+',
  caseSensitive: false,
);
final _email = RegExp(r'[\w.+-]+@[\w-]+(\.[\w-]+)+');
final _ipv4 = RegExp(r'\b(?:\d{1,3}\.){3}\d{1,3}(?::\d{1,5})?\b');
// Full form (four or more colons), or any form with "::". Line:column
// pairs such as `main.dart:12:5` have too few colons to match.
const _h = '[0-9a-fA-F]{1,4}';
const _hs = '$_h(?::$_h)*';
final _ipv6 = RegExp(
  '\\[?(?:(?:$_h:){4,7}$_h|$_hs::(?:$_hs)?|::$_hs)'
  r'(?:%[\w.]+)?\]?(?::\d{1,5})?',
);
final _homeDir = RegExp(r'(/Users/|/home/|[A-Za-z]:\\Users\\)[^/\\\s]+');

/// Takes pairing payloads, e-mail addresses, IP addresses, user names in
/// paths and the given [sensitive] strings out of [text].
@visibleForTesting
String scrubText(String text, Set<String> sensitive) {
  var out = text
      .replaceAll(_pairing, '[pairing link]')
      .replaceAll(_email, '[email]')
      .replaceAll(_ipv6, '[address]')
      .replaceAll(_ipv4, '[address]')
      .replaceAllMapped(_homeDir, (m) => '${m[1]}[user]');
  for (final s in sensitive) {
    out = out.replaceAll(s, '[device]');
  }
  return out;
}
