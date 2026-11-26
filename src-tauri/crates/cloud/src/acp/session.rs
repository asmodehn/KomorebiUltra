//! Pure decisions for a persistent ACP session. No process, no I/O.
//!
//! A live agent session has a stable part (the persona installed once at
//! `session/new`) and a volatile part (window/screen context and the new user
//! turn). The stable part is compared; the volatile part is re-rendered every
//! turn. Only user messages cross the boundary: assistant replies and
//! tool-result system messages were produced inside the agent, so replaying
//! them as prompts would duplicate them.

use komorebi_router::{ChatMessage, Role};

/// A stable-prefix / volatile-tail view of the conversation.
pub struct Split<'a> {
    /// First leading system message; set once per session.
    pub persona: &'a str,
    /// Remaining leading system messages; fresh on every turn.
    pub context: &'a [ChatMessage],
    /// Everything from the first non-system message onwards.
    pub history: &'a [ChatMessage],
}

/// The first system message is the persona, any further leading system
/// messages are this turn's context, and the rest is history. A system
/// message *inside* history (a tool result from the old tool loop) stays
/// there and is ignored by [`outbound`].
pub fn split(messages: &[ChatMessage]) -> Split<'_> {
    let lead = messages
        .iter()
        .take_while(|m| m.role == Role::System)
        .count();
    let after_persona = usize::from(lead > 0);
    let persona = messages
        .first()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.as_str())
        .unwrap_or("");
    Split {
        persona,
        context: &messages[after_persona..lead],
        history: &messages[lead..],
    }
}

fn same(a: &ChatMessage, b: &ChatMessage) -> bool {
    a.role == b.role && a.content == b.content
}

/// The user turns the agent has not yet seen, in order. Everything else
/// belongs to the agent's own session and is never sent back as a prompt.
pub fn outbound(history: &[ChatMessage]) -> Vec<ChatMessage> {
    history
        .iter()
        .filter(|m| m.role == Role::User)
        .cloned()
        .collect()
}

/// What a persistent session can do with the current conversation.
#[derive(Debug, PartialEq)]
pub enum HistoryDelta {
    /// Only these user turns are new.
    New(Vec<ChatMessage>),
    /// No new turns. Context may still need a turn of its own.
    None,
    /// The sent prefix broke; a new session must replay the history.
    Restart,
}

/// Compare the user-only history with what the live session has already
/// seen. A shorter history or a rewritten prefix cannot be repaired by a
/// delta: restarting is the only safe answer.
pub fn delta(history: &[ChatMessage], sent: &[ChatMessage]) -> HistoryDelta {
    let now = outbound(history);
    if now.len() < sent.len()
        || !now
            .iter()
            .take(sent.len())
            .zip(sent)
            .all(|(a, b)| same(a, b))
    {
        return HistoryDelta::Restart;
    }
    if now.len() == sent.len() {
        HistoryDelta::None
    } else {
        HistoryDelta::New(now[sent.len()..].to_vec())
    }
}

/// Context first, then the turn. Nothing here is cached: the context block
/// is volatile by definition and must be rendered afresh every time.
pub fn render(prompt: &str, context: &[ChatMessage]) -> String {
    if context.is_empty() {
        return prompt.to_string();
    }
    let mut out = String::new();
    for message in context {
        out.push_str(message.content.trim_end());
        out.push_str("\n\n");
    }
    out.push_str(prompt);
    out
}

/// What the caller has to do this turn. `context` is always present, even
/// on a delta, because it changes while the conversation does not.
#[derive(Debug, PartialEq)]
pub enum Plan {
    Continue {
        new: Vec<ChatMessage>,
        context: Vec<ChatMessage>,
    },
    Restart {
        persona: String,
        replay: Vec<ChatMessage>,
        context: Vec<ChatMessage>,
    },
}

/// The bookkeeping a long-lived child process needs. Kept separate from
/// the process itself so every decision is unit-testable.
#[derive(Debug, Clone)]
pub struct Session {
    persona: String,
    sent: Vec<ChatMessage>,
}

impl Session {
    pub fn new(persona: impl Into<String>) -> Self {
        Self {
            persona: persona.into(),
            sent: Vec::new(),
        }
    }

    pub fn persona(&self) -> &str {
        &self.persona
    }

