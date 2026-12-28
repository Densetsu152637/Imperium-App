//! A model request's way into a stream: the budget check, the seam, and the notices of what
//! was dropped.

use super::thinking::{Thinking, caps_itself};
use super::*;
use ::ratio::host::Resample;
use imperium_protocol::session::SessionEvent;

impl RatioHost {
    /// The session's budgets, asked before a model call.
    pub(super) fn admit(&self, frame: &FrameCtx, entry: &ModelEntry) -> Result<(), HostError> {
        let Some(gate) = &self.gate else {
            return Ok(());
        };
        match gate.check(&entry.spec) {
            BudgetVerdict::Go => Ok(()),
            BudgetVerdict::Blocked(message) => Err(HostError::Denied {
                by: DeniedBy::Rule,
                message,
            }),
            BudgetVerdict::Ask { message, .. } => Err(HostError::Denied {
                by: if self.attended(frame) {
                    DeniedBy::User
                } else {
                    DeniedBy::Unattended
                },
                message: format!("{message} (a Ratio turn cannot wait for the approval)"),
            }),
        }
    }

    /// A contained harness calls the root's model only, within the turn's contained budget.
    pub(super) fn admit_contained(&self, path: &str, alias: &str) -> Result<(), HostError> {
        if !self.frames.contained(path) {
            return Ok(());
        }
        let asked = self.model(alias)?;
        let root = self.model(crate::ratio::ROOT_MODEL)?;
        if asked.model_id != root.model_id || asked.spec != root.spec {
            return Err(crate::ratio::host_impl::contained_refusal(
                "model but the caller's",
            ));
        }
        self.frames.contained_call()
    }

    /// Starts a model request through the stream every model call takes.
    pub(super) fn open_stream(
        &self,
        frame: &FrameCtx,
        cx: EffectCtx,
        req: &ModelRequest,
    ) -> Result<models::HostStream, HostError> {
        let entry = self.model(&req.model.0)?.clone();
        entry.refuse_unavailable()?;
        self.admit_contained(&frame.path, &req.model.0)?;
        let labels = request_labels(req);
        if (req.secret || !labels.is_empty()) && entry.location != Location::Local {
            return Err(HostError::secrecy(format!(
                "Imperium refuses a secret to the hosted model `{}`",
                req.model.0
            )));
        }
        let opts = options_of(&req.options);
        let (mut seam, sampling_dropped) =
            self.seam_for(frame, &entry, opts.as_ref(), req.temperature)?;
        if let Some(resample) = req.loop_watch.and_then(|w| w.resample) {
            apply_resample(&mut seam, &entry, resample);
        }
        check_required_schema(req)?;
        if req.rendered.has_images() && !entry.vision {
            return Err(HostError::unsupported(format!(
                "the model `{}` takes no image input",
                req.model.0
            )));
        }
        // A schema is sent only where the backend can enforce it; a call that requires the
        // enforcement fails here, before anything is sent or spent.
        let can_enforce = structured_of(&entry);
        if req.require_schema && !can_enforce {
            return Err(HostError::unsupported(format!(
                "`{}` requires the reply schema to be enforced, which the model `{}` does not \
                 do",
                req.builtin, req.model.0
            )));
        }
        if can_enforce {
            seam.schema = req.schema.as_deref().map(str::to_owned);
        }
        let logprobs_dropped = req.logprobs && !entry.card.logprobs;
        if req.logprobs && entry.card.logprobs {
            seam.logprobs = Some(sampling_u8(frame, opts.as_ref(), "logprobs").unwrap_or(0));
        }
        let raw = if req.raw {
            if !entry.support.raw {
                return Err(HostError::unsupported(format!(
                    "`{}` (a raw completion) needs a completions route, which the model `{}` \
                     does not have",
                    req.builtin, req.model.0
                )));
            }
            Some(models::rendered_text(&req.rendered))
        } else {
            None
        };
        self.admit(frame, &entry)?;
        // A raw completion has no chat template, so nothing that thinks or not.
        let thinking = if req.raw {
            Thinking::default()
        } else {
            self.thinking_for(
                frame,
                &entry,
                opts.as_ref(),
                req.thinking_cap,
                &seam,
                req.max_tokens,
            )
        };
        for what in sampling_dropped {
            self.notice_unapplied(what, &entry);
        }
        if logprobs_dropped {
            self.notice_unapplied("log probabilities", &entry);
        }
        let messages = if raw.is_some() {
            Vec::new()
        } else {
            models::chat_messages(&req.rendered)?
        };
        if !labels.is_empty()
            && let Some(watch) = &self.watch
        {
            watch.labelled(&req.rendered.system_text());
            for message in &req.rendered.messages {
                watch.labelled(&message.text());
            }
        }
        let input_estimate = models::estimate_rendered(&req.rendered);
        let prompt_tokens = entry
            .model
            .local
            .then(|| local_prompt_tokens(&messages, raw.as_deref()));
        let own_cap = caps_itself(opts.as_ref(), entry.card.max_output);
        Ok(self.start_stream(
            frame,
            cx,
            StreamRequest {
                entry,
                messages,
                tools: Vec::new(),
                max_tokens: req.max_tokens,
                own_cap,
                thinking,
                input_estimate,
                labels,
                usage: self.usage.clone(),
                seam,
                raw,
                extras: Arc::default(),
                observe: None,
                prompt_tokens,
                route: crate::runtime::Route::default(),
                context: None,
                ask_again: None,
                loop_watch: req.loop_watch,
            },
            false,
        ))
    }

