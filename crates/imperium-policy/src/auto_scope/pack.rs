//! The workflow pack Imperium ships, when only administrators can write it: the one place outside
//! the working folders the screen lets a call name, and only to read it or to run a listed script
//! (docs/05-tools-and-isolation.md#the-shipped-workflow-pack).
//!
//! Lying in the pack opens nothing by itself. A word is excused from being outside only where the
//! command it stands in is known: a reader's argument, or the script of `node` followed by a
//! subcommand of [`PLAN_READS`]. Every other word of the line, every redirect and every other
//! part is screened as before, and a script that is let through still goes to the classifier.

use std::path::{Component, Path};

use super::{Folders, Scope};
use crate::rules::CommandPart;

/// Programs that only read the files they are given, whatever their flags. `cd` is not one: the
/// words after it would name other files than the screen reads.
const READERS: &[&str] = &[
    "type",
    "cat",
    "more",
    "head",
    "tail",
    "wc",
    "grep",
    "findstr",
    "ls",
    "dir",
    "get-content",
];

/// The pack's plan tool, the one script that may be run from the pack.
const PLAN_TOOL: &str = "scripts/plan.mjs";

/// The plan tool's subcommands that only read the plan. The others edit it, write a page, start
/// `git` or `gh`, or publish; a new one is left out until it is listed here.
const PLAN_READS: &[&str] = &[
    "status",
    "check",
    "show",
    "list",
    "ready",
    "oversplit",
    "revision",
];

/// Whether `path` is a file or folder of the pack: written there in full, without `..`, and once
/// its links are resolved the same file. Returns it relative to the pack.
fn file_of(path: &str, folders: &Folders) -> Option<String> {
    let path = Path::new(path);
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let written = folders.below_pack(path)?;
    let real = folders.below_pack(&path.canonicalize().ok()?)?;
    (written == real).then_some(written)
}

/// Whether a file tool that only reads may name `absolute`.
pub(super) fn readable(absolute: &str, scope: &Scope) -> bool {
    scope.local && file_of(absolute, &scope.folders).is_some()
}

/// Whether the word `at` of `part` (whose words are `values`) may name the pack, on `line`.
pub(super) fn excuses(
    line: &str,
    part: &CommandPart,
    values: &[String],
    at: usize,
    scope: &Scope,
) -> bool {
    if !scope.local || at == 0 || !part.assigned.is_empty() {
        return false;
    }
    let Some(file) = values
        .get(at)
        .and_then(|word| file_of(word, &scope.folders))
    else {
        return false;
    };
    // As written, so that a program of the same name in a folder is not taken for it.
    let program = values[0].to_ascii_lowercase();
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    READERS.contains(&program)
        || (at == 1
            && program == "node"
            && file.eq_ignore_ascii_case(PLAN_TOOL)
            && reads_a_plan(&values[2..])
            && !sets_up_node(line))
}

/// Whether the plan tool's `arguments` only read a plan the screen can place: `@name` is a live
/// plan, which lies wherever its registry says.
fn reads_a_plan(arguments: &[String]) -> bool {
    arguments
        .first()
        .is_some_and(|command| PLAN_READS.contains(&command.as_str()))
        && !arguments
            .iter()
            .any(|word| word.starts_with('@') || word.contains("=@"))
}

/// Whether the line names one of Node's own variables: `NODE_OPTIONS` loads other code into the
/// script.
fn sets_up_node(line: &str) -> bool {
    let bare: String = line
        .chars()
        .filter(|c| !"^\"'\\`".contains(*c))
        .collect::<String>()
        .to_ascii_lowercase();
    bare.contains("node_")
}
