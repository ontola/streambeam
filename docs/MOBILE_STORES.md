# StreamBeam mobile delivery

Run [Signed store candidates and uploads](https://github.com/ontola/streambeam/actions/workflows/store-builds.yml)
on `main` with an unused increasing build number. The permanent package on
both platforms is `io.streambeam.streambeam`.

| Platform | upload_store | release_internal | Result |
| --- | --- | --- | --- |
| Android or iOS | off | off | Signed artifact only |
| Android | on | off | Internal draft, with the current release preserved |
| Android | on | on | Replace the existing internal test release |
| iOS | on | off | Upload for TestFlight processing |

Complete the initial internal release in Play Console, choose testers and
check the installed signing identity before enabling direct internal delivery.
Resolve pending Play drafts in the console first. For iOS, check the selected
build in [App Store Connect](https://appstoreconnect.apple.com/apps/6825263933/distribution)
and confirm that processing completed. The workflow does not select a public
version, submit for review or invite testers.

See [listing copy and release checklist](../distribution/store-listings.json).
Confirm the support address and the public privacy page after site deployment.
Include actual release screenshots. Demonstrate Android screen sharing and the
optional accessibility service in the permissions review.

## Flutter error reports for internal distribution

Set the repository Actions variable `MOBILE_SENTRY_DSN` to this app's public
HTTPS project DSN after checking the privacy notice and both store disclosures.
Use an app-specific project and configure alerts for new and regressed issues.
A blank variable disables the integration. A configuration change requires a
new binary. Do not put an API token or private key in a Dart define.

The signed mobile build sends error types and up to twelve in-package source
locations, app ID, OS, timestamp and build number. The endpoint also sees the
source IP. Check IP handling and retention in Sentry. The reporter omits the
exception text, raw stack, IDs of people or devices, logs, attachments and
screens. It keeps no queue and allows at most ten events per launch, at least
five seconds apart. It covers Flutter framework and uncaught main-isolate
errors. Native crashes, background isolates and browser errors are outside
its scope.

For a smoke test, use a throwaway release build on a test device, add
`captureMobileError(StateError('probe'), StackTrace.current);` immediately
after installation of the handlers and run once. Confirm the event in the
intended project, environment `internal`, release `io.streambeam.streambeam@<build>` and the
team's notification. Check that the text of the probe is absent. Never ship
the probe. A successful upload alone does not verify receipt of errors.
