//! Clientes de LLM con tool-calling: Groq y servidores locales (API compatible con OpenAI) y Gemini,
//! con respaldo automático entre ellos.

use crate::config::Config;
use crate::error::LlmError;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// Tipo de una imagen en base64 según sus primeros bytes (las capturas de pantalla son PNG; las fotos, JPEG).
pub fn image_mime(b64: &str) -> &'static str {
    if b64.starts_with("/9j/") {
        "image/jpeg"
    } else if b64.starts_with("UklGR") {
        "image/webp"
    } else {
        "image/png"
    }
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    /// Imágenes PNG en base64 (para los modelos con visión).
    pub images: Vec<String>,
}

impl ChatMessage {
    fn base(role: Role, content: impl Into<String>) -> Self {
        Self { role, content: content.into(), tool_calls: vec![], tool_call_id: None, tool_name: None, images: vec![] }
    }
    pub fn system(content: impl Into<String>) -> Self {
        Self::base(Role::System, content)
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self::base(Role::User, content)
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::base(Role::Assistant, content)
    }
    pub fn assistant_calls(content: impl Into<String>, calls: Vec<ToolCall>) -> Self {
        Self { tool_calls: calls, ..Self::base(Role::Assistant, content) }
    }
    pub fn tool(call: &ToolCall, content: impl Into<String>) -> Self {
        Self { tool_call_id: Some(call.id.clone()), tool_name: Some(call.name.clone()), ..Self::base(Role::Tool, content) }
    }
    pub fn user_with_images(content: impl Into<String>, images: Vec<String>) -> Self {
        Self { images, ..Self::base(Role::User, content) }
    }
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema del objeto de parámetros.
    pub parameters: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Completion {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
}

#[derive(Debug, Clone)]
pub struct ChatOptions {
    pub max_tokens: u32,
}

impl Default for ChatOptions {
    fn default() -> Self {
        Self { max_tokens: 500 }
    }
}

#[async_trait]
pub trait LlmProvider: Send + Sync {
    fn name(&self) -> &str;

    /// Proveedor que respondió por última vez (solo lo implementa la cadena de respaldo).
    fn last_used(&self) -> Option<String> {
        None
    }

    async fn complete(&self, messages: &[ChatMessage], tools: &[ToolSpec], opts: &ChatOptions) -> Result<Completion, LlmError>;

    /// Genera texto y entrega cada trozo en cuanto llega. Por defecto, entrega todo de una vez.
    async fn stream(&self, messages: &[ChatMessage], opts: &ChatOptions, on_delta: &mut (dyn FnMut(String) + Send)) -> Result<String, LlmError> {
        let c = self.complete(messages, &[], opts).await?;
        on_delta(c.text.clone());
        Ok(c.text)
    }
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(45)).connect_timeout(Duration::from_secs(10)).build().expect("cliente HTTP")
}

async fn check(resp: reqwest::Response) -> Result<reqwest::Response, LlmError> {
    let status = resp.status();
    if status.as_u16() == 429 {
        return Err(LlmError::RateLimited);
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(LlmError::Http { status: status.as_u16(), body: body.chars().take(300).collect() });
    }
    Ok(resp)
}

// ───────────────────────── API compatible con OpenAI (Groq, Ollama, llama.cpp...) ─────────────────────────

pub struct OpenAiCompatible {
    name: String,
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
    /// Groq acepta `reasoning_effort`; los servidores locales pueden rechazarlo.
    reasoning_effort: bool,
}

impl OpenAiCompatible {
    pub fn groq(base_url: &str, api_key: &str, model: &str) -> Self {
        Self {
            name: "groq".into(),
            client: http_client(),
            base_url: base_url.trim_end_matches('/').into(),
            api_key: Some(api_key.into()),
            model: model.into(),
            reasoning_effort: true,
        }
    }

    pub fn local(base_url: &str, model: &str) -> Self {
        let base = base_url.trim_end_matches('/');
        let base_url = if base.ends_with("/v1") { base.to_string() } else { format!("{base}/v1") };
        Self { name: "local".into(), client: http_client(), base_url, api_key: None, model: model.into(), reasoning_effort: false }
    }

