# Public signing keys

`RPM-GPG-KEY-pidash` is the key in use, `RPM-GPG-KEY-pidash-next` the one that follows it. Both are
**public** keys; the private ones never belong in this repository. [docs/release.md](../../docs/release.md)
explains how to create and change them.

As long as the files are missing, a build uses throwaway keys and a release stops with an error.

`retired/` holds the public keys of before, under any name. A release uses them only to check the packages of previous releases
before it lists them again. Devices do not get them. A key that may be in the wrong hands does not belong there: without it, the releases
signed with it disappear from the package source.
