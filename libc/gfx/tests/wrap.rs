//! Wrapping text: every line fits, and no character is lost.

use foddi_gfx::fonts::Fonts;

#[test]
fn long_words_are_broken_at_the_edge() {
    let fonts = Fonts::load();
    let f = &fonts.medium14;
    let path = "Documenti/perché-un-nome-lunghissimo-senza-spazi-né-interruzioni-2026.txt";
    let text = format!("Vuole eliminare \"{path}\" e tutto il suo contenuto.");
    for width in [120, 172, 398] {
        let mut lines = Vec::new();
        f.wrap(&text, width, |l| lines.push(l));
        assert!(lines.iter().all(|l| f.width(l) <= width), "{lines:?}");
        assert_eq!(lines.concat().replace(' ', ""), text.replace(' ', ""));
        assert_eq!(f.line_count(&text, width), lines.len() as i32);
    }
    // One character a line at least, or it would never end.
    assert_eq!(f.line_count("abc", 1), 3);
}
