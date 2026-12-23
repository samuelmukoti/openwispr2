//! Wiremock-backed contract tests for the cloud provider clients (spec QA
//! integration rows "OpenAI STT client", "Anthropic cleanup client" and
//! "OpenAI cleanup client").

use std::collections::HashMap;

use openwispr_core::cleanup_guard::{max_tokens, SYSTEM_PROMPT};
use openwispr_core::providers::{
    ApiKeys, ClientConfig, Endpoints, ProviderFactory, DEFAULT_ANTHROPIC_VERSION,
};
use openwispr_core::settings::{CleanupMode, CleanupProvider, Settings, SttEngine};
use openwispr_core::wav::WAV_HEADER_LEN;
use openwispr_core::{
    AnthropicCleaner, AudioClip, Cleaner, CleanupContext, CleanupError, OpenAiCleaner,
    OpenAiTranscriber, SttError, TranscribeOptions, Transcriber,
};
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const KEY: &str = "sk-test-SECRET-123";

fn config(server: &MockServer, model: &str) -> ClientConfig {
    ClientConfig::new(KEY, server.uri(), reqwest::Client::new(), model)
}

async fn respond(server: &MockServer, route: &str, template: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(template)
        .mount(server)
        .await;
}

async fn only_request(server: &MockServer) -> Request {
    let mut requests = server.received_requests().await.expect("recording enabled");
    assert_eq!(requests.len(), 1, "expected exactly one request");
    requests.remove(0)
}

fn header<'a>(req: &'a Request, name: &str) -> &'a str {
    req.headers
        .get(name)
        .unwrap_or_else(|| panic!("missing header {name}"))
        .to_str()
        .unwrap()
}

fn vocab(terms: &[&str]) -> CleanupContext {
    CleanupContext {
        vocabulary: terms.iter().map(|t| t.to_string()).collect(),
    }
}

/// Asserts that no user-facing message leaks the key or the upstream body.
fn assert_clean_message(message: &str) {
    assert!(!message.contains(KEY), "{message}");
    assert!(!message.contains("upstream-detail"), "{message}");
}

// ---------------------------------------------------------------------------
// Minimal multipart/form-data parser for inspecting uploads.

#[derive(Debug)]
struct Field {
    filename: Option<String>,
    content_type: Option<String>,
    data: Vec<u8>,
}

