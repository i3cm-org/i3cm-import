//! The real transport over `ureq` (rustls, redirects switched off).

use std::io::Read;
use std::time::Duration;

use super::{NetworkError, Request, Response, Transport};

/// Largest response body read (answers are small JSON documents).
const MAX_RESPONSE: u64 = 64 * 1024 * 1024;

pub struct Http {
    agent: ureq::Agent,
    base: String,
}

impl Http {
    /// `base` is `target.server` without a trailing slash.
    pub fn new(base: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(600))
            .timeout_write(Duration::from_secs(600))
            .build();
        Http {
            agent,
            base: base.trim_end_matches('/').to_string(),
        }
    }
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
