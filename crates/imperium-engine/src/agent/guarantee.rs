//! The context guarantee in the native loop: before a model call the conversation is made to
//! fit the model's window with room for the reply, by the steps that need no model
//! ([`compact::ladder`]). A turn ends for the window only when what cannot give way does not fit,
//! and then nothing is sent.

use std::collections::BTreeSet;

use super::compaction::reported_after_trim;
use super::*;
use crate::compact::{kept, ladder};

impl Agent {
    /// What a request of this agent may take of its model's window; `None` while the window
    /// is unknown (there is nothing to guard against then).
    pub(super) fn context_room(&self) -> Option<ladder::Room> {
        let window = self.known_window(&self.model)?;
        let headroom = self.reply_headroom();
        let trigger = self
            .shared
            .auto_compact_at
            .filter(|at| *at > 0.0)
            .map(|at| compact::trigger_tokens(window, at, headroom));
        Some(ladder::room(window, headroom, trigger))
    }

    /// Makes the next request fit, without a model call: when the conversation is over what a
    /// request may take ([`ladder::Room::limit`]), tool results give way round by round, then
    /// the oldest messages are dropped for one record, then the newest round's results are cut
    /// to their first lines. Trimming and dropping aim at [`ladder::Room::target`], so the next
    /// call does not start them again. `Err` when what cannot give way is still too large: the
    /// request must not be sent. A single-call task has nothing that can give way and is sized
    /// by its caller, so only the window itself bounds it.
    pub(super) fn fit_without_model(
        &mut self,
        tools: &[(Category, String)],
    ) -> Result<(), ladder::Blocked> {
        let Some(room) = self.context_room() else {
            return Ok(());
        };
        let limit = if self.single_call {
            room.window
        } else {
            room.limit
        };
        let mut tokens = self.context_tokens(tools);
        if tokens <= limit {
            return Ok(());
        }
        if self.trim_to(tokens, room.target) > 0 {
            tokens = self.context_tokens(tools);
        }
        if tokens <= room.target {
            return Ok(());
        }
        let mut blocked = None;
        match self.drop_oldest(tools, room, tokens) {
            Ok(true) => tokens = self.context_tokens(tools),
            Ok(false) => {}
            Err(reason) => blocked = Some(reason),
        }
        if tokens <= limit {
            return Ok(());
        }
        for head_chars in [ladder::NEWEST_HEAD_CHARS, ladder::MIN_HEAD_CHARS] {
            if self.cut_newest(tokens - limit, head_chars) {
                tokens = self.context_tokens(tools);
            }
            if tokens <= limit {
                return Ok(());
            }
        }
        Err(blocked.unwrap_or(ladder::Blocked::Fixed {
            tokens,
            window: room.window,
            limit,
        }))
    }

    /// Whether a new message `text` can be taken at all: the system prompt, the tools and the
    /// message alone must fit a request, since nothing of them can give way. Asked before the
    /// message is added, and changes nothing.
    pub(crate) fn could_take(&self, text: &str) -> Result<(), ladder::Blocked> {
        let Some(room) = self.context_room() else {
            return Ok(());
        };
        let limit = if self.single_call {
            room.window
        } else {
            room.limit
        };
        let (_, tools) = self.offered_tools();
        let mut messages: Vec<imperium_api::ChatMessage> = self
            .messages
            .iter()
            .filter(|message| matches!(message, imperium_api::ChatMessage::System { .. }))
            .cloned()
            .collect();
        // Measured as it would join: an input large enough to be stored joins as its handle.
        messages.push(imperium_api::ChatMessage::user(
            self.as_it_joins(text, room.window),
        ));
        let tokens = Request {
            messages: &messages,
            spans: &std::collections::HashMap::new(),
            tools: &tools,
        }
        .estimate();
        if tokens <= limit {
            return Ok(());
        }
        Err(ladder::Blocked::Fixed {
            tokens,
            window: room.window,
            limit,
        })
    }

    /// What of this agent's conversation and model a blocked queue waits to see change: the
    /// model, its window, and the messages other than the system's.
    pub(crate) fn latch_basis(&self) -> (String, Option<u64>, usize) {
        let messages = self
            .messages
            .iter()
            .filter(|message| !matches!(message, imperium_api::ChatMessage::System { .. }))
            .count();
        (
            self.model.spec.clone(),
            self.known_window(&self.model),
            messages,
        )
    }

