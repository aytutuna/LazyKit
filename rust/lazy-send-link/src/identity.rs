//! The host's own certificate: a self-signed ECDSA P-256 pair. Guests do not trust an authority;
//! they trust the one key whose fingerprint came in the pairing code, so the certificate can be
//! renewed on the same key without breaking a pairing.
//! Required Notice: Copyright (c) 2026 Alazy Inc. (https://alazy.app)

use lazy_link::tls::certificate_fingerprint;
use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::{CertifiedKey, Signer, SigningKey};
use rustls::{ServerConfig, SignatureAlgorithm, SignatureScheme};
use std::sync::{Arc, Mutex};

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct IdentityError(String);

fn failed(e: impl std::fmt::Display) -> IdentityError {
    IdentityError(e.to_string())
}

/// Signs for a key that stays where the app keeps it (a store that cannot export it): the app does the
/// private key operation and the core never sees the key.
pub trait MessageSigner: Send + Sync {
    /// ECDSA on P-256 over the SHA-256 of `message`, the signature DER encoded.
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, String>;
}

#[derive(Clone)]
pub struct Identity {
    cert_der: Vec<u8>,
    key_pkcs8: Vec<u8>,
    signer: Option<Arc<dyn MessageSigner>>,
    /// What the TLS server presents when the key is kept by a signer; clones share it, so a renewed
    /// certificate reaches a host that already runs.
    presented: Arc<Mutex<Option<Arc<CertifiedKey>>>>,
}

struct SignerKey(Arc<dyn MessageSigner>);

impl std::fmt::Debug for SignerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignerKey")
    }
}

impl SigningKey for SignerKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered
            .contains(&SignatureScheme::ECDSA_NISTP256_SHA256)
            .then(|| Box::new(SignerKey(self.0.clone())) as Box<dyn Signer>)
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}

impl Signer for SignerKey {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        self.0.sign(message).map_err(rustls::Error::General)
    }

    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::ECDSA_NISTP256_SHA256
    }
}

#[derive(Debug)]
struct OneCertificate(Arc<Mutex<Option<Arc<CertifiedKey>>>>);

impl rustls::server::ResolvesServerCert for OneCertificate {
    fn resolve(&self, _: rustls::server::ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.0.lock().unwrap().clone()
    }
}

impl Identity {
    /// A new key and a certificate for it, dated 2024 to 2124. Guests pin the key and never look at
    /// the dates, so the certificate is only renewed to change its name.
    pub fn generate(name: &str) -> Result<Self, IdentityError> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(failed)?;
        Self::self_signed(name, &key.serialize_der())
    }

    /// A fresh certificate on an existing key (PKCS#8 DER), which keeps every pin.
    pub fn self_signed(name: &str, key_pkcs8: &[u8]) -> Result<Self, IdentityError> {
        if key_pkcs8.is_empty() {
            return Err(failed("there is no key to sign a certificate with"));
        }
        let key = KeyPair::try_from(key_pkcs8).map_err(failed)?;
        let mut params = CertificateParams::new(vec![name.to_string()]).map_err(failed)?;
        params.not_before = rcgen::date_time_ymd(2024, 1, 1);
        params.not_after = rcgen::date_time_ymd(2124, 1, 1);
        let cert = params.self_signed(&key).map_err(failed)?;
        Ok(Self {
            cert_der: cert.der().to_vec(),
            key_pkcs8: key_pkcs8.to_vec(),
            signer: None,
            presented: Arc::default(),
        })
    }

    pub fn from_der(cert_der: Vec<u8>, key_pkcs8: Vec<u8>) -> Result<Self, IdentityError> {
        certificate_fingerprint(&cert_der)
            .ok_or_else(|| failed("the certificate cannot be read"))?;
        Ok(Self {
            cert_der,
            key_pkcs8,
            signer: None,
            presented: Arc::default(),
        })
    }

    /// A certificate whose key is elsewhere: every signature of a handshake is asked of `signer`. The
    /// fingerprint is the certificate's, so it is the same wherever the key is used from.
    pub fn from_signer(
        cert_der: Vec<u8>,
        signer: Arc<dyn MessageSigner>,
    ) -> Result<Self, IdentityError> {
        certificate_fingerprint(&cert_der)
            .ok_or_else(|| failed("the certificate cannot be read"))?;
        Ok(Self {
            cert_der,
            key_pkcs8: Vec::new(),
            signer: Some(signer),
            presented: Arc::default(),
        })
    }

    /// Takes a renewed certificate of the same key into use, for this identity and every clone of it
    /// (a host that is running). Only for an identity whose key is kept by a signer, and only for a
    /// certificate with the same fingerprint, so every pin stays good.
    pub fn replace_certificate(&self, cert_der: Vec<u8>) -> Result<(), IdentityError> {
        let Some(signer) = &self.signer else {
            return Err(failed("only an identity with a signer takes a certificate"));
        };
        if certificate_fingerprint(&cert_der) != Some(self.fingerprint()) {
            return Err(failed("the certificate is not of the same key"));
        }
        let key = CertifiedKey::new(
            vec![CertificateDer::from(cert_der)],
            Arc::new(SignerKey(signer.clone())),
        );
        *self.presented.lock().unwrap() = Some(Arc::new(key));
        Ok(())
    }

    pub fn certificate_der(&self) -> &[u8] {
        &self.cert_der
    }

    /// The key's PKCS#8 bytes; empty for an identity whose key is kept by a signer.
    pub fn key_pkcs8_der(&self) -> &[u8] {
        &self.key_pkcs8
    }

    /// The SHA-256 of the certificate's SubjectPublicKeyInfo.
    pub fn fingerprint(&self) -> [u8; 32] {
        certificate_fingerprint(&self.cert_der).expect("checked when the identity was made")
    }

    pub(crate) fn server_config(&self) -> Result<ServerConfig, IdentityError> {
        if let Some(signer) = &self.signer {
            let key = CertifiedKey::new(
                vec![CertificateDer::from(self.cert_der.clone())],
                Arc::new(SignerKey(signer.clone())),
            );
            // A certificate taken in since is the one to keep presenting.
            self.presented
                .lock()
                .unwrap()
                .get_or_insert_with(|| Arc::new(key));
            return Ok(ServerConfig::builder_with_provider(
                Arc::new(aws_lc_rs::default_provider()),
            )
            .with_safe_default_protocol_versions()
            .map_err(failed)?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(OneCertificate(self.presented.clone()))));
        }
        let key = PrivateKeyDer::try_from(self.key_pkcs8.clone()).map_err(failed)?;
        ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(failed)?
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(self.cert_der.clone())], key)
            .map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Never;

    impl MessageSigner for Never {
        fn sign(&self, _: &[u8]) -> Result<Vec<u8>, String> {
            Err("no".into())
        }
    }

    #[test]
    fn building_the_server_again_keeps_the_renewed_certificate() {
        let own = Identity::generate("kept").unwrap();
        let renewed = Identity::self_signed("renewed", own.key_pkcs8_der()).unwrap();
        let identity =
            Identity::from_signer(own.certificate_der().to_vec(), Arc::new(Never)).unwrap();
        identity.server_config().unwrap();
        identity
            .replace_certificate(renewed.certificate_der().to_vec())
            .unwrap();

        identity.server_config().unwrap();

        let shown = identity.presented.lock().unwrap().clone().unwrap();
        assert_eq!(shown.cert[0].as_ref(), renewed.certificate_der());
    }
}
