//! Implements gpui's `HttpClient` with reqwest (rustls), to fetch remote resources such as images.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use futures::AsyncReadExt as _;
use futures::future::BoxFuture;
use http_client::http::{self, HeaderValue};
use http_client::{AsyncBody, RedirectPolicy, RequestTimeout, Url};
use rustls_platform_verifier::BuilderVerifierExt as _;

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY_BYTES: u64 = 20 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;

/// A request extension that replaces the client's body limit for that request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaxBodyBytes(pub u64);

#[derive(Clone, Copy)]
struct Config {
    timeout: Duration,
    max_body_bytes: u64,
    https_only: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            timeout: TIMEOUT,
            max_body_bytes: MAX_BODY_BYTES,
            https_only: true,
        }
    }
}

struct Runtime {
    handle: tokio::runtime::Handle,
    no_follow: reqwest::Client,
    follow: reqwest::Client,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only tests read the selected verifier")
    )]
    verifier: Verifier,
}

impl Runtime {
    fn start(config: Config, tls: rustls::ClientConfig, verifier: Verifier) -> Result<Self> {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("http".into())
            .spawn(move || {
                let started = (|| -> Result<_> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    let no_follow =
                        build_client(config, tls.clone(), reqwest::redirect::Policy::none())?;
                    let follow = build_client(config, tls, redirect_policy(config))?;
                    Ok((runtime, no_follow, follow))
                })();
                match started {
                    Ok((runtime, no_follow, follow)) => {
                        let handle = runtime.handle().clone();
                        let _ = sender.send(Ok(Self {
                            handle,
                            no_follow,
                            follow,
                            verifier,
                        }));
                        runtime.block_on(std::future::pending::<()>());
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error));
                    }
                }
            })
            .context("failed to create the HTTP thread")?;
        receiver.recv().context("the HTTP thread did not start")?
    }
}

fn build_client(
    config: Config,
    tls: rustls::ClientConfig,
    redirect: reqwest::redirect::Policy,
) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .user_agent(user_agent())
        .redirect(redirect)
        .timeout(config.timeout)
        .build()?)
}

#[derive(Debug, PartialEq, Eq)]
enum Verifier {
    /// The OS verifier also accepts certificates from corporate CAs and TLS-inspecting proxies.
    Platform,
    WebpkiRoots,
}

fn tls_config() -> (rustls::ClientConfig, Verifier) {
    let (mut config, verifier) = match platform_config() {
        Ok(config) => (config, Verifier::Platform),
        Err(error) => {
            log::warn!(
                "the OS certificate verifier is unavailable, so falling back to the bundled root certificates: {error}"
            );
            (webpki_config(), Verifier::WebpkiRoots)
        }
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    (config, verifier)
}

#[expect(
    deprecated,
    reason = "since rustls 0.23.48, ring::default_provider is deprecated because it lacks post-quantum key exchange"
)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn platform_config() -> Result<rustls::ClientConfig, rustls::Error> {
    Ok(rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth())
}

fn webpki_config() -> rustls::ClientConfig {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("the ring provider supports the default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

fn redirect_policy(config: Config) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        match redirect_refusal(config, attempt.previous().len(), attempt.url().scheme()) {
            Some(message) => attempt.error(message),
            None => attempt.follow(),
        }
    })
}

/// The reason a redirect is refused, or `None` when it is followed.
fn redirect_refusal(config: Config, followed: usize, scheme: &str) -> Option<&'static str> {
    if followed >= MAX_REDIRECTS {
        Some("too many redirects")
    } else if config.https_only && scheme != "https" {
        Some("redirect to a non-https URL")
    } else {
        None
    }
}

fn user_agent() -> String {
    format!("specula/{}", env!("CARGO_PKG_VERSION"))
}

/// Fetches https URLs only. The tokio runtime is created on a dedicated single thread at the first
/// request.
pub struct ReqwestClient {
    config: Config,
    user_agent: HeaderValue,
    runtime: OnceLock<std::result::Result<Arc<Runtime>, String>>,
}

impl ReqwestClient {
    pub fn new() -> Self {
        Self::with_config(Config::default())
    }

    fn with_config(config: Config) -> Self {
        Self {
            config,
            user_agent: HeaderValue::from_str(&user_agent())
                .expect("the User-Agent consists of ASCII only"),
            runtime: OnceLock::new(),
        }
    }

