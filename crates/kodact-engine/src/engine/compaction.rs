//! Compaction: when the conversation is summarized to make room, and how.

use super::*;

impl Engine {
    pub(super) fn compact_window(&self, model: &str) -> u64 {
        self.cfg.autocompact_window.unwrap_or_else(|| kodact_api::models::model_info_or_default(model).context_window)
    }

    /// Micro-compact and, if the window is nearly full, summarize (contract C9).
    pub(super) async fn maybe_compact(
        &mut self,
        model: &str,
        continue_work: bool,
        cancel: &CancellationToken,
        turn: &mut TurnAcc,
    ) {
        let window = self.compact_window(model);
        let max_out = self.cfg.max_output_tokens;
        // What the next request will hold: the last reported size plus everything added since
        // (a batch of large tool results can push it over the window in one step).
        let used = self.projected_context_tokens();
        if used > kodact_compact::micro_threshold(window, max_out) {
            let ids = kodact_compact::micro_candidates(&self.state.messages, &self.state.microcompacted);
            if !ids.is_empty() {
                self.shared.transcript.append_system("microcompact", json!({"toolUseIds": ids}));
                self.shared.tool_ctx.files.forget_views(&ids);
                // The cleared results are gone from the model's view: re-running one isn't a loop.
                self.guard.forget_results();
                self.state.microcompacted.extend(ids);
            }
        }
        let threshold = kodact_compact::autocompact_threshold(window, max_out);
        let used = self.counted_near(model, used, threshold).await;
        if used > self.last_checked && self.last_checked > 0 {
            self.largest_step = self.largest_step.max(used - self.last_checked);
        }
        self.last_checked = used;
        if self.cfg.auto_compact && used >= threshold && !self.state.messages.is_empty() {
            if self.apply_held(model, window, continue_work, turn).await {
                return;
            }
            if let Err(e) = self.compact_for_room(false, continue_work, model, cancel, turn).await {
                self.notice(NoticeLevel::Warning, format!("Automatic compaction failed: {e}"));
                // A request over the window would only be refused (or, where the real window is
                // larger, sent past the limit set): KodAct's own note takes the summary's place.
                if e != "interrupted" && used > window {
                    let analysis = self.cut_summary.take();
                    self.compact_without_model("auto", continue_work, model, analysis.as_deref());
                }
            }
        } else if self.cfg.auto_compact && self.cfg.background_summary {
            // One that fell too far behind is replaced by a newer one, written from here.
            let behind = self.held.as_ref().is_some_and(|h| {
                h.at <= self.state.messages.len()
                    && self.estimate_sent(&self.state.messages[h.at..]) > crate::held::tail_limit(window)
            });
            if behind {
                self.held = None;
                self.system_event("summary_ahead_dropped", json!({"reason": "replaced_by_a_newer_one"}));
            }
            self.maybe_start_held(model, used, threshold);
        }
    }

    /// The conversation's size, counted by the endpoint when the estimate comes near the
    /// compaction threshold. The size is the last request's reported usage plus an estimate of
    /// what came since (about four bytes a token), which is off for code, JSON, non-Latin text
    /// and images: too high, it compacts while there was room and the details are lost; too low,
    /// the request is refused as too long first. Near the threshold (four fifths of it and up)
    /// with something estimated in it, the endpoint counts the next request exactly where it
    /// can (the Messages API, Gemini); the count also becomes the size later steps build on.
    /// An endpoint that can't count (chat completions) keeps the estimate, with no extra call.
    pub(super) async fn counted_near(&mut self, model: &str, used: u64, threshold: u64) -> u64 {
        let estimated = self.state.counted < self.state.messages.len() || self.state.context_tokens == 0;
        if !self.cfg.auto_compact || !estimated || used < threshold / 5 * 4 || self.state.messages.is_empty() {
            return used;
        }
        let request = self.build_request(model);
        let provider = kodact_api::serving(&self.shared.provider, model);
        match tokio::time::timeout(COUNT_WAIT, provider.count_tokens(&request)).await {
            Ok(Some(n)) if n > 0 => {
                self.system_event("context_counted", json!({"estimated": used, "counted": n}));
                self.state.context_tokens = n;
                self.state.counted = self.state.messages.len();
                n
            }
            _ => used,
        }
    }

