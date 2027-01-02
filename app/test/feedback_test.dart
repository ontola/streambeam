import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:sentry_flutter/sentry_flutter.dart';
import 'package:streambeam/error_reporting.dart';
import 'package:streambeam/feedback.dart';

void main() {
  group('scrubText', () {
    test('removes pairing links, addresses, e-mail and user names', () {
      final out = scrubText(
        'Open https://streambeam.eu/session/#sbm1:AbC-12_x.y: failed; '
        'raw sbm1:Zz9 too. Host 192.168.1.20:47989 and [fe80::1%en0] and '
        '2a02:a46b:1234:5678::9 unreachable. Mail joe@example.com. '
        r'Log at /Users/joep/.streambeam/x and C:\Users\Joep\AppData. '
        "Device Joep's MacBook Pro.",
        {"Joep's MacBook Pro"},
      );
      expect(out, isNot(contains('sbm1')));
      expect(out, isNot(contains('192.168')));
      expect(out, isNot(contains('fe80')));
      expect(out, isNot(contains('2a02')));
      expect(out, isNot(contains('example.com')));
      expect(out, isNot(contains('joep/')));
      expect(out, isNot(contains(r'Users\Joep')));
      expect(out, isNot(contains('MacBook')));
      expect(out, contains('[pairing link]'));
      expect(out, contains('/Users/[user]/.streambeam/x'));
    });

    test('leaves ordinary diagnostics alone', () {
      const text =
          'MediaCodec error 0x80001001 at main.dart:12:5, 1920x1080@120';
      expect(scrubText(text, const {}), text);
    });
  });

  test('scrub drops identifying event fields', () {
    final event = SentryEvent(
      serverName: 'joeps-mac',
      user: SentryUser(id: 'x', ipAddress: '10.0.0.2'),
      message: SentryMessage('connect to 10.0.0.2 failed'),
      contexts: Contexts(device: SentryDevice(name: 'Joep phone')),
    );
    final out = ErrorReporting.instance.scrub(event);
    expect(out.serverName, isNull);
    expect(out.user, isNull);
    expect(out.contexts.device?.name, isNull);
    expect(out.message?.formatted, 'connect to [address] failed');
  });

  group('feedback event', () {
    test('is an info message tagged soort=feedback with context', () {
      final e = feedbackEvent(
        message: 'Audio stutters\nafter 10 minutes on 192.168.1.5',
        contact: ' joe@example.com ',
        context: const {'screen': 'home', 'app_version': '0.2.1 (5)'},
        errorId: 'abc',
      );
      expect(e.level, SentryLevel.info);
      expect(e.message?.formatted, 'Feedback (home)');
      // ignore: deprecated_member_use
      expect(e.extra?['feedback'], startsWith('Audio stutters'));
      expect(e.tags, {
        'soort': 'feedback',
        'screen': 'home',
        'app_version': '0.2.1 (5)',
        'error_ref': 'abc',
      });
      expect(e.user?.email, 'joe@example.com');
      final again = feedbackEvent(message: 'Audio stutters', context: const {});
      expect(e.fingerprint, ['feedback', e.eventId.toString()]);
      expect(again.fingerprint, isNot(e.fingerprint));
      expect(e.user?.name, isNull);
    });

    test('puts a name in user.name and leaves user out when empty', () {
      final named = feedbackEvent(
        message: 'hi',
        contact: 'Joe',
        context: const {},
      );
      expect(named.user?.name, 'Joe');
      expect(named.user?.email, isNull);
      expect(
        feedbackEvent(message: 'hi', contact: '  ', context: const {}).user,
        isNull,
      );
    });

    test('passes the filter with crash reports off and keeps the contact', () {
      ErrorReporting.instance.crashReports.value = false;
      final out = ErrorReporting.instance.filter(
        feedbackEvent(
          message: 'Stream froze at 10.0.0.2',
          contact: 'joe@example.com',
          context: const {},
        ),
      );
      expect(out, isNotNull);
      expect(out!.user?.email, 'joe@example.com');
      expect(out.user?.ipAddress, isNull);
      // ignore: deprecated_member_use
      expect(out.extra?['feedback'], 'Stream froze at [address]');
    });

    test('errors are dropped while crash reports are off', () {
      ErrorReporting.instance.crashReports.value = false;
      expect(
        ErrorReporting.instance.filter(
          SentryEvent(message: SentryMessage('x')),
        ),
        isNull,
      );
      ErrorReporting.instance.crashReports.value = true;
      expect(
        ErrorReporting.instance.filter(
          SentryEvent(message: SentryMessage('x')),
        ),
        isNotNull,
      );
      ErrorReporting.instance.crashReports.value = false;
    });
  });

  testWidgets('feedback dialog shows what is sent and sends it', (
    tester,
  ) async {
    String? sentMessage;
    String? sentContact;
    Map<String, String>? sentContext;
    const details = {
      'screen': 'home',
      'app_version': '0.1.0 (2)',
      'platform': 'android 15',
    };
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: FeedbackDialog(
            details: details,
            send:
                ({required message, contact, required context, errorId}) async {
                  sentMessage = message;
                  sentContact = contact;
                  sentContext = context;
                  return true;
                },
          ),
        ),
      ),
    );

    expect(find.text('App version 0.1.0 (2)'), findsOneWidget);
    expect(find.text('Platform: android 15'), findsOneWidget);
    expect(find.text('Screen: home'), findsOneWidget);

    final send = find.byKey(const Key('feedback-send'));
    expect(tester.widget<FilledButton>(send).onPressed, isNull);

    await tester.enterText(
      find.byKey(const Key('feedback-message')),
      'Audio stutters',
    );
    await tester.enterText(find.byKey(const Key('feedback-contact')), 'a@b.c');
    await tester.pump();
    expect(tester.widget<FilledButton>(send).onPressed, isNotNull);

    await tester.tap(send);
    await tester.pump();
    expect(sentMessage, 'Audio stutters');
    expect(sentContact, 'a@b.c');
    expect(sentContext, details);
  });
}
