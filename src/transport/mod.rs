//! One HTTP request, one response. Only [`http::Http`] knows the network; [`mock::Mock`] is a
//! scripted fake of the kernel with a log of every request.

pub mod http;
pub mod mock;

/// A request: method, path with query (starting with `/`), headers, body.
#[derive(Clone)]
pub struct Request {
    pub method: &'static str,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// A response with any status (redirects are never followed).
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Method, path, header names and body size only: header values carry the token, bodies may carry
/// file contents or kernel texts.
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        write!(f, "Request({} {}, headers {:?}, {} bytes)", self.method, self.path, names, self.body.len())
    }
}

/// Status, header names and body size only.
impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        write!(f, "Response({}, headers {:?}, {} bytes)", self.status, names, self.body.len())
    }
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// No response came back (connection refused, timeout, broken transfer). Carries no details:
/// they could contain addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkError;

pub trait Transport {
    fn send(&self, req: &Request) -> Result<Response, NetworkError>;
}

/// Percent-encoding for a query value.
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_header_values_and_bodies() {
        let r = Request {
            method: "GET",
            path: "/v1/me".into(),
            headers: vec![("Authorization".into(), "Bearer secret-token".into())],
            body: b"file contents".to_vec(),
        };
        let d = format!("{r:?}");
        assert!(d.contains("Authorization") && !d.contains("secret-token") && !d.contains("file contents"));
        let resp = Response {
            status: 400,
            headers: vec![],
            body: b"{\"description\": \"kernel text\"}".to_vec(),
        };
        assert!(!format!("{resp:?}").contains("kernel text"));
    }
}
