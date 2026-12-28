use std::time::Duration;

use imperium_api::ToolSpec;
use serde::Deserialize;
use serde_json::json;

use crate::exec::DEFAULT_TIMEOUT_S;
use crate::search::{GrepQuery, Scope};
use crate::{Workspace, control_text, exec, files, move_file, search};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    #[error("unknown tool {0:?}")]
    UnknownTool(String),
    #[error("invalid arguments: {0}")]
    Invalid(String),
    /// A command or path with a control character in it (starts with [`NOTHING_RAN`]).
    #[error("refused, nothing ran: {0}")]
    ControlText(String),
    #[error(
        "{0} is outside the workspace; use a path inside it (a relative path works, and `.` is the workspace root)"
    )]
    OutsideWorkspace(String),
    #[error("{0} is read-only: a read-only grant or mount allows reading it, not writing")]
    ReadOnly(String),
    #[error("{0}")]
    Io(String),
    #[error("timed out after {0} s")]
    Timeout(u64),
}

/// How [`ToolError::ControlText`] starts.
pub const NOTHING_RAN: &str = "refused, nothing ran:";

/// What a tool does to the machine, which decides whether it needs the user's approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    Execute,
}

/// A parsed, validated tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    Diagnostics {
        query: crate::diagnostics::Query,
    },
    ReadFile {
        path: String,
        offset: Option<usize>,
        limit: Option<usize>,
    },
    WriteFile {
        path: String,
        content: String,
    },
    EditFile {
        path: String,
        old_string: String,
        new_string: String,
        /// Replace every occurrence of `old_string`, not only a unique one.
        replace_all: bool,
    },
    /// Moves or renames a file or folder.
    MoveFile {
        source: String,
        destination: String,
        /// Replace a file already at `destination`.
        overwrite: bool,
    },
    /// Moves or copies whole lines, named by their first and last, next to an anchor line.
    MoveText {
        source: String,
        first_line: String,
        last_line: String,
        target: String,
        anchor_line: String,
        /// After the anchor line, not before it.
        after: bool,
        /// Leave the source as it is.
        copy: bool,
    },
    ListDir {
        path: String,
        offset: Option<usize>,
    },
    Glob {
        pattern: String,
        scope: Scope,
    },
    Grep {
        query: GrepQuery,
        scope: Scope,
    },
    RunCommand {
        command: String,
        timeout_s: u64,
        /// Start it and return its id at once (see `command_output`, `command_stop`).
        background: bool,
    },
    /// New output of a background command.
    CommandOutput {
        id: String,
        since: Option<u64>,
    },
    /// Stops a background command.
    CommandStop {
        id: String,
    },
}

#[derive(Deserialize)]
struct MoveArgs {
    source: String,
    destination: String,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize)]
struct MoveTextArgs {
    source: String,
    first_line: String,
    last_line: String,
    target: String,
    anchor_line: String,
    position: Position,
    #[serde(default)]
    copy: bool,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Position {
    Before,
    After,
}

#[derive(Deserialize)]
struct SearchArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    glob: Option<String>,
    #[serde(default)]
    case_insensitive: bool,
    #[serde(default)]
    context: Option<usize>,
    #[serde(default)]
    max_results: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    include_ignored: bool,
}

impl SearchArgs {
    fn scope(&self) -> Scope {
        Scope {
            path: self
                .path
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .unwrap_or(".")
                .to_string(),
            include_ignored: self.include_ignored,
            offset: self.offset.unwrap_or(0),
            max_results: self
                .max_results
                .unwrap_or(search::DEFAULT_RESULTS)
                .clamp(1, search::MAX_RESULTS),
        }
    }
}

#[derive(Deserialize)]
struct ProcessArgs {
    id: String,
    #[serde(default)]
    since: Option<u64>,
}

#[derive(Deserialize)]
struct PathArgs {
    /// Models name the path argument in several ways whatever the schema says.
    #[serde(
        alias = "file_path",
        alias = "filepath",
        alias = "file_name",
        alias = "filename",
        alias = "file"
    )]
    path: String,
    #[serde(default, deserialize_with = "lenient_count")]
    offset: Option<usize>,
    #[serde(default, deserialize_with = "lenient_count")]
    limit: Option<usize>,
}

/// A line count or position as models write it: an integer, a whole number written as a float
/// (`10.0`), or a number in quotes (`"10"`); `null`, an empty string, or a negative number
/// means it was not given.
fn lenient_count<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<usize>, D::Error> {
    use serde::de::Error;
    let value = serde_json::Value::deserialize(deserializer)?;
    let number = match &value {
        serde_json::Value::Null => return Ok(None),
        serde_json::Value::Number(number) => number.clone(),
        serde_json::Value::String(text) if text.trim().is_empty() => return Ok(None),
        serde_json::Value::String(text) => text
            .trim()
            .parse::<serde_json::Number>()
            .map_err(|_| D::Error::custom(format!("expected a number, got {text:?}")))?,
        other => return Err(D::Error::custom(format!("expected a number, got {other}"))),
    };
    let count = match number.as_u64() {
        Some(count) => usize::try_from(count).unwrap_or(usize::MAX),
        None => match number.as_f64() {
            Some(float) if float >= 0.0 && float.is_finite() => float as usize,
            _ => return Ok(None),
        },
    };
    // Zero is how a model says "no limit" (and "from the start" for an offset).
    Ok((count > 0).then_some(count))
}

