//! foddi-web: the web engine of the FoddiOS browser (ADR-0023).
//!
//! Written from the WHATWG HTML and URL standards and the CSS 2.1
//! specification; no code from other engines. It is small on purpose:
//!
//! - [`url`]: absolute URLs and resolving links against a base;
//! - [`html`]: a tokenizer and a forgiving tree builder (the parts of the
//!   HTML parsing algorithm that real pages rely on most);
//! - [`css`]: a parser for a subset of CSS (type, class, id and
//!   descendant/child selectors; colours, fonts, boxes, `display`);
//! - [`style`]: the cascade, inheritance and the built-in style sheet;
//! - [`form`]: form controls, their state and what a form submits;
//! - [`cookie`]: a cookie jar (RFC 6265);
//! - [`layout`]: block and inline layout into a [`layout::Page`], a list of
//!   rectangles and text runs with the link areas, which the browser draws.
//!
//! - [`script`]: page scripts on the foddi-js engine, with a DOM, events
//!   and timers (ADR-0103).
//!
//! Fonts are measured through [`layout::Metrics`], so the
//! engine does not depend on the drawing library and can be tested on the
//! host.

#![no_std]

extern crate alloc;

pub mod cookie;
pub mod css;
pub mod entity;
pub mod fetch;
pub mod form;
pub mod html;
pub mod layout;
pub mod script;
pub mod style;
pub mod text;
pub mod url;