    /// Ends the turn when the next request cannot be made to fit
    /// ([`Self::fit_without_model`]): the outcome to return, or None to go on. The failure
    /// carries the reason `context_blocked`, and no request was sent.
    pub(super) fn fail_if_blocked(
        &mut self,
        tools: &[(Category, String)],
        total: Usage,
    ) -> Option<TurnOutcome> {
        let message = self.fit_without_model(tools).err()?.to_string();
        self.emit(SessionEvent::TurnFailed {
            message: message.clone(),
            stopped: None,
            reason: Some(imperium_protocol::session::TurnFailReason::ContextBlocked),
        });
        Some(self.outcome(message, false, total))
    }

    /// The last resort that needs no model: the oldest messages are dropped, whole tool rounds
    /// at a time, and one record takes their place. The record says how much was removed and
    /// holds every message the user wrote, word for word, and the files of the work; the
    /// user's pins, loaded skills, instruction files and required references are carried over
    /// as a compaction carries them. The kept tail is the longest that fits the target, and the
    /// newest round is always in it. `Ok(false)` when there is nothing to drop; `Err` when the
    /// user's own messages are more than the record may hold, since they are never dropped.
    fn drop_oldest(
        &mut self,
        tools: &[(Category, String)],
        room: ladder::Room,
        tokens: u64,
    ) -> Result<bool, ladder::Blocked> {
        let newest = ladder::newest_round_start(&self.messages);
        if newest < 2 {
            return Ok(false);
        }
        self.sync_pins();
        let held = self.held_results();
        let measured = estimated_request(&self.messages, &self.spans, tools, room.window);
        let estimated = measured.total().max(1);
        // The sizes here are the heuristic's. Where the provider counted more for the same
        // conversation, the target is lowered by as much.
        let target = if tokens > estimated {
            room.target.saturating_mul(estimated) / tokens
        } else {
            room.target
        };
        let cap = room.limit * ladder::USER_MESSAGES_PERCENT / 100;
        let files = kept::files_block(&self.messages, &self.spans, kept::limits(room.limit).files);
        let after_record = kept::join(&[files.as_str(), self.loaded_tools_block().as_str()]);
        let earlier = kept::earlier_summary(&self.messages, &self.spans).to_string();
        let required = lock(&self.required).clone();
        let plan_tokens = lock(&self.plan)
            .as_ref()
            .and_then(crate::plan::block)
            .map_or(0, |block| estimate_tokens(&block));
        // The most the record and the carried context can take: those of a drop of everything
        // before the newest round.
        let (largest, _) =
            self.drop_block(newest, cap, room.window, &measured, &earlier, &after_record)?;
        let carried = kept::fit_references(&self.carried_context(newest), u64::MAX, &required);
        let base = measured.fixed
            + measured.messages.first().copied().unwrap_or(0)
            + estimate_tokens(&largest)
            + carried.tokens()
            + compact::MESSAGE_FORMATTING
            + plan_tokens;
        let pinned = |index: usize| {
            if held.pinned.contains(&index) {
                measured.messages.get(index).copied().unwrap_or(0)
                    + compact::MESSAGE_FORMATTING
                    + crate::scope_eject::call_tokens(&self.messages, index)
            } else {
                0
            }
        };
        let Some(cut) = ladder::drop_cut(
            &self.messages,
            &measured.messages,
            target.saturating_sub(base),
            &pinned,
        ) else {
            return Ok(false);
        };
        let (block, mut dropped) =
            self.drop_block(cut, cap, room.window, &measured, &earlier, &after_record)?;
        let references = kept::fit_references(&self.carried_context(cut), u64::MAX, &required);
        let keep: BTreeSet<usize> = held
            .pinned
            .iter()
            .copied()
            .filter(|index| *index < cut)
            .collect();
        let compact::Rebuilt {
            mut messages,
            mut spans,
            kept: results,
        } = compact::rebuild_keeping(
            &self.messages,
            &self.spans,
            cut,
            &block,
            &references.text,
            &keep,
        );
        // With results kept after it, the record is a message of its own.
        let merged = results.added == 0 && compact::merges(&self.messages, cut);
        if self.can_delegate {
            reattach_state(&mut messages, &mut spans, &self.state);
        }
        crate::plan::reattach(&mut messages, &mut spans, lock(&self.plan).as_ref());
        if self.scopes.enabled() {
            crate::scope_eject::reattach_index(&mut messages, &mut spans, self.scopes.index());
        }
        let after = estimated_request(&messages, &spans, tools, room.window).total();
        if after >= estimated {
            // The record would take as much as what it replaces.
            return Ok(false);
        }
        // What the user is told was removed, as the provider would count it.
        if tokens > estimated {
            dropped.tokens = dropped.tokens.saturating_mul(tokens) / estimated;
        }
        let in_view = self.references_in_view();
        self.messages = messages;
        self.spans = spans;
        // The tags were by message index, which the rebuild moved.
        self.scopes.rebuilt(cut, merged, &results);
        // The provider's count, less the share that was dropped: the next estimate is not
        // left to the heuristic where the provider counted more.
        self.last_reported = (tokens > estimated).then(|| {
            (
                self.messages.len(),
                after.saturating_mul(tokens) / estimated,
            )
        });
        self.last_call = None;
        // The earlier `tool_search` results are gone: parameters are advised again.
        self.forget_schemas();
        self.give_up(&references, &in_view);
        self.checkpoint();
        self.emit(SessionEvent::Notice {
            message: ladder::drop_notice(dropped, self.drop_cause()),
        });
        Ok(true)
    }

