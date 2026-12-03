//! The TLS crypto of every connection the bridge makes or takes: aws-lc-rs, whose key exchange offers the hybrid
//! post-quantum X25519MLKEM768 first (rustls' `prefer-post-quantum`), then X25519 and the NIST curves for the clients
//! and servers that don't know it yet. Traffic recorded today stays unreadable even if X25519 falls (ML-KEM).
//! ring stays in the tree for the notification seals and the shares' boxes (formats unchanged), not for TLS.

use std::sync::Arc;

/// The provider to build a rustls config with.
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Makes aws-lc-rs the process' default, for what builds its TLS by itself (reqwest, the WebSocket client): called
/// first thing by both binaries. Already set (a second call, a test): left as it is.
pub fn install() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, NamedGroup, SignatureScheme};
    use std::sync::Arc;

    #[test]
    fn hybrid_post_quantum_first() {
        let names: Vec<_> = super::provider().kx_groups.iter().map(|g| g.name()).collect();
        assert_eq!(names.first(), Some(&NamedGroup::X25519MLKEM768), "{names:?}");
        assert!(names.contains(&NamedGroup::X25519));
    }

    /// The test's client takes the door's self-signed certificate (only the key exchange is looked at here).
    #[derive(Debug)]
    struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

    impl ServerCertVerifier for AnyCert {
        fn verify_server_cert(
            &self,
            _: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    /// One handshake with the door (main_cli::tls_acceptor, its self-signed certificate) from a client with `provider`:
    /// the group both ends agreed on, as each sees it.
    async fn door_handshake(provider: rustls::crypto::CryptoProvider) -> (NamedGroup, NamedGroup) {
        let dir = tempfile::tempdir().unwrap();
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let (cert, key) = (dir.path().join("bridge-lan.crt"), dir.path().join("bridge-lan.key"));
        std::fs::write(&cert, made.cert.pem()).unwrap();
        std::fs::write(&key, made.key_pair.serialize_pem()).unwrap();
        let acceptor = crate::main_cli::tls_acceptor(cert.to_str().unwrap(), key.to_str().unwrap()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(socket).await.unwrap();
            tls.get_ref().1.negotiated_key_exchange_group().unwrap().name()
        });
        let provider = Arc::new(provider);
        let config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCert(provider)))
            .with_no_client_auth();
        let socket = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(ServerName::try_from("localhost").unwrap(), socket)
            .await
            .unwrap();
        let client = tls.get_ref().1.negotiated_key_exchange_group().unwrap().name();
        (server.await.unwrap(), client)
    }

    #[tokio::test]
    async fn door_negotiates_hybrid_with_a_client_that_offers_it() {
        let (server, client) = door_handshake(rustls::crypto::aws_lc_rs::default_provider()).await;
        assert_eq!((server, client), (NamedGroup::X25519MLKEM768, NamedGroup::X25519MLKEM768));
    }

    #[tokio::test]
    async fn door_falls_back_to_x25519_with_an_older_client() {
        // ring's provider: what clients before ML-KEM offer (X25519, P-256, P-384)
        let (server, client) = door_handshake(rustls::crypto::ring::default_provider()).await;
        assert_eq!((server, client), (NamedGroup::X25519, NamedGroup::X25519));
    }

    #[tokio::test]
    async fn door_answers_a_p256_only_client() {
        let mut old = rustls::crypto::ring::default_provider();
        old.kx_groups = vec![rustls::crypto::ring::kx_group::SECP256R1];
        let (server, client) = door_handshake(old).await;
        assert_eq!((server, client), (NamedGroup::secp256r1, NamedGroup::secp256r1));
    }
}
