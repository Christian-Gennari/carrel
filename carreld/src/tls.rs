//! TLS for the client.
//!
//! Three modes:
//! - `Pinned`: accept exactly the certificate whose DER SHA-256 matches the
//!   fingerprint obtained at pairing. This is what a self-hosted server uses;
//!   hostnames and CA chains are irrelevant because the certificate is pinned.
//! - `AcceptAny`: used only while pairing, before a fingerprint exists. The
//!   observed fingerprint is recorded and must match the one the server
//!   reports, so a man-in-the-middle cannot silently swap certificates.
//! - `SystemRoots`: normal CA verification for hosted services such as Nostos.
//! - `ClockProbe`: the `SystemRoots` check, but a certificate that is valid
//!   only at another time is accepted, and the time window it implies is
//!   recorded. Used only to read the server's clock (see `clock.rs`).

use std::fmt;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use carrel_protocol::{decode_sha256_hex, sha256_hex};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};

/// How the client decides whether to trust the server certificate.
#[derive(Debug, Clone)]
pub enum TlsMode {
    /// Trust only this SHA-256 fingerprint (lowercase or uppercase hex).
    Pinned(String),
    /// Accept the certificate and record its fingerprint. Pairing only.
    AcceptAny,
    /// Normal web PKI roots (hosted servers).
    SystemRoots,
    /// Web PKI roots, any time. Clock correction only; never send data.
    ClockProbe,
}

/// Fingerprint observed during the TLS handshake, if recording was requested.
#[derive(Clone, Default)]
pub struct ObservedCert {
    inner: Arc<Mutex<Option<String>>>,
    publicly_trusted: Arc<Mutex<bool>>,
    window: Arc<Mutex<Option<TimeWindow>>>,
}

/// The time span in which a `ClockProbe` certificate chain is valid, as far
/// as the handshake showed it: `not_before` when the device clock was too
/// early, `not_after` when it was too late (Unix seconds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimeWindow {
    pub not_before: Option<i64>,
    pub not_after: Option<i64>,
}

impl ObservedCert {
    /// Lowercase hex SHA-256 of the leaf certificate seen on the wire.
    pub fn get(&self) -> Option<String> {
        self.inner.lock().ok().and_then(|value| value.clone())
    }

    /// True when the observed certificate chain is valid for the host name
    /// against the public web PKI roots.
    pub fn publicly_trusted(&self) -> bool {
        self.publicly_trusted
            .lock()
            .map(|value| *value)
            .unwrap_or(false)
    }

    /// The validity window a `ClockProbe` handshake accepted.
    pub fn window(&self) -> Option<TimeWindow> {
        self.window.lock().ok().and_then(|value| *value)
    }

    fn record_window(&self, window: TimeWindow) {
        if let Ok(mut value) = self.window.lock() {
            *value = Some(window);
        }
    }

    fn record(&self, fingerprint: String, publicly_trusted: bool) {
        if let Ok(mut value) = self.inner.lock() {
            *value = Some(fingerprint);
        }
        if let Ok(mut value) = self.publicly_trusted.lock() {
            *value = publicly_trusted;
        }
    }
}

fn public_verifier(provider: &Arc<CryptoProvider>) -> Result<Arc<WebPkiServerVerifier>> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .context("build web PKI verifier")
}

/// Build a rustls client config for the given mode, plus the observation slot.
pub fn client_config(mode: &TlsMode) -> Result<(rustls::ClientConfig, ObservedCert)> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let observed = ObservedCert::default();
    let verifier: Arc<dyn ServerCertVerifier> = match mode {
        TlsMode::Pinned(fingerprint) => {
            let pin = decode_sha256_hex(fingerprint)
                .with_context(|| format!("invalid certificate fingerprint {fingerprint:?}"))?;
            Arc::new(PinnedVerifier {
                pin,
                provider: provider.clone(),
            })
        }
        TlsMode::AcceptAny => Arc::new(RecordingVerifier {
            provider: provider.clone(),
            observed: observed.clone(),
            public: public_verifier(&provider)?,
        }),
        TlsMode::SystemRoots => Arc::new(SystemVerifier {
            inner: public_verifier(&provider)?,
        }),
        TlsMode::ClockProbe => Arc::new(ClockProbeVerifier {
            inner: public_verifier(&provider)?,
            observed: observed.clone(),
        }),
    };

    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("rustls protocol versions")?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((config, observed))
}

