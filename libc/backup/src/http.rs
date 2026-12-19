//! The HTTP transport that network stores use: TCP and TLS on FoddiOS,
//! fake servers in the tests.

use crate::Error;
use alloc::vec::Vec;

/// One HTTP response, whole.
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Sends one request to the server and returns its response. `path` is
/// absolute and already percent-encoded.
pub trait Http {
    fn request(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, Error>;
}
