# ADR-0109: Voice assistant ("Ciao Foddi")

- Status: proposed (2026-12-23)

## Context
Roadmap item A8 asks for push-to-talk, a wake word, speech to text, text
to speech, spoken commands through the agent and spoken answers, with the
engine "chosen in its own ADR". This is that ADR.

On 2026-12-23 Valerio described what he wants: click and talk, or say
"Ciao Foddi" and talk; the assistant answers aloud and the conversation
can go on by voice; typing stays available and opens the chat; and when a
window is open (his example: Files, to tidy a folder) the assistant opens
as a panel at the side of the screen so it does not cover that window,
and works there while he keeps talking to it. An interactive prototype of
that interaction was made the same day (outside the repository, with
sample data): a talk button in the taskbar, a small listening bubble above
the taskbar, a side panel that moves the open window out of its way, a
spoken plan with a "yes" by voice, and the files moving into folders.
Valerio liked it and asked for more on the same day: the whole
conversation hands-free (no clicks, not even to confirm), and four kinds
of request to show and then build: tidy the files of the open folder,
play my favourite playlist, read my mail and add the appointments in it
to the calendar, and scan the computer for threats and find out why it is
slow (programs working in the background) and fix it.

Facts that shape the decision (checked on 2026-12-23):
- The Claude API takes text and images and returns text. Audio input is
  refused and there is no audio output (Claude Platform docs, "OpenAI SDK
  compatibility": "Audio and file inputs are not supported"). The voice
  mode of the Claude apps is a feature of those apps, not an API, and
  FoddiOS may only use the official API with the user's key (ADR-0011).
  So listening and speaking must happen on the computer, or through
  another provider.
- FoddiOS already runs openly licensed models on the machine with its own
  engine written from scratch (A13, ADR-0055: `libc/llm`, the Models app,
  licence shown, SHA-256 checked, download with resume).
- Sound capture exists, with a per-program permission and a red
  microphone sign while anything records (ADR-0083, ADR-0090).
- The assistant's panel is a mode of the Claude app drawn in a popup with
  two sizes, chat and almost full screen (ADR-0095). The music panel
  opens from the right end of the taskbar.
- An action that follows from text the user did not write needs a
  confirmation (ADR-0100).

## Decision
- **Voice stays on the computer.** Speech to text, the wake word and text
  to speech run locally. What reaches the AI service is the transcript,
  exactly as if the user had typed it. Audio is never written to disk and
  never sent anywhere. No second account or key is needed.
- **Transcripts are sent like typed text.** They go to the AI service
  under the same first-use notice and the provider's terms and privacy
  policy as typed requests. The voice switch in Settings says so: what the
  user says after the assistant starts listening is turned into text and
  sent to the AI service, and other voices in the room may be included.
  The bubble and the side panel show the transcript while it is sent, and
  the hands-free follow-up listening can be turned off in Settings.
- **A new service, `voiced`,** owns the voice pipeline. It is the only
  program that opens the microphone for the assistant, under its own badge
  and the same yes-once permission as any program (ADR-0090), so the red
  sign shows whenever it listens. It has no file system or network rights:
  it receives model weights from the Models service as read-only memory,
  hands transcripts to the Claude app, and takes sentences to speak from
  it. A crash of the voice engine cannot touch the agent's rights.
- **Speech to text: a Whisper-type model in our own engine.** The
  encoder-decoder transformer of Radford et al., "Robust Speech
  Recognition via Large-Scale Weak Supervision" (2022), implemented from
  the paper in Rust next to `libc/llm` (log-mel front end, encoder,
  decoder with the same matrix kernels). OpenAI publishes the code and the
  weights of these models under the MIT licence; we use only the weights
  and write the code ourselves. The weights are not in the ISO: the Models
  app offers them like the language models (the "base" size first, about
  74 M parameters; "small", about 244 M, on machines with enough memory),
  with the licence shown and the SHA-256 checked. Italian and English,
  following the system language. FoddiOS has no Python, so the device
  cannot convert OpenAI's checkpoints itself: the Models app downloads
  files converted with `tools/speech/convert-whisper.py`, from a source
  decided in step 1. Each catalog entry records the source, the licence
  (MIT, Copyright (c) 2022 OpenAI), the date it was checked and the
  SHA-256; the MIT notice is shown with the licence and kept next to the
  file, and is also written into the file's metadata. If FoddiOS hosts
  converted files itself, the MIT notice is published with them. Entries
  are named factually, e.g. "Whisper base (OpenAI, MIT)"; no FoddiOS
  component or app is named "Whisper". Wherever the voice feature is
  described, the text says that Whisper is a model of OpenAI and FoddiOS
  is not affiliated with OpenAI.
- **Text to speech: chosen in step 2, after legal review of the weights.**
  The engine is our own; the voice model must be openly licensed for
  commercial use, have an Italian and an English voice, and come with a
  clear account of its training data. The first candidate is
  Kokoro-82M (Apache-2.0), whose model card says part of its training
  audio was synthesised with closed commercial voices and part comes from
  two CC BY data sets. Before step 2 this ADR records: whether that
  training data is acceptable (an open question for a lawyer; until it is
  answered the most conservative choice applies and Kokoro is not
  shipped), how the CC BY attributions travel with the voice, that
  Italian voices exist (checked in its voice list), and that its GPL
  espeak-ng fallback is not used. Until a
  voice is chosen, answers are shown and not spoken. Pronunciation: Italian
  from our own spelling rules (Italian spelling is regular); English from
  a permissively licensed lexicon chosen in that step. No GPL
  phonemiser is used or linked.
- **Wake word: our own small detector, off by default.** A keyword
  spotter for "Ciao Foddi" (and "Hey Foddi" in English): log-mel features
  and a small convolutional network, a few hundred kilobytes, trained by
  us. Training data: recordings made for the purpose with consent, speech
  synthesised by our own voice engine, and public-domain (CC0) speech for
  the negative examples; the list of sources is in the repository. Raw
  recordings of people are never committed, only the trained detector
  and that list. Contributors are adults who give written consent naming
  the purpose and whether the recording is published; the consent records
  are kept outside the repository. No recordings of children. CC0 sets
  such as Common Voice are used under their terms, including the rule not
  to try to identify speakers. While armed, `voiced` keeps only the last two seconds of
  sound in memory and runs the detector; nothing else happens with the
  sound until the word is heard. Settings explains this when the switch
  is turned on, and the red sign stays on while it is armed.
- **How to start talking.** The Foddi button in the taskbar (tap to talk,
  tap again to stop), holding Ctrl+Space (a short press still opens the
  chat, as today), or the wake word. A short sound says "I'm listening";
  the end of the sentence is found by silence (about 0.8 s) or by the
  button.
- **Where the assistant appears.** Three places, all the same Claude app
  panel (ADR-0095):
  - *Bubble*: with no window in the way, a small panel above the taskbar
    shows the live transcript, then the answer, and goes away a few
    seconds after it.
  - *Side panel*: when a window is open and the request is about it, or
    the conversation goes on, the panel docks to the side (about 380 px
    wide, from the top of the screen to the taskbar). The shell moves the
    focused window into the free part of the screen with the same
    animation and gives it its old place back when the panel closes. Right
    by default, left in Settings. Only one of the side panel and the
    music panel is open at a time.
  - *Chat* and *full screen*, as today. The keyboard button in the bubble
    and in the side panel switches to typing at any moment.
- **A conversation, not one command.** After an answer to a spoken
  request the assistant keeps listening for about eight seconds without
  the wake word, so the user simply goes on talking ("now play my
  playlist"); a confirmation question keeps listening until it is
  answered. The bubble and the side panel say so ("Go ahead, I'm
  listening"), and the red sign stays on.
- **What it can be asked first.** The agent's existing tools, reached by
  voice: files (list, tidy into folders, move, open Files), music (play a
  playlist in the music player of ADR-0095's taskbar; streaming services
  only where their terms allow control by an assistant), mail and calendar
  (read new mail, propose the appointments found, add them), health and
  security (the scan of ADR-0061 and the Security Center, the programs and
  background jobs that use the processor, pausing a background job until
  a time). Each one is a typed action of the agent, with its own entry in
  the activity log.
- **Spoken answers.** The agent's text is spoken sentence by sentence as
  it streams, and is always shown too. Speech stops at once when the user
  clicks, presses Escape or starts talking. While FoddiOS speaks, the
  wake word is not listened for (the system would hear itself) until echo
  cancellation exists.
- **Confirmations by voice.** The agent's rules do not change
  (ADR-0012, ADR-0100): what needs a confirmation still needs one. What
  changes is how it may be given. A plan that can be undone and only
  moves, copies, creates or pauses (tidying a folder, adding calendar
  events found in mail, pausing a background job until tonight) may be
  accepted by voice ("sì", "vai", "ok"); the card names where the plan
  comes from (for example "from 2 mails") and offers Undo afterwards.
  Deleting, replacing, sending anything on the user's behalf (a mail, a
  message), payments, and security changes (turning protection off,
  allowing a program) need a click or the keyboard: a voice in the room
  may not be the user's (a television, a visitor). Transcripts carry the
  origin "voice" in the activity log.
- **The answers are short by design.** When a request came by voice,
  the agent is asked for one or two spoken sentences; details go in the
  panel.

## Steps
1. **The speech engine and the panel.** Done first: `libc/speech`, the
   log-mel front end and the encoder-decoder, checked against an
   independent reference on tiny random models (`tools/speech/mktiny.py`).
   Then `voiced` (protocol in `docs/abi/voice.md`): the microphone at
   16 kHz, the end of a sentence from the silence after it, the music
   lowered meanwhile; checked by booting with the test sound in place of
   the microphone.
   Then the side size of the panel with the window moved aside, the
   bubble, the Foddi button, `voiced` with capture and the engine (base
   model), the converter from the published weights to GGUF, typed
   fallback. Test:
   in test mode `voiced` reads a WAV of "apri File" (synthetic, never a
   recording of another person) from the initrd instead of the microphone; Files must open, and the host checks
   the transcript against the reference implementation's tokens.
2. **Spoken answers.** Text to speech after the legal review; test: the
   samples spoken for a fixed sentence match a reference within a bound.
3. **"Ciao Foddi".** The wake-word detector and its Settings switch;
   test: a recording with the phrase in noise wakes the assistant, one
   without it does not.
4. **Polish.** Barge-in, echo cancellation, the English voice, the wake
   word on the lock screen (off by default; there only questions and
   actions that read no private data and change no files are allowed,
   anything else needs the user to unlock).

## Alternatives
- **A cloud speech service** (speech to text and voice from another
  provider): better voices from day one, but it sends the user's voice
  off the computer, needs another account, key and contract, and a
  failing network silences the assistant. It may come later as an option
  the user turns on, never as the default.
- **Using the Claude apps' voice mode**: not an API; driving it would
  break the rule of using only the official API (ADR-0011).
- **Always listening with the full speech model** instead of a small
  wake-word detector: far more CPU, and a full transcript of everything
  said near the computer would exist in memory. Refused.
- **Accepting every confirmation by voice**: simpler, but anyone in the
  room, or a video playing, could approve a delete.

## Consequences
- The voice models are a download of roughly 150 to 500 MB; the system
  stays usable without them (typing only).
- Speech to text runs on the CPU. Our estimate is about a second for a
  short command with the base model and SSE2 kernels on a few cores; step
  1 measures it. Faster kernels and the GPU (ADR-0049) will help.
- The microphone sign is on while the wake word is armed, which is the
  honest behaviour but may surprise; Settings says why.
- The Claude app's panel gets a third size and the shell learns to move a
  window aside and back.
