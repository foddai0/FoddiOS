# ADR-0064: AI agents: providers, tasks, token usage and budgets

- Status: accepted (implemented; steps 2 and 4 finished on 2026-12-21; tested
  against stand-in services only, not yet run with a real key); the device key of the key
  store is kept by `authd` since ADR-0096 and encrypted with the user's
  password when there is one
- Date: 2026-12-18

## Context
FoddiOS uses an AI model behind the scenes: it explains incidents (ADR-0034), optimizes storage
(ADR-0031) and, later, watches security and repairs the system. The user connects an account
they pay for with their own API key (ADR-0011), so every token the system spends on its own is
the user's money. Valerio asked for three things on 2026-12-18:

1. the background work must not use many tokens, or the cost becomes the user's problem;
2. Settings must show what it really costs, feature by feature ("optimization cost 5 cents, the
   security scan 10"), with the system's own work kept apart from what the user does with their
   account (chats, searches);
3. the "Claude" section of Settings becomes "AI agents": Claude, models that run on the computer
   (ADR-0055), and other services such as OpenAI or Moonshot's Kimi, each set up by the user, with
   a choice of which agent does which task (analysis by one, security by another, or several for
   the same task).

## Decision

### One place for the rules: `foddi-agents`
A new host-tested crate, `libc/agents`, holds everything that is policy and no I/O:

- `pricing`: the price list (per million tokens: input, cache write, cache read, output; a
  second set of prices for long prompts where the provider has one) and the cost of a request.
- `usage`: the ledger of requests, tokens and estimated cost per day, feature, provider and model.
- `budget`: daily and monthly caps for the system's own work.
- `route`: the configured providers and the agents assigned to each task (`FoddiOS/agents.conf`).
- `seen`: fingerprints of what was already asked, so a repeat is not paid for twice.

### Token efficiency: the rules every background feature follows
1. **Local rules first.** A model is asked only when the built-in rules cannot decide. An
   incident like one diagnosed in the last 7 days is not sent again; a feature that has built-in
   rules (the storage optimization) falls back to them when the model is not available or the
   budget is used up.
2. **The cheapest adequate model.** The assistant the user talks to keeps the most capable
   default (Claude Opus 5.6). A diagnosis, a short answer from data it is given, uses Claude
   Haiku 5.5 at low effort with an answer limit of 2,048 tokens. The storage optimization, which
   chooses maintenance tools, uses Claude Sonnet 5.6 at low effort, the weekly
   security review the same model at medium effort. With several providers the user's routing
   decides instead.
3. **Compact prompts.** Background prompts carry bounded context (the journal's last 6 KiB for
   a diagnosis), no tools unless the task needs them, and plain-text answers with a length asked
   for in the prompt.
4. **Prompt caching where the API has it.** Requests that send the same tools and system prompt
   again within minutes (the chat, every tool loop) mark that prefix for the provider's prompt
   cache and cache the growing conversation; a single short request does not, because a cache
   write costs more than plain input.
5. **Batching.** Work that can wait (the weekly security review) goes through Anthropic's
   Message Batches API at half the price when Claude does it. Anthropic keeps a batch and its
   answer for 29 days, so FoddiOS deletes it after reading the answer and
   tries again until that works (it cannot once the user has disconnected Claude).
6. **A budget with an automatic stop** (below).

### The usage ledger
`claude-d` records every request it sends with the token counts the API reports (input, cache
write, cache read, output) under the feature that asked: `chat` (the user's own questions and the
actions they asked for), `diagnosis`, `optimization`, `security`, `repair`, `other`. Everything
but `chat` is the system's own work. The ledger is a text file, `FoddiOS/ai-usage.txt`, one row
per day, feature, provider and model, kept for 62 days. An answer that breaks off is recorded
with what the API had reported until then.

### Estimated cost and the price list
Cost is tokens times the provider's public price. The list is compiled into `foddi-agents`
(`pricing::PRICES`) with the day it was checked (`pricing::AS_OF`) and its sources in the code;
it is updated with the system, and the interface shows that day. A model that is not listed is
counted at a deliberately high price, so the budget still stops it, and is marked as "price not
known"; the user can enter their own price for it when adding the agent (`price=IN/OUT` in
`agents.conf`, dollars per million tokens in the form). Moonshot's models are not listed yet: its price page could not be read reliably when the
list was made. Models on the computer cost nothing per token. Everything shown is labelled as an
estimate in US dollars: discounts, taxes and tools billed per use (web searches) are not counted,
and the provider's invoice is what counts.

