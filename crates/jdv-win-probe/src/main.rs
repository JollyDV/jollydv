//! The probe: what a SYSTEM process on a Windows host can see and do, printed as
//! `PROBE` lines (`report`).
//!
//! The arguments, the line grammar (`report`), the checks (`run`) and the relaunch (`relaunch`).
//! Off Windows a valid command prints a `platform` FAIL and the summary and exits 2; on
//! Windows it runs the checks or the relaunch with `probe::Win32` and the Win32 spawner.
#![forbid(unsafe_code)]

mod keys;
mod relaunch;
mod report;
mod rights;
mod run;

use jdv_platform_win::display_plan::{Layout, Mode};
use jdv_platform_win::probe::Switch;
use keys::Keys;
use report::{Line, Summary, Verdict};
use rights::RightsList;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::process::ExitCode;

/// `--frames` when it isn't given.
const DEFAULT_FRAMES: u32 = 120;

/// Why a valid command fails for now.
const PLATFORM: &str = "not Windows";

/// The session `--relaunch` targets: the console's, whichever it is then, or a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Session {
    Console,
    Id(u32),
}

/// The desktop `--relaunch` targets: `winsta0\default` or `winsta0\winlogon`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    Default,
    Winlogon,
}

/// The command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Args {
    /// `[--relaunch SESSION DESKTOP] [--frames N] [--no-attach] [--sas | --lock | --damage | --thread-rule |
    /// --wrong-desktop | --clipboard | --paste]`; each of the seven needs `relaunch`, `--wrong-desktop` `--no-attach`.
    /// `display` is `[--display-mode WxH [--display-layout only|beside]]`. `audio` is
    /// `[--audio [--watch N]]`, N in seconds; `--audio` excludes the five, `--display-mode` and
    /// the child's `--identity-only`. `--keys SEQ` needs `relaunch` and the attach, and excludes every
    /// other check's flag. `--sas-child` needs `relaunch` and excludes the same; `--sas-write` needs `--sas`
    /// and stays with the parent. `--key-repeat` needs `relaunch` and the attach, and excludes the same.
    /// `--rights LIST`, an option of the attach, needs `relaunch` and the attach, and excludes `--thread-rule`,
    /// `--wrong-desktop`, `--clipboard`, `--paste` and `--audio`. `--switch lock|cad` needs `relaunch` and the
    /// attach, and excludes every other check's flag.
    Probe {
        relaunch: Option<(Session, Desktop)>,
        sas: bool,
        frames: u32,
        attach: bool,
        lock: bool,
        damage: bool,
        display: Option<(Mode, Layout)>,
        thread_rule: bool,
        wrong_desktop: bool,
        clipboard: bool,
        paste: bool,
        audio: bool,
        watch: Option<u32>,
        keys: Option<Keys>,
        sas_child: bool,
        sas_write: bool,
        key_repeat: bool,
        rights: Option<RightsList>,
        switch: Option<Switch>,
    },
    /// `--child READ WRITE [--frames N] [--no-attach] [--identity-only] [--lock | --damage]`, with its pipes'
    /// handles; `lock` runs PA-37's lock check after the attach instead of the others, `damage` PA-10's; `identity-only`
    /// excludes `lock`. `--thread-rule` runs PA-12's check instead of the attach and the others, and
    /// `--wrong-desktop`, with `--no-attach`, PA-23's wrong-desktop half; `--clipboard`, the clipboard's lines;
    /// `--paste`, the paste's. `audio`, `watch`, `keys`, `sas_child`, `key_repeat`, `rights` and `switch` are the
    /// parent's, forwarded.
    Child {
        read: usize,
        write: usize,
        frames: u32,
        attach: bool,
        identity_only: bool,
        lock: bool,
        damage: bool,
        display: Option<(Mode, Layout)>,
        thread_rule: bool,
        wrong_desktop: bool,
        clipboard: bool,
        paste: bool,
        audio: bool,
        watch: Option<u32>,
        keys: Option<Keys>,
        sas_child: bool,
        key_repeat: bool,
        rights: Option<RightsList>,
        switch: Option<Switch>,
    },
}

