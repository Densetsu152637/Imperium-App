//! `imperium update`: update Imperium from the command line.
//!
//! An update is: find the newest release of the channel that has a signed CLI manifest
//! (`cli.json`) for this platform ([`feed`]), download its archive and check the signature
//! against the public key the desktop updater uses ([`verify`]), unpack it beside the install
//! ([`archive`]), check that every binary reports the manifest's version, and swap it in
//! ([`install`]). The daemon is stopped around the swap, after writing its handoff snapshot, and
//! the previous files come back when the new daemon does not answer.

mod archive;
mod daemon;
mod feed;
mod install;
mod verify;

use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Args, ValueEnum};
use imperium_config::{Paths, Source, UpdateChannel};
use semver::Version;

/// The release channel of `imperium update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Channel {
    Stable,
    Experimental,
}

impl Channel {
    /// The channel a version was released on.
    fn of(version: &Version) -> Self {
        if version.pre.as_str() == "experimental" {
            Self::Experimental
        } else {
            Self::Stable
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Experimental => "experimental",
        }
    }
}

/// `--check` exits with this when a newer version can be installed (0: up to date, 1: error).
const EXIT_AVAILABLE: i32 = 10;

const HELP: &str = "\
Channels: `stable` and `experimental`. Without --channel the `update.channel` setting applies, \
and without that the channel the installed version names. Within a channel a lower version is \
never installed.

Before the swap a running daemon writes its handoff snapshot and stops. The new daemon must \
answer within 60 seconds, or the previous files are restored, the old daemon is started again \
and the command fails. `--rollback` goes back to the files the last update replaced.

With --check the exit status is 0 when up to date, 10 when an update is available and 1 on an \
error.

Only an install from a CLI archive can update itself: update a deb or rpm with the package \
manager, and a desktop install from the app.";

#[derive(Debug, Args)]
#[command(after_help = HELP)]
pub(crate) struct UpdateArgs {
    /// Only print the installed and latest versions; change nothing.
    #[arg(long)]
    pub(crate) check: bool,
    /// Release channel; defaults to the `update.channel` setting.
    #[arg(long, value_enum)]
    pub(crate) channel: Option<Channel>,
    /// Go back to the version installed before the last update.
    #[arg(long, conflicts_with_all = ["check", "channel"])]
    pub(crate) rollback: bool,
}

/// The channel to follow: the flag, else the setting when somebody set it, else the installed
/// version's own.
fn choose_channel(
    flag: Option<Channel>,
    setting: Option<UpdateChannel>,
    installed: &Version,
) -> Channel {
    flag.or(setting.map(|channel| match channel {
        UpdateChannel::Stable => Channel::Stable,
        UpdateChannel::Experimental => Channel::Experimental,
    }))
    .unwrap_or_else(|| Channel::of(installed))
}

/// What a check means for an install.
#[derive(Debug, PartialEq, Eq)]
enum Offer {
    UpToDate,
    Install,
    /// The other channel's latest is lower: only an explicit `--channel` takes it.
    NeedsFlag,
}

fn offer(flagged: bool, channel: Channel, installed: &Version, latest: &Version) -> Offer {
    if latest == installed {
        Offer::UpToDate
    } else if latest > installed {
        Offer::Install
    } else if Channel::of(installed) == channel {
        Offer::UpToDate
    } else if flagged {
        Offer::Install
    } else {
        Offer::NeedsFlag
    }
}

/// The version in `--version` output (`imperium 1.2.3 (abc)`) or a build version string.
fn parse_version(text: &str) -> anyhow::Result<Version> {
    text.split_whitespace()
        .find_map(|word| Version::parse(word.trim_start_matches('v')).ok())
        .with_context(|| format!("no version in {text:?}"))
}

fn configured_channel(paths: &Paths) -> anyhow::Result<Option<UpdateChannel>> {
    let config = imperium_config::load(paths, None, std::env::vars())?;
    let set = config
        .explain("update.channel")
        .and_then(|explained| explained.source)
        .is_some_and(|source| !matches!(source, Source::Default));
    if set {
        Ok(Some(config.settings()?.update.channel))
    } else {
        Ok(None)
    }
}

/// The folder the running `imperium` is installed in.
fn install_dir() -> anyhow::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    exe.parent()
        .map(PathBuf::from)
        .context("imperium has no install folder")
}