    /// Start a summary ahead when the conversation is within the lead of the threshold.
    pub(super) fn maybe_start_held(&mut self, model: &str, used: u64, threshold: u64) {
        if self.cfg.auto_compact
            && self.cfg.background_summary
            && used + crate::held::lead(threshold, self.largest_step) >= threshold
            && self.held.is_none()
            && self.held_failures < 2
            && !self.state.messages.is_empty()
            // A PreCompact hook adds to the summary's instructions when compaction happens.
            && !self.shared.hooks.enabled_for(HookEvent::PreCompact)
        {
            self.start_held(model);
        }
    }

    /// Start writing the summary of the conversation as it stands (see `crate::held`).
    pub(super) fn start_held(&mut self, model: &str) {
        let writer = self.summary_writer(model).unwrap_or_else(|| model.to_string());
        let mut req = self.build_request(&writer);
        let ask = ContentBlock::text(kodact_compact::summary_instruction_for(None, self.reasons()));
        match req.messages.last_mut() {
            Some(last) if last.role == kodact_types::Role::User => last.content.push(ask),
            _ => req.messages.push(Message::user(vec![ask])),
        }
        req.tool_choice = Some(json!({"type": "none"}));
        req.output_config = req.output_config.map(|mut oc| {
            if let Some(o) = oc.as_object_mut() {
                o.remove("format");
            }
            oc
        });
        self.summary_effort(&mut req);
        let at = self.state.messages.len();
        let cancel = CancellationToken::new();
        let task = tokio::spawn(crate::held::write(self.shared.provider.clone(), req, cancel.clone()));
        self.held = Some(crate::held::HeldSummary {
            at,
            anchor: at.checked_sub(1).and_then(|i| self.state.uuids.get(i)).cloned(),
            model: model.to_string(),
            writer,
            task: Some(task),
            cancel,
        });
        self.system_event("summary_ahead", json!({"messages": at, "contextTokens": self.projected_context_tokens()}));
    }

    /// Compaction is due: apply the held summary if there is one for this conversation and
    /// model and it still covers enough of it. False when there is none to apply, and the
    /// summary is written now as before.
    pub(super) async fn apply_held(
        &mut self,
        model: &str,
        window: u64,
        continue_work: bool,
        turn: &mut TurnAcc,
    ) -> bool {
        let Some(held) = self.held.take() else { return false };
        let len = self.state.messages.len();
        let same = held.model == model
            && held.at > 0
            && held.at <= len
            && self.state.uuids.get(held.at - 1) == held.anchor.as_ref();
        if !same {
            self.system_event("summary_ahead_dropped", json!({"reason": "conversation_changed"}));
            return false;
        }
        let tail = self.estimate_sent(&self.state.messages[held.at..]);
        if tail > crate::held::tail_limit(window) {
            self.system_event(
                "summary_ahead_dropped",
                json!({"reason": "too_far_behind", "tailTokens": tail, "limit": crate::held::tail_limit(window)}),
            );
            return false;
        }
        let at = held.at;
        let writer = held.writer.clone();
        let t0 = Instant::now();
        let outcome = held.take().await;
        turn.api_ms += t0.elapsed().as_millis() as u64;
        match outcome {
            Ok((summary, usage)) => {
                self.record_usage(&writer, &usage, turn);
                if summary.is_empty() {
                    self.held_failures += 1;
                    self.system_event("summary_ahead_failed", json!({"reason": "empty_summary"}));
                    return false;
                }
                self.install_with_tail("auto", summary, at, continue_work, model, "summary_ahead_applied");
                true
            }
            Err(reason) => {
                self.held_failures += 1;
                self.system_event("summary_ahead_failed", json!({"reason": reason}));
                false
            }
        }
    }

    /// Where the most recent complete steps that fit in `budget` tokens start: the index of an
    /// assistant message, so each kept tool call keeps its result and the summary (a user
    /// message) is followed by the model's turn. `None` when no step fits, or when the cut would
    /// keep everything.
    pub(super) fn recent_cut(&self, budget: u64) -> Option<usize> {
        let msgs = &self.state.messages;
        let mut used = 0u64;
        let mut cut = None;
        for i in (1..msgs.len()).rev() {
            used += kodact_compact::estimate_tokens(std::slice::from_ref(&msgs[i]));
            if used > budget {
                break;
            }
            if msgs[i].role == kodact_types::Role::Assistant {
                cut = Some(i);
            }
        }
        cut
    }

