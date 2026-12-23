# Voice protocol (provisional)

**VOICE** is between programs and `voiced`, the voice service (ADR-0109).
Constants and a client (`libfoddi::voice::Voice`) live in
`libc/libfoddi/src/voice.rs`.

Each client attaches one shared buffer (64 KiB), where the text of a
sentence comes back in UTF-8. A reply's label is 0 on success or a
negative error code. One sentence is heard at a time. Only the
client that asked receives the text, once, and only it may stop it; the
text is forgotten when it has been read or a new sentence starts.

`voiced` records through `audiod` under its own badge (5), so the user's
microphone permission and the red sign apply to it like to any program
(ADR-0090). It lowers the music with `musicd`'s voice badge while it
listens. The sound stays in its memory and is dropped once the text is
made; the journal says that a sentence was heard, never what it said.

Turning speech into text takes seconds and `voiced` answers nobody
meanwhile: clients wait for the signal of `WATCH` and then ask for
`STATE`.

| Label | Name | Request | Reply |
|---|---|---|---|
| 1 | `VOICE_ATTACH` | `cap` = buffer | – |
| 2 | `VOICE_LISTEN` | `data[0]` language: 0 English, 1 Italian | – (`EBUSY` already listening, `ENOENT` no speech model, `EACCES` microphone not allowed or off) |
| 3 | `VOICE_STOP` | `data[0]` 1 to forget the sentence | – (the sentence ends now and is turned into text; `EACCES` from another client) |
| 4 | `VOICE_STATE` | – | `data[0]` state, `data[1]` loudness 0–100, `data[2]` length of the text in the buffer, `data[3]` number of the sentence, `data[4]` ms the text took |
| 5 | `VOICE_WATCH` | `cap` = notification, `data[0]` bits | – (signalled when the state changes) |
| 6 | `VOICE_INFO` | – | `data[0]` flags: 1 a speech model is installed, 2 test mode |

States: 0 idle, 1 listening, 2 turning the sentence into text, 3 the text
is ready, 4 nobody spoke (or the sentence was forgotten), 5 failed.

A sentence ends after 0.8 s of silence following at least 0.15 s of
speech, after 15 s, or with `STOP`; with no speech for 6 s the state
becomes 4. The model is the first `FoddiOS/models/whisper*.gguf`.

In test images, when `FoddiOS/llm-test/voice-test` exists, the test
sound and the tiny test model replace the microphone and the model.