    /// Starts `request`, reported to the observer as a harness agent's call unless it is the
    /// main conversation's own chat (`main`).
    pub(super) fn start_stream(
        &self,
        frame: &FrameCtx,
        cx: EffectCtx,
        mut request: StreamRequest,
        main: bool,
    ) -> models::HostStream {
        if !main && self.answered.swap(false, Ordering::SeqCst) {
            // The user has read an answer and the turn goes on: say why.
            (request.entry.calls.emit)(SessionEvent::Notice {
                message: format!(
                    "checking the answer: {} reads it with {} before the turn ends",
                    frame.harness, request.entry.name
                ),
            });
        }
        if !main && let Some(observer) = &self.observer {
            request.observe = Some(models::Observe {
                observer: Arc::clone(observer),
                agent: frame.path.to_string(),
                harness: frame.harness.to_string(),
                model: request.entry.name.clone(),
            });
        }
        models::start(&self.runtime, cx, request)
    }

    /// The seam a request sets from the program's sampling (the call's `opts`, else the
    /// frame's): the temperature (`temperature`, then the built-in's own default), `top_p`,
    /// `top_k`, `seed`, `min_p` and `frequency_penalty`. The schema and log probabilities are
    /// added by the caller, which knows what the call asked for.
    ///
    /// A sampling field goes only where the client sends it and the model takes it (never to a
    /// reasoning model); otherwise it is left out and named in the second value, for the
    /// caller's notice. A value out of its range fails the call.
    pub(super) fn seam_for(
        &self,
        frame: &FrameCtx,
        entry: &ModelEntry,
        opts: Option<&Value>,
        default_temperature: Option<f64>,
    ) -> Result<(RequestSeam, Vec<&'static str>), HostError> {
        let float = |name: &str| {
            sampling_value(frame, opts, name)
                .and_then(|v| v.as_float().or_else(|| v.as_int().map(|i| i as f64)))
        };
        let ranged = |name: &str, what: &str, lo: f64, hi: f64| {
            let value = float(name);
            match value {
                Some(v) if !(lo..=hi).contains(&v) => Err(HostError::Invalid {
                    message: format!("{what} of {v} is outside {lo} to {hi}"),
                }),
                _ => Ok(value),
            }
        };
        let temperature = ranged("temperature", "a temperature", 0.0, 2.0)?.or(default_temperature);
        if let Some(t) = temperature
            && !(0.0..=2.0).contains(&t)
        {
            return Err(HostError::Invalid {
                message: format!("a temperature of {t} is outside 0 to 2"),
            });
        }
        let top_p = ranged("top_p", "a top-p", 0.0, 1.0)?;
        let min_p = ranged("min_p", "a min-p", 0.0, 1.0)?;
        let frequency_penalty = ranged("frequency_penalty", "a frequency penalty", -2.0, 2.0)?;
        let top_k = match sampling_value(frame, opts, "top_k").and_then(|v| v.as_int()) {
            Some(k) => Some(u32::try_from(k).map_err(|_| HostError::Invalid {
                message: format!("a top-k of {k} is not a count"),
            })?),
            None => None,
        };
        let seed = sampling_value(frame, opts, "seed").and_then(|v| v.as_int());

        let support = entry.support;
        let reasoning = !imperium_models::takes_temperature(&entry.model_id);
        let takes = support.temperature && !reasoning;
        let on = |sends: bool| sends && !reasoning;
        let mut dropped = Vec::new();
        let mut keep = |set: bool, sends: bool, what: &'static str| {
            if set && !sends {
                dropped.push(what);
            }
            set && sends
        };
        let keep_temperature = keep(temperature.is_some(), takes, "a temperature");
        let keep_top_p = keep(top_p.is_some(), on(support.sampling.top_p), "a top-p");
        let keep_top_k = keep(top_k.is_some(), on(support.sampling.top_k), "a top-k");
        let keep_seed = keep(seed.is_some(), on(support.sampling.seed), "a seed");
        let keep_min_p = keep(min_p.is_some(), on(support.sampling.min_p), "a min-p");
        let keep_penalty = keep(
            frequency_penalty.is_some(),
            on(support.sampling.frequency_penalty),
            "a frequency penalty",
        );
        Ok((
            RequestSeam {
                temperature: temperature.filter(|_| keep_temperature),
                top_p: top_p.filter(|_| keep_top_p),
                top_k: top_k.filter(|_| keep_top_k),
                seed: seed.filter(|_| keep_seed),
                min_p: min_p.filter(|_| keep_min_p),
                frequency_penalty: frequency_penalty.filter(|_| keep_penalty),
                ..RequestSeam::default()
            },
            dropped,
        ))
    }

    /// A notice, once per session and kind, for an option a call asked for that the model's
    /// client does not apply: the call went without it.
    pub(super) fn notice_unapplied(&self, what: &'static str, entry: &ModelEntry) {
        if lock(&self.dropped).insert(what) {
            self.notice(format!(
                "a Ratio program asked for {what} on a call to the model `{}`, whose endpoint \
                 does not apply it; the call went without it",
                entry.name
            ));
        }
    }
}

