//! `--prompt-suggestions`: after a turn, one short model call predicts what the person will type
//! next, for a host to offer as a one-key reply.

use kodact_types::{ContentBlock, Message, MessagesRequest, Role, SystemBlock};

const SUGGEST_PROMPT: &str = "You predict the next message the user will send to a coding agent, from the \
conversation so far. Reply with only that message, in the user's own voice, as they would type it: short (under \
15 words), concrete, and a natural next step from where the conversation stands (\"run the tests\", \"commit \
it\", \"now do the same for the parser\"). If no next message is likely (the conversation is too short to tell, or \
the work is over), reply with exactly NONE.";

/// The part of the conversation the prediction reads: the last messages, cut to this many chars.
const CONTEXT_CHARS: usize = 12_000;

/// The predicted next prompt, or `None` when the conversation is too short, the model sees none,
/// or the call fails (a suggestion is never worth an error).
pub async fn next_prompt(engine: &kodact_engine::Engine) -> Option<String> {
    let messages = &engine.state.messages;
    // A conversation with no answer yet has nothing to follow on from.
    let replied = messages.iter().any(|m| {
        m.role == Role::Assistant
            && m.content.iter().any(|b| matches!(b, ContentBlock::Text { text, .. } if !text.trim().is_empty()))
    });
    if !replied {
        return None;
    }
    let mut context = crate::goal::evaluator_transcript(messages);
    if context.len() > CONTEXT_CHARS {
        let mut cut = context.len() - CONTEXT_CHARS;
        while !context.is_char_boundary(cut) {
            cut += 1;
        }
        context = format!("[earlier conversation left out]\n{}", &context[cut..]);
    }
    let req = MessagesRequest {
        model: engine.handle().model(),
        max_tokens: 1_024,
        messages: vec![Message::user(vec![ContentBlock::text(format!(
            "Conversation so far:\n{context}\n\nThe user's next message:"
        ))])],
        system: vec![SystemBlock::text(SUGGEST_PROMPT)],
        tools: vec![],
        tool_choice: None,
        thinking: None,
        temperature: None,
        metadata: None,
        output_config: None,
        speed: None,
        stream: true,
        betas: vec![],
        carry_reasoning: false,
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let provider = engine.provider();
    let call = kodact_api::complete(provider.as_ref(), req, &cancel);
    let msg = tokio::time::timeout(std::time::Duration::from_secs(60), call).await.ok()?.ok()?;
    let text: String = msg.content.iter().filter_map(|b| b.as_text()).collect::<Vec<_>>().join("");
    clean(&text)
}

/// The model's answer as a prompt to offer: one line, unquoted, not NONE, not a paragraph.
fn clean(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.trim_matches(|c| matches!(c, '"' | '\'' | '`' | '“' | '”')).trim();
    if line.is_empty()
        || line.eq_ignore_ascii_case("none")
        || line.eq_ignore_ascii_case("none.")
        || line.chars().count() > 200
    {
        return None;
    }
    Some(line.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn answers_are_cleaned_or_dropped() {
        assert_eq!(super::clean("\"run the tests\"\n").as_deref(), Some("run the tests"));
        assert_eq!(super::clean("\n  commit it  \nextra"), Some("commit it".into()));
        assert_eq!(super::clean("NONE"), None);
        assert_eq!(super::clean("   "), None);
        assert_eq!(super::clean(&"x".repeat(201)), None);
    }
}
