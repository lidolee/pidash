== PiDash ==

This is the small partition of a PiDash drive. The device has no password
and shows the dashboard instead of a login. Three files here are for you;
edit or add them from another computer while the device is switched off.

user-data
    Wi-Fi instead of a network cable: remove the # in front of the last
    lines and enter the name and the password of your network. Only read
    at the very first start of a newly written drive.

authorized_keys   (or authorized_keys.txt)
    A terminal over SSH: your public keys, one per line, for example the
    content of ~/.ssh/id_ed25519.pub. At its next start the device adds
    them to the keys of root and deletes the file. Then sign in with
        ssh root@pidash.local

reset-login   (or reset-login.txt)
    Password of PiDash forgotten: an empty file with this name removes
    the account at the next start. Then open PiDash in a browser and
    create a new one.

The device writes what it did with the last two files to pidash-access.txt
on this partition. They work at every start, also months later.

Leave all other files as they are: the device starts from them.

More: https://lidolee.github.io/pidash/install.html