impl Args {
    /// Parses the arguments after the program name, or gives the usage error's message.
    fn parse(args: &[String]) -> Result<Args, String> {
        let child = args.first().is_some_and(|a| a == "--child");
        let mut it = args.iter().map(String::as_str).skip(usize::from(child));
        let mut handle = || it.next()?.parse::<usize>().ok();
        let handles = child.then(|| handle().zip(handle()));
        let (mut relaunch, mut sas, mut frames, mut attach, mut identity_only) =
            (None, false, DEFAULT_FRAMES, true, false);
        let (mut lock, mut damage, mut thread_rule, mut wrong_desktop, mut clipboard, mut paste) =
            (false, false, false, false, false, false);
        let (mut mode, mut layout, mut audio, mut watch) = (None, None, false, None);
        let (mut keys, mut sas_child, mut sas_write, mut key_repeat) = (None, false, false, false);
        let (mut rights, mut switch) = (None, None);
        while let Some(opt) = it.next() {
            let mut value = || it.next().ok_or(format!("{opt} needs a value"));
            match opt {
                "--relaunch" if !child => {
                    let session = match value()? {
                        "console" => Session::Console,
                        v => Session::Id(v.parse().map_err(|_| format!("bad SESSION {v}"))?),
                    };
                    let desktop = match value()? {
                        "default" => Desktop::Default,
                        "winlogon" => Desktop::Winlogon,
                        v => return Err(format!("bad DESKTOP {v}")),
                    };
                    relaunch = Some((session, desktop));
                }
                "--frames" => match value()?.parse::<u32>() {
                    Ok(n @ 1..=1000) => frames = n,
                    _ => return Err("--frames wants 1 to 1000".to_owned()),
                },
                "--no-attach" => attach = false,
                "--sas" if !child => sas = true,
                "--identity-only" if child => identity_only = true,
                "--lock" => lock = true,
                "--damage" => damage = true,
                "--thread-rule" => thread_rule = true,
                "--wrong-desktop" => wrong_desktop = true,
                "--clipboard" => clipboard = true,
                "--paste" => paste = true,
                "--sas-child" => sas_child = true,
                "--sas-write" if !child => sas_write = true,
                "--key-repeat" => key_repeat = true,
                "--keys" => keys = Some(Keys::parse(value()?)?),
                "--rights" => rights = Some(RightsList::parse(value()?)?),
                "--switch" => {
                    let v = value()?;
                    switch = Some(Switch::parse(v).ok_or(format!("bad --switch {v}"))?);
                }
                "--audio" => audio = true,
                "--watch" => match value()?.parse::<u32>() {
                    Ok(n @ 1..=30) => watch = Some(n),
                    _ => return Err("--watch wants 1 to 30".to_owned()),
                },
                "--display-mode" => {
                    let v = value()?;
                    mode = Some(Mode::parse(v).ok_or(format!("bad --display-mode {v}"))?);
                }
                "--display-layout" => {
                    layout = Some(match value()? {
                        "only" => Layout::Only,
                        "beside" => Layout::Beside,
                        v => return Err(format!("bad --display-layout {v}")),
                    });
                }
                _ => return Err(format!("unexpected {opt}")),
            }
        }
        if layout.is_some() && mode.is_none() {
            return Err("--display-layout needs --display-mode".to_owned());
        }
        if watch.is_some() && !audio {
            return Err("--watch needs --audio".to_owned());
        }
        // The keys run after the enumeration, duplication, GDI and input lines, with the attach, and `sas-child`,
        // `key-repeat` and `switch` in place of the checks, so these would be dropped unsaid.
        #[rustfmt::skip]
        let others = [(sas, "--sas"), (lock, "--lock"), (damage, "--damage"), (thread_rule, "--thread-rule"),
            (wrong_desktop, "--wrong-desktop"), (clipboard, "--clipboard"), (paste, "--paste"), (audio, "--audio"),
            (mode.is_some(), "--display-mode"), (identity_only, "--identity-only"), (keys.is_some(), "--keys"),
            (sas_child, "--sas-child"), (key_repeat, "--key-repeat"), (switch.is_some(), "--switch")];
        let checks = [
            (keys.is_some(), "--keys"),
            (sas_child, "--sas-child"),
            (key_repeat, "--key-repeat"),
            (switch.is_some(), "--switch"),
        ];
        for (check, name) in checks {
            let mut excluded = others
                .into_iter()
                .filter(|&(given, flag)| check && given && flag != name);
            if let Some((_, flag)) = excluded.next() {
                return Err(format!("{name} excludes {flag}"));
            }
        }
        if keys.is_some() && !attach {
            return Err("--keys needs the attach".to_owned());
        }
        if key_repeat && !attach {
            return Err("--key-repeat needs the attach".to_owned());
        }
        if switch.is_some() && !attach {
            return Err("--switch needs the attach".to_owned());
        }
        // `--rights` is the attach's option, so these, which run without it or on threads of their own, would drop it.
        #[rustfmt::skip]
        let unattached = [(thread_rule, "--thread-rule"), (wrong_desktop, "--wrong-desktop"), (clipboard, "--clipboard"),
            (paste, "--paste"), (audio, "--audio")];
        if let Some((_, flag)) = unattached
            .into_iter()
            .find(|&(given, _)| rights.is_some() && given)
        {
            return Err(format!("--rights excludes {flag}"));
        }
        if rights.is_some() && !attach {
            return Err("--rights needs the attach".to_owned());
        }
        // The audio checks run in place of these, so each would be dropped unsaid.
        let excluded = [
            (sas, "--sas"),
            (lock, "--lock"),
            (damage, "--damage"),
            (thread_rule, "--thread-rule"),
            (wrong_desktop, "--wrong-desktop"),
            (mode.is_some(), "--display-mode"),
            (identity_only, "--identity-only"),
        ];
        if let Some((_, flag)) = excluded.into_iter().find(|&(given, _)| audio && given) {
            return Err(format!("--audio excludes {flag}"));
        }
        if wrong_desktop && mode.is_some() {
            // The wrong-desktop half runs in place of the display step, so the mode would be dropped unsaid.
            return Err("--wrong-desktop excludes --display-mode".to_owned());
        }
        if thread_rule && mode.is_some() {
            // PA-12's check runs in place of the attach and the display step, so the mode would be dropped unsaid.
            return Err("--thread-rule excludes --display-mode".to_owned());
        }
        if clipboard && mode.is_some() {
            return Err("--clipboard excludes --display-mode".to_owned());
        }
        if paste && mode.is_some() {
            return Err("--paste excludes --display-mode".to_owned());
        }
        let display = mode.map(|mode| (mode, layout.unwrap_or(Layout::Only)));
        if wrong_desktop && attach {
            return Err("--wrong-desktop needs --no-attach".to_owned());
        }
        if let Some(handles) = handles {
            let (read, write) = handles.ok_or("--child needs READ and WRITE handles")?;
            if identity_only && lock {
                return Err("--identity-only and --lock exclude each other".to_owned());
            }
            return Ok(Args::Child {
                read,
                write,
                frames,
                attach,
                identity_only,
                lock,
                damage,
                display,
                thread_rule,
                wrong_desktop,
                clipboard,
                paste,
                audio,
                watch,
                keys,
                sas_child,
                key_repeat,
                rights,
                switch,
            });
        }
        if sas && relaunch.is_none() {
            return Err("--sas needs --relaunch".to_owned());
        }
        if keys.is_some() && relaunch.is_none() {
            return Err("--keys needs --relaunch".to_owned());
        }
        if sas_child && relaunch.is_none() {
            return Err("--sas-child needs --relaunch".to_owned());
        }
        if key_repeat && relaunch.is_none() {
            return Err("--key-repeat needs --relaunch".to_owned());
        }
        if rights.is_some() && relaunch.is_none() {
            return Err("--rights needs --relaunch".to_owned());
        }
        if switch.is_some() && relaunch.is_none() {
            return Err("--switch needs --relaunch".to_owned());
        }
        if sas_write && !sas {
            return Err("--sas-write needs --sas".to_owned());
        }
        // Each of these runs in place of the checks, so at most one is given, and only to a relaunch.
        let modes = [
            sas,
            lock,
            damage,
            thread_rule,
            wrong_desktop,
            clipboard,
            paste,
        ];
        let alone = relaunch.is_some() && modes.into_iter().filter(|&mode| mode).count() <= 1;
        if (lock || damage) && !alone {
            return Err("--lock and --damage want --relaunch alone".to_owned());
        }
        if thread_rule && !alone {
            return Err("--thread-rule wants --relaunch alone".to_owned());
        }
        if wrong_desktop && !alone {
            return Err("--wrong-desktop wants --relaunch alone".to_owned());
        }
        if clipboard && !alone {
            return Err("--clipboard wants --relaunch alone".to_owned());
        }
        if paste && !alone {
            return Err("--paste wants --relaunch alone".to_owned());
        }
        Ok(Args::Probe {
            relaunch,
            sas,
            frames,
            attach,
            lock,
            damage,
            display,
            thread_rule,
            wrong_desktop,
            clipboard,
            paste,
            audio,
            watch,
            keys,
            sas_child,
            sas_write,
            key_repeat,
            rights,
            switch,
        })
    }
}

