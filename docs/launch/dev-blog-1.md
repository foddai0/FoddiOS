# Dev blog draft 1: Why FoddiOS puts AI inside the operating system

Most operating systems now have an assistant. It sits in a window, it can search the web and
summarise a document, and it has no idea why your disk filled up last night.

FoddiOS takes the other road. It is a from-scratch operating system, so we could design the
plumbing for an assistant before there was an assistant:

1. **One event bus.** The kernel, every driver and every service report to `eventd`. Crashes,
   restarts, disk alerts, firewall refusals and update results end up in one journal on the
   disk, kept for 14 days.
2. **Local detection.** `healthd` samples the machine every two seconds and turns patterns
   into incidents: a service that restarts in a loop, memory that only grows, a disk that is
   nearly full. No model is needed for this; it is ordinary code.
3. **Judgement by Claude.** If the user turned it on, an incident goes to Claude with the
   numbers and the recent warnings (never file contents or keys). Claude explains it in plain
   words and proposes a repair.
4. **Repairs from a catalog.** Claude cannot run code on the machine. It can only pick from
   actions FoddiOS defines (restart a service, end a runaway program, free space...), each with
   a risk class. For each family the user chooses Off, Ask or Automatic.
5. **Everything visible.** Each request sent on the user's behalf is kept on the machine; each
   repair is in the daily report.

This is inspired by the principles Anthropic published for its own agents
(https://www.anthropic.com/news/our-framework-for-developing-safe-and-trustworthy-agents): people stay in control,
agents are transparent, privacy is protected across contexts, and the agent's interactions are
secured. We added one rule of our own that a microkernel makes natural: the agent holds only the
capabilities its tools need.

<Close with what is in the current release and a link to the ISO.>

_FoddiOS is an independent project, not affiliated with or endorsed by Anthropic. Claude is a
trademark of Anthropic, PBC._