impl Field {
    fn text(&self) -> &str {
        std::str::from_utf8(&self.data).unwrap()
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn quoted_param(disposition: &str, name: &str) -> Option<String> {
    let start = disposition.find(&format!("{name}=\""))? + name.len() + 2;
    let end = disposition[start..].find('"')? + start;
    Some(disposition[start..end].to_owned())
}

fn multipart_fields(req: &Request) -> HashMap<String, Field> {
    let content_type = header(req, "content-type");
    assert!(
        content_type.starts_with("multipart/form-data"),
        "{content_type}"
    );
    let boundary = content_type
        .split("boundary=")
        .nth(1)
        .expect("boundary")
        .trim_matches('"');
    let delimiter = format!("--{boundary}").into_bytes();

    let mut fields = HashMap::new();
    let mut rest = &req.body[..];
    while let Some(pos) = find(rest, &delimiter) {
        rest = &rest[pos + delimiter.len()..];
        if rest.starts_with(b"--") {
            break;
        }
        let rest_of_part = rest.strip_prefix(b"\r\n").unwrap_or(rest);
        let header_end = find(rest_of_part, b"\r\n\r\n").expect("part headers");
        let headers = std::str::from_utf8(&rest_of_part[..header_end]).unwrap();
        let body_start = &rest_of_part[header_end + 4..];
        let body_len = find(body_start, &delimiter).expect("next boundary");
        let data = body_start[..body_len]
            .strip_suffix(b"\r\n")
            .unwrap_or(&body_start[..body_len])
            .to_vec();

        let mut name = None;
        let mut filename = None;
        let mut part_type = None;
        for line in headers.split("\r\n") {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("content-disposition:") {
                name = quoted_param(line, "name");
                filename = quoted_param(line, "filename");
            } else if lower.starts_with("content-type:") {
                part_type = Some(line["content-type:".len()..].trim().to_owned());
            }
        }
        fields.insert(
            name.expect("field name"),
            Field {
                filename,
                content_type: part_type,
                data,
            },
        );
        rest = body_start;
    }
    fields
}

// ---------------------------------------------------------------------------
// OpenAI STT

const STT_PATH: &str = "/v1/audio/transcriptions";

fn clip() -> AudioClip {
    AudioClip::new(vec![0.25; 1_600])
}

#[tokio::test]
async fn stt_sends_multipart_fields_and_bearer_auth() {
    let server = MockServer::start().await;
    respond(
        &server,
        STT_PATH,
        ResponseTemplate::new(200).set_body_json(json!({"text": "hello open whisper"})),
    )
    .await;
    let stt = OpenAiTranscriber::new(config(&server, "gpt-4o-mini-transcribe"));
    let opts = TranscribeOptions {
        language: Some("de".into()),
        prompt: Some("OpenWispr, Tauri".into()),
    };

    let text = stt.transcribe(&clip(), &opts).await.unwrap();
    assert_eq!(text, "hello open whisper");

    let req = only_request(&server).await;
    assert_eq!(header(&req, "authorization"), format!("Bearer {KEY}"));
    let fields = multipart_fields(&req);
    let file = &fields["file"];
    assert_eq!(file.filename.as_deref(), Some("audio.wav"));
    assert_eq!(file.content_type.as_deref(), Some("audio/wav"));
    assert_eq!(&file.data[..4], b"RIFF");
    assert_eq!(&file.data[8..12], b"WAVE");
    assert_eq!(file.data.len(), WAV_HEADER_LEN + 2 * 1_600);
    assert_eq!(fields["model"].text(), "gpt-4o-mini-transcribe");
    assert_eq!(fields["language"].text(), "de");
    assert_eq!(fields["prompt"].text(), "OpenWispr, Tauri");
    assert_eq!(fields.len(), 4);
}

#[tokio::test]
async fn stt_omits_language_for_auto_and_prompt_when_vocabulary_empty() {
    for opts in [
        TranscribeOptions::default(),
        TranscribeOptions {
            language: Some("auto".into()),
            prompt: Some("  ".into()),
        },
    ] {
        let server = MockServer::start().await;
        respond(
            &server,
            STT_PATH,
            ResponseTemplate::new(200).set_body_json(json!({"text": "hi"})),
        )
        .await;
        let stt = OpenAiTranscriber::new(config(&server, "whisper-1"));
        stt.transcribe(&clip(), &opts).await.unwrap();

        let fields = multipart_fields(&only_request(&server).await);
        assert!(!fields.contains_key("language"), "{opts:?}");
        assert!(!fields.contains_key("prompt"), "{opts:?}");
        assert_eq!(fields["model"].text(), "whisper-1");
    }
}

#[tokio::test]
async fn stt_maps_http_errors_to_typed_errors() {
    for (status, expected) in [
        (401, SttError::Unauthorized),
        (403, SttError::Unauthorized),
        (429, SttError::RateLimited),
        (500, SttError::Server { status: 500 }),
        (503, SttError::Server { status: 503 }),
        (400, SttError::Http { status: 400 }),
    ] {
        let server = MockServer::start().await;
        respond(
            &server,
            STT_PATH,
            ResponseTemplate::new(status)
                .set_body_json(json!({"error": {"message": "upstream-detail"}})),
        )
        .await;
        let stt = OpenAiTranscriber::new(config(&server, "whisper-1"));
        let err = stt
            .transcribe(&clip(), &TranscribeOptions::default())
            .await
            .unwrap_err();
        assert_eq!(err, expected, "HTTP {status}");
        assert_clean_message(&err.to_string());
    }
}

#[tokio::test]
async fn stt_invalid_body_is_invalid_response() {
    let server = MockServer::start().await;
    respond(
        &server,
        STT_PATH,
        ResponseTemplate::new(200).set_body_string("not json"),
    )
    .await;
    let stt = OpenAiTranscriber::new(config(&server, "whisper-1"));
    let err = stt
        .transcribe(&clip(), &TranscribeOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, SttError::InvalidResponse(_)), "{err:?}");
}

#[tokio::test]
async fn stt_without_key_sends_nothing() {
    let server = MockServer::start().await;
    let stt = OpenAiTranscriber::new(ClientConfig::new(
        " ",
        server.uri(),
        reqwest::Client::new(),
        "whisper-1",
    ));
    let err = stt
        .transcribe(&clip(), &TranscribeOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err, SttError::MissingApiKey);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn stt_unreachable_host_is_network_error() {
    // Wiremock pools its servers (a dropped one keeps listening), so use a
    // port that was just freed instead.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let uri = format!("http://127.0.0.1:{port}");
    let stt = OpenAiTranscriber::new(ClientConfig::new(
        KEY,
        uri,
        reqwest::Client::new(),
        "whisper-1",
    ));
    let err = stt
        .transcribe(&clip(), &TranscribeOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, SttError::Network(_)), "{err:?}");
    assert_clean_message(&err.to_string());
}

// ---------------------------------------------------------------------------
// Anthropic cleanup

const MESSAGES_PATH: &str = "/v1/messages";

fn anthropic_ok(content: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "claude-haiku-5-5",
        "content": content,
        "stop_reason": "end_turn",
        "stop_sequence": null,
        "usage": {"input_tokens": 10, "output_tokens": 5}
    }))
}

