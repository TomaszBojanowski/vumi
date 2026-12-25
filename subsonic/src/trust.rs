//! Which certificates the client accepts: those the computer trusts and, at
//! one address, one certificate more that the user has accepted.

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, OtherError, SignatureScheme};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// Where systems keep the authorities they trust, in one file.
const AUTHORITIES: [&str; 4] = [
    // Fedora, and the GNOME runtime of the Flatpak.
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    // Debian, Ubuntu, Arch.
    "/etc/ssl/certs/ca-certificates.crt",
    // openSUSE.
    "/etc/ssl/ca-bundle.pem",
    // Alpine.
    "/etc/ssl/cert.pem",
];

/// The certificate the user has accepted, shared by all the clients of the
/// account and by the player: accepting another one reaches them all.
#[derive(Clone, Default)]
pub struct Trust(Arc<Inner>);

#[derive(Default)]
struct Inner {
    accepted: Mutex<Option<Accepted>>,
    /// Told when the accepted certificate is no longer needed (found_normal).
    on_forgotten: Option<Box<dyn Fn() + Send + Sync>>,
}

struct Accepted {
    /// Scheme, host and port (origin()).
    origin: String,
    certificate: Vec<u8>,
}

impl Trust {
    /// `on_forgotten` runs, on any thread, when a certificate the computer
    /// trusts has taken the place of the accepted one.
    pub fn new(on_forgotten: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner {
            accepted: Mutex::default(),
            on_forgotten: Some(Box::new(on_forgotten)),
        }))
    }

    fn accepted(&self) -> std::sync::MutexGuard<'_, Option<Accepted>> {
        self.0
            .accepted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// From now on `certificate` (DER), and no other, is good at `address`.
    pub fn accept(&self, address: &str, certificate: Vec<u8>) {
        *self.accepted() = origin(address).map(|origin| Accepted {
            origin,
            certificate,
        });
    }

    pub fn forget(&self) {
        *self.accepted() = None;
    }

    /// The certificate accepted at `address`, if any.
    pub fn accepted_at(&self, address: &str) -> Option<Vec<u8>> {
        let origin = origin(address)?;
        self.accepted()
            .as_ref()
            .filter(|accepted| accepted.origin == origin)
            .map(|accepted| accepted.certificate.clone())
    }

    /// The computer trusts the server's certificate: the accepted one goes, so
    /// its return has to be accepted anew.
    fn found_normal(&self, address: &str) {
        if self.accepted_at(address).is_none() {
            return;
        }
        self.forget();
        if let Some(on_forgotten) = &self.0.on_forgotten {
            on_forgotten();
        }
    }
}

/// Scheme, host and port of an address: what a certificate is accepted for.
fn origin(address: &str) -> Option<String> {
    let url = reqwest::Url::parse(address).ok()?;
    url.has_host().then(|| url.origin().ascii_serialization())
}

/// A server's certificate the client did not accept. Nothing was sent.
#[derive(Clone, PartialEq, thiserror::Error)]
#[error("the certificate of {address} is not trusted")]
pub struct Refused {
    /// The address of the server.
    pub address: String,
    /// The certificate itself (DER).
    pub certificate: Vec<u8>,
    /// When it expired (Unix time), if nothing else is wrong with it.
    pub expired: Option<u64>,
}

/// Without the bytes of the certificate: this ends up in the log.
impl std::fmt::Debug for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

/// The authorities the computer trusts; SSL_CERT_FILE, as for OpenSSL, names
/// another file of them. Read once.
fn authorities() -> Arc<rustls::RootCertStore> {
    static ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
    let read = || {
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(read_authorities());
        Arc::new(roots)
    };
    ROOTS.get_or_init(read).clone()
}

fn read_authorities() -> Vec<CertificateDer<'static>> {
    let file = std::env::var_os("SSL_CERT_FILE")
        .map(PathBuf::from)
        .or_else(|| {
            AUTHORITIES
                .map(PathBuf::from)
                .into_iter()
                .find(|file| file.exists())
        });
    let Some(file) = file else {
        return Vec::new();
    };
    match CertificateDer::pem_file_iter(&file) {
        Ok(certificates) => certificates.filter_map(Result::ok).collect(),
        Err(e) => {
            eprintln!("Could not read {}: {e}", file.display());
            Vec::new()
        }
    }
}

