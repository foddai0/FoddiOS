# ADR-0096: Text input for Windows programs: layouts, keys and IMM32

- Status: accepted (2026-12-22)

## Context
Day 39 of the Windows plan (ADR-0040). Windows programs read typed text
in two ways:
- the character messages: `WM_KEYDOWN`, `TranslateMessage` and
  `WM_CHAR`;
- the input method manager (IMM32): `WM_IME_COMPOSITION`, `WM_IME_CHAR`,
  and the Text Services Framework (TSF) on newer code.

Many also translate keys themselves with `ToUnicode` and
`GetKeyboardState` (browsers, games, terminal emulators), type keys with
`SendInput`, or ask which keyboard layout is in use.

FoddiOS has two keyboard layouts, US and Italian (`libc/keymap`). The
user switches between them on the taskbar. The display server turns key
positions into characters. Until now winrun passed accented letters as
`VK_PACKET` and offered none of the layout functions.

The standard Windows Italian layout has no dead keys. Its accented
letters (è é ò ç à ù ì) each have a key of their own, and FoddiOS's
Italian layout has the same keys. So nothing needs dead-key handling for
Italian today.

## Decision
- **Virtual keys of the layout.** Each virtual key is a key position (a
  HID usage). Letters, digits, Enter, Escape, Backspace, Tab and Space
  are the same in every layout. The punctuation and accented keys take
  the virtual keys that Windows' US and Italian layouts give them. For
  example, on the Italian layout "è" is `VK_OEM_1`, "ò" `VK_OEM_3`, "à"
  `VK_OEM_7`, "ù" `VK_OEM_2` and "ì" `VK_OEM_6`. Keys typed on the
  keyboard carry these virtual keys in their `WM_KEYDOWN`.
- **Characters come from FoddiOS's own layout tables.** `ToUnicode(Ex)`,
  `ToAscii(Ex)`, `VkKeyScan(Ex)` and `MapVirtualKey(Ex)` look keys up
  in `foddi_keymap`, the tables the display server uses, so a program's
  answer matches what the keyboard types:
  - Shift, Caps Lock and AltGr (right Alt, or Ctrl with Alt) select the
    other characters of a key;
  - Ctrl with a letter gives its control character;
  - scan codes are those of set 1.
- **Layouts as Windows names them.** `GetKeyboardLayout` answers
  `0x04100410` for Italian and `0x04090409` for US. There are matching
  layout names, list and loading functions. A program cannot switch the
  user's layout: `ActivateKeyboardLayout` succeeds only for the layout
  in use.
- **Key state.** winrun keeps the state of each virtual key as input
  arrives (`GetKeyboardState`, `SetKeyboardState`, `GetKeyState`).
  Shift and Ctrl come from the key message, as before.
- **Synthesized keys.** `SendInput` (keyboard inputs, also with
  `KEYEVENTF_UNICODE` and `KEYEVENTF_SCANCODE`) and `keybd_event` queue
  key messages for the window with the focus, as the keyboard does.
  Mouse inputs are not synthesized.
- **IMM32 without an IME.** FoddiOS has no input method editor yet.
  - Input contexts are real: one default context per process, contexts
    of the program's own, association with windows (also disabled
    windows and children), open and conversion status, and composition
    and candidate window positions.
  - `WM_IME_SETCONTEXT` follows the focus.
  - A program can set a composition string and complete or cancel it.
    winrun then sends `WM_IME_STARTCOMPOSITION`, `WM_IME_COMPOSITION`
    and `WM_IME_ENDCOMPOSITION` as an IME would.
  - `DefWindowProc` turns the result into `WM_IME_CHAR`, and
    `WM_IME_CHAR` into `WM_CHAR`, as documented.
  - `ImmIsIME` is false and there is no default IME window.
- **No Text Services Framework.** The TSF thread manager is not
  registered, so `CoCreateInstance(CLSID_TF_ThreadMgr)` fails as on a
  system without TSF. Programs that use TSF are expected to fall back
  to IMM32 and the character messages then. A TSF layer comes with the
  first IME.

## Consequences
- `ime.exe` runs at every boot. It checks:
  - the US and Italian layouts through `ToUnicodeEx`, `VkKeyScanEx`
    and `MapVirtualKeyEx`;
  - `SendInput` and `keybd_event` through `TranslateMessage`;
  - `ToUnicode` in `WM_KEYDOWN` and the key state;
  - a composition of "èà" through `WM_IME_COMPOSITION`, `WM_IME_CHAR`
    and `WM_CHAR`;
  - that TSF is absent.
- The desktop test types "è" and "à" on the Italian layout into
  `xnote32.exe` and finds both in the saved file.
- Interface facts come from Microsoft's documentation of the keyboard
  input and IMM32 functions and from the MinGW-w64 headers. The layouts
  are FoddiOS's own tables. No code from another implementation was
  used.
