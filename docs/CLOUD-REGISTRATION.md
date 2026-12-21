# Registering FoddiOS with the cloud drives

Settings > Backup can keep backups in Dropbox, Google Drive and OneDrive
(ADR-0058). Each provider wants to know which app is asking, so whoever
builds FoddiOS registers it once with each of them and gets a client id. The
ids are given to the build and are **never committed**. A build without the id
of a provider does not offer that provider; everything else works the same.

People who only use FoddiOS do not need any of this. Forks and other
distributors register their own app, with their own name, and do not reuse the
ids of the FoddiOS builds.

Read and accept each provider's developer terms yourself before registering;
nobody (and no AI assistant) should accept them for you. The facts below were
checked on 2026-12-21; the providers' pages win when they differ.

## Dropbox

1. Open <https://www.dropbox.com/developers/apps> and choose *Create app*:
   scoped access, access type **App folder**, a name of your own. It cannot
   be changed once the app is in production, must not contain "Dropbox" or
   the name of a Dropbox product, begin with "drop" or sound or look like
   them, and must not suggest that Dropbox made or endorses the app.
2. *Permissions*: turn on `files.metadata.read`, `files.content.read` and
   `files.content.write`, and nothing else that is optional. Submit.
3. *Settings*: "Allow public clients (Implicit Grant & PKCE)" stays on
   *Allow*. No redirect address is needed: Dropbox shows a code to type.
4. The **App key** is `BACKUP_OAUTH_DROPBOX_ID`. The app secret is not used.

A new app is in development status: turn on *Enable additional users* to let
others than its owner sign in. Once 50 users are linked you have two
weeks to apply for and receive production approval; after that no new user
can join until it is granted
([developer guide](https://docs.dropboxapi.com/dropbox-api/docs/developer-resources/developer-guide)).

## Google Drive

1. Open <https://console.cloud.google.com/>, make a project for the released
   builds (another one for trying things) and turn on the
   **Google Drive API**.
2. *Google Auth Platform* (the consent screen): audience *External*, the
   app's name, its home page, its privacy notice and its terms of use.
   Google shows the *User support email* to everyone who signs in, and it
   must be the signed-in account's address or a Google Group you manage: use
   a project account or a group, not a personal address. Under *Data access* add
   only `https://www.googleapis.com/auth/drive.file` (the app sees only the
   files it made; it is not a sensitive scope).
3. *Clients*: create one of type **TVs and Limited Input devices**.
4. The client id is `BACKUP_OAUTH_GOOGLE_ID` and the client secret is
   `BACKUP_OAUTH_GOOGLE_SECRET`. Google does not treat this secret as
   confidential in an installed app (it can be read out of the image), but
   it still never goes into the repository. If the secret is abused, reset
   it in the console and publish a new build; old builds then lose Google
   Drive.
5. While the app is in *Testing*, only the test users you list can sign in
   (100 at most) and each sign-in ends after 7 days: scheduled backups then
   stop until the user signs in again. *Publish app* removes both limits
   ([Google's help](https://support.google.com/cloud/answer/15549945)).
   A published app needs a public home page, on a domain verified as yours,
   that describes it and links to its privacy notice and its terms of use
   (`/privacy` and `/termini` on the website).
   The app's name and logo show on Google's page only after brand
   verification.

This registration does not cover Google calendars and mail: Google's sign-in
with a code does not offer their permissions.

## OneDrive

1. Open <https://entra.microsoft.com/> > *App registrations* > *New
   registration*: supported accounts **any organizational directory and
   personal Microsoft accounts**, no redirect address.
2. *Authentication*: **Allow public client flows: Yes** (the sign-in with a
   code needs it).
3. *API permissions*: Microsoft Graph, delegated, `Files.ReadWrite.AppFolder`
   and `offline_access`. Remove the others, and do not add those of other
   apps later: Microsoft's refresh tokens belong to
   [the user and the client id](https://learn.microsoft.com/en-us/entra/identity-platform/refresh-tokens),
   not to one permission, so with a shared id the token of the backup could
   also reach the mail. The Calendar and Mail apps, which are being written,
   need a registration apart from this one.
4. The *Application (client) ID* is `BACKUP_OAUTH_MICROSOFT_ID`, for the
   backup only. There is no
   secret to make.
5. Publisher verification takes away the "unverified" note on Microsoft's
   page. Some organizations let their people use only verified apps
   ([publisher verification](https://learn.microsoft.com/en-us/entra/identity-platform/publisher-verification-overview)).

## After registering

Dropbox and Microsoft want to be told promptly of a security breach, and
Microsoft also of vulnerabilities in the app's connection to its services;
both limit public statements about a breach before talking to them. Read
those parts of their terms before publishing an advisory about cloud backups
(ADR-0074).

## Giving the ids to the build

Write `cloud-registrations.mk` in the root of the repository (git ignores
it), or set the same names in the environment:

```make
BACKUP_OAUTH_DROPBOX_ID = ...
BACKUP_OAUTH_GOOGLE_ID = ...
BACKUP_OAUTH_GOOGLE_SECRET = ...
BACKUP_OAUTH_MICROSOFT_ID = ...
```

Then build as usual (`make iso`, `make release-iso`, `make release`).

## First check against the real services

`make test-backup-cloud` and the network boot test use stand-ins, so after
registering, once per provider and with an account made for testing:

1. sign in from Settings > Backup, set the plan up and back up now;
2. look at the provider's website: only the app's own folder (or, on Google
   Drive, the chosen folder) has new files, and none has a readable name or
   content;
3. back up again after changing a file, then restore the first version;
   on OneDrive, note the host that downloads come from and name it in
   `tools/respect/outbound-hosts.txt`;
4. take the access back in the account's settings, back up (it must fail and
   offer *Sign in again*), sign in again and back up;
5. leave it for more than an hour, so that the access token runs out, and
   back up once more;
6. press *Forget* and look at the account's list of connected apps: FoddiOS
   must be gone (on Microsoft's, remove it by hand, as Settings says).
