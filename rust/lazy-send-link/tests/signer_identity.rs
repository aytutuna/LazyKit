//! A host whose key is kept by the app: the same certificate answers TLS and pairing, with every signature asked of a signer.

mod common;

use common::{Events, Temp, config, guest};
use lazy_send_link::identity::MessageSigner;
use lazy_send_link::{Host, Identity};
use rustls::SignatureScheme;
use rustls::crypto::aws_lc_rs::sign::any_ecdsa_type;
use rustls::pki_types::PrivateKeyDer;
use rustls::sign::SigningKey;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct KeptElsewhere {
    key: Arc<dyn SigningKey>,
    asked: AtomicUsize,
}

impl MessageSigner for KeptElsewhere {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, String> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let signer = self
            .key
            .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])
            .ok_or("no scheme")?;
        signer.sign(message).map_err(|e| e.to_string())
    }
}

#[tokio::test]
async fn a_signer_identity_has_the_fingerprint_of_its_certificate_and_pairs() {
    let original = Identity::generate("kept").unwrap();
    let key = any_ecdsa_type(&PrivateKeyDer::try_from(original.key_pkcs8_der().to_vec()).unwrap())
        .unwrap();
    let signer = Arc::new(KeptElsewhere {
        key,
        asked: AtomicUsize::new(0),
    });
    let identity =
        Identity::from_signer(original.certificate_der().to_vec(), signer.clone()).unwrap();
    assert_eq!(identity.fingerprint(), original.fingerprint());
    assert!(identity.key_pkcs8_der().is_empty());
    assert!(Identity::self_signed("again", identity.key_pkcs8_der()).is_err());

    let dir = Temp::new("signer");
    let mut config = config(dir.path(), Arc::new(Events::default()));
    config.identity = identity;
    let host = Host::open(config).await.unwrap();
    host.start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();
    let offer = host.open_pairing(vec!["127.0.0.1".into()]).unwrap();

    let record = guest("Pinned").pair_with_link(&offer.uri).await.unwrap();

    assert_eq!(record.fingerprint, original.fingerprint());
    assert!(signer.asked.load(Ordering::SeqCst) > 0);
    host.stop().await;
}

#[tokio::test]
async fn a_renewed_certificate_of_the_same_key_reaches_a_running_host() {
    let original = Identity::generate("kept").unwrap();
    let key = any_ecdsa_type(&PrivateKeyDer::try_from(original.key_pkcs8_der().to_vec()).unwrap())
        .unwrap();
    let identity = Identity::from_signer(
        original.certificate_der().to_vec(),
        Arc::new(KeptElsewhere {
            key,
            asked: AtomicUsize::new(0),
        }),
    )
    .unwrap();
    let dir = Temp::new("renewed");
    let mut config = config(dir.path(), Arc::new(Events::default()));
    config.identity = identity.clone();
    let host = Host::open(config).await.unwrap();
    host.start(0, Some("127.0.0.1".parse().unwrap()))
        .await
        .unwrap();

    let renewed = Identity::self_signed("renewed", original.key_pkcs8_der()).unwrap();
    assert_ne!(renewed.certificate_der(), original.certificate_der());
    identity
        .replace_certificate(renewed.certificate_der().to_vec())
        .unwrap();
    let other = Identity::generate("other").unwrap();
    assert!(
        identity
            .replace_certificate(other.certificate_der().to_vec())
            .is_err()
    );
    assert!(
        original
            .replace_certificate(renewed.certificate_der().to_vec())
            .is_err()
    );

    let offer = host.open_pairing(vec!["127.0.0.1".into()]).unwrap();
    let record = guest("After renewal")
        .pair_with_link(&offer.uri)
        .await
        .unwrap();
    assert_eq!(record.fingerprint, original.fingerprint());
    host.stop().await;
}