### The budget
The system's own work has a daily and a monthly cap in estimated dollars (defaults: $0.25 a day,
$3.00 a month; either can be "no limit"), saved in `FoddiOS/agents.conf`. Before a diagnosis or
an optimization session `claude-d` checks the ledger: at a cap the work is not sent, the reason is
logged, the client gets `EDQUOT` and uses its built-in rules, and Settings shows that the work is
stopped until tomorrow or next month; a notification says so once per cap. A request already under way is not cut off, so the last one
can go slightly over. The user's chats never count against the caps and are never stopped by
them: what the user asks for is theirs to decide. Only Settings may change the caps.

### Settings
The "Claude" section is renamed "AI agents". Its new page "Usage and budget" shows, for today and
this month, the system's work next to the user's chats; the caps with their state; a table per
feature (requests, tokens, estimated cost); and the same per provider.

### Providers and tasks
`FoddiOS/agents.conf` already describes up to 8 providers and, for each task (chat, analysis,
security, repair, optimization), up to 4 agents in order of preference: the first one that is
ready does the work and the next ones stand in. Provider kinds:

- `anthropic`: Claude through the Anthropic API with the user's API key from the Console. Never
  a subscription sign-in, never another product's client (ADR-0011).
- `local`: a model run by `llmd` on the computer (ADR-0055). No key, no cost per token, nothing
  leaves the computer. `claude-d` reaches `llmd` with its own badge (3), loads the model file
  the agent names from `FoddiOS/models` and asks it with the same system text and question as
  a service, a low temperature and at most 256 tokens of answer (1,024 in the chat); the tokens go into
  the ledger at no cost. The work goes in slices, so `claude-d` answers its other clients while
  the model writes, and the user's conversations with a local model come first: `llmd` refuses
  background work until five minutes after the last one, and the question waits up to an hour.
  Limits, said on the page that adds the agent: it gets no tools, so in the chat it only talks
  and it is not offered for the storage optimization; loading the agent's model replaces the one open in the Models app;
  when the report does not fit the model's context its end (the oldest warnings) is cut by
  halves until it does, and the log and the written report say so; when the model cannot answer, the next agent of
  the route is asked, which may be a service.
- `openai`, `moonshot`, `custom`: services with an OpenAI-compatible chat completions API,
  reached at the host the user enters, with the user's own key for that service. Only official,
  documented APIs.

The three kinds of answer stream become the same events in `claude-d` (`session.rs`), so the
tools, their confirmations and the activity log work the same way for Claude and for a service.
A chat question goes to the first agent of the chat that is ready (it has its key or model), the
one the window and the terminal name; if it fails, the question is not passed to another agent.
When the user has changed the agent since, the window shows the new name and starts a new
conversation before anything is sent. The window, the terminal and the reports name the agent that
answers.

An assistant that is a service can also hand simple work to a model on the computer with the tool
`ask_local_model`. A file it names is read by the local model only; the assistant gets that
model's answer, which may repeat parts of the file.

The file never holds a key. A new installation uses Claude for everything.

### The weekly security review
Off until the user turns it on in Settings > AI agents > Agents and tasks, because it costs money
and sends data. Once a week the agent of the security task gets the Security Center's report, the
health report and the recent warnings, redacted as ADR-0042 describes and without the map of the
home network, and its assessment is appended to the day's report. It counts toward the caps. Its
schedule and the id of a batch that is out are in `FoddiOS/ai-review`. The agent only writes: it
has no tools.

### Keys
Keys are entered by the user, never shown again, never logged, never written to the ledger or
the configuration, and never in the repository (tests use the stand-in API and its placeholder).
Until step 3 the Claude key was a file readable only through `claude-d`'s protocol but not
encrypted on the disk.

