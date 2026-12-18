# Bundled apps

Apps that come with FoddiOS but are not part of the system (ADR-0052). Each
folder is one app with an `app.txt`:

```text
id browser
version 1.0.0
```

`id` is the program name and the app's id in update manifests; `version` is
the app's own version, raised when the app changes. The system image carries
a copy of every app listed here (in `/boot/bundled-apps.txt`), and `make release`
publishes each one as its own signed package, so an installed FoddiOS can
update an app without a system update.

Apps use only the public libraries in `libc/` (`libfoddi`, `foddi-gfx`,
`foddi-locale` and the others). For now they build in the `userland` Cargo
workspace and their strings live in `locale/`; once those libraries have a
stable, versioned interface the apps move to a repository of their own
(roadmap M32).

| App | Folder | Since |
|-----|--------|-------|
| Browser | `browser/` | 1.0.0 |
