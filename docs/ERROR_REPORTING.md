# Error reporting and feedback

Errors and feedback from the app go to project `streambeam` (id 15) on
Ontola's own [GlitchTip](https://monitor.ontola.io) server, at Hetzner in
Germany (ontola-internal decision INT-027, 1 January 2027; server config in
its `infra/glitchtip/`). GlitchTip accepts the Sentry protocol, so the app
uses the Sentry SDK (`sentry_flutter`) unchanged; only the DSN points at
GlitchTip. Earlier drafts of this work used Sentry (US, then EU); no released
version ever sent anything there. GlitchTip has no release health and does
not keep screenshots with feedback; the app sends neither anyway.
Code: [`app/lib/error_reporting.dart`](../app/lib/error_reporting.dart) and
[`app/lib/feedback.dart`](../app/lib/feedback.dart).

## What the user sees

- A **feedback button** (speech-bubble icon) in the top bar of the home
  screen, on every platform. It opens a dialog with a free text field, an
  optional "email or name" field, and the list of what is sent along.
- In the same dialog, a switch **Send crash reports automatically**. It is
  **off by default** and the choice is stored in `error_reporting.json` in the
  app's data dir.

## What is sent

| | Feedback (on Send) | Crash reports (only after opt-in) |
|---|---|---|
| Text | what the person typed, minus pairing links and IP addresses | exception type, message and stack trace; the red error toasts |
| Contact | email or name, only if typed | none |
| Context | app version, OS and version, screen; optionally the id of the last reported error | app version, OS, device model, environment |
| Never | screenshots, logs, breadcrumbs, host list, pairing data, device name | same, plus no sessions, traces or performance data |

Feedback is sent as an ordinary info-level event titled `Feedback (<screen>)`,
with no user text in the title (the title is in GlitchTip's alert mail, which
goes through Postmark in the US; the mail holds no message text, tags or
email address), the full text in `extra.feedback`, the context as tags, `soort=feedback`,
`error_ref` when linked, a fingerprint of its own random event id (so
messages never merge into one issue), and the contact in `user` (email, or name as
username and name) only when the person typed one. Not `captureFeedback`:
Ontola's GlitchTip stores standalone feedback but shows it nowhere and sends
no mail for it. Feedback is sent whether or not crash reports are on.

Every event goes through `ErrorReporting.scrub`: no server/device name, no
user (apart from a contact typed into feedback), no request; pairing payloads (`sbm1:`), IPv4/IPv6 addresses, e-mail
addresses, user names in home-dir paths and this device's own name are
replaced in messages and stack frames. `sendDefaultPii` is off, so the SDK does not
attach the sender's IP address, and since 2 January 2027 Ontola's GlitchTip
does not store one either (it used to add `user.ip_address` server-side; see
ontola-internal `infra/glitchtip/`). Privacy text: "We do not store an IP
address with an error report or feedback."

While crash reports are off, the native Sentry SDKs (Android, Apple, Windows,
Linux) are not started at all and the Dart side drops every event that is not
feedback.

## Retention

Set on the GlitchTip server (ontola-internal `infra/glitchtip/`): events are
kept 90 days; an issue, with its title, is removed at most 97 days after its
last event; backups can hold deleted data for about three more weeks.

## Environments and releases

- `environment`: `production`, `profile` or `debug` (from the Flutter build
  mode); `smoke-test` for `scripts/sentry-smoke.sh`.
- `release`: set by `sentry_flutter` from the app's package info
  (`io.streambeam…@0.1.0+2`).
- Platform comes from the event's OS context.
- Build with `--dart-define=SENTRY_DSN=` (empty) to turn Sentry off, e.g. in
  a fork.

## Building

On Windows and Linux, `sentry_flutter` fetches and builds sentry-native from
GitHub during the CMake step. Linux also needs libcurl headers
(`libcurl4-openssl-dev` on Debian/Ubuntu).

## Checking that it works

`./scripts/sentry-smoke.sh` sends one synthetic error and one test feedback
message (environment `smoke-test`). Both should show up in the project within
a minute. The Claude cloud container cannot reach `monitor.ontola.io`, so
run it from a normal machine.

## Not done yet

- **Readable native stack traces.** Dart traces are readable as long as
  release builds are not obfuscated (they are not). Native crashes (Rust
  `librust_lib_streambeam`, MediaCodec, NVENC) need debug files uploaded with
  `sentry-cli --url https://monitor.ontola.io debug-files upload --org ontola
  --project streambeam` in the release workflows, which needs a GlitchTip
  auth token as a `SENTRY_AUTH_TOKEN` secret.
- **Standalone host and service** (`streambeam-host`, `streambeam-svc`) do
  not report errors; they log to `host.log`.