    fn message_json(m: &ChatMessage) -> Value {
        match m.role {
            Role::System => json!({"role": "system", "content": m.content}),
            Role::User if !m.images.is_empty() => {
                let mut parts = vec![json!({"type": "text", "text": m.content})];
                for img in &m.images {
                    parts.push(json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{img}", image_mime(img))}}));
                }
                json!({"role": "user", "content": parts})
            }
            Role::User => json!({"role": "user", "content": m.content}),
            Role::Assistant if !m.tool_calls.is_empty() => json!({
                "role": "assistant",
                "content": if m.content.is_empty() { Value::Null } else { json!(m.content) },
                "tool_calls": m.tool_calls.iter().map(|c| json!({
                    "id": c.id, "type": "function",
                    "function": {"name": c.name, "arguments": c.arguments.to_string()}
                })).collect::<Vec<_>>(),
            }),
            Role::Assistant => json!({"role": "assistant", "content": m.content}),
            Role::Tool => json!({"role": "tool", "tool_call_id": m.tool_call_id, "content": m.content}),
        }
    }

    fn body(&self, messages: &[ChatMessage], tools: &[ToolSpec], opts: &ChatOptions, stream: bool) -> Value {
        let mut body = json!({
            "model": self.model,
            "messages": messages.iter().map(Self::message_json).collect::<Vec<_>>(),
            "max_tokens": opts.max_tokens,
            "stream": stream,
        });
        if self.reasoning_effort {
            body["reasoning_effort"] = json!("low");
        }
        if !tools.is_empty() {
            body["tools"] = json!(tools
                .iter()
                .map(|t| json!({"type": "function", "function": {
                    "name": t.name, "description": t.description, "parameters": t.parameters}}))
                .collect::<Vec<_>>());
            body["tool_choice"] = json!("auto");
        }
        body
    }

    fn post(&self, body: &Value) -> reqwest::RequestBuilder {
        let mut req = self.client.post(format!("{}/chat/completions", self.base_url)).json(body);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        req
    }
}

#[async_trait]
impl LlmProvider for OpenAiCompatible {
    fn name(&self) -> &str {
        &self.name
    }