    /// Replace `state.messages[..at]` with `summary` and keep the messages after it word for
    /// word. Their reasoning is left out: it was written about the part now replaced, and a
    /// provider that checks reasoning against what came before it would refuse it. `event` names
    /// the system event that records it.
    pub(super) fn install_with_tail(
        &mut self,
        trigger: &str,
        summary: String,
        at: usize,
        continue_work: bool,
        model: &str,
        event: &str,
    ) -> CompactInfo {
        let pre_tokens = self.projected_context_tokens();
        let tail = self.state.messages.split_off(at);
        let tail_uuids = self.state.uuids.split_off(at);
        let tail_ids: HashSet<String> = tail
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|b| match b {
                ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
                _ => None,
            })
            .collect();
        let cleared: Vec<String> =
            self.state.microcompacted.iter().filter(|id| tail_ids.contains(*id)).cloned().collect();
        let info = self.install_summary_from(pre_tokens, trigger, summary, continue_work, model);
        for (uuid, mut msg) in tail_uuids.into_iter().zip(tail) {
            msg.content.retain(|b| !matches!(b, ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. }));
            if msg.content.is_empty() {
                continue;
            }
            self.shared.transcript.rewrite(&uuid, &msg, self.state.meta.contains(&uuid));
            self.state.uuids.push(uuid);
            self.state.messages.push(msg);
        }
        self.state.microcompacted.extend(cleared);
        self.state.context_tokens = self.estimate_sent(&self.state.messages);
        self.state.counted = self.state.messages.len();
        self.system_event(event, json!({"keptMessages": self.state.messages.len() - 1}));
        info
    }

    /// The model that writes this compaction's summary when `compaction.model` names one other
    /// than the session's `model`; `None` when the session's own model writes it.
    pub(super) fn summary_writer(&self, model: &str) -> Option<String> {
        self.cfg.summary_model.clone().filter(|m| !m.trim().is_empty() && !same_model(m, model))
    }

    /// Summarize the conversation now (`/compact [instructions]`).
    pub async fn compact(&mut self, instructions: Option<&str>) -> Result<CompactInfo, String> {
        self.adopt_model();
        let cancel = self.new_turn_token();
        let model = self.handle.model();
        let mut turn = TurnAcc::default();
        // `compaction.model` writes it first; a summary it can't write, the session's model does.
        if let Some(writer) = self.summary_writer(&model) {
            let r = self.compact_inner(instructions, None, "manual", false, &model, &writer, &cancel, &mut turn).await;
            if r.is_ok() || matches!(&r, Err(e) if e == "interrupted") {
                return r;
            }
        }
        self.compact_inner(instructions, None, "manual", false, &model, &model, &cancel, &mut turn).await
    }

    /// Compact to make room: the conversation is nearly full, or (`overflowed`) no longer fits.
    /// A failed summary is never sent again unchanged: it gets one corrected try, then KodAct's
    /// own note stands in. An automatic attempt used to be repeated, the same, before every later
    /// request (9ef0955: seven empty summaries in a row, 140k tokens, about
    /// half of the run's 30 minutes). Nearly full, only an empty summary gets this (an API error
    /// may pass, and the conversation still fits); once it no longer fits, any failure but an
    /// interruption does, since the run can't go on without it.
    pub(super) async fn compact_for_room(
        &mut self,
        overflowed: bool,
        continue_work: bool,
        model: &str,
        cancel: &CancellationToken,
        turn: &mut TurnAcc,
    ) -> Result<CompactInfo, String> {
        let again = |r: &Result<CompactInfo, String>| matches!(r, Err(e) if e != "interrupted" && (overflowed || e == EMPTY_SUMMARY));
        // `compaction.model`: another model writes the summary first. One it can't write (cut off,
        // refused, unreachable) costs that one call, and the session's model writes it as before.
        if let Some(writer) = self.summary_writer(model) {
            self.cut_summary = None;
            let r = self.compact_inner(None, None, "auto", continue_work, model, &writer, cancel, turn).await;
            if r.is_ok() || matches!(&r, Err(e) if e == "interrupted") {
                return r;
            }
        }
        self.cut_summary = None;
        let mut compacted = self.compact_inner(None, None, "auto", continue_work, model, model, cancel, turn).await;
        // Cut off at the output cap while still analyzing: the conversation again would only be
        // analyzed again, so the second try summarizes from that analysis instead.
        let analysis = self.cut_summary.take();
        if again(&compacted) {
            let notes = analysis.as_deref().map(|a| self.summary_notes(a, model));
            compacted = self
                .compact_inner(Some(SUMMARY_RETRY), notes.as_deref(), "auto", continue_work, model, model, cancel, turn)
                .await;
        }
        let analysis = analysis.or_else(|| self.cut_summary.take());
        if again(&compacted) {
            compacted = Ok(self.compact_without_model("auto", continue_work, model, analysis.as_deref()));
        }
        compacted
    }

    /// Summarize the conversation and put the summary in its place. With `notes`, the request
    /// carries those notes instead of the conversation (`summary_notes`: the model's own analysis
    /// from an attempt the output cap cut off). `writer` writes the summary: the session's
    /// `model`, or `compaction.model`; the request is built, priced and sized for it, while the
    /// summary is installed for the session's model.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn compact_inner(
        &mut self,
        instructions: Option<&str>,
        notes: Option<&str>,
        trigger: &str,
        continue_work: bool,
        model: &str,
        writer: &str,
        cancel: &CancellationToken,
        turn: &mut TurnAcc,
    ) -> Result<CompactInfo, String> {
        // The writer, named in a failure's event only when it isn't the session's model.
        let other = (writer != model).then_some(writer);
        if self.state.messages.is_empty() {
            return Err("nothing to compact yet".into());
        }
        tracing::debug!(trigger, context_tokens = self.state.context_tokens, "compacting");
        let o = self
            .shared
            .hooks
            .run(
                HookEvent::PreCompact,
                Some(trigger),
                self.mode_str(),
                json!({"trigger": trigger, "custom_instructions": instructions.unwrap_or("")}),
                cancel,
            )
            .await;
        for m in o.user_messages.iter().chain(o.blocked.iter()) {
            self.notice(NoticeLevel::Warning, m.clone());
        }
        let mut extra = instructions.map(str::to_string).unwrap_or_default();
        for c in &o.additional_context {
            extra.push('\n');
            extra.push_str(c);
        }
        let mut req = self.build_request(writer);
        if let Some(n) = notes {
            req.messages = vec![Message::user(vec![ContentBlock::text(n)])];
        }
        let ask = ContentBlock::text(kodact_compact::summary_instruction_for(
            Some(extra.as_str()).filter(|e| !e.trim().is_empty()),
            self.reasons(),
        ));
        match req.messages.last_mut() {
            Some(last) if last.role == kodact_types::Role::User => last.content.push(ask),
            _ => req.messages.push(Message::user(vec![ask])),
        }
        req.tool_choice = Some(json!({"type": "none"}));
        req.output_config = req.output_config.map(|mut oc| {
            if let Some(o) = oc.as_object_mut() {
                o.remove("format");
            }
            oc
        });
        self.summary_effort(&mut req);
        // The summary gets a reply's whole output budget: a model that reasons spends its
        // reasoning from the same budget before writing the summary. At 20k, a run
        // (9ef0955) reasoned to the limit and wrote nothing seven times in a row, and five of the
        // eight summaries that did come back that run used 18k to 20k.
        let sent = req.max_tokens;
        let t0 = Instant::now();
        // Retried as a model call is (field test M6: both summaries failed on the first 429, and
        // the oversized request then went out). A refusal for length is not retried here: it is
        // answered below, by a smaller request.
        let mut retries = 0u32;
        let outcome = loop {
            let outcome = self.stream_inner(req.clone(), cancel, false, false, None).await;
            let StreamOutcome::Failed(e) = &outcome else { break outcome };
            if e.is_prompt_too_long() {
                break outcome;
            }
            let Some(wait) = self.api_retry_wait(e, retries) else { break outcome };
            retries += 1;
            self.notice(
                NoticeLevel::Warning,
                format!(
                    "API Error while summarizing: {e}. Retrying in {}s (attempt {retries}).",
                    wait.as_secs_f64().ceil() as u64
                ),
            );
            let status = match e {
                ApiError::Http { status, .. } => json!(status),
                _ => Value::Null,
            };
            self.system_event(
                "api_retry",
                json!({"attempt": retries, "max_retries": self.api_retry_cap(),
                       "retry_delay_ms": wait.as_millis() as u64, "error_status": status,
                       "error": e.to_string(), "compaction": true}),
            );
            tokio::select! {
                _ = cancel.cancelled() => return Err("interrupted".into()),
                _ = tokio::time::sleep(wait) => {}
            }
        };
        turn.api_ms += t0.elapsed().as_millis() as u64;
        let msg = match outcome {
            StreamOutcome::Done(m) => m,
            // Summaries are never time-boxed (`None` above): the last case can't happen here.
            StreamOutcome::Interrupted(_) | StreamOutcome::Repeating(_) | StreamOutcome::TimeBoxed(..) => {
                return Err("interrupted".into())
            }
            StreamOutcome::Failed(e) => {
                let reason = e.to_string();
                self.record_compact_failure(trigger, &reason, None, other);
                // The next attempt, sized to the window it states or with half the reply.
                if !self.learn_from_refusal(writer, &e, false) {
                    self.shrink_reply(writer, &e, sent);
                }
                return Err(reason);
            }
        };
        self.record_usage(writer, &msg.usage.clone(), turn);
        let summary = kodact_compact::extract_summary(&msg.to_message().text());
        if summary.is_empty() {
            self.record_compact_failure(trigger, "empty_summary", Some(&msg), other);
            // All the output went to analysis, and the cap stopped it: keep that analysis.
            if msg.stop_reason == Some(kodact_types::StopReason::MaxTokens) {
                let reasoning: String = msg
                    .to_message()
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Thinking { thinking, .. } => Some(thinking.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !reasoning.trim().is_empty() {
                    self.cut_summary = Some(reasoning);
                }
            }
            return Err(EMPTY_SUMMARY.into());
        }
        // `compaction.keepRecent`: the latest steps stay as they were, after the summary.
        if self.cfg.keep_recent && trigger == "auto" {
            if let Some(at) = self.recent_cut(self.compact_window(model) / 10) {
                return Ok(self.install_with_tail(trigger, summary, at, continue_work, model, "recent_kept"));
            }
        }
        Ok(self.install_summary(trigger, summary, continue_work, model))
    }

    /// The second summary attempt's conversation, after the first reached the output cap still
    /// analyzing: not the conversation again, which was only analyzed again (2026-11-17,
    /// quick-thinking, a 100k window: all 34 empty summaries were cut off this way, 20k to 32k
    /// tokens of reasoning each, and most second tries the same, 10 to 15 minutes lost each
    /// time), but the model's own analysis of it, sized to the window. The person's requests go
    /// with the summary word for word in any case (`install_summary`).
    pub(super) fn summary_notes(&self, analysis: &str, model: &str) -> String {
        let cap = u64::from(self.output_cap.unwrap_or_else(|| self.base_output_cap(model)));
        // Half of what the reply leaves of the window: the system prompt and the tools take the rest.
        let room = self.context_window(model).saturating_sub(cap) / 2;
        let room = usize::try_from(room.saturating_mul(kodact_compact::BYTES_PER_TOKEN as u64)).unwrap_or(usize::MAX);
        format!(
            "Your previous attempt returned no summary: it reached the output limit while you were still \
             analyzing the conversation. The conversation is not repeated here. This is your analysis of it, \
             as far as it went:\n\n<earlier_analysis>\n{}\n</earlier_analysis>\n\nWrite the summary from it now, \
             in the format below. Do not analyze the conversation again.",
            handback::fitted(analysis, room.max(4_000))
        )
    }

    /// The person's requests carried through compactions, oldest first.
    pub fn carried_requests(&self) -> &[String] {
        &self.carried_requests
    }

    /// Replace the conversation with `summary` (a full compaction). The person's requests go
    /// with it word for word, whatever the summary kept: a summary that lost the task left a
    /// model rebuilding it from the last step it was on (090446d). The
    /// requests are recorded (`system/requests`) so a resumed session carries them on too.
    pub(super) fn install_summary(
        &mut self,
        trigger: &str,
        summary: String,
        continue_work: bool,
        model: &str,
    ) -> CompactInfo {
        let pre_tokens = self.projected_context_tokens();
        self.install_summary_from(pre_tokens, trigger, summary, continue_work, model)
    }

    /// [`Self::install_summary`], for a conversation that was `pre_tokens` before it.
    pub(super) fn install_summary_from(
        &mut self,
        pre_tokens: u64,
        trigger: &str,
        summary: String,
        continue_work: bool,
        model: &str,
    ) -> CompactInfo {
        // A summary written ahead covers a conversation that is gone now.
        self.held = None;
        self.held_failures = 0;
        self.last_checked = 0;
        let mut requests = std::mem::take(&mut self.carried_requests);
        requests.extend(self.prompt_points().into_iter().map(|p| p.text));
        self.shared.transcript.append_compact_boundary(json!({"trigger": trigger, "preTokens": pre_tokens}));
        self.emit(EngineEvent::System {
            subtype: "compact_boundary".into(),
            data: json!({"compact_metadata": {"trigger": trigger, "pre_tokens": pre_tokens}}),
        });
        self.state.messages.clear();
        self.state.uuids.clear();
        self.state.microcompacted.clear();
        let context: Vec<String> = self
            .session_context
            .iter()
            .cloned()
            .chain(self.plan_context())
            .chain(self.files_context())
            .chain(self.notes_context(self.compact_window(model)))
            .chain(self.handle.skills_context())
            .collect();
        let context = (!context.is_empty()).then(|| context.join("\n\n"));
        let block = kodact_compact::requests_block(&requests, request_budget(self.compact_window(model)));
        let first = kodact_compact::summary_message(&summary, context.as_deref(), block.as_deref(), continue_work);
        self.push_user(first, true, None, false);
        if !requests.is_empty() {
            self.shared.transcript.append_system("requests", json!({"requests": requests}));
        }
        self.carried_requests = requests;
        let todos = self.shared.tool_ctx.todos.lock().unwrap().clone();
        if !todos.is_empty() {
            self.shared.transcript.append_system("todos", json!({"todos": todos}));
        }
        self.state.context_tokens = kodact_compact::estimate_tokens(&self.state.messages);
        self.state.counted = self.state.messages.len();
        self.reply_shrink = None;
        self.forget_seen_results();
        CompactInfo { trigger: trigger.into(), pre_tokens, summary }
    }

    /// A refusal for length that states the model's window: use it from now on, for every request
    /// to `model` (reply budgets, compaction). `measured` is set when the refused request carried
    /// the whole conversation, so the prompt size it states is the conversation's. True when the
    /// window KodAct used was wrong, so the request is worth sending again, sized to fit, before
    /// anything is compacted. Any window is taken as stated, small or large.
    pub(super) fn learn_from_refusal(&mut self, model: &str, e: &ApiError, measured: bool) -> bool {
        let reported = e.reported_limits();
        if measured {
            if let Some(p) = reported.prompt {
                self.state.context_tokens = p;
                self.state.counted = self.state.messages.len();
            }
        }
        let Some(window) = reported.window else { return false };
        if !kodact_api::models::reported_window(model, window) {
            return false;
        }
        self.system_event(
            "context_window_learned",
            json!({"model": model, "window": window, "prompt": reported.prompt}),
        );
        self.notice(
            NoticeLevel::Warning,
            format!("{model}'s endpoint gives its context window as {window} tokens: using it from now on."),
        );
        // Sending it again only helps when the prompt itself fits, with room for a reply.
        reported.prompt.is_none_or(|p| p.saturating_add(u64::from(MIN_REPLY)) <= window)
    }

    /// A refusal that states the most output a request to `model` may ask for: use it from now
    /// on, for every request (the endpoint's word, like its model list). True when the request
    /// asked for more than that, so it is worth sending again, sized to it. Seen on endpoints that
    /// cap replies below KodAct's default: every request was refused and the session ended there.
    pub(super) fn learn_output_limit(&mut self, model: &str, e: &ApiError, sent: u32) -> bool {
        let Some(limit) = e.reported_max_output() else { return false };
        if limit >= sent || !kodact_api::models::reported_max_output(model, limit) {
            return false;
        }
        self.output_cap = self.output_cap.map(|c| c.min(limit));
        self.system_event("output_limit_learned", json!({"model": model, "max_output": limit, "asked": sent}));
        self.notice(
            NoticeLevel::Warning,
            format!("{model}'s endpoint allows at most {limit} output tokens a reply: using that from now on."),
        );
        true
    }

    /// A summary asks for the lowest reasoning level. Summarizing is reading and writing down, not
    /// solving; at full depth a reasoning model could spend the whole budget thinking and return
    /// no summary (on a 100,000-token model, 2026-11-10: two summaries in a row of 32,000 tokens
    /// of reasoning each, minutes apiece). Wherever a level is sent already, and always to an
    /// OpenAI-compatible endpoint, which takes it as `reasoning_effort` (one that takes other
    /// levels gets its closest; one that takes none, the request again without it). Elsewhere
    /// the request is as before.
    pub(super) fn summary_effort(&self, req: &mut MessagesRequest) {
        let has_level = req.output_config.as_ref().is_some_and(|c| c.get("effort").is_some());
        if has_level || self.shared.provider.name() == "openai" {
            let oc = req.output_config.get_or_insert_with(|| json!({}));
            oc["effort"] = json!("low");
        }
    }

    /// How long the next reply may think before the time-box stops it: a few times this run's
    /// usual reply (the middle one, so one odd reply doesn't skew it), never under the floor;
    /// with a time limit, no more than a quarter of the time left (and at least 30 seconds).
    /// From the run's own pace, so a fast model and a slow one each get a fitting limit.
    pub fn thinking_limit(&self) -> Duration {
        let floor = self.cfg.time_box_floor;
        let mut recent: Vec<f64> = self.reply_secs.iter().rev().take(20).copied().collect();
        recent.sort_by(|a, b| a.total_cmp(b));
        let usual = recent.get(recent.len() / 2).map(|s| Duration::from_secs_f64(*s));
        let mut limit = usual.map_or(floor, |u| (u * TIME_BOX_FACTOR).max(floor));
        if let Some(t) = &self.cfg.time_limit {
            limit = limit.min((t.remaining() / 4).max(floor.min(Duration::from_secs(30))));
        }
        limit
    }

    /// Count a step for the adaptive level, and say when it changes.
    pub(super) fn effort_step(&mut self, step: crate::effort_loop::Step) {
        let Some(l) = self.effort_loop.as_mut() else { return };
        if let Some((from, to, why)) = l.record(step) {
            self.system_event(
                "nudge",
                json!({"kind": crate::nudges::Nudge::AdaptiveEffort.as_str(), "from": from, "to": to, "why": why}),
            );
            self.notice(NoticeLevel::Info, format!("Reasoning effort {from} → {to}: {why}."));
        }
    }

    /// A refusal for length whose prompt fits the model's window, with room for a reply: the reply
    /// asked for was what didn't fit. The prompt was larger than KodAct's estimate (a tool result
    /// that tokenizes densely), or the server states only a lower bound: vLLM's "your prompt
    /// contains at least N input tokens" is the window less the reply asked for, plus one,
    /// whatever the prompt's size, so a budget sized to N is refused again by the same margin. The
    /// next request asks for half the reply (at least [`MIN_REPLY`]), before anything is compacted:
    /// path-tracing (2026-11-10) asked 28,537 tokens on a prompt "at least 71,464" in a 100,000
    /// window, and the run ended there. True when it shrank, so the request is worth sending again.
    pub(super) fn shrink_reply(&mut self, model: &str, e: &ApiError, sent: u32) -> bool {
        // A refusal because the prompt leaves no room for any reply is cured by a shorter
        // conversation only: asking for less changes nothing, and each try costs a request.
        if !e.is_prompt_too_long() || e.leaves_no_room() || sent <= MIN_REPLY {
            return false;
        }
        let reported = e.reported_limits();
        let window = reported.window.unwrap_or_else(|| kodact_api::models::model_info_or_default(model).context_window);
        let prompt = reported.prompt.unwrap_or_else(|| self.projected_context_tokens());
        if prompt.saturating_add(u64::from(MIN_REPLY)) > window {
            return false;
        }
        let to = (sent / 2).max(MIN_REPLY);
        self.reply_shrink = Some(self.reply_shrink.map_or(to, |s| s.min(to)));
        self.system_event(
            "reply_shrunk",
            json!({"model": model, "from": sent, "to": to, "window": window, "prompt": prompt}),
        );
        true
    }

    /// A summary attempt that failed, recorded as `system/compact_failed`: why, and what the reply
    /// looked like. The attempt isn't part of the conversation, so without this a failure can't be
    /// told apart afterwards (a reply that reasoned until its limit and wrote nothing, or an error).
    pub(super) fn record_compact_failure(
        &self,
        trigger: &str,
        reason: &str,
        reply: Option<&ApiMessage>,
        writer: Option<&str>,
    ) {
        let mut data = json!({"trigger": trigger, "reason": reason});
        // `compaction.model` wrote it: the session's model writes it next.
        if let Some(w) = writer {
            data["model"] = json!(w);
        }
        if let Some(m) = reply {
            let msg = m.to_message();
            let reasoned = msg
                .content
                .iter()
                .any(|b| matches!(b, ContentBlock::Thinking { .. } | ContentBlock::RedactedThinking { .. }));
            data["stop_reason"] = json!(m.stop_reason);
            data["output_tokens"] = json!(m.usage.output_tokens);
            data["reasoning_only"] = json!(reasoned && msg.text().trim().is_empty());
        }
        self.system_event("compact_failed", data);
    }

    /// Compaction without the model, for when two summary attempts failed: a note of what KodAct
    /// itself knows (the person's requests, the files changed, the task list, the last thing the
    /// model said) stands in for the model's summary. Less detail, but the run goes on, instead of
    /// ending or paying for another attempt before every request.
    /// `analysis`: a summary attempt's reasoning that the output cap cut off, the richest account
    /// of the conversation left; kept as far as a twentieth of the window holds.
    pub(super) fn compact_without_model(
        &mut self,
        trigger: &str,
        continue_work: bool,
        model: &str,
        analysis: Option<&str>,
    ) -> CompactInfo {
        let clip = |t: &str, max: usize| {
            let t = t.trim();
            if t.chars().count() > max {
                format!("{}…", t.chars().take(max).collect::<String>())
            } else {
                t.to_string()
            }
        };
        let points = self.prompt_points();
        // The person's requests come with every summary, this note included (install_summary).
        let mut note = String::from(
            "The conversation could not be summarized, so this note was written without the model: earlier \
             messages are gone. Re-read any file you need before you change it.\n",
        );
        let changed = points.first().map(|p| p.changed_files.clone()).unwrap_or_default();
        if !changed.is_empty() {
            note.push_str("\nFiles changed in this session:\n");
            for f in &changed {
                note.push_str(&format!("- {}\n", f.display()));
            }
        }
        let todos: Vec<String> = self
            .shared
            .tool_ctx
            .todos
            .lock()
            .unwrap()
            .iter()
            .filter_map(|t| {
                let status = t.get("status").and_then(Value::as_str).unwrap_or("pending");
                let content = t.get("content").and_then(Value::as_str).unwrap_or("");
                (!content.is_empty()).then(|| format!("[{status}] {content}"))
            })
            .collect();
        if !todos.is_empty() {
            note.push_str("\nTask list:\n");
            for t in &todos {
                note.push_str(&format!("- {t}\n"));
            }
        }
        let last = self.state.messages.iter().rev().find_map(|m| {
            let t = m.text();
            (m.role == kodact_types::Role::Assistant && !t.trim().is_empty()).then_some(t)
        });
        if let Some(t) = last {
            note.push_str(&format!("\nThe last thing you wrote before this:\n{}\n", clip(&t, 2_000)));
        }
        if let Some(a) = analysis.filter(|a| !a.trim().is_empty()) {
            let room = self.context_window(model) / 20;
            let room = usize::try_from(room.saturating_mul(kodact_compact::BYTES_PER_TOKEN as u64))
                .unwrap_or(usize::MAX)
                .clamp(4_000, 40_000);
            note.push_str(&format!(
                "\nYour analysis of the conversation, from a summary attempt the output limit cut off:\n{}\n",
                handback::fitted(a, room)
            ));
        }
        self.system_event("compact_fallback", json!({"trigger": trigger}));
        self.install_summary(trigger, note, continue_work, model)
    }
}
