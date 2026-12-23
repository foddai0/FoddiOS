# Registering Calendar and Mail with Microsoft

Calendar and Mail sign in to Microsoft accounts, personal and of companies,
with a code (ADR-0092, ADR-0093). Microsoft wants to know which app is asking, so whoever
builds FoddiOS registers each app once and gets a client id. The id is given
to the build and is **never committed**. A build without it does not offer
Microsoft accounts; everything else works the same.

People who only use FoddiOS do not need any of this. Forks and other
distributors register their own app, with their own name.

Read and accept Microsoft's terms yourself before registering; nobody (and no
AI assistant) should accept them for you. Microsoft's pages win where they
differ from this one.

1. Open <https://entra.microsoft.com/> > *App registrations* > *New
   registration*: supported accounts **any organizational directory and
   personal Microsoft accounts**, no redirect address. Name: **FoddiOS
   Calendar** (forks: their own name); do not put Microsoft, Outlook or
   another company's name or logo in it. Use a registration
   for Calendar alone, not the one of another app: Microsoft ties the saved
   sign-in to the client id, so apps that share an id could use each other's
   permissions
   ([refresh tokens](https://learn.microsoft.com/en-us/entra/identity-platform/refresh-tokens)).
2. *Authentication*: **Allow public client flows: Yes** (the sign-in with a
   code needs it).
3. *API permissions*: Microsoft Graph, delegated, `Calendars.ReadWrite` and
   `offline_access`. Remove the others.
4. The *Application (client) ID* is `CALENDAR_OAUTH_MICROSOFT_ID`: set it in
   the environment of `make`. There is no secret to make.
5. Before people get a build with the id, the website's privacy notice and
   terms must cover Calendar (`docs/BACKLOG.md`, A10).

**Mail** is a second registration, made in the same way:

- name **FoddiOS Mail**;
- permissions, delegated: `Mail.ReadWrite`, `Mail.Send` and
  `offline_access`;
- the client id is `MAIL_OAUTH_MICROSOFT_ID`;
- the website's privacy notice and terms must cover Mail before people get a
  build with the id.

**Accounts of a company.** Under the consent policy Microsoft recommends (as
read on 2026-12-22), people cannot approve `Calendars.ReadWrite` or
`Mail.ReadWrite` themselves: an administrator approves the apps for the
organization, in *Enterprise applications*
([consent policies](https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/manage-app-consent-policies)).
A company can also block the sign-in with a code altogether.
