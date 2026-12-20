use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{ensure, Context, Result};
use openssl::stack::Stack;
use openssl::x509::store::{X509Store, X509StoreBuilder};
use openssl::x509::{verify::X509VerifyFlags, X509PurposeId, X509StoreContext, X509};
use rustls::client::{ServerCertVerified, ServerCertVerifier};
use rustls::{Certificate, CertificateError, ClientConfig, Error, ServerName};

pub(crate) fn certificate_failure(error: &anyhow::Error) -> bool {
    // Linux 上默认的 reqwest TLS 后端将 OpenSSL 校验原因保留在错误链中。
    error.chain().any(|cause| {
        matches!(cause.downcast_ref::<rustls::Error>(), Some(rustls::Error::InvalidCertificate(_))) ||
        cause.downcast_ref::<openssl::error::ErrorStack>().is_some_and(|stack|
            stack.errors().iter().any(|e| e.reason() == Some("certificate verify failed")))
    })
}

/// 信任依据是企业发现接口下发的完整叶证书。节点列表中的动态 IP 只用于拨号。
struct GatewayCertificate {
    der: Vec<u8>,
    leaf: X509,
    store: X509Store,
}

impl GatewayCertificate {
    fn from_directory(pem: &str) -> Result<Self> {
        // 发现接口按叶证书、签发 CA 的顺序返回 PEM 链。只固定第一张，
        // 避免把同一 CA 为其他企业签发的证书也当作当前网关。
        let leaf = X509::from_pem(pem.as_bytes()).context("解析企业下发的网关叶证书")?;
        let mut store = X509StoreBuilder::new()?;
        store.set_flags(X509VerifyFlags::PARTIAL_CHAIN)?;
        store.set_purpose(X509PurposeId::SSL_SERVER)?;
        store.add_cert(leaf.clone())?;
        Ok(Self {
            der: leaf.to_der()?,
            leaf,
            store: store.build(),
        })
    }

    fn verify(&self, der: &[u8]) -> Result<()> {
        ensure!(der == self.der, "节点证书与本企业发现接口下发的证书不一致");
        // 即使证书完全匹配，仍检查有效期和服务器用途。TLS 握手签名由 rustls 正常校验。
        let chain = Stack::new()?;
        let (verified, reason) = X509StoreContext::new()?.init(&self.store, &self.leaf, &chain, |ctx| {
            let verified = ctx.verify_cert()?;
            Ok((verified, ctx.error()))
        })?;
        ensure!(verified, "企业网关证书无效：{reason}");
        Ok(())
    }
}

impl ServerCertVerifier for GatewayCertificate {
    fn verify_server_cert(
        &self,
        end_entity: &Certificate,
        _: &[Certificate],
        _: &ServerName,
        _: &mut dyn Iterator<Item = &[u8]>,
        _: &[u8],
        _: SystemTime,
    ) -> Result<ServerCertVerified, Error> {
        self.verify(&end_entity.0)
            .map_err(|e| Error::InvalidCertificate(CertificateError::Other(Arc::new(std::io::Error::other(e)))))?;
        Ok(ServerCertVerified::assertion())
    }
}

pub(crate) fn config(pem: &str) -> Result<ClientConfig> {
    Ok(ClientConfig::builder()
        .with_safe_defaults()
        .with_custom_certificate_verifier(Arc::new(GatewayCertificate::from_directory(pem)?))
        .with_no_client_auth())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openssl::x509::{extension::ExtendedKeyUsage, X509NameBuilder};
    use openssl::{
        asn1::{Asn1Integer, Asn1Time},
        bn::BigNum,
        hash::MessageDigest,
        pkey::PKey,
        rsa::Rsa,
    };

    fn certificate_and_key(expires: i64, server: bool) -> Result<(X509, PKey<openssl::pkey::Private>)> {
        let key = PKey::from_rsa(Rsa::generate(2048)?)?;
        let mut name = X509NameBuilder::new()?;
        name.append_entry_by_text("CN", "gateway.example")?;
        let name = name.build();
        let mut cert = X509::builder()?;
        cert.set_version(2)?;
        let serial = Asn1Integer::from_bn(&*BigNum::from_u32(1)?)?;
        cert.set_serial_number(&serial)?;
        cert.set_subject_name(&name)?;
        cert.set_issuer_name(&name)?;
        cert.set_pubkey(&key)?;
        cert.set_not_before(&*Asn1Time::from_unix(1)?)?;
        cert.set_not_after(&*Asn1Time::from_unix(expires)?)?;
        let mut usage = ExtendedKeyUsage::new();
        if server {
            usage.server_auth();
        } else {
            usage.client_auth();
        }
        cert.append_extension(usage.build()?)?;
        cert.sign(&key, MessageDigest::sha256())?;
        Ok((cert.build(), key))
    }

    fn certificate(expires: i64, server: bool) -> Result<X509> {
        Ok(certificate_and_key(expires, server)?.0)
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn discovery_retry_distinguishes_an_untrusted_certificate_from_connection_refused() -> Result<()> {
        use openssl::ssl::{SslAcceptor, SslMethod};
        let (cert, key) = certificate_and_key(4_102_444_800, true)?;
        let mut tls = SslAcceptor::mozilla_intermediate(SslMethod::tls())?;
        tls.set_certificate(&cert)?;
        tls.set_private_key(&key)?;
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let url = format!("https://{}/", listener.local_addr()?);
        let server = std::thread::spawn(move || tls.build().accept(listener.accept().unwrap().0).is_err());
        let client = reqwest::Client::builder().no_proxy().build()?;
        let error = client.get(&url).send().await.unwrap_err().into();
        assert!(server.join().unwrap());
        assert!(certificate_failure(&error), "{error:#}");
        let refused = client.get(&url).send().await.unwrap_err().into();
        assert!(!certificate_failure(&refused), "{refused:#}");
        Ok(())
    }

    #[test]
    fn checks_exact_certificate_lifetime_and_server_usage() -> Result<()> {
        let future = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_secs() as i64 + 3600;
        let server = certificate(future, true)?;
        let pin = |cert: &X509| GatewayCertificate::from_directory(std::str::from_utf8(&cert.to_pem()?)?);
        let other = certificate(future, true)?;
        let chain = [server.to_pem()?, other.to_pem()?].concat();
        let trusted = GatewayCertificate::from_directory(std::str::from_utf8(&chain)?)?;
        trusted.verify(&server.to_der()?)?;
        assert!(trusted.verify(&other.to_der()?).is_err());
        for invalid in [certificate(2, true)?, certificate(future, false)?] {
            assert!(pin(&invalid)?.verify(&invalid.to_der()?).is_err());
        }
        Ok(())
    }
}