/// A flag as models write it: a boolean, or the word in quotes (`"true"`, `"false"`); `null`
/// and an empty string are false.
fn lenient_flag<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    use serde::de::Error;
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Null => Ok(false),
        serde_json::Value::Bool(flag) => Ok(flag),
        serde_json::Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "" | "false" => Ok(false),
            "true" => Ok(true),
            _ => Err(D::Error::custom(format!(
                "expected true or false, got {text:?}"
            ))),
        },
        other => Err(D::Error::custom(format!(
            "expected true or false, got {other}"
        ))),
    }
}

#[derive(Deserialize)]
struct WriteArgs {
    path: String,
    content: String,
}

#[derive(Deserialize)]
struct EditArgs {
    path: String,
    old_string: String,
    new_string: String,
    #[serde(default, deserialize_with = "lenient_flag")]
    replace_all: bool,
}

#[derive(Deserialize)]
struct CommandArgs {
    command: String,
    #[serde(default)]
    timeout_s: Option<u64>,
    #[serde(default)]
    background: bool,
}

fn parse<T: for<'de> Deserialize<'de>>(arguments: &str) -> Result<T, ToolError> {
    let arguments = if arguments.trim().is_empty() {
        "{}"
    } else {
        arguments
    };
    serde_json::from_str(arguments).or_else(|error| {
        read_literal_backslashes(arguments)
            .and_then(|value| serde_json::from_value(value).ok())
            .ok_or_else(|| {
                let advice = if arguments.contains('\\') {
                    " (in JSON a backslash is written twice)"
                } else {
                    ""
                };
                ToolError::Invalid(format!("{error}{advice}"))
            })
    })
}

/// Arguments that are no JSON because of a backslash that starts no escape, read with each such
/// backslash as itself: models often leave a Windows path's backslashes single
/// (`"D:\Git Repositories"`). `None` when they still are no JSON, or when a string then holds a
/// control character: in `D:\Git\new` the `\n` may be a path's too, and nobody can tell.
pub fn read_literal_backslashes(arguments: &str) -> Option<serde_json::Value> {
    let value = serde_json::from_str(&escape_backslashes(arguments)).ok()?;
    (!control_text::holds_control(&value)).then_some(value)
}

/// Arguments that name only a path.
fn parse_path_args(arguments: &str) -> Result<PathArgs, ToolError> {
    parse(arguments).map_err(|error| match error {
        ToolError::Invalid(message) if message.starts_with("duplicate field `path`") => {
            ToolError::Invalid(
                "the path is given twice (`path` and one of its other spellings such as \
                 `file_path`); give it once, as `path`"
                    .into(),
            )
        }
        other => other,
    })
}

/// `text` with each backslash that starts no JSON escape doubled, so it reads as a literal
/// backslash.
fn escape_backslashes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if c != '\\' {
            out.push(c);
            index += 1;
            continue;
        }
        let next = chars.get(index + 1).copied();
        let unicode = next == Some('u')
            && chars
                .get(index + 2..index + 6)
                .is_some_and(|hex| hex.iter().all(char::is_ascii_hexdigit));
        let kept = unicode || matches!(next, Some('\\' | '"' | '/' | 'b' | 'f' | 'n' | 'r' | 't'));
        if kept {
            out.push('\\');
            out.extend(next);
            index += 2;
        } else {
            out.push_str("\\\\");
            index += 1;
        }
    }
    out
}

impl Invocation {
    /// Parses a model's tool call (name and JSON arguments). A path that holds a control
    /// character is refused; a command is judged by the shell that would run it
    /// ([`Workspace::check_command_text`]).
    pub fn parse(name: &str, arguments: &str) -> Result<Self, ToolError> {
        let invocation = Self::read(name, arguments)?;
        if let Some(path) = invocation.path() {
            control_text::check_path(path)?;
        }
        if let Invocation::MoveFile { source, .. } | Invocation::MoveText { source, .. } =
            &invocation
        {
            control_text::check_path(source)?;
        }
        Ok(invocation)
    }

