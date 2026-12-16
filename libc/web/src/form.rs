//! Forms (WHATWG HTML, "Forms"): what kind of control an element is, the
//! state the user changes (kept in the element's attributes: `value` for
//! text, `checked` for boxes, `selected` on an option), and the data a
//! form sends when it is submitted, encoded as
//! `application/x-www-form-urlencoded`.
//!
//! Every form is sent URL-encoded and in UTF-8, also those that ask for
//! `multipart/form-data` (file uploads are not supported).

use crate::html::{Document, ROOT};
use crate::url::encode_component;
use alloc::string::String;
use alloc::vec::Vec;

/// What a form control does when it is clicked or typed into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// A one-line text field (text, search, email, password, url...).
    Text,
    /// A multi-line text field.
    TextArea,
    Checkbox,
    Radio,
    /// A list of options (shown closed; a click picks the next one).
    Select,
    /// Sends its form.
    Submit,
    /// Puts its form back as the page gave it (not supported: no effect).
    Reset,
    /// A button that does nothing without scripts.
    Button,
}

/// The kind of control element `n` is, if it is one the user can use.
pub fn control(doc: &Document, n: usize) -> Option<Control> {
    let e = doc.element(n)?;
    if e.attr("disabled").is_some() {
        return None;
    }
    let kind = e.attr("type").unwrap_or("").to_ascii_lowercase();
    Some(match e.name.as_str() {
        "textarea" => Control::TextArea,
        "select" => Control::Select,
        "button" => match kind.as_str() {
            "reset" => Control::Reset,
            "button" => Control::Button,
            _ => Control::Submit,
        },
        "input" => match kind.as_str() {
            "hidden" | "file" | "range" | "color" => return None,
            "checkbox" => Control::Checkbox,
            "radio" => Control::Radio,
            "submit" | "image" => Control::Submit,
            "reset" => Control::Reset,
            "button" => Control::Button,
            _ => Control::Text,
        },
        _ => return None,
    })
}

/// Whether a text control hides what is typed.
pub fn is_password(doc: &Document, n: usize) -> bool {
    doc.element(n).and_then(|e| e.attr("type")).is_some_and(|t| t.eq_ignore_ascii_case("password"))
}

/// The current text of a text control.
pub fn text_value(doc: &Document, n: usize) -> String {
    let Some(e) = doc.element(n) else { return String::new() };
    if e.name == "textarea" {
        // The edited value, once the user typed, else the element's text.
        if let Some(v) = e.attr("data-foddi-value") {
            return String::from(v);
        }
        let t = doc.text_of(n);
        return String::from(t.strip_prefix('\n').unwrap_or(&t));
    }
    String::from(e.attr("value").unwrap_or(""))
}

/// Replaces the text of a text control.
pub fn set_text_value(doc: &mut Document, n: usize, value: &str) {
    let textarea = doc.nodes[n].is("textarea");
    if let Some(e) = doc.element_mut(n) {
        e.set_attr(if textarea { "data-foddi-value" } else { "value" }, value);
    }
}

/// The form an element belongs to: its `form` attribute's target, or its
/// nearest `<form>` ancestor.
pub fn form_of(doc: &Document, n: usize) -> Option<usize> {
    if let Some(id) = doc.element(n).and_then(|e| e.attr("form")) {
        return doc
            .descendants(ROOT)
            .into_iter()
            .find(|&f| doc.nodes[f].is("form") && doc.element(f).and_then(|e| e.id()) == Some(id));
    }
    doc.ancestor_named(n, "form")
}

/// The controls of `form`, in document order.
fn controls_of(doc: &Document, form: usize) -> Vec<usize> {
    let form_id = doc.element(form).and_then(|e| e.id());
    doc.descendants(ROOT)
        .into_iter()
        .filter(|&i| {
            let Some(e) = doc.element(i) else { return false };
            if !matches!(e.name.as_str(), "input" | "select" | "textarea" | "button") {
                return false;
            }
            match e.attr("form") {
                Some(f) => Some(f) == form_id,
                None => doc.ancestor_named(i, "form") == Some(form),
            }
        })
        .collect()
}