#[tokio::test]
async fn anthropic_sends_headers_and_body() {
    let server = MockServer::start().await;
    respond(
        &server,
        MESSAGES_PATH,
        anthropic_ok(json!([
            {"type": "text", "text": "So I think "},
            {"type": "thinking", "thinking": "ignored"},
            {"type": "text", "text": "we should go."}
        ])),
    )
    .await;
    let cleaner = AnthropicCleaner::new(config(&server, "claude-haiku-5-5"));
    let input = "um so i think we should go";

    let out = cleaner.clean(input, &vocab(&[])).await.unwrap();
    assert_eq!(out, "So I think we should go.");

    let req = only_request(&server).await;
    assert_eq!(header(&req, "x-api-key"), KEY);
    assert_eq!(header(&req, "anthropic-version"), "2026-10-21");
    assert_eq!(header(&req, "anthropic-version"), DEFAULT_ANTHROPIC_VERSION);
    assert_eq!(header(&req, "content-type"), "application/json");
    assert_eq!(req.headers.get_all("content-type").iter().count(), 1);
    assert!(req.headers.get("authorization").is_none());

    let body: Value = req.body_json().unwrap();
    assert_eq!(
        body,
        json!({
            "model": "claude-haiku-5-5",
            "max_tokens": max_tokens(input),
            "system": SYSTEM_PROMPT,
            "messages": [{"role": "user", "content": format!("<transcript>{input}</transcript>")}]
        })
    );
    assert!(!body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("<vocabulary>"));
}