    /// The block that stands in for `messages[1..cut]` when they are dropped, and what the
    /// drop removes: the record ([`ladder::drop_record`]), then the user's messages word for
    /// word, then `after_record` (the files of the work and the tools looked up). `Err` when
    /// the user's messages need more than `cap` tokens.
    fn drop_block(
        &self,
        cut: usize,
        cap: u64,
        window: u64,
        measured: &Measured,
        earlier: &str,
        after_record: &str,
    ) -> Result<(String, ladder::Dropped), ladder::Blocked> {
        let task =
            kept::task_block_whole(&self.messages, &self.spans, cut, cap).map_err(|needed| {
                ladder::Blocked::UserMessages {
                    needed,
                    cap,
                    window,
                }
            })?;
        // An earlier summary's message is replaced, not dropped.
        let first = 1 + usize::from(!earlier.is_empty());
        let dropped = ladder::Dropped {
            messages: cut.saturating_sub(first) as u64,
            rounds: ladder::rounds_in(&self.messages[1..cut]),
            tokens: measured.messages.iter().take(cut).skip(first).sum(),
        };
        let (record, _) = ladder::drop_record(dropped, earlier);
        let block = compact::summary_block(&record, &kept::join(&[task.as_str(), after_record]));
        Ok((block, dropped))
    }