/// Turns a checkbox on or off, or chooses a radio button (and clears the
/// others of its group in the same form).
pub fn toggle(doc: &mut Document, n: usize) {
    match control(doc, n) {
        Some(Control::Checkbox) => {
            if let Some(e) = doc.element_mut(n) {
                if e.attr("checked").is_some() {
                    e.remove_attr("checked");
                } else {
                    e.set_attr("checked", "");
                }
            }
        }
        Some(Control::Radio) => {
            let name = doc.element(n).and_then(|e| e.attr("name")).map(String::from);
            if let (Some(name), Some(form)) = (&name, form_of(doc, n)) {
                for other in controls_of(doc, form) {
                    if control(doc, other) == Some(Control::Radio)
                        && doc.element(other).and_then(|e| e.attr("name")) == Some(name.as_str())
                        && let Some(e) = doc.element_mut(other)
                    {
                        e.remove_attr("checked");
                    }
                }
            }
            if let Some(e) = doc.element_mut(n) {
                e.set_attr("checked", "");
            }
        }
        _ => {}
    }
}

/// The options of a `<select>`, in order.
fn options(doc: &Document, select: usize) -> Vec<usize> {
    doc.descendants(select).into_iter().filter(|&i| doc.nodes[i].is("option")).collect()
}

/// The chosen option of a `<select>`: the last one marked `selected`, or
/// the first.
pub fn selected_option(doc: &Document, select: usize) -> Option<usize> {
    let opts = options(doc, select);
    opts.iter()
        .rev()
        .find(|&&o| doc.element(o).is_some_and(|e| e.attr("selected").is_some()))
        .or(opts.first())
        .copied()
}

/// Chooses the option after the current one (wrapping around).
pub fn select_next(doc: &mut Document, select: usize) {
    let opts = options(doc, select);
    if opts.is_empty() {
        return;
    }
    let cur = selected_option(doc, select).and_then(|c| opts.iter().position(|&o| o == c));
    let next = opts[cur.map_or(0, |i| (i + 1) % opts.len())];
    for &o in &opts {
        if let Some(e) = doc.element_mut(o) {
            e.remove_attr("selected");
        }
    }
    if let Some(e) = doc.element_mut(next) {
        e.set_attr("selected", "");
    }
}

