# ADR-0099: Secure Boot, a study (M36)

- Status: accepted as a direction (2026-12-21); nothing is implemented. Facts checked on 2026-12-21, sources at the end.

## Context
Secure Boot makes the firmware start only programs signed by a key it trusts. Almost every PC sold with Windows has it on, with Microsoft's keys. FoddiOS's boot program is not signed, so today the user must turn Secure Boot off, also when FoddiOS is installed next to Windows (ADR-0098). That lowers the protection of the other system too, and with BitLocker it can make Windows ask for the recovery key.

## What it would take

### A. Microsoft's signature
- Microsoft signs boot programs of others with the key most PCs trust. The 2011 certificate expired on 27 June 2026; since then only the "Microsoft UEFI CA 2023" signs. PCs that never received the 2023 certificate do not trust what is signed now, and some (Secured-core PCs) do not trust the third-party key by default.
- In practice independent systems get a signature for **shim**, a small loader that carries the system's own key and checks everything after it. A submission goes through the public shim review: two security contacts with PGP keys, a statement on how the signing key is kept, a reproducible build, SBAT revocation data in each program, and an account at Microsoft's hardware centre with an EV certificate. EV certificates are normally issued to registered organizations (to be checked before starting).
- The reviewers say that they know GRUB 2 and systemd-boot starting Linux, and that anything else has to convince them. FoddiOS has neither: the start would be shim, then Limine, then our kernel, and we would have to show that a signed FoddiOS cannot be used to start unsigned code in ring 0.

### B. The user's own key
- Limine supports Secure Boot when it is signed with a key that the firmware knows. While Secure Boot is on and the hash of its settings is enrolled in the program, it refuses to load a kernel or a module without a hash (EFI programs it starts are checked by the firmware instead) and turns its editor off.
- The user adds a key to the firmware (its setup screen, or "setup mode"). It costs nothing and needs nobody's permission, but the screens differ on every PC, and replacing the factory keys instead of adding one can stop Windows or a graphics card from starting.
- Our updates rewrite `limine.conf`, so its hash changes each time and Limine would have to be signed again: either on the user's computer, with a key kept there (which malware with full control could use), or with settings that never change.

### C. Our own boot program (M30)
The roadmap already has a FoddiOS boot program in place of Limine. It could check the Ed25519 signatures our updates already have (ADR-0018, ADR-0030) instead of hashes in a settings file. It would then be the only program that needs a Secure Boot signature, and it would rarely change.

## Decision
1. **Now**: Secure Boot off is a documented requirement. FoddiOS never changes Secure Boot's settings or keys, and the kernel gives no program access to them (ADR-0098). We never suggest a way around it other than the firmware's own switch.
2. **With M30**: design the boot program so that it checks the kernel and the system image with our update key, refuses older versions known to be unsafe, carries SBAT data and starts nothing unsigned while Secure Boot is on. This is what both A and B need.
3. **Then B**, as an option for people who know what they are doing: a guide, and a program signed with a key the user adds next to the factory ones, never in place of them.
4. **A when there is an organization behind FoddiOS.** It needs an EV certificate, a well protected key, people who answer security reports quickly, and a look by a lawyer at Microsoft's contract. Those are for Valerio to decide; nothing is bought or registered before that.

No key of any kind goes into the repository (ADR-0043); tests make theirs when they run.

## Alternatives
- **Using another project's signed shim or GRUB**: their signature vouches for their system, and the parts that follow must be signed by them. Not acceptable, technically or fairly.
- **Doing nothing**: possible for enthusiasts, but it keeps out most people with a recent PC and weakens the system next door.

## Consequences
- The installation guide and the release notes say that Secure Boot must be off, what that means for the other system, and to have the BitLocker recovery key at hand first.
- M30 gains the requirements in point 2.

## Sources
- Microsoft, [Windows Secure Boot certificate expiration and CA updates](https://support.microsoft.com/help/5062710)
- Microsoft, [Signing with the new 2023 Microsoft UEFI certificates](https://techcommunity.microsoft.com/t5/hardware-dev-center/signing-with-the-new-2023-microsoft-uefi-certificates-what/ba-p/4455787)
- [shim review](https://github.com/rhboot/shim-review), requirements for a submission
- Limine 12.11.3, `USAGE.md`, `CONFIG.md` and `FAQ.md` ("Secure Boot")
- [Red Hat bug 2049849](https://bugzilla.redhat.com/show_bug.cgi?id=2049849), BitLocker and starting Windows through another boot program
