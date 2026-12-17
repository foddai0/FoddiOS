# ADR-0050: Respect for the user, learned from Windows feedback

- Status: accepted
- Date: 2026-12-17

## Context
Valerio asked (2026-12-17) that FoddiOS collect the negative feedback about
Windows at least once a week and solve those problems in FoddiOS. The first
report (`docs/research/windows-feedback/2026-12-17.md`) shows that most
complaints are not about missing features but about the system acting without
the user's consent: a required online account, advertising, telemetry, forced
restarts, cloud backup turned on silently, AI turned on by default. FoddiOS is
aimed at the same people, so these need to be rules, not intentions.

## Decision
1. **Weekly research.** A scheduled run every week writes
   `docs/research/windows-feedback/YYYY-MM-DD.md` and keeps the index of
   complaints in that folder's README. Actionable complaints become `WF<n>`
   items in tier W of `docs/BACKLOG.md`, never duplicated; a new milestone in
   `ROADMAP.md` is synced to the website the same day.
2. **No account.** Setup and use never require an online account. Services
   that need one (Claude, later mail or Spotify) are optional and added later.
3. **No advertising.** No ads, promoted or "suggested" apps, upsell or
   promotional notifications anywhere in the system.
4. **Nothing leaves silently.** The system makes no network connection that the
   user cannot see and turn off; no telemetry. A new outbound service is added
   to the "What FoddiOS sends" list in the same change. Until WF3 lands, the
   README's Privacy section is that list; WF3 makes it visible and switchable
   in Settings.
5. **Defaults change only by the user.** Updates do not change the default
   apps, turn features on, or move files to a cloud.
6. **The user decides when the machine restarts.** An update never restarts a
   machine with open work without asking.
7. **AI on request.** Every AI feature can be turned off with one switch and
   the system still works fully; nothing is recorded for Claude without the
   user's choice (ADR-0012, ADR-0042).

## Alternatives
- Treat each complaint as an ordinary backlog item without a rule: rejected,
  because the complaints come from many small decisions that each looked
  harmless; only a written rule stops them.
- Copy Windows' settings to turn things off: rejected; the fix is not to do
  them in the first place.

## Consequences
- Tier W of the backlog (WF1–WF10) carries the code changes; WF4 changes the
  update design of ADR-0018 (no automatic night restart with open apps).
- The legal reviewer checks new outbound connections against rule 4.
- Reports paraphrase sources and link them; no personal data from forums.
