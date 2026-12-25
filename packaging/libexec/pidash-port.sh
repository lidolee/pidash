#!/bin/sh
# The port of the web interface, for everything on the device that asks PiDash over http: the
# updater, the browser on the device's own screen and `pidash setup-code`. It only defines a
# function: the updater keeps that in memory while it replaces the package with this file.

# Prints the port. It comes from the unit, whose drop-ins only root can write (docs/configuration.md):
# whatever the unprivileged service says about itself must not send root elsewhere. As in the
# program, 80 stands in for a missing or unusable value.
pidash_port() {
    _port=$(systemctl show -P Environment pidash.service 2>/dev/null | tr ' ' '\n' | sed -n 's/^PORT=//p')
    case $_port in '' | *[!0-9]* | ??????*) _port=80 ;; esac
    [ "$_port" -le 65535 ] || _port=80
    echo "$_port"
}
