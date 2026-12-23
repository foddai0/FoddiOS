# Bundled apps

Apps that come with FoddiOS but are not part of the system (ADR-0052). Each
folder is one app with an `app.txt` (the keys are listed in ADR-0054):

```text
id browser
version 1.0.0
name.en Browser
name.it Browser
icon GLOBE
color 0ea5e9
service net
order 60
pinned yes
```

`id` is the program name and the app's id in update manifests; `version` is
the app's own version, raised when the app changes. The Start menu and the
taskbar are built from these files, and the app's own strings can live in
`<id>/locale/en.txt` and `<id>/locale/it.txt`, which are added to the shared
catalogs at build time. Tests open an app with the `app:<id>` action. The system image carries
a copy of every app listed here (in `/boot/bundled-apps.txt`), and `make release`
publishes each one as its own signed package, so an installed FoddiOS can
update an app without a system update.

Apps use only the public libraries in `libc/` (`libfoddi`, `foddi-gfx`,
`foddi-locale` and the others). For now they build in the `userland` Cargo
workspace (add the folder to its `members` and the id to `USER_PROGRAMS` in
the Makefile); once those libraries have a
stable, versioned interface the apps move to a repository of their own
(roadmap M32).

| App | Folder | Since |
|-----|--------|-------|
| Browser | `browser/` | 1.0.0 |
| Weather | `weather/` | 1.0.0 |
| Calculator | `calculator/` | 1.0.0 |
| Calendar | `calendar/` | 1.0.0 |
| Mail | `mail/` | 1.0.0 |
| Games | `games/` | 1.0.0 |
| Remote | `remote/` | 1.0.0 |