#[tokio::test]
async fn anthropic_includes_vocabulary_only_when_non_empty() {
    let server = MockServer::start().await;
    respond(
        &server,
        MESSAGES_PATH,
        anthropic_ok(json!([{"type": "text", "text": "Hello OpenWispr."}])),
    )
    .await;
    let cleaner = AnthropicCleaner::new(config(&server, "claude-haiku-5-5"));
    cleaner
        .clean("hello open whisper", &vocab(&["OpenWispr", " ", "Tauri"]))
        .await
        .unwrap();

    let body: Value = only_request(&server).await.body_json().unwrap();
    assert_eq!(
        body["messages"][0]["content"],
        "<vocabulary>OpenWispr, Tauri</vocabulary>\n<transcript>hello open whisper</transcript>"
    );

    // Whitespace-only terms count as empty.
    let server = MockServer::start().await;
    respond(
        &server,
        MESSAGES_PATH,
        anthropic_ok(json!([{"type": "text", "text": "Hi."}])),
    )
    .await;
    let cleaner = AnthropicCleaner::new(config(&server, "claude-haiku-5-5"));
    cleaner.clean("hi", &vocab(&["  "])).await.unwrap();
    let body: Value = only_request(&server).await.body_json().unwrap();
    assert_eq!(
        body["messages"][0]["content"],
        "<transcript>hi</transcript>"
    );
}

#[tokio::test]
async fn anthropic_version_override_is_sent() {
    let server = MockServer::start().await;
    respond(
        &server,
        MESSAGES_PATH,
        anthropic_ok(json!([{"type": "text", "text": "Hi."}])),
    )
    .await;
    let cleaner =
        AnthropicCleaner::new(config(&server, "claude-haiku-5-5")).with_api_version("2027-03-01");
    cleaner.clean("hi", &vocab(&[])).await.unwrap();
    assert_eq!(
        header(&only_request(&server).await, "anthropic-version"),
        "2027-03-01"
    );
}

#[tokio::test]
async fn anthropic_max_tokens_stop_is_truncated() {
    let server = MockServer::start().await;
    respond(
        &server,
        MESSAGES_PATH,
        ResponseTemplate::new(200).set_body_json(json!({
            "type": "message",
            "role": "assistant",
            "content": [{"type": "text", "text": "So I think we"}],
            "stop_reason": "max_tokens"
        })),
    )
    .await;
    let cleaner = AnthropicCleaner::new(config(&server, "claude-haiku-5-5"));
    let err = cleaner
        .clean("so i think we should go", &vocab(&[]))
        .await
        .unwrap_err();
    assert_eq!(err, CleanupError::Truncated);
}

#[tokio::test]
async fn anthropic_empty_or_refused_responses_are_errors() {
    for (body, expected) in [
        (
            json!({"content": [], "stop_reason": "end_turn"}),
            CleanupError::EmptyResponse,
        ),
        (
            json!({"content": [{"type": "text", "text": "  \n"}], "stop_reason": "end_turn"}),
            CleanupError::EmptyResponse,
        ),
        (
            json!({"content": [], "stop_reason": "refusal"}),
            CleanupError::Rejected,
        ),
    ] {
        let server = MockServer::start().await;
        respond(
            &server,
            MESSAGES_PATH,
            ResponseTemplate::new(200).set_body_json(body.clone()),
        )
        .await;
        let cleaner = AnthropicCleaner::new(config(&server, "claude-haiku-5-5"));
        let err = cleaner.clean("hi", &vocab(&[])).await.unwrap_err();
        assert_eq!(err, expected, "{body}");
    }
}

#[tokio::test]
async fn anthropic_maps_http_errors() {
    for (status, expected) in [
        (401, CleanupError::Unauthorized),
        (403, CleanupError::Unauthorized),
        (429, CleanupError::RateLimited),
        (529, CleanupError::Http { status: 529 }),
        (500, CleanupError::Http { status: 500 }),
    ] {
        let server = MockServer::start().await;
        respond(
            &server,
            MESSAGES_PATH,
            ResponseTemplate::new(status).set_body_json(
                json!({"type": "error", "error": {"type": "x", "message": "upstream-detail"}}),
            ),
        )
        .await;
        let cleaner = AnthropicCleaner::new(config(&server, "claude-haiku-5-5"));
        let err = cleaner.clean("hi", &vocab(&[])).await.unwrap_err();
        assert_eq!(err, expected, "HTTP {status}");
        assert_clean_message(&err.to_string());
    }
}

