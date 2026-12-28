//! The HTTP client: HTTPS only (plain `http://` just for this machine), no redirects, a 15 s
//! timeout, and every authenticated request signed afresh.
use super::clock::{Clock, now_ms};
use crate::api::{ApiFailure, ServerUrl};
use crate::auth::{DeviceId, DeviceKey, sign_request};
use flate2::{Compression, write::GzEncoder};
use serde::{Serialize, de::DeserializeOwned};
use std::{io::Write, sync::Arc, time::Duration};
use ureq::{
    Agent,
    config::Config,
    tls::{RootCerts, TlsConfig, TlsProvider},
};

/// An answer bigger than this is not ours: the API's replies are small.
const MAX_RESPONSE: u64 = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

/// A whole release file takes longer than a call to the API.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// `GET` of a public file, unsigned and bound to no server: what `update` downloads. It follows
/// redirects (GitHub keeps release files on another host), each of them https too.
pub fn download(url: &str, max: u64) -> Result<Vec<u8>, String> {
    let config = Config::builder()
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .timeout_connect(Some(TIMEOUT))
        .https_only(true)
        .user_agent("spendbranch-cli")
        .tls_config(tls());
    let failed = |e: ureq::Error| match e {
        ureq::Error::StatusCode(404) => "no release was found".to_owned(),
        e => format!("the download failed ({e})"),
    };
    Agent::new_with_config(config.build())
        .get(url)
        .call()
        .map_err(failed)?
        .into_body()
        .with_config()
        .limit(max)
        .read_to_vec()
        .map_err(failed)
}

/// Who signs: the paired device and its key.
pub struct Signer<'a> {
    pub device: &'a DeviceId,
    pub key: &'a DeviceKey,
}

/// The crypto provider with its TLS 1.2 suites taken out. With none left, rustls does not even
/// offer 1.2 in the hello, so a server that speaks only 1.2 is refused while negotiating.
fn tls13_only() -> Arc<rustls::crypto::CryptoProvider> {
    let mut provider = rustls::crypto::ring::default_provider();
    provider
        .cipher_suites
        .retain(|suite| matches!(suite, rustls::SupportedCipherSuite::Tls13(_)));
    Arc::new(provider)
}

fn tls() -> TlsConfig {
    TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        // TLS 1.3 only: a provider with no older suites cannot negotiate an older version.
        .unversioned_rustls_crypto_provider(tls13_only())
        // The system's trusted roots, so a company's own CA keeps working.
        .root_certs(RootCerts::PlatformVerifier)
        .build()
}

pub struct Client {
    agent: Agent,
    server: ServerUrl,
    clock: Clock,
}

impl Client {
    pub fn new(server: ServerUrl, cli_version: &str) -> Self {
        Self::with_clock(server, cli_version, Box::new(now_ms))
    }

    pub fn with_clock(server: ServerUrl, cli_version: &str, clock: Clock) -> Self {
        Self::build(server, cli_version, clock, TIMEOUT)
    }

    /// A client that gives up sooner than the usual 15 s: for a call someone is waiting on.
    pub fn with_timeout(server: ServerUrl, cli_version: &str, timeout: Duration) -> Self {
        Self::build(server, cli_version, Box::new(now_ms), timeout)
    }

    fn build(server: ServerUrl, cli_version: &str, clock: Clock, timeout: Duration) -> Self {
        let config = Config::builder()
            .timeout_global(Some(timeout))
            // A redirect could carry the signed request to another host: never follow one.
            .max_redirects(0)
            // Errors are read from the body, not raised by the status line.
            .http_status_as_error(false)
            // Belt and braces: `ServerUrl` already refuses plain http to a remote host.
            .https_only(!server.is_loopback())
            .user_agent(format!("spendbranch-cli/{cli_version}"))
            .tls_config(tls());
        // A proxy variable in the environment must not capture a request to this machine.
        let config = if server.is_loopback() {
            config.proxy(None)
        } else {
            config
        };
        Self {
            agent: Agent::new_with_config(config.build()),
            server,
            clock,
        }
    }

    pub fn server(&self) -> &ServerUrl {
        &self.server
    }

