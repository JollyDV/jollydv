# Installing JollyDV

This guide is for the administrator. It takes you from a bare Ubuntu 24.04 machine to a first sign-in from a
browser. JollyDV is a self-hosted remote desktop: the machine you install it on serves the web
client and streams the desktop to the browser.

## Requirements

- Ubuntu 24.04 on amd64, on a machine or a cloud VM. Ubuntu 22.04 and arm64 are not packaged.
- A user account on that machine to sign in with. JollyDV signs users in with system accounts.
- TCP port 8443 reachable from your users' browsers. Open it in a firewall, or in your cloud provider's network
  rules. Do not open it to the whole internet; see the exposure note in the known limitations.
- UDP port 8443 as well, if you turn WebTransport on (see [WebTransport](#webtransport)).
- The `.deb` file, `jollydv_<version>_amd64.deb`.

## Install

Install the package with `apt`, which also fetches what it depends on:

```sh
sudo apt update
sudo apt install ./jollydv_<version>_amd64.deb
```

The file's name carries the release's version: the beta's is `jollydv_0.2.0-beta.3_amd64.deb`. The package inside it
is version `0.2.0~beta.3`, which is what `dpkg -l jollydv` shows.

0.2.0-beta.2 recommended `firefox`, which on Ubuntu installs a snap. If an install of it stopped with an error from
`firefox`, run `sudo apt remove firefox`, then install this release as above.

A fresh image has no package lists until `apt update`, so run it first. `xfce4` and `xfce4-terminal`
come from Ubuntu's universe component, which Ubuntu's desktop and cloud images enable. On a system
where it is not enabled, enable it before the install:

```sh
sudo add-apt-repository universe
sudo apt update
```

The package pulls in, from its control file:

- Xorg's core server and its dummy video driver (`xserver-xorg-core`, `xserver-xorg-video-dummy`), and
  `x11-xkb-utils`;
- the XFCE desktop (`xfce4`) and its terminal (`xfce4-terminal`);
- `dbus-x11`, `dbus-daemon` and `systemd`;
- `curl` and `bzip2`, which fetch and unpack the optional H.264 library below;
- the shared libraries the binaries need, which `apt` works out itself.

The package enables `jdvd.service` and starts it. Check that it runs:

```sh
systemctl status jdvd
```

## The OpenH264 question

During the install, `debconf` asks:

> Download Cisco's OpenH264 codec, so that JollyDV can use H.264?

**The default is No.** An unattended install fetches nothing unless you preseed the answer.

JollyDV never bundles OpenH264. If you answer Yes, the package downloads Cisco's prebuilt library from Cisco over
HTTPS. It checks the download against a pinned SHA-256 hash, then installs it as `/usr/lib/jdv/libopenh264.so`. With
the library, JollyDV streams H.264 to browsers that decode it. Without it, JollyDV streams VP9, which Chrome and Firefox
decode.

OpenH264 Video Codec provided by Cisco Systems, Inc.

Cisco's licence text for its binary is in the package's copyright file, `/usr/share/doc/jollydv/copyright`.

### Two warnings

1. **Cisco's patent cover excludes paid use.** Cisco's licence covers uses that earn no remuneration. If you are
   paid for the service that JollyDV is part of, take advice, or answer No and use VP9.
2. **Do not bake the binary into an image.** Whoever puts the library into a machine image or a container image
   redistributes it, and loses Cisco's cover. Let each machine fetch it when the package installs, as the package
   does. A copy built from source is not covered either.

### Change the answer later

Run this with no session live. Check with `sudo jdv session list` that the list is empty first:

```sh
sudo dpkg-reconfigure jollydv
```

If a session is live, the change waits and the package tells you so. Run the command again when the list is empty.
A change that turns H.264 on or off restarts `jdvd`, which ends every session.

### See whether it is on

H.264 is on when the library file is present:

```sh
ls -l /usr/lib/jdv/libopenh264.so
```

If `ls` finds the file, it is on. If not, it is off.

Never run the helper, `/usr/lib/jdv/jdv-openh264`, by hand. The package runs it for you; its own usage line says so.
Use `dpkg-reconfigure jollydv` instead.

## The certificate

Browsers need a certificate for the page to load without a warning.

### The self-signed pair

On its first start, `jdvd` makes a self-signed pair in `/var/lib/jdv/tls` (`cert.pem` and `key.pem`). It makes it
once, keeps it, and gives each file mode 0600. It is the fallback: browsers warn about it, and each user must click
through the warning. The first start logs a line beginning `jdvd: TLS:`; read it with:

```sh
journalctl -u jdvd -n 50
```

### A real certificate

A certificate for your machine's DNS name, such as `jdv.example.org`, is the recommended setup. Get one from a
certificate authority, for example with `certbot`. Then point `jdvd` at the pair with `JDVD_OPTS` in
`/etc/default/jdvd`. Open the file:

```sh
sudoedit /etc/default/jdvd
```

Set the line, with your own name in the paths. Values cannot contain spaces:

```sh
JDVD_OPTS="--tls-cert /etc/letsencrypt/live/jdv.example.org/fullchain.pem --tls-key /etc/letsencrypt/live/jdv.example.org/privkey.pem"
```

`jdvd` reads the certificate once, when it starts. Restart it to use the new pair:

```sh
sudo systemctl restart jdvd
```

**A restart ends every session.** The same goes for a renewed certificate: `jdvd` keeps serving the old one until you
restart it. Renew at a time when nobody is signed in. Check with `sudo jdv session list` before you restart.

## First sign-in

Open this address in Chrome or Firefox (for a Windows host, Chrome: see "JollyDV for Windows"):

```text
https://jdv.example.org:8443/
```

If you still have the self-signed pair, the browser warns first; continue past the warning.

Sign in with a system account's name and password. The first sign-in starts that user's desktop. Each user has one
desktop. If the same user signs in a second time, from another browser, the second sign-in takes the desktop over
and the first page shows "superseded". Repeated wrong passwords are rate-limited: the server slows down further
attempts for that user and for that address.

Root is refused by default. The flags, the command-line tool and the other settings follow in the rest of this guide.

## Operating

The `jdv` command talks to `jdvd` over a control socket, `/run/jdv/control.sock`. The socket is root-only, so run the
command with `sudo`.

```sh
sudo jdv status
sudo jdv session list
sudo jdv session close <id>
```

`sudo jdv status` prints the version, how long `jdvd` has been up and how many sessions are live.

`sudo jdv session list` prints one line per session, with these columns separated by tabs:

| Column | Meaning |
|---|---|
| `ID` | The session's id. Give it to `session close`. |
| `USER` | The system account the desktop runs as. |
| `KIND` | The kind of session. Today every desktop is `virtual`. |
| `ATTACHED` | `yes` if a browser is connected to it, `no` if the desktop is running with nobody watching. |

`sudo jdv session close <id>` ends that session and its desktop. The user loses any unsaved work in it.

### The jdvd flags

Every flag is set through `JDVD_OPTS` in `/etc/default/jdvd`, on one line. Values cannot contain spaces. A repeated
flag keeps its last value, so a flag there overrides the package's own `--web-dir` and `--agent-path`.

```sh
JDVD_OPTS="--idle-timeout 3600 --xkb-layout gb"
```

A change takes effect when `jdvd` restarts, and **a restart ends every session**. These are the flags that
`jdvd --help` lists:

| Flag | What it does | Default |
|---|---|---|
| `--agent-path PATH` | The agent binary. | The unit passes `/usr/lib/jdv/jdv-agent`. |
| `--xkb-layout NAME` | Keyboard layout of new sessions. | `us` |
| `--max-bitrate-bps N` | Ceiling for the encoder's bitrate, in bits per second. | `10000000` |
| `--max-fps N` | Ceiling for the frame rate. | `30` |
| `--idle-timeout SECS` | Ends a session left unattended this many seconds. | Off |
| `--file-transfer on\|off` | Lets sessions upload and download files. `off` stops every transfer. | `on` |
| `--clipboard on\|off` | Relays clipboard text both ways. `off` relays none. See [File transfer limits](#file-transfer-limits). | `on` |
| `--file-quota-transfers N` | Transfers each session may make per rolling hour, 1 to 10000. See [File transfer limits](#file-transfer-limits). | `1000` |
| `--file-quota-gib N` | GiB each session may offer per rolling hour, 1 to 1024. | `16` |
| `--audio on\|off` | Sends the desktop's sound to the browser. It adds up to 96 kbit/s beside the bitrate ceiling. See [Sound](#sound). | `on` |
| `--webtransport on\|off` | Adds a second transport over UDP on the same port number. Linux only, and only in a build with WebTransport: the packages have none and refuse `on`. See [WebTransport](#webtransport). | `off` |
| `--tls-cert PATH` | PEM certificate. Needs `--tls-key` as well. | A self-signed pair |
| `--tls-key PATH` | PEM private key. Needs `--tls-cert` as well. | A self-signed pair |
| `--openh264-path PATH` | Where `jdvd` looks for the H.264 library. Leave it alone: the agent uses the fixed path `/usr/lib/jdv/libopenh264.so`. | `/usr/lib/jdv/libopenh264.so` |
| `--web-dir DIR` | The web bundle. | The unit passes `/usr/share/jdv/web`. |
| `--session-worker-path PATH` | Each session's worker program. It must be a regular file that only root can change, or `jdvd` refuses to start. Linux only. | `jdv-session-worker` next to `jdvd` (`/usr/lib/jdv/jdv-session-worker` in the package) |
| `--source-url URL` | Where this build's source code is. An `https://` URL of printable ASCII without spaces, at most 2048 bytes. | This build's repository |
| `--allow-root` | Lets root sign in. | Root is refused |
| `--help` | Prints the flag list and exits. | |

`jdvd` refuses a flag it does not know, or a value that is missing or out of range, prints the reason and exits with
status 2. The unit's `RestartPreventExitStatus=2` then stops systemd from restarting it, so check a change with
`systemctl status jdvd` after the restart.

**Port and address.** `jdvd` listens on TCP port 8443 on every IPv4 address (`0.0.0.0`), and on no IPv6 address. No
flag changes the port or the address. With `--webtransport on` it also uses UDP port 8443.

`JDV_LOG=debug` (see [Logs](#logs)) is set in the environment, not as a flag.

### WebTransport

WebTransport is a second way for the browser to talk to `jdvd`, over UDP instead of TCP. A stalled file transfer or
a lost packet then holds up less of the desktop. It is off by default, and in v0.2.0 it works on Linux only.

Its security review isn't done yet, so the `jollydv` package and the release builds are made without it: there
`--webtransport on` is refused at start with a message, and `jdvd` serves WebSocket only. To test it, build `jdvd`
from source with the Cargo feature `webtransport` (`cargo build --release -p jdvd --features webtransport`) and put
that binary in place of the package's, `/usr/lib/jdv/jdvd`. Then set `--webtransport on` in `JDVD_OPTS` and restart
`jdvd`. An upgrade of the package puts its own binary back. Open UDP port 8443 as well as TCP 8443,
under the same advice as in [Exposure](#exposure). If `jdvd` cannot bind the UDP port, it logs the reason and stops.

- With a real certificate (`--tls-cert` and `--tls-key`), nothing else is needed. The UDP side uses the same pair.
- With the self-signed pair, `jdvd` makes a short-lived certificate of its own for WebTransport. It lives in memory,
  is replaced every few days and at every start, and Chrome and Firefox accept it without a prompt.
- If UDP is blocked, nothing breaks: the page falls back to WebSocket within a few seconds and uses it until you
  reload the page.
- Safari always uses WebSocket.

The statistics overlay shows which transport a session uses (see the user guide).

### Root sign-in

`jdvd` refuses to sign in root. If you must let root in, add `--allow-root` to `JDVD_OPTS`. `jdvd` then logs a
warning in the journal, when it starts and at each root sign-in.

### Re-creating an account

A sign-in and its session belong to the account's name and uid. If you delete an account and create another with the
same name, the new account has another uid, so:

- the old account's token is refused at its next select (`error auth_failed`), and the page signs in again;
- the old account's session refuses the new account (`error forbidden`) until it ends.

`jdv session close <id>` ends that session; `jdv session list` shows the id. A restart of `jdvd`
(`sudo systemctl restart jdvd`) still revokes every sign-in and ends every session, if you want a clean start.

### The idle timeout

By default a desktop runs until you close it. `--idle-timeout SECS` ends a session that has been left unattended for
that many seconds. For example, `--idle-timeout 3600` is one hour. The user's unsaved work in the desktop is lost.

### File transfer limits

Each session may make at most `--file-quota-transfers` transfers and offer at most `--file-quota-gib` GiB per rolling
hour, uploads and downloads together. A transfer is counted when it starts and is never given back, even if it fails
or is cancelled. The count is kept across reconnects and reset when the session ends. A user over the limit sees
"refused: hourly limit reached, try again in N min".

At start `jdvd` logs the two numbers in force, and once per session per hour it logs one `file quota … reached` line
when that session hits its limit. A value that is missing, not a whole number or out of range stops `jdvd`, which
names the flag; it never falls back to the default. There is no "off" value: to stop transfers, use
`--file-transfer off`. A change takes effect at the restart, which ends every session.

`--file-transfer off` refuses every upload and download offer, and the agent then makes no `jdv-files` folder (one
already there is left alone).

`--clipboard off` stops clipboard text both ways. When it is on, a transfer may be up to 16 MiB. With it off, Ctrl+V
pastes only what the remote desktop itself copied.

Whatever the quota, every upload leaves at least 1 GiB free on the storage drive. An upload that would not is refused
with "refused: the host keeps its last 1 GiB of disk free, and this file would use it". A disk that is really full
reads "refused: no space".

On Windows the same flags go in the installer's `-JdvdArgs`, for example
`.\install.ps1 -Yes -JdvdArgs "--file-quota-transfers 200 --file-quota-gib 4"`.

### Branding

You can replace the logo on the sign-in page with your own. See [Branding the sign-in page](branding.md).

### Logs

`jdvd` logs to the journal:

```sh
journalctl -u jdvd -n 100
```

For more detail, add a line of its own to `/etc/default/jdvd`, then restart `jdvd`:

```sh
JDV_LOG=debug
```

## Upgrade and removal

Upgrade with `apt`, as for the install:

```sh
sudo apt install ./jollydv_<version>_amd64.deb
```

- With **no session live**, the upgrade restarts `jdvd` on the new version.
- With **a session live**, the upgrade does not restart `jdvd`, so nobody loses a desktop. The new files are on disk
  and `jdvd` still runs the old version. A session started in between gets the new agent. Finish the upgrade soon:
  once `sudo jdv session list` shows no session, run `sudo dpkg-reconfigure jollydv`.
- **Over an internal development build.** Development builds from before the beta are versioned `0.2.0~git…`, which
  sorts above the `0.2.0~beta.3` release, so apt treats the beta as a downgrade. Install over one with
  `sudo apt install --allow-downgrades ./jollydv_<version>_amd64.deb`. A later release needs no such flag.

Remove the package over SSH, **never from inside a JollyDV session**. The removal ends that session, and the removal with
it.

```sh
sudo apt remove jollydv
```

Your certificate files and your logo are yours, and the package leaves them alone. A purge
(`sudo apt purge jollydv`) also deletes the package's own state, so run it only when you are done with JollyDV.

Coming from the `jdv` package? Read the next section before you install.

## Upgrading from the `jdv` package

Releases before v0.2.0 shipped the package as `jdv`. Take over from it with one apt run that installs both files, the
`jollydv` package and the transitional `jdv` package:

```sh
sudo apt install ./jollydv_<version>_amd64.deb ./jdv_<version>_all.deb
```

The upgrade keeps what you have:

- the service, `jdvd`, and whether it is enabled;
- your `/etc/default/jdvd` and `/etc/pam.d/jdv`;
- the certificate files;
- your OpenH264 answer.

If you edited `/etc/default/jdvd`, `/etc/pam.d/jdv` or `/etc/X11/jdv-dummy.conf`, dpkg asks about that file on this
upgrade, because the comments the package ships in it changed. Answer `N` (keep your version) at dpkg's prompt,
which is the default.

As for any upgrade, a live session means `jdvd` is not restarted until the list is empty (see above).

Once `jollydv` is installed, retire the transitional package:

```sh
sudo apt remove jdv
```

**Do not install `jollydv_<version>_amd64.deb` alone.** apt then removes `jdv` instead of upgrading it, which stops
`jdvd` and ends every session, and leaves `jdv` half-removed. The `jollydv` install prints a warning saying so. Do not
purge `jdv` in that state, or the certificate and the service's state go. Recover by installing the transitional file:

```sh
sudo apt install ./jdv_<version>_all.deb
```

After that, `sudo apt purge jdv` is safe.

## A web browser inside the desktop

Each JollyDV desktop runs in a real login session, so snap apps start in it. Ubuntu 24.04's Firefox is a snap, and it
runs in a JollyDV desktop.

The package doesn't install a browser, so the desktop's Web Browser launcher has nothing to open until you install
one, for example:

```sh
sudo apt install firefox
```

## Sound

JollyDV sends the sound of a desktop to the browser. It works with the stock Xfce desktop's sound: it is tested with
PipeWire's pulse server (`pipewire-pulse`) on a clean install, and with PulseAudio. The package replaces neither sound server and removes
no sound package; it recommends `pipewire-pulse | pulseaudio`, so a host with neither gets PulseAudio.

- **Turn it off for the whole host** with the `jdvd` flag `--audio off` (see "The jdvd flags").
- **A host with no sound service is silent.** The session starts as usual, and the page's Sound control says "This
  desktop has no sound service". Install PulseAudio (`sudo apt install pulseaudio`) and the session has sound.
  JollyDV never starts a sound service itself.
- **Other logins share one sound server.** A user's other logins on the host use the same sound server as their
  JollyDV session. JollyDV adds an output of its own to that server. When the other login has a real default output,
  the JollyDV session's sound plays from that machine's speakers until the user picks the JollyDV output in the
  mixer. That user's own programs can also record the JollyDV output, as they can any output of their sound server.
- **After a crash.** If the agent crashes, its output stays loaded in the sound server. It is removed the next time
  sound is turned on.

## Known limitations

- **WebTransport's security review isn't done yet.** Leave `--webtransport` off, its default, except for testing.
  On lossy links it is also slower than WebSocket at the 95th percentile, and on very lossy links (about 200 ms with
  3% loss) it may not start a picture at all. Use WebSocket, the default.
- **Sound follows the picture** by roughly 0.1 to 0.2 s. JollyDV's sync target isn't met yet.
- **Two sound servers on a PipeWire host.** On a host that uses PipeWire, installing JollyDV also installs PulseAudio,
  through the Xfce desktop packages, so two sound servers are installed; JollyDV uses whichever answers. A fix is
  planned.
- **Sign-in uses local system accounts only.** There is no support for directory accounts, and there are no
  multi-factor modules.
- **One desktop per user, and XFCE only.**
- **A restart or an upgrade of `jdvd` ends every session.** Check `sudo jdv session list` first.
- **Settings are flags only.** There is no configuration file besides `/etc/default/jdvd`.
- **No apt repository and no signed package.** You install the `.deb` file by hand.
- **No built-in certificate renewal.** Renew with `certbot` or your own tool, then restart `jdvd`.
- **Remove the package over SSH**, and finish an upgrade that was held back (see above).

### Exposure

JollyDV is not meant to face the internet directly.

- Set a real certificate for your machine's DNS name.
- Put a firewall or a VPN in front of the machine.
- Do not open port 8443 to the internet. This goes for UDP 8443 as well as TCP 8443.

## JollyDV for Windows

This section takes an administrator from a bare Windows Server 2025 instance to a first sign-in. It is an
**unsigned preview**: the download is checked with a SHA-256 hash that the release publishes, not with a signature.
The Linux sections above still apply to the sign-in page, the certificate flags and the OpenH264 licence terms.

### First: restrict who can reach port 8443

The installer opens TCP port 8443 for every address unless you narrow it, and nothing else on the machine filters it.
Decide who may connect before you install:

- In your cloud provider's network rules (a security group or a network filter), allow TCP 8443 only from your
  users' addresses or from a VPN.
- On the machine, give the installer the same list with `-RemoteAddress`. It takes addresses, ranges or the keyword
  `Any`, separated by commas:

```powershell
.\install.ps1 -RemoteAddress <address-or-range>,<address-or-range>
```

Keep both: the provider's rules stop traffic before it reaches the machine, and the machine's rule still holds if the
provider's change. Do not open port 8443 to the whole internet.

### Scope

- Supported: Windows Server 2025 with Desktop Experience, on x64. The installer stops on Server Core and on a build
  older than Server 2025.
- Windows 11 (24H2 and later) is not known to be broken and is untested. The installer says "untested" and goes on.
  Smart App Control, if it is on, blocks unsigned code there (see the closing notes).
- ARM64 is not supported.
- Browsers: tested in Chrome; Edge (Chromium) is expected to work but not tested in this pre-release. The preview
  streams H.264 only. Firefox gets it when its test decode of H.264 passes, but H.264 is unreliable there and
  untested on a Windows host: use Chrome.
- No sound and no WebTransport on a Windows host, and one connection at a time: a new one takes over.

### Accounts

- Sign in with a **local** account that is a member of the local Administrators group.
- Microsoft accounts and Microsoft Entra ID accounts are not supported. Create a local account instead.
- Domain accounts are untested.
- An account whose password has expired cannot sign in. Change the password outside JollyDV, at the console or with
  `net user`, then sign in.
- Windows locks an account after too many failed sign-ins. `net accounts` prints the threshold and the lockout
  duration (10 failures and 10 minutes on a new Windows Server 2025). Failed sign-ins to JollyDV count towards
  the threshold, and so do failures from Remote Desktop or file sharing. When the account is locked, JollyDV refuses
  it until the lockout ends. On Windows Server 2025 this includes the built-in Administrator, and it may be refused
  at the console too, so do not count on the console as a way back in. Wait for the lockout duration to pass, or have
  another administrator clear "Account is locked out" in Local Users and Groups (`lusrmgr.msc`).

### Network providers

Windows tells every network provider installed on the host about each successful sign-in, and a provider may receive
the password that was given. Install only network providers you trust on a JollyDV host.

### Download and check

Work in an elevated Windows PowerShell 5.1 window (Run as administrator). The installer refuses to run from a folder
that anyone other than SYSTEM and Administrators can write to, so make a new directory, reset its access list first
(`/inheritance:r` drops everything it would inherit; `*S-1-5-18` is SYSTEM and `*S-1-5-32-544` is Administrators),
and download into it:

```powershell
$dir = 'C:\jdv-install'
New-Item -ItemType Directory -Path $dir
icacls $dir /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F'
cd $dir
curl.exe -L -O <release-url>/jollydv_<version>_windows-x64-preview.zip
curl.exe -L -O <release-url>/SHA256SUMS
```

Compare the hash with the line for the zip in `SHA256SUMS`. The two must be the same; if they are not, stop and
download again:

```powershell
(Get-FileHash .\jollydv_<version>_windows-x64-preview.zip -Algorithm SHA256).Hash
Select-String windows-x64-preview .\SHA256SUMS
```

If you downloaded the zip with a web browser, Windows marks it as coming from the internet, and the scripts then
refuse to run under the default policy. Remove the mark after the hash check and before you extract:

```powershell
Unblock-File .\jollydv_<version>_windows-x64-preview.zip
```

Extract into the same directory:

```powershell
Expand-Archive .\jollydv_<version>_windows-x64-preview.zip -DestinationPath $dir
cd .\jollydv_<version>_windows-x64-preview
```

If PowerShell's execution policy is Restricted or AllSigned, it refuses the unsigned script before it starts. Allow
it for this window only, unless a Group Policy sets the policy:

```powershell
Set-ExecutionPolicy -Scope Process -ExecutionPolicy RemoteSigned
```

The installer also stops, naming the cause, when PowerShell is not in full language mode.

### Install

```powershell
.\install.ps1
```

First the installer asks the OpenH264 question (next section). Then it prints every change it will make, one per
line, and asks `Proceed? [y/N]`. Nothing has changed before you answer. The changes are:

- the program directory, `%ProgramFiles%\JollyDV`, and the data directory, `%ProgramData%\JollyDV`, each created so that only
  SYSTEM and Administrators can write to it;
- the `jdvd` service, running as LocalSystem, started at boot, restarted if it crashes;
- one inbound firewall rule for TCP 8443;
- an entry in Apps & Features.

The installer then starts the service and waits up to 90 seconds for it to run. It stops, and changes nothing, when
it finds a service, directory, firewall rule or Apps & Features entry of those names that it did not create.

For an unattended install, pass `-Yes` and answer the OpenH264 question on the command line:

```powershell
.\install.ps1 -Yes -OpenH264 No
```

Without a console and without `-Yes`, the installer stops with exit code 1. Exit codes: 0 done; 3010 done, restart
needed to finish; 1 failed, with the cause printed; 2 usage.

To check the install afterwards, run `jdv-setup.exe check` from `%ProgramFiles%\JollyDV`; it prints one PASS or FAIL line
for each item it installed.

### The OpenH264 question

The installer asks whether to download Cisco's OpenH264 codec, so that JollyDV can use H.264. **The default is No**, and
with no console the answer is No. On Yes, `curl.exe` fetches Cisco's file from Cisco over HTTPS, the installer checks
it against a pinned SHA-256 hash and places it as `%ProgramFiles%\JollyDV\openh264.dll`. On No, nothing is fetched.
**The Windows preview streams H.264 only**, so without OpenH264 it has no video codec and a browser gets no picture;
there is no VP9 on Windows in this release. A failed download leaves H.264 off and the install successful. JollyDV never bundles OpenH264; the zip holds Cisco's licence text in its `licenses` folder.

OpenH264 Video Codec provided by Cisco Systems, Inc.

Two warnings, as on Linux:

1. **Cisco's patent cover excludes paid use.** Cisco's licence covers uses that earn no remuneration. If you are
   paid for the service that JollyDV is part of, take advice. On Windows this preview has no other codec.
2. **Do not bake the binary into an image.** Whoever puts the library into a machine image redistributes it, and
   loses Cisco's cover. Let each machine fetch it when the installer runs.

To change the answer later, run the installer again from the extracted folder with `-OpenH264 Yes` or
`-OpenH264 No`. The service is stopped and started again, which **ends every session**. To see the answer, run
`jdv-setup.exe openh264 status` from `%ProgramFiles%\JollyDV`; it prints `on` or `off`.

### The virtual display (hosts without a GPU)

**What it is for.** A Windows host with no GPU has one console display, the Microsoft Basic Display Adapter's, and it
offers one mode, 800 x 600. On such a host JollyDV can install the Virtual Display Driver 25.7.23
(VirtualDrivers/Virtual-Display-Driver, MIT), which the zip ships unmodified and the installer checks against pinned
SHA-256 hashes. The agent then makes the virtual display the console's only display, at 1920 x 1080. **The default is
No**: nothing about trust or displays changes unless you say yes, and the host then runs at 800 x 600.

**The question.** After the OpenH264 question, on a console, the installer asks `Add SignPath Foundation's certificate
and install the virtual display? [y/N]`, after printing what follows. Only `y` or `yes` means yes. To answer on the
command line, pass `-VirtualDisplay Trust` or `-VirtualDisplay Off`. **`-Yes` alone means Off**: it never answers this
question. The installer asks, or accepts `Trust`, only on a host whose display adapters are all the Basic Display
Adapter, apart from the driver's own and the Remote Display Adapter that an RDP session adds. On a host with another
display adapter it prints which one and does not offer the virtual display, because such a host does not need it.

**What a yes does.**

- The driver is signed by SignPath Foundation, not by Microsoft. Windows installs it without asking only if SignPath
  Foundation's certificate is in the machine's Trusted Publishers store (`LocalMachine\TrustedPublisher`), so the
  installer adds it there.
- The certificate is taken from the signature of the driver catalog in the zip, never from the network, and only after
  the catalog's hash, its signature and the signer's thumbprint are checked. It is `CN=SignPath Foundation`, thumbprint
  `3CF8CF26D8BA266C3A483AB7D26D4A818E317D76`. Nothing is added to the Root store.
- A trusted publisher is one whose driver packages Windows installs without asking first. That holds for every account
  on the machine, and for whatever project the package comes from.
- So a yes trusts a signer that other projects share, for the whole machine, until you turn the virtual display off
  or uninstall JollyDV ("Turn it off or uninstall", below).
- The installer then creates `C:\VirtualDisplayDriver` (the driver's settings), adds the device and installs the
  package. If Windows asks for a restart, the exit code is 3010 and the virtual display appears after it.

**The residual risks.** Read these before you say yes.

- **Other packages signed with that certificate install without asking.** SignPath Foundation signs for open-source
  projects, and the certificate is issued to it, not to the driver's authors. Any driver package signed with it is
  accepted from then on, whichever project it comes from.
- **The driver's control pipe is open to every local account.** Use the virtual display on hosts where only
  administrators sign in.
- **The console's own picture is blank while the driver is installed.** The agent turns the Basic Display Adapter's
  output off, so the console shows nothing there. A screenshot from a hosting provider's console is expected to be blank
  too; that is **expected and unproven**, because it depends on how the provider captures its console, which has
  not been tested.

**If the host shows no usable picture.** Connect over RDP, or run a remote command from the hosting provider's console, and run
the zip's own installer with the virtual display off:

```powershell
.\install.ps1 -VirtualDisplay Off
```

This removes the driver. If neither works, use the instance's serial console. If the driver fails to load at boot, or
its device is disabled, Windows comes back on the Basic Display Adapter at 800 x 600, as the tests' failure step
recorded for a disabled device. A driver that fails to load in another way was not tried.

**A mode you pick stays.** The agent sets 1920 x 1080 only when the virtual display is not yet the only active one. If
you pick another mode in Windows' display settings, the agent leaves it.

**Turn it off or uninstall.** Run `install.ps1 -VirtualDisplay Off` from the extracted folder, which ends every
session as any reconfigure does. It removes the driver, its settings folder and, if the installer added it, the
SignPath Foundation certificate. A certificate that was in the store before the install stays. `uninstall.ps1` does
the same with the rest of JollyDV. To turn it on later, run `install.ps1 -VirtualDisplay Trust`. An upgrade keeps your
earlier answer. `jdv-setup.exe check` prints the choice and the state of the driver and the certificate.

**Tested conditions.** Windows Server 2025, no GPU, Secure Boot off, with one virtual display of 1920 x 1080. A
virtual display with Secure Boot on is untested. The tests covered the driver after a reboot; the mode, the logon
screen and the failure step; and install and uninstall from the zip; all passed. An RDP session's adapter is allowed,
and other virtual machines' display adapters (Hyper-V, VMware, virtio) are not offered the virtual display. **The RDP
case, an install while an RDP session is connected, is untested.**

### Windows flags and installer parameters

The `jdvd` flags of the Linux table apply on Windows too, except `--webtransport on` (refused: Linux only) and
`--session-worker-path` (Linux only). Sound is not available on a Windows host. Set them with `-JdvdArgs`. These
flags exist on Windows only:

| `jdvd.exe` flag | What it does | Default |
|---|---|---|
| `jdvd.exe --display-mode WxH` | The mode the agent gives the virtual display, such as `1920x1080`. The installer sets it itself, so it is refused in `-JdvdArgs`. | Left unchanged |
| `jdvd.exe --lock-on-leave on\|off` | Locks the console when the client leaves (see below). | `on` |
| `jdvd.exe --data-dir DIR` | The data directory: an absolute path on a local drive. The installer sets it to `%ProgramData%\JollyDV`, so it is refused in `-JdvdArgs`. | `jdv` under `%ProgramData%` |
| `jdvd.exe --foreground` | Serves from the console instead of as the service. Refused in `-JdvdArgs`. Without it, running `jdvd.exe` from a console prints a message saying to start the service or use `jdvd.exe --foreground`, and exits. | Off |

A bad flag exits with status 2. Under the service, the start fails and the service records the reason, with
service-specific exit code 1.

The parameters of `install.ps1`:

| Parameter | What it does |
|---|---|
| `-Yes` | Answers the `Proceed?` prompt, for an unattended install. |
| `-OpenH264 Yes\|No` | Answers the OpenH264 question. |
| `-VirtualDisplay Trust\|Off` | Installs the virtual display driver and trusts its signer, or leaves it off. |
| `-RemoteAddress LIST` | Who the firewall rule admits: `Any`, or a comma-separated list of IPv4 or IPv6 addresses, CIDR ranges and `a-b` ranges. |
| `-JdvdArgs "FLAGS"` | Extra `jdvd` flags, split on spaces. It refuses a quote, a control character, and `--web-dir`, `--agent-path`, `--openh264-path`, `jdvd.exe --display-mode`, `jdvd.exe --foreground` and `jdvd.exe --data-dir`, which the installer sets itself or which choose the mode. `jdvd.exe --lock-on-leave` and the other flags are allowed. |

`uninstall.ps1` takes `-Purge` and `-Yes`. `jdv-setup.exe`, in the program directory, has two commands for operators:
`check` (see "Install") and `openh264 status`.

### The firewall rule

The installer adds one inbound allow rule, `jollydv-tcp-8443-in`, in the group `JollyDV`: TCP, local port 8443, for
`jdvd.exe` and the `jdvd` service, on every network profile, from the addresses you gave with `-RemoteAddress` (or any
address). The rule is not limited to one address family, but `jdvd` listens on IPv4 only (`0.0.0.0:8443`), so the
host is reachable over IPv4 only. A listening service gets no firewall prompt on Windows, so without this rule
the host would be unreachable. There is no UDP rule. After the install, the installer prints each profile's state and
a warning if local rules may not take effect (for example, when a Group Policy controls the firewall). The rule is
only one layer: keep the cloud provider's rules from the first section in place.

### The certificate

Browsers need a certificate for the page to load without a warning.

**An operator's PEM pair, for a DNS name, is the recommended setup.** Put the certificate and its private key in the
data directory, `C:\ProgramData\JollyDV`, whose access list already admits only SYSTEM and Administrators, under names of
your own. Then pass them to `jdvd` through `-JdvdArgs`, which the installer splits on spaces, so paths cannot contain
spaces or quotes:

```powershell
.\install.ps1 -Yes -JdvdArgs "--tls-cert C:\ProgramData\JollyDV\operator-cert.pem --tls-key C:\ProgramData\JollyDV\operator-key.pem"
```

`jdvd` reads the pair once, when it starts. After a renewal, replace the files and restart the service
(`Restart-Service jdvd`); **a restart ends every session**, so renew when nobody is signed in. The installer refuses
`-JdvdArgs` that name the web directory, the agent path, the OpenH264 path or the data directory, because it sets
those itself.

**The self-signed fallback.** With no pair given, `jdvd` makes a self-signed pair in the data directory on its first
start and keeps it. Browsers warn about it, and each user must click through the warning.

**Automated renewal.** Whichever ACME client you choose, check which port its validation needs, because the installer
opens only port 8443, and 8443 is not a validation port:

| Validation | Inbound port to the host |
|---|---|
| HTTP-01 | TCP 80 |
| TLS-ALPN-01 | TCP 443 |
| DNS-01 | None (the client changes a DNS record) |

### Stable identifiers

For allow-lists, monitoring and scripts, these do not change between builds of this preview:

| What | Value |
|---|---|
| Service name | `jdvd` (display name "JollyDV for Windows") |
| Service account | LocalSystem |
| Program directory | `%ProgramFiles%\JollyDV` |
| Data directory | `%ProgramData%\JollyDV` |
| Binaries | `jdvd.exe`, `jdv-agent.exe`, `jdv-setup.exe` in the program directory |
| Firewall rule and group | `jollydv-tcp-8443-in`, group `JollyDV` |
| Listening port | TCP 8443 |
| Apps & Features key | `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\JollyDV` |
| Publisher shown | JollyDV |
| Release file | `jollydv_<version>_windows-x64-preview.zip`, listed in `SHA256SUMS` |
| Signer | None: the preview is unsigned |

The `jdv` names change with the package rename to `jollydv`, which will say so in its release notes.

### Upgrade

Extract the newer zip into a new protected directory, as in "Download and check", and run its `install.ps1` the same
way. A different build upgrades in place: the installer stops the service, replaces the files, sets the service, rule
and Apps & Features entry again, and starts it. It never deletes and re-creates the service. Options you do not give
keep their recorded values; `-RemoteAddress Any` resets the address scope. **An upgrade ends every session.**

### Uninstall

Run, in an elevated window:

```powershell
& "$env:ProgramFiles\JollyDV\uninstall.ps1"
```

or remove JollyDV for Windows in Apps & Features. It removes what the installer added, and nothing else: the service,
the firewall rule, `openh264.dll`, the program directory and the Apps & Features entry. **The data directory stays**,
with your configuration and your TLS keys, unless you add `-Purge`:

```powershell
& "$env:ProgramFiles\JollyDV\uninstall.ps1" -Yes -Purge
```

It exits with 3010 when a file was still in use and its removal waits for a restart.

The Apps & Features entry runs the installed `uninstall.ps1` with Windows PowerShell and no execution-policy
argument, so where the policy is Restricted (the default on Windows 11 and other client editions) or AllSigned,
Windows refuses the unsigned script and nothing is removed. Run the script instead from an elevated PowerShell window,
after the process-scope `Set-ExecutionPolicy` command that the install section gives.

### Logs and service recovery

**The log.** Under the service, `jdvd` writes its log to `%ProgramData%\JollyDV\log\jdvd.log`, and starts a new file
at 10 MiB, keeping the one before as `jdvd.log.1`. A restart of the service appends to the file. With `jdvd.exe --foreground`
the log goes to the console instead. If the log directory or file cannot be opened, the service runs on without a log
and writes one error event to the Windows Application log, under the source `jdvd` with event ID 6, saying why. A start
that fails on a bad flag or an unusable data directory also writes an error event, with ID 1 for a flag and ID 2 for
a directory. Any program on the machine can write events under that source name, so treat the text as information to
read, not as proof of what `jdvd` did.

**Recovery.** The installer sets the service to restart after a crash: 2 seconds after the first failure, 2 seconds
after the second and 60 seconds after any later one, and it forgets the failures after a day without one. A `jdvd`
that stops with an error of its own, such as a bad flag, is not restarted. A stop waits up to 30 seconds for the
service, then up to 10 more for the `jdv-agent.exe` processes to exit, and a start waits up to 90 seconds for the
service to run.

**What to expect.** There is no `jdv-agent.exe` while nobody is attached, which is normal. If you run `jdvd.exe` from a
console, it says "not started by the service control manager: start the service jdvd, or run jdvd --foreground" and
exits with status 2.

### The secure desktop and lock on leave

JollyDV follows the console onto Windows' secure desktop: the logon and lock screens, the Ctrl+Alt+Del screen and UAC
prompts are shown and take input. It never changes `PromptOnSecureDesktop` and does not recommend turning the secure
desktop off, which would let any local program imitate those prompts.

**Ctrl+Alt+Del.** The page's key menu has a Ctrl+Alt+Del item, and a Ctrl+Alt+Delete that reaches the page does the
same.
`jdvd` sends Windows' software attention sequence, under the policy value `SoftwareSASGeneration` in
`HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System`:

- when the value is absent, `jdvd` writes 3 just before each sequence and deletes it just after;
- a value of 1 or 3 is used as found;
- a value of 0 or 2 is your choice, and JollyDV respects it: it sends nothing, and the page says that the machine's
  policy does not allow it.

A value of 3 left behind by a crash is removed at the next start of the service. One case is not covered: `jdvd`
crashes, the service's recovery does not start it again, and you then uninstall. So after uninstalling, check that
`SoftwareSASGeneration` is absent, or set as you want it.

**Lock on leave**, on by default. When the client leaves (it signs out, its sign-in expires, or a dropped connection
is not resumed within 30 s; a new connection taking over is not leaving), and a user is signed in at an unlocked
console, JollyDV locks the console. It locks only when the console can then be unlocked through the stream;
otherwise it leaves the console as it is and logs why. To turn it off, install with
`-JdvdArgs "--lock-on-leave off"`. A client that leaves at the Ctrl+Alt+Del screen or with a UAC prompt up may leave
the console unlocked, so set Windows' own inactivity lock as well.

### Closing notes

- The installer never sets the policy that governs the Ctrl+Alt+Del attention sequence.
- An administrator who attaches to another user's desktop crosses no Windows boundary that they could not already
  cross as an administrator.
- On Windows 11, Smart App Control blocks unsigned code, so this preview does not install there with it on.
- JollyDV includes no Microsoft licence.

Windows, Windows Server, PowerShell and Microsoft Entra are trade marks of the Microsoft group of companies. JollyDV
is not affiliated with or endorsed by Microsoft.
