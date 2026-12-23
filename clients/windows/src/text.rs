//! The client's words, in English and Italian.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    It,
}

#[derive(Clone, Copy)]
pub enum T {
    Title,
    Address,
    User,
    Password,
    Connect,
    Connecting,
    NoConnection,
    Wrong,
    Wait,
    InUse,
    Off,
    Ended,
    Lost,
    TrustNew,
    TrustChanged,
    Refused,
    OtherVersion,
    Left,
    FullScreen,
    Window,
    Minimize,
    Disconnect,
    ShareClipboard,
}

pub fn text(lang: Lang, t: T) -> &'static str {
    let (en, it) = match t {
        T::Title => ("FoddiOS Remote", "FoddiOS Remote"),
        T::Address => ("Computer (name or address)", "Computer (nome o indirizzo)"),
        T::User => ("User name", "Nome utente"),
        T::Password => ("Password", "Password"),
        T::Connect => ("Connect", "Connetti"),
        T::Connecting => ("Connecting...", "Connessione in corso..."),
        T::NoConnection => (
            "Cannot reach that computer. Check the address and that remote desktop is on.",
            "Impossibile raggiungere il computer. Controlla l'indirizzo e che il desktop remoto sia attivo.",
        ),
        T::Wrong => ("Wrong name or password.", "Nome o password errati."),
        T::Wait => (
            "Too many wrong passwords: sign-in is paused. Seconds to wait:",
            "Troppe password errate: l'accesso \u{e8} in pausa. Secondi da attendere:",
        ),
        T::InUse => (
            "Someone else is connected to that computer.",
            "Qualcun altro \u{e8} connesso a quel computer.",
        ),
        T::Off => (
            "Nobody can sign in remotely on that computer yet: set an administrator password on it first.",
            "Nessuno pu\u{f2} ancora accedere da remoto a quel computer: imposta prima una password di amministratore.",
        ),
        T::Ended => ("The computer ended the session.", "Il computer ha chiuso la sessione."),
        T::Lost => ("The connection was lost.", "La connessione \u{e8} stata persa."),
        T::TrustNew => (
            "This is the first connection to this computer. Its fingerprint is:\n\n{}\n\nCompare it with the one shown on the computer itself. Trust it and connect?",
            "Questa \u{e8} la prima connessione a questo computer. La sua impronta \u{e8}:\n\n{}\n\nConfrontala con quella mostrata sul computer stesso. Fidarsi e connettersi?",
        ),
        T::TrustChanged => (
            "WARNING: this computer's fingerprint is not the one remembered. Someone may be in between, or the computer was set up again. The new fingerprint is:\n\n{}\n\nConnect only if you know why it changed. Trust the new one?",
            "ATTENZIONE: l'impronta di questo computer non \u{e8} quella ricordata. Qualcuno potrebbe essersi messo in mezzo, oppure il computer \u{e8} stato reinstallato. La nuova impronta \u{e8}:\n\n{}\n\nConnettiti solo se sai perch\u{e9} \u{e8} cambiata. Fidarsi della nuova?",
        ),
        T::Refused => (
            "Not connected: the fingerprint was not trusted.",
            "Non connesso: impronta non accettata.",
        ),
        T::OtherVersion => (
            "That computer speaks another version of the protocol. Update FoddiOS Remote or the computer.",
            "Quel computer usa un'altra versione del protocollo. Aggiorna FoddiOS Remote o il computer.",
        ),
        T::Left => ("Disconnected.", "Disconnesso."),
        T::FullScreen => ("Full screen\tCtrl+Alt+Enter", "Schermo intero\tCtrl+Alt+Invio"),
        T::Window => ("Window", "Finestra"),
        T::Minimize => ("Minimize", "Riduci a icona"),
        T::Disconnect => ("Disconnect", "Disconnetti"),
        T::ShareClipboard => ("Share the clipboard", "Condividi gli appunti"),
    };
    match lang {
        Lang::En => en,
        Lang::It => it,
    }
}

/// A fingerprint in groups of four, easier to compare by eye.
pub fn grouped(fingerprint: &str) -> String {
    let mut out = String::new();
    for (i, c) in fingerprint.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push(if i % 32 == 0 { '\n' } else { ' ' });
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_exists_in_both_languages() {
        for t in [
            T::Title,
            T::Address,
            T::User,
            T::Password,
            T::Connect,
            T::Connecting,
            T::NoConnection,
            T::Wrong,
            T::Wait,
            T::InUse,
            T::Off,
            T::Ended,
            T::Lost,
            T::TrustNew,
            T::TrustChanged,
            T::Refused,
            T::OtherVersion,
            T::Left,
            T::FullScreen,
            T::Window,
            T::Minimize,
            T::Disconnect,
            T::ShareClipboard,
        ] {
            assert!(!text(Lang::En, t).is_empty() && !text(Lang::It, t).is_empty());
            assert_eq!(text(Lang::En, t).contains("{}"), text(Lang::It, t).contains("{}"));
        }
    }

    #[test]
    fn fingerprints_are_grouped() {
        assert_eq!(grouped("0123456789abcdef"), "0123 4567 89ab cdef");
        assert_eq!(grouped(&"a".repeat(64)).lines().count(), 2);
    }
}
