== PiDash ==

This is the small partition of a PiDash drive. The device has no password
and shows the dashboard instead of a login. Three files here are for you;
edit or add them from another computer while the device is switched off.

wifi.txt
    Wi-Fi instead of a network cable: fill in the name and the password
    of your network. PiDash connects at its next start, removes the
    password from the file and writes at its top how it went. If the new
    network does not work, it returns to the one before.

authorized_keys   (or authorized_keys.txt)
    A terminal over SSH: your public keys, one per line, for example the
    content of ~/.ssh/id_ed25519.pub. At its next start the device adds
    them to the keys of root and deletes the file. Then sign in with
        ssh root@pidash.local

reset-login   (or reset-login.txt)
    Password of PiDash forgotten? First try "Forgot your password?" on
    the sign-in page: the screen connected to the device shows a code
    for a new one, and everything else stays as it is.
    Only without such a screen: an empty file with this name removes the
    account at the next start, and with it all paired screens, API keys,
    connected calendars and the pairing with IKEA and Philips Hue hubs.
    Then open PiDash in a browser and create a new account.

The device writes what it did with the last two files to pidash-access.txt
on this partition. All three work at every start, also months later.

Leave all other files as they are: the device starts from them.

More: https://lidolee.github.io/pidash/install.html