    /// Why older messages had to be dropped, for the chat entry of a drop.
    fn drop_cause(&self) -> &'static str {
        if self.shared.auto_compact_at.filter(|at| *at > 0.0).is_none() {
            "summaries are off (context.auto_compact_at) and giving up old tool results did not \
             make the conversation fit the context window"
        } else if self.summary_failures > 0 {
            "no summary could be written and giving up old tool results did not make the \
             conversation fit the context window"
        } else {
            "a summary could not make the conversation fit the context window, nor could giving \
             up old tool results"
        }
    }

    /// Before the turn is blocked: results of the newest round are cut to about `head_chars`
    /// characters each, the largest first, until about `need` tokens are freed. A cut result
    /// keeps its first and last lines and the path of a copy saved in the session's results
    /// folder; a reference is named so that it can be loaded again. The user's pins, loaded
    /// skills and required references stay whole. Returns whether anything was cut.
    fn cut_newest(&mut self, need: u64, head_chars: usize) -> bool {
        let from = ladder::newest_round_start(&self.messages);
        let held = self.held_results();
        let required = lock(&self.required).clone();
        let picked = ladder::newest_results(
            &self.messages,
            from,
            need,
            head_chars,
            &|index| held.pinned.contains(&index),
            &required,
        );
        let in_view = self.references_in_view();
        let mut freed = 0u64;
        let mut count = 0usize;
        for cut in &picked {
            let Some(ChatMessage::Tool { content, .. }) = self.messages.get(cut.index) else {
                continue;
            };
            // What is saved is read again by lines, which say nothing of where they come from.
            let left = crate::hosted::settled(&cut.tool, "", content);
            let content: &str = &left;
            // A saved result's notice names its file already, and a reference is loaded again
            // by name: neither needs a copy.
            let saved = if cut.tool == compact::CONTEXT_LOAD || spill::is_notice(content) {
                None
            } else if let Some(copy) = self.copy_read_by(cut.index) {
                // A range of a saved copy: saving it again would only hand out another file.
                Some(copy)
            } else {
                self.save_cut_result(&cut.tool, content)
            };
            let short = ladder::head_notice(&cut.tool, content, saved.as_deref(), head_chars);
            let gain = estimate_tokens(content).saturating_sub(estimate_tokens(&short));
            if gain == 0 {
                continue;
            }
            if let Some(ChatMessage::Tool { content, .. }) = self.messages.get_mut(cut.index) {
                *content = short;
                freed += gain;
                count += 1;
            }
        }
        if count == 0 {
            return false;
        }
        self.last_reported = reported_after_trim(self.last_reported, freed);
        self.last_call = None;
        self.references_left(&in_view);
        self.checkpoint();
        self.emit(SessionEvent::Notice {
            message: format!(
                "cut {count} of the newest tool results to their first lines (about {freed} \
                 tokens) so the conversation fits the context window; where a result names a \
                 file, the whole result is saved there"
            ),
        });
        true
    }

    /// The saved copy that the call answered by the result at `index` read from, if it was one.
    fn copy_read_by(&self, index: usize) -> Option<PathBuf> {
        let dir = self.shared.spill_dir.as_ref()?;
        let Some(ChatMessage::Tool { tool_call_id, .. }) = self.messages.get(index) else {
            return None;
        };
        let call = self.messages[..index]
            .iter()
            .rev()
            .find_map(|message| match message {
                ChatMessage::Assistant { tool_calls, .. } => {
                    tool_calls.iter().find(|call| call.id == *tool_call_id)
                }
                _ => None,
            })?;
        saved_copy_read(call, dir)
    }

    /// Saves the whole of a result that is about to be cut, in the session's results folder.
    /// `None` when the session has none or the result cannot be saved; the cut result then
    /// says that the rest is gone.
    fn save_cut_result(&self, tool: &str, content: &str) -> Option<PathBuf> {
        let dir = self.shared.spill_dir.as_ref()?;
        match spill::save(dir, tool, content) {
            Ok(path) => Some(path),
            Err(error) => {
                tracing::warn!(%error, tool = %tool, "could not save a cut tool result");
                None
            }
        }
    }

    /// Takes the references that left the conversation since `before` (what it held then) off
    /// what counts as loaded, so the workflow gate asks again for a required one.
    pub(super) fn references_left(&self, before: &[String]) {
        let now = self.references_in_view();
        let gone: Vec<String> = before
            .iter()
            .filter(|name| !now.contains(name))
            .cloned()
            .collect();
        if !gone.is_empty() {
            self.demand_again(&gone);
        }
    }
}

/// The file under `dir` that a `read_file` call names.
fn saved_copy_read(call: &ToolCall, dir: &Path) -> Option<PathBuf> {
    let call = effective_call(call);
    if call.function.name != "read_file" {
        return None;
    }
    let arguments: serde_json::Value = serde_json::from_str(&call.function.arguments).ok()?;
    let path = PathBuf::from(arguments["path"].as_str()?);
    let climbs = path
        .components()
        .any(|part| part == std::path::Component::ParentDir);
    (!climbs && path.starts_with(dir)).then_some(path)
}

/// `messages` with `tools` as the heuristic counts them, message by message, without asking a
/// server: the steps that need no model must not wait for one.
fn estimated_request(
    messages: &[ChatMessage],
    spans: &HashMap<usize, Spans>,
    tools: &[(Category, String)],
    window: u64,
) -> Measured {
    let request = Request {
        messages,
        spans,
        tools,
    };
    TokenCounter::estimate(&request, Some(window))
}

#[cfg(test)]
mod saved_copy_tests {
    use super::*;

    #[test]
    fn only_a_read_of_a_file_in_the_results_folder_names_a_saved_copy() {
        let dir = Path::new("/session/results");
        let call = |name: &str, path: &str| ToolCall {
            id: "1".into(),
            kind: "function".into(),
            function: imperium_api::FunctionCall {
                name: name.into(),
                arguments: serde_json::json!({ "path": path }).to_string(),
            },
        };
        let saved = "/session/results/a.txt";
        assert_eq!(
            saved_copy_read(&call("read_file", saved), dir),
            Some(PathBuf::from(saved))
        );
        assert_eq!(saved_copy_read(&call("grep", saved), dir), None);
        assert_eq!(saved_copy_read(&call("read_file", "src/a.rs"), dir), None);
        let climbing = "/session/results/../a.rs";
        assert_eq!(saved_copy_read(&call("read_file", climbing), dir), None);
    }
}