    fn read(name: &str, arguments: &str) -> Result<Self, ToolError> {
        Ok(match name {
            "read_file" => {
                let args = parse_path_args(arguments)?;
                Invocation::ReadFile {
                    path: args.path,
                    offset: args.offset,
                    limit: args.limit,
                }
            }
            "write_file" => {
                let args: WriteArgs = parse(arguments)?;
                Invocation::WriteFile {
                    path: args.path,
                    content: args.content,
                }
            }
            "edit_file" => {
                let args: EditArgs = parse(arguments)?;
                Invocation::EditFile {
                    path: args.path,
                    old_string: args.old_string,
                    new_string: args.new_string,
                    replace_all: args.replace_all,
                }
            }
            "move_file" => {
                let args: MoveArgs = parse(arguments)?;
                Invocation::MoveFile {
                    source: args.source,
                    destination: args.destination,
                    overwrite: args.overwrite,
                }
            }
            "move_text" => {
                let args: MoveTextArgs = parse(arguments)?;
                Invocation::MoveText {
                    source: args.source,
                    first_line: args.first_line,
                    last_line: args.last_line,
                    target: args.target,
                    anchor_line: args.anchor_line,
                    after: args.position == Position::After,
                    copy: args.copy,
                }
            }
            "list_dir" => {
                let args = parse_path_args(arguments)?;
                Invocation::ListDir {
                    path: args.path,
                    offset: args.offset,
                }
            }
            "glob" => {
                let args: SearchArgs = parse(arguments)?;
                Invocation::Glob {
                    scope: args.scope(),
                    pattern: args.pattern,
                }
            }
            "diagnostics" => {
                #[derive(serde::Deserialize)]
                struct DiagnosticsArgs {
                    #[serde(default)]
                    path: Option<String>,
                    #[serde(default)]
                    disk_only: Option<bool>,
                    #[serde(default)]
                    limit: Option<usize>,
                }
                let args: DiagnosticsArgs = parse(arguments)?;
                Invocation::Diagnostics {
                    query: crate::diagnostics::Query {
                        path: args.path.filter(|path| !path.trim().is_empty()),
                        disk_only: args.disk_only.unwrap_or(false),
                        limit: args.limit,
                    },
                }
            }
            "grep" => {
                let args: SearchArgs = parse(arguments)?;
                Invocation::Grep {
                    scope: args.scope(),
                    query: GrepQuery {
                        pattern: args.pattern,
                        glob: args.glob.filter(|glob| !glob.trim().is_empty()),
                        case_insensitive: args.case_insensitive,
                        context: args.context.unwrap_or(0).min(search::MAX_CONTEXT),
                    },
                }
            }
            "run_command" => {
                let args: CommandArgs = parse(arguments)?;
                Invocation::RunCommand {
                    command: args.command,
                    timeout_s: args.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S).clamp(1, 3600),
                    background: args.background,
                }
            }
            "command_output" => {
                let args: ProcessArgs = parse(arguments)?;
                Invocation::CommandOutput {
                    id: args.id,
                    since: args.since,
                }
            }
            "command_stop" => {
                let args: ProcessArgs = parse(arguments)?;
                Invocation::CommandStop { id: args.id }
            }
            other => return Err(ToolError::UnknownTool(other.to_string())),
        })
    }

    /// What the call does. Reading a background command's output and stopping it count as
    /// reads: they touch only what the session itself started.
    pub fn access(&self) -> Access {
        match self {
            Invocation::ReadFile { .. }
            | Invocation::ListDir { .. }
            | Invocation::Glob { .. }
            | Invocation::Grep { .. }
            | Invocation::CommandOutput { .. }
            | Invocation::CommandStop { .. }
            | Invocation::Diagnostics { .. } => Access::Read,
            Invocation::WriteFile { .. }
            | Invocation::EditFile { .. }
            | Invocation::MoveFile { .. }
            | Invocation::MoveText { .. } => Access::Write,
            Invocation::RunCommand { .. } => Access::Execute,
        }
    }

    /// What the built-in tool `name` does, from its name alone (`None` for any other tool).
    /// The same answer as [`Invocation::access`] for a call to it.
    pub fn access_of(name: &str) -> Option<Access> {
        match name {
            "read_file" | "list_dir" | "glob" | "grep" | "command_output" | "command_stop"
            | "diagnostics" => Some(Access::Read),
            "write_file" | "edit_file" | "move_file" | "move_text" => Some(Access::Write),
            "run_command" => Some(Access::Execute),
            _ => None,
        }
    }

    /// Whether the call only reads files or searches them, so it may run beside other such
    /// calls in one step. [`Invocation::access`] also counts `command_output` and
    /// `command_stop` as reads, but they depend on, or change, a running process, so they stay
    /// in call order.
    pub fn is_file_read(&self) -> bool {
        matches!(
            self,
            Invocation::ReadFile { .. }
                | Invocation::ListDir { .. }
                | Invocation::Glob { .. }
                | Invocation::Grep { .. }
        )
    }

    /// The call's arguments as JSON with the names the schema gives (`path`, not `file_path`),
    /// for hooks; `None` for a tool whose arguments need no normalising.
    pub fn hook_arguments(&self) -> Option<String> {
        match self {
            Invocation::ReadFile {
                path,
                offset,
                limit,
            } => Some(json!({"path": path, "offset": offset, "limit": limit}).to_string()),
            Invocation::ListDir { path, offset } => {
                Some(json!({"path": path, "offset": offset}).to_string())
            }
            Invocation::MoveFile {
                source,
                destination,
                overwrite,
            } => Some(
                json!({"source": source, "destination": destination, "overwrite": overwrite})
                    .to_string(),
            ),
            _ => None,
        }
    }

    /// The path a file tool names, for rule patterns; `None` for commands and processes. A move
    /// names its destination here; its source is judged beside it.
    pub fn path(&self) -> Option<&str> {
        match self {
            Invocation::ReadFile { path, .. }
            | Invocation::WriteFile { path, .. }
            | Invocation::EditFile { path, .. }
            | Invocation::ListDir { path, .. } => Some(path),
            Invocation::MoveFile { destination, .. } => Some(destination),
            Invocation::MoveText { target, .. } => Some(target),
            Invocation::Glob { scope, .. } | Invocation::Grep { scope, .. } => Some(&scope.path),
            Invocation::Diagnostics { query } => query.path.as_deref(),
            Invocation::RunCommand { .. }
            | Invocation::CommandOutput { .. }
            | Invocation::CommandStop { .. } => None,
        }
    }

    pub fn tool_name(&self) -> &'static str {
        match self {
            Invocation::ReadFile { .. } => "read_file",
            Invocation::WriteFile { .. } => "write_file",
            Invocation::EditFile { .. } => "edit_file",
            Invocation::MoveFile { .. } => "move_file",
            Invocation::MoveText { .. } => "move_text",
            Invocation::ListDir { .. } => "list_dir",
            Invocation::Glob { .. } => "glob",
            Invocation::Grep { .. } => "grep",
            Invocation::Diagnostics { .. } => "diagnostics",
            Invocation::RunCommand { .. } => "run_command",
            Invocation::CommandOutput { .. } => "command_output",
            Invocation::CommandStop { .. } => "command_stop",
        }
    }

    /// One line describing the call, for permission prompts and logs.
    pub fn summary(&self) -> String {
        match self {
            Invocation::Diagnostics { query } => format!(
                "diagnostics of {}",
                query.path.as_deref().unwrap_or("the open files")
            ),
            Invocation::ReadFile { path, .. } => format!("read {path}"),
            Invocation::WriteFile { path, content } => {
                format!("write {path} ({} bytes)", content.len())
            }
            Invocation::EditFile { path, .. } => format!("edit {path}"),
            Invocation::MoveText {
                source,
                target,
                copy,
                ..
            } => {
                let verb = if *copy { "copy" } else { "move" };
                format!("{verb} lines from {source} to {target}")
            }
            Invocation::MoveFile {
                source,
                destination,
                overwrite,
            } => {
                let replacing = if *overwrite { ", replacing it" } else { "" };
                format!("move {source} to {destination}{replacing}")
            }
            Invocation::ListDir { path, .. } => format!("list {path}"),
            Invocation::Glob { pattern, scope } => format!("find {pattern} in {}", scope.path),
            Invocation::Grep { query, scope } => {
                format!("search {} for {}", scope.path, query.pattern)
            }
            Invocation::RunCommand {
                command,
                background: true,
                ..
            } => format!("run `{command}` in the background"),
            Invocation::RunCommand { command, .. } => format!("run `{command}`"),
            Invocation::CommandOutput { id, .. } => format!("read the output of {id}"),
            Invocation::CommandStop { id } => format!("stop {id}"),
        }
    }

    pub async fn execute(&self, workspace: &Workspace) -> Result<String, ToolError> {
        self.execute_in(workspace, None).await
    }

    /// Runs the call for an agent whose model has a context window of `window_tokens`, when
    /// known; a `read_file` with no `limit` sizes its character budget from it.
    pub async fn execute_in(
        &self,
        workspace: &Workspace,
        window_tokens: Option<u64>,
    ) -> Result<String, ToolError> {
        // An agent limited to local files runs no commands, whatever offered or approved the call.
        if imperium_policy::SHELL_TOOLS.contains(&self.tool_name())
            && !workspace.profile().allows_shell()
        {
            return Err(ToolError::Invalid(
                "this agent is limited to local files only: it runs no commands".into(),
            ));
        }
        match self {
            // The engine runs this itself, with the calling agent's read rules; any other
            // caller has none, so no file is shown to it.
            Invocation::Diagnostics { query } => {
                crate::diagnostics::run(workspace, query, &|_| false).await
            }
            Invocation::ReadFile {
                path,
                offset,
                limit,
            } => files::read_file_in(workspace, path, *offset, *limit, window_tokens).await,
            Invocation::WriteFile { path, content } => {
                files::write_file(workspace, path, content).await
            }
            Invocation::EditFile {
                path,
                old_string,
                new_string,
                replace_all,
            } => files::edit_file(workspace, path, old_string, new_string, *replace_all).await,
            // Needs what the caller last saw of the files: `crate::move_text`.
            Invocation::MoveText { .. } => Err(ToolError::Invalid(
                "move_text runs only in a session that has read both files".into(),
            )),
            Invocation::MoveFile {
                source,
                destination,
                overwrite,
            } => move_file::move_file(workspace, source, destination, *overwrite).await,
            Invocation::ListDir { path, offset } => files::list_dir(workspace, path, *offset).await,
            Invocation::Glob { pattern, scope } if workspace.runtime().is_some() => {
                search::glob_remote(workspace, pattern, scope).await
            }
            Invocation::Grep { query, scope } if workspace.runtime().is_some() => {
                search::grep_remote(workspace, query, scope).await
            }
            Invocation::Glob { pattern, scope } => {
                let (workspace, pattern, scope) =
                    (workspace.clone(), pattern.clone(), scope.clone());
                let sink = crate::hits::current();
                blocking(move |cancel| {
                    crate::hits::within(sink, || {
                        search::glob_files(&workspace, &pattern, &scope, cancel)
                    })
                })
                .await
            }
            Invocation::Grep { query, scope } => {
                let (workspace, query, scope) = (workspace.clone(), query.clone(), scope.clone());
                let sink = crate::hits::current();
                blocking(move |cancel| {
                    crate::hits::within(sink, || {
                        search::grep_files(&workspace, &query, &scope, cancel)
                    })
                })
                .await
            }
            Invocation::RunCommand {
                command,
                background: true,
                ..
            } => {
                let id = if workspace.runtime().is_some() {
                    workspace
                        .processes()
                        .start_remote(workspace, command)
                        .await?
                } else {
                    workspace.processes().start(workspace, command)?
                };
                Ok(format!(
                    "started {id} in the background. Read its output with command_output \
                     {{\"id\": \"{id}\"}} and stop it with command_stop; it is stopped with the \
                     session."
                ))
            }
            Invocation::RunCommand {
                command, timeout_s, ..
            } => exec::run_command(workspace, command, Duration::from_secs(*timeout_s)).await,
            Invocation::CommandOutput { id, since } => workspace.processes().output(id, *since),
            Invocation::CommandStop { id } => workspace.processes().stop(id).await,
        }
    }
}