    async fn complete(&self, messages: &[ChatMessage], tools: &[ToolSpec], opts: &ChatOptions) -> Result<Completion, LlmError> {
        let resp = check(self.post(&self.body(messages, tools, opts, false)).send().await?).await?;
        let data: Value = resp.json().await.map_err(|e| LlmError::Parse(e.to_string()))?;
        let msg = data.pointer("/choices/0/message").ok_or_else(|| LlmError::Parse("falta choices[0].message".into()))?;
        let text = msg.get("content").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let tool_calls = msg
            .get("tool_calls")
            .and_then(Value::as_array)
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|c| {
                        let f = c.get("function")?;
                        let args = f.get("arguments").and_then(Value::as_str).unwrap_or("{}");
                        Some(ToolCall {
                            id: c.get("id").and_then(Value::as_str).unwrap_or("call").to_string(),
                            name: f.get("name")?.as_str()?.to_string(),
                            arguments: serde_json::from_str(args).unwrap_or_else(|_| json!({})),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Completion { text, tool_calls })
    }

    async fn stream(&self, messages: &[ChatMessage], opts: &ChatOptions, on_delta: &mut (dyn FnMut(String) + Send)) -> Result<String, LlmError> {
        let resp = check(self.post(&self.body(messages, &[], opts, true)).send().await?).await?;
        let mut stream = resp.bytes_stream();
        let (mut buffer, mut full) = (String::new(), String::new());
        while let Some(chunk) = stream.next().await {
            buffer.push_str(&String::from_utf8_lossy(&chunk?));
            while let Some(pos) = buffer.find('\n') {
                let line: String = buffer.drain(..=pos).collect();
                let Some(payload) = line.trim().strip_prefix("data:") else { continue };
                let payload = payload.trim();
                if payload == "[DONE]" {
                    return Ok(full.trim().to_string());
                }
                if let Ok(v) = serde_json::from_str::<Value>(payload) {
                    if let Some(delta) = v.pointer("/choices/0/delta/content").and_then(Value::as_str) {
                        if !delta.is_empty() {
                            full.push_str(delta);
                            on_delta(delta.to_string());
                        }
                    }
                }
            }
        }
        Ok(full.trim().to_string())
    }
}

// ───────────────────────── Gemini ─────────────────────────

pub struct Gemini {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
}

impl Gemini {
    pub fn new(base_url: &str, api_key: &str, model: &str) -> Self {
        Self { client: http_client(), base_url: base_url.trim_end_matches('/').into(), api_key: api_key.into(), model: model.into() }
    }

    fn contents(messages: &[ChatMessage]) -> (Option<String>, Vec<Value>) {
        let system = messages.iter().find(|m| m.role == Role::System).map(|m| m.content.clone());
        let mut out: Vec<Value> = vec![];
        for m in messages.iter().filter(|m| m.role != Role::System) {
            match m.role {
                Role::User => {
                    let mut parts = vec![json!({"text": m.content})];
                    for img in &m.images {
                        parts.push(json!({"inlineData": {"mimeType": image_mime(img), "data": img}}));
                    }
                    out.push(json!({"role": "user", "parts": parts}));
                }
                Role::Assistant => {
                    let mut parts = vec![];
                    if !m.content.is_empty() {
                        parts.push(json!({"text": m.content}));
                    }
                    for c in &m.tool_calls {
                        parts.push(json!({"functionCall": {"name": c.name, "args": c.arguments}}));
                    }
                    out.push(json!({"role": "model", "parts": parts}));
                }
                Role::Tool => out.push(json!({"role": "user", "parts": [{"functionResponse": {
                    "name": m.tool_name.clone().unwrap_or_default(),
                    "response": {"result": m.content}}}]})),
                Role::System => {}
            }
        }
        (system, out)
    }
}

#[async_trait]
impl LlmProvider for Gemini {
    fn name(&self) -> &str {
        "gemini"
    }

    async fn complete(&self, messages: &[ChatMessage], tools: &[ToolSpec], opts: &ChatOptions) -> Result<Completion, LlmError> {
        let (system, contents) = Self::contents(messages);
        let mut body = json!({"contents": contents, "generationConfig": {"maxOutputTokens": opts.max_tokens}});
        if let Some(s) = system {
            body["systemInstruction"] = json!({"parts": [{"text": s}]});
        }
        if !tools.is_empty() {
            body["tools"] = json!([{"functionDeclarations": tools.iter().map(|t| json!({
                "name": t.name, "description": t.description, "parameters": t.parameters})).collect::<Vec<_>>()}]);
        }
        let url = format!("{}/models/{}:generateContent", self.base_url, self.model);
        // La clave va en una cabecera, no en la URL, para que no aparezca en logs ni en errores.
        let resp = check(self.client.post(url).header("x-goog-api-key", &self.api_key).json(&body).send().await?).await?;
        let data: Value = resp.json().await.map_err(|e| LlmError::Parse(e.to_string()))?;
        let parts = data
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .ok_or_else(|| LlmError::Parse("la respuesta de Gemini no trae contenido".into()))?;
        let mut text = String::new();
        let mut tool_calls = vec![];
        for p in parts {
            if let Some(t) = p.get("text").and_then(Value::as_str) {
                text.push_str(t);
            }
            if let Some(fc) = p.get("functionCall") {
                tool_calls.push(ToolCall {
                    id: format!("call_{}", uuid::Uuid::new_v4().simple()),
                    name: fc.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                    arguments: fc.get("args").cloned().unwrap_or_else(|| json!({})),
                });
            }
        }
        Ok(Completion { text: text.trim().to_string(), tool_calls })
    }
}

// ───────────────────────── Respaldo entre proveedores ─────────────────────────

/// Prueba los proveedores en orden; pasa al siguiente si el error es recuperable
/// (límite de peticiones, red caída, 5xx, proveedor sin configurar).
pub struct FallbackLlm {
    providers: Vec<Arc<dyn LlmProvider>>,
    last_used: Mutex<String>,
}

impl FallbackLlm {
    pub fn new(providers: Vec<Arc<dyn LlmProvider>>) -> Self {
        Self { providers, last_used: Mutex::new(String::new()) }
    }

    /// Construye la cadena según la configuración (Groq → Gemini → local; solo local si `offline`).
    pub fn from_config(cfg: &Config) -> Self {
        let mut providers: Vec<Arc<dyn LlmProvider>> = vec![];
        let local = cfg.local_llm_url.as_ref().map(|u| Arc::new(OpenAiCompatible::local(u, &cfg.local_llm_model)) as Arc<dyn LlmProvider>);
        if cfg.offline {
            providers.extend(local);
        } else {
            if let Some(key) = &cfg.groq_api_key {
                providers.push(Arc::new(OpenAiCompatible::groq(&cfg.groq_base_url, key, &cfg.groq_model)));
            }
            if let Some(key) = &cfg.gemini_api_key {
                providers.push(Arc::new(Gemini::new(&cfg.gemini_base_url, key, &cfg.gemini_model)));
            }
            providers.extend(local);
        }
        Self::new(providers)
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Nombre del proveedor que respondió por última vez.
    pub fn last_used(&self) -> String {
        self.last_used.lock().unwrap().clone()
    }

    /// Como `complete`, pero devuelve también qué proveedor respondió (seguro con peticiones concurrentes).
    pub async fn complete_named(&self, messages: &[ChatMessage], tools: &[ToolSpec], opts: &ChatOptions) -> Result<(Completion, String), LlmError> {
        let mut last_err = LlmError::NotConfigured("ningún proveedor de LLM (define GROQ_API_KEY, GEMINI_API_KEY o LOCAL_LLM_URL)");
        for p in &self.providers {
            match p.complete(messages, tools, opts).await {
                Ok(c) => {
                    *self.last_used.lock().unwrap() = p.name().to_string();
                    return Ok((c, p.name().to_string()));
                }
                Err(e) if e.is_retryable() => {
                    tracing::warn!("{} falló ({e}); probando el siguiente proveedor", p.name());
                    last_err = e;
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err)
    }

    /// Como `stream`, pero devuelve también qué proveedor respondió.
    pub async fn stream_named(
        &self,
        messages: &[ChatMessage],
        opts: &ChatOptions,
        on_delta: &mut (dyn FnMut(String) + Send),
    ) -> Result<(String, String), LlmError> {
        let mut last_err = LlmError::NotConfigured("ningún proveedor de LLM");
        for p in &self.providers {
            // Si el proveedor ya entregó texto antes de fallar, no se puede reintentar sin duplicarlo.
            let mut emitted = false;
            let result = p
                .stream(messages, opts, &mut |d: String| {
                    emitted = true;
                    on_delta(d)
                })
                .await;
            match result {
                Ok(t) => {
                    *self.last_used.lock().unwrap() = p.name().to_string();
                    return Ok((t, p.name().to_string()));
                }
                Err(e) if e.is_retryable() && !emitted => last_err = e,
                Err(e) => return Err(e),
            }
        }
        Err(last_err)
    }
}

#[async_trait]
impl LlmProvider for FallbackLlm {
    fn name(&self) -> &str {
        "fallback"
    }

    fn last_used(&self) -> Option<String> {
        Some(self.last_used.lock().unwrap().clone()).filter(|s| !s.is_empty())
    }

    async fn complete(&self, messages: &[ChatMessage], tools: &[ToolSpec], opts: &ChatOptions) -> Result<Completion, LlmError> {
        self.complete_named(messages, tools, opts).await.map(|(c, _)| c)
    }

    async fn stream(&self, messages: &[ChatMessage], opts: &ChatOptions, on_delta: &mut (dyn FnMut(String) + Send)) -> Result<String, LlmError> {
        self.stream_named(messages, opts, on_delta).await.map(|(t, _)| t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn user(t: &str) -> Vec<ChatMessage> {
        vec![ChatMessage::system("sys"), ChatMessage::user(t)]
    }

    fn tool_spec() -> ToolSpec {
        ToolSpec { name: "get_time".into(), description: "hora".into(), parameters: json!({"type":"object","properties":{}}) }
    }

    #[tokio::test]
    async fn groq_text_reply_and_auth_header() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(header("authorization", "Bearer k"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices":[{"message":{"content":" Hola "}}]})))
            .mount(&server)
            .await;
        let llm = OpenAiCompatible::groq(&server.uri(), "k", "m");
        let c = llm.complete(&user("hola"), &[], &ChatOptions::default()).await.unwrap();
        assert_eq!(c.text, "Hola");
        assert!(c.tool_calls.is_empty());
    }

    #[tokio::test]
    async fn groq_tool_call_is_parsed_and_request_carries_the_tools() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices":[{"message":{"content":null,"tool_calls":[
                {"id":"c1","type":"function","function":{"name":"get_time","arguments":"{\"x\":1}"}}]}}]})))
            .mount(&server)
            .await;
        let llm = OpenAiCompatible::groq(&server.uri(), "k", "m");
        let c = llm.complete(&user("hora"), &[tool_spec()], &ChatOptions::default()).await.unwrap();
        assert_eq!(c.tool_calls, vec![ToolCall { id: "c1".into(), name: "get_time".into(), arguments: json!({"x":1}) }]);

