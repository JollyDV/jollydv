# Security policy

## Supported versions

JollyDV is before its 1.0 release. Security fixes go into the latest release only, whether it is a pre-release or not.

| Version | Security fixes |
|---|---|
| The latest release | Yes |
| Earlier releases | No |

## Reporting a vulnerability

Please report a vulnerability privately, never in a public issue, pull request or discussion. Use GitHub's private vulnerability reporting: open the **Security** tab of this repository, then choose **Report a vulnerability**. It is the only channel for security reports.

Say which version you tested, how to reproduce the problem and what an attacker gains. We aim to acknowledge a report within 5 working days, keep you informed while we work on it, and agree a disclosure date with you, at most 90 days after the report. We credit reporters who want it.

## Scope

In scope: `jdvd`, `jdv-agent`, the `jdv` command, the web client, the Debian packages' install and removal scripts, and the Windows preview's installer and uninstaller.

Out of scope: the host's own configuration (its accounts, PAM modules, policies and firewall), web browsers, and third-party components, including the OpenH264 binary that the Debian package and the Windows installer can download from its publisher. Report those upstream; tell us as well if JollyDV's use of a component makes a problem reachable.

## Known limitations

- On Linux, `jdvd` runs as root: it holds the listener, the TLS keys and the PAM sign-in, and starts one `jdv-agent` per session as the signed-in user.
- On Windows, `jdvd` is a service running as LocalSystem, and `jdv-agent` runs as SYSTEM in the console session. The Windows host is an unsigned preview: check the zip against the release's `SHA256SUMS`.
- Sign-in uses the host's local accounts: through PAM on Linux; on Windows, a local account that is a member of the Administrators group. There is no multi-factor authentication.
- On first start `jdvd` makes a self-signed certificate, so browsers warn until the operator installs their own. It serves that certificate beyond loopback only when the operator accepts it (`--self-signed-ok`), and logs its fingerprint.
- Restarting or upgrading `jdvd` ends every session.
- WebTransport's security review isn't done yet: the packages and the release builds are made without it, and a build from source with it is for testing only. The transport is WebSocket over TLS.
- A Windows host shows its console to whoever attaches. Lock on leave is on by default, but a client that leaves at the Ctrl+Alt+Del screen or with a UAC prompt up may leave the console unlocked.

## Hardening

- Install your own certificate (`--tls-cert` and `--tls-key`).
- Allow the port only from the networks that need it, with a firewall or a VPN; on Windows, the installer requires those addresses, with `-RemoteAddress`.
- Don't expose `jdvd` directly to the internet.
- On Windows, set the machine's own inactivity lock as well.

## Contact

For anything that isn't a security report, write to jdv@jolly.pub. Don't send vulnerability details by e-mail:
use private vulnerability reporting, as above.
