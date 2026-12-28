use std::{
    env, io,
    sync::{Condvar, Mutex, PoisonError, RwLock},
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use ureq::{Agent, http::StatusCode};

use crate::{application::ports::Embedder, domain::DEFAULT_PARALLEL_EMBEDS};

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
/// Takes the place of the key in messages from Gemini.
const HIDDEN_KEY: &str = "[hidden]";
/// How long to wait before trying again when Gemini is busy, which doubles each
/// time.
const RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_RETRIES: u32 = 5;
/// How many times to try again after hitting Gemini's rate limit (429).
const RATE_LIMIT_RETRIES: u32 = 1;

/// Embeds text with Google's Gemini Embedding 2, which sends it to Google.
pub struct Gemini {
    /// The key from the settings, which is preferred to the other one.
    saved_key: RwLock<Option<String>>,
    /// The key from the environment or `.env`, or a message for the user about
    /// why there is none.
    key: Result<String, String>,
    endpoint: String,
    retry_delay: Duration,
    limiter: Limiter,
    agent: Agent,
}

/// Lets only so many requests run at the same time.
struct Limiter {
    state: Mutex<LimiterState>,
    changed: Condvar,
}

struct LimiterState {
    active: usize,
    limit: usize,
}

struct Permit<'a>(&'a Limiter);

impl Limiter {
    fn new(limit: usize) -> Self {
        Self {
            state: Mutex::new(LimiterState {
                active: 0,
                limit: limit.max(1),
            }),
            changed: Condvar::new(),
        }
    }

    fn set_limit(&self, limit: usize) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.limit = limit.max(1);
        self.changed.notify_all();
    }

    fn acquire(&self) -> Permit<'_> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while state.active >= state.limit {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state.active += 1;
        Permit(self)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.active -= 1;
        self.0.changed.notify_one();
    }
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

impl EmbedRequest<'_> {
    /// `text` has to start with what it's for, in the way this model expects.
    fn new(text: String) -> Self {
        Self {
            model: MODEL,
            content: Content {
                parts: [Part { text }],
            },
            output_dimensionality: DIMENSIONS,
        }
    }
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
        let (file, error) = match dotenvy::dotenv_iter() {
            Ok(file) => (Some(file), None),
            Err(error) if error.not_found() => (None, None),
            Err(error) => (None, Some(Err(error))),
        };
        let file = file.into_iter().flatten().chain(error);
        Self::new(
            find_key(env::var(KEY_VARIABLE).ok(), file),
            ENDPOINT,
            RETRY_DELAY,
        )
    }

    fn new(key: Result<String, String>, endpoint: &str, retry_delay: Duration) -> Self {
        let config = Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            // The response says what's wrong.
            .http_status_as_error(false)
            // The key is only meant for this endpoint.
            .max_redirects(0)
            .build();
        Self {
            saved_key: RwLock::default(),
            key,
            endpoint: endpoint.to_owned(),
            retry_delay,
            limiter: Limiter::new(DEFAULT_PARALLEL_EMBEDS),
            agent: config.into(),
        }
    }

    /// Copies the key, so that it can be replaced during a request.
    fn current_key(&self) -> io::Result<String> {
        let saved = self
            .saved_key
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        match &*saved {
            Some(key) => Ok(key.clone()),
            None => self.key.clone().map_err(io::Error::other),
        }
    }

    fn embed_batch(&self, key: &str, request: &BatchRequest) -> io::Result<Vec<Vec<f32>>> {
        let mut delay = self.retry_delay;
        let mut retries = 0;
        let mut rate_limit_retries = 0;
        loop {
            let result = {
                let _permit = self.limiter.acquire();
                let mut response = self
                    .agent
                    .post(&self.endpoint)
                    .header("x-goog-api-key", key)
                    .send_json(request)
                    .map_err(unreachable)?;
                let status = response.status();
                if can_retry(status, retries, rate_limit_retries) {
                    if status == StatusCode::TOO_MANY_REQUESTS {
                        rate_limit_retries += 1;
                    }
                    None
                } else {
                    Some(read_response(
                        status,
                        response.body_mut(),
                        key,
                        request.requests.len(),
                    ))
                }
            };
            if let Some(result) = result {
                return result;
            }
            thread::sleep(delay);
            delay *= 2;
            retries += 1;
        }
    }
}

