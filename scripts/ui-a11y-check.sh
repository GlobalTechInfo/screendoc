#!/usr/bin/env bash
# ui-a11y-check: assert the embedded web UI keeps its accessibility and
# state markers (roadmap SDOC-060-CI-001: "web player injection and
# accessibility checks for changed UI"). The Rust test suite covers the
# player template; this script covers the browser list UI (browse.html)
# and re-asserts the player's own markers from the source files, so a UI
# regression that drops an ARIA attribute or a live region is caught
# before it ships.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 2
ST=crates/sdoc-render/static

missing=0
need() { # need FILE NEEDLE
  if ! grep -qF "$2" "$1" 2>/dev/null; then
    echo "ui-a11y-check: $1 is missing: $2" >&2
    missing=1
  fi
}

# Player: live regions, keyboard affordances, focus, reduced motion,
# the explicit states added by SDOC-060-004.
for n in \
  'aria-live' 'role="slider"' 'tabindex="0"' 'prefers-reduced-motion' \
  'id="help-dialog"' 'role="dialog"' 'id="share-link"' \
  'id="load-error"' 'id="empty-note"' 'aria-pressed' 'aria-label'
do need "$ST/player.html" "$n"; done

# Browser list UI: labeled controls, a live status region, focus styles,
# keyboard help, responsive layout.
for n in \
  'role="search"' 'role="status"' 'aria-live="polite"' \
  'aria-label' 'Content-Security-Policy'
do need "$ST/browse.html" "$n"; done

# The browser's focus and responsive rules live in its stylesheet.
for n in \
  ':focus-visible' '@media (max-width: 900px)' 'prefers-reduced-motion'
do need "$ST/browse.css" "$n"; done

# The browser CSS/JS must stay embedded (self-contained, no CDN).
grep -qF 'src="/browse.js"' "$ST/browse.html" || {
  echo "ui-a11y-check: browse.html must embed /browse.js (self-contained)" >&2
  missing=1
}

if [ "$missing" -ne 0 ]; then
  echo "ui-a11y-check: FAILED" >&2
  exit 1
fi
echo "ui-a11y-check: clean"
