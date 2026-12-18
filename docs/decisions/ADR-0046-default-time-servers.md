# ADR-0046: Default time servers without registration

- Status: accepted
- Date: 2026-12-17
- Amends: ADR-0045

## Context
ADR-0045 made `pool.ntp.org` the default time server of `timed`. The NTP Pool asks operating systems and vendors not to use the plain pool names as their built-in default, but a vendor zone of their own (https://www.ntppool.org/vendors), which needs an account and an application. The project owner prefers a default that needs no registration.

## Decision
- **Default `time.cloudflare.com`, fallback `time.google.com`.** Both are public NTP services offered for anyone to use without registration (https://developers.cloudflare.com/time-services/ntp/, https://developers.google.com/time). Cloudflare's service falls under its Website and Online Services Terms of Use (https://www.cloudflare.com/policies/terms/), Google's under the Google APIs Terms of Service (https://developers.google.com/terms/); Google's FAQ says no account is needed and commercial use is allowed. Neither offers an SLA.
- **Only the default falls back.** When the default gives no time (no answer, cannot resolve, Kiss-o'-Death), the same sync asks `time.google.com` once. A server the user picked in Settings or in `FoddiOS/time.conf` is asked alone.
- **Same good conduct as ADR-0045.** One request per address, at least 60 s between syncs that send requests, a random first wait and an hourly sync with jitter; the fallback counts as part of the same sync.
- **Old configurations.** A saved `server=pool.ntp.org` (the ADR-0045 default) is read as the new default.
- Settings offers `time.cloudflare.com`, `time.google.com`, `ntp1.inrim.it` and `time.windows.com`; `pool.ntp.org` is no longer offered as a choice.

## Consequences
- No account or application is needed; BACKLOG LEG4 is closed.
- Cloudflare steps leap seconds, Google smears them over a day. The fallback is used only when Cloudflare gives no time. Around a leap second, a machine that used the fallback could be up to half a second off for up to 24 hours (Google's noon-to-noon UTC smear, https://developers.google.com/time/smear). Both providers advise against mixing smeared and non-smeared servers; FoddiOS never mixes them within one sync. No leap second has been inserted since 2016, and IERS Bulletin C 72 (July 2026) announces none for December 2026.
- Each sync shows Cloudflare (or Google) the machine's IP address. The README's privacy section and the Settings text name both providers.
- The time now depends on two large companies instead of volunteer servers; the user can pick any other server.

## Alternatives
- **NTP Pool vendor zone** (`N.foddios.pool.ntp.org`): community servers and the Pool's preferred route for systems, but needs an account and an application (free for open-source projects).
- **Several providers in turn** (Cloudflare, Google, Microsoft, INRiM): more resilient, but more parties see the IP address and leap second handling differs between them.