// ---------------------------------------------------------------------------
// OpenAI cleanup

const CHAT_PATH: &str = "/v1/chat/completions";

fn chat_response(content: Value, finish_reason: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": finish_reason
        }]
    }))
}

#[tokio::test]
async fn openai_cleanup_sends_system_and_user_messages() {
    let server = MockServer::start().await;
    respond(
        &server,
        CHAT_PATH,
        chat_response(json!("Hello, OpenWispr."), json!("stop")),
    )
    .await;
    let cleaner = OpenAiCleaner::new(config(&server, "gpt-6-luna"));

    let out = cleaner
        .clean("hello open whisper", &vocab(&["OpenWispr"]))
        .await
        .unwrap();
    assert_eq!(out, "Hello, OpenWispr.");

    let req = only_request(&server).await;
    assert_eq!(header(&req, "authorization"), format!("Bearer {KEY}"));
    assert!(header(&req, "content-type").starts_with("application/json"));
    let body: Value = req.body_json().unwrap();
    assert_eq!(
        body,
        json!({
            "model": "gpt-6-luna",
            "messages": [
                {"role": "system", "content": SYSTEM_PROMPT},
                {"role": "user", "content": "<vocabulary>OpenWispr</vocabulary>\n<transcript>hello open whisper</transcript>"}
            ]
        })
    );
}

#[tokio::test]
async fn openai_cleanup_omits_empty_vocabulary() {
    let server = MockServer::start().await;
    respond(
        &server,
        CHAT_PATH,
        chat_response(json!("Hi."), json!("stop")),
    )
    .await;
    let cleaner = OpenAiCleaner::new(config(&server, "gpt-6-luna"));
    cleaner.clean("hi", &vocab(&[])).await.unwrap();
    let body: Value = only_request(&server).await.body_json().unwrap();
    assert_eq!(
        body["messages"][1]["content"],
        "<transcript>hi</transcript>"
    );
}

#[tokio::test]
async fn openai_cleanup_rejects_non_stop_or_null_content() {
    for (content, finish, expected) in [
        (
            json!("Hello, wor"),
            json!("length"),
            Some(CleanupError::Truncated),
        ),
        (
            json!("x"),
            json!("content_filter"),
            Some(CleanupError::Rejected),
        ),
        (json!("x"), json!("tool_calls"), None),
        (json!("x"), Value::Null, None),
        (
            Value::Null,
            json!("stop"),
            Some(CleanupError::EmptyResponse),
        ),
        (json!(" "), json!("stop"), Some(CleanupError::EmptyResponse)),
    ] {
        let server = MockServer::start().await;
        respond(
            &server,
            CHAT_PATH,
            chat_response(content.clone(), finish.clone()),
        )
        .await;
        let cleaner = OpenAiCleaner::new(config(&server, "gpt-6-luna"));
        let err = cleaner.clean("hello world", &vocab(&[])).await.unwrap_err();
        match expected {
            Some(expected) => assert_eq!(err, expected, "{content} / {finish}"),
            None => assert!(
                matches!(err, CleanupError::InvalidResponse(_)),
                "{content} / {finish}: {err:?}"
            ),
        }
    }
}

#[tokio::test]
async fn openai_cleanup_without_choices_is_invalid() {
    let server = MockServer::start().await;
    respond(
        &server,
        CHAT_PATH,
        ResponseTemplate::new(200).set_body_json(json!({"choices": []})),
    )
    .await;
    let cleaner = OpenAiCleaner::new(config(&server, "gpt-6-luna"));
    let err = cleaner.clean("hi", &vocab(&[])).await.unwrap_err();
    assert!(matches!(err, CleanupError::InvalidResponse(_)), "{err:?}");
}