fn read_response(
    status: StatusCode,
    body: &mut ureq::Body,
    key: &str,
    expected_count: usize,
) -> io::Result<Vec<Vec<f32>>> {
    if !status.is_success() {
        let reason = body.read_json::<ErrorResponse>();
        let reason = reason.map_or(status.to_string(), |response| response.error.message);
        // Some messages say which key was refused.
        let reason = reason.replace(key, HIDDEN_KEY);
        let reason = reason.trim_end_matches('.');
        let message = if status == StatusCode::TOO_MANY_REQUESTS {
            format!("Gemini rate limit reached (429), even after retrying once: {reason}")
        } else {
            format!("Gemini refused it: {reason}")
        };
        return Err(io::Error::other(message));
    }
    let unexpected = || io::Error::other("Gemini sent an unexpected response");
    let response: BatchResponse = body.read_json().map_err(|error| match error {
        ureq::Error::Json(error) if !error.is_io() => unexpected(),
        error => unreachable(error),
    })?;
    let embeddings: Vec<_> = response
        .embeddings
        .into_iter()
        .map(|embedding| embedding.values)
        .collect();
    let is_complete = embeddings.len() == expected_count
        && embeddings.iter().all(|values| values.len() == DIMENSIONS);
    is_complete.then_some(embeddings).ok_or_else(unexpected)
}

fn unreachable(error: ureq::Error) -> io::Error {
    io::Error::other(format!("Couldn't reach Gemini: {error}"))
}

/// Prefers the key in the environment to the one in the variables of a `file`.
/// Blank ones don't count, as `.env.template` has one. Without any, returns a
/// message for the user.
fn find_key(
    environment: Option<String>,
    file: impl IntoIterator<Item = dotenvy::Result<(String, String)>>,
) -> Result<String, String> {
    let filled_in = |key: String| Some(key.trim().to_owned()).filter(|key| !key.is_empty());
    if let Some(key) = environment.and_then(filled_in) {
        return Ok(key);
    }
    let mut has_mistakes = false;
    for variable in file {
        match variable {
            Ok((name, key)) if name == KEY_VARIABLE => {
                if let Some(key) = filled_in(key) {
                    return Ok(key);
                }
            }
            Ok(_) => {}
            // Trying to read the file again could fail forever.
            Err(dotenvy::Error::Io(error)) => {
                return Err(format!(
                    "Couldn't read .env: {error}. Enter your Gemini API key in Settings, or \
                     fix that and restart the app"
                ));
            }
            // Only this line is ignored.
            Err(_) => has_mistakes = true,
        }
    }
    // The mistake itself isn't shown, as there may be a secret in it.
    Err(if has_mistakes {
        format!(
            "There is no {KEY_VARIABLE}, but .env has a line that can't be read, such as one \
             with spaces but no quotes. Enter your key in Settings, or fix the line and \
             restart the app"
        )
    } else {
        "Enter your Gemini API key in Settings".into()
    })
}

/// Whether the same request may work later. Rate limits are only retried once,
/// so the user is told instead of waiting through many backoffs.
fn can_retry(status: StatusCode, retries: u32, rate_limit_retries: u32) -> bool {
    if retries >= MAX_RETRIES {
        return false;
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        rate_limit_retries < RATE_LIMIT_RETRIES
    } else {
        status.is_server_error()
    }
}

impl Embedder for Gemini {
    fn approach(&self) -> &str {
        APPROACH
    }

    fn embed(&self, title: &str, texts: &[String]) -> io::Result<Vec<Vec<f32>>> {
        let key = self.current_key()?;
        let mut embeddings = Vec::with_capacity(texts.len());
        for batch in texts.chunks(BATCH_SIZE) {
            let requests = batch
                .iter()
                .map(|text| EmbedRequest::new(format!("title: {title} | text: {text}")));
            let requests = requests.collect();
            embeddings.extend(self.embed_batch(&key, &BatchRequest { requests })?);
        }
        Ok(embeddings)
    }

