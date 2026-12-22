# Security

## Reporting a problem

Please do not open a public issue. Report it privately, on GitHub:
[Security → Report a vulnerability](https://github.com/amirmwhdi/TuxVitals/security/advisories/new).

Say what an attacker could do, how to reproduce it, and which version and
package you use. You get an answer as soon as a maintainer has read it, and
credit in the advisory unless you prefer otherwise.

Only the latest release gets fixes.

## What matters most

- **The system service** (`tuxvitals-daemon`, off until it is turned on).
  It runs as its own user, but with `CAP_SYS_PTRACE` and
  `CAP_DAC_READ_SEARCH`: whoever took it over could read nearly everything
  on the machine and reach into other processes. It is meant to answer
  administrators only, to take nothing but numbers from them, and to give
  the processor's energy counters no faster than a few times a second, as
  faster readings are a side channel (CVE-2020-8694).
- **What TuxVitals does to processes:** ending, suspending or slowing down
  another one than the user chose.
- **The Flatpak's host access:** the fixed scripts in
  `crates/core/src/process/` are all it is meant to run outside the sandbox.
- **`--dump-hardware`:** anything in the copy that identifies a person or a
  machine. Copies are attached to public issues.

What a program running as an administrator's user can already learn without
TuxVitals is not a vulnerability.

## Checking a download

Every release lists the checksums of its files in `SHA256SUMS`. Releases
after 0.7.0 are also attested by the workflow that built them:

```sh
gh attestation verify <file> --repo amirmwhdi/TuxVitals
```
