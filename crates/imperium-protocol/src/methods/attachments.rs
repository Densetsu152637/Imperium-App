use super::*;

method!(
    /// `session.attach`: stages a file for the next message. Give `path` (a file on the daemon's
    /// machine) or `data` (the file's bytes, base64). A file inside the session's folders or path
    /// grants is referenced where it is; anything else is copied into the session's attachments
    /// folder under the data directory, which the session's agents may read. Files over
    /// `sessions.attachment_max_mib` are refused.
    pub SessionAttach("session.attach"): SessionAttachParams => SessionAttachResult
);

wire!(
    pub struct SessionAttachParams {
        pub session_id: String,
        /// The file name to show; for `path`, its last component when empty.
        #[serde(default)]
        pub name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub path: Option<String>,
        /// The file's bytes, base64 (standard alphabet, padded).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub data: Option<String>,
        /// The file is an `@` mention: stage it only where the session may read it (inside its
        /// folders or path grants, in a remote runtime too) and no rule asks about or denies
        /// reading it. A file elsewhere is refused instead of copied into the attachments folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub mention: Option<bool>,
    }
);

wire!(
    pub struct SessionAttachResult {
        pub attachment: crate::session::Attachment,
        /// Whether the session's model can view images now; without vision an image is sent as a
        /// path reference.
        pub vision: bool,
        /// For an image of at most 4 MiB given by `path`: its bytes as a `data:` URL, so the client
        /// can draw a thumbnail.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub image_data: Option<String>,
        /// Set when the session's model cannot see this image (or PDF) but another model will
        /// describe it for the model at send time, so the client can say so instead of "path only".
        /// Absent from daemons that do not tell.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub describe: Option<bool>,
    }
);

method!(
    /// `session.files`: the picker behind `@` mentions. Searches the session's folders and the
    /// project worktrees open beside them for files and directories whose path fuzzily matches
    /// `query` (everything, shallowest first, when it is empty), best first. The listing honours
    /// `.gitignore` and leaves out what a permission rule asks about or denies, so a client never
    /// names a path the file tools would refuse; in a remote runtime it is made there. Give a
    /// chosen file's `path` to `session.attach` with `mention: true`.
    pub SessionFiles("session.files"): SessionFilesParams => SessionFilesResult
);

wire!(
    pub struct SessionFilesParams {
        pub session_id: String,
        #[serde(default)]
        pub query: String,
        /// The most matches to return; 50 when absent, at most 200.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub limit: Option<u32>,
    }
);

wire!(
    pub struct SessionFilesResult {
        pub files: Vec<SessionFile>,
        /// More entries matched than were returned, or the search stopped early on a huge tree.
        pub truncated: bool,
    }
);

wire!(
    /// A file or directory of a session's folders.
    pub struct SessionFile {
        /// The absolute path, as `session.attach` takes it.
        pub path: String,
        /// The session folder it is in.
        pub folder: String,
        /// The path inside that folder, with `/` separators.
        pub relative: String,
        /// A directory: mentioned as a path, never attached.
        pub directory: bool,
    }
);

method!(
    /// `session.init`: the daemon's `/init`. Sends the built-in prompt that asks the agent to
    /// analyse the project and write (or, when it exists, propose updates to) the project's
    /// instruction file, `AGENTS.md`, as an ordinary user message: the agent explores and writes
    /// with its normal tools, so permissions and approvals apply. `guidance` is the user's own
    /// words to add to the prompt. Like `session.send` the message queues while the agent is busy
    /// and waits on the session's budgets; the result is the same.
    pub SessionInit("session.init"): SessionInitParams => SessionSendResult
);

wire!(
    pub struct SessionInitParams {
        pub session_id: String,
        /// What the user wants emphasised, such as `focus on the build and test commands`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub guidance: Option<String>,
        /// Go ahead although a budget in the session's scope is used up and says to ask first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub confirm_budget: Option<bool>,
    }
);

method!(
    /// `session.builtin`: runs one of the built-in slash commands. Like `session.init`, which is
    /// the same as `command: "init"`, the daemon sends the command's built-in prompt as an ordinary
    /// user message and the agent works with its normal tools, so permissions and approvals apply
    /// and nothing is edited unless the user approves it. `args` is what followed the command
    /// (guidance for `init`; for the review commands an optional effort level, then an optional
    /// target: a pull request number, a branch or a path, and the pending changes when absent).
    /// Like `session.send` the message queues while the agent is busy and waits on the session's
    /// budgets; the result is the same.
    pub SessionBuiltin("session.builtin"): SessionBuiltinParams => SessionSendResult
);

wire_copy!(
    /// A built-in slash command that `session.builtin` runs.
    #[serde(rename_all = "snake_case")]
    pub enum BuiltinCommand {
        Init,
        CodeReview,
        SecurityReview,
    }
);

wire!(
    pub struct SessionBuiltinParams {
        pub session_id: String,
        pub command: BuiltinCommand,
        /// The text after the command name; empty when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub args: Option<String>,
        /// Go ahead although a budget in the session's scope is used up and says to ask first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub confirm_budget: Option<bool>,
    }
);

