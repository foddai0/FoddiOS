# ADR-0140: Real Windows installers in the tests

- Status: accepted (2026-12-24)

## Context
Valerio's goal for the Windows compatibility work (2026-12-24) is that
someone downloads a real program, such as Chrome, Spotify, Edge or Visual
Studio, and it installs and runs on FoddiOS. ADR-0086 brought real
open-source programs into the tests, built from their sources. Closed
programs like these exist only as the makers' installers, so a test of
them has to use those installers. The Windows compatibility thread asked
for a harness for that, beside its own work in winrun. The installers are
large (Chrome's offline installer is over 100 MB) and write hundreds of
MB when they install.

## Decision
- **The makers' own files, downloaded at test time**:
  `tools/fetch-winapp.sh` downloads each installer listed in
  `tools/real-apps/installers.txt` from the maker's official address into
  `build/real-apps/`. It checks the file's SHA-256 against the sum pinned
  in the list and refuses a file that does not match. With `osslsigncode`
  installed it also prints the Authenticode signer.
- **Nothing is kept or passed on**: the files stay in the build folder,
  which is ignored by git, and on a test disk. They never go into the
  repository, an ISO, an update package or a release. Every user who
  builds the test downloads them from the maker.
- **A test disk of their own**: `make real-apps-disk` makes a sparse FAT32
  image, 3 GiB by default (`REAL_APPS_SIZE`), with the installers under
  `\Installers`. Boot tests that run them (the Windows thread's work) take
  it as a second disk.
- **Pinned, but "latest" moves**: the makers publish their installers
  under addresses that always give the newest build. When a new release
  changes the file, the pinned sum stops matching and the fetch fails on
  purpose. `--pin` prints the new sum, and the signature should be
  checked before the new sum is pinned. The first entries start
  `unpinned`, because this environment cannot reach the makers' servers.
  They are pinned on the first run on the build PC.
- **What the tests may do with these programs**: install and run them
  unmodified and observe their behaviour (the API calls they make, the
  files and registry keys they touch) to make winrun compatible. The tests
  never patch, crack or disassemble the makers' files, never get around
  DRM, licence checks or ads, and never sign in with a real account in an
  automated test. Any need beyond black-box observation goes to the legal
  reviewer first.
- **Not part of `make test`**: the tests that need these files need the
  makers' servers, which the cloud gate cannot reach, and their terms can
  change. They run in a target of their own, on machines that can reach
  the servers. The fetch runs only when the pinned file is missing or a
  new release is pinned (the script skips a file it already has). The
  boot tests run the installers with no network, or with network only for
  a single manual run. They are never run in a loop against the makers'
  servers.
- **First two programs**: Google Chrome (the standalone offline installer
  for Windows x64) and Spotify (`SpotifySetup.exe`). Each new program gets
  a legal review of its download and use terms before it is added.
- **Further rules from the legal review** (`docs/legal/real-installers.md`,
  2026-12-24; risk LOW for the downloads and for one manual Spotify
  sign-in):
  1. Before the first download on a machine, the person running the tests
     reads and accepts the makers' terms (Google and Chrome, Spotify) on
     their official pages and notes the date.
  2. The test disk image, VM snapshots and installed files stay on that
     machine: never uploaded, shared, put in a container layer or a CI
     artifact; the image is deleted when no longer needed.
  3. Observation happens only at the boundary winrun implements: no
     debugger stepping, memory patching or code dumps.
  4. Never fake a TPM, attestation, hardware id or check result to get
     past a protection (reporting a Windows version for compatibility is
     fine). If hearing music ever needed a DRM, licence or integrity check
     to be faked, that step stops.
  5. Spotify music is never recorded or published; screenshots show no
     content or account names; automated audio tests use the project's
     own sounds.
  6. Credentials, tokens and traces of a signed-in run stay local and are
     never committed; the VM's user profile is deleted after that run.
  7. Any commercial use needs a new review and a lawyer first.

## Consequences
- The tests can show whether a real installer runs. The harness does not
  make them run: that is winrun's work.
- A test run on a new build machine first has to pin the sums.
- The test disk grows with each program. 3 GiB fits the two first
  installers and what they write.