fn verify_signature(
    provider: &CryptoProvider,
    message: &[u8],
    certificate: &CertificateDer<'_>,
    signature: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    rustls::crypto::verify_tls13_signature(
        message,
        certificate,
        signature,
        &provider.signature_verification_algorithms,
    )
}

fn verify_signature_tls12(
    provider: &CryptoProvider,
    message: &[u8],
    certificate: &CertificateDer<'_>,
    signature: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, Error> {
    rustls::crypto::verify_tls12_signature(
        message,
        certificate,
        signature,
        &provider.signature_verification_algorithms,
    )
}

struct PinnedVerifier {
    pin: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl fmt::Debug for PinnedVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PinnedVerifier")
    }
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let observed = decode_hex_digest(end_entity.as_ref());
        if observed == self.pin {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::General(
                "server certificate does not match the pinned fingerprint".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature_tls12(&self.provider, message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature(&self.provider, message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct RecordingVerifier {
    provider: Arc<CryptoProvider>,
    observed: ObservedCert,
    public: Arc<WebPkiServerVerifier>,
}

impl fmt::Debug for RecordingVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecordingVerifier")
    }
}

impl ServerCertVerifier for RecordingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let publicly_trusted = self
            .public
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            .is_ok();
        self.observed
            .record(sha256_hex(end_entity.as_ref()), publicly_trusted);
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature_tls12(&self.provider, message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_signature(&self.provider, message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct SystemVerifier {
    inner: Arc<WebPkiServerVerifier>,
}

impl fmt::Debug for SystemVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SystemVerifier")
    }
}

impl ServerCertVerifier for SystemVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner
            .verify_tls12_signature(message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner
            .verify_tls13_signature(message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

/// The web PKI check at the first time the whole chain is valid. A device
/// with a wrong clock (no RTC battery, a slow clock, a certificate renewed
/// minutes ago) gets the server's time through the same chain, host name and
/// signature checks; only the validity time moves, and it is recorded so the
/// server's `Date` must fall inside it.
struct ClockProbeVerifier {
    inner: Arc<WebPkiServerVerifier>,
    observed: ObservedCert,
}

impl fmt::Debug for ClockProbeVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClockProbeVerifier")
    }
}

impl ServerCertVerifier for ClockProbeVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let mut at = now;
        let mut window = TimeWindow::default();
        // Each retry moves to the edge of the certificate that failed. A
        // chain whose certificates share no valid time fails after a few.
        for _ in 0..4 {
            match self.inner.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                at,
            ) {
                Ok(verified) => {
                    self.observed.record_window(window);
                    return Ok(verified);
                }
                Err(Error::InvalidCertificate(CertificateError::NotValidYetContext {
                    not_before,
                    ..
                })) => {
                    let secs = not_before.as_secs() as i64;
                    window.not_before = Some(window.not_before.map_or(secs, |v| v.max(secs)));
                    at = not_before;
                }
                Err(Error::InvalidCertificate(CertificateError::ExpiredContext {
                    not_after,
                    ..
                })) => {
                    let secs = not_after.as_secs() as i64;
                    window.not_after = Some(window.not_after.map_or(secs, |v| v.min(secs)));
                    at = not_after;
                }
                Err(error) => return Err(error),
            }
        }
        Err(Error::General(
            "the certificate chain is never valid at one time".into(),
        ))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner
            .verify_tls12_signature(message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner
            .verify_tls13_signature(message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn decode_hex_digest(bytes: &[u8]) -> [u8; 32] {
    let hex = sha256_hex(bytes);
    decode_sha256_hex(&hex).expect("sha256_hex always produces a 32-byte digest")
}

/// Verify that a fingerprint string is a SHA-256 digest; used before saving.
pub fn validate_fingerprint(fingerprint: &str) -> Result<()> {
    if decode_sha256_hex(fingerprint).is_err() {
        bail!("{fingerprint:?} is not a SHA-256 certificate fingerprint");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn pinned_config_rejects_bad_hex() {
        assert!(client_config(&TlsMode::Pinned("zz".into())).is_err());
        assert!(client_config(&TlsMode::Pinned("00".repeat(32))).is_ok());
    }

    #[test]
    fn system_and_recording_configs_build() {
        assert!(client_config(&TlsMode::SystemRoots).is_ok());
        assert!(client_config(&TlsMode::ClockProbe).is_ok());
        let (_, observed) = client_config(&TlsMode::AcceptAny).unwrap();
        assert!(observed.get().is_none());
    }

    /// A CA and a leaf for `carrel.test` valid from 2026-12-04 to 2027-03-04.
    fn chain() -> (RootCertStore, CertificateDer<'static>) {
        use rcgen::{date_time_ymd, BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.not_before = date_time_ymd(2026, 1, 1);
        ca_params.not_after = date_time_ymd(2036, 1, 1);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(ca_params, ca_key);
        let leaf_key = KeyPair::generate().unwrap();
        let mut leaf_params = CertificateParams::new(vec!["carrel.test".to_string()]).unwrap();
        leaf_params.not_before = date_time_ymd(2026, 12, 4);
        leaf_params.not_after = date_time_ymd(2027, 3, 4);
        let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(ca.der().clone()).unwrap();
        (roots, leaf.der().clone())
    }

    fn probe(roots: RootCertStore) -> (ClockProbeVerifier, ObservedCert) {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .unwrap();
        let observed = ObservedCert::default();
        let verifier = ClockProbeVerifier {
            inner,
            observed: observed.clone(),
        };
        (verifier, observed)
    }

    #[test]
    fn clock_probe_accepts_a_chain_valid_at_another_time() {
        let (roots, leaf) = chain();
        let (verifier, observed) = probe(roots);
        let name = ServerName::try_from("carrel.test").unwrap();
        let not_before = 1_796_342_400; // 2026-12-04T00:00:00Z
        let not_after = 1_804_118_400; // 2027-03-04T00:00:00Z

        // Valid now: no window is needed.
        let inside = UnixTime::since_unix_epoch(Duration::from_secs(not_before as u64 + 60));
        verifier
            .verify_server_cert(&leaf, &[], &name, &[], inside)
            .unwrap();
        assert_eq!(observed.window(), Some(TimeWindow::default()));

        // The clock is 843 s early: accepted, and the date must be later.
        let early = UnixTime::since_unix_epoch(Duration::from_secs(not_before as u64 - 843));
        verifier
            .verify_server_cert(&leaf, &[], &name, &[], early)
            .unwrap();
        assert_eq!(observed.window().unwrap().not_before, Some(not_before));

        // The clock is years late: accepted, and the date must be earlier.
        let late = UnixTime::since_unix_epoch(Duration::from_secs(not_after as u64 + 86_400));
        verifier
            .verify_server_cert(&leaf, &[], &name, &[], late)
            .unwrap();
        assert_eq!(observed.window().unwrap().not_after, Some(not_after));
    }

    #[test]
    fn clock_probe_still_checks_the_chain_and_the_name() {
        let (roots, leaf) = chain();
        let (verifier, _) = probe(roots);
        let early = UnixTime::since_unix_epoch(Duration::from_secs(1_700_000_000));
        let wrong_name = ServerName::try_from("other.test").unwrap();
        assert!(verifier
            .verify_server_cert(&leaf, &[], &wrong_name, &[], early)
            .is_err());
        let (other_roots, _) = chain();
        let (stranger, _) = probe(other_roots);
        let name = ServerName::try_from("carrel.test").unwrap();
        assert!(stranger
            .verify_server_cert(&leaf, &[], &name, &[], early)
            .is_err());
    }

    #[test]
    fn fingerprint_validation() {
        assert!(validate_fingerprint(&"ab".repeat(32)).is_ok());
        assert!(validate_fingerprint("nope").is_err());
    }
}
