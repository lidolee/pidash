//! Regression tests for the RPM packaging.

use std::collections::BTreeSet;

/// Extracts the file name that follows `marker`, up to the next whitespace.
fn user_unit_after(marker: &str, line: &str) -> Option<String> {
    let idx = line.find(marker)?;
    let after = &line[idx + marker.len()..];
    let name: String = after.chars().take_while(|c| !c.is_whitespace()).collect();
    if name.ends_with(".service") {
        Some(name)
    } else {
        None
    }
}

/// Without `%systemd_user_postun_with_restart`, `dnf upgrade` leaves the old process running,
/// and a change to the unit or to the script it starts only takes effect after a reboot.
#[test]
fn all_shipped_user_units_are_restarted_on_upgrade() {
    let spec = include_str!("../packaging/rpm/pidash.spec");

    // 1) Shipped user units: %files entries with %{_userunitdir}/X.service. They start with
    //    `%`; %install lines (with %{buildroot}) and shell lines in scriptlets that only
    //    test for a unit file do not count.
    let mut shipped: BTreeSet<String> = BTreeSet::new();
    for line in spec.lines() {
        let l = line.trim();
        if !l.starts_with('%') || l.contains("%{buildroot}") {
            continue;
        }
        if let Some(name) = user_unit_after("%{_userunitdir}/", l) {
            shipped.insert(name);
        }
    }
    assert!(
        !shipped.is_empty(),
        "no shipped user units found in packaging/rpm/pidash.spec: broken parser or spec?"
    );

    // 2) Units that %systemd_user_postun_with_restart restarts on upgrade.
    let mut restarted: BTreeSet<String> = BTreeSet::new();
    for line in spec.lines() {
        let l = line.trim();
        if l.starts_with('#') {
            continue;
        }
        if let Some(rest) = l.strip_prefix("%systemd_user_postun_with_restart") {
            for unit in rest.split_whitespace() {
                if unit.ends_with(".service") {
                    restarted.insert(unit.to_string());
                }
            }
        }
    }

    // 3) Every shipped user unit must be covered. Not one without [Install]: another unit starts
    //    it for a moment (geb-unroute), so there is nothing running that could be out of date.
    let units = concat!(env!("CARGO_MANIFEST_DIR"), "/packaging/systemd/user");
    let installs = |unit: &str| {
        let text = std::fs::read_to_string(format!("{units}/{unit}")).unwrap();
        text.lines().any(|l| l == "[Install]")
    };
    let missing: Vec<&String> = shipped
        .difference(&restarted)
        .filter(|unit| installs(unit))
        .collect();
    assert!(
        missing.is_empty(),
        "user units without %systemd_user_postun_with_restart (changes would only apply after a reboot): {missing:?}\n  shipped = {shipped:?}\n  restarted = {restarted:?}"
    );
}

/// `%systemd_user_post` enables a unit for all users; if the removal does not take that back, its
/// link in /etc/systemd/user stays behind and points to nothing.
#[test]
fn enabled_user_units_are_disabled_on_removal() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    let units = |macro_name: &str| -> BTreeSet<&str> {
        let lines = spec.lines().map(str::split_whitespace);
        let found = lines.filter_map(|mut l| (l.next() == Some(macro_name)).then_some(l));
        found.flatten().collect()
    };
    let enabled = units("%systemd_user_post");
    assert!(enabled.contains("geb-route.service"), "{enabled:?}");
    assert_eq!(units("%systemd_user_preun"), enabled);
}

/// `head` ends after the first line. If the script before it is still writing, it dies of SIGPIPE,
/// and with `pipefail` the signing of a release stops now and then, without a message.
#[test]
fn signing_does_not_cut_off_the_script_that_names_the_keys() {
    let sign = include_str!("../.github/scripts/sign.sh");
    let calls = sign.lines().filter(|l| l.contains("signing-keys.sh"));
    let calls: Vec<_> = calls.filter(|l| !l.starts_with('#')).collect();
    assert!(!calls.is_empty());
    assert!(calls.iter().all(|l| !l.contains("| head")), "{calls:?}");
}