        let sent: Value = server.received_requests().await.unwrap()[0].body_json().unwrap();
        assert_eq!(sent["tools"][0]["function"]["name"], "get_time");
        assert_eq!(sent["tool_choice"], "auto");
        assert_eq!(sent["reasoning_effort"], "low");
    }

    #[test]
    fn image_types_are_detected_from_the_base64_header() {
        assert_eq!(image_mime("/9j/4AAQSkZJRg"), "image/jpeg");
        assert_eq!(image_mime("iVBORw0KGgo"), "image/png");
        assert_eq!(image_mime("UklGRiQAAABXRUJQ"), "image/webp");
        assert_eq!(image_mime("lo que sea"), "image/png");
    }

    #[tokio::test]
    async fn tool_results_and_images_serialize_correctly() {
        let call = ToolCall { id: "c1".into(), name: "get_time".into(), arguments: json!({}) };
        let msgs = [
            ChatMessage::assistant_calls("", vec![call.clone()]),
            ChatMessage::tool(&call, "10:00"),
            ChatMessage::user_with_images("mira", vec!["AAAA".into()]),
        ];
        let v: Vec<Value> = msgs.iter().map(OpenAiCompatible::message_json).collect();
        assert_eq!(v[0]["tool_calls"][0]["function"]["arguments"], "{}");
        assert!(v[0]["content"].is_null());
        assert_eq!(v[1]["tool_call_id"], "c1");
        assert_eq!(v[2]["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
    }

    #[tokio::test]
    async fn rate_limit_and_server_errors_are_classified() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(429)).up_to_n_times(1).mount(&server).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(400).set_body_string("mal")).mount(&server).await;
        let llm = OpenAiCompatible::groq(&server.uri(), "k", "m");
        let e1 = llm.complete(&user("a"), &[], &ChatOptions::default()).await.unwrap_err();
        assert!(matches!(e1, LlmError::RateLimited) && e1.is_retryable());
        let e2 = llm.complete(&user("a"), &[], &ChatOptions::default()).await.unwrap_err();
        assert!(matches!(e2, LlmError::Http { status: 400, .. }) && !e2.is_retryable());
    }

    #[tokio::test]
    async fn streaming_delivers_deltas_in_order() {
        let server = MockServer::start().await;
        let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"Ho\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"la\"}}]}\n\ndata: [DONE]\n\n";
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200).set_body_string(sse)).mount(&server).await;
        let llm = OpenAiCompatible::groq(&server.uri(), "k", "m");
        let mut deltas = vec![];
        let full = llm.stream(&user("hola"), &ChatOptions::default(), &mut |d| deltas.push(d)).await.unwrap();
        assert_eq!(deltas, vec!["Ho", "la"]);
        assert_eq!(full, "Hola");
    }

    #[tokio::test]
    async fn gemini_text_function_call_and_key_in_header_not_url() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/models/g:generateContent"))
            .and(header("x-goog-api-key", "gk"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"candidates":[{"content":{"parts":[
                {"text":"ok "},{"functionCall":{"name":"get_time","args":{"a":2}}}]}}]})))
            .mount(&server)
            .await;
        let llm = Gemini::new(&server.uri(), "gk", "g");
        let c = llm.complete(&user("hora"), &[tool_spec()], &ChatOptions::default()).await.unwrap();
        assert_eq!(c.text, "ok");
        assert_eq!(c.tool_calls[0].name, "get_time");
        assert_eq!(c.tool_calls[0].arguments, json!({"a":2}));
        let req = &server.received_requests().await.unwrap()[0];
        assert!(!req.url.to_string().contains("gk"));
        let body: Value = req.body_json().unwrap();
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(body["tools"][0]["functionDeclarations"][0]["name"], "get_time");
    }

    #[tokio::test]
    async fn fallback_moves_to_the_next_provider_on_rate_limit() {
        let groq = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(429)).mount(&groq).await;
        let gem = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"candidates":[{"content":{"parts":[{"text":"desde gemini"}]}}]})))
            .mount(&gem)
            .await;
        let chain = FallbackLlm::new(vec![Arc::new(OpenAiCompatible::groq(&groq.uri(), "k", "m")), Arc::new(Gemini::new(&gem.uri(), "gk", "g"))]);
        let c = chain.complete(&user("hola"), &[], &ChatOptions::default()).await.unwrap();
        assert_eq!(c.text, "desde gemini");
        assert_eq!(chain.last_used(), "gemini");
    }

    #[tokio::test]
    async fn named_variants_report_the_provider_that_answered() {
        let groq = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).mount(&groq).await;
        let gem = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"candidates":[{"content":{"parts":[{"text":"hola"}]}}]})))
            .mount(&gem)
            .await;
        let chain = FallbackLlm::new(vec![Arc::new(OpenAiCompatible::groq(&groq.uri(), "k", "m")), Arc::new(Gemini::new(&gem.uri(), "gk", "g"))]);
        let (c, who) = chain.complete_named(&user("x"), &[], &ChatOptions::default()).await.unwrap();
        assert_eq!((c.text.as_str(), who.as_str()), ("hola", "gemini"));
        let mut got = String::new();
        let (full, who) = chain.stream_named(&user("x"), &ChatOptions::default(), &mut |d| got.push_str(&d)).await.unwrap();
        assert_eq!((full.as_str(), got.as_str(), who.as_str()), ("hola", "hola", "gemini"));
    }

    #[tokio::test]
    async fn fallback_does_not_hide_non_retryable_errors() {
        let groq = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(400)).mount(&groq).await;
        let gem = MockServer::start().await;
        let chain = FallbackLlm::new(vec![Arc::new(OpenAiCompatible::groq(&groq.uri(), "k", "m")), Arc::new(Gemini::new(&gem.uri(), "gk", "g"))]);
        let err = chain.complete(&user("hola"), &[], &ChatOptions::default()).await.unwrap_err();
        assert!(matches!(err, LlmError::Http { status: 400, .. }));
        assert!(gem.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn empty_chain_reports_not_configured() {
        let chain = FallbackLlm::from_config(&Config::for_tests(std::env::temp_dir().join("jarvis-llm-test")));
        // sin claves en el entorno de pruebas puede o no haber proveedores locales; si no hay, el error es claro
        if chain.is_empty() {
            let err = chain.complete(&user("x"), &[], &ChatOptions::default()).await.unwrap_err();
            assert!(matches!(err, LlmError::NotConfigured(_)));
        }
    }

    #[test]
    fn offline_mode_only_uses_the_local_server() {
        let cfg = Config::from_lookup(|k| match k {
            "JARVIS_OFFLINE" => Some("1".into()),
            "GROQ_API_KEY" => Some("k".into()),
            "LOCAL_LLM_URL" => Some("http://localhost:11434".into()),
            _ => None,
        })
        .unwrap();
        let chain = FallbackLlm::from_config(&cfg);
        assert_eq!(chain.providers.len(), 1);
        assert_eq!(chain.providers[0].name(), "local");
    }
}