/// Runs the probe on `args`, printing its lines to `out`, and gives the exit code.
fn probe_main(args: &[String], out: &mut dyn Write) -> io::Result<u8> {
    let args = Args::parse(args);
    if let Err(message) = &args {
        let usage = Line::new("usage", Verdict::Fail, message).expect("a valid name");
        writeln!(out, "{usage}")?;
        return Ok(2);
    }
    if let (true, Ok(args)) = (cfg!(windows), &args) {
        return windows(args, out);
    }
    let platform = Line::new("platform", Verdict::Fail, PLATFORM).expect("a valid name");
    let mut summary = Summary::default();
    summary.add(&platform);
    writeln!(out, "{platform}\n{}", summary.line())?;
    Ok(2)
}

/// A valid command on Windows: the Win32 probe, with the Win32 spawner for a relaunch; a child writes its
/// lines to its write pipe instead, and handles it can't take are a usage error.
#[cfg(windows)]
fn windows(args: &Args, out: &mut dyn Write) -> io::Result<u8> {
    let mut probe = jdv_platform_win::probe::Win32::new();
    let sound = &mut jdv_platform_win::audio_probe::Win32;
    let Args::Child { read, write, .. } = *args else {
        let spawner = &mut relaunch::win32::Win32;
        let summary = relaunch::parent(&mut probe, sound, spawner, args, &nonce(), out);
        return Ok(summary.exit_code());
    };
    match relaunch::win32::child(read, write) {
        Ok((mut pipe, nonce)) => {
            let mut report = run::Report::new(&mut pipe);
            report.print(&relaunch::echo(nonce));
            Ok(run::run_with(&mut probe, sound, args, report).exit_code())
        }
        Err(error) => {
            let usage =
                Line::new("usage", Verdict::Fail, &error.to_string()).expect("a valid name");
            writeln!(out, "{usage}")?;
            Ok(2)
        }
    }
}

/// Never called off Windows, where a valid command fails as `platform`; it keeps the checks and the relaunch
/// built and linted there, over the `Unsupported` probe and spawner and the unsupported audio fake.
#[cfg(not(windows))]
fn windows(args: &Args, out: &mut dyn Write) -> io::Result<u8> {
    let (probe, spawner) = (&mut run::Unsupported, &mut relaunch::Unsupported);
    let sound = &mut jdv_platform_win::audio_probe::Fake::unsupported();
    Ok(relaunch::parent(probe, sound, spawner, args, &nonce(), out).exit_code())
}