/// The temperature a local server samples with when a request carries none.
const SERVER_TEMPERATURE: f64 = 0.8;

/// A resampled request: the loop watch's seed offset and temperature delta, on the fields the
/// model takes.
fn apply_resample(seam: &mut RequestSeam, entry: &ModelEntry, resample: Resample) {
    if !imperium_models::takes_temperature(&entry.model_id) {
        return;
    }
    if entry.support.temperature {
        let base = seam.temperature.unwrap_or(SERVER_TEMPERATURE);
        seam.temperature = Some((base + resample.temperature_delta).min(2.0));
    }
    if entry.support.sampling.seed {
        let offset = i64::try_from(resample.seed_offset).unwrap_or(i64::MAX);
        seam.seed = Some(seam.seed.unwrap_or(0).saturating_add(offset));
    }
}

/// Refuses a call that requires its reply schema when none was given or the one given is not
/// JSON (a schema that is not JSON is never written to a request, so it cannot be enforced).
fn check_required_schema(req: &ModelRequest) -> Result<(), HostError> {
    if req.require_schema && req.schema.is_none() {
        return Err(HostError::Invalid {
            message: "a schema is required and none was given".to_owned(),
        });
    }
    if req.require_schema
        && req
            .schema
            .as_deref()
            .is_some_and(|s| serde_json::from_str::<serde_json::Value>(s).is_err())
    {
        return Err(HostError::Invalid {
            message: "the required schema is not valid JSON".to_owned(),
        });
    }
    Ok(())
}

/// The tokens a local model's slot reserves room for: the chat messages' estimate, or a raw
/// completion's prompt as one message.
fn local_prompt_tokens(messages: &[ChatMessage], raw: Option<&str>) -> u32 {
    raw.map_or_else(
        || crate::runtime::whole(crate::runtime::prompt_tokens(messages, [])),
        |prompt| u32::try_from(crate::runtime::text_tokens(prompt)).unwrap_or(u32::MAX),
    )
}

/// The `opts` argument of a request, if the program gave one.
pub(super) fn options_of(options: &[(Arc<str>, Value)]) -> Option<Value> {
    options
        .iter()
        .find(|(n, _)| &**n == "opts")
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_none())
}

/// A sampling field: the call's `opts.sampling`, else the frame's `sampling` setting.
pub(super) fn sampling_value(frame: &FrameCtx, opts: Option<&Value>, name: &str) -> Option<Value> {
    // A call that sets one field leaves the others to the frame: they are present with no value.
    opts.and_then(|o| o.field("sampling"))
        .filter(|s| !s.is_none())
        .and_then(|s| s.field(name))
        .filter(|v| !v.is_none())
        .or_else(|| frame.settings.sampling.as_ref().and_then(|s| s.field(name)))
        .filter(|v| !v.is_none())
}

pub(super) fn sampling_u8(frame: &FrameCtx, opts: Option<&Value>, name: &str) -> Option<u8> {
    sampling_value(frame, opts, name)
        .and_then(|v| v.as_int())
        .map(|n| u8::try_from(n.clamp(0, 20)).unwrap_or(20))
}

/// Whether a schema may be sent to the model: its card says the backend enforces one, and it is
/// not a row Imperium never sends one to (`cursus:`: no schema route, the reply is validated).
pub(super) fn structured_of(entry: &ModelEntry) -> bool {
    entry.card.structured != ::ratio::host::Structured::None
        && !entry
            .spec
            .starts_with(imperium_policy::old_runtime::NEW_PREFIX)
}

/// The labels of a model request: its rendered parts' and its options'.
pub(super) fn request_labels(req: &ModelRequest) -> Labels {
    req.options
        .iter()
        .fold(req.rendered.labels(), |acc, (_, v)| acc | v.scan())
}