/// The TLS settings of a client for the server at `address`.
pub(crate) fn tls_config(address: &str, trust: &Trust) -> rustls::ClientConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    // None without a single authority on the computer.
    let normal = WebPkiServerVerifier::builder_with_provider(authorities(), provider.clone())
        .build()
        .ok();
    let verifier = Verifier {
        normal,
        provider: provider.clone(),
        address: origin(address).unwrap_or_default(),
        trust: trust.clone(),
    };
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring has the default TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    // A resumed session shows no certificate to check.
    config.resumption = rustls::client::Resumption::disabled();
    config
}

/// The normal check first; what fails it passes only as the accepted
/// certificate, the same to the last byte, at its own address. The server has
/// to prove either way that it holds the key (the signature checks).
struct Verifier {
    normal: Option<Arc<WebPkiServerVerifier>>,
    provider: Arc<CryptoProvider>,
    /// The server the client is for.
    address: String,
    trust: Trust,
}

impl std::fmt::Debug for Verifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Verifier").finish_non_exhaustive()
    }
}

impl Verifier {
    /// Whether `name` is the server the client is for: a redirect, from http
    /// too, may have led to another one.
    fn is_own_server(&self, name: &ServerName<'_>) -> bool {
        reqwest::Url::parse(&self.address).is_ok_and(|url| {
            url.scheme() == "https"
                && url
                    .host_str()
                    .is_some_and(|host| host.trim_matches(['[', ']']) == name.to_str())
        })
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        certificate: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let check = |at: UnixTime| match &self.normal {
            Some(normal) => normal.verify_server_cert(certificate, intermediates, name, ocsp, at),
            None => Err(CertificateError::UnknownIssuer.into()),
        };
        let own = self.is_own_server(name);
        let error = match check(now) {
            Ok(verified) => {
                if own {
                    self.trust.found_normal(&self.address);
                }
                return Ok(verified);
            }
            Err(error) => error,
        };
        // Accepting it would not help: another server, or a certificate the
        // client cannot read (very old ones).
        if !own || rustls::server::ParsedCertificate::try_from(certificate).is_err() {
            return Err(error);
        }
        if self.trust.accepted_at(&self.address).as_deref() == Some(certificate.as_ref()) {
            return Ok(ServerCertVerified::assertion());
        }
        let expired = match error {
            rustls::Error::InvalidCertificate(CertificateError::ExpiredContext {
                not_after,
                ..
            }) if check(not_after).is_ok() => Some(not_after.as_secs()),
            _ => None,
        };
        let refused = Refused {
            address: self.address.clone(),
            certificate: certificate.to_vec(),
            expired,
        };
        Err(CertificateError::Other(OtherError(Arc::new(refused))).into())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, certificate, signature, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, certificate, signature, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A redirect the client does not follow: from https to http, or away from the
/// server whose certificate the user has accepted.
#[derive(Debug, thiserror::Error)]
#[error("redirected to a connection that is not secure")]
pub(crate) struct UnsafeRedirect;

/// What in the causes of a failed request was about the secure connection.
pub(crate) enum Insecure {
    Refused(Refused),
    Other,
}

pub(crate) fn insecure(error: &reqwest::Error) -> Option<Insecure> {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = cause {
        match error.downcast_ref::<rustls::Error>() {
            Some(rustls::Error::InvalidCertificate(CertificateError::Other(other))) => {
                return Some(match other.0.downcast_ref::<Refused>() {
                    Some(refused) => Insecure::Refused(refused.clone()),
                    None => Insecure::Other,
                });
            }
            Some(_) => return Some(Insecure::Other),
            None if error.is::<UnsafeRedirect>() => return Some(Insecure::Other),
            // An io::Error leaves out what it wraps from its sources.
            None => {
                cause = match error.downcast_ref::<std::io::Error>() {
                    Some(io) => io.get_ref().map(|inner| inner as _),
                    None => error.source(),
                }
            }
        }
    }
    None
}
