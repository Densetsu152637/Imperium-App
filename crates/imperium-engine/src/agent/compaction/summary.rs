//! What a compaction asks a model for: the summary, and the size of a conversation.

use super::*;

/// The most tokens a local model may write for one summary: the longest summary asked for
/// ([`compact::MAX_SUMMARY_TOKENS`]) and as much again, for a model that thinks although it was
/// asked not to.
pub(crate) const MAX_LOCAL_SUMMARY_REPLY: u32 = 4_096;

/// The longest `harness.summary_timeout_s` may make one summary call wait, in seconds.
const MAX_SUMMARY_SECONDS: u64 = 3_600;

impl Agent {
    /// Summarises the messages before `cut` (after the system prompt) in about `allowance`
    /// tokens. The model that last read the whole conversation writes it (the one switched from,
    /// while a switch's fit is pending); if it cannot be reached, the target model does. Returns the summary and the model's spec.
    /// `bounded`: the call counts toward the summary calls one turn may make
    /// ([`compact::ladder::MAX_SUMMARY_CALLS`]), and is not made once they are used up.
    pub(in crate::agent) async fn summarise(
        &self,
        target: &ResolvedModel,
        cut: usize,
        allowance: u64,
        bounded: bool,
    ) -> Result<(String, String), SwitchError> {
        let words = allowance * 3 / 4;
        // After a switch, the model the conversation was last read by.
        let first = self.previous.as_ref().unwrap_or(&self.model);
        let mut candidates = vec![first];
        if target.spec != first.spec {
            candidates.push(target);
        }
        let mut failures = Vec::new();
        // An empty reply is asked again once.
        let mut retried = false;
        // Once this agent is on a local model its conversation stays on this machine: the hosted
        // model that read it before the switch is not asked.
        let on = |model: &ResolvedModel, wanted| {
            crate::model::is_in(&self.shared.catalog, model, wanted)
        };
        if on(&self.model, imperium_config::Location::Local) {
            candidates.retain(|model| !on(model, imperium_config::Location::Cloud));
        }
        if candidates.is_empty() {
            candidates.push(&self.model);
        }
        for model in candidates {
            // A conversation holding labelled (secret) data is never read by a hosted model,
            // to summarise it included.
            if self.labelled != 0 && !model.local {
                failures.push(format!(
                    "{}: the conversation holds labelled (secret) data, which is never sent to \
                     a hosted model",
                    model.spec
                ));
                continue;
            }
            let calls = self.summary_calls.load(Ordering::SeqCst);
            if bounded && calls >= compact::ladder::MAX_SUMMARY_CALLS {
                failures.push(format!(
                    "{}: not asked, this turn made its {calls} summary calls already",
                    model.spec
                ));
                break;
            }
            match self
                .summarise_in_parts(model, cut, words, bounded, &mut retried)
                .await?
            {
                Ok(summary) => return Ok((summary, model.spec.clone())),
                Err(error) => failures.push(format!("{}: {error}", model.spec)),
            }
        }
        if first.spec != self.model.spec && !first.local && self.model.local {
            failures.push(format!(
                "{} was not asked, as the session is local now; to have it summarise, switch \
                 back to it and compact, then switch again, or start a new session",
                first.spec
            ));
        }
        Err(SwitchError::Summary(failures.join("; ")))
    }

    /// `model`'s summary of the messages before `cut`, asked in as many parts as its window needs
    /// and the calls left allow, each carrying the summary so far.
    async fn summarise_in_parts(
        &self,
        model: &ResolvedModel,
        cut: usize,
        words: u64,
        bounded: bool,
        retried: &mut bool,
    ) -> Result<Result<String, String>, SwitchError> {
        let left = if bounded {
            compact::ladder::MAX_SUMMARY_CALLS
                .saturating_sub(self.summary_calls.load(Ordering::SeqCst))
        } else {
            compact::MAX_UNBOUNDED_PARTS
        };
        let parts = compact::summary_parts(
            &self.messages[1..cut],
            words,
            self.known_window(model),
            left,
        );
        let mut so_far: Option<String> = None;
        for part in parts {
            let request = compact::summary_request_part(&part, words, so_far.as_deref());
            loop {
                if bounded {
                    let calls = self.summary_calls.load(Ordering::SeqCst);
                    if calls >= compact::ladder::MAX_SUMMARY_CALLS {
                        return Ok(Err(format!(
                            "this turn made its {calls} summary calls already"
                        )));
                    }
                    self.summary_calls.fetch_add(1, Ordering::SeqCst);
                }
                match self.complete_summary(model, &request).await? {
                    Ok(summary) => {
                        so_far = Some(summary);
                        break;
                    }
                    Err(error) if error == compact::NO_SUMMARY && !*retried => *retried = true,
                    Err(error) => return Ok(Err(error)),
                }
            }
        }
        Ok(so_far.ok_or_else(|| compact::NO_SUMMARY.to_string()))
    }

