//! foddi-oci: container images for FoddiOS (ADR-0056), written from the
//! Open Container Initiative specifications (Image Format v1.1 and
//! Distribution v1.1), plus the short-name convention that registries and
//! tools share (documented in [`reference`]):
//!
//! - [`reference`]: image references such as `alpine`,
//!   `ghcr.io/owner/name:tag` or `name@sha256:...`;
//! - [`digest`]: content digests (SHA-256, SHA-512) and their checks;
//! - [`manifest`]: descriptors, image indexes, image manifests and image
//!   configurations, with platform selection;
//! - [`auth`]: the bearer-token challenge of registries (RFC 6750);
//! - [`tar`]: tar archives (ustar, pax and GNU long names);
//! - [`layer`]: decompressing layers and applying them onto a file tree
//!   with the OCI whiteout rules.
//!
//! Everything here reads data from the network: every length is checked,
//! sizes are capped by the caller, paths are cleaned so that a layer can
//! never write outside its tree, and malformed input gives an error,
//! never a panic.

#![no_std]

extern crate alloc;

pub mod auth;
pub mod digest;
pub mod layer;
pub mod manifest;
pub mod reference;
pub mod tar;

mod text;

/// Why an image, a document or a layer was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// An image reference that does not follow the grammar.
    BadReference,
    /// A digest that is malformed.
    BadDigest,
    /// A digest algorithm other than SHA-256 and SHA-512.
    UnsupportedDigest,
    /// Content whose digest is not the one it was asked for.
    DigestMismatch,
    /// A JSON document that is malformed or misses a required field.
    BadDocument,
    /// A document of a media type or schema version we do not know.
    UnsupportedDocument,
    /// No manifest in an index for the platform asked for.
    NoPlatform,
    /// A `WWW-Authenticate` value we cannot use.
    BadChallenge,
    /// A token service that is not reached over HTTPS.
    InsecureRealm,
    /// A malformed tar archive (bad checksum, numbers or lengths).
    BadArchive,
    /// A compressed layer that does not decompress.
    BadCompression,
    /// A layer compression we do not support (zstd).
    UnsupportedCompression,
    /// A path that would leave the tree (`..`) or is too long.
    BadPath,
    /// A path that goes through a symbolic link or a file.
    PathThroughLink,
    /// A hard link to a file that does not exist.
    BadLink,
    /// More entries or bytes than the caller allows.
    TooLarge,
    /// The tree a layer is applied to could not be changed (a full disk,
    /// a failed system call).
    Write,
}

#[cfg(test)]
mod tests;
