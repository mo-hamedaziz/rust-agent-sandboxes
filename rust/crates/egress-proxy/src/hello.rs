//! The server name (SNI) in a TLS ClientHello, read from the first bytes of a CONNECT tunnel.
//!
//! The proxy requires a tunnel to start with a ClientHello naming the host it asked for, so a
//! CONNECT to an allowed name cannot carry another protocol, or a TLS session for another site on
//! the same servers.

/// Largest TLS record accepted for the ClientHello (2^14 plus room for padding).
pub const MAX_RECORD: usize = 16384 + 2048;

#[derive(Debug, PartialEq)]
pub enum Parsed {
    /// Not enough bytes yet: read more.
    NeedMore,
    /// A complete ClientHello, with its server name if it has one (lowercase).
    Hello(Option<String>),
    Invalid(&'static str),
}

pub fn parse(buf: &[u8]) -> Parsed {
    if buf.is_empty() {
        return Parsed::NeedMore;
    }
    if buf[0] != 0x16 {
        return Parsed::Invalid("not TLS");
    }
    if buf.len() < 5 {
        return Parsed::NeedMore;
    }
    let len = usize::from(u16::from_be_bytes([buf[3], buf[4]]));
    if len > MAX_RECORD {
        return Parsed::Invalid("TLS record too large");
    }
    if buf.len() < 5 + len {
        return Parsed::NeedMore;
    }
    match client_hello(&buf[5..5 + len]) {
        Some(Ok(name)) => Parsed::Hello(name),
        Some(Err(reason)) => Parsed::Invalid(reason),
        None => Parsed::Invalid("malformed ClientHello"),
    }
}

/// `None`: ran out of bytes inside a field (malformed).
fn client_hello(record: &[u8]) -> Option<Result<Option<String>, &'static str>> {
    let mut r = Reader(record);
    if r.u8()? != 0x01 {
        return Some(Err("not a ClientHello"));
    }
    let hs_len = r.u24()?;
    if hs_len > r.0.len() {
        return Some(Err("ClientHello split over several TLS records"));
    }
    let mut r = Reader(&r.0[..hs_len]);
    r.skip(2 + 32)?; // version, random
    let n = usize::from(r.u8()?);
    r.skip(n)?; // session id
    let n = r.u16()?;
    r.skip(n)?; // cipher suites
    let n = usize::from(r.u8()?);
    r.skip(n)?; // compression methods
    if r.0.is_empty() {
        return Some(Ok(None)); // no extensions
    }
    let n = r.u16()?;
    let mut exts = Reader(r.take(n)?);
    while !exts.0.is_empty() {
        let kind = exts.u16()?;
        let n = exts.u16()?;
        let data = exts.take(n)?;
        if kind != 0 {
            continue;
        }
        // server_name: a list of (type, name); type 0 is a host name.
        let mut list = Reader(data);
        let n = list.u16()?;
        let mut names = Reader(list.take(n)?);
        while !names.0.is_empty() {
            let name_type = names.u8()?;
            let n = names.u16()?;
            let name = names.take(n)?;
            if name_type == 0 {
                return Some(match std::str::from_utf8(name) {
                    Ok(name) => Ok(Some(name.to_ascii_lowercase())),
                    Err(_) => Err("server name is not text"),
                });
            }
        }
    }
    Some(Ok(None))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        self.take(n).map(|_| ())
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<usize> {
        self.take(2)
            .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
    }
    fn u24(&mut self) -> Option<usize> {
        self.take(3)
            .map(|b| (usize::from(b[0]) << 16) | (usize::from(b[1]) << 8) | usize::from(b[2]))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// A real ClientHello from rustls, as a client sends it.
    fn hello_for(name: &str) -> Vec<u8> {
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
        let server = rustls::pki_types::ServerName::try_from(name.to_string()).unwrap();
        let mut conn = rustls::ClientConnection::new(Arc::new(config), server).unwrap();
        let mut out = Vec::new();
        conn.write_tls(&mut out).unwrap();
        out
    }

    #[test]
    fn the_server_name_of_a_real_client_hello() {
        let hello = hello_for("Files.Example.com");
        assert_eq!(
            parse(&hello),
            Parsed::Hello(Some("files.example.com".into()))
        );
        // Arriving in pieces: more is needed until the whole record is there.
        for cut in [1, 4, 5, hello.len() - 1] {
            assert_eq!(parse(&hello[..cut]), Parsed::NeedMore, "cut at {cut}");
        }
    }

    #[test]
    fn an_ip_address_gets_no_server_name() {
        // rustls sends no SNI for an IP address.
        assert_eq!(parse(&hello_for("127.0.0.1")), Parsed::Hello(None));
    }

    #[test]
    fn other_protocols_and_garbage_are_refused() {
        assert_eq!(
            parse(b"SSH-2.0-OpenSSH_9.9\r\n"),
            Parsed::Invalid("not TLS")
        );
        assert_eq!(parse(b"GET / HTTP/1.1\r\n"), Parsed::Invalid("not TLS"));
        // A TLS record that is not a handshake ClientHello.
        assert_eq!(
            parse(&[0x16, 3, 1, 0, 4, 0x02, 0, 0, 0]),
            Parsed::Invalid("not a ClientHello")
        );
        let mut truncated = hello_for("example.com");
        let n = truncated.len();
        truncated[3] = 0;
        truncated[4] = 60; // claims a short record: the hello inside it is cut off
        assert!(matches!(parse(&truncated[..n]), Parsed::Invalid(_)));
        assert_eq!(
            parse(&[0x16, 3, 1, 0xff, 0xff]),
            Parsed::Invalid("TLS record too large")
        );
    }
}