    fn runtime(&self) -> Result<Arc<Runtime>> {
        self.runtime
            .get_or_init(|| {
                let (tls, verifier) = tls_config();
                Runtime::start(self.config, tls, verifier)
                    .map(Arc::new)
                    .map_err(|error| format!("{error:#}"))
            })
            .clone()
            .map_err(|message| anyhow!(message))
    }
}

impl Default for ReqwestClient {
    fn default() -> Self {
        Self::new()
    }
}

impl http_client::HttpClient for ReqwestClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(&self.user_agent)
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        req: http::Request<AsyncBody>,
    ) -> BoxFuture<'static, Result<http::Response<AsyncBody>>> {
        let config = self.config;
        let runtime = if is_allowed(config, req.uri()) {
            self.runtime()
        } else {
            Err(anyhow!("refusing to fetch a non-https URL: {}", req.uri()))
        };
        Box::pin(async move {
            let runtime = runtime?;
            let (parts, mut body) = req.into_parts();
            let mut bytes = Vec::new();
            body.read_to_end(&mut bytes).await?;
            let client = match parts.extensions.get::<RedirectPolicy>() {
                Some(RedirectPolicy::FollowLimit(_) | RedirectPolicy::FollowAll) => {
                    runtime.follow.clone()
                }
                _ => runtime.no_follow.clone(),
            };
            let max_body_bytes = parts
                .extensions
                .get::<MaxBodyBytes>()
                .map_or(config.max_body_bytes, |limit| limit.0);
            let mut request = client
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers)
                .body(bytes);
            if let Some(RequestTimeout(timeout)) = parts.extensions.get::<RequestTimeout>() {
                request = request.timeout(*timeout);
            }
            let mut task = AbortOnDrop(runtime.handle.spawn(fetch(request, max_body_bytes)));
            (&mut task.0)
                .await
                .context("the HTTP request stopped midway")?
        })
    }
}

/// When the caller drops the future, the tokio task is aborted too.
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn is_allowed(config: Config, uri: &http::Uri) -> bool {
    !config.https_only || uri.scheme_str() == Some("https")
}