/// The text an option shows and the value it sends.
pub fn option_label(doc: &Document, option: usize) -> String {
    let mut out = String::new();
    for w in doc.text_of(option).split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

fn option_value(doc: &Document, option: usize) -> String {
    match doc.element(option).and_then(|e| e.attr("value")) {
        Some(v) => String::from(v),
        None => option_label(doc, option),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// What submitting a form sends.
#[derive(Debug, PartialEq, Eq)]
pub struct Submission {
    pub method: Method,
    /// The `action` attribute as written (empty: the page's own URL).
    pub action: String,
    /// The URL-encoded fields: the query of a GET, the body of a POST.
    pub data: String,
}

/// The submission of the form that `from` (a submit button, or a text
/// field where Enter was pressed) belongs to (section "Constructing the
/// entry list", simplified).
pub fn submit(doc: &Document, from: usize) -> Option<Submission> {
    let form = form_of(doc, from)?;
    let fe = doc.element(form)?;
    // A submit button may override the form's method and action.
    let submitter = (control(doc, from) == Some(Control::Submit)).then_some(from);
    let pick = |name: &str| {
        submitter
            .and_then(|s| doc.element(s)?.attr(name))
            .or_else(|| fe.attr(&name[4..]))
            .unwrap_or("")
    };
    let method =
        if pick("formmethod").eq_ignore_ascii_case("post") { Method::Post } else { Method::Get };
    let action = String::from(pick("formaction").trim());
    let mut fields: Vec<(String, String)> = Vec::new();
    for c in controls_of(doc, form) {
        let Some(e) = doc.element(c) else { continue };
        if e.attr("disabled").is_some() {
            continue;
        }
        let Some(name) = e.attr("name").filter(|n| !n.is_empty()) else { continue };
        let name = String::from(name);
        let kind = e.attr("type").unwrap_or("").to_ascii_lowercase();
        match e.name.as_str() {
            "select" => {
                if let Some(o) = selected_option(doc, c) {
                    fields.push((name, option_value(doc, o)));
                }
            }
            "textarea" => {
                fields.push((name, text_value(doc, c).replace("\r\n", "\n").replace('\n', "\r\n")))
            }
            "button" => {
                if Some(c) == submitter {
                    fields.push((name, String::from(e.attr("value").unwrap_or(""))));
                }
            }
            _ => match kind.as_str() {
                "checkbox" | "radio" => {
                    if e.attr("checked").is_some() {
                        fields.push((name, String::from(e.attr("value").unwrap_or("on"))));
                    }
                }
                "submit" => {
                    if Some(c) == submitter {
                        fields.push((name, String::from(e.attr("value").unwrap_or("Submit"))));
                    }
                }
                "image" | "reset" | "button" | "file" => {}
                _ => fields.push((name, String::from(e.attr("value").unwrap_or("")))),
            },
        }
    }
    let mut data = String::new();
    for (n, v) in fields {
        if !data.is_empty() {
            data.push('&');
        }
        data.push_str(&encode_component(&n));
        data.push('=');
        data.push_str(&encode_component(&v));
    }
    Some(Submission { method, action, data })
}

/// The submit button that Enter in a text field of `form` uses: the
/// form's first one, if any (the "implicit submission").
pub fn default_button(doc: &Document, field: usize) -> Option<usize> {
    let form = form_of(doc, field)?;
    controls_of(doc, form).into_iter().find(|&c| control(doc, c) == Some(Control::Submit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html::parse;

    fn find(doc: &Document, name: &str) -> usize {
        doc.descendants(ROOT)
            .into_iter()
            .find(|&i| doc.element(i).and_then(|e| e.attr("name")) == Some(name))
            .unwrap()
    }

    const PAGE: &str = "<form action='/find' method=get>\
        <input name=q value='old'> <input type=hidden name=lang value=it>\
        <input type=checkbox name=safe> <input type=checkbox name=x value=1 checked>\
        <input type=radio name=size value=s checked><input type=radio name=size value=l>\
        <select name=n><option>one<option value=2>two</select>\
        <textarea name=t>\nline one\nline two</textarea>\
        <input type=password name=p disabled value=secret>\
        <input type=submit name=go value='Cerca ora'><button name=b value=bv formmethod=post>B</button>\
        </form><input name=outside value=x>";

    #[test]
    fn controls() {
        let doc = parse(PAGE);
        assert_eq!(control(&doc, find(&doc, "q")), Some(Control::Text));
        assert_eq!(control(&doc, find(&doc, "lang")), None);
        assert_eq!(control(&doc, find(&doc, "safe")), Some(Control::Checkbox));
        assert_eq!(control(&doc, find(&doc, "n")), Some(Control::Select));
        assert_eq!(control(&doc, find(&doc, "p")), None);
        assert_eq!(control(&doc, find(&doc, "b")), Some(Control::Submit));
        assert_eq!(form_of(&doc, find(&doc, "outside")), None);
        assert_eq!(text_value(&doc, find(&doc, "t")), "line one\nline two");
    }

    #[test]
    fn submission() {
        let mut doc = parse(PAGE);
        let go = find(&doc, "go");
        let s = submit(&doc, go).unwrap();
        assert_eq!(s.method, Method::Get);
        assert_eq!(s.action, "/find");
        assert_eq!(s.data, "q=old&lang=it&x=1&size=s&n=one&t=line+one%0D%0Aline+two&go=Cerca+ora");
        // The user edits: text, boxes, radio, select.
        let q = find(&doc, "q");
        set_text_value(&mut doc, q, "città & più");
        let safe = find(&doc, "safe");
        toggle(&mut doc, safe);
        let x = find(&doc, "x");
        toggle(&mut doc, x);
        let large = doc
            .descendants(ROOT)
            .into_iter()
            .find(|&i| doc.element(i).and_then(|e| e.attr("value")) == Some("l"))
            .unwrap();
        toggle(&mut doc, large);
        let n = find(&doc, "n");
        select_next(&mut doc, n);
        let t = find(&doc, "t");
        set_text_value(&mut doc, t, "x");
        // Enter in the text field uses the first submit button.
        assert_eq!(default_button(&doc, q), Some(go));
        let s = submit(&doc, q).unwrap();
        assert_eq!(s.data, "q=citt%C3%A0+%26+pi%C3%B9&lang=it&safe=on&size=l&n=2&t=x");
        // The button overrides the method.
        let s = submit(&doc, find(&doc, "b")).unwrap();
        assert_eq!(s.method, Method::Post);
        assert!(s.data.ends_with("&b=bv"));
        // The select wraps around.
        select_next(&mut doc, n);
        assert_eq!(option_label(&doc, selected_option(&doc, n).unwrap()), "one");
    }
}