/// Above 15 s the counter of the bcm2835 overflows: in the worst case the Pi then reboots
/// immediately, over and over.
#[test]
fn hardware_watchdog_stays_within_the_range_of_the_pi() {
    let conf = include_str!("../packaging/systemd/system.conf.d/50-pidash-watchdog.conf");
    let secs: u32 = conf
        .lines()
        .find_map(|l| l.strip_prefix("RuntimeWatchdogSec="))
        .and_then(|v| v.strip_suffix('s'))
        .expect("RuntimeWatchdogSec=<n>s")
        .parse()
        .unwrap();
    assert!((5..=15).contains(&secs), "{secs}");
    let spec = include_str!("../packaging/rpm/pidash.spec");
    assert!(spec.contains("\n%{_prefix}/lib/systemd/system.conf.d/50-pidash-watchdog.conf\n"));
}

/// The update runs in pidash-update.service: if a scriptlet restarted or stopped this unit,
/// it would abort the update in the middle of the transaction.
#[test]
fn update_unit_is_never_restarted_on_upgrade() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    for line in spec.lines().filter(|l| !l.trim_start().starts_with('#')) {
        if line.contains("with_restart") || line.contains("systemctl") {
            assert!(!line.contains("pidash-update.service"), "{line}");
        }
    }
    // When upgrading from a version without the unit, %posttrans enables it.
    assert!(spec.contains("systemctl preset pidash-update.path"));
    let preset = include_str!("../packaging/systemd/system-preset/80-pidash.preset");
    assert!(preset.contains("\nenable pidash-update.path\n"));
}

/// The fonts are embedded in the binary; the OFL requires its text to be shipped with them.
#[test]
fn font_licenses_are_in_the_package() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    assert!(spec.contains("\n%license web/fonts/*-OFL.txt\n"));
}

/// The package includes every MP3 from packaging/sounds, so allow only what the program
/// plays (src/plugins/prayer/schedule.rs); anything else adds megabytes for nothing.
#[test]
fn only_used_adhans_are_in_the_package() {
    let played = include_str!("../src/plugins/prayer/schedule.rs");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/packaging/sounds");
    let names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(!names.is_empty());
    for n in names {
        assert!(played.contains(&format!("sound(\"{n}\", ")), "{n}");
    }
}

/// The radio needs ffmpeg and must not depend on an optional package: the main package requires
/// it, and the service itself knows where it is.
#[test]
fn radio_works_without_the_youtube_package() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    let main = spec.split("\n%package ").next().unwrap();
    assert!(main.contains("\nRequires:       pidash-ffmpeg(build) >= %{ffmpeg_number}\n"));
    let files = spec.split("\n%files ffmpeg\n").nth(1).unwrap();
    let files = files.split("\n%files").next().unwrap();
    assert!(files.contains("\n%{_libexecdir}/pidash/bin/ffmpeg\n"));

    let unit = include_str!("../packaging/systemd/system/pidash.service");
    assert!(unit.contains("\nEnvironment=PIDASH_FFMPEG=/usr/libexec/pidash/bin\n"));
    let ytdlp = include_str!("../packaging/systemd/system/pidash.service.d/30-ytdlp.conf");
    assert!(!ytdlp.contains("PIDASH_FFMPEG="));
}

/// The place search reads the country of a time zone from a file of another package.
#[test]
fn the_table_of_time_zones_comes_with_the_package() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    let main = spec.split("\n%package ").next().unwrap();
    assert!(main.contains("\nRequires:       tzdata\n"));
    assert!(include_str!("../src/places/country.rs").contains("\"/usr/share/zoneinfo/zone.tab\""));
}

/// Live TV and Mecca use yt-dlp without the YouTube feature: it has its own package, which the
/// YouTube one requires, and the service learns its place from a drop-in of that package.
#[test]
fn ytdlp_does_not_need_the_youtube_package() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    let part = |start: &str| {
        let part = spec.split_once(start).expect(start).1;
        part.split("\n%").next().unwrap()
    };
    let needs = "\nRequires:       pidash-ytdlp(build) >= %{ytdlp_version}";
    assert!(part("\n%package youtube").contains(needs));
    assert!(!part("\n%package ytdlp").contains("pidash-youtube"));
    assert_eq!(part("\n%files youtube").trim(), "");
    // Tied to yt-dlp, not to PiDash, and an old one does not stay.
    let main = spec.split("\n%package ").next().unwrap();
    assert!(main.contains("\nRecommends:     pidash-ytdlp(build) >= %{ytdlp_version}\n"));
    assert!(main.contains("\nConflicts:      pidash-ytdlp(build) < %{ytdlp_version}\n"));

    let files = spec.split_once("\n%files ytdlp\n").unwrap().1;
    let files = files.split("\n%files").next().unwrap();
    let conf = include_str!("../packaging/systemd/system/pidash.service.d/30-ytdlp.conf");
    let place = conf.split_once("\nEnvironment=PIDASH_YTDLP=/usr/libexec/");
    let place = place.unwrap().1.trim_end();
    assert!(files.contains(&format!("\n%{{_libexecdir}}/{place}\n")));
    assert!(files.contains("\n%{_libexecdir}/pidash/bin/ffprobe\n"));
}

