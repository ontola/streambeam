#!/usr/bin/env bash
# Sends one synthetic error and one test feedback message to the StreamBeam
# Sentry project (ontola-eu/streambeam, EU region), in environment "smoke-test", so you can
# check that both arrive. Needs curl and python3. Uses the same DSN as the app
# (app/lib/error_reporting.dart) unless SENTRY_DSN is set.
set -euo pipefail

DSN="${SENTRY_DSN:-https://6b6d5cb9dc6587c064efe6bfe70b4d99@o4512674942418944.ingest.de.sentry.io/4512674946809936}"
read -r KEY HOST PROJECT < <(python3 -c '
import sys, urllib.parse as u
d = u.urlparse(sys.argv[1])
print(d.username, d.hostname, d.path.strip("/"))' "$DSN")
URL="https://$HOST/api/$PROJECT/envelope/?sentry_key=$KEY&sentry_version=7"
NOW="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
RELEASE="smoke-test@$(git rev-parse --short HEAD 2>/dev/null || echo unknown)"

send() { # $1 = item type, $2 = payload JSON
  local id
  id="$(python3 -c 'import uuid; print(uuid.uuid4().hex)')"
  printf '{"event_id":"%s","dsn":"%s"}\n{"type":"%s"}\n%s\n' \
    "$id" "$DSN" "$1" "$(printf '%s' "$2" | sed "s/@ID@/$id/" |
      python3 -c 'import json, sys; print(json.dumps(json.load(sys.stdin)))')" |
    curl -sSf -X POST -H 'Content-Type: application/x-sentry-envelope' \
      --data-binary @- "$URL"
  echo "  sent $1 $id"
}

echo "Sending to $HOST, project $PROJECT"
send event '{"event_id":"@ID@","timestamp":"'"$NOW"'","platform":"other",
"level":"error","environment":"smoke-test","release":"'"$RELEASE"'",
"tags":{"source":"sentry-smoke.sh"},
"exception":{"values":[{"type":"SmokeTestError","value":"Synthetic error from scripts/sentry-smoke.sh"}]}}'
send feedback '{"event_id":"@ID@","timestamp":"'"$NOW"'","platform":"other",
"level":"info","environment":"smoke-test","release":"'"$RELEASE"'",
"contexts":{"feedback":{"message":"Test feedback from scripts/sentry-smoke.sh"}}}'
echo "Check https://ontola-eu.sentry.io/issues/?project=$PROJECT&environment=smoke-test"
