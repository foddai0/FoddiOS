# Localization catalogs

Every user-visible string of the FoddiOS interface lives here, never in the
code. One file per language: `en.txt` (English, the default) and `it.txt`
(Italian).

Format: one `key = value` per line; lines starting with `#` and empty lines
are ignored. `\n` in a value is a line break. A key missing from a language
falls back to English, then to the key itself. Programs read the catalogs
through the `foddi-locale` crate (`libc/locale`), which bundles them at
build time.

App names and the strings of bundled apps live with the apps (ADR-0054):
`name.en` and `name.it` in each `app.txt` become `app.<id>`, and
`apps/<id>/locale/en.txt` and `it.txt` (same format) are appended to these
catalogs at build time.
