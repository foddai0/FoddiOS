# ADR-0042: A legal review before every push

- Status: accepted (2026-12-17)

## Context

FoddiOS is about to become a public open-source project. It touches several
areas with legal weight: it ships third-party code and fonts in its images, it
names Anthropic, Claude, Microsoft and Windows, it sends user data to the
Anthropic API, it scans the home network, it implements its own cryptography,
and it is written with AI assistance by one person who is not a lawyer.
Valerio asked for a strong legal reviewer that checks almost every change, and
that its findings be applied automatically.

## Decision

- A Claude Code agent, `.claude/agents/legal-reviewer.md`, reviews changes for
  copyright and the "written from scratch" rule, licences and notices,
  trademarks and false affiliation, privacy and data protection (GDPR,
  ePrivacy), the legal side of security (disclosure, secrets, export rules,
  the Cyber Resilience Act), third-party service terms and public statements.
  It reads and reports only; it never edits or pushes.
- `CLAUDE.md` makes it a step before every push: BLOCKER and HIGH findings are
  fixed before the push, smaller ones in the same change or in
  `docs/BACKLOG.md`, and questions for a lawyer go to Valerio.
- For larger questions the agent points to the optional `ip-legal` and
  `privacy-legal` plugins of Anthropic's public `claude-for-legal` repository
  (Apache-2.0). The agent does not depend on them and copies none of their
  text.
- The first full audit ran on 2026-12-17. It led to: the Claude app's mark no
  longer uses Anthropic's brand colour; a trademark notice in the README,
  `docs/THIRD_PARTY.md` and the About window; a privacy note on the Claude
  connect screen; `NOTICES.txt` with all licence texts in every ISO and update
  package; `SECURITY.md`; the crypto and export note in the README; Windows
  programs can no longer read FoddiOS's system folder (API key, password
  hashes, private keys); a stray Python wheel removed; the test API key no
  longer looks like a real one.

## Alternatives

- **No reviewer, a lawyer before release only:** a lawyer is the right person
  for contested questions, but nobody would look at the everyday changes,
  where most problems (a missing notice, a copied snippet, a new automatic
  send to a third party) come in.
- **A reviewer only before releases:** cheaper, but problems would pile up and
  be harder to undo once public.

## Consequences

- Each push costs one more agent run; small changes get a short review.
- The review is automated and can miss things or be wrong. It is not legal
  advice and does not replace a lawyer, which the agent says in every report.
