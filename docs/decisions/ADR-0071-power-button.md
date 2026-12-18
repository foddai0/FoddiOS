# ADR-0071: The power button

- Status: accepted (2026-12-18; backlog item H2)

## Context
FoddiOS could turn the machine off (ACPI S5, since the audit of ADR-0017) but ignored the power button: pressing it on a PC or sending "ACPI shutdown" from a hypervisor (QEMU's `system_powerdown`, VirtualBox's "ACPI Shutdown", Proxmox's shutdown without the guest agent; Hyper-V's Shut Down uses its own integration service, which FoddiOS does not implement yet) did nothing, so the only way out was the Start menu or pulling the plug. The text-mode hardware report even tells the user to switch off with the power button. Machines with hardware-reduced ACPI (some tablets and small boards) have no PM1 registers at all, so the S5 write did not work there either.

## Decision
- **The kernel handles the System Control Interrupt.** When the FADT describes a fixed-feature power button (PWR_BUTTON flag clear, not hardware-reduced), the kernel switches the chipset to ACPI mode (the SMI command, as before power off), clears PWRBTN_STS and sets PWRBTN_EN in the PM1a/PM1b event blocks (ACPI 6.5, sections 4.8.3.1 and 4.8.3.3.1), and routes the SCI: the FADT's SCI_INT through the MADT's ISA overrides, level-triggered and active low unless the override says otherwise. The SCI handler reads PM1 status, writes PWRBTN_STS back to clear it and signals one bound notification. No other ACPI event is enabled; if the line keeps firing with no power button event (a source the firmware left on) it is masked after 1000 interrupts with a warning. A PCI device that shares the line still gets its interrupt.
- **No AML interpreter.** The control-method power button (a `PNP0C0C` device whose `Notify` comes from a GPE method) and batteries need AML; they wait for an interpreter. Most PCs and every hypervisor we test on use the fixed button.
- **System call 56, `power_button`.** `power_button(system, notification, bits)` binds the notification (system control capability needed) and returns whether a button is armed. Only one binding is kept, the last one: init binds at boot, so the button works on the setup, lock and text-mode screens, and the shell binds when its desktop starts. When the shell exits, init binds again until the new shell does.
- **What a press does.** init powers off directly; the shell runs the same path as Start > Shut down (`shell: shutting down the computer`), so whatever shutdown steps that path gains later (asking apps to save, a "shutting down" screen) apply to the button too. There is no "what the power button does" choice yet (sleep, nothing); it can come with sleep states.
- **Hardware-reduced power off.** When the FADT is hardware-reduced and has a sleep control register (section 4.8.3.7), power off writes SLP_TYP of `_S5_` with SLP_EN to it (I/O or memory).

## Alternatives
- *A user-space ACPI driver owning the SCI*: closer to the microkernel's style, but power off already lives in the kernel and the SCI handler is a dozen lines with no parsing; moving all of ACPI to user space can come with the AML interpreter.
- *Several bindings (init and the shell both notified)*: both would try to shut down at once; one owner is simpler.

## Consequences
- `make test`: the text-mode boot and the desktop boot without disk and network both end with QEMU's `system_powerdown`; the kernel must log `[kernel] power button pressed`, init or the shell must react, and QEMU must end through S5, under BIOS and UEFI.
- The hardware-reduced path is untested: none of our QEMU machines is hardware-reduced. It is marked so in the backlog.
- On most PCs, holding the button for about four seconds still turns the machine off in hardware, whatever the system does.
