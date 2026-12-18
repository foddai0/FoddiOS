# ADR-0064: AI agents: providers, tasks, token usage and budgets

- Status: accepted (step 1 implemented; steps 2 to 4 planned)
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
   default (Claude Opus 5.5). A diagnosis, a short answer from data it is given, uses Claude
   Haiku 5.5 at low effort with an answer limit of 2,048 tokens. The storage optimization, which
   chooses maintenance tools, uses Claude Sonnet 5.5 at low effort. With several providers
   (step 2) the user's routing decides instead.
3. **Compact prompts.** Background prompts carry bounded context (the journal's last 6 KiB for
   a diagnosis), no tools unless the task needs them, and plain-text answers with a length asked
   for in the prompt.
4. **Prompt caching where the API has it.** Requests that send the same tools and system prompt
   again within minutes (the chat, every tool loop) mark that prefix for the provider's prompt
   cache and cache the growing conversation; a single short request does not, because a cache
   write costs more than plain input.
5. **Batching.** Work that can wait (the weekly security review, summaries) will go through the
   provider's batch interface where it has one, at its lower price (step 4).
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
known". Moonshot's models are not listed yet: its price page could not be read reliably when the
list was made. Models on the computer cost nothing per token. Everything shown is labelled as an
estimate in US dollars: discounts, taxes and tools billed per use (web searches) are not counted,
and the provider's invoice is what counts.

### The budget
The system's own work has a daily and a monthly cap in estimated dollars (defaults: $0.25 a day,
$3.00 a month; either can be "no limit"), saved in `FoddiOS/agents.conf`. Before a diagnosis or
an optimization session `claude-d` checks the ledger: at a cap the work is not sent, the reason is
logged, the client gets `EDQUOT` and uses its built-in rules, and Settings shows that the work is
stopped until tomorrow or next month. A request already under way is not cut off, so the last one
can go slightly over. The user's chats never count against the caps and are never stopped by
them: what the user asks for is theirs to decide. Only Settings may change the caps.

### Settings
The "Claude" section is renamed "AI agents". Its new page "Usage and budget" shows, for today and
this month, the system's work next to the user's chats; the caps with their state; a table per
feature (requests, tokens, estimated cost); and the same per provider.

### Providers and tasks (steps 2 and 3)
`FoddiOS/agents.conf` already describes up to 8 providers and, for each task (chat, analysis,
security, repair, optimization), up to 4 agents in order of preference: the first one that is
ready does the work and the next ones stand in. Provider kinds:

- `anthropic`: Claude through the Anthropic API with the user's API key from the Console. Never
  a subscription sign-in, never another product's client (ADR-0011).
- `local`: a model run by `llmd` on the computer (ADR-0055). No key, no cost per token, nothing
  leaves the computer.
- `openai`, `moonshot`, `custom`: services with an OpenAI-compatible chat completions API,
  reached at the host the user enters, with the user's own key for that service. Only official,
  documented APIs.

The file never holds a key. Step 2 adds the OpenAI-compatible client, the local provider and
the pages to add providers and assign tasks. A new installation uses Claude for everything.

### Keys
Keys are entered by the user, never shown again, never logged, never written to the ledger or
the configuration, and never in the repository (tests use the stand-in API and its placeholder).
Today the Claude key is a file readable only by `claude-d`'s protocol but not encrypted on the
disk. Step 3 moves every provider key into one store encrypted with ChaCha20-Poly1305 under a
device key; the ADR for that step will say plainly what that does and does not protect against
until there is a user password or a TPM to derive the key from.

### Privacy and the providers' terms
Each provider gets only what the task it was assigned sends, already redacted as ADR-0042
describes. Adding a provider shows where the data goes and under whose terms, as the Claude
connect screen does today. Provider and model names are used only to say which service the user
connected; FoddiOS stays independent of all of them, and the trademark notice in About will list
each provider added.

## Steps
1. (this change) `foddi-agents`; usage in `foddi-claude`; ledger, budget, cheaper models, prompt
   cache and repeat detection in `claude-d`; Settings > AI agents > Usage and budget.
2. OpenAI-compatible client, `llmd` as a provider, pages to add providers and assign tasks,
   the user's own price for a model that is not listed.
   First part done: `foddi-chatapi` and the diagnosis through the agents of the analysis
   task. Until step 3 the key of the agent in slot N is the file `FoddiOS/agent-keys/N`,
   read for one request and wiped from memory after it; no page writes such a file before
   the encrypted store exists. In a request to an OpenAI-compatible service the answer limit
   is `max_completion_tokens` for OpenAI and `max_tokens` for the others; a service that
   reports no usage leaves no row in the ledger.
3. Encrypted key store for every provider.
4. Batch interface for work that can wait; usage of the security and repair features as they
   start to use a model; a notification when the budget stops the work.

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