    /// The user turns this session has already been given.
    pub fn sent(&self) -> &[ChatMessage] {
        &self.sent
    }

    pub fn plan(&self, messages: &[ChatMessage]) -> Plan {
        let view = split(messages);
        let context = view.context.to_vec();
        if view.persona != self.persona {
            return Plan::Restart {
                persona: view.persona.to_string(),
                replay: outbound(view.history),
                context,
            };
        }
        match delta(view.history, &self.sent) {
            HistoryDelta::New(new) => Plan::Continue { new, context },
            HistoryDelta::None => Plan::Continue {
                new: Vec::new(),
                context,
            },
            HistoryDelta::Restart => Plan::Restart {
                persona: view.persona.to_string(),
                replay: outbound(view.history),
                context,
            },
        }
    }

    /// Record that the planned prompts have been delivered. Call after the
    /// agent has accepted them, not before.
    pub fn commit(&mut self, messages: &[ChatMessage]) {
        self.sent = outbound(split(messages).history);
    }
}

#[cfg(test)]
mod tests {
    //! Test set authored from the A1 spec by a fresh context; transcribed verbatim.
    //! The step-6 pin run (OLD assertions) used scaffold-only versions of these
    //! tests, which passed 6/6 before the flip.
    use super::*;

    type SplitRow<'a> = (
        Vec<ChatMessage>,
        &'a str,
        Vec<ChatMessage>,
        Vec<ChatMessage>,
    );

    /// Given a slice whose leading System block is followed by conversation,
    /// with an optional System message after history starts, and given a slice
    /// with no leading System / with only Systems — When `split(messages)` —
    /// Then `persona` is the first leading System content or `""`, `context`
    /// is the remaining leading Systems, `history` is everything from the
    /// first non-System onward, and a late System stays in history.
    /// Retained: same first-System/context convention as `flatten` and the
    /// existing `turn_text` tests.
    #[test]
    fn split_partitions_the_leading_system_block() {
        let rows: Vec<SplitRow<'_>> = vec![
            (
                vec![
                    ChatMessage::system("persona"),
                    ChatMessage::system("context"),
                    ChatMessage::user("hi"),
                ],
                "persona",
                vec![ChatMessage::system("context")],
                vec![ChatMessage::user("hi")],
            ),
            (
                vec![
                    ChatMessage::system("persona"),
                    ChatMessage::system("context"),
                    ChatMessage::user("hi"),
                    ChatMessage::assistant("hello"),
                    ChatMessage::system("tool result"),
                    ChatMessage::user("again"),
                ],
                "persona",
                vec![ChatMessage::system("context")],
                vec![
                    ChatMessage::user("hi"),
                    ChatMessage::assistant("hello"),
                    ChatMessage::system("tool result"),
                    ChatMessage::user("again"),
                ],
            ),
            (
                vec![ChatMessage::user("hi"), ChatMessage::assistant("hello")],
                "",
                vec![],
                vec![ChatMessage::user("hi"), ChatMessage::assistant("hello")],
            ),
            (
                vec![
                    ChatMessage::system("persona"),
                    ChatMessage::system("context"),
                ],
                "persona",
                vec![ChatMessage::system("context")],
                vec![],
            ),
        ];
        for (messages, expected_persona, expected_context, expected_history) in rows {
            let v = split(&messages);
            assert_eq!(v.persona, expected_persona);
            assert_eq!(v.context.len(), expected_context.len());
            for (i, c) in expected_context.iter().enumerate() {
                assert_eq!(v.context[i].content, c.content);
                assert_eq!(v.context[i].role, Role::System);
            }
            assert_eq!(v.history.len(), expected_history.len());
            for (i, m) in expected_history.iter().enumerate() {
                assert_eq!(v.history[i].role, m.role);
                assert_eq!(v.history[i].content, m.content);
            }
        }
    }

    /// Given a history containing User, Assistant and System messages — When
    /// `outbound(history)` — Then only User messages are returned, in order,
    /// with content unchanged; Assistant replies and System messages are
    /// never returned. Retained: the per-turn path's "earlier turns stay in
    /// the agent session" rule.
    #[test]
    fn outbound_keeps_only_user_turns_in_order() {
        let rows: Vec<(Vec<ChatMessage>, Vec<ChatMessage>)> = vec![
            (
                vec![
                    ChatMessage::user("hi"),
                    ChatMessage::assistant("hello"),
                    ChatMessage::user("again"),
                ],
                vec![ChatMessage::user("hi"), ChatMessage::user("again")],
            ),
            (
                vec![
                    ChatMessage::system("tool result"),
                    ChatMessage::assistant("hello"),
                    ChatMessage::user("again"),
                ],
                vec![ChatMessage::user("again")],
            ),
            (vec![ChatMessage::assistant("hello")], vec![]),
            (
                vec![ChatMessage::user("a"), ChatMessage::user("b")],
                vec![ChatMessage::user("a"), ChatMessage::user("b")],
            ),
        ];
        for (history, expected) in rows {
            let out = outbound(&history);
            assert_eq!(out.len(), expected.len());
            for (i, m) in expected.iter().enumerate() {
                assert_eq!(out[i].role, Role::User);
                assert_eq!(out[i].content, m.content);
            }
        }
    }

    /// Given a history whose sent prefix is recorded in `sent` — When
    /// `delta(history, sent)` — Then the result is `New` carrying exactly the
    /// user turns after that prefix, or `None` when the user-only history
    /// equals `sent`; changed Assistant/System messages do not affect the
    /// comparison because neither is ever sent.
    #[test]
    fn delta_emits_only_the_unsent_user_suffix() {
        let new_rows: Vec<(Vec<ChatMessage>, Vec<ChatMessage>)> = vec![
            (
                vec![
                    ChatMessage::user("hi"),
                    ChatMessage::assistant("hello"),
                    ChatMessage::user("again"),
                ],
                vec![ChatMessage::user("hi")],
            ),
            (
                vec![
                    ChatMessage::user("hi"),
                    ChatMessage::system("tool result"),
                    ChatMessage::user("again"),
                ],
                vec![ChatMessage::user("hi")],
            ),
        ];
        for (history, sent) in new_rows {
            match delta(&history, &sent) {
                HistoryDelta::New(new) => {
                    assert_eq!(new.len(), 1);
                    assert_eq!(new[0].role, Role::User);
                    assert_eq!(new[0].content, "again");
                }
                _ => panic!("expected New with the unsent user turn"),
            }
        }
        let none_rows: Vec<(Vec<ChatMessage>, Vec<ChatMessage>)> = vec![
            (
                vec![ChatMessage::user("hi"), ChatMessage::assistant("changed")],
                vec![ChatMessage::user("hi")],
            ),
            (
                vec![ChatMessage::user("hi"), ChatMessage::user("again")],
                vec![ChatMessage::user("hi"), ChatMessage::user("again")],
            ),
            (vec![], vec![]),
        ];
        for (history, sent) in none_rows {
            assert!(matches!(delta(&history, &sent), HistoryDelta::None));
        }
    }

    /// Given a recorded sent prefix longer than the current user-only history
    /// or no longer a prefix of it — When `delta(history, sent)` — Then
    /// `Restart`, never `New` or `None`.
    #[test]
    fn delta_restarts_on_shorter_or_rewritten_prefix() {
        let rows: Vec<(Vec<ChatMessage>, Vec<ChatMessage>)> = vec![
            (
                vec![ChatMessage::user("hi")],
                vec![ChatMessage::user("hi"), ChatMessage::user("again")],
            ),
            (
                vec![ChatMessage::user("hi"), ChatMessage::user("other")],
                vec![ChatMessage::user("hi"), ChatMessage::user("again")],
            ),
            (
                vec![ChatMessage::assistant("hello")],
                vec![ChatMessage::user("hi")],
            ),
            (
                vec![ChatMessage::user("other")],
                vec![ChatMessage::user("hi")],
            ),
        ];
        for (history, sent) in rows {
            assert!(matches!(delta(&history, &sent), HistoryDelta::Restart));
        }
    }

    /// Given a prompt and a context list — When `render(prompt, context)` —
    /// Then empty context yields the prompt verbatim; otherwise each context
    /// content with trailing whitespace trimmed, followed by two newlines,
    /// in order, then the prompt. Retained: context is volatile and
    /// re-rendered (T6), never cached.
    #[test]
    fn render_verbatim_and_context_trailing_trim() {
        let rows: Vec<(&str, Vec<ChatMessage>, &str)> = vec![
            ("What time is it?", vec![], "What time is it?"),
            ("prompt\n", vec![], "prompt\n"),
            (
                "go",
                vec![
                    ChatMessage::system("ctx one  \n"),
                    ChatMessage::system("ctx two\t"),
                ],
                "ctx one\n\nctx two\n\ngo",
            ),
            (
                "go",
                vec![ChatMessage::system("  ctx one  \n")],
                "  ctx one\n\ngo",
            ),
            (
                "prompt\n",
                vec![ChatMessage::system("ctx one  \n")],
                "ctx one\n\nprompt\n",
            ),
        ];
        for (prompt, context, expected) in rows {
            assert_eq!(render(prompt, &context), expected);
        }
    }

    /// Given the same prompt rendered with two different context lists — When
    /// `render` is called repeatedly — Then each call uses the context passed
    /// to that call; nothing is cached. Retained: spec clause 4's "Nothing
    /// is cached".
    #[test]
    fn render_recomputes_context_on_every_call() {
        let ctx_old = vec![ChatMessage::system("old ")];
        let ctx_new = vec![ChatMessage::system("new ")];
        assert_eq!(render("go", &ctx_old), "old\n\ngo");
        assert_eq!(render("go", &ctx_new), "new\n\ngo");
        assert_eq!(render("go", &ctx_old), "old\n\ngo");
    }

    /// Given a session with persona `"persona"` and an empty sent prefix —
    /// When `plan` is called on a same-persona, grown history and `commit`
    /// records it — Then `Continue { new, context }` carries only new user
    /// turns (possibly empty) and always carries the current volatile
    /// context; `commit` records the user-only history as the new `sent`;
    /// `persona()`/`sent()` expose recorded values. Retained: no process I/O,
    /// no wiring — decisions only. Added rows: planning never commits and
    /// never caches context, so a turn that fails before acceptance leaves
    /// the recorded prefix unchanged and the next plan asks again.
    #[test]
    fn session_plan_continue_and_commit() {
        let m1 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("context"),
            ChatMessage::user("hi"),
        ];
        let m2 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("context"),
            ChatMessage::user("hi"),
            ChatMessage::assistant("hello"),
            ChatMessage::user("again"),
        ];
        let m3 = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("context"),
            ChatMessage::user("hi"),
            ChatMessage::assistant("hello"),
            ChatMessage::user("again"),
            ChatMessage::system("tool result"),
            ChatMessage::assistant("polished"),
        ];
        let mut s = Session::new("persona");
        assert_eq!(s.persona(), "persona");
        assert!(s.sent().is_empty());

        match s.plan(&m1) {
            Plan::Continue { new, context } => {
                assert_eq!(new.len(), 1);
                assert_eq!(new[0].content, "hi");
                assert_eq!(new[0].role, Role::User);
                assert_eq!(context.len(), 1);
                assert_eq!(context[0].content, "context");
            }
            _ => panic!("expected Continue"),
        }
        s.commit(&m1);
        assert_eq!(s.sent().len(), 1);
        assert_eq!(s.sent()[0].role, Role::User);
        assert_eq!(s.sent()[0].content, "hi");
        assert_eq!(s.persona(), "persona");

        match s.plan(&m2) {
            Plan::Continue { new, context } => {
                assert_eq!(new.len(), 1);
                assert_eq!(new[0].content, "again");
                assert_eq!(new[0].role, Role::User);
                assert_eq!(context.len(), 1);
                assert_eq!(context[0].content, "context");
            }
            _ => panic!("expected Continue"),
        }
        s.commit(&m2);
        assert_eq!(s.sent().len(), 2);
        assert_eq!(s.sent()[1].content, "again");

        match s.plan(&m3) {
            Plan::Continue { new, context } => {
                assert!(new.is_empty());
                assert_eq!(context.len(), 1);
                assert_eq!(context[0].content, "context");
            }
            _ => panic!("expected Continue"),
        }

        // added row (A3): a plan is not a commit. Same prefix, two different
        // volatile contexts, one unsent user turn; no delivery is recorded
        // until commit is called explicitly.
        let mut pending = Session::new("persona");
        pending.commit(&m1); // sent = ["hi"]
        let before_a = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("context A"),
            ChatMessage::user("hi"),
            ChatMessage::user("again"),
        ];
        let before_b = vec![
            ChatMessage::system("persona"),
            ChatMessage::system("context B"),
            ChatMessage::user("hi"),
            ChatMessage::user("again"),
        ];
        match pending.plan(&before_a) {
            Plan::Continue { new, context } => {
                assert_eq!(new, vec![ChatMessage::user("again")]);
                assert_eq!(context.len(), 1);
                assert_eq!(context[0].content, "context A");
            }
            _ => panic!("expected Continue on first pre-commit plan"),
        }
        match pending.plan(&before_b) {
            Plan::Continue { new, context } => {
                assert_eq!(new, vec![ChatMessage::user("again")]);
                assert_eq!(context.len(), 1);
                assert_eq!(context[0].content, "context B");
            }
            _ => panic!("expected Continue on second pre-commit plan"),
        }
        assert_eq!(pending.sent(), &[ChatMessage::user("hi")]);
        pending.commit(&before_b);
        assert_eq!(
            pending.sent(),
            &[ChatMessage::user("hi"), ChatMessage::user("again")]
        );
    }

    /// Given a recorded persona/sent prefix and a new transcript — When
    /// `plan` sees a changed persona, or a shorter/rewritten sent prefix —
    /// Then `Restart { persona, replay, context }` with the new persona, the
    /// full user-only history as `replay`, and the current context.
    /// Retained: unchanged persona + grown history stays `Continue` (T7).
    #[test]
    fn session_plan_restart_on_persona_change_and_broken_prefix() {
        let rows: Vec<(Session, Vec<ChatMessage>, &str, Vec<ChatMessage>)> = {
            let committed = {
                let mut s = Session::new("persona");
                s.commit(&[
                    ChatMessage::system("persona"),
                    ChatMessage::system("context"),
                    ChatMessage::user("hi"),
                    ChatMessage::assistant("hello"),
                    ChatMessage::user("again"),
                ]);
                s
            };
            vec![
                (
                    Session::new("persona"),
                    vec![
                        ChatMessage::system("new persona"),
                        ChatMessage::system("context"),
                        ChatMessage::user("hi"),
                        ChatMessage::assistant("hello"),
                        ChatMessage::user("again"),
                    ],
                    "new persona",
                    vec![ChatMessage::user("hi"), ChatMessage::user("again")],
                ),
                (
                    committed.clone(),
                    vec![
                        ChatMessage::system("persona"),
                        ChatMessage::system("context"),
                        ChatMessage::user("hi"),
                    ],
                    "persona",
                    vec![ChatMessage::user("hi")],
                ),
                (
                    committed,
                    vec![
                        ChatMessage::system("persona"),
                        ChatMessage::system("context"),
                        ChatMessage::user("hi"),
                        ChatMessage::user("other"),
                    ],
                    "persona",
                    vec![ChatMessage::user("hi"), ChatMessage::user("other")],
                ),
            ]
        };
        for (s, messages, expected_persona, expected_replay) in rows {
            match s.plan(&messages) {
                Plan::Restart {
                    persona,
                    replay,
                    context,
                } => {
                    assert_eq!(persona, expected_persona);
                    assert_eq!(replay.len(), expected_replay.len());
                    for (i, m) in expected_replay.iter().enumerate() {
                        assert_eq!(replay[i].role, Role::User);
                        assert_eq!(replay[i].content, m.content);
                    }
                    assert_eq!(context.len(), 1);
                    assert_eq!(context[0].content, "context");
                }
                _ => panic!("expected Restart"),
            }
        }
    }

    /// Given two message vectors — When compared with `assert_eq!`/
    /// `assert_ne!` — Then equal role+content vectors compare equal and
    /// differing content or role compare unequal, so callers can compare
    /// message vectors. Retained: existing derives `Debug, Clone,
    /// Serialize, Deserialize` and `Role`'s `PartialEq, Eq` must remain.
    #[test]
    fn chat_message_derives_partial_eq() {
        assert_eq!(vec![ChatMessage::user("hi")], vec![ChatMessage::user("hi")]);
        assert_ne!(
            vec![ChatMessage::user("hi")],
            vec![ChatMessage::user("bye")]
        );
        assert_ne!(
            vec![ChatMessage::user("hi")],
            vec![ChatMessage::assistant("hi")]
        );
    }
}