method!(
    /// `session.skills`: the skills the user may invoke in a session by typing `/<skill>` (or
    /// `/<plugin>:<skill>`), for a composer's completion. A message that starts with one is sent with
    /// `session.send` as written: the daemon replaces it with the skill's instructions, its
    /// arguments filled in, and the skill's `allowed-tools` limit the turn. Skills hidden from slash
    /// commands (`user-invocable: false`), and those whose bare name a built-in command takes, are
    /// left out. Empty while the session is starting. Added in 0.87.
    ///
    /// Since 0.88 the list also holds the prompts of the session's connected MCP servers, each named
    /// `mcp__<server>__<prompt>` with `kind` `mcp_prompt` and its declared arguments as the hint
    /// (`<required> [optional]`). A message that starts with one is sent as written too, and when
    /// the user typed it (`typed`, as for a skill) the daemon asks the server for the prompt
    /// (`prompts/get`), filling its arguments from the words that follow in order; what the server
    /// returns is the user's turn, framed as untrusted server content. A message not marked `typed`
    /// reaches the model as written and the server is not asked. A built-in command and a skill the
    /// user may invoke keep their names over a prompt of the same one, so that prompt is left out.
    pub SessionSkills("session.skills"): SessionSkillsParams => SessionSkillsResult
);

wire!(
    pub struct SessionSkillsParams {
        pub session_id: String,
    }
);

wire!(
    pub struct SessionSkillsResult {
        pub skills: Vec<SessionSkill>,
    }
);

wire!(
    /// A skill the user may invoke as a slash command.
    pub struct SessionSkill {
        /// What follows the `/`: `<plugin>:<skill>` for a plugin's skill, else the skill's name.
        pub name: String,
        pub description: String,
        /// What may follow the name (front matter `argument-hint`), such as `[environment]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub argument_hint: Option<String>,
        /// Where it came from: `user`, `project`, `plugin:<name>`, ... or `mcp:<server>` for an MCP
        /// prompt.
        pub origin: String,
        /// What it is; absent (an older daemon, or a skill) means a skill. Added in 0.88.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kind: Option<SessionSkillKind>,
    }
);

wire_copy!(
    /// What a `session.skills` entry is.
    #[serde(rename_all = "snake_case")]
    pub enum SessionSkillKind {
        /// A skill.
        Skill,
        /// A prompt of a connected MCP server.
        McpPrompt,
    }
);

method!(
    /// `voice.transcribe`: turns recorded speech into text through `[media.transcription]` (an
    /// OpenAI-compatible `/audio/transcriptions` endpoint). The text is returned, not sent.
    pub VoiceTranscribe("voice.transcribe"): VoiceTranscribeParams => VoiceTranscribeResult
);

wire!(
    pub struct VoiceTranscribeParams {
        /// The recording, base64.
        pub audio: String,
        /// Its media type, such as `audio/webm` or `audio/wav`.
        pub mime: String,
        /// A provisional pass while recording: the sequence number, echoed in the result. Served
        /// locally only; absent is the final pass.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub partial: Option<u32>,
    }
);

wire!(
    pub struct VoiceTranscribeResult {
        pub text: String,
        /// The request's `partial`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub partial: Option<u32>,
    }
);

wire!(
    pub struct SessionSendResult {
        /// The message's id; when it waits, `message_queued` carries the same id.
        pub id: String,
    }
);

wire!(
    pub struct SessionQueueParams {
        pub session_id: String,
        /// `list`, `edit` (with `id` and `text`), `remove` (with `id`), or `steer` (with `id`).
        /// `steer` turns a queued message into steering for the running turn, in place: it leaves
        /// the queue when the agent reads it at its next safe point (or runs as the next turn,
        /// ahead of the other queued messages, when the turn ended first). Editing or removing a
        /// message that was already delivered fails, and editing one that is steering fails.
        #[ts(type = "\"list\" | \"edit\" | \"remove\" | \"steer\"")]
        pub action: String,
        /// A running subagent's task id; the root agent when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub text: Option<String>,
    }
);

wire!(
    /// The agent's queue after the action, in delivery order.
    pub struct SessionQueueResult {
        pub messages: Vec<crate::session::QueuedMessage>,
    }
);

wire!(
    pub struct SessionRespondParams {
        pub session_id: String,
        #[ts(type = "number")]
        pub request_id: u64,
        pub decision: PermissionDecision,
        /// The answer to a request that carries `site`; absent answers this call only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub site_choice: Option<crate::session::BrowserSiteChoice>,
        /// The session's caller key (`SessionCreateResult.caller_key`): with it, the creator of the
        /// session may allow its requests from any connection, loopback TCP included, as long as
        /// the calling process is not one an agent ran and the request is not one only the user may
        /// answer. Without it, allowing is the user's own call as before. Added in 0.109.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub caller_key: Option<String>,
    }
);

wire!(
    pub struct SessionAnswerParams {
        pub session_id: String,
        #[ts(type = "number")]
        pub request_id: u64,
        pub answers: Vec<String>,
    }
);

wire_default!(
    /// An empty acknowledgement.
    pub struct Accepted {}
);

/// The first protocol whose daemon takes a file's bytes from a window connected to a server
/// (`session.attach` `data`); against an older one the client keeps refusing.
pub const SERVER_ATTACH_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 131,
};
