//! Conversación con memoria: arma el prompt (memoria relevante + historial), llama al LLM con respaldo y guarda el turno.

use crate::store::Store;
use jarvis_core::error::LlmError;
use jarvis_core::lang::Lang;
use jarvis_core::llm::{ChatMessage, ChatOptions, FallbackLlm};
use jarvis_core::memory::{bm25, extract_fact, tokenize};
use serde::Serialize;
use std::sync::Arc;

const HISTORY: i64 = 12;
const MEMORY_SCAN: i64 = 300;
const MEMORY_HITS: usize = 8;

pub struct Chat {
    llm: Arc<FallbackLlm>,
    store: Arc<dyn Store>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatReply {
    pub reply: String,
    pub provider: String,
    pub language: &'static str,
    #[serde(rename = "memorySaved")]
    pub memory_saved: bool,
}

fn system_prompt(lang: Lang, memories: &str) -> ChatMessage {
    let mut p = match lang {
        Lang::Es => "Eres JARVIS, un asistente de voz personal. Responde de forma breve, natural y directa, como para ser leído en voz alta. No uses markdown ni listas. Responde en español, salvo que el usuario cambie de idioma.".to_string(),
        Lang::En => "You are JARVIS, a personal voice assistant. Reply briefly, naturally and directly, as if read aloud. No markdown or lists. Answer in English unless the user switches language.".to_string(),
    };
    if !memories.is_empty() {
        p.push_str(&format!(
            "\n\nMemoria relevante del usuario:\n{memories}\nUsa esta memoria cuando sea pertinente, pero no la menciones como una base de datos."
        ));
    }
    p.push_str("\nNo inventes recuerdos que no estén presentes.");
    ChatMessage::system(p)
}

impl Chat {
    pub fn new(llm: Arc<FallbackLlm>, store: Arc<dyn Store>) -> Self {
        Self { llm, store }
    }

    pub fn store_enabled(&self) -> bool {
        self.store.enabled()
    }

    pub async fn store_ping(&self) -> bool {
        self.store.ping().await
    }

    async fn remember(&self, user: &str, text: &str) -> bool {
        let Some((key, value)) = extract_fact(text) else { return false };
        match self.store.upsert_memory(user, &key, &value).await {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("no se pudo guardar la memoria: {e}");
                false
            }
        }
    }

    async fn relevant_memories(&self, user: &str, query: &str) -> String {
        let rows = self.store.list_memories(user, MEMORY_SCAN).await.unwrap_or_default();
        let docs: Vec<Vec<String>> = rows.iter().map(|r| tokenize(&format!("{} {}", r.key, r.value))).collect();
        bm25(&tokenize(query), &docs).into_iter().take(MEMORY_HITS).map(|(i, _)| format!("- {}: {}", rows[i].key, rows[i].value)).collect::<Vec<_>>().join("\n")
    }

    pub async fn all_memories(&self, user: &str) -> String {
        self.store.list_memories(user, 100).await.unwrap_or_default().iter().map(|m| format!("- {}: {}", m.key, m.value)).collect::<Vec<_>>().join("\n")
    }

    async fn prepare(&self, user: &str, text: &str) -> (Lang, Vec<ChatMessage>, bool) {
        let saved = self.remember(user, text).await;
        let lang = Lang::detect(text);
        let memories = self.relevant_memories(user, text).await;
        let history = self.store.recent_messages(user, HISTORY).await.unwrap_or_default();
        let mut msgs = vec![system_prompt(lang, &memories)];
        msgs.extend(history.into_iter().map(|m| if m.role == "assistant" { ChatMessage::assistant(m.content) } else { ChatMessage::user(m.content) }));
        msgs.push(ChatMessage::user(text));
        (lang, msgs, saved)
    }

    async fn persist(&self, user: &str, text: &str, reply: &str) {
        if reply.trim().is_empty() {
            return;
        }
        for (role, content) in [("user", text), ("assistant", reply)] {
            if let Err(e) = self.store.save_message(user, role, content).await {
                tracing::warn!("no se pudo guardar el mensaje: {e}");
            }
        }
    }

    pub async fn reply(&self, user: &str, text: &str) -> Result<ChatReply, LlmError> {
        let (lang, msgs, memory_saved) = self.prepare(user, text).await;
        let (c, provider) = self.llm.complete_named(&msgs, &[], &ChatOptions { max_tokens: 400 }).await?;
        self.persist(user, text, &c.text).await;
        Ok(ChatReply { reply: c.text, provider, language: lang.code(), memory_saved })
    }

    pub async fn reply_stream(&self, user: &str, text: &str, on_delta: &mut (dyn FnMut(String) + Send)) -> Result<ChatReply, LlmError> {
        let (lang, msgs, memory_saved) = self.prepare(user, text).await;
        let (full, provider) = self.llm.stream_named(&msgs, &ChatOptions { max_tokens: 400 }, on_delta).await?;
        self.persist(user, text, &full).await;
        Ok(ChatReply { reply: full, provider, language: lang.code(), memory_saved })
    }
}
