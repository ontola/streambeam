# Error reporting and feedback

Errors and feedback from the app go to the Sentry project
[`ontola-eu/streambeam`](https://ontola-eu.sentry.io/projects/streambeam/),
in Sentry's EU region (Frankfurt, `de.sentry.io`). Ontola's products
moved there from the US org `ontola` on 27 December 2026.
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

Every event goes through `ErrorReporting.scrub`: no server/device name, no
user, no request; pairing payloads (`sbm1:`), IPv4/IPv6 addresses, e-mail
addresses, user names in home-dir paths and this device's own name are
replaced in messages and stack frames. Sentry receives the sender's IP
address as part of the HTTPS request; `sendDefaultPii` is off, so the SDK
does not attach it to events.

While crash reports are off, the native Sentry SDKs (Android, Apple, Windows,
Linux) are not started at all and the Dart side drops every event that is not
feedback.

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
a minute. The Claude cloud container cannot reach `*.ingest.de.sentry.io`, so
run it from a normal machine.

## Not done yet

- **Readable native stack traces.** Dart traces are readable as long as
  release builds are not obfuscated (they are not). Native crashes (Rust
  `librust_lib_streambeam`, MediaCodec, NVENC) need debug files uploaded with
  `sentry-cli debug-files upload` in the release workflows, which needs a
  `SENTRY_AUTH_TOKEN` secret.
- **Standalone host and service** (`streambeam-host`, `streambeam-svc`) do
  not report to Sentry; they log to `host.log`.