    fn embed_query(&self, query: &str) -> io::Result<Vec<f32>> {
        let request = EmbedRequest::new(format!("task: search result | query: {query}"));
        let requests = vec![request];
        let embeddings = self.embed_batch(&self.current_key()?, &BatchRequest { requests })?;
        // There is one for each request.
        Ok(embeddings.into_iter().flatten().collect())
    }

    fn set_api_key(&self, key: Option<&str>) {
        let mut saved = self
            .saved_key
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *saved = key.map(str::to_owned);
    }

    fn set_parallel_embeds(&self, limit: usize) {
        self.limiter.set_limit(limit);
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

    /// Answers one request with each of the `responses`, which are a status and
    /// a body, and returns what was requested.
    fn serve(responses: Vec<(u16, String)>) -> (Gemini, JoinHandle<Vec<Request>>) {
        let responses = responses.into_iter().map(|(status, body)| {
            let length = body.len();
            format!("HTTP/1.1 {status} Status\r\nContent-Length: {length}\r\n\r\n{body}")
        });
        serve_raw(responses.collect())
    }

    /// Like [`serve`], but with everything that is sent. Closes the connection
    /// after each response.
    fn serve_raw(responses: Vec<String>) -> (Gemini, JoinHandle<Vec<Request>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/embed", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let answer = |response: String| {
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
                let response = response.replacen("\r\n", "\r\nConnection: close\r\n", 1);
                stream.get_mut().write_all(response.as_bytes()).unwrap();
                let body = serde_json::from_slice(&body).unwrap();
                Request { head, body }
            };
            responses.into_iter().map(answer).collect()
        });
        let gemini = Gemini::new(Ok(KEY.into()), &endpoint, Duration::ZERO);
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
    fn saved_keys_are_preferred_until_they_are_removed() {
        let (gemini, server) = serve((0..3).map(|_| embeddings(0..1)).collect());
        for key in [Some("saved"), Some("newer"), None] {
            gemini.set_api_key(key);
            gemini.embed("a", &texts(1)).unwrap();
        }
        let requests = server.join().unwrap();
        for (request, key) in requests.iter().zip(["saved", "newer", KEY]) {
            let header = format!("x-goog-api-key: {key}\r\n");
            assert!(request.head.contains(&header), "{}", request.head);
        }
    }

    #[test]
    fn errors_do_not_show_the_key() {
        for saved in [None, Some("saved")] {
            let key = saved.unwrap_or(KEY);
            let message = format!("Consumer 'api_key:{key}' has been suspended.");
            let (gemini, server) = serve(vec![failure(403, &message)]);
            gemini.set_api_key(saved);
            let error = gemini.embed("a", &texts(1)).unwrap_err().to_string();
            server.join().unwrap();
            assert_eq!(
                error,
                "Gemini refused it: Consumer 'api_key:[hidden]' has been suspended"
            );
        }
    }

    #[test]
    fn queries_say_that_they_are_searches() {
        let (gemini, server) = serve(vec![embeddings(7..8)]);
        let embedding = gemini.embed_query("a cat").unwrap();
        assert_eq!((embedding.len(), embedding[0]), (DIMENSIONS, 7.0));
        let request = &server.join().unwrap()[0].body["requests"];
        assert_eq!(request.as_array().unwrap().len(), 1);
        let text = &request[0]["content"]["parts"][0]["text"];
        assert_eq!(text, "task: search result | query: a cat");
    }

    #[test]
    fn only_temporary_failures_are_tried_again() {
        let busy = || failure(429, "Quota exceeded.");
        let (gemini, server) = serve(vec![busy(), failure(503, ""), embeddings(0..1)]);
        assert_eq!(gemini.embed("a", &texts(1)).unwrap().len(), 1);
        assert_eq!(server.join().unwrap().len(), 3);

        // Rate limits (429) are only retried once, then processing stops with a message.
        let attempts = RATE_LIMIT_RETRIES as usize + 1;
        let (gemini, server) = serve((0..attempts).map(|_| busy()).collect());
        let error = gemini.embed("a", &texts(1)).unwrap_err().to_string();
        assert_eq!(
            error,
            "Gemini rate limit reached (429), even after retrying once: Quota exceeded"
        );
        assert_eq!(server.join().unwrap().len(), attempts);

        // A single 429 that clears on retry still succeeds.
        let (gemini, server) = serve(vec![busy(), embeddings(0..1)]);
        assert_eq!(gemini.embed("a", &texts(1)).unwrap().len(), 1);
        assert_eq!(server.join().unwrap().len(), 2);

        // Server errors keep using the full retry budget.
        let attempts = MAX_RETRIES as usize + 1;
        let (gemini, server) = serve(
            (0..attempts)
                .map(|_| failure(503, "Unavailable."))
                .collect(),
        );
        let error = gemini.embed("a", &texts(1)).unwrap_err().to_string();
        assert_eq!(error, "Gemini refused it: Unavailable");
        assert_eq!(server.join().unwrap().len(), attempts);

        let (gemini, server) = serve(vec![failure(400, "API key not valid.")]);
        let error = gemini.embed("a", &texts(1)).unwrap_err().to_string();
        assert_eq!(error, "Gemini refused it: API key not valid");
        server.join().unwrap();
    }

    #[test]
    fn incomplete_responses_are_refused() {
        let short = json!({ "embeddings": [{ "values": [1.0] }] }).to_string();
        // As many as there are texts, but with too few dimensions.
        let small = json!({ "embeddings": [{ "values": [1.0] }, { "values": [1.0] }] });
        let small = small.to_string();
        for response in [
            embeddings(0..1),
            (200, short),
            (200, small),
            (200, "{}".into()),
        ] {
            let (gemini, server) = serve(vec![response]);
            let error = gemini.embed("a", &texts(2)).unwrap_err().to_string();
            assert_eq!(error, "Gemini sent an unexpected response");
            server.join().unwrap();
        }
    }

    #[test]
    fn lost_connections_are_not_mistaken_for_unexpected_responses() {
        for response in [
            "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\n{",
        ] {
            let (gemini, server) = serve_raw(vec![response.into()]);
            let error = gemini.embed("a", &texts(1)).unwrap_err().to_string();
            assert!(error.starts_with("Couldn't reach Gemini: "), "{error}");
            server.join().unwrap();
        }
    }

    #[test]
    fn the_key_is_not_sent_elsewhere() {
        let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
        elsewhere.set_nonblocking(true).unwrap();
        let address = elsewhere.local_addr().unwrap();
        // The first one keeps the method and the body.
        for status in [307, 302] {
            let (gemini, server) = serve_raw(vec![format!(
                "HTTP/1.1 {status} Status\r\nLocation: http://{address}/\r\n\
                 Content-Length: 0\r\n\r\n"
            )]);
            // Following it would take until the timeout.
            let embedding = thread::spawn(move || gemini.embed("a", &texts(1)));
            server.join().unwrap();
            thread::sleep(Duration::from_millis(100));
            let error = elsewhere.accept().unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
            assert!(embedding.join().unwrap().is_err());
        }
    }

    #[test]
    fn keys_in_the_environment_are_preferred_to_the_file() {
        let find = |environment: Option<&str>, file: &str| {
            let file = dotenvy::from_read_iter(file.as_bytes());
            find_key(environment.map(String::from), file).ok()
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
    fn mistakes_in_the_file_only_matter_without_a_key() {
        let find = |file: &str| find_key(None, dotenvy::from_read_iter(file.as_bytes()));
        for mistake in ["NAME=My App\n", "\u{FEFF}# Comment\n"] {
            let file = format!("{mistake}{KEY_VARIABLE}=file\n");
            assert_eq!(find(&file).as_deref(), Ok("file"));
            let error = find(mistake).unwrap_err();
            assert!(error.contains("a line that can't be read"), "{error}");
        }
        // It's on the line that can't be read.
        let error = find("GEMINI_API_KEY=sec ret\n").unwrap_err();
        assert!(error.contains("a line that can't be read"), "{error}");
        assert!(!error.contains("sec"), "{error}");
        assert!(find("").unwrap_err().contains("in Settings"));

        let locked = dotenvy::Error::Io(io::ErrorKind::PermissionDenied.into());
        let error = find_key(None, [Err(locked)]).unwrap_err();
        assert!(error.starts_with("Couldn't read .env"), "{error}");
    }

    #[test]
    fn parallel_requests_do_not_exceed_the_limit() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        for limit in [1, 2] {
            const TOTAL: usize = 5;
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}/embed", listener.local_addr().unwrap());
            let active = Arc::new(AtomicUsize::new(0));
            let peak = Arc::new(AtomicUsize::new(0));
            let server_active = Arc::clone(&active);
            let server_peak = Arc::clone(&peak);
            let server = thread::spawn(move || {
                let workers: Vec<_> = (0..TOTAL)
                    .map(|_| {
                        let (stream, _) = listener.accept().unwrap();
                        let active = Arc::clone(&server_active);
                        let peak = Arc::clone(&server_peak);
                        thread::spawn(move || {
                            let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                            peak.fetch_max(current, Ordering::SeqCst);
                            let mut stream = BufReader::new(stream);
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
                            thread::sleep(Duration::from_millis(50));
                            let (status, body) = embeddings(0..1);
                            let response = format!(
                                "HTTP/1.1 {status} Status\r\nConnection: close\r\n\
                                 Content-Length: {}\r\n\r\n{body}",
                                body.len()
                            );
                            stream.get_mut().write_all(response.as_bytes()).unwrap();
                            active.fetch_sub(1, Ordering::SeqCst);
                        })
                    })
                    .collect();
                for worker in workers {
                    worker.join().unwrap();
                }
            });

            let gemini = Arc::new(Gemini::new(Ok(KEY.into()), &endpoint, Duration::ZERO));
            gemini.set_parallel_embeds(limit);
            let calls: Vec<_> = (0..TOTAL)
                .map(|index| {
                    let gemini = Arc::clone(&gemini);
                    thread::spawn(move || {
                        if index == 0 {
                            gemini.embed_query("search").unwrap();
                        } else {
                            gemini.embed("a", &texts(1)).unwrap();
                        }
                    })
                })
                .collect();
            for call in calls {
                call.join().unwrap();
            }
            server.join().unwrap();
            assert!(
                peak.load(Ordering::SeqCst) <= limit,
                "peak exceeded {limit}"
            );
            assert_eq!(active.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn raising_the_limit_wakes_waiting_calls_and_zero_still_runs() {
        let limiter = Limiter::new(0);
        let permit = limiter.acquire();
        drop(permit);

        let limiter = std::sync::Arc::new(Limiter::new(1));
        let first = limiter.acquire();
        let waiting = std::sync::Arc::clone(&limiter);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let waiter = thread::spawn(move || {
            let _permit = waiting.acquire();
            started_tx.send(()).unwrap();
        });
        assert!(
            started_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "should wait while limit is 1"
        );
        limiter.set_limit(2);
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        waiter.join().unwrap();
        drop(first);
    }

    #[test]
    fn nothing_is_sent_without_a_key_or_text() {
        // Nothing listens there, so sending anything would fail differently.
        let gemini = |key| Gemini::new(key, "http://127.0.0.1:1", Duration::ZERO);
        let error = gemini(find_key(None, []))
            .embed("a", &texts(1))
            .unwrap_err()
            .to_string();
        assert!(error.contains("in Settings"), "{error}");
        assert!(gemini(Ok(KEY.into())).embed("a", &[]).unwrap().is_empty());
        let error = gemini(Ok(KEY.into())).embed("a", &texts(1)).unwrap_err();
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

    /// Like the other one, but for searches.
    #[test]
    #[ignore = "needs a key and sends text to Gemini"]
    fn live_queries_are_closest_to_what_answers_them() {
        let texts = ["The cat sat on the mat.", "Interest rates went up."].map(String::from);
        let gemini = Gemini::from_environment();
        let embedded = gemini.embed("test.md", &texts).unwrap();
        let query = gemini.embed_query("Where is the pet?").unwrap();
        let similarity =
            |values: &[f32]| values.iter().zip(&query).map(|(a, b)| a * b).sum::<f32>();
        let (cat, rates) = (similarity(&embedded[0]), similarity(&embedded[1]));
        assert!(cat > rates, "{cat} {rates}");
    }
}
