use std::{env, io, thread, time::Duration};

use serde::{Deserialize, Serialize};
use ureq::{Agent, http::StatusCode};

use crate::application::ports::Embedder;

/// The variable with the key for the Gemini API, in the environment or `.env`.
const KEY_VARIABLE: &str = "GEMINI_API_KEY";
const ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/models/gemini-embedding-2:batchEmbedContents";
const MODEL: &str = "models/gemini-embedding-2";
/// Has to change with the model, the dimensions and the format of the text.
const APPROACH: &str = "gemini-embedding-2/768";
/// Fewer than the default of 3072, to keep the database small. Gemini also
/// normalizes these.
const DIMENSIONS: usize = 768;
/// How many texts to send at once. Gemini doesn't document its limit.
const BATCH_SIZE: usize = 100;
const TIMEOUT: Duration = Duration::from_secs(60);
/// How long to wait before trying again when Gemini is busy, which doubles each
/// time. Altogether that's just over a minute, as limits apply per minute.
const RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_RETRIES: u32 = 5;

/// Embeds text with Google's Gemini Embedding 2, which sends it to Google.
pub struct Gemini {
    key: Option<String>,
    endpoint: String,
    retry_delay: Duration,
    agent: Agent,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BatchRequest<'a> {
    requests: Vec<EmbedRequest<'a>>,
}

/// Each text needs its own request, as Gemini makes a single embedding of all
/// parts of one.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmbedRequest<'a> {
    model: &'a str,
    content: Content,
    output_dimensionality: usize,
}

#[derive(Serialize)]
struct Content {
    parts: [Part; 1],
}

#[derive(Serialize)]
struct Part {
    text: String,
}

#[derive(Deserialize)]
struct BatchResponse {
    embeddings: Vec<Embedding>,
}

#[derive(Deserialize)]
struct Embedding {
    values: Vec<f32>,
}

#[derive(Deserialize)]
struct ErrorResponse {
    error: ErrorDetails,
}

#[derive(Deserialize)]
struct ErrorDetails {
    message: String,
}

impl Gemini {
    /// Uses the key in the environment, or else the one in `.env`, which can be
    /// in the current folder or any above it. Without a key, only embedding
    /// fails.
    pub fn from_environment() -> Self {
        let file = dotenvy::dotenv_iter().into_iter().flatten();
        // What follows a mistake in the file is ignored.
        let file = file.map_while(Result::ok);
        Self::new(
            find_key(env::var(KEY_VARIABLE).ok(), file),
            ENDPOINT,
            RETRY_DELAY,
        )
    }

    fn new(key: Option<String>, endpoint: &str, retry_delay: Duration) -> Self {
        let config = Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            // The response says what's wrong.
            .http_status_as_error(false)
            // The key is only meant for this endpoint.
            .max_redirects(0)
            .build();
        Self {
            key,
            endpoint: endpoint.to_owned(),
            retry_delay,
            agent: config.into(),
        }
    }

    fn embed_batch(&self, key: &str, request: &BatchRequest) -> io::Result<Vec<Vec<f32>>> {
        let mut delay = self.retry_delay;
        let mut retries = 0;
        let mut response = loop {
            let response = self
                .agent
                .post(&self.endpoint)
                .header("x-goog-api-key", key)
                .send_json(request)
                .map_err(|error| io::Error::other(format!("Couldn't reach Gemini: {error}")))?;
            if !is_temporary(response.status()) || retries == MAX_RETRIES {
                break response;
            }
            thread::sleep(delay);
            delay *= 2;
            retries += 1;
        };

        let status = response.status();
        let body = response.body_mut();
        if !status.is_success() {
            let reason = body.read_json::<ErrorResponse>();
            let reason = reason.map_or(status.to_string(), |response| response.error.message);
            let reason = reason.trim_end_matches('.');
            return Err(io::Error::other(format!("Gemini refused it: {reason}")));
        }
        let unexpected = || io::Error::other("Gemini sent an unexpected response");
        let response: BatchResponse = body.read_json().map_err(|_| unexpected())?;
        let embeddings: Vec<_> = response
            .embeddings
            .into_iter()
            .map(|embedding| embedding.values)
            .collect();
        let is_complete = embeddings.len() == request.requests.len()
            && embeddings.iter().all(|values| values.len() == DIMENSIONS);
        is_complete.then_some(embeddings).ok_or_else(unexpected)
    }
}