/// Runs a filesystem walk off the async runtime's threads.
async fn blocking(
    work: impl FnOnce(&search::Cancel) -> Result<String, ToolError> + Send + 'static,
) -> Result<String, ToolError> {
    // Dropping this future leaves the thread running: the guard tells the search to end.
    let cancel = search::Cancel::default();
    let _given_up = cancel.on_drop();
    tokio::task::spawn_blocking(move || work(&cancel))
        .await
        .map_err(|error| ToolError::Io(format!("the search failed: {error}")))?
}

/// Definitions of every built-in tool, as offered to the model in a workspace whose commands run
/// in this system's own shell ([`crate::specs_for`] is the list for a given workspace).
pub fn specs() -> Vec<ToolSpec> {
    let path = json!({"type": "string", "description": "Path relative to the project root, or an absolute path inside any of the environment's folders"});
    vec![
        ToolSpec {
            name: "read_file".into(),
            description: "Read a text file (UTF-8, or UTF-16 with a byte order mark). Lines are numbered; returns up to 2000 lines unless limit is set; use offset (1-based line) and limit to read more.".into(),
            parameters: json!({"type": "object", "properties": {
                "path": path, "offset": {"type": "integer"}, "limit": {"type": "integer"}
            }, "required": ["path"]}),
        },
        ToolSpec {
            name: "write_file".into(),
            description: "Create or overwrite a file with the given content.".into(),
            parameters: json!({"type": "object", "properties": {
                "path": path, "content": {"type": "string"}
            }, "required": ["path", "content"]}),
        },
        ToolSpec {
            name: "edit_file".into(),
            description: "Replace exactly one occurrence of old_string with new_string in a file. old_string must match exactly and be unique unless replace_all is true, which replaces every occurrence.".into(),
            parameters: json!({"type": "object", "properties": {
                "path": path, "old_string": {"type": "string"}, "new_string": {"type": "string"},
                "replace_all": {"type": "boolean", "description": "Replace every occurrence of old_string instead of one; default false"}
            }, "required": ["path", "old_string", "new_string"]}),
        },
        ToolSpec {
            name: "move_text".into(),
            description: "Move or copy whole lines of a text file without sending them: name the \
                first and last line of the block and an anchor line, each by its exact full text, \
                which must be unique in its file. Read both files first. Imports, indentation and \
                references are not changed."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "source": {"type": "string"},
                    "first_line": {"type": "string", "description": "Exact text of the block's first line."},
                    "last_line": {"type": "string", "description": "Exact text of the block's last line."},
                    "target": {"type": "string", "description": "May be the source."},
                    "anchor_line": {"type": "string", "description": "Exact text of a line of the target."},
                    "position": {"type": "string", "enum": ["before", "after"]},
                    "copy": {"type": "boolean", "description": "Keep the source lines."},
                },
                "required": ["source", "first_line", "last_line", "target", "anchor_line", "position"],
            }),
        },
        ToolSpec {
            name: "move_file".into(),
            description: "Move or rename a file or folder. Refuses when the destination exists, unless overwrite is true (a file only, never a folder). Missing parent folders are made.".into(),
            parameters: json!({"type": "object", "properties": {
                "source": path, "destination": path,
                "overwrite": {"type": "boolean", "description": "Replace a file at destination; default false"}
            }, "required": ["source", "destination"]}),
        },
        ToolSpec {
            name: "list_dir".into(),
            description: "List a directory's entries (500 per call, page with offset); directories end with /.".into(),
            parameters: json!({"type": "object", "properties": {"path": path, "offset": {"type": "integer"}}, "required": ["path"]}),
        },
        ToolSpec {
            name: "glob".into(),
            description: "Find files by name under a folder (default the project root), sorted by path. A pattern without / matches the file name at any depth (*.rs); one with / matches the path relative to the folder (src/**/*.ts); {a,b} gives alternatives. Skips .git and files .gitignore ignores unless include_ignored. Page with offset.".into(),
            parameters: json!({"type": "object", "properties": {
                "pattern": {"type": "string"},
                "path": {"type": "string", "description": "Folder to search; default the project root"},
                "max_results": {"type": "integer", "description": "Default 100, at most 1000"},
                "offset": {"type": "integer", "description": "Results to skip, for paging"},
                "include_ignored": {"type": "boolean", "description": "Also search files .gitignore ignores"}
            }, "required": ["pattern"]}),
        },
        ToolSpec {
            name: "diagnostics".into(),
            description: "Problems the running language servers and built-in parsers report, for one file or every open file. Reads only; starts no server.".into(),
            parameters: json!({"type": "object", "properties": {
                "path": {"type": "string", "description": "A file; default every file open in a server"},
                "disk_only": {"type": "boolean", "description": "Ignore unsaved editor buffers and check the file on disk"},
                "limit": {"type": "integer", "description": "Most problems, default 100, at most 200"}
            }}),
        },
        ToolSpec {
            name: "grep".into(),
            description: "Search file contents for a regular expression (Rust regex syntax) under a folder or in one file. Prints path:line:text per matching line, context lines as path-line-text. Skips .git, binary files, and files .gitignore ignores unless include_ignored. Page with offset.".into(),
            parameters: json!({"type": "object", "properties": {
                "pattern": {"type": "string", "description": "Regular expression"},
                "path": {"type": "string", "description": "Folder or file to search; default the project root"},
                "glob": {"type": "string", "description": "Only files whose names match, such as *.rs or *.{ts,tsx}"},
                "case_insensitive": {"type": "boolean"},
                "context": {"type": "integer", "description": "Lines shown before and after each match, at most 10"},
                "max_results": {"type": "integer", "description": "Matching lines to show; default 100, at most 1000"},
                "offset": {"type": "integer", "description": "Matching lines to skip, for paging"},
                "include_ignored": {"type": "boolean"}
            }, "required": ["pattern"]}),
        },
        ToolSpec {
            name: "run_command".into(),
            description: crate::CommandShell::HOST.run_command_description(),
            parameters: json!({"type": "object", "properties": {
                "command": {"type": "string"},
                "timeout_s": {"type": "integer", "description": "Default 120; not used in the background"},
                "background": {"type": "boolean", "description": "Start it and return its id without waiting"}
            }, "required": ["command"]}),
        },
        ToolSpec {
            name: "command_output".into(),
            description: "Read a background command's status and the output it wrote since the last read (or from byte since).".into(),
            parameters: json!({"type": "object", "properties": {
                "id": {"type": "string"},
                "since": {"type": "integer", "description": "Byte offset to read from; default where the last read stopped"}
            }, "required": ["id"]}),
        },
        ToolSpec {
            name: "command_stop".into(),
            description: "Stop a background command and every process it started.".into(),
            parameters: json!({"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]}),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_file_parses_and_writes() {
        let call = Invocation::parse("move_file", r#"{"source":"a","destination":"b"}"#).unwrap();
        assert_eq!(
            call,
            Invocation::MoveFile {
                source: "a".into(),
                destination: "b".into(),
                overwrite: false
            }
        );
        assert_eq!(call.access(), Access::Write);
        assert_eq!(Invocation::access_of("move_file"), Some(Access::Write));
        assert_eq!(call.summary(), "move a to b");
    }

    #[test]
    fn a_path_outside_the_workspace_says_what_to_use_instead() {
        let error = ToolError::OutsideWorkspace("/x".into()).to_string();
        assert!(error.starts_with("/x is outside the workspace"), "{error}");
        assert!(error.contains("a relative path works"), "{error}");
    }

    #[test]
    fn every_built_in_tool_has_an_access_by_name() {
        for spec in specs() {
            assert!(Invocation::access_of(&spec.name).is_some(), "{}", spec.name);
        }
        assert_eq!(Invocation::access_of("grep"), Some(Access::Read));
        assert_eq!(Invocation::access_of("edit_file"), Some(Access::Write));
        assert_eq!(Invocation::access_of("something_else"), None);
    }

    #[test]
    fn edit_file_takes_replace_all_as_a_flag_or_the_word_in_quotes() {
        let flag = |value: &str| {
            let arguments = format!(
                r#"{{"path": "a", "old_string": "x", "new_string": "y", "replace_all": {value}}}"#
            );
            match Invocation::parse("edit_file", &arguments) {
                Ok(Invocation::EditFile { replace_all, .. }) => Ok(replace_all),
                Ok(_) => unreachable!(),
                Err(error) => Err(error.to_string()),
            }
        };
        assert_eq!(flag("true"), Ok(true));
        assert_eq!(flag(r#""true""#), Ok(true));
        assert_eq!(flag(r#""False""#), Ok(false));
        assert_eq!(flag("null"), Ok(false));
        assert!(flag(r#""yes""#).is_err());
        assert!(flag("1").is_err());
    }

    #[test]
    fn every_spec_parses_into_an_invocation() {
        let samples = [
            ("read_file", r#"{"path":"a"}"#),
            ("write_file", r#"{"path":"a","content":""}"#),
            (
                "edit_file",
                r#"{"path":"a","old_string":"x","new_string":"y"}"#,
            ),
            (
                "move_text",
                r#"{"source":"a","first_line":"x","last_line":"y","target":"b","anchor_line":"z","position":"after"}"#,
            ),
            ("move_file", r#"{"source":"a","destination":"b"}"#),
            ("list_dir", r#"{"path":"."}"#),
            ("glob", r#"{"pattern":"*.rs"}"#),
            ("diagnostics", r#"{"path":"a","disk_only":true,"limit":1}"#),
            ("grep", r#"{"pattern":"fn main","context":2}"#),
            ("run_command", r#"{"command":"ls"}"#),
            ("command_output", r#"{"id":"p1"}"#),
            ("command_stop", r#"{"id":"p1"}"#),
        ];
        let names: Vec<String> = specs().into_iter().map(|spec| spec.name).collect();
        assert_eq!(names, samples.map(|(name, _)| name.to_string()));
        for (name, arguments) in samples {
            assert_eq!(
                Invocation::parse(name, arguments).unwrap().tool_name(),
                name
            );
        }
    }

    #[test]
    fn bad_calls_are_reported() {
        assert!(matches!(
            Invocation::parse("delete_everything", "{}"),
            Err(ToolError::UnknownTool(_))
        ));
        assert!(matches!(
            Invocation::parse("write_file", r#"{"path":"a"}"#),
            Err(ToolError::Invalid(_))
        ));
        assert_eq!(
            Invocation::parse("run_command", r#"{"command":"x","timeout_s":99999}"#).unwrap(),
            Invocation::RunCommand {
                command: "x".into(),
                timeout_s: 3600,
                background: false
            }
        );
        assert!(matches!(
            Invocation::parse("grep", r#"{"pattern":"x","max_results":99999,"context":50}"#).unwrap(),
            Invocation::Grep { query, scope }
                if query.context == 10 && scope.max_results == 1000 && scope.path == "."
        ));
    }

    fn path_of(name: &str, arguments: &str) -> String {
        match Invocation::parse(name, arguments).unwrap() {
            Invocation::ReadFile { path, .. } | Invocation::ListDir { path, .. } => path,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn read_file_accepts_the_argument_spellings_models_use() {
        let read = |arguments: &str| match Invocation::parse("read_file", arguments).unwrap() {
            Invocation::ReadFile {
                path,
                offset,
                limit,
            } => (path, offset, limit),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            read(r#"{"path":"a.rs","offset":"3","limit":10.0}"#),
            ("a.rs".into(), Some(3), Some(10))
        );
        assert_eq!(
            read(r#"{"file_path":"a.rs","offset":null,"limit":""}"#),
            ("a.rs".into(), None, None)
        );
        assert_eq!(
            read(r#"{"filename":"a.rs","offset":-1}"#),
            ("a.rs".into(), None, None)
        );
        assert!(matches!(
            Invocation::parse("read_file", r#"{"path":"a.rs","limit":"many"}"#),
            Err(ToolError::Invalid(_))
        ));
    }

    #[test]
    fn zero_means_not_given_and_a_doubled_path_is_a_clear_error() {
        assert!(matches!(
            Invocation::parse("read_file", r#"{"path":"a","offset":0,"limit":0}"#).unwrap(),
            Invocation::ReadFile {
                offset: None,
                limit: None,
                ..
            }
        ));
        let Err(ToolError::Invalid(message)) =
            Invocation::parse("read_file", r#"{"path":"a","file_path":"b"}"#)
        else {
            panic!("expected an invalid-arguments error");
        };
        assert!(message.contains("given twice"), "{message}");
        let hooked = Invocation::parse("read_file", r#"{"file_path":"a.rs","limit":"2"}"#)
            .unwrap()
            .hook_arguments()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&hooked).unwrap(),
            json!({"path": "a.rs", "offset": null, "limit": 2})
        );
    }

    #[test]
    fn list_dir_takes_an_optional_offset_and_old_calls_still_parse() {
        assert!(matches!(
            Invocation::parse("list_dir", r#"{"path":"src"}"#).unwrap(),
            Invocation::ListDir { offset: None, .. }
        ));
        assert!(matches!(
            Invocation::parse("list_dir", r#"{"path":"src","offset":"500"}"#).unwrap(),
            Invocation::ListDir {
                offset: Some(500),
                ..
            }
        ));
        let hooked = Invocation::parse("list_dir", r#"{"file_path":"src","offset":5}"#)
            .unwrap()
            .hook_arguments()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&hooked).unwrap(),
            json!({"path": "src", "offset": 5})
        );
    }

    #[test]
    fn the_paging_tools_describe_their_caps_in_the_schema() {
        let specs = specs();
        let text = |name: &str| {
            let spec = specs.iter().find(|spec| spec.name == name).unwrap();
            format!("{} {}", spec.description, spec.parameters)
        };
        assert!(text("read_file").contains("2000 lines"));
        assert!(text("list_dir").contains("500 per call"));
        assert!(text("list_dir").contains("offset"));
        assert!(text("glob").contains("Default 100"));
        assert!(text("grep").contains("default 100"));
    }

    #[test]
    fn unescaped_windows_paths_are_read_as_written() {
        let spaced = r"D:\Git Repositories\Imperium-AI";
        assert_eq!(
            path_of("list_dir", &format!(r#"{{"path": "{spaced}"}}"#)),
            spaced
        );
        // Properly escaped arguments are untouched.
        assert_eq!(
            path_of("read_file", r#"{"path": "D:\\Git Repositories\\a.txt"}"#),
            r"D:\Git Repositories\a.txt"
        );
    }

    #[test]
    fn a_backslash_that_may_be_an_escape_is_refused_not_guessed() {
        for escape in ["n", "t", "r", "b", "f"] {
            // Valid JSON, whose path then holds a control character.
            for name in ["read_file", "list_dir"] {
                let arguments = format!(r#"{{"path": "D:\{escape}ew"}}"#);
                let error = Invocation::parse(name, &arguments).unwrap_err();
                assert!(matches!(error, ToolError::ControlText(_)), "{error}");
            }
            for (name, rest) in [
                ("write_file", r#""content": "x""#),
                ("edit_file", r#""old_string": "a", "new_string": "b""#),
                ("grep", r#""pattern": "x""#),
                ("glob", r#""pattern": "x""#),
            ] {
                let arguments = format!(r#"{{"path": "D:\{escape}ew", {rest}}}"#);
                let error = Invocation::parse(name, &arguments).unwrap_err();
                assert!(
                    matches!(error, ToolError::ControlText(_)),
                    "{name}: {error}"
                );
            }
            // No JSON before the backslashes are read, and unclear after, whatever the string.
            for arguments in [
                format!(r#"{{"path": "D:\Git\{escape}ew"}}"#),
                format!(r#"{{"path": "D:\Git", "content": "one\{escape}wo"}}"#),
            ] {
                assert_eq!(read_literal_backslashes(&arguments), None, "{arguments}");
                let error = Invocation::parse("write_file", &arguments).unwrap_err();
                assert!(error.to_string().contains("written twice"), "{error}");
            }
        }
        // Content of valid arguments may hold any line break.
        assert!(
            Invocation::parse(
                "write_file",
                r#"{"path": "C:\\Temp\\a.txt", "content": "one\n\ttwo"}"#
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn a_command_with_a_split_path_starts_in_no_way() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let command = "echo ran> ran.txt && echo D:\\Git\new";
        let error = exec::run_command(&workspace, command, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(matches!(error, ToolError::ControlText(_)), "{error}");
        let error = workspace
            .processes()
            .start(&workspace, command)
            .unwrap_err();
        assert!(matches!(error, ToolError::ControlText(_)), "{error}");
        assert!(!dir.path().join("ran.txt").exists());
    }

    #[tokio::test]
    async fn a_workspace_limited_to_local_files_runs_no_commands_but_edits_files() {
        let dir = tempfile::tempdir().unwrap();
        let workspace =
            Workspace::new(dir.path())
                .unwrap()
                .with_profile(imperium_policy::AgentProfile::new(
                    imperium_policy::ProfileRules {
                        local_files_only: true,
                        ..Default::default()
                    },
                ));
        for (name, arguments) in [
            ("run_command", r#"{"command":"echo hi"}"#),
            ("run_command", r#"{"command":"echo hi","background":true}"#),
            ("command_output", r#"{"id":"p1"}"#),
            ("command_stop", r#"{"id":"p1"}"#),
        ] {
            let error = Invocation::parse(name, arguments)
                .unwrap()
                .execute(&workspace)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("local files only"),
                "{name}: {error}"
            );
        }
        Invocation::parse("write_file", r#"{"path":"a.txt","content":"x"}"#)
            .unwrap()
            .execute(&workspace)
            .await
            .unwrap();
        assert!(dir.path().join("a.txt").is_file());
    }
}
