//! The real transport over `ureq` (rustls, redirects switched off).

use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;

use super::{NetworkError, Request, Response, Transport};
use crate::errors::Fail;

/// Largest response body read (answers are small JSON documents).
const MAX_RESPONSE: u64 = 64 * 1024 * 1024;

pub struct Http {
    agent: ureq::Agent,
    base: String,
}

impl Http {
    /// `base` is `target.server` without a trailing slash; `ca` is `target.ca_file`, whose
    /// certificates are trusted besides the built-in web roots.
    pub fn new(base: &str, ca: Option<&Path>) -> Result<Self, Fail> {
        let mut builder = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(600))
            .timeout_write(Duration::from_secs(600));
        if let Some(ca) = ca {
            builder = builder.tls_config(Arc::new(tls_config(ca)?));
        }
        Ok(Http {
            agent: builder.build(),
            base: base.trim_end_matches('/').to_string(),
        })
    }
}

/// The built-in web roots plus every certificate of the PEM file `ca`.
fn tls_config(ca: &Path) -> Result<rustls::ClientConfig, Fail> {
    let unusable = || Fail::new("config.ca_unusable").at("target.ca_file");
    let pem = std::fs::read(ca).map_err(|_| unusable())?;
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut added = 0;
    for cert in CertificateDer::pem_slice_iter(&pem) {
        roots.add(cert.map_err(|_| unusable())?).map_err(|_| unusable())?;
        added += 1;
    }
    if added == 0 {
        return Err(unusable());
    }
    // the provider ureq itself uses for its built-in configuration
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| unusable())?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

impl Transport for Http {
    fn send(&self, req: &Request) -> Result<Response, NetworkError> {
        let mut r = self.agent.request(req.method, &format!("{}{}", self.base, req.path));
        for (k, v) in &req.headers {
            r = r.set(k, v);
        }
        let res = if req.body.is_empty() && matches!(req.method, "GET" | "DELETE") {
            r.call()
        } else {
            r.send_bytes(&req.body)
        };
        let resp = match res {
            Ok(resp) => resp,
            Err(ureq::Error::Status(_, resp)) => resp,
            Err(ureq::Error::Transport(_)) => return Err(NetworkError),
        };
        let status = resp.status();
        let headers = resp
            .headers_names()
            .into_iter()
            .filter_map(|n| resp.header(&n).map(|v| (n.clone(), v.to_string())))
            .collect();
        let mut body = Vec::new();
        resp.into_reader().take(MAX_RESPONSE + 1).read_to_end(&mut body).map_err(|_| NetworkError)?;
        if body.len() as u64 > MAX_RESPONSE {
            // never hand on a cut-off answer as if it were complete
            return Err(NetworkError);
        }
        Ok(Response { status, headers, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fails(content: &[u8]) {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("ca.pem");
        std::fs::write(&f, content).unwrap();
        let e = Http::new("https://example.invalid", Some(&f)).err().expect("must fail");
        assert_eq!(e.code, "config.ca_unusable");
    }

    #[test]
    fn ca_file_missing_empty_or_without_certificate_is_unusable() {
        let e = Http::new("https://example.invalid", Some(Path::new("/nonexistent/ca.pem"))).err().unwrap();
        assert_eq!(e.code, "config.ca_unusable");
        fails(b"");
        fails(b"no pem here\n");
        fails(b"-----BEGIN CERTIFICATE-----\nnot base64!\n-----END CERTIFICATE-----\n");
    }

    #[test]
    fn ca_file_with_certificates_is_trusted() {
        let one = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/test-ca.pem");
        assert!(Http::new("https://example.invalid", Some(Path::new(one))).is_ok());
        let pem = std::fs::read(one).unwrap();
        let mut two = pem.clone();
        two.extend_from_slice(&pem);
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("two.pem");
        std::fs::write(&f, &two).unwrap();
        assert!(Http::new("https://example.invalid", Some(&f)).is_ok());
    }

    #[test]
    fn without_ca_file_the_built_in_roots_are_used() {
        assert!(Http::new("https://example.invalid/", None).is_ok());
    }
}