**The key store (step 3, done).** Every agent's key is in `FoddiOS/agent-keys.bin`, each one
sealed on its own with ChaCha20-Poly1305 (RFC 8439) under the device key and bound to its slot
number, with a fresh random nonce at every save. The device key is 32 random bytes from the
kernel, made at the first use and kept in `FoddiOS/device-key` (since ADR-0096 by `authd`, and in that file only while there
is no password). `claude-d` opens a key only for
the request that needs it (Claude's stays in memory while the service runs, as before) and wipes the copies it makes itself; the HTTP and TLS layers' buffers are overwritten by later traffic, not wiped, and the device key stays in memory while the service runs. A key found as text (`FoddiOS/claude-key` from earlier versions, or
`FoddiOS/agent-keys/N`) is taken into the store at start and its file removed.

What this protects against: a key read from the store file alone, from a backup or a copy of
that file, or by a tool that is shown that one file; a record moved to another agent's slot; a
changed store (it does not open). What it does not protect against: without a user password,
someone who holds the whole disk has the device key too and can open the store, exactly as with
a text file; with one, the device key is encrypted with it (ADR-0096). Removing the
old text file frees its blocks but does not overwrite them, so a key that was once saved as
text may still be found on the raw disk until those blocks are reused: replace such a key at
the provider if the disk leaves your hands. The password does not remove old copies left
in free blocks, and the user's files are not encrypted unless the user turns that on (ADR-0112).
An older copy of the store put back in
place still opens: there is no rollback protection.

### Privacy and the providers' terms
Each provider gets only what the task it was assigned sends, already redacted as ADR-0042
describes. Settings > AI agents > Agents and tasks adds a provider (OpenAI, Kimi by Moonshot AI,
or any host with a compatible API) and, on the same form and before the agent and its key are
saved, shows where the requests go: the company and what its terms and privacy policy say, as
read on the date shown (`CHECKED` in `userland/apps/settings/src/providers.rs`; read the
providers' pages again when that text is touched), or, for a host of the user's choice, that
FoddiOS does not know who runs it. The save button says "I understand: save". The notice of an
agent, Claude's included, opens again from its row. Claude's says that the chat's model, Claude
Opus 5.6, requires Anthropic to keep requests and answers for 30 days. A key never follows its slot to another service: `claude-d` forgets it
when the slot's kind, host or path changes (`Config::keys_to_forget`). A provider written into
`FoddiOS/agents.conf` by hand still gets no notice from the system. Provider and model names are used only to say which service the user
connected; FoddiOS stays independent of all of them, and the trademark notice in About names
the providers the page offers (OpenAI, Moonshot AI); a host of the user's choice is covered by
"Other names are trademarks of their owners".

## Steps
1. (this change) `foddi-agents`; usage in `foddi-claude`; ledger, budget, cheaper models, prompt
   cache and repeat detection in `claude-d`; Settings > AI agents > Usage and budget.
2. OpenAI-compatible client, `llmd` as a provider, pages to add providers and assign tasks,
   the user's own price for a model that is not listed.
   Done. First part: `foddi-chatapi` and the diagnosis through the agents of the analysis
   task, with the next agent of the route standing in when one fails. In a request to an
   OpenAI-compatible service the answer limit
   is `max_completion_tokens` for OpenAI and `max_tokens` for the others; a service that
   reports no usage leaves no row in the ledger. Then the page Agents and tasks and a model on
   this computer as an agent; last, the chat, the optimization and the security review through
   the routes, and the user's own price.
3. Encrypted key store for every provider (done, see "Keys").
4. Batch interface for work that can wait, the weekly security review, a notification when the
   budget stops the work (done). The `repair` task and feature are reserved: repairs follow fixed
   rules today and no model is asked for them.

## Alternatives
- **Count tokens ourselves.** A tokenizer per model, always slightly wrong. The API reports the
  billed counts; we use those.
- **Fetch prices from the providers at run time.** There is no stable machine-readable price
  list, and a wrong parse would show wrong money. A list checked by a person or a scheduled agent
  and shipped with updates is slower but honest about its date.
- **Cap the user's chats too.** The chats are the user's own use of their account; a cap there
  would stop the user in mid-conversation. The page shows what they cost instead.
- **A cap in tokens.** Tokens of a small model and of a large one differ in price by a factor of
  eighty; money is what the user cares about.

## Consequences
- Background work now has a known ceiling: with the defaults, at most about $3 a month.
- The stand-in API of the tests reports token counts and refuses requests with the wrong model
  or settings for their feature, so a change that makes background work dearer fails the tests.
- The model choices and the prompt-cache layout follow Anthropic's documentation but have run
  only against the stand-in so far; they need one run with a real key (Valerio will provide a
  temporary one, entered on the device and never written anywhere else).
- The price list ages: it must be checked whenever a provider changes prices, and at each release.
