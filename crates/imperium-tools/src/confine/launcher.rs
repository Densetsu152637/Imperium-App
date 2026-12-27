//! The launcher's command line: `confine --profile cas -- <cpu s> <memory MiB> <wall s>
//! <program> [args...]`, shared by every OS so the parser is tested everywhere.
//!
//! Before `--` the only argument is `--profile cas`: an unknown profile, another option or a
//! stray word is refused. After it come the three per-call limits (the launch configuration the
//! broker builds its workers' limits from) and the program (the managed base interpreter, an
//! absolute path) with the front's arguments, which the launcher passes on untouched.

use std::ffi::OsString;
use std::path::PathBuf;

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherArgs {
    /// The CPU limit of a worker's call, in seconds.
    pub cpu_seconds: u32,
    /// The memory limit of a worker's call, in MiB.
    pub memory_mib: u32,
    /// The wall-clock limit of a worker's call, in seconds.
    pub wall_seconds: u32,
    /// The front's program.
    pub program: PathBuf,
    /// The front's arguments after the program.
    pub args: Vec<OsString>,
}

/// The arguments (after `confine`) as the launcher reads them, or why they are refused.
pub fn parse_launcher_args<I>(args: I) -> Result<LauncherArgs, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut args = args.into_iter();
    let mut before: Vec<OsString> = Vec::new();
    for arg in args.by_ref() {
        if arg == "--" {
            break;
        }
        before.push(arg);
        if before.len() > 2 {
            return Err("only `--profile cas` may come before `--`".into());
        }
    }
    match before.as_slice() {
        [flag, profile] if flag == "--profile" && profile == "cas" => {}
        [flag, profile] if flag == "--profile" => {
            return Err(format!("unknown profile {}", profile.to_string_lossy()));
        }
        _ => return Err("only `--profile cas` may come before `--`".into()),
    }
    let mut number = |name: &str| -> Result<u32, String> {
        let text = args.next().ok_or_else(|| format!("{name} is missing"))?;
        let text = text.to_str().unwrap_or_default();
        if text.is_empty() || text.len() > 6 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("{name} is not a number"));
        }
        text.parse().map_err(|_| format!("{name} is not a number"))
    };
    let cpu_seconds = number("the CPU limit")?;
    let memory_mib = number("the memory limit")?;
    let wall_seconds = number("the wall clock")?;
    let program = PathBuf::from(args.next().ok_or("the program is missing")?);
    if !program.is_absolute() {
        return Err("the program must be an absolute path".into());
    }
    Ok(LauncherArgs {
        cpu_seconds,
        memory_mib,
        wall_seconds,
        program,
        args: args.collect(),
    })
}

/// What `confine --profile lookup -- <memory MiB> <packs folder> <program> [args...]` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupArgs {
    /// The server's memory limit, in MiB.
    pub memory_mib: u32,
    /// The folder of packs it may read.
    pub packs: PathBuf,
    /// The program, run alone.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
}

/// Whether the arguments (after `confine`) ask for the lookup profile.
pub fn is_lookup_launch(args: &[OsString]) -> bool {
    matches!(args, [flag, profile, ..] if flag == "--profile" && profile == "lookup")
}

/// The lookup profile's arguments as the launcher reads them, or why they are refused.
pub fn parse_lookup_args(args: &[OsString]) -> Result<LookupArgs, String> {
    let [flag, profile, separator, memory, packs, program, rest @ ..] = args else {
        return Err("the lookup profile needs `-- <memory> <packs> <program>`".into());
    };
    if !is_lookup_launch(&[flag.clone(), profile.clone()]) || separator != "--" {
        return Err("only `--profile lookup` may come before `--`".into());
    }
    let memory = memory.to_str().unwrap_or_default();
    let memory_mib = memory
        .parse()
        .ok()
        .filter(|_| memory.len() <= 6 && memory.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or("the memory limit is not a number")?;
    let packs = PathBuf::from(packs);
    let program = PathBuf::from(program);
    if !packs.is_absolute() || !program.is_absolute() {
        return Err("the packs folder and the program must be absolute paths".into());
    }
    Ok(LookupArgs {
        memory_mib,
        packs,
        program,
        args: rest.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<LauncherArgs, String> {
        parse_launcher_args(args.iter().map(OsString::from))
    }

    #[cfg(windows)]
    const PROGRAM: &str = "C:\\env\\python.exe";
    #[cfg(not(windows))]
    const PROGRAM: &str = "/env/python";

    #[test]
    fn a_well_formed_command_line_is_read() {
        let parsed = parse(&[
            "--profile",
            "cas",
            "--",
            "15",
            "1024",
            "20",
            PROGRAM,
            "-I",
            "-m",
            "x",
        ])
        .unwrap();
        assert_eq!(parsed.cpu_seconds, 15);
        assert_eq!(parsed.memory_mib, 1024);
        assert_eq!(parsed.wall_seconds, 20);
        assert_eq!(parsed.program, PathBuf::from(PROGRAM));
        assert_eq!(
            parsed.args,
            [
                OsString::from("-I"),
                OsString::from("-m"),
                OsString::from("x")
            ]
        );
    }

    #[test]
    fn the_lookup_profile_takes_memory_packs_and_program() {
        let args: Vec<OsString> = [
            "--profile",
            "lookup",
            "--",
            "1024",
            PROGRAM,
            PROGRAM,
            "lookup-serve",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        assert!(is_lookup_launch(&args));
        let parsed = parse_lookup_args(&args).unwrap();
        assert_eq!(parsed.memory_mib, 1024);
        assert_eq!(parsed.args, [OsString::from("lookup-serve")]);
        assert!(parse_lookup_args(&args[..5]).is_err());
        let mut extra = args.clone();
        extra.insert(2, "--verbose".into());
        assert!(parse_lookup_args(&extra).is_err());
    }

    #[test]
    fn an_unknown_profile_is_refused() {
        let error = parse(&["--profile", "other", "--", "1", "64", "1", PROGRAM]).unwrap_err();
        assert!(error.contains("unknown profile"), "{error}");
    }

    #[test]
    fn any_argument_before_the_separator_but_the_profile_is_refused() {
        for args in [
            &["--", "15", "1024", "20", PROGRAM][..],
            &[
                "--profile",
                "cas",
                "--verbose",
                "--",
                "15",
                "1024",
                "20",
                PROGRAM,
            ],
            &[
                "--root",
                "x",
                "--profile",
                "cas",
                "--",
                "15",
                "1024",
                "20",
                PROGRAM,
            ],
            &["--profile", "--", "15", "1024", "20", PROGRAM],
            &["--profile=cas", "--", "15", "1024", "20", PROGRAM],
            &["cas", "--", "15", "1024", "20", PROGRAM],
            &["--profile", "cas"],
            &[],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn bad_limits_or_a_relative_program_are_refused() {
        for args in [
            &["--profile", "cas", "--", "x", "64", "1", PROGRAM][..],
            &["--profile", "cas", "--", "-1", "64", "1", PROGRAM],
            &["--profile", "cas", "--", "1", "64"],
            &["--profile", "cas", "--", "1", "64", "1"],
            &["--profile", "cas", "--", "1", "64", "1", "python.exe"],
            &["--profile", "cas", "--", "1", "64", "1", "..\\python.exe"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}
