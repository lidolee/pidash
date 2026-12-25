# Wi-Fi setup

The device has neither keyboard nor network at its first start. The owner writes name and password of the Wi-Fi into
`wifi.txt` on the small partition of the drive, which every computer can open ([install.md](../install.md#wi-fi)).

## How it works

`packaging/libexec/pidash-wifi.sh` runs as root at every start (`pidash-wifi.service`). The image enables it. A device made from an
older image gets it with the first update that contains it; a package installation leaves it off.

1. **Read.** UTF-8, UTF-16 and the old Windows encoding, any line ends, one pair of quotation marks around a value. The file is only
   parsed. Name and password must fit the limits of Wi-Fi.
2. **Save** the profile `pidash-wifi` of NetworkManager. The one before it stays as `pidash-wifi-previous` until the new one has worked.
   If that one had failed at first and works by now, it takes the place of the previous one before the next is tried.
   The password never stands on a command line or in the log.
3. **Country.** It decides which channels the device may use. The routers around name theirs, and the most frequent one is set and kept in
   `/etc/sysconfig/regdomain`. If none does, the default stays, which allows only what is allowed everywhere.
4. **Connect.** If that works, the previous profile is deleted. If not, the device returns to it, and NetworkManager tries both from then on:
   the new network may only have been switched off. It also connects by itself at every later start.
5. **Report.** A fresh `wifi.txt` replaces the old one, with the result at its top. The result, never the password, also goes to
   `/var/lib/pidash-wifi/state`, with the start of the device it belongs to. Only if the profile could not be saved (`not_saved`) do name
   and password stay in the file, for the next start.

While the device has no address at all, `src/offline.rs` reads that result, and the first screen shows it with what to do instead of a
setup code. It names `wifi.txt` only if `/var/lib/pidash-wifi` exists, which systemd creates when the helper first runs.

Later the list of problems (`src/problems.rs`) says the same. `network`: there has been no network for five minutes; the wall display shows
it too, because no phone can open the app then. It leaves the result out if the Wi-Fi has worked since, as far as the running PiDash has
seen. `wifi`: the device has a network, but not through the Wi-Fi filled in for this start, for example because somebody took a cable; only
the app says so, until the next start.

## Why there is no Wi-Fi of its own

Many devices open a network of their own at first, to which the phone connects and picks the real one on a page. That would spare the owner the
computer in step 2, but not the one in step 1: the card has to be written anyway. Against it stand:

- **Phones leave a network without internet** by themselves or ask whether to stay, and the page that should open by itself does so
  differently on every phone. This is the step where people without technical knowledge get stuck.
- **One radio.** To test the password the device has to close its own network, so the phone loses the page at the moment it should show
  the result.
- **Protection.** An open network shows the Wi-Fi password to anyone near. A protected one needs a password from the screen first.
- **More to run as root:** an access point, addresses, name answers and a page before there is an account.

It becomes worth it once devices are handed over with PiDash already on the card. The parts that are needed then exist: the saving, connecting and
reporting above take a name and a password from anywhere. What is missing is an access point through NetworkManager (`mode=ap`,
WPA2 with a password shown on the screen, a QR code that joins it) that closes for good once the device is connected.