/// Runs `imperium update`.
pub(crate) fn run(args: UpdateArgs) -> anyhow::Result<()> {
    if crate::rpc::REMOTE
        .get()
        .and_then(Option::as_deref)
        .is_some()
    {
        bail!("`imperium update` updates this computer only: run it on the other computer");
    }
    let paths = Paths::from_env()?;
    let dir = install_dir()?;
    if !args.check {
        // Replacing Imperium's own programs is the user's act, never an agent's.
        crate::local::judge_caller("`imperium update`", "in the desktop app")?;
        install::refuse_managed(&dir)?;
    }
    let installed = parse_version(crate::cli::BUILD_VERSION)?;
    if args.rollback {
        let version = install::rollback(&dir, &mut daemon::Local::new(paths))?;
        println!("Imperium {version} is restored");
        return Ok(());
    }

    let channel = choose_channel(args.channel, configured_channel(&paths)?, &installed);
    let source = feed::GitHub;
    let release = crate::rpc::block_on(feed::latest(&source, channel))?;
    println!("installed: {installed}");
    println!("latest ({}): {}", channel.name(), release.version);
    let offer = offer(
        args.channel.is_some(),
        channel,
        &installed,
        &release.version,
    );
    match offer {
        Offer::UpToDate => {
            println!("Imperium is up to date");
            return Ok(());
        }
        Offer::NeedsFlag => {
            println!(
                "The {name} release is older than this build; pass --channel {name} to take it",
                name = channel.name()
            );
            return Ok(());
        }
        Offer::Install => {}
    }
    if args.check {
        println!("An update is available");
        std::io::Write::flush(&mut std::io::stdout())?;
        std::process::exit(EXIT_AVAILABLE);
    }

    let bytes = crate::rpc::block_on(feed::download(&source, &release, &verify::PUBLIC_KEY))?;
    let stage = install::Stage::create(&dir)?;
    archive::unpack(&bytes, &release.folder(), stage.path())?;
    install::check_versions(stage.path(), &release.version, &install::run_version)?;
    install::apply(
        &dir,
        stage.path(),
        &installed,
        &mut daemon::Local::new(paths),
        false,
    )?;
    println!("Imperium {} is installed", release.version);
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[derive(Debug, Parser)]
    struct Harness {
        #[command(flatten)]
        args: UpdateArgs,
    }

    #[test]
    fn the_channel_is_the_flag_then_the_setting_then_the_installed_one() {
        let experimental = version("1.0.1-experimental");
        assert_eq!(
            choose_channel(
                Some(Channel::Stable),
                Some(UpdateChannel::Experimental),
                &experimental
            ),
            Channel::Stable
        );
        assert_eq!(
            choose_channel(None, Some(UpdateChannel::Experimental), &version("1.0.0")),
            Channel::Experimental
        );
        assert_eq!(
            choose_channel(None, None, &experimental),
            Channel::Experimental
        );
        assert_eq!(
            choose_channel(None, None, &version("1.0.0")),
            Channel::Stable
        );
    }

    #[test]
    fn only_the_two_channels_are_taken() {
        for good in ["stable", "experimental"] {
            assert!(Harness::try_parse_from(["update", "--channel", good]).is_ok());
        }
        assert!(Harness::try_parse_from(["update", "--channel", "main"]).is_err());
        assert!(Harness::try_parse_from(["update", "--rollback", "--check"]).is_err());
    }

    #[test]
    fn a_lower_version_is_installed_only_on_an_asked_for_channel_change() {
        let installed = version("2.0.0");
        let stable = Channel::Stable;
        assert_eq!(
            offer(true, stable, &installed, &version("1.9.0")),
            Offer::UpToDate
        );
        assert_eq!(
            offer(false, stable, &installed, &version("2.0.0")),
            Offer::UpToDate
        );
        assert_eq!(
            offer(false, stable, &installed, &version("2.1.0")),
            Offer::Install
        );
        let other = version("1.9.0-experimental");
        let experimental = Channel::Experimental;
        assert_eq!(
            offer(false, experimental, &installed, &other),
            Offer::NeedsFlag
        );
        assert_eq!(
            offer(true, experimental, &installed, &other),
            Offer::Install
        );
    }

    #[test]
    fn versions_are_read_from_version_output() {
        assert_eq!(
            parse_version("imperium 0.2.281-experimental (223a0d02)\n").unwrap(),
            version("0.2.281-experimental")
        );
        assert!(parse_version("imperium").is_err());
    }

    #[test]
    fn help_describes_channels_handoff_and_rollback() {
        use clap::CommandFactory;
        let help = Harness::command().render_long_help().to_string();
        for word in ["experimental", "handoff", "--rollback", "10 when"] {
            assert!(help.contains(word), "{word}");
        }
    }
}