/// What a release may contain is written down once (packaging/rpm/packages.list): the release
/// signs exactly that, and a device takes nothing else from the package source.
#[test]
fn package_list_matches_the_specs_and_the_package_source() {
    let list = include_str!("../packaging/rpm/packages.list");
    let listed: Vec<(&str, &str)> = list
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut words = l.split_whitespace();
            let pair = (words.next().unwrap(), words.next().expect(l));
            assert!(words.next().is_none(), "{l}");
            assert!(["each", "noarch", "src"].contains(&pair.1), "{l}");
            pair
        })
        .collect();

    // Names from the spec files: the main package, `%package x` and `%package -n x`.
    let names = |spec: &str, with_main: bool| -> Vec<String> {
        let main = spec.lines().find_map(|l| l.strip_prefix("Name:")).unwrap();
        let main = main.trim().to_string();
        let mut all: Vec<String> = spec
            .lines()
            .filter_map(|l| l.strip_prefix("%package "))
            .map(|rest| match rest.trim().strip_prefix("-n ") {
                Some(full) => full.trim().to_string(),
                None => format!("{main}-{}", rest.trim()),
            })
            .collect();
        if with_main {
            all.push(main);
        }
        all
    };
    let mut built = names(include_str!("../packaging/rpm/pidash.spec"), true);
    // Snapcast: the main package has no %files, only its source package is published.
    let snapcast = include_str!("../packaging/rpm/snapcast/snapcast.spec");
    built.extend(names(snapcast, false));
    built.sort();
    let mut binary: Vec<String> = listed
        .iter()
        .filter(|(_, kind)| *kind != "src")
        .map(|(name, _)| name.to_string())
        .collect();
    binary.sort();
    assert_eq!(binary, built, "packages.list and the spec files differ");
    let sources: Vec<&str> = listed
        .iter()
        .filter(|(_, kind)| *kind == "src")
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(sources, ["snapcast"]);

    let repo = include_str!("../packaging/rpm/pidash.repo");
    let allowed = repo
        .lines()
        .find_map(|l| l.strip_prefix("includepkgs="))
        .expect("pidash.repo has no includepkgs");
    let allowed: Vec<&str> = allowed.split_whitespace().collect();
    for (name, _) in listed.iter().filter(|(_, kind)| *kind != "src") {
        let ok = allowed.iter().any(|a| match a.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => a == name,
        });
        assert!(ok, "{name} is not covered by includepkgs");
    }
    // Nothing wider than our own names.
    assert_eq!(allowed, ["pidash*", "snapserver", "snapclient"]);
}

/// The device looks for updates where release.yml puts them, and checks packages and metadata
/// with the two keys the package brings along.
#[test]
fn package_source_is_signed_and_matches_the_release() {
    let repo = include_str!("../packaging/rpm/pidash.repo");
    let spec = include_str!("../packaging/rpm/pidash.spec");
    for line in ["gpgcheck=1", "repo_gpgcheck=1", "skip_if_unavailable=1"] {
        assert!(repo.lines().any(|l| l == line), "{line}");
    }
    assert!(repo.contains("baseurl=https://lidolee.github.io/pidash/el10/$basearch/\n"));
    for key in ["RPM-GPG-KEY-pidash", "RPM-GPG-KEY-pidash-next"] {
        assert!(
            repo.contains(&format!("file:///etc/pki/rpm-gpg/{key}\n")),
            "{key}"
        );
        assert!(
            spec.contains(&format!("\n%{{_sysconfdir}}/pki/rpm-gpg/{key}\n")),
            "{key}"
        );
    }
}

