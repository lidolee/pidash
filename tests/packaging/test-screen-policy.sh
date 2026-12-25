#!/bin/bash
# Test for packaging/screen/policy.json: plugging a keyboard into the device must give access
# neither to the developer tools (which could read the display's login) nor to files.
# Whether Chromium obeys can only be seen on a real device.
#
#   bash tests/packaging/test-screen-policy.sh        # exit 0 = all passed
set -u
cd "$(dirname "$0")/../.." || exit 1
FAIL=0
has() { if jq -e "$2" packaging/screen/policy.json >/dev/null; then echo "ok   - $1"; else echo "FAIL - $1"; FAIL=1; fi; }
has "no developer tools, not even for the extension" '.DeveloperToolsAvailability == 2'
has "no incognito window" '.IncognitoModeAvailability == 1'
has "no files, no browser pages, no page source" '.URLBlocklist | contains(["file://*", "chrome://*", "view-source:*"])'
has "PiDash itself is not blocked" '.URLBlocklist | any(test("localhost|^http|^\\*")) | not'
id=$(grep -oEm1 '[a-p]{32}' extensions/sunrise-tv/README.md)
has "the TV extension still installs itself ($id)" ".ExtensionSettings[\"$id\"] | .installation_mode == \"force_installed\" and (.update_url | startswith(\"http://localhost/\"))"
# Without this Chrome asks the Web Store for updates, where the extension is not: it would stay at
# its first version forever. ExtensionInstallForcelist cannot say it.
has "and updates itself from the device" ".ExtensionSettings[\"$id\"].override_update_url == true"
exit $FAIL
