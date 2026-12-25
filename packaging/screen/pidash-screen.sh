#!/bin/bash
# Starts the browser full screen (inside cage, see pidash-screen.service).
#
# Google Chrome if it is set up (pidash-screen-chrome). Otherwise Chromium from EPEL, which has
# neither a working H.264 decoder (Live TV, Mecca, Sunrise TV) nor Widevine (Sunrise TV). It is
# enough for everything else.
set -u
state=${STATE_DIRECTORY:-/var/lib/pidash-screen}
# shellcheck source=../libexec/pidash-port.sh
. /usr/libexec/pidash/pidash-port.sh
pidash=http://localhost:$(pidash_port)
url=${PIDASH_SCREEN_URL:-$pidash/?kiosk=1}

browser=/usr/bin/chromium-browser
[ -x "$state/chrome/chrome" ] && browser=$state/chrome/chrome

# Wait until PiDash responds, otherwise the browser would show an error page.
until curl -fsS -o /dev/null --max-time 5 "$pidash/healthz" 2>/dev/null; do sleep 1; done

# On an SD card, keep the browser cache in memory to spare the card; losing it does no harm.
cache=()
case $(findmnt -no SOURCE /) in
    /dev/mmcblk*) cache=(--disk-cache-dir="$RUNTIME_DIRECTORY/cache" --disk-cache-size=100000000) ;;
esac

# After a power failure the browser would otherwise offer to restore pages.
rm -f "$state"/profile/Singleton*
exec "$browser" --kiosk --ozone-platform=wayland --user-data-dir="$state/profile" \
    --no-first-run --no-default-browser-check --noerrdialogs --hide-crash-restore-bubble \
    --autoplay-policy=no-user-gesture-required --password-store=basic "${cache[@]}" "$url"