    /// One summary call: `request` to `model`, with no tools; a local model writes it without
    /// thinking first and under [`MAX_LOCAL_SUMMARY_REPLY`]. The summary, or why there is none (a
    /// budget stop, an unreachable model, a failed call, an empty reply, or a call that took
    /// longer than `harness.summary_timeout_s` and was ended). The call counts toward budgets like any other. Fails only when the user
    /// stops the session.
    pub(in crate::agent) async fn complete_summary(
        &self,
        model: &ResolvedModel,
        request: &[ChatMessage],
    ) -> Result<Result<String, String>, SwitchError> {
        if compact::summaries_made_to_fail() {
            return Ok(Err("IMPERIUM_TEST_FAIL_SUMMARY is set".to_string()));
        }
        if let Some(message) = self.budget_stop_for(&model.spec).await {
            return Ok(Err(message));
        }
        let holder = self.holder();
        let expected = crate::runtime::whole(crate::runtime::prompt_tokens(request, []));
        let ticket = match self
            .until_stopped(self.client_expecting(model, &holder, expected))
            .await?
        {
            Ok(ticket) => ticket,
            Err(error) => return Ok(Err(error.to_string())),
        };
        let mut ignore = |_: StreamDelta<'_>| {};
        let seam = crate::thinking::side_call(model.local);
        // The summary's length is asked for in its prompt; an endpoint's reply is not capped.
        let max_tokens = if model.local {
            Some(ticket.max_tokens().map_or(MAX_LOCAL_SUMMARY_REPLY, |room| {
                room.min(MAX_LOCAL_SUMMARY_REPLY)
            }))
        } else {
            ticket.max_tokens()
        };
        let started = Instant::now();
        let limit = self.summary_time_limit();
        let completion = self
            .until_stopped(tokio::time::timeout(
                limit,
                ticket.client.stream_seam(
                    ChatRequest {
                        model: &model.model,
                        messages: request,
                        tools: &[],
                        slot: ticket.slot(),
                        max_tokens,
                        // A summary needs no deliberation: a local model that can reason is asked
                        // for the least, which also reaches one with no switch for its thinking.
                        effort: (model.local && model.reasons(self.shared.local.as_deref()))
                            .then_some(Effort::Low),
                    },
                    &seam,
                    &mut ignore,
                ),
            ))
            .await;
        drop(ticket);
        // Ended at its time limit: the caller goes on without this summary.
        let Ok(completion) = completion? else {
            return Ok(Err(format!(
                "the summary took longer than {} seconds and was ended \
                 (harness.summary_timeout_s)",
                limit.as_secs()
            )));
        };
        let completion = completion.map(|sent| sent.completion);
        if let Err(error) = &completion {
            self.book_failed_call(error, &model.spec);
        }
        // The summary was a paid call: it counts toward budgets like any other.
        if let Ok(done) = &completion
            && let Some(usage) = &done.usage
        {
            self.emit(SessionEvent::ModelCallCompleted {
                model: model.spec.clone(),
                usage: token_usage(usage),
                duration_ms: millis(started.elapsed()),
                queue_wait_ms: None,
                time_to_first_token_ms: None,
                tokens_per_sec: None,
                cost_usd: usage.cost(model.pricing.as_ref()),
                cost_currency: currency_of(usage),
            });
        }
        Ok(match completion {
            Ok(completion) if !completion.text.trim().is_empty() => {
                Ok(completion.text.trim().to_string())
            }
            Ok(_) => Err(compact::NO_SUMMARY.to_string()),
            Err(error) => Err(error.to_string()),
        })
    }

    /// How long one summary call may take (`harness.summary_timeout_s`, within its bounds).
    fn summary_time_limit(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.shared
                .harness
                .summary_timeout_s
                .clamp(1, MAX_SUMMARY_SECONDS),
        )
    }

    /// Measures `messages` as `model` would read them.
    pub(in crate::agent) async fn measure_for(
        &self,
        model: &ResolvedModel,
        messages: &[ChatMessage],
        spans: &HashMap<usize, Spans>,
        tools: &[(Category, String)],
        scale: Option<f64>,
    ) -> Result<Measured, SwitchError> {
        let expected = crate::runtime::whole(crate::runtime::prompt_tokens(
            messages,
            tools.iter().map(|(_, text)| text.as_str()),
        ));
        let ticket = self
            .until_stopped(self.client_expecting(model, &self.holder(), expected))
            .await?
            .map_err(SwitchError::Unavailable)?;
        let request = Request {
            messages,
            spans,
            tools,
        };
        let measured = self
            .until_stopped(self.shared.tokens.measure(
                ticket.client.as_ref(),
                model,
                &request,
                scale,
            ))
            .await?;
        Ok(Measured {
            window: self.growing_window(model).or(measured.window),
            ..measured
        })
    }

    /// Runs `work` (a model call or load that may never return) until the user stops the
    /// session, which ends it with [`SwitchError::Summary`] ("stopped"): the compaction or fit
    /// fails, the switch stays pending, and the turn is dropped cleanly.
    async fn until_stopped<T>(
        &self,
        work: impl std::future::Future<Output = T>,
    ) -> Result<T, SwitchError> {
        let mut stop = self.shared.controls.stop_signal();
        tokio::select! {
            // The stop first: work that comes up after it is not begun.
            biased;
            Ok(_) = stop.wait_for(|stopped| *stopped) => Err(SwitchError::Summary("stopped".into())),
            output = work => Ok(output),
        }
    }
}