/// A nonce for PA-01's echo: 16 hex digits from the standard library's randomly keyed hasher, new in each process.
fn nonce() -> String {
    format!(
        "{:016x}",
        RandomState::new().hash_one(std::time::SystemTime::now())
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    ExitCode::from(probe_main(&args, &mut io::stdout().lock()).unwrap_or(2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use report::sanitise;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn run(s: &str) -> (String, u8) {
        let mut out = Vec::new();
        let code = probe_main(&argv(s), &mut out).unwrap();
        (String::from_utf8(out).unwrap(), code)
    }

    #[test]
    fn line_new_sanitises_the_detail_and_refuses_names_outside_the_grammar() {
        assert_eq!(sanitise("a\tb\nc\r\u{7f}d é…\u{85}x"), "a b c  d ?? x");
        assert_eq!(sanitise(&"y".repeat(160)), "y".repeat(160));
        let cut = format!("{}...", "?".repeat(157));
        assert_eq!(sanitise(&"é".repeat(161)), cut);
        let (long, longest) = ("a".repeat(41), "a".repeat(40));
        for bad in ["", "Session", "a b", "a_b", "é", long.as_str()] {
            assert_eq!(Line::new(bad, Verdict::Pass, "x"), None, "{bad:?}");
        }
        assert!(Line::new("after-sas.output.0.1", Verdict::Pass, "x").is_some());
        assert!(Line::new(&longest, Verdict::Pass, "x").is_some());
    }

    #[test]
    fn parse_round_trips_display_and_refuses_anything_else() {
        let line = Line::new("child.dxgi.0.1", Verdict::Fail, "lost\nagain").unwrap();
        assert_eq!(line.to_string(), "PROBE child.dxgi.0.1 FAIL lost again");
        assert_eq!(Line::parse(&line.to_string()), Some(line));
        let empty = Line::new("gdi", Verdict::Pass, "").unwrap();
        assert_eq!(Line::parse(&empty.to_string()), Some(empty));
        let long = format!("PROBE x PASS {}", "d".repeat(161));
        let grammar = ["", "PROBE", "PROBE x", "PROBE x PASS", "PROBE x OK d"];
        let names = ["probe x PASS d", "PROBE X PASS d", "PROBE  x PASS d"];
        let details = ["PROBE x PASS a\tb", "PROBE x PASS é", long.as_str()];
        for text in grammar.into_iter().chain(names).chain(details) {
            assert_eq!(Line::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn summary_counts_and_exit_codes() {
        let shown = |s: &Summary| format!("{} exit={}", s.line(), s.exit_code());
        let mut sum = Summary::default();
        assert_eq!(shown(&sum), "PROBE summary PASS passed=0 failed=0 exit=0");
        let pass = Line::new("a", Verdict::Pass, "").unwrap();
        sum.add(&pass);
        sum.add(&pass);
        assert_eq!(shown(&sum), "PROBE summary PASS passed=2 failed=0 exit=0");
        sum.add(&Line::new("b", Verdict::Fail, "").unwrap());
        assert_eq!(shown(&sum), "PROBE summary FAIL passed=2 failed=1 exit=1");
    }

    /// The N after `--watch` in `s`, if it is there.
    fn watch(s: &str) -> Option<u32> {
        let mut it = s.split_whitespace().skip_while(|&a| a != "--watch");
        it.nth(1).map(|n| n.parse().unwrap())
    }

    #[test]
    fn each_argument_form() {
        let probe = |s: &str, relaunch, sas, frames, attach| {
            let args = Args::Probe {
                relaunch,
                sas,
                frames,
                attach,
                lock: s.contains("--lock"),
                damage: s.contains("--damage"),
                display: None,
                thread_rule: s.contains("--thread-rule"),
                wrong_desktop: s.contains("--wrong-desktop"),
                clipboard: s.contains("--clipboard"),
                paste: s.contains("--paste"),
                audio: s.contains("--audio"),
                watch: watch(s),
                keys: None,
                sas_child: false,
                sas_write: false,
                key_repeat: false,
                rights: None,
                switch: None,
            };
            assert_eq!(Args::parse(&argv(s)), Ok(args), "{s}");
        };
        let child = |s: &str, frames, attach, identity_only| {
            let args = Args::Child {
                read: 4,
                write: 8,
                frames,
                attach,
                identity_only,
                lock: s.contains("--lock"),
                damage: s.contains("--damage"),
                display: None,
                thread_rule: s.contains("--thread-rule"),
                wrong_desktop: s.contains("--wrong-desktop"),
                clipboard: s.contains("--clipboard"),
                paste: s.contains("--paste"),
                audio: s.contains("--audio"),
                watch: watch(s),
                keys: None,
                sas_child: false,
                key_repeat: false,
                rights: None,
                switch: None,
            };
            assert_eq!(Args::parse(&argv(s)), Ok(args), "{s}");
        };
        probe("", None, false, 120, true);
        let relaunch = Some((Session::Console, Desktop::Default));
        probe("--audio", None, false, 120, true);
        probe(
            "--relaunch console default --audio",
            relaunch,
            false,
            120,
            true,
        );
        let watched = "--relaunch console default --watch 30 --audio --frames 3";
        probe(watched, relaunch, false, 3, true);
        let clipboard = "--relaunch console default --audio --watch 1 --no-attach --clipboard";
        probe(clipboard, relaunch, false, 120, false);
        child("--child 4 8 --audio", 120, true, false);
        child("--child 4 8 --frames 7 --audio --watch 30", 7, true, false);
        let relaunch = Some((Session::Console, Desktop::Default));
        probe("--relaunch console default", relaunch, false, 120, true);
        let relaunch = Some((Session::Id(2), Desktop::Winlogon));
        probe(
            "--relaunch 2 winlogon --sas --frames 1 --no-attach",
            relaunch,
            true,
            1,
            false,
        );
        child("--child 4 8", 120, true, false);
        child("--child 4 8 --lock", 120, true, false);
        child("--child 4 8 --damage --frames 9", 9, true, false);
        child("--child 4 8 --thread-rule", 120, true, false);
        let relaunch = Some((Session::Console, Desktop::Winlogon));
        let thread_rule = "--relaunch console winlogon --thread-rule";
        probe(thread_rule, relaunch, false, 120, true);
        let wrong_desktop = "--relaunch console winlogon --no-attach --wrong-desktop";
        probe(wrong_desktop, relaunch, false, 120, false);
        child("--child 4 8 --wrong-desktop --no-attach", 120, false, false);
        child("--child 4 8 --clipboard", 120, true, false);
        let clipboard = "--relaunch console winlogon --clipboard";
        probe(clipboard, relaunch, false, 120, true);
        child("--child 4 8 --paste", 120, true, false);
        let paste = "--relaunch console winlogon --paste";
        probe(paste, relaunch, false, 120, true);
        let relaunch = Some((Session::Console, Desktop::Default));
        probe(
            "--relaunch console default --damage",
            relaunch,
            false,
            120,
            true,
        );
        let relaunch = Some((Session::Console, Desktop::Default));
        probe(
            "--relaunch console default --lock",
            relaunch,
            false,
            120,
            true,
        );
        child(
            "--child 4 8 --identity-only --no-attach --frames 1000",
            1000,
            false,
            true,
        );
    }

    /// The display options parse on both sides, `--display-layout` defaulting to `only`.
    #[test]
    fn the_display_options_parse_with_only_as_the_default_layout() {
        let want = |s: &str| match Args::parse(&argv(s)) {
            Ok(Args::Probe { display, .. } | Args::Child { display, .. }) => display,
            Err(message) => panic!("{s}: {message}"),
        };
        let mode = |width, height| Mode { width, height };
        assert_eq!(want("--child 4 8"), None);
        let only = Some((mode(1920, 1080), Layout::Only));
        assert_eq!(want("--display-mode 1920x1080"), only);
        let beside = "--child 4 8 --frames 3 --display-mode 1280x720 --display-layout beside";
        assert_eq!(want(beside), Some((mode(1280, 720), Layout::Beside)));
    }

    /// `--keys` parses on both sides, needs the relaunch and the attach, and excludes every other check.
    #[rustfmt::skip]
    #[test]
    fn keys_parse_on_both_sides_and_want_the_attach_alone() {
        let keys = |s: &str| match Args::parse(&argv(s)) {
            Ok(Args::Probe { keys, .. } | Args::Child { keys, .. }) => keys.map(|k| k.to_string()),
            Err(message) => panic!("{s}: {message}"),
        };
        let seq = "escape,lshift+,vk-numlock?,lshift-";
        assert_eq!(keys(&format!("--relaunch console default --keys {seq}")).as_deref(), Some(seq));
        assert_eq!(keys("--child 4 8 --frames 3 --keys a?").as_deref(), Some("a?"));
        assert_eq!(keys("--relaunch console default"), None);
        let others = ["--sas", "--lock", "--damage", "--thread-rule", "--clipboard", "--paste", "--audio"];
        for flag in others {
            let args = format!("--relaunch 1 default --keys a {flag}");
            assert_eq!(Args::parse(&argv(&args)), Err(format!("--keys excludes {flag}")), "{args}");
        }
        for (args, message) in [
            ("--keys a", "--keys needs --relaunch"),
            ("--relaunch 1 default --keys", "--keys needs a value"),
            ("--relaunch 1 default --keys a,,b", "--keys has an empty element"),
            ("--relaunch 1 default --keys a,b", "--keys has no key b"),
            ("--relaunch 1 default --no-attach --keys a", "--keys needs the attach"),
            ("--child 1 2 --keys a --no-attach", "--keys needs the attach"),
            ("--relaunch 1 default --no-attach --wrong-desktop --keys a", "--keys excludes --wrong-desktop"),
            ("--relaunch 1 default --keys a --display-mode 1920x1080", "--keys excludes --display-mode"),
            ("--child 1 2 --identity-only --keys a", "--keys excludes --identity-only"),
            ("--child 1 2 --keys a --lock", "--keys excludes --lock"),
        ] {
            assert_eq!(Args::parse(&argv(args)), Err(message.to_owned()), "{args}");
        }
    }

    /// `--sas-child` parses on both sides, with the attach or without, needs the relaunch and excludes every
    /// other check; `--sas-write` is the parent's and needs `--sas`.
    #[rustfmt::skip]
    #[test]
    fn sas_child_and_sas_write_parse_as_the_phase_has_them() {
        let flags = |s: &str| match Args::parse(&argv(s)) {
            Ok(Args::Probe { sas, sas_child, sas_write, attach, .. }) => (sas, sas_child, sas_write, attach),
            Ok(Args::Child { sas_child, attach, .. }) => (false, sas_child, false, attach),
            Err(message) => panic!("{s}: {message}"),
        };
        assert_eq!(flags("--relaunch console default --sas-child"), (false, true, false, true));
        assert_eq!(flags("--relaunch console default --frames 1 --no-attach --sas-child"), (false, true, false, false));
        assert_eq!(flags("--child 4 8 --sas-child"), (false, true, false, true));
        assert_eq!(flags("--child 4 8 --no-attach --sas-child"), (false, true, false, false));
        assert_eq!(flags("--relaunch console default --frames 1 --sas --sas-write"), (true, false, true, true));
        assert_eq!(flags("--relaunch console default --sas"), (true, false, false, true));
        for flag in ["--sas", "--lock", "--damage", "--thread-rule", "--clipboard", "--paste", "--audio", "--keys a"] {
            let args = format!("--relaunch 1 default --sas-child {flag}");
            let name = flag.split(' ').next().unwrap();
            let message = if name == "--keys" { "--keys excludes --sas-child".to_owned() } else { format!("--sas-child excludes {name}") };
            assert_eq!(Args::parse(&argv(&args)), Err(message), "{args}");
        }
        for (args, message) in [
            ("--sas-child", "--sas-child needs --relaunch"),
            ("--relaunch 1 default --no-attach --wrong-desktop --sas-child", "--sas-child excludes --wrong-desktop"),
            ("--relaunch 1 default --sas-child --display-mode 1920x1080", "--sas-child excludes --display-mode"),
            ("--child 1 2 --identity-only --sas-child", "--sas-child excludes --identity-only"),
            ("--child 1 2 --sas-child --lock", "--sas-child excludes --lock"),
            ("--relaunch 1 default --sas-write", "--sas-write needs --sas"),
            ("--relaunch 1 default --sas-child --sas-write", "--sas-write needs --sas"),
            ("--sas --sas-write", "--sas needs --relaunch"),
            ("--child 1 2 --sas-write", "unexpected --sas-write"),
            ("--relaunch 1 default --sas --sas-write --lock", "--lock and --damage want --relaunch alone"),
            ("--relaunch 1 default --sas --sas-write --audio", "--audio excludes --sas"),
        ] {
            assert_eq!(Args::parse(&argv(args)), Err(message.to_owned()), "{args}");
        }
    }

    /// `--key-repeat` parses on both sides, needs the relaunch and the attach, and excludes every other check.
    #[rustfmt::skip]
    #[test]
    fn key_repeat_parses_on_both_sides_and_wants_the_attach_alone() {
        let flag = |s: &str| match Args::parse(&argv(s)) {
            Ok(Args::Probe { key_repeat, .. } | Args::Child { key_repeat, .. }) => key_repeat,
            Err(message) => panic!("{s}: {message}"),
        };
        assert!(flag("--relaunch console default --key-repeat") && flag("--child 4 8 --frames 3 --key-repeat"));
        assert!(!flag("--relaunch console default") && !flag("--child 4 8"));
        for flag in ["--sas", "--lock", "--damage", "--thread-rule", "--clipboard", "--paste", "--audio", "--sas-child"] {
            let args = format!("--relaunch 1 default --key-repeat {flag}");
            let message = if flag == "--sas-child" { "--sas-child excludes --key-repeat".to_owned() } else { format!("--key-repeat excludes {flag}") };
            assert_eq!(Args::parse(&argv(&args)), Err(message), "{args}");
        }
        for (args, message) in [
            ("--key-repeat", "--key-repeat needs --relaunch"),
            ("--relaunch 1 default --no-attach --key-repeat", "--key-repeat needs the attach"),
            ("--child 1 2 --key-repeat --no-attach", "--key-repeat needs the attach"),
            ("--relaunch 1 default --keys a --key-repeat", "--keys excludes --key-repeat"),
            ("--relaunch 1 default --no-attach --wrong-desktop --key-repeat", "--key-repeat excludes --wrong-desktop"),
            ("--relaunch 1 default --key-repeat --display-mode 1920x1080", "--key-repeat excludes --display-mode"),
            ("--child 1 2 --identity-only --key-repeat", "--key-repeat excludes --identity-only"),
            ("--child 1 2 --key-repeat --lock", "--key-repeat excludes --lock"),
            ("--relaunch 1 default --key-repeat --sas-write", "--sas-write needs --sas"),
        ] {
            assert_eq!(Args::parse(&argv(args)), Err(message.to_owned()), "{args}");
        }
    }

    /// `--rights LIST` parses on both sides, needs the relaunch and the attach, goes with the checks that run
    /// on the attached thread, and excludes those that run without it or on threads of their own.
    #[rustfmt::skip]
    #[test]
    fn rights_parse_on_both_sides_and_want_the_attach() {
        let rights = |s: &str| match Args::parse(&argv(s)) {
            Ok(Args::Probe { rights, .. } | Args::Child { rights, .. }) => rights.map(|r| r.to_string()),
            Err(message) => panic!("{s}: {message}"),
        };
        assert_eq!(rights("--relaunch console default --rights read,switch").as_deref(), Some("read,switch"));
        assert_eq!(rights("--child 4 8 --frames 3 --rights all").as_deref(), Some("all"));
        assert_eq!(rights("--relaunch console default"), None);
        for with in ["--sas", "--lock", "--damage", "--keys a?", "--sas-child", "--key-repeat", "--display-mode 1920x1080"] {
            assert!(rights(&format!("--relaunch 1 default --rights write {with}")).is_some(), "{with}");
        }
        for flag in ["--thread-rule", "--clipboard", "--paste", "--audio"] {
            let args = format!("--relaunch 1 default --rights read {flag}");
            assert_eq!(Args::parse(&argv(&args)), Err(format!("--rights excludes {flag}")), "{args}");
        }
        for (args, message) in [
            ("--rights read", "--rights needs --relaunch"),
            ("--relaunch 1 default --rights", "--rights needs a value"),
            ("--relaunch 1 default --rights read,owner", "--rights has no right owner"),
            ("--relaunch 1 default --no-attach --rights read", "--rights needs the attach"),
            ("--child 1 2 --rights read --no-attach", "--rights needs the attach"),
            ("--relaunch 1 default --no-attach --wrong-desktop --rights read", "--rights excludes --wrong-desktop"),
            ("--child 1 2 --rights read --clipboard", "--rights excludes --clipboard"),
        ] {
            assert_eq!(Args::parse(&argv(args)), Err(message.to_owned()), "{args}");
        }
    }

    /// `--switch lock|cad` parses on both sides, needs the relaunch and the attach, and excludes every other
    /// check.
    #[rustfmt::skip]
    #[test]
    fn switch_parses_on_both_sides_and_wants_the_attach_alone() {
        let switch = |s: &str| match Args::parse(&argv(s)) {
            Ok(Args::Probe { switch, .. } | Args::Child { switch, .. }) => switch,
            Err(message) => panic!("{s}: {message}"),
        };
        assert_eq!(switch("--relaunch console default --switch lock"), Some(Switch::Lock));
        assert_eq!(switch("--child 4 8 --frames 3 --switch cad"), Some(Switch::Cad));
        assert_eq!(switch("--relaunch console default --rights read --switch cad"), Some(Switch::Cad));
        assert_eq!(switch("--relaunch console default"), None);
        for flag in ["--sas", "--lock", "--damage", "--thread-rule", "--clipboard", "--paste", "--audio"] {
            let args = format!("--relaunch 1 default --switch lock {flag}");
            assert_eq!(Args::parse(&argv(&args)), Err(format!("--switch excludes {flag}")), "{args}");
        }
        for (args, message) in [
            ("--switch lock", "--switch needs --relaunch"),
            ("--relaunch 1 default --switch", "--switch needs a value"),
            ("--relaunch 1 default --switch sas", "bad --switch sas"),
            ("--relaunch 1 default --no-attach --switch cad", "--switch needs the attach"),
            ("--child 1 2 --switch cad --no-attach", "--switch needs the attach"),
            ("--relaunch 1 default --keys a --switch cad", "--keys excludes --switch"),
            ("--relaunch 1 default --sas-child --switch cad", "--sas-child excludes --switch"),
            ("--relaunch 1 default --key-repeat --switch lock", "--key-repeat excludes --switch"),
            ("--relaunch 1 default --switch lock --display-mode 1920x1080", "--switch excludes --display-mode"),
            ("--child 1 2 --identity-only --switch lock", "--switch excludes --identity-only"),
        ] {
            assert_eq!(Args::parse(&argv(args)), Err(message.to_owned()), "{args}");
        }
    }

    #[rustfmt::skip]
    #[test]
    fn each_usage_error() {
        for (args, message) in [
            ("--relaunch", "--relaunch needs a value"),
            ("--relaunch console", "--relaunch needs a value"),
            ("--relaunch home default", "bad SESSION home"),
            ("--relaunch console desk", "bad DESKTOP desk"),
            ("--frames", "--frames needs a value"),
            ("--frames 0", "--frames wants 1 to 1000"),
            ("--frames 1001", "--frames wants 1 to 1000"),
            ("--frames many", "--frames wants 1 to 1000"),
            ("--sas", "--sas needs --relaunch"),
            ("--identity-only", "unexpected --identity-only"),
            ("--no-attach --child 1 2", "unexpected --child"),
            ("extra", "unexpected extra"),
            ("--display-mode", "--display-mode needs a value"),
            ("--display-mode 1920x", "bad --display-mode 1920x"),
            ("--display-mode 100x100", "bad --display-mode 100x100"),
            ("--display-layout only", "--display-layout needs --display-mode"),
            ("--display-mode 1920x1080 --display-layout left", "bad --display-layout left"),
            ("--child 1 2 --display-layout beside", "--display-layout needs --display-mode"),
            ("--child", "--child needs READ and WRITE handles"),
            ("--child 1 x", "--child needs READ and WRITE handles"),
            ("--child 1 2 --relaunch", "unexpected --relaunch"),
            ("--child 1 2 --sas", "unexpected --sas"),
            (
                "--lock",
                "--lock and --damage want --relaunch alone",
            ),
            (
                "--damage",
                "--lock and --damage want --relaunch alone",
            ),
            (
                "--child 1 2 --identity-only --lock",
                "--identity-only and --lock exclude each other",
            ),
            (
                "--relaunch 1 default --sas --lock",
                "--lock and --damage want --relaunch alone",
            ),
            (
                "--relaunch 1 default --lock --damage",
                "--lock and --damage want --relaunch alone",
            ),
            (
                "--relaunch 1 default --damage --sas",
                "--lock and --damage want --relaunch alone",
            ),
            ("--relaunch 1 default --thread-rule --display-mode 1920x1080", "--thread-rule excludes --display-mode"),
            ("--child 1 2 --display-mode 1920x1080 --thread-rule", "--thread-rule excludes --display-mode"),
            ("--relaunch 1 default --no-attach --wrong-desktop --display-mode 1920x1080", "--wrong-desktop excludes --display-mode"),
            ("--child 1 2 --no-attach --display-mode 1920x1080 --wrong-desktop", "--wrong-desktop excludes --display-mode"),
            ("--thread-rule", "--thread-rule wants --relaunch alone"),
            ("--relaunch 1 default --sas --thread-rule", "--thread-rule wants --relaunch alone"),
            ("--relaunch 1 default --thread-rule --lock", "--lock and --damage want --relaunch alone"),
            ("--relaunch 1 default --wrong-desktop", "--wrong-desktop needs --no-attach"),
            ("--child 1 2 --wrong-desktop", "--wrong-desktop needs --no-attach"),
            ("--no-attach --wrong-desktop", "--wrong-desktop wants --relaunch alone"),
            ("--relaunch 1 default --no-attach --wrong-desktop --sas", "--wrong-desktop wants --relaunch alone"),
            ("--relaunch 1 default --no-attach --wrong-desktop --thread-rule", "--thread-rule wants --relaunch alone"),
            ("--clipboard", "--clipboard wants --relaunch alone"),
            ("--relaunch 1 default --sas --clipboard", "--clipboard wants --relaunch alone"),
            ("--relaunch 1 default --clipboard --display-mode 1920x1080", "--clipboard excludes --display-mode"),
            ("--paste", "--paste wants --relaunch alone"),
            ("--relaunch 1 default --sas --paste", "--paste wants --relaunch alone"),
            ("--relaunch 1 default --paste --clipboard", "--clipboard wants --relaunch alone"),
            ("--relaunch 1 default --paste --lock", "--lock and --damage want --relaunch alone"),
            ("--relaunch 1 default --paste --display-mode 1920x1080", "--paste excludes --display-mode"),
            ("--child 1 2 --paste --display-mode 1920x1080", "--paste excludes --display-mode"),
            ("--audio --watch", "--watch needs a value"),
            ("--audio --watch 0", "--watch wants 1 to 30"),
            ("--audio --watch 31", "--watch wants 1 to 30"),
            ("--audio --watch long", "--watch wants 1 to 30"),
            ("--watch 10", "--watch needs --audio"),
            ("--relaunch 1 default --watch 30", "--watch needs --audio"),
            ("--child 1 2 --watch 10", "--watch needs --audio"),
            ("--relaunch 1 default --audio --sas", "--audio excludes --sas"),
            ("--relaunch 1 default --lock --audio", "--audio excludes --lock"),
            ("--relaunch 1 default --audio --damage", "--audio excludes --damage"),
            ("--relaunch 1 default --audio --thread-rule", "--audio excludes --thread-rule"),
            ("--relaunch 1 default --audio --no-attach --wrong-desktop", "--audio excludes --wrong-desktop"),
            ("--relaunch 1 default --audio --display-mode 1920x1080", "--audio excludes --display-mode"),
            ("--child 1 2 --audio --lock", "--audio excludes --lock"),
            ("--child 1 2 --audio --display-mode 1920x1080", "--audio excludes --display-mode"),
            ("--child 1 2 --identity-only --audio", "--audio excludes --identity-only"),
        ] {
            assert_eq!(Args::parse(&argv(args)), Err(message.to_owned()), "{args}");
        }
    }

    #[test]
    #[cfg_attr(windows, ignore = "on Windows a valid command runs the checks")]
    fn a_usage_error_prints_one_line_and_a_valid_command_two_both_exiting_2() {
        let usage = |message: &str| (format!("PROBE usage FAIL {message}\n"), 2);
        assert_eq!(run("--frames 0"), usage("--frames wants 1 to 1000"));
        assert_eq!(run("é"), usage("unexpected ?"));
        let summary = "PROBE summary FAIL passed=0 failed=1";
        let lines = (format!("PROBE platform FAIL {PLATFORM}\n{summary}\n"), 2);
        for args in ["", "--relaunch 1 winlogon --sas", "--child 1 2"] {
            assert_eq!(run(args), lines, "{args:?}");
        }
    }
}
