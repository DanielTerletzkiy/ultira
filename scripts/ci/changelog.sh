#!/usr/bin/env bash
# Prints the body of one version's section of CHANGELOG.md (without its heading or surrounding blank lines).
# Usage: scripts/ci/changelog.sh 1.2.0
set -euo pipefail
cd "$(dirname "$0")/../.."
awk -v v="$1" '
  /^## / { if (found) exit; found = ($2 == v); next }
  !found { next }
  /^[[:space:]]*$/ { if (started) blanks++; next }
  { while (blanks > 0) { print ""; blanks-- } print; started = 1 }
' CHANGELOG.md
