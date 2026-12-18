//! What the computer offers to the network (A4 step 3, ADR-0035): the
//! TCP ports FoddiOS listens on, the service behind each, and whether the
//! firewall lets anyone reach it. The caller gets the ports from netd
//! (`NET_LISTENING`) and the rules from `foddi-netfilter`.

/// The FoddiOS service that usually listens on `port` (a guess by the
/// port number: netd does not say which program listens).
pub fn service(port: u16) -> &'static str {
    match port {
        80 => "the web administration panel (HTTP)",
        443 => "the web administration panel (HTTPS)",
        8080 | 8443 => "a web server",
        445 => "file sharing (SMB)",
        111 => "the NFS port mapper",
        2049 => "file sharing (NFS)",
        _ => "a program of this computer",
    }
}

/// Who can reach a listening port, from the scope of the firewall's rule
/// for it (`None`: no rule, so only this computer).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reach {
    /// No allow rule: the firewall drops every attempt from outside.
    ThisComputer,
    /// Devices on the same network.
    Local,
    /// Anyone, the internet included (if the router forwards the port).
    Anyone,
}

impl Reach {
    pub fn describe(self) -> &'static str {
        match self {
            Reach::ThisComputer => "only this computer (the firewall blocks it)",
            Reach::Local => "devices on the local network (firewall rule)",
            Reach::Anyone => {
                "anyone (firewall rule); from the internet too if the router forwards it"
            }
        }
    }

    /// Whether another device can reach it.
    pub fn exposed(self) -> bool {
        self != Reach::ThisComputer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_reach() {
        assert_eq!(service(445), "file sharing (SMB)");
        assert_eq!(service(7), "a program of this computer");
        assert!(!Reach::ThisComputer.exposed());
        assert!(Reach::Local.exposed() && Reach::Anyone.exposed());
    }
}