/// Whoever does not find the script falls back to port 80 without a word.
#[test]
fn the_script_with_the_port_is_where_its_users_look_for_it() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    assert!(spec.contains("\n%{_libexecdir}/pidash/pidash-port.sh\n"));
    let place = "/usr/libexec/pidash/pidash-port.sh";
    assert!(include_str!("../src/login/cli.rs").contains(&format!("\"{place}\"")));
    let screen = include_str!("../packaging/screen/pidash-screen.sh");
    assert!(screen.contains(&format!("\n. {place}\n")));
}

/// The root helper of the unprivileged service is part of the main package, and an upgrade from a
/// version without it enables its path unit: %%systemd_post applies the preset to new
/// installations only.
#[test]
fn the_root_helper_is_shipped_and_enabled_on_upgrade_too() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    for file in [
        "%{_libexecdir}/pidash/pidash-plugins.sh",
        "%{_unitdir}/pidash-plugins.path",
        "%{_unitdir}/pidash-plugins.service",
    ] {
        assert!(spec.contains(&format!("\n{file}\n")), "{file}");
    }
    let preset = include_str!("../packaging/systemd/system-preset/80-pidash.preset");
    assert!(preset.contains("\nenable pidash-plugins.path\n"));
    assert!(spec.contains("if [ ! -e %{_unitdir}/pidash-plugins.path ]; then"));
    assert!(spec.contains("systemctl preset pidash-plugins.path"));
    assert!(spec.contains("systemctl start  pidash-plugins.path"));
}

/// The helper that remembers the Bluetooth speaker: shipped, enabled on an upgrade too, in the same
/// sandbox as the other one, and writing where every reader looks.
#[test]
fn the_speaker_helper_is_shipped_enabled_and_confined() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    for line in [
        "%{_libexecdir}/pidash/pidash-speaker.sh",
        "%{_unitdir}/pidash-speaker.path",
        "%{_unitdir}/pidash-speaker.service",
        "%dir %attr(0755,root,root) %{_localstatedir}/lib/pidash-speaker",
        "if [ ! -e %{_unitdir}/pidash-speaker.path ]; then",
        "%systemd_preun pidash-speaker.path pidash-speaker.service",
    ] {
        assert!(spec.lines().any(|l| l == line), "{line}");
    }
    assert!(spec.contains("systemctl preset pidash-speaker.path"));
    assert!(spec.contains("systemctl start  pidash-speaker.path"));
    let preset = include_str!("../packaging/systemd/system-preset/80-pidash.preset");
    assert!(preset.contains("\nenable pidash-speaker.path\n"));

    let sandbox = |unit: &str| -> BTreeSet<String> {
        let own = [
            "Description",
            "ExecStart",
            "StateDirectory",
            "RuntimeDirectory",
        ];
        let also = ["UMask", "ReadWritePaths", "#"];
        let lines = unit.lines().filter(|l| !l.is_empty());
        lines
            .filter(|l| !own.iter().chain(&also).any(|o| l.starts_with(o)))
            .map(String::from)
            .collect()
    };
    let unit = include_str!("../packaging/systemd/system/pidash-speaker.service");
    let other = include_str!("../packaging/systemd/system/pidash-plugins.service");
    assert_eq!(sandbox(unit), sandbox(other));
    assert!(unit.contains("\nReadWritePaths=-/run/pidash\n"));

    let chosen = "/var/lib/pidash-speaker/speaker.conf";
    let helper = include_str!("../packaging/libexec/pidash-speaker.sh");
    assert!(helper.contains(&format!("\nCHOSEN={chosen}\n")));
    for reader in [
        include_str!("../packaging/libexec/bt-autoconnect.sh"),
        include_str!("../packaging/libexec/geb-route.sh"),
        include_str!("../packaging/libexec/geb-snapclient-run.sh"),
    ] {
        assert!(reader.contains(&format!("\npidash_load_speaker {chosen}\n")));
    }
}

/// Units that do not run while a marker in `plugins-off` exists, as lines of the map in the helper:
/// `<manager> <unit> <plugin id>...`. The condition may be in a drop-in for a unit of others.
fn units_with_markers() -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for manager in ["system", "user"] {
        let dir = format!("{}/packaging/systemd/{manager}", env!("CARGO_MANIFEST_DIR"));
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let files = match path.is_dir() {
                true => std::fs::read_dir(&path)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .collect(),
                false => vec![path.clone()],
            };
            let read = |f| std::fs::read_to_string(f).unwrap();
            let text: String = files.iter().map(read).collect();
            let ids: Vec<_> = text
                .lines()
                .filter_map(|l| l.strip_prefix("ConditionPathExists="))
                .filter_map(|l| {
                    l.trim_start_matches('|')
                        .strip_prefix("!/var/lib/pidash/plugins-off/")
                })
                .map(str::trim)
                .collect();
            if !ids.is_empty() {
                let unit = path.file_name().unwrap().to_str().unwrap();
                let unit = unit.trim_end_matches(".d");
                out.insert(format!("{manager} {unit} {}", ids.join(" ")));
            }
        }
    }
    out
}