    /// `POST` with a JSON body; the answer is read as `R`.
    pub fn post<B: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        signer: Option<&Signer>,
    ) -> Result<R, ApiFailure> {
        let bytes = serde_json::to_vec(body).map_err(|_| ApiFailure::plain(0, "INTERNAL"))?;
        self.json(self.send("POST", path, Some(bytes), signer)?)
    }

    pub fn get<R: DeserializeOwned>(
        &self,
        path: &str,
        signer: Option<&Signer>,
    ) -> Result<R, ApiFailure> {
        self.json(self.send("GET", path, None, signer)?)
    }

    /// `POST` of `body` as JSON, sent gzipped (see `post_json_gzip`).
    pub fn post_gzip<B: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        signer: Option<&Signer>,
    ) -> Result<R, ApiFailure> {
        let bytes = serde_json::to_vec(body).map_err(|_| ApiFailure::plain(0, "INTERNAL"))?;
        self.post_json_gzip(path, &bytes, signer)
    }

    /// `POST` of JSON that is sent gzipped. The signature covers the compressed bytes, the
    /// ones that go on the wire.
    pub fn post_json_gzip<R: DeserializeOwned>(
        &self,
        path: &str,
        json: &[u8],
        signer: Option<&Signer>,
    ) -> Result<R, ApiFailure> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        let compressed = gz
            .write_all(json)
            .and_then(|()| gz.finish())
            .map_err(|_| ApiFailure::plain(0, "INTERNAL"))?;
        self.json(self.send_with("POST", path, Some(compressed), signer, true)?)
    }

    /// `POST` with no body, answered `204`.
    pub fn post_empty(&self, path: &str, signer: Option<&Signer>) -> Result<(), ApiFailure> {
        self.send("POST", path, None, signer).map(|_| ())
    }

    fn json<R: DeserializeOwned>(&self, (status, body): (u16, Vec<u8>)) -> Result<R, ApiFailure> {
        serde_json::from_slice(&body).map_err(|_| ApiFailure::bad_response(status))
    }

    /// One attempt. Calling it again signs again, with a new time and a new nonce.
    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        signer: Option<&Signer>,
    ) -> Result<(u16, Vec<u8>), ApiFailure> {
        self.send_with(method, path, body, signer, false)
    }

    fn send_with(
        &self,
        method: &str,
        path: &str,
        body: Option<Vec<u8>>,
        signer: Option<&Signer>,
        gzip: bool,
    ) -> Result<(u16, Vec<u8>), ApiFailure> {
        let bytes = body.unwrap_or_default();
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.server.base()));
        if !bytes.is_empty() {
            request = request.header("content-type", "application/json");
        }
        if gzip {
            request = request.header("content-encoding", "gzip");
        }
        if let Some(s) = signer {
            for (name, value) in self.signature(s, method, path, &bytes)?.pairs() {
                request = request.header(name, value);
            }
        }
        let request = request.body(bytes).map_err(|_| ApiFailure::network())?;
        let response = self.agent.run(request).map_err(unreached)?;
        answer(response)
    }

    /// The `X-SB-*` headers for this request: a new time and a new nonce every time.
    fn signature(
        &self,
        signer: &Signer,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<crate::auth::SignedHeaders, ApiFailure> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| ApiFailure::plain(0, "NO_ENTROPY"))?;
        Ok(sign_request(
            signer.key,
            signer.device,
            method,
            path,
            (self.clock)(),
            &nonce,
            body,
        ))
    }
}

/// Why the server was not reached, as a fixed code: the error itself may carry the address of a
/// proxy, with a password in it.
pub fn unreached(error: ureq::Error) -> ApiFailure {
    use ureq::Error::{
        ConnectProxyFailed, HostNotFound, InvalidProxyUrl, Io, Rustls, Timeout, Tls,
    };
    let code = match &error {
        HostNotFound => "HOST_NOT_FOUND",
        Timeout(_) => "TIMEOUT",
        Tls(_) | Rustls(_) => "TLS",
        ConnectProxyFailed(_) | InvalidProxyUrl => "PROXY",
        Io(e) if e.get_ref().is_some_and(|inner| inner.is::<rustls::Error>()) => "TLS",
        Io(e) if e.kind() == std::io::ErrorKind::TimedOut => "TIMEOUT",
        _ => return ApiFailure::network(),
    };
    ApiFailure::plain(0, code)
}

/// The status and body of a response (bounded), or the failure it stands for.
fn answer(response: ureq::http::Response<ureq::Body>) -> Result<(u16, Vec<u8>), ApiFailure> {
    let status = response.status().as_u16();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let (retry_after, server_time) = (header("retry-after"), header("x-sb-server-time"));
    let body = response
        .into_body()
        .with_config()
        .limit(MAX_RESPONSE)
        .read_to_vec()
        .map_err(unreached)?;
    if (200..300).contains(&status) {
        Ok((status, body))
    } else {
        Err(ApiFailure::from_response(
            status,
            &body,
            retry_after.as_deref(),
            server_time.as_deref(),
        ))
    }
}
