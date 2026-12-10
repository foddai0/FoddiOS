# Localization catalogs

Every user-visible string of the FoddiOS interface lives here, never in the
code. One file per language: `en.txt` (English, the default) and `it.txt`
(Italian).

Format: one `key = value` per line; lines starting with `#` and empty lines
are ignored. `\n` in a value is a line break. A key missing from a language
falls back to English, then to the key itself. Programs read the catalogs
through the `foddi-locale` crate (`libc/locale`), which bundles them at
build time.