/// A unit with a marker that the helper does not know keeps running until the next reboot after
/// its plugin is switched off; one that the helper knows without a marker comes back at boot.
#[test]
fn the_root_helper_knows_exactly_the_units_with_a_marker() {
    let script = include_str!("../packaging/libexec/pidash-plugins.sh");
    let map = script.split_once("\nUNITS=\"\n").expect("UNITS").1;
    let map = map.split_once("\n\"\n").expect("end of UNITS").0;
    let lamps = script.split_once("\nLAMPS=").expect("LAMPS").1;
    let lamps = lamps.lines().next().unwrap();
    let known: BTreeSet<String> = map.lines().map(|l| l.replace("$LAMPS", lamps)).collect();
    assert!(!known.is_empty());
    assert_eq!(known, units_with_markers());
}

/// The requests come from a service that is exposed to the network. The helper stays root only
/// for systemd: without CAP_DAC_OVERRIDE it cannot follow a link that the user pidash has placed.
#[test]
fn the_root_helper_keeps_its_sandbox() {
    let unit = include_str!("../packaging/systemd/system/pidash-plugins.service");
    for line in [
        "CapabilityBoundingSet=CAP_SETUID CAP_SETGID CAP_KILL",
        "NoNewPrivileges=yes",
        "PrivateNetwork=yes",
        "RestrictAddressFamilies=AF_UNIX",
        "ProtectSystem=strict",
        "ProtectHome=read-only",
        // A flood of requests must not put the unit into a failed state for good.
        "StartLimitIntervalSec=0",
    ] {
        assert!(unit.contains(&format!("\n{line}\n")), "{line}");
    }
    // Its places are fixed: no variable from the environment moves them, unlike in the tests.
    let script = include_str!("../packaging/libexec/pidash-plugins.sh");
    for forbidden in ["PIDASH_", "eval "] {
        assert!(!script.contains(forbidden), "{forbidden}");
    }
}

/// WirePlumber starts its Bluetooth monitor only on an active seat, which the user pidash never
/// has. The setting belongs to that user alone: a desktop on the same machine stays as it is.
#[test]
fn bluetooth_without_a_seat_is_set_up_for_the_user_pidash_only() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    let conf = include_str!("../packaging/wireplumber/50-pidash-headless.conf");
    for setting in [
        "monitor.bluez.seat-monitoring = disabled",
        "support.logind = disabled",
        // No telephone profiles: a speaker in headset mode is silent.
        "bluez5.roles = [ a2dp_sink a2dp_source bap_sink bap_source ]",
    ] {
        assert!(conf.lines().any(|l| l.trim() == setting), "{setting}");
    }
    let shipped = "%{_datadir}/pidash/wireplumber/50-pidash-headless.conf";
    assert!(spec.lines().any(|l| l == shipped), "not in %files");
    let script = include_str!("../packaging/libexec/pidash-headless.sh");
    for line in [
        "target=/usr/share/pidash/wireplumber/50-pidash-headless.conf",
        "dir=/home/pidash/.config/wireplumber/wireplumber.conf.d",
        "ln -s \"$target\" \"$link\"",
    ] {
        assert!(script.lines().any(|l| l == line), "not linked: {line}");
    }
    for everyone in ["%{_datadir}/wireplumber", "%{_sysconfdir}/wireplumber"] {
        assert!(!spec.contains(everyone), "{everyone} applies to every user");
    }
}

