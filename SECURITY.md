# Security policy

FoddiOS is an experimental, free-time project. Its cryptography (TLS, the
Wi-Fi sign-in, the primitives under them, the user password, the store that
keeps API keys, backup credentials and the sign-ins of Calendar and Mail on
the disk, and the encryption of the user's files) is
written from scratch and has not been audited: do not rely on FoddiOS to
protect real data or to face an untrusted network.

## Supported versions

Security fixes go into `develop` and the next release. Only the latest release
and `develop` are supported.

## Reporting a vulnerability

Please report vulnerabilities privately, not in public issues: use GitHub's
**Report a vulnerability** button in the repository's **Security** tab
(private vulnerability reporting). Include what is affected, how to reproduce
it and, if you can, a suggested fix.

I will try to acknowledge a report within 14 days. This is a free-time
project, so no fix date can be promised. Once a fix is released, the report
can be made public, and you will be credited if you wish.

## Scope

In scope: the kernel, the system servers and drivers, the apps, the
cryptography and TLS, the update signing, and the build scripts in this
repository. Out of scope: third-party services FoddiOS talks to (for example
the Anthropic API) and the test keys and certificates that `make test`
generates on the build machine (see ADR-0030), which are not secrets.
