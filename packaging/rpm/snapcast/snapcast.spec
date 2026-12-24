# Snapcast for EL 10 (aarch64 and x86_64), built from the upstream tarball because neither
# AlmaLinux 10 nor EPEL 10 nor Fedora package it. A spec of its own and not a subpackage of
# pidash, since Snapcast has its own release cycle (badaix/snapcast).
#
# snapweb (badaix/snapweb, prebuilt release ZIP) is included in snapserver through SNAPWEB_DIR
# and installed to /usr/share/snapserver/snapweb (default doc_root in snapserver.conf).
# /usr/share/snapweb is a symlink to it; pidash-snapweb-root.sh reads from there.

%global snapweb_version 0.9.3

Name:           snapcast
Version:        0.35.0
Release:        3%{?dist}
Summary:        Multi-room time-synced client-server audio player
License:        GPL-3.0-or-later
URL:            https://github.com/badaix/snapcast
# sha256 cb75a71479bf52910bf5f47ae8120ec41c89459b0d77d7cd560e674e437ef050
Source0:        https://github.com/badaix/snapcast/archive/refs/tags/v%{version}.tar.gz#/snapcast-%{version}.tar.gz
# sha256 cc258df98b8c474ea19048bc84c0c2e2c5fbc3b0856aef03a838f3a4489fa4c7
Source1:        https://github.com/badaix/snapweb/releases/download/v%{snapweb_version}/snapweb.zip#/snapweb-%{snapweb_version}.zip
Source2:        snapserver.service
Source3:        snapclient.service
Source4:        snapserver.sysconfig
Source5:        snapclient.sysconfig
Source6:        snapserver.sysusers
Source7:        snapclient.sysusers

BuildRequires:  cmake
BuildRequires:  gcc-c++
# Only from BaseOS/AppStream/CRB, never from EPEL, so that the packages can be installed on
# devices without EPEL. Hence WITHOUT soxr (on EL10 aarch64 only in EPEL); it is optional for
# Snapcast (pkg_search_module without REQUIRED) and only needed to convert sample rates.
BuildRequires:  boost-devel >= 1.74
BuildRequires:  alsa-lib-devel
BuildRequires:  pulseaudio-libs-devel
BuildRequires:  avahi-devel
BuildRequires:  libvorbis-devel
BuildRequires:  flac-devel
BuildRequires:  opus-devel
BuildRequires:  expat-devel
BuildRequires:  openssl-devel
BuildRequires:  systemd-rpm-macros
BuildRequires:  unzip

%description
Snapcast is a multi-room client-server audio player, where all clients are time
synchronized with the server to play perfectly synced audio.

%package -n snapserver
Summary:        Snapcast server (with snapweb)
%{?sysusers_requires_compat}

%description -n snapserver
The Snapcast server, including the snapweb web interface (snapweb %{snapweb_version}).

%package -n snapclient
Summary:        Snapcast client
%{?sysusers_requires_compat}

%description -n snapclient
The Snapcast client, built with ALSA and PulseAudio (works with pipewire-pulse).

%prep
%autosetup -n snapcast-%{version}
mkdir -p snapweb-dist
unzip -q %{SOURCE1} -d snapweb-dist

%build
%cmake \
  -DCMAKE_INSTALL_SYSCONFDIR=%{_sysconfdir} \
  -DBUILD_TESTS=OFF \
  -DBUILD_STATIC_LIBS=OFF \
  -DBUILD_WITH_PULSE=ON \
  -DSNAPWEB_DIR=%{_builddir}/snapcast-%{version}/snapweb-dist
%cmake_build

%install
%cmake_install
install -D -m 0644 %{SOURCE2} %{buildroot}%{_unitdir}/snapserver.service
install -D -m 0644 %{SOURCE3} %{buildroot}%{_unitdir}/snapclient.service
install -D -m 0644 %{SOURCE4} %{buildroot}%{_sysconfdir}/sysconfig/snapserver
install -D -m 0644 %{SOURCE5} %{buildroot}%{_sysconfdir}/sysconfig/snapclient
install -D -m 0644 %{SOURCE6} %{buildroot}%{_sysusersdir}/snapserver.conf
install -D -m 0644 %{SOURCE7} %{buildroot}%{_sysusersdir}/snapclient.conf
install -d -m 0750 %{buildroot}%{_sharedstatedir}/snapserver
install -d -m 0750 %{buildroot}%{_sharedstatedir}/snapclient
ln -s snapserver/snapweb %{buildroot}%{_datadir}/snapweb

%pre -n snapserver
%sysusers_create_compat %{SOURCE6}

%pre -n snapclient
%sysusers_create_compat %{SOURCE7}

%post -n snapserver
%systemd_post snapserver.service

%post -n snapclient
# rpm's own sysusers handling ignores the type "m" ("ignoring unsupported sysuser type: m"),
# so add the membership in audio (ALSA devices) explicitly.
if getent group audio >/dev/null && ! id -nG snapclient 2>/dev/null | grep -qw audio; then
  usermod -a -G audio snapclient || :
fi
%systemd_post snapclient.service

%preun -n snapserver
%systemd_preun snapserver.service

%preun -n snapclient
%systemd_preun snapclient.service

%postun -n snapserver
%systemd_postun_with_restart snapserver.service

%postun -n snapclient
%systemd_postun_with_restart snapclient.service

%files -n snapserver
%license LICENSE
%doc README.md
%{_bindir}/snapserver
%{_mandir}/man1/snapserver.1*
%config(noreplace) %{_sysconfdir}/snapserver.conf
%dir %{_sysconfdir}/snapserver
%dir %{_sysconfdir}/snapserver/certs
%config(noreplace) %{_sysconfdir}/sysconfig/snapserver
%{_datadir}/snapserver/
%{_datadir}/snapweb
%{_unitdir}/snapserver.service
%{_sysusersdir}/snapserver.conf
%attr(0750,snapserver,snapserver) %dir %{_sharedstatedir}/snapserver

%files -n snapclient
%license LICENSE
%{_bindir}/snapclient
%{_mandir}/man1/snapclient.1*
%{_datadir}/pixmaps/snapcast.svg
%config(noreplace) %{_sysconfdir}/sysconfig/snapclient
%{_unitdir}/snapclient.service
%{_sysusersdir}/snapclient.conf
%attr(0750,snapclient,snapclient) %dir %{_sharedstatedir}/snapclient

%changelog
* Thu Dec 24 2026 PiDash maintainers <noreply@github.com> - 0.35.0-3
- Initial public release.