/// The home belongs to the user of the service. Root would follow a link that this user put
/// there, so root makes and removes nothing below the directories of the lamp keys: the
/// WirePlumber setting is linked by the user pidash itself, before every start of WirePlumber
/// and from the package.
#[test]
fn the_wireplumber_setting_is_linked_as_the_user_pidash_never_as_root() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    let home = include_str!("../packaging/tmpfiles/pidash-home.conf");
    let unit = include_str!("../packaging/systemd/user/pidash-headless.service");
    let script = include_str!("../packaging/libexec/pidash-headless.sh");
    let lines = |text: &str| -> Vec<String> {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.starts_with('#'))
            .map(String::from)
            .collect()
    };
    for line in lines(home) {
        assert!(
            !line.contains("wireplumber"),
            "tmpfiles runs as root: {line}"
        );
    }
    assert!(script.contains("[ \"$(id -u)\" != 0 ] ||"), "runs as root");
    for line in [
        "ConditionUser=pidash",
        "Before=wireplumber.service",
        "ExecStart=/usr/libexec/pidash/pidash-headless.sh",
    ] {
        assert!(lines(unit).iter().any(|l| l == line), "{line}");
    }
    // Nothing to enable: the link in the package pulls it in with WirePlumber.
    assert!(!lines(unit).iter().any(|l| l == "[Install]"));
    for line in [
        "ln -s ../pidash-headless.service %{buildroot}%{_userunitdir}/wireplumber.service.wants/pidash-headless.service",
        "%{_userunitdir}/wireplumber.service.wants/",
        "%{_userunitdir}/pidash-headless.service",
        "%{_libexecdir}/pidash/pidash-headless.sh",
        "Requires(post): util-linux",
        "Requires(postun): util-linux",
    ] {
        assert!(lines(spec).iter().any(|l| l == line), "{line}");
    }
    // Every scriptlet line that names the place in the home drops to the user first.
    let as_user = "setpriv --reuid=pidash --regid=pidash --init-groups";
    let all = lines(spec).join("\n").replace("\\\n", " ");
    let touching: Vec<&str> = all
        .lines()
        .filter(|l| l.contains("pidash-headless.sh") || l.contains(".config/wireplumber"))
        .filter(|l| !l.starts_with("install ") && !l.starts_with("%{") && !l.starts_with("if "))
        .collect();
    assert_eq!(touching.len(), 2, "{touching:?}");
    for line in touching {
        assert!(line.starts_with(as_user), "as root: {line}");
    }
}

/// bluetoothctl comes from bluez: the autoconnect and the additional speakers call it.
#[test]
fn bluez_comes_with_the_package_that_calls_bluetoothctl() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    let main = spec.split("%package").next().unwrap();
    assert!(main
        .lines()
        .any(|l| l.split_whitespace().eq(["Recommends:", "bluez"])));
    assert!(include_str!("../packaging/image/setup.sh").contains(" bluez "));
}

/// geb-snapclient-run.sh and src/plugins/snapcast/speakers.rs play through the ALSA device of
/// PipeWire and fall back to PulseAudio without it, where the music is cut (the measurements are
/// in the script). So the package that starts snapclient must bring that device whenever
/// snapclient is there; a weak dependency can be left out.
#[test]
fn the_alsa_device_of_pipewire_comes_with_snapclient() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    let main = spec.split("%package").next().unwrap();
    let words = |l: &str| l.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let lines: Vec<_> = main
        .lines()
        .filter(|l| !l.starts_with('#') && l.contains("pipewire-alsa"))
        .map(words)
        .collect();
    assert_eq!(
        lines,
        [["Requires:", "(pipewire-alsa", "if", "snapclient)"]]
    );
}

/// The image enables it (packaging/image/setup.sh). `wifi.txt` keeps its byte order mark and the
/// line ends of Windows, so that every editor shows it properly.
#[test]
fn the_wifi_helper_is_shipped_with_its_template() {
    let spec = include_str!("../packaging/rpm/pidash.spec");
    for file in [
        "%{_libexecdir}/pidash/pidash-wifi.sh",
        "%{_unitdir}/pidash-wifi.service",
        "%{_datadir}/pidash/wifi.txt",
    ] {
        assert!(spec.contains(&format!("\n{file}\n")), "{file}");
    }
    let script = include_str!("../packaging/libexec/pidash-wifi.sh");
    assert!(script.contains("\nTEMPLATE=/usr/share/pidash/wifi.txt\n"));
    let template = include_str!("../packaging/image/wifi.txt");
    assert!(template.starts_with('\u{feff}') && template.contains("\r\nPassword: \r\n"));
    assert!(include_str!("../.gitattributes").contains("\npackaging/image/wifi.txt -text\n"));
}