#[tokio::test]
async fn openai_cleanup_maps_http_errors() {
    for (status, expected) in [
        (401, CleanupError::Unauthorized),
        (429, CleanupError::RateLimited),
        (502, CleanupError::Http { status: 502 }),
    ] {
        let server = MockServer::start().await;
        respond(
            &server,
            CHAT_PATH,
            ResponseTemplate::new(status)
                .set_body_json(json!({"error": {"message": "upstream-detail"}})),
        )
        .await;
        let cleaner = OpenAiCleaner::new(config(&server, "gpt-6-luna"));
        let err = cleaner.clean("hi", &vocab(&[])).await.unwrap_err();
        assert_eq!(err, expected, "HTTP {status}");
        assert_clean_message(&err.to_string());
    }
}

// ---------------------------------------------------------------------------
// Factory: Settings + keys -> clients pointed at the configured endpoints.

fn factory_for(server: &MockServer, version: Option<&str>) -> ProviderFactory {
    ProviderFactory::new(
        reqwest::Client::new(),
        ApiKeys {
            openai: Some("sk-openai".into()),
            anthropic: Some("sk-ant".into()),
        },
        Endpoints {
            openai_base_url: server.uri(),
            anthropic_base_url: server.uri(),
            anthropic_version: version.map(str::to_owned),
        },
    )
}

#[tokio::test]
async fn factory_builds_cloud_transcriber_from_settings() {
    let server = MockServer::start().await;
    respond(
        &server,
        STT_PATH,
        ResponseTemplate::new(200).set_body_json(json!({"text": "ok"})),
    )
    .await;
    let mut settings = Settings::default();
    settings.stt.engine = SttEngine::Cloud;
    settings.stt.cloud_model = "whisper-1".into();
    settings.stt.language = "auto".into();
    settings.dictionary.vocabulary = vec!["OpenWispr".into()];

    let stt = factory_for(&server, None)
        .transcriber(&settings)
        .unwrap()
        .expect("cloud transcriber");
    let opts = openwispr_core::providers::transcribe_options(&settings);
    assert_eq!(stt.transcribe(&clip(), &opts).await.unwrap(), "ok");

    let req = only_request(&server).await;
    assert_eq!(header(&req, "authorization"), "Bearer sk-openai");
    let fields = multipart_fields(&req);
    assert_eq!(fields["model"].text(), "whisper-1");
    assert!(!fields.contains_key("language"));
    assert!(fields["prompt"].text().contains("OpenWispr"));
}

#[tokio::test]
async fn factory_builds_cleaner_for_selected_provider() {
    let mut settings = Settings::default();
    settings.cleanup.mode = CleanupMode::Llm;

    let server = MockServer::start().await;
    respond(
        &server,
        MESSAGES_PATH,
        anthropic_ok(json!([{"type": "text", "text": "Hi."}])),
    )
    .await;
    let cleaner = factory_for(&server, Some("2027-03-01"))
        .cleaner(&settings)
        .unwrap()
        .expect("anthropic cleaner");
    cleaner.clean("hi", &vocab(&[])).await.unwrap();
    let req = only_request(&server).await;
    assert_eq!(header(&req, "x-api-key"), "sk-ant");
    assert_eq!(header(&req, "anthropic-version"), "2027-03-01");
    assert_eq!(
        req.body_json::<Value>().unwrap()["model"],
        "claude-haiku-5-5"
    );

    settings.cleanup.provider = CleanupProvider::Openai;
    settings.cleanup.openai_model = "gpt-test".into();
    let server = MockServer::start().await;
    respond(
        &server,
        CHAT_PATH,
        chat_response(json!("Hi."), json!("stop")),
    )
    .await;
    let cleaner = factory_for(&server, None)
        .cleaner(&settings)
        .unwrap()
        .expect("openai cleaner");
    cleaner.clean("hi", &vocab(&[])).await.unwrap();
    let req = only_request(&server).await;
    assert_eq!(header(&req, "authorization"), "Bearer sk-openai");
    assert_eq!(req.body_json::<Value>().unwrap()["model"], "gpt-test");
}