/// Errors when the body exceeds the limit. A non-2xx response is returned with an empty body
/// without reading the body.
async fn fetch(
    request: reqwest::RequestBuilder,
    max_body_bytes: u64,
) -> Result<http::Response<AsyncBody>> {
    let mut response = request.send().await?;
    let mut builder = http::Response::builder().status(response.status());
    if let Some(headers) = builder.headers_mut() {
        *headers = response.headers().clone();
    }
    if !response.status().is_success() {
        return Ok(builder.body(AsyncBody::empty())?);
    }
    if response
        .content_length()
        .is_some_and(|length| length > max_body_bytes)
    {
        bail!("the body exceeds {max_body_bytes} bytes");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() as u64 + chunk.len() as u64 > max_body_bytes {
            bail!("the body exceeds {max_body_bytes} bytes");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(builder.body(AsyncBody::from(body))?)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use futures::executor::block_on;
    use http_client::{HttpClient as _, HttpRequestExt as _};

    use super::*;

    fn serve(respond: fn(&mut std::net::TcpStream, &str)) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let connections = Arc::new(AtomicUsize::new(0));
        let counter = connections.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                counter.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        if stream.read(&mut byte).unwrap_or(0) == 0 {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    respond(&mut stream, &path);
                });
            }
        });
        (base, connections)
    }

    fn test_client(timeout: Duration, max_body_bytes: u64) -> ReqwestClient {
        ReqwestClient::with_config(Config {
            timeout,
            max_body_bytes,
            https_only: false,
        })
    }

    fn get(client: &ReqwestClient, url: &str, follow: bool) -> Result<(u16, Vec<u8>)> {
        block_on(async {
            let response = client.get(url, AsyncBody::empty(), follow).await?;
            let status = response.status().as_u16();
            let mut body = Vec::new();
            response.into_body().read_to_end(&mut body).await?;
            Ok((status, body))
        })
    }

    fn respond_ok(stream: &mut std::net::TcpStream, _path: &str) {
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello");
    }

    // Summary: A response whose body is within the limit comes back with its status and body
    // unchanged.
    #[test]
    fn returns_status_and_body_within_the_limit() {
        // Arrange: Prepare a server that returns a 5-byte body and a client with a 5-byte limit.
        let (base, _) = serve(respond_ok);
        let client = test_client(Duration::from_secs(5), 5);

        // Act: Fetch.
        let result = get(&client, &format!("{base}/a"), false).unwrap();

        // Assert: 200 and `hello` come back.
        assert_eq!(result, (200, b"hello".to_vec()));
    }

    // Summary: A response whose body exceeds the limit is an error, whether or not Content-Length
    // announces it.
    #[test]
    fn body_over_the_limit_is_an_error() {
        // Arrange: Prepare a client with a 4-byte limit and servers that do and do not announce the
        // length.
        let client = test_client(Duration::from_secs(5), 4);
        let (declared, _) = serve(respond_ok);
        let (undeclared, _) = serve(|stream, _| {
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello world");
        });

        // Act: Fetch from each.
        let declared = get(&client, &format!("{declared}/"), false);
        let undeclared = get(&client, &format!("{undeclared}/"), false);

        // Assert: Both fail with an over-the-limit error.
        assert!(declared.unwrap_err().to_string().contains("exceeds"));
        assert!(undeclared.unwrap_err().to_string().contains("exceeds"));
    }

    // Summary: A request with `MaxBodyBytes` is cut at its own limit, whether that is above or below
    // the client's, and a request without it keeps the client's limit.
    #[test]
    fn the_body_limit_extension_replaces_the_limit_of_one_request() {
        // Arrange: A server with a body over the client's limit at `/over` and a small body under
        // it at `/under`, and a client with the default limit.
        const LOWERED: u64 = 1024;
        const UNDER_BYTES: usize = 2 * LOWERED as usize;
        let (base, _) = serve(|stream, path| {
            let size = if path == "/over" {
                MAX_BODY_BYTES as usize + 1
            } else {
                UNDER_BYTES
            };
            let body = vec![b'x'; size];
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        });
        let client = test_client(Duration::from_secs(60), MAX_BODY_BYTES);
        let get_with = |path: &str, limit: Option<u64>| {
            let request = http::Request::builder()
                .uri(format!("{base}{path}"))
                .when_some(limit, |builder, limit| {
                    builder.extension(MaxBodyBytes(limit))
                })
                .body(AsyncBody::empty())
                .unwrap();
            block_on(async {
                let response = client.send(request).await?;
                let mut body = Vec::new();
                response.into_body().read_to_end(&mut body).await?;
                Ok::<_, anyhow::Error>(body.len())
            })
        };

        // Act: Fetch the large body without the extension, with a higher limit, and with a lower
        // one, and the small body without the extension and with the lower limit.
        let default = get_with("/over", None);
        let raised = get_with("/over", Some(MAX_BODY_BYTES * 10));
        let lowered = get_with("/over", Some(LOWERED));
        let small_default = get_with("/under", None);
        let small_lowered = get_with("/under", Some(LOWERED));

        // Assert: The default limit cuts the large body, the raised limit lets it through, the
        // lowered limit cuts it, and the lowered limit cuts the small body that the default lets
        // through.
        assert!(default.unwrap_err().to_string().contains("exceeds"));
        assert_eq!(raised.unwrap(), MAX_BODY_BYTES as usize + 1);
        assert!(lowered.unwrap_err().to_string().contains("exceeds"));
        assert_eq!(small_default.unwrap(), UNDER_BYTES);
        assert!(small_lowered.unwrap_err().to_string().contains("exceeds"));
    }

    // Summary: A request with `RequestTimeout` fails at its own deadline, not at the client's.
    #[test]
    fn the_timeout_extension_replaces_the_deadline_of_one_request() {
        // Arrange: A server that never answers and a client whose deadline is a minute.
        let (base, _) = serve(|_, _| std::thread::park());
        let client = test_client(Duration::from_secs(60), MAX_BODY_BYTES);
        let request = http::Request::builder()
            .uri(format!("{base}/"))
            .extension(RequestTimeout(Duration::from_millis(300)))
            .body(AsyncBody::empty())
            .unwrap();

        // Act: Send it and measure the elapsed time.
        let started = Instant::now();
        let result = block_on(client.send(request));

        // Assert: It failed long before the client's own deadline.
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    // Summary: A request whose response does not finish by the timeout fails within the timeout.
    #[test]
    fn slow_response_is_cut_off_by_the_timeout() {
        // Arrange: Prepare a server that waits 3 seconds without responding and a client with a
        // 300ms timeout.
        let (base, _) = serve(|_, _| std::thread::sleep(Duration::from_secs(3)));
        let client = test_client(Duration::from_millis(300), MAX_BODY_BYTES);

        // Act: Fetch and measure the elapsed time.
        let started = Instant::now();
        let result = get(&client, &format!("{base}/"), false);

        // Assert: It fails and returns before the 3 seconds the server waits.
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    // Summary: An http URL fails without connecting to the server under the default config.
    #[test]
    fn http_url_is_rejected_without_connecting() {
        // Arrange: Prepare a server that counts connections, a client with the default config, and
        // a client that allows http.
        let (base, connections) = serve(respond_ok);
        let client = ReqwestClient::new();
        let allowing_http = test_client(Duration::from_secs(5), MAX_BODY_BYTES);

        // Act: Fetch an http URL with the default config, then fetch the same server with the
        // http-allowing client.
        let result = get(&client, &format!("{base}/a"), false);
        let later = get(&allowing_http, &format!("{base}/b"), false);

        // Assert: The default config fails, the server sees only the later connection, and no
        // runtime is created.
        assert!(result.unwrap_err().to_string().contains("non-https"));
        assert_eq!(later.unwrap().0, 200);
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        assert!(client.runtime.get().is_none());
    }

    // Summary: With redirects disabled the response comes back as is; with redirects enabled the
    // destination body comes back.
    #[test]
    fn redirect_is_followed_only_when_asked() {
        // Arrange: Prepare a server that redirects `/from` to `/to`.
        let (base, _) = serve(|stream, path| {
            let response: &[u8] = if path == "/from" {
                b"HTTP/1.1 302 Found\r\nLocation: /to\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            } else {
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
            };
            let _ = stream.write_all(response);
        });
        let client = test_client(Duration::from_secs(5), MAX_BODY_BYTES);

        // Act: Fetch without following and with following.
        let not_followed = get(&client, &format!("{base}/from"), false).unwrap();
        let followed = get(&client, &format!("{base}/from"), true).unwrap();

        // Assert: Without following it gives 302; with following it gives the destination's 200 and
        // body.
        assert_eq!(not_followed.0, 302);
        assert_eq!(followed, (200, b"ok".to_vec()));
    }

    // Summary: The production config times out at 30 seconds, caps the body at 20MB, and fetches
    // https only.
    #[test]
    fn default_config_has_the_documented_limits() {
        // Act: Take the default config and the default client's config.
        let config = Config::default();
        let client = ReqwestClient::new();

        // Assert: The timeout is 30 seconds, the body limit is 20MB, https only, and the client
        // holds the same config.
        assert_eq!(config.timeout, Duration::from_secs(30));
        assert_eq!(config.max_body_bytes, 20 * 1024 * 1024);
        assert!(config.https_only);
        assert_eq!(client.config.timeout, config.timeout);
        assert_eq!(client.config.max_body_bytes, config.max_body_bytes);
        assert!(client.config.https_only);
    }

    // Summary: Redirects to non-https and beyond 10 hops are refused, while redirects up to the
    // 10th to https are followed.
    #[test]
    fn redirect_refusal_checks_scheme_and_count() {
        // Arrange: The production config and a config with the https check disabled.
        let strict = Config::default();
        let loose = Config {
            https_only: false,
            ..strict
        };

        // Act & Assert: Whether a refusal reason exists is determined by each destination and hop
        // count.
        assert_eq!(redirect_refusal(strict, 0, "https"), None);
        assert_eq!(redirect_refusal(strict, 9, "https"), None);
        assert!(redirect_refusal(strict, 10, "https").is_some());
        assert!(
            redirect_refusal(strict, 0, "http")
                .unwrap()
                .contains("https")
        );
        assert_eq!(redirect_refusal(loose, 0, "http"), None);
    }

    // Summary: A non-2xx response returns its status and an empty body without reading the body,
    // and does not error even when the body exceeds the limit.
    #[test]
    fn error_status_returns_empty_body_without_reading_it() {
        // Arrange: Prepare a client with a 4-byte limit and a server that returns a 404 with a
        // 5-byte body.
        let client = test_client(Duration::from_secs(5), 4);
        let (base, _) = serve(|stream, _| {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
            );
        });

        // Act: Fetch.
        let result = get(&client, &format!("{base}/"), false).unwrap();

        // Assert: 404 and an empty body come back.
        assert_eq!(result, (404, Vec::new()));
    }

    // Summary: When the caller drops the future midway, the connection to the server is closed too.
    #[test]
    fn dropping_the_future_closes_the_connection() {
        // Arrange: Prepare a server that, once it accepts a connection, keeps reading until the
        // peer closes, and a client with the default timeout.
        static CLOSED: AtomicUsize = AtomicUsize::new(0);
        let (base, connections) = serve(|stream, _| {
            let mut buffer = [0u8; 1];
            while stream.read(&mut buffer).unwrap_or(0) != 0 {}
            CLOSED.fetch_add(1, Ordering::SeqCst);
        });
        let client = test_client(Duration::from_secs(30), MAX_BODY_BYTES);
        let mut request = client.get(&format!("{base}/"), AsyncBody::empty(), false);
        let mut context = std::task::Context::from_waker(futures::task::noop_waker_ref());

        // Act: Poll once to start the request, wait until the server accepts the connection, then
        // drop the future.
        assert!(request.as_mut().poll(&mut context).is_pending());
        assert!(test_wait::wait_until(
            || connections.load(Ordering::SeqCst) != 0
        ));
        drop(request);

        // Assert: The server learns of the closed connection within the time limit.
        assert!(test_wait::wait_until(|| CLOSED.load(Ordering::SeqCst) != 0));
        assert_eq!(CLOSED.load(Ordering::SeqCst), 1);
    }

    // Summary: On macOS, the default client's runtime selects the OS verifier.
    #[cfg(target_os = "macos")]
    #[test]
    fn default_client_uses_the_platform_verifier_on_macos() {
        // Arrange: Prepare the default client.
        let client = ReqwestClient::new();

        // Act: Create the runtime.
        let runtime = client.runtime().unwrap();

        // Assert: The OS verifier is selected.
        assert_eq!(runtime.verifier, Verifier::Platform);
    }

    // Summary: The selected TLS config offers only http/1.1 via ALPN.
    #[test]
    fn selected_tls_config_offers_only_http1_through_alpn() {
        // Act: Select the default TLS config.
        let (config, _) = tls_config();

        // Assert: ALPN is only http/1.1.
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
    }

    fn serve_https(certificate: &str) -> String {
        use rustls::pki_types::pem::PemObject as _;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};

        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata");
        let certs = CertificateDer::pem_file_iter(format!("{dir}/{certificate}"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_file(format!("{dir}/test-only-key.pem")).unwrap();
        let server = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(certs, key)
                .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("https://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let server = server.clone();
                std::thread::spawn(move || {
                    let Ok(connection) = rustls::ServerConnection::new(server) else {
                        return;
                    };
                    let mut tls = rustls::StreamOwned::new(connection, stream);
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        if tls.read(&mut byte).unwrap_or(0) == 0 {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let _ = tls.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                    );
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                });
            }
        });
        base
    }

    fn client_trusting(certificate: &str) -> ReqwestClient {
        use rustls::pki_types::CertificateDer;
        use rustls::pki_types::pem::PemObject as _;

        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata");
        let mut roots = rustls::RootCertStore::empty();
        for certificate in CertificateDer::pem_file_iter(format!("{dir}/{certificate}")).unwrap() {
            roots.add(certificate.unwrap()).unwrap();
        }
        let mut tls = rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];

        let client = ReqwestClient::new();
        let runtime = Runtime::start(client.config, tls, Verifier::WebpkiRoots).unwrap();
        client.runtime.set(Ok(Arc::new(runtime))).ok().unwrap();
        client
    }

    // Summary: The client verifies the https server's certificate against the roots in the TLS
    // config it was given.
    #[test]
    fn client_verifies_https_with_the_given_tls_config() {
        // Arrange: Prepare an https server that answers with a self-signed certificate and a client
        // that trusts only that certificate.
        let base = serve_https("test-only-cert.pem");
        let client = client_trusting("test-only-cert.pem");

        // Act: Fetch.
        let result = get(&client, &format!("{base}/"), false).unwrap();

        // Assert: 200 and the body come back.
        assert_eq!(result, (200, b"hello".to_vec()));
    }

    // Summary: It cannot connect to a server whose certificate is not among the roots in the TLS
    // config it was given.
    #[test]
    fn client_rejects_a_certificate_outside_the_given_roots() {
        // Arrange: Prepare an https server that answers with a self-signed certificate and a client
        // that does not trust that certificate.
        let base = serve_https("test-only-cert.pem");
        let client = client_trusting("test-only-other-cert.pem");

        // Act: Fetch.
        let result = get(&client, &format!("{base}/"), false);

        // Assert: It fails.
        assert!(result.is_err());
    }
}