/// Prefers the key in the environment to the one in the variables of a `file`.
/// Blank ones don't count, as `.env.template` has one.
fn find_key(
    environment: Option<String>,
    file: impl IntoIterator<Item = (String, String)>,
) -> Option<String> {
    let in_file = file.into_iter().filter(|(name, _)| name == KEY_VARIABLE);
    environment
        .into_iter()
        .chain(in_file.map(|(_, key)| key))
        .map(|key| key.trim().to_owned())
        .find(|key| !key.is_empty())
}

/// Whether the same request may work later.
fn is_temporary(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

impl Embedder for Gemini {
    fn approach(&self) -> &str {
        APPROACH
    }

    fn embed(&self, title: &str, texts: &[String]) -> io::Result<Vec<Vec<f32>>> {
        let Some(key) = &self.key else {
            return Err(io::Error::other(format!(
                "Set {KEY_VARIABLE} to your Gemini API key, such as in .env, and restart the app"
            )));
        };
        let mut embeddings = Vec::with_capacity(texts.len());
        for batch in texts.chunks(BATCH_SIZE) {
            let requests = batch.iter().map(|text| EmbedRequest {
                model: MODEL,
                content: Content {
                    // How this model wants to be told what the text is for.
                    parts: [Part {
                        text: format!("title: {title} | text: {text}"),
                    }],
                },
                output_dimensionality: DIMENSIONS,
            });
            let requests = requests.collect();
            embeddings.extend(self.embed_batch(key, &BatchRequest { requests })?);
        }
        Ok(embeddings)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread::JoinHandle,
    };

    use serde_json::{Value, json};

    use super::*;

    const KEY: &str = "secret";

    /// What the server received.
    struct Request {
        head: String,
        body: Value,
    }

    /// Answers one request with each of the `responses`, and returns what was
    /// requested.
    fn serve(responses: Vec<(u16, String)>) -> (Gemini, JoinHandle<Vec<Request>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/embed", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let answer = |(status, response): (u16, String)| {
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    stream.read_line(&mut head).unwrap();
                }
                let head = head.to_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "));
                let mut body = vec![0; length.unwrap().parse().unwrap()];
                stream.read_exact(&mut body).unwrap();
                let length = response.len();
                write!(
                    stream.get_mut(),
                    "HTTP/1.1 {status} Status\r\nContent-Length: {length}\r\n\
                     Connection: close\r\n\r\n{response}"
                )
                .unwrap();
                let body = serde_json::from_slice(&body).unwrap();
                Request { head, body }
            };
            responses.into_iter().map(answer).collect()
        });
        let gemini = Gemini::new(Some(KEY.into()), &endpoint, Duration::ZERO);
        (gemini, server)
    }

    /// A response with embeddings that start with `values`.
    fn embeddings(values: impl Iterator<Item = usize>) -> (u16, String) {
        let embeddings: Vec<_> = values
            .map(|value| {
                let mut values = vec![0.0; DIMENSIONS];
                values[0] = value as f32;
                json!({ "values": values })
            })
            .collect();
        (200, json!({ "embeddings": embeddings }).to_string())
    }

    fn failure(status: u16, message: &str) -> (u16, String) {
        let error = json!({ "error": { "code": status, "message": message } });
        (status, error.to_string())
    }

    fn texts(count: usize) -> Vec<String> {
        (0..count).map(|index| index.to_string()).collect()
    }

    #[test]
    fn texts_are_sent_in_batches_and_stay_in_order() {
        let count = BATCH_SIZE + 2;
        let (gemini, server) = serve(vec![
            embeddings(0..BATCH_SIZE),
            embeddings(BATCH_SIZE..count),
        ]);
        let embedded = gemini.embed("notes/a.md", &texts(count)).unwrap();
        let first: Vec<_> = embedded.iter().map(|values| values[0] as usize).collect();
        assert!(first.into_iter().eq(0..count));

        let requests = server.join().unwrap();
        assert!(requests[0].head.contains("x-goog-api-key: secret"));
        let sizes = requests.iter().map(|request| {
            let requests = request.body["requests"].as_array().unwrap();
            requests.len()
        });
        assert_eq!(sizes.collect::<Vec<_>>(), [BATCH_SIZE, 2]);
        let expected = json!({
            "model": "models/gemini-embedding-2",
            "content": { "parts": [{ "text": "title: notes/a.md | text: 101" }] },
            "outputDimensionality": DIMENSIONS,
        });
        assert_eq!(requests[1].body["requests"][1], expected);
    }

    #[test]
    fn only_temporary_failures_are_tried_again() {
        let busy = || failure(429, "Quota exceeded.");
        let (gemini, server) = serve(vec![busy(), failure(503, ""), embeddings(0..1)]);
        assert_eq!(gemini.embed("a", &texts(1)).unwrap().len(), 1);
        assert_eq!(server.join().unwrap().len(), 3);

        let attempts = MAX_RETRIES as usize + 1;
        let (gemini, server) = serve((0..attempts).map(|_| busy()).collect());
        let error = gemini.embed("a", &texts(1)).unwrap_err().to_string();
        assert_eq!(error, "Gemini refused it: Quota exceeded");
        assert_eq!(server.join().unwrap().len(), attempts);

        let (gemini, server) = serve(vec![failure(400, "API key not valid.")]);
        let error = gemini.embed("a", &texts(1)).unwrap_err().to_string();
        assert_eq!(error, "Gemini refused it: API key not valid");
        server.join().unwrap();
    }

    #[test]
    fn incomplete_responses_are_refused() {
        let short = json!({ "embeddings": [{ "values": [1.0] }] }).to_string();
        for response in [embeddings(0..1), (200, short), (200, "{}".into())] {
            let (gemini, server) = serve(vec![response]);
            let error = gemini.embed("a", &texts(2)).unwrap_err().to_string();
            assert_eq!(error, "Gemini sent an unexpected response");
            server.join().unwrap();
        }
    }

    #[test]
    fn keys_in_the_environment_are_preferred_to_the_file() {
        let find = |environment: Option<&str>, file: &str| {
            let file = dotenvy::from_read_iter(file.as_bytes()).map(Result::unwrap);
            find_key(environment.map(String::from), file)
        };
        let file = "# Comment\nOTHER=x\nGEMINI_API_KEY=\"file\"\n";
        assert_eq!(find(None, file).as_deref(), Some("file"));
        assert_eq!(find(Some(" \n"), file).as_deref(), Some("file"));
        assert_eq!(find(Some("set\n"), file).as_deref(), Some("set"));
        let template = include_str!("../../.env.template");
        assert!(template.contains(KEY_VARIABLE));
        assert_eq!(find(None, template), None);
    }

    #[test]
    fn nothing_is_sent_without_a_key_or_text() {
        // Nothing listens there, so sending anything would fail differently.
        let gemini = |key| Gemini::new(key, "http://127.0.0.1:1", Duration::ZERO);
        let error = gemini(None).embed("a", &texts(1)).unwrap_err().to_string();
        assert!(error.contains(KEY_VARIABLE), "{error}");
        assert!(gemini(Some(KEY.into())).embed("a", &[]).unwrap().is_empty());
        let error = gemini(Some(KEY.into())).embed("a", &texts(1)).unwrap_err();
        assert!(error.to_string().contains("Couldn't reach Gemini"));
    }

    /// Goes online with the key in the environment or `.env`, to check that Gemini still
    /// works as expected: `cargo test live -- --ignored`.
    #[test]
    #[ignore = "needs a key and sends text to Gemini"]
    fn live_embeddings_are_normalized() {
        let texts = ["The cat sat on the mat.", "Interest rates went up."].map(String::from);
        let embedded = Gemini::from_environment().embed("test.md", &texts).unwrap();
        assert_eq!(embedded.len(), texts.len());
        assert_ne!(embedded[0], embedded[1]);
        for values in embedded {
            let length = values.iter().map(|value| value * value).sum::<f32>().sqrt();
            assert!((length - 1.0).abs() < 0.01, "{length}");
        }
    }
}
